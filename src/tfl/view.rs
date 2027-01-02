//! 快速出表（TFL RTF 生成器）可视化工作台视图。
//!
//! 支持 **SOC / PT 汇总表** 与 **Shift 偏移表** 两个模块，共享分母（默认 `ADAM.ADSL` 的
//! `TRT01AN` / `TRT01A`）与逻辑库/变量缓存。左侧为可滚动配置栏，右侧内嵌自研 `RtfPreviewView`
//! 实时预览横向三线表，并支持一键导出 `.rtf`、`.pdf` 或进入独立调列宽视图。

use std::cell::Cell as BoundsCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::annotations::ColumnMeta;
use crate::components::{
    Combobox, ComboboxDismiss, ComboboxHover, ComboboxOption, ComboboxPick, ICON_COLUMNS,
    ICON_LIBRARY, ICON_TABLE, SegmentedItem, combobox_popup, segmented_control,
};
use crate::rtf::RtfPreviewView;
use crate::rtf::writer::{FontPair, GeneratedRtfTable, MarginPreset, PaperSize};

use super::TflModule;
use super::shift::{
    ShiftCategoryPreset, ShiftDenomMode, ShiftFetchRequest, ShiftParams, ShiftRawData,
    ShiftSummaryMode, ShiftTableSummary, build_shift_rtf,
};
use super::socpt::{
    SocPtFetchRequest, SocPtParams, SocPtRawData, SocPtSortOrder, SocPtTableSummary,
    StatDisplayMode, TableLang, ZeroDisplay, auto_pick_column, build_socpt_rtf,
};

fn next_tfl_seq() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum PickerKind {
    // 共享分母
    DenomLib,
    DenomDs,
    DenomUsubjid,
    DenomTrtNum,
    DenomTrtLabel,
    // SOC / PT
    EventLib,
    EventDs,
    EventUsubjid,
    EventSoc,
    EventPt,
    EventTrtNum,
    EventTrtLabel,
    // Shift Table
    ShiftLib,
    ShiftDs,
    ShiftUsubjid,
    ShiftParam,
    ShiftParamOrder,
    ShiftBaseline,
    ShiftPost,
    ShiftVisit,
    ShiftVisitOrder,
    ShiftTrtNum,
    ShiftTrtLabel,
}

