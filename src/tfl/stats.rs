//! TFL 共享统计计算、格式化、分母组别解析与自然排序工具。

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use super::socpt::{DenomRecord, TableLang};

/// 连续型变量的描述性统计量（分位数采用 SAS 默认 `PCTLDEF=5`）。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ContinuousStats {
    pub n: usize,
    pub mean: Option<f64>,
    pub sd: Option<f64>,
    pub median: Option<f64>,
    pub q1: Option<f64>,
    pub q3: Option<f64>,
    pub min: Option<f64>,
    pub max: Option<f64>,
}

/// SAS 默认 `PCTLDEF=5`（经验分布函数平均）分位数计算。
fn percentile_pctldef5(sorted: &[f64], p: f64) -> Option<f64> {
    let n = sorted.len();
    if n == 0 {
        return None;
    }
    let np = (n as f64) * p;
    let j = np.floor() as usize;
    let g = np - j as f64;
    let val = if g == 0.0 {
        if j == 0 {
            sorted[0]
        } else if j >= n {
            sorted[n - 1]
        } else {
            (sorted[j - 1] + sorted[j]) / 2.0
        }
    } else {
        sorted[j.min(n - 1)]
    };
    Some(val)
}

impl ContinuousStats {
    pub fn compute(values: &[f64]) -> Self {
        let mut sorted: Vec<f64> = values.iter().copied().filter(|v| v.is_finite()).collect();
        let n = sorted.len();
        if n == 0 {
            return Self::default();
        }
        sorted.sort_by(f64::total_cmp);
        let sum: f64 = sorted.iter().sum();
        let mean = sum / n as f64;
        let sd = if n >= 2 {
            // 两遍方差法避免大均值小波动下的灾难性抵消。
            let ss: f64 = sorted.iter().map(|&x| {
                let d = x - mean;
                d * d
            }).sum();
            Some((ss / (n - 1) as f64).sqrt())
        } else {
            None
        };
        Self {
            n,
            mean: Some(mean),
            sd,
            median: percentile_pctldef5(&sorted, 0.50),
            q1: percentile_pctldef5(&sorted, 0.25),
            q3: percentile_pctldef5(&sorted, 0.75),
            min: Some(sorted[0]),
            max: Some(sorted[n - 1]),
        }
    }
}

/// 连续型变量汇总行版式。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ContinuousStatLayout {
    #[default]
    Compact4,
    Standard5,
    Minimal3,
}

impl ContinuousStatLayout {
    pub const ALL: [Self; 3] = [Self::Compact4, Self::Standard5, Self::Minimal3];

    pub fn index(self) -> usize {
        match self {
            Self::Compact4 => 0,
            Self::Standard5 => 1,
            Self::Minimal3 => 2,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Compact4 => "4行紧凑",
            Self::Standard5 => "5行标准",
            Self::Minimal3 => "3行精简",
        }
    }
}

/// 格式化浮点数，消除 `-0.0`（在指定小数位舍入为零时归正）。
pub fn format_num(val: f64, dec: usize) -> String {
    if !val.is_finite() {
        return "-".to_string();
    }
    let d = dec.min(4);
    let threshold = 0.5 * 10f64.powi(-(d as i32));
    let clean = if val.abs() < threshold { 0.0 } else { val };
    format!("{clean:.d$}")
}

/// 返回连续型变量各统计行的标签。
pub fn continuous_row_labels(layout: ContinuousStatLayout, lang: TableLang) -> Vec<&'static str> {
    match (layout, lang) {
        (ContinuousStatLayout::Compact4, TableLang::Chinese) => {
            vec!["n", "均值 (标准差)", "中位数 (Q1, Q3)", "最小值, 最大值"]
        }
        (ContinuousStatLayout::Compact4, TableLang::English) => {
            vec!["n", "Mean (SD)", "Median (Q1, Q3)", "Min, Max"]
        }
        (ContinuousStatLayout::Standard5, TableLang::Chinese) => {
            vec!["n", "均值 (标准差)", "中位数", "Q1, Q3", "最小值, 最大值"]
        }
        (ContinuousStatLayout::Standard5, TableLang::English) => {
            vec!["n", "Mean (SD)", "Median", "Q1, Q3", "Min, Max"]
        }
        (ContinuousStatLayout::Minimal3, TableLang::Chinese) => {
            vec!["n", "均值 (标准差)", "中位数 (最小值, 最大值)"]
        }
        (ContinuousStatLayout::Minimal3, TableLang::English) => {
            vec!["n", "Mean (SD)", "Median (Min, Max)"]
        }
    }
}

