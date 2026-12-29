//! RTF 表格列宽调优核心算法：表结构签名、比例保总宽缩放、单位切换与 SAS 代码复制格式化。

use std::collections::HashMap;

use super::layout::{extract_body_bounds_and_mins, is_body_aligned_row, match_bound_index};
use super::model::{RtfBlock, RtfDocument, RtfTable};

const NORMAL_MIN_TWIPS: i32 = 216; // 0.15 in
const HARD_MIN_TWIPS: i32 = 40; // ~0.028 in
const QUANTIZE_TWIPS: i32 = 10;

/// 量化后的表格列边界签名（忽略 1~2 twips 的舍入抖动）。
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TableSignature {
    pub col_count: usize,
    pub snapped_bounds: Vec<i32>,
}

impl TableSignature {
    pub fn from_bounds(bounds: &[i32]) -> Self {
        let snapped_bounds = bounds
            .iter()
            .map(|&b| ((b + QUANTIZE_TWIPS / 2) / QUANTIZE_TWIPS) * QUANTIZE_TWIPS)
            .collect();
        let col_count = bounds.len().saturating_sub(1);
        Self {
            col_count,
            snapped_bounds,
        }
    }

    pub fn total_twips(&self) -> i32 {
        self.snapped_bounds.last().copied().unwrap_or(0)
    }
}

/// 零拷贝列宽覆盖表：排版时仅在 `TableGrid` 查找覆盖列宽，不克隆 `RtfDocument`。
#[derive(Clone, Debug, Default)]
pub struct ColumnWidthOverrides {
    entries: HashMap<TableSignature, Vec<i32>>,
}

impl ColumnWidthOverrides {
    pub fn single(sig: TableSignature, widths: Vec<i32>) -> Self {
        let mut map = HashMap::new();
        map.insert(sig, widths);
        Self { entries: map }
    }

    pub fn lookup(&self, bounds: &[i32]) -> Option<&[i32]> {
        if bounds.len() < 2 || self.entries.is_empty() {
            return None;
        }
        let col_count = bounds.len() - 1;
        let sig = TableSignature::from_bounds(bounds);
        if let Some(widths) = self.entries.get(&sig) {
            if widths.len() == col_count {
                return Some(widths.as_slice());
            }
        }
        // 兼容跨页微小总宽差异：仅当匹配列数且总宽在 ±3% 以内的条目唯一时回退匹配。
        let total = *bounds.last().unwrap_or(&0) as f64;
        if total <= 0.0 {
            return None;
        }
        let mut matched: Option<&[i32]> = None;
        for (entry_sig, widths) in &self.entries {
            if entry_sig.col_count != col_count || widths.len() != col_count {
                continue;
            }
            let entry_total = entry_sig.total_twips() as f64;
            if entry_total > 0.0 && ((entry_total - total).abs() / entry_total) <= 0.03 {
                if matched.is_some() {
                    return None;
                }
                matched = Some(widths.as_slice());
            }
        }
        matched
    }
}

/// 从 RTF 文档正文中提取的可调列宽表格分组。
#[derive(Clone, Debug)]
pub struct TableColumnGroup {
    pub signature: TableSignature,
    pub section_count: usize,
    pub first_section: usize,
    pub default_widths_twips: Vec<i32>,
    pub min_widths_twips: Vec<i32>,
    pub column_labels: Vec<String>,
}

impl TableColumnGroup {
    pub fn col_count(&self) -> usize {
        self.default_widths_twips.len()
    }

    /// 默认基准列：优先选择首个宽度 ≥ 0.20in (288 twips) 的列，避免表头前的窄空白占位列导致比例虚高。
    pub fn default_base_col(&self) -> usize {
        if let Some(idx) = self.default_widths_twips.iter().position(|&w| w >= 288) {
            return idx;
        }
        self.default_widths_twips
            .iter()
            .enumerate()
            .max_by_key(|&(_, &w)| w)
            .map_or(0, |(idx, _)| idx)
    }
}