impl PickerKind {
    fn id(self) -> &'static str {
        match self {
            Self::DenomLib => "tfl-denom-lib",
            Self::DenomDs => "tfl-denom-ds",
            Self::DenomUsubjid => "tfl-denom-usubjid",
            Self::DenomTrtNum => "tfl-denom-trt-num",
            Self::DenomTrtLabel => "tfl-denom-trt-label",
            Self::EventLib => "tfl-event-lib",
            Self::EventDs => "tfl-event-ds",
            Self::EventUsubjid => "tfl-event-usubjid",
            Self::EventSoc => "tfl-event-soc",
            Self::EventPt => "tfl-event-pt",
            Self::EventTrtNum => "tfl-event-trt-num",
            Self::EventTrtLabel => "tfl-event-trt-label",
            Self::ShiftLib => "tfl-shift-lib",
            Self::ShiftDs => "tfl-shift-ds",
            Self::ShiftUsubjid => "tfl-shift-usubjid",
            Self::ShiftParam => "tfl-shift-param",
            Self::ShiftParamOrder => "tfl-shift-param-ord",
            Self::ShiftBaseline => "tfl-shift-baseline",
            Self::ShiftPost => "tfl-shift-post",
            Self::ShiftVisit => "tfl-shift-visit",
            Self::ShiftVisitOrder => "tfl-shift-visit-ord",
            Self::ShiftTrtNum => "tfl-shift-trt-num",
            Self::ShiftTrtLabel => "tfl-shift-trt-label",
        }
    }

    fn is_optional(self) -> bool {
        matches!(
            self,
            Self::ShiftParamOrder | Self::ShiftVisit | Self::ShiftVisitOrder
        )
    }

    fn all() -> [Self; 23] {
        [
            Self::DenomLib,
            Self::DenomDs,
            Self::DenomUsubjid,
            Self::DenomTrtNum,
            Self::DenomTrtLabel,
            Self::EventLib,
            Self::EventDs,
            Self::EventUsubjid,
            Self::EventSoc,
            Self::EventPt,
            Self::EventTrtNum,
            Self::EventTrtLabel,
            Self::ShiftLib,
            Self::ShiftDs,
            Self::ShiftUsubjid,
            Self::ShiftParam,
            Self::ShiftParamOrder,
            Self::ShiftBaseline,
            Self::ShiftPost,
            Self::ShiftVisit,
            Self::ShiftVisitOrder,
            Self::ShiftTrtNum,
            Self::ShiftTrtLabel,
        ]
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum GenStatus {
    Idle,
    FetchingData,
    BuildingRtf,
    Ready,
    Error(String),
}

pub type RequestLibraryCb = Rc<dyn Fn(String, &mut Window, &mut App)>;
pub type RequestColumnsCb = Rc<dyn Fn(String, String, &mut App)>;
pub type RequestSocPtDataCb = Rc<dyn Fn(u64, SocPtFetchRequest, &mut App)>;
pub type RequestShiftDataCb = Rc<dyn Fn(u64, ShiftFetchRequest, &mut App)>;
pub type OpenFullPreviewCb = Rc<dyn Fn(std::path::PathBuf, String, &mut Window, &mut App)>;

pub struct TflBuilderView {
    pub module: TflModule,
    pub pending_seq: Option<u64>,

    // 共享分母表（默认 ADAM.ADSL / TRT01AN / TRT01A）
    pub denom_lib: String,
    pub denom_ds: String,
    pub denom_usubjid: String,
    pub denom_trt_num: String,
    pub denom_trt_label: String,
    denom_filter_input: Entity<InputState>,

    // ---------- SOC / PT ----------
    pub event_lib: String,
    pub event_ds: String,
    pub event_usubjid: String,
    pub event_soc: String,
    pub event_pt: String,
    pub use_event_trt: bool,
    pub event_trt_num: String,
    pub event_trt_label: String,
    event_filter_input: Entity<InputState>,

    pub params: SocPtParams,
    header_left_input: Entity<InputState>,
    title_main_input: Entity<InputState>,
    title_sub_input: Entity<InputState>,
    footnote_input: Entity<InputState>,

    last_fetch_req: Option<SocPtFetchRequest>,
    cached_data: Option<Arc<SocPtRawData>>,
    pub summary: Option<SocPtTableSummary>,
    pub generated: Option<GeneratedRtfTable>,
    socpt_status: GenStatus,

    // ---------- Shift Table ----------
    pub shift_lib: String,
    pub shift_ds: String,
    pub shift_usubjid: String,
    pub shift_param: String,
    pub shift_param_order: String,
    pub shift_baseline: String,
    pub shift_post: String,
    pub shift_visit: String,
    pub shift_visit_order: String,
    pub shift_use_data_trt: bool,
    pub shift_trt_num: String,
    pub shift_trt_label: String,
    shift_filter_input: Entity<InputState>,

    pub shift_params: ShiftParams,
    shift_header_left_input: Entity<InputState>,
    shift_title_main_input: Entity<InputState>,
    shift_title_sub_input: Entity<InputState>,
    shift_footnote_input: Entity<InputState>,

    shift_last_fetch_req: Option<ShiftFetchRequest>,
    shift_cached_data: Option<Arc<ShiftRawData>>,
    pub shift_summary: Option<ShiftTableSummary>,
    pub shift_generated: Option<GeneratedRtfTable>,
    shift_status: GenStatus,

    // ---------- 共享元数据与 UI 状态 ----------
    libraries: Vec<String>,
    library_members: HashMap<String, Vec<String>>,
    dataset_columns: HashMap<(String, String), Vec<ColumnMeta>>,
    loading_libs: HashSet<String>,
    loading_cols: HashSet<(String, String)>,

    picker: Option<PickerKind>,
    picker_highlight: Option<usize>,
    picker_bounds: HashMap<PickerKind, Rc<BoundsCell<Bounds<Pixels>>>>,
    picker_search: Entity<InputState>,

    notice: Option<String>,
    exporting_pdf: bool,
    build_gen: u64,
    preview: Option<Entity<RtfPreviewView>>,

    _build_task: Option<Task<()>>,
    _export_task: Option<Task<()>>,
    _subs: Vec<Subscription>,

    on_request_library: RequestLibraryCb,
    on_request_columns: RequestColumnsCb,
    on_request_socpt_data: RequestSocPtDataCb,
    on_request_shift_data: RequestShiftDataCb,
    on_open_full_preview: OpenFullPreviewCb,
}

impl TflBuilderView {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        initial_module: TflModule,
        initial_data: Option<(String, String)>,
        libraries: Vec<String>,
        library_members: HashMap<String, Vec<String>>,
        dataset_columns: HashMap<(String, String), Vec<ColumnMeta>>,
        on_request_library: RequestLibraryCb,
        on_request_columns: RequestColumnsCb,
        on_request_socpt_data: RequestSocPtDataCb,
        on_request_shift_data: RequestShiftDataCb,
        on_open_full_preview: OpenFullPreviewCb,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let params = SocPtParams::default();
        let shift_params = ShiftParams::default();

        let denom_filter_input = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("例如 SAFFL='Y'（留空不过滤）");
            s.set_value("SAFFL='Y'", window, cx);
            s
        });
        let event_filter_input = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("例如 TRTEMFL='Y'（留空不过滤）");
            s.set_value("TRTEMFL='Y'", window, cx);
            s
        });
        let header_left_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("研究编号 / 页眉左上文本（可选）")
        });
        let title_main_input = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("主标题");
            s.set_value(params.title_main.clone(), window, cx);
            s
        });
        let title_sub_input = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("副标题（可选）");
            s.set_value(params.title_sub.clone(), window, cx);
            s
        });
        let footnote_input = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("表底脚注（可选）");
            s.set_value(params.footnote.clone(), window, cx);
            s
        });

        let shift_filter_input = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("例如 ABLFL ne 'Y'（留空不过滤）");
            s.set_value("ABLFL ne 'Y'", window, cx);
            s
        });
        let shift_header_left_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("研究编号 / 页眉左上文本（可选）")
        });
        let shift_title_main_input = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("主标题");
            s.set_value(shift_params.title_main.clone(), window, cx);
            s
        });
        let shift_title_sub_input = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("副标题（可选）");
            s.set_value(shift_params.title_sub.clone(), window, cx);
            s
        });
        let shift_footnote_input = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("表底脚注（可选）");
            s.set_value(shift_params.footnote.clone(), window, cx);
            s
        });

        let picker_search = cx.new(|cx| InputState::new(window, cx).placeholder("搜索…"));

        let mut subs = Vec::new();
        for (input, kind, is_shift) in [
            (&header_left_input, 0u8, false),
            (&title_main_input, 1u8, false),
            (&title_sub_input, 2u8, false),
            (&footnote_input, 3u8, false),
            (&shift_header_left_input, 0u8, true),
            (&shift_title_main_input, 1u8, true),
            (&shift_title_sub_input, 2u8, true),
            (&shift_footnote_input, 3u8, true),
        ] {
            subs.push(cx.subscribe_in(input, window, move |this, state, ev, window, cx| {
                match ev {
                    InputEvent::Change => {
                        let val = state.read(cx).value().to_string();
                        match (is_shift, kind) {
                            (false, 0) => this.params.header_left = val,
                            (false, 1) => this.params.title_main = val,
                            (false, 2) => this.params.title_sub = val,
                            (false, _) => this.params.footnote = val,
                            (true, 0) => this.shift_params.header_left = val,
                            (true, 1) => this.shift_params.title_main = val,
                            (true, 2) => this.shift_params.title_sub = val,
                            (true, _) => this.shift_params.footnote = val,
                        }
                        this.notice = None;
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } | InputEvent::Blur => {
                        let val = state.read(cx).value().to_string();
                        let field = match (is_shift, kind) {
                            (false, 0) => &mut this.params.header_left,
                            (false, 1) => &mut this.params.title_main,
                            (false, 2) => &mut this.params.title_sub,
                            (false, _) => &mut this.params.footnote,
                            (true, 0) => &mut this.shift_params.header_left,
                            (true, 1) => &mut this.shift_params.title_main,
                            (true, 2) => &mut this.shift_params.title_sub,
                            (true, _) => &mut this.shift_params.footnote,
                        };
                        let changed = std::mem::replace(field, val) != *field;
                        if (changed || matches!(ev, InputEvent::PressEnter { .. }))
                            && ((is_shift && this.module == TflModule::Shift)
                                || (!is_shift && this.module == TflModule::SocPt))
                        {
                            this.on_param_changed(window, cx);
                        }
                    }
                    _ => {}
                }
            }));
        }
        subs.push(cx.subscribe_in(&picker_search, window, |this, _, ev, window, cx| {
            match ev {
                InputEvent::Change => {
                    this.picker_highlight = Some(0);
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => {
                    if let Some(kind) = this.picker {
                        let (opts, _) = this.picker_options(kind, cx);
                        if !opts.is_empty() {
                            let idx = this.picker_highlight.unwrap_or(0).min(opts.len() - 1);
                            let val = opts[idx].clone();
                            this.pick_value(kind, val, window, cx);
                        }
                    }
                }
                _ => {}
            }
        }));

        let mut picker_bounds = HashMap::new();
        for pk in PickerKind::all() {
            picker_bounds.insert(pk, Rc::new(BoundsCell::new(Bounds::default())));
        }

        let adam_members = library_members.get("ADAM");
        let has_adae = adam_members
            .is_some_and(|list| list.iter().any(|m| m.eq_ignore_ascii_case("ADAE")));
        let has_adlb = adam_members
            .is_some_and(|list| list.iter().any(|m| m.eq_ignore_ascii_case("ADLB")));

        let (event_lib, event_ds) = match (initial_module, &initial_data) {
            (TflModule::SocPt, Some((l, d))) => (l.to_ascii_uppercase(), d.to_ascii_uppercase()),
            _ if has_adae => ("ADAM".into(), "ADAE".into()),
            _ => ("ADAM".into(), String::new()),
        };
        let (shift_lib, shift_ds) = match (initial_module, &initial_data) {
            (TflModule::Shift, Some((l, d))) => (l.to_ascii_uppercase(), d.to_ascii_uppercase()),
            _ if has_adlb => ("ADAM".into(), "ADLB".into()),
            _ => ("ADAM".into(), String::new()),
        };

        let mut view = Self {
            module: initial_module,
            pending_seq: None,
            denom_lib: "ADAM".into(),
            denom_ds: "ADSL".into(),
            denom_usubjid: "USUBJID".into(),
            denom_trt_num: "TRT01AN".into(),
            denom_trt_label: "TRT01A".into(),
            denom_filter_input,

            event_lib,
            event_ds,
            event_usubjid: "USUBJID".into(),
            event_soc: "AEBODSYS".into(),
            event_pt: "AEDECOD".into(),
            use_event_trt: false,
            event_trt_num: "TRTAN".into(),
            event_trt_label: "TRTA".into(),
            event_filter_input,
            params,
            header_left_input,
            title_main_input,
            title_sub_input,
            footnote_input,
            last_fetch_req: None,
            cached_data: None,
            summary: None,
            generated: None,
            socpt_status: GenStatus::Idle,

            shift_lib,
            shift_ds,
            shift_usubjid: "USUBJID".into(),
            shift_param: "PARAM".into(),
            shift_param_order: "PARAMN".into(),
            shift_baseline: "BNRIND".into(),
            shift_post: "ANRIND".into(),
            shift_visit: "AVISIT".into(),
            shift_visit_order: "AVISITN".into(),
            shift_use_data_trt: false,
            shift_trt_num: "TRTAN".into(),
            shift_trt_label: "TRTA".into(),
            shift_filter_input,
            shift_params,
            shift_header_left_input,
            shift_title_main_input,
            shift_title_sub_input,
            shift_footnote_input,
            shift_last_fetch_req: None,
            shift_cached_data: None,
            shift_summary: None,
            shift_generated: None,
            shift_status: GenStatus::Idle,

            libraries,
            library_members,
            dataset_columns,
            loading_libs: HashSet::new(),
            loading_cols: HashSet::new(),
            picker: None,
            picker_highlight: None,
            picker_bounds,
            picker_search,
            notice: None,
            exporting_pdf: false,
            build_gen: 0,
            preview: None,
            _build_task: None,
            _export_task: None,
            _subs: subs,
            on_request_library,
            on_request_columns,
            on_request_socpt_data,
            on_request_shift_data,
            on_open_full_preview,
        };

        if view.libraries.iter().any(|l| l.eq_ignore_ascii_case("ADAM")) {
            view.ensure_lib_members("ADAM", window, cx);
        }
        view.apply_auto_columns_if_cached("ADAM", "ADSL");
        view.ensure_columns("ADAM", "ADSL", cx);
        if !view.event_lib.is_empty() && !view.event_ds.is_empty() {
            let (el, ed) = (view.event_lib.clone(), view.event_ds.clone());
            view.apply_auto_columns_if_cached(&el, &ed);
            if el != "ADAM" {
                view.ensure_lib_members(&el, window, cx);
            }
            view.ensure_columns(&el, &ed, cx);
        }
        if !view.shift_lib.is_empty() && !view.shift_ds.is_empty() {
            let (sl, sd) = (view.shift_lib.clone(), view.shift_ds.clone());
            view.apply_auto_columns_if_cached(&sl, &sd);
            if sl != "ADAM" {
                view.ensure_lib_members(&sl, window, cx);
            }
            view.ensure_columns(&sl, &sd, cx);
        }
        view
    }

    pub fn switch_module(
        &mut self,
        module: TflModule,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.module == module {
            return;
        }
        self.module = module;
        self.picker = None;
        self.notice = None;
        let bytes_opt = match module {
            TflModule::SocPt => self.generated.as_ref().map(|g| Arc::new(g.bytes.clone())),
            TflModule::Shift => self.shift_generated.as_ref().map(|g| Arc::new(g.bytes.clone())),
        };
        if let Some(bytes) = bytes_opt {
            if let Some(pv) = self.preview.clone() {
                pv.update(cx, |p, cx| p.reload_bytes(bytes, window, cx));
            } else {
                let pv = cx.new(|cx| {
                    RtfPreviewView::new_from_bytes(
                        bytes,
                        self.preview_key(),
                        "TFL 实时预览".into(),
                        true,
                        window,
                        cx,
                    )
                });
                self.preview = Some(pv);
            }
        }
        cx.notify();
    }

    pub fn prefill_dataset_for_module(
        &mut self,
        module: TflModule,
        lib: String,
        ds: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.switch_module(module, window, cx);
        let l = lib.to_ascii_uppercase();
        let d = ds.to_ascii_uppercase();
        match module {
            TflModule::SocPt => {
                self.event_lib = l.clone();
                self.event_ds = d.clone();
                self.cached_data = None;
                self.last_fetch_req = None;
            }
            TflModule::Shift => {
                self.shift_lib = l.clone();
                self.shift_ds = d.clone();
                self.shift_cached_data = None;
                self.shift_last_fetch_req = None;
            }
        }
        self.notice = None;
        self.ensure_lib_members(&l, window, cx);
        self.apply_auto_columns_if_cached(&l, &d);
        self.ensure_columns(&l, &d, cx);
        cx.notify();
    }

    pub fn sync_libraries(
        &mut self,
        libs: Vec<String>,
        members: HashMap<String, Vec<String>>,
        cx: &mut Context<Self>,
    ) {
        self.libraries = libs;
        for (k, v) in members {
            self.loading_libs.remove(&k);
            self.library_members.insert(k, v);
        }
        cx.notify();
    }

    pub fn set_library_members(&mut self, lib: &str, members: Vec<String>, cx: &mut Context<Self>) {
        let key = lib.to_ascii_uppercase();
        self.loading_libs.remove(&key);
        let has_adsl = members.iter().any(|m| m.eq_ignore_ascii_case("ADSL"));
        let has_adae = members.iter().any(|m| m.eq_ignore_ascii_case("ADAE"));
        let has_adlb = members.iter().any(|m| m.eq_ignore_ascii_case("ADLB"));
        self.library_members.insert(key.clone(), members);
        if key == "ADAM" {
            if self.event_lib.eq_ignore_ascii_case("ADAM") && self.event_ds.is_empty() && has_adae {
                self.event_ds = "ADAE".into();
                self.ensure_columns("ADAM", "ADAE", cx);
            }
            if self.shift_lib.eq_ignore_ascii_case("ADAM") && self.shift_ds.is_empty() && has_adlb {
                self.shift_ds = "ADLB".into();
                self.ensure_columns("ADAM", "ADLB", cx);
            }
            if has_adsl
                && self.denom_lib.eq_ignore_ascii_case("ADAM")
                && self.denom_ds.eq_ignore_ascii_case("ADSL")
            {
                self.ensure_columns("ADAM", "ADSL", cx);
            }
        }
        cx.notify();
    }

    pub fn set_dataset_columns(
        &mut self,
        lib: &str,
        name: &str,
        cols: Vec<ColumnMeta>,
        cx: &mut Context<Self>,
    ) {
        let key = (lib.to_ascii_uppercase(), name.to_ascii_uppercase());
        self.loading_cols.remove(&key);
        self.dataset_columns.insert(key.clone(), cols);
        self.apply_auto_columns_if_cached(&key.0, &key.1);
        cx.notify();
    }

    pub fn reset_for_new_workspace(&mut self, cx: &mut Context<Self>) {
        self.pending_seq = None;
        self.libraries.clear();
        self.library_members.clear();
        self.dataset_columns.clear();
        self.loading_libs.clear();
        self.loading_cols.clear();
        self.cached_data = None;
        self.last_fetch_req = None;
        self.summary = None;
        self.generated = None;
        self.socpt_status = GenStatus::Idle;
        self.shift_cached_data = None;
        self.shift_last_fetch_req = None;
        self.shift_summary = None;
        self.shift_generated = None;
        self.shift_status = GenStatus::Idle;
        self.preview = None;
        self.notice = None;
        self.picker = None;
        self._build_task = None;
        cx.notify();
    }

    pub fn apply_socpt_data(
        &mut self,
        seq: u64,
        result: Result<SocPtRawData, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pending_seq != Some(seq) {
            return;
        }
        self.pending_seq = None;
        match result {
            Ok(raw) => {
                self.cached_data = Some(Arc::new(raw));
                self.rebuild_socpt_local(window, cx);
            }
            Err(err) => {
                self.socpt_status = GenStatus::Error(err);
                cx.notify();
            }
        }
    }

    pub fn apply_shift_data(
        &mut self,
        seq: u64,
        result: Result<ShiftRawData, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pending_seq != Some(seq) {
            return;
        }
        self.pending_seq = None;
        match result {
            Ok(raw) => {
                self.shift_cached_data = Some(Arc::new(raw));
                self.rebuild_shift_local(window, cx);
            }
            Err(err) => {
                self.shift_status = GenStatus::Error(err);
                cx.notify();
            }
        }
    }

    pub fn mark_fetch_failed(&mut self, seq: u64, err: String, cx: &mut Context<Self>) {
        if self.pending_seq != Some(seq) {
            return;
        }
        self.pending_seq = None;
        match self.module {
            TflModule::SocPt => self.socpt_status = GenStatus::Error(err),
            TflModule::Shift => self.shift_status = GenStatus::Error(err),
        }
        cx.notify();
    }

    fn active_status(&self) -> &GenStatus {
        match self.module {
            TflModule::SocPt => &self.socpt_status,
            TflModule::Shift => &self.shift_status,
        }
    }

    fn active_generated(&self) -> Option<&GeneratedRtfTable> {
        match self.module {
            TflModule::SocPt => self.generated.as_ref(),
            TflModule::Shift => self.shift_generated.as_ref(),
        }
    }

    fn preview_key(&self) -> String {
        match self.module {
            TflModule::SocPt => format!(
                "tfl://socpt/{}.{}/{}",
                self.denom_lib, self.denom_ds, self.event_ds
            ),
            TflModule::Shift => format!(
                "tfl://shift/{}.{}/{}",
                self.denom_lib, self.denom_ds, self.shift_ds
            ),
        }
    }

    fn ensure_lib_members(&mut self, lib: &str, window: &mut Window, cx: &mut Context<Self>) {
        let key = lib.to_ascii_uppercase();
        if key.is_empty()
            || self.library_members.contains_key(&key)
            || self.loading_libs.contains(&key)
        {
            return;
        }
        self.loading_libs.insert(key.clone());
        (self.on_request_library)(key, window, cx);
    }

    fn ensure_columns(&mut self, lib: &str, ds: &str, cx: &mut App) {
        let key = (lib.to_ascii_uppercase(), ds.to_ascii_uppercase());
        if key.0.is_empty()
            || key.1.is_empty()
            || self.dataset_columns.contains_key(&key)
            || self.loading_cols.contains(&key)
        {
            return;
        }
        if !self.libraries.iter().any(|l| l.eq_ignore_ascii_case(&key.0)) {
            return;
        }
        if let Some(members) = self.library_members.get(&key.0)
            && !members.iter().any(|m| m.eq_ignore_ascii_case(&key.1))
        {
            return;
        }
        self.loading_cols.insert(key.clone());
        (self.on_request_columns)(key.0, key.1, cx);
    }

    fn request_columns_now(&mut self, lib: &str, ds: &str, cx: &mut App) {
        let key = (lib.to_ascii_uppercase(), ds.to_ascii_uppercase());
        if key.0.is_empty()
            || key.1.is_empty()
            || self.dataset_columns.contains_key(&key)
            || self.loading_cols.contains(&key)
        {
            return;
        }
        self.loading_cols.insert(key.clone());
        (self.on_request_columns)(key.0, key.1, cx);
    }

    fn apply_auto_columns_if_cached(&mut self, lib: &str, ds: &str) {
        let key = (lib.to_ascii_uppercase(), ds.to_ascii_uppercase());
        let Some(cols) = self.dataset_columns.get(&key) else {
            return;
        };
        let has_col = |name: &str| !name.is_empty() && cols.iter().any(|c| c.name.eq_ignore_ascii_case(name));

        if self.denom_lib.eq_ignore_ascii_case(&key.0) && self.denom_ds.eq_ignore_ascii_case(&key.1) {
            if !has_col(&self.denom_usubjid) {
                self.denom_usubjid = auto_pick_column(cols, &["USUBJID", "SUBJID"]).unwrap_or_default();
            }
            if !has_col(&self.denom_trt_num) {
                self.denom_trt_num = auto_pick_column(cols, &["TRT01AN", "TRT01PN", "TRTAN", "TRTPN", "ARMN"])
                    .unwrap_or_default();
            }
            if !has_col(&self.denom_trt_label) {
                self.denom_trt_label = auto_pick_column(cols, &["TRT01A", "TRT01P", "TRTA", "TRTP", "ARM"])
                    .unwrap_or_default();
            }
        }

        if self.event_lib.eq_ignore_ascii_case(&key.0) && self.event_ds.eq_ignore_ascii_case(&key.1) {
            if !has_col(&self.event_usubjid) {
                self.event_usubjid = auto_pick_column(cols, &["USUBJID", "SUBJID"]).unwrap_or_default();
            }
            if !has_col(&self.event_soc) {
                self.event_soc = auto_pick_column(cols, &["AEBODSYS", "AESOC", "SOC", "MHSOC"])
                    .unwrap_or_default();
            }
            if !has_col(&self.event_pt) {
                self.event_pt = auto_pick_column(cols, &["AEDECOD", "AEPT", "PT", "MHDECOD"])
                    .unwrap_or_default();
            }
            if !has_col(&self.event_trt_num) {
                self.event_trt_num = auto_pick_column(cols, &["TRTAN", "TRTPN", "TRT01AN", "ARMN"])
                    .unwrap_or_default();
            }
            if !has_col(&self.event_trt_label) {
                self.event_trt_label = auto_pick_column(cols, &["TRTA", "TRTP", "TRT01A", "ARM"])
                    .unwrap_or_default();
            }
        }

        if self.shift_lib.eq_ignore_ascii_case(&key.0) && self.shift_ds.eq_ignore_ascii_case(&key.1) {
            if !has_col(&self.shift_usubjid) {
                self.shift_usubjid = auto_pick_column(cols, &["USUBJID", "SUBJID"]).unwrap_or_default();
            }
            if !has_col(&self.shift_param) {
                self.shift_param = auto_pick_column(cols, &["PARAM", "PARAMCD", "LBTEST", "VSTEST", "EGTEST"])
                    .unwrap_or_default();
            }
            if !has_col(&self.shift_param_order) {
                self.shift_param_order = auto_pick_column(cols, &["PARAMN", "LBTESTCD"]).unwrap_or_default();
            }
            if !has_col(&self.shift_baseline) {
                self.shift_baseline = auto_pick_column(cols, &["BNRIND", "BTOXGR", "BASEC", "BLCS"])
                    .unwrap_or_default();
            }
            if !has_col(&self.shift_post) {
                self.shift_post = auto_pick_column(cols, &["ANRIND", "ATOXGR", "AVALC", "CS"])
                    .unwrap_or_default();
            }
            if !has_col(&self.shift_visit) {
                self.shift_visit = auto_pick_column(cols, &["AVISIT", "VISIT"]).unwrap_or_default();
            }
            if !has_col(&self.shift_visit_order) {
                self.shift_visit_order = auto_pick_column(cols, &["AVISITN", "VISITNUM"]).unwrap_or_default();
            }
            if !has_col(&self.shift_trt_num) {
                self.shift_trt_num = auto_pick_column(cols, &["TRTAN", "TRTPN", "TRT01AN", "ARMN"])
                    .unwrap_or_default();
            }
            if !has_col(&self.shift_trt_label) {
                self.shift_trt_label = auto_pick_column(cols, &["TRTA", "TRTP", "TRT01A", "ARM"])
                    .unwrap_or_default();
            }
        }
    }

    pub fn current_fetch_request(&self, cx: &App) -> Result<SocPtFetchRequest, String> {
        let req_non_empty = |v: &str, msg: &str| {
            let t = v.trim();
            if t.is_empty() { Err(msg.to_string()) } else { Ok(t.to_string()) }
        };
        let opt_filter = |input: &Entity<InputState>| {
            let s = input.read(cx).value().trim().to_string();
            (!s.is_empty()).then_some(s)
        };
        let event_trt = if self.use_event_trt {
            Some((
                req_non_empty(&self.event_trt_num, "请选择事件表组别排序变量")?,
                req_non_empty(&self.event_trt_label, "请选择事件表组别标签变量")?,
            ))
        } else {
            None
        };
        Ok(SocPtFetchRequest {
            denom_lib: req_non_empty(&self.denom_lib, "请选择分母逻辑库")?.to_ascii_uppercase(),
            denom_ds: req_non_empty(&self.denom_ds, "请选择分母数据集")?.to_ascii_uppercase(),
            denom_filter: opt_filter(&self.denom_filter_input),
            denom_usubjid: req_non_empty(&self.denom_usubjid, "请选择分母受试者变量")?,
            denom_trt_num: req_non_empty(&self.denom_trt_num, "请选择分母组别排序变量（如 TRT01AN）")?,
            denom_trt_label: req_non_empty(&self.denom_trt_label, "请选择分母组别标签变量（如 TRT01A）")?,
            event_lib: req_non_empty(&self.event_lib, "请选择事件逻辑库")?.to_ascii_uppercase(),
            event_ds: req_non_empty(&self.event_ds, "请选择事件数据集")?.to_ascii_uppercase(),
            event_filter: opt_filter(&self.event_filter_input),
            event_usubjid: req_non_empty(&self.event_usubjid, "请选择事件受试者变量")?,
            event_soc: req_non_empty(&self.event_soc, "请选择 SOC 变量（如 AEBODSYS）")?,
            event_pt: req_non_empty(&self.event_pt, "请选择 PT 变量（如 AEDECOD）")?,
            event_trt,
        })
    }

    pub fn current_shift_fetch_request(&self, cx: &App) -> Result<ShiftFetchRequest, String> {
        let req_non_empty = |v: &str, msg: &str| {
            let t = v.trim();
            if t.is_empty() { Err(msg.to_string()) } else { Ok(t.to_string()) }
        };
        let opt_col = |v: &str| {
            let t = v.trim();
            (!t.is_empty()).then(|| t.to_string())
        };
        let opt_filter = |input: &Entity<InputState>| {
            let s = input.read(cx).value().trim().to_string();
            (!s.is_empty()).then_some(s)
        };
        let data_trt = if self.shift_use_data_trt {
            Some((
                req_non_empty(&self.shift_trt_num, "请选择检查表组别排序变量")?,
                req_non_empty(&self.shift_trt_label, "请选择检查表组别标签变量")?,
            ))
        } else {
            None
        };
        Ok(ShiftFetchRequest {
            denom_lib: req_non_empty(&self.denom_lib, "请选择分母逻辑库")?.to_ascii_uppercase(),
            denom_ds: req_non_empty(&self.denom_ds, "请选择分母数据集")?.to_ascii_uppercase(),
            denom_filter: opt_filter(&self.denom_filter_input),
            denom_usubjid: req_non_empty(&self.denom_usubjid, "请选择分母受试者变量")?,
            denom_trt_num: req_non_empty(&self.denom_trt_num, "请选择分母组别排序变量（如 TRT01AN）")?,
            denom_trt_label: req_non_empty(&self.denom_trt_label, "请选择分母组别标签变量（如 TRT01A）")?,
            data_lib: req_non_empty(&self.shift_lib, "请选择检查逻辑库")?.to_ascii_uppercase(),
            data_ds: req_non_empty(&self.shift_ds, "请选择检查数据集（如 ADLB）")?.to_ascii_uppercase(),
            data_filter: opt_filter(&self.shift_filter_input),
            data_usubjid: req_non_empty(&self.shift_usubjid, "请选择检查受试者变量")?,
            param_col: req_non_empty(&self.shift_param, "请选择参数变量（如 PARAM）")?,
            param_order_col: opt_col(&self.shift_param_order),
            baseline_col: req_non_empty(&self.shift_baseline, "请选择基线分类变量（如 BNRIND）")?,
            post_col: req_non_empty(&self.shift_post, "请选择基线后分类变量（如 ANRIND）")?,
            visit_col: opt_col(&self.shift_visit),
            visit_order_col: opt_col(&self.shift_visit_order),
            data_trt,
        })
    }

    pub fn trigger_generate(
        &mut self,
        force_refetch: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.notice = None;
        match self.module {
            TflModule::SocPt => {
                let req = match self.current_fetch_request(cx) {
                    Ok(r) => r,
                    Err(msg) => {
                        self.socpt_status = GenStatus::Error(msg);
                        cx.notify();
                        return;
                    }
                };
                if !force_refetch
                    && self.cached_data.is_some()
                    && self.last_fetch_req.as_ref() == Some(&req)
                {
                    self.rebuild_socpt_local(window, cx);
                    return;
                }
                let seq = next_tfl_seq();
                self.pending_seq = Some(seq);
                self.last_fetch_req = Some(req.clone());
                self.socpt_status = GenStatus::FetchingData;
                (self.on_request_socpt_data)(seq, req, cx);
                cx.notify();
            }
            TflModule::Shift => {
                let req = match self.current_shift_fetch_request(cx) {
                    Ok(r) => r,
                    Err(msg) => {
                        self.shift_status = GenStatus::Error(msg);
                        cx.notify();
                        return;
                    }
                };
                if !force_refetch
                    && self.shift_cached_data.is_some()
                    && self.shift_last_fetch_req.as_ref() == Some(&req)
                {
                    self.rebuild_shift_local(window, cx);
                    return;
                }
                let seq = next_tfl_seq();
                self.pending_seq = Some(seq);
                self.shift_last_fetch_req = Some(req.clone());
                self.shift_status = GenStatus::FetchingData;
                (self.on_request_shift_data)(seq, req, cx);
                cx.notify();
            }
        }
    }

    fn on_param_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.notice = None;
        match self.module {
            TflModule::SocPt => {
                if self.cached_data.is_some()
                    && let Ok(req) = self.current_fetch_request(cx)
                    && self.last_fetch_req.as_ref() == Some(&req)
                {
                    self.rebuild_socpt_local(window, cx);
                } else {
                    cx.notify();
                }
            }
            TflModule::Shift => {
                if self.shift_cached_data.is_some()
                    && let Ok(req) = self.current_shift_fetch_request(cx)
                    && self.shift_last_fetch_req.as_ref() == Some(&req)
                {
                    self.rebuild_shift_local(window, cx);
                } else {
                    cx.notify();
                }
            }
        }
    }

    fn update_preview_bytes(&mut self, bytes: Arc<Vec<u8>>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(preview) = self.preview.clone() {
            preview.update(cx, |p, cx| p.reload_bytes(bytes, window, cx));
        } else {
            let key = self.preview_key();
            let pv = cx.new(|cx| {
                RtfPreviewView::new_from_bytes(bytes, key, "TFL 实时预览".into(), true, window, cx)
            });
            self.preview = Some(pv);
        }
    }

    fn rebuild_socpt_local(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(raw) = self.cached_data.clone() else {
            return;
        };
        let params = self.params.clone();
        self.build_gen = self.build_gen.wrapping_add(1);
        let expected_gen = self.build_gen;
        self.socpt_status = GenStatus::BuildingRtf;
        let executor = cx.background_executor().clone();
        let task = cx.spawn_in(window, async move |this, cx| {
            let res = executor.spawn(async move { build_socpt_rtf(&raw, &params) }).await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.build_gen != expected_gen {
                    return;
                }
                match res {
                    Ok((summary, generated)) => {
                        let bytes = Arc::new(generated.bytes.clone());
                        this.summary = Some(summary);
                        this.generated = Some(generated);
                        this.socpt_status = GenStatus::Ready;
                        if this.module == TflModule::SocPt {
                            this.update_preview_bytes(bytes, window, cx);
                        }
                    }
                    Err(err) => {
                        this.socpt_status = GenStatus::Error(err);
                    }
                }
                cx.notify();
            });
        });
        self._build_task = Some(task);
        cx.notify();
    }

    fn rebuild_shift_local(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(raw) = self.shift_cached_data.clone() else {
            return;
        };
        let params = self.shift_params.clone();
        self.build_gen = self.build_gen.wrapping_add(1);
        let expected_gen = self.build_gen;
        self.shift_status = GenStatus::BuildingRtf;
        let executor = cx.background_executor().clone();
        let task = cx.spawn_in(window, async move |this, cx| {
            let res = executor.spawn(async move { build_shift_rtf(&raw, &params) }).await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.build_gen != expected_gen {
                    return;
                }
                match res {
                    Ok((summary, generated)) => {
                        let bytes = Arc::new(generated.bytes.clone());
                        this.shift_summary = Some(summary);
                        this.shift_generated = Some(generated);
                        this.shift_status = GenStatus::Ready;
                        if this.module == TflModule::Shift {
                            this.update_preview_bytes(bytes, window, cx);
                        }
                    }
                    Err(err) => {
                        this.shift_status = GenStatus::Error(err);
                    }
                }
                cx.notify();
            });
        });
        self._build_task = Some(task);
        cx.notify();
    }

    #[cfg(test)]
    pub fn is_ready(&self) -> bool {
        *self.active_status() == GenStatus::Ready
    }

    #[cfg(test)]
    pub fn preview_is_ready(&self, cx: &App) -> bool {
        self.preview.as_ref().is_some_and(|p| p.read(cx).is_ready())
    }

    #[cfg(test)]
    pub fn set_lang_for_test(&mut self, lang: TableLang, window: &mut Window, cx: &mut Context<Self>) {
        self.apply_lang_switch(lang, window, cx);
    }

    #[cfg(test)]
    pub fn set_shift_denom_mode_for_test(
        &mut self,
        mode: ShiftDenomMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.shift_params.denom_mode = mode;
        self.on_param_changed(window, cx);
    }

    #[cfg(test)]
    pub fn set_shift_lang_for_test(
        &mut self,
        lang: TableLang,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.apply_shift_lang_switch(lang, window, cx);
    }

    fn apply_lang_switch(&mut self, lang: TableLang, window: &mut Window, cx: &mut Context<Self>) {
        self.params.apply_lang_defaults(lang);
        let (tm, ts, fn_txt) = (
            self.params.title_main.clone(),
            self.params.title_sub.clone(),
            self.params.footnote.clone(),
        );
        self.title_main_input.update(cx, |s, cx| s.set_value(tm, window, cx));
        self.title_sub_input.update(cx, |s, cx| s.set_value(ts, window, cx));
        self.footnote_input.update(cx, |s, cx| s.set_value(fn_txt, window, cx));
        self.on_param_changed(window, cx);
    }

    fn apply_shift_lang_switch(&mut self, lang: TableLang, window: &mut Window, cx: &mut Context<Self>) {
        self.shift_params.apply_lang_defaults(lang);
        let (tm, ts, fn_txt) = (
            self.shift_params.title_main.clone(),
            self.shift_params.title_sub.clone(),
            self.shift_params.footnote.clone(),
        );
        self.shift_title_main_input.update(cx, |s, cx| s.set_value(tm, window, cx));
        self.shift_title_sub_input.update(cx, |s, cx| s.set_value(ts, window, cx));
        self.shift_footnote_input.update(cx, |s, cx| s.set_value(fn_txt, window, cx));
        self.on_param_changed(window, cx);
    }

    fn default_export_stem(&self) -> String {
        match self.module {
            TflModule::SocPt => format!(
                "tfl_socpt_{}",
                if self.event_ds.is_empty() { "ae" } else { self.event_ds.as_str() }
            ),
            TflModule::Shift => format!(
                "tfl_shift_{}",
                if self.shift_ds.is_empty() { "lb" } else { self.shift_ds.as_str() }
            ),
        }
    }

    fn save_rtf_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(generated) = self.active_generated() else {
            return;
        };
        let bytes = generated.bytes.clone();
        let default_name = format!("{}.rtf", self.default_export_stem());
        let task = cx.spawn_in(window, async move |this, cx| {
            let file = rfd::AsyncFileDialog::new()
                .add_filter("RTF 文档", &["rtf"])
                .set_file_name(&default_name)
                .save_file()
                .await;
            let Some(handle) = file else { return };
            let path = handle.path().to_path_buf();
            let res = std::fs::write(&path, &bytes).map_err(|e| format!("保存 RTF 失败：{e}"));
            let _ = this.update_in(cx, |this, _, cx| {
                this.notice = Some(match res {
                    Ok(()) => format!("已保存 RTF：{}", path.file_name().unwrap_or_default().to_string_lossy()),
                    Err(e) => e,
                });
                cx.notify();
            });
        });
        self._export_task = Some(task);
    }

    fn export_pdf_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(generated) = self.active_generated() else {
            return;
        };
        let bytes = generated.bytes.clone();
        let default_name = format!("{}.pdf", self.default_export_stem());
        self.exporting_pdf = true;
        self.notice = Some("正在通过自研引擎导出 PDF…".into());
        let executor = cx.background_executor().clone();
        let task = cx.spawn_in(window, async move |this, cx| {
            let pdf_res = executor.spawn(async move { crate::rtf::convert_to_pdf(&bytes) }).await;
            let pdf_bytes = match pdf_res {
                Ok(b) => b,
                Err(e) => {
                    let _ = this.update_in(cx, |this, _, cx| {
                        this.exporting_pdf = false;
                        this.notice = Some(format!("导出 PDF 失败：{e}"));
                        cx.notify();
                    });
                    return;
                }
            };
            let file = rfd::AsyncFileDialog::new()
                .add_filter("PDF 文档", &["pdf"])
                .set_file_name(&default_name)
                .save_file()
                .await;
            let Some(handle) = file else {
                let _ = this.update_in(cx, |this, _, cx| {
                    this.exporting_pdf = false;
                    this.notice = None;
                    cx.notify();
                });
                return;
            };
            let path = handle.path().to_path_buf();
            let res = std::fs::write(&path, &pdf_bytes).map_err(|e| format!("写入 PDF 失败：{e}"));
            let _ = this.update_in(cx, |this, _, cx| {
                this.exporting_pdf = false;
                this.notice = Some(match res {
                    Ok(()) => format!("已导出 PDF：{}", path.file_name().unwrap_or_default().to_string_lossy()),
                    Err(e) => e,
                });
                cx.notify();
            });
        });
        self._export_task = Some(task);
        cx.notify();
    }

    fn open_full_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(generated) = self.active_generated() else {
            return;
        };
        let file_name = format!("{}.rtf", self.default_export_stem());
        let dir = std::env::temp_dir().join("saside_tfl_preview");
        if let Err(e) = std::fs::create_dir_all(&dir) {
            self.notice = Some(format!("创建临时目录失败：{e}"));
            cx.notify();
            return;
        }
        let path = dir.join(&file_name);
        if let Err(e) = std::fs::write(&path, &generated.bytes) {
            self.notice = Some(format!("写入临时 RTF 失败：{e}"));
            cx.notify();
            return;
        }
        (self.on_open_full_preview)(path, file_name, window, cx);
    }

    // ---------- Picker 辅助 ----------

    fn picker_dataset_key(&self, kind: PickerKind) -> (String, String) {
        match kind {
            PickerKind::DenomUsubjid | PickerKind::DenomTrtNum | PickerKind::DenomTrtLabel => (
                self.denom_lib.to_ascii_uppercase(),
                self.denom_ds.to_ascii_uppercase(),
            ),
            PickerKind::EventUsubjid
            | PickerKind::EventSoc
            | PickerKind::EventPt
            | PickerKind::EventTrtNum
            | PickerKind::EventTrtLabel => (
                self.event_lib.to_ascii_uppercase(),
                self.event_ds.to_ascii_uppercase(),
            ),
            _ => (
                self.shift_lib.to_ascii_uppercase(),
                self.shift_ds.to_ascii_uppercase(),
            ),
        }
    }

    fn picker_options(&self, kind: PickerKind, cx: &App) -> (Vec<String>, bool) {
        let filter = self.picker_search.read(cx).value().trim().to_ascii_lowercase();
        let filter_list = |mut items: Vec<String>| {
            if !filter.is_empty() {
                items.retain(|s| s.to_ascii_lowercase().contains(&filter));
            }
            items
        };
        match kind {
            PickerKind::DenomLib | PickerKind::EventLib | PickerKind::ShiftLib => {
                (filter_list(self.libraries.clone()), false)
            }
            PickerKind::DenomDs => {
                let key = self.denom_lib.to_ascii_uppercase();
                let loading = self.loading_libs.contains(&key);
                let items = self.library_members.get(&key).cloned().unwrap_or_default();
                (filter_list(items), loading)
            }
            PickerKind::EventDs => {
                let key = self.event_lib.to_ascii_uppercase();
                let loading = self.loading_libs.contains(&key);
                let items = self.library_members.get(&key).cloned().unwrap_or_default();
                (filter_list(items), loading)
            }
            PickerKind::ShiftDs => {
                let key = self.shift_lib.to_ascii_uppercase();
                let loading = self.loading_libs.contains(&key);
                let items = self.library_members.get(&key).cloned().unwrap_or_default();
                (filter_list(items), loading)
            }
            _ => {
                let key = self.picker_dataset_key(kind);
                let loading = self.loading_cols.contains(&key);
                let items = self
                    .dataset_columns
                    .get(&key)
                    .map(|cols| cols.iter().map(|c| c.name.clone()).collect())
                    .unwrap_or_default();
                (filter_list(items), loading)
            }
        }
    }

    fn current_picker_value(&self, kind: PickerKind) -> &str {
        match kind {
            PickerKind::DenomLib => &self.denom_lib,
            PickerKind::DenomDs => &self.denom_ds,
            PickerKind::DenomUsubjid => &self.denom_usubjid,
            PickerKind::DenomTrtNum => &self.denom_trt_num,
            PickerKind::DenomTrtLabel => &self.denom_trt_label,
            PickerKind::EventLib => &self.event_lib,
            PickerKind::EventDs => &self.event_ds,
            PickerKind::EventUsubjid => &self.event_usubjid,
            PickerKind::EventSoc => &self.event_soc,
            PickerKind::EventPt => &self.event_pt,
            PickerKind::EventTrtNum => &self.event_trt_num,
            PickerKind::EventTrtLabel => &self.event_trt_label,
            PickerKind::ShiftLib => &self.shift_lib,
            PickerKind::ShiftDs => &self.shift_ds,
            PickerKind::ShiftUsubjid => &self.shift_usubjid,
            PickerKind::ShiftParam => &self.shift_param,
            PickerKind::ShiftParamOrder => &self.shift_param_order,
            PickerKind::ShiftBaseline => &self.shift_baseline,
            PickerKind::ShiftPost => &self.shift_post,
            PickerKind::ShiftVisit => &self.shift_visit,
            PickerKind::ShiftVisitOrder => &self.shift_visit_order,
            PickerKind::ShiftTrtNum => &self.shift_trt_num,
            PickerKind::ShiftTrtLabel => &self.shift_trt_label,
        }
    }

    fn open_picker(&mut self, kind: PickerKind, window: &mut Window, cx: &mut Context<Self>) {
        self.picker = Some(kind);
        self.picker_highlight = Some(0);
        self.picker_search.update(cx, |s, cx| s.set_value("", window, cx));
        self.picker_search.read(cx).focus_handle(cx).focus(window, cx);
        match kind {
            PickerKind::DenomDs => {
                let l = self.denom_lib.clone();
                self.ensure_lib_members(&l, window, cx);
            }
            PickerKind::EventDs => {
                let l = self.event_lib.clone();
                self.ensure_lib_members(&l, window, cx);
            }
            PickerKind::ShiftDs => {
                let l = self.shift_lib.clone();
                self.ensure_lib_members(&l, window, cx);
            }
            PickerKind::DenomLib | PickerKind::EventLib | PickerKind::ShiftLib => {}
            _ => {
                let (l, d) = self.picker_dataset_key(kind);
                self.request_columns_now(&l, &d, cx);
            }
        }
        cx.notify();
    }

    fn clear_picker_value(&mut self, kind: PickerKind, cx: &mut Context<Self>) {
        match kind {
            PickerKind::ShiftParamOrder => self.shift_param_order.clear(),
            PickerKind::ShiftVisit => self.shift_visit.clear(),
            PickerKind::ShiftVisitOrder => self.shift_visit_order.clear(),
            _ => {}
        }
        self.picker = None;
        self.picker_highlight = None;
        self.notice = None;
        cx.notify();
    }

    fn pick_value(
        &mut self,
        kind: PickerKind,
        value: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match kind {
            PickerKind::DenomLib => {
                let next = value.to_ascii_uppercase();
                if self.denom_lib != next {
                    self.denom_lib = next.clone();
                    self.denom_ds.clear();
                    self.denom_usubjid.clear();
                    self.denom_trt_num.clear();
                    self.denom_trt_label.clear();
                    self.ensure_lib_members(&next, window, cx);
                }
            }
            PickerKind::DenomDs => {
                let next = value.to_ascii_uppercase();
                self.denom_ds = next.clone();
                let l = self.denom_lib.clone();
                self.apply_auto_columns_if_cached(&l, &next);
                self.request_columns_now(&l, &next, cx);
            }
            PickerKind::DenomUsubjid => self.denom_usubjid = value,
            PickerKind::DenomTrtNum => self.denom_trt_num = value,
            PickerKind::DenomTrtLabel => self.denom_trt_label = value,
            PickerKind::EventLib => {
                let next = value.to_ascii_uppercase();
                if self.event_lib != next {
                    self.event_lib = next.clone();
                    self.event_ds.clear();
                    self.event_usubjid.clear();
                    self.event_soc.clear();
                    self.event_pt.clear();
                    self.ensure_lib_members(&next, window, cx);
                }
            }
            PickerKind::EventDs => {
                let next = value.to_ascii_uppercase();
                self.event_ds = next.clone();
                let l = self.event_lib.clone();
                self.apply_auto_columns_if_cached(&l, &next);
                self.request_columns_now(&l, &next, cx);
            }
            PickerKind::EventUsubjid => self.event_usubjid = value,
            PickerKind::EventSoc => self.event_soc = value,
            PickerKind::EventPt => self.event_pt = value,
            PickerKind::EventTrtNum => self.event_trt_num = value,
            PickerKind::EventTrtLabel => self.event_trt_label = value,
            PickerKind::ShiftLib => {
                let next = value.to_ascii_uppercase();
                if self.shift_lib != next {
                    self.shift_lib = next.clone();
                    self.shift_ds.clear();
                    self.shift_usubjid.clear();
                    self.shift_param.clear();
                    self.shift_param_order.clear();
                    self.shift_baseline.clear();
                    self.shift_post.clear();
                    self.shift_visit.clear();
                    self.shift_visit_order.clear();
                    self.ensure_lib_members(&next, window, cx);
                }
            }
            PickerKind::ShiftDs => {
                let next = value.to_ascii_uppercase();
                self.shift_ds = next.clone();
                let l = self.shift_lib.clone();
                self.apply_auto_columns_if_cached(&l, &next);
                self.request_columns_now(&l, &next, cx);
            }
            PickerKind::ShiftUsubjid => self.shift_usubjid = value,
            PickerKind::ShiftParam => self.shift_param = value,
            PickerKind::ShiftParamOrder => self.shift_param_order = value,
            PickerKind::ShiftBaseline => self.shift_baseline = value,
            PickerKind::ShiftPost => self.shift_post = value,
            PickerKind::ShiftVisit => self.shift_visit = value,
            PickerKind::ShiftVisitOrder => self.shift_visit_order = value,
            PickerKind::ShiftTrtNum => self.shift_trt_num = value,
            PickerKind::ShiftTrtLabel => self.shift_trt_label = value,
        }
        self.picker = None;
        self.picker_highlight = None;
        self.notice = None;
        cx.notify();
    }

    fn render_picker(
        &self,
        kind: PickerKind,
        label: &'static str,
        placeholder: &'static str,
        icon: &'static [u8],
        entity: &Entity<Self>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let bounds = self.picker_bounds.get(&kind).cloned().unwrap_or_default();
        let open = self.picker == Some(kind);
        let cur = self.current_picker_value(kind);
        let app_open = entity.clone();
        let app_close = entity.clone();
        let app_esc = entity.clone();
        let app_up = entity.clone();
        let app_down = entity.clone();

        let mut cb = Combobox::new(kind.id(), bounds)
            .placeholder(placeholder)
            .open(open)
            .leading_icon(icon)
            .search(self.picker_search.clone())
            .on_open(move |_, w, cx| {
                app_open.update(cx, |this, cx| this.open_picker(kind, w, cx));
            })
            .on_close(move |_, _, cx| {
                app_close.update(cx, |this, cx| {
                    this.picker = None;
                    cx.notify();
                });
            })
            .on_escape(move |_, cx| {
                app_esc.update(cx, |this, cx| {
                    this.picker = None;
                    cx.notify();
                });
            })
            .on_nav_up(move |_, cx| {
                app_up.update(cx, |this, cx| {
                    let next = this.picker_highlight.unwrap_or(0).saturating_sub(1);
                    this.picker_highlight = Some(next);
                    cx.notify();
                });
            })
            .on_nav_down(move |_, cx| {
                app_down.update(cx, |this, cx| {
                    let (opts, _) = this.picker_options(kind, cx);
                    if !opts.is_empty() {
                        let next = (this.picker_highlight.unwrap_or(0) + 1).min(opts.len() - 1);
                        this.picker_highlight = Some(next);
                        cx.notify();
                    }
                });
            });
        if kind.is_optional() && !cur.is_empty() {
            let app_clr = entity.clone();
            cb = cb.on_clear(move |_, _, cx| {
                app_clr.update(cx, |this, cx| this.clear_picker_value(kind, cx));
            });
        }
        if !cur.is_empty() {
            cb = cb.value(cur.to_string());
        }

        v_flex()
            .flex_1()
            .min_w_0()
            .gap(px(3.))
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(theme.colors.muted_foreground)
                    .child(label),
            )
            .child(cb.render(theme))
            .into_any_element()
    }

    fn toggle_chip(
        id: &'static str,
        label: &'static str,
        active: bool,
        entity: &Entity<Self>,
        on_toggle: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        cx: &Context<Self>,
    ) -> AnyElement {
        let colors = &cx.theme().colors;
        let app = entity.clone();
        div()
            .id(id)
            .px(px(7.))
            .py(px(3.))
            .rounded(px(4.))
            .border_1()
            .border_color(if active { colors.info } else { colors.border })
            .bg(if active { colors.info.opacity(0.14) } else { colors.background })
            .text_size(px(11.))
            .text_color(if active { colors.info } else { colors.muted_foreground })
            .cursor_pointer()
            .hover(|s| s.bg(colors.accent.opacity(0.5)))
            .on_click(move |_, w, cx| {
                app.update(cx, |this, cx| on_toggle(this, w, cx));
            })
            .child(label)
            .into_any_element()
    }

    fn preset_chip(
        id: &'static str,
        label: &'static str,
        expr: &'static str,
        target: Entity<InputState>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let colors = &cx.theme().colors;
        div()
            .id(id)
            .px(px(5.))
            .py(px(1.5))
            .rounded(px(3.))
            .border_1()
            .border_color(colors.border)
            .text_size(px(10.5))
            .text_color(colors.muted_foreground)
            .cursor_pointer()
            .hover(|s| s.bg(colors.accent.opacity(0.5)).text_color(colors.foreground))
            .on_click(move |_, w, cx| {
                target.update(cx, |s, cx| s.set_value(expr, w, cx));
            })
            .child(label)
            .into_any_element()
    }

    fn section_card(title: &'static str, cx: &Context<Self>) -> Div {
        let colors = &cx.theme().colors;
        v_flex()
            .w_full()
            .p(px(10.))
            .gap(px(8.))
            .rounded(px(6.))
            .border_1()
            .border_color(colors.border)
            .bg(colors.background)
            .child(
                div()
                    .text_size(px(11.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(colors.foreground)
                    .child(title),
            )
    }

    fn render_denom_card(&self, entity: &Entity<Self>, cx: &Context<Self>) -> Div {
        let colors = &cx.theme().colors;
        Self::section_card("1. 分母人群数据（默认 ADAM.ADSL）", cx)
            .child(
                h_flex()
                    .gap(px(8.))
                    .child(self.render_picker(PickerKind::DenomLib, "逻辑库", "选择库", ICON_LIBRARY, entity, cx))
                    .child(self.render_picker(PickerKind::DenomDs, "数据集", "选择表", ICON_TABLE, entity, cx)),
            )
            .child(
                v_flex()
                    .gap(px(3.))
                    .child(
                        h_flex()
                            .justify_between()
                            .items_center()
                            .child(div().text_size(px(11.)).text_color(colors.muted_foreground).child("筛选条件"))
                            .child(
                                h_flex()
                                    .gap_1()
                                    .child(Self::preset_chip("tfl-df-saf", "SAFFL='Y'", "SAFFL='Y'", self.denom_filter_input.clone(), cx))
                                    .child(Self::preset_chip("tfl-df-fas", "FASFL='Y'", "FASFL='Y'", self.denom_filter_input.clone(), cx))
                                    .child(Self::preset_chip("tfl-df-clr", "清空", "", self.denom_filter_input.clone(), cx)),
                            ),
                    )
                    .child(Input::new(&self.denom_filter_input).xsmall()),
            )
            .child(
                h_flex()
                    .gap(px(6.))
                    .child(self.render_picker(PickerKind::DenomUsubjid, "受试者 ID", "USUBJID", ICON_COLUMNS, entity, cx))
                    .child(self.render_picker(PickerKind::DenomTrtNum, "组别排序", "TRT01AN", ICON_COLUMNS, entity, cx))
                    .child(self.render_picker(PickerKind::DenomTrtLabel, "组别标签", "TRT01A", ICON_COLUMNS, entity, cx)),
            )
    }

    fn render_socpt_sections(&self, entity: &Entity<Self>, cx: &Context<Self>) -> Vec<AnyElement> {
        let theme = cx.theme();
        let colors = &theme.colors;

        let lang_items = TableLang::ALL
            .into_iter()
            .map(|l| {
                let app = entity.clone();
                SegmentedItem {
                    id: match l { TableLang::Chinese => "tfl-lang-zh", TableLang::English => "tfl-lang-en" },
                    label: l.label().into(),
                    icon: None,
                    width: 64.0,
                    on_click: Box::new(move |_, w, cx| app.update(cx, |this, cx| this.apply_lang_switch(l, w, cx))),
                }
            })
            .collect();
        let stat_items = StatDisplayMode::ALL
            .into_iter()
            .map(|m| {
                let app = entity.clone();
                SegmentedItem {
                    id: match m {
                        StatDisplayMode::NPct => "tfl-stat-npct",
                        StatDisplayMode::NPctEventSpace => "tfl-stat-npctm",
                        StatDisplayMode::NPctEventBracket => "tfl-stat-npctbm",
                    },
                    label: m.label().into(),
                    icon: None,
                    width: 68.0,
                    on_click: Box::new(move |_, w, cx| {
                        app.update(cx, |this, cx| { this.params.stat_mode = m; this.on_param_changed(w, cx); });
                    }),
                }
            })
            .collect();
        let zero_items = ZeroDisplay::ALL
            .into_iter()
            .map(|zd| {
                let app = entity.clone();
                SegmentedItem {
                    id: match zd { ZeroDisplay::ZeroOnly => "tfl-zero-0", ZeroDisplay::ZeroWithPct => "tfl-zero-pct" },
                    label: zd.label().into(),
                    icon: None,
                    width: 72.0,
                    on_click: Box::new(move |_, w, cx| {
                        app.update(cx, |this, cx| { this.params.zero_display = zd; this.on_param_changed(w, cx); });
                    }),
                }
            })
            .collect();
        let sort_items = SocPtSortOrder::ALL
            .into_iter()
            .map(|so| {
                let app = entity.clone();
                SegmentedItem {
                    id: match so {
                        SocPtSortOrder::TotalDescThenAlpha => "tfl-sort-total",
                        SocPtSortOrder::FirstArmDescThenAlpha => "tfl-sort-first",
                        SocPtSortOrder::Alphabetical => "tfl-sort-alpha",
                    },
                    label: so.label().into(),
                    icon: None,
                    width: 68.0,
                    on_click: Box::new(move |_, w, cx| {
                        app.update(cx, |this, cx| { this.params.sort_order = so; this.on_param_changed(w, cx); });
                    }),
                }
            })
            .collect();
        let paper_items = PaperSize::ALL
            .into_iter()
            .map(|ps| {
                let app = entity.clone();
                SegmentedItem {
                    id: match ps { PaperSize::A4Landscape => "tfl-paper-a4", PaperSize::LetterLandscape => "tfl-paper-letter" },
                    label: ps.label().into(),
                    icon: None,
                    width: 82.0,
                    on_click: Box::new(move |_, w, cx| {
                        app.update(cx, |this, cx| { this.params.paper = ps; this.on_param_changed(w, cx); });
                    }),
                }
            })
            .collect();
        let margin_items = MarginPreset::ALL
            .into_iter()
            .map(|mp| {
                let app = entity.clone();
                SegmentedItem {
                    id: match mp {
                        MarginPreset::Compact => "tfl-margin-compact",
                        MarginPreset::Standard => "tfl-margin-std",
                        MarginPreset::Wide => "tfl-margin-wide",
                    },
                    label: mp.label().into(),
                    icon: None,
                    width: 56.0,
                    on_click: Box::new(move |_, w, cx| {
                        app.update(cx, |this, cx| { this.params.margins = mp; this.on_param_changed(w, cx); });
                    }),
                }
            })
            .collect();
        let font_items = FontPair::ALL
            .into_iter()
            .map(|fp| {
                let app = entity.clone();
                SegmentedItem {
                    id: match fp {
                        FontPair::TimesSimSun => "tfl-font-times",
                        FontPair::ArialYaHei => "tfl-font-arial",
                        FontPair::CourierSimSun => "tfl-font-courier",
                    },
                    label: fp.label().into(),
                    icon: None,
                    width: 86.0,
                    on_click: Box::new(move |_, w, cx| {
                        app.update(cx, |this, cx| { this.params.font_pair = fp; this.on_param_changed(w, cx); });
                    }),
                }
            })
            .collect();

        vec![
            Self::section_card("2. 事件数据（分子，如 ADAM.ADAE）", cx)
                .child(
                    h_flex()
                        .gap(px(8.))
                        .child(self.render_picker(PickerKind::EventLib, "逻辑库", "选择库", ICON_LIBRARY, entity, cx))
                        .child(self.render_picker(PickerKind::EventDs, "数据集", "选择表", ICON_TABLE, entity, cx)),
                )
                .child(
                    v_flex()
                        .gap(px(3.))
                        .child(
                            h_flex()
                                .justify_between()
                                .items_center()
                                .child(div().text_size(px(11.)).text_color(colors.muted_foreground).child("筛选条件"))
                                .child(
                                    h_flex()
                                        .gap_1()
                                        .child(Self::preset_chip("tfl-ef-teae", "TRTEMFL='Y'", "TRTEMFL='Y'", self.event_filter_input.clone(), cx))
                                        .child(Self::preset_chip("tfl-ef-both", "SAF+TEAE", "SAFFL='Y' and TRTEMFL='Y'", self.event_filter_input.clone(), cx))
                                        .child(Self::preset_chip("tfl-ef-clr", "清空", "", self.event_filter_input.clone(), cx)),
                                ),
                        )
                        .child(Input::new(&self.event_filter_input).xsmall()),
                )
                .child(
                    h_flex()
                        .gap(px(6.))
                        .child(self.render_picker(PickerKind::EventUsubjid, "受试者 ID", "USUBJID", ICON_COLUMNS, entity, cx))
                        .child(self.render_picker(PickerKind::EventSoc, "SOC 变量", "AEBODSYS", ICON_COLUMNS, entity, cx))
                        .child(self.render_picker(PickerKind::EventPt, "PT 变量", "AEDECOD", ICON_COLUMNS, entity, cx)),
                )
                .child(Self::toggle_chip(
                    "tfl-use-event-trt",
                    "使用事件表自身治疗组变量",
                    self.use_event_trt,
                    entity,
                    |this, _, cx| {
                        this.use_event_trt = !this.use_event_trt;
                        this.cached_data = None;
                        cx.notify();
                    },
                    cx,
                ))
                .when(self.use_event_trt, |el| {
                    el.child(
                        h_flex()
                            .gap(px(8.))
                            .child(self.render_picker(PickerKind::EventTrtNum, "事件组排序", "TRTAN", ICON_COLUMNS, entity, cx))
                            .child(self.render_picker(PickerKind::EventTrtLabel, "事件组标签", "TRTA", ICON_COLUMNS, entity, cx)),
                    )
                })
                .into_any_element(),
            Self::section_card("3. 统计与排序参数", cx)
                .child(h_flex().justify_between().items_center().child(div().text_size(px(11.)).text_color(colors.muted_foreground).child("表语言")).child(segmented_control("tfl-lang-seg", lang_items, self.params.lang.index(), theme)))
                .child(h_flex().justify_between().items_center().child(div().text_size(px(11.)).text_color(colors.muted_foreground).child("统计格式")).child(segmented_control("tfl-stat-seg", stat_items, self.params.stat_mode.index(), theme)))
                .child(h_flex().justify_between().items_center().child(div().text_size(px(11.)).text_color(colors.muted_foreground).child("零值显示")).child(segmented_control("tfl-zero-seg", zero_items, self.params.zero_display.index(), theme)))
                .child(h_flex().justify_between().items_center().child(div().text_size(px(11.)).text_color(colors.muted_foreground).child("排序规则")).child(segmented_control("tfl-sort-seg", sort_items, self.params.sort_order.index(), theme)))
                .child(
                    h_flex()
                        .gap(px(5.))
                        .flex_wrap()
                        .items_center()
                        .child(div().text_size(px(11.)).text_color(colors.muted_foreground).child("小数:"))
                        .children([0usize, 1, 2].into_iter().map(|d| {
                            let active = self.params.pct_decimals == d;
                            let app = entity.clone();
                            div()
                                .id(("tfl-dec", d))
                                .px(px(6.)).py(px(2.)).rounded(px(4.)).border_1()
                                .border_color(if active { colors.info } else { colors.border })
                                .bg(if active { colors.info.opacity(0.14) } else { colors.background })
                                .text_size(px(11.))
                                .text_color(if active { colors.info } else { colors.muted_foreground })
                                .cursor_pointer()
                                .on_click(move |_, w, cx| app.update(cx, |this, cx| { this.params.pct_decimals = d; this.on_param_changed(w, cx); }))
                                .child(d.to_string())
                        }))
                        .child(Self::toggle_chip("tfl-pct-sign", "% 符号", self.params.include_pct_sign, entity, |this, w, cx| { this.params.include_pct_sign = !this.params.include_pct_sign; this.on_param_changed(w, cx); }, cx))
                        .child(Self::toggle_chip("tfl-total-col", "合计列", self.params.include_total, entity, |this, w, cx| { this.params.include_total = !this.params.include_total; this.on_param_changed(w, cx); }, cx))
                        .child(Self::toggle_chip("tfl-overall-row", "总体行", self.params.include_overall_row, entity, |this, w, cx| { this.params.include_overall_row = !this.params.include_overall_row; this.on_param_changed(w, cx); }, cx))
                        .child(Self::toggle_chip("tfl-bold-soc", "SOC 加粗", self.params.bold_soc, entity, |this, w, cx| { this.params.bold_soc = !this.params.bold_soc; this.on_param_changed(w, cx); }, cx)),
                )
                .into_any_element(),
            Self::section_card("4. 横向版面与标题脚注（高密度引擎排版）", cx)
                .child(h_flex().justify_between().items_center().child(div().text_size(px(11.)).text_color(colors.muted_foreground).child("纸张")).child(segmented_control("tfl-paper-seg", paper_items, self.params.paper.index(), theme)))
                .child(h_flex().justify_between().items_center().child(div().text_size(px(11.)).text_color(colors.muted_foreground).child("边距")).child(segmented_control("tfl-margin-seg", margin_items, self.params.margins.index(), theme)))
                .child(h_flex().justify_between().items_center().child(div().text_size(px(11.)).text_color(colors.muted_foreground).child("字体")).child(segmented_control("tfl-font-seg", font_items, self.params.font_pair.index(), theme)))
                .child(
                    h_flex()
                        .gap(px(5.)).flex_wrap().items_center()
                        .child(div().text_size(px(11.)).text_color(colors.muted_foreground).child("字号:"))
                        .children([(80usize, "8pt"), (85, "8.5pt"), (90, "9pt")].into_iter().map(|(hp, lbl)| {
                            let pt = hp as f64 / 10.0;
                            let active = (self.params.body_font_pt - pt).abs() < 0.05;
                            let app = entity.clone();
                            div()
                                .id(("tfl-fs", hp))
                                .px(px(6.)).py(px(2.)).rounded(px(4.)).border_1()
                                .border_color(if active { colors.info } else { colors.border })
                                .bg(if active { colors.info.opacity(0.14) } else { colors.background })
                                .text_size(px(11.))
                                .text_color(if active { colors.info } else { colors.muted_foreground })
                                .cursor_pointer()
                                .on_click(move |_, w, cx| app.update(cx, |this, cx| { this.params.body_font_pt = pt; this.on_param_changed(w, cx); }))
                                .child(lbl)
                        }))
                        .child(div().text_size(px(11.)).text_color(colors.muted_foreground).child("首列:"))
                        .children([34usize, 38, 42, 46].into_iter().map(|pct| {
                            let active = self.params.col0_pct == pct as i32;
                            let app = entity.clone();
                            div()
                                .id(("tfl-col0", pct))
                                .px(px(5.)).py(px(2.)).rounded(px(4.)).border_1()
                                .border_color(if active { colors.info } else { colors.border })
                                .bg(if active { colors.info.opacity(0.14) } else { colors.background })
                                .text_size(px(11.))
                                .text_color(if active { colors.info } else { colors.muted_foreground })
                                .cursor_pointer()
                                .on_click(move |_, w, cx| app.update(cx, |this, cx| { this.params.col0_pct = pct as i32; this.on_param_changed(w, cx); }))
                                .child(format!("{pct}%"))
                        })),
                )
                .child(
                    h_flex().gap(px(6.))
                        .child(Self::toggle_chip("tfl-orphan-guard", "防 SOC 孤行", self.params.prevent_orphan_group, entity, |this, w, cx| { this.params.prevent_orphan_group = !this.params.prevent_orphan_group; this.on_param_changed(w, cx); }, cx))
                        .child(Self::toggle_chip("tfl-cont-header", "跨页续写 (续)", self.params.repeat_continued_group, entity, |this, w, cx| { this.params.repeat_continued_group = !this.params.repeat_continued_group; this.on_param_changed(w, cx); }, cx)),
                )
                .child(
                    v_flex().gap(px(4.))
                        .child(Input::new(&self.header_left_input).xsmall())
                        .child(Input::new(&self.title_main_input).xsmall())
                        .child(Input::new(&self.title_sub_input).xsmall())
                        .child(Input::new(&self.footnote_input).xsmall()),
                )
                .into_any_element(),
        ]
    }

    fn render_shift_sections(&self, entity: &Entity<Self>, cx: &Context<Self>) -> Vec<AnyElement> {
        let theme = cx.theme();
        let colors = &theme.colors;

        let lang_items = TableLang::ALL
            .into_iter()
            .map(|l| {
                let app = entity.clone();
                SegmentedItem {
                    id: match l { TableLang::Chinese => "tfl-shift-lang-zh", TableLang::English => "tfl-shift-lang-en" },
                    label: l.label().into(),
                    icon: None,
                    width: 64.0,
                    on_click: Box::new(move |_, w, cx| app.update(cx, |this, cx| this.apply_shift_lang_switch(l, w, cx))),
                }
            })
            .collect();
        let mode_items = ShiftSummaryMode::ALL
            .into_iter()
            .map(|m| {
                let app = entity.clone();
                SegmentedItem {
                    id: match m {
                        ShiftSummaryMode::WorstPostBaseline => "tfl-shift-mode-worst",
                        ShiftSummaryMode::LastPostBaseline => "tfl-shift-mode-last",
                        ShiftSummaryMode::ByVisit => "tfl-shift-mode-visit",
                    },
                    label: m.label().into(),
                    icon: None,
                    width: 78.0,
                    on_click: Box::new(move |_, w, cx| {
                        app.update(cx, |this, cx| { this.shift_params.summary_mode = m; this.on_param_changed(w, cx); });
                    }),
                }
            })
            .collect();
        let denom_items = ShiftDenomMode::ALL
            .into_iter()
            .map(|dm| {
                let app = entity.clone();
                SegmentedItem {
                    id: match dm {
                        ShiftDenomMode::ArmTotalN => "tfl-shift-denom-arm",
                        ShiftDenomMode::ParamArmN => "tfl-shift-denom-param",
                        ShiftDenomMode::BaselineRowTotal => "tfl-shift-denom-row",
                    },
                    label: dm.label().into(),
                    icon: None,
                    width: 76.0,
                    on_click: Box::new(move |_, w, cx| {
                        app.update(cx, |this, cx| { this.shift_params.denom_mode = dm; this.on_param_changed(w, cx); });
                    }),
                }
            })
            .collect();
        let zero_items = ZeroDisplay::ALL
            .into_iter()
            .map(|zd| {
                let app = entity.clone();
                SegmentedItem {
                    id: match zd { ZeroDisplay::ZeroOnly => "tfl-shift-zero-0", ZeroDisplay::ZeroWithPct => "tfl-shift-zero-pct" },
                    label: zd.label().into(),
                    icon: None,
                    width: 72.0,
                    on_click: Box::new(move |_, w, cx| {
                        app.update(cx, |this, cx| { this.shift_params.zero_display = zd; this.on_param_changed(w, cx); });
                    }),
                }
            })
            .collect();
        let paper_items = PaperSize::ALL
            .into_iter()
            .map(|ps| {
                let app = entity.clone();
                SegmentedItem {
                    id: match ps { PaperSize::A4Landscape => "tfl-shift-paper-a4", PaperSize::LetterLandscape => "tfl-shift-paper-letter" },
                    label: ps.label().into(),
                    icon: None,
                    width: 82.0,
                    on_click: Box::new(move |_, w, cx| {
                        app.update(cx, |this, cx| { this.shift_params.paper = ps; this.on_param_changed(w, cx); });
                    }),
                }
            })
            .collect();
        let margin_items = MarginPreset::ALL
            .into_iter()
            .map(|mp| {
                let app = entity.clone();
                SegmentedItem {
                    id: match mp {
                        MarginPreset::Compact => "tfl-shift-margin-compact",
                        MarginPreset::Standard => "tfl-shift-margin-std",
                        MarginPreset::Wide => "tfl-shift-margin-wide",
                    },
                    label: mp.label().into(),
                    icon: None,
                    width: 56.0,
                    on_click: Box::new(move |_, w, cx| {
                        app.update(cx, |this, cx| { this.shift_params.margins = mp; this.on_param_changed(w, cx); });
                    }),
                }
            })
            .collect();
        let font_items = FontPair::ALL
            .into_iter()
            .map(|fp| {
                let app = entity.clone();
                SegmentedItem {
                    id: match fp {
                        FontPair::TimesSimSun => "tfl-shift-font-times",
                        FontPair::ArialYaHei => "tfl-shift-font-arial",
                        FontPair::CourierSimSun => "tfl-shift-font-courier",
                    },
                    label: fp.label().into(),
                    icon: None,
                    width: 86.0,
                    on_click: Box::new(move |_, w, cx| {
                        app.update(cx, |this, cx| { this.shift_params.font_pair = fp; this.on_param_changed(w, cx); });
                    }),
                }
            })
            .collect();

        vec![
            Self::section_card("2. 检查数据（如 ADAM.ADLB / ADVS / ADEG）", cx)
                .child(
                    h_flex()
                        .gap(px(8.))
                        .child(self.render_picker(PickerKind::ShiftLib, "逻辑库", "选择库", ICON_LIBRARY, entity, cx))
                        .child(self.render_picker(PickerKind::ShiftDs, "数据集", "选择表", ICON_TABLE, entity, cx)),
                )
                .child(
                    v_flex()
                        .gap(px(3.))
                        .child(
                            h_flex()
                                .justify_between()
                                .items_center()
                                .child(div().text_size(px(11.)).text_color(colors.muted_foreground).child("筛选条件"))
                                .child(
                                    h_flex()
                                        .gap_1()
                                        .child(Self::preset_chip("tfl-sf-post", "ABLFL ne 'Y'", "ABLFL ne 'Y'", self.shift_filter_input.clone(), cx))
                                        .child(Self::preset_chip("tfl-sf-anl", "ANL01FL='Y'", "ANL01FL='Y' and ABLFL ne 'Y'", self.shift_filter_input.clone(), cx))
                                        .child(Self::preset_chip("tfl-sf-clr", "清空", "", self.shift_filter_input.clone(), cx)),
                                ),
                        )
                        .child(Input::new(&self.shift_filter_input).xsmall()),
                )
                .child(
                    h_flex()
                        .gap(px(6.))
                        .child(self.render_picker(PickerKind::ShiftUsubjid, "受试者 ID", "USUBJID", ICON_COLUMNS, entity, cx))
                        .child(self.render_picker(PickerKind::ShiftParam, "参数变量", "PARAM", ICON_COLUMNS, entity, cx))
                        .child(self.render_picker(PickerKind::ShiftParamOrder, "参数排序(选)", "PARAMN", ICON_COLUMNS, entity, cx)),
                )
                .child(
                    h_flex()
                        .gap(px(8.))
                        .child(self.render_picker(PickerKind::ShiftBaseline, "基线分类", "BNRIND", ICON_COLUMNS, entity, cx))
                        .child(self.render_picker(PickerKind::ShiftPost, "基线后分类", "ANRIND", ICON_COLUMNS, entity, cx)),
                )
                .child(
                    h_flex()
                        .gap(px(8.))
                        .child(self.render_picker(PickerKind::ShiftVisit, "访视变量(选)", "AVISIT", ICON_COLUMNS, entity, cx))
                        .child(self.render_picker(PickerKind::ShiftVisitOrder, "访视排序(选)", "AVISITN", ICON_COLUMNS, entity, cx)),
                )
                .child(Self::toggle_chip(
                    "tfl-shift-use-trt",
                    "使用检查表自身治疗组变量",
                    self.shift_use_data_trt,
                    entity,
                    |this, _, cx| {
                        this.shift_use_data_trt = !this.shift_use_data_trt;
                        this.shift_cached_data = None;
                        cx.notify();
                    },
                    cx,
                ))
                .when(self.shift_use_data_trt, |el| {
                    el.child(
                        h_flex()
                            .gap(px(8.))
                            .child(self.render_picker(PickerKind::ShiftTrtNum, "检查组排序", "TRTAN", ICON_COLUMNS, entity, cx))
                            .child(self.render_picker(PickerKind::ShiftTrtLabel, "检查组标签", "TRTA", ICON_COLUMNS, entity, cx)),
                    )
                })
                .into_any_element(),
            Self::section_card("3. 偏移统计与分类参数", cx)
                .child(h_flex().justify_between().items_center().child(div().text_size(px(11.)).text_color(colors.muted_foreground).child("表语言")).child(segmented_control("tfl-shift-lang-seg", lang_items, self.shift_params.lang.index(), theme)))
                .child(h_flex().justify_between().items_center().child(div().text_size(px(11.)).text_color(colors.muted_foreground).child("汇总方式")).child(segmented_control("tfl-shift-mode-seg", mode_items, self.shift_params.summary_mode.index(), theme)))
                .child(h_flex().justify_between().items_center().child(div().text_size(px(11.)).text_color(colors.muted_foreground).child("分母口径")).child(segmented_control("tfl-shift-denom-seg", denom_items, self.shift_params.denom_mode.index(), theme)))
                .child(
                    v_flex().gap(px(3.))
                        .child(div().text_size(px(11.)).text_color(colors.muted_foreground).child("分类预设"))
                        .child(
                            h_flex().gap(px(4.)).flex_wrap().children(
                                ShiftCategoryPreset::ALL.into_iter().map(|cp| {
                                    let active = self.shift_params.category_preset == cp;
                                    let app = entity.clone();
                                    div()
                                        .id(("tfl-shift-cat", cp.index()))
                                        .px(px(6.)).py(px(2.)).rounded(px(4.)).border_1()
                                        .border_color(if active { colors.info } else { colors.border })
                                        .bg(if active { colors.info.opacity(0.14) } else { colors.background })
                                        .text_size(px(11.))
                                        .text_color(if active { colors.info } else { colors.muted_foreground })
                                        .cursor_pointer()
                                        .on_click(move |_, w, cx| app.update(cx, |this, cx| { this.shift_params.category_preset = cp; this.on_param_changed(w, cx); }))
                                        .child(cp.label())
                                }),
                            ),
                        ),
                )
                .child(h_flex().justify_between().items_center().child(div().text_size(px(11.)).text_color(colors.muted_foreground).child("零值显示")).child(segmented_control("tfl-shift-zero-seg", zero_items, self.shift_params.zero_display.index(), theme)))
                .child(
                    h_flex()
                        .gap(px(5.)).flex_wrap().items_center()
                        .child(div().text_size(px(11.)).text_color(colors.muted_foreground).child("小数:"))
                        .children([0usize, 1, 2].into_iter().map(|d| {
                            let active = self.shift_params.pct_decimals == d;
                            let app = entity.clone();
                            div()
                                .id(("tfl-shift-dec", d))
                                .px(px(6.)).py(px(2.)).rounded(px(4.)).border_1()
                                .border_color(if active { colors.info } else { colors.border })
                                .bg(if active { colors.info.opacity(0.14) } else { colors.background })
                                .text_size(px(11.))
                                .text_color(if active { colors.info } else { colors.muted_foreground })
                                .cursor_pointer()
                                .on_click(move |_, w, cx| app.update(cx, |this, cx| { this.shift_params.pct_decimals = d; this.on_param_changed(w, cx); }))
                                .child(d.to_string())
                        }))
                        .child(Self::toggle_chip("tfl-shift-pct-sign", "% 符号", self.shift_params.include_pct_sign, entity, |this, w, cx| { this.shift_params.include_pct_sign = !this.shift_params.include_pct_sign; this.on_param_changed(w, cx); }, cx))
                        .child(Self::toggle_chip("tfl-shift-missing", "含缺失", self.shift_params.include_missing, entity, |this, w, cx| { this.shift_params.include_missing = !this.shift_params.include_missing; this.on_param_changed(w, cx); }, cx))
                        .child(Self::toggle_chip("tfl-shift-row-tot", "行合计", self.shift_params.include_row_total, entity, |this, w, cx| { this.shift_params.include_row_total = !this.shift_params.include_row_total; this.on_param_changed(w, cx); }, cx))
                        .child(Self::toggle_chip("tfl-shift-col-tot", "列合计", self.shift_params.include_col_total, entity, |this, w, cx| { this.shift_params.include_col_total = !this.shift_params.include_col_total; this.on_param_changed(w, cx); }, cx))
                        .child(Self::toggle_chip("tfl-shift-tot-arm", "合计组", self.shift_params.include_total_arm, entity, |this, w, cx| { this.shift_params.include_total_arm = !this.shift_params.include_total_arm; this.on_param_changed(w, cx); }, cx)),
                )
                .into_any_element(),
            Self::section_card("4. 横向版面与标题脚注（二层跨列表头）", cx)
                .child(h_flex().justify_between().items_center().child(div().text_size(px(11.)).text_color(colors.muted_foreground).child("纸张")).child(segmented_control("tfl-shift-paper-seg", paper_items, self.shift_params.paper.index(), theme)))
                .child(h_flex().justify_between().items_center().child(div().text_size(px(11.)).text_color(colors.muted_foreground).child("边距")).child(segmented_control("tfl-shift-margin-seg", margin_items, self.shift_params.margins.index(), theme)))
                .child(h_flex().justify_between().items_center().child(div().text_size(px(11.)).text_color(colors.muted_foreground).child("字体")).child(segmented_control("tfl-shift-font-seg", font_items, self.shift_params.font_pair.index(), theme)))
                .child(
                    h_flex()
                        .gap(px(5.)).flex_wrap().items_center()
                        .child(div().text_size(px(11.)).text_color(colors.muted_foreground).child("字号:"))
                        .children([(75usize, "7.5pt"), (80, "8pt"), (85, "8.5pt")].into_iter().map(|(hp, lbl)| {
                            let pt = hp as f64 / 10.0;
                            let active = (self.shift_params.body_font_pt - pt).abs() < 0.05;
                            let app = entity.clone();
                            div()
                                .id(("tfl-shift-fs", hp))
                                .px(px(6.)).py(px(2.)).rounded(px(4.)).border_1()
                                .border_color(if active { colors.info } else { colors.border })
                                .bg(if active { colors.info.opacity(0.14) } else { colors.background })
                                .text_size(px(11.))
                                .text_color(if active { colors.info } else { colors.muted_foreground })
                                .cursor_pointer()
                                .on_click(move |_, w, cx| app.update(cx, |this, cx| { this.shift_params.body_font_pt = pt; this.on_param_changed(w, cx); }))
                                .child(lbl)
                        }))
                        .child(div().text_size(px(11.)).text_color(colors.muted_foreground).child("首列:"))
                        .children([22usize, 26, 30, 34].into_iter().map(|pct| {
                            let active = self.shift_params.col0_pct == pct as i32;
                            let app = entity.clone();
                            div()
                                .id(("tfl-shift-col0", pct))
                                .px(px(5.)).py(px(2.)).rounded(px(4.)).border_1()
                                .border_color(if active { colors.info } else { colors.border })
                                .bg(if active { colors.info.opacity(0.14) } else { colors.background })
                                .text_size(px(11.))
                                .text_color(if active { colors.info } else { colors.muted_foreground })
                                .cursor_pointer()
                                .on_click(move |_, w, cx| app.update(cx, |this, cx| { this.shift_params.col0_pct = pct as i32; this.on_param_changed(w, cx); }))
                                .child(format!("{pct}%"))
                        })),
                )
                .child(
                    h_flex().gap(px(6.))
                        .child(Self::toggle_chip("tfl-shift-orphan", "防参数孤行", self.shift_params.prevent_orphan_group, entity, |this, w, cx| { this.shift_params.prevent_orphan_group = !this.shift_params.prevent_orphan_group; this.on_param_changed(w, cx); }, cx))
                        .child(Self::toggle_chip("tfl-shift-cont", "跨页续写 (续)", self.shift_params.repeat_continued_group, entity, |this, w, cx| { this.shift_params.repeat_continued_group = !this.shift_params.repeat_continued_group; this.on_param_changed(w, cx); }, cx)),
                )
                .child(
                    v_flex().gap(px(4.))
                        .child(Input::new(&self.shift_header_left_input).xsmall())
                        .child(Input::new(&self.shift_title_main_input).xsmall())
                        .child(Input::new(&self.shift_title_sub_input).xsmall())
                        .child(Input::new(&self.shift_footnote_input).xsmall()),
                )
                .into_any_element(),
        ]
    }

    fn render_config_pane(&self, entity: &Entity<Self>, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let colors = &theme.colors;
        let busy = matches!(self.active_status(), GenStatus::FetchingData | GenStatus::BuildingRtf);

        let mod_items = TflModule::ALL
            .into_iter()
            .map(|m| {
                let app = entity.clone();
                SegmentedItem {
                    id: match m {
                        TflModule::SocPt => "tfl-mod-socpt",
                        TflModule::Shift => "tfl-mod-shift",
                    },
                    label: m.label().into(),
                    icon: None,
                    width: match m {
                        TflModule::SocPt => 78.0,
                        TflModule::Shift => 92.0,
                    },
                    on_click: Box::new(move |_, w, cx| {
                        app.update(cx, |this, cx| this.switch_module(m, w, cx));
                    }),
                }
            })
            .collect();

        let module_sections = match self.module {
            TflModule::SocPt => self.render_socpt_sections(entity, cx),
            TflModule::Shift => self.render_shift_sections(entity, cx),
        };
        let gen_app = entity.clone();
        let ref_app = entity.clone();

        v_flex()
            .w(px(396.))
            .flex_none()
            .h_full()
            .min_h_0()
            .border_r_1()
            .border_color(colors.border)
            .bg(colors.sidebar)
            .child(
                h_flex()
                    .h(px(38.))
                    .flex_none()
                    .px(px(10.))
                    .items_center()
                    .justify_between()
                    .border_b_1()
                    .border_color(colors.border)
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(colors.foreground)
                                    .child("快速出表"),
                            )
                            .child(segmented_control("tfl-mod-seg", mod_items, self.module.index(), theme)),
                    )
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(colors.muted_foreground)
                            .child("横向 RTF"),
                    ),
            )
            .child(
                div()
                    .id("tfl-config-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(
                        v_flex()
                            .w_full()
                            .p(px(10.))
                            .gap(px(10.))
                            .child(self.render_denom_card(entity, cx))
                            .children(module_sections),
                    ),
            )
            .child(
                h_flex()
                    .flex_none()
                    .h(px(46.))
                    .px(px(10.))
                    .gap(px(8.))
                    .items_center()
                    .border_t_1()
                    .border_color(colors.border)
                    .bg(colors.background)
                    .child(
                        div().flex_1().child(
                            Button::new("tfl-generate-btn")
                                .primary()
                                .small()
                                .w_full()
                                .label(if busy { "生成中…" } else { "生成 RTF 表" })
                                .disabled(busy)
                                .on_click(move |_, w, cx| {
                                    gen_app.update(cx, |this, cx| this.trigger_generate(false, w, cx));
                                }),
                        ),
                    )
                    .child(
                        Button::new("tfl-refresh-data-btn")
                            .outline()
                            .small()
                            .label("重读数据")
                            .disabled(busy)
                            .on_click(move |_, w, cx| {
                                ref_app.update(cx, |this, cx| this.trigger_generate(true, w, cx));
                            }),
                    ),
            )
            .into_any_element()
    }

    fn render_preview_pane(&self, entity: &Entity<Self>, cx: &Context<Self>) -> AnyElement {
        let colors = &cx.theme().colors;
        let has_rtf = self.active_generated().is_some();

        let status_summary = match self.module {
            TflModule::SocPt => {
                if let (Some(generated), Some(sum)) = (&self.generated, &self.summary) {
                    let ok = generated.actual_pages == generated.planned_pages;
                    let mut txt = format!(
                        "计划 {} 页 / 实际 {} 页 · {} · {} 行 · N={}",
                        generated.planned_pages,
                        generated.actual_pages,
                        if ok { "0 超页" } else { "存在超页" },
                        generated.rows_per_page.iter().sum::<usize>(),
                        sum.total_n,
                    );
                    if sum.excluded_event_rows > 0 {
                        txt.push_str(&format!(" · 排除事件 {} 条", sum.excluded_event_rows));
                    }
                    if sum.denom_truncated || sum.event_truncated {
                        txt.push_str(" · 数据已达读取上限");
                    }
                    let color = if ok && !sum.denom_truncated && !sum.event_truncated {
                        hsla(0.38, 0.65, 0.48, 1.0)
                    } else {
                        colors.warning_foreground
                    };
                    div().text_size(px(11.5)).text_color(color).truncate().child(txt).into_any_element()
                } else {
                    div().text_size(px(11.5)).text_color(colors.muted_foreground).child("选择数据集和变量后点击「生成 RTF 表」").into_any_element()
                }
            }
            TflModule::Shift => {
                if let (Some(generated), Some(sum)) = (&self.shift_generated, &self.shift_summary) {
                    let ok = generated.actual_pages == generated.planned_pages;
                    let mut txt = format!(
                        "计划 {} 页 / 实际 {} 页 · {} · {} 块 · {} 类 · N={}",
                        generated.planned_pages,
                        generated.actual_pages,
                        if ok { "0 超页" } else { "存在超页" },
                        sum.blocks.len(),
                        sum.categories.len(),
                        sum.total_n,
                    );
                    if sum.excluded_records > 0 {
                        txt.push_str(&format!(" · 排除记录 {} 条", sum.excluded_records));
                    }
                    if sum.denom_truncated || sum.data_truncated {
                        txt.push_str(" · 数据已达读取上限");
                    }
                    let color = if ok && !sum.denom_truncated && !sum.data_truncated {
                        hsla(0.38, 0.65, 0.48, 1.0)
                    } else {
                        colors.warning_foreground
                    };
                    div().text_size(px(11.5)).text_color(color).truncate().child(txt).into_any_element()
                } else {
                    div().text_size(px(11.5)).text_color(colors.muted_foreground).child("选择检查表（如 ADAM.ADLB）与基线/基线后变量后点击「生成 RTF 表」").into_any_element()
                }
            }
        };

        let save_app = entity.clone();
        let pdf_app = entity.clone();
        let open_app = entity.clone();

        let toolbar = h_flex()
            .h(px(38.))
            .flex_none()
            .px(px(10.))
            .gap(px(8.))
            .items_center()
            .justify_between()
            .border_b_1()
            .border_color(colors.border)
            .bg(colors.background)
            .child(div().flex_1().min_w_0().child(status_summary))
            .child(
                h_flex()
                    .flex_none()
                    .gap(px(6.))
                    .items_center()
                    .when_some(self.notice.clone(), |el, msg| {
                        el.child(div().max_w(px(220.)).truncate().text_size(px(11.)).text_color(colors.info).child(msg))
                    })
                    .child(
                        Button::new("tfl-save-rtf-btn").outline().xsmall().label("另存为 .rtf…").disabled(!has_rtf)
                            .on_click(move |_, w, cx| save_app.update(cx, |this, cx| this.save_rtf_dialog(w, cx))),
                    )
                    .child(
                        Button::new("tfl-export-pdf-btn").outline().xsmall().label("导出 PDF…").disabled(!has_rtf || self.exporting_pdf)
                            .on_click(move |_, w, cx| pdf_app.update(cx, |this, cx| this.export_pdf_dialog(w, cx))),
                    )
                    .child(
                        Button::new("tfl-open-full-preview-btn").ghost().xsmall().label("独立预览 / 调列宽").disabled(!has_rtf)
                            .on_click(move |_, w, cx| open_app.update(cx, |this, cx| this.open_full_preview(w, cx))),
                    ),
            );

        let body: AnyElement = match self.active_status() {
            GenStatus::FetchingData => v_flex()
                .flex_1().items_center().justify_center().gap_2()
                .child(Spinner::new())
                .child(div().text_size(px(12.5)).text_color(colors.muted_foreground).child("正在从 SAS 读取分母表与目标数据集…"))
                .into_any_element(),
            GenStatus::BuildingRtf => v_flex()
                .flex_1().items_center().justify_center().gap_2()
                .child(Spinner::new())
                .child(div().text_size(px(12.5)).text_color(colors.muted_foreground).child("正在使用自研 RTF 引擎测量折行并高密度分页…"))
                .into_any_element(),
            GenStatus::Error(err) => v_flex()
                .flex_1().items_center().justify_center().p(px(24.)).gap_2()
                .child(
                    div().max_w(px(520.)).p(px(14.)).rounded(px(6.))
                        .border_1().border_color(colors.danger).bg(colors.danger.opacity(0.08))
                        .text_size(px(12.)).text_color(colors.danger).child(err.clone()),
                )
                .into_any_element(),
            GenStatus::Ready => {
                if let Some(pv) = &self.preview {
                    div().flex_1().min_h_0().min_w_0().overflow_hidden().child(pv.clone()).into_any_element()
                } else {
                    div().flex_1().into_any_element()
                }
            }
            GenStatus::Idle => {
                let (h, p1) = match self.module {
                    TflModule::SocPt => (
                        "SOC / PT 不良事件汇总表（ODS TAGSETS.RTF 横向三线表）",
                        "默认分母为 ADAM.ADSL（TRT01AN / TRT01A）；请在左侧选择事件表（如 ADAM.ADAE）与变量后生成。",
                    ),
                    TflModule::Shift => (
                        "Shift Table 偏移表（二层跨列表头 · ODS TAGSETS.RTF 横向三线表）",
                        "默认分母为 ADAM.ADSL（TRT01AN / TRT01A）；请在左侧选择检查表（如 ADAM.ADLB）与基线/基线后变量后生成。",
                    ),
                };
                v_flex()
                    .flex_1().items_center().justify_center().gap_2().p(px(24.))
                    .child(div().text_size(px(14.)).font_weight(FontWeight::SEMIBOLD).text_color(colors.foreground).child(h))
                    .child(div().text_size(px(12.)).text_color(colors.muted_foreground).child(p1))
                    .child(div().text_size(px(11.5)).text_color(colors.muted_foreground).child("排版由自研 Rust RTF 引擎驱动，精确测量折行与行高，每页尽可能多排内容且零超页。"))
                    .into_any_element()
            }
        };

        v_flex()
            .flex_1().min_w_0().min_h_0().h_full().overflow_hidden().bg(colors.background)
            .child(toolbar)
            .child(body)
            .into_any_element()
    }
}

