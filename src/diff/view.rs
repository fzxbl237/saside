use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::scroll::{Scrollbar, ScrollbarMode};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

const TABLE_ZOOM_MIN: f32 = 0.5;
const TABLE_ZOOM_MAX: f32 = 2.5;
const TABLE_ZOOM_STEP: f32 = 0.1;

use super::engine::{
    build_detail_sides, parse_numeric_tolerance, Cell, CellDiff, ColumnDiff, CompareRequest,
    Dataset, DetailSegment, DetailSide, DiffData, DiffViewMode, GridPane, RowDiff,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DiffSubTab {
    Data,
    Metadata,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PickerKind {
    LeftLib,
    LeftDs,
    RightLib,
    RightDs,
    Keys,
    Columns,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum DiffLoadStatus {
    Idle,
    Loading,
    Ready,
    Error(String),
}

pub struct DiffView {
    pub seq: u64,
    pub left_lib: String,
    pub left_ds: String,
    pub right_lib: String,
    pub right_ds: String,

    libraries: Vec<String>,
    library_members: HashMap<String, Vec<String>>,
    loading_libs: HashSet<String>,

    status: DiffLoadStatus,
    pub diff: Option<DiffData>,
    view_mode: DiffViewMode,
    sub_tab: DiffSubTab,
    only_diffs: bool,

    keys: Vec<String>,
    hidden_columns: HashSet<String>,
    tolerance: f64,
    tolerance_err: Option<String>,
    tolerance_input: Entity<InputState>,

    search_input: Entity<InputState>,
    search_hits: Vec<(usize, usize)>,
    search_idx: usize,

    visible_rows: Vec<usize>,
    visible_cols: Vec<usize>,
    diff_hits: Vec<(usize, usize)>,
    diff_idx: usize,

    selected_cell: Option<(usize, usize)>,
    detail_hex_mode: bool,
    copy_notice: Option<String>,

    picker: Option<PickerKind>,
    picker_search: Entity<InputState>,

    pub(crate) row_scroll: UniformListScrollHandle,
    pub(crate) h_scroll: ScrollHandle,
    meta_scroll: ScrollHandle,
    pub(crate) table_zoom: f32,
    _subs: Vec<Subscription>,

    on_request_library: Rc<dyn Fn(String, &mut Window, &mut App)>,
    on_request_diff: Rc<dyn Fn(CompareRequest, &mut Window, &mut App)>,
    on_title_changed: Rc<dyn Fn(String, &mut App)>,
}

impl DiffView {
    pub fn new(
        seq: u64,
        initial: Option<CompareRequest>,
        libraries: Vec<String>,
        library_members: HashMap<String, Vec<String>>,
        on_request_library: Rc<dyn Fn(String, &mut Window, &mut App)>,
        on_request_diff: Rc<dyn Fn(CompareRequest, &mut Window, &mut App)>,
        on_title_changed: Rc<dyn Fn(String, &mut App)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let tolerance_input = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("容差 (如 1e-6)");
            if let Some(req) = &initial {
                if req.tolerance > 0.0 {
                    s.set_value(req.tolerance.to_string(), window, cx);
                }
            }
            s
        });
        let search_input = cx.new(|cx| InputState::new(window, cx).placeholder("搜索单元格…"));
        let picker_search = cx.new(|cx| InputState::new(window, cx).placeholder("筛选…"));

        let mut subs = Vec::new();
        subs.push(cx.subscribe(&tolerance_input, |this, state, ev, cx| {
            if matches!(ev, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                let raw = state.read(cx).value().to_string();
                match parse_numeric_tolerance(&raw) {
                    Ok(tol) => {
                        this.tolerance = tol;
                        this.tolerance_err = None;
                        if let Some(diff) = &mut this.diff {
                            diff.set_tolerance(tol);
                            this.rebuild_indices(cx);
                        }
                    }
                    Err(msg) => {
                        this.tolerance_err = Some(msg.to_string());
                    }
                }
                cx.notify();
            }
        }));
        subs.push(cx.subscribe(&search_input, |this, _, ev, cx| {
            if matches!(ev, InputEvent::Change) {
                this.update_search_hits(cx);
                cx.notify();
            } else if matches!(ev, InputEvent::PressEnter { .. }) {
                this.jump_search(true, cx);
            }
        }));
        subs.push(cx.subscribe(&picker_search, |_, _, ev, cx| {
            if matches!(ev, InputEvent::Change) {
                cx.notify();
            }
        }));

        let (left_lib, left_ds, right_lib, right_ds, keys, tolerance, status) = match initial {
            Some(req) => (
                req.base_lib,
                req.base_name,
                req.comp_lib,
                req.comp_name,
                req.keys,
                req.tolerance,
                DiffLoadStatus::Loading,
            ),
            None => (
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                Vec::new(),
                0.0,
                DiffLoadStatus::Idle,
            ),
        };

        Self {
            seq,
            left_lib,
            left_ds,
            right_lib,
            right_ds,
            libraries,
            library_members,
            loading_libs: HashSet::new(),
            status,
            diff: None,
            view_mode: DiffViewMode::Unified,
            sub_tab: DiffSubTab::Data,
            only_diffs: false,
            keys,
            hidden_columns: HashSet::new(),
            tolerance,
            tolerance_err: None,
            tolerance_input,
            search_input,
            search_hits: Vec::new(),
            search_idx: 0,
            visible_rows: Vec::new(),
            visible_cols: Vec::new(),
            diff_hits: Vec::new(),
            diff_idx: 0,
            selected_cell: None,
            detail_hex_mode: false,
            copy_notice: None,
            picker: None,
            picker_search,
            row_scroll: UniformListScrollHandle::new(),
            h_scroll: ScrollHandle::new(),
            meta_scroll: ScrollHandle::new(),
            table_zoom: 1.0,
            _subs: subs,
            on_request_library,
            on_request_diff,
            on_title_changed,
        }
    }

    pub fn current_request(&self) -> Option<CompareRequest> {
        if self.left_lib.is_empty()
            || self.left_ds.is_empty()
            || self.right_lib.is_empty()
            || self.right_ds.is_empty()
        {
            return None;
        }
        Some(CompareRequest {
            base_lib: self.left_lib.clone(),
            base_name: self.left_ds.clone(),
            comp_lib: self.right_lib.clone(),
            comp_name: self.right_ds.clone(),
            keys: self.keys.clone(),
            tolerance: self.tolerance,
        })
    }

    pub fn is_blank(&self) -> bool {
        self.left_lib.is_empty()
            && self.left_ds.is_empty()
            && self.right_lib.is_empty()
            && self.right_ds.is_empty()
            && self.diff.is_none()
    }

    pub fn sync_libraries(
        &mut self,
        libraries: Vec<String>,
        members: HashMap<String, Vec<String>>,
        cx: &mut Context<Self>,
    ) {
        self.libraries = libraries;
        for (lib, list) in members {
            self.loading_libs.remove(&lib.to_ascii_uppercase());
            self.library_members.insert(lib.to_ascii_uppercase(), list);
        }
        cx.notify();
    }

    pub fn set_library_members(&mut self, lib: &str, members: Vec<String>, cx: &mut Context<Self>) {
        let key = lib.to_ascii_uppercase();
        self.loading_libs.remove(&key);
        self.library_members.insert(key, members);
        cx.notify();
    }

    pub fn reset_for_new_workspace(&mut self, cx: &mut Context<Self>) {
        self.libraries.clear();
        self.library_members.clear();
        self.loading_libs.clear();
        self.diff = None;
        self.visible_rows.clear();
        self.visible_cols.clear();
        self.diff_hits.clear();
        self.search_hits.clear();
        self.selected_cell = None;
        self.h_scroll.set_offset(point(px(0.), px(0.)));
        self.status = DiffLoadStatus::Idle;
        cx.notify();
    }

    pub fn mark_loading(&mut self, req: &CompareRequest, cx: &mut Context<Self>) {
        self.left_lib = req.base_lib.clone();
        self.left_ds = req.base_name.clone();
        self.right_lib = req.comp_lib.clone();
        self.right_ds = req.comp_name.clone();
        self.keys = req.keys.clone();
        self.tolerance = req.tolerance;
        self.status = DiffLoadStatus::Loading;
        self.selected_cell = None;
        self.h_scroll.set_offset(point(px(0.), px(0.)));
        self.copy_notice = None;
        let title = format!("QC: {} vs {}", req.base_label(), req.comp_label());
        (self.on_title_changed)(title, cx);
        cx.notify();
    }

    pub fn set_loaded(
        &mut self,
        req: CompareRequest,
        result: Result<(Dataset, Dataset), String>,
        cx: &mut Context<Self>,
    ) {
        self.left_lib = req.base_lib.clone();
        self.left_ds = req.base_name.clone();
        self.right_lib = req.comp_lib.clone();
        self.right_ds = req.comp_name.clone();
        self.keys = req.keys.clone();
        self.tolerance = req.tolerance;
        let title = format!("QC: {} vs {}", req.base_label(), req.comp_label());
        (self.on_title_changed)(title, cx);
        match result {
            Ok((left, right)) => {
                let data = DiffData::build_configured(
                    left,
                    right,
                    self.tolerance,
                    self.hidden_columns.clone(),
                    self.keys.clone(),
                );
                self.diff = Some(data);
                self.status = DiffLoadStatus::Ready;
                self.selected_cell = None;
                self.h_scroll.set_offset(point(px(0.), px(0.)));
                self.rebuild_indices(cx);
                // 若存在差异，默认聚焦第一个差异单元格便于直接看详情。
                if let Some(&first) = self.diff_hits.first() {
                    self.selected_cell = Some(first);
                }
            }
            Err(err) => {
                self.diff = None;
                self.visible_rows.clear();
                self.visible_cols.clear();
                self.diff_hits.clear();
                self.search_hits.clear();
                self.selected_cell = None;
                self.status = DiffLoadStatus::Error(err);
            }
        }
        cx.notify();
    }

    fn rebuild_indices(&mut self, cx: &mut Context<Self>) {
        if let Some(diff) = &self.diff {
            self.visible_cols = diff.visible_col_indices();
            self.visible_rows = diff.visible_row_indices(self.only_diffs);
            self.diff_hits = diff.diff_positions(&self.visible_rows, &self.visible_cols);
            self.diff_idx = 0;
            self.update_search_hits(cx);
        } else {
            self.visible_cols.clear();
            self.visible_rows.clear();
            self.diff_hits.clear();
            self.search_hits.clear();
        }
    }

    fn update_search_hits(&mut self, cx: &mut Context<Self>) {
        let query = self.search_input.read(cx).value().to_string();
        self.search_hits = match &self.diff {
            Some(diff) => diff.search_matches(&query, &self.visible_rows, &self.visible_cols),
            None => Vec::new(),
        };
        self.search_idx = 0;
    }

    fn adjust_table_zoom(&mut self, delta: f32, cx: &mut Context<Self>) {
        let next = (((self.table_zoom + delta) * 10.0).round() / 10.0)
            .clamp(TABLE_ZOOM_MIN, TABLE_ZOOM_MAX);
        if (next - self.table_zoom).abs() > f32::EPSILON {
            self.table_zoom = next;
            cx.notify();
        }
    }

    fn reset_table_zoom(&mut self, cx: &mut Context<Self>) {
        if (self.table_zoom - 1.0).abs() > f32::EPSILON {
            self.table_zoom = 1.0;
            cx.notify();
        }
    }

    fn scroll_to_cell(&mut self, data_row: usize, col_idx: usize) {
        if let Some(pos) = self.visible_rows.iter().position(|&r| r == data_row) {
            self.row_scroll.scroll_to_item(pos, ScrollStrategy::Center);
        }
        if let Some(vis_ci) = self.visible_cols.iter().position(|&c| c == col_idx) {
            let z = self.table_zoom;
            let is_split = self.view_mode == DiffViewMode::Split;
            let gutter_w = (56.0 * z).round();
            let col_w = ((if is_split { 130.0 } else { 155.0 }) * z).round();
            let col_left = gutter_w + vis_ci as f32 * col_w;
            let col_right = col_left + col_w;
            let viewport_w = f32::from(self.h_scroll.bounds().size.width);
            if viewport_w > 0.0 {
                let scrollbar_w = f32::from(Scrollbar::width());
                let cur_x = f32::from(self.h_scroll.offset().x);
                let visible_left = -cur_x;
                let visible_right = visible_left + (viewport_w - scrollbar_w).max(0.0);
                let max_x = f32::from(self.h_scroll.max_offset().x).max(0.0);
                let next_x = if col_left < visible_left + gutter_w {
                    -(col_left - gutter_w).max(0.0)
                } else if col_right > visible_right {
                    -(col_right - (viewport_w - scrollbar_w).max(0.0)).max(0.0)
                } else {
                    cur_x
                }
                .clamp(-max_x, 0.0);
                if (next_x - cur_x).abs() > 0.5 {
                    self.h_scroll.set_offset(point(px(next_x), px(0.)));
                }
            }
        }
    }

    fn jump_diff(&mut self, forward: bool, cx: &mut Context<Self>) {
        if self.diff_hits.is_empty() {
            return;
        }
        if forward {
            self.diff_idx = (self.diff_idx + 1) % self.diff_hits.len();
        } else {
            self.diff_idx = (self.diff_idx + self.diff_hits.len() - 1) % self.diff_hits.len();
        }
        let target = self.diff_hits[self.diff_idx];
        self.selected_cell = Some(target);
        self.scroll_to_cell(target.0, target.1);
        cx.notify();
    }

    fn jump_search(&mut self, forward: bool, cx: &mut Context<Self>) {
        if self.search_hits.is_empty() {
            return;
        }
        if forward {
            self.search_idx = (self.search_idx + 1) % self.search_hits.len();
        } else {
            self.search_idx = (self.search_idx + self.search_hits.len() - 1) % self.search_hits.len();
        }
        let target = self.search_hits[self.search_idx];
        self.selected_cell = Some(target);
        self.scroll_to_cell(target.0, target.1);
        cx.notify();
    }

    fn trigger_compare(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw_tol = self.tolerance_input.read(cx).value().to_string();
        match parse_numeric_tolerance(&raw_tol) {
            Ok(tol) => {
                self.tolerance = tol;
                self.tolerance_err = None;
            }
            Err(msg) => {
                self.tolerance_err = Some(msg.to_string());
                cx.notify();
                return;
            }
        }
        let Some(req) = self.current_request() else {
            self.status = DiffLoadStatus::Error("请先分别选择左右两侧的逻辑库和数据集".into());
            cx.notify();
            return;
        };
        self.picker = None;
        self.mark_loading(&req, cx);
        (self.on_request_diff)(req, window, cx);
    }

    fn swap_sides(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        std::mem::swap(&mut self.left_lib, &mut self.right_lib);
        std::mem::swap(&mut self.left_ds, &mut self.right_ds);
        if self.current_request().is_some() {
            self.trigger_compare(window, cx);
        } else {
            cx.notify();
        }
    }

    fn open_picker(&mut self, kind: PickerKind, window: &mut Window, cx: &mut Context<Self>) {
        if self.picker == Some(kind) {
            self.picker = None;
            cx.notify();
            return;
        }
        if kind == PickerKind::LeftDs && !self.left_lib.is_empty() {
            self.ensure_library_loaded(&self.left_lib.clone(), window, cx);
        } else if kind == PickerKind::RightDs && !self.right_lib.is_empty() {
            self.ensure_library_loaded(&self.right_lib.clone(), window, cx);
        }
        self.picker_search.update(cx, |s, cx| {
            s.set_value("", window, cx);
            s.focus(window, cx);
        });
        self.picker = Some(kind);
        cx.notify();
    }

    fn ensure_library_loaded(&mut self, lib: &str, window: &mut Window, cx: &mut Context<Self>) {
        let key = lib.to_ascii_uppercase();
        if self.library_members.contains_key(&key) || self.loading_libs.contains(&key) {
            return;
        }
        self.loading_libs.insert(key.clone());
        (self.on_request_library)(key, window, cx);
    }

    fn toggle_key(&mut self, col_upper: String, cx: &mut Context<Self>) {
        if let Some(pos) = self.keys.iter().position(|k| k == &col_upper) {
            self.keys.remove(pos);
        } else {
            self.keys.push(col_upper);
        }
        if let Some(diff) = &mut self.diff {
            diff.configure(self.hidden_columns.clone(), self.keys.clone());
            self.rebuild_indices(cx);
        }
        cx.notify();
    }

    fn toggle_hidden_col(&mut self, col_upper: String, cx: &mut Context<Self>) {
        if !self.hidden_columns.insert(col_upper.clone()) {
            self.hidden_columns.remove(&col_upper);
        }
        if let Some(diff) = &mut self.diff {
            diff.configure(self.hidden_columns.clone(), self.keys.clone());
            self.rebuild_indices(cx);
        }
        cx.notify();
    }

    fn copy_text(&mut self, text: String, label: &str, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.copy_notice = Some(format!("已复制{label}"));
        cx.notify();
    }

    fn render_selector_bar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = cx.theme();
        let make_btn = |id: &'static str, label: String, kind: PickerKind, active: bool| {
            Button::new(id)
                .small()
                .outline()
                .when(active, |b| b.primary())
                .label(label)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_picker(kind, window, cx);
                }))
        };
        let l_lib_lbl = if self.left_lib.is_empty() { "选择逻辑库 ▼".into() } else { format!("{} ▼", self.left_lib) };
        let l_ds_lbl = if self.left_ds.is_empty() { "选择数据集 ▼".into() } else { format!("{} ▼", self.left_ds) };
        let r_lib_lbl = if self.right_lib.is_empty() { "选择逻辑库 ▼".into() } else { format!("{} ▼", self.right_lib) };
        let r_ds_lbl = if self.right_ds.is_empty() { "选择数据集 ▼".into() } else { format!("{} ▼", self.right_ds) };
        let can_compare = self.current_request().is_some();

        h_flex()
            .flex_none()
            .w_full()
            .px(px(12.))
            .py(px(8.))
            .gap(px(8.))
            .items_center()
            .flex_wrap()
            .bg(colors.sidebar)
            .border_b_1()
            .border_color(colors.border)
            .child(div().text_size(px(11.5)).font_weight(FontWeight::SEMIBOLD).text_color(colors.danger).child("基准 (Base)"))
            .child(make_btn("diff-left-lib", l_lib_lbl, PickerKind::LeftLib, self.picker == Some(PickerKind::LeftLib)))
            .child(make_btn("diff-left-ds", l_ds_lbl, PickerKind::LeftDs, self.picker == Some(PickerKind::LeftDs)))
            .child(
                Button::new("diff-swap")
                    .xsmall()
                    .ghost()
                    .label("⇄ 互换")
                    .on_click(cx.listener(|this, _, window, cx| this.swap_sides(window, cx))),
            )
            .child(div().text_size(px(11.5)).font_weight(FontWeight::SEMIBOLD).text_color(colors.success).child("对比 (Compare)"))
            .child(make_btn("diff-right-lib", r_lib_lbl, PickerKind::RightLib, self.picker == Some(PickerKind::RightLib)))
            .child(make_btn("diff-right-ds", r_ds_lbl, PickerKind::RightDs, self.picker == Some(PickerKind::RightDs)))
            .child(
                Button::new("diff-run")
                    .small()
                    .primary()
                    .label("开始比对")
                    .disabled(!can_compare || self.status == DiffLoadStatus::Loading)
                    .on_click(cx.listener(|this, _, window, cx| this.trigger_compare(window, cx))),
            )
            .when_some(self.copy_notice.clone(), |el, note| {
                el.child(div().ml_auto().text_size(px(11.)).text_color(colors.success).child(note))
            })
    }

    fn render_summary_and_toolbar(&self, diff: &DiffData, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = cx.theme();
        let pill = |text: String, bg: Hsla, fg: Hsla| {
            div()
                .px(px(7.))
                .py(px(2.))
                .rounded(px(4.))
                .bg(bg)
                .text_size(px(11.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(fg)
                .child(text)
        };

        let mut summary = h_flex().gap(px(6.)).items_center().flex_wrap();
        if let Some(agree) = diff.agreement_label() {
            summary = summary.child(pill(format!("✓ {agree}"), colors.success.opacity(0.16), colors.success));
        } else {
            if diff.changed_cells > 0 {
                summary = summary.child(pill(format!("值变更 {}", diff.changed_cells), colors.warning.opacity(0.2), colors.warning));
            }
            if diff.changed_rows > 0 {
                summary = summary.child(pill(format!("变更行 {}", diff.changed_rows), colors.warning.opacity(0.14), colors.warning));
            }
            if diff.left_only_rows > 0 {
                summary = summary.child(pill(format!("仅左行 {}", diff.left_only_rows), colors.danger.opacity(0.18), colors.danger));
            }
            if diff.right_only_rows > 0 {
                summary = summary.child(pill(format!("仅右行 {}", diff.right_only_rows), colors.success.opacity(0.18), colors.success));
            }
            if diff.left_only_cols > 0 {
                summary = summary.child(pill(format!("仅左列 {}", diff.left_only_cols), colors.danger.opacity(0.18), colors.danger));
            }
            if diff.right_only_cols > 0 {
                summary = summary.child(pill(format!("仅右列 {}", diff.right_only_cols), colors.success.opacity(0.18), colors.success));
            }
        }
        if diff.properties.has_changes() {
            summary = summary.child(pill(
                format!("属性差异 {} 项 / {} 变量", diff.properties.changed_fields, diff.properties.changed_variables),
                colors.accent.opacity(0.18),
                colors.accent_foreground,
            ));
        }
        if diff.hidden_column_count() > 0 {
            summary = summary.child(pill(
                format!("已隐藏 {} 列", diff.hidden_column_count()),
                colors.muted.opacity(0.45),
                colors.muted_foreground,
            ));
        }
        if let Some(warn) = diff.key_report.warning() {
            summary = summary.child(pill(format!("⚠ {warn}"), colors.warning.opacity(0.2), colors.warning));
        }

        let diff_counter = if self.diff_hits.is_empty() {
            "0/0".to_string()
        } else {
            format!("{}/{}", self.diff_idx + 1, self.diff_hits.len())
        };
        let search_counter = if self.search_hits.is_empty() {
            String::new()
        } else {
            format!("{}/{}", self.search_idx + 1, self.search_hits.len())
        };

        let toolbar = h_flex()
            .gap(px(6.))
            .items_center()
            .flex_wrap()
            .child(
                Button::new("diff-mode-unified")
                    .xsmall()
                    .when(self.view_mode == DiffViewMode::Unified, |b| b.primary())
                    .when(self.view_mode != DiffViewMode::Unified, |b| b.outline())
                    .label("单表")
                    .on_click(cx.listener(|this, _, _, cx| {
                        if this.view_mode != DiffViewMode::Unified {
                            this.view_mode = DiffViewMode::Unified;
                            this.h_scroll.set_offset(point(px(0.), px(0.)));
                            cx.notify();
                        }
                    })),
            )
            .child(
                Button::new("diff-mode-split")
                    .xsmall()
                    .when(self.view_mode == DiffViewMode::Split, |b| b.primary())
                    .when(self.view_mode != DiffViewMode::Split, |b| b.outline())
                    .label("双表")
                    .on_click(cx.listener(|this, _, _, cx| {
                        if this.view_mode != DiffViewMode::Split {
                            this.view_mode = DiffViewMode::Split;
                            this.h_scroll.set_offset(point(px(0.), px(0.)));
                            cx.notify();
                        }
                    })),
            )
            .child(
                Button::new("diff-tab-data")
                    .xsmall()
                    .when(self.sub_tab == DiffSubTab::Data, |b| b.primary())
                    .when(self.sub_tab != DiffSubTab::Data, |b| b.outline())
                    .label("数据")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.sub_tab = DiffSubTab::Data;
                        cx.notify();
                    })),
            )
            .child(
                Button::new("diff-tab-meta")
                    .xsmall()
                    .when(self.sub_tab == DiffSubTab::Metadata, |b| b.primary())
                    .when(self.sub_tab != DiffSubTab::Metadata, |b| b.outline())
                    .label("元数据")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.sub_tab = DiffSubTab::Metadata;
                        cx.notify();
                    })),
            )
            .child(
                Button::new("diff-only-diffs")
                    .xsmall()
                    .when(self.only_diffs, |b| b.primary())
                    .when(!self.only_diffs, |b| b.outline())
                    .label("只看差异")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.only_diffs = !this.only_diffs;
                        this.rebuild_indices(cx);
                        cx.notify();
                    })),
            )
            .child(
                Button::new("diff-keys-btn")
                    .xsmall()
                    .outline()
                    .label(format!("主键 ({})", self.keys.len()))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_picker(PickerKind::Keys, window, cx);
                    })),
            )
            .child(
                Button::new("diff-cols-btn")
                    .xsmall()
                    .outline()
                    .label(format!("列管理 ({}/{})", diff.visible_column_count(), diff.columns.len()))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_picker(PickerKind::Columns, window, cx);
                    })),
            )
            .child(div().w(px(110.)).child(Input::new(&self.tolerance_input).xsmall()))
            .child(div().w(px(150.)).child(Input::new(&self.search_input).xsmall()))
            .when(!search_counter.is_empty(), |el| {
                el.child(div().text_size(px(11.)).text_color(colors.muted_foreground).child(search_counter))
                    .child(Button::new("diff-search-prev").xsmall().ghost().label("↑").on_click(cx.listener(|this, _, _, cx| this.jump_search(false, cx))))
                    .child(Button::new("diff-search-next").xsmall().ghost().label("↓").on_click(cx.listener(|this, _, _, cx| this.jump_search(true, cx))))
            })
            .child(div().text_size(px(11.)).text_color(colors.muted_foreground).child(format!("差异 {diff_counter}")))
            .child(Button::new("diff-prev").xsmall().outline().label("上一差异").disabled(self.diff_hits.is_empty()).on_click(cx.listener(|this, _, _, cx| this.jump_diff(false, cx))))
            .child(Button::new("diff-next").xsmall().outline().label("下一差异").disabled(self.diff_hits.is_empty()).on_click(cx.listener(|this, _, _, cx| this.jump_diff(true, cx))))
            .child({
                let pct = (self.table_zoom * 100.0).round() as i32;
                Button::new("diff-zoom-reset")
                    .xsmall()
                    .when(pct != 100, |b| b.outline())
                    .when(pct == 100, |b| b.ghost())
                    .label(format!("{pct}%"))
                    .tooltip("Ctrl + 滚轮缩放表格，点击重置为 100%")
                    .on_click(cx.listener(|this, _, _, cx| this.reset_table_zoom(cx)))
            })
            .when_some(self.tolerance_err.clone(), |el, err| {
                el.child(div().text_size(px(11.)).text_color(colors.danger).child(err))
            });

        v_flex()
            .flex_none()
            .w_full()
            .px(px(12.))
            .py(px(6.))
            .gap(px(6.))
            .border_b_1()
            .border_color(colors.border)
            .bg(colors.background)
            .child(summary)
            .child(toolbar)
    }

    fn render_data_grid(&self, diff: &DiffData, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme();
        let row_count = self.visible_rows.len();
        let col_count = self.visible_cols.len();
        if col_count == 0 {
            return v_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .child(div().text_size(px(12.5)).text_color(colors.muted_foreground).child("当前没有可显示的列，请在“列管理”中勾选显示。"))
                .into_any_element();
        }
        if row_count == 0 {
            let msg = if self.only_diffs {
                "没有差异行（已开启“只看差异”）"
            } else {
                "数据集为空（0 行）"
            };
            return v_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .child(div().text_size(px(12.5)).text_color(colors.muted_foreground).child(msg))
                .into_any_element();
        }

        let is_split = self.view_mode == DiffViewMode::Split;
        let z = self.table_zoom;
        let gutter_w = (56.0_f32 * z).round();
        let col_w = ((if is_split { 130.0_f32 } else { 155.0_f32 }) * z).round();
        let header_h = (28.0_f32 * z).round();
        let row_h = (24.0_f32 * z).round();
        let divider_w = (2.0_f32 * z).max(1.0).round();
        let header_font = 11.5_f32 * z;
        let gutter_font = 11.0_f32 * z;
        let cell_font = 11.5_f32 * z;
        let header_px = (8.0_f32 * z).round();
        let cell_px = (6.0_f32 * z).round();
        let scrollbar_w = f32::from(Scrollbar::width());
        let mono = colors.mono_font_family.clone();

        let total_w = if is_split {
            (gutter_w + col_count as f32 * col_w) * 2.0 + divider_w
        } else {
            gutter_w + col_count as f32 * col_w
        };
        let content_w = total_w + scrollbar_w;

        let render_header_cells = |pane: GridPane| {
            let mut row = h_flex()
                .flex_none()
                .h(px(header_h))
                .items_center()
                .bg(colors.sidebar)
                .border_b_1()
                .border_color(colors.border)
                .child(
                    div()
                        .w(px(gutter_w))
                        .h_full()
                        .flex_none()
                        .px(px(cell_px))
                        .flex()
                        .items_center()
                        .justify_center()
                        .border_r_1()
                        .border_color(colors.border)
                        .text_size(px(gutter_font))
                        .text_color(colors.muted_foreground)
                        .child(match pane {
                            GridPane::Unified => "行(左/右)",
                            GridPane::SplitLeft => "左行",
                            GridPane::SplitRight => "右行",
                        }),
                );
            for &ci in &self.visible_cols {
                let col = &diff.columns[ci];
                let (fg, suffix) = match col.diff {
                    ColumnDiff::LeftOnly => (colors.danger, " (仅左)"),
                    ColumnDiff::RightOnly => (colors.success, " (仅右)"),
                    ColumnDiff::Changed => (colors.warning, " *"),
                    ColumnDiff::Same => (colors.foreground, ""),
                };
                row = row.child(
                    div()
                        .w(px(col_w))
                        .h_full()
                        .flex_none()
                        .px(px(header_px))
                        .flex()
                        .items_center()
                        .truncate()
                        .border_r_1()
                        .border_color(colors.border)
                        .text_size(px(header_font))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(fg)
                        .child(format!("{}{suffix}", col.name)),
                );
            }
            row
        };

        let header = if is_split {
            h_flex()
                .flex_none()
                .w(px(total_w))
                .child(render_header_cells(GridPane::SplitLeft))
                .child(div().w(px(divider_w)).h(px(header_h)).bg(colors.primary.opacity(0.5)))
                .child(render_header_cells(GridPane::SplitRight))
                .into_any_element()
        } else {
            div()
                .flex_none()
                .w(px(total_w))
                .child(render_header_cells(GridPane::Unified))
                .into_any_element()
        };

        let mut list = uniform_list(
            "diff-data-list",
            row_count,
            cx.processor(move |this, range: Range<usize>, _window, cx| {
                let Some(diff) = this.diff.as_ref() else {
                    return Vec::new();
                };
                let theme = cx.theme();
                let danger = theme.danger;
                let success = theme.success;
                let warning = theme.warning;
                let border = theme.border;
                let muted_fg = theme.muted_foreground;
                let primary = theme.primary;
                let fg = theme.foreground;
                let mut out: Vec<AnyElement> = Vec::with_capacity(range.len());
                for vis_ix in range {
                    let Some(&data_row) = this.visible_rows.get(vis_ix) else {
                        continue;
                    };
                    let row_diff = diff.row_diff(data_row);
                    let row_bg = match row_diff {
                        RowDiff::LeftOnly => danger.opacity(0.10),
                        RowDiff::RightOnly => success.opacity(0.10),
                        RowDiff::Changed => warning.opacity(0.06),
                        RowDiff::Same => gpui_kit::transparent_black(),
                    };

                    let build_side = |pane: GridPane, cx: &mut Context<Self>| {
                        let gutter_txt = diff
                            .row_side_gutter_label(data_row, pane)
                            .unwrap_or_default();
                        let mut r = h_flex()
                            .h(px(row_h))
                            .items_center()
                            .bg(row_bg)
                            .border_b_1()
                            .border_color(border.opacity(0.6))
                            .child(
                                div()
                                    .w(px(gutter_w))
                                    .h_full()
                                    .flex_none()
                                    .px(px(cell_px))
                                    .flex()
                                    .items_center()
                                    .justify_end()
                                    .border_r_1()
                                    .border_color(border.opacity(0.6))
                                    .font_family(mono.clone())
                                    .text_size(px(gutter_font))
                                    .text_color(muted_fg)
                                    .child(gutter_txt),
                            );
                        for &ci in &this.visible_cols {
                            let cdiff = diff.cell_diff(data_row, ci);
                            let (l_opt, r_opt) = diff.formatted_for(data_row, ci, cdiff, Some(pane));
                            let text = match pane {
                                GridPane::Unified => match cdiff {
                                    CellDiff::Same => l_opt.unwrap_or_default(),
                                    CellDiff::LeftOnly => l_opt.unwrap_or_else(|| "[不存在]".into()),
                                    CellDiff::RightOnly => r_opt.unwrap_or_else(|| "[不存在]".into()),
                                    CellDiff::Changed => format!(
                                        "{} → {}",
                                        l_opt.unwrap_or_else(|| "[不存在]".into()),
                                        r_opt.unwrap_or_else(|| "[不存在]".into())
                                    ),
                                },
                                GridPane::SplitLeft => l_opt.unwrap_or_else(|| "[不存在]".into()),
                                GridPane::SplitRight => r_opt.unwrap_or_else(|| "[不存在]".into()),
                            };
                            let selected = this.selected_cell == Some((data_row, ci));
                            let cell_bg = match (pane, cdiff) {
                                (GridPane::SplitLeft, CellDiff::LeftOnly) => danger.opacity(0.22),
                                (GridPane::SplitRight, CellDiff::RightOnly) => success.opacity(0.22),
                                (GridPane::SplitLeft, CellDiff::Changed) => danger.opacity(0.16),
                                (GridPane::SplitRight, CellDiff::Changed) => success.opacity(0.16),
                                (GridPane::Unified, CellDiff::LeftOnly) => danger.opacity(0.20),
                                (GridPane::Unified, CellDiff::RightOnly) => success.opacity(0.20),
                                (GridPane::Unified, CellDiff::Changed) => warning.opacity(0.22),
                                _ => gpui_kit::transparent_black(),
                            };
                            let cell_id = SharedString::from(format!("diff-c-{pane:?}-{data_row}-{ci}"));
                            r = r.child(
                                div()
                                    .id(cell_id)
                                    .w(px(col_w))
                                    .h_full()
                                    .flex_none()
                                    .px(px(cell_px))
                                    .flex()
                                    .items_center()
                                    .truncate()
                                    .cursor_pointer()
                                    .bg(cell_bg)
                                    .border_r_1()
                                    .border_color(border.opacity(0.6))
                                    .when(selected, |s| s.border_1().border_color(primary))
                                    .font_family(mono.clone())
                                    .text_size(px(cell_font))
                                    .text_color(fg)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.selected_cell = Some((data_row, ci));
                                        cx.notify();
                                    }))
                                    .child(text),
                            );
                        }
                        r
                    };

                    let row_el = if is_split {
                        h_flex()
                            .w(px(total_w))
                            .h(px(row_h))
                            .child(build_side(GridPane::SplitLeft, cx))
                            .child(div().w(px(divider_w)).h(px(row_h)).bg(primary.opacity(0.45)))
                            .child(build_side(GridPane::SplitRight, cx))
                            .into_any_element()
                    } else {
                        div()
                            .w(px(total_w))
                            .h(px(row_h))
                            .child(build_side(GridPane::Unified, cx))
                            .into_any_element()
                    };
                    out.push(row_el);
                }
                out
            }),
        )
        .size_full()
        .pb(Scrollbar::width())
        .track_scroll(&self.row_scroll);
        list.style().restrict_scroll_to_axis = Some(true);

        let view_entity = cx.entity().clone();
        let h_scroll_wheel = self.h_scroll.clone();
        let wheel_interceptor = canvas(
            |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
            move |_bounds, hitbox, window, _cx| {
                let view = view_entity.clone();
                let h_scroll = h_scroll_wheel.clone();
                let line_height = window.line_height();
                window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                    if phase != DispatchPhase::Capture || !hitbox.should_handle_scroll(window) {
                        return;
                    }
                    if event.modifiers.control || event.modifiers.platform {
                        let delta = event.delta.pixel_delta(line_height);
                        let dy = f32::from(delta.y);
                        if dy.abs() > f32::EPSILON {
                            let step = if dy > 0.0 {
                                TABLE_ZOOM_STEP
                            } else {
                                -TABLE_ZOOM_STEP
                            };
                            view.update(cx, |this, cx| this.adjust_table_zoom(step, cx));
                        }
                        cx.stop_propagation();
                    } else if event.modifiers.shift {
                        let delta = event.delta.pixel_delta(line_height);
                        let dx = if !delta.x.is_zero() { delta.x } else { delta.y };
                        if !dx.is_zero() {
                            let max_x = h_scroll.max_offset().x.max(px(0.));
                            let cur = h_scroll.offset();
                            let next_x = (cur.x + dx).clamp(-max_x, px(0.));
                            if next_x != cur.x {
                                h_scroll.set_offset(point(next_x, cur.y));
                                view.update(cx, |_, cx| cx.notify());
                            }
                        }
                        cx.stop_propagation();
                    }
                });
            },
        )
        .absolute()
        .inset_0();

        div()
            .id("diff-grid-root")
            .test_support()
            .relative()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .w_full()
            .overflow_hidden()
            .child(wheel_interceptor)
            .child(
                div()
                    .id("diff-grid-hscroll")
                    .size_full()
                    .overflow_x_scroll()
                    .restrict_scroll_to_axis()
                    .track_scroll(&self.h_scroll)
                    .child(
                        v_flex()
                            .h_full()
                            .w(px(content_w))
                            .min_w_full()
                            .child(header)
                            .child(div().flex_1().min_h_0().w_full().overflow_hidden().child(list)),
                    ),
            )
            .child(
                div()
                    .id("diff-grid-vscrollbar-wrap")
                    .absolute()
                    .top(px(header_h))
                    .right_0()
                    .bottom(Scrollbar::width())
                    .w(Scrollbar::width())
                    .child(
                        Scrollbar::vertical(&self.row_scroll)
                            .id("diff-grid-vscrollbar")
                            .viewport_from_layout()
                            .mode(ScrollbarMode::Always),
                    ),
            )
            .child(
                div()
                    .id("diff-grid-hscrollbar-wrap")
                    .absolute()
                    .left_0()
                    .right(Scrollbar::width())
                    .bottom_0()
                    .h(Scrollbar::width())
                    .child(
                        Scrollbar::horizontal(&self.h_scroll)
                            .id("diff-grid-hscrollbar")
                            .viewport_from_layout()
                            .mode(ScrollbarMode::Always),
                    ),
            )
            .into_any_element()
    }

    fn render_metadata(&self, diff: &DiffData, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme();
        let report = &diff.properties;
        let row_line = |label: &str, l: Option<&str>, r: Option<&str>, changed: bool| {
            h_flex()
                .w_full()
                .px(px(10.))
                .py(px(4.))
                .gap(px(8.))
                .border_b_1()
                .border_color(colors.border.opacity(0.6))
                .when(changed, |s| s.bg(colors.warning.opacity(0.14)))
                .child(div().w(px(140.)).flex_none().text_size(px(11.5)).text_color(colors.muted_foreground).child(label.to_string()))
                .child(div().flex_1().min_w_0().truncate().text_size(px(11.5)).text_color(colors.foreground).child(l.unwrap_or("[不存在]").to_string()))
                .child(div().flex_1().min_w_0().truncate().text_size(px(11.5)).text_color(colors.foreground).child(r.unwrap_or("[不存在]").to_string()))
        };

        let mut content = v_flex()
            .id("diff-meta-scroll")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.meta_scroll)
            .p(px(12.))
            .pr(Scrollbar::width() + px(12.))
            .gap(px(12.))
            .child(
                v_flex()
                    .border_1()
                    .border_color(colors.border)
                    .rounded(px(6.))
                    .overflow_hidden()
                    .child(
                        div()
                            .px(px(10.))
                            .py(px(6.))
                            .bg(colors.sidebar)
                            .border_b_1()
                            .border_color(colors.border)
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("数据集元数据对比"),
                    )
                    .children(report.dataset.iter().map(|p| {
                        row_line(
                            p.label,
                            p.values[0].as_deref(),
                            p.values[1].as_deref(),
                            p.differs(),
                        )
                    })),
            );

        let mut var_box = v_flex()
            .border_1()
            .border_color(colors.border)
            .rounded(px(6.))
            .overflow_hidden()
            .child(
                div()
                    .px(px(10.))
                    .py(px(6.))
                    .bg(colors.sidebar)
                    .border_b_1()
                    .border_color(colors.border)
                    .text_size(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(format!(
                        "变量属性对比（共 {} 个变量，{} 个有差异）",
                        report.variables.len(),
                        report.changed_variables
                    )),
            );

        for vp in &report.variables {
            let changed = vp.differs();
            if self.only_diffs && !changed {
                continue;
            }
            let badge = match vp.present {
                [true, false] => "（仅左）",
                [false, true] => "（仅右）",
                _ if changed => "（属性差异）",
                _ => "（一致）",
            };
            var_box = var_box.child(
                div()
                    .px(px(10.))
                    .py(px(4.))
                    .bg(if changed {
                        colors.warning.opacity(0.18)
                    } else {
                        colors.sidebar.opacity(0.5)
                    })
                    .border_b_1()
                    .border_color(colors.border.opacity(0.6))
                    .text_size(px(11.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(format!("{}{badge}", vp.name)),
            );
            for field in &vp.fields {
                if self.only_diffs && !field.differs() {
                    continue;
                }
                var_box = var_box.child(row_line(
                    field.label,
                    field.values[0].as_deref(),
                    field.values[1].as_deref(),
                    field.differs(),
                ));
            }
        }
        content = content.child(var_box);
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .child(content)
            .child(
                div()
                    .absolute()
                    .top_0()
                    .right_0()
                    .bottom_0()
                    .w(Scrollbar::width())
                    .child(
                        Scrollbar::vertical(&self.meta_scroll)
                            .id("diff-meta-vscrollbar")
                            .viewport_from_layout()
                            .mode(ScrollbarMode::Always),
                    ),
            )
            .into_any_element()
    }

    fn render_detail_segments(
        side: &DetailSide,
        highlight_bg: Hsla,
        muted_fg: Hsla,
        fg: Hsla,
        mono: SharedString,
    ) -> AnyElement {
        let Some(segments) = &side.segments else {
            return div()
                .text_size(px(11.5))
                .text_color(muted_fg)
                .child("[不存在]")
                .into_any_element();
        };
        let mut row = h_flex().flex_wrap().items_center().gap_y(px(2.)).font_family(mono).text_size(px(12.));
        for seg in segments {
            match seg {
                DetailSegment::Text { text, changed_ranges } => {
                    let mut pos = 0usize;
                    for range in changed_ranges {
                        if range.start > pos {
                            row = row.child(div().text_color(fg).child(text[pos..range.start].to_string()));
                        }
                        row = row.child(div().bg(highlight_bg).text_color(fg).rounded(px(2.)).child(text[range.clone()].to_string()));
                        pos = range.end;
                    }
                    if pos < text.len() {
                        row = row.child(div().text_color(fg).child(text[pos..].to_string()));
                    }
                }
                DetailSegment::InvisibleTag { hex, changed } => {
                    row = row.child(
                        div()
                            .px(px(3.))
                            .rounded(px(2.))
                            .bg(if *changed { highlight_bg } else { muted_fg.opacity(0.2) })
                            .text_size(px(10.5))
                            .text_color(fg)
                            .child(format!("[{hex}]")),
                    );
                }
                DetailSegment::MissingTag { label, changed } => {
                    row = row.child(
                        div()
                            .px(px(4.))
                            .rounded(px(2.))
                            .bg(if *changed { highlight_bg } else { muted_fg.opacity(0.2) })
                            .text_color(fg)
                            .child(label.clone()),
                    );
                }
                DetailSegment::CharHex { display, hex, changed } => {
                    let label = match display {
                        Some(d) => format!("{d}({hex})"),
                        None => format!("[{hex}]"),
                    };
                    row = row.child(
                        div()
                            .mr(px(3.))
                            .px(px(2.))
                            .rounded(px(2.))
                            .when(*changed, |s| s.bg(highlight_bg))
                            .text_size(px(11.))
                            .text_color(fg)
                            .child(label),
                    );
                }
            }
        }
        row.into_any_element()
    }

    fn render_detail_panel(&self, diff: &DiffData, row: usize, col: usize, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme();
        let Some(column) = diff.columns.get(col) else {
            return div().into_any_element();
        };
        let (left_cell, right_cell) = diff.cells(row, col);
        let (left_fmt, right_fmt) = diff.column_formats(col);
        let cdiff = diff.cell_diff(row, col);
        let delta = match (left_cell, right_cell) {
            (Some(Cell::Number(a)), Some(Cell::Number(b)))
                if a != b && a.is_finite() && b.is_finite() =>
            {
                Some((a - b).abs())
            }
            _ => None,
        };
        let (left_side, right_side) = build_detail_sides(
            left_cell,
            right_cell,
            cdiff,
            left_fmt,
            right_fmt,
            self.detail_hex_mode,
        );
        let left_copy = left_cell.map(Cell::display).unwrap_or_default();
        let right_copy = right_cell.map(Cell::display).unwrap_or_default();
        let mono = colors.mono_font_family.clone();

        v_flex()
            .flex_none()
            .w_full()
            .max_h(px(170.))
            .border_t_1()
            .border_color(colors.border)
            .bg(colors.sidebar)
            .child(
                h_flex()
                    .px(px(12.))
                    .py(px(5.))
                    .gap(px(8.))
                    .items_center()
                    .border_b_1()
                    .border_color(colors.border.opacity(0.6))
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("{} · {}", diff.row_detail_label(row), column.name)),
                    )
                    .when_some(delta, |el, d| {
                        el.child(div().text_size(px(11.)).text_color(colors.warning).child(format!("Δ = {d}")))
                    })
                    .child(div().flex_1())
                    .child(
                        Button::new("diff-detail-hex")
                            .xsmall()
                            .when(self.detail_hex_mode, |b| b.primary())
                            .when(!self.detail_hex_mode, |b| b.outline())
                            .label("十六进制")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.detail_hex_mode = !this.detail_hex_mode;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("diff-copy-left")
                            .xsmall()
                            .ghost()
                            .label("复制左值")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.copy_text(left_copy.clone(), "左值", cx);
                            })),
                    )
                    .child(
                        Button::new("diff-copy-right")
                            .xsmall()
                            .ghost()
                            .label("复制右值")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.copy_text(right_copy.clone(), "右值", cx);
                            })),
                    )
                    .child(
                        Button::new("diff-detail-close")
                            .xsmall()
                            .ghost()
                            .label("×")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.selected_cell = None;
                                cx.notify();
                            })),
                    ),
            )
            .child(
                h_flex()
                    .id("diff-detail-scroll")
                    .w_full()
                    .p(px(10.))
                    .gap(px(10.))
                    .overflow_y_scroll()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .p(px(8.))
                            .gap(px(4.))
                            .rounded(px(4.))
                            .border_1()
                            .border_color(colors.danger.opacity(0.4))
                            .bg(colors.background)
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(colors.danger)
                                    .child(match &left_side.meta_hint {
                                        Some(h) => format!("- 左侧值（{} · {h}）", left_side.type_label),
                                        None => format!("- 左侧值（{}）", left_side.type_label),
                                    }),
                            )
                            .child(Self::render_detail_segments(
                                &left_side,
                                colors.danger.opacity(0.28),
                                colors.muted_foreground,
                                colors.foreground,
                                mono.clone(),
                            )),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .p(px(8.))
                            .gap(px(4.))
                            .rounded(px(4.))
                            .border_1()
                            .border_color(colors.success.opacity(0.4))
                            .bg(colors.background)
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(colors.success)
                                    .child(match &right_side.meta_hint {
                                        Some(h) => format!("+ 右侧值（{} · {h}）", right_side.type_label),
                                        None => format!("+ 右侧值（{}）", right_side.type_label),
                                    }),
                            )
                            .child(Self::render_detail_segments(
                                &right_side,
                                colors.success.opacity(0.28),
                                colors.muted_foreground,
                                colors.foreground,
                                mono,
                            )),
                    ),
            )
            .into_any_element()
    }

    fn render_picker_overlay(&self, kind: PickerKind, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme();
        let needle = self.picker_search.read(cx).value().to_string().to_lowercase();
        let matches = |s: &str| needle.is_empty() || s.to_lowercase().contains(&needle);

        let (title, rows): (&str, Vec<(String, String, bool)>) = match kind {
            PickerKind::LeftLib => (
                "选择基准逻辑库",
                self.libraries
                    .iter()
                    .filter(|l| matches(l))
                    .map(|l| (l.clone(), l.clone(), l.eq_ignore_ascii_case(&self.left_lib)))
                    .collect(),
            ),
            PickerKind::RightLib => (
                "选择对比逻辑库",
                self.libraries
                    .iter()
                    .filter(|l| matches(l))
                    .map(|l| (l.clone(), l.clone(), l.eq_ignore_ascii_case(&self.right_lib)))
                    .collect(),
            ),
            PickerKind::LeftDs => {
                let list = self
                    .library_members
                    .get(&self.left_lib.to_ascii_uppercase())
                    .cloned()
                    .unwrap_or_default();
                (
                    "选择基准数据集",
                    list.into_iter()
                        .filter(|d| matches(d))
                        .map(|d| {
                            let active = d.eq_ignore_ascii_case(&self.left_ds);
                            (d.clone(), d, active)
                        })
                        .collect(),
                )
            }
            PickerKind::RightDs => {
                let list = self
                    .library_members
                    .get(&self.right_lib.to_ascii_uppercase())
                    .cloned()
                    .unwrap_or_default();
                (
                    "选择对比数据集",
                    list.into_iter()
                        .filter(|d| matches(d))
                        .map(|d| {
                            let active = d.eq_ignore_ascii_case(&self.right_ds);
                            (d.clone(), d, active)
                        })
                        .collect(),
                )
            }
            PickerKind::Keys => {
                let cols = self
                    .diff
                    .as_ref()
                    .map(|d| {
                        d.columns
                            .iter()
                            .filter(|c| c.left.is_some() && c.right.is_some() && matches(&c.name))
                            .map(|c| {
                                let upper = c.name.to_ascii_uppercase();
                                let checked = self.keys.contains(&upper);
                                (c.name.clone(), upper, checked)
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                ("选择对齐主键（多选）", cols)
            }
            PickerKind::Columns => {
                let cols = self
                    .diff
                    .as_ref()
                    .map(|d| {
                        d.columns
                            .iter()
                            .filter(|c| matches(&c.name))
                            .map(|c| {
                                let upper = c.name.to_ascii_uppercase();
                                let visible = !self.hidden_columns.contains(&upper);
                                (c.name.clone(), upper, visible)
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                ("列管理（勾选显示）", cols)
            }
        };

        let is_loading_ds = match kind {
            PickerKind::LeftDs => self.loading_libs.contains(&self.left_lib.to_ascii_uppercase()),
            PickerKind::RightDs => self.loading_libs.contains(&self.right_lib.to_ascii_uppercase()),
            _ => false,
        };

        let mut list_el = v_flex()
            .id("diff-picker-list")
            .w_full()
            .max_h(px(280.))
            .overflow_y_scroll()
            .gap(px(2.));
        if is_loading_ds {
            list_el = list_el.child(
                h_flex()
                    .p(px(12.))
                    .gap(px(8.))
                    .items_center()
                    .child(Spinner::new().small())
                    .child(div().text_size(px(12.)).text_color(colors.muted_foreground).child("正在加载数据集列表…")),
            );
        } else if rows.is_empty() {
            list_el = list_el.child(
                div()
                    .p(px(12.))
                    .text_size(px(12.))
                    .text_color(colors.muted_foreground)
                    .child("暂无可选项"),
            );
        } else {
            for (idx, (label, val, checked)) in rows.into_iter().enumerate() {
                let display = match kind {
                    PickerKind::Keys | PickerKind::Columns => {
                        format!("{} {}", if checked { "☑" } else { "☐" }, label)
                    }
                    _ => {
                        if checked {
                            format!("✓ {label}")
                        } else {
                            label
                        }
                    }
                };
                list_el = list_el.child(
                    div()
                        .id(("diff-picker-row", idx))
                        .px(px(8.))
                        .py(px(5.))
                        .rounded(px(4.))
                        .cursor_pointer()
                        .text_size(px(12.))
                        .when(checked, |s| s.bg(colors.primary.opacity(0.16)).text_color(colors.foreground))
                        .when(!checked, |s| s.hover(|h| h.bg(colors.secondary)))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            match kind {
                                PickerKind::LeftLib => {
                                    if !this.left_lib.eq_ignore_ascii_case(&val) {
                                        this.left_lib = val.clone();
                                        this.left_ds.clear();
                                    }
                                    this.ensure_library_loaded(&val, window, cx);
                                    this.picker = Some(PickerKind::LeftDs);
                                    this.picker_search.update(cx, |s, cx| s.set_value("", window, cx));
                                }
                                PickerKind::RightLib => {
                                    if !this.right_lib.eq_ignore_ascii_case(&val) {
                                        this.right_lib = val.clone();
                                        this.right_ds.clear();
                                    }
                                    this.ensure_library_loaded(&val, window, cx);
                                    this.picker = Some(PickerKind::RightDs);
                                    this.picker_search.update(cx, |s, cx| s.set_value("", window, cx));
                                }
                                PickerKind::LeftDs => {
                                    this.left_ds = val.clone();
                                    this.picker = None;
                                    if this.current_request().is_some() {
                                        this.trigger_compare(window, cx);
                                        return;
                                    }
                                }
                                PickerKind::RightDs => {
                                    this.right_ds = val.clone();
                                    this.picker = None;
                                    if this.current_request().is_some() {
                                        this.trigger_compare(window, cx);
                                        return;
                                    }
                                }
                                PickerKind::Keys => this.toggle_key(val.clone(), cx),
                                PickerKind::Columns => this.toggle_hidden_col(val.clone(), cx),
                            }
                            cx.notify();
                        }))
                        .child(display),
                );
            }
        }

        div()
            .id("diff-picker-backdrop")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .occlude()
            .flex()
            .items_start()
            .justify_center()
            .pt(px(48.))
            .bg(gpui_kit::black().opacity(0.28))
            .on_click(cx.listener(|this, _, _, cx| {
                this.picker = None;
                cx.notify();
            }))
            .child(
                v_flex()
                    .id("diff-picker-card")
                    .w(px(320.))
                    .p(px(10.))
                    .gap(px(8.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(colors.border)
                    .bg(colors.popover)
                    .shadow_lg()
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(
                        h_flex()
                            .items_center()
                            .justify_between()
                            .child(div().text_size(px(12.5)).font_weight(FontWeight::SEMIBOLD).child(title))
                            .child(
                                Button::new("diff-picker-close")
                                    .xsmall()
                                    .ghost()
                                    .label("×")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.picker = None;
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(Input::new(&self.picker_search).small())
                    .child(list_el),
            )
            .into_any_element()
    }
}

impl Render for DiffView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let bg = theme.background;
        let fg = theme.foreground;
        let muted_fg = theme.muted_foreground;
        let danger = theme.danger;
        let selector = self.render_selector_bar(cx);

        let body: AnyElement = match &self.status {
            DiffLoadStatus::Idle => v_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .gap(px(8.))
                .child(div().text_size(px(13.5)).text_color(fg).child("SAS 数据集 QC 对比"))
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(muted_fg)
                        .child("在上方分别选择基准与对比逻辑库及数据集，即可开始比对；运行 PROC COMPARE 也会自动弹出结果。"),
                )
                .into_any_element(),
            DiffLoadStatus::Loading => v_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .gap(px(10.))
                .child(Spinner::new())
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(muted_fg)
                        .child(format!(
                            "正在读取 {}.{} 与 {}.{} 并执行对比…",
                            self.left_lib, self.left_ds, self.right_lib, self.right_ds
                        )),
                )
                .into_any_element(),
            DiffLoadStatus::Error(err) => v_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .p(px(24.))
                .child(
                    div()
                        .max_w(px(640.))
                        .p(px(12.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(danger)
                        .bg(danger.opacity(0.12))
                        .text_size(px(12.5))
                        .text_color(danger)
                        .child(err.clone()),
                )
                .into_any_element(),
            DiffLoadStatus::Ready => {
                if let Some(diff) = &self.diff {
                    let toolbar = self.render_summary_and_toolbar(diff, cx);
                    let main_pane = match self.sub_tab {
                        DiffSubTab::Data => self.render_data_grid(diff, cx),
                        DiffSubTab::Metadata => self.render_metadata(diff, cx),
                    };
                    let detail = if self.sub_tab == DiffSubTab::Data {
                        self.selected_cell
                            .map(|(r, c)| self.render_detail_panel(diff, r, c, cx))
                    } else {
                        None
                    };
                    v_flex()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .child(toolbar)
                        .child(main_pane)
                        .children(detail)
                        .into_any_element()
                } else {
                    div().flex_1().into_any_element()
                }
            }
        };

        v_flex()
            .relative()
            .size_full()
            .bg(bg)
            .text_color(fg)
            .child(selector)
            .child(body)
            .when_some(self.picker, |el, kind| el.child(self.render_picker_overlay(kind, cx)))
    }
}