fn clean_cell_text(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_space = false;
    for ch in raw.chars() {
        if ch == '\u{E000}' || ch.is_control() {
            if !prev_space && !out.is_empty() {
                out.push(' ');
                prev_space = true;
            }
            continue;
        }
        if ch.is_whitespace() {
            if !prev_space && !out.is_empty() {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
    }
    let trimmed = out.trim();
    if trimmed.chars().count() <= 24 {
        trimmed.to_string()
    } else {
        let mut s: String = trimmed.chars().take(23).collect();
        s.push('…');
        s
    }
}

fn extract_column_labels(table: &RtfTable, bounds: &[i32]) -> Vec<String> {
    let col_count = bounds.len().saturating_sub(1);
    let mut labels = vec![String::new(); col_count];
    // 评分键越小越优：(跨列数 span, 是否表头/带横线 0|1, 行序号 row_idx)
    let mut best_score = vec![(usize::MAX, u8::MAX, usize::MAX); col_count];

    let leading_headers = table.rows.iter().take_while(|r| r.header).count();
    let max_scan = table.rows.len().min(leading_headers.max(15));
    let filter_body = bounds.len() >= 3;

    for (row_idx, row) in table.rows.iter().enumerate().take(max_scan) {
        if filter_body && !is_body_aligned_row(row, bounds) {
            continue;
        }
        let mut left = 0i32;
        for cell in &row.cells {
            let right = cell.right_twips;
            if right <= left {
                continue;
            }
            if let (Some(li), Some(ri)) = (
                match_bound_index(bounds, left),
                match_bound_index(bounds, right),
            ) {
                let span = ri.saturating_sub(li);
                if span > 0 {
                    let mut raw = String::new();
                    for p in &cell.paragraphs {
                        for r in &p.runs {
                            if !r.text.is_empty() {
                                if !raw.is_empty() {
                                    raw.push(' ');
                                }
                                raw.push_str(&r.text);
                            }
                        }
                    }
                    let text = clean_cell_text(&raw);
                    if !text.is_empty() {
                        let is_header_or_ruled = row.header
                            || row.border.set
                            || cell.border_bottom.set
                            || cell.border_top.set;
                        let score = (span, if is_header_or_ruled { 0u8 } else { 1u8 }, row_idx);
                        for col in li..ri.min(col_count) {
                            if score < best_score[col] {
                                best_score[col] = score;
                                labels[col] = text.clone();
                            }
                        }
                    }
                }
            }
            left = right;
        }
    }

    for (i, label) in labels.iter_mut().enumerate() {
        if label.is_empty() {
            *label = format!("列 {}", i + 1);
        }
    }
    labels
}

/// 扫描文档正文中的所有表格（忽略页眉/页脚与标题/脚注行），按主体列边界签名聚合。
pub fn extract_table_column_groups(doc: &RtfDocument) -> Vec<TableColumnGroup> {
    let mut groups: HashMap<TableSignature, TableColumnGroup> = HashMap::new();
    let mut seen_in_section: HashMap<TableSignature, usize> = HashMap::new();

    for (sec_idx, section) in doc.sections.iter().enumerate() {
        for block in &section.body {
            let RtfBlock::Table(table) = block else {
                continue;
            };
            let (bounds, mins) = extract_body_bounds_and_mins(table);
            if bounds.len() < 2 {
                continue;
            }
            let sig = TableSignature::from_bounds(&bounds);
            let is_new_in_sec = seen_in_section.get(&sig).copied() != Some(sec_idx);
            if let Some(entry) = groups.get_mut(&sig) {
                if is_new_in_sec {
                    entry.section_count += 1;
                    seen_in_section.insert(sig, sec_idx);
                }
                continue;
            }
            let col_count = bounds.len() - 1;
            let mut default_widths_twips = Vec::with_capacity(col_count);
            let mut min_widths_twips = Vec::with_capacity(col_count);
            for i in 0..col_count {
                let w = (bounds[i + 1] - bounds[i]).max(mins[i]).max(HARD_MIN_TWIPS);
                default_widths_twips.push(w);
                let floor = w.min(NORMAL_MIN_TWIPS).max(mins[i].max(HARD_MIN_TWIPS));
                min_widths_twips.push(floor.min(w));
            }
            let column_labels = extract_column_labels(table, &bounds);
            groups.insert(
                sig.clone(),
                TableColumnGroup {
                    signature: sig.clone(),
                    section_count: 1,
                    first_section: sec_idx,
                    default_widths_twips,
                    min_widths_twips,
                    column_labels,
                },
            );
            seen_in_section.insert(sig, sec_idx);
        }
    }

    let mut all: Vec<TableColumnGroup> = groups.into_values().collect();
    let has_multi_col = all.iter().any(|g| g.col_count() >= 2);
    if has_multi_col {
        all.retain(|g| g.col_count() >= 2);
    }
    all.sort_by(|a, b| {
        b.section_count
            .cmp(&a.section_count)
            .then_with(|| b.col_count().cmp(&a.col_count()))
            .then_with(|| a.first_section.cmp(&b.first_section))
    });
    all
}

/// 拖动/修改某一列宽时，按其余列原比例缩放以严格保持总宽不变（0 twip 漂移）。
pub fn resize_column_proportional(
    start_widths: &[i32],
    mins: &[i32],
    target_col: usize,
    desired_target: i32,
) -> Vec<i32> {
    let n = start_widths.len();
    if n == 0 || target_col >= n {
        return start_widths.to_vec();
    }
    if n == 1 {
        return start_widths.to_vec();
    }
    let total: i32 = start_widths.iter().sum();
    let min_at = |i: usize| mins.get(i).copied().unwrap_or(HARD_MIN_TWIPS).max(1);
    let target_min = min_at(target_col);
    let others_min_sum: i32 = (0..n).filter(|&i| i != target_col).map(min_at).sum();
    let target_max = (total - others_min_sum).max(target_min);
    let new_target = desired_target.clamp(target_min, target_max);

    let mut result = vec![0i32; n];
    result[target_col] = new_target;
    let mut remaining = (total - new_target).max(0);
    let mut locked = vec![false; n];
    locked[target_col] = true;

    // 迭代注水法（water-filling）：将触及最小宽度的列锁定，其余列继续按原比例分配。
    loop {
        let unlocked: Vec<usize> = (0..n).filter(|&i| !locked[i]).collect();
        if unlocked.is_empty() {
            break;
        }
        let weight_sum: f64 = unlocked
            .iter()
            .map(|&i| start_widths[i].max(1) as f64)
            .sum();
        let mut newly_locked = false;
        let mut exact_shares = Vec::with_capacity(unlocked.len());
        for &i in &unlocked {
            let share = remaining as f64 * (start_widths[i].max(1) as f64 / weight_sum);
            if share < min_at(i) as f64 - 1e-9 {
                let m = min_at(i);
                result[i] = m;
                locked[i] = true;
                remaining = (remaining - m).max(0);
                newly_locked = true;
            } else {
                exact_shares.push((i, share));
            }
        }
        if !newly_locked {
            // 最大余数法（Hamilton）分配整数 twip 余数，保证总宽严格不变。
            let mut floor_sum = 0i32;
            let mut remainders = Vec::with_capacity(exact_shares.len());
            for (i, share) in exact_shares {
                let floored = (share.floor() as i32).max(min_at(i));
                result[i] = floored;
                floor_sum += floored;
                remainders.push((i, share - floored as f64));
            }
            let diff = remaining - floor_sum;
            if diff > 0 {
                remainders.sort_by(|a, b| {
                    b.1.partial_cmp(&a.1)
                        .unwrap_or(std::cmp::Ordering::Equal)
                        .then_with(|| a.0.cmp(&b.0))
                });
                let mut left = diff;
                let mut idx = 0;
                while left > 0 && !remainders.is_empty() {
                    result[remainders[idx % remainders.len()].0] += 1;
                    left -= 1;
                    idx += 1;
                }
            } else if diff < 0 {
                remainders.sort_by(|a, b| {
                    a.1.partial_cmp(&b.1)
                        .unwrap_or(std::cmp::Ordering::Equal)
                        .then_with(|| a.0.cmp(&b.0))
                });
                let mut excess = -diff;
                let mut safety = 0usize;
                while excess > 0 && safety < remainders.len() * 4 {
                    let i = remainders[safety % remainders.len()].0;
                    if result[i] > min_at(i) {
                        result[i] -= 1;
                        excess -= 1;
                    }
                    safety += 1;
                }
            }
            break;
        }
    }

    result
}

/// 将指定列调整到相对基准列的目标比例（其余列按原比例缩放以保持总宽不变）。
pub fn resize_column_to_ratio(
    start_widths: &[i32],
    mins: &[i32],
    base_col: usize,
    target_col: usize,
    desired_ratio: f64,
) -> Vec<i32> {
    let n = start_widths.len();
    if n < 2 || base_col >= n || target_col >= n || base_col == target_col || desired_ratio <= 0.0 {
        return start_widths.to_vec();
    }
    let total: f64 = start_widths.iter().sum::<i32>() as f64;
    let w_base = start_widths[base_col].max(1) as f64;
    let w_target = start_widths[target_col].max(1) as f64;
    let numer = total * desired_ratio * w_base;
    let denom = (total - w_target) + desired_ratio * w_base;
    if denom <= 0.0 || !numer.is_finite() || !denom.is_finite() {
        return start_widths.to_vec();
    }
    let desired_twips = (numer / denom).round() as i32;
    resize_column_proportional(start_widths, mins, target_col, desired_twips)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WidthUnit {
    Ratio,
    Inches,
    Percent,
    Cm,
}

impl WidthUnit {
    pub const ALL: [Self; 4] = [Self::Ratio, Self::Inches, Self::Percent, Self::Cm];

    pub fn index(self) -> usize {
        match self {
            Self::Ratio => 0,
            Self::Inches => 1,
            Self::Percent => 2,
            Self::Cm => 3,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Ratio => "比例",
            Self::Inches => "英寸 in",
            Self::Percent => "百分比 %",
            Self::Cm => "厘米 cm",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CopyDelimiter {
    Space,
    Pipe,
    Comma,
}

impl CopyDelimiter {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Space => " ",
            Self::Pipe => "|",
            Self::Comma => ", ",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Space => "空格",
            Self::Pipe => "|",
            Self::Comma => ",",
        }
    }
}

fn trim_decimal(value: f64, places: usize) -> String {
    let mut s = format!("{value:.places$}");
    if s.contains('.') {
        while s.ends_with('0') {
            s.pop();
        }
        if s.ends_with('.') {
            s.pop();
        }
    }
    if s == "-0" {
        "0".to_string()
    } else {
        s
    }
}

pub fn format_column_value(
    widths_twips: &[i32],
    col: usize,
    base_col: usize,
    unit: WidthUnit,
) -> String {
    let Some(&w) = widths_twips.get(col) else {
        return String::new();
    };
    let w_f = w as f64;
    match unit {
        WidthUnit::Ratio => {
            let base = widths_twips
                .get(base_col)
                .copied()
                .unwrap_or_else(|| widths_twips.first().copied().unwrap_or(1))
                .max(1) as f64;
            format!("{:.2}", w_f / base)
        }
        WidthUnit::Inches => format!("{:.2}in", w_f / 1440.0),
        WidthUnit::Percent => {
            let total = widths_twips.iter().sum::<i32>().max(1) as f64;
            format!("{:.1}%", w_f * 100.0 / total)
        }
        WidthUnit::Cm => format!("{:.2}cm", w_f * 2.54 / 1440.0),
    }
}

pub fn format_copy_ratios(widths_twips: &[i32], base_col: usize, delim: CopyDelimiter) -> String {
    let base = widths_twips
        .get(base_col)
        .copied()
        .unwrap_or_else(|| widths_twips.first().copied().unwrap_or(1))
        .max(1) as f64;
    widths_twips
        .iter()
        .enumerate()
        .map(|(i, &w)| {
            if i == base_col {
                "1".to_string()
            } else {
                trim_decimal(w as f64 / base, 2)
            }
        })
        .collect::<Vec<_>>()
        .join(delim.as_str())
}

pub fn format_copy_absolute(
    widths_twips: &[i32],
    unit: WidthUnit,
    delim: CopyDelimiter,
) -> String {
    let eff = match unit {
        WidthUnit::Ratio => WidthUnit::Inches,
        other => other,
    };
    (0..widths_twips.len())
        .map(|i| format_column_value(widths_twips, i, 0, eff))
        .collect::<Vec<_>>()
        .join(delim.as_str())
}

pub fn format_copy_proc_report(
    widths_twips: &[i32],
    labels: &[String],
    unit: WidthUnit,
) -> String {
    let eff = match unit {
        WidthUnit::Ratio => WidthUnit::Inches,
        other => other,
    };
    widths_twips
        .iter()
        .enumerate()
        .map(|(i, _)| {
            let val = format_column_value(widths_twips, i, 0, eff);
            let label = labels.get(i).map(|s| s.trim()).unwrap_or("");
            if label.is_empty() || label == format!("列 {}", i + 1) {
                format!("define col{} / style(column)=[cellwidth={}];", i + 1, val)
            } else {
                let safe = label.replace("*/", "* /");
                format!(
                    "define col{} / style(column)=[cellwidth={}]; /* {} */",
                    i + 1,
                    val,
                    safe
                )
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// 解析用户输入的列宽/比例（支持显式后缀 `in`/`cm`/`%`/`pt` 覆盖当前单位）。
pub fn parse_column_input(
    raw: &str,
    widths_twips: &[i32],
    mins: &[i32],
    base_col: usize,
    target_col: usize,
    unit: WidthUnit,
) -> Result<Vec<i32>, String> {
    let trimmed = raw.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        return Err("请输入数值".into());
    }
    let (num_str, parsed_unit) = if let Some(s) = trimmed.strip_suffix("in") {
        (s.trim(), Some(WidthUnit::Inches))
    } else if let Some(s) = trimmed.strip_suffix("cm") {
        (s.trim(), Some(WidthUnit::Cm))
    } else if let Some(s) = trimmed.strip_suffix('%') {
        (s.trim(), Some(WidthUnit::Percent))
    } else if let Some(s) = trimmed.strip_suffix("pt") {
        let v: f64 = s
            .trim()
            .parse()
            .map_err(|_| "无法解析 pt 数值".to_string())?;
        if !v.is_finite() || v <= 0.0 {
            return Err("宽度必须大于 0".into());
        }
        return Ok(resize_column_proportional(
            widths_twips,
            mins,
            target_col,
            (v * 20.0).round() as i32,
        ));
    } else {
        (trimmed.as_str(), None)
    };
    let val: f64 = num_str.parse().map_err(|_| "请输入有效数字".to_string())?;
    if !val.is_finite() || val <= 0.0 {
        return Err("数值必须大于 0".into());
    }
    let eff = parsed_unit.unwrap_or(unit);
    match eff {
        WidthUnit::Ratio => {
            if target_col == base_col {
                return Err("基准列比例固定为 1".into());
            }
            Ok(resize_column_to_ratio(
                widths_twips,
                mins,
                base_col,
                target_col,
                val,
            ))
        }
        WidthUnit::Inches => Ok(resize_column_proportional(
            widths_twips,
            mins,
            target_col,
            (val * 1440.0).round() as i32,
        )),
        WidthUnit::Cm => Ok(resize_column_proportional(
            widths_twips,
            mins,
            target_col,
            (val * 1440.0 / 2.54).round() as i32,
        )),
        WidthUnit::Percent => {
            let total = widths_twips.iter().sum::<i32>() as f64;
            Ok(resize_column_proportional(
                widths_twips,
                mins,
                target_col,
                (total * val / 100.0).round() as i32,
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resize_column_proportional_preserves_total_and_ratios() {
        let start = vec![1440, 2880, 1440, 2880]; // total = 8640
        let mins = vec![216; 4];
        let resized = resize_column_proportional(&start, &mins, 0, 2880);
        assert_eq!(resized.iter().sum::<i32>(), 8640);
        assert_eq!(resized[0], 2880);
        // Others [2880, 1440, 2880] scaled to remaining 5760 -> ratio 2:1:2
        assert!((resized[1] - 2304).abs() <= 1, "got {resized:?}");
        assert!((resized[2] - 1152).abs() <= 1, "got {resized:?}");
        assert!((resized[3] - 2304).abs() <= 1, "got {resized:?}");

        // Dragging back to original width restores exact start.
        let back = resize_column_proportional(&start, &mins, 0, 1440);
        assert_eq!(back, start);
    }

    #[test]
    fn resize_column_proportional_respects_min_widths_waterfilling() {
        let start = vec![1000, 300, 2700]; // total = 4000
        let mins = vec![216, 216, 216];
        // Make col 0 huge -> col 1 clamps to 216, col 2 absorbs the rest.
        let resized = resize_column_proportional(&start, &mins, 0, 3500);
        assert_eq!(resized.iter().sum::<i32>(), 4000);
        assert_eq!(resized[0], 3500);
        assert_eq!(resized[1], 216);
        assert_eq!(resized[2], 284);

        // Exceeding maximum possible width clamps target to total - sum(other mins).
        let maxed = resize_column_proportional(&start, &mins, 0, 9999);
        assert_eq!(maxed.iter().sum::<i32>(), 4000);
        assert_eq!(maxed[0], 4000 - 432);
        assert_eq!(maxed[1], 216);
        assert_eq!(maxed[2], 216);
    }

    #[test]
    fn resize_column_to_ratio_achieves_target_ratio_and_preserves_total() {
        let start = vec![1440, 720, 720]; // total = 2880, ratio 1:0.5:0.5
        let mins = vec![216; 3];
        let res = resize_column_to_ratio(&start, &mins, 0, 1, 1.0);
        assert_eq!(res.iter().sum::<i32>(), 2880);
        assert_eq!(res, vec![1152, 1152, 576]);
    }

    #[test]
    fn copy_formatters_ratio_and_absolute_and_proc_report() {
        let widths = vec![2160, 1080, 1620]; // 1.50in, 0.75in, 1.125in
        let labels = vec!["Subject ID".into(), "Age".into(), "列 3".into()];
        assert_eq!(
            format_copy_ratios(&widths, 0, CopyDelimiter::Space),
            "1 0.5 0.75"
        );
        assert_eq!(
            format_copy_ratios(&widths, 0, CopyDelimiter::Pipe),
            "1|0.5|0.75"
        );
        assert_eq!(
            format_copy_ratios(&widths, 0, CopyDelimiter::Comma),
            "1, 0.5, 0.75"
        );
        assert_eq!(
            format_copy_absolute(&widths, WidthUnit::Inches, CopyDelimiter::Space),
            "1.50in 0.75in 1.12in"
        );
        assert_eq!(
            format_copy_absolute(&widths, WidthUnit::Ratio, CopyDelimiter::Space),
            "1.50in 0.75in 1.12in"
        );
        assert_eq!(
            format_copy_absolute(&widths, WidthUnit::Percent, CopyDelimiter::Pipe),
            "44.4%|22.2%|33.3%"
        );
        let sas = format_copy_proc_report(&widths, &labels, WidthUnit::Inches);
        assert!(sas.contains("define col1 / style(column)=[cellwidth=1.50in]; /* Subject ID */"));
        assert!(sas.contains("define col2 / style(column)=[cellwidth=0.75in]; /* Age */"));
        assert!(sas.contains("define col3 / style(column)=[cellwidth=1.12in];"));
    }

    #[test]
    fn parse_column_input_handles_unit_and_explicit_suffix() {
        let widths = vec![1440, 1440, 1440]; // 4320 total (3.00in)
        let mins = vec![216; 3];
        let by_ratio = parse_column_input("0.5", &widths, &mins, 0, 1, WidthUnit::Ratio).unwrap();
        assert_eq!(by_ratio.iter().sum::<i32>(), 4320);
        let actual_ratio = by_ratio[1] as f64 / by_ratio[0] as f64;
        assert!((actual_ratio - 0.5).abs() < 0.01, "got {by_ratio:?}");

        let by_in = parse_column_input("1.5in", &widths, &mins, 0, 0, WidthUnit::Ratio).unwrap();
        assert_eq!(by_in[0], 2160);
        assert_eq!(by_in.iter().sum::<i32>(), 4320);

        let by_pct = parse_column_input("50%", &widths, &mins, 0, 2, WidthUnit::Inches).unwrap();
        assert_eq!(by_pct[2], 2160);
        assert_eq!(by_pct.iter().sum::<i32>(), 4320);

        let by_cm = parse_column_input("2.54cm", &widths, &mins, 0, 0, WidthUnit::Ratio).unwrap();
        assert!((by_cm[0] - 1440).abs() <= 1);

        assert!(parse_column_input("abc", &widths, &mins, 0, 1, WidthUnit::Inches).is_err());
        assert!(parse_column_input("-1", &widths, &mins, 0, 1, WidthUnit::Inches).is_err());
        assert!(parse_column_input("2", &widths, &mins, 0, 0, WidthUnit::Ratio).is_err());
    }

    #[test]
    fn extract_column_labels_prefers_ruled_single_span_headers_over_title_row() {
        let rtf = concat!(
            r"{\rtf1\ansi\deff0{\fonttbl{\f0 Times New Roman;}}",
            r"\paperw12240\paperh15840\margl720\margr720\margt720\margb720",
            // Row 0: sliver col (40 twips) + spanning title (cols 1..2) + page info (col 3)
            r"\trowd\cellx40\cellx7240\cellx10840\pard\intbl\fs18 \cell\pard\intbl Sponsor Name\cell\pard\intbl Page 1 of 387\cell\row",
            // Row 1: ruled single-span column headers
            r"\trowd\clbrdrb\brdrs\brdrw15\cellx40\clbrdrb\brdrs\brdrw15\cellx3640\clbrdrb\brdrs\brdrw15\cellx7240\clbrdrb\brdrs\brdrw15\cellx10840",
            r"\pard\intbl\fs18 \cell\pard\intbl USUBJID\cell\pard\intbl AEDECOD\cell\pard\intbl AESEV\cell\row",
            // Row 2: data row
            r"\trowd\cellx40\cellx3640\cellx7240\cellx10840\pard\intbl\fs18 \cell\pard\intbl 001\cell\pard\intbl Headache\cell\pard\intbl Mild\cell\row",
            r"}"
        );
        let doc = super::super::parser::RtfParser::new(rtf.as_bytes()).parse();
        let groups = extract_table_column_groups(&doc);
        assert_eq!(groups.len(), 1);
        let g = &groups[0];
        assert_eq!(g.col_count(), 4);
        assert_eq!(g.column_labels[1], "USUBJID");
        assert_eq!(g.column_labels[2], "AEDECOD");
        assert_eq!(g.column_labels[3], "AESEV");
        // Skip the 40-twip sliver column at index 0.
        assert_eq!(g.default_base_col(), 1);
    }

    #[test]
    fn clinical_listing_with_title_and_footnote_rows_extracts_exact_8_body_columns() {
        let rtf = concat!(
            r"{\rtf1\ansi\deff0{\fonttbl{\f0 Times New Roman;}}",
            r"\paperw15840\paperh12240\margl720\margr720\margt720\margb720",
            // Row 0: 2-col title + Page 1 of 387 with NON-body split (5600) and wider edge (14200)
            r"\trowd\cellx5600\cellx14200\pard\intbl\fs16 Doma Biopharmaceutical (Suzhou) Co., Ltd.\cell\pard\intbl Page 1 of 387\cell\row",
            // Row 1: 1-col title row
            r"\trowd\cellx13800\pard\intbl\fs16 Listing 16.2.8.1.3 Blood Chemistry Results\cell\row",
            // Row 2: 8-col ruled body header
            r"\trowd\clbrdrb\brdrs\brdrw15\cellx1440\clbrdrb\brdrs\brdrw15\cellx3240\clbrdrb\brdrs\brdrw15\cellx5040\clbrdrb\brdrs\brdrw15\cellx8280\clbrdrb\brdrs\brdrw15\cellx9720\clbrdrb\brdrs\brdrw15\cellx10980\clbrdrb\brdrs\brdrw15\cellx12360\clbrdrb\brdrs\brdrw15\cellx13680",
            r"\pard\intbl\fs16 Participant No.\cell\pard\intbl Visit\cell\pard\intbl Exam Date (Study Day)\cell\pard\intbl Lab Test Name\cell\pard\intbl Results(CHG)\cell\pard\intbl Reference Value\cell\pard\intbl Investigator's Judgement\cell\pard\intbl Description of Abnormal Results\cell\row",
            // Rows 3..12: 10 body data rows
            r"\trowd\cellx1440\cellx3240\cellx5040\cellx8280\cellx9720\cellx10980\cellx12360\cellx13680\pard\intbl\fs16 6102-001\cell\pard\intbl Screening\cell\pard\intbl 2025-02-11\cell\pard\intbl Albumin\cell\pard\intbl 43\cell\pard\intbl 34 - 45\cell\pard\intbl Normal\cell\pard\intbl \cell\row",
            r"\trowd\cellx1440\cellx3240\cellx5040\cellx8280\cellx9720\cellx10980\cellx12360\cellx13680\pard\intbl\fs16 6102-001\cell\pard\intbl Screening\cell\pard\intbl 2025-02-11\cell\pard\intbl Amylase\cell\pard\intbl 56\cell\pard\intbl 20 - 110\cell\pard\intbl Normal\cell\pard\intbl \cell\row",
            r"\trowd\cellx1440\cellx3240\cellx5040\cellx8280\cellx9720\cellx10980\cellx12360\cellx13680\pard\intbl\fs16 6102-001\cell\pard\intbl Screening\cell\pard\intbl 2025-02-11\cell\pard\intbl Calcium\cell\pard\intbl 2.32\cell\pard\intbl 2.15 - 2.55\cell\pard\intbl Normal\cell\pard\intbl \cell\row",
            // Row 6: 1-col footnote row
            r"\trowd\cellx14000\pard\intbl\fs16 Abbreviation: ND = Not Done\cell\row",
            r"}"
        );
        let doc = super::super::parser::RtfParser::new(rtf.as_bytes()).parse();
        let fonts = super::super::font::FontSet::load(&doc).unwrap();
        let groups = extract_table_column_groups(&doc);
        assert_eq!(groups.len(), 1);
        let g = &groups[0];
        assert_eq!(g.col_count(), 8, "expected 8 body columns, got {:?}", g.column_labels);
        assert_eq!(
            g.column_labels,
            vec![
                "Participant No.",
                "Visit",
                "Exam Date (Study Day)",
                "Lab Test Name",
                "Results(CHG)",
                "Reference Value",
                "Investigator's Judgement",
                "Description of Abnormal…",
            ]
        );
        assert_eq!(g.default_base_col(), 0);

        // Resizing body columns must NOT alter title (row 0) or footnote (row 6) widths.
        let new_widths = resize_column_proportional(&g.default_widths_twips, &g.min_widths_twips, 0, 2880);
        let ov = ColumnWidthOverrides::single(g.signature.clone(), new_widths);
        let pages = super::super::layout::layout_single_section(&doc, &fonts, 0, Some(&ov), 1);
        let rows = &pages[0].tables[0].rows;
        assert_eq!(rows.len(), 7);
        // Row 0 title/page edges unchanged (5600/20 = 280pt, 14200/20 = 710pt)
        assert!((rows[0].cells[0].width - 280.0).abs() < 1e-6);
        assert!((rows[0].cells[1].width - 430.0).abs() < 1e-6);
        // Row 2 body header col 0 resized to 2880/20 = 144pt
        assert!((rows[2].cells[0].width - 144.0).abs() < 1e-6);
        // Row 6 footnote unchanged (14000/20 = 700pt)
        assert!((rows[6].cells[0].width - 700.0).abs() < 1e-6);
    }
}