impl Render for TflBuilderView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let entity = cx.entity().clone();
        let theme = cx.theme();

        let popup = self.picker.and_then(|kind| {
            let bounds_cell = self.picker_bounds.get(&kind)?.clone();
            let trigger_bounds = bounds_cell.get();
            let (raw_opts, loading) = self.picker_options(kind, cx);
            let cur = self.current_picker_value(kind).to_string();
            let options: Vec<ComboboxOption> = raw_opts
                .iter()
                .map(|s| ComboboxOption {
                    label: s.clone().into(),
                    selected: s.eq_ignore_ascii_case(&cur),
                    disabled: false,
                })
                .collect();
            let pick_vals = raw_opts;
            let app_pick = entity.clone();
            let on_pick: ComboboxPick = Rc::new(move |idx, _, w, cx| {
                if let Some(val) = pick_vals.get(idx).cloned() {
                    app_pick.update(cx, |this, cx| this.pick_value(kind, val, w, cx));
                }
            });
            let app_hover = entity.clone();
            let on_hover: ComboboxHover = Rc::new(move |idx, _, cx| {
                app_hover.update(cx, |this, cx| {
                    this.picker_highlight = Some(idx);
                    cx.notify();
                });
            });
            let app_dismiss = entity.clone();
            let on_dismiss: ComboboxDismiss = Rc::new(move |_, _, cx| {
                app_dismiss.update(cx, |this, cx| {
                    this.picker = None;
                    cx.notify();
                });
            });
            Some(combobox_popup(
                kind.id(),
                trigger_bounds,
                bounds_cell,
                options,
                self.picker_highlight,
                loading,
                "无匹配项".into(),
                "加载中…".into(),
                false,
                Some(on_hover),
                on_pick,
                on_dismiss,
                theme,
            ))
        });

        div()
            .id("tfl-builder-root")
            .test_support()
            .relative()
            .size_full()
            .min_h_0()
            .min_w_0()
            .child(
                h_flex()
                    .size_full()
                    .min_h_0()
                    .min_w_0()
                    .child(self.render_config_pane(&entity, cx))
                    .child(self.render_preview_pane(&entity, cx)),
            )
            .children(popup)
    }
}
