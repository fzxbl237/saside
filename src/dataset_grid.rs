//! SAS 数据集视图：多单元格矩形/非连续选择、TSV 复制格式化与服务端虚拟分页 LRU 缓存。

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::ops::Range;

pub const DATASET_PAGE_SIZE: usize = 1_000;
pub const DATASET_MAX_CACHED_PAGES: usize = 32;
pub const DATASET_MAX_COPY_CELLS: usize = 500_000;
const MAX_COPY_BYTES: usize = 32 * 1024 * 1024;
// 第 0 页常驻；可见页优先，即使单页超预算也要能显示。
const CACHE_BYTES: usize = 64 * 1024 * 1024;
const MAX_IN_FLIGHT: usize = 3;
pub const COPY_FLASH_HOLD_MS: u64 = 70;
pub const COPY_FLASH_DURATION_MS: u64 = 480;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CellCoord {
    pub row: usize,
    pub col: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CellRect {
    pub start_row: usize,
    pub end_row: usize,
    pub start_col: usize,
    pub end_col: usize,
}

impl CellRect {
    pub fn single(row: usize, col: usize) -> Self {
        Self {
            start_row: row,
            end_row: row,
            start_col: col,
            end_col: col,
        }
    }

    pub fn from_corners(a: CellCoord, b: CellCoord) -> Self {
        Self {
            start_row: a.row.min(b.row),
            end_row: a.row.max(b.row),
            start_col: a.col.min(b.col),
            end_col: a.col.max(b.col),
        }
    }

    pub fn contains(&self, row: usize, col: usize) -> bool {
        row >= self.start_row
            && row <= self.end_row
            && col >= self.start_col
            && col <= self.end_col
    }

    pub fn cell_count(&self) -> usize {
        let rows = self.end_row.saturating_sub(self.start_row).saturating_add(1);
        let cols = self.end_col.saturating_sub(self.start_col).saturating_add(1);
        rows.saturating_mul(cols)
    }

    fn clamp_to(&self, total_rows: usize, total_cols: usize) -> Option<Self> {
        if total_rows == 0 || total_cols == 0 {
            return None;
        }
        let max_r = total_rows - 1;
        let max_c = total_cols - 1;
        if self.start_row > max_r || self.start_col > max_c {
            return None;
        }
        Some(Self {
            start_row: self.start_row,
            end_row: self.end_row.min(max_r),
            start_col: self.start_col,
            end_col: self.end_col.min(max_c),
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CellSelectionEdges {
    pub selected: bool,
    pub top: bool,
    pub bottom: bool,
    pub left: bool,
    pub right: bool,
    pub corner_tl: bool,
    pub corner_tr: bool,
    pub corner_bl: bool,
    pub corner_br: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CopyResult {
    pub text: String,
    pub copied_cells: usize,
    pub copied_rows: usize,
    pub copied_cols: usize,
    pub skipped_unloaded: usize,
    pub truncated: bool,
}

#[derive(Clone, Debug, Default)]
pub struct CellSelection {
    pub ranges: Vec<CellRect>,
    deselected: HashSet<CellCoord>,
    anchor: Option<CellCoord>,
    lead: Option<CellCoord>,
    pub dragging: bool,
}

impl CellSelection {
    pub fn clear(&mut self) {
        self.ranges.clear();
        self.deselected.clear();
        self.anchor = None;
        self.lead = None;
        self.dragging = false;
    }

    pub fn is_empty(&self) -> bool {
        self.ranges.is_empty()
    }

    pub fn lead(&self) -> Option<CellCoord> {
        self.lead
    }

    #[allow(dead_code)]
    pub fn anchor(&self) -> Option<CellCoord> {
        self.anchor
    }

    #[allow(dead_code)]
    pub fn is_lead(&self, row: usize, col: usize) -> bool {
        self.lead == Some(CellCoord { row, col })
    }

    pub fn from_row(row: usize, total_cols: usize) -> Option<Self> {
        if total_cols == 0 {
            return None;
        }
        let mut sel = Self::default();
        sel.select_row(row, total_cols);
        Some(sel)
    }

    pub fn from_col(col: usize, total_rows: usize) -> Option<Self> {
        if total_rows == 0 {
            return None;
        }
        let mut sel = Self::default();
        sel.select_col(col, total_rows);
        Some(sel)
    }

    pub fn cell_edges(
        &self,
        row: usize,
        col: usize,
        total_rows: usize,
        total_cols: usize,
    ) -> CellSelectionEdges {
        if row >= total_rows || col >= total_cols || !self.is_selected(row, col) {
            return CellSelectionEdges::default();
        }
        let has_top = row > 0 && self.is_selected(row - 1, col);
        let has_bottom = row + 1 < total_rows && self.is_selected(row + 1, col);
        let has_left = col > 0 && self.is_selected(row, col - 1);
        let has_right = col + 1 < total_cols && self.is_selected(row, col + 1);
        CellSelectionEdges {
            selected: true,
            top: !has_top,
            bottom: !has_bottom,
            left: !has_left,
            right: !has_right,
            corner_tl: has_top && has_left && !self.is_selected(row - 1, col - 1),
            corner_tr: has_top && has_right && !self.is_selected(row - 1, col + 1),
            corner_bl: has_bottom && has_left && !self.is_selected(row + 1, col - 1),
            corner_br: has_bottom && has_right && !self.is_selected(row + 1, col + 1),
        }
    }

    pub fn is_selected(&self, row: usize, col: usize) -> bool {
        if self.deselected.contains(&CellCoord { row, col }) {
            return false;
        }
        self.ranges.iter().any(|r| r.contains(row, col))
    }

    pub fn mouse_down(&mut self, row: usize, col: usize, shift: bool, ctrl: bool) {
        let pos = CellCoord { row, col };
        if shift && !ctrl {
            let anchor = self.anchor.unwrap_or(pos);
            self.anchor = Some(anchor);
            self.lead = Some(pos);
            let rect = CellRect::from_corners(anchor, pos);
            if let Some(last) = self.ranges.last_mut() {
                *last = rect;
            } else {
                self.ranges.push(rect);
            }
            self.deselected.retain(|c| !rect.contains(c.row, c.col));
            self.dragging = true;
            return;
        }
        if ctrl {
            if self.is_selected(row, col) {
                self.deselected.insert(pos);
                self.lead = Some(pos);
                self.anchor = Some(pos);
                self.dragging = false;
                if self.ranges.len() == 1
                    && self.ranges[0] == CellRect::single(row, col)
                {
                    self.clear();
                }
            } else {
                self.deselected.remove(&pos);
                self.ranges.push(CellRect::single(row, col));
                self.anchor = Some(pos);
                self.lead = Some(pos);
                self.dragging = true;
            }
            return;
        }
        self.ranges.clear();
        self.deselected.clear();
        self.ranges.push(CellRect::single(row, col));
        self.anchor = Some(pos);
        self.lead = Some(pos);
        self.dragging = true;
    }

    pub fn drag_to(&mut self, row: usize, col: usize) -> bool {
        if !self.dragging {
            return false;
        }
        let pos = CellCoord { row, col };
        if self.lead == Some(pos) {
            return false;
        }
        let anchor = self.anchor.unwrap_or(pos);
        let rect = CellRect::from_corners(anchor, pos);
        if let Some(last) = self.ranges.last_mut() {
            *last = rect;
        } else {
            self.ranges.push(rect);
        }
        self.deselected.retain(|c| !rect.contains(c.row, c.col));
        self.lead = Some(pos);
        true
    }

    pub fn stop_drag(&mut self) {
        self.dragging = false;
    }

    pub fn right_click(&mut self, row: usize, col: usize) {
        if !self.is_selected(row, col) {
            self.mouse_down(row, col, false, false);
            self.stop_drag();
        }
    }

    pub fn move_lead(
        &mut self,
        d_row: isize,
        d_col: isize,
        extend: bool,
        total_rows: usize,
        total_cols: usize,
    ) -> Option<CellCoord> {
        if total_rows == 0 || total_cols == 0 {
            return None;
        }
        let cur = self.lead.unwrap_or(CellCoord { row: 0, col: 0 });
        let next_row = (cur.row as isize + d_row).clamp(0, total_rows as isize - 1) as usize;
        let next_col = (cur.col as isize + d_col).clamp(0, total_cols as isize - 1) as usize;
        self.move_to(next_row, next_col, extend, total_rows, total_cols)
    }

    pub fn move_to(
        &mut self,
        row: usize,
        col: usize,
        extend: bool,
        total_rows: usize,
        total_cols: usize,
    ) -> Option<CellCoord> {
        if total_rows == 0 || total_cols == 0 {
            return None;
        }
        let target = CellCoord {
            row: row.min(total_rows - 1),
            col: col.min(total_cols - 1),
        };
        if extend {
            let anchor = self.anchor.unwrap_or(target);
            self.anchor = Some(anchor);
            self.lead = Some(target);
            let rect = CellRect::from_corners(anchor, target);
            if let Some(last) = self.ranges.last_mut() {
                *last = rect;
            } else {
                self.ranges.push(rect);
            }
            self.deselected.retain(|c| !rect.contains(c.row, c.col));
        } else {
            self.ranges.clear();
            self.deselected.clear();
            self.ranges.push(CellRect::single(target.row, target.col));
            self.anchor = Some(target);
            self.lead = Some(target);
        }
        self.dragging = false;
        Some(target)
    }

    pub fn select_all(&mut self, total_rows: usize, total_cols: usize) {
        if total_rows == 0 || total_cols == 0 {
            self.clear();
            return;
        }
        self.ranges.clear();
        self.deselected.clear();
        self.ranges.push(CellRect {
            start_row: 0,
            end_row: total_rows - 1,
            start_col: 0,
            end_col: total_cols - 1,
        });
        if self.anchor.is_none() {
            self.anchor = Some(CellCoord { row: 0, col: 0 });
        }
        if self.lead.is_none() {
            self.lead = Some(CellCoord { row: 0, col: 0 });
        }
        self.dragging = false;
    }

    pub fn select_row(&mut self, row: usize, total_cols: usize) {
        if total_cols == 0 {
            return;
        }
        self.ranges.clear();
        self.deselected.clear();
        self.ranges.push(CellRect {
            start_row: row,
            end_row: row,
            start_col: 0,
            end_col: total_cols - 1,
        });
        self.anchor = Some(CellCoord { row, col: 0 });
        self.lead = Some(CellCoord { row, col: 0 });
        self.dragging = false;
    }

    pub fn select_col(&mut self, col: usize, total_rows: usize) {
        if total_rows == 0 {
            return;
        }
        self.ranges.clear();
        self.deselected.clear();
        self.ranges.push(CellRect {
            start_row: 0,
            end_row: total_rows - 1,
            start_col: col,
            end_col: col,
        });
        self.anchor = Some(CellCoord { row: 0, col });
        self.lead = Some(CellCoord { row: 0, col });
        self.dragging = false;
    }

    pub fn selected_count(&self, total_rows: usize, total_cols: usize) -> usize {
        if self.ranges.is_empty() || total_rows == 0 || total_cols == 0 {
            return 0;
        }
        if self.ranges.len() == 1 {
            let Some(rect) = self.ranges[0].clamp_to(total_rows, total_cols) else {
                return 0;
            };
            let removed = self
                .deselected
                .iter()
                .filter(|c| rect.contains(c.row, c.col))
                .count();
            return rect.cell_count().saturating_sub(removed);
        }
        let mut total = 0usize;
        let mut counted_rects: Vec<CellRect> = Vec::with_capacity(self.ranges.len());
        for raw in &self.ranges {
            let Some(rect) = raw.clamp_to(total_rows, total_cols) else {
                continue;
            };
            let raw_cells = rect.cell_count();
            if raw_cells > DATASET_MAX_COPY_CELLS {
                return DATASET_MAX_COPY_CELLS;
            }
            for r in rect.start_row..=rect.end_row {
                for c in rect.start_col..=rect.end_col {
                    if self.deselected.contains(&CellCoord { row: r, col: c }) {
                        continue;
                    }
                    if counted_rects.iter().any(|prev| prev.contains(r, c)) {
                        continue;
                    }
                    total += 1;
                    if total >= DATASET_MAX_COPY_CELLS {
                        return total;
                    }
                }
            }
            counted_rects.push(rect);
        }
        total
    }

    pub fn summary_label(&self, total_rows: usize, total_cols: usize) -> Option<String> {
        if self.ranges.is_empty() || total_rows == 0 || total_cols == 0 {
            return None;
        }
        if self.ranges.len() == 1 && self.deselected.is_empty() {
            let rect = self.ranges[0].clamp_to(total_rows, total_cols)?;
            let r_cnt = rect.end_row - rect.start_row + 1;
            let c_cnt = rect.end_col - rect.start_col + 1;
            if r_cnt == 1 && c_cnt == 1 {
                return Some(format!(
                    "已选 1 个单元格 (行 {}, 列 {})",
                    rect.start_row + 1,
                    rect.start_col + 1
                ));
            }
            return Some(format!("已选 {r_cnt} 行 × {c_cnt} 列"));
        }
        let count = self.selected_count(total_rows, total_cols);
        if count == 0 {
            None
        } else if count >= DATASET_MAX_COPY_CELLS {
            Some(format!("已选 {count}+ 个单元格"))
        } else {
            Some(format!("已选 {count} 个单元格"))
        }
    }

    pub fn format_tsv<'a>(
        &self,
        total_rows: usize,
        total_cols: usize,
        include_headers: bool,
        col_name: impl Fn(usize) -> &'a str,
        cell_value: impl Fn(usize, usize) -> Option<&'a str>,
    ) -> Option<CopyResult> {
        if self.ranges.is_empty() || total_rows == 0 || total_cols == 0 {
            return None;
        }

        let single_rect = if self.ranges.len() == 1 && self.deselected.is_empty() {
            self.ranges[0].clamp_to(total_rows, total_cols)
        } else {
            None
        };

        let too_large = || Some(CopyResult { truncated: true, ..Default::default() });
        if single_rect.is_some_and(|rect| rect.cell_count() > DATASET_MAX_COPY_CELLS) {
            return too_large();
        }
        // 单个单元格（不含表头）：直接返回原始值，不附加多余换行或引号。
        if !include_headers
            && let Some(rect) = single_rect
            && rect.start_row == rect.end_row
            && rect.start_col == rect.end_col
        {
            return match cell_value(rect.start_row, rect.start_col) {
                Some(val) if val.len() > MAX_COPY_BYTES => too_large(),
                Some(val) => Some(CopyResult {
                    text: val.to_string(),
                    copied_cells: 1,
                    copied_rows: 1,
                    copied_cols: 1,
                    skipped_unloaded: 0,
                    truncated: false,
                }),
                None => Some(CopyResult {
                    text: String::new(),
                    copied_cells: 0,
                    copied_rows: 0,
                    copied_cols: 0,
                    skipped_unloaded: 1,
                    truncated: false,
                }),
            };
        }

        // 连续矩形按行直接写出，不为每一行分配有序集合节点。
        let (rows, cols): (Box<dyn Iterator<Item = usize>>, Vec<usize>) = if let Some(rect) = single_rect {
            (Box::new(rect.start_row..=rect.end_row), (rect.start_col..=rect.end_col).collect())
        } else {
            let mut selected_rows = BTreeSet::new();
            let mut selected_cols = BTreeSet::new();
            for raw in &self.ranges {
                let Some(rect) = raw.clamp_to(total_rows, total_cols) else {
                    continue;
                };
                for c in rect.start_col..=rect.end_col {
                    selected_cols.insert(c);
                    if selected_cols.len().saturating_mul(selected_rows.len().max(1)) > DATASET_MAX_COPY_CELLS {
                        return too_large();
                    }
                }
                for r in rect.start_row..=rect.end_row {
                    let row_has_cell = (rect.start_col..=rect.end_col)
                        .any(|c| !self.deselected.contains(&CellCoord { row: r, col: c }));
                    if row_has_cell {
                        selected_rows.insert(r);
                        if selected_rows.len().saturating_mul(selected_cols.len().max(1))
                            > DATASET_MAX_COPY_CELLS
                        {
                            return too_large();
                        }
                    }
                }
            }
            if selected_rows.is_empty() || selected_cols.is_empty() { return None; }
            (Box::new(selected_rows.into_iter()), selected_cols.into_iter().collect())
        };
        let mut text = String::new();
        let mut copied_cells = 0usize;
        let mut copied_rows = 0usize;
        let mut skipped_unloaded = 0usize;

        if include_headers {
            for (i, &c) in cols.iter().enumerate() {
                if i > 0 {
                    text.push('\t');
                }
                if !push_tsv_field(&mut text, col_name(c)) { return too_large(); }
            }
            text.push('\n');
        }

        for r in rows {
            if copied_rows > 0 { text.push('\n'); }
            copied_rows += 1;
            for (i, &c) in cols.iter().enumerate() {
                if i > 0 {
                    text.push('\t');
                }
                if single_rect.is_none() && !self.is_selected(r, c) {
                    continue;
                }
                match cell_value(r, c) {
                    Some(val) => {
                        if !push_tsv_field(&mut text, val) { return too_large(); }
                        copied_cells += 1;
                    }
                    None => {
                        skipped_unloaded += 1;
                    }
                }
            }
        }

        if text.len() > MAX_COPY_BYTES { return too_large(); }
        Some(CopyResult {
            text,
            copied_cells,
            copied_rows,
            copied_cols: cols.len(),
            skipped_unloaded,
            truncated: false,
        })
    }
}

#[derive(Clone, Debug)]
pub struct CopyFlash {
    pub target: CellSelection,
    pub started_at: std::time::Instant,
}

impl CopyFlash {
    pub fn new(target: CellSelection, started_at: std::time::Instant) -> Self {
        Self { target, started_at }
    }

    pub fn duration() -> std::time::Duration {
        std::time::Duration::from_millis(COPY_FLASH_DURATION_MS)
    }

    pub fn is_finished(&self, now: std::time::Instant) -> bool {
        now.saturating_duration_since(self.started_at) >= Self::duration()
    }

    /// Peak-hold for `COPY_FLASH_HOLD_MS`, then quadratic ease-out to `0.0` at `COPY_FLASH_DURATION_MS`.
    pub fn intensity(&self, now: std::time::Instant) -> f32 {
        let elapsed = now.saturating_duration_since(self.started_at).as_secs_f32();
        let total = (COPY_FLASH_DURATION_MS as f32) / 1000.0;
        if elapsed >= total {
            return 0.0;
        }
        let hold = (COPY_FLASH_HOLD_MS as f32) / 1000.0;
        if elapsed <= hold {
            return 1.0;
        }
        let u = ((elapsed - hold) / (total - hold)).clamp(0.0, 1.0);
        let inv = 1.0 - u;
        inv * inv
    }

    pub fn cell_intensity(&self, row: usize, col: usize, now: std::time::Instant) -> f32 {
        if self.target.is_selected(row, col) {
            self.intensity(now)
        } else {
            0.0
        }
    }
}

fn push_tsv_field(out: &mut String, field: &str) -> bool {
    let remaining = MAX_COPY_BYTES.saturating_sub(out.len());
    if field.len() > remaining { return false; }
    if field.contains(['\t', '\n', '\r', '"']) {
        if field.len() + 2 + field.matches('"').count() > remaining { return false; }
        out.push('"');
        for ch in field.chars() {
            if ch == '"' {
                out.push('"');
            }
            out.push(ch);
        }
        out.push('"');
    } else {
        out.push_str(field);
    }
    true
}

/// 服务端虚拟分页 LRU 缓存。第 0 页保存在 `DatasetTable::rows` 中以避免重复拷贝。
#[derive(Clone, Debug)]
pub struct VirtualPageCache {
    pub page_size: usize,
    total_rows: usize,
    pub has_more_unknown_end: bool,
    pages: HashMap<usize, (Vec<Vec<String>>, usize)>,
    cached_bytes: usize,
    byte_limit: usize,
    failed_pages: HashSet<usize>,
    page_lru: VecDeque<usize>,
    loading_pages: HashSet<usize>,
    visible_rows: Range<usize>,
}

impl Default for VirtualPageCache {
    fn default() -> Self {
        Self::new_complete(0)
    }
}

impl VirtualPageCache {
    pub fn new_complete(rows_len: usize) -> Self {
        Self {
            page_size: DATASET_PAGE_SIZE,
            total_rows: rows_len,
            has_more_unknown_end: false,
            pages: HashMap::new(),
            cached_bytes: 0,
            byte_limit: CACHE_BYTES,
            failed_pages: HashSet::new(),
            page_lru: VecDeque::new(),
            loading_pages: HashSet::new(),
            visible_rows: 0..0,
        }
    }

    pub fn new_virtual(total_rows: usize, has_more_unknown_end: bool) -> Self {
        Self {
            has_more_unknown_end,
            ..Self::new_complete(total_rows)
        }
    }

    pub fn total_rows(&self) -> usize {
        self.total_rows
    }

    pub fn is_virtual(&self, page0_len: usize) -> bool {
        self.total_rows > page0_len || self.has_more_unknown_end
    }

    pub fn cached_row_count(&self, page0_len: usize) -> usize {
        page0_len + self.pages.values().map(|(rows, _)| rows.len()).sum::<usize>()
    }

    pub fn is_loading(&self) -> bool {
        !self.loading_pages.is_empty()
    }

    pub fn set_visible_range(&mut self, range: Range<usize>) {
        if self.visible_rows == range { return; }
        self.visible_rows = range;
        self.failed_pages.clear();
        self.evict_if_needed();
        if self.pages.is_empty() || self.visible_rows.is_empty() {
            return;
        }
        let start_p = self.visible_rows.start / self.page_size;
        let end_p = self.visible_rows.end.saturating_sub(1) / self.page_size;
        for p in start_p..=end_p.min(start_p.saturating_add(DATASET_MAX_CACHED_PAGES - 1)) {
            if self.pages.contains_key(&p) { self.touch_lru(p); }
        }
    }

    pub fn row_slice<'a>(&'a self, page0: &'a [Vec<String>], source_row: usize) -> Option<&'a [String]> {
        if source_row < page0.len() {
            return page0.get(source_row).map(Vec::as_slice);
        }
        let page_idx = source_row / self.page_size;
        let inner_idx = source_row % self.page_size;
        if page_idx == 0 {
            return None;
        }
        self.pages
            .get(&page_idx)
            .and_then(|(rows, _)| rows.get(inner_idx))
            .map(Vec::as_slice)
    }

    /// 遍历当前内存中已加载的全部数据行（第 0 页 + 分页缓存中的已加载页）。
    pub fn iter_cached_rows<'a>(&'a self, page0: &'a [Vec<String>]) -> impl Iterator<Item = &'a [String]> {
        let mut page_indices: Vec<usize> = self.pages.keys().copied().collect();
        page_indices.sort_unstable();
        page0.iter().map(Vec::as_slice).chain(
            page_indices
                .into_iter()
                .filter_map(|ix| self.pages.get(&ix).map(|(rows, _)| rows.iter().map(Vec::as_slice)))
                .flatten(),
        )
    }

    pub fn missing_pages_for_visible(&self, page0_len: usize) -> Vec<usize> {
        if !self.is_virtual(page0_len) || self.total_rows == 0 || self.visible_rows.is_empty() {
            return Vec::new();
        }
        let max_page = self.total_rows.saturating_sub(1) / self.page_size;
        let start = self.visible_rows.start / self.page_size;
        let end = ((self.visible_rows.end - 1) / self.page_size).min(max_page)
            .min(start.saturating_add(DATASET_MAX_CACHED_PAGES - 1));
        if start > end { return Vec::new(); }
        let room = MAX_IN_FLIGHT.saturating_sub(self.loading_pages.len());
        // 先交付视窗，再预取邻页。大页耗尽预算时不反复预取刚淘汰的邻页。
        let neighbors = [start.saturating_sub(1), end.saturating_add(1)];
        let prefetch = self.cached_bytes < self.byte_limit / 2 || self.pages.len() >= 3;
        (start..=end).chain(neighbors.into_iter().filter(|_| prefetch))
            .filter(|p| *p > 0 && *p <= max_page && !self.pages.contains_key(p)
                && !self.loading_pages.contains(p) && !self.failed_pages.contains(p))
            .take(room).collect()
    }

    pub fn mark_loading(&mut self, page_idx: usize) {
        if page_idx >= 1 {
            self.loading_pages.insert(page_idx);
        }
    }

    pub fn visible_page(&self, page: usize) -> bool {
        !self.visible_rows.is_empty() && page >= self.visible_rows.start / self.page_size
            && page <= (self.visible_rows.end - 1) / self.page_size
    }

    pub fn awaiting(&self, offset: usize) -> bool {
        offset % self.page_size == 0 && self.loading_pages.contains(&(offset / self.page_size))
    }

    pub fn clear_loading(&mut self, page_idx: usize) {
        if self.loading_pages.remove(&page_idx) { self.failed_pages.insert(page_idx); }
    }

    pub fn insert_page(
        &mut self,
        page0_len: usize,
        offset: usize,
        mut rows: Vec<Vec<String>>,
        col_count: usize,
        has_more: bool,
        total_rows: Option<u64>,
    ) {
        let page_idx = offset / self.page_size;
        self.loading_pages.remove(&page_idx);
        for row in &mut rows {
            row.resize(col_count, String::new());
        }
        let fetched_len = rows.len();
        if page_idx >= 1 && fetched_len > 0 {
            let bytes = rows.capacity() * size_of::<Vec<String>>() + rows.iter().map(|r| {
                r.capacity() * size_of::<String>() + r.iter().map(String::capacity).sum::<usize>()
            }).sum::<usize>();
            if let Some((_, previous)) = self.pages.insert(page_idx, (rows, bytes)) {
                self.cached_bytes -= previous;
            }
            self.cached_bytes += bytes;
            self.touch_lru(page_idx);
            self.evict_if_needed();
        } else if fetched_len == 0 {
            self.failed_pages.insert(page_idx);
        }

        if let Some(total) = total_rows {
            self.total_rows = (usize::try_from(total).unwrap_or(usize::MAX)).max(page0_len);
            self.has_more_unknown_end = false;
        } else if self.has_more_unknown_end {
            let end_pos = offset.saturating_add(fetched_len);
            if has_more {
                self.total_rows = self
                    .total_rows
                    .max(end_pos.saturating_add(self.page_size));
            } else {
                self.total_rows = end_pos.max(page0_len);
                self.has_more_unknown_end = false;
            }
        }
    }

    fn touch_lru(&mut self, page_idx: usize) {
        self.page_lru.retain(|&p| p != page_idx);
        self.page_lru.push_back(page_idx);
    }

    fn evict_if_needed(&mut self) {
        let vis_start = self.visible_rows.start / self.page_size;
        let vis_end = self.visible_rows.end.saturating_sub(1) / self.page_size;
        let mut attempts = self.page_lru.len();
        while (self.pages.len() > DATASET_MAX_CACHED_PAGES || self.cached_bytes > self.byte_limit) && attempts > 0 {
            attempts -= 1;
            let Some(oldest) = self.page_lru.pop_front() else {
                break;
            };
            let is_visible = !self.visible_rows.is_empty() && oldest >= vis_start && oldest <= vis_end;
            if is_visible {
                self.page_lru.push_back(oldest);
                continue;
            }
            if let Some((_, bytes)) = self.pages.remove(&oldest) { self.cached_bytes -= bytes; }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cell_selection_supports_drag_shift_ctrl_keyboard_and_select_all() {
        let mut sel = CellSelection::default();
        sel.mouse_down(1, 1, false, false);
        assert!(sel.is_selected(1, 1));
        assert_eq!(sel.selected_count(10, 10), 1);

        // 反向拖拽矩形
        assert!(sel.drag_to(3, 0));
        assert!(!sel.drag_to(3, 0));
        assert!(sel.is_selected(1, 0));
        assert!(sel.is_selected(2, 1));
        assert!(sel.is_selected(3, 0));
        assert!(!sel.is_selected(0, 0));
        assert_eq!(sel.selected_count(10, 10), 6);
        assert_eq!(
            sel.summary_label(10, 10).as_deref(),
            Some("已选 3 行 × 2 列")
        );
        sel.stop_drag();
        assert!(!sel.drag_to(5, 5));

        // Ctrl+Click 取消单格，再 Ctrl+Click 添加另一格
        sel.mouse_down(2, 1, false, true);
        assert!(!sel.is_selected(2, 1));
        assert_eq!(sel.selected_count(10, 10), 5);
        sel.mouse_down(7, 4, false, true);
        assert!(sel.is_selected(7, 4));
        assert_eq!(sel.selected_count(10, 10), 6);

        // 右键选中区域内保持多选，区域外重置为单格
        sel.right_click(1, 0);
        assert_eq!(sel.selected_count(10, 10), 6);
        sel.right_click(9, 9);
        assert_eq!(sel.selected_count(10, 10), 1);
        assert!(sel.is_selected(9, 9));

        // Shift+Arrow 扩展选区
        assert_eq!(
            sel.move_lead(-1, -2, true, 10, 10),
            Some(CellCoord { row: 8, col: 7 })
        );
        assert_eq!(sel.selected_count(10, 10), 6);

        // 百万级 Ctrl+A 为 O(1)
        sel.select_all(1_000_000, 50);
        assert!(sel.is_selected(500_000, 25));
        assert_eq!(sel.selected_count(1_000_000, 50), 50_000_000);
        assert_eq!(
            sel.summary_label(1_000_000, 50).as_deref(),
            Some("已选 1000000 行 × 50 列")
        );
    }

    #[test]
    fn format_tsv_handles_single_rect_non_contiguous_headers_and_unloaded() {
        let cols = ["ID", "Name", "Note"];
        let data = [
            ["1", "Alice", "ok"],
            ["2", "Bob\tB", "line1\nline2"],
            ["3", "Say \"Hi\"", "end"],
        ];
        let mut sel = CellSelection::default();
        // 单格不带表头返回原值
        sel.mouse_down(1, 1, false, false);
        let one = sel
            .format_tsv(3, 3, false, |c| cols[c], |r, c| Some(data[r][c]))
            .unwrap();
        assert_eq!(one.text, "Bob\tB");
        assert_eq!(one.copied_cells, 1);

        // 矩形带表头与特殊字符转义
        sel.drag_to(2, 2);
        let rect = sel
            .format_tsv(3, 3, true, |c| cols[c], |r, c| Some(data[r][c]))
            .unwrap();
        assert_eq!(
            rect.text,
            "Name\tNote\n\"Bob\tB\"\t\"line1\nline2\"\n\"Say \"\"Hi\"\"\"\tend"
        );
        assert_eq!(rect.copied_cells, 4);
        assert_eq!(rect.copied_rows, 2);
        assert_eq!(rect.copied_cols, 2);

        // 非连续多选 + 未加载分页统计
        sel.mouse_down(0, 0, false, false);
        sel.mouse_down(2, 2, false, true);
        let multi = sel
            .format_tsv(
                3,
                3,
                false,
                |c| cols[c],
                |r, c| if r == 2 { None } else { Some(data[r][c]) },
            )
            .unwrap();
        assert_eq!(multi.text, "1\t\n\t");
        assert_eq!(multi.copied_cells, 1);
        assert_eq!(multi.skipped_unloaded, 1);
    }

    #[test]
    fn virtual_page_cache_tracks_visible_prefetch_lru_and_unknown_end() {
        let page0: Vec<Vec<String>> = (0..DATASET_PAGE_SIZE)
            .map(|i| vec![i.to_string()])
            .collect();
        let mut cache = VirtualPageCache::new_virtual(100_000, false);
        cache.set_visible_range(0..20);
        // 预取第 1 页（跳过已加载的第 0 页）
        assert_eq!(cache.missing_pages_for_visible(page0.len()), vec![1]);
        cache.set_visible_range(50_000..50_030);
        assert_eq!(
            cache.missing_pages_for_visible(page0.len()),
            vec![50, 49, 51]
        );
        cache.mark_loading(50);
        assert_eq!(cache.missing_pages_for_visible(page0.len()), vec![49, 51]);
        let page50: Vec<Vec<String>> = (50_000..51_000).map(|i| vec![i.to_string()]).collect();
        cache.insert_page(page0.len(), 50_000, page50, 1, true, None);
        assert_eq!(
            cache.row_slice(&page0, 50_042),
            Some(&["50042".to_string()][..])
        );
        assert_eq!(cache.row_slice(&page0, 12), Some(&["12".to_string()][..]));
        assert!(cache.row_slice(&page0, 49_000).is_none());

        // LRU 淘汰保留当前可见页 50
        for p in 1..=(DATASET_MAX_CACHED_PAGES + 5) {
            if p == 50 {
                continue;
            }
            cache.insert_page(page0.len(), p * DATASET_PAGE_SIZE, vec![vec![p.to_string()]], 1, true, None);
        }
        assert!(cache.pages.len() <= DATASET_MAX_CACHED_PAGES);
        assert!(cache.pages.contains_key(&50));

        // 未知总行数（筛选模式）：渐进增长并在 !has_more 时收口
        let mut filt = VirtualPageCache::new_virtual(DATASET_PAGE_SIZE * 2, true);
        filt.insert_page(DATASET_PAGE_SIZE, DATASET_PAGE_SIZE, vec![vec!["x".into()]; 500], 1, false, None);
        assert_eq!(filt.total_rows(), 1_500);
        assert!(!filt.has_more_unknown_end);
    }

    #[test]
    fn dataset_cache_bounds_bytes_and_keeps_visible_until_scrolled() {
        let mut cache = VirtualPageCache::new_virtual(100_000, false);
        cache.byte_limit = 1024;
        cache.set_visible_range(1000..1010);
        cache.insert_page(1000, 1000, vec![vec![String::with_capacity(1200)]], 5, true, None);
        assert!(cache.cached_bytes > 1200);
        cache.insert_page(1000, 2000, vec![vec!["x".into()]], 5, true, None);
        assert!(cache.pages.contains_key(&1) && !cache.pages.contains_key(&2));
        cache.set_visible_range(2000..2010);
        assert_eq!(cache.cached_bytes, 0);
        for n in [3, 5, 7] {
            cache.insert_page(1000, 2000, vec![vec![String::new(); n]], n, true, None);
            assert_eq!(cache.cached_bytes, cache.pages[&2].1);
        }
    }

    #[test]
    fn dataset_cache_fast_scroll_refills_latest_view_and_can_retry_errors() {
        let mut c = VirtualPageCache::new_virtual(1_000_000, false);
        c.set_visible_range(3999..4001);
        let first = c.missing_pages_for_visible(1000);
        assert_eq!(&first[..2], &[3, 4]);
        for p in first { c.mark_loading(p); }
        for p in 10..90 {
            c.set_visible_range(p*1000..p*1000+50);
            assert!(c.missing_pages_for_visible(1000).is_empty());
        }
        assert!(!c.awaiting(3001) && c.awaiting(3000));
        c.clear_loading(3);
        assert_eq!(c.missing_pages_for_visible(1000), [89]);
        c.mark_loading(89);
        c.clear_loading(89);
        assert!(!c.missing_pages_for_visible(1000).contains(&89));
        c.set_visible_range(89001..89050);
        assert_eq!(c.missing_pages_for_visible(1000), [89]);
    }

    #[test]
    fn dataset_copy_rejects_excess_cells_before_formatting_and_limits_escaped_bytes() {
        let mut s = CellSelection::default();
        s.select_all(1_000_000, 200);
        let res = s.format_tsv(1_000_000, 200, true, |_| panic!(), |_, _| panic!()).unwrap();
        assert!(res.truncated && res.text.is_empty());
        let field = "\"".repeat(32_768);
        s.select_all(512, 1);
        let res = s.format_tsv(512, 1, false, |_| "c", |_, _| Some(&field)).unwrap();
        assert!(res.truncated && res.text.is_empty());
    }

    #[test]
    fn cell_selection_edges_hide_inner_borders_and_outline_outer_perimeter() {
        let mut sel = CellSelection::default();

        // 单格：四边均为外边框
        sel.mouse_down(1, 1, false, false);
        assert_eq!(
            sel.cell_edges(1, 1, 5, 5),
            CellSelectionEdges {
                selected: true,
                top: true,
                bottom: true,
                left: true,
                right: true,
                corner_tl: false,
                corner_tr: false,
                corner_bl: false,
                corner_br: false,
            }
        );
        // 未选中与越界返回默认
        assert_eq!(sel.cell_edges(0, 0, 5, 5), CellSelectionEdges::default());
        assert_eq!(sel.cell_edges(5, 5, 5, 5), CellSelectionEdges::default());

        // 3×3 矩形：(1,1)..=(3,3)
        sel.drag_to(3, 3);
        sel.stop_drag();
        // 左上角
        assert_eq!(
            sel.cell_edges(1, 1, 5, 5),
            CellSelectionEdges {
                selected: true,
                top: true,
                bottom: false,
                left: true,
                right: false,
                ..Default::default()
            }
        );
        // 上边中间
        assert_eq!(
            sel.cell_edges(1, 2, 5, 5),
            CellSelectionEdges {
                selected: true,
                top: true,
                bottom: false,
                left: false,
                right: false,
                ..Default::default()
            }
        );
        // 中心格：无任何边框线
        assert_eq!(
            sel.cell_edges(2, 2, 5, 5),
            CellSelectionEdges {
                selected: true,
                ..Default::default()
            }
        );
        // 右下角
        assert_eq!(
            sel.cell_edges(3, 3, 5, 5),
            CellSelectionEdges {
                selected: true,
                top: false,
                bottom: true,
                left: false,
                right: true,
                ..Default::default()
            }
        );

        // Ctrl+Click 取消右下角 (2,2) 形成凹角：以 2×2 矩形 (0,0)..=(1,1) 取消 (1,1) 得到 L 形
        sel.mouse_down(0, 0, false, false);
        sel.drag_to(1, 1);
        sel.stop_drag();
        sel.mouse_down(1, 1, false, true);
        assert_eq!(
            sel.cell_edges(0, 0, 3, 3),
            CellSelectionEdges {
                selected: true,
                top: true,
                bottom: false,
                left: true,
                right: false,
                corner_br: true,
                ..Default::default()
            }
        );
        assert_eq!(
            sel.cell_edges(0, 1, 3, 3),
            CellSelectionEdges {
                selected: true,
                top: true,
                bottom: true,
                left: false,
                right: true,
                ..Default::default()
            }
        );
        assert_eq!(
            sel.cell_edges(1, 0, 3, 3),
            CellSelectionEdges {
                selected: true,
                top: false,
                bottom: true,
                left: true,
                right: true,
                ..Default::default()
            }
        );

        // 分离的两个单元格各自拥有完整四边
        sel.mouse_down(0, 0, false, false);
        sel.mouse_down(2, 2, false, true);
        assert_eq!(
            sel.cell_edges(0, 0, 3, 3),
            CellSelectionEdges {
                selected: true,
                top: true,
                bottom: true,
                left: true,
                right: true,
                ..Default::default()
            }
        );
        assert_eq!(
            sel.cell_edges(2, 2, 3, 3),
            CellSelectionEdges {
                selected: true,
                top: true,
                bottom: true,
                left: true,
                right: true,
                ..Default::default()
            }
        );

        // 边界钳制：选区延伸到表格最末行末列
        sel.select_all(2, 2);
        assert_eq!(
            sel.cell_edges(1, 1, 2, 2),
            CellSelectionEdges {
                selected: true,
                top: false,
                bottom: true,
                left: false,
                right: true,
                ..Default::default()
            }
        );
    }

    #[test]
    fn copy_flash_holds_peak_fades_smoothly_and_finishes() {
        use std::time::{Duration, Instant};

        let mut target = CellSelection::default();
        target.mouse_down(1, 1, false, false);
        target.drag_to(2, 2);
        target.stop_drag();

        let t0 = Instant::now();
        let flash = CopyFlash::new(target, t0);

        // 保持阶段均为 1.0
        assert_eq!(flash.intensity(t0), 1.0);
        assert_eq!(flash.intensity(t0 + Duration::from_millis(50)), 1.0);
        assert!(!flash.is_finished(t0 + Duration::from_millis(50)));

        // 衰减阶段严格单调递减且位于 (0, 1)
        let i_150 = flash.intensity(t0 + Duration::from_millis(150));
        let i_300 = flash.intensity(t0 + Duration::from_millis(300));
        assert!(i_150 > 0.0 && i_150 < 1.0, "expected 0 < i_150 < 1, got {i_150}");
        assert!(i_300 > 0.0 && i_300 < 1.0, "expected 0 < i_300 < 1, got {i_300}");
        assert!(i_150 > i_300, "expected i_150 ({i_150}) > i_300 ({i_300})");

        // 结束后强度为 0 且标记完成
        let t_end = t0 + Duration::from_millis(COPY_FLASH_DURATION_MS);
        assert_eq!(flash.intensity(t_end), 0.0);
        assert!(flash.is_finished(t_end));

        // 作用域仅限被复制的单元格
        assert_eq!(flash.cell_intensity(1, 1, t0), 1.0);
        assert_eq!(flash.cell_intensity(2, 2, t0 + Duration::from_millis(150)), i_150);
        assert_eq!(flash.cell_intensity(0, 0, t0), 0.0);
    }

    #[test]
    fn column_quick_stats_handles_numeric_missing_and_top_values() {
        let vals = ["10", "20", ".", "", "30", "20"];
        let stats = compute_column_quick_stats(
            "ADAM.ADSL".into(),
            "AGE".into(),
            6,
            vals.iter().copied(),
        );
        assert_eq!(stats.loaded_rows, 6);
        assert_eq!(stats.non_missing, 4);
        assert_eq!(stats.missing, 2);
        assert_eq!(stats.unique_non_missing, 3);
        assert!(!stats.is_partial_sample);
        let num = stats.numeric.as_ref().unwrap();
        assert_eq!(num.count, 4);
        assert_eq!(num.min, 10.0);
        assert_eq!(num.max, 30.0);
        assert_eq!(num.mean, 20.0);
        assert_eq!(num.median, 20.0);
        assert_eq!(stats.top_values[0], ("20".to_string(), 2));
        let summary = stats.format_summary_text();
        assert!(summary.contains("ADAM.ADSL.AGE"));
        assert!(summary.contains("均值: 20"));
    }

    #[test]
    fn column_quick_stats_handles_character_and_partial_sample() {
        let vals = ["M", "F", "F", "M", "F", ""];
        let stats = compute_column_quick_stats(
            "SDTM.DM".into(),
            "SEX".into(),
            100,
            vals.iter().copied(),
        );
        assert!(stats.is_partial_sample);
        assert_eq!(stats.loaded_rows, 6);
        assert_eq!(stats.total_rows, 100);
        assert!(stats.numeric.is_none());
        assert_eq!(stats.non_missing, 5);
        assert_eq!(stats.missing, 1);
        assert_eq!(stats.top_values, vec![("F".into(), 3), ("M".into(), 2)]);
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct NumericColumnStats {
    pub count: usize,
    pub min: f64,
    pub max: f64,
    pub mean: f64,
    pub median: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ColumnQuickStats {
    pub dataset_label: String,
    pub column_name: String,
    pub loaded_rows: usize,
    pub total_rows: usize,
    pub is_partial_sample: bool,
    pub non_missing: usize,
    pub missing: usize,
    pub unique_non_missing: usize,
    pub numeric: Option<NumericColumnStats>,
    pub top_values: Vec<(String, usize)>,
}

impl ColumnQuickStats {
    pub fn missing_pct(&self) -> f64 {
        if self.loaded_rows == 0 {
            0.0
        } else {
            (self.missing as f64) * 100.0 / (self.loaded_rows as f64)
        }
    }

    pub fn format_summary_text(&self) -> String {
        let mut out = format!(
            "{}.{} — 已加载 {} / {} 行{}\n非空: {} | 缺失: {} ({:.1}%) | 唯一值: {}\n",
            self.dataset_label,
            self.column_name,
            self.loaded_rows,
            self.total_rows,
            if self.is_partial_sample { "（部分采样）" } else { "" },
            self.non_missing,
            self.missing,
            self.missing_pct(),
            self.unique_non_missing,
        );
        if let Some(n) = &self.numeric {
            out.push_str(&format!(
                "数值统计 — 最小: {} | 中位: {} | 均值: {} | 最大: {}\n",
                format_stat_num(n.min),
                format_stat_num(n.median),
                format_stat_num(n.mean),
                format_stat_num(n.max),
            ));
        }
        if !self.top_values.is_empty() {
            out.push_str("高频取值:\n");
            for (val, cnt) in &self.top_values {
                let pct = if self.non_missing == 0 {
                    0.0
                } else {
                    (*cnt as f64) * 100.0 / (self.non_missing as f64)
                };
                out.push_str(&format!("  {val}\t{cnt} ({pct:.1}%)\n"));
            }
        }
        out
    }
}

pub fn format_stat_num(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 1e15 {
        format!("{:.0}", v)
    } else {
        let s = format!("{:.4}", v);
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

pub fn compute_column_quick_stats<'a>(
    dataset_label: String,
    column_name: String,
    total_rows: usize,
    values: impl Iterator<Item = &'a str>,
) -> ColumnQuickStats {
    let mut loaded_rows = 0usize;
    let mut missing = 0usize;
    let mut non_missing = 0usize;
    let mut freq: HashMap<String, usize> = HashMap::new();
    let mut all_numeric = true;
    let mut nums: Vec<f64> = Vec::new();

    for raw in values {
        loaded_rows += 1;
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed == "." {
            missing += 1;
            continue;
        }
        non_missing += 1;
        *freq.entry(trimmed.to_string()).or_insert(0) += 1;
        if all_numeric {
            match trimmed.parse::<f64>() {
                Ok(v) if v.is_finite() => nums.push(v),
                _ => {
                    all_numeric = false;
                    nums.clear();
                }
            }
        }
    }

    let unique_non_missing = freq.len();
    let mut top_values: Vec<(String, usize)> = freq.into_iter().collect();
    top_values.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    top_values.truncate(8);

    let numeric = if all_numeric && !nums.is_empty() {
        nums.sort_by(f64::total_cmp);
        let count = nums.len();
        let min = nums[0];
        let max = nums[count - 1];
        let sum: f64 = nums.iter().copied().sum();
        let mean = sum / (count as f64);
        let median = if count % 2 == 1 {
            nums[count / 2]
        } else {
            (nums[count / 2 - 1] + nums[count / 2]) / 2.0
        };
        Some(NumericColumnStats {
            count,
            min,
            max,
            mean,
            median,
        })
    } else {
        None
    };

    ColumnQuickStats {
        dataset_label,
        column_name,
        loaded_rows,
        total_rows: total_rows.max(loaded_rows),
        is_partial_sample: loaded_rows < total_rows,
        non_missing,
        missing,
        unique_non_missing,
        numeric,
        top_values,
    }
}
