use std::borrow::Cow;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt::Write as _;
use std::ops::Range;
use std::sync::Arc;

use super::sas_format::SasFormat;

#[derive(Clone, Debug, PartialEq)]
pub enum Cell {
    Number(f64),
    Text(Box<str>),
    #[allow(dead_code)]
    Bytes(Box<[u8]>),
    Missing(Option<char>),
}

impl Cell {
    pub fn number(value: f64) -> Self {
        if value.is_nan() {
            Self::Missing(None)
        } else {
            Self::Number(value)
        }
    }

    pub fn display(&self) -> String {
        match self {
            Self::Number(value) => value.to_string(),
            Self::Text(value) => value.to_string(),
            Self::Bytes(bytes) => {
                let mut hex = String::from("0x");
                for byte in bytes {
                    let _ = write!(hex, "{byte:02X}");
                }
                hex
            }
            Self::Missing(Some(tag)) => format!(".{tag}"),
            Self::Missing(None) => ".".into(),
        }
    }

    #[allow(dead_code)]
    pub fn kind_label(&self) -> &'static str {
        match self {
            Self::Number(_) => "数值",
            Self::Text(_) => "文本",
            Self::Bytes(_) => "原始字节",
            Self::Missing(Some(_)) => "特殊缺失值",
            Self::Missing(None) => "缺失值",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DatasetMetadata {
    pub name: String,
    pub label: String,
    pub row_count: u64,
    pub column_count: usize,
    pub row_length: u64,
    pub compression: String,
    pub created: String,
    pub modified: String,
    pub encoding: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ColumnMeta {
    pub name: String,
    pub is_numeric: bool,
    pub length: u32,
    pub label: String,
    pub format: String,
    pub varnum: usize,
}

#[derive(Clone, Debug, Default)]
pub struct Dataset {
    #[allow(dead_code)]
    pub lib: String,
    #[allow(dead_code)]
    pub name: String,
    pub metadata: Option<DatasetMetadata>,
    pub variables: Vec<ColumnMeta>,
    pub names: Vec<String>,
    pub formats: Vec<Option<SasFormat>>,
    /// SAS 服务端返回的格式化文本（按列存储；仅对自定义或本地未覆盖的格式列填充）。
    pub formatted_columns: Vec<Option<Vec<Box<str>>>>,
    pub columns: Vec<Vec<Cell>>,
    pub rows: usize,
}

impl Dataset {
    #[allow(dead_code)]
    pub fn qualified_name(&self) -> String {
        if self.lib.is_empty() {
            self.name.clone()
        } else {
            format!("{}.{}", self.lib, self.name)
        }
    }

    pub fn formatted_cell(&self, col_ix: usize, row_ix: usize) -> Option<&str> {
        self.formatted_columns
            .get(col_ix)
            .and_then(Option::as_deref)
            .and_then(|col| col.get(row_ix))
            .map(Box::as_ref)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct CompareRequest {
    pub base_lib: String,
    pub base_name: String,
    pub comp_lib: String,
    pub comp_name: String,
    pub keys: Vec<String>,
    pub tolerance: f64,
}

impl CompareRequest {
    pub fn base_label(&self) -> String {
        format!("{}.{}", self.base_lib, self.base_name)
    }

    pub fn comp_label(&self) -> String {
        format!("{}.{}", self.comp_lib, self.comp_name)
    }

    pub fn same_pair(&self, other: &Self) -> bool {
        self.base_lib.eq_ignore_ascii_case(&other.base_lib)
            && self.base_name.eq_ignore_ascii_case(&other.base_name)
            && self.comp_lib.eq_ignore_ascii_case(&other.comp_lib)
            && self.comp_name.eq_ignore_ascii_case(&other.comp_name)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColumnDiff {
    Same,
    Changed,
    LeftOnly,
    RightOnly,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowDiff {
    Same,
    Changed,
    LeftOnly,
    RightOnly,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CellDiff {
    Same,
    Changed,
    LeftOnly,
    RightOnly,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DiffViewMode {
    #[default]
    Unified,
    Split,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GridPane {
    Unified,
    SplitLeft,
    SplitRight,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AlignedRow {
    pub left: Option<usize>,
    pub right: Option<usize>,
    pub diff: RowDiff,
}

#[derive(Clone, Debug)]
pub struct AlignedColumn {
    pub name: String,
    pub left: Option<usize>,
    pub right: Option<usize>,
    pub diff: ColumnDiff,
    pub changed_cells: usize,
}

fn hash_cell(cell: &Cell, state: &mut impl std::hash::Hasher) {
    use std::hash::Hash as _;
    match cell {
        Cell::Number(v) => {
            0u8.hash(state);
            let bits = if *v == 0.0 {
                0.0_f64.to_bits()
            } else {
                v.to_bits()
            };
            bits.hash(state);
        }
        Cell::Text(s) => {
            1u8.hash(state);
            s.hash(state);
        }
        Cell::Bytes(b) => {
            2u8.hash(state);
            b.hash(state);
        }
        Cell::Missing(t) => {
            3u8.hash(state);
            t.hash(state);
        }
    }
}

pub fn parse_numeric_tolerance(raw: &str) -> Result<f64, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(0.0);
    }
    let value = trimmed
        .parse::<f64>()
        .map_err(|_| "请输入有效数字（如 0.000001 或 1e-6）")?;
    if !value.is_finite() {
        return Err("精度必须是有限数值");
    }
    if value < 0.0 {
        return Err("精度不能为负数");
    }
    Ok(value)
}

pub fn cells_equal(left: &Cell, right: &Cell, tolerance: f64) -> bool {
    match (left, right) {
        (Cell::Number(a), Cell::Number(b)) => {
            a == b || (tolerance > 0.0 && a.is_finite() && b.is_finite() && (a - b).abs() < tolerance)
        }
        _ => left == right,
    }
}

fn rows_equal_on(
    left: &Dataset,
    right: &Dataset,
    lr: usize,
    rr: usize,
    shared_cols: &[(usize, usize)],
    tolerance: f64,
) -> bool {
    shared_cols
        .iter()
        .all(|&(lc, rc)| cells_equal(&left.columns[lc][lr], &right.columns[rc][rr], tolerance))
}

fn row_similarity_on(
    left: &Dataset,
    right: &Dataset,
    lr: usize,
    rr: usize,
    shared_cols: &[(usize, usize)],
    tolerance: f64,
) -> usize {
    shared_cols
        .iter()
        .filter(|&&(lc, rc)| cells_equal(&left.columns[lc][lr], &right.columns[rc][rr], tolerance))
        .count()
}

struct RowKey<'a> {
    data: &'a Dataset,
    columns: &'a [usize],
    row: usize,
}

impl RowKey<'_> {
    fn cells(&self) -> impl Iterator<Item = &Cell> {
        self.columns.iter().map(|&col| &self.data.columns[col][self.row])
    }

    fn has_missing(&self) -> bool {
        self.cells().any(|cell| match cell {
            Cell::Missing(_) => true,
            Cell::Text(text) => text.is_empty(),
            Cell::Bytes(bytes) => bytes.is_empty(),
            Cell::Number(_) => false,
        })
    }
}

impl std::hash::Hash for RowKey<'_> {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        for cell in self.cells() {
            hash_cell(cell, state);
        }
    }
}

impl PartialEq for RowKey<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.cells().eq(other.cells())
    }
}

impl Eq for RowKey<'_> {}

fn assign_canonical_row_ids(
    left: &Dataset,
    right: &Dataset,
    shared_cols: &[(usize, usize)],
    left_range: Range<usize>,
    right_range: Range<usize>,
) -> (Vec<u32>, Vec<u32>) {
    let (lc, rc): (Vec<_>, Vec<_>) = shared_cols.iter().copied().unzip();
    let mut ids = HashMap::with_capacity(left_range.len());
    let left_ids = left_range
        .map(|row| {
            let next = ids.len() as u32;
            *ids.entry(RowKey {
                data: left,
                columns: &lc,
                row,
            })
            .or_insert(next)
        })
        .collect();
    let right_ids = right_range
        .map(|row| {
            ids.get(&RowKey {
                data: right,
                columns: &rc,
                row,
            })
            .copied()
            .unwrap_or(u32::MAX)
        })
        .collect();
    (left_ids, right_ids)
}

fn patience_anchors(
    left_ids: &[u32],
    right_ids: &[u32],
    l_range: Range<usize>,
    r_range: Range<usize>,
) -> Vec<(usize, usize)> {
    let mut left_pos: HashMap<u32, Option<usize>> = HashMap::new();
    for li in l_range {
        let id = left_ids[li];
        left_pos
            .entry(id)
            .and_modify(|slot| *slot = None)
            .or_insert(Some(li));
    }

    let mut right_pos: HashMap<u32, Option<usize>> = HashMap::new();
    for ri in r_range {
        let id = right_ids[ri];
        if matches!(left_pos.get(&id), Some(Some(_))) {
            right_pos
                .entry(id)
                .and_modify(|slot| *slot = None)
                .or_insert(Some(ri));
        }
    }

    let mut pairs: Vec<(usize, usize)> = right_pos
        .into_iter()
        .filter_map(|(id, r_opt)| {
            let ri = r_opt?;
            let li = (*left_pos.get(&id)?)?;
            Some((li, ri))
        })
        .collect();
    if pairs.is_empty() {
        return Vec::new();
    }
    pairs.sort_unstable_by_key(|&(li, _)| li);

    let k = pairs.len();
    let mut tails: Vec<usize> = Vec::with_capacity(k);
    let mut prev: Vec<Option<usize>> = vec![None; k];
    for i in 0..k {
        let r = pairs[i].1;
        let pos = tails.partition_point(|&idx| pairs[idx].1 < r);
        if pos > 0 {
            prev[i] = Some(tails[pos - 1]);
        }
        if pos == tails.len() {
            tails.push(i);
        } else {
            tails[pos] = i;
        }
    }

    let mut anchors = Vec::with_capacity(tails.len());
    let mut cur = tails.last().copied();
    while let Some(idx) = cur {
        anchors.push(pairs[idx]);
        cur = prev[idx];
    }
    anchors.reverse();
    anchors
}

fn myers_matches(
    l_range: Range<usize>,
    r_range: Range<usize>,
    max_d: usize,
    eq: &impl Fn(usize, usize) -> bool,
) -> Vec<(usize, usize)> {
    let l0 = l_range.start;
    let r0 = r_range.start;
    let l_len = l_range.len();
    let r_len = r_range.len();
    if l_len == 0 || r_len == 0 {
        return Vec::new();
    }
    let limit = max_d.min(l_len + r_len);
    let offset = limit;
    let mut v = vec![0usize; 2 * limit + 1];
    let mut trace: Vec<Vec<usize>> = Vec::new();
    let mut found_d: Option<usize> = None;

    'outer: for d in 0..=limit {
        if d > 0 {
            let prev_len = d - 1;
            trace.push(v[offset - prev_len..=offset + prev_len].to_vec());
        } else {
            trace.push(Vec::new());
        }
        let d_i = d as isize;
        let mut k = -d_i;
        while k <= d_i {
            let k_idx = (offset as isize + k) as usize;
            let mut x = if d == 0 {
                0
            } else if k == -d_i || (k != d_i && v[k_idx - 1] < v[k_idx + 1]) {
                v[k_idx + 1]
            } else {
                v[k_idx - 1] + 1
            };
            let mut y = (x as isize - k) as usize;
            while x < l_len && y < r_len && eq(l0 + x, r0 + y) {
                x += 1;
                y += 1;
            }
            v[k_idx] = x;
            if x >= l_len && y >= r_len {
                found_d = Some(d);
                break 'outer;
            }
            k += 2;
        }
    }

    let Some(found_d) = found_d else {
        return Vec::new();
    };

    let mut matches = Vec::new();
    let mut x = l_len;
    let mut y = r_len;
    for d in (1..=found_d).rev() {
        let v_prev = &trace[d];
        let prev_center = (d - 1) as isize;
        let d_i = d as isize;
        let k = x as isize - y as isize;
        let prev_k = if k == -d_i
            || (k != d_i
                && v_prev[(k - 1 + prev_center) as usize]
                    < v_prev[(k + 1 + prev_center) as usize])
        {
            k + 1
        } else {
            k - 1
        };
        let prev_x = v_prev[(prev_k + prev_center) as usize];
        let prev_y = (prev_x as isize - prev_k) as usize;
        while x > prev_x && y > prev_y {
            x -= 1;
            y -= 1;
            matches.push((l0 + x, r0 + y));
        }
        x = prev_x;
        y = prev_y;
    }
    while x > 0 && y > 0 {
        x -= 1;
        y -= 1;
        matches.push((l0 + x, r0 + y));
    }
    matches.reverse();
    matches
}

fn pair_unmatched_hunk(
    left: &Dataset,
    right: &Dataset,
    shared_cols: &[(usize, usize)],
    tolerance: f64,
    l_range: Range<usize>,
    r_range: Range<usize>,
    out: &mut Vec<AlignedRow>,
) {
    let l0 = l_range.start;
    let r0 = r_range.start;
    let m = l_range.len();
    let n = r_range.len();

    if m == 0 {
        for r in r_range {
            out.push(AlignedRow {
                left: None,
                right: Some(r),
                diff: RowDiff::RightOnly,
            });
        }
        return;
    }
    if n == 0 {
        for l in l_range {
            out.push(AlignedRow {
                left: Some(l),
                right: None,
                diff: RowDiff::LeftOnly,
            });
        }
        return;
    }
    let paired = |lr, rr| AlignedRow {
        left: Some(lr),
        right: Some(rr),
        diff: if rows_equal_on(left, right, lr, rr, shared_cols, tolerance) {
            RowDiff::Same
        } else {
            RowDiff::Changed
        },
    };
    if m == n || m.saturating_mul(n) > 4096 {
        let common = m.min(n);
        for i in 0..common {
            out.push(paired(l0 + i, r0 + i));
        }
        for i in common..m {
            out.push(AlignedRow {
                left: Some(l0 + i),
                right: None,
                diff: RowDiff::LeftOnly,
            });
        }
        for j in common..n {
            out.push(AlignedRow {
                left: None,
                right: Some(r0 + j),
                diff: RowDiff::RightOnly,
            });
        }
        return;
    }

    let neg_inf = i64::MIN / 4;
    let cols = n + 1;
    let mut dp = vec![neg_inf; (m + 1) * cols];
    if m > n {
        for i in 0..=m {
            dp[i * cols + n] = 0;
        }
        for i in (0..m).rev() {
            for j in (0..n).rev() {
                if m - i < n - j {
                    continue;
                }
                let sim =
                    row_similarity_on(left, right, l0 + i, r0 + j, shared_cols, tolerance) as i64;
                let pair_score = sim + dp[(i + 1) * cols + (j + 1)];
                let skip_score = if m - (i + 1) >= n - j {
                    dp[(i + 1) * cols + j]
                } else {
                    neg_inf
                };
                dp[i * cols + j] = pair_score.max(skip_score);
            }
        }
        let mut i = 0;
        let mut j = 0;
        while i < m && j < n {
            let sim = row_similarity_on(left, right, l0 + i, r0 + j, shared_cols, tolerance) as i64;
            let pair_score = sim + dp[(i + 1) * cols + (j + 1)];
            let skip_score = if m - (i + 1) >= n - j {
                dp[(i + 1) * cols + j]
            } else {
                neg_inf
            };
            if pair_score >= skip_score {
                out.push(paired(l0 + i, r0 + j));
                i += 1;
                j += 1;
            } else {
                out.push(AlignedRow {
                    left: Some(l0 + i),
                    right: None,
                    diff: RowDiff::LeftOnly,
                });
                i += 1;
            }
        }
        while i < m {
            out.push(AlignedRow {
                left: Some(l0 + i),
                right: None,
                diff: RowDiff::LeftOnly,
            });
            i += 1;
        }
    } else {
        for j in 0..=n {
            dp[m * cols + j] = 0;
        }
        for i in (0..m).rev() {
            for j in (0..n).rev() {
                if n - j < m - i {
                    continue;
                }
                let sim =
                    row_similarity_on(left, right, l0 + i, r0 + j, shared_cols, tolerance) as i64;
                let pair_score = sim + dp[(i + 1) * cols + (j + 1)];
                let skip_score = if n - (j + 1) >= m - i {
                    dp[i * cols + (j + 1)]
                } else {
                    neg_inf
                };
                dp[i * cols + j] = pair_score.max(skip_score);
            }
        }
        let mut i = 0;
        let mut j = 0;
        while i < m && j < n {
            let sim = row_similarity_on(left, right, l0 + i, r0 + j, shared_cols, tolerance) as i64;
            let pair_score = sim + dp[(i + 1) * cols + (j + 1)];
            let skip_score = if n - (j + 1) >= m - i {
                dp[i * cols + (j + 1)]
            } else {
                neg_inf
            };
            if pair_score >= skip_score {
                out.push(paired(l0 + i, r0 + j));
                i += 1;
                j += 1;
            } else {
                out.push(AlignedRow {
                    left: None,
                    right: Some(r0 + j),
                    diff: RowDiff::RightOnly,
                });
                j += 1;
            }
        }
        while j < n {
            out.push(AlignedRow {
                left: None,
                right: Some(r0 + j),
                diff: RowDiff::RightOnly,
            });
            j += 1;
        }
    }
}

fn align_rows(
    left: &Dataset,
    right: &Dataset,
    shared_cols: &[(usize, usize)],
    tolerance: f64,
) -> Vec<AlignedRow> {
    if left.rows == 0 {
        return (0..right.rows)
            .map(|r| AlignedRow {
                left: None,
                right: Some(r),
                diff: RowDiff::RightOnly,
            })
            .collect();
    }
    if right.rows == 0 {
        return (0..left.rows)
            .map(|l| AlignedRow {
                left: Some(l),
                right: None,
                diff: RowDiff::LeftOnly,
            })
            .collect();
    }
    if shared_cols.is_empty() {
        let common = left.rows.min(right.rows);
        let mut out = Vec::with_capacity(left.rows.max(right.rows));
        for i in 0..common {
            out.push(AlignedRow {
                left: Some(i),
                right: Some(i),
                diff: RowDiff::Same,
            });
        }
        for l in common..left.rows {
            out.push(AlignedRow {
                left: Some(l),
                right: None,
                diff: RowDiff::LeftOnly,
            });
        }
        for r in common..right.rows {
            out.push(AlignedRow {
                left: None,
                right: Some(r),
                diff: RowDiff::RightOnly,
            });
        }
        return out;
    }

    let common = left.rows.min(right.rows);
    let prefix = (0..common)
        .take_while(|&i| rows_equal_on(left, right, i, i, shared_cols, tolerance))
        .count();
    let suffix = (0..common - prefix)
        .take_while(|&i| {
            rows_equal_on(
                left,
                right,
                left.rows - 1 - i,
                right.rows - 1 - i,
                shared_cols,
                tolerance,
            )
        })
        .count();
    let left_end = left.rows - suffix;
    let right_end = right.rows - suffix;
    let ids = (tolerance == 0.0
        && prefix < left_end
        && prefix < right_end
        && left_end - prefix <= u32::MAX as usize)
        .then(|| {
            assign_canonical_row_ids(left, right, shared_cols, prefix..left_end, prefix..right_end)
        });
    let eq = |lr: usize, rr: usize| -> bool {
        if let Some((left_ids, right_ids)) = &ids {
            left_ids[lr - prefix] == right_ids[rr - prefix]
        } else {
            rows_equal_on(left, right, lr, rr, shared_cols, tolerance)
        }
    };

    enum Work {
        Range(Range<usize>, Range<usize>, bool),
        Same(usize, usize),
        Hunk(Range<usize>, Range<usize>),
    }

    let mut stack = vec![Work::Range(prefix..left_end, prefix..right_end, true)];
    let mut out = Vec::with_capacity(left.rows.max(right.rows));
    out.extend((0..prefix).map(|i| AlignedRow {
        left: Some(i),
        right: Some(i),
        diff: RowDiff::Same,
    }));

    while let Some(item) = stack.pop() {
        match item {
            Work::Same(lr, rr) => out.push(AlignedRow {
                left: Some(lr),
                right: Some(rr),
                diff: RowDiff::Same,
            }),
            Work::Hunk(l_range, r_range) => {
                pair_unmatched_hunk(left, right, shared_cols, tolerance, l_range, r_range, &mut out);
            }
            Work::Range(mut l_range, mut r_range, try_patience) => {
                while l_range.start < l_range.end
                    && r_range.start < r_range.end
                    && eq(l_range.start, r_range.start)
                {
                    out.push(AlignedRow {
                        left: Some(l_range.start),
                        right: Some(r_range.start),
                        diff: RowDiff::Same,
                    });
                    l_range.start += 1;
                    r_range.start += 1;
                }

                let mut suffix_count = 0usize;
                while l_range.start < l_range.end
                    && r_range.start < r_range.end
                    && eq(l_range.end - 1, r_range.end - 1)
                {
                    l_range.end -= 1;
                    r_range.end -= 1;
                    suffix_count += 1;
                }
                for offset in (0..suffix_count).rev() {
                    stack.push(Work::Same(l_range.end + offset, r_range.end + offset));
                }

                if l_range.is_empty() || r_range.is_empty() {
                    if !l_range.is_empty() || !r_range.is_empty() {
                        stack.push(Work::Hunk(l_range, r_range));
                    }
                    continue;
                }

                if try_patience && let Some((left_ids, right_ids)) = &ids {
                    if right_ids[r_range.start - prefix..r_range.end - prefix]
                        .iter()
                        .all(|&id| id == u32::MAX)
                    {
                        stack.push(Work::Hunk(l_range, r_range));
                        continue;
                    }
                    let anchors = patience_anchors(
                        left_ids,
                        right_ids,
                        l_range.start - prefix..l_range.end - prefix,
                        r_range.start - prefix..r_range.end - prefix,
                    );
                    if !anchors.is_empty() {
                        let mut l_end = l_range.end;
                        let mut r_end = r_range.end;
                        for &(al, ar) in anchors.iter().rev() {
                            let (al, ar) = (al + prefix, ar + prefix);
                            if al + 1 < l_end || ar + 1 < r_end {
                                stack.push(Work::Range((al + 1)..l_end, (ar + 1)..r_end, true));
                            }
                            stack.push(Work::Same(al, ar));
                            l_end = al;
                            r_end = ar;
                        }
                        if l_range.start < l_end || r_range.start < r_end {
                            stack.push(Work::Range(l_range.start..l_end, r_range.start..r_end, true));
                        }
                        continue;
                    }
                }

                let max_d = if ids.is_some() { 1024 } else { 512 };
                let matches = myers_matches(l_range.clone(), r_range.clone(), max_d, &eq);
                if matches.is_empty() {
                    stack.push(Work::Hunk(l_range, r_range));
                } else {
                    let mut l_end = l_range.end;
                    let mut r_end = r_range.end;
                    for &(ml, mr) in matches.iter().rev() {
                        if ml + 1 < l_end || mr + 1 < r_end {
                            stack.push(Work::Hunk((ml + 1)..l_end, (mr + 1)..r_end));
                        }
                        stack.push(Work::Same(ml, mr));
                        l_end = ml;
                        r_end = mr;
                    }
                    if l_range.start < l_end || r_range.start < r_end {
                        stack.push(Work::Hunk(l_range.start..l_end, r_range.start..r_end));
                    }
                }
            }
        }
    }

    out.extend((0..suffix).map(|i| AlignedRow {
        left: Some(left_end + i),
        right: Some(right_end + i),
        diff: RowDiff::Same,
    }));
    out
}

#[derive(Default)]
struct KeyGroup {
    first_left: Option<usize>,
    extra_left: VecDeque<usize>,
    right_count: usize,
}

#[derive(Clone, Debug, Default)]
pub struct KeyReport {
    pub unavailable: Vec<String>,
    pub duplicate_groups: [usize; 2],
    pub first_repeat: [Option<usize>; 2],
    pub missing_rows: [usize; 2],
}

impl KeyReport {
    fn record_repeat(&mut self, side: usize, row: usize) {
        self.duplicate_groups[side] += 1;
        self.first_repeat[side].get_or_insert(row + 1);
    }

    pub fn warning(&self) -> Option<String> {
        if !self.unavailable.is_empty() {
            return Some(format!(
                "主键列缺失：{}，已改用自动对齐",
                self.unavailable.join(" + ")
            ));
        }
        let mut parts = Vec::new();
        let [left, right] = self.duplicate_groups;
        if left + right > 0 {
            parts.push(format!("重复键：左 {left} 组 / 右 {right} 组，按出现顺序配对"));
        }
        let [left, right] = self.missing_rows;
        if left + right > 0 {
            parts.push(format!("含缺失键：左 {left} 行 / 右 {right} 行"));
        }
        (!parts.is_empty()).then(|| parts.join(" · "))
    }
}

fn align_by_key(
    left: &Dataset,
    right: &Dataset,
    keys: &[(usize, usize)],
    report: &mut KeyReport,
) -> Vec<AlignedRow> {
    let (lc, rc): (Vec<_>, Vec<_>) = keys.iter().copied().unzip();
    let mut groups = HashMap::<RowKey<'_>, KeyGroup>::with_capacity(left.rows.max(right.rows));
    let mut rows = Vec::with_capacity(left.rows.max(right.rows));
    for row in 0..left.rows {
        let key = RowKey {
            data: left,
            columns: &lc,
            row,
        };
        report.missing_rows[0] += usize::from(key.has_missing());
        let group = groups.entry(key).or_default();
        if group.first_left.is_none() {
            group.first_left = Some(row);
        } else {
            if group.extra_left.is_empty() {
                report.record_repeat(0, row);
            }
            group.extra_left.push_back(row);
        }
        rows.push(AlignedRow {
            left: Some(row),
            right: None,
            diff: RowDiff::LeftOnly,
        });
    }
    for row in 0..right.rows {
        let key = RowKey {
            data: right,
            columns: &rc,
            row,
        };
        report.missing_rows[1] += usize::from(key.has_missing());
        let group = groups.entry(key).or_default();
        group.right_count += 1;
        if group.right_count == 2 {
            report.record_repeat(1, row);
        }
        if let Some(lr) = group.first_left.take().or_else(|| group.extra_left.pop_front()) {
            rows[lr].right = Some(row);
        } else {
            rows.push(AlignedRow {
                left: None,
                right: Some(row),
                diff: RowDiff::RightOnly,
            });
        }
    }
    rows
}

#[derive(Clone, Debug)]
pub struct Property {
    pub label: &'static str,
    pub values: [Option<String>; 2],
}

impl Property {
    fn new<T>(
        label: &'static str,
        sides: [Option<&T>; 2],
        get: impl Fn(&T) -> Option<String>,
    ) -> Self {
        Self {
            label,
            values: sides.map(|side| side.and_then(&get)),
        }
    }

    pub fn differs(&self) -> bool {
        self.values[0] != self.values[1]
    }
}

#[derive(Clone, Debug)]
pub struct VariableProperties {
    pub name: String,
    pub present: [bool; 2],
    pub fields: Vec<Property>,
}

impl VariableProperties {
    fn new(name: &str, sides: [Option<&ColumnMeta>; 2]) -> Self {
        let fields = vec![
            Property::new("变量名", sides, |c| Some(c.name.clone())),
            Property::new("位置", sides, |c| Some(c.varnum.to_string())),
            Property::new("类型", sides, |c| {
                Some(if c.is_numeric { "数值型" } else { "字符型" }.into())
            }),
            Property::new("长度（字节）", sides, |c| Some(c.length.to_string())),
            Property::new("标签", sides, |c| {
                (!c.label.is_empty()).then(|| c.label.clone())
            }),
            Property::new("格式", sides, |c| {
                (!c.format.is_empty()).then(|| c.format.clone())
            }),
        ];
        Self {
            name: name.to_owned(),
            present: sides.map(|s| s.is_some()),
            fields,
        }
    }

    pub fn differs(&self) -> bool {
        self.present[0] != self.present[1] || self.fields.iter().any(Property::differs)
    }
}

#[derive(Clone, Debug)]
pub struct MetadataReport {
    #[allow(dead_code)]
    pub present: [bool; 2],
    pub dataset: Vec<Property>,
    pub variables: Vec<VariableProperties>,
    pub changed_fields: usize,
    pub changed_variables: usize,
}

impl MetadataReport {
    fn new(left: &Dataset, right: &Dataset, columns: &[AlignedColumn]) -> Self {
        let sides = [left.metadata.as_ref(), right.metadata.as_ref()];
        let present = sides.map(|s| s.is_some());
        let non_empty = |s: &String| (!s.is_empty()).then(|| s.clone());
        let dataset = vec![
            Property::new("数据集名称", sides, |m| non_empty(&m.name)),
            Property::new("数据集标签", sides, |m| non_empty(&m.label)),
            Property::new("变量数", sides, |m| Some(m.column_count.to_string())),
            Property::new("观测数", sides, |m| Some(m.row_count.to_string())),
            Property::new("行长（字节）", sides, |m| {
                (m.row_length > 0).then(|| m.row_length.to_string())
            }),
            Property::new("压缩方式", sides, |m| non_empty(&m.compression)),
            Property::new("编码", sides, |m| non_empty(&m.encoding)),
            Property::new("创建时间", sides, |m| non_empty(&m.created)),
            Property::new("修改时间", sides, |m| non_empty(&m.modified)),
        ];
        let variables: Vec<_> = columns
            .iter()
            .filter_map(|col| {
                let pair = [
                    col.left.and_then(|i| left.variables.get(i)),
                    col.right.and_then(|i| right.variables.get(i)),
                ];
                pair.iter()
                    .any(Option::is_some)
                    .then(|| VariableProperties::new(&col.name, pair))
            })
            .collect();
        let (changed_fields, changed_variables) = if present == [true, true] {
            (
                dataset.iter().filter(|p| p.differs()).count(),
                variables.iter().filter(|v| v.differs()).count(),
            )
        } else {
            (0, 0)
        };
        Self {
            present,
            dataset,
            variables,
            changed_fields,
            changed_variables,
        }
    }

    pub fn has_changes(&self) -> bool {
        self.changed_fields > 0 || self.changed_variables > 0
    }
}

#[derive(Clone)]
pub struct DiffData {
    pub left: Arc<Dataset>,
    pub right: Arc<Dataset>,
    pub columns: Vec<AlignedColumn>,
    pub col_index_by_upper: HashMap<String, usize>,
    pub hidden_columns: HashSet<String>,
    pub keys: Vec<String>,
    pub key_report: KeyReport,
    pub properties: Arc<MetadataReport>,
    pub aligned_rows: Arc<Vec<AlignedRow>>,
    pub numeric_tolerance: f64,
    pub diff_count: usize,
    pub changed_cells: usize,
    pub left_only_rows: usize,
    pub right_only_rows: usize,
    pub changed_rows: usize,
    pub left_only_cols: usize,
    pub right_only_cols: usize,
    pub changed_cols: usize,
}

impl DiffData {
    #[cfg(test)]
    pub fn build(left: Dataset, right: Dataset) -> Self {
        Self::build_configured(left, right, 0.0, HashSet::new(), Vec::new())
    }

    pub fn build_configured(
        left: Dataset,
        right: Dataset,
        tolerance: f64,
        mut hidden: HashSet<String>,
        keys: Vec<String>,
    ) -> Self {
        let mut columns: Vec<_> = left
            .names
            .iter()
            .enumerate()
            .map(|(index, name)| AlignedColumn {
                name: name.clone(),
                left: Some(index),
                right: None,
                diff: ColumnDiff::LeftOnly,
                changed_cells: 0,
            })
            .collect();
        let by_name: HashMap<_, _> = left
            .names
            .iter()
            .enumerate()
            .map(|(index, name)| (name.to_ascii_uppercase(), index))
            .collect();
        for (index, name) in right.names.iter().enumerate() {
            if let Some(&existing) = by_name.get(&name.to_ascii_uppercase()) {
                columns[existing].right = Some(index);
            } else {
                columns.push(AlignedColumn {
                    name: name.clone(),
                    left: None,
                    right: Some(index),
                    diff: ColumnDiff::RightOnly,
                    changed_cells: 0,
                });
            }
        }
        let col_index_by_upper: HashMap<String, usize> = columns
            .iter()
            .enumerate()
            .map(|(index, column)| (column.name.to_ascii_uppercase(), index))
            .collect();
        hidden.retain(|name| col_index_by_upper.contains_key(name));
        let keys: Vec<String> = keys.into_iter().map(|k| k.to_ascii_uppercase()).collect();
        let properties = Arc::new(MetadataReport::new(&left, &right, &columns));
        let mut data = Self {
            properties,
            left: Arc::new(left),
            right: Arc::new(right),
            columns,
            col_index_by_upper,
            hidden_columns: hidden,
            keys,
            key_report: KeyReport::default(),
            aligned_rows: Arc::default(),
            numeric_tolerance: tolerance.max(0.0),
            diff_count: 0,
            changed_cells: 0,
            left_only_rows: 0,
            right_only_rows: 0,
            changed_rows: 0,
            left_only_cols: 0,
            right_only_cols: 0,
            changed_cols: 0,
        };
        data.align_keys();
        data.recompute_diffs();
        data
    }

    fn shared_column(&self, upper: &str) -> Option<(usize, usize)> {
        let column = &self.columns[*self.col_index_by_upper.get(upper)?];
        Some((column.left?, column.right?))
    }

    fn align_keys(&mut self) {
        self.key_report = KeyReport::default();
        if self.keys.is_empty() {
            return;
        }
        let mut pairs = Vec::with_capacity(self.keys.len());
        for name in &self.keys {
            if let Some(pair) = self.shared_column(name) {
                pairs.push(pair);
            } else {
                self.key_report.unavailable.push(name.clone());
            }
        }
        if self.key_report.unavailable.is_empty() {
            self.aligned_rows =
                Arc::new(align_by_key(&self.left, &self.right, &pairs, &mut self.key_report));
        }
    }

    pub fn is_upper_hidden(&self, upper: &str) -> bool {
        self.hidden_columns.contains(upper)
    }

    pub fn hidden_column_count(&self) -> usize {
        self.hidden_columns.len()
    }

    pub fn visible_column_count(&self) -> usize {
        self.columns.len().saturating_sub(self.hidden_columns.len())
    }

    pub fn visible_col_indices(&self) -> Vec<usize> {
        self.columns
            .iter()
            .enumerate()
            .filter_map(|(i, c)| (!self.is_upper_hidden(&c.name.to_ascii_uppercase())).then_some(i))
            .collect()
    }

    pub fn visible_row_indices(&self, only_diffs: bool) -> Vec<usize> {
        if !only_diffs {
            return (0..self.rows()).collect();
        }
        (0..self.rows())
            .filter(|&r| self.row_diff(r) != RowDiff::Same)
            .collect()
    }

    pub fn has_visible_shared_columns(&self) -> bool {
        self.visible_column_count() > self.left_only_cols + self.right_only_cols
    }

    pub fn agreement_label(&self) -> Option<&'static str> {
        if !self.has_visible_shared_columns()
            || self.diff_count != 0
            || self.left_only_cols != 0
            || self.right_only_cols != 0
            || self.left_only_rows != 0
            || self.right_only_rows != 0
        {
            return None;
        }
        Some(match (self.hidden_column_count() > 0, self.numeric_tolerance > 0.0) {
            (true, true) => "可见列在数值容差内一致",
            (true, false) => "可见列一致",
            (false, true) => "数值容差内一致",
            (false, false) if self.properties.has_changes() || !self.keys.is_empty() => "数据值一致",
            (false, false) => "完全一致",
        })
    }

    pub fn configure(&mut self, mut hidden: HashSet<String>, keys: Vec<String>) {
        hidden.retain(|upper| self.col_index_by_upper.contains_key(upper));
        let keys: Vec<String> = keys.into_iter().map(|k| k.to_ascii_uppercase()).collect();
        if self.hidden_columns == hidden && self.keys == keys {
            return;
        }
        self.hidden_columns = hidden;
        if self.keys != keys {
            self.keys = keys;
            self.align_keys();
        }
        self.recompute_diffs();
    }

    pub fn set_tolerance(&mut self, tolerance: f64) {
        let tolerance = tolerance.max(0.0);
        if self.numeric_tolerance.to_bits() == tolerance.to_bits() {
            return;
        }
        self.numeric_tolerance = tolerance;
        self.recompute_diffs();
    }

    pub fn recompute_diffs(&mut self) {
        let tolerance = self.numeric_tolerance;
        let shared_visible_cols: Vec<(usize, usize)> = self
            .columns
            .iter()
            .filter_map(|column| {
                if self.hidden_columns.contains(&column.name.to_ascii_uppercase()) {
                    return None;
                }
                match (column.left, column.right) {
                    (Some(lc), Some(rc)) => Some((lc, rc)),
                    _ => None,
                }
            })
            .collect();

        if self.keys.is_empty() || !self.key_report.unavailable.is_empty() {
            self.aligned_rows =
                Arc::new(align_rows(&self.left, &self.right, &shared_visible_cols, tolerance));
        } else {
            for row in Arc::make_mut(&mut self.aligned_rows) {
                if let (Some(lr), Some(rr)) = (row.left, row.right) {
                    row.diff = if rows_equal_on(
                        &self.left,
                        &self.right,
                        lr,
                        rr,
                        &shared_visible_cols,
                        tolerance,
                    ) {
                        RowDiff::Same
                    } else {
                        RowDiff::Changed
                    };
                }
            }
        }

        let mut left_only_rows = 0;
        let mut right_only_rows = 0;
        let mut changed_pairs = Vec::new();
        for row in self.aligned_rows.iter() {
            match row.diff {
                RowDiff::LeftOnly => left_only_rows += 1,
                RowDiff::RightOnly => right_only_rows += 1,
                RowDiff::Changed => changed_pairs.push((row.left.unwrap(), row.right.unwrap())),
                RowDiff::Same => {}
            }
        }

        let mut diff_count = 0;
        let mut changed_cells = 0;
        let mut left_only_cols = 0;
        let mut right_only_cols = 0;
        let mut changed_cols = 0;

        for column in &mut self.columns {
            if self.hidden_columns.contains(&column.name.to_ascii_uppercase()) {
                column.diff = ColumnDiff::Same;
                column.changed_cells = 0;
                continue;
            }
            match (column.left, column.right) {
                (Some(left_ix), Some(right_ix)) => {
                    let left_col = &self.left.columns[left_ix];
                    let right_col = &self.right.columns[right_ix];
                    let changed_on_common = changed_pairs
                        .iter()
                        .filter(|&&(lr, rr)| !cells_equal(&left_col[lr], &right_col[rr], tolerance))
                        .count();
                    column.changed_cells = changed_on_common;
                    column.diff = if changed_on_common > 0 {
                        changed_cols += 1;
                        ColumnDiff::Changed
                    } else {
                        ColumnDiff::Same
                    };
                    changed_cells += changed_on_common;
                    diff_count += changed_on_common + left_only_rows + right_only_rows;
                }
                (Some(_), None) => {
                    column.diff = ColumnDiff::LeftOnly;
                    column.changed_cells = self.left.rows;
                    left_only_cols += 1;
                    diff_count += self.left.rows;
                }
                (None, Some(_)) => {
                    column.diff = ColumnDiff::RightOnly;
                    column.changed_cells = self.right.rows;
                    right_only_cols += 1;
                    diff_count += self.right.rows;
                }
                (None, None) => {
                    column.diff = ColumnDiff::Same;
                    column.changed_cells = 0;
                }
            }
        }

        self.diff_count = diff_count;
        self.changed_cells = changed_cells;
        self.left_only_rows = left_only_rows;
        self.right_only_rows = right_only_rows;
        self.changed_rows = changed_pairs.len();
        self.left_only_cols = left_only_cols;
        self.right_only_cols = right_only_cols;
        self.changed_cols = changed_cols;
    }

    pub fn rows(&self) -> usize {
        self.aligned_rows.len()
    }

    pub fn row_diff(&self, row: usize) -> RowDiff {
        self.aligned_rows.get(row).map_or(RowDiff::Same, |r| r.diff)
    }

    pub fn row_gutter_label(&self, row: usize) -> String {
        match self.aligned_rows.get(row) {
            Some(AlignedRow {
                left: Some(l),
                right: Some(r),
                ..
            }) if l == r => (l + 1).to_string(),
            Some(AlignedRow {
                left: Some(l),
                right: Some(r),
                ..
            }) => format!("{}/{}", l + 1, r + 1),
            Some(AlignedRow {
                left: Some(l),
                right: None,
                ..
            }) => (l + 1).to_string(),
            Some(AlignedRow {
                left: None,
                right: Some(r),
                ..
            }) => (r + 1).to_string(),
            _ => (row + 1).to_string(),
        }
    }

    pub fn row_side_gutter_label(&self, row: usize, pane: GridPane) -> Option<String> {
        match pane {
            GridPane::Unified => Some(self.row_gutter_label(row)),
            GridPane::SplitLeft => self
                .aligned_rows
                .get(row)
                .and_then(|r| r.left)
                .map(|l| (l + 1).to_string()),
            GridPane::SplitRight => self
                .aligned_rows
                .get(row)
                .and_then(|r| r.right)
                .map(|r| (r + 1).to_string()),
        }
    }

    pub fn row_detail_label(&self, row: usize) -> String {
        match self.aligned_rows.get(row) {
            Some(AlignedRow {
                left: Some(l),
                right: Some(r),
                ..
            }) if l == r => format!("第 {} 行", l + 1),
            Some(AlignedRow {
                left: Some(l),
                right: Some(r),
                ..
            }) => format!("左第 {} 行 / 右第 {} 行", l + 1, r + 1),
            Some(AlignedRow {
                left: Some(l),
                right: None,
                ..
            }) => format!("左第 {} 行", l + 1),
            Some(AlignedRow {
                left: None,
                right: Some(r),
                ..
            }) => format!("右第 {} 行", r + 1),
            _ => format!("第 {} 行", row + 1),
        }
    }

    pub fn column_formats(&self, column: usize) -> (Option<&SasFormat>, Option<&SasFormat>) {
        let column = &self.columns[column];
        (
            column
                .left
                .and_then(|index| self.left.formats.get(index))
                .and_then(Option::as_ref),
            column
                .right
                .and_then(|index| self.right.formats.get(index))
                .and_then(Option::as_ref),
        )
    }

    pub fn column_format_specs(&self, column: usize) -> (Option<&str>, Option<&str>) {
        let column = &self.columns[column];
        (
            column
                .left
                .and_then(|index| self.left.variables.get(index))
                .map(|meta| meta.format.trim())
                .filter(|s| !s.is_empty()),
            column
                .right
                .and_then(|index| self.right.variables.get(index))
                .map(|meta| meta.format.trim())
                .filter(|s| !s.is_empty()),
        )
    }

    pub fn formatted_cells(&self, row: usize, column: usize) -> (Option<&str>, Option<&str>) {
        let Some(aligned) = self.aligned_rows.get(row) else {
            return (None, None);
        };
        let column = &self.columns[column];
        (
            column
                .left
                .zip(aligned.left)
                .and_then(|(col_ix, row_ix)| self.left.formatted_cell(col_ix, row_ix)),
            column
                .right
                .zip(aligned.right)
                .and_then(|(col_ix, row_ix)| self.right.formatted_cell(col_ix, row_ix)),
        )
    }

    pub fn formatted_side_value(&self, row: usize, column: usize, pane: GridPane) -> Option<String> {
        let (left, right) = self.cells(row, column);
        let (left_fmt, right_fmt) = self.column_formats(column);
        let (left_sas, right_sas) = self.formatted_cells(row, column);
        match pane {
            GridPane::SplitLeft | GridPane::Unified => {
                left.map(|cell| format_side_cell(cell, left_sas, left_fmt, None, None))
            }
            GridPane::SplitRight => {
                right.map(|cell| format_side_cell(cell, right_sas, right_fmt, None, None))
            }
        }
    }

    pub fn formatted_for(
        &self,
        row: usize,
        column: usize,
        diff: CellDiff,
        pane: Option<GridPane>,
    ) -> (Option<String>, Option<String>) {
        let (mut left, mut right) = self.cells(row, column);
        let (left_fmt, right_fmt) = self.column_formats(column);
        let (left_sas, right_sas) = self.formatted_cells(row, column);
        let need_both_for_disambig = diff == CellDiff::Changed && left.is_some() && right.is_some();
        if !need_both_for_disambig {
            match pane {
                Some(GridPane::SplitLeft) => right = None,
                Some(GridPane::SplitRight) => left = None,
                Some(GridPane::Unified) if diff == CellDiff::Same => right = None,
                _ => {}
            }
        }
        let mut left_str = left.map(|cell| {
            format_side_cell(
                cell,
                left_sas,
                left_fmt,
                if diff == CellDiff::Same { right_sas } else { None },
                if diff == CellDiff::Same { right_fmt } else { None },
            )
        });
        let mut right_str = right.map(|cell| {
            format_side_cell(
                cell,
                right_sas,
                right_fmt,
                if diff == CellDiff::Same { left_sas } else { None },
                if diff == CellDiff::Same { left_fmt } else { None },
            )
        });
        if diff == CellDiff::Changed
            && let (Some(lc), Some(rc)) = (left, right)
            && let (Some(ls), Some(rs)) = (&left_str, &right_str)
            && ls == rs
        {
            let l_raw = lc.display();
            let r_raw = rc.display();
            if l_raw != r_raw {
                left_str = Some(format!("{ls} ({l_raw})"));
                right_str = Some(format!("{rs} ({r_raw})"));
            }
        }
        (left_str, right_str)
    }

    pub fn cells(&self, row: usize, column: usize) -> (Option<&Cell>, Option<&Cell>) {
        let Some(aligned) = self.aligned_rows.get(row) else {
            return (None, None);
        };
        let column = &self.columns[column];
        (
            column
                .left
                .zip(aligned.left)
                .and_then(|(col_ix, row_ix)| self.left.columns[col_ix].get(row_ix)),
            column
                .right
                .zip(aligned.right)
                .and_then(|(col_ix, row_ix)| self.right.columns[col_ix].get(row_ix)),
        )
    }

    pub fn cell_diff(&self, row: usize, column: usize) -> CellDiff {
        match self.cells(row, column) {
            (Some(left), Some(right)) if cells_equal(left, right, self.numeric_tolerance) => {
                CellDiff::Same
            }
            (None, None) => CellDiff::Same,
            (Some(_), None) => CellDiff::LeftOnly,
            (None, Some(_)) => CellDiff::RightOnly,
            (Some(_), Some(_)) => CellDiff::Changed,
        }
    }

    pub fn diff_positions(&self, visible_rows: &[usize], visible_cols: &[usize]) -> Vec<(usize, usize)> {
        let mut hits = Vec::new();
        for &r in visible_rows {
            if self.row_diff(r) == RowDiff::Same {
                continue;
            }
            for &c in visible_cols {
                if self.cell_diff(r, c) != CellDiff::Same {
                    hits.push((r, c));
                }
            }
        }
        hits
    }

    pub fn search_matches(
        &self,
        query: &str,
        visible_rows: &[usize],
        visible_cols: &[usize],
    ) -> Vec<(usize, usize)> {
        let needle = query.trim().to_lowercase();
        if needle.is_empty() {
            return Vec::new();
        }
        let mut hits = Vec::new();
        for &r in visible_rows {
            for &c in visible_cols {
                let diff = self.cell_diff(r, c);
                let (l, rr) = self.formatted_for(r, c, diff, None);
                let found = l.as_deref().is_some_and(|s| s.to_lowercase().contains(&needle))
                    || rr.as_deref().is_some_and(|s| s.to_lowercase().contains(&needle));
                if found {
                    hits.push((r, c));
                }
            }
        }
        hits
    }
}

pub fn is_invisible_tag_char(ch: char) -> bool {
    if ch == ' ' {
        return false;
    }
    if ch.is_control() || ch.is_whitespace() {
        return true;
    }
    matches!(
        ch as u32,
        0x00AD
            | 0x034F
            | 0x061C
            | 0x115F..=0x1160
            | 0x17B4..=0x17B5
            | 0x180E
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x206F
            | 0x3164
            | 0xFE00..=0xFE0F
            | 0xFEFF
            | 0xFFA0
            | 0xFFF9..=0xFFFB
            | 0xE0000..=0xE01EF
    )
}

pub fn invisible_hex(ch: char) -> String {
    let code = ch as u32;
    if code <= 0xFF {
        format!("{code:02X}X")
    } else if code <= 0xFFFF {
        format!("{code:04X}X")
    } else {
        format!("{code:X}X")
    }
}

pub fn diff_chars(left: &str, right: &str) -> (Vec<(char, bool)>, Vec<(char, bool)>) {
    let a: Vec<char> = left.chars().collect();
    let b: Vec<char> = right.chars().collect();

    let mut prefix = 0;
    while prefix < a.len() && prefix < b.len() && a[prefix] == b[prefix] {
        prefix += 1;
    }

    let mut suffix = 0;
    while suffix < a.len() - prefix
        && suffix < b.len() - prefix
        && a[a.len() - 1 - suffix] == b[b.len() - 1 - suffix]
    {
        suffix += 1;
    }

    let a_mid = &a[prefix..a.len() - suffix];
    let b_mid = &b[prefix..b.len() - suffix];
    let m = a_mid.len();
    let n = b_mid.len();

    let mut left_out = Vec::with_capacity(a.len());
    let mut right_out = Vec::with_capacity(b.len());

    for &ch in &a[..prefix] {
        left_out.push((ch, false));
    }
    for &ch in &b[..prefix] {
        right_out.push((ch, false));
    }

    if m == 0 || n == 0 || m.saturating_mul(n) > 250_000 {
        for &ch in a_mid {
            left_out.push((ch, true));
        }
        for &ch in b_mid {
            right_out.push((ch, true));
        }
    } else {
        let cols = n + 1;
        let mut dp = vec![0u32; (m + 1) * cols];
        for i in (0..m).rev() {
            for j in (0..n).rev() {
                dp[i * cols + j] = if a_mid[i] == b_mid[j] {
                    dp[(i + 1) * cols + (j + 1)] + 1
                } else {
                    dp[(i + 1) * cols + j].max(dp[i * cols + (j + 1)])
                };
            }
        }
        let mut i = 0;
        let mut j = 0;
        while i < m && j < n {
            if a_mid[i] == b_mid[j] {
                left_out.push((a_mid[i], false));
                right_out.push((b_mid[j], false));
                i += 1;
                j += 1;
            } else if dp[(i + 1) * cols + j] >= dp[i * cols + (j + 1)] {
                left_out.push((a_mid[i], true));
                i += 1;
            } else {
                right_out.push((b_mid[j], true));
                j += 1;
            }
        }
        while i < m {
            left_out.push((a_mid[i], true));
            i += 1;
        }
        while j < n {
            right_out.push((b_mid[j], true));
            j += 1;
        }
    }

    for &ch in &a[a.len() - suffix..] {
        left_out.push((ch, false));
    }
    for &ch in &b[b.len() - suffix..] {
        right_out.push((ch, false));
    }

    (left_out, right_out)
}

#[derive(Debug, PartialEq, Eq)]
pub enum DetailSegment {
    Text {
        text: String,
        changed_ranges: Vec<Range<usize>>,
    },
    InvisibleTag {
        hex: String,
        changed: bool,
    },
    MissingTag {
        label: String,
        changed: bool,
    },
    CharHex {
        display: Option<String>,
        hex: String,
        changed: bool,
    },
}

pub struct DetailSide {
    pub type_label: &'static str,
    pub meta_hint: Option<String>,
    pub segments: Option<Vec<DetailSegment>>,
}

fn build_detail_hex_segments(chars: &[(char, bool)]) -> Vec<DetailSegment> {
    chars
        .iter()
        .map(|&(ch, changed)| {
            let display = if is_invisible_tag_char(ch) {
                None
            } else if ch == ' ' {
                Some("␣".to_owned())
            } else {
                Some(ch.to_string())
            };
            DetailSegment::CharHex {
                display,
                hex: invisible_hex(ch),
                changed,
            }
        })
        .collect()
}

fn build_detail_segments(chars: &[(char, bool)]) -> Vec<DetailSegment> {
    let mut segments = Vec::new();
    let mut text = String::new();
    let mut changed_ranges: Vec<Range<usize>> = Vec::new();

    for &(ch, changed) in chars {
        if is_invisible_tag_char(ch) {
            if !text.is_empty() {
                segments.push(DetailSegment::Text {
                    text: std::mem::take(&mut text),
                    changed_ranges: std::mem::take(&mut changed_ranges),
                });
            }
            segments.push(DetailSegment::InvisibleTag {
                hex: invisible_hex(ch),
                changed,
            });
        } else {
            let start = text.len();
            text.push(ch);
            let end = text.len();
            if changed {
                if let Some(last) = changed_ranges.last_mut()
                    && last.end == start
                {
                    last.end = end;
                } else {
                    changed_ranges.push(start..end);
                }
            }
        }
    }

    if !text.is_empty() {
        segments.push(DetailSegment::Text {
            text,
            changed_ranges,
        });
    }

    segments
}

#[derive(Clone, Copy, Debug, Default)]
pub struct DetailFormat<'a> {
    pub fmt: Option<&'a SasFormat>,
    pub sas_formatted: Option<&'a str>,
    pub spec: Option<&'a str>,
}