/// 格式化连续型变量各统计行值。
///
/// 当 `std_precision == true` 时遵循临床统计惯例：`Min/Max = d`，`Mean/Median/Q1/Q3 = d+1`，`SD = d+2`（各上限 4）。
pub fn format_continuous_rows(
    stats: &ContinuousStats,
    layout: ContinuousStatLayout,
    num_decimals: usize,
    std_precision: bool,
) -> Vec<String> {
    let base_d = num_decimals.min(4);
    let (mm_d, mid_d, sd_d) = if std_precision {
        (base_d, (base_d + 1).min(4), (base_d + 2).min(4))
    } else {
        (base_d, base_d, base_d)
    };

    if stats.n == 0 {
        let len = match layout {
            ContinuousStatLayout::Compact4 => 4,
            ContinuousStatLayout::Standard5 => 5,
            ContinuousStatLayout::Minimal3 => 3,
        };
        let mut out = vec!["-".to_string(); len];
        out[0] = "0".to_string();
        return out;
    }

    let n_s = stats.n.to_string();
    let mean_s = stats.mean.map(|v| format_num(v, mid_d)).unwrap_or_else(|| "-".into());
    let sd_s = stats.sd.map(|v| format_num(v, sd_d)).unwrap_or_else(|| "-".into());
    let med_s = stats.median.map(|v| format_num(v, mid_d)).unwrap_or_else(|| "-".into());
    let q1_s = stats.q1.map(|v| format_num(v, mid_d)).unwrap_or_else(|| "-".into());
    let q3_s = stats.q3.map(|v| format_num(v, mid_d)).unwrap_or_else(|| "-".into());
    let min_s = stats.min.map(|v| format_num(v, mm_d)).unwrap_or_else(|| "-".into());
    let max_s = stats.max.map(|v| format_num(v, mm_d)).unwrap_or_else(|| "-".into());

    match layout {
        ContinuousStatLayout::Compact4 => vec![
            n_s,
            format!("{mean_s} ({sd_s})"),
            format!("{med_s} ({q1_s}, {q3_s})"),
            format!("{min_s}, {max_s}"),
        ],
        ContinuousStatLayout::Standard5 => vec![
            n_s,
            format!("{mean_s} ({sd_s})"),
            med_s,
            format!("{q1_s}, {q3_s}"),
            format!("{min_s}, {max_s}"),
        ],
        ContinuousStatLayout::Minimal3 => vec![
            n_s,
            format!("{mean_s} ({sd_s})"),
            format!("{med_s} ({min_s}, {max_s})"),
        ],
    }
}

// ---------- 共享分母组别解析 ----------

#[derive(Clone, Debug, PartialEq, Eq)]
struct ArmKey {
    num_bits: Option<u64>,
    num_text: String,
    label: String,
}

impl ArmKey {
    fn from_values(trt_num: Option<f64>, trt_num_text: &str, trt_label: &str) -> Self {
        let parsed = trt_num
            .filter(|v| v.is_finite())
            .or_else(|| trt_num_text.trim().parse::<f64>().ok().filter(|v| v.is_finite()));
        let num_bits = parsed.map(|v| (if v == 0.0 { 0.0 } else { v }).to_bits());
        Self {
            num_bits,
            num_text: trt_num_text.trim().to_string(),
            label: trt_label.trim().to_string(),
        }
    }

