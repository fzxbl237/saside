//! 快速出表（TFL RTF 生成器）可视化工作台视图。
//!
//! 支持 **SOC / PT 汇总表**、**Shift 偏移表**、**Change from Baseline 较基线变化表** 与
//! **Baseline Summary 基线特征汇总表** 四个模块，共享分母（默认 `ADAM.ADSL` 的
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
use super::baseline::{
    BaselineCatDenomMode, BaselineCatSort, BaselineCustomSource, BaselineFetchRequest,
    BaselineParams, BaselineRawData, BaselineTableSummary, BaselineVarConfig, BaselineVarType,
    auto_detect_baseline_vars, build_baseline_rtf, infer_var_type,
};
use super::chg_base::{
    ChgBaseFetchRequest, ChgBaseLayoutMode, ChgBaseParams, ChgBaseRawData, ChgBaseTableSummary,
    build_chg_base_rtf,
};
use super::shift::{
    ShiftCategoryPreset, ShiftDenomMode, ShiftFetchRequest, ShiftParams, ShiftRawData,
    ShiftSummaryMode, ShiftTableSummary, build_shift_rtf,
};
use super::socpt::{
    SocPtFetchRequest, SocPtParams, SocPtRawData, SocPtSortOrder, SocPtTableSummary,
    StatDisplayMode, TableLang, ZeroDisplay, auto_pick_column, build_socpt_rtf,
};
use super::stats::ContinuousStatLayout;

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
    // Change from Baseline
    ChgLib,
    ChgDs,
    ChgUsubjid,
    ChgParam,
    ChgParamOrder,
    ChgVisit,
    ChgVisitOrder,
    ChgAval,
    ChgBase,
    ChgChg,
    ChgPchg,
    ChgAblfl,
    ChgTrtNum,
    ChgTrtLabel,
    // Baseline Summary
    BaseLib,
    BaseDs,
    BaseUsubjid,
    BaseTrtNum,
    BaseTrtLabel,
    BaseAddVar,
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
            Self::ChgLib => "tfl-chg-lib",
            Self::ChgDs => "tfl-chg-ds",
            Self::ChgUsubjid => "tfl-chg-usubjid",
            Self::ChgParam => "tfl-chg-param",
            Self::ChgParamOrder => "tfl-chg-param-ord",
            Self::ChgVisit => "tfl-chg-visit",
            Self::ChgVisitOrder => "tfl-chg-visit-ord",
            Self::ChgAval => "tfl-chg-aval",
            Self::ChgBase => "tfl-chg-base",
            Self::ChgChg => "tfl-chg-chg",
            Self::ChgPchg => "tfl-chg-pchg",
            Self::ChgAblfl => "tfl-chg-ablfl",
            Self::ChgTrtNum => "tfl-chg-trt-num",
            Self::ChgTrtLabel => "tfl-chg-trt-label",
            Self::BaseLib => "tfl-base-lib",
            Self::BaseDs => "tfl-base-ds",
            Self::BaseUsubjid => "tfl-base-usubjid",
            Self::BaseTrtNum => "tfl-base-trt-num",
            Self::BaseTrtLabel => "tfl-base-trt-label",
            Self::BaseAddVar => "tfl-base-add-var",
        }
    }

    fn is_optional(self) -> bool {
        matches!(
            self,
            Self::ShiftParamOrder
                | Self::ShiftVisit
                | Self::ShiftVisitOrder
                | Self::ChgParamOrder
                | Self::ChgVisit
                | Self::ChgVisitOrder
                | Self::ChgBase
                | Self::ChgChg
                | Self::ChgPchg
                | Self::ChgAblfl
        )
    }

    fn all() -> [Self; 43] {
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
            Self::ChgLib,
            Self::ChgDs,
            Self::ChgUsubjid,
            Self::ChgParam,
            Self::ChgParamOrder,
            Self::ChgVisit,
            Self::ChgVisitOrder,
            Self::ChgAval,
            Self::ChgBase,
            Self::ChgChg,
            Self::ChgPchg,
            Self::ChgAblfl,
            Self::ChgTrtNum,
            Self::ChgTrtLabel,
            Self::BaseLib,
            Self::BaseDs,
            Self::BaseUsubjid,
            Self::BaseTrtNum,
            Self::BaseTrtLabel,
            Self::BaseAddVar,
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
pub type RequestChgBaseDataCb = Rc<dyn Fn(u64, ChgBaseFetchRequest, &mut App)>;
pub type RequestBaselineDataCb = Rc<dyn Fn(u64, BaselineFetchRequest, &mut App)>;
pub type OpenFullPreviewCb = Rc<dyn Fn(std::path::PathBuf, String, &mut Window, &mut App)>;

pub struct TflBuilderView {
    pub module: TflModule,
    pub pending_seq: Option<u64>,
    pending_module: Option<TflModule>,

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

    // ---------- Change from Baseline ----------
    pub chg_lib: String,
    pub chg_ds: String,
    pub chg_usubjid: String,
    pub chg_param: String,
    pub chg_param_order: String,
    pub chg_visit: String,
    pub chg_visit_order: String,
    pub chg_aval: String,
    pub chg_base: String,
    pub chg_chg: String,
    pub chg_pchg: String,
    pub chg_ablfl: String,
    pub chg_use_data_trt: bool,
    pub chg_trt_num: String,
    pub chg_trt_label: String,
    chg_filter_input: Entity<InputState>,

    pub chg_params: ChgBaseParams,
    chg_header_left_input: Entity<InputState>,
    chg_title_main_input: Entity<InputState>,
    chg_title_sub_input: Entity<InputState>,
    chg_footnote_input: Entity<InputState>,

    chg_last_fetch_req: Option<ChgBaseFetchRequest>,
    chg_cached_data: Option<Arc<ChgBaseRawData>>,
    pub chg_summary: Option<ChgBaseTableSummary>,
    pub chg_generated: Option<GeneratedRtfTable>,
    chg_status: GenStatus,

    // ---------- Baseline Summary ----------
    pub base_use_custom_source: bool,
    pub base_lib: String,
    pub base_ds: String,
    pub base_usubjid: String,
    pub base_use_data_trt: bool,
    pub base_trt_num: String,
    pub base_trt_label: String,
    base_filter_input: Entity<InputState>,

    pub base_params: BaselineParams,
    base_header_left_input: Entity<InputState>,
    base_title_main_input: Entity<InputState>,
    base_title_sub_input: Entity<InputState>,
    base_footnote_input: Entity<InputState>,

    base_last_fetch_req: Option<BaselineFetchRequest>,
    base_cached_data: Option<Arc<BaselineRawData>>,
    pub base_summary: Option<BaselineTableSummary>,
    pub base_generated: Option<GeneratedRtfTable>,
    base_status: GenStatus,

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
    on_request_chg_base_data: RequestChgBaseDataCb,
    on_request_baseline_data: RequestBaselineDataCb,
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
        on_request_chg_base_data: RequestChgBaseDataCb,
        on_request_baseline_data: RequestBaselineDataCb,
        on_open_full_preview: OpenFullPreviewCb,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let params = SocPtParams::default();
        let shift_params = ShiftParams::default();
        let chg_params = ChgBaseParams::default();
        let base_params = BaselineParams::default();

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

        let chg_filter_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("例如 ANL01FL='Y'（留空不过滤）")
        });
        let chg_header_left_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("研究编号 / 页眉左上文本（可选）")
        });
        let chg_title_main_input = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("主标题");
            s.set_value(chg_params.title_main.clone(), window, cx);
            s
        });
        let chg_title_sub_input = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("副标题（可选）");
            s.set_value(chg_params.title_sub.clone(), window, cx);
            s
        });
        let chg_footnote_input = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("表底脚注（可选）");
            s.set_value(chg_params.footnote.clone(), window, cx);
            s
        });

        let base_filter_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("例如 FASFL='Y'（留空不过滤）")
        });
        let base_header_left_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("研究编号 / 页眉左上文本（可选）")
        });
        let base_title_main_input = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("主标题");
            s.set_value(base_params.title_main.clone(), window, cx);
            s
        });
        let base_title_sub_input = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("副标题（可选）");
            s.set_value(base_params.title_sub.clone(), window, cx);
            s
        });
        let base_footnote_input = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("表底脚注（可选）");
            s.set_value(base_params.footnote.clone(), window, cx);
            s
        });

        let picker_search = cx.new(|cx| InputState::new(window, cx).placeholder("搜索…"));

        let mut subs = Vec::new();
        for (input, kind, target_mod) in [
            (&header_left_input, 0u8, TflModule::SocPt),
            (&title_main_input, 1u8, TflModule::SocPt),
            (&title_sub_input, 2u8, TflModule::SocPt),
            (&footnote_input, 3u8, TflModule::SocPt),
            (&shift_header_left_input, 0u8, TflModule::Shift),
            (&shift_title_main_input, 1u8, TflModule::Shift),
            (&shift_title_sub_input, 2u8, TflModule::Shift),
            (&shift_footnote_input, 3u8, TflModule::Shift),
            (&chg_header_left_input, 0u8, TflModule::ChangeFromBaseline),
            (&chg_title_main_input, 1u8, TflModule::ChangeFromBaseline),
            (&chg_title_sub_input, 2u8, TflModule::ChangeFromBaseline),
            (&chg_footnote_input, 3u8, TflModule::ChangeFromBaseline),
            (&base_header_left_input, 0u8, TflModule::BaselineSummary),
            (&base_title_main_input, 1u8, TflModule::BaselineSummary),
            (&base_title_sub_input, 2u8, TflModule::BaselineSummary),
            (&base_footnote_input, 3u8, TflModule::BaselineSummary),
        ] {
            subs.push(cx.subscribe_in(input, window, move |this, state, ev, window, cx| {
                fn pick_field(
                    this: &mut TflBuilderView,
                    target_mod: TflModule,
                    kind: u8,
                ) -> &mut String {
                    match (target_mod, kind) {
                        (TflModule::SocPt, 0) => &mut this.params.header_left,
                        (TflModule::SocPt, 1) => &mut this.params.title_main,
                        (TflModule::SocPt, 2) => &mut this.params.title_sub,
                        (TflModule::SocPt, _) => &mut this.params.footnote,
                        (TflModule::Shift, 0) => &mut this.shift_params.header_left,
                        (TflModule::Shift, 1) => &mut this.shift_params.title_main,
                        (TflModule::Shift, 2) => &mut this.shift_params.title_sub,
                        (TflModule::Shift, _) => &mut this.shift_params.footnote,
                        (TflModule::ChangeFromBaseline, 0) => &mut this.chg_params.header_left,
                        (TflModule::ChangeFromBaseline, 1) => &mut this.chg_params.title_main,
                        (TflModule::ChangeFromBaseline, 2) => &mut this.chg_params.title_sub,
                        (TflModule::ChangeFromBaseline, _) => &mut this.chg_params.footnote,
                        (TflModule::BaselineSummary, 0) => &mut this.base_params.header_left,
                        (TflModule::BaselineSummary, 1) => &mut this.base_params.title_main,
                        (TflModule::BaselineSummary, 2) => &mut this.base_params.title_sub,
                        (TflModule::BaselineSummary, _) => &mut this.base_params.footnote,
                    }
                }
                match ev {
                    InputEvent::Change => {
                        let val = state.read(cx).value().to_string();
                        *pick_field(this, target_mod, kind) = val;
                        this.notice = None;
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } | InputEvent::Blur => {
                        let val = state.read(cx).value().to_string();
                        let field = pick_field(this, target_mod, kind);
                        let changed = std::mem::replace(field, val) != *field;
                        if (changed || matches!(ev, InputEvent::PressEnter { .. }))
                            && this.module == target_mod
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
        let (chg_lib, chg_ds) = match (initial_module, &initial_data) {
            (TflModule::ChangeFromBaseline, Some((l, d))) => {
                (l.to_ascii_uppercase(), d.to_ascii_uppercase())
            }
            _ if has_adlb => ("ADAM".into(), "ADLB".into()),
            _ => ("ADAM".into(), String::new()),
        };
        let (base_use_custom_source, base_lib, base_ds) = match (initial_module, &initial_data) {
            (TflModule::BaselineSummary, Some((l, d)))
                if !(l.eq_ignore_ascii_case("ADAM") && d.eq_ignore_ascii_case("ADSL")) =>
            {
                (true, l.to_ascii_uppercase(), d.to_ascii_uppercase())
            }
            _ => (false, "ADAM".into(), "ADSL".into()),
        };

        let mut view = Self {
            module: initial_module,
            pending_seq: None,
            pending_module: None,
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

            chg_lib,
            chg_ds,
            chg_usubjid: "USUBJID".into(),
            chg_param: "PARAM".into(),
            chg_param_order: "PARAMN".into(),
            chg_visit: "AVISIT".into(),
            chg_visit_order: "AVISITN".into(),
            chg_aval: "AVAL".into(),
            chg_base: "BASE".into(),
            chg_chg: "CHG".into(),
            chg_pchg: "PCHG".into(),
            chg_ablfl: "ABLFL".into(),
            chg_use_data_trt: false,
            chg_trt_num: "TRTAN".into(),
            chg_trt_label: "TRTA".into(),
            chg_filter_input,
            chg_params,
            chg_header_left_input,
            chg_title_main_input,
            chg_title_sub_input,
            chg_footnote_input,
            chg_last_fetch_req: None,
            chg_cached_data: None,
            chg_summary: None,
            chg_generated: None,
            chg_status: GenStatus::Idle,

            base_use_custom_source,
            base_lib,
            base_ds,
            base_usubjid: "USUBJID".into(),
            base_use_data_trt: false,
            base_trt_num: "TRTAN".into(),
            base_trt_label: "TRTA".into(),
            base_filter_input,
            base_params,
            base_header_left_input,
            base_title_main_input,
            base_title_sub_input,
            base_footnote_input,
            base_last_fetch_req: None,
            base_cached_data: None,
            base_summary: None,
            base_generated: None,
            base_status: GenStatus::Idle,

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
            on_request_chg_base_data,
            on_request_baseline_data,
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
        if !view.chg_lib.is_empty() && !view.chg_ds.is_empty() {
            let (cl, cd) = (view.chg_lib.clone(), view.chg_ds.clone());
            view.apply_auto_columns_if_cached(&cl, &cd);
            if cl != "ADAM" {
                view.ensure_lib_members(&cl, window, cx);
            }
            view.ensure_columns(&cl, &cd, cx);
        }
        if view.base_use_custom_source && !view.base_lib.is_empty() && !view.base_ds.is_empty() {
            let (bl, bd) = (view.base_lib.clone(), view.base_ds.clone());
            view.apply_auto_columns_if_cached(&bl, &bd);
            if bl != "ADAM" {
                view.ensure_lib_members(&bl, window, cx);
            }
            view.ensure_columns(&bl, &bd, cx);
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
            TflModule::ChangeFromBaseline => {
                self.chg_generated.as_ref().map(|g| Arc::new(g.bytes.clone()))
            }
            TflModule::BaselineSummary => {
                self.base_generated.as_ref().map(|g| Arc::new(g.bytes.clone()))
            }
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
            TflModule::ChangeFromBaseline => {
                self.chg_lib = l.clone();
                self.chg_ds = d.clone();
                self.chg_cached_data = None;
                self.chg_last_fetch_req = None;
            }
            TflModule::BaselineSummary => {
                let is_denom = self.denom_lib.eq_ignore_ascii_case(&l)
                    && self.denom_ds.eq_ignore_ascii_case(&d);
                if is_denom {
                    self.base_use_custom_source = false;
                } else {
                    self.base_use_custom_source = true;
                    self.base_lib = l.clone();
                    self.base_ds = d.clone();
                }
                self.base_cached_data = None;
                self.base_last_fetch_req = None;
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
            if self.chg_lib.eq_ignore_ascii_case("ADAM") && self.chg_ds.is_empty() && has_adlb {
                self.chg_ds = "ADLB".into();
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
        self.pending_module = None;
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
        self.chg_cached_data = None;
        self.chg_last_fetch_req = None;
        self.chg_summary = None;
        self.chg_generated = None;
        self.chg_status = GenStatus::Idle;
        self.base_cached_data = None;
        self.base_last_fetch_req = None;
        self.base_summary = None;
        self.base_generated = None;
        self.base_status = GenStatus::Idle;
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
        self.pending_module = None;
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
        self.pending_module = None;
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

    pub fn apply_chg_base_data(
        &mut self,
        seq: u64,
        result: Result<ChgBaseRawData, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pending_seq != Some(seq) {
            return;
        }
        self.pending_seq = None;
        self.pending_module = None;
        match result {
            Ok(raw) => {
                self.chg_cached_data = Some(Arc::new(raw));
                self.rebuild_chg_base_local(window, cx);
            }
            Err(err) => {
                self.chg_status = GenStatus::Error(err);
                cx.notify();
            }
        }
    }

    pub fn apply_baseline_data(
        &mut self,
        seq: u64,
        result: Result<BaselineRawData, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pending_seq != Some(seq) {
            return;
        }
        self.pending_seq = None;
        self.pending_module = None;
        match result {
            Ok(raw) => {
                self.base_cached_data = Some(Arc::new(raw));
                self.rebuild_baseline_local(window, cx);
            }
            Err(err) => {
                self.base_status = GenStatus::Error(err);
                cx.notify();
            }
        }
    }

    pub fn mark_fetch_failed(&mut self, seq: u64, err: String, cx: &mut Context<Self>) {
        if self.pending_seq != Some(seq) {
            return;
        }
        self.pending_seq = None;
        let target = self.pending_module.take().unwrap_or(self.module);
        match target {
            TflModule::SocPt => self.socpt_status = GenStatus::Error(err),
            TflModule::Shift => self.shift_status = GenStatus::Error(err),
            TflModule::ChangeFromBaseline => self.chg_status = GenStatus::Error(err),
            TflModule::BaselineSummary => self.base_status = GenStatus::Error(err),
        }
        cx.notify();
    }

    fn active_status(&self) -> &GenStatus {
        match self.module {
            TflModule::SocPt => &self.socpt_status,
            TflModule::Shift => &self.shift_status,
            TflModule::ChangeFromBaseline => &self.chg_status,
            TflModule::BaselineSummary => &self.base_status,
        }
    }

    fn active_generated(&self) -> Option<&GeneratedRtfTable> {
        match self.module {
            TflModule::SocPt => self.generated.as_ref(),
            TflModule::Shift => self.shift_generated.as_ref(),
            TflModule::ChangeFromBaseline => self.chg_generated.as_ref(),
            TflModule::BaselineSummary => self.base_generated.as_ref(),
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
            TflModule::ChangeFromBaseline => format!(
                "tfl://chgbase/{}.{}/{}",
                self.denom_lib, self.denom_ds, self.chg_ds
            ),
            TflModule::BaselineSummary => format!(
                "tfl://baseline/{}.{}/{}",
                self.denom_lib,
                self.denom_ds,
                if self.base_use_custom_source {
                    self.base_ds.as_str()
                } else {
                    self.denom_ds.as_str()
                }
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

        if self.chg_lib.eq_ignore_ascii_case(&key.0) && self.chg_ds.eq_ignore_ascii_case(&key.1) {
            if !has_col(&self.chg_usubjid) {
                self.chg_usubjid = auto_pick_column(cols, &["USUBJID", "SUBJID"]).unwrap_or_default();
            }
            if !has_col(&self.chg_param) {
                self.chg_param = auto_pick_column(cols, &["PARAM", "PARAMCD", "LBTEST", "VSTEST", "EGTEST"])
                    .unwrap_or_default();
            }
            if !has_col(&self.chg_param_order) {
                self.chg_param_order = auto_pick_column(cols, &["PARAMN", "LBTESTCD"]).unwrap_or_default();
            }
            if !has_col(&self.chg_visit) {
                self.chg_visit = auto_pick_column(cols, &["AVISIT", "VISIT"]).unwrap_or_default();
            }
            if !has_col(&self.chg_visit_order) {
                self.chg_visit_order = auto_pick_column(cols, &["AVISITN", "VISITNUM"]).unwrap_or_default();
            }
            if !has_col(&self.chg_aval) {
                self.chg_aval = auto_pick_column(cols, &["AVAL", "LBSTRESN", "VSSTRESN", "EGSTRESN"])
                    .unwrap_or_default();
            }
            if !has_col(&self.chg_base) {
                self.chg_base = auto_pick_column(cols, &["BASE", "BASELINE"]).unwrap_or_default();
            }
            if !has_col(&self.chg_chg) {
                self.chg_chg = auto_pick_column(cols, &["CHG", "CHANGE"]).unwrap_or_default();
            }
            if !has_col(&self.chg_pchg) {
                self.chg_pchg = auto_pick_column(cols, &["PCHG"]).unwrap_or_default();
            }
            if !has_col(&self.chg_ablfl) {
                self.chg_ablfl = auto_pick_column(cols, &["ABLFL"]).unwrap_or_default();
            }
            if !has_col(&self.chg_trt_num) {
                self.chg_trt_num = auto_pick_column(cols, &["TRTAN", "TRTPN", "TRT01AN", "ARMN"])
                    .unwrap_or_default();
            }
            if !has_col(&self.chg_trt_label) {
                self.chg_trt_label = auto_pick_column(cols, &["TRTA", "TRTP", "TRT01A", "ARM"])
                    .unwrap_or_default();
            }
        }

        if self.base_use_custom_source
            && self.base_lib.eq_ignore_ascii_case(&key.0)
            && self.base_ds.eq_ignore_ascii_case(&key.1)
        {
            if !has_col(&self.base_usubjid) {
                self.base_usubjid = auto_pick_column(cols, &["USUBJID", "SUBJID"]).unwrap_or_default();
            }
            if !has_col(&self.base_trt_num) {
                self.base_trt_num = auto_pick_column(cols, &["TRTAN", "TRT01AN", "TRTPN", "TRT01PN", "ARMN"])
                    .unwrap_or_default();
            }
            if !has_col(&self.base_trt_label) {
                self.base_trt_label = auto_pick_column(cols, &["TRTA", "TRT01A", "TRTP", "TRT01P", "ARM"])
                    .unwrap_or_default();
            }
        }

        let (active_base_lib, active_base_ds) = self.active_baseline_source_key();
        if self.base_params.vars.is_empty()
            && active_base_lib.eq_ignore_ascii_case(&key.0)
            && active_base_ds.eq_ignore_ascii_case(&key.1)
        {
            let detected = auto_detect_baseline_vars(cols);
            if !detected.is_empty() {
                self.base_params.vars = detected;
            }
        }
    }

    fn active_baseline_source_key(&self) -> (String, String) {
        if self.base_use_custom_source {
            (
                self.base_lib.to_ascii_uppercase(),
                self.base_ds.to_ascii_uppercase(),
            )
        } else {
            (
                self.denom_lib.to_ascii_uppercase(),
                self.denom_ds.to_ascii_uppercase(),
            )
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

    pub fn current_chg_base_fetch_request(&self, cx: &App) -> Result<ChgBaseFetchRequest, String> {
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
        let base_col = opt_col(&self.chg_base);
        let chg_col = opt_col(&self.chg_chg);
        if base_col.is_none() && chg_col.is_none() {
            return Err("请至少选择「基线值变量 (BASE)」或「变化值变量 (CHG)」之一".into());
        }
        let data_trt = if self.chg_use_data_trt {
            Some((
                req_non_empty(&self.chg_trt_num, "请选择分析表组别排序变量")?,
                req_non_empty(&self.chg_trt_label, "请选择分析表组别标签变量")?,
            ))
        } else {
            None
        };
        Ok(ChgBaseFetchRequest {
            denom_lib: req_non_empty(&self.denom_lib, "请选择分母逻辑库")?.to_ascii_uppercase(),
            denom_ds: req_non_empty(&self.denom_ds, "请选择分母数据集")?.to_ascii_uppercase(),
            denom_filter: opt_filter(&self.denom_filter_input),
            denom_usubjid: req_non_empty(&self.denom_usubjid, "请选择分母受试者变量")?,
            denom_trt_num: req_non_empty(&self.denom_trt_num, "请选择分母组别排序变量（如 TRT01AN）")?,
            denom_trt_label: req_non_empty(&self.denom_trt_label, "请选择分母组别标签变量（如 TRT01A）")?,
            data_lib: req_non_empty(&self.chg_lib, "请选择分析逻辑库")?.to_ascii_uppercase(),
            data_ds: req_non_empty(&self.chg_ds, "请选择分析数据集（如 ADLB）")?.to_ascii_uppercase(),
            data_filter: opt_filter(&self.chg_filter_input),
            data_usubjid: req_non_empty(&self.chg_usubjid, "请选择分析受试者变量")?,
            param_col: req_non_empty(&self.chg_param, "请选择参数变量（如 PARAM）")?,
            param_order_col: opt_col(&self.chg_param_order),
            visit_col: opt_col(&self.chg_visit),
            visit_order_col: opt_col(&self.chg_visit_order),
            aval_col: req_non_empty(&self.chg_aval, "请选择实测值变量（如 AVAL）")?,
            base_col,
            chg_col,
            pchg_col: opt_col(&self.chg_pchg),
            ablfl_col: opt_col(&self.chg_ablfl),
            data_trt,
        })
    }

    pub fn current_baseline_fetch_request(&self, cx: &App) -> Result<BaselineFetchRequest, String> {
        let req_non_empty = |v: &str, msg: &str| {
            let t = v.trim();
            if t.is_empty() { Err(msg.to_string()) } else { Ok(t.to_string()) }
        };
        let opt_filter = |input: &Entity<InputState>| {
            let s = input.read(cx).value().trim().to_string();
            (!s.is_empty()).then_some(s)
        };
        if self.base_params.vars.is_empty() {
            return Err("请至少添加一个需要汇总的基线变量".into());
        }
        let vars: Vec<String> = self
            .base_params
            .vars
            .iter()
            .map(|v| v.col_name.clone())
            .collect();
        let data_source = if self.base_use_custom_source {
            let data_trt = if self.base_use_data_trt {
                Some((
                    req_non_empty(&self.base_trt_num, "请选择基线表组别排序变量")?,
                    req_non_empty(&self.base_trt_label, "请选择基线表组别标签变量")?,
                ))
            } else {
                None
            };
            Some(BaselineCustomSource {
                data_lib: req_non_empty(&self.base_lib, "请选择基线逻辑库")?.to_ascii_uppercase(),
                data_ds: req_non_empty(&self.base_ds, "请选择基线数据集")?.to_ascii_uppercase(),
                data_filter: opt_filter(&self.base_filter_input),
                data_usubjid: req_non_empty(&self.base_usubjid, "请选择基线受试者变量")?,
                data_trt,
            })
        } else {
            None
        };
        Ok(BaselineFetchRequest {
            denom_lib: req_non_empty(&self.denom_lib, "请选择分母逻辑库")?.to_ascii_uppercase(),
            denom_ds: req_non_empty(&self.denom_ds, "请选择分母数据集")?.to_ascii_uppercase(),
            denom_filter: opt_filter(&self.denom_filter_input),
            denom_usubjid: req_non_empty(&self.denom_usubjid, "请选择分母受试者变量")?,
            denom_trt_num: req_non_empty(&self.denom_trt_num, "请选择分母组别排序变量（如 TRT01AN）")?,
            denom_trt_label: req_non_empty(&self.denom_trt_label, "请选择分母组别标签变量（如 TRT01A）")?,
            data_source,
            vars,
        })
    }

    fn baseline_cache_covers(&self, req: &BaselineFetchRequest) -> bool {
        let Some(ref cached) = self.base_cached_data else {
            return false;
        };
        let Some(ref last) = self.base_last_fetch_req else {
            return false;
        };
        if last.denom_lib != req.denom_lib
            || last.denom_ds != req.denom_ds
            || last.denom_filter != req.denom_filter
            || last.denom_usubjid != req.denom_usubjid
            || last.denom_trt_num != req.denom_trt_num
            || last.denom_trt_label != req.denom_trt_label
            || last.data_source != req.data_source
        {
            return false;
        }
        req.vars
            .iter()
            .all(|v| cached.var_names.iter().any(|cn| cn.eq_ignore_ascii_case(v)))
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
                self.pending_module = Some(TflModule::SocPt);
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
                self.pending_module = Some(TflModule::Shift);
                self.shift_last_fetch_req = Some(req.clone());
                self.shift_status = GenStatus::FetchingData;
                (self.on_request_shift_data)(seq, req, cx);
                cx.notify();
            }
            TflModule::ChangeFromBaseline => {
                let req = match self.current_chg_base_fetch_request(cx) {
                    Ok(r) => r,
                    Err(msg) => {
                        self.chg_status = GenStatus::Error(msg);
                        cx.notify();
                        return;
                    }
                };
                if !force_refetch
                    && self.chg_cached_data.is_some()
                    && self.chg_last_fetch_req.as_ref() == Some(&req)
                {
                    self.rebuild_chg_base_local(window, cx);
                    return;
                }
                let seq = next_tfl_seq();
                self.pending_seq = Some(seq);
                self.pending_module = Some(TflModule::ChangeFromBaseline);
                self.chg_last_fetch_req = Some(req.clone());
                self.chg_status = GenStatus::FetchingData;
                (self.on_request_chg_base_data)(seq, req, cx);
                cx.notify();
            }
            TflModule::BaselineSummary => {
                let req = match self.current_baseline_fetch_request(cx) {
                    Ok(r) => r,
                    Err(msg) => {
                        self.base_status = GenStatus::Error(msg);
                        cx.notify();
                        return;
                    }
                };
                if !force_refetch && self.baseline_cache_covers(&req) {
                    self.rebuild_baseline_local(window, cx);
                    return;
                }
                let seq = next_tfl_seq();
                self.pending_seq = Some(seq);
                self.pending_module = Some(TflModule::BaselineSummary);
                self.base_last_fetch_req = Some(req.clone());
                self.base_status = GenStatus::FetchingData;
                (self.on_request_baseline_data)(seq, req, cx);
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
            TflModule::ChangeFromBaseline => {
                if self.chg_cached_data.is_some()
                    && let Ok(req) = self.current_chg_base_fetch_request(cx)
                    && self.chg_last_fetch_req.as_ref() == Some(&req)
                {
                    self.rebuild_chg_base_local(window, cx);
                } else {
                    cx.notify();
                }
            }
            TflModule::BaselineSummary => {
                if let Ok(req) = self.current_baseline_fetch_request(cx)
                    && self.baseline_cache_covers(&req)
                {
                    self.rebuild_baseline_local(window, cx);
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

    fn rebuild_chg_base_local(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(raw) = self.chg_cached_data.clone() else {
            return;
        };
        let params = self.chg_params.clone();
        self.build_gen = self.build_gen.wrapping_add(1);
        let expected_gen = self.build_gen;
        self.chg_status = GenStatus::BuildingRtf;
        let executor = cx.background_executor().clone();
        let task = cx.spawn_in(window, async move |this, cx| {
            let res = executor.spawn(async move { build_chg_base_rtf(&raw, &params) }).await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.build_gen != expected_gen {
                    return;
                }
                match res {
                    Ok((summary, generated)) => {
                        let bytes = Arc::new(generated.bytes.clone());
                        this.chg_summary = Some(summary);
                        this.chg_generated = Some(generated);
                        this.chg_status = GenStatus::Ready;
                        if this.module == TflModule::ChangeFromBaseline {
                            this.update_preview_bytes(bytes, window, cx);
                        }
                    }
                    Err(err) => {
                        this.chg_status = GenStatus::Error(err);
                    }
                }
                cx.notify();
            });
        });
        self._build_task = Some(task);
        cx.notify();
    }

    fn rebuild_baseline_local(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(raw) = self.base_cached_data.clone() else {
            return;
        };
        let params = self.base_params.clone();
        self.build_gen = self.build_gen.wrapping_add(1);
        let expected_gen = self.build_gen;
        self.base_status = GenStatus::BuildingRtf;
        let executor = cx.background_executor().clone();
        let task = cx.spawn_in(window, async move |this, cx| {
            let res = executor.spawn(async move { build_baseline_rtf(&raw, &params) }).await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.build_gen != expected_gen {
                    return;
                }
                match res {
                    Ok((summary, generated)) => {
                        let bytes = Arc::new(generated.bytes.clone());
                        this.base_summary = Some(summary);
                        this.base_generated = Some(generated);
                        this.base_status = GenStatus::Ready;
                        if this.module == TflModule::BaselineSummary {
                            this.update_preview_bytes(bytes, window, cx);
                        }
                    }
                    Err(err) => {
                        this.base_status = GenStatus::Error(err);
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

    #[cfg(test)]
    pub fn set_chg_layout_for_test(
        &mut self,
        mode: ChgBaseLayoutMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.chg_params.layout_mode = mode;
        self.on_param_changed(window, cx);
    }

    #[cfg(test)]
    pub fn set_chg_lang_for_test(
        &mut self,
        lang: TableLang,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.apply_chg_lang_switch(lang, window, cx);
    }

    #[cfg(test)]
    pub fn toggle_baseline_var_type_for_test(
        &mut self,
        idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(v) = self.base_params.vars.get_mut(idx) {
            v.var_type = v.var_type.toggled();
            self.on_param_changed(window, cx);
        }
    }

    #[cfg(test)]
    pub fn set_baseline_lang_for_test(
        &mut self,
        lang: TableLang,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.apply_base_lang_switch(lang, window, cx);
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

    fn apply_chg_lang_switch(&mut self, lang: TableLang, window: &mut Window, cx: &mut Context<Self>) {
        self.chg_params.apply_lang_defaults(lang);
        let (tm, ts, fn_txt) = (
            self.chg_params.title_main.clone(),
            self.chg_params.title_sub.clone(),
            self.chg_params.footnote.clone(),
        );
        self.chg_title_main_input.update(cx, |s, cx| s.set_value(tm, window, cx));
        self.chg_title_sub_input.update(cx, |s, cx| s.set_value(ts, window, cx));
        self.chg_footnote_input.update(cx, |s, cx| s.set_value(fn_txt, window, cx));
        self.on_param_changed(window, cx);
    }

    fn apply_base_lang_switch(&mut self, lang: TableLang, window: &mut Window, cx: &mut Context<Self>) {
        self.base_params.apply_lang_defaults(lang);
        let (tm, ts, fn_txt) = (
            self.base_params.title_main.clone(),
            self.base_params.title_sub.clone(),
            self.base_params.footnote.clone(),
        );
        self.base_title_main_input.update(cx, |s, cx| s.set_value(tm, window, cx));
        self.base_title_sub_input.update(cx, |s, cx| s.set_value(ts, window, cx));
        self.base_footnote_input.update(cx, |s, cx| s.set_value(fn_txt, window, cx));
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
            TflModule::ChangeFromBaseline => format!(
                "tfl_chgbase_{}",
                if self.chg_ds.is_empty() { "lb" } else { self.chg_ds.as_str() }
            ),
            TflModule::BaselineSummary => format!(
                "tfl_baseline_{}",
                if self.base_use_custom_source && !self.base_ds.is_empty() {
                    self.base_ds.as_str()
                } else if self.denom_ds.is_empty() {
                    "adsl"
                } else {
                    self.denom_ds.as_str()
                }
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
            PickerKind::ChgUsubjid
            | PickerKind::ChgParam
            | PickerKind::ChgParamOrder
            | PickerKind::ChgVisit
            | PickerKind::ChgVisitOrder
            | PickerKind::ChgAval
            | PickerKind::ChgBase
            | PickerKind::ChgChg
            | PickerKind::ChgPchg
            | PickerKind::ChgAblfl
            | PickerKind::ChgTrtNum
            | PickerKind::ChgTrtLabel => (
                self.chg_lib.to_ascii_uppercase(),
                self.chg_ds.to_ascii_uppercase(),
            ),
            PickerKind::BaseUsubjid | PickerKind::BaseTrtNum | PickerKind::BaseTrtLabel => (
                self.base_lib.to_ascii_uppercase(),
                self.base_ds.to_ascii_uppercase(),
            ),
            PickerKind::BaseAddVar => self.active_baseline_source_key(),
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
            PickerKind::DenomLib
            | PickerKind::EventLib
            | PickerKind::ShiftLib
            | PickerKind::ChgLib
            | PickerKind::BaseLib => (filter_list(self.libraries.clone()), false),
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
            PickerKind::ChgDs => {
                let key = self.chg_lib.to_ascii_uppercase();
                let loading = self.loading_libs.contains(&key);
                let items = self.library_members.get(&key).cloned().unwrap_or_default();
                (filter_list(items), loading)
            }
            PickerKind::BaseDs => {
                let key = self.base_lib.to_ascii_uppercase();
                let loading = self.loading_libs.contains(&key);
                let items = self.library_members.get(&key).cloned().unwrap_or_default();
                (filter_list(items), loading)
            }
            PickerKind::BaseAddVar => {
                let key = self.picker_dataset_key(kind);
                let loading = self.loading_cols.contains(&key);
                let items = self
                    .dataset_columns
                    .get(&key)
                    .map(|cols| {
                        cols.iter()
                            .filter(|c| {
                                !self
                                    .base_params
                                    .vars
                                    .iter()
                                    .any(|sel| sel.col_name.eq_ignore_ascii_case(&c.name))
                            })
                            .map(|c| c.name.clone())
                            .collect()
                    })
                    .unwrap_or_default();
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
            PickerKind::ChgLib => &self.chg_lib,
            PickerKind::ChgDs => &self.chg_ds,
            PickerKind::ChgUsubjid => &self.chg_usubjid,
            PickerKind::ChgParam => &self.chg_param,
            PickerKind::ChgParamOrder => &self.chg_param_order,
            PickerKind::ChgVisit => &self.chg_visit,
            PickerKind::ChgVisitOrder => &self.chg_visit_order,
            PickerKind::ChgAval => &self.chg_aval,
            PickerKind::ChgBase => &self.chg_base,
            PickerKind::ChgChg => &self.chg_chg,
            PickerKind::ChgPchg => &self.chg_pchg,
            PickerKind::ChgAblfl => &self.chg_ablfl,
            PickerKind::ChgTrtNum => &self.chg_trt_num,
            PickerKind::ChgTrtLabel => &self.chg_trt_label,
            PickerKind::BaseLib => &self.base_lib,
            PickerKind::BaseDs => &self.base_ds,
            PickerKind::BaseUsubjid => &self.base_usubjid,
            PickerKind::BaseTrtNum => &self.base_trt_num,
            PickerKind::BaseTrtLabel => &self.base_trt_label,
            PickerKind::BaseAddVar => "",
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
            PickerKind::ChgDs => {
                let l = self.chg_lib.clone();
                self.ensure_lib_members(&l, window, cx);
            }
            PickerKind::BaseDs => {
                let l = self.base_lib.clone();
                self.ensure_lib_members(&l, window, cx);
            }
            PickerKind::DenomLib
            | PickerKind::EventLib
            | PickerKind::ShiftLib
            | PickerKind::ChgLib
            | PickerKind::BaseLib => {}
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
            PickerKind::ChgParamOrder => self.chg_param_order.clear(),
            PickerKind::ChgVisit => self.chg_visit.clear(),
            PickerKind::ChgVisitOrder => self.chg_visit_order.clear(),
            PickerKind::ChgBase => self.chg_base.clear(),
            PickerKind::ChgChg => self.chg_chg.clear(),
            PickerKind::ChgPchg => self.chg_pchg.clear(),
            PickerKind::ChgAblfl => self.chg_ablfl.clear(),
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
        let mut trigger_repack = false;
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
            PickerKind::ChgLib => {
                let next = value.to_ascii_uppercase();
                if self.chg_lib != next {
                    self.chg_lib = next.clone();
                    self.chg_ds.clear();
                    self.chg_usubjid.clear();
                    self.chg_param.clear();
                    self.chg_param_order.clear();
                    self.chg_visit.clear();
                    self.chg_visit_order.clear();
                    self.chg_aval.clear();
                    self.chg_base.clear();
                    self.chg_chg.clear();
                    self.chg_pchg.clear();
                    self.chg_ablfl.clear();
                    self.ensure_lib_members(&next, window, cx);
                }
            }
            PickerKind::ChgDs => {
                let next = value.to_ascii_uppercase();
                self.chg_ds = next.clone();
                let l = self.chg_lib.clone();
                self.apply_auto_columns_if_cached(&l, &next);
                self.request_columns_now(&l, &next, cx);
            }
            PickerKind::ChgUsubjid => self.chg_usubjid = value,
            PickerKind::ChgParam => self.chg_param = value,
            PickerKind::ChgParamOrder => self.chg_param_order = value,
            PickerKind::ChgVisit => self.chg_visit = value,
            PickerKind::ChgVisitOrder => self.chg_visit_order = value,
            PickerKind::ChgAval => self.chg_aval = value,
            PickerKind::ChgBase => self.chg_base = value,
            PickerKind::ChgChg => self.chg_chg = value,
            PickerKind::ChgPchg => self.chg_pchg = value,
            PickerKind::ChgAblfl => self.chg_ablfl = value,
            PickerKind::ChgTrtNum => self.chg_trt_num = value,
            PickerKind::ChgTrtLabel => self.chg_trt_label = value,
            PickerKind::BaseLib => {
                let next = value.to_ascii_uppercase();
                if self.base_lib != next {
                    self.base_lib = next.clone();
                    self.base_ds.clear();
                    self.base_usubjid.clear();
                    self.base_params.vars.clear();
                    self.base_cached_data = None;
                    self.ensure_lib_members(&next, window, cx);
                }
            }
            PickerKind::BaseDs => {
                let next = value.to_ascii_uppercase();
                self.base_ds = next.clone();
                self.base_params.vars.clear();
                self.base_cached_data = None;
                let l = self.base_lib.clone();
                self.apply_auto_columns_if_cached(&l, &next);
                self.request_columns_now(&l, &next, cx);
            }
            PickerKind::BaseUsubjid => self.base_usubjid = value,
            PickerKind::BaseTrtNum => self.base_trt_num = value,
            PickerKind::BaseTrtLabel => self.base_trt_label = value,
            PickerKind::BaseAddVar => {
                if !self
                    .base_params
                    .vars
                    .iter()
                    .any(|v| v.col_name.eq_ignore_ascii_case(&value))
                {
                    let key = self.active_baseline_source_key();
                    let var_type = self
                        .dataset_columns
                        .get(&key)
                        .and_then(|cols| cols.iter().find(|c| c.name.eq_ignore_ascii_case(&value)))
                        .map(infer_var_type)
                        .unwrap_or(BaselineVarType::Continuous);
                    self.base_params.vars.push(BaselineVarConfig {
                        col_name: value.clone(),
                        label: value,
                        var_type,
                    });
                    trigger_repack = true;
                }
            }
        }
        self.picker = None;
        self.picker_highlight = None;
        self.notice = None;
        if trigger_repack {
            self.on_param_changed(window, cx);
        } else {
            cx.notify();
        }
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

    fn render_chg_base_sections(&self, entity: &Entity<Self>, cx: &Context<Self>) -> Vec<AnyElement> {
        let theme = cx.theme();
        let colors = &theme.colors;

        let lang_items = TableLang::ALL
            .into_iter()
            .map(|l| {
                let app = entity.clone();
                SegmentedItem {
                    id: match l { TableLang::Chinese => "tfl-chg-lang-zh", TableLang::English => "tfl-chg-lang-en" },
                    label: l.label().into(),
                    icon: None,
                    width: 64.0,
                    on_click: Box::new(move |_, w, cx| app.update(cx, |this, cx| this.apply_chg_lang_switch(l, w, cx))),
                }
            })
            .collect();
        let layout_items = ChgBaseLayoutMode::ALL
            .into_iter()
            .map(|m| {
                let app = entity.clone();
                SegmentedItem {
                    id: match m { ChgBaseLayoutMode::SideBySide => "tfl-chg-layout-sbs", ChgBaseLayoutMode::Stacked => "tfl-chg-layout-stack" },
                    label: m.label().into(),
                    icon: None,
                    width: 80.0,
                    on_click: Box::new(move |_, w, cx| {
                        app.update(cx, |this, cx| { this.chg_params.layout_mode = m; this.on_param_changed(w, cx); });
                    }),
                }
            })
            .collect();
        let stat_items = ContinuousStatLayout::ALL
            .into_iter()
            .map(|sl| {
                let app = entity.clone();
                SegmentedItem {
                    id: match sl {
                        ContinuousStatLayout::Compact4 => "tfl-chg-stat-4",
                        ContinuousStatLayout::Standard5 => "tfl-chg-stat-5",
                        ContinuousStatLayout::Minimal3 => "tfl-chg-stat-3",
                    },
                    label: sl.label().into(),
                    icon: None,
                    width: 72.0,
                    on_click: Box::new(move |_, w, cx| {
                        app.update(cx, |this, cx| { this.chg_params.stat_layout = sl; this.on_param_changed(w, cx); });
                    }),
                }
            })
            .collect();
        let paper_items = PaperSize::ALL
            .into_iter()
            .map(|ps| {
                let app = entity.clone();
                SegmentedItem {
                    id: match ps { PaperSize::A4Landscape => "tfl-chg-paper-a4", PaperSize::LetterLandscape => "tfl-chg-paper-letter" },
                    label: ps.label().into(),
                    icon: None,
                    width: 82.0,
                    on_click: Box::new(move |_, w, cx| {
                        app.update(cx, |this, cx| { this.chg_params.paper = ps; this.on_param_changed(w, cx); });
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
                        MarginPreset::Compact => "tfl-chg-margin-compact",
                        MarginPreset::Standard => "tfl-chg-margin-std",
                        MarginPreset::Wide => "tfl-chg-margin-wide",
                    },
                    label: mp.label().into(),
                    icon: None,
                    width: 56.0,
                    on_click: Box::new(move |_, w, cx| {
                        app.update(cx, |this, cx| { this.chg_params.margins = mp; this.on_param_changed(w, cx); });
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
                        FontPair::TimesSimSun => "tfl-chg-font-times",
                        FontPair::ArialYaHei => "tfl-chg-font-arial",
                        FontPair::CourierSimSun => "tfl-chg-font-courier",
                    },
                    label: fp.label().into(),
                    icon: None,
                    width: 86.0,
                    on_click: Box::new(move |_, w, cx| {
                        app.update(cx, |this, cx| { this.chg_params.font_pair = fp; this.on_param_changed(w, cx); });
                    }),
                }
            })
            .collect();

        vec![
            Self::section_card("2. 分析数据（如 ADAM.ADLB / ADVS / ADEG）", cx)
                .child(
                    h_flex()
                        .gap(px(8.))
                        .child(self.render_picker(PickerKind::ChgLib, "逻辑库", "选择库", ICON_LIBRARY, entity, cx))
                        .child(self.render_picker(PickerKind::ChgDs, "数据集", "选择表", ICON_TABLE, entity, cx)),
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
                                        .child(Self::preset_chip("tfl-cf-anl", "ANL01FL='Y'", "ANL01FL='Y'", self.chg_filter_input.clone(), cx))
                                        .child(Self::preset_chip("tfl-cf-saf", "SAFFL='Y'", "SAFFL='Y'", self.chg_filter_input.clone(), cx))
                                        .child(Self::preset_chip("tfl-cf-post", "ABLFL ne 'Y'", "ABLFL ne 'Y'", self.chg_filter_input.clone(), cx))
                                        .child(Self::preset_chip("tfl-cf-clr", "清空", "", self.chg_filter_input.clone(), cx)),
                                ),
                        )
                        .child(Input::new(&self.chg_filter_input).xsmall()),
                )
                .child(
                    h_flex()
                        .gap(px(6.))
                        .child(self.render_picker(PickerKind::ChgUsubjid, "受试者 ID", "USUBJID", ICON_COLUMNS, entity, cx))
                        .child(self.render_picker(PickerKind::ChgParam, "参数变量", "PARAM", ICON_COLUMNS, entity, cx))
                        .child(self.render_picker(PickerKind::ChgParamOrder, "参数排序(选)", "PARAMN", ICON_COLUMNS, entity, cx)),
                )
                .child(
                    h_flex()
                        .gap(px(8.))
                        .child(self.render_picker(PickerKind::ChgVisit, "访视变量(选)", "AVISIT", ICON_COLUMNS, entity, cx))
                        .child(self.render_picker(PickerKind::ChgVisitOrder, "访视排序(选)", "AVISITN", ICON_COLUMNS, entity, cx)),
                )
                .child(
                    h_flex()
                        .gap(px(8.))
                        .child(self.render_picker(PickerKind::ChgAval, "实测值", "AVAL", ICON_COLUMNS, entity, cx))
                        .child(self.render_picker(PickerKind::ChgBase, "基线值(选)", "BASE", ICON_COLUMNS, entity, cx)),
                )
                .child(
                    h_flex()
                        .gap(px(6.))
                        .child(self.render_picker(PickerKind::ChgChg, "变化值(选)", "CHG", ICON_COLUMNS, entity, cx))
                        .child(self.render_picker(PickerKind::ChgPchg, "%变化(选)", "PCHG", ICON_COLUMNS, entity, cx))
                        .child(self.render_picker(PickerKind::ChgAblfl, "基线标识(选)", "ABLFL", ICON_COLUMNS, entity, cx)),
                )
                .child(Self::toggle_chip(
                    "tfl-chg-use-trt",
                    "使用分析表自身治疗组变量",
                    self.chg_use_data_trt,
                    entity,
                    |this, _, cx| {
                        this.chg_use_data_trt = !this.chg_use_data_trt;
                        this.chg_cached_data = None;
                        cx.notify();
                    },
                    cx,
                ))
                .when(self.chg_use_data_trt, |el| {
                    el.child(
                        h_flex()
                            .gap(px(8.))
                            .child(self.render_picker(PickerKind::ChgTrtNum, "分析组排序", "TRTAN", ICON_COLUMNS, entity, cx))
                            .child(self.render_picker(PickerKind::ChgTrtLabel, "分析组标签", "TRTA", ICON_COLUMNS, entity, cx)),
                    )
                })
                .into_any_element(),
            Self::section_card("3. 变化统计与版式参数", cx)
                .child(h_flex().justify_between().items_center().child(div().text_size(px(11.)).text_color(colors.muted_foreground).child("表语言")).child(segmented_control("tfl-chg-lang-seg", lang_items, self.chg_params.lang.index(), theme)))
                .child(h_flex().justify_between().items_center().child(div().text_size(px(11.)).text_color(colors.muted_foreground).child("表格版式")).child(segmented_control("tfl-chg-layout-seg", layout_items, self.chg_params.layout_mode.index(), theme)))
                .child(h_flex().justify_between().items_center().child(div().text_size(px(11.)).text_color(colors.muted_foreground).child("统计行")).child(segmented_control("tfl-chg-stat-seg", stat_items, self.chg_params.stat_layout.index(), theme)))
                .child(
                    h_flex()
                        .gap(px(5.)).flex_wrap().items_center()
                        .child(div().text_size(px(11.)).text_color(colors.muted_foreground).child("小数:"))
                        .children([0usize, 1, 2].into_iter().map(|d| {
                            let active = self.chg_params.num_decimals == d;
                            let app = entity.clone();
                            div()
                                .id(("tfl-chg-dec", d))
                                .px(px(6.)).py(px(2.)).rounded(px(4.)).border_1()
                                .border_color(if active { colors.info } else { colors.border })
                                .bg(if active { colors.info.opacity(0.14) } else { colors.background })
                                .text_size(px(11.))
                                .text_color(if active { colors.info } else { colors.muted_foreground })
                                .cursor_pointer()
                                .on_click(move |_, w, cx| app.update(cx, |this, cx| { this.chg_params.num_decimals = d; this.on_param_changed(w, cx); }))
                                .child(d.to_string())
                        }))
                        .child(Self::toggle_chip("tfl-chg-std-prec", "标准进位", self.chg_params.std_precision, entity, |this, w, cx| { this.chg_params.std_precision = !this.chg_params.std_precision; this.on_param_changed(w, cx); }, cx))
                        .child(Self::toggle_chip("tfl-chg-show-base", "含基线访视", self.chg_params.show_baseline_visit, entity, |this, w, cx| { this.chg_params.show_baseline_visit = !this.chg_params.show_baseline_visit; this.on_param_changed(w, cx); }, cx))
                        .child(Self::toggle_chip("tfl-chg-pchg", "含%变化", self.chg_params.show_pchg, entity, |this, w, cx| { this.chg_params.show_pchg = !this.chg_params.show_pchg; this.on_param_changed(w, cx); }, cx))
                        .child(Self::toggle_chip("tfl-chg-total", "合计列", self.chg_params.include_total, entity, |this, w, cx| { this.chg_params.include_total = !this.chg_params.include_total; this.on_param_changed(w, cx); }, cx))
                        .child(Self::toggle_chip("tfl-chg-dedup", "访视去重(末次)", self.chg_params.dedup_subject_visit, entity, |this, w, cx| { this.chg_params.dedup_subject_visit = !this.chg_params.dedup_subject_visit; this.on_param_changed(w, cx); }, cx)),
                )
                .into_any_element(),
            Self::section_card("4. 横向版面与标题脚注", cx)
                .child(h_flex().justify_between().items_center().child(div().text_size(px(11.)).text_color(colors.muted_foreground).child("纸张")).child(segmented_control("tfl-chg-paper-seg", paper_items, self.chg_params.paper.index(), theme)))
                .child(h_flex().justify_between().items_center().child(div().text_size(px(11.)).text_color(colors.muted_foreground).child("边距")).child(segmented_control("tfl-chg-margin-seg", margin_items, self.chg_params.margins.index(), theme)))
                .child(h_flex().justify_between().items_center().child(div().text_size(px(11.)).text_color(colors.muted_foreground).child("字体")).child(segmented_control("tfl-chg-font-seg", font_items, self.chg_params.font_pair.index(), theme)))
                .child(
                    h_flex()
                        .gap(px(5.)).flex_wrap().items_center()
                        .child(div().text_size(px(11.)).text_color(colors.muted_foreground).child("字号:"))
                        .children([(75usize, "7.5pt"), (80, "8pt"), (85, "8.5pt")].into_iter().map(|(hp, lbl)| {
                            let pt = hp as f64 / 10.0;
                            let active = (self.chg_params.body_font_pt - pt).abs() < 0.05;
                            let app = entity.clone();
                            div()
                                .id(("tfl-chg-fs", hp))
                                .px(px(6.)).py(px(2.)).rounded(px(4.)).border_1()
                                .border_color(if active { colors.info } else { colors.border })
                                .bg(if active { colors.info.opacity(0.14) } else { colors.background })
                                .text_size(px(11.))
                                .text_color(if active { colors.info } else { colors.muted_foreground })
                                .cursor_pointer()
                                .on_click(move |_, w, cx| app.update(cx, |this, cx| { this.chg_params.body_font_pt = pt; this.on_param_changed(w, cx); }))
                                .child(lbl)
                        }))
                        .child(div().text_size(px(11.)).text_color(colors.muted_foreground).child("首列:"))
                        .children([18usize, 22, 26, 30].into_iter().map(|pct| {
                            let active = self.chg_params.col0_pct == pct as i32;
                            let app = entity.clone();
                            div()
                                .id(("tfl-chg-col0", pct))
                                .px(px(5.)).py(px(2.)).rounded(px(4.)).border_1()
                                .border_color(if active { colors.info } else { colors.border })
                                .bg(if active { colors.info.opacity(0.14) } else { colors.background })
                                .text_size(px(11.))
                                .text_color(if active { colors.info } else { colors.muted_foreground })
                                .cursor_pointer()
                                .on_click(move |_, w, cx| app.update(cx, |this, cx| { this.chg_params.col0_pct = pct as i32; this.on_param_changed(w, cx); }))
                                .child(format!("{pct}%"))
                        })),
                )
                .child(
                    h_flex().gap(px(6.))
                        .child(Self::toggle_chip("tfl-chg-orphan", "防参数孤行", self.chg_params.prevent_orphan_group, entity, |this, w, cx| { this.chg_params.prevent_orphan_group = !this.chg_params.prevent_orphan_group; this.on_param_changed(w, cx); }, cx))
                        .child(Self::toggle_chip("tfl-chg-cont", "跨页续写 (续)", self.chg_params.repeat_continued_group, entity, |this, w, cx| { this.chg_params.repeat_continued_group = !this.chg_params.repeat_continued_group; this.on_param_changed(w, cx); }, cx)),
                )
                .child(
                    v_flex().gap(px(4.))
                        .child(Input::new(&self.chg_header_left_input).xsmall())
                        .child(Input::new(&self.chg_title_main_input).xsmall())
                        .child(Input::new(&self.chg_title_sub_input).xsmall())
                        .child(Input::new(&self.chg_footnote_input).xsmall()),
                )
                .into_any_element(),
        ]
    }

    fn render_baseline_sections(&self, entity: &Entity<Self>, cx: &Context<Self>) -> Vec<AnyElement> {
        let theme = cx.theme();
        let colors = &theme.colors;

        let lang_items = TableLang::ALL
            .into_iter()
            .map(|l| {
                let app = entity.clone();
                SegmentedItem {
                    id: match l { TableLang::Chinese => "tfl-base-lang-zh", TableLang::English => "tfl-base-lang-en" },
                    label: l.label().into(),
                    icon: None,
                    width: 64.0,
                    on_click: Box::new(move |_, w, cx| app.update(cx, |this, cx| this.apply_base_lang_switch(l, w, cx))),
                }
            })
            .collect();
        let stat_items = ContinuousStatLayout::ALL
            .into_iter()
            .map(|sl| {
                let app = entity.clone();
                SegmentedItem {
                    id: match sl {
                        ContinuousStatLayout::Compact4 => "tfl-base-stat-4",
                        ContinuousStatLayout::Standard5 => "tfl-base-stat-5",
                        ContinuousStatLayout::Minimal3 => "tfl-base-stat-3",
                    },
                    label: sl.label().into(),
                    icon: None,
                    width: 72.0,
                    on_click: Box::new(move |_, w, cx| {
                        app.update(cx, |this, cx| { this.base_params.stat_layout = sl; this.on_param_changed(w, cx); });
                    }),
                }
            })
            .collect();
        let cat_denom_items = BaselineCatDenomMode::ALL
            .into_iter()
            .map(|dm| {
                let app = entity.clone();
                SegmentedItem {
                    id: match dm {
                        BaselineCatDenomMode::ArmTotalN => "tfl-base-denom-arm",
                        BaselineCatDenomMode::NonMissingN => "tfl-base-denom-valid",
                    },
                    label: dm.label().into(),
                    icon: None,
                    width: 78.0,
                    on_click: Box::new(move |_, w, cx| {
                        app.update(cx, |this, cx| { this.base_params.cat_denom_mode = dm; this.on_param_changed(w, cx); });
                    }),
                }
            })
            .collect();
        let cat_sort_items = BaselineCatSort::ALL
            .into_iter()
            .map(|cs| {
                let app = entity.clone();
                SegmentedItem {
                    id: match cs {
                        BaselineCatSort::Alphabetical => "tfl-base-sort-alpha",
                        BaselineCatSort::TotalDesc => "tfl-base-sort-desc",
                    },
                    label: cs.label().into(),
                    icon: None,
                    width: 92.0,
                    on_click: Box::new(move |_, w, cx| {
                        app.update(cx, |this, cx| { this.base_params.cat_sort = cs; this.on_param_changed(w, cx); });
                    }),
                }
            })
            .collect();
        let zero_items = ZeroDisplay::ALL
            .into_iter()
            .map(|zd| {
                let app = entity.clone();
                SegmentedItem {
                    id: match zd { ZeroDisplay::ZeroOnly => "tfl-base-zero-0", ZeroDisplay::ZeroWithPct => "tfl-base-zero-pct" },
                    label: zd.label().into(),
                    icon: None,
                    width: 72.0,
                    on_click: Box::new(move |_, w, cx| {
                        app.update(cx, |this, cx| { this.base_params.zero_display = zd; this.on_param_changed(w, cx); });
                    }),
                }
            })
            .collect();
        let paper_items = PaperSize::ALL
            .into_iter()
            .map(|ps| {
                let app = entity.clone();
                SegmentedItem {
                    id: match ps { PaperSize::A4Landscape => "tfl-base-paper-a4", PaperSize::LetterLandscape => "tfl-base-paper-letter" },
                    label: ps.label().into(),
                    icon: None,
                    width: 82.0,
                    on_click: Box::new(move |_, w, cx| {
                        app.update(cx, |this, cx| { this.base_params.paper = ps; this.on_param_changed(w, cx); });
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
                        MarginPreset::Compact => "tfl-base-margin-compact",
                        MarginPreset::Standard => "tfl-base-margin-std",
                        MarginPreset::Wide => "tfl-base-margin-wide",
                    },
                    label: mp.label().into(),
                    icon: None,
                    width: 56.0,
                    on_click: Box::new(move |_, w, cx| {
                        app.update(cx, |this, cx| { this.base_params.margins = mp; this.on_param_changed(w, cx); });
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
                        FontPair::TimesSimSun => "tfl-base-font-times",
                        FontPair::ArialYaHei => "tfl-base-font-arial",
                        FontPair::CourierSimSun => "tfl-base-font-courier",
                    },
                    label: fp.label().into(),
                    icon: None,
                    width: 86.0,
                    on_click: Box::new(move |_, w, cx| {
                        app.update(cx, |this, cx| { this.base_params.font_pair = fp; this.on_param_changed(w, cx); });
                    }),
                }
            })
            .collect();

        let auto_app = entity.clone();
        let clear_app = entity.clone();
        let var_count = self.base_params.vars.len();
        let var_rows: Vec<AnyElement> = self
            .base_params
            .vars
            .iter()
            .enumerate()
            .map(|(idx, v)| {
                let is_cont = v.var_type == BaselineVarType::Continuous;
                let tog_app = entity.clone();
                let up_app = entity.clone();
                let dn_app = entity.clone();
                let del_app = entity.clone();
                let col_text = if v.label.is_empty() || v.label.eq_ignore_ascii_case(&v.col_name) {
                    v.col_name.clone()
                } else {
                    format!("{} · {}", v.col_name, v.label)
                };
                h_flex()
                    .id(("tfl-base-var-row", idx))
                    .w_full()
                    .h(px(26.))
                    .px(px(6.))
                    .gap(px(5.))
                    .items_center()
                    .rounded(px(4.))
                    .border_1()
                    .border_color(colors.border)
                    .bg(colors.sidebar)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(11.))
                            .text_color(colors.foreground)
                            .child(col_text),
                    )
                    .child(
                        div()
                            .id(("tfl-base-var-type", idx))
                            .flex_none()
                            .px(px(5.))
                            .py(px(1.))
                            .rounded(px(3.))
                            .border_1()
                            .border_color(if is_cont { colors.info } else { colors.warning_foreground })
                            .bg(if is_cont {
                                colors.info.opacity(0.14)
                            } else {
                                colors.warning_foreground.opacity(0.14)
                            })
                            .text_size(px(10.))
                            .text_color(if is_cont { colors.info } else { colors.warning_foreground })
                            .cursor_pointer()
                            .on_click(move |_, w, cx| {
                                tog_app.update(cx, |this, cx| {
                                    if let Some(item) = this.base_params.vars.get_mut(idx) {
                                        item.var_type = item.var_type.toggled();
                                        this.on_param_changed(w, cx);
                                    }
                                });
                            })
                            .child(v.var_type.label()),
                    )
                    .child(
                        div()
                            .id(("tfl-base-var-up", idx))
                            .flex_none()
                            .px(px(3.))
                            .text_size(px(11.))
                            .text_color(if idx > 0 { colors.muted_foreground } else { colors.border })
                            .when(idx > 0, |el| {
                                el.cursor_pointer().on_click(move |_, w, cx| {
                                    up_app.update(cx, |this, cx| {
                                        if idx > 0 && idx < this.base_params.vars.len() {
                                            this.base_params.vars.swap(idx - 1, idx);
                                            this.on_param_changed(w, cx);
                                        }
                                    });
                                })
                            })
                            .child("↑"),
                    )
                    .child(
                        div()
                            .id(("tfl-base-var-dn", idx))
                            .flex_none()
                            .px(px(3.))
                            .text_size(px(11.))
                            .text_color(if idx + 1 < var_count { colors.muted_foreground } else { colors.border })
                            .when(idx + 1 < var_count, |el| {
                                el.cursor_pointer().on_click(move |_, w, cx| {
                                    dn_app.update(cx, |this, cx| {
                                        if idx + 1 < this.base_params.vars.len() {
                                            this.base_params.vars.swap(idx, idx + 1);
                                            this.on_param_changed(w, cx);
                                        }
                                    });
                                })
                            })
                            .child("↓"),
                    )
                    .child(
                        div()
                            .id(("tfl-base-var-del", idx))
                            .flex_none()
                            .px(px(3.))
                            .text_size(px(11.5))
                            .text_color(colors.muted_foreground)
                            .cursor_pointer()
                            .hover(|s| s.text_color(colors.danger))
                            .on_click(move |_, w, cx| {
                                del_app.update(cx, |this, cx| {
                                    if idx < this.base_params.vars.len() {
                                        this.base_params.vars.remove(idx);
                                        this.on_param_changed(w, cx);
                                    }
                                });
                            })
                            .child("×"),
                    )
                    .into_any_element()
            })
            .collect();

        vec![
            Self::section_card("2. 数据源与汇总变量清单", cx)
                .child(Self::toggle_chip(
                    "tfl-base-custom-src",
                    "使用其他基线数据集（默认复用分母表）",
                    self.base_use_custom_source,
                    entity,
                    |this, window, cx| {
                        this.base_use_custom_source = !this.base_use_custom_source;
                        this.base_cached_data = None;
                        this.base_last_fetch_req = None;
                        let (l, d) = this.active_baseline_source_key();
                        this.ensure_lib_members(&l, window, cx);
                        this.ensure_columns(&l, &d, cx);
                        cx.notify();
                    },
                    cx,
                ))
                .when(self.base_use_custom_source, |el| {
                    el.child(
                        h_flex()
                            .gap(px(8.))
                            .child(self.render_picker(PickerKind::BaseLib, "逻辑库", "选择库", ICON_LIBRARY, entity, cx))
                            .child(self.render_picker(PickerKind::BaseDs, "数据集", "选择表", ICON_TABLE, entity, cx)),
                    )
                    .child(
                        v_flex()
                            .gap(px(3.))
                            .child(
                                h_flex()
                                    .justify_between()
                                    .items_center()
                                    .child(div().text_size(px(11.)).text_color(colors.muted_foreground).child("筛选条件"))
                                    .child(Self::preset_chip("tfl-bf-clr", "清空", "", self.base_filter_input.clone(), cx)),
                            )
                            .child(Input::new(&self.base_filter_input).xsmall()),
                    )
                    .child(self.render_picker(PickerKind::BaseUsubjid, "受试者 ID", "USUBJID", ICON_COLUMNS, entity, cx))
                    .child(Self::toggle_chip(
                        "tfl-base-use-trt",
                        "使用基线表自身治疗组变量",
                        self.base_use_data_trt,
                        entity,
                        |this, _, cx| {
                            this.base_use_data_trt = !this.base_use_data_trt;
                            this.base_cached_data = None;
                            cx.notify();
                        },
                        cx,
                    ))
                    .when(self.base_use_data_trt, |el2| {
                        el2.child(
                            h_flex()
                                .gap(px(8.))
                                .child(self.render_picker(PickerKind::BaseTrtNum, "组别排序", "TRTAN", ICON_COLUMNS, entity, cx))
                                .child(self.render_picker(PickerKind::BaseTrtLabel, "组别标签", "TRTA", ICON_COLUMNS, entity, cx)),
                        )
                    })
                })
                .child(
                    h_flex()
                        .gap(px(6.))
                        .items_end()
                        .child(self.render_picker(PickerKind::BaseAddVar, "添加变量", "搜索并添加变量…", ICON_COLUMNS, entity, cx))
                        .child(
                            Button::new("tfl-base-auto-vars")
                                .outline()
                                .xsmall()
                                .label("智能推荐")
                                .on_click(move |_, w, cx| {
                                    auto_app.update(cx, |this, cx| {
                                        let key = this.active_baseline_source_key();
                                        if let Some(cols) = this.dataset_columns.get(&key) {
                                            let det = auto_detect_baseline_vars(cols);
                                            if !det.is_empty() {
                                                this.base_params.vars = det;
                                                this.on_param_changed(w, cx);
                                                return;
                                            }
                                        }
                                        this.notice = Some("请先加载数据源列信息后再智能推荐".into());
                                        this.request_columns_now(&key.0, &key.1, cx);
                                        cx.notify();
                                    });
                                }),
                        )
                        .child(
                            Button::new("tfl-base-clear-vars")
                                .ghost()
                                .xsmall()
                                .label("清空")
                                .on_click(move |_, _, cx| {
                                    clear_app.update(cx, |this, cx| {
                                        this.base_params.vars.clear();
                                        this.notice = None;
                                        cx.notify();
                                    });
                                }),
                        ),
                )
                .child(if var_rows.is_empty() {
                    div()
                        .p(px(8.))
                        .rounded(px(4.))
                        .border_1()
                        .border_color(colors.border)
                        .text_size(px(11.))
                        .text_color(colors.muted_foreground)
                        .child("暂未添加变量，点击上方下拉选择或点「智能推荐」自动填充 AGE / SEX / RACE / BMI 等常用基线变量。")
                        .into_any_element()
                } else {
                    v_flex().w_full().gap(px(4.)).children(var_rows).into_any_element()
                })
                .into_any_element(),
            Self::section_card("3. 连续与分类统计参数", cx)
                .child(h_flex().justify_between().items_center().child(div().text_size(px(11.)).text_color(colors.muted_foreground).child("表语言")).child(segmented_control("tfl-base-lang-seg", lang_items, self.base_params.lang.index(), theme)))
                .child(h_flex().justify_between().items_center().child(div().text_size(px(11.)).text_color(colors.muted_foreground).child("连续统计")).child(segmented_control("tfl-base-stat-seg", stat_items, self.base_params.stat_layout.index(), theme)))
                .child(
                    h_flex()
                        .gap(px(5.)).flex_wrap().items_center()
                        .child(div().text_size(px(11.)).text_color(colors.muted_foreground).child("连续小数:"))
                        .children([0usize, 1, 2].into_iter().map(|d| {
                            let active = self.base_params.num_decimals == d;
                            let app = entity.clone();
                            div()
                                .id(("tfl-base-ndec", d))
                                .px(px(6.)).py(px(2.)).rounded(px(4.)).border_1()
                                .border_color(if active { colors.info } else { colors.border })
                                .bg(if active { colors.info.opacity(0.14) } else { colors.background })
                                .text_size(px(11.))
                                .text_color(if active { colors.info } else { colors.muted_foreground })
                                .cursor_pointer()
                                .on_click(move |_, w, cx| app.update(cx, |this, cx| { this.base_params.num_decimals = d; this.on_param_changed(w, cx); }))
                                .child(d.to_string())
                        }))
                        .child(Self::toggle_chip("tfl-base-std-prec", "标准进位", self.base_params.std_precision, entity, |this, w, cx| { this.base_params.std_precision = !this.base_params.std_precision; this.on_param_changed(w, cx); }, cx)),
                )
                .child(h_flex().justify_between().items_center().child(div().text_size(px(11.)).text_color(colors.muted_foreground).child("分类分母")).child(segmented_control("tfl-base-denom-seg", cat_denom_items, self.base_params.cat_denom_mode.index(), theme)))
                .child(h_flex().justify_between().items_center().child(div().text_size(px(11.)).text_color(colors.muted_foreground).child("分类排序")).child(segmented_control("tfl-base-sort-seg", cat_sort_items, self.base_params.cat_sort.index(), theme)))
                .child(h_flex().justify_between().items_center().child(div().text_size(px(11.)).text_color(colors.muted_foreground).child("零值显示")).child(segmented_control("tfl-base-zero-seg", zero_items, self.base_params.zero_display.index(), theme)))
                .child(
                    h_flex()
                        .gap(px(5.)).flex_wrap().items_center()
                        .child(div().text_size(px(11.)).text_color(colors.muted_foreground).child("分类小数:"))
                        .children([0usize, 1, 2].into_iter().map(|d| {
                            let active = self.base_params.pct_decimals == d;
                            let app = entity.clone();
                            div()
                                .id(("tfl-base-pdec", d))
                                .px(px(6.)).py(px(2.)).rounded(px(4.)).border_1()
                                .border_color(if active { colors.info } else { colors.border })
                                .bg(if active { colors.info.opacity(0.14) } else { colors.background })
                                .text_size(px(11.))
                                .text_color(if active { colors.info } else { colors.muted_foreground })
                                .cursor_pointer()
                                .on_click(move |_, w, cx| app.update(cx, |this, cx| { this.base_params.pct_decimals = d; this.on_param_changed(w, cx); }))
                                .child(d.to_string())
                        }))
                        .child(Self::toggle_chip("tfl-base-pct-sign", "% 符号", self.base_params.include_pct_sign, entity, |this, w, cx| { this.base_params.include_pct_sign = !this.base_params.include_pct_sign; this.on_param_changed(w, cx); }, cx))
                        .child(Self::toggle_chip("tfl-base-total", "合计列", self.base_params.include_total, entity, |this, w, cx| { this.base_params.include_total = !this.base_params.include_total; this.on_param_changed(w, cx); }, cx))
                        .child(Self::toggle_chip("tfl-base-missing", "含缺失", self.base_params.include_missing, entity, |this, w, cx| { this.base_params.include_missing = !this.base_params.include_missing; this.on_param_changed(w, cx); }, cx))
                        .child(Self::toggle_chip("tfl-base-cat-n", "分类 n 行", self.base_params.show_cat_n_row, entity, |this, w, cx| { this.base_params.show_cat_n_row = !this.base_params.show_cat_n_row; this.on_param_changed(w, cx); }, cx)),
                )
                .into_any_element(),
            Self::section_card("4. 横向版面与标题脚注", cx)
                .child(h_flex().justify_between().items_center().child(div().text_size(px(11.)).text_color(colors.muted_foreground).child("纸张")).child(segmented_control("tfl-base-paper-seg", paper_items, self.base_params.paper.index(), theme)))
                .child(h_flex().justify_between().items_center().child(div().text_size(px(11.)).text_color(colors.muted_foreground).child("边距")).child(segmented_control("tfl-base-margin-seg", margin_items, self.base_params.margins.index(), theme)))
                .child(h_flex().justify_between().items_center().child(div().text_size(px(11.)).text_color(colors.muted_foreground).child("字体")).child(segmented_control("tfl-base-font-seg", font_items, self.base_params.font_pair.index(), theme)))
                .child(
                    h_flex()
                        .gap(px(5.)).flex_wrap().items_center()
                        .child(div().text_size(px(11.)).text_color(colors.muted_foreground).child("字号:"))
                        .children([(80usize, "8pt"), (85, "8.5pt"), (90, "9pt")].into_iter().map(|(hp, lbl)| {
                            let pt = hp as f64 / 10.0;
                            let active = (self.base_params.body_font_pt - pt).abs() < 0.05;
                            let app = entity.clone();
                            div()
                                .id(("tfl-base-fs", hp))
                                .px(px(6.)).py(px(2.)).rounded(px(4.)).border_1()
                                .border_color(if active { colors.info } else { colors.border })
                                .bg(if active { colors.info.opacity(0.14) } else { colors.background })
                                .text_size(px(11.))
                                .text_color(if active { colors.info } else { colors.muted_foreground })
                                .cursor_pointer()
                                .on_click(move |_, w, cx| app.update(cx, |this, cx| { this.base_params.body_font_pt = pt; this.on_param_changed(w, cx); }))
                                .child(lbl)
                        }))
                        .child(div().text_size(px(11.)).text_color(colors.muted_foreground).child("首列:"))
                        .children([30usize, 36, 42, 46].into_iter().map(|pct| {
                            let active = self.base_params.col0_pct == pct as i32;
                            let app = entity.clone();
                            div()
                                .id(("tfl-base-col0", pct))
                                .px(px(5.)).py(px(2.)).rounded(px(4.)).border_1()
                                .border_color(if active { colors.info } else { colors.border })
                                .bg(if active { colors.info.opacity(0.14) } else { colors.background })
                                .text_size(px(11.))
                                .text_color(if active { colors.info } else { colors.muted_foreground })
                                .cursor_pointer()
                                .on_click(move |_, w, cx| app.update(cx, |this, cx| { this.base_params.col0_pct = pct as i32; this.on_param_changed(w, cx); }))
                                .child(format!("{pct}%"))
                        })),
                )
                .child(
                    h_flex().gap(px(6.))
                        .child(Self::toggle_chip("tfl-base-orphan", "防变量孤行", self.base_params.prevent_orphan_group, entity, |this, w, cx| { this.base_params.prevent_orphan_group = !this.base_params.prevent_orphan_group; this.on_param_changed(w, cx); }, cx))
                        .child(Self::toggle_chip("tfl-base-cont", "跨页续写 (续)", self.base_params.repeat_continued_group, entity, |this, w, cx| { this.base_params.repeat_continued_group = !this.base_params.repeat_continued_group; this.on_param_changed(w, cx); }, cx)),
                )
                .child(
                    v_flex().gap(px(4.))
                        .child(Input::new(&self.base_header_left_input).xsmall())
                        .child(Input::new(&self.base_title_main_input).xsmall())
                        .child(Input::new(&self.base_title_sub_input).xsmall())
                        .child(Input::new(&self.base_footnote_input).xsmall()),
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
                        TflModule::ChangeFromBaseline => "tfl-mod-chgbase",
                        TflModule::BaselineSummary => "tfl-mod-baseline",
                    },
                    label: m.label().into(),
                    icon: None,
                    width: match m {
                        TflModule::SocPt => 86.0,
                        TflModule::Shift => 74.0,
                        TflModule::ChangeFromBaseline => 96.0,
                        TflModule::BaselineSummary => 96.0,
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
            TflModule::ChangeFromBaseline => self.render_chg_base_sections(entity, cx),
            TflModule::BaselineSummary => self.render_baseline_sections(entity, cx),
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
                v_flex()
                    .flex_none()
                    .px(px(10.))
                    .py(px(8.))
                    .gap(px(6.))
                    .border_b_1()
                    .border_color(colors.border)
                    .child(
                        h_flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(colors.foreground)
                                    .child("快速出表"),
                            )
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(colors.muted_foreground)
                                    .child("ODS TAGSETS.RTF · 横向"),
                            ),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .justify_center()
                            .child(segmented_control("tfl-mod-seg", mod_items, self.module.index(), theme)),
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
            TflModule::ChangeFromBaseline => {
                if let (Some(generated), Some(sum)) = (&self.chg_generated, &self.chg_summary) {
                    let ok = generated.actual_pages == generated.planned_pages;
                    let mut txt = format!(
                        "计划 {} 页 / 实际 {} 页 · {} · {} 参数 · {} 行 · N={}",
                        generated.planned_pages,
                        generated.actual_pages,
                        if ok { "0 超页" } else { "存在超页" },
                        sum.params.len(),
                        generated.rows_per_page.iter().sum::<usize>(),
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
                    div().text_size(px(11.5)).text_color(colors.muted_foreground).child("选择分析表（如 ADAM.ADLB / ADVS）及 AVAL / BASE / CHG 后点击「生成 RTF 表」").into_any_element()
                }
            }
            TflModule::BaselineSummary => {
                if let (Some(generated), Some(sum)) = (&self.base_generated, &self.base_summary) {
                    let ok = generated.actual_pages == generated.planned_pages;
                    let mut txt = format!(
                        "计划 {} 页 / 实际 {} 页 · {} · {} 变量 · {} 行 · N={}",
                        generated.planned_pages,
                        generated.actual_pages,
                        if ok { "0 超页" } else { "存在超页" },
                        sum.variables.len(),
                        generated.rows_per_page.iter().sum::<usize>(),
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
                    div().text_size(px(11.5)).text_color(colors.muted_foreground).child("选择要汇总的连续或分类基线变量（默认复用 ADAM.ADSL）后点击「生成 RTF 表」").into_any_element()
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
                    TflModule::ChangeFromBaseline => (
                        "Change from Baseline 较基线变化汇总表（ODS TAGSETS.RTF 横向三线表）",
                        "默认分母为 ADAM.ADSL（TRT01AN / TRT01A）；请在左侧选择分析表（如 ADAM.ADLB / ADVS）及 AVAL / BASE / CHG 后生成。",
                    ),
                    TflModule::BaselineSummary => (
                        "Baseline Summary 人口学与基线特征汇总表（ODS TAGSETS.RTF 横向三线表）",
                        "默认直接复用 ADAM.ADSL（一次读取）；在左侧添加或智能推荐 AGE / SEX / RACE / BMI 等变量后生成。",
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