fn effective_sas_formatted<'a>(cell: &Cell, sas_fmt: Option<&'a str>) -> Option<&'a str> {
    let text = sas_fmt?;
    match cell {
        Cell::Missing(_) => {
            let trimmed = text.trim();
            if trimmed.is_empty() || trimmed == "." {
                None
            } else {
                Some(text)
            }
        }
        _ => Some(text),
    }
}

fn format_side_cell(
    cell: &Cell,
    primary_sas: Option<&str>,
    primary_fmt: Option<&SasFormat>,
    fallback_sas: Option<&str>,
    fallback_fmt: Option<&SasFormat>,
) -> String {
    if let Some(s) = effective_sas_formatted(cell, primary_sas) {
        return s.to_owned();
    }
    if let Cell::Number(v) = cell
        && let Some(s) = primary_fmt.and_then(|f| f.format_number(*v))
    {
        return s;
    }
    if let Some(s) = effective_sas_formatted(cell, fallback_sas) {
        return s.to_owned();
    }
    if let Cell::Number(v) = cell
        && let Some(s) = fallback_fmt.and_then(|f| f.format_number(*v))
    {
        return s;
    }
    cell.display()
}

fn detail_text<'a>(
    cell: &'a Cell,
    df: DetailFormat<'a>,
) -> (Cow<'a, str>, &'static str, Option<String>) {
    let spec_str = df
        .spec
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| df.fmt.map(SasFormat::spec));
    if let Some(formatted) = effective_sas_formatted(cell, df.sas_formatted) {
        let type_label = match cell {
            Cell::Text(_) => "文本",
            Cell::Number(_) => "数值",
            Cell::Bytes(_) => "原始字节",
            Cell::Missing(Some(_)) => "特殊缺失值",
            Cell::Missing(None) => "缺失值",
        };
        let raw = cell.display();
        let meta_hint = if raw != formatted {
            Some(match spec_str {
                Some(spec) => format!("{spec} · 原始 {raw}"),
                None => format!("原始 {raw}"),
            })
        } else {
            spec_str
        };
        return (Cow::Borrowed(formatted), type_label, meta_hint);
    }
    match cell {
        Cell::Text(s) => (Cow::Borrowed(s), "文本", spec_str),
        Cell::Number(v) => match df.fmt.and_then(|f| f.format_number(*v).map(|s| (f, s))) {
            Some((f, formatted)) => (
                Cow::Owned(formatted),
                "数值",
                Some(format!("{} · 原始 {}", f.spec(), v)),
            ),
            None => (Cow::Owned(v.to_string()), "数值", spec_str),
        },
        Cell::Bytes(_) => (Cow::Owned(cell.display()), "原始字节", spec_str),
        Cell::Missing(_) => (Cow::Owned(cell.display()), "缺失值", spec_str),
    }
}