    fn sort_cmp(&self, other: &Self) -> Ordering {
        match (self.num_bits, other.num_bits) {
            (Some(a), Some(b)) => f64::from_bits(a)
                .total_cmp(&f64::from_bits(b))
                .then_with(|| self.label.to_ascii_lowercase().cmp(&other.label.to_ascii_lowercase())),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => self
                .num_text
                .to_ascii_lowercase()
                .cmp(&other.num_text.to_ascii_lowercase())
                .then_with(|| self.label.to_ascii_lowercase().cmp(&other.label.to_ascii_lowercase())),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedArm {
    pub label: String,
    pub n_denom: usize,
    pub is_total: bool,
}

#[derive(Clone, Debug)]
pub struct ResolvedDenom {
    pub arms: Vec<ResolvedArm>,
    pub real_arm_count: usize,
    pub total_n: usize,
    pub total_arm_idx: Option<usize>,
    pub subj_to_arm: HashMap<String, usize>,
    pub sorted_lookup: HashMap<(Option<u64>, String, String), usize>,
    pub all_denom_subjects: HashSet<String>,
}

/// 按 `trt_num` 数值升序解析分母治疗组并去重受试者。
pub fn resolve_denom_arms(
    denom: &[DenomRecord],
    include_total: bool,
    lang: TableLang,
) -> Result<ResolvedDenom, String> {
    let mut arm_subjects: Vec<(ArmKey, HashSet<String>)> = Vec::new();
    let mut arm_lookup: HashMap<(Option<u64>, String, String), usize> = HashMap::new();
    let mut all_denom_subjects: HashSet<String> = HashSet::new();

    for rec in denom {
        let subj = rec.usubjid.trim();
        if subj.is_empty() {
            continue;
        }
        let label = rec.trt_label.trim();
        let num_text = rec.trt_num_text.trim();
        if label.is_empty() && num_text.is_empty() && rec.trt_num.is_none() {
            continue;
        }
        let display_label = if !label.is_empty() {
            label.to_string()
        } else if !num_text.is_empty() {
            num_text.to_string()
        } else {
            rec.trt_num.map(|v| format!("{v}")).unwrap_or_default()
        };
        let key = ArmKey::from_values(rec.trt_num, num_text, &display_label);
        let lk = (key.num_bits, key.num_text.clone(), key.label.clone());
        let idx = *arm_lookup.entry(lk).or_insert_with(|| {
            let i = arm_subjects.len();
            arm_subjects.push((key, HashSet::new()));
            i
        });
        arm_subjects[idx].1.insert(subj.to_string());
        all_denom_subjects.insert(subj.to_string());
    }

    if arm_subjects.is_empty() || all_denom_subjects.is_empty() {
        return Err("分母表中未找到有效的受试者与治疗组记录，请检查表名、筛选条件和变量映射".into());
    }

    let mut order: Vec<usize> = (0..arm_subjects.len()).collect();
    order.sort_by(|&a, &b| arm_subjects[a].0.sort_cmp(&arm_subjects[b].0));

    let mut arms = Vec::with_capacity(order.len() + usize::from(include_total));
    let mut sorted_lookup = HashMap::new();
    let mut subj_to_arm = HashMap::new();

    for (new_idx, old_idx) in order.into_iter().enumerate() {
        let (key, subjs) = &arm_subjects[old_idx];
        sorted_lookup.insert((key.num_bits, key.num_text.clone(), key.label.clone()), new_idx);
        for s in subjs {
            subj_to_arm.entry(s.clone()).or_insert(new_idx);
        }
        arms.push(ResolvedArm {
            label: key.label.clone(),
            n_denom: subjs.len(),
            is_total: false,
        });
    }

    let real_arm_count = arms.len();
    let total_n = all_denom_subjects.len();
    let total_arm_idx = if include_total {
        let idx = arms.len();
        arms.push(ResolvedArm {
            label: match lang {
                TableLang::Chinese => "合计".into(),
                TableLang::English => "Total".into(),
            },
            n_denom: total_n,
            is_total: true,
        });
        Some(idx)
    } else {
        None
    };

    Ok(ResolvedDenom {
        arms,
        real_arm_count,
        total_n,
        total_arm_idx,
        subj_to_arm,
        sorted_lookup,
        all_denom_subjects,
    })
}

/// 将单条记录匹配到治疗组下标；优先使用记录自身组别，否则按 `usubjid` 回查分母表。
pub fn match_record_arm(
    resolved: &ResolvedDenom,
    usubjid: &str,
    trt_num: Option<f64>,
    trt_num_text: &str,
    trt_label: &str,
    restrict_to_denom: bool,
) -> Option<usize> {
    let subj = usubjid.trim();
    if subj.is_empty() {
        return None;
    }
    let has_rec_trt = !trt_label.trim().is_empty() || !trt_num_text.trim().is_empty() || trt_num.is_some();
    if has_rec_trt {
        if restrict_to_denom && !resolved.all_denom_subjects.contains(subj) {
            return None;
        }
        let display_label = if !trt_label.trim().is_empty() {
            trt_label.trim().to_string()
        } else if !trt_num_text.trim().is_empty() {
            trt_num_text.trim().to_string()
        } else {
            trt_num.map(|v| format!("{v}")).unwrap_or_default()
        };
        let key = ArmKey::from_values(trt_num, trt_num_text.trim(), &display_label);
        let lk = (key.num_bits, key.num_text, key.label);
        resolved.sorted_lookup.get(&lk).copied()
    } else {
        resolved.subj_to_arm.get(subj).copied()
    }
}

pub(super) fn opt_num_bits(num: Option<f64>, text: &str) -> Option<u64> {
    num.filter(|v| v.is_finite())
        .or_else(|| text.trim().parse::<f64>().ok().filter(|v| v.is_finite()))
        .map(|v| (if v == 0.0 { 0.0 } else { v }).to_bits())
}

pub(super) fn cmp_num_then_text(
    a_num: Option<u64>,
    a_name: &str,
    b_num: Option<u64>,
    b_name: &str,
) -> Ordering {
    match (a_num, b_num) {
        (Some(a), Some(b)) => f64::from_bits(a)
            .total_cmp(&f64::from_bits(b))
            .then_with(|| natural_cmp(a_name, b_name)),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => natural_cmp(a_name, b_name),
    }
}

// ---------- 自然排序 ----------

fn range_prefix_rank(s: &str) -> u8 {
    let t = s.trim();
    if t.starts_with('<') || t.starts_with('≤') || t.starts_with('＜') {
        0
    } else if t.starts_with('>') || t.starts_with('≥') || t.starts_with('＞') {
        2
    } else {
        1
    }
}

/// 自然排序：`<` / `<=` 优先于普通项和 `>` / `>=`，连续数字段按数值比较。
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let ra = range_prefix_rank(a);
    let rb = range_prefix_rank(b);
    if ra != rb {
        return ra.cmp(&rb);
    }

    let mut ia = a.trim().chars().peekable();
    let mut ib = b.trim().chars().peekable();

    loop {
        match (ia.peek().copied(), ib.peek().copied()) {
            (None, None) => return a.cmp(b),
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(ca), Some(cb)) if ca.is_ascii_digit() && cb.is_ascii_digit() => {
                let mut sa = String::new();
                while let Some(&c) = ia.peek() {
                    if c.is_ascii_digit() {
                        sa.push(c);
                        ia.next();
                    } else {
                        break;
                    }
                }
                let mut sb = String::new();
                while let Some(&c) = ib.peek() {
                    if c.is_ascii_digit() {
                        sb.push(c);
                        ib.next();
                    } else {
                        break;
                    }
                }
                let trim_a = sa.trim_start_matches('0');
                let trim_b = sb.trim_start_matches('0');
                let cmp = trim_a
                    .len()
                    .cmp(&trim_b.len())
                    .then_with(|| trim_a.cmp(trim_b))
                    .then_with(|| sa.len().cmp(&sb.len()));
                if cmp != Ordering::Equal {
                    return cmp;
                }
            }
            (Some(ca), Some(cb)) => {
                ia.next();
                ib.next();
                let la = ca.to_lowercase().next().unwrap_or(ca);
                let lb = cb.to_lowercase().next().unwrap_or(cb);
                let cmp = la.cmp(&lb);
                if cmp != Ordering::Equal {
                    return cmp;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn continuous_stats_matches_sas_pctldef5() {
        let s0 = ContinuousStats::compute(&[]);
        assert_eq!(s0.n, 0);
        assert!(s0.mean.is_none());
        assert_eq!(
            format_continuous_rows(&s0, ContinuousStatLayout::Compact4, 1, false),
            vec!["0", "-", "-", "-"]
        );

        let s1 = ContinuousStats::compute(&[42.0, f64::NAN, f64::INFINITY]);
        assert_eq!(s1.n, 1);
        assert_eq!(s1.mean, Some(42.0));
        assert!(s1.sd.is_none());
        assert_eq!(
            format_continuous_rows(&s1, ContinuousStatLayout::Minimal3, 1, false),
            vec!["1", "42.0 (-)", "42.0 (42.0, 42.0)"]
        );

        let s2 = ContinuousStats::compute(&[10.0, 20.0]);
        assert_eq!(s2.q1, Some(10.0));
        assert_eq!(s2.median, Some(15.0));
        assert_eq!(s2.q3, Some(20.0));
        assert!((s2.sd.unwrap() - (50.0f64).sqrt()).abs() < 1e-12);

        let s4 = ContinuousStats::compute(&[1.0, 2.0, 3.0, 4.0]);
        assert_eq!(s4.q1, Some(1.5));
        assert_eq!(s4.median, Some(2.5));
        assert_eq!(s4.q3, Some(3.5));

        let s5 = ContinuousStats::compute(&[5.0, 1.0, 4.0, 2.0, 3.0]);
        assert_eq!(s5.q1, Some(2.0));
        assert_eq!(s5.median, Some(3.0));
        assert_eq!(s5.q3, Some(4.0));
        assert_eq!(s5.min, Some(1.0));
        assert_eq!(s5.max, Some(5.0));
    }

    #[test]
    fn format_num_eliminates_negative_zero_and_supports_std_precision() {
        assert_eq!(format_num(-0.0, 1), "0.0");
        assert_eq!(format_num(-0.004, 1), "0.0");
        assert_eq!(format_num(-0.06, 1), "-0.1");

        let stats = ContinuousStats::compute(&[1.0, 2.0, 3.0, 4.0]);
        let rows = format_continuous_rows(&stats, ContinuousStatLayout::Standard5, 1, true);
        assert_eq!(rows[0], "4");
        assert_eq!(rows[1], "2.50 (1.291)"); // mean: d+1=2, sd: d+2=3
        assert_eq!(rows[2], "2.50");
        assert_eq!(rows[3], "1.50, 3.50");
        assert_eq!(rows[4], "1.0, 4.0"); // min/max: d=1
    }

    #[test]
    fn natural_cmp_orders_ranges_and_numbers() {
        let mut items = vec![">=65", "18-64", "<18", "Week 10", "Week 2", "10", "2"];
        items.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(items, vec!["<18", "2", "10", "18-64", "Week 2", "Week 10", ">=65"]);
    }
}