fn build_single_detail_side(
    cell: Option<&Cell>,
    df: DetailFormat<'_>,
    mark_all_changed: bool,
    hex_mode: bool,
) -> DetailSide {
    match cell {
        None => DetailSide {
            type_label: "不存在",
            meta_hint: None,
            segments: None,
        },
        Some(cell_ref @ Cell::Missing(tag))
            if effective_sas_formatted(cell_ref, df.sas_formatted).is_none() =>
        {
            let type_label = if tag.is_some() {
                "特殊缺失值"
            } else {
                "缺失值"
            };
            let label = match tag {
                Some(t) => format!(".{t}"),
                None => ".".into(),
            };
            let meta_hint = df
                .spec
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .or_else(|| df.fmt.map(SasFormat::spec));
            DetailSide {
                type_label,
                meta_hint,
                segments: Some(vec![DetailSegment::MissingTag {
                    label,
                    changed: mark_all_changed,
                }]),
            }
        }
        Some(other) => {
            let (raw, type_label, meta_hint) = detail_text(other, df);
            let chars: Vec<_> = raw.chars().map(|ch| (ch, mark_all_changed)).collect();
            let segments = if hex_mode {
                build_detail_hex_segments(&chars)
            } else {
                build_detail_segments(&chars)
            };
            DetailSide {
                type_label,
                meta_hint,
                segments: Some(segments),
            }
        }
    }
}

pub fn build_detail_sides(
    left: Option<&Cell>,
    right: Option<&Cell>,
    diff: CellDiff,
    left_fmt: DetailFormat<'_>,
    right_fmt: DetailFormat<'_>,
    hex_mode: bool,
) -> (DetailSide, DetailSide) {
    if diff == CellDiff::Changed
        && let (Some(l), Some(r)) = (left, right)
    {
        let left_missing_tag = matches!(l, Cell::Missing(_))
            && effective_sas_formatted(l, left_fmt.sas_formatted).is_none();
        let right_missing_tag = matches!(r, Cell::Missing(_))
            && effective_sas_formatted(r, right_fmt.sas_formatted).is_none();
        if left_missing_tag || right_missing_tag {
            return (
                build_single_detail_side(Some(l), left_fmt, true, hex_mode),
                build_single_detail_side(Some(r), right_fmt, true, hex_mode),
            );
        }
        let (mut left_raw, left_type, left_meta) = detail_text(l, left_fmt);
        let (mut right_raw, right_type, right_meta) = detail_text(r, right_fmt);
        if left_raw == right_raw {
            let l_raw = l.display();
            let r_raw = r.display();
            if l_raw != r_raw {
                left_raw = Cow::Owned(format!("{left_raw} ({l_raw})"));
                right_raw = Cow::Owned(format!("{right_raw} ({r_raw})"));
            }
        }
        let (left_chars, right_chars) = diff_chars(&left_raw, &right_raw);
        let left_segments = if hex_mode {
            build_detail_hex_segments(&left_chars)
        } else {
            build_detail_segments(&left_chars)
        };
        let right_segments = if hex_mode {
            build_detail_hex_segments(&right_chars)
        } else {
            build_detail_segments(&right_chars)
        };
        return (
            DetailSide {
                type_label: left_type,
                meta_hint: left_meta,
                segments: Some(left_segments),
            },
            DetailSide {
                type_label: right_type,
                meta_hint: right_meta,
                segments: Some(right_segments),
            },
        );
    }
    (
        build_single_detail_side(left, left_fmt, false, hex_mode),
        build_single_detail_side(right, right_fmt, false, hex_mode),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_ds(
        name: &str,
        cols: Vec<(&str, bool, Vec<Cell>)>,
    ) -> Dataset {
        let rows = cols.first().map_or(0, |(_, _, v)| v.len());
        let variables: Vec<ColumnMeta> = cols
            .iter()
            .enumerate()
            .map(|(i, (n, is_num, _))| ColumnMeta {
                name: (*n).to_string(),
                is_numeric: *is_num,
                length: 8,
                label: String::new(),
                format: String::new(),
                varnum: i + 1,
            })
            .collect();
        let names = cols.iter().map(|(n, _, _)| (*n).to_string()).collect();
        let formats = vec![None; cols.len()];
        let formatted_columns = vec![None; cols.len()];
        let columns = cols.into_iter().map(|(_, _, v)| v).collect();
        Dataset {
            lib: "WORK".into(),
            name: name.into(),
            metadata: Some(DatasetMetadata {
                name: format!("WORK.{name}"),
                row_count: rows as u64,
                column_count: variables.len(),
                ..DatasetMetadata::default()
            }),
            variables,
            names,
            formats,
            formatted_columns,
            columns,
            rows,
        }
    }

    #[test]
    fn column_alignment_ignores_case_and_order() {
        let left = mk_ds(
            "A",
            vec![
                ("id", false, vec![Cell::Text("1".into())]),
                ("X", true, vec![Cell::Number(1.25)]),
            ],
        );
        let right = mk_ds(
            "B",
            vec![
                ("x", true, vec![Cell::Number(1.25)]),
                ("ID", false, vec![Cell::Text("1".into())]),
            ],
        );
        let diff = DiffData::build(left, right);
        assert_eq!(diff.changed_cells, 0);
        // 名称与变量名大小写不同，元数据报告会标记差异，因此提示“数据值一致”。
        assert_eq!(diff.agreement_label(), Some("数据值一致"));

        let same = mk_ds("SAME", vec![("ID", false, vec![Cell::Text("1".into())])]);
        let exact = DiffData::build(same.clone(), same);
        assert_eq!(exact.agreement_label(), Some("完全一致"));
    }

    #[test]
    fn patience_and_key_alignment_detect_insert_delete_and_duplicates() {
        let left = mk_ds(
            "L",
            vec![
                ("id", false, vec![Cell::Text("1".into()), Cell::Text("2".into()), Cell::Text("3".into())]),
                ("val", true, vec![Cell::Number(10.0), Cell::Number(20.0), Cell::Number(30.0)]),
            ],
        );
        let right = mk_ds(
            "R",
            vec![
                ("id", false, vec![Cell::Text("1".into()), Cell::Text("2".into()), Cell::Text("4".into())]),
                ("val", true, vec![Cell::Number(10.0), Cell::Number(25.0), Cell::Number(40.0)]),
            ],
        );
        // 无主键时 Patience+Myers 会将相邻的未匹配块按位置配对为修改行。
        let seq_diff = DiffData::build(left.clone(), right.clone());
        assert_eq!(seq_diff.changed_rows, 2);
        assert_eq!(seq_diff.left_only_rows, 0);
        assert_eq!(seq_diff.right_only_rows, 0);

        // 纯插入行应识别为右表独有。
        let base = mk_ds(
            "B",
            vec![("id", false, vec![Cell::Text("1".into()), Cell::Text("3".into())])],
        );
        let ins = mk_ds(
            "I",
            vec![("id", false, vec![Cell::Text("1".into()), Cell::Text("2".into()), Cell::Text("3".into())])],
        );
        let ins_diff = DiffData::build(base, ins);
        assert_eq!(ins_diff.changed_rows, 0);
        assert_eq!(ins_diff.left_only_rows, 0);
        assert_eq!(ins_diff.right_only_rows, 1);

        let key_diff = DiffData::build_configured(
            left,
            right,
            0.0,
            HashSet::new(),
            vec!["id".into()],
        );
        assert_eq!(key_diff.changed_rows, 1);
        assert_eq!(key_diff.left_only_rows, 1);
        assert_eq!(key_diff.right_only_rows, 1);
        assert!(key_diff.key_report.warning().is_none());
    }

    #[test]
    fn numeric_tolerance_and_char_diff_work() {
        let left = mk_ds("L", vec![("x", true, vec![Cell::Number(1.00001)])]);
        let right = mk_ds("R", vec![("x", true, vec![Cell::Number(1.00002)])]);
        let strict = DiffData::build(left.clone(), right.clone());
        assert_eq!(strict.changed_cells, 1);
        let tol = DiffData::build_configured(left, right, 1e-4, HashSet::new(), Vec::new());
        assert_eq!(tol.changed_cells, 0);
        assert_eq!(tol.agreement_label(), Some("数值容差内一致"));

        let (lc, rc) = diff_chars("Hello", "Hello!");
        assert_eq!(lc.iter().filter(|(_, c)| *c).count(), 0);
        assert_eq!(rc.iter().filter(|(_, c)| *c).count(), 1);
    }

    #[test]
    fn metadata_report_flags_attribute_differences() {
        let left = mk_ds("L", vec![("a", true, vec![Cell::Number(1.0)])]);
        let mut right = mk_ds("R", vec![("a", false, vec![Cell::Text("1".into())])]);
        right.variables[0].length = 16;
        let diff = DiffData::build(left, right);
        assert!(diff.properties.has_changes());
        assert_eq!(diff.properties.changed_variables, 1);
    }

    #[test]
    fn custom_sas_formats_display_search_detail_and_disambiguate() {
        let mut left = mk_ds(
            "L",
            vec![
                ("ID", false, vec![Cell::Text("01".into()), Cell::Text("02".into()), Cell::Text("03".into())]),
                ("FLAG", true, vec![Cell::Number(1.0), Cell::Number(1.0), Cell::Missing(None)]),
                ("ARM", false, vec![Cell::Text("A".into()), Cell::Text("A1".into()), Cell::Text("C".into())]),
            ],
        );
        let mut right = mk_ds(
            "R",
            vec![
                ("ID", false, vec![Cell::Text("01".into()), Cell::Text("02".into()), Cell::Text("03".into())]),
                ("FLAG", true, vec![Cell::Number(2.0), Cell::Number(3.0), Cell::Missing(None)]),
                ("ARM", false, vec![Cell::Text("B".into()), Cell::Text("A2".into()), Cell::Text("C".into())]),
            ],
        );
        left.variables[1].format = "STATUS.".into();
        right.variables[1].format = "STATUS.".into();
        left.variables[2].format = "$GROUP.".into();
        right.variables[2].format = "$GROUP.".into();

        left.formatted_columns = vec![
            None,
            Some(vec!["Yes".into(), "Low".into(), "Unknown".into()]),
            Some(vec!["甲组".into(), "Active".into(), "丙组".into()]),
        ];
        right.formatted_columns = vec![
            None,
            Some(vec!["No".into(), "Low".into(), "".into()]),
            Some(vec!["乙组".into(), "Active".into(), "丙组".into()]),
        ];

        let diff = DiffData::build_configured(left, right, 0.0, HashSet::new(), vec!["ID".into()]);
        assert_eq!(diff.changed_cells, 4);

        // Row 0: numeric custom format (1 -> Yes, 2 -> No) and char custom format (A -> 甲组, B -> 乙组)
        assert_eq!(
            diff.formatted_for(0, 1, CellDiff::Changed, Some(GridPane::Unified)),
            (Some("Yes".into()), Some("No".into()))
        );
        assert_eq!(
            diff.formatted_for(0, 2, CellDiff::Changed, Some(GridPane::SplitLeft)),
            (Some("甲组".into()), Some("乙组".into()))
        );
        assert_eq!(diff.formatted_side_value(0, 1, GridPane::SplitLeft).as_deref(), Some("Yes"));
        assert_eq!(diff.formatted_side_value(0, 1, GridPane::SplitRight).as_deref(), Some("No"));

        // Row 1: differing raw values mapping to identical custom label must disambiguate
        assert_eq!(
            diff.formatted_for(1, 1, CellDiff::Changed, Some(GridPane::Unified)),
            (Some("Low (1)".into()), Some("Low (3)".into()))
        );
        assert_eq!(
            diff.formatted_for(1, 2, CellDiff::Changed, Some(GridPane::SplitLeft)),
            (Some("Active (A1)".into()), Some("Active (A2)".into()))
        );
        assert_eq!(
            diff.formatted_for(1, 2, CellDiff::Changed, Some(GridPane::SplitRight)),
            (Some("Active (A1)".into()), Some("Active (A2)".into()))
        );

        // Row 2: left missing cell has custom label "Unknown"; right missing cell is blank -> falls back to "." / MissingTag
        assert_eq!(
            diff.formatted_for(2, 1, CellDiff::Same, Some(GridPane::Unified)),
            (Some("Unknown".into()), None)
        );
        assert_eq!(diff.formatted_side_value(2, 1, GridPane::SplitRight).as_deref(), Some("."));
        assert_eq!(
            diff.formatted_for(2, 2, CellDiff::Same, Some(GridPane::Unified)),
            (Some("丙组".into()), None)
        );

        // Search matches custom-formatted labels
        let vis_rows = vec![0, 1, 2];
        let vis_cols = vec![0, 1, 2];
        assert_eq!(diff.search_matches("甲组", &vis_rows, &vis_cols), vec![(0, 2)]);
        assert_eq!(diff.search_matches("Unknown", &vis_rows, &vis_cols), vec![(2, 1)]);

        // Detail panel shows custom formatted text + format spec & raw value hint
        let (lc, rc) = diff.cells(0, 1);
        let (lf, rf) = diff.column_formats(1);
        let (ls, rs) = diff.formatted_cells(0, 1);
        let (lsp, rsp) = diff.column_format_specs(1);
        let (lsd, rsd) = build_detail_sides(
            lc,
            rc,
            CellDiff::Changed,
            DetailFormat { fmt: lf, sas_formatted: ls, spec: lsp },
            DetailFormat { fmt: rf, sas_formatted: rs, spec: rsp },
            false,
        );
        assert_eq!(lsd.meta_hint.as_deref(), Some("STATUS. · 原始 1"));
        assert_eq!(rsd.meta_hint.as_deref(), Some("STATUS. · 原始 2"));
        assert!(matches!(
            lsd.segments.as_deref(),
            Some([DetailSegment::Text { text, .. }]) if text == "Yes"
        ));

        // Detail panel for custom-formatted missing vs unmapped blank missing
        let (mlc, mrc) = diff.cells(2, 1);
        let (mls, mrs) = diff.formatted_cells(2, 1);
        let (mlsd, mrsd) = build_detail_sides(
            mlc,
            mrc,
            CellDiff::Same,
            DetailFormat { fmt: lf, sas_formatted: mls, spec: lsp },
            DetailFormat { fmt: rf, sas_formatted: mrs, spec: rsp },
            false,
        );
        assert_eq!(mlsd.meta_hint.as_deref(), Some("STATUS. · 原始 ."));
        assert!(matches!(
            mlsd.segments.as_deref(),
            Some([DetailSegment::Text { text, .. }]) if text == "Unknown"
        ));
        assert!(matches!(
            mrsd.segments.as_deref(),
            Some([DetailSegment::MissingTag { label, .. }]) if label == "."
        ));

        // Detail panel disambiguates identical custom formatted labels when raw values differ
        let (dlc, drc) = diff.cells(1, 2);
        let (dlf, drf) = diff.column_formats(2);
        let (dls, drs) = diff.formatted_cells(1, 2);
        let (dlsp, drsp) = diff.column_format_specs(2);
        let (dlsd, drsd) = build_detail_sides(
            dlc,
            drc,
            CellDiff::Changed,
            DetailFormat { fmt: dlf, sas_formatted: dls, spec: dlsp },
            DetailFormat { fmt: drf, sas_formatted: drs, spec: drsp },
            false,
        );
        assert!(matches!(
            dlsd.segments.as_deref(),
            Some([DetailSegment::Text { text, .. }]) if text == "Active (A1)"
        ));
        assert!(matches!(
            drsd.segments.as_deref(),
            Some([DetailSegment::Text { text, .. }]) if text == "Active (A2)"
        ));
    }
}
