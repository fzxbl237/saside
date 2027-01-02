//! SAS IDE 主界面：工作台主题、标题栏、活动栏、资源管理器、编辑器、日志/结果面板与状态栏。

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui_kit::component::button::{Button, ButtonVariants as _, ButtonRounded};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{
    self, Editor, EditorState, Escape, GutterStyle, Input, InputEvent, InputState, Position,
};
use gpui_kit::component::menu::{
    ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem,
};
use gpui_kit::component::scroll::{Scrollbar, ScrollbarMode};
use gpui_kit::component::table::{Column, ColumnSort, DataTable, TableDelegate, TableState};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Selectable as _, Sizable as _, Theme,
    ThemeMode, TitleBar, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::base::{InteractiveElementExt as _, SelectableText};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::projects::{
    DetectedKind, DetectedProject, Project, ProjectSettings, ProjectSort, display_path_for_save,
    ensure_projects_file, ensure_settings_file, git_branch, load_projects,
    load_settings, normalize_path, now_unix, path_key, projects_file, resolve_path, save_projects,
    save_auto_check_updates, save_color_theme, save_settings, scan_projects, search, settings_file,
};
use crate::diff::{CompareRequest, DiffView};
use crate::macro_nav::SourceEncoding;
use crate::sas::eg_config::{self, EgIomProfile};
use crate::sas::engine::{
    ConnectionConfig, DatasetInfo, DatasetPayload, EngineEvent, EngineHandle, LibraryInfo,
    OutputFileInfo, RtfPageCheck,
};
use crate::sas::log::{Diagnostics, LogContext, LogKind, LogLine, LogStreamParser, LogSummary, direct_echo, export_log_bytes};
#[cfg(test)]
use crate::sas::log::parse_log;
use crate::syntax::sas_highlighter_factory;

gpui_kit::actions!(
    saside,
    [
        RunSelection,
        NewFile,
        OpenFile,
        SaveFile,
        CancelRun,
        EditorFind,
        EditorReplace,
        WorkspaceFind,
        WorkspaceReplace,
        GoToLine,
        GoToMacroDefinition,
        NavigateBack,
        SelectColorTheme,
        CommentLines,
        UncommentLines,
        TransformToLowercase,
        TransformToUppercase,
        AddSelectionToSnippet,
        OpenSnippetManager,
        ExplorerRevealInOS,
        ExplorerCut,
        ExplorerCopy,
        ExplorerPaste,
        ExplorerCopyPath,
        ExplorerCopyRelativePath,
        ExplorerRename,
        ExplorerDelete,
        DatasetCopy,
        DatasetCopyWithHeaders,
        DatasetCopyRow,
        DatasetCopyCol,
        DatasetExtendLeft,
        DatasetExtendRight,
        DatasetColumnStats,
        ViewLineageAtCursor
    ]
);


mod batch;
mod bottom_panel;
mod dataset_view;
mod explorer_tree;
mod find;
mod lineage_view;
mod modals;
mod output;
mod theme;
mod workbench;

use batch::*;
use dataset_view::*;
use explorer_tree::*;
use find::*;
use modals::*;
use output::*;
use theme::*;
use theme::hsla;

#[derive(Clone, Copy, PartialEq, Eq)]
enum BottomTab {
    Log,
    Listing,
    Datasets,
}

#[derive(Clone, PartialEq)]
enum EngineStatus {
    Connecting,
    Ready,
    Running,
    Failed(String),
}

struct StopRequest {
    // 收到所有终止回执后丢弃任务，避免旧超时通知影响下一次运行。
    _timeout: Task<()>,
    timed_out: bool,
    result: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RunIssue {
    Error,
    Warning,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ActivityView {
    Explorer,
    Tables,
    Run,
    Search,
    Projects,
}

impl ActivityView {
    fn title(self) -> &'static str {
        match self {
            Self::Explorer => "工作区与库",
            Self::Tables => "自动出表",
            Self::Run => "批量运行",
            Self::Search => "全局搜索",
            Self::Projects => "项目",
        }
    }

    fn short_label(self) -> &'static str {
        match self {
            Self::Explorer => "工作区",
            Self::Tables => "出表",
            Self::Run => "批跑",
            Self::Search => "搜索",
            Self::Projects => "项目",
        }
    }

    fn icon(self) -> &'static [u8] {
        match self {
            Self::Explorer => ICON_FILES,
            Self::Tables => ICON_TFL,
            Self::Run => ICON_DEBUG,
            Self::Search => ICON_SEARCH,
            Self::Projects => ICON_PROJECT,
        }
    }
}

enum LibMembers {
    Loading,
    Ready(Vec<DatasetInfo>),
    Error(String),
}

impl LibMembers {
    fn request(engine: &EngineHandle, lib: &str) -> Self {
        match engine.load_library(lib) {
            Ok(()) => Self::Loading,
            Err(e) => Self::Error(e),
        }
    }
}

enum LibraryRow {
    Library { name: String, expanded: bool },
    Dataset { info: DatasetInfo },
    Hint { text: String },
}

const ACTIVITY_BAR_WIDTH: f32 = 60.;
const SIDEBAR_DEFAULT_WIDTH: f32 = 240.;
const SIDEBAR_MIN_WIDTH: f32 = 160.;
const SIDEBAR_MAX_WIDTH: f32 = 560.;
const LIBRARIES_DEFAULT_HEIGHT: f32 = 226.;
const SIDEBAR_SECTION_MIN_HEIGHT: f32 = 72.;
const PANEL_DEFAULT_HEIGHT: f32 = 210.;
const PANEL_MIN_HEIGHT: f32 = 96.;
const PANEL_DEFAULT_WIDTH: f32 = 360.;
const PANEL_MIN_WIDTH: f32 = 280.;
const PANEL_MAX_WIDTH: f32 = 720.;
const EDITOR_MIN_WIDTH: f32 = 300.;
const EDITOR_MIN_HEIGHT: f32 = 120.;

#[derive(Clone, Copy, PartialEq, Eq)]
enum DockTarget {
    Bottom,
    Left,
    Right,
}

impl DockTarget {
    fn label(self) -> &'static str {
        match self {
            Self::Bottom => "停靠到底部",
            Self::Left => "停靠到左侧",
            Self::Right => "停靠到右侧",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ResizeDrag {
    Sidebar,
    LibrariesHeight,
    PanelHeight,
    PanelWidthLeft,
    PanelWidthRight,
    FindWidth,
}

impl Render for ResizeDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

#[derive(Clone)]
struct PanelDrag {
    label: String,
}

impl Render for PanelDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .h(px(28.))
            .px(px(10.))
            .gap_1p5()
            .items_center()
            .rounded(px(6.))
            .bg(hsla(SURFACE))
            .border_1()
            .border_color(hsla(ACCENT))
            .text_size(px(12.))
            .text_color(hsla(FG_BRIGHT))
            .opacity(0.95)
            .child(grip_dots(hsla(MUTED)))
            .child(self.label.clone())
    }
}

#[derive(Clone)]
struct TabDrag {
    group_id: u64,
    tab_index: usize,
    title: String,
    is_dataset: bool,
}

impl Render for TabDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .h(px(28.))
            .px(px(10.))
            .gap_1p5()
            .items_center()
            .rounded(px(6.))
            .bg(hsla(SURFACE))
            .border_1()
            .border_color(hsla(ACCENT))
            .text_size(px(12.))
            .text_color(hsla(FG_BRIGHT))
            .opacity(0.95)
            .child(if self.is_dataset {
                dataset_icon(14.)
            } else {
                file_icon(14.)
            })
            .child(self.title.clone())
    }
}

#[derive(Clone, Copy)]
struct SplitDrag {
    node_id: u64,
}

impl Render for SplitDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SplitDir {
    /// 左右并排
    Horizontal,
    /// 上下堆叠
    Vertical,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum DropSide {
    Left,
    Right,
    Up,
    Down,
}

impl DropSide {
    fn label(self) -> &'static str {
        match self {
            DropSide::Left => "在左侧拆分",
            DropSide::Right => "在右侧拆分",
            DropSide::Up => "在上方拆分",
            DropSide::Down => "在下方拆分",
        }
    }
}

#[derive(Debug)]
enum OpenPathLoadError {
    Directory,
    UnsupportedByEditor(String),
    Io(String),
}

enum ProjectOpenLoad {
    Missing,
    Ready {
        display: String,
        workspace_dir: PathBuf,
        rows: Vec<FileRow>,
        collapsed: bool,
        first: Option<PathBuf>,
    },
}

enum ProjectNewWindowLoad {
    Missing,
    Opened,
    Failed(String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TabDropTarget {    TabBar { group_id: u64, index: usize },
    Split { group_id: u64, side: DropSide },
    Center { group_id: u64 },
}

impl TabDropTarget {
    // 标签栏单独处理；编辑区中央和四边共用同一套落点与预览。
    fn in_group(group_id: u64, bounds: Bounds<Pixels>, position: Point<Pixels>) -> Option<Self> {
        let top = bounds.top() + px(35.);
        let height = bounds.bottom() - top;
        if bounds.size.width <= px(1.) || height <= px(1.) || position.y < top {
            return None;
        }
        let rx = f32::from(position.x - bounds.left()) / f32::from(bounds.size.width);
        let ry = f32::from(position.y - top) / f32::from(height);
        let edge = 0.26;
        let side = if rx < edge {
            DropSide::Left
        } else if rx > 1. - edge {
            DropSide::Right
        } else if ry < edge {
            DropSide::Up
        } else if ry > 1. - edge {
            DropSide::Down
        } else {
            return Some(Self::Center { group_id });
        };
        Some(Self::Split { group_id, side })
    }
}

#[derive(Clone)]
enum LayoutNode {
    Group(u64),
    Split {
        node_id: u64,
        dir: SplitDir,
        ratio: f32,
        first: Box<LayoutNode>,
        second: Box<LayoutNode>,
    },
}

struct EditorGroup {
    id: u64,
    tabs: Vec<Tab>,
    active_tab: usize,
}

fn layout_remove_group(node: LayoutNode, group_id: u64) -> Option<LayoutNode> {
    match node {
        LayoutNode::Group(id) => {
            if id == group_id {
                None
            } else {
                Some(LayoutNode::Group(id))
            }
        }
        LayoutNode::Split {
            node_id,
            dir,
            ratio,
            first,
            second,
        } => {
            let first = layout_remove_group(*first, group_id);
            let second = layout_remove_group(*second, group_id);
            match (first, second) {
                (None, None) => None,
                (Some(f), None) => Some(f),
                (None, Some(s)) => Some(s),
                (Some(f), Some(s)) => Some(LayoutNode::Split {
                    node_id,
                    dir,
                    ratio,
                    first: Box::new(f),
                    second: Box::new(s),
                }),
            }
        }
    }
}

fn layout_replace_group(node: &mut LayoutNode, group_id: u64, replacement: LayoutNode) -> bool {
    match node {
        LayoutNode::Group(id) => {
            if *id == group_id {
                *node = replacement;
                true
            } else {
                false
            }
        }
        LayoutNode::Split { first, second, .. } => {
            if layout_replace_group(first.as_mut(), group_id, replacement.clone()) {
                true
            } else {
                layout_replace_group(second.as_mut(), group_id, replacement)
            }
        }
    }
}

fn layout_set_ratio(node: &mut LayoutNode, node_id: u64, ratio: f32) -> bool {
    match node {
        LayoutNode::Group(_) => false,
        LayoutNode::Split {
            node_id: nid,
            ratio: r,
            first,
            second,
            ..
        } => {
            if *nid == node_id {
                if (*r - ratio).abs() > 0.0005 {
                    *r = ratio;
                    true
                } else {
                    false
                }
            } else {
                layout_set_ratio(first.as_mut(), node_id, ratio)
                    || layout_set_ratio(second.as_mut(), node_id, ratio)
            }
        }
    }
}

fn layout_split_dir(node: &LayoutNode, node_id: u64) -> Option<SplitDir> {
    match node {
        LayoutNode::Group(_) => None,
        LayoutNode::Split {
            node_id: nid,
            dir,
            first,
            second,
            ..
        } => {
            if *nid == node_id {
                Some(*dir)
            } else {
                layout_split_dir(first, node_id).or_else(|| layout_split_dir(second, node_id))
            }
        }
    }
}

fn layout_first_leaf(node: &LayoutNode) -> u64 {
    match node {
        LayoutNode::Group(id) => *id,
        LayoutNode::Split { first, .. } => layout_first_leaf(first),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SashAxis {
    /// Vertical line: drags resize columns (sidebar / side-docked panel).
    Vertical,
    /// Horizontal line: drags resize rows (bottom panel).
    Horizontal,
}

fn grip_dots(color: Hsla) -> impl IntoElement {
    let column = || {
        v_flex()
            .gap(px(3.))
            .child(div().size(px(2.)).rounded_full().bg(color))
            .child(div().size(px(2.)).rounded_full().bg(color))
            .child(div().size(px(2.)).rounded_full().bg(color))
    };
    h_flex().gap(px(3.)).child(column()).child(column())
}

#[allow(clippy::too_many_arguments)]
fn resize_sash(
    id: &'static str,
    group: &'static str,
    axis: SashAxis,
    line_at_start: bool,
    active: bool,
    drag: ResizeDrag,
    entity: &Entity<IdeApp>,
) -> Stateful<Div> {
    let app = entity.clone();
    let line_color = if active {
        hsla(ACCENT)
    } else {
        black().opacity(0.)
    };
    let root = div()
        .id(id)
        .group(group)
        .flex()
        .on_drag(drag, |drag, _, _, cx| cx.new(|_| *drag))
        .on_double_click(move |_, _, cx| {
            app.update(cx, |this, cx| {
                this.reset_resize(drag);
                cx.notify();
            });
        });
    let root = match axis {
        SashAxis::Vertical => root
            .w(px(6.))
            .h_full()
            .flex_row()
            .cursor_col_resize()
            .when(line_at_start, |s| s.justify_start())
            .when(!line_at_start, |s| s.justify_end()),
        SashAxis::Horizontal => root
            .h(px(6.))
            .w_full()
            .flex_col()
            .cursor_row_resize()
            .when(line_at_start, |s| s.justify_start())
            .when(!line_at_start, |s| s.justify_end()),
    };
    root.child(
        div()
            .when(axis == SashAxis::Vertical, |s| s.w(px(2.)).h_full())
            .when(axis == SashAxis::Horizontal, |s| s.h(px(2.)).w_full())
            .bg(line_color)
            .group_hover(group, |s| s.bg(hsla(ACCENT))),
    )
}

fn drop_zone(target: DockTarget, active: DockTarget) -> AnyElement {
    let is_active = target == active;
    v_flex()
        .flex_1()
        .h_full()
        .m(px(8.))
        .rounded(px(8.))
        .items_center()
        .justify_center()
        .bg(hsla(ACCENT).opacity(if is_active { 0.34 } else { 0.12 }))
        .border_1()
        .border_color(hsla(ACCENT).opacity(if is_active { 0.95 } else { 0.45 }))
        .text_size(px(14.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(hsla(FG_BRIGHT).opacity(if is_active { 1.0 } else { 0.72 }))
        .child(target.label())
        .into_any_element()
}

fn group_drop_preview(side: Option<DropSide>, external: bool) -> AnyElement {
    let label = match side {
        Some(s) => s.label(),
        None if external => "在此打开文件",
        None => "移动到此编辑器组",
    };
    let base = v_flex()
        .absolute()
        .items_center()
        .justify_center()
        .bg(hsla(ACCENT).opacity(0.28))
        .border_2()
        .border_color(hsla(ACCENT).opacity(0.95))
        .text_size(px(14.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(hsla(FG_BRIGHT));
    let base = match side {
        Some(DropSide::Left) => base.top(px(0.)).left(px(0.)).w(relative(0.5)).h_full(),
        Some(DropSide::Right) => base.top(px(0.)).right(px(0.)).w(relative(0.5)).h_full(),
        Some(DropSide::Up) => base.top(px(0.)).left(px(0.)).w_full().h(relative(0.5)),
        Some(DropSide::Down) => {
            base.bottom(px(0.)).left(px(0.)).w_full().h(relative(0.5))
        }
        None => base
            .top(relative(0.25))
            .left(relative(0.25))
            .w(relative(0.5))
            .h(relative(0.5)),
    };
    base.child(label).into_any_element()
}

enum DatasetStatus {
    Loading,
    Ready { loaded: usize, truncated: bool },
    Error(String),
}

enum TabContent {
    Editor(Entity<EditorState>),
    Dataset {
        info: DatasetInfo,
        status: DatasetStatus,
        table: Entity<TableState<DatasetTable>>,
        filter_input: Entity<InputState>,
        applied_filter: Option<String>,
        filter_error: Option<String>,
        filter_loading: bool,
        filter_request_seq: u64,
        _filter_sub: Subscription,
    },
    Diff(Entity<DiffView>),
    RtfPreview(Entity<crate::rtf::RtfPreviewView>),
    TflBuilder(Entity<crate::tfl::TflBuilderView>),
    BatchOverview,
    Lineage,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct FileDiskStamp {
    encoding: SourceEncoding,
    len: u64,
    modified: Option<std::time::SystemTime>,
    content_crc32: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ExternalFileChange {
    stamp: FileDiskStamp,
    syncing: bool,
}

#[derive(Default)]
struct SavingTab {
    path_key: Option<String>,
    repeat: bool,
}

struct BracketMatchMarks {
    fill: input::RangeDecorationCollection,
    frame: input::RangeDecorationCollection,
    last_source: Option<input::Rope>,
    last_selection: Option<Range<usize>>,
    last_is_sas: bool,
    matched: Option<(Range<usize>, Range<usize>)>,
}

fn rope_chunks_eq(a: &input::Rope, b: &input::Rope) -> bool {
    a.len() == b.len()
        && a.chunks()
            .zip(b.chunks())
            .all(|(x, y)| std::ptr::eq(x, y) || x == y)
}

fn is_bracket_char(ch: char) -> bool {
    matches!(ch, '(' | ')' | '[' | ']' | '{' | '}')
}

fn rope_has_candidate_bracket(text: &input::Rope, selection: &Range<usize>) -> bool {
    use gpui_kit::base::input::RopeExt as _;
    let len = text.len();
    let start = selection.start.min(selection.end);
    let end = selection.start.max(selection.end);
    if end > len || end - start > 1 {
        return false;
    }
    if end - start == 1 {
        return start < len
            && text.is_char_boundary(start)
            && text.char_at(start).is_some_and(is_bracket_char);
    }
    let right = start < len
        && text.is_char_boundary(start)
        && text.char_at(start).is_some_and(is_bracket_char);
    let left = start > 0
        && text.is_char_boundary(start - 1)
        && text.char_at(start - 1).is_some_and(is_bracket_char);
    right || left
}

fn paint_bracket_marks(marks: &BracketMatchMarks, cx: &mut App) {
    let fill_alpha = match ACTIVE_PALETTE.get().mode() {
        ThemeMode::Light => 0.20,
        ThemeMode::Dark => 0.28,
    };
    if let Some((open, close)) = &marks.matched {
        let fill = hsla(BRACKET_MATCH_FILL).opacity(fill_alpha);
        let outline = hsla(BRACKET_MATCH_OUTLINE);
        marks.fill.set(
            vec![
                input::RangeDecoration::new(open.clone())
                    .with_style(input::RangeDecorationStyle::Fill)
                    .with_color(fill),
                input::RangeDecoration::new(close.clone())
                    .with_style(input::RangeDecorationStyle::Fill)
                    .with_color(fill),
            ],
            cx,
        );
        marks.frame.set(
            vec![
                input::RangeDecoration::new(open.clone())
                    .with_style(input::RangeDecorationStyle::Frame)
                    .with_color(outline),
                input::RangeDecoration::new(close.clone())
                    .with_style(input::RangeDecorationStyle::Frame)
                    .with_color(outline),
            ],
            cx,
        );
    } else {
        marks.fill.clear(cx);
        marks.frame.clear(cx);
    }
}

struct Tab {
    nav_id: u64,
    nav_path: Arc<std::sync::RwLock<Option<PathBuf>>>,
    remote_source: Option<String>,
    detached_remote: bool,
    path: Option<PathBuf>,
    title: String,
    dirty: bool,
    edit_revision: u64,
    disk_stamp: Option<FileDiskStamp>,
    external_change: Option<ExternalFileChange>,
    ignored_external_stamp: Option<FileDiskStamp>,
    content: TabContent,
    cursor_line: u32,
    cursor_col: u32,
    bracket_marks: Option<BracketMatchMarks>,
    _sub: Option<Subscription>,
    _cursor_sub: Option<Subscription>,
}

impl Tab {
    fn editor(&self) -> Option<&Entity<EditorState>> {
        match &self.content {
            TabContent::Editor(editor) => Some(editor),
            TabContent::Dataset { .. }
            | TabContent::Diff(_)
            | TabContent::RtfPreview(_)
            | TabContent::TflBuilder(_)
            | TabContent::BatchOverview
            | TabContent::Lineage => None,
        }
    }

    fn is_editor(&self) -> bool {
        matches!(self.content, TabContent::Editor(_))
    }

    fn is_sas(&self) -> bool {
        self.is_editor() && self.path.as_deref().is_none_or(is_sas_path)
    }

    fn is_dataset(&self) -> bool {
        matches!(self.content, TabContent::Dataset { .. })
    }

    fn is_diff(&self) -> bool {
        matches!(self.content, TabContent::Diff(_))
    }

    fn is_rtf_preview(&self) -> bool {
        matches!(self.content, TabContent::RtfPreview(_))
    }

    fn is_tfl_builder(&self) -> bool {
        matches!(self.content, TabContent::TflBuilder(_))
    }

    fn is_batch_overview(&self) -> bool {
        matches!(self.content, TabContent::BatchOverview)
    }

    fn is_lineage(&self) -> bool {
        matches!(self.content, TabContent::Lineage)
    }
}

fn cell_width(s: &str) -> f32 {
    // 39 个半角字符已达上限，大文本不需要全文测宽。
    let width: usize = s.chars().take(39).map(|c| if c.is_ascii() { 1 } else { 2 }).sum();
    (width as f32 * 7.6 + 26.0).clamp(72.0, 320.0)
}

#[derive(Default)]
struct DatasetSelection {
    // 按输出列表顺序展示属性，不按点击顺序。
    rows: BTreeSet<usize>,
    anchor: Option<usize>,
}

impl DatasetSelection {
    fn click(&mut self, ix: usize, mods: Modifiers) {
        if mods.shift {
            let anchor = *self.anchor.get_or_insert(ix);
            if !mods.control {
                self.rows.clear();
            }
            self.rows.extend(anchor.min(ix)..=anchor.max(ix));
        } else {
            self.anchor = Some(ix);
            if !mods.control {
                self.rows.clear();
            }
            if !self.rows.insert(ix) {
                self.rows.remove(&ix);
            }
        }
    }

    fn properties(&self, datasets: &[DatasetInfo]) -> DatasetTable {
        let rows = self.rows.iter().filter_map(|&ix| datasets.get(ix)).map(|ds| {
            vec![ds.lib.clone(), ds.name.clone(), ds.nobs.to_string(), ds.nvar.to_string(), ds.label.clone()]
        }).collect();
        let columns = ["逻辑库", "数据集", "行数", "列数", "标签"].map(String::from).into();
        let mut table = DatasetTable::from_rows(columns, rows);
        for (width, min) in table.widths.iter_mut().zip([100., 160., 112., 88., 240.]) {
            *width = width.max(min);
        }
        table.numeric = vec![false, false, true, true, false];
        table
    }
}


#[derive(Clone, Copy, PartialEq, Eq)]
enum ProjectSource {
    Saved,
    Detected(DetectedKind),
}

impl ProjectSource {
    fn is_favorite(self) -> bool {
        matches!(self, ProjectSource::Saved)
    }
}

#[derive(Clone)]
struct ProjectEntry {
    name: String,
    root_path: String,
    tags: Vec<String>,
    source: ProjectSource,
    last_opened: u64,
    is_current: bool,
    exists: bool,
    duplicate: bool,
    parent: String,
    branch: Option<String>,
}

// 项目路径可能在较慢的服务器/网络位置，状态由后台探测并缓存，渲染时不再访问文件系统。
#[derive(Clone, Debug, Default)]
struct ProjectPathStatus {
    exists: bool,
    branch: Option<String>,
}

#[derive(Clone, Copy)]
enum ProjectScanNotice {
    Refresh,
    SettingsSaved,
    Silent,
}

impl ProjectScanNotice {
    fn status(self, favorites: usize, detected: usize) -> Option<String> {
        match self {
            Self::Refresh => Some(format!(
                "项目已刷新：{favorites} 个收藏，{detected} 个自动检测"
            )),
            Self::SettingsSaved => Some(format!(
                "settings.json 已保存并重新加载：{detected} 个自动检测项目"
            )),
            Self::Silent => None,
        }
    }
}


pub struct IdeApp {
    engine: EngineHandle,
    status: EngineStatus,
    status_detail: String,
    workspace_dir: PathBuf,
    explorer: FileTree,
    explorer_state_path: Option<PathBuf>,
    explorer_state: crate::explorer_state::ExplorerState,
    workspace_writes: VecDeque<WorkspaceWrite>,
    workspace_saving: Option<async_channel::Receiver<()>>,
    workspace_epoch: u64,
    session_epoch: u64,
    qc_records: Vec<crate::qc_summary::QcTaskRecord>,
    qc_origins: HashMap<u64, std::rc::Rc<std::cell::RefCell<crate::qc_summary::QcOrigin>>>,
    qc_export_notice: Option<Result<String, String>>,
    explorer_refresh_seq: u64,
    explorer_create_seq: u64,
    project_open_seq: u64,
    search: WorkspaceSearch,
    pending_runs: VecDeque<PendingRun>,
    // 只在提交 FIFO 为空时派发一项批量任务，后续 F3 只能追加到它之后。
    submitted_batch: Option<BatchItem>,
    batch_history: VecDeque<BatchResult>,
    archive_key: Option<BatchKey>,
    batch_performance: bool,
    batch_tick: Option<Task<()>>,
    batch_filter: crate::batch_overview::BatchFilter,
    batch_overview_rev: u64,
    batch_overview_cache: std::cell::RefCell<
        Option<(
            BatchOverviewCacheKey,
            std::rc::Rc<crate::batch_overview::BatchOverviewSnapshot>,
        )>,
    >,
    batch_evicted: HashMap<u64, usize>,
    batch_stop_on_error: bool,
    batch_dependency_guard: bool,
    pending_run_load: Option<PathBuf>,
    run_load_seq: u64,
    // 引擎按提交顺序返回结果。未命名编辑器也占一位，避免连续 F3 时标错文件。
    stop_request: Option<StopRequest>,
    submitted_files: VecDeque<Option<PathBuf>>,
    submitted_scopes: VecDeque<ProgramScope>,
    active_running_scope: Option<ProgramScope>,
    active_output_scope: ProgramScope,
    saved_outputs: HashMap<ProgramScope, ProgramOutput>,
    output_lru_seq: u64,
    saved_outputs_budget_bytes: usize,
    live_log_budget_bytes: usize,
    live_listing_budget_bytes: usize,
    log_bytes: usize,
    log_truncated: bool,
    in_background_output_scope: bool,
    run_issues: HashMap<PathBuf, RunIssue>,
    untitled_run_issues: HashMap<EntityId, RunIssue>,
    groups: Vec<EditorGroup>,
    layout: Option<LayoutNode>,
    active_group_id: u64,
    next_id: u64,
    tab_drop_target: Option<TabDropTarget>,
    tab_drag_source: Option<(u64, usize)>,
    pending_external_paths: Option<ExternalPaths>,
    split_drag_active: Option<u64>,
    log_lines: Vec<LogLine>,
    log_index: LogIndex,
    log_stream: LogStreamParser,
    run_log_lines: usize,
    log_scroll: UniformListScrollHandle,
    log_focus: FocusHandle,
    log_selection: LogSelection,
    summary: LogSummary,
    listing_lines: Vec<String>,
    output_files: Vec<OutputFileInfo>,
    pending_rtf_checks: Vec<RtfPageCheck>,
    fetching_output_file: Option<String>,
    pending_rtf_preview: Option<String>,
    converting_rtf_pdf: Option<String>,
    datasets: Vec<DatasetInfo>,
    dataset_selection: DatasetSelection,
    dataset_focus: FocusHandle,
    libraries: Vec<LibraryInfo>,
    library_error: Option<String>,
    refreshing_libraries: bool,
    resetting_libraries: bool,
    recovering_session: bool,
    expanded_libs: Vec<String>,
    library_members: HashMap<String, LibMembers>,
    bottom_tab: BottomTab,
    last_elapsed_ms: Option<u128>,
    sidebar_visible: bool,
    active_view: ActivityView,
    panel_visible: bool,
    panel_dock: DockTarget,
    sidebar_width: f32,
    libraries_height: f32,
    panel_height: f32,
    panel_width: f32,
    active_resize: Option<ResizeDrag>,
    dock_drop_target: Option<DockTarget>,
    find: FindPanel,
    edit_menu_log: bool,
    goto_target: Option<FindTarget>,
    log_jump: Option<LogPoint>,
    log_preview: Option<LogPoint>,
    log_goto_origin: Point<Pixels>,
    goto_input: Entity<InputState>,
    _goto_sub: Subscription,
    settings_path: PathBuf,
    theme_picker: Option<ThemePicker>,
    theme_menu_focus: Option<FocusHandle>,
    appearance: WindowAppearance,
    _appearance_sub: Subscription,
    _activation_sub: Subscription,
    saving_tabs: HashMap<u64, SavingTab>,
    confirming_unsaved: bool,
    external_check_seq: u64,
    external_check_in_flight: bool,
    pending_external_recheck: bool,
    projects: Vec<Project>,
    project_settings: ProjectSettings,
    projects_error: Option<String>,
    detected_projects: Vec<DetectedProject>,
    project_path_status: HashMap<String, ProjectPathStatus>,
    project_scan_seq: u64,
    project_status_seq: u64,
    selected_project_tags: Vec<String>,
    collapsed_project_groups: Vec<String>,
    project_search: Entity<InputState>,
    _project_search_sub: Subscription,
    save_project_open: bool,
    save_name_input: Entity<InputState>,
    save_tags_input: Entity<InputState>,
    _save_name_sub: Subscription,
    _save_tags_sub: Subscription,
    picker_open: bool,
    picker_new_window: bool,
    picker_input: Entity<InputState>,
    _picker_sub: Subscription,
    iom_open: bool,
    iom_connecting: bool,
    iom_error: Option<String>,
    iom_error_from_engine: bool,
    iom_eg_profiles: Vec<EgIomProfile>,
    iom_eg_notice: Option<String>,
    iom_scan_seq: u64,
    iom_host_input: Entity<InputState>,
    iom_port_input: Entity<InputState>,
    iom_user_input: Entity<InputState>,
    iom_password_input: Entity<InputState>,
    _iom_host_sub: Subscription,
    _iom_port_sub: Subscription,
    _iom_user_sub: Subscription,
    _iom_password_sub: Subscription,
    update_status: UpdateStatus,
    update_modal_open: bool,
    shortcuts_modal_open: bool,
    column_stats_modal: Option<crate::dataset_grid::ColumnQuickStats>,
    update_check_seq: u64,
    update_download_seq: u64,
    update_cancel: Option<Arc<AtomicBool>>,
    update_notes_scroll: ScrollHandle,
    dataset_catalog: Arc<std::sync::RwLock<crate::annotations::DatasetCatalog>>,
    active_properties_view: Option<WeakEntity<DatasetPropertiesView>>,
    catalog_engine_tx: Arc<std::sync::RwLock<crate::sas::engine::CommandSender>>,
    auto_preload_catalog: bool,
    iom_slow_disk_accel: bool,
    fast_ods_staging: bool,
    cached_libs: HashMap<String, crate::sas::engine::CachedLibState>,
    sasfile_pins: HashSet<(String, String)>,
    fast_cache_busy: bool,
    snippets: Arc<std::sync::RwLock<Vec<crate::snippets::CodeSnippet>>>,
    snippets_path: PathBuf,
    snippet_modal: Option<SnippetModalState>,
    file_properties: Option<FilePropertiesModal>,
    file_properties_seq: u64,
    explorer_focus: FocusHandle,
    explorer_clipboard: Option<ExplorerClipboard>,
    explorer_delete_modal: Option<ExplorerDeleteModal>,
    explorer_rename_seq: u64,
    explorer_op_seq: u64,
    explorer_paths_busy: bool,
    macro_nav: Arc<std::sync::RwLock<crate::macro_nav::MacroNavState>>,
    nav_back_stack: Vec<NavLocation>,
    macro_fetch: Option<MacroJump>,
    macro_nav_seq: u64,
    lineage_index: crate::lineage::LineageIndex,
    lineage_scan_seq: u64,
    lineage_scanning: bool,
    lineage_query_input: Entity<InputState>,
    lineage_selected_dataset: Option<crate::lineage::DatasetId>,
    lineage_selected_program: Option<PathBuf>,
    lineage_filter_text: String,
    lineage_dirty_tabs: HashSet<u64>,
    lineage_tab_sync_tasks: HashMap<u64, Task<()>>,
    _lineage_input_sub: Subscription,
    #[cfg(test)]
    last_revealed_paths: Vec<PathBuf>,
    #[cfg(test)]
    last_default_opened_paths: Vec<PathBuf>,
}

struct MacroJump {
    seq: u64,
    nav_id: u64,
    cursor: usize,
    revision: std::sync::Weak<()>,
}

enum OpenGuard {
    Macro(MacroJump),
    BatchLog(BatchKey),
}

#[derive(Clone, Debug)]
struct NavLocation {
    nav_id: u64,
    path: Option<PathBuf>,
    remote_source: Option<String>,
    line: u32,
    col: u32,
}


fn menu_item(
    app: &Entity<IdeApp>,
    label: &str,
    act: impl Fn(&mut IdeApp, &mut Window, &mut Context<IdeApp>) + 'static,
) -> PopupMenuItem {
    let app = app.clone();
    PopupMenuItem::new(label.to_string()).on_click(move |_, window, cx| {
        app.update(cx, |this, cx| act(this, window, cx));
    })
}

fn theme_menu_button(button: Button, app: &Entity<IdeApp>) -> Button {
    let app = app.clone();
    button.capture_any_mouse_down(move |event, window, cx| {
        if event.button == MouseButton::Left {
            window.prevent_default();
            app.update(cx, |this, cx| this.theme_menu_focus = window.focused(cx));
        }
    })
}

fn theme_menu_item(app: &Entity<IdeApp>) -> PopupMenuItem {
    menu_item(app, "颜色主题…", |this, window, cx| {
        let focus = this.theme_menu_focus.take();
        cx.defer_in(window, move |this, window, cx| this.open_theme_picker(focus, window, cx));
    }).action(Box::new(SelectColorTheme))
}

fn icon_action(
    id: impl Into<ElementId>,
    icon: Icon,
    size: f32,
    icon_size: f32,
    icon_color: Hsla,
    hover_bg: Hsla,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .size(px(size))
        .rounded(px(5.))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .on_click(on_click)
        .child(icon.with_size(px(icon_size)).text_color(icon_color))
}

// 配置和目录探测完成前只显示可关闭的启动窗口，不创建临时工作区或临时 SAS 会话。
pub struct StartupView {
    app: Option<Entity<IdeApp>>,
}

impl StartupView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>, initial_dir: Option<PathBuf>) -> Self {
        let state_path = (!cfg!(test)).then(crate::explorer_state::state_file);
        let task = cx.background_executor().spawn(async move {
            StartupData::load(initial_dir, state_path)
        });
        cx.spawn_in(window, async move |this, cx| {
            let data = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.app = Some(cx.new(|cx| IdeApp::from_startup(window, cx, data)));
                cx.notify();
            });
        }).detach();
        Self { app: None }
    }
}

impl Render for StartupView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        if let Some(app) = &self.app { return app.clone().into_any_element(); }
        v_flex().size_full()
            .child(TitleBar::new().child("SAS IDE"))
            .child(div().flex().flex_1().items_center().justify_center().child("正在加载配置和工作区…"))
            .into_any_element()
    }
}

struct StartupData {
    workspace_dir: PathBuf,
    explorer_state_path: Option<PathBuf>,
    explorer_state: crate::explorer_state::ExplorerState,
    settings_path: PathBuf,
    project_settings: ProjectSettings,
    projects: Vec<Project>,
    projects_error: Option<String>,
    errors: Vec<String>,
    snippets_path: PathBuf,
    initial_snippets: Vec<crate::snippets::CodeSnippet>,
    startup_fallback: Option<ConnectionConfig>,
    iom_fields: (String, String, String, String),
    iom_slow_disk_accel: bool,
    fast_ods_staging: bool,
}

impl StartupData {
    fn load(initial_dir: Option<PathBuf>, explorer_state_path: Option<PathBuf>) -> Self {
        let mut errors = Vec::new();
        let explorer_state = explorer_state_path.as_deref()
            .map(crate::explorer_state::load_from).transpose().unwrap_or_else(|e| {
                errors.push(e);
                None
            }).unwrap_or_default();
        let workspace_dir = initial_dir.filter(|path| path.is_dir())
            .or_else(|| explorer_state.valid_last_workspace())
            .or_else(|| std::env::current_dir().ok())
            .map(|dir| std::path::absolute(&dir).unwrap_or(dir))
            .unwrap_or_else(|| PathBuf::from("."));
        // 无窗口测试只使用传入的临时工作区，不加载用户项目或连接 SAS。
        let settings_path = if cfg!(test) { workspace_dir.join("settings.json") } else { settings_file() };
        let (projects, projects_error) = if cfg!(test) {
            (Vec::new(), None)
        } else {
            let _ = ensure_projects_file();
            let _ = ensure_settings_file();
            match load_projects() {
                Ok(list) => (list, None),
                Err(e) => (Vec::new(), Some(e)),
            }
        };
        let project_settings = load_settings(&settings_path).unwrap_or_else(|e| {
            errors.push(e);
            ProjectSettings::default()
        });
        let snippets_path = if cfg!(test) { workspace_dir.join("snippets.json") } else { crate::snippets::snippets_file() };
        let initial_snippets = crate::snippets::load_from(&snippets_path)
            .unwrap_or_else(|_| crate::snippets::default_snippets());
        let env_conn = ConnectionConfig::from_env();
        let saved = if cfg!(test) { None } else {
            crate::iom_config::load().map_err(|e| errors.push(e)).ok()
        };
        let startup_fallback = startup_iom_fallback(&env_conn, saved.as_ref());
        let iom_fields = if !cfg!(test) && !env_conn.is_local_default() {
            let port = if env_conn.port > 0 { env_conn.port.to_string() } else { String::new() };
            (env_conn.host, port, env_conn.user, env_conn.password)
        } else if let Some(cfg) = saved.as_ref().filter(|c| !c.host.trim().is_empty()) {
            let port = if cfg.port > 0 { cfg.port.to_string() } else { String::new() };
            let password = startup_fallback.as_ref().map(|c| c.password.clone()).unwrap_or_else(|| cfg.password());
            (cfg.host.clone(), port, cfg.user.clone(), password)
        } else { Default::default() };
        Self {
            workspace_dir, explorer_state_path, explorer_state, settings_path, project_settings,
            projects, projects_error, errors, snippets_path, initial_snippets, startup_fallback, iom_fields,
            iom_slow_disk_accel: saved.as_ref().is_none_or(|c| c.slow_disk_accel),
            fast_ods_staging: saved.as_ref().is_some_and(|c| c.fast_ods_staging),
        }
    }
}

impl IdeApp {
    #[cfg(test)]
    fn new(window: &mut Window, cx: &mut Context<Self>, initial_dir: Option<PathBuf>) -> Self {
        Self::new_with_explorer_state(window, cx, initial_dir, None)
    }

    #[cfg(test)]
    fn new_with_explorer_state(
        window: &mut Window, cx: &mut Context<Self>, initial_dir: Option<PathBuf>, state: Option<PathBuf>,
    ) -> Self {
        Self::from_startup(window, cx, StartupData::load(initial_dir, state))
    }

    fn from_startup(window: &mut Window, cx: &mut Context<Self>, data: StartupData) -> Self {
        let StartupData {
            workspace_dir, explorer_state_path, explorer_state, settings_path, project_settings,
            projects, projects_error, errors, snippets_path, initial_snippets, startup_fallback,
            iom_fields: (initial_host, initial_port, initial_user, initial_password),
            iom_slow_disk_accel, fast_ods_staging,
        } = data;
        let saved_ws = explorer_state.workspace_for(&workspace_dir);
        let initial_expanded = saved_ws
            .map(|w| crate::explorer_state::expanded_paths_for(&workspace_dir, &w.expanded_dirs))
            .unwrap_or_default();
        let mut explorer = FileTree::from_rows(Vec::new());
        explorer.collapsed = saved_ws.is_some_and(|w| w.collapsed);
        let appearance = window.appearance();
        apply_color_theme(ColorTheme::lookup(&project_settings.color_theme), appearance, cx);
        let appearance_sub = cx.observe_window_appearance(window, |this, window, cx| {
            this.update_appearance(window.appearance(), cx);
        });
        let activation_sub = cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.check_visible_tabs_external_changes(window, cx);
            }
        });
        // 自动检测可能遍历较慢的网络目录，改在后台执行，避免启动和刷新时阻塞 UI。
        let detected_projects = Vec::new();

        let goto_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("输入行号或 行:列")
        });
        let goto_sub = cx.subscribe_in(
            &goto_input,
            window,
            |this: &mut IdeApp,
             _input: &Entity<InputState>,
             event: &InputEvent,
             window: &mut Window,
             cx: &mut Context<IdeApp>| match event {
                InputEvent::Change if this.goto_target == Some(FindTarget::Log) => {
                    this.preview_log_goto(cx);
                }
                InputEvent::PressEnter { .. } if this.goto_target.is_some() => {
                    this.apply_goto(window, cx);
                }
                InputEvent::Blur if this.goto_target.is_some() => {
                    this.cancel_goto();
                    cx.notify();
                }
                _ => {}
            },
        );

        let project_search = cx.new(|cx| {
            InputState::new(window, cx).placeholder("筛选项目（名称 / 路径 / 标签）")
        });
        let project_search_sub = cx.subscribe_in(
            &project_search,
            window,
            |_this: &mut IdeApp,
             _input: &Entity<InputState>,
             event: &InputEvent,
             _window: &mut Window,
             cx: &mut Context<IdeApp>| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            },
        );
        let save_name_input = cx.new(|cx| InputState::new(window, cx).placeholder("项目名称"));
        let save_tags_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("标签，用逗号分隔，例如：Work, SAS"));
        let save_name_sub = cx.subscribe_in(
            &save_name_input,
            window,
            |this: &mut IdeApp,
             _input: &Entity<InputState>,
             event: &InputEvent,
             window: &mut Window,
             cx: &mut Context<IdeApp>| {
                if matches!(event, InputEvent::PressEnter { .. }) && this.save_project_open {
                    this.apply_save_project(window, cx);
                }
            },
        );
        let save_tags_sub = cx.subscribe_in(
            &save_tags_input,
            window,
            |this: &mut IdeApp,
             _input: &Entity<InputState>,
             event: &InputEvent,
             window: &mut Window,
             cx: &mut Context<IdeApp>| {
                if matches!(event, InputEvent::PressEnter { .. }) && this.save_project_open {
                    this.apply_save_project(window, cx);
                }
            },
        );
        let picker_input = cx.new(|cx| InputState::new(window, cx).placeholder("搜索项目…"));
        let picker_sub = cx.subscribe_in(
            &picker_input,
            window,
            |this: &mut IdeApp,
             _input: &Entity<InputState>,
             event: &InputEvent,
             window: &mut Window,
             cx: &mut Context<IdeApp>| match event {
                InputEvent::PressEnter { .. } if this.picker_open => {
                    this.apply_project_picker(window, cx);
                }
                InputEvent::Change if this.picker_open => {
                    cx.notify();
                }
                _ => {}
            },
        );

        let iom_host_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("例如 192.168.1.100 或 sas-server.example.com")
        });
        let iom_port_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("例如 8591"));
        let iom_user_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("SAS 用户名（可选）"));
        let iom_password_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("SAS 密码（可选）")
                .masked(true)
        });
        iom_host_input.update(cx, |input, cx| input.set_value(initial_host, window, cx));
        iom_port_input.update(cx, |input, cx| input.set_value(initial_port, window, cx));
        iom_user_input.update(cx, |input, cx| input.set_value(initial_user, window, cx));
        iom_password_input.update(cx, |input, cx| {
            input.set_value(initial_password, window, cx)
        });
        let iom_host_sub = cx.subscribe_in(
            &iom_host_input,
            window,
            |this: &mut IdeApp,
             _input: &Entity<InputState>,
             event: &InputEvent,
             window: &mut Window,
             cx: &mut Context<IdeApp>| {
                if matches!(event, InputEvent::PressEnter { .. }) && this.iom_open {
                    this.apply_iom_connect(window, cx);
                }
            },
        );
        let iom_port_sub = cx.subscribe_in(
            &iom_port_input,
            window,
            |this: &mut IdeApp,
             _input: &Entity<InputState>,
             event: &InputEvent,
             window: &mut Window,
             cx: &mut Context<IdeApp>| {
                if matches!(event, InputEvent::PressEnter { .. }) && this.iom_open {
                    this.apply_iom_connect(window, cx);
                }
            },
        );
        let iom_user_sub = cx.subscribe_in(
            &iom_user_input,
            window,
            |this: &mut IdeApp,
             _input: &Entity<InputState>,
             event: &InputEvent,
             window: &mut Window,
             cx: &mut Context<IdeApp>| {
                if matches!(event, InputEvent::PressEnter { .. }) && this.iom_open {
                    this.apply_iom_connect(window, cx);
                }
            },
        );
        let iom_password_sub = cx.subscribe_in(
            &iom_password_input,
            window,
            |this: &mut IdeApp,
             _input: &Entity<InputState>,
             event: &InputEvent,
             window: &mut Window,
             cx: &mut Context<IdeApp>| {
                if matches!(event, InputEvent::PressEnter { .. }) && this.iom_open {
                    this.apply_iom_connect(window, cx);
                }
            },
        );

        #[cfg(not(test))]
        let engine = EngineHandle::spawn();
        #[cfg(test)]
        let engine = EngineHandle::disconnected();
        let catalog_engine_tx = Arc::new(std::sync::RwLock::new(engine.command_sender()));
        let macro_nav = Arc::new(std::sync::RwLock::new(
            crate::macro_nav::MacroNavState::new(workspace_dir.clone()),
        ));
        let lineage_index = crate::lineage::LineageIndex::new(workspace_dir.clone());
        let lineage_query_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("输入数据集名搜索（如 SDTM.DM 或 DM）")
        });
        let _lineage_input_sub = cx.subscribe_in(
            &lineage_query_input,
            window,
            |this: &mut IdeApp,
             input: &Entity<InputState>,
             event: &InputEvent,
             _window: &mut Window,
             cx: &mut Context<IdeApp>| match event {
                InputEvent::Change => {
                    let val = input.read(cx).value().to_string();
                    this.lineage_filter_text = val.clone();
                    if let Some(parsed) = crate::lineage::DatasetId::parse_user_query(&val) {
                        if this.lineage_index.known_datasets().contains(&parsed) {
                            this.lineage_selected_dataset = Some(parsed);
                        }
                    } else if val.trim().is_empty() {
                        this.lineage_selected_dataset = None;
                    this.lineage_selected_program = None;
                    }
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => {
                    let val = input.read(cx).value().to_string();
                    this.lineage_filter_text = val.clone();
                    this.lineage_selected_dataset =
                        crate::lineage::DatasetId::parse_user_query(&val);
                    cx.notify();
                }
                _ => {}
            },
        );
        let mut this = Self {
            engine,
            status: EngineStatus::Connecting,
            status_detail: "正在连接 SAS 9.4 工作区...".to_string(),
            workspace_dir,
            explorer,
            explorer_state_path,
            explorer_state,
            workspace_writes: VecDeque::new(),
            workspace_saving: None,
            workspace_epoch: 0,
            session_epoch: 0,
            qc_records: Vec::new(),
            qc_origins: HashMap::new(),
            qc_export_notice: None,
            explorer_refresh_seq: 0,
            explorer_create_seq: 0,
            project_open_seq: 0,
            search: WorkspaceSearch::new(window, cx),
            pending_runs: VecDeque::new(),
            submitted_batch: None,
            batch_history: VecDeque::new(),
            archive_key: None,
            batch_performance: false,
            batch_tick: None,
            batch_filter: crate::batch_overview::BatchFilter::default(),
            batch_overview_rev: 0,
            batch_overview_cache: std::cell::RefCell::new(None),
            batch_evicted: HashMap::new(),
            batch_stop_on_error: false,
            batch_dependency_guard: false,
            pending_run_load: None,
            run_load_seq: 0,
            stop_request: None,
            submitted_files: VecDeque::new(),
            submitted_scopes: VecDeque::new(),
            active_running_scope: None,
            active_output_scope: ProgramScope::Global,
            saved_outputs: HashMap::new(),
            output_lru_seq: 0,
            saved_outputs_budget_bytes: SAVED_OUTPUTS_BUDGET_BYTES,
            live_log_budget_bytes: LIVE_LOG_BUDGET_BYTES,
            live_listing_budget_bytes: LIVE_LISTING_BUDGET_BYTES,
            log_bytes: 0,
            log_truncated: false,
            in_background_output_scope: false,
            run_issues: HashMap::new(),
            untitled_run_issues: HashMap::new(),
            groups: Vec::new(),
            layout: None,
            active_group_id: 0,
            next_id: 1,
            tab_drop_target: None,
            tab_drag_source: None,
            pending_external_paths: None,
            split_drag_active: None,
            log_lines: Vec::new(),
            log_index: LogIndex::default(),
            log_stream: LogStreamParser::new(),
            run_log_lines: 0,
            log_scroll: UniformListScrollHandle::new(),
            log_focus: cx.focus_handle(),
            log_selection: LogSelection::default(),
            summary: LogSummary::default(),
            listing_lines: Vec::new(),
            output_files: Vec::new(),
            pending_rtf_checks: Vec::new(),
            fetching_output_file: None,
            pending_rtf_preview: None,
            converting_rtf_pdf: None,
            datasets: Vec::new(),
            dataset_selection: DatasetSelection::default(),
            dataset_focus: cx.focus_handle(),
            libraries: Vec::new(),
            library_error: None,
            refreshing_libraries: false,
            resetting_libraries: false,
            recovering_session: false,
            expanded_libs: Vec::new(),
            library_members: HashMap::new(),
            bottom_tab: BottomTab::Log,
            last_elapsed_ms: None,
            sidebar_visible: true,
            active_view: ActivityView::Explorer,
            panel_visible: true,
            panel_dock: DockTarget::Bottom,
            sidebar_width: SIDEBAR_DEFAULT_WIDTH,
            libraries_height: LIBRARIES_DEFAULT_HEIGHT,
            panel_height: PANEL_DEFAULT_HEIGHT,
            panel_width: PANEL_DEFAULT_WIDTH,
            active_resize: None,
            dock_drop_target: None,
            find: FindPanel::new(window, cx),
            edit_menu_log: false,
            goto_target: None,
            log_jump: None,
            log_preview: None,
            log_goto_origin: Point::default(),
            goto_input,
            _goto_sub: goto_sub,
            settings_path,
            theme_picker: None,
            theme_menu_focus: None,
            appearance,
            _appearance_sub: appearance_sub,
            _activation_sub: activation_sub,
            saving_tabs: HashMap::new(),
            confirming_unsaved: false,
            external_check_seq: 0,
            external_check_in_flight: false,
            pending_external_recheck: false,
            projects,
            project_settings,
            projects_error,
            detected_projects,
            project_path_status: HashMap::new(),
            project_scan_seq: 0,
            project_status_seq: 0,
            selected_project_tags: Vec::new(),
            collapsed_project_groups: Vec::new(),
            project_search,
            _project_search_sub: project_search_sub,
            save_project_open: false,
            save_name_input,
            save_tags_input,
            _save_name_sub: save_name_sub,
            _save_tags_sub: save_tags_sub,
            picker_open: false,
            picker_new_window: false,
            picker_input,
            _picker_sub: picker_sub,
            iom_open: false,
            iom_connecting: false,
            iom_error: None,
            iom_error_from_engine: false,
            iom_eg_profiles: Vec::new(),
            iom_eg_notice: None,
            iom_scan_seq: 0,
            iom_host_input,
            iom_port_input,
            iom_user_input,
            iom_password_input,
            _iom_host_sub: iom_host_sub,
            _iom_port_sub: iom_port_sub,
            _iom_user_sub: iom_user_sub,
            _iom_password_sub: iom_password_sub,
            update_status: UpdateStatus::Idle,
            update_modal_open: false,
            shortcuts_modal_open: false,
            column_stats_modal: None,
            update_check_seq: 0,
            update_download_seq: 0,
            update_cancel: None,
            update_notes_scroll: ScrollHandle::new(),
            dataset_catalog: Arc::new(std::sync::RwLock::new(
                crate::annotations::DatasetCatalog::default(),
            )),
            active_properties_view: None,
            catalog_engine_tx,
            auto_preload_catalog: true,
            iom_slow_disk_accel,
            fast_ods_staging,
            cached_libs: HashMap::new(),
            sasfile_pins: HashSet::new(),
            fast_cache_busy: false,
            snippets: Arc::new(std::sync::RwLock::new(initial_snippets)),
            snippets_path,
            snippet_modal: None,
            file_properties: None,
            file_properties_seq: 0,
            explorer_focus: cx.focus_handle(),
            explorer_clipboard: None,
            explorer_delete_modal: None,
            explorer_rename_seq: 0,
            explorer_op_seq: 0,
            explorer_paths_busy: false,
            macro_nav,
            nav_back_stack: Vec::new(),
            macro_fetch: None,
            macro_nav_seq: 0,
            lineage_index,
            lineage_scan_seq: 0,
            lineage_scanning: false,
            lineage_query_input,
            lineage_selected_dataset: None,
            lineage_selected_program: None,
            lineage_filter_text: String::new(),
            lineage_dirty_tabs: HashSet::new(),
            lineage_tab_sync_tasks: HashMap::new(),
            _lineage_input_sub,
            #[cfg(test)]
            last_revealed_paths: Vec::new(),
            #[cfg(test)]
            last_default_opened_paths: Vec::new(),
        };
        for e in errors {
            this.push_log_lines(LogKind::IdeError, &format!("[SASIDE] {e}"));
        }
        this.show_config_recovery();
        let app = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            let Some(app) = app.upgrade() else { return true };
            app.update(cx, |this, cx| this.request_close_window(window, cx));
            // 异步确认通过后由 remove_window 关闭，不让系统先销毁窗口。
            false
        });
        this.engine.start_with_fallback(startup_fallback);
        // 首次连接也需等 WorkspaceReady，不能在本机/IOM 选择尚未确定时排队执行。
        this.engine.pause_session();
        this.spawn_engine_listener(window, cx);
        this.refresh_project_statuses(cx);
        this.scan_detected_projects(cx, ProjectScanNotice::Silent);
        this.load_initial_explorer(initial_expanded, window, cx);
        if !cfg!(test) {
            this.schedule_lineage_scan(cx);
        }
        if !cfg!(test) {
            this.spawn_external_change_poller(window, cx);
        }
        if !cfg!(test) && this.project_settings.auto_check_updates {
            this.start_update_check(true, cx);
        }
        this
    }

    fn show_config_recovery(&mut self) {
        let paths = [Some(self.settings_path.clone()), Some(projects_file()),
            self.explorer_state_path.clone(), Some(crate::projects::data_dir().join("iom.json"))];
        for path in paths.into_iter().flatten() {
            if let Some(message) = crate::projects::take_recovery_notice(&path) {
                self.push_log_lines(LogKind::IdeWarning, &format!("[SASIDE] {message}"));
                self.status_detail = message;
            }
        }
    }

    fn current_expanded_dirs(&self) -> Vec<String> {
        let expanded: Vec<PathBuf> = self
            .explorer
            .rows
            .iter()
            .filter(|row| matches!(row.kind, FileKind::Folder { expanded: true }))
            .map(|row| row.path.clone())
            .collect();
        crate::explorer_state::relative_expanded_dirs(&self.workspace_dir, &expanded)
    }

    fn persist_explorer_state(&mut self, cx: &mut Context<Self>) {
        let expanded_dirs = self.current_expanded_dirs();
        let collapsed = self.explorer.collapsed;
        self.explorer_state
            .record_workspace(&self.workspace_dir, collapsed, expanded_dirs.clone());
        let Some(path) = self.explorer_state_path.clone() else {
            return;
        };
        // 同一工作区尚未开始的写入只保留最后一份，其他工作区仍按顺序提交。
        self.workspace_writes.retain(|job| !matches!(job,
            WorkspaceWrite::Tree { root, .. } if root == &self.workspace_dir));
        self.queue_workspace_write(WorkspaceWrite::Tree {
            path, root: self.workspace_dir.clone(), collapsed, dirs: expanded_dirs,
        }, cx);
    }

    fn queue_workspace_write(&mut self, job: WorkspaceWrite, cx: &mut Context<Self>) {
        self.workspace_writes.push_back(job);
        if self.workspace_saving.is_some() { return; }
        let (done, wait) = async_channel::bounded(1);
        self.workspace_saving = Some(wait);
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            while let Ok(Some(job)) = this.update(cx, |this, _| {
                let job = this.workspace_writes.pop_front();
                if job.is_none() { this.workspace_saving = None; }
                job
            }) {
                let result = executor.spawn(async move {
                    match job {
                        WorkspaceWrite::Tree { path, root, collapsed, dirs } => {
                            crate::explorer_state::save_workspace(&path, &root, collapsed, dirs)
                                .map(Some).map_err(|e| format!("保存资源管理器状态失败：{e}"))
                        }
                        WorkspaceWrite::Recent { target_key, display_key, opened } => {
                            crate::projects::mark_project_opened(&projects_file(), &target_key, &display_key, opened)
                                .map(|_| None).map_err(|e| format!("保存最近打开时间失败：{e}"))
                        }
                    }
                }).await;
                let _ = this.update(cx, |this, cx| {
                    match result {
                        Ok(Some(state)) if !this.workspace_writes.iter().any(|job| matches!(job, WorkspaceWrite::Tree { .. })) => {
                            this.explorer_state = state;
                        }
                        Ok(_) => (),
                        Err(e) => this.push_log_lines(LogKind::IdeWarning, &format!("[SASIDE] {e}")),
                    }
                    this.show_config_recovery();
                    cx.notify();
                });
            }
            // 关闭而非发送单个消息，同时唤醒等待切换项目和退出的所有接收端。
            drop(done);
        }).detach();
    }

    fn load_initial_explorer(
        &mut self,
        initial_expanded: HashSet<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let root = self.workspace_dir.clone();
        let next_id = self.next_id;
        self.explorer_refresh_seq = self.explorer_refresh_seq.wrapping_add(1);
        let seq = self.explorer_refresh_seq;
        let executor = cx.background_executor().clone();
        cx.spawn_in(window, async move |this, cx| {
            let load_root = root.clone();
            let rows = executor
                .spawn(async move { FileTree::collect(&load_root, &initial_expanded, None) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.workspace_dir != root || this.explorer_refresh_seq != seq {
                    return;
                }
                let first = rows
                    .iter()
                    .filter(|row| row.depth == 0)
                    .filter_map(FileRow::file)
                    .find(|path| is_sas_path(path))
                    .cloned();
                this.explorer.rows = rows;
                this.persist_explorer_state(cx);
                // 扫描期间即使用户已关闭新建的标签，也不再代替用户打开示例。
                if this.next_id != next_id || this.active_tab().is_some() {
                    cx.notify();
                    return;
                }
                if let Some(first) = first {
                    this.open_paths(&[first], None, Some(SAMPLE_SAS), window, cx);
                } else {
                    this.new_untitled(Some(SAMPLE_SAS), window, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn spawn_engine_listener(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let events = self.engine.events();
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(event) = events.recv().await {
                let stopped = matches!(event, EngineEvent::Stopped);
                if this
                    .update_in(cx, |this, window, cx| {
                        if events.same_channel(&this.engine.events()) {
                            this.on_engine_event(event, window, cx);
                        }
                    })
                    .is_err()
                {
                    break;
                }
                if stopped {
                    return;
                }
            }
            // 引擎初始化失败或线程退出时，不能永久等待已提交程序的回执。
            let _ = this.update_in(cx, |this, window, cx| {
                let pending_diff = this.groups.iter().flat_map(|g| &g.tabs).any(|t| {
                    matches!(&t.content, TabContent::Diff(v) if v.read(cx).pending_seq.is_some())
                });
                if (pending_diff || !this.submitted_files.is_empty() || this.resetting_libraries
                    || this.iom_connecting || this.status == EngineStatus::Ready
                    || (!cfg!(test) && this.status == EngineStatus::Connecting))
                    && events.same_channel(&this.engine.events()) {
                    this.on_engine_event(EngineEvent::Stopped, window, cx);
                }
            });
        })
        .detach();
    }

    fn on_engine_event(
        &mut self,
        event: EngineEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // 单 STA、顺序通道：重置回执是会话边界。此前只消费旧运行的终止回执。
        if self.resetting_libraries && !matches!(event,
            EngineEvent::Stopped | EngineEvent::LibrariesReset { .. } | EngineEvent::RunSkipped
        ) && (self.recovering_session || self.submitted_files.is_empty() || !matches!(event,
            EngineEvent::RunStarted { .. } | EngineEvent::LogChunk(_) | EngineEvent::IdeWarning(_)
            | EngineEvent::RunFinished { .. } | EngineEvent::RunCancelled { .. }
            | EngineEvent::RunFailed(_) | EngineEvent::RunConnectionLost(_)
        )) { return; }
        match event {
            EngineEvent::WorkspaceReady { info, libraries } => {
                self.clear_workspace_data(cx);
                self.resume_workspace(true);
                self.apply_libraries(libraries, cx);
                if self.auto_preload_catalog {
                    self.engine.query_sasautos();
                    if self.iom_slow_disk_accel {
                        self.engine.apply_io_tuning(true);
                    }
                    self.engine.load_completion_catalog(None);
                }
                if self.iom_connecting {
                    self.iom_connecting = false;
                    self.iom_error = None;
                    self.iom_error_from_engine = false;
                    self.iom_eg_profiles.clear();
                    self.iom_eg_notice = None;
                    if self.iom_open {
                        self.iom_open = false;
                        self.focus_active_editor(window, cx);
                    }
                }
                if self.status != EngineStatus::Running {
                    self.status = EngineStatus::Ready;
                    self.status_detail = info;
                }
            }
            EngineEvent::WorkspaceFailed(e) => {
                self.clear_workspace_data(cx);
                if let Ok(mut nav) = self.macro_nav.write() {
                    nav.clear_iom_sasautos();
                }
                self.status = EngineStatus::Failed(e.clone());
                self.status_detail = "SAS 工作区连接失败".to_string();
                self.push_error(format!("SAS 工作区连接失败: {e}"));
            }
            EngineEvent::AutoConnectingIom {
                host,
                port,
                local_error,
            } => {
                self.iom_connecting = true;
                self.iom_error = None;
                self.iom_error_from_engine = false;
                self.iom_eg_notice = None;
                self.status = EngineStatus::Connecting;
                self.status_detail = format!("本地 SAS 不可用，正在自动连接 IOM {host}:{port}...");
                let summary = local_error.lines().next().unwrap_or(&local_error).trim();
                self.push_log_lines(
                    LogKind::Note,
                    &format!(
                        "NOTE: [SASIDE] 本地 SAS 不可用（{summary}），正在使用已保存配置自动连接 IOM {host}:{port}..."
                    ),
                );
            }
            EngineEvent::ConnectFailed {
                error,
                still_connected,
            } => {
                self.iom_connecting = false;
                self.iom_error = Some(error.clone());
                self.iom_error_from_engine = true;
                if let Some(info) = still_connected {
                    self.resume_workspace(false);
                    self.status = EngineStatus::Ready;
                    self.status_detail = info;
                } else {
                    self.clear_workspace_data(cx);
                    if let Ok(mut nav) = self.macro_nav.write() {
                        nav.clear_iom_sasautos();
                    }
                    self.status = EngineStatus::Failed(error.clone());
                    self.status_detail = "SAS 工作区连接失败".to_string();
                }
                self.push_error(format!("SAS 工作区连接失败: {error}"));
                if !self.iom_open {
                    self.focus_active_editor(window, cx);
                }
            }
            EngineEvent::RunStarted { debug } => {
                // 与引擎同步失效：程序可能重绑库后异常退出，RunFailed 没有新映射。
                // 不改已冻结的批次，也不在开始前拒绝或跳过时清空别名。
                for lib in &mut self.libraries { lib.alias_group = None; }
                if let Some(item) = &mut self.submitted_batch {
                    item.monitor.started.get_or_insert_with(std::time::Instant::now);
                }
                let scope = self.next_running_scope();
                self.active_running_scope = Some(scope.clone());
                self.status = EngineStatus::Running;
                if self.stop_request.is_none() {
                    self.status_detail = "正在执行 SAS 程序...".to_string();
                }
                self.pending_rtf_checks.clear();
                if scope == self.active_output_scope {
                    self.fetching_output_file = None;
                    self.pending_rtf_preview = None;
                    self.converting_rtf_pdf = None;
                }
                self.log_stream = LogStreamParser::for_run(debug);
                self.run_log_lines = 0;
                // 同一文件重复提交时，只有最后一份提交与当前日志面板的快照对应。
                let latest = self.submitted_scopes.front() == Some(&scope)
                    && !self.submitted_scopes.iter().skip(1).any(|s| s == &scope);
                self.with_output_scope(scope, cx, |this, _| {
                    this.log_index.end_step();
                    if latest && let Some(source) = &mut this.log_index.source {
                        source.rows = this.log_lines.len()..usize::MAX;
                    }
                    this.listing_lines.clear();
                    this.output_files.clear();
                    this.summary = LogSummary::default();
                });
            }
            EngineEvent::IdeWarning(message) => {
                let scope = self
                    .active_running_scope
                    .clone()
                    .unwrap_or_else(|| self.active_output_scope.clone());
                self.with_output_scope(scope, cx, |this, _| {
                    this.push_log_lines(LogKind::IdeWarning, &message);
                });
            }
            EngineEvent::LogChunk(chunk) => {
                let scope = self
                    .active_running_scope
                    .clone()
                    .unwrap_or_else(|| self.next_running_scope());
                let lines = self.log_stream.push_chunk(&chunk);
                let summary = self.log_stream.summary();
                self.with_output_scope(scope, cx, |this, _| {
                    this.summary = summary;
                    if !lines.is_empty() {
                        this.run_log_lines += lines.len();
                        this.append_run_lines(lines);
                        this.follow_log();
                    }
                });
            }
            EngineEvent::OutputFiles(files) => {
                let scope = self
                    .active_running_scope
                    .clone()
                    .unwrap_or_else(|| self.next_running_scope());
                self.with_output_scope(scope, cx, |this, _| {
                    this.output_files = files;
                });
            }
            EngineEvent::RtfPageChecks(checks) => {
                self.pending_rtf_checks = checks;
            }
            EngineEvent::ProcCompareDetected(reqs) => {
                let origin = if let Some(item) = &self.submitted_batch {
                    let rel = item
                        .path
                        .strip_prefix(&self.workspace_dir)
                        .unwrap_or(&item.path)
                        .display()
                        .to_string();
                    crate::qc_summary::QcOrigin {
                        workspace_epoch: self.workspace_epoch,
                        session_epoch: self.session_epoch,
                        batch: Some(item.key.batch),
                        ordinal: Some(item.key.ordinal),
                        program_display: Some(rel),
                    }
                } else if let Some(Some(path)) = self.submitted_files.front() {
                    let rel = path
                        .strip_prefix(&self.workspace_dir)
                        .unwrap_or(path)
                        .display()
                        .to_string();
                    crate::qc_summary::QcOrigin {
                        workspace_epoch: self.workspace_epoch,
                        session_epoch: self.session_epoch,
                        batch: None,
                        ordinal: None,
                        program_display: Some(rel),
                    }
                } else {
                    crate::qc_summary::QcOrigin::manual(self.workspace_epoch, self.session_epoch)
                };
                for req in reqs.into_iter().take(3) {
                    self.open_diff_tab_with_origin(Some(req), Some(origin.clone()), window, cx);
                }
            }
            EngineEvent::OutputFileFetched { path, result } => {
                if self.fetching_output_file.as_deref() == Some(path.as_str()) {
                    self.fetching_output_file = None;
                }
                let for_preview = self.pending_rtf_preview.as_deref() == Some(path.as_str());
                if for_preview {
                    self.pending_rtf_preview = None;
                }
                match result {
                    Ok(local_path) if for_preview => {
                        self.open_rtf_preview_tab(local_path, path, window, cx);
                    }
                    Ok(local_path) => match crate::sas::com::open_with_default_app(&local_path) {
                        Ok(()) => {
                            self.status_detail =
                                format!("已打开输出文件：{}", local_path.display());
                        }
                        Err(e) => {
                            self.push_error(format!(
                                "无法打开输出文件 {}: {e}",
                                local_path.display()
                            ));
                        }
                    },
                    Err(e) => {
                        self.push_error(format!("获取远程输出文件失败 ({path}): {e}"));
                    }
                }
            }
            EngineEvent::RtfPdfConverted { path, result } => {
                if self.converting_rtf_pdf.as_deref() == Some(path.as_str()) {
                    self.converting_rtf_pdf = None;
                }
                match result {
                    Ok(local_path) => {
                        match crate::sas::com::open_with_default_app(&local_path) {
                            Ok(()) => {
                                self.status_detail =
                                    format!("已打开 PDF：{}", local_path.display());
                            }
                            Err(e) => {
                                self.push_error(format!(
                                    "无法打开转换后的 PDF {}: {e}",
                                    local_path.display()
                                ));
                            }
                        }
                    }
                    Err(e) => {
                        self.push_error(format!("RTF 转 PDF 失败 ({path}): {e}"));
                    }
                }
            }
            EngineEvent::RunFinished {
                log,
                listing,
                elapsed,
                datasets,
                libraries,
            } => {
                let scope = self
                    .active_running_scope
                    .take()
                    .unwrap_or_else(|| self.next_running_scope());
                let outcome = self.with_output_scope(scope, cx, |this, cx| {
                    this.last_elapsed_ms = Some(elapsed.as_millis());
                    if !log.is_empty() {
                        let lines = this.log_stream.push_chunk(&log);
                        this.run_log_lines += lines.len();
                        this.append_run_lines(lines);
                    }
                    let tail = this.log_stream.finish();
                    this.run_log_lines += tail.len();
                    this.append_run_lines(tail);
                    let summary = this.log_stream.summary();
                    let mut rtf_mismatch = false;
                    let rtf_checks = std::mem::take(&mut this.pending_rtf_checks);
                    if this.run_log_lines == 0 && rtf_checks.is_empty() {
                        this.log_lines.push(LogLine {
                            chklog: false,
                            kind: LogKind::Normal,
                            text: "（本次运行没有日志输出）".to_string(),
                        });
                    }
                    this.follow_log();
                    this.log_index.end_step();
                    let rtf_start = this.log_lines.len();
                    for check in rtf_checks {
                        match check.result {
                            Ok(count) if count.actual == count.planned => {
                                this.push_log_lines(
                                    LogKind::Note,
                                    &format!(
                                        "NOTE: [RTF页码] {} — 真实页码: {}，计划页码: {}（一致）",
                                        check.file_name, count.actual, count.planned
                                    ),
                                );
                            }
                            Ok(count) => {
                                rtf_mismatch = true;
                                this.push_log_lines(
                                    LogKind::IdeError,
                                    &format!(
                                        "ERROR: [RTF页码] {} — 真实页码: {}，计划页码: {}（页码不一致）",
                                        check.file_name, count.actual, count.planned
                                    ),
                                );
                            }
                            Err(err) => {
                                this.push_log_lines(
                                    LogKind::IdeWarning,
                                    &format!(
                                        "WARNING: [RTF页码] {} — 计算失败: {err}",
                                        check.file_name
                                    ),
                                );
                            }
                        }
                    }
                    if let Some(item) = &mut this.submitted_batch {
                        item.monitor.capture(&this.log_lines[rtf_start..]);
                    }
                    this.summary = summary;
                    this.log_stream = LogStreamParser::new();
                    this.run_log_lines = 0;
                    let prev_libs: HashSet<String> = this
                        .libraries
                        .iter()
                        .map(|l| l.name.to_ascii_uppercase())
                        .collect();
                    let mut incremental_libs: Vec<String> = vec!["WORK".to_string()];
                    if let Ok(ref list) = libraries {
                        for lib in list {
                            let up = lib.name.to_ascii_uppercase();
                            if !prev_libs.contains(&up) && !incremental_libs.contains(&up) {
                                incremental_libs.push(up);
                            }
                        }
                    }
                    if !this.resetting_libraries {
                        this.apply_libraries(libraries, cx);
                        this.dataset_selection = DatasetSelection::default();
                        match datasets {
                            Ok(datasets) => {
                                if let Ok(mut cat) = this.dataset_catalog.write() {
                                    for d in &datasets {
                                        cat.invalidate_dataset_columns(&d.lib, &d.name);
                                        let up = d.lib.to_ascii_uppercase();
                                        if !incremental_libs.contains(&up) {
                                            incremental_libs.push(up);
                                        }
                                    }
                                }
                                this.datasets = datasets;
                                // 记录运行时观察到的输出数据集（仅标记输出，不反推输入）
                                let run_path = this
                                    .submitted_batch
                                    .as_ref()
                                    .map(|b| b.path.clone())
                                    .or_else(|| {
                                        this.submitted_files.front().and_then(|o| o.clone())
                                    });
                                if let Some(path) = run_path {
                                    let updated: Vec<(String, String)> = this
                                        .datasets
                                        .iter()
                                        .filter(|d| d.updated)
                                        .map(|d| (d.lib.clone(), d.name.clone()))
                                        .collect();
                                    if !updated.is_empty() {
                                        this.lineage_index.record_runtime_outputs(
                                            this.workspace_epoch,
                                            this.session_epoch,
                                            &path,
                                            &updated,
                                        );
                                    }
                                }
                                this.refresh_open_dataset_tabs();
                            }
                            Err(e) => {
                                for d in &mut this.datasets {
                                    d.updated = false;
                                }
                                this.push_log_lines(
                                    LogKind::IdeWarning,
                                    &format!("[SASIDE] 刷新数据集列表失败：{e}"),
                                );
                            }
                        }
                        if this.auto_preload_catalog {
                            this.engine.load_completion_catalog(Some(incremental_libs));
                        }
                    }
                    if !listing.trim().is_empty() {
                        this.listing_lines =
                            collect_bounded_listing(&listing, this.live_listing_budget_bytes);
                    }
                    let issue = if summary.errors > 0 {
                        Some(RunIssue::Error)
                    } else if summary.warnings > 0 {
                        Some(RunIssue::Warning)
                    } else {
                        None
                    };
                    this.status_detail = match issue {
                        Some(RunIssue::Error) => format!(
                            "运行结束：{} 个错误，{} 个警告，用时 {} ms",
                            summary.errors, summary.warnings, elapsed.as_millis()
                        ),
                        Some(RunIssue::Warning) => format!(
                            "运行结束：{} 个警告，用时 {} ms", summary.warnings, elapsed.as_millis()
                        ),
                        None => format!("运行完成，用时 {} ms", elapsed.as_millis()),
                    };
                    // 页码不一致仍标记对应文件，但不增加 SAS 错误数。
                    if rtf_mismatch {
                        this.status_detail.push_str("；RTF 页码不一致");
                    }
                    BatchOutcome::Finished { summary, elapsed_ms: elapsed.as_millis(), rtf_mismatch }
                });
                if let Some(stop) = &mut self.stop_request {
                    self.status_detail.push_str("；停止请求未中断本次执行");
                    stop.result = Some(self.status_detail.clone());
                }
                self.finish_run(outcome, cx);
                if self.auto_preload_catalog {
                    self.engine.query_sasautos();
                }
            }
            EngineEvent::RunCancelled { listing, elapsed, reset, libraries } => {
                let scope = self.active_running_scope.take().unwrap_or_else(|| self.next_running_scope());
                let message = if reset { "停止等待超时，已重置 SAS 语言服务" } else { "SAS 已响应停止请求，任务已结束" };
                self.with_output_scope(scope, cx, |this, _| {
                    let tail = this.log_stream.finish();
                    this.append_run_lines(tail);
                    this.summary = this.log_stream.summary();
                    this.log_stream = LogStreamParser::new();
                    this.follow_log();
                    this.log_index.end_step();
                    this.run_log_lines = 0;
                    this.last_elapsed_ms = Some(elapsed.as_millis());
                    this.listing_lines =
                        collect_bounded_listing(&listing, this.live_listing_budget_bytes);
                    this.push_log_lines(LogKind::IdeWarning, &format!("[SASIDE] {message}，输出可能不完整"));
                    this.follow_log();
                });
                self.pending_rtf_checks.clear();
                if !self.resetting_libraries { self.apply_libraries(Ok(libraries), cx); }
                self.status_detail = message.into();
                if let Some(stop) = &mut self.stop_request { stop.result = Some(message.into()); }
                self.finish_run(BatchOutcome::Cancelled { elapsed_ms: elapsed.as_millis(), reset }, cx);
            }
            EngineEvent::RunSkipped => {
                if self.submitted_files.is_empty() { return; }
                if !self.recovering_session && !matches!(self.status, EngineStatus::Failed(_)) {
                    self.status_detail = "已跳过尚未执行的 SAS 程序".into();
                }
                self.finish_run(BatchOutcome::Skipped("引擎未执行"), cx);
            }
            EngineEvent::RunFailed(e) if self.active_running_scope.is_none() && !self.submitted_scopes.is_empty() => {
                // 引擎拒绝了队首，未进入 SAS。不要写入同一文件后续 F3 的面板或清除其源码快照。
                let scope = self.next_running_scope();
                let message: String = e.chars().take(256).collect();
                self.status_detail = message.clone();
                if !self.submitted_scopes.iter().skip(1).any(|s| s == &scope) {
                    self.with_output_scope(scope, cx, |this, _| {
                        this.log_index.source = None;
                        this.push_error(e);
                    });
                }
                if let Some(stop) = &mut self.stop_request { stop.result = Some(message.clone()); }
                self.finish_run(BatchOutcome::Failed(message), cx);
            }
            event @ (EngineEvent::RunFailed(_) | EngineEvent::RunConnectionLost(_)) => {
                let (e, lost) = match event {
                    EngineEvent::RunConnectionLost(e) => (e, true),
                    EngineEvent::RunFailed(e) => (e, false),
                    _ => unreachable!(),
                };
                let outcome = if lost { BatchOutcome::Unknown("连接中断，未重跑") }
                    else { BatchOutcome::Failed(e.chars().take(256).collect()) };
                if lost {
                    if self.submitted_files.is_empty() && self.active_running_scope.is_none() { return; }
                    self.engine.pause_session();
                    self.discard_pending_runs("连接中断");
                    let queued_reset = self.resetting_libraries;
                    self.clear_workspace_data(cx);
                    self.resetting_libraries = queued_reset;
                    self.status = EngineStatus::Failed(e.clone());
                }
                let scope = self
                    .active_running_scope
                    .take()
                    .unwrap_or_else(|| self.next_running_scope());
                self.with_output_scope(scope, cx, |this, _| {
                    let tail = this.log_stream.finish();
                    if !tail.is_empty() {
                        this.append_run_lines(tail);
                        this.follow_log();
                    }
                    this.log_stream = LogStreamParser::new();
                    this.run_log_lines = 0;
                    this.log_index.end_step();
                    this.status_detail = if lost { "SAS 连接异常，请重置逻辑库或重新连接" } else { "运行时出错" }.into();
                    this.push_error(e);
                });
                if let Some(stop) = &mut self.stop_request { stop.result = Some(self.status_detail.clone()); }
                self.finish_run(outcome, cx);
                if lost {
                    // 只重建同一引擎最后成功的连接，不再发送任何程序或切换本地/IOM 配置。
                    if !self.resetting_libraries && self.engine.reset_libraries().is_err() {
                        self.on_engine_event(EngineEvent::Stopped, window, cx);
                        return;
                    }
                    self.resetting_libraries = true;
                    self.recovering_session = true;
                    self.status = EngineStatus::Connecting;
                    self.status_detail = "SAS 连接异常，正在重建会话；执行结果未知，不会自动重跑程序".into();
                    self.push_log_lines(LogKind::IdeWarning, "[SASIDE] SAS 连接中断，执行结果未知，已取消排队程序。仅重建会话，不会自动重跑。");
                }
            }
            EngineEvent::DatasetLoaded {
                lib,
                name,
                filter,
                request_seq,
                result,
            } => {
                for tab in self.groups.iter_mut().flat_map(|g| g.tabs.iter_mut()) {
                    let TabContent::Dataset {
                        info,
                        status,
                        table,
                        applied_filter,
                        filter_error,
                        filter_loading,
                        filter_request_seq,
                        ..
                    } = &mut tab.content
                    else {
                        continue;
                    };
                    if !info.lib.eq_ignore_ascii_case(&lib)
                        || !info.name.eq_ignore_ascii_case(&name)
                    {
                        continue;
                    }
                    if request_seq != 0 && request_seq != *filter_request_seq {
                        continue;
                    }
                    match result {
                        Ok(payload) => {
                            if let Ok(mut cat) = self.dataset_catalog.write() {
                                if cat.columns_for(&lib, &name).is_none() {
                                    let cols = payload
                                        .columns
                                        .iter()
                                        .map(|c| crate::annotations::ColumnMeta {
                                            name: c.clone(),
                                            is_char: false,
                                            length: 0,
                                            format: String::new(),
                                        })
                                        .collect();
                                    cat.set_columns(&lib, &name, cols);
                                }
                            }
                            let loaded = payload.rows.len();
                            let truncated = payload.truncated;
                            let has_more_unknown_end =
                                truncated && (filter.is_some() || info.nobs <= loaded as u64);
                            let total_rows = if has_more_unknown_end {
                                loaded.saturating_add(crate::dataset_grid::DATASET_PAGE_SIZE)
                            } else {
                                info.nobs.max(loaded as u64) as usize
                            };
                            let page_ctx = DatasetPageCtx {
                                lib: lib.clone(),
                                name: name.clone(),
                                filter: filter.clone(),
                                request_seq: *filter_request_seq,
                                tx: self.engine.command_sender(),
                            };
                            let delegate = DatasetTable::from_virtual_page0(
                                payload,
                                total_rows,
                                has_more_unknown_end,
                                page_ctx,
                            );
                            table.update(cx, |state, cx| {
                                *state.delegate_mut() = delegate;
                                state.refresh(cx);
                            });
                            *status = DatasetStatus::Ready { loaded, truncated };
                            *applied_filter = filter.clone();
                            *filter_error = None;
                            *filter_loading = false;
                        }
                        Err(e) => {
                            *filter_loading = false;
                            if filter.is_some() && matches!(status, DatasetStatus::Ready { .. }) {
                                *filter_error = Some(e.clone());
                            } else {
                                *status = DatasetStatus::Error(e.clone());
                                if filter.is_some() {
                                    *filter_error = Some(e.clone());
                                }
                            }
                        }
                    }
                    // open_dataset 按库名和表名复用唯一标签，直接移交首屏数据。
                    break;
                }
            }
            EngineEvent::DatasetPageLoaded {
                lib,
                name,
                filter,
                offset,
                request_seq,
                result,
            } => {
                let mut warning_msg: Option<String> = None;
                for tab in self.groups.iter_mut().flat_map(|g| g.tabs.iter_mut()) {
                    let TabContent::Dataset {
                        info,
                        table,
                        applied_filter,
                        ..
                    } = &mut tab.content else { continue };
                    if !info.lib.eq_ignore_ascii_case(&lib) || !info.name.eq_ignore_ascii_case(&name)
                        || *applied_filter != filter { continue; }
                    // 筛选失败时仍保留原表，按实际展示的表代次（而非最后一次筛选请求）接收分页。
                    let d = table.read(cx).delegate();
                    if !d.pages.awaiting(offset) || !d.page_ctx.as_ref().is_some_and(|ctx| {
                        ctx.request_seq == request_seq && ctx.tx.same_session(&self.engine.command_sender())
                    }) { continue; }
                    table.update(cx, |state, cx| {
                        let d = state.delegate_mut();
                        match result {
                            Ok(page) => d.insert_virtual_page(offset, page.rows, page.has_more, page.total_rows),
                            Err(e) => {
                                d.clear_loading_page(offset);
                                warning_msg = Some(format!(
                                    "[SASIDE] 读取数据集分页失败 ({lib}.{name}, offset={offset}): {e}"
                                ));
                            }
                        }
                        // 快速滚动时槽位可能被旧请求占满，回执后优先补调最新视窗。
                        d.dispatch_needed_pages(false);
                        cx.notify();
                    });
                    break;
                }
                if let Some(msg) = warning_msg {
                    self.push_log_lines(LogKind::IdeWarning, &msg);
                }
            }
            EngineEvent::LibraryMappingChanged(result) => self.apply_libraries(result, cx),
            EngineEvent::LibrariesRefreshed(result) => {
                if self.refreshing_libraries {
                    self.refreshing_libraries = false;
                    let ok = result.is_ok();
                    self.apply_libraries(result, cx);
                    if ok && self.auto_preload_catalog {
                        self.engine.load_completion_catalog(None);
                    }
                }
            }
            EngineEvent::LibrariesReset {
                libraries,
                notice,
                reconnected,
            } => {
                if !self.resetting_libraries || !self.submitted_files.is_empty() { return; }
                let recovery = std::mem::take(&mut self.recovering_session);
                self.resetting_libraries = false;
                self.refreshing_libraries = false;
                self.cached_libs.clear();
                self.sasfile_pins.clear();
                self.fast_cache_busy = false;
                if reconnected && (!recovery || libraries.is_ok()) {
                    self.clear_workspace_data(cx);
                    self.resume_workspace(true);
                    if self.status != EngineStatus::Running {
                        self.status = EngineStatus::Ready;
                    }
                    let ok = libraries.is_ok();
                    self.apply_libraries(libraries, cx);
                    match notice {
                        Ok(msg) => {
                            let msg = if recovery { format!("{msg}；新会话不保留原 WORK，程序未重跑") } else { msg };
                            self.status_detail = msg.clone();
                            self.push_log_lines(LogKind::Note, &format!("NOTE: [SASIDE] {msg}"));
                        }
                        Err(e) => {
                            self.status_detail = e.clone();
                            self.push_log_lines(LogKind::IdeWarning, &format!("[SASIDE] {e}"));
                        }
                    }
                    if self.auto_preload_catalog {
                        self.engine.query_sasautos();
                        if self.iom_slow_disk_accel {
                            self.engine.apply_io_tuning(true);
                        }
                        if ok {
                            self.engine.load_completion_catalog(None);
                        }
                    }
                } else {
                    self.clear_workspace_data(cx);
                    if let Ok(mut nav) = self.macro_nav.write() {
                        nav.clear_iom_sasautos();
                    }
                    let err = libraries.err()
                        .or_else(|| notice.err())
                        .unwrap_or_else(|| "重连 SAS 服务器失败".to_string());
                    self.status = EngineStatus::Failed(err.clone());
                    self.status_detail = if recovery { "自动重连失败，请手动重置逻辑库或重新连接" } else { "重连 SAS 服务器失败" }.into();
                    self.library_error = Some(err.clone());
                    self.push_error(err);
                }
            }
            EngineEvent::LibraryMembers { lib, result } => {
                let key = lib.to_ascii_uppercase();
                let known_lib = self
                    .libraries
                    .iter()
                    .any(|l| l.name.eq_ignore_ascii_case(&key));
                if let Ok(ref list) = result {
                    if known_lib {
                        let names: Vec<String> = list.iter().map(|m| m.name.clone()).collect();
                        self.notify_diff_library_members(&key, &names, cx);
                    }
                }
                // 切换工作区或取消分配后，旧请求不应重新填充侧栏成员缓存。
                if !matches!(self.library_members.get(&key), Some(LibMembers::Loading)) {
                    return;
                }
                let members = match result {
                    Ok(members) => LibMembers::Ready(members),
                    Err(e) => {
                        self.push_log_lines(LogKind::IdeWarning, &format!("[SASIDE] 读取库 {key} 失败：{e}"));
                        LibMembers::Error(e)
                    }
                };
                self.library_members.insert(key, members);
            }
            EngineEvent::CompletionCatalogLoaded(result) => {
                if let Ok(groups) = result {
                    if let Ok(mut cat) = self.dataset_catalog.write() {
                        cat.set_bulk_members(groups);
                    }
                }
                return;
            }
            EngineEvent::DatasetColumnsLoaded { lib, name, result } => {
                let err = match result {
                    Ok(cols) => {
                        if let Ok(mut cat) = self.dataset_catalog.write() {
                            cat.set_columns(&lib, &name, cols.clone());
                        }
                        for tab in self.groups.iter().flat_map(|g| g.tabs.iter()) {
                            if let TabContent::TflBuilder(view) = &tab.content {
                                view.update(cx, |v, cx| v.set_dataset_columns(&lib, &name, cols.clone(), cx));
                            }
                        }
                        None
                    }
                    Err(e) => {
                        if let Ok(mut cat) = self.dataset_catalog.write() {
                            cat.invalidate_dataset_columns(&lib, &name);
                        }
                        Some(e)
                    }
                };
                if let Some(view) = self
                    .active_properties_view
                    .as_ref()
                    .and_then(WeakEntity::upgrade)
                {
                    view.update(cx, |v, cx| v.on_columns_loaded(&lib, &name, err, cx));
                }
                return;
            }
            EngineEvent::SasautosLoaded(result) => {
                if let Ok(info) = result {
                    if let Ok(mut nav) = self.macro_nav.write() {
                        nav.set_iom_sasautos(info.dirs, info.remote_files);
                    }
                }
                return;
            }
            EngineEvent::RemoteMacroFetched {
                seq,
                macro_name,
                remote_path,
                result,
            } => {
                if seq != self.macro_nav_seq { return; }
                let Some(jump) = self.macro_fetch.take() else { return };
                if !self.macro_jump_current(&jump, cx) {
                    self.clear_macro_progress();
                    cx.notify();
                    return;
                }
                match result {
                    Ok(source) => {
                        let task = cx.background_executor().spawn(async move {
                            let range = crate::macro_nav::find_macro_definitions(&source)
                                .into_iter()
                                .find(|d| d.name_lower.eq_ignore_ascii_case(&macro_name))
                                .map(|d| d.selection_range()).unwrap_or_default();
                            (source, range)
                        });
                        cx.spawn_in(window, async move |this, cx| {
                            let (source, range) = task.await;
                            let _ = this.update_in(cx, |this, window, cx| {
                                if this.macro_nav_seq != seq { return; }
                                if !this.macro_jump_current(&jump, cx) {
                                    this.clear_macro_progress();
                                    cx.notify();
                                    return;
                                }
                                this.record_nav_back(cx);
                                this.open_remote_macro_tab(remote_path, source, range, window, cx);
                            });
                        }).detach();
                    }
                    Err(e) => {
                        let msg = format!("读取远程宏 %{macro_name} 失败 ({remote_path}): {e}");
                        self.status_detail = msg.clone();
                        self.push_error(msg);
                    }
                }
            }
            EngineEvent::IoTuningApplied { enabled, result } => {
                match result {
                    Ok(()) => {
                        self.status_detail = if enabled {
                            "已启用慢盘 I/O 加速（bufsize=64k bufno=20 ibufsize=max ibufno=16）".into()
                        } else {
                            "已关闭慢盘 I/O 加速，恢复默认缓冲".into()
                        };
                    }
                    Err(e) => {
                        self.push_log_lines(
                            LogKind::IdeWarning,
                            &format!("[SASIDE] 慢盘 I/O 加速设置失败：{e}"),
                        );
                    }
                }
            }
            EngineEvent::FastCacheStatus {
                libraries,
                cached_libs,
                sasfile_pins,
                notice,
            } => {
                if let Some(result) = libraries { self.apply_libraries(result, cx); }
                self.cached_libs = cached_libs
                    .into_iter()
                    .map(|s| (s.lib.to_ascii_uppercase(), s))
                    .collect();
                self.sasfile_pins = sasfile_pins.into_iter().collect();
                self.fast_cache_busy = false;
                match notice {
                    Ok(msg) => {
                        self.status_detail = msg.clone();
                        self.push_log_lines(LogKind::Note, &format!("NOTE: [SASIDE] {msg}"));
                    }
                    Err(e) => {
                        self.status_detail = e.clone();
                        self.push_log_lines(LogKind::IdeWarning, &format!("[SASIDE] {e}"));
                    }
                }
            }
            EngineEvent::DiffLoaded { seq, req, result } => {
                if let Some(view) = self.pending_diff(seq, cx) {
                    view.update(cx, |v, cx| v.set_loaded(req, result, cx));
                }
            }
            EngineEvent::FullDiffProgress { seq, left, right } => {
                if let Some(view) = self.pending_diff(seq, cx) {
                    view.update(cx, |v, cx| v.set_full_progress(left, right, cx));
                }
            }
            EngineEvent::FullDiffLoaded { seq, result } => {
                if let Some(view) = self.pending_diff(seq, cx) {
                    view.update(cx, |v, cx| v.set_full_loaded(result, cx));
                }
            }
            EngineEvent::SocPtDataLoaded { seq, result } => {
                if let Some(view) = self.pending_tfl(seq, cx) {
                    view.update(cx, |v, cx| v.apply_socpt_data(seq, result, window, cx));
                }
            }
            EngineEvent::ShiftDataLoaded { seq, result } => {
                if let Some(view) = self.pending_tfl(seq, cx) {
                    view.update(cx, |v, cx| v.apply_shift_data(seq, result, window, cx));
                }
            }
            EngineEvent::ChgBaseDataLoaded { seq, result } => {
                if let Some(view) = self.pending_tfl(seq, cx) {
                    view.update(cx, |v, cx| v.apply_chg_base_data(seq, result, window, cx));
                }
            }
            EngineEvent::BaselineDataLoaded { seq, result } => {
                if let Some(view) = self.pending_tfl(seq, cx) {
                    view.update(cx, |v, cx| v.apply_baseline_data(seq, result, window, cx));
                }
            }
            EngineEvent::Stopped => {
                self.engine.pause_session();
                self.iom_connecting = false;
                self.recovering_session = false;
                self.clear_workspace_data(cx);
                self.status = EngineStatus::Failed("已停止".to_string());
                self.status_detail = "SAS 引擎已停止".to_string();
                self.stop_request = None;
                self.submitted_files.clear();
                self.submitted_scopes.clear();
                self.active_running_scope = None;
                self.discard_pending_runs("引擎已停止");
                let tail = self.log_stream.finish();
                if let Some(item) = &mut self.submitted_batch { item.monitor.capture(&tail); }
                self.log_stream = LogStreamParser::new();
                self.run_log_lines = 0;
                self.finish_submitted_batch(BatchOutcome::Unknown("引擎停止，未收到回执"));
            }
        }
        cx.notify();
    }

    fn clear_libraries_and_datasets(&mut self, cx: &mut Context<Self>) {
        self.refreshing_libraries = false;
        self.resetting_libraries = false;
        self.library_error = None;
        self.libraries.clear();
        self.expanded_libs.clear();
        self.library_members.clear();
        self.datasets.clear();
        self.dataset_selection = DatasetSelection::default();
        for out in self.saved_outputs.values_mut() {
            out.datasets.clear();
            out.dataset_selection = DatasetSelection::default();
        }
        self.saved_outputs.retain(|_, out| !out.is_empty());
        self.cached_libs.clear();
        self.sasfile_pins.clear();
        self.fast_cache_busy = false;
        // 同名库（特别是 WORK）在新会话或重置后可能完全不同。只移除数据集，保留编辑器、对比与 RTF 预览。
        let mut empty_groups = Vec::new();
        for group in &mut self.groups {
            if !group.tabs.iter().any(Tab::is_dataset) {
                continue;
            }
            let active = group.tabs.iter().take(group.active_tab).filter(|t| !t.is_dataset()).count();
            group.tabs.retain(|t| !t.is_dataset());
            group.active_tab = active.min(group.tabs.len().saturating_sub(1));
            if group.tabs.is_empty() {
                empty_groups.push(group.id);
            }
        }
        for id in empty_groups {
            self.remove_group(id);
        }
        self.reset_diff_tabs_for_workspace(cx);
        self.sync_output_scope_to_active_tab(cx);
    }

    fn can_reset_libraries(&self) -> bool {
        !self.refreshing_libraries && !self.resetting_libraries && !self.iom_connecting && match &self.stop_request {
            Some(stop) => stop.timed_out,
            None => self.submitted_files.is_empty()
                && matches!(self.status, EngineStatus::Ready | EngineStatus::Failed(_)),
        }
    }

    fn reset_libraries(&mut self, from_project_switch: bool, cx: &mut Context<Self>) {
        if self.resetting_libraries || (!from_project_switch && !self.can_reset_libraries()) { return; }
        self.lineage_index.clear_runtime_outputs();
        self.clear_libraries_and_datasets(cx);
        let can_reset = if from_project_switch {
            matches!(self.status, EngineStatus::Ready | EngineStatus::Running)
        } else {
            matches!(
                self.status,
                EngineStatus::Ready | EngineStatus::Running | EngineStatus::Failed(_)
            )
        };
        if can_reset {
            self.engine.pause_session();
            self.discard_pending_runs("重置会话");
            match self.engine.reset_libraries() {
                Ok(()) => {
                    self.resetting_libraries = true;
                    if self.status != EngineStatus::Running {
                        self.status = EngineStatus::Connecting;
                    }
                    if self.stop_request.is_some() {
                        self.status_detail = "重置逻辑库已排队，等待当前 SAS 调用返回".into();
                    } else if !from_project_switch {
                        self.status_detail = "正在重连 SAS 服务器并重置逻辑库…".into();
                    }
                }
                Err(e) => {
                    self.status = EngineStatus::Failed(e.clone());
                    self.apply_libraries(Err(e), cx);
                }
            }
        } else if !from_project_switch {
            self.library_error = Some("SAS 工作区尚未连接".into());
        }
        cx.notify();
    }

    fn resume_workspace(&mut self, new_workspace: bool) {
        // 未保存确认和整批快照读取都可能跨过会话轮换；不能在新会话提交旧批次。
        if new_workspace && (self.confirming_unsaved || self.pending_run_load.is_some() || !self.pending_runs.is_empty()) {
            self.discard_pending_runs("SAS 会话已切换");
        }
        if new_workspace {
            self.session_epoch = self.session_epoch.wrapping_add(1);
            self.lineage_index.clear_runtime_outputs();
            self.qc_export_notice = None;
            // 复用的空白对比页不继承旧会话的程序身份。已排入 defer 的事件仍携带原代际。
            for origin in self.qc_origins.values() {
                *origin.borrow_mut() = crate::qc_summary::QcOrigin::manual(self.workspace_epoch, self.session_epoch);
            }
        }
        self.engine.resume_session(new_workspace);
        // 切换失败时保留原目录，但暂停期间未能发出的补全请求必须允许重试。
        if !new_workspace && let Ok(mut catalog) = self.dataset_catalog.write() {
            catalog.clear_pending();
        }
        if let Ok(mut slot) = self.catalog_engine_tx.write() {
            *slot = self.engine.command_sender();
        }
    }

    fn clear_workspace_data(&mut self, cx: &mut Context<Self>) {
        self.clear_libraries_and_datasets(cx);
        self.cancel_macro_jump();
        self.nav_back_stack.retain(|loc| loc.remote_source.is_none());
        if let Ok(mut nav) = self.macro_nav.write() {
            nav.clear_iom_sasautos();
            for tab in self.groups.iter_mut().flat_map(|g| &mut g.tabs) {
                if tab.remote_source.take().is_some() {
                    nav.remove_open_tab(tab.nav_id);
                    tab.detached_remote = true;
                    tab.title = format!("{}（旧会话）", tab.title);
                }
            }
        }
        self.output_files.clear();
        for out in self.saved_outputs.values_mut() {
            out.output_files.clear();
        }
        self.saved_outputs.retain(|_, out| !out.is_empty());
        self.pending_rtf_checks.clear();
        self.fetching_output_file = None;
        self.pending_rtf_preview = None;
        self.converting_rtf_pdf = None;
    }

    fn apply_libraries(&mut self, result: Result<Vec<LibraryInfo>, String>, cx: &mut Context<Self>) {
        match result {
            Ok(libraries) => {
                self.library_error = None;
                self.libraries = libraries;
                self.expanded_libs.retain(|name| {
                    self.libraries.iter().any(|lib| lib.name.eq_ignore_ascii_case(name))
                });
                // LIBNAME 可重新指向其他目录；折叠库下次展开时也需要重新读取。
                self.library_members.clear();
                for lib in &self.expanded_libs {
                    self.library_members.insert(lib.clone(), LibMembers::request(&self.engine, lib));
                }
                self.sync_diff_tabs_libraries(cx);
            }
            Err(e) => {
                for lib in &mut self.libraries { lib.alias_group = None; }
                self.push_log_lines(LogKind::IdeWarning, &format!("[SASIDE] 刷新逻辑库失败：{e}"));
                self.library_error = Some(e);
            }
        }
    }

    fn toggle_library(&mut self, name: &str, cx: &mut Context<Self>) {
        let key = name.to_ascii_uppercase();
        if let Some(pos) = self.expanded_libs.iter().position(|l| l == &key) {
            self.expanded_libs.remove(pos);
        } else {
            self.expanded_libs.push(key.clone());
            if matches!(self.library_members.get(&key), None | Some(LibMembers::Error(_))) {
                let members = LibMembers::request(&self.engine, &key);
                self.library_members.insert(key, members);
            }
        }
        cx.notify();
    }

    fn library_rows(&self) -> Vec<LibraryRow> {
        let mut rows = Vec::new();
        for lib in &self.libraries {
            let key = lib.name.to_ascii_uppercase();
            let expanded = self.expanded_libs.iter().any(|l| l == &key);
            rows.push(LibraryRow::Library {
                name: lib.name.clone(),
                expanded,
            });
            if !expanded {
                continue;
            }
            match self.library_members.get(&key) {
                None | Some(LibMembers::Loading) => rows.push(LibraryRow::Hint {
                    text: "正在加载...".to_string(),
                }),
                Some(LibMembers::Error(e)) => rows.push(LibraryRow::Hint {
                    text: format!("加载失败: {e}"),
                }),
                Some(LibMembers::Ready(members)) => {
                    if members.is_empty() {
                        rows.push(LibraryRow::Hint {
                            text: "（空库）".to_string(),
                        });
                    } else {
                        for info in members {
                            rows.push(LibraryRow::Dataset { info: info.clone() });
                        }
                    }
                }
            }
        }
        rows
    }

    fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn group_index(&self, group_id: u64) -> Option<usize> {
        self.groups.iter().position(|g| g.id == group_id)
    }

    fn active_group_index(&self) -> Option<usize> {
        self.group_index(self.active_group_id)
            .or_else(|| if self.groups.is_empty() { None } else { Some(0) })
    }

    fn active_group(&self) -> Option<&EditorGroup> {
        self.active_group_index().map(|i| &self.groups[i])
    }

    fn active_tab(&self) -> Option<&Tab> {
        self.active_group().and_then(|g| g.tabs.get(g.active_tab))
    }

    fn ensure_active_group(&mut self) -> usize {
        if let Some(idx) = self.active_group_index() {
            self.active_group_id = self.groups[idx].id;
            return idx;
        }
        let id = self.alloc_id();
        self.groups.push(EditorGroup {
            id,
            tabs: Vec::new(),
            active_tab: 0,
        });
        self.layout = Some(LayoutNode::Group(id));
        self.active_group_id = id;
        self.groups.len() - 1
    }

    fn first_group_id(&self) -> Option<u64> {
        if let Some(root) = &self.layout {
            let id = layout_first_leaf(root);
            if self.group_index(id).is_some() {
                return Some(id);
            }
        }
        self.groups.first().map(|g| g.id)
    }

    fn remove_group(&mut self, group_id: u64) {
        if let Some(pos) = self.group_index(group_id) {
            self.groups.remove(pos);
        }
        if let Some(root) = self.layout.take() {
            self.layout = layout_remove_group(root, group_id);
        }
        if self.groups.is_empty() {
            self.layout = None;
            self.active_group_id = 0;
        } else if self.group_index(self.active_group_id).is_none() {
            self.active_group_id = self.first_group_id().unwrap_or(0);
        }
    }

    fn reset_editors(&mut self, cx: &mut App) {
        self.find.reset(cx);
        self.groups.clear();
        self.layout = None;
        self.active_group_id = 0;
        self.tab_drop_target = None;
        self.tab_drag_source = None;
        self.pending_external_paths = None;
        self.split_drag_active = None;
        if let Ok(mut nav) = self.macro_nav.write() {
            nav.clear_open_tabs();
        }
    }

    fn focus_tab_editor(
        &self,
        group_id: u64,
        tab_index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(group) = self.groups.iter().find(|g| g.id == group_id) else {
            return;
        };
        let Some(tab) = group.tabs.get(tab_index) else {
            return;
        };
        if let Some(editor) = tab.editor().cloned() {
            editor.update(cx, |state, cx| state.focus(window, cx));
        } else if let TabContent::Dataset { table, .. } = &tab.content {
            table.update(cx, |state, cx| {
                state.focus_handle(cx).focus(window, cx);
            });
        }
    }

    fn next_output_lru_seq(&mut self) -> u64 {
        self.output_lru_seq = self.output_lru_seq.wrapping_add(1);
        self.output_lru_seq
    }

    fn enforce_saved_outputs_budget(&mut self) -> usize {
        let mut protected: HashSet<ProgramScope> = self.submitted_scopes.iter().cloned().collect();
        protected.insert(self.active_output_scope.clone());
        if let Some(running) = &self.active_running_scope {
            protected.insert(running.clone());
        }
        let open_scopes: HashSet<ProgramScope> = self
            .groups
            .iter()
            .flat_map(|g| &g.tabs)
            .filter_map(tab_output_scope)
            .collect();
        let evicted = trim_saved_outputs(
            &mut self.saved_outputs,
            &protected,
            &open_scopes,
            self.saved_outputs_budget_bytes,
        );
        if evicted > 0 {
            self.batch_overview_rev = self.batch_overview_rev.wrapping_add(1);
        }
        evicted
    }

    fn take_live_output(&mut self) -> ProgramOutput {
        ProgramOutput {
            log_lines: std::mem::take(&mut self.log_lines),
            log_bytes: std::mem::take(&mut self.log_bytes),
            log_truncated: std::mem::take(&mut self.log_truncated),
            log_index: std::mem::take(&mut self.log_index),
            log_scroll: std::mem::replace(&mut self.log_scroll, UniformListScrollHandle::new()),
            log_selection: std::mem::take(&mut self.log_selection),
            log_jump: self.log_jump.take(),
            log_preview: self.log_preview.take(),
            log_goto_origin: std::mem::take(&mut self.log_goto_origin),
            summary: std::mem::take(&mut self.summary),
            listing_lines: std::mem::take(&mut self.listing_lines),
            output_files: std::mem::take(&mut self.output_files),
            datasets: std::mem::take(&mut self.datasets),
            dataset_selection: std::mem::take(&mut self.dataset_selection),
            last_elapsed_ms: self.last_elapsed_ms.take(),
            last_used_seq: 0,
        }
    }

    fn install_live_output(&mut self, out: ProgramOutput) {
        self.log_lines = out.log_lines;
        self.log_bytes = out.log_bytes;
        self.log_truncated = out.log_truncated;
        self.log_index = out.log_index;
        self.log_scroll = out.log_scroll;
        self.log_selection = out.log_selection;
        self.log_jump = out.log_jump;
        self.log_preview = out.log_preview;
        self.log_goto_origin = out.log_goto_origin;
        self.summary = out.summary;
        self.listing_lines = out.listing_lines;
        self.output_files = out.output_files;
        self.datasets = out.datasets;
        self.dataset_selection = out.dataset_selection;
        self.last_elapsed_ms = out.last_elapsed_ms;
    }

    fn swap_output_scope_raw(&mut self, target: ProgramScope) {
        if self.active_output_scope == target {
            return;
        }
        let outgoing_scope = std::mem::replace(&mut self.active_output_scope, target.clone());
        let mut outgoing = self.take_live_output();
        if !outgoing.is_empty() {
            outgoing.last_used_seq = self.next_output_lru_seq();
            self.saved_outputs.insert(outgoing_scope, outgoing);
        } else {
            self.saved_outputs.remove(&outgoing_scope);
        }
        let incoming = self.saved_outputs.remove(&target).unwrap_or_default();
        self.install_live_output(incoming);
        self.enforce_saved_outputs_budget();
    }

    fn switch_output_scope(&mut self, target: ProgramScope) {
        if self.active_output_scope == target {
            return;
        }
        self.log_selection.stop_drag();
        if self.goto_target == Some(FindTarget::Log) {
            self.cancel_goto();
        }
        self.swap_output_scope_raw(target);
        if self.find.target == Some(FindTarget::Log) {
            self.find.results = FindResults::compile(&self.find.query);
            self.find.results.append_log(&self.log_lines, &self.log_index);
        }
    }

    fn sync_output_scope_to_active_tab(&mut self, cx: &mut App) {
        self.reset_hidden_find(cx);
        if let Some(scope) = self.active_tab().and_then(tab_output_scope) {
            self.switch_output_scope(scope);
        } else if self.active_tab().is_none() {
            self.switch_output_scope(ProgramScope::Global);
        }
    }

    fn with_output_scope<R>(
        &mut self,
        target: ProgramScope,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut Self, &mut Context<Self>) -> R,
    ) -> R {
        if self.active_output_scope == target {
            return f(self, cx);
        }
        let saved_view = self.active_output_scope.clone();
        let prev_bg = self.in_background_output_scope;
        self.in_background_output_scope = true;
        self.swap_output_scope_raw(target);
        let res = f(self, cx);
        self.swap_output_scope_raw(saved_view);
        self.in_background_output_scope = prev_bg;
        res
    }

    fn next_running_scope(&self) -> ProgramScope {
        self.submitted_scopes
            .front()
            .cloned()
            .or_else(|| {
                self.submitted_files
                    .front()
                    .and_then(|o| o.as_ref())
                    .map(|p| ProgramScope::file(p))
            })
            .unwrap_or_else(|| self.active_output_scope.clone())
    }

    fn has_untitled_tab(&self, id: EntityId) -> bool {
        self.groups.iter().flat_map(|g| g.tabs.iter()).any(|t| {
            t.path.is_none() && t.editor().is_some_and(|e| e.entity_id() == id)
        })
    }

    fn migrate_output_scope(&mut self, old: &ProgramScope, new: &ProgramScope) {
        if old == new {
            return;
        }
        if self.active_output_scope == *old {
            self.saved_outputs.remove(new);
            self.active_output_scope = new.clone();
        } else if let Some(saved) = self.saved_outputs.remove(old) {
            self.saved_outputs.insert(new.clone(), saved);
        }
        if self.active_running_scope.as_ref() == Some(old) {
            self.active_running_scope = Some(new.clone());
        }
        for s in &mut self.submitted_scopes {
            if s == old {
                *s = new.clone();
            }
        }
    }

    fn activate_tab(
        &mut self,
        group_id: u64,
        tab_index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.activate_tab_with_focus(group_id, tab_index, true, window, cx);
    }

    fn activate_tab_with_focus(
        &mut self,
        group_id: u64,
        tab_index: usize,
        focus_editor: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(gi) = self.group_index(group_id) else {
            return;
        };
        if tab_index >= self.groups[gi].tabs.len() {
            return;
        }
        if self.active_group_id != group_id || self.groups[gi].active_tab != tab_index {
            self.cancel_macro_jump();
        }
        self.groups[gi].active_tab = tab_index;
        self.active_group_id = group_id;
        self.sync_output_scope_to_active_tab(cx);
        if self.active_tab().is_some_and(Tab::is_lineage) {
            self.flush_dirty_lineage_tabs(cx);
        }
        if focus_editor {
            self.focus_tab_editor(group_id, tab_index, window, cx);
        }
        self.check_visible_tabs_external_changes(window, cx);
        cx.notify();
    }

    fn take_tab(&mut self, group_id: u64, index: usize) -> Option<Tab> {
        let gi = self.group_index(group_id)?;
        if index >= self.groups[gi].tabs.len() {
            return None;
        }
        let tab = self.groups[gi].tabs.remove(index);
        {
            let g = &mut self.groups[gi];
            if index < g.active_tab {
                g.active_tab -= 1;
            }
            if g.active_tab >= g.tabs.len() {
                g.active_tab = g.tabs.len().saturating_sub(1);
            }
        }
        if self.groups[gi].tabs.is_empty() {
            self.remove_group(group_id);
        }
        Some(tab)
    }

    fn set_tab_drag_state(
        &mut self,
        source: Option<(u64, usize)>,
        target: Option<TabDropTarget>,
        cx: &mut Context<Self>,
    ) {
        if self.tab_drag_source != source || self.tab_drop_target != target {
            self.tab_drag_source = source;
            self.tab_drop_target = target;
            cx.notify();
        }
    }

    fn on_tab_drop(&mut self, drag: &TabDrag, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.tab_drop_target.take();
        self.tab_drag_source = None;
        if let Some(target) = target {
            self.apply_tab_drop(drag, target, window, cx);
        }
        cx.notify();
    }

    fn apply_tab_drop(
        &mut self,
        drag: &TabDrag,
        target: TabDropTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let src_gid = drag.group_id;
        let src_idx = drag.tab_index;
        let Some(src_gi) = self.group_index(src_gid) else {
            return;
        };
        if src_idx >= self.groups[src_gi].tabs.len() {
            return;
        }
        match target {
            TabDropTarget::TabBar { group_id, index } => {
                if self.group_index(group_id).is_none() {
                    return;
                }
                if group_id == src_gid {
                    let g = &mut self.groups[src_gi];
                    let tab = g.tabs.remove(src_idx);
                    let mut insert = if index > src_idx { index - 1 } else { index };
                    insert = insert.min(g.tabs.len());
                    g.tabs.insert(insert, tab);
                    g.active_tab = insert;
                    self.active_group_id = src_gid;
                    self.focus_tab_editor(src_gid, insert, window, cx);
                } else {
                    let Some(tab) = self.take_tab(src_gid, src_idx) else {
                        return;
                    };
                    let Some(tgi) = self.group_index(group_id) else {
                        return;
                    };
                    let g = &mut self.groups[tgi];
                    let insert = index.min(g.tabs.len());
                    g.tabs.insert(insert, tab);
                    g.active_tab = insert;
                    self.active_group_id = group_id;
                    self.focus_tab_editor(group_id, insert, window, cx);
                }
            }
            TabDropTarget::Center { group_id } => {
                if group_id == src_gid || self.group_index(group_id).is_none() {
                    return;
                }
                let Some(tab) = self.take_tab(src_gid, src_idx) else {
                    return;
                };
                let Some(tgi) = self.group_index(group_id) else {
                    return;
                };
                let g = &mut self.groups[tgi];
                g.tabs.push(tab);
                let idx = g.tabs.len() - 1;
                g.active_tab = idx;
                self.active_group_id = group_id;
                self.focus_tab_editor(group_id, idx, window, cx);
            }
            TabDropTarget::Split { group_id, side } => {
                if self.group_index(group_id).is_none() {
                    return;
                }
                if group_id == src_gid && self.groups[src_gi].tabs.len() <= 1 {
                    return;
                }
                let Some(tab) = self.take_tab(src_gid, src_idx) else {
                    return;
                };
                if self.group_index(group_id).is_none() {
                    return;
                }
                self.split_with_tab(group_id, side, tab);
                self.focus_active_editor(window, cx);
            }
        }
        self.sync_output_scope_to_active_tab(cx);
    }

    fn split_with_tab(&mut self, group_id: u64, side: DropSide, tab: Tab) {
        let new_id = self.alloc_id();
        let (dir, first, second) = match side {
            DropSide::Left => (SplitDir::Horizontal, new_id, group_id),
            DropSide::Right => (SplitDir::Horizontal, group_id, new_id),
            DropSide::Up => (SplitDir::Vertical, new_id, group_id),
            DropSide::Down => (SplitDir::Vertical, group_id, new_id),
        };
        let replacement = LayoutNode::Split {
            node_id: self.alloc_id(),
            dir,
            ratio: 0.5,
            first: Box::new(LayoutNode::Group(first)),
            second: Box::new(LayoutNode::Group(second)),
        };
        if let Some(root) = self.layout.as_mut()
            && layout_replace_group(root, group_id, replacement)
        {
            self.groups.push(EditorGroup { id: new_id, tabs: vec![tab], active_tab: 0 });
            self.active_group_id = new_id;
        } else {
            // 落点已消失时保留原布局和标签。
            let gi = self.ensure_active_group();
            let group = &mut self.groups[gi];
            group.tabs.push(tab);
            group.active_tab = group.tabs.len() - 1;
        }
    }

    fn on_split_drag_move(
        &mut self,
        node_id: u64,
        event: &DragMoveEvent<SplitDrag>,
        cx: &mut Context<Self>,
    ) {
        let drag = *event.drag(&**cx);
        if drag.node_id != node_id {
            return;
        }
        let Some(dir) = self
            .layout
            .as_ref()
            .and_then(|root| layout_split_dir(root, node_id))
        else {
            return;
        };
        let left = f32::from(event.bounds.left());
        let top = f32::from(event.bounds.top());
        let width = f32::from(event.bounds.size.width);
        let height = f32::from(event.bounds.size.height);
        let x = f32::from(event.event.position.x);
        let y = f32::from(event.event.position.y);
        let raw = match dir {
            SplitDir::Horizontal => {
                if width <= 1. {
                    return;
                }
                (x - left) / width
            }
            SplitDir::Vertical => {
                if height <= 1. {
                    return;
                }
                (y - top) / height
            }
        };
        let ratio = raw.clamp(0.15, 0.85);
        let mut changed = self.split_drag_active != Some(node_id);
        self.split_drag_active = Some(node_id);
        if let Some(root) = self.layout.as_mut() {
            if layout_set_ratio(root, node_id, ratio) {
                changed = true;
            }
        }
        if changed {
            cx.notify();
        }
    }

    fn reset_split_ratio(&mut self, node_id: u64, cx: &mut Context<Self>) {
        let mut changed = false;
        if let Some(root) = self.layout.as_mut() {
            changed = layout_set_ratio(root, node_id, 0.5);
        }
        if changed {
            cx.notify();
        }
    }

    fn new_editor(
        &self,
        text: String,
        sas: bool,
        nav_id: u64,
        doc_path: Arc<std::sync::RwLock<Option<PathBuf>>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<EditorState> {
        let catalog = self.dataset_catalog.clone();
        let snippets = self.snippets.clone();
        let tx_cell = self.catalog_engine_tx.clone();
        let macro_nav = self.macro_nav.clone();
        let weak_app = cx.entity().downgrade();
        cx.new(|cx| {
            let mut state = EditorState::new(window, cx)
                .searchable(false)
                .tab_size(input::TabSize {
                    tab_size: 4,
                    hard_tabs: true,
                })
                .default_value(text);
            if sas {
                state = state.language("sas");
                state.set_highlighter_factory(sas_highlighter_factory(), cx);
                let lsp = state.lsp_mut();
                lsp.completion_provider = Some(std::rc::Rc::new(
                    crate::completion::SasCompletionProvider::new(catalog, snippets, tx_cell),
                ));
                lsp.definition_provider = Some(std::rc::Rc::new(
                    crate::macro_nav::SasDefinitionProvider::new(
                        macro_nav.clone(),
                        nav_id,
                        doc_path.clone(),
                    ),
                ));
                lsp.hover_provider = Some(std::rc::Rc::new(
                    crate::macro_nav::SasHoverProvider::new(macro_nav.clone(), nav_id, doc_path),
                ));
                lsp.show_document = Some(std::rc::Rc::new(move |params, window, cx| {
                    if params.uri.scheme().map(|s| s.as_str()) != Some("saside") {
                        return false;
                    }
                    let Some(revision) = macro_nav.read().ok().and_then(|nav| nav.request_revision(nav_id)) else {
                        return false;
                    };
                    let params = params.clone();
                    let weak_app = weak_app.clone();
                    let handle = window.window_handle();
                    cx.defer(move |cx| {
                        let _ = handle.update(cx, |_, window, cx| {
                            let _ = weak_app.update(cx, |this, cx| {
                                if revision.strong_count() != 0 && this.active_tab().is_some_and(|t| t.nav_id == nav_id && !t.detached_remote) {
                                    this.handle_show_macro_document(params, window, cx);
                                }
                            });
                        });
                    });
                    true
                }));
                lsp.set_completion_highlighter(std::rc::Rc::new(
                    crate::completion::sas_completion_highlighter,
                ));
                lsp.completion_menu.max_width = px(400.);
            }
            state
        })
    }

    fn sync_tab_macro_index(
        &self,
        nav_id: u64,
        path: Option<&Path>,
        remote_source: Option<&str>,
        title: &str,
        text: &input::Rope,
    ) {
        if let Ok(mut nav) = self.macro_nav.write() {
            nav.upsert_open_tab(
                nav_id,
                path.map(Path::to_path_buf),
                remote_source.map(str::to_string),
                title.to_string(),
                text,
            );
        }
    }

    fn record_nav_back(&mut self, cx: &App) {
        let Some(tab) = self.active_tab() else {
            return;
        };
        let Some(editor) = tab.editor() else {
            return;
        };
        let pos = editor.read(cx).cursor_position();
        let loc = NavLocation {
            nav_id: tab.nav_id,
            path: tab.path.clone(),
            remote_source: tab.remote_source.clone(),
            line: pos.line,
            col: pos.character,
        };
        let same_as_top = self.nav_back_stack.last().is_some_and(|top| {
            top.nav_id == loc.nav_id && top.line == loc.line && top.col == loc.col
        });
        if !same_as_top {
            if self.nav_back_stack.len() >= 64 {
                self.nav_back_stack.remove(0);
            }
            self.nav_back_stack.push(loc);
        }
    }

    fn select_lsp_range_in_editor(
        editor: &Entity<EditorState>,
        range: lsp_types::Range,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use gpui_kit::base::input::RopeExt as _;
        editor.update(cx, |state, cx| {
            let start = state.text().position_to_offset(&range.start);
            let end = state.text().position_to_offset(&range.end);
            state.set_selected_range(start..end, cx);
            state.focus(window, cx);
        });
    }

    fn find_tab_by_nav_id(&self, nav_id: u64) -> Option<(u64, usize)> {
        self.groups.iter().find_map(|g| {
            g.tabs
                .iter()
                .position(|t| t.nav_id == nav_id)
                .map(|ti| (g.id, ti))
        })
    }

    fn find_tab_by_remote_source(&self, remote_path: &str) -> Option<(u64, usize)> {
        self.groups.iter().find_map(|g| {
            g.tabs
                .iter()
                .position(|t| t.remote_source.as_deref() == Some(remote_path))
                .map(|ti| (g.id, ti))
        })
    }

    fn clear_macro_progress(&mut self) {
        if self.status_detail.starts_with("正在读取远程宏 %") {
            self.status_detail = "已取消过期的远程宏跳转".into();
        }
    }

    fn cancel_macro_jump(&mut self) {
        self.clear_macro_progress();
        self.macro_fetch = None;
        self.macro_nav_seq = self.macro_nav_seq.wrapping_add(1);
    }

    fn begin_macro_jump(&mut self, cx: &App) -> Option<MacroJump> {
        self.cancel_macro_jump();
        let tab = self.active_tab().filter(|t| t.is_sas() && !t.detached_remote)?;
        Some(MacroJump {
            seq: self.macro_nav_seq,
            nav_id: tab.nav_id,
            cursor: tab.editor()?.read(cx).cursor(),
            revision: self.macro_nav.read().ok()?.request_revision(tab.nav_id)?,
        })
    }

    fn macro_jump_current(&self, jump: &MacroJump, cx: &App) -> bool {
        self.macro_nav_seq == jump.seq && jump.revision.strong_count() != 0
            && self.active_tab().is_some_and(|tab| tab.nav_id == jump.nav_id
                && !tab.detached_remote && tab.editor().is_some_and(|e| e.read(cx).cursor() == jump.cursor))
    }

    fn go_to_macro_definition(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(jump) = self.begin_macro_jump(cx) else { return };
        let Some(tab) = self.active_tab() else { return };
        let nav_id = jump.nav_id;
        let path = tab.path.clone();
        let Some(editor) = tab.editor() else { return };
        let text = editor.read(cx).text().clone();
        let offset = jump.cursor;
        let nav_state = self.macro_nav.clone();
        let pending = jump.revision.clone();
        let task = cx.background_executor().spawn(async move {
            if pending.strong_count() == 0 { return None; }
            let source = text.to_string();
            let mref = crate::macro_nav::extract_macro_ref_at(&source, offset, true)?;
            let results = crate::macro_nav::resolve_macro_definition(
                &nav_state, nav_id, path.as_deref(), &source, &mref.name_lower,
            );
            Some((mref.name, results))
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if !this.macro_jump_current(&jump, cx) {
                    return;
                }
                let Some((macro_name, results)) = result else {
                    this.status_detail = "光标处不是可导航的 SAS 宏调用".into();
                    cx.notify();
                    return;
                };
                if let Some(first) = results.first() {
                    this.navigate_to_resolved_macro(jump, &macro_name, first, window, cx);
                } else {
                    this.status_detail = format!("未找到宏 %{macro_name} 的定义");
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn navigate_to_resolved_macro(
        &mut self,
        jump: MacroJump,
        macro_name: &str,
        resolved: &crate::macro_nav::ResolvedMacro,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = resolved.target_selection_range();
        use crate::macro_nav::{NavUriTarget, ResolvedMacroTarget};
        let target = match &resolved.target {
            ResolvedMacroTarget::Current => NavUriTarget::Current,
            ResolvedMacroTarget::OpenTab { nav_id, .. } => NavUriTarget::OpenTab(*nav_id),
            ResolvedMacroTarget::LocalFile(p) => NavUriTarget::LocalFile(p.clone()),
            ResolvedMacroTarget::RemoteFile { macro_name, remote_path } => NavUriTarget::RemoteFile {
                macro_name: macro_name.clone(), remote_path: remote_path.clone(),
            },
        };
        let message = format!("已跳转到宏 %{macro_name} 定义（{}）", resolved.source_label);
        self.navigate_macro_target(jump, target, range, message, window, cx);
    }

    fn handle_show_macro_document(
        &mut self,
        params: lsp_types::ShowDocumentParams,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = crate::macro_nav::parse_nav_uri(&params.uri) else {
            return;
        };
        let Some(jump) = self.begin_macro_jump(cx) else { return };
        self.navigate_macro_target(jump, target, params.selection.unwrap_or_default(), "已跳转到宏定义".into(), window, cx);
    }

    fn navigate_macro_target(
        &mut self,
        jump: MacroJump,
        target: crate::macro_nav::NavUriTarget,
        range: lsp_types::Range,
        message: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::macro_nav::NavUriTarget;
        match target {
            NavUriTarget::Current => self.record_nav_back(cx),
            NavUriTarget::OpenTab(nav_id) => {
                let Some((gid, ti)) = self.find_tab_by_nav_id(nav_id) else { return };
                if !self.macro_nav.read().is_ok_and(|nav| nav.request_revision(nav_id).is_some()) { return; }
                self.record_nav_back(cx);
                self.activate_tab(gid, ti, window, cx);
            }
            NavUriTarget::LocalFile(path) => {
                let action = Box::new(move |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
                    if let Some(editor) = this.active_tab().and_then(Tab::editor).cloned() {
                        Self::select_lsp_range_in_editor(&editor, range, window, cx);
                        this.status_detail = message;
                        cx.notify();
                    }
                });
                self.open_paths_internal(&[path], None, None, Some(action), Some(OpenGuard::Macro(jump)), true, false, window, cx);
                return;
            }
            NavUriTarget::RemoteFile { macro_name, remote_path } => {
                // 已打开的远端文件由编辑器索引解析为 OpenTab；旧链接不能覆盖当前草稿。
                if self.find_tab_by_remote_source(&remote_path).is_some()
                    || !self.macro_nav.read().is_ok_and(|nav| nav.has_remote_file(&macro_name, &remote_path))
                {
                    self.status_detail = "宏源文件已变化，请重新跳转".into();
                } else {
                    self.status_detail = format!("正在读取远程宏 %{macro_name} 源文件…");
                    match self.engine.fetch_remote_macro_source(jump.seq, macro_name, remote_path) {
                        Ok(()) => self.macro_fetch = Some(jump),
                        Err(e) => {
                            self.status_detail = e.clone();
                            self.push_error(e);
                        }
                    }
                }
                cx.notify();
                return;
            }
        }
        if let Some(editor) = self.active_tab().and_then(Tab::editor).cloned() {
            Self::select_lsp_range_in_editor(&editor, range, window, cx);
            self.status_detail = message;
            cx.notify();
        }
    }

    fn open_remote_macro_tab(
        &mut self,
        remote_path: String,
        source: String,
        sel: lsp_types::Range,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.find_tab_by_remote_source(&remote_path).is_some() { return; }
        let file_name = remote_path
            .rsplit(['\\', '/'])
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or(&remote_path);
        let title = format!("{file_name} [远程]");
        self.push_tab_with_remote_focus(None, Some(remote_path.clone()), title, source, None, None, true, window, cx);
        if let Some(editor) = self.active_tab().and_then(Tab::editor).cloned() {
            Self::select_lsp_range_in_editor(&editor, sel, window, cx);
        }
        self.status_detail = format!("已打开远程宏源文件：{remote_path}");
        cx.notify();
    }

    fn navigate_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cancel_macro_jump();
        let Some(loc) = self.nav_back_stack.pop() else {
            return;
        };
        let target_pos = lsp_types::Position::new(loc.line, loc.col);
        let target_range = lsp_types::Range::new(target_pos, target_pos);
        if let Some((gid, ti)) = self.find_tab_by_nav_id(loc.nav_id) {
            self.activate_tab(gid, ti, window, cx);
            if let Some(editor) = self.active_tab().and_then(Tab::editor).cloned() {
                Self::select_lsp_range_in_editor(&editor, target_range, window, cx);
            }
            self.status_detail = "已返回上一位置".to_string();
            cx.notify();
            return;
        }
        if let Some(remote) = loc.remote_source.as_deref()
            && let Some((gid, ti)) = self.find_tab_by_remote_source(remote)
        {
            self.activate_tab(gid, ti, window, cx);
            if let Some(editor) = self.active_tab().and_then(Tab::editor).cloned() {
                Self::select_lsp_range_in_editor(&editor, target_range, window, cx);
            }
            self.status_detail = "已返回上一位置".to_string();
            cx.notify();
            return;
        }
        if let Some(path) = loc.path {
            let action = Box::new(
                move |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
                    if let Some(editor) = this.active_tab().and_then(Tab::editor).cloned() {
                        Self::select_lsp_range_in_editor(&editor, target_range, window, cx);
                    }
                    this.status_detail = "已返回上一位置".to_string();
                    cx.notify();
                },
            );
            self.open_paths_with(&[path], None, None, Some(action), window, cx);
        }
    }

    fn push_tab(
        &mut self,
        path: Option<PathBuf>,
        title: String,
        text: &str,
        target: Option<TabDropTarget>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.push_tab_with_remote(path, None, title, text, target, window, cx);
    }

    #[allow(clippy::too_many_arguments)]
    fn push_tab_with_remote(
        &mut self,
        path: Option<PathBuf>,
        remote_source: Option<String>,
        title: String,
        text: &str,
        target: Option<TabDropTarget>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.push_tab_with_remote_focus(
            path,
            remote_source,
            title,
            text.to_owned(),
            None,
            target,
            true,
            window,
            cx,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn push_tab_with_remote_focus(
        &mut self,
        path: Option<PathBuf>,
        remote_source: Option<String>,
        title: String,
        text: String,
        disk_stamp: Option<FileDiskStamp>,
        target: Option<TabDropTarget>,
        focus_editor: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let nav_id = self.alloc_id();
        let nav_path = Arc::new(std::sync::RwLock::new(path.clone()));
        let is_sas = path.as_deref().is_none_or(is_sas_path);
        let editor = self.new_editor(text, is_sas, nav_id, nav_path.clone(), window, cx);
        let bracket_marks = editor.update(cx, |state, cx| BracketMatchMarks {
            fill: state.create_range_decorations_collection(Vec::new(), cx),
            frame: state.create_range_decorations_collection(Vec::new(), cx),
            last_source: None,
            last_selection: None,
            last_is_sas: false,
            matched: None,
        });
        if is_sas {
            let text = editor.read(cx).text();
            self.sync_tab_macro_index(
                nav_id,
                path.as_deref(),
                remote_source.as_deref(),
                &title,
                text,
            );
            if remote_source.is_none() {
                self.lineage_dirty_tabs.insert(nav_id);
                if self.has_open_lineage_tab() {
                    self.schedule_lineage_tab_sync(nav_id, false, cx);
                }
            }
        }
        let sub = cx.subscribe(
            &editor,
            move |this: &mut IdeApp,
                  entity: Entity<EditorState>,
                  event: &InputEvent,
                  cx: &mut Context<IdeApp>| {
                if matches!(event, InputEvent::Change) {
                    let sync_info = this
                        .groups
                        .iter_mut()
                        .flat_map(|g| g.tabs.iter_mut())
                        .find(|t| {
                            t.editor()
                                .map(|e| e.entity_id() == entity.entity_id())
                                .unwrap_or(false)
                        })
                        .map(|tab| {
                            tab.edit_revision = tab.edit_revision.wrapping_add(1);
                            let became_dirty = !tab.dirty;
                            if became_dirty {
                                tab.dirty = true;
                            }
                            let macro_sync = (tab.is_sas() && !tab.detached_remote).then(|| {
                                (
                                    tab.nav_id,
                                    tab.path.clone(),
                                    tab.remote_source.clone(),
                                    tab.title.clone(),
                                )
                            });
                            (became_dirty, macro_sync)
                        });
                    if this.find.target == Some(FindTarget::Editor(entity.entity_id())) {
                        this.refresh_find(false, cx);
                    }
                    this.sync_editor_bracket_marks(entity.entity_id(), cx);
                    if let Some((became_dirty, macro_sync)) = sync_info {
                        if let Some((nid, p, rs, title)) = macro_sync {
                            let text = entity.read(cx).text();
                            this.sync_tab_macro_index(nid, p.as_deref(), rs.as_deref(), &title, text);
                            if rs.is_none() {
                                this.lineage_dirty_tabs.insert(nid);
                                if this.has_open_lineage_tab() {
                                    this.schedule_lineage_tab_sync(nid, true, cx);
                                }
                            }
                        }
                        if became_dirty {
                            cx.notify();
                        }
                    }
                }
            },
        );
        let cursor_sub = cx.observe(
            &editor,
            |this: &mut IdeApp, editor: Entity<EditorState>, cx: &mut Context<IdeApp>| {
                if this.find.target == Some(FindTarget::Editor(editor.entity_id()))
                    && this.find.track_selection(editor.read(cx).selected_range())
                {
                    this.paint_find_selection_mark(cx);
                    cx.notify();
                }
                let pos = editor.read(cx).cursor_position();
                let line = pos.line + 1;
                let col = pos.character + 1;
                let Some((gi, ti)) = this.groups.iter().enumerate().find_map(|(gi, g)| {
                    g.tabs
                        .iter()
                        .position(|t| {
                            t.editor()
                                .map(|e| e.entity_id() == editor.entity_id())
                                .unwrap_or(false)
                        })
                        .map(|ti| (gi, ti))
                }) else {
                    return;
                };
                let is_active =
                    this.active_group_index() == Some(gi) && this.groups[gi].active_tab == ti;
                let tab = &mut this.groups[gi].tabs[ti];
                if tab.cursor_line != line || tab.cursor_col != col {
                    tab.cursor_line = line;
                    tab.cursor_col = col;
                    if is_active {
                        cx.notify();
                    }
                }
                this.sync_tab_bracket_marks(gi, ti, cx);
            },
        );
        let tab = Tab {
            nav_id,
            nav_path,
            remote_source,
            path,
            title,
            dirty: false,
            edit_revision: 0,
            detached_remote: false,
            disk_stamp,
            external_change: None,
            ignored_external_stamp: None,
            content: TabContent::Editor(editor.clone()),
            cursor_line: 1,
            cursor_col: 1,
            bracket_marks: Some(bracket_marks),
            _sub: Some(sub),
            _cursor_sub: Some(cursor_sub),
        };
        if let Some(TabDropTarget::Split { group_id, side }) = target {
            self.split_with_tab(group_id, side, tab);
        } else {
            let (group_id, index) = match target {
                Some(TabDropTarget::TabBar { group_id, index }) => (group_id, Some(index)),
                Some(TabDropTarget::Center { group_id }) => (group_id, None),
                _ => (self.active_group_id, None),
            };
            let gi = self.group_index(group_id).unwrap_or_else(|| self.ensure_active_group());
            let group = &mut self.groups[gi];
            self.active_group_id = group.id;
            let end = group.tabs.len();
            group.active_tab = index.unwrap_or(end).min(end);
            group.tabs.insert(group.active_tab, tab);
        }
        self.sync_editor_bracket_marks(editor.entity_id(), cx);
        self.sync_output_scope_to_active_tab(cx);
        if self.active_tab().is_some_and(Tab::is_lineage) {
            self.flush_dirty_lineage_tabs(cx);
        }
        if focus_editor {
            editor.update(cx, |state, cx| state.focus(window, cx));
        }
        cx.notify();
    }

    fn open_path(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.open_paths(&[path], None, None, window, cx);
    }

    fn accepts_file_drop(&self) -> bool {
        self.theme_picker.is_none() && !self.search.replacing && !self.iom_open
            && !self.picker_open && !self.save_project_open && self.snippet_modal.is_none()
            && self.file_properties.is_none() && self.explorer_delete_modal.is_none()
            && !self.shortcuts_modal_open
            && self.column_stats_modal.is_none()
    }

    // GPUI 0.3 的 FileDrop 不会切换键盘输入模式。此时窗口内松开也会被判为
    // 未悬停，跳过 on_drop；只补交本窗口已收到的外部文件拖动。
    fn on_file_mouse_up_out(
        &mut self,
        event: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(paths) = self.pending_external_paths.take() else { return };
        let viewport = Bounds::new(Point::default(), window.viewport_size());
        if window.last_input_was_keyboard()
            && window.captured_hitbox().is_none()
            && viewport.contains(&event.position)
            && cx.has_active_drag()
        {
            self.on_file_drop(&paths, window, cx);
            // 阻止同一次松开继续冒泡；GPUI 在 MouseUp 派发结束时清除拖动。
            cx.stop_propagation();
        } else {
            self.set_tab_drag_state(None, None, cx);
        }
    }

    fn on_file_drop(&mut self, paths: &ExternalPaths, window: &mut Window, cx: &mut Context<Self>) {
        self.pending_external_paths = None;
        let target = self.tab_drop_target.take();
        if !self.accepts_file_drop() || window.has_active_prompt() {
            return;
        }
        // 侧栏、面板和标题栏上的文件也打开在当前组，不导入文件或切换项目。
        let target = target.unwrap_or(TabDropTarget::Center { group_id: self.active_group_id });
        self.open_paths(paths.paths(), Some(target), None, window, cx);
    }

    fn open_paths(
        &mut self,
        paths: &[PathBuf],
        target: Option<TabDropTarget>,
        fallback_text: Option<&'static str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_paths_with(paths, target, fallback_text, None, window, cx);
    }

    fn open_paths_with(
        &mut self,
        paths: &[PathBuf],
        target: Option<TabDropTarget>,
        fallback_text: Option<&'static str>,
        after_open: Option<Box<dyn FnOnce(&mut Self, &mut Window, &mut Context<Self>)>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_paths_internal(paths, target, fallback_text, after_open, None, true, false, window, cx);
    }

    fn open_explorer_file(
        &mut self,
        path: PathBuf,
        focus_editor: bool,
        fallback_to_default_app: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_paths_internal(
            &[path],
            None,
            None,
            None,
            None,
            focus_editor,
            fallback_to_default_app,
            window,
            cx,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn open_paths_internal(
        &mut self,
        paths: &[PathBuf],
        target: Option<TabDropTarget>,
        fallback_text: Option<&'static str>,
        after_open: Option<Box<dyn FnOnce(&mut Self, &mut Window, &mut Context<Self>)>>,
        guard: Option<OpenGuard>,
        focus_editor: bool,
        fallback_to_default_app: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if paths.is_empty() {
            if let Some(action) = after_open {
                action(self, window, cx);
            }
            return;
        }
        let paths = paths.to_vec();
        let workspace = self.workspace_dir.clone();
        let epoch = self.workspace_epoch;
        let next_id = self.next_id;
        let executor = cx.background_executor().clone();
        cx.spawn_in(window, async move |this, cx| {
            let mut target = target;
            let mut after_open = after_open;
            for raw in paths {
                let load_workspace = workspace.clone();
                let loaded = executor
                    .spawn(async move {
                        let path = std::path::absolute(&raw).unwrap_or(raw);
                        let path = workspace_file_path(&load_workspace, path);
                        if path.is_dir() {
                            return (path, Err(OpenPathLoadError::Directory));
                        }
                        match read_editor_text_with_stamp(&path) {
                            Ok((text, stamp)) => (path, Ok((text, stamp))),
                            Err(err) => (path, Err(err)),
                        }
                    })
                    .await;
                let (path, result) = loaded;
                let continue_open = this.update_in(cx, |this, window, cx| {
                    if this.workspace_epoch != epoch || this.workspace_dir != workspace
                        || (fallback_text.is_some() && this.next_id != next_id)
                    {
                        return false;
                    }
                    // 先校验再激活标签；打开后才检查会短暂显示另一轮的日志。
                    match &guard {
                        Some(OpenGuard::Macro(jump)) if !this.macro_jump_current(jump, cx) => return false,
                        Some(OpenGuard::BatchLog(key)) if !this.batch_log_available(*key, &path) => {
                            this.status_detail = "打开期间运行日志已变化，请重新选择".into();
                            cx.notify();
                            return false;
                        }
                        _ => {}
                    }
                    let key = path_key(&path.to_string_lossy());
                    if let Some((gid, ti)) = this.groups.iter().find_map(|g| {
                        g.tabs
                            .iter()
                            .position(|t| {
                                t.path
                                    .as_ref()
                                    .is_some_and(|p| path_key(&p.to_string_lossy()) == key)
                            })
                            .map(|ti| (g.id, ti))
                    }) {
                        if matches!(guard, Some(OpenGuard::Macro(_))) { this.record_nav_back(cx); }
                        this.activate_tab_with_focus(gid, ti, focus_editor, window, cx);
                        if let Some(action) = after_open.take() {
                            action(this, window, cx);
                        }
                        return true;
                    }
                    match result {
                        Err(OpenPathLoadError::Directory) => {
                            this.push_error(format!(
                                "已跳过文件夹 {}，请使用“打开文件夹”",
                                path.display()
                            ));
                            cx.notify();
                        }
                        Err(OpenPathLoadError::UnsupportedByEditor(error)) => {
                            if fallback_to_default_app {
                                this.explorer_focus.focus(window, cx);
                                this.open_explorer_with_default_app(&path, cx);
                            } else {
                                this.push_error(format!("无法读取 {}: {error}", path.display()));
                                cx.notify();
                            }
                        }
                        Err(OpenPathLoadError::Io(error)) => {
                            this.push_error(format!("无法读取 {}: {error}", path.display()));
                            cx.notify();
                        }
                        Ok((text, stamp)) => {
                            if matches!(guard, Some(OpenGuard::Macro(_))) { this.record_nav_back(cx); }
                            let title = file_title(&path);
                            this.push_tab_with_remote_focus(
                                Some(path),
                                None,
                                title,
                                text,
                                Some(stamp),
                                target,
                                focus_editor,
                                window,
                                cx,
                            );
                            // 首个可读的新文件才创建分屏；其余文件沿用落点，不受中途激活旧标签影响。
                            let group_id = this.active_group_id;
                            target = Some(match target {
                                Some(TabDropTarget::TabBar { index, .. }) => {
                                    TabDropTarget::TabBar {
                                        group_id,
                                        index: index + 1,
                                    }
                                }
                                _ => TabDropTarget::Center { group_id },
                            });
                            if let Some(action) = after_open.take() {
                                action(this, window, cx);
                            }
                        }
                    }
                    true
                });
                if !matches!(continue_open, Ok(true)) {
                    break;
                }
            }
            if let Some(sample) = fallback_text {
                let _ = this.update_in(cx, |this, window, cx| {
                    if this.workspace_epoch == epoch && this.workspace_dir == workspace
                        && this.next_id == next_id && this.active_tab().is_none()
                    {
                        this.new_untitled(Some(sample), window, cx);
                    }
                });
            }
        })
        .detach();
    }

    fn new_untitled(
        &mut self,
        sample: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = sample.unwrap_or("");
        let n = self
            .groups
            .iter()
            .flat_map(|g| g.tabs.iter())
            .filter(|t| t.is_editor() && t.path.is_none())
            .count()
            + 1;
        let title = if n == 1 {
            "未命名.sas".to_string()
        } else {
            format!("未命名{n}.sas")
        };
        self.push_tab(None, title, text, None, window, cx);
    }

    fn open_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dir = self.workspace_dir.clone();
        cx.spawn_in(window, async move |this, cx| {
            let Some(file) = rfd::AsyncFileDialog::new()
                .add_filter("SAS 程序", &["sas"])
                .add_filter("所有文件", &["*"])
                .set_directory(&dir)
                .pick_file()
                .await
            else {
                return;
            };
            let path = file.path().to_path_buf();
            let _ = this.update_in(cx, |this, window, cx| this.open_path(path, window, cx));
        })
        .detach();
    }

    fn open_folder_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dir = self.workspace_dir.clone();
        cx.spawn_in(window, async move |this, cx| {
            let Some(folder) = rfd::AsyncFileDialog::new()
                .set_directory(&dir)
                .pick_folder()
                .await
            else {
                return;
            };
            let raw = folder.path().to_string_lossy().into_owned();
            let _ = this.update_in(cx, |this, window, cx| {
                this.open_project_path(&raw, window, cx);
            });
        })
        .detach();
    }

    fn export_log_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.log_lines.is_empty() {
            return;
        }
        let bytes = export_log_bytes(&self.log_lines);
        let dir = self.workspace_dir.clone();
        let executor = cx.background_executor().clone();
        cx.spawn_in(window, async move |this, cx| {
            let Some(file) = rfd::AsyncFileDialog::new()
                .set_title("导出 SAS 日志")
                .add_filter("文本文件", &["txt"])
                .set_directory(&dir)
                .set_file_name("sas-log.txt")
                .save_file()
                .await
            else {
                return;
            };
            let mut path = file.path().to_path_buf();
            if path.extension().is_none() {
                path.set_extension("txt");
            }
            let write_path = path.clone();
            let result = executor
                .spawn(async move { std::fs::write(&write_path, bytes) })
                .await;
            let _ = this.update_in(cx, move |this, _window, cx| {
                match result {
                    Ok(()) => {
                        this.status_detail = format!("已导出 SAS 日志 {}", path.display());
                    }
                    Err(e) => {
                        this.push_error(format!("导出 SAS 日志失败: {e}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn save_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.search.replacing || self.confirming_unsaved || self.deleting_files() {
            return;
        }
        let Some(nav_id) = self.active_tab().map(|t| t.nav_id) else { return };
        if let Some(saving) = self.saving_tabs.get_mut(&nav_id) {
            // 合并重复 Ctrl+S，前一次完成后再取最新文本和磁盘基线。
            saving.repeat = true;
            return;
        }
        self.save_tab(nav_id, window, cx).detach();
    }

    fn save_tab(&mut self, nav_id: u64, window: &mut Window, cx: &mut Context<Self>) -> Task<bool> {
        let Some(tab) = self.groups.iter().flat_map(|g| &g.tabs).find(|t| t.nav_id == nav_id) else {
            return Task::ready(false);
        };
        let Some(editor) = tab.editor() else { return Task::ready(false) };
        let text = editor.read(cx).text().clone();
        self.save_snapshot(nav_id, tab.path.clone(), text, window, cx)
    }

    fn save_snapshot(
        &mut self,
        nav_id: u64,
        mut destination: Option<PathBuf>,
        text: input::Rope,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<bool> {
        let Some(tab) = self.groups.iter().flat_map(|g| &g.tabs).find(|t| t.nav_id == nav_id) else {
            return Task::ready(false);
        };
        if self.search.replacing || self.explorer_paths_busy || self.deleting_files()
            || self.saving_tabs.contains_key(&nav_id)
            || tab.external_change.as_ref().is_some_and(|c| c.syncing)
        {
            self.status_detail = "文件操作尚未完成，请稍后再保存".into();
            cx.notify();
            return Task::ready(false);
        }
        let original = tab.path.clone();
        // 编码属于编辑器快照。冲突确认只更新目标校验基线，不采用外部文件的编码。
        let encoding = source_encoding(tab.disk_stamp.as_ref());
        let mut expected = tab.disk_stamp.clone();
        let title = tab.title.clone();
        let dir = self.workspace_dir.clone();
        let settings_path = self.settings_path.clone();
        self.saving_tabs.insert(nav_id, SavingTab::default());
        let executor = cx.background_executor().clone();
        cx.spawn_in(window, async move |this, cx| {
            let saved = loop {
                let path = match destination.take() {
                    Some(path) => path,
                    None => {
                        let Some(path) = choose_save_path(&dir, &title).await else { break None };
                        expected = None;
                        path
                    }
                };
                let key = path_key(&path.to_string_lossy());
                let allowed = this.update_in(cx, |this, _, cx| {
                    let valid = this.groups.iter().flat_map(|g| &g.tabs)
                        .any(|t| t.nav_id == nav_id && t.path == original);
                    if !valid || this.search.replacing { return false; }
                    if this.saving_tabs.iter().any(|(&id, s)| id != nav_id && s.path_key.as_ref() == Some(&key))
                        || this.groups.iter().flat_map(|g| &g.tabs).any(|t| t.nav_id != nav_id
                            && t.is_editor() && t.path.as_ref().is_some_and(|p| path_key(&p.to_string_lossy()) == key))
                    {
                        this.push_error("该文件已在其他标签打开或正在保存，请选择其他路径".into());
                        cx.notify();
                        return false;
                    }
                    let Some(state) = this.saving_tabs.get_mut(&nav_id) else { return false };
                    state.path_key = Some(key);
                    true
                }).unwrap_or(false);
                if !allowed { break None; }
                let output = path.clone();
                let snapshot = text.clone();
                let base = expected.take();
                let workspace = dir.clone();
                let settings = settings_path.clone();
                let result = executor.spawn(async move {
                    let snapshot = snapshot.to_string();
                    let _lock = crate::projects::guard_config_edit(&output, &settings, &snapshot)
                        .map_err(std::io::Error::other)?;
                    let stamp = write_editor_checked(&output, &snapshot, encoding, base.as_ref())?;
                    Ok::<_, SaveError>((workspace_file_path(&workspace, output), stamp))
                }).await;
                match result {
                    Ok((normalized, stamp)) => break Some((path, normalized, stamp)),
                    Err(SaveError::Io(err)) => {
                        let _ = this.update(cx, |this, cx| {
                            this.push_error(format!("保存 {} 失败: {err}", path.display()));
                            cx.notify();
                        });
                        break None;
                    }
                    Err(SaveError::Conflict(current)) => {
                        let Ok(answer) = this.update_in(cx, |_, window, cx| {
                            window.prompt(PromptLevel::Warning, "磁盘文件已变化，是否保留本地编辑？",
                                Some(&path.to_string_lossy()), &[
                                    PromptButton::Ok("另存为".into()),
                                    PromptButton::Other(if current.is_some() { "覆盖磁盘文件" } else { "重新创建" }.into()),
                                    PromptButton::Cancel("取消".into()),
                                ], cx)
                        }) else { break None };
                        match answer.await {
                            Ok(0) => continue,
                            Ok(1) => {
                                // 用户只授权覆盖刚确认的版本；再次变动时重新询问。
                                destination = Some(path);
                                expected = current;
                            }
                            _ => break None,
                        }
                    }
                }
            };
            let follow_up = this.update_in(cx, |this, window, cx| {
                let repeat = this.saving_tabs.remove(&nav_id).is_some_and(|s| s.repeat);
                cx.notify();
                let Some((path, normalized, stamp)) = saved else { return Task::ready(false) };
                let Some(tab) = this.groups.iter_mut().flat_map(|g| &mut g.tabs)
                    .find(|t| t.nav_id == nav_id && t.path == original) else { return Task::ready(false) };
                let old_scope = tab_output_scope(tab);
                let was_sas = tab.is_sas();
                let unchanged = tab.editor().is_some_and(|e| e.read(cx).text() == &text);
                tab.dirty = !unchanged;
                tab.path = Some(normalized.clone());
                tab.remote_source = None;
                tab.detached_remote = false;
                tab.title = file_title(&path);
                tab.disk_stamp = Some(stamp);
                tab.external_change = None;
                tab.ignored_external_stamp = None;
                if let Ok(mut np) = tab.nav_path.write() { *np = Some(normalized.clone()); }
                let new_scope = tab_output_scope(tab);
                if let Some(ProgramScope::Untitled(eid)) = &old_scope
                    && let Some(issue) = this.untitled_run_issues.remove(eid)
                    && tab.is_sas()
                {
                    this.run_issues.insert(normalized.clone(), issue);
                }
                if let Ok(mut nav) = this.macro_nav.write() {
                    if tab.is_sas() && let Some(editor) = tab.editor() {
                        nav.invalidate_file(&normalized);
                        nav.upsert_open_tab(nav_id, Some(normalized.clone()), None, tab.title.clone(), editor.read(cx).text());
                    } else {
                        nav.remove_open_tab(nav_id);
                    }
                }
                if tab.is_sas() && let Some(editor) = tab.editor() {
                    let saved_text = editor.read(cx).text().to_string();
                    let tab_title = tab.title.clone();
                    let ws_dir = this.workspace_dir.clone();
                    if let Some(old_p) = &original
                        && old_p != &path
                    {
                        this.lineage_index.remove_open_tab(nav_id, Some(old_p.as_path()));
                    }
                    let parsed = crate::lineage::parse_open_tab_lineage(
                        nav_id,
                        Some(&normalized),
                        &tab_title,
                        &saved_text,
                        &ws_dir,
                    );
                    this.lineage_index.update_disk_file(&normalized, &saved_text);
                    this.lineage_index.upsert_parsed_open_tab(nav_id, parsed);
                    this.lineage_dirty_tabs.remove(&nav_id);
                    this.lineage_tab_sync_tasks.remove(&nav_id);
                } else {
                    this.lineage_index.remove_open_tab(nav_id, original.as_deref());
                    this.lineage_dirty_tabs.remove(&nav_id);
                    this.lineage_tab_sync_tasks.remove(&nav_id);
                }
                let bracket_sync = (was_sas != tab.is_sas())
                    .then(|| tab.editor().map(Entity::entity_id))
                    .flatten();
                if was_sas != tab.is_sas() && tab.editor().is_some_and(|e|
                    this.find.target == Some(FindTarget::Editor(e.entity_id())))
                {
                    this.refresh_find(false, cx);
                }
                if let Some(id) = bracket_sync {
                    this.sync_editor_bracket_marks(id, cx);
                }
                if let (Some(old), Some(new)) = (old_scope, new_scope) {
                    this.migrate_output_scope(&old, &new);
                }
                if original.as_ref() != Some(&path) { this.refresh_files(cx); }
                this.status_detail = format!("已保存 {}", path.display());
                this.maybe_reload_config_after_save(&path, cx);
                if repeat && !unchanged { this.save_tab(nav_id, window, cx) } else { Task::ready(unchanged) }
            });
            match follow_up {
                Ok(task) => task.await,
                Err(_) => false,
            }
        })
    }

    fn deleting_files(&self) -> bool {
        self.explorer_delete_modal.as_ref().is_some_and(|m| m.busy)
    }

    fn file_operation_busy(&self) -> bool {
        self.search.replacing || self.deleting_files() || self.explorer_paths_busy || !self.saving_tabs.is_empty()
            || self.groups.iter().flat_map(|g| &g.tabs)
                .any(|t| t.external_change.as_ref().is_some_and(|c| c.syncing))
    }

    // target 为 None 时保护整个窗口。只记录版本，不复制所有编辑器的文本。
    fn confirm_unsaved(
        &mut self,
        target: Option<u64>,
        action: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
        proceed: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        if self.confirming_unsaved { return; }
        if self.file_operation_busy() {
            self.status_detail = format!("文件操作尚未完成，请稍后再{action}");
            cx.notify();
            return;
        }
        let dirty: Vec<_> = self.groups.iter().flat_map(|g| &g.tabs)
            .filter(|t| t.dirty && target.is_none_or(|id| id == t.nav_id))
            .collect();
        if dirty.is_empty() {
            proceed(self, window, cx);
            return;
        }
        let versions: Vec<_> = dirty.iter().map(|t| (t.nav_id, t.edit_revision)).collect();
        let names = dirty.iter().take(6).map(|t| t.path.as_ref()
            .map(|p| p.display().to_string()).unwrap_or_else(|| t.title.clone()))
            .collect::<Vec<_>>().join("\n");
        let detail = if dirty.len() > 6 { format!("{names}\n…共 {} 个文件", dirty.len()) } else { names };
        let save = if dirty.len() == 1 { "保存" } else { "全部保存" };
        self.confirming_unsaved = true;
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!("{action}前是否保存修改？"),
            Some(&detail),
            &[
                PromptButton::Ok(save.into()),
                PromptButton::Other("不保存".into()),
                PromptButton::Cancel("取消".into()),
            ],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let answer = answer.await;
            let save = matches!(answer, Ok(0));
            let mut approved = matches!(answer, Ok(0 | 1));
            if save {
                for &(id, revision) in &versions {
                    let task = this.update_in(cx, |this, window, cx| {
                        if !this.groups.iter().flat_map(|g| &g.tabs)
                            .any(|t| t.nav_id == id && t.edit_revision == revision)
                        {
                            return Task::ready(false);
                        }
                        this.save_tab(id, window, cx)
                    });
                    let Ok(task) = task else { return };
                    if !task.await {
                        approved = false;
                        break;
                    }
                }
            }
            let _ = this.update_in(cx, |this, window, cx| {
                this.confirming_unsaved = false;
                if !approved || this.file_operation_busy() { return; }
                // 保存期间可能又改了已保存的文件；放弃也只针对提示时的版本。
                if this.groups.iter().flat_map(|g| &g.tabs).any(|t| {
                    t.dirty && target.is_none_or(|id| id == t.nav_id)
                        && (save || !versions.contains(&(t.nav_id, t.edit_revision)))
                }) {
                    this.status_detail = "确认期间有新的编辑，操作已取消".into();
                    cx.notify();
                    return;
                }
                proceed(this, window, cx);
            });
        }).detach();
    }

    fn request_close_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.confirm_unsaved(None, "关闭窗口", window, cx, |this, window, cx| {
            this.finish_exit(None, window, cx);
        });
    }

    fn finish_exit(&mut self, update: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(wait) = self.workspace_saving.clone() else {
            if let Some(path) = update {
                self.apply_confirmed_update(path, cx);
            } else {
                window.remove_window();
            }
            return;
        };
        let approved: HashSet<_> = self.groups.iter().flat_map(|g| &g.tabs)
            .filter(|t| t.dirty).map(|t| (t.nav_id, t.edit_revision)).collect();
        self.confirming_unsaved = true;
        cx.spawn_in(window, async move |this, cx| {
            let _ = wait.recv().await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.confirming_unsaved = false;
                if this.file_operation_busy() || this.groups.iter().flat_map(|g| &g.tabs)
                    .any(|t| t.dirty && !approved.contains(&(t.nav_id, t.edit_revision)))
                {
                    this.status_detail = "等待保存期间文件有变化，已取消退出".into();
                    cx.notify();
                    return;
                }
                this.finish_exit(update, window, cx);
            });
        }).detach();
    }

    fn close_tab(
        &mut self,
        group_id: u64,
        idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(gi) = self.group_index(group_id) else { return };
        let Some(tab) = self.groups[gi].tabs.get(idx) else { return };
        let id = tab.nav_id;
        self.confirm_unsaved(Some(id), "关闭标签", window, cx, move |this, window, cx| {
            this.close_confirmed_tab(id, window, cx);
        });
    }

    fn close_confirmed_tab(&mut self, closed_nav_id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some((group_id, idx)) = self.find_tab_by_nav_id(closed_nav_id) else { return };
        let Some(gi) = self.group_index(group_id) else { return };
        let closed_scope = tab_output_scope(&self.groups[gi].tabs[idx]);
        let closed_lineage_path = (self.groups[gi].tabs[idx].is_sas()
            && !self.groups[gi].tabs[idx].detached_remote)
            .then(|| self.groups[gi].tabs[idx].path.clone());
        if let TabContent::Diff(view) = &self.groups[gi].tabs[idx].content {
            view.update(cx, |v, cx| v.reset_for_new_workspace(cx));
        }
        self.qc_origins.remove(&closed_nav_id);
        self.groups[gi].tabs.remove(idx);
        if let Ok(mut nav) = self.macro_nav.write() {
            nav.remove_open_tab(closed_nav_id);
        }
        self.lineage_dirty_tabs.remove(&closed_nav_id);
        self.lineage_tab_sync_tasks.remove(&closed_nav_id);
        if let Some(path_opt) = closed_lineage_path {
            self.lineage_index
                .remove_open_tab(closed_nav_id, path_opt.as_deref());
        }
        {
            let g = &mut self.groups[gi];
            if idx < g.active_tab {
                g.active_tab -= 1;
            }
            if g.active_tab >= g.tabs.len() {
                g.active_tab = g.tabs.len().saturating_sub(1);
            }
        }
        if self.groups[gi].tabs.is_empty() {
            self.remove_group(group_id);
        }
        if let Some(ProgramScope::Untitled(eid)) = closed_scope {
            let scope = ProgramScope::Untitled(eid);
            let in_flight = self.active_running_scope.as_ref() == Some(&scope)
                || self.submitted_scopes.contains(&scope);
            if !in_flight {
                self.untitled_run_issues.remove(&eid);
                if self.active_output_scope == scope {
                    let _ = self.take_live_output();
                    self.active_output_scope = ProgramScope::Global;
                } else {
                    self.saved_outputs.remove(&scope);
                }
            }
        }
        self.sync_output_scope_to_active_tab(cx);
        self.enforce_saved_outputs_budget();
        self.focus_active_editor(window, cx);
        self.check_visible_tabs_external_changes(window, cx);
        cx.notify();
    }

    fn spawn_external_change_poller(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let executor = cx.background_executor().clone();
        cx.spawn_in(window, async move |this, cx| loop {
            executor.timer(std::time::Duration::from_millis(1500)).await;
            let ok = this.update_in(cx, |this, window, cx| {
                if window.is_window_active() {
                    this.check_visible_tabs_external_changes(window, cx);
                }
            });
            if ok.is_err() {
                break;
            }
        })
        .detach();
    }

    fn check_visible_tabs_external_changes(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.search.replacing {
            return;
        }
        if self.external_check_in_flight {
            self.pending_external_recheck = true;
            return;
        }
        let mut targets: Vec<(u64, PathBuf, FileDiskStamp)> = Vec::new();
        for group in &self.groups {
            let Some(tab) = group.tabs.get(group.active_tab) else {
                continue;
            };
            if !tab.is_editor()
                || self.saving_tabs.contains_key(&tab.nav_id)
                || tab.external_change.as_ref().is_some_and(|c| c.syncing)
            {
                continue;
            }
            let (Some(path), Some(disk_stamp)) = (tab.path.clone(), tab.disk_stamp.clone()) else {
                continue;
            };
            let latest_seen = tab
                .external_change
                .as_ref()
                .map(|c| c.stamp.clone())
                .or_else(|| tab.ignored_external_stamp.clone())
                .unwrap_or(disk_stamp);
            targets.push((tab.nav_id, path, latest_seen));
        }
        if targets.is_empty() {
            return;
        }
        self.external_check_in_flight = true;
        self.pending_external_recheck = false;
        self.external_check_seq = self.external_check_seq.wrapping_add(1);
        let seq = self.external_check_seq;
        let executor = cx.background_executor().clone();
        cx.spawn_in(window, async move |this, cx| {
            let updates = executor
                .spawn(async move {
                    let mut out = Vec::new();
                    for (nav_id, path, latest_seen) in targets {
                        if let Some(stamp) = probe_disk_stamp(&path, &latest_seen) {
                            out.push((nav_id, path, stamp));
                        }
                    }
                    out
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.external_check_seq != seq {
                    return;
                }
                this.external_check_in_flight = false;
                let mut changed = false;
                for (nav_id, probed_path, new_stamp) in updates {
                    if this.saving_tabs.contains_key(&nav_id) {
                        continue;
                    }
                    let probed_key = path_key(&probed_path.to_string_lossy());
                    let Some(tab) = this
                        .groups
                        .iter_mut()
                        .flat_map(|g| g.tabs.iter_mut())
                        .find(|t| t.nav_id == nav_id)
                    else {
                        continue;
                    };
                    if tab.external_change.as_ref().is_some_and(|c| c.syncing)
                        || tab
                            .path
                            .as_ref()
                            .is_none_or(|p| path_key(&p.to_string_lossy()) != probed_key)
                    {
                        continue;
                    }
                    let Some(known) = tab.disk_stamp.as_ref() else {
                        continue;
                    };
                    if new_stamp.len == known.len && new_stamp.content_crc32 == known.content_crc32 {
                        tab.disk_stamp = Some(FileDiskStamp { encoding: known.encoding, ..new_stamp });
                        if tab.external_change.take().is_some() {
                            changed = true;
                        }
                        tab.ignored_external_stamp = None;
                    } else if tab
                        .ignored_external_stamp
                        .as_ref()
                        .is_some_and(|ig| ig.content_crc32 == new_stamp.content_crc32)
                    {
                        tab.ignored_external_stamp = Some(new_stamp);
                        if tab.external_change.take().is_some() {
                            changed = true;
                        }
                    } else {
                        match &mut tab.external_change {
                            Some(existing)
                                if existing.stamp.content_crc32 == new_stamp.content_crc32 =>
                            {
                                existing.stamp = new_stamp;
                            }
                            _ => {
                                tab.external_change = Some(ExternalFileChange {
                                    stamp: new_stamp,
                                    syncing: false,
                                });
                                changed = true;
                            }
                        }
                    }
                }
                if changed {
                    cx.notify();
                }
                if std::mem::take(&mut this.pending_external_recheck) {
                    this.check_visible_tabs_external_changes(window, cx);
                }
            });
        })
        .detach();
    }

    fn sync_tab_from_disk(&mut self, nav_id: u64, window: &mut Window, cx: &mut Context<Self>) {
        if self.search.replacing || self.saving_tabs.contains_key(&nav_id)
            || self.confirming_unsaved || self.deleting_files() || self.explorer_paths_busy
        {
            self.status_detail = "文件操作尚未完成，请稍后再同步".into();
            cx.notify();
            return;
        }
        let Some(tab) = self
            .groups
            .iter_mut()
            .flat_map(|g| g.tabs.iter_mut())
            .find(|t| t.nav_id == nav_id)
        else {
            return;
        };
        if tab.external_change.as_ref().is_some_and(|c| c.syncing) {
            return;
        }
        let Some(path) = tab.path.clone() else {
            return;
        };
        let Some(editor) = tab.editor() else { return };
        let before = editor.read(cx).text().clone();
        let Some(change) = tab.external_change.as_mut() else { return };
        change.syncing = true;
        cx.notify();
        let executor = cx.background_executor().clone();
        cx.spawn_in(window, async move |this, cx| {
            let load_path = path.clone();
            let result = executor
                .spawn(async move { read_editor_text_with_stamp(&load_path) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                let target_key = path_key(&path.to_string_lossy());
                let meta = this
                    .groups
                    .iter()
                    .flat_map(|g| g.tabs.iter())
                    .find(|t| t.nav_id == nav_id)
                    .and_then(|t| {
                        let matches_path = t
                            .path
                            .as_ref()
                            .is_some_and(|p| path_key(&p.to_string_lossy()) == target_key);
                        if !matches_path {
                            return None;
                        }
                        t.editor().cloned().map(|editor| {
                            (editor, t.is_sas(), t.remote_source.clone(), t.title.clone())
                        })
                    });
                let Some((editor, is_sas, remote_source, title)) = meta else {
                    return;
                };
                if editor.read(cx).text() != &before || this.search.replacing {
                    if let Some(tab) = this.groups.iter_mut().flat_map(|g| &mut g.tabs).find(|t| t.nav_id == nav_id) {
                        if let Some(change) = tab.external_change.as_mut() { change.syncing = false; }
                    }
                    this.status_detail = format!("同步期间内容有变化，已保留 {title} 的本地编辑");
                    cx.notify();
                    return;
                }
                match result {
                    Ok((text, stamp)) => {
                        editor.update(cx, |state, cx| {
                            let prev = state.cursor_position();
                            use input::RopeExt as _;
                            state.set_value(text, window, cx);
                            let line_count = state.text().lines_len();
                            let target_line = prev.line.min(line_count.saturating_sub(1) as u32);
                            state.set_cursor_position(
                                Position::new(target_line, prev.character),
                                window,
                                cx,
                            );
                            state.focus(window, cx);
                        });
                        let pos = editor.read(cx).cursor_position();
                        if let Some(tab) = this
                            .groups
                            .iter_mut()
                            .flat_map(|g| g.tabs.iter_mut())
                            .find(|t| t.nav_id == nav_id)
                        {
                            tab.dirty = false;
                            tab.disk_stamp = Some(stamp);
                            tab.external_change = None;
                            tab.ignored_external_stamp = None;
                            tab.cursor_line = pos.line + 1;
                            tab.cursor_col = pos.character + 1;
                        }
                        if is_sas {
                            if let Ok(mut nav) = this.macro_nav.write() {
                                nav.invalidate_file(&path);
                            }
                            let text = editor.read(cx).text();
                            this.sync_tab_macro_index(
                                nav_id,
                                Some(&path),
                                remote_source.as_deref(),
                                &title,
                                text,
                            );
                            if remote_source.is_none() {
                                this.lineage_dirty_tabs.insert(nav_id);
                                if this.has_open_lineage_tab() {
                                    this.schedule_lineage_tab_sync(nav_id, false, cx);
                                }
                            }
                        }
                        if this.find.target == Some(FindTarget::Editor(editor.entity_id())) {
                            this.refresh_find(false, cx);
                        }
                        this.status_detail = format!("已同步更新 {title}");
                    }
                    Err(err) => {
                        if let Some(tab) = this
                            .groups
                            .iter_mut()
                            .flat_map(|g| g.tabs.iter_mut())
                            .find(|t| t.nav_id == nav_id)
                        {
                            if let Some(change) = tab.external_change.as_mut() {
                                change.syncing = false;
                            }
                        }
                        let msg = match err {
                            OpenPathLoadError::Directory => "不是普通文件".to_string(),
                            OpenPathLoadError::UnsupportedByEditor(m)
                            | OpenPathLoadError::Io(m) => m,
                        };
                        this.push_error(format!("同步更新 {} 失败: {msg}", path.display()));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn dismiss_tab_external_change(&mut self, nav_id: u64, cx: &mut Context<Self>) {
        if let Some(tab) = self
            .groups
            .iter_mut()
            .flat_map(|g| g.tabs.iter_mut())
            .find(|t| t.nav_id == nav_id)
        {
            if let Some(change) = tab.external_change.take() {
                tab.ignored_external_stamp = Some(change.stamp);
                cx.notify();
            }
        }
    }

    fn close_active_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(group) = self.active_group() else {
            return;
        };
        let (gid, idx) = (group.id, group.active_tab);
        self.close_tab(gid, idx, window, cx);
    }

    fn refresh_files(&mut self, cx: &mut Context<Self>) {
        self.explorer.creating = None;
        self.explorer.renaming = None;
        let root = self.workspace_dir.clone();
        let expanded: HashSet<PathBuf> = self
            .explorer
            .rows
            .iter()
            .filter(|row| matches!(row.kind, FileKind::Folder { expanded: true }))
            .map(|row| row.path.clone())
            .collect();
        self.explorer_refresh_seq = self.explorer_refresh_seq.wrapping_add(1);
        let seq = self.explorer_refresh_seq;
        cx.notify();
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let load_root = root.clone();
            let rows = executor
                .spawn(async move { FileTree::collect(&load_root, &expanded, None) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.explorer_refresh_seq != seq || this.workspace_dir != root {
                    return;
                }
                this.explorer.rows = rows;
                this.explorer.retain_visible_selection();
                this.persist_explorer_state(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn expand_explorer_folder(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(row) = self.explorer.rows.get(index) else { return };
        if !matches!(row.kind, FileKind::Folder { expanded: false }) {
            return;
        }
        let path = row.path.clone();
        let depth = row.depth;
        let root = self.workspace_dir.clone();
        self.explorer.rows[index].kind = FileKind::Folder { expanded: true };
        self.persist_explorer_state(cx);
        self.explorer_refresh_seq = self.explorer_refresh_seq.wrapping_add(1);
        let seq = self.explorer_refresh_seq;
        cx.notify();
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let load = path.clone();
            let children = executor
                .spawn(async move { FileTree::children(&load, depth + 1) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.explorer_refresh_seq != seq || this.workspace_dir != root {
                    return;
                }
                let Some(row) = this.explorer.rows.get(index) else { return };
                if row.path != path || !matches!(row.kind, FileKind::Folder { expanded: true }) {
                    return;
                }
                let count = children.len();
                this.explorer.rows.splice(index + 1..index + 1, children);
                if let Some(edit) = &mut this.explorer.creating
                    && edit.index == index + 1
                {
                    edit.index += count;
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn start_explorer_create(&mut self, folder: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.explorer.renaming.is_some() {
            self.finish_explorer_rename(true, window, cx);
        }
        self.explorer_create_seq = self.explorer_create_seq.wrapping_add(1);
        let parent = {
            let tree = &mut self.explorer;
            tree.creating.take().map(|edit| edit.parent).or_else(|| {
                let path = tree.focused.as_ref()?;
                let row = tree.rows.iter().find(|r| &r.path == path)?;
                match row.kind {
                    FileKind::Folder { .. } => Some(path.clone()),
                    FileKind::File => path.parent().map(Path::to_owned),
                    _ => None,
                }
            }).unwrap_or_else(|| self.workspace_dir.clone())
        };
        let (index, depth, expand_index, uncollapsed) = {
            let tree = &mut self.explorer;
            let was_collapsed = tree.collapsed;
            tree.collapsed = false;
            if let Some(i) = tree.rows.iter().position(|r| {
                r.path == parent && matches!(r.kind, FileKind::Folder { .. })
            }) {
                let collapsed = matches!(tree.rows[i].kind, FileKind::Folder { expanded: false });
                (i + 1, tree.rows[i].depth + 1, collapsed.then_some(i), was_collapsed)
            } else {
                (0, 0, None, was_collapsed)
            }
        };
        if uncollapsed {
            self.persist_explorer_state(cx);
        }
        if let Some(i) = expand_index {
            self.expand_explorer_folder(i, cx);
        }
        let placeholder = if folder { "文件夹名称" } else { "文件名" };
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let sub = cx.subscribe_in(&input, window, |this, input, event: &InputEvent, window, cx| {
            let Some(edit) = &mut this.explorer.creating else { return };
            if edit.input != *input { return; }
            match event {
                InputEvent::Change => {
                    if edit.error.take().is_some() { cx.notify(); }
                }
                InputEvent::PressEnter { .. } => this.finish_explorer_create(false, window, cx),
                InputEvent::Blur if !input.read(cx).focus_handle(cx).is_focused(window) => {
                    this.finish_explorer_create(true, window, cx);
                }
                _ => {}
            }
        });
        let tree = &mut self.explorer;
        tree.creating = Some(ExplorerCreate {
            parent, index, depth, folder, input: input.clone(), _sub: sub, error: None,
        });
        tree.scroll.scroll_to_item(index, ScrollStrategy::Center);
        input.update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    fn cancel_explorer_create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.explorer_create_seq = self.explorer_create_seq.wrapping_add(1);
        if let Some(edit) = self.explorer.creating.take()
            && edit.input.read(cx).focus_handle(cx).is_focused(window)
        {
            self.focus_active_editor(window, cx);
        }
    }

    fn finish_explorer_create(&mut self, blur: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut edit) = self.explorer.creating.take() else { return };
        cx.notify();
        let value = edit.input.read(cx).value().to_string();
        if blur && (value.is_empty() || edit.error.is_some()) { return; }
        let root = self.workspace_dir.clone();
        let parent = edit.parent.clone();
        let folder = edit.folder;
        self.explorer_create_seq = self.explorer_create_seq.wrapping_add(1);
        let seq = self.explorer_create_seq;
        let executor = cx.background_executor().clone();
        cx.spawn_in(window, async move |this, cx| {
            let create_root = root.clone();
            let result = executor
                .spawn(async move { ExplorerCreate::create(&create_root, &parent, folder, &value) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.workspace_dir != root {
                    return;
                }
                match result {
                    Ok((path, folder)) => {
                        let fresh = !blur && this.explorer_create_seq == seq;
                        this.finish_explorer_created(path, folder, fresh, window, cx);
                    }
                    Err(error) if this.explorer_create_seq != seq => {
                        let _ = error;
                    }
                    Err(error) => {
                        if blur {
                            this.status_detail = format!("未创建：{error}");
                        } else {
                            edit.error = Some(error);
                            this.explorer.scroll.scroll_to_item(edit.index + 1, ScrollStrategy::Center);
                            let input = edit.input.clone();
                            this.explorer.creating = Some(edit);
                            input.update(cx, |state, cx| state.focus(window, cx));
                        }
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn finish_explorer_created(
        &mut self,
        path: PathBuf,
        folder: bool,
        fresh: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let root = self.workspace_dir.clone();
        let expanded: HashSet<PathBuf> = self
            .explorer
            .rows
            .iter()
            .filter(|row| matches!(row.kind, FileKind::Folder { expanded: true }))
            .map(|row| row.path.clone())
            .collect();
        self.explorer_refresh_seq = self.explorer_refresh_seq.wrapping_add(1);
        let seq = self.explorer_refresh_seq;
        let executor = cx.background_executor().clone();
        cx.spawn_in(window, async move |this, cx| {
            let load_root = root.clone();
            let reveal = path.clone();
            let rows = executor
                .spawn(async move { FileTree::collect(&load_root, &expanded, Some(&reveal)) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.explorer_refresh_seq != seq || this.workspace_dir != root {
                    return;
                }
                this.explorer.rows = rows;
                this.explorer.retain_visible_selection();
                this.persist_explorer_state(cx);
                if fresh {
                    this.explorer.focused = Some(path.clone());
                    this.explorer.selected.clear();
                    this.explorer.anchor = None;
                    if let Some(i) = this.explorer.rows.iter().position(|r| r.path == path) {
                        this.explorer.scroll.scroll_to_item(i, ScrollStrategy::Center);
                    }
                }
                if folder {
                    if fresh {
                        this.focus_active_editor(window, cx);
                    }
                } else {
                    if fresh {
                        this.explorer.selected.insert(path.clone());
                        this.explorer.anchor = Some(path.clone());
                    }
                    this.open_path(path, window, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn open_explorer_with_default_app(&mut self, path: &Path, cx: &mut Context<Self>) {
        #[cfg(test)]
        {
            self.last_default_opened_paths.push(path.to_path_buf());
            self.status_detail = format!("已使用默认应用打开：{}", path.display());
            cx.notify();
        }
        #[cfg(not(test))]
        {
            match crate::sas::com::open_with_default_app(path) {
                Ok(()) => {
                    self.status_detail = format!("已使用默认应用打开：{}", path.display());
                }
                Err(e) => {
                    self.push_error(format!("无法打开文件 {}: {e}", path.display()));
                }
            }
            cx.notify();
        }
    }

    fn on_explorer_click(
        &mut self,
        index: usize,
        mods: Modifiers,
        click_count: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(row) = self.explorer.rows.get(index) else { return };
        let path = row.path.clone();
        // 提交名称会刷新并重排树，仍按点击时的路径操作。
        let index = if self.explorer.creating.is_some() || self.explorer.renaming.is_some() {
            if self.explorer.creating.is_some() {
                self.finish_explorer_create(true, window, cx);
            }
            if self.explorer.renaming.is_some() {
                self.finish_explorer_rename(true, window, cx);
            }
            let Some(i) = self.explorer.rows.iter().position(|r| r.path == path) else { return };
            i
        } else {
            index
        };
        if matches!(self.explorer.rows[index].kind, FileKind::Folder { .. }) {
            self.explorer.focused = Some(path.clone());
            self.explorer_focus.focus(window, cx);
            let expanded = matches!(self.explorer.rows[index].kind, FileKind::Folder { expanded: true });
            if expanded {
                self.explorer.toggle(index);
                self.persist_explorer_state(cx);
                self.explorer_refresh_seq = self.explorer_refresh_seq.wrapping_add(1);
                cx.notify();
                return;
            }
            self.expand_explorer_folder(index, cx);
            return;
        }
        let tree = &mut self.explorer;
        if tree.rows[index].kind != FileKind::File { return; }
        tree.focused = Some(path.clone());
        if mods.shift {
            let anchor = tree.anchor.as_ref()
                .and_then(|p| tree.rows.iter().position(|r| r.file() == Some(p)))
                .unwrap_or(index);
            tree.selected = tree.rows[anchor.min(index)..=anchor.max(index)]
                .iter().filter_map(FileRow::file).cloned().collect();
            tree.anchor = Some(tree.rows[anchor].path.clone());
            self.explorer_focus.focus(window, cx);
        } else if mods.control {
            if !tree.selected.remove(&path) {
                tree.selected.insert(path.clone());
            }
            tree.anchor = Some(path);
            self.explorer_focus.focus(window, cx);
        } else {
            tree.selected = [path.clone()].into();
            tree.anchor = Some(path.clone());
            if prefers_default_app_in_explorer(&path) {
                self.explorer_focus.focus(window, cx);
                // 避免双击外部文档时对同一文件重复触发两次默认应用打开。
                if click_count <= 1 {
                    self.open_explorer_with_default_app(&path, cx);
                }
            } else {
                let focus_editor = click_count >= 2;
                if !focus_editor {
                    self.explorer_focus.focus(window, cx);
                }
                self.open_explorer_file(path, focus_editor, click_count <= 1, window, cx);
            }
        }
        cx.notify();
    }

    fn on_explorer_right_click(&mut self, path: &Path, cx: &mut Context<Self>) {
        self.explorer.focused = Some(path.to_owned());
        if !self.explorer.selected.contains(path) {
            self.explorer.selected = [path.to_owned()].into();
            self.explorer.anchor = Some(path.to_owned());
            cx.notify();
        }
    }

    fn on_explorer_focus_row(&mut self, path: &Path, cx: &mut Context<Self>) {
        self.explorer.focused = Some(path.to_owned());
        cx.notify();
    }

    fn explorer_file_menu_targets(&self, target: &Path) -> Vec<PathBuf> {
        if self.explorer.selected.contains(target) && self.explorer.selected.len() > 1 {
            self.explorer
                .rows
                .iter()
                .filter_map(FileRow::file)
                .filter(|p| self.explorer.selected.contains(*p))
                .cloned()
                .collect()
        } else {
            vec![target.to_path_buf()]
        }
    }

    fn explorer_keyboard_targets(&self, allow_root: bool, allow_special: bool) -> Vec<PathBuf> {
        if let Some(focused) = &self.explorer.focused
            && let Some(row) = self.explorer.rows.iter().find(|r| &r.path == focused)
        {
            match row.kind {
                FileKind::File
                    if self.explorer.selected.contains(focused)
                        && self.explorer.selected.len() > 1 =>
                {
                    return self
                        .explorer
                        .rows
                        .iter()
                        .filter_map(FileRow::file)
                        .filter(|p| self.explorer.selected.contains(*p))
                        .cloned()
                        .collect();
                }
                FileKind::File | FileKind::Folder { .. } => return vec![focused.clone()],
                FileKind::Special if allow_special => return vec![focused.clone()],
                _ => {}
            }
        }
        if !self.explorer.selected.is_empty() {
            let selected: Vec<PathBuf> = self
                .explorer
                .rows
                .iter()
                .filter_map(FileRow::file)
                .filter(|p| self.explorer.selected.contains(*p))
                .cloned()
                .collect();
            if !selected.is_empty() {
                return selected;
            }
        }
        if allow_root {
            vec![self.workspace_dir.clone()]
        } else {
            Vec::new()
        }
    }

    fn explorer_paste_destination_for_keyboard(&self) -> PathBuf {
        if let Some(focused) = &self.explorer.focused
            && let Some(row) = self.explorer.rows.iter().find(|r| &r.path == focused)
        {
            return match row.kind {
                FileKind::Folder { .. } => focused.clone(),
                FileKind::File => focused
                    .parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| self.workspace_dir.clone()),
                _ => self.workspace_dir.clone(),
            };
        }
        self.workspace_dir.clone()
    }

    fn is_explorer_cut(&self, path: &Path) -> bool {
        self.explorer_clipboard.as_ref().is_some_and(|clip| {
            clip.cut
                && clip
                    .paths
                    .iter()
                    .any(|p| crate::explorer_ops::path_is_same_or_descendant(path, p))
        })
    }

    fn has_explorer_clipboard(&self) -> bool {
        self.explorer_clipboard
            .as_ref()
            .is_some_and(|c| !c.paths.is_empty())
    }

    fn reveal_explorer_paths(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        if paths.is_empty() {
            return;
        }
        #[cfg(test)]
        {
            self.last_revealed_paths.extend(paths.iter().cloned());
            self.status_detail = format!("已在文件资源管理器中显示 {} 项", paths.len());
            cx.notify();
        }
        #[cfg(not(test))]
        {
            let mut last_err = None;
            for path in &paths {
                if let Err(err) = crate::explorer_ops::reveal_in_os_explorer(path) {
                    last_err = Some(err);
                }
            }
            if let Some(err) = last_err {
                self.status_detail = err;
            } else {
                self.status_detail = "已在文件资源管理器中显示".into();
            }
            cx.notify();
        }
    }

    fn copy_explorer_paths(&mut self, paths: &[PathBuf], relative: bool, cx: &mut Context<Self>) {
        if paths.is_empty() {
            return;
        }
        let text =
            crate::explorer_ops::format_clipboard_paths(&self.workspace_dir, paths, relative);
        cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
        let kind = if relative { "相对路径" } else { "路径" };
        self.status_detail = if paths.len() == 1 {
            format!("已复制{kind}：{text}")
        } else {
            format!("已复制 {} 个条目的{kind}", paths.len())
        };
        cx.notify();
    }

    fn set_explorer_clipboard(
        &mut self,
        paths: Vec<PathBuf>,
        cut: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let root_key = path_key(&self.workspace_dir.to_string_lossy());
        let filtered: Vec<PathBuf> = paths
            .into_iter()
            .filter(|p| path_key(&p.to_string_lossy()) != root_key)
            .collect();
        let deduped = crate::explorer_ops::distinct_parents(filtered);
        if deduped.is_empty() {
            return;
        }
        let count = deduped.len();
        self.explorer_clipboard = Some(ExplorerClipboard {
            paths: deduped,
            cut,
        });
        let verb = if cut { "已剪切" } else { "已复制" };
        self.status_detail = format!("{verb} {count} 项");
        self.explorer_focus.focus(window, cx);
        cx.notify();
    }

    fn rewrite_moved_paths(&mut self, moves: &[(PathBuf, PathBuf)], cx: &mut Context<Self>) {
        if moves.is_empty() {
            return;
        }
        let was_sas = self.active_tab().is_some_and(Tab::is_sas);
        let mut moved_editors = Vec::new();
        for group in &mut self.groups {
            for tab in &mut group.tabs {
                if let Some(old_path) = tab.path.as_ref()
                    && let Some(new_path) =
                        crate::explorer_ops::remap_path_after_move(old_path, moves)
                {
                    let tab_was_sas = tab.is_sas();
                    tab.title = file_title(&new_path);
                    if let Some(editor) = tab.editor() && let Ok(mut nav) = self.macro_nav.write() {
                        nav.invalidate_file(old_path);
                        nav.invalidate_file(&new_path);
                        if is_sas_path(&new_path) && !tab.detached_remote {
                            nav.upsert_open_tab(tab.nav_id, Some(new_path.clone()), None, tab.title.clone(), editor.read(cx).text());
                        } else {
                            nav.remove_open_tab(tab.nav_id);
                        }
                    }
                    if let Some(editor) = tab.editor() {
                        self.lineage_index.remove_open_tab(tab.nav_id, Some(old_path.as_path()));
                        if is_sas_path(&new_path) && !tab.detached_remote {
                            let parsed = crate::lineage::parse_open_tab_lineage(
                                tab.nav_id,
                                Some(&new_path),
                                &tab.title,
                                &editor.read(cx).text().to_string(),
                                &self.workspace_dir,
                            );
                            self.lineage_index.upsert_parsed_open_tab(tab.nav_id, parsed);
                            self.lineage_dirty_tabs.remove(&tab.nav_id);
                            self.lineage_tab_sync_tasks.remove(&tab.nav_id);
                        }
                    }
                    tab.path = Some(new_path.clone());
                    if let Ok(mut np) = tab.nav_path.write() {
                        *np = Some(new_path);
                    }
                    if tab_was_sas != tab.is_sas()
                        && let Some(editor) = tab.editor()
                    {
                        moved_editors.push(editor.entity_id());
                    }
                }
            }
        }
        for id in moved_editors {
            self.sync_editor_bracket_marks(id, cx);
        }
        if matches!(self.find.target, Some(FindTarget::Editor(_))) && was_sas != self.active_tab().is_some_and(Tab::is_sas) {
            self.refresh_find(false, cx);
        }
        let old_issues = std::mem::take(&mut self.run_issues);
        for (p, issue) in old_issues {
            let key = crate::explorer_ops::remap_path_after_move(&p, moves).unwrap_or(p);
            self.run_issues.insert(key, issue);
        }
        for item in self.pending_runs.iter_mut().map(|run| &mut run.item)
            .chain(self.submitted_batch.iter_mut())
            .chain(self.batch_history.iter_mut().map(|result| &mut result.item))
        {
            if let Some(new_p) = crate::explorer_ops::remap_path_after_move(&item.path, moves) {
                item.path = new_p;
            }
        }
        self.skip_pending_runs("已改为非 SAS 文件", |item| !is_sas_path(&item.path));
        for item in &mut self.submitted_files {
            if let Some(p) = item.as_mut()
                && let Some(new_p) = crate::explorer_ops::remap_path_after_move(p, moves)
            {
                *p = new_p;
            }
        }
        self.active_output_scope = remap_program_scope(&self.active_output_scope, moves);
        if let Some(scope) = self.active_running_scope.take() {
            self.active_running_scope = Some(remap_program_scope(&scope, moves));
        }
        for scope in &mut self.submitted_scopes {
            *scope = remap_program_scope(scope, moves);
        }
        let old_outputs = std::mem::take(&mut self.saved_outputs);
        for (scope, out) in old_outputs {
            let next_scope = remap_program_scope(&scope, moves);
            self.saved_outputs.insert(next_scope, out);
        }
        for (old_p, _) in moves {
            self.lineage_index.remove_disk_path(old_p);
        }
        self.schedule_lineage_scan(cx);
        self.invalidate_run_load();
        for row in &mut self.explorer.rows {
            if let Some(new_p) = crate::explorer_ops::remap_path_after_move(&row.path, moves) {
                row.path = new_p;
            }
        }
        if let Some(p) = self.explorer.focused.as_mut()
            && let Some(new_p) = crate::explorer_ops::remap_path_after_move(p, moves)
        {
            *p = new_p;
        }
        if let Some(p) = self.explorer.anchor.as_mut()
            && let Some(new_p) = crate::explorer_ops::remap_path_after_move(p, moves)
        {
            *p = new_p;
        }
        let old_selected = std::mem::take(&mut self.explorer.selected);
        for p in old_selected {
            let next = crate::explorer_ops::remap_path_after_move(&p, moves).unwrap_or(p);
            self.explorer.selected.insert(next);
        }
        if let Some(clip) = self.explorer_clipboard.as_mut() {
            for p in &mut clip.paths {
                if let Some(new_p) = crate::explorer_ops::remap_path_after_move(p, moves) {
                    *p = new_p;
                }
            }
        }
        if let Some(only) = self.search.only.as_mut() {
            let old_only = std::mem::take(only);
            for p in old_only {
                let next = crate::explorer_ops::remap_path_after_move(&p, moves).unwrap_or(p);
                only.insert(next);
            }
        }
    }

    fn paste_explorer_into(
        &mut self,
        dest_dir: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.confirming_unsaved || self.file_operation_busy() {
            self.status_detail = "文件操作尚未完成，请稍后粘贴".into();
            cx.notify();
            return;
        }
        let Some(clip) = self.explorer_clipboard.as_ref() else {
            return;
        };
        if clip.paths.is_empty() {
            return;
        }
        let sources = clip.paths.clone();
        let cut = clip.cut;
        self.explorer_paths_busy = true;
        let root = self.workspace_dir.clone();
        self.explorer_op_seq = self.explorer_op_seq.wrapping_add(1);
        let op_seq = self.explorer_op_seq;
        let executor = cx.background_executor().clone();
        cx.spawn_in(window, async move |this, cx| {
            let op_root = root.clone();
            let op_dest = dest_dir.clone();
            let result = executor
                .spawn(async move {
                    crate::explorer_ops::paste_entries(&op_root, &sources, &op_dest, cut)
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.explorer_paths_busy = false;
                // 等路径重写完成再派发；失败或原地粘贴也必须恢复队列。
                cx.defer_in(window, |this, _, cx| this.start_next_pending_run(cx));
                if this.explorer_op_seq != op_seq || this.workspace_dir != root {
                    return;
                }
                match result {
                    Err(err) => {
                        let count = err.completed.len();
                        if count > 0 {
                            if cut {
                                let moved: HashSet<_> = err.completed.iter().map(|(p, _)| p).collect();
                                if let Some(clip) = this.explorer_clipboard.as_mut() {
                                    clip.paths.retain(|p| !moved.contains(p));
                                }
                                this.rewrite_moved_paths(&err.completed, cx);
                            }
                            this.refresh_files(cx);
                            this.schedule_lineage_scan(cx);
                        }
                        this.status_detail = if count > 0 {
                            format!("已完成 {count} 项，后续粘贴失败：{}", err.message)
                        } else {
                            format!("粘贴失败：{}", err.message)
                        };
                        this.push_error(this.status_detail.clone());
                        cx.notify();
                    }
                    Ok(moves) => {
                        if moves.is_empty() {
                            if cut {
                                this.explorer_clipboard = None;
                            }
                            this.status_detail = "目标位置与源位置相同，未移动".into();
                            cx.notify();
                            return;
                        }
                        if cut {
                            this.explorer_clipboard = None;
                            this.rewrite_moved_paths(&moves, cx);
                        }
                        let mut expanded: HashSet<PathBuf> = this
                            .explorer
                            .rows
                            .iter()
                            .filter(|row| matches!(row.kind, FileKind::Folder { expanded: true }))
                            .map(|row| row.path.clone())
                            .collect();
                        if path_key(&dest_dir.to_string_lossy())
                            != path_key(&root.to_string_lossy())
                        {
                            expanded.insert(dest_dir.clone());
                        }
                        let target_keys: HashSet<String> = moves
                            .iter()
                            .map(|(_, p)| path_key(&p.to_string_lossy()))
                            .collect();
                        let first_target = moves[0].1.clone();
                        let first_key = path_key(&first_target.to_string_lossy());
                        let count = moves.len();
                        this.explorer.collapsed = false;
                        this.explorer_refresh_seq = this.explorer_refresh_seq.wrapping_add(1);
                        let refresh_seq = this.explorer_refresh_seq;
                        let bg = cx.background_executor().clone();
                        let load_root = root.clone();
                        let reveal = first_target.clone();
                        cx.spawn_in(window, async move |this, cx| {
                            let rows = bg
                                .spawn(async move {
                                    FileTree::collect(&load_root, &expanded, Some(&reveal))
                                })
                                .await;
                            let _ = this.update_in(cx, |this, window, cx| {
                                if this.explorer_refresh_seq != refresh_seq
                                    || this.workspace_dir != root
                                {
                                    return;
                                }
                                this.explorer.rows = rows;
                                this.explorer.retain_visible_selection();
                                let matched_files: Vec<PathBuf> = this
                                    .explorer
                                    .rows
                                    .iter()
                                    .filter(|r| {
                                        r.kind == FileKind::File
                                            && target_keys.contains(&path_key(&r.path.to_string_lossy()))
                                    })
                                    .map(|r| r.path.clone())
                                    .collect();
                                if let Some((i, row)) = this
                                    .explorer
                                    .rows
                                    .iter()
                                    .enumerate()
                                    .find(|(_, r)| path_key(&r.path.to_string_lossy()) == first_key)
                                {
                                    let canonical = row.path.clone();
                                    this.explorer.focused = Some(canonical.clone());
                                    if !matched_files.is_empty() {
                                        this.explorer.selected = matched_files.into_iter().collect();
                                        this.explorer.anchor = Some(canonical);
                                    }
                                    this.explorer
                                        .scroll
                                        .scroll_to_item(i, ScrollStrategy::Center);
                                } else {
                                    this.explorer.focused = Some(first_target.clone());
                                }
                                this.persist_explorer_state(cx);
                                this.status_detail = if cut {
                                    format!("已移动 {count} 项")
                                } else {
                                    format!("已粘贴 {count} 项")
                                };
                                this.explorer_focus.focus(window, cx);
                                cx.notify();
                            });
                        })
                        .detach();
                    }
                }
            });
        })
        .detach();
    }

    fn start_explorer_rename(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.confirming_unsaved || self.file_operation_busy() {
            self.status_detail = "文件操作尚未完成，请稍后重命名".into();
            cx.notify();
            return;
        }
        if path_key(&path.to_string_lossy()) == path_key(&self.workspace_dir.to_string_lossy()) {
            return;
        }
        if self.explorer.creating.is_some() {
            self.cancel_explorer_create(window, cx);
        }
        if self.explorer.renaming.is_some() {
            self.cancel_explorer_rename(window, cx);
        }
        let Some((row_index, is_folder)) = self
            .explorer
            .rows
            .iter()
            .position(|r| r.path == path)
            .and_then(|i| match self.explorer.rows[i].kind {
                FileKind::Folder { .. } => Some((i, true)),
                FileKind::File => Some((i, false)),
                _ => None,
            })
        else {
            return;
        };
        let name = file_title(&path);
        let input = cx.new(|cx| InputState::new(window, cx));
        let sel = crate::explorer_ops::rename_selection_range(&name, is_folder, 0);
        input.update(cx, |state, cx| {
            state.set_value(name.clone(), window, cx);
            state.set_selected_range(sel, cx);
            state.focus(window, cx);
        });
        let sub = cx.subscribe_in(&input, window, |this, input, event: &InputEvent, window, cx| {
            let Some(edit) = &mut this.explorer.renaming else {
                return;
            };
            if edit.input != *input {
                return;
            }
            match event {
                InputEvent::Change => {
                    if edit.error.take().is_some() {
                        cx.notify();
                    }
                }
                InputEvent::PressEnter { .. } => this.finish_explorer_rename(false, window, cx),
                InputEvent::Blur if !input.read(cx).focus_handle(cx).is_focused(window) => {
                    this.finish_explorer_rename(true, window, cx);
                }
                _ => {}
            }
        });
        self.explorer_rename_seq = self.explorer_rename_seq.wrapping_add(1);
        self.explorer.focused = Some(path.clone());
        self.explorer.renaming = Some(ExplorerRenameState {
            path,
            is_folder,
            input,
            _sub: sub,
            error: None,
            f2_cycle: 0,
        });
        self.explorer
            .scroll
            .scroll_to_item(row_index, ScrollStrategy::Center);
        cx.notify();
    }

    fn cycle_explorer_rename_selection(&mut self, cx: &mut Context<Self>) {
        let Some(edit) = self.explorer.renaming.as_mut() else {
            return;
        };
        edit.f2_cycle = (edit.f2_cycle + 1) % 3;
        let is_folder = edit.is_folder;
        let cycle = edit.f2_cycle;
        edit.input.update(cx, |state, cx| {
            let val = state.value().to_string();
            let range = crate::explorer_ops::rename_selection_range(&val, is_folder, cycle);
            state.set_selected_range(range, cx);
        });
    }

    fn cancel_explorer_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.explorer_rename_seq = self.explorer_rename_seq.wrapping_add(1);
        if let Some(edit) = self.explorer.renaming.take() {
            if edit.input.read(cx).focus_handle(cx).is_focused(window) {
                self.explorer_focus.focus(window, cx);
            }
            cx.notify();
        }
    }

    fn finish_explorer_rename(&mut self, blur: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut edit) = self.explorer.renaming.take() else {
            return;
        };
        cx.notify();
        let new_name = edit.input.read(cx).value().to_string();
        let old_name = file_title(&edit.path);
        if new_name == old_name {
            if !blur {
                self.explorer_focus.focus(window, cx);
            }
            return;
        }
        if blur && (new_name.trim().is_empty() || edit.error.is_some()) {
            return;
        }
        // 输入文件名期间可能开始了保存或同步；路径变动与这些操作不能并发。
        if self.confirming_unsaved || self.file_operation_busy() {
            self.status_detail = "文件操作尚未完成，请稍后重命名".into();
            if !blur { self.explorer.renaming = Some(edit); }
            return;
        }
        self.explorer_paths_busy = true;
        let root = self.workspace_dir.clone();
        let old_path = edit.path.clone();
        self.explorer_rename_seq = self.explorer_rename_seq.wrapping_add(1);
        let seq = self.explorer_rename_seq;
        let executor = cx.background_executor().clone();
        cx.spawn_in(window, async move |this, cx| {
            let rename_root = root.clone();
            let src = old_path.clone();
            let target_name = new_name.clone();
            let result = executor
                .spawn(async move {
                    crate::explorer_ops::rename_entry(&rename_root, &src, &target_name)
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.explorer_paths_busy = false;
                // 等路径重写完成再派发；失败或原地粘贴也必须恢复队列。
                cx.defer_in(window, |this, _, cx| this.start_next_pending_run(cx));
                if this.workspace_dir != root {
                    return;
                }
                match result {
                    Ok(new_path) => {
                        let fresh = !blur && this.explorer_rename_seq == seq;
                        let is_folder = edit.is_folder;
                        this.rewrite_moved_paths(&[(old_path.clone(), new_path.clone())], cx);
                        let expanded: HashSet<PathBuf> = this
                            .explorer
                            .rows
                            .iter()
                            .filter(|row| matches!(row.kind, FileKind::Folder { expanded: true }))
                            .map(|row| row.path.clone())
                            .collect();
                        this.explorer_refresh_seq = this.explorer_refresh_seq.wrapping_add(1);
                        let refresh_seq = this.explorer_refresh_seq;
                        let bg = cx.background_executor().clone();
                        let load_root = root.clone();
                        let reveal = new_path.clone();
                        cx.spawn_in(window, async move |this, cx| {
                            let rows = bg
                                .spawn(async move {
                                    FileTree::collect(&load_root, &expanded, Some(&reveal))
                                })
                                .await;
                            let _ = this.update_in(cx, |this, window, cx| {
                                if this.explorer_refresh_seq != refresh_seq
                                    || this.workspace_dir != root
                                {
                                    return;
                                }
                                this.explorer.rows = rows;
                                this.explorer.retain_visible_selection();
                                this.persist_explorer_state(cx);
                                this.explorer.focused = Some(new_path.clone());
                                if !is_folder {
                                    this.explorer.selected = [new_path.clone()].into();
                                    this.explorer.anchor = Some(new_path.clone());
                                }
                                if let Some(i) =
                                    this.explorer.rows.iter().position(|r| r.path == new_path)
                                {
                                    this.explorer
                                        .scroll
                                        .scroll_to_item(i, ScrollStrategy::Center);
                                }
                                this.status_detail =
                                    format!("已重命名为 {}", file_title(&new_path));
                                if fresh {
                                    this.explorer_focus.focus(window, cx);
                                }
                                cx.notify();
                            });
                        })
                        .detach();
                    }
                    Err(err) if this.explorer_rename_seq != seq => {
                        let _ = err;
                    }
                    Err(err) => {
                        if blur {
                            this.status_detail = format!("未重命名：{err}");
                        } else {
                            edit.error = Some(err);
                            let input = edit.input.clone();
                            this.explorer.renaming = Some(edit);
                            input.update(cx, |state, cx| state.focus(window, cx));
                        }
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn request_explorer_delete(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.confirming_unsaved || self.file_operation_busy() {
            self.status_detail = "文件操作尚未完成，请稍后删除".into();
            cx.notify();
            return;
        }
        let root_key = path_key(&self.workspace_dir.to_string_lossy());
        let filtered: Vec<PathBuf> = paths
            .into_iter()
            .filter(|p| path_key(&p.to_string_lossy()) != root_key)
            .collect();
        let deduped = crate::explorer_ops::distinct_parents(filtered);
        let items: Vec<(PathBuf, bool)> = deduped
            .into_iter()
            .filter_map(|p| {
                let is_folder = self
                    .explorer
                    .rows
                    .iter()
                    .find(|r| r.path == p)
                    .map(|r| matches!(r.kind, FileKind::Folder { .. }))
                    .or_else(|| {
                        std::fs::symlink_metadata(&p)
                            .ok()
                            .map(|m| m.is_dir() && !crate::explorer_ops::is_reparse_or_link(&m))
                    })?;
                Some((p, is_folder))
            })
            .collect();
        if items.is_empty() {
            return;
        }
        let dirty_versions = self
            .groups
            .iter()
            .flat_map(|g| g.tabs.iter())
            .filter(|tab| {
                tab.dirty
                    && tab.path.as_ref().is_some_and(|tp| {
                        items
                            .iter()
                            .any(|(target, _)| crate::explorer_ops::path_is_same_or_descendant(tp, target))
                    })
            })
            .map(|t| (t.nav_id, t.edit_revision))
            .collect();
        let previous_focus = if let Some(modal) = &self.explorer_delete_modal {
            modal.previous_focus.clone()
        } else {
            window.focused(cx)
        };
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);
        self.explorer_delete_modal = Some(ExplorerDeleteModal {
            items,
            dirty_versions,
            permanent: false,
            error_hint: None,
            busy: false,
            focus_handle,
            previous_focus,
        });
        cx.notify();
    }

    fn close_explorer_delete_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.deleting_files() { return; }
        let Some(modal) = self.explorer_delete_modal.take() else {
            return;
        };
        if let Some(focus) = modal.previous_focus {
            focus.focus(window, cx);
        } else {
            self.explorer_focus.focus(window, cx);
        }
        cx.notify();
    }

    fn confirm_explorer_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let busy = self.confirming_unsaved || self.file_operation_busy();
        let Some(modal) = self.explorer_delete_modal.as_mut() else { return };
        if modal.busy { return; }
        if busy {
            modal.error_hint = Some("文件操作尚未完成，请稍后再删除".into());
            cx.notify();
            return;
        }
        if self.submitted_files.iter().flatten().any(|p| modal.items.iter().any(|(d, _)|
            crate::explorer_ops::path_is_same_or_descendant(p, d))) {
            modal.error_hint = Some("所选程序已提交，请等 SAS 返回结果后再删除".into());
            cx.notify();
            return;
        }
        let confirmed = modal.dirty_versions.clone();
        let items = modal.items.clone();
        let use_trash = !modal.permanent;
        modal.busy = true;
        modal.error_hint = None;
        let root = self.workspace_dir.clone();
        self.explorer_op_seq = self.explorer_op_seq.wrapping_add(1);
        let op_seq = self.explorer_op_seq;
        cx.notify();
        let executor = cx.background_executor().clone();
        cx.spawn_in(window, async move |this, cx| {
            let del_root = root.clone();
            let (deleted, failed) = executor
                .spawn(async move {
                    let mut deleted = Vec::new();
                    let mut remaining = Vec::new();
                    let mut first_err = None;
                    for (idx, (path, is_folder)) in items.iter().enumerate() {
                        if first_err.is_some() {
                            remaining.push((path.clone(), *is_folder));
                            continue;
                        }
                        match crate::explorer_ops::delete_entry(&del_root, path, use_trash) {
                            Ok(()) => deleted.push(path.clone()),
                            Err(err) => {
                                first_err = Some(err);
                                remaining.extend(items[idx..].iter().cloned());
                                break;
                            }
                        }
                    }
                    (deleted, first_err.map(|e| (e, remaining)))
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.explorer_op_seq != op_seq || this.workspace_dir != root {
                    return;
                }
                if !deleted.is_empty() {
                    // 删除对话框已警告未保存内容；弹窗之后有新编辑的标签必须保留。
                    let to_close: Vec<_> = this.groups.iter().flat_map(|g| &g.tabs)
                        .filter(|t| !t.dirty || confirmed.get(&t.nav_id) == Some(&t.edit_revision))
                        .filter(|t| t.path.as_ref().is_some_and(|p| deleted.iter()
                            .any(|d| crate::explorer_ops::path_is_same_or_descendant(p, d))))
                        .map(|t| t.nav_id)
                        .collect();
                    for id in to_close {
                        this.close_confirmed_tab(id, window, cx);
                    }
                    this.run_issues.retain(|p, _| {
                        !deleted
                            .iter()
                            .any(|d| crate::explorer_ops::path_is_same_or_descendant(p, d))
                    });
                    this.saved_outputs.retain(|scope, _| {
                        !matches!(scope, ProgramScope::File(key) if scope_key_is_deleted(key, &deleted))
                    });
                    if matches!(&this.active_output_scope, ProgramScope::File(key) if scope_key_is_deleted(key, &deleted)) {
                        let _ = this.take_live_output();
                        this.active_output_scope = ProgramScope::Global;
                    }
                    this.invalidate_run_load();
                    let removed = |item: &BatchItem| deleted.iter().any(|d|
                        crate::explorer_ops::path_is_same_or_descendant(&item.path, d));
                    this.batch_history.retain(|result| !removed(&result.item));
                    this.skip_pending_runs("文件已删除", removed);
                    this.explorer.selected.retain(|p| {
                        !deleted
                            .iter()
                            .any(|d| crate::explorer_ops::path_is_same_or_descendant(p, d))
                    });
                    if this.explorer.focused.as_ref().is_some_and(|p| {
                        deleted
                            .iter()
                            .any(|d| crate::explorer_ops::path_is_same_or_descendant(p, d))
                    }) {
                        this.explorer.focused = None;
                    }
                    if this.explorer.anchor.as_ref().is_some_and(|p| {
                        deleted
                            .iter()
                            .any(|d| crate::explorer_ops::path_is_same_or_descendant(p, d))
                    }) {
                        this.explorer.anchor = None;
                    }
                    if let Some(clip) = this.explorer_clipboard.as_mut() {
                        clip.paths.retain(|p| {
                            !deleted
                                .iter()
                                .any(|d| crate::explorer_ops::path_is_same_or_descendant(p, d))
                        });
                        if clip.paths.is_empty() {
                            this.explorer_clipboard = None;
                        }
                    }
                    if let Some(only) = this.search.only.as_mut() {
                        only.retain(|p| {
                            !deleted
                                .iter()
                                .any(|d| crate::explorer_ops::path_is_same_or_descendant(p, d))
                        });
                    }
                    for d in &deleted {
                        this.lineage_index.remove_disk_path(d);
                    }
                    this.refresh_files(cx);
                    this.schedule_lineage_scan(cx);
                }
                match failed {
                    None => {
                        let count = deleted.len();
                        this.explorer_delete_modal = None;
                        this.status_detail = format!("已删除 {count} 项");
                        this.explorer_focus.focus(window, cx);
                        cx.notify();
                    }
                    Some((err, remaining)) => {
                        if let Some(modal) = this.explorer_delete_modal.as_mut() {
                            modal.items = remaining;
                            modal.busy = false;
                            if use_trash {
                                modal.permanent = true;
                                modal.error_hint =
                                    Some(format!("移至回收站失败（{err}）。是否永久删除？"));
                            } else {
                                modal.error_hint = Some(err.clone());
                                this.status_detail = err;
                            }
                        }
                        cx.notify();
                    }
                }
                this.start_next_pending_run(cx);
            });
        })
        .detach();
    }


    fn run_explorer_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.accepts_run(cx) { return; }
        if self.confirming_unsaved || self.file_operation_busy() || self.pending_run_load.is_some() {
            self.status_detail = "正在处理文件或准备运行，请稍后重试".into();
            cx.notify();
            return;
        }
        let paths: Vec<PathBuf> = self.explorer.rows.iter()
            .filter_map(FileRow::file)
            .filter(|p| is_sas_path(p) && self.explorer.selected.contains(*p))
            .cloned()
            .collect();
        if paths.is_empty() {
            return;
        }
        let selected = paths.iter().map(|p| path_key(&p.to_string_lossy())).collect::<HashSet<_>>();
        let versions = self.groups.iter().flat_map(|g| &g.tabs).filter_map(|tab| {
            let path = tab.path.as_ref()?;
            let key = path_key(&path.to_string_lossy());
            (tab.is_editor() && selected.contains(&key)).then(||
                (key, (tab.nav_id, tab.edit_revision, tab.dirty, tab.title.clone())))
        }).collect::<HashMap<_, _>>();
        let dirty = versions.values().filter(|v| v.2).collect::<Vec<_>>();
        if dirty.is_empty() {
            self.prepare_run_batch(paths, cx);
            return;
        }
        self.confirming_unsaved = true;
        let seq = self.run_load_seq;
        let names = dirty.iter().take(6).map(|v| v.3.as_str()).collect::<Vec<_>>().join("\n");
        let answer = window.prompt(PromptLevel::Warning,
            &format!("选中的 {} 个程序尚未保存，如何运行？", dirty.len()), Some(&names), &[
                PromptButton::Ok("保存并运行".into()),
                PromptButton::Other("使用编辑器内容运行".into()),
                PromptButton::Cancel("取消".into()),
            ], cx);
        cx.spawn_in(window, async move |this, cx| {
            let answer = answer.await;
            let save = matches!(answer, Ok(0));
            let mut approved = matches!(answer, Ok(0 | 1));
            if save {
                for &(id, revision, dirty, _) in versions.values() {
                    if !dirty { continue; }
                    let task = this.update_in(cx, |this, window, cx| {
                        if this.run_load_seq != seq || !this.groups.iter().flat_map(|g| &g.tabs)
                            .any(|t| t.nav_id == id && t.edit_revision == revision) {
                            return Task::ready(false);
                        }
                        this.save_tab(id, window, cx)
                    });
                    let Ok(task) = task else { return };
                    if !task.await { approved = false; break; }
                }
            }
            let _ = this.update(cx, |this, cx| {
                this.confirming_unsaved = false;
                if !approved || this.run_load_seq != seq { return; }
                // 保存冲突另存为、变更路径或确认期间继续编辑都不能改跑另一个版本。
                let current = this.groups.iter().flat_map(|g| &g.tabs).filter_map(|t| {
                    let key = path_key(&t.path.as_ref()?.to_string_lossy());
                    (t.is_editor() && selected.contains(&key)).then_some((key, t))
                }).collect::<HashMap<_,_>>();
                if current.len() != versions.len() || versions.iter().any(|(key, v)| {
                    !current.get(key).is_some_and(|t| t.nav_id == v.0 && t.edit_revision == v.1 && (!save || !t.dirty))
                }) {
                    this.status_detail = "确认期间程序已变化，请重新运行".into();
                    cx.notify();
                    return;
                }
                this.prepare_run_batch(paths, cx);
            });
        }).detach();
    }

    fn prepare_run_batch(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        const MAX_BATCH_BYTES: usize = 128 * 1024 * 1024;
        let editors = self.groups.iter().flat_map(|g| &g.tabs).filter_map(|t| {
            Some((path_key(&t.path.as_ref()?.to_string_lossy()), (t.editor()?, t.dirty)))
        }).collect::<HashMap<_, _>>();
        let mut snapshots = Vec::with_capacity(paths.len());
        let mut budget = MAX_BATCH_BYTES;
        for path in &paths {
            let open = editors.get(&path_key(&path.to_string_lossy())).map(|(editor, dirty)| {
                (editor.read(cx).value().to_string(), if *dirty { "未保存编辑器" } else { "编辑器" })
            });
            if let Some((code, _)) = &open {
                let Some(remaining) = budget.checked_sub(code.len()) else {
                    self.push_error("批量源码超过 128 MiB，请分批运行".into());
                    cx.notify();
                    return;
                };
                budget = remaining;
            }
            snapshots.push((path.clone(), open));
        }
        self.invalidate_run_load();
        let seq = self.run_load_seq;
        let protect = self.batch_dependency_guard;
        // 仅冻结库名分组，执行时由引擎核对当前目录。刷新失败也属于有快照但无可信映射。
        let aliases = (!self.libraries.is_empty() || self.library_error.is_some()).then(|| {
            self.libraries.iter().filter_map(|lib| {
                Some((lib.name.to_ascii_uppercase(), lib.alias_group.as_ref()?.to_ascii_uppercase()))
            }).collect::<HashMap<_, _>>()
        });
        self.pending_run_load = paths.into_iter().next();
        self.status_detail = "正在准备批量运行快照…".into();
        cx.notify();
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            // 全批读取成功后才提交第一份，后续出队不再访问文件系统。
            let result = executor.spawn(async move {
                let mut runs = VecDeque::new();
                for (ordinal, (path, open)) in snapshots.into_iter().enumerate() {
                    let (code, source) = match open {
                        Some(snapshot) => snapshot,
                        None => {
                            let code = read_editor_text(&path).map_err(|e| format!("无法读取 {}: {e}", path.display()))?;
                            budget = budget.checked_sub(code.len()).ok_or("批量源码超过 128 MiB，请分批运行")?;
                            (code, "磁盘")
                        }
                    };
                    if !code.trim().is_empty() {
                        let key = BatchKey { batch: seq, ordinal };
                        let item = BatchItem { key, path, source, monitor: Default::default(), guard: None };
                        runs.push_back(PendingRun { item, code });
                    }
                }
                let plans = crate::lineage::analyze_batch_with_aliases(
                    runs.iter().map(|r| (r.item.key.ordinal, r.code.as_str())),
                    aliases.as_ref(),
                );
                for (run, plan) in runs.iter_mut().zip(plans) {
                    run.item.monitor.access_hint = plan.hint;
                    if protect { run.item.guard = Some(plan.dependencies); }
                }
                Ok::<_, String>(runs)
            }).await;
            let _ = this.update(cx, |this, cx| {
                if this.run_load_seq != seq { return; }
                this.pending_run_load = None;
                match result {
                    Ok(runs) if runs.is_empty() => this.status_detail = "没有可执行的 SAS 代码".into(),
                    Ok(mut runs) => {
                        this.status_detail = format!("已排队 {} 个程序", runs.len());
                        let queued = std::time::Instant::now();
                        for run in &mut runs { run.item.monitor.queued = Some(queued); }
                        this.pending_runs.extend(runs);
                        this.start_batch_clock(cx);
                        this.start_next_pending_run(cx);
                    }
                    Err(e) => {
                        this.status_detail = "批量运行已取消".into();
                        this.push_error(e);
                    }
                }
                cx.notify();
            });
        }).detach();
    }

    fn start_batch_clock(&mut self, cx: &mut Context<Self>) {
        if self.batch_tick.is_some() { return; }
        let executor = cx.background_executor().clone();
        self.batch_tick = Some(cx.spawn(async move |this, cx| {
            loop {
                executor.timer(std::time::Duration::from_secs(1)).await;
                let active = this.update(cx, |this, cx| {
                    if this.submitted_batch.is_none() && this.pending_runs.is_empty() {
                        this.batch_tick = None;
                        return false;
                    }
                    if (this.sidebar_visible && this.active_view == ActivityView::Run)
                        || this.active_tab().is_some_and(Tab::is_batch_overview)
                    {
                        cx.notify();
                    }
                    true
                });
                if !matches!(active, Ok(true)) { break; }
            }
        }));
    }

    fn invalidate_run_load(&mut self) {
        self.run_load_seq = self.run_load_seq.wrapping_add(1);
        self.pending_run_load = None;
    }

    fn record_batch_result(&mut self, item: BatchItem, outcome: BatchOutcome) {
        self.record_batch_result_with_digest(item, outcome, None);
    }

    fn record_batch_result_with_digest(
        &mut self,
        mut item: BatchItem,
        outcome: BatchOutcome,
        digest: Option<crate::batch_overview::RunDiagnosticDigest>,
    ) {
        // 历史不持有分析图；依赖阻断在记录结果之前完成。
        item.guard = None;
        let archived = item.monitor.has_archive();
        self.batch_history.push_front(BatchResult { item, outcome, digest });
        if archived {
            crate::batch_overview::trim_archives(
                self.batch_history.iter_mut().map(|result| &mut result.item.monitor),
                crate::batch_overview::ARCHIVE_BUDGET,
            );
        }
        while self.batch_history.len() > BATCH_HISTORY_LIMIT {
            if let Some(evicted) = self.batch_history.pop_back() {
                *self.batch_evicted.entry(evicted.item.key.batch).or_insert(0) += 1;
            }
        }
        self.batch_overview_rev = self.batch_overview_rev.wrapping_add(1);
    }

    fn skip_pending_runs(&mut self, reason: &'static str, skip: impl Fn(&BatchItem) -> bool) {
        self.resolve_pending_runs(None, |item| skip(item).then_some(reason));
    }

    // 受保护的队列只允许交换独立项，故一次正向遍历即可移除全部间接下游。
    // 显式移除、停止和断线的原因优先；不依赖随时可能被清空的结果历史。
    fn resolve_pending_runs(
        &mut self,
        failed: Option<&BatchItem>,
        skip: impl Fn(&BatchItem) -> Option<&'static str>,
    ) {
        let mut failures = HashMap::<u64, crate::lineage::BatchFailures>::new();
        if let Some(item) = failed && let Some(guard) = &item.guard {
            failures.entry(item.key.batch).or_default().mark(item.key.ordinal, guard.uncertain);
        }
        for run in std::mem::take(&mut self.pending_runs) {
            let key = run.item.key;
            let guard = run.item.guard.as_ref();
            let outcome = if let Some(reason) = skip(&run.item) {
                BatchOutcome::Skipped(reason)
            } else if let Some(block) = guard.and_then(|deps| failures.get(&key.batch)?.blocker(deps)) {
                let source = format!("#{}-{} 未成功", key.batch, block.ordinal + 1);
                BatchOutcome::Blocked(match block.table {
                    Some(table) => format!("{source} · 依赖 {}", table.key()),
                    None => format!("{source} · 表访问未确定，保守阻断"),
                })
            } else {
                self.pending_runs.push_back(run);
                continue;
            };
            if let Some(deps) = guard {
                failures.entry(key.batch).or_default().mark(key.ordinal, deps.uncertain);
            }
            self.record_batch_result(run.item, outcome);
        }
    }

    fn discard_pending_runs(&mut self, reason: &'static str) {
        self.skip_pending_runs(reason, |_| true);
        self.invalidate_run_load();
    }

    fn can_swap_pending(&self, i: usize, j: usize) -> bool {
        if i.abs_diff(j) != 1 { return false; }
        let (Some(a), Some(b)) = (self.pending_runs.get(i), self.pending_runs.get(j)) else { return false };
        match (&a.item.guard, &b.item.guard) {
            (None, None) => true,
            (Some(left), Some(right)) => a.item.key.batch == b.item.key.batch && !left.conflicts_with(right),
            _ => false,
        }
    }

    fn edit_pending_run(&mut self, key: BatchKey, action: QueueAction, cx: &mut Context<Self>) {
        // 按身份重新查找，不使用渲染时的列表位置操作已经出队的条目。
        let Some(i) = self.pending_runs.iter().position(|run| run.item.key == key) else { return };
        match action {
            QueueAction::Up if i > 0 && self.can_swap_pending(i, i - 1) => self.pending_runs.swap(i, i - 1),
            QueueAction::Down if self.can_swap_pending(i, i + 1) => self.pending_runs.swap(i, i + 1),
            QueueAction::Remove => self.skip_pending_runs("已从队列移除", |item| item.key == key),
            _ => return,
        }
        self.batch_overview_rev = self.batch_overview_rev.wrapping_add(1);
        cx.notify();
    }

    fn finish_run(&mut self, outcome: BatchOutcome, cx: &mut Context<Self>) {
        let issue = outcome.issue();
        if !matches!(outcome, BatchOutcome::Cancelled { .. } | BatchOutcome::Skipped(_) | BatchOutcome::Blocked(_)) {
            if let Some(Some(path)) = self.submitted_files.front() {
                if let Some(issue) = issue {
                    self.run_issues.insert(path.clone(), issue);
                } else {
                    self.run_issues.remove(path);
                }
            } else if let Some(ProgramScope::Untitled(eid)) = self.submitted_scopes.front() {
                if let Some(issue) = issue {
                    self.untitled_run_issues.insert(*eid, issue);
                } else {
                    self.untitled_run_issues.remove(eid);
                }
            }
        }
        self.finish_submitted_batch(outcome);
        self.dequeue_run(cx);
    }

    fn finish_submitted_batch(&mut self, outcome: BatchOutcome) {
        let Some(item) = self.submitted_batch.take() else { return };
        // 未收到 RunStarted 就失败或被跳过时，没有可供定位的回显。不能清掉同文件后续 F3 的快照。
        let scope = ProgramScope::file(&item.path);
        let digest = if matches!(
            outcome,
            BatchOutcome::Finished { .. } | BatchOutcome::Cancelled { .. } | BatchOutcome::Unknown(_)
        ) {
            if scope == self.active_output_scope {
                (self.log_index.batch_key == Some(item.key)).then(|| {
                    let summary = match &outcome {
                        BatchOutcome::Finished { summary, .. } => *summary,
                        _ => self.summary,
                    };
                    crate::batch_overview::summarize_diagnostics(
                        &self.log_lines,
                        &self.log_index.diagnostics,
                        summary,
                    )
                })
            } else {
                self.saved_outputs.get(&scope).and_then(|out| {
                    (out.log_index.batch_key == Some(item.key)).then(|| {
                        let summary = match &outcome {
                            BatchOutcome::Finished { summary, .. } => *summary,
                            _ => out.summary,
                        };
                        crate::batch_overview::summarize_diagnostics(
                            &out.log_lines,
                            &out.log_index.diagnostics,
                            summary,
                        )
                    })
                })
            }
        } else {
            None
        };
        let index = if scope == self.active_output_scope {
            Some(&mut self.log_index)
        } else {
            self.saved_outputs.get_mut(&scope).map(|out| &mut out.log_index)
        };
        if let Some(index) = index && index.batch_key == Some(item.key) {
            if index.source.as_ref().is_some_and(|s| s.rows.is_empty()) {
                index.source = None;
            } else if matches!(outcome, BatchOutcome::Unknown(_)) {
                index.end_step();
            }
            if matches!(outcome, BatchOutcome::Skipped(_)) { index.batch_key = None; }
        }
        if self.batch_stop_on_error && outcome.issue() == Some(RunIssue::Error) {
            self.skip_pending_runs("本批前序程序出错", |other| other.key.batch == item.key.batch);
        } else if item.guard.is_some() && !matches!(&outcome,
            BatchOutcome::Finished { summary, rtf_mismatch: false, .. } if summary.errors == 0)
        {
            self.resolve_pending_runs(Some(&item), |_| None);
        }
        let digest = digest.or_else(|| {
            let BatchOutcome::Finished { summary, .. } = &outcome else { return None };
            let mut diagnostics = crate::sas::log::Diagnostics::default();
            for (row, line) in item.monitor.log.iter().enumerate() { diagnostics.append(row, line); }
            Some(crate::batch_overview::summarize_diagnostics(&item.monitor.log, &diagnostics, *summary))
        });
        self.record_batch_result_with_digest(item, outcome, digest);
    }

    // 被跳过的程序也要按提交顺序出队，但不修改上一次运行的错误标记。
    fn dequeue_run(&mut self, cx: &mut Context<Self>) {
        self.submitted_files.pop_front();
        if let Some(ProgramScope::Untitled(eid)) = self.submitted_scopes.pop_front() {
            let scope = ProgramScope::Untitled(eid);
            if !self.has_untitled_tab(eid)
                && self.active_output_scope != scope
                && !self.submitted_scopes.contains(&scope)
            {
                self.saved_outputs.remove(&scope);
            }
            if !self.has_untitled_tab(eid) && !self.submitted_scopes.contains(&scope) {
                self.untitled_run_issues.remove(&eid);
            }
        }
        self.enforce_saved_outputs_budget();
        if self.submitted_files.is_empty() {
            if let Some(result) = self.stop_request.take().and_then(|stop| stop.result) && !self.recovering_session {
                self.status_detail = result;
            }
            if matches!(self.status, EngineStatus::Failed(_)) || self.recovering_session { return; }
            self.status = if self.resetting_libraries {
                EngineStatus::Connecting
            } else {
                EngineStatus::Ready
            };
            self.start_next_pending_run(cx);
        } else if !self.recovering_session && !matches!(self.status, EngineStatus::Failed(_)) {
            self.status = EngineStatus::Running;
        }
    }

    fn start_next_pending_run(&mut self, cx: &mut Context<Self>) {
        if self.status == EngineStatus::Running || !self.submitted_files.is_empty()
            || self.explorer_paths_busy || self.deleting_files() { return; }
        let Some(PendingRun { item, code }) = self.pending_runs.pop_front() else { return };
        self.submit_code(code, Some(item.path.clone()), Some(item), None, false, cx);
    }

    fn activate_view(&mut self, view: ActivityView, window: &mut Window, cx: &mut Context<Self>) {
        self.finish_explorer_create(true, window, cx);
        if self.sidebar_visible && self.active_view == view {
            self.sidebar_visible = false;
            self.focus_active_editor(window, cx);
        } else if view == ActivityView::Search {
            self.open_workspace_search(self.search.replace_mode, window, cx);
        } else {
            self.sidebar_visible = true;
            self.active_view = view;
        }
        cx.notify();
    }

    // 只从引擎 FIFO 队首取本次日志；同路径 F3 会替换面板，但不能替换批次存档。
    fn append_run_lines(&mut self, lines: Vec<LogLine>) {
        if let Some(item) = &mut self.submitted_batch { item.monitor.capture(&lines); }
        for line in lines {
            push_bounded_log_line(
                &mut self.log_lines,
                &mut self.log_bytes,
                &mut self.log_truncated,
                self.live_log_budget_bytes,
                LIVE_LOG_CRITICAL_EXTRA_BYTES,
                line,
            );
        }
    }

    // ---------- Project Manager ----------
    fn push_log_lines(&mut self, kind: LogKind, text: &str) {
        for line in text.lines() {
            push_bounded_log_line(
                &mut self.log_lines,
                &mut self.log_bytes,
                &mut self.log_truncated,
                self.live_log_budget_bytes,
                LIVE_LOG_CRITICAL_EXTRA_BYTES,
                LogLine {
                    chklog: false,
                    kind,
                    text: line.to_string(),
                },
            );
        }
        self.follow_log();
    }

    fn follow_log(&mut self) {
        let previous = self.log_index.len();
        self.log_index.append(&self.log_lines);
        if self.in_background_output_scope || self.log_index.len() == previous {
            return;
        }
        if self.find.target == Some(FindTarget::Log) {
            let results = &mut self.find.results;
            let first = results.hits.is_empty();
            results.append_log(&self.log_lines, &self.log_index);
            if first && let Some(row) = results.active().map(|hit| hit.line) && self.log_selection.drag.is_none() {
                self.reveal_log_row(row);
            }
            return;
        }
        if self.log_selection.drag.is_none() && self.goto_target != Some(FindTarget::Log) {
            self.log_scroll.scroll_to_bottom();
        }
    }

    fn push_error(&mut self, message: String) {
        let text = format!("[SASIDE] {message}");
        self.push_log_lines(LogKind::IdeError, &text);
        if !self.in_background_output_scope {
            self.bottom_tab = BottomTab::Log;
            self.panel_visible = true;
        }
    }

    fn focus_active_editor(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(group) = self.active_group() else {
            return;
        };
        let (gid, idx) = (group.id, group.active_tab);
        self.focus_tab_editor(gid, idx, window, cx);
    }

    // 项目路径的存在性与 Git 分支都在后台探测，避免慢网络路径阻塞每一帧渲染。
    fn refresh_project_statuses(&mut self, cx: &mut Context<Self>) {
        let mut specs: HashMap<String, (String, bool)> = HashMap::new();
        for p in self.projects.iter().filter(|p| p.enabled) {
            let root = normalize_path(&p.root_path);
            if root.is_empty() {
                continue;
            }
            specs
                .entry(path_key(&root))
                .and_modify(|(_, branch)| *branch = true)
                .or_insert((root, true));
        }
        for d in &self.detected_projects {
            let root = normalize_path(&d.root_path);
            if root.is_empty() {
                continue;
            }
            let check_branch = d.kind == DetectedKind::Git;
            specs
                .entry(path_key(&root))
                .and_modify(|(_, branch)| *branch |= check_branch)
                .or_insert((root, check_branch));
        }
        let specs: Vec<(String, String, bool)> = specs
            .into_iter()
            .map(|(key, (root, check_branch))| (key, root, check_branch))
            .collect();
        self.project_status_seq = self.project_status_seq.wrapping_add(1);
        let seq = self.project_status_seq;
        if specs.is_empty() {
            self.project_path_status.clear();
            cx.notify();
            return;
        }
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let statuses = executor
                .spawn(async move {
                    let mut statuses = HashMap::new();
                    for (key, root, check_branch) in specs {
                        let path = resolve_path(&root);
                        let exists = path.is_dir();
                        let branch = if exists && check_branch { git_branch(&path) } else { None };
                        statuses.insert(key, ProjectPathStatus { exists, branch });
                    }
                    statuses
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.project_status_seq != seq {
                    return;
                }
                this.project_path_status = statuses;
                cx.notify();
            });
        })
        .detach();
    }

    fn scan_detected_projects(&mut self, cx: &mut Context<Self>, notice: ProjectScanNotice) {
        self.project_scan_seq = self.project_scan_seq.wrapping_add(1);
        let seq = self.project_scan_seq;
        let settings = self.project_settings.clone();
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let detected = executor
                .spawn(async move { scan_projects(&settings) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.project_scan_seq != seq {
                    return;
                }
                this.detected_projects = detected;
                this.refresh_project_statuses(cx);
                if let Some(status) = notice.status(
                    this.projects.iter().filter(|p| p.enabled).count(),
                    this.detected_projects.len(),
                ) {
                    this.status_detail = status;
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn current_project_name(&self) -> String {
        let current_key = path_key(&self.workspace_dir.to_string_lossy());
        for p in &self.projects {
            if p.enabled && path_key(&p.root_path) == current_key {
                return p.name.clone();
            }
        }
        for d in &self.detected_projects {
            if path_key(&d.root_path) == current_key {
                return d.name.clone();
            }
        }
        self.workspace_dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.workspace_dir.display().to_string())
    }

    fn project_entries(&self, query: &str, filter_tags: bool) -> Vec<ProjectEntry> {
        let q = query.trim().to_lowercase();
        let current_key = path_key(&self.workspace_dir.to_string_lossy());
        let mut counts: HashMap<String, usize> = HashMap::new();
        for p in &self.projects {
            if p.enabled {
                *counts.entry(p.name.to_lowercase()).or_default() += 1;
            }
        }
        for d in &self.detected_projects {
            *counts.entry(d.name.to_lowercase()).or_default() += 1;
        }

        let selected_lower: Vec<String> = self
            .selected_project_tags
            .iter()
            .map(|t| t.to_lowercase())
            .collect();
        let mut favs: Vec<ProjectEntry> = Vec::new();
        for p in &self.projects {
            if !p.enabled {
                continue;
            }
            let root = normalize_path(&p.root_path);
            if root.is_empty() {
                continue;
            }
            let is_current = path_key(&root) == current_key;
            if is_current && self.project_settings.remove_current_project_from_list {
                continue;
            }
            if filter_tags
                && !selected_lower.is_empty()
                && !p
                    .tags
                    .iter()
                    .any(|t| selected_lower.contains(&t.to_lowercase()))
            {
                continue;
            }
            if !q.is_empty()
                && !p.name.to_lowercase().contains(&q)
                && !root.to_lowercase().contains(&q)
                && !p.tags.iter().any(|t| t.to_lowercase().contains(&q))
            {
                continue;
            }
            let status = self.project_path_status.get(&path_key(&root));
            let exists = status.map_or(true, |status| status.exists);
            let parent = parent_dir_name(&root);
            let branch = status.and_then(|status| status.branch.clone());
            favs.push(ProjectEntry {
                duplicate: counts.get(&p.name.to_lowercase()).copied().unwrap_or(0) > 1,
                name: p.name.clone(),
                root_path: root,
                tags: p.tags.clone(),
                source: ProjectSource::Saved,
                last_opened: p.last_opened,
                is_current,
                exists,
                parent,
                branch,
            });
        }
        match self.project_settings.sort_list {
            ProjectSort::Saved => {}
            ProjectSort::Name => favs.sort_by(|a, b| {
                a.name
                    .to_lowercase()
                    .cmp(&b.name.to_lowercase())
                    .then_with(|| a.root_path.to_lowercase().cmp(&b.root_path.to_lowercase()))
            }),
            ProjectSort::Path => {
                favs.sort_by(|a, b| a.root_path.to_lowercase().cmp(&b.root_path.to_lowercase()))
            }
            ProjectSort::Recent => favs.sort_by(|a, b| {
                b.last_opened
                    .cmp(&a.last_opened)
                    .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            }),
        }

        let mut detected: Vec<ProjectEntry> = Vec::new();
        for d in &self.detected_projects {
            let root = normalize_path(&d.root_path);
            let is_current = path_key(&root) == current_key;
            if is_current && self.project_settings.remove_current_project_from_list {
                continue;
            }
            if !q.is_empty()
                && !d.name.to_lowercase().contains(&q)
                && !root.to_lowercase().contains(&q)
            {
                continue;
            }
            let status = self.project_path_status.get(&path_key(&root));
            let exists = status.map_or(true, |status| status.exists);
            let branch = status.and_then(|status| status.branch.clone());
            detected.push(ProjectEntry {                duplicate: counts.get(&d.name.to_lowercase()).copied().unwrap_or(0) > 1,
                name: d.name.clone(),
                root_path: root.clone(),
                tags: Vec::new(),
                source: ProjectSource::Detected(d.kind),
                last_opened: 0,
                is_current,
                exists,
                parent: parent_dir_name(&root),
                branch,
            });
        }
        detected.sort_by(|a, b| {
            let rank = |s: ProjectSource| match s {
                ProjectSource::Detected(k) => k.rank(),
                ProjectSource::Saved => 0,
            };
            rank(a.source)
                .cmp(&rank(b.source))
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                .then_with(|| a.root_path.to_lowercase().cmp(&b.root_path.to_lowercase()))
        });
        favs.extend(detected);
        favs
    }

    fn style_tags(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        for tag in &self.project_settings.tags {
            let t = tag.trim();
            if !t.is_empty() && seen.insert(t.to_lowercase()) {
                out.push(t.to_string());
            }
        }
        for p in &self.projects {
            if !p.enabled {
                continue;
            }
            for tag in &p.tags {
                let t = tag.trim();
                if !t.is_empty() && seen.insert(t.to_lowercase()) {
                    out.push(t.to_string());
                }
            }
        }
        out
    }

    fn project_switch_blocked_by_run(&mut self, cx: &mut Context<Self>) -> bool {
        if self.resetting_libraries || self.iom_connecting {
            self.status_detail = "正在连接 SAS，请等待连接结束后再切换项目".into();
            cx.notify();
            return true;
        }
        // 引擎按提交顺序发送日志和结束事件；状态栏可能因连接事件先变为 Ready。
        if self.status == EngineStatus::Running || !self.submitted_files.is_empty()
            || !self.submitted_scopes.is_empty() || self.active_running_scope.is_some()
        {
            self.status_detail = "SAS 任务尚未结束，请等待或点击停止，待任务结束后再切换项目".into();
            cx.notify();
            return true;
        }
        false
    }

    fn open_project_path(
        &mut self,
        raw_root: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.picker_open = false;
        self.save_project_open = false;
        self.cancel_goto();
        if self.search.replacing {
            self.status_detail = "正在替换，请稍后切换项目".into();
            cx.notify();
            return;
        }
        let root = normalize_path(raw_root);
        let state_path = self.explorer_state_path.clone();
        let saving = self.workspace_saving.clone();
        let fallback_state = self.explorer_state.clone();
        self.project_open_seq = self.project_open_seq.wrapping_add(1);
        let seq = self.project_open_seq;
        let executor = cx.background_executor().clone();
        cx.spawn_in(window, async move |this, cx| {
            if let Some(wait) = saving {
                let _ = wait.recv().await;
                if !matches!(this.update(cx, |this, _| this.project_open_seq == seq), Ok(true)) {
                    return;
                }
            }
            let load_root = root.clone();
            let loaded = executor
                .spawn(async move {
                    let path = resolve_path(&load_root);
                    if !path.is_dir() {
                        return ProjectOpenLoad::Missing;
                    }
                    let display = display_path_for_save(&path);
                    let workspace_dir =
                        std::path::absolute(&path).unwrap_or_else(|_| path.clone());
                    let state = state_path
                        .as_deref()
                        .and_then(|p| crate::explorer_state::load_from(p).ok())
                        .unwrap_or(fallback_state);
                    let saved_ws = state.workspace_for(&workspace_dir);
                    let collapsed = saved_ws.is_some_and(|w| w.collapsed);
                    let expanded = saved_ws
                        .map(|w| crate::explorer_state::expanded_paths_for(&workspace_dir, &w.expanded_dirs))
                        .unwrap_or_default();
                    let rows = FileTree::collect(&workspace_dir, &expanded, None);
                    let first = rows
                        .iter()
                        .filter(|r| r.depth == 0)
                        .filter_map(FileRow::file)
                        .find(|p| is_sas_path(p))
                        .cloned();
                    ProjectOpenLoad::Ready {
                        display,
                        workspace_dir,
                        rows,
                        collapsed,
                        first,
                    }
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.project_open_seq != seq {
                    return;
                }
                this.show_config_recovery();
                let ProjectOpenLoad::Ready {
                    display,
                    workspace_dir,
                    rows,
                    collapsed,
                    first,
                } = loaded
                else {
                    this.status_detail = format!("项目路径不存在：{root}");
                    this.push_error(format!("项目路径不存在：{root}"));
                    cx.notify();
                    return;
                };
                let target_key = path_key(&root);
                let display_key = path_key(&display);
                let current_key = path_key(&this.workspace_dir.to_string_lossy());
                if target_key == current_key || display_key == current_key {
                    this.sidebar_visible = true;
                    this.active_view = ActivityView::Explorer;
                    this.explorer.collapsed = false;
                    this.persist_explorer_state(cx);
                    this.refresh_files(cx);
                    let name = this.current_project_name();
                    this.status_detail = format!("当前项目：{name}");
                    this.focus_active_editor(window, cx);
                    cx.notify();
                    return;
                }
                if this.project_switch_blocked_by_run(cx) { return; }
                this.confirm_unsaved(None, "切换项目", window, cx, move |this, window, cx| {
                    if this.project_open_seq != seq || this.project_switch_blocked_by_run(cx) { return; }
                    // 只在切换真正生效时丢弃未提交的批次，使旧项目的后台读取回调失效。
                    this.pending_runs.clear();
                    this.invalidate_run_load();
                    this.archive_key = None;
                    this.batch_performance = false;
                    this.batch_tick = None;
                    this.batch_history.clear();
                    this.batch_evicted.clear();
                    this.batch_filter = crate::batch_overview::BatchFilter::default();
                    this.qc_records.clear();
                    this.qc_origins.clear();
                    this.qc_export_notice = None;
                    this.run_issues.clear();
                    this.untitled_run_issues.clear();
                    this.pending_rtf_checks.clear();
                    this.sidebar_visible = true;
                    this.active_view = ActivityView::Explorer;
                    this.reset_diff_tabs_for_workspace(cx);
                    this.reset_editors(cx);
                    this.external_check_seq = this.external_check_seq.wrapping_add(1);
                    this.external_check_in_flight = false;
                    this.pending_external_recheck = false;
                    this.reset_libraries(true, cx);
                    this.saved_outputs.clear();
                    this.clear_output(cx);
                    this.active_output_scope = ProgramScope::Global;
                    this.search = WorkspaceSearch::new(window, cx);
                    this.workspace_epoch = this.workspace_epoch.wrapping_add(1);
                    this.workspace_dir = workspace_dir.clone();
                    if let Ok(mut nav) = this.macro_nav.write() {
                        nav.set_workspace_dir(workspace_dir.clone());
                    }
                    this.lineage_index.clear_for_workspace(workspace_dir);
                    this.lineage_dirty_tabs.clear();
                    this.lineage_tab_sync_tasks.clear();
                    this.lineage_selected_dataset = None;
                    this.lineage_selected_program = None;
                    this.batch_overview_rev = this.batch_overview_rev.wrapping_add(1);
                    this.batch_overview_cache.borrow_mut().take();
                    this.lineage_filter_text.clear();
                    this.lineage_query_input.update(cx, |input, cx| {
                        input.set_value("", window, cx);
                    });
                    this.lineage_scan_seq = this.lineage_scan_seq.wrapping_add(1);
                    this.lineage_scanning = false;
                    this.schedule_lineage_scan(cx);
                    this.nav_back_stack.clear();
                    this.cancel_macro_jump();
                    this.explorer = FileTree::from_rows(rows);
                    this.explorer.collapsed = collapsed;
                    this.explorer_delete_modal = None;
                    this.explorer_refresh_seq = this.explorer_refresh_seq.wrapping_add(1);
                    this.explorer_rename_seq = this.explorer_rename_seq.wrapping_add(1);
                    this.explorer_op_seq = this.explorer_op_seq.wrapping_add(1);
                    this.persist_explorer_state(cx);

                    let now = now_unix();
                    let mut changed = false;
                    for p in &mut this.projects {
                        let key = path_key(&p.root_path);
                        if (key == target_key || key == display_key) && p.last_opened < now {
                            p.last_opened = now;
                            changed = true;
                        }
                    }
                    if changed {
                        this.queue_workspace_write(WorkspaceWrite::Recent {
                            target_key, display_key, opened: now,
                        }, cx);
                    }

                    let name = this.current_project_name();
                    this.status_detail = format!("已打开项目：{name}");
                    if let Some(first) = first {
                        this.open_paths(&[first], None, Some(""), window, cx);
                    } else {
                        this.new_untitled(None, window, cx);
                    }
                    cx.notify();
                });
            });
        })
        .detach();
    }

    fn open_project_new_window(&mut self, raw_root: &str, cx: &mut Context<Self>) {
        self.picker_open = false;
        let root = normalize_path(raw_root);
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let load_root = root.clone();
            let loaded = executor
                .spawn(async move {
                    let path = resolve_path(&load_root);
                    if !path.is_dir() {
                        return ProjectNewWindowLoad::Missing;
                    }
                    match std::env::current_exe().and_then(|exe| {
                        std::process::Command::new(exe)
                            .arg(&path)
                            .current_dir(&path)
                            .spawn()
                    }) {
                        Ok(_) => ProjectNewWindowLoad::Opened,
                        Err(e) => ProjectNewWindowLoad::Failed(e.to_string()),
                    }
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                match loaded {
                    ProjectNewWindowLoad::Missing => {
                        this.status_detail = format!("项目路径不存在：{root}");
                        this.push_error(format!("项目路径不存在：{root}"));
                    }
                    ProjectNewWindowLoad::Opened => {
                        let name = Path::new(&root)
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| root.clone());
                        this.status_detail = format!("已在新窗口打开项目：{name}");
                    }
                    ProjectNewWindowLoad::Failed(error) => {
                        this.status_detail = format!("无法打开新窗口：{error}");
                        this.push_error(format!("无法在新窗口打开项目：{error}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn remove_project(&mut self, raw_root: &str, cx: &mut Context<Self>) {
        let key = path_key(raw_root);
        let before = self.projects.len();
        self.projects.retain(|p| path_key(&p.root_path) != key);
        if self.projects.len() != before {
            match save_projects(&self.projects) {
                Ok(()) => self.status_detail = "已从收藏项目移除".to_string(),
                Err(e) => {
                    self.projects_error = Some(e.clone());
                    self.push_error(e);
                }
            }
            self.refresh_project_statuses(cx);
        }
        cx.notify();
    }

    fn open_iom_connect_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.iom_open = true;
        self.iom_error = None;
        self.iom_error_from_engine = false;
        self.iom_eg_profiles.clear();
        self.iom_eg_notice = None;
        self.save_project_open = false;
        self.picker_open = false;
        self.cancel_goto();

        let host_empty = self.iom_host_input.read(cx).value().trim().is_empty();
        self.iom_host_input
            .update(cx, |input, cx| input.focus(window, cx));
        self.scan_eg_iom_profiles(window, cx, host_empty);
        cx.notify();
    }

    fn scan_eg_iom_profiles(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        only_if_host_empty: bool,
    ) {
        self.iom_scan_seq = self.iom_scan_seq.wrapping_add(1);
        let seq = self.iom_scan_seq;
        self.iom_eg_profiles.clear();
        self.iom_eg_notice = Some("正在扫描 SAS EG 配置...".to_string());
        let executor = cx.background_executor().clone();
        cx.spawn_in(window, async move |this, cx| {
            let scan = executor.spawn(async move { eg_config::scan() }).await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.iom_scan_seq != seq || !this.iom_open {
                    return;
                }
                let empty_notice = scan.empty_notice();
                this.iom_eg_profiles = scan.iom_servers;
                let host_empty = this.iom_host_input.read(cx).value().trim().is_empty();
                if this.iom_eg_profiles.len() == 1 && (!only_if_host_empty || host_empty) {
                    let profile = this.iom_eg_profiles[0].clone();
                    this.fill_iom_profile(&profile, window, cx);
                    this.iom_eg_notice = Some(format!(
                        "已从 SAS EG 配置填入：{}（{}:{}）。密码未自动读取，请手动输入。",
                        profile.name, profile.host, profile.port
                    ));
                    this.iom_password_input
                        .update(cx, |input, cx| input.focus(window, cx));
                } else if this.iom_eg_profiles.is_empty() {
                    this.iom_eg_notice = Some(empty_notice);
                } else if this.iom_eg_profiles.len() == 1 {
                    this.iom_eg_notice = Some(
                        "发现 1 个 SAS EG 工作区服务器配置，点击下方条目填入。".to_string(),
                    );
                } else {
                    this.iom_eg_notice = Some(format!(
                        "发现 {} 个 SAS EG 工作区服务器配置，点击下方条目填入。",
                        this.iom_eg_profiles.len()
                    ));
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn close_iom_connect_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.iom_open {
            return;
        }
        self.iom_open = false;
        self.iom_scan_seq = self.iom_scan_seq.wrapping_add(1);
        self.iom_error = None;
        self.iom_error_from_engine = false;
        self.iom_eg_profiles.clear();
        self.iom_eg_notice = None;
        self.focus_active_editor(window, cx);
        cx.notify();
    }

    fn fill_iom_profile(
        &mut self,
        profile: &EgIomProfile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.iom_host_input.update(cx, |input, cx| {
            input.set_value(profile.host.clone(), window, cx)
        });
        self.iom_port_input.update(cx, |input, cx| {
            input.set_value(profile.port.to_string(), window, cx)
        });
        self.iom_user_input.update(cx, |input, cx| {
            input.set_value(profile.user.clone(), window, cx)
        });
        self.iom_error = None;
        self.iom_error_from_engine = false;
    }

    fn reload_eg_iom_profiles(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.iom_open || self.iom_connecting {
            return;
        }
        self.iom_error = None;
        self.iom_error_from_engine = false;
        self.scan_eg_iom_profiles(window, cx, false);
        cx.notify();
    }

    fn pick_eg_iom_profile(
        &mut self,
        profile: &EgIomProfile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.iom_open || self.iom_connecting {
            return;
        }
        self.fill_iom_profile(profile, window, cx);
        self.iom_eg_notice = Some(format!(
            "已从 SAS EG 配置填入：{}（{}:{}）。密码未自动读取，请手动输入。",
            profile.name, profile.host, profile.port
        ));
        self.iom_password_input
            .update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    fn apply_iom_connect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.iom_open || self.iom_connecting {
            return;
        }
        if self.resetting_libraries || self.has_run_work() || self.status == EngineStatus::Connecting {
            self.iom_error = Some("SAS 正在运行或连接，请稍后再切换会话".into());
            cx.notify();
            return;
        }
        self.iom_scan_seq = self.iom_scan_seq.wrapping_add(1);
        let host = self.iom_host_input.read(cx).value().trim().to_string();
        let port_raw = self.iom_port_input.read(cx).value().trim().to_string();
        let user = self.iom_user_input.read(cx).value().trim().to_string();
        let password = self.iom_password_input.read(cx).value().to_string();
        if host.is_empty() {
            self.iom_error = Some("请输入服务器地址（主机名或 IP）".to_string());
            self.iom_error_from_engine = false;
            self.iom_host_input
                .update(cx, |input, cx| input.focus(window, cx));
            cx.notify();
            return;
        }
        if host.chars().any(char::is_whitespace) {
            self.iom_error = Some("服务器地址不能包含空格".to_string());
            self.iom_error_from_engine = false;
            self.iom_host_input
                .update(cx, |input, cx| input.focus(window, cx));
            cx.notify();
            return;
        }
        let port = match port_raw.parse::<i32>() {
            Ok(port) if (1..=65535).contains(&port) => port,
            _ => {
                self.iom_error = Some("请输入有效端口（1-65535）".to_string());
                self.iom_error_from_engine = false;
                self.iom_port_input
                    .update(cx, |input, cx| input.focus(window, cx));
                cx.notify();
                return;
            }
        };
        if !cfg!(test) {
            let save_result = crate::iom_config::IomConfig::new(&host, port as u16, &user, &password)
                .map(|cfg| cfg.with_io_options(self.iom_slow_disk_accel, self.fast_ods_staging))
                .and_then(|cfg| crate::iom_config::save(&cfg));
            if let Err(e) = save_result {
                self.push_log_lines(
                    LogKind::IdeError,
                    &format!("[SASIDE] 保存 IOM 连接配置失败: {e}"),
                );
            }
        }
        self.iom_error = None;
        self.iom_error_from_engine = false;
        self.iom_eg_notice = None;
        self.iom_connecting = true;
        self.status = EngineStatus::Connecting;
        self.status_detail = format!("正在连接 SAS IOM 工作区 {host}:{port}...");
        self.engine.pause_session();
        if !self.engine.connect(ConnectionConfig::iom(host, port, user, password)) {
            self.on_engine_event(EngineEvent::Stopped, window, cx);
        }
        cx.notify();
    }

    fn open_save_project_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current_key = path_key(&self.workspace_dir.to_string_lossy());
        let existing = self
            .projects
            .iter()
            .find(|p| path_key(&p.root_path) == current_key)
            .cloned();
        let folder = self
            .workspace_dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "项目".to_string());
        let name = existing
            .as_ref()
            .map(|p| p.name.clone())
            .unwrap_or(folder);
        let tags = existing
            .as_ref()
            .map(|p| p.tags.join(", "))
            .unwrap_or_default();
        self.save_project_open = true;
        self.picker_open = false;
        self.cancel_goto();
        self.iom_open = false;
        self.save_name_input.update(cx, |input, cx| {
            input.set_value(name, window, cx);
            input.focus(window, cx);
        });
        self.save_tags_input.update(cx, |input, cx| {
            input.set_value(tags, window, cx);
        });
        cx.notify();
    }

    fn apply_save_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.save_project_open {
            return;
        }
        let typed_name = self.save_name_input.read(cx).value().trim().to_string();
        let folder = self
            .workspace_dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "项目".to_string());
        let name = if typed_name.is_empty() {
            folder
        } else {
            typed_name
        };
        let tags_raw = self.save_tags_input.read(cx).value().to_string();
        let mut tags: Vec<String> = Vec::new();
        for part in tags_raw.split([',', '，']) {
            let t = part.trim();
            if !t.is_empty() && !tags.iter().any(|x| x.eq_ignore_ascii_case(t)) {
                tags.push(t.to_string());
            }
        }
        let root = self.workspace_dir.clone();
        self.save_project_open = false;
        self.focus_active_editor(window, cx);
        cx.notify();
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let load_root = root.clone();
            let root_display = executor
                .spawn(async move { display_path_for_save(&load_root) })
                .await;
            let saved_name = name.clone();
            let prepared = this.update(cx, |this, cx| {
                let key = path_key(&root_display);
                let now = now_unix();
                if let Some(existing) = this
                    .projects
                    .iter_mut()
                    .find(|p| path_key(&p.root_path) == key)
                {
                    existing.name = name.clone();
                    existing.root_path = root_display;
                    existing.tags = tags;
                    existing.enabled = true;
                    existing.last_opened = now;
                } else {
                    this.projects.push(Project {
                        name: name.clone(),
                        root_path: root_display,
                        tags,
                        enabled: true,
                        last_opened: now,
                        profile: None,
                    });
                }
                cx.notify();
                this.projects.clone()
            });
            let Ok(projects) = prepared else { return };
            let result = executor
                .spawn(async move { save_projects(&projects) })
                .await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(()) => {
                        this.projects_error = None;
                        this.status_detail = format!("已保存项目：{saved_name}");
                    }
                    Err(e) => {
                        this.projects_error = Some(e.clone());
                        this.push_error(e);
                    }
                }
                this.refresh_project_statuses(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn close_save_project_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.save_project_open {
            return;
        }
        self.save_project_open = false;
        self.focus_active_editor(window, cx);
        cx.notify();
    }

    fn open_project_picker(
        &mut self,
        new_window: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.picker_open = true;
        self.picker_new_window = new_window;
        self.save_project_open = false;
        self.cancel_goto();
        self.iom_open = false;
        self.picker_input.update(cx, |input, cx| {
            input.set_value("", window, cx);
            input.focus(window, cx);
        });
        cx.notify();
    }

    fn picker_entries(&self, cx: &Context<Self>) -> Vec<ProjectEntry> {
        let query = self.picker_input.read(cx).value().to_string();
        self.project_entries(&query, false)
    }

    fn apply_project_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.picker_open {
            return;
        }
        let entries = self.picker_entries(cx);
        let Some(first) = entries.first() else {
            return;
        };
        let root = first.root_path.clone();
        if self.picker_new_window {
            self.open_project_new_window(&root, cx);
        } else {
            self.open_project_path(&root, window, cx);
        }
    }

    fn close_project_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.picker_open {
            return;
        }
        self.picker_open = false;
        self.focus_active_editor(window, cx);
        cx.notify();
    }

    fn open_projects_json(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match ensure_projects_file() {
            Ok(path) => {
                self.picker_open = false;
                self.save_project_open = false;
                self.open_path(path, window, cx);
            }
            Err(e) => {
                self.status_detail = e.clone();
                self.push_error(e);
                cx.notify();
            }
        }
    }

    fn open_project_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match ensure_settings_file() {
            Ok(path) => {
                self.picker_open = false;
                self.save_project_open = false;
                self.open_path(path, window, cx);
            }
            Err(e) => {
                self.status_detail = e.clone();
                self.push_error(e);
                cx.notify();
            }
        }
    }

    fn refresh_projects(&mut self, cx: &mut Context<Self>) {
        match load_projects() {
            Ok(list) => {
                self.projects = list;
                self.projects_error = None;
            }
            Err(e) => {
                self.projects_error = Some(e.clone());
                self.push_error(e);
            }
        }
        match load_settings(&self.settings_path) {
            Ok(settings) => {
                self.project_settings = settings;
                self.repaint_theme(cx);
            }
            Err(e) => {
                self.status_detail = e.clone();
                self.push_error(e);
            }
        }
        self.detected_projects = Vec::new();
        self.scan_detected_projects(cx, ProjectScanNotice::Refresh);
        self.show_config_recovery();
        cx.notify();
    }

    fn maybe_reload_config_after_save(&mut self, path: &Path, cx: &mut Context<Self>) {
        let key = path_key(&path.to_string_lossy());
        if key == path_key(&projects_file().to_string_lossy()) {
            match load_projects() {
                Ok(list) => {
                    self.projects = list;
                    self.projects_error = None;
                    self.status_detail = "projects.json 已保存并重新加载".to_string();
                    self.refresh_project_statuses(cx);
                }
                Err(e) => {
                    self.projects_error = Some(e.clone());
                    self.status_detail = "projects.json 格式错误，未应用更改".to_string();
                    self.push_error(e);
                }
            }
        } else if key == path_key(&self.settings_path.to_string_lossy()) {
            match load_settings(&self.settings_path) {
                Ok(settings) => {
                    self.project_settings = settings;
                    self.repaint_theme(cx);
                    self.scan_detected_projects(cx, ProjectScanNotice::SettingsSaved);
                }
                Err(e) => {
                    self.status_detail = "settings.json 格式错误，未应用更改".to_string();
                    self.push_error(e);
                }
            }
        }
        self.show_config_recovery();
    }

    fn cycle_project_sort(&mut self, cx: &mut Context<Self>) {
        self.project_settings.sort_list = self.project_settings.sort_list.next();
        if let Err(e) = save_settings(&self.project_settings) {
            self.push_error(e);
        }
        cx.notify();
    }

    fn toggle_project_grouping(&mut self, cx: &mut Context<Self>) {
        self.project_settings.group_list = !self.project_settings.group_list;
        if let Err(e) = save_settings(&self.project_settings) {
            self.push_error(e);
        }
        cx.notify();
    }

    fn toggle_project_group(&mut self, key: &str, cx: &mut Context<Self>) {
        if let Some(pos) = self
            .collapsed_project_groups
            .iter()
            .position(|k| k == key)
        {
            self.collapsed_project_groups.remove(pos);
        } else {
            self.collapsed_project_groups.push(key.to_string());
        }
        cx.notify();
    }

    fn toggle_tag_filter(&mut self, tag: &str, cx: &mut Context<Self>) {
        if let Some(pos) = self
            .selected_project_tags
            .iter()
            .position(|t| t.eq_ignore_ascii_case(tag))
        {
            self.selected_project_tags.remove(pos);
        } else {
            self.selected_project_tags.push(tag.to_string());
        }
        cx.notify();
    }

    fn current_theme(&self) -> &'static ColorTheme {
        self.theme_picker.as_ref().and_then(|picker| picker.selected)
            .unwrap_or_else(|| ColorTheme::lookup(&self.project_settings.color_theme))
    }

    fn update_appearance(&mut self, appearance: WindowAppearance, cx: &mut Context<Self>) {
        self.appearance = appearance;
        if self.current_theme().palette.is_none() {
            self.repaint_theme(cx);
        } else if self.theme_picker.is_some() {
            cx.notify(); // 更新“跟随系统”一行的色块，不覆盖固定主题的预览。
        }
    }

    fn repaint_theme(&mut self, cx: &mut Context<Self>) {
        apply_color_theme(self.current_theme(), self.appearance, cx);
        self.repaint_bracket_marks(cx);
        if !self.ensure_find_current(cx) { return; }
        self.paint_find_marks(cx);
        self.show_find_hit(false, cx);
    }

    fn sync_tab_bracket_marks(&mut self, gi: usize, ti: usize, cx: &mut Context<Self>) {
        let Some(tab) = self.groups.get_mut(gi).and_then(|g| g.tabs.get_mut(ti)) else {
            return;
        };
        let is_sas = tab.is_sas();
        let (selection, text) = match &tab.content {
            TabContent::Editor(editor) => {
                let state = editor.read(cx);
                (state.selected_range(), state.text().clone())
            }
            _ => return,
        };
        let Some(marks) = tab.bracket_marks.as_mut() else {
            return;
        };
        if marks.last_is_sas == is_sas
            && marks.last_selection.as_ref() == Some(&selection)
            && marks
                .last_source
                .as_ref()
                .is_some_and(|s| rope_chunks_eq(s, &text))
        {
            return;
        }
        marks.last_source = Some(text.clone());
        marks.last_selection = Some(selection.clone());
        marks.last_is_sas = is_sas;
        let next = if is_sas && rope_has_candidate_bracket(&text, &selection) {
            crate::syntax::find_matching_bracket(&text.to_string(), selection)
        } else {
            None
        };
        if marks.matched != next {
            marks.matched = next;
            paint_bracket_marks(marks, cx);
        }
    }

    fn sync_editor_bracket_marks(&mut self, editor_id: EntityId, cx: &mut Context<Self>) {
        let Some((gi, ti)) = self.groups.iter().enumerate().find_map(|(gi, g)| {
            g.tabs
                .iter()
                .position(|t| t.editor().is_some_and(|e| e.entity_id() == editor_id))
                .map(|ti| (gi, ti))
        }) else {
            return;
        };
        self.sync_tab_bracket_marks(gi, ti, cx);
    }

    fn repaint_bracket_marks(&self, cx: &mut Context<Self>) {
        for group in &self.groups {
            for tab in &group.tabs {
                if let Some(marks) = &tab.bracket_marks
                    && marks.matched.is_some()
                {
                    paint_bracket_marks(marks, cx);
                }
            }
        }
    }

    fn open_theme_picker(&mut self, previous_focus: Option<FocusHandle>, window: &mut Window, cx: &mut Context<Self>) {
        if !self.accepts_file_drop() || self.search.confirming || window.has_active_prompt() {
            return;
        }
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("搜索颜色主题（名称或分类）"));
        let sub = cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
            let Some(picker) = &this.theme_picker else { return };
            match event {
                InputEvent::Change => {
                    let matches = picker.matches(cx);
                    let saved = ColorTheme::lookup(&this.project_settings.color_theme);
                    let selected = if matches.contains(&saved) { Some(saved) } else { matches.first().copied() };
                    this.preview_theme(selected, cx);
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => this.confirm_theme(window, cx),
                _ => {}
            }
        });
        self.theme_picker = Some(ThemePicker {
            input: input.clone(),
            _sub: sub,
            previous_focus,
            selected: Some(self.current_theme()),
            error: None,
            confirming: false,
        });
        input.update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    fn preview_theme(&mut self, choice: Option<&'static ColorTheme>, cx: &mut Context<Self>) {
        let Some(picker) = &mut self.theme_picker else { return };
        if picker.selected != choice {
            picker.selected = choice;
            picker.error = None;
            self.repaint_theme(cx);
        }
    }

    fn step_theme(&mut self, previous: bool, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let Some(picker) = &self.theme_picker else { return };
        let choices = picker.matches(cx);
        let Some(i) = choices.iter().position(|&t| Some(t) == picker.selected) else { return };
        let next = if previous { i + choices.len() - 1 } else { i + 1 };
        self.preview_theme(Some(choices[next % choices.len()]), cx);
    }

    fn close_theme_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(picker) = self.theme_picker.take() else { return };
        if picker.selected.is_some_and(|choice| choice != self.current_theme()) {
            self.repaint_theme(cx);
        }
        if let Some(focus) = picker.previous_focus {
            focus.focus(window, cx);
        } else {
            self.focus_active_editor(window, cx);
        }
        cx.notify();
    }

    fn confirm_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(picker) = &mut self.theme_picker else { return };
        if picker.confirming {
            return;
        }
        let Some(choice) = picker.selected else { return };
        picker.confirming = true;
        let choice_id = choice.id;
        let settings_path = self.settings_path.clone();
        let candidate_paths: Vec<PathBuf> = self
            .groups
            .iter()
            .flat_map(|g| &g.tabs)
            .filter_map(|tab| tab.path.as_ref())
            .filter(|path| {
                path.file_name()
                    .is_some_and(|name| name.eq_ignore_ascii_case("settings.json"))
            })
            .cloned()
            .collect();
        let executor = cx.background_executor().clone();
        cx.spawn_in(window, async move |this, cx| {
            let load_settings = settings_path.clone();
            let matching = executor
                .spawn(async move {
                    let key = path_key(&display_path_for_save(&load_settings));
                    candidate_paths
                        .into_iter()
                        .filter(|path| path_key(&display_path_for_save(path)) == key)
                        .collect::<HashSet<PathBuf>>()
                })
                .await;
            let mut editors = Vec::new();
            let checked = this.update_in(cx, |this, _window, cx| {
                let Some(picker) = &mut this.theme_picker else { return false };
                if picker.selected.map(|t| t.id) != Some(choice_id) {
                    picker.confirming = false;
                    cx.notify();
                    return false;
                }
                for tab in this.groups.iter().flat_map(|g| &g.tabs) {
                    let Some(path) = &tab.path else { continue };
                    if !matching.contains(path) {
                        continue;
                    }
                    if tab.dirty {
                        picker.confirming = false;
                        picker.error =
                            Some("settings.json 有未保存的修改，请先保存再切换主题。".into());
                        cx.notify();
                        return false;
                    }
                    if let Some(editor) = tab.editor() {
                        editors.push(editor.clone());
                    }
                }
                true
            });
            if !matches!(checked, Ok(true)) {
                return;
            }
            let save_path = settings_path.clone();
            let result = executor
                .spawn(async move {
                    save_color_theme(&save_path, choice_id).map(|text| {
                        let stamp = read_editor_text_with_stamp(&save_path)
                            .ok()
                            .map(|(_, s)| s);
                        (text, stamp)
                    })
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                let (updated, stamp) = match result {
                    Ok(pair) => pair,
                    Err(e) => {
                        if let Some(picker) = &mut this.theme_picker {
                            picker.confirming = false;
                            picker.error = Some(format!("主题未保存：{e}"));
                            cx.notify();
                        }
                        return;
                    }
                };
                this.project_settings.color_theme = choice_id.into();
                let editor_ids: HashSet<EntityId> =
                    editors.iter().map(|e| e.entity_id()).collect();
                for editor in editors {
                    editor.update(cx, |state, cx| {
                        let range = state.selected_range();
                        let reversed = state.is_selection_reversed();
                        state.set_value(updated.clone(), window, cx);
                        state.set_selected_range_with_direction(range, reversed, cx);
                    });
                    if this.find.target == Some(FindTarget::Editor(editor.entity_id())) {
                        this.refresh_find(false, cx);
                    }
                }
                for tab in this.groups.iter_mut().flat_map(|g| g.tabs.iter_mut()) {
                    if tab
                        .editor()
                        .is_some_and(|e| editor_ids.contains(&e.entity_id()))
                    {
                        tab.disk_stamp = stamp.clone();
                        tab.external_change = None;
                        tab.ignored_external_stamp = None;
                    }
                }
                if this.theme_picker.is_some() {
                    this.close_theme_picker(window, cx);
                } else {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn dismiss_overlays(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.explorer_delete_modal.is_some() {
            self.close_explorer_delete_modal(window, cx);
        } else if self.shortcuts_modal_open {
            self.close_shortcuts_modal(cx);
        } else if self.column_stats_modal.is_some() {
            self.close_column_stats_modal(cx);
        } else if self.file_properties.is_some() {
            self.close_file_properties(window, cx);
        } else if self.snippet_modal.is_some() {
            self.close_snippet_manager(window, cx);
        } else if self.theme_picker.is_some() {
            self.close_theme_picker(window, cx);
        } else if self.iom_open {
            self.close_iom_connect_modal(window, cx);
        } else if self.save_project_open {
            self.close_save_project_modal(window, cx);
        } else if self.picker_open {
            self.close_project_picker(window, cx);
        } else if self.search.confirming {
            self.search.confirming = false;
            cx.notify();
        } else if self.goto_target.is_some() {
            self.close_goto(window, cx);
        } else if self.find.target.is_some() && self.find.target == self.focused_target(window, cx) {
            self.close_find(window, cx);
        } else if self.log_focus.is_focused(window) {
            self.log_jump = None;
            cx.notify();
        } else if self.explorer_focus.is_focused(window)
            && self
                .explorer_clipboard
                .as_ref()
                .is_some_and(|c| c.cut)
        {
            self.explorer_clipboard = None;
            self.status_detail = "已取消剪切".into();
            cx.notify();
        }
    }

    fn toggle_panel(&mut self, cx: &mut Context<Self>) {
        self.panel_visible = !self.panel_visible;
        cx.notify();
    }

    fn dock_panel(&mut self, target: DockTarget, cx: &mut Context<Self>) {
        self.panel_dock = target;
        self.panel_visible = true;
        cx.notify();
    }

    fn reset_resize(&mut self, drag: ResizeDrag) {
        match drag {
            ResizeDrag::FindWidth => self.find.width = FIND_DEFAULT_WIDTH,
            ResizeDrag::Sidebar => self.sidebar_width = SIDEBAR_DEFAULT_WIDTH,
            ResizeDrag::LibrariesHeight => self.libraries_height = LIBRARIES_DEFAULT_HEIGHT,
            ResizeDrag::PanelHeight => self.panel_height = PANEL_DEFAULT_HEIGHT,
            ResizeDrag::PanelWidthLeft | ResizeDrag::PanelWidthRight => {
                self.panel_width = PANEL_DEFAULT_WIDTH;
            }
        }
    }

    fn on_resize_drag(
        &mut self,
        drag: &ResizeDrag,
        event: &DragMoveEvent<ResizeDrag>,
        cx: &mut Context<Self>,
    ) {
        let drag = *drag;
        let x = f32::from(event.event.position.x);
        let y = f32::from(event.event.position.y);
        let left = f32::from(event.bounds.left());
        let top = f32::from(event.bounds.top());
        let width = f32::from(event.bounds.size.width);
        let height = f32::from(event.bounds.size.height);
        let sidebar_w = if self.sidebar_visible {
            self.sidebar_width
        } else {
            0.
        };
        let main_w = (width - ACTIVITY_BAR_WIDTH - sidebar_w).max(0.);
        let mut changed = self.active_resize != Some(drag);
        self.active_resize = Some(drag);
        match drag {
            ResizeDrag::FindWidth => {
                let available = (width - FIND_RIGHT_MARGIN).max(FIND_MIN_WIDTH);
                // 鼠标位于 6px 拖动条中心，右边缘保持不动。
                let new = (left + width - FIND_RIGHT_MARGIN - x + 3.).clamp(FIND_MIN_WIDTH, available);
                if (new - self.find.width).abs() > 0.5 {
                    self.find.width = new;
                    changed = true;
                }
            }
            ResizeDrag::Sidebar => {
                let max = (width - ACTIVITY_BAR_WIDTH - EDITOR_MIN_WIDTH)
                    .clamp(SIDEBAR_MIN_WIDTH, SIDEBAR_MAX_WIDTH);
                let new = (x - left - ACTIVITY_BAR_WIDTH).clamp(SIDEBAR_MIN_WIDTH, max);
                if (new - self.sidebar_width).abs() > 0.5 {
                    self.sidebar_width = new;
                    changed = true;
                }
            }
            ResizeDrag::LibrariesHeight => {
                let min = SIDEBAR_SECTION_MIN_HEIGHT;
                let new = (top + height - y + 3.).clamp(min, (height - min).max(min));
                if (new - self.libraries_height).abs() > 0.5 {
                    self.libraries_height = new;
                    changed = true;
                }
            }
            ResizeDrag::PanelHeight => {
                let max = (height - EDITOR_MIN_HEIGHT).max(PANEL_MIN_HEIGHT);
                let new = (top + height - y).clamp(PANEL_MIN_HEIGHT, max);
                if (new - self.panel_height).abs() > 0.5 {
                    self.panel_height = new;
                    changed = true;
                }
            }
            ResizeDrag::PanelWidthLeft => {
                let max = (main_w - EDITOR_MIN_WIDTH)
                    .clamp(PANEL_MIN_WIDTH, PANEL_MAX_WIDTH);
                let main_left = left + ACTIVITY_BAR_WIDTH + sidebar_w;
                let new = (x - main_left).clamp(PANEL_MIN_WIDTH, max);
                if (new - self.panel_width).abs() > 0.5 {
                    self.panel_width = new;
                    changed = true;
                }
            }
            ResizeDrag::PanelWidthRight => {
                let max = (main_w - EDITOR_MIN_WIDTH)
                    .clamp(PANEL_MIN_WIDTH, PANEL_MAX_WIDTH);
                let main_right = left + width;
                let new = (main_right - x).clamp(PANEL_MIN_WIDTH, max);
                if (new - self.panel_width).abs() > 0.5 {
                    self.panel_width = new;
                    changed = true;
                }
            }
        }
        if changed {
            cx.notify();
        }
    }

    fn on_panel_drag_move(
        &mut self,
        event: &DragMoveEvent<PanelDrag>,
        cx: &mut Context<Self>,
    ) {
        let left = f32::from(event.bounds.left());
        let width = f32::from(event.bounds.size.width);
        let x = f32::from(event.event.position.x);
        let target = if x < left + width / 3. {
            DockTarget::Left
        } else if x > left + width * 2. / 3. {
            DockTarget::Right
        } else {
            DockTarget::Bottom
        };
        if self.dock_drop_target != Some(target) {
            self.dock_drop_target = Some(target);
            cx.notify();
        }
    }

    fn on_panel_drop(&mut self, _drag: &PanelDrag, cx: &mut Context<Self>) {
        if let Some(target) = self.dock_drop_target.take() {
            self.panel_dock = target;
            self.panel_visible = true;
            cx.notify();
        }
    }

    fn comment_active_editor(
        &mut self,
        uncomment: bool,
        require_focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.theme_picker.is_some()
            || self.iom_open
            || self.picker_open
            || self.save_project_open
            || self.search.replacing
            || self.snippet_modal.is_some()
            || self.file_properties.is_some()
            || self.explorer_delete_modal.is_some()
        {
            return;
        }
        let Some(editor) = self.active_tab().and_then(Tab::editor).cloned() else {
            return;
        };
        if require_focus && !editor.read(cx).focus_handle(cx).is_focused(window) {
            return;
        }
        if !require_focus {
            editor.update(cx, |state, cx| state.focus(window, cx));
        }
        editor.update(cx, |state, cx| {
            let text = state.value().to_string();
            let sel = state.selected_range();
            let reversed = state.is_selection_reversed();
            let edit = if uncomment {
                crate::syntax::uncomment_lines(&text, sel)
            } else {
                crate::syntax::comment_lines(&text, sel)
            };
            if let Some(edit) = edit {
                state.set_selected_range(edit.replace_range, cx);
                state.replace(edit.replacement, window, cx);
                state.set_selected_range_with_direction(edit.new_selection, reversed, cx);
            }
        });
    }

    fn transform_active_editor_case(
        &mut self,
        uppercase: bool,
        require_focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.theme_picker.is_some()
            || self.iom_open
            || self.picker_open
            || self.save_project_open
            || self.search.replacing
            || self.snippet_modal.is_some()
            || self.file_properties.is_some()
            || self.explorer_delete_modal.is_some()
        {
            return;
        }
        let Some(editor) = self.active_tab().and_then(Tab::editor).cloned() else {
            return;
        };
        if require_focus && !editor.read(cx).focus_handle(cx).is_focused(window) {
            return;
        }
        if !require_focus {
            editor.update(cx, |state, cx| state.focus(window, cx));
        }
        editor.update(cx, |state, cx| {
            let sel = state.selected_range();
            if sel.is_empty() {
                return;
            }
            let text = state.value().to_string();
            let start = sel.start.min(sel.end).min(text.len());
            let end = sel.start.max(sel.end).min(text.len());
            if start >= end || !text.is_char_boundary(start) || !text.is_char_boundary(end) {
                return;
            }
            let selected = &text[start..end];
            let transformed = if uppercase {
                selected.to_uppercase()
            } else {
                selected.to_lowercase()
            };
            if transformed == selected {
                return;
            }
            let reversed = state.is_selection_reversed();
            let new_end = start + transformed.len();
            state.set_selected_range(start..end, cx);
            state.replace(transformed, window, cx);
            state.set_selected_range_with_direction(start..new_end, reversed, cx);
        });
    }

    fn editor_command(
        &mut self,
        action: Box<dyn Action>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = self.active_tab().and_then(|tab| tab.editor().cloned()) else {
            return;
        };
        editor.update(cx, |state, cx| state.focus(window, cx));
        window.dispatch_action(action, cx);
    }

    fn active_editor_selected_text(&self, cx: &App) -> Option<String> {
        let editor = self.active_tab().and_then(Tab::editor)?;
        let state = editor.read(cx);
        let range = state.selected_range();
        if range.is_empty() {
            return None;
        }
        let text = state.value().to_string();
        let start = range.start.min(text.len());
        let end = range.end.min(text.len());
        if start >= end || !text.is_char_boundary(start) || !text.is_char_boundary(end) {
            return None;
        }
        let selected = &text[start..end];
        if selected.trim().is_empty() {
            None
        } else {
            Some(selected.to_string())
        }
    }

    fn leading_space_backspace_len(before_cursor: &str, tab_size: usize) -> usize {
        if tab_size <= 1 || before_cursor.is_empty() {
            return 0;
        }
        if !before_cursor.bytes().all(|b| b == b' ' || b == b'\t') {
            return 0;
        }
        let trailing_spaces = before_cursor
            .bytes()
            .rev()
            .take_while(|&b| b == b' ')
            .count();
        if trailing_spaces <= 1 {
            0
        } else {
            trailing_spaces.min(tab_size)
        }
    }

    fn try_smart_backspace_in_editor(
        &self,
        editor: &Entity<EditorState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.snippet_modal.is_some()
            || self.file_properties.is_some()
            || self.explorer_delete_modal.is_some()
            || self.theme_picker.is_some()
            || self.iom_open
            || self.picker_open
            || self.save_project_open
            || self.update_modal_open
            || self.shortcuts_modal_open
            || self.column_stats_modal.is_some()
        {
            return false;
        }
        let utf16_delete_range = {
            use gpui_kit::component::input::RopeExt as _;
            let state = editor.read(cx);
            if !state.focus_handle(cx).is_focused(window)
                || !state.is_editable()
                || state.is_composing()
                || state.selections().len() > 1
                || !state.selected_range().is_empty()
            {
                return false;
            }
            let cursor = state.selected_range().end;
            let rope = state.text();
            let row = rope.offset_to_point(cursor).row;
            let line_start = rope.line_start_offset(row);
            let before_cursor = rope.slice(line_start..cursor).to_string();
            let delete_len = Self::leading_space_backspace_len(&before_cursor, 4);
            if delete_len == 0 {
                return false;
            }
            let start_utf16 = rope.offset_to_offset_utf16(cursor - delete_len);
            let end_utf16 = rope.offset_to_offset_utf16(cursor);
            start_utf16..end_utf16
        };
        editor.update(cx, |state, cx| {
            gpui_kit::EntityInputHandler::replace_text_in_range(
                state,
                Some(utf16_delete_range),
                "",
                window,
                cx,
            );
        });
        true
    }

    fn try_expand_snippet_in_editor(
        &mut self,
        editor: &Entity<EditorState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.snippet_modal.is_some()
            || self.file_properties.is_some()
            || self.explorer_delete_modal.is_some()
            || self.theme_picker.is_some()
            || self.iom_open
            || self.picker_open
            || self.save_project_open
            || self.update_modal_open
            || self.shortcuts_modal_open
            || self.column_stats_modal.is_some()
        {
            return false;
        }
        let (text, cursor) = {
            let state = editor.read(cx);
            if !state.focus_handle(cx).is_focused(window)
                || !state.is_editable()
                || state.is_composing()
                || state.selections().len() > 1
                || !state.selected_range().is_empty()
            {
                return false;
            }
            (state.value().to_string(), state.selected_range().end)
        };
        let expansion = self
            .snippets
            .read()
            .ok()
            .and_then(|list| crate::snippets::match_snippet_at_cursor(&text, cursor, &list));
        let Some(exp) = expansion else {
            return false;
        };
        editor.update(cx, |state, cx| {
            state.dismiss_completion_overlay(cx);
            state.set_selected_range(exp.replace_range, cx);
            state.replace(exp.replacement, window, cx);
            state.set_selected_range(exp.caret_offset..exp.caret_offset, cx);
            state.dismiss_completion_overlay(cx);
        });
        true
    }

    fn open_add_snippet_from_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(selected) = self.active_editor_selected_text(cx) {
            let normalized = crate::snippets::normalize_selected_code(&selected);
            self.open_snippet_manager(Some(normalized), window, cx);
        } else {
            self.status_detail = "请先在编辑器中选中代码，再添加到代码片段".to_string();
            self.open_snippet_manager(None, window, cx);
        }
    }

    fn open_snippet_manager(
        &mut self,
        prefill_body: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let previous_focus = window.focused(cx);
        let filter_input = cx.new(|cx| InputState::new(window, cx).placeholder("搜索指令或说明…"));
        let trigger_input = cx.new(|cx| InputState::new(window, cx).placeholder("例如 sql、my_rpt"));
        let desc_input = cx.new(|cx| InputState::new(window, cx).placeholder("可选说明，例如：PROC SQL 查询模板"));
        let body_editor = cx.new(|cx| {
            let mut state = EditorState::new(window, cx)
                .searchable(false)
                .tab_size(input::TabSize {
                    tab_size: 4,
                    hard_tabs: false,
                })
                .language("sas");
            state.set_highlighter_factory(sas_highlighter_factory(), cx);
            state
        });

        let filter_sub = cx.subscribe(&filter_input, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) && this.snippet_modal.is_some() {
                cx.notify();
            }
        });
        let trigger_sub = cx.subscribe_in(&trigger_input, window, |this, _, event: &InputEvent, window, cx| {
            match event {
                InputEvent::Change => {
                    if let Some(modal) = this.snippet_modal.as_mut() {
                        modal.error = None;
                        modal.notice = None;
                    }
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => {
                    let body_empty = this
                        .snippet_modal
                        .as_ref()
                        .is_none_or(|m| m.body_editor.read(cx).value().trim().is_empty());
                    if body_empty {
                        if let Some(modal) = this.snippet_modal.as_ref() {
                            modal.body_editor.update(cx, |e, cx| e.focus(window, cx));
                        }
                    } else {
                        this.save_snippet_in_modal(window, cx);
                    }
                }
                _ => {}
            }
        });
        let desc_sub = cx.subscribe(&desc_input, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change)
                && let Some(modal) = this.snippet_modal.as_mut()
            {
                modal.notice = None;
                cx.notify();
            }
        });
        let body_sub = cx.subscribe(&body_editor, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change)
                && let Some(modal) = this.snippet_modal.as_mut()
            {
                modal.error = None;
                modal.notice = None;
                cx.notify();
            }
        });

        let (editing_index, init_trigger, init_desc, init_body) = if let Some(body) = prefill_body {
            (None, String::new(), String::new(), body)
        } else if let Ok(list) = self.snippets.read()
            && let Some(first) = list.first()
        {
            (
                Some(0),
                first.trigger.clone(),
                first.description.clone(),
                first.body.clone(),
            )
        } else {
            (None, String::new(), String::new(), String::new())
        };

        trigger_input.update(cx, |input, cx| input.set_value(init_trigger, window, cx));
        desc_input.update(cx, |input, cx| input.set_value(init_desc, window, cx));
        body_editor.update(cx, |editor, cx| editor.set_value(init_body, window, cx));
        trigger_input.update(cx, |input, cx| input.focus(window, cx));

        self.snippet_modal = Some(SnippetModalState {
            editing_index,
            filter_input,
            trigger_input,
            desc_input,
            body_editor,
            error: None,
            notice: None,
            previous_focus,
            _subscriptions: vec![filter_sub, trigger_sub, desc_sub, body_sub],
        });
        cx.notify();
    }

    fn select_snippet_in_modal(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self.snippets.read().ok().and_then(|l| l.get(index).cloned()) else {
            return;
        };
        if let Some(modal) = self.snippet_modal.as_mut() {
            modal.editing_index = Some(index);
            modal.error = None;
            modal.notice = None;
            modal
                .trigger_input
                .update(cx, |i, cx| i.set_value(item.trigger, window, cx));
            modal
                .desc_input
                .update(cx, |i, cx| i.set_value(item.description, window, cx));
            modal
                .body_editor
                .update(cx, |e, cx| e.set_value(item.body, window, cx));
        }
        cx.notify();
    }

    fn start_new_snippet_in_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(modal) = self.snippet_modal.as_mut() {
            modal.editing_index = None;
            modal.error = None;
            modal.notice = None;
            modal
                .trigger_input
                .update(cx, |i, cx| i.set_value("", window, cx));
            modal
                .desc_input
                .update(cx, |i, cx| i.set_value("", window, cx));
            modal
                .body_editor
                .update(cx, |e, cx| e.set_value("", window, cx));
            modal.trigger_input.update(cx, |i, cx| i.focus(window, cx));
        }
        cx.notify();
    }

    fn save_snippet_in_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (editing_index, trigger_raw, desc_raw, body_raw) = {
            let Some(modal) = self.snippet_modal.as_ref() else {
                return;
            };
            (
                modal.editing_index,
                modal.trigger_input.read(cx).value().to_string(),
                modal.desc_input.read(cx).value().to_string(),
                modal
                    .body_editor
                    .read(cx)
                    .value()
                    .to_string()
                    .replace("\r\n", "\n")
                    .replace('\r', "\n"),
            )
        };

        let mut next = match self.snippets.read() {
            Ok(list) => list.clone(),
            Err(_) => {
                if let Some(modal) = self.snippet_modal.as_mut() {
                    modal.error = Some("代码片段列表状态异常".into());
                }
                cx.notify();
                return;
            }
        };

        let normalized_trigger =
            match crate::snippets::validate_snippet(&next, editing_index, &trigger_raw, &body_raw) {
                Ok(t) => t,
                Err(err) => {
                    if let Some(modal) = self.snippet_modal.as_mut() {
                        modal.error = Some(err);
                        modal.notice = None;
                    }
                    cx.notify();
                    return;
                }
            };

        let entry = crate::snippets::CodeSnippet {
            trigger: normalized_trigger.clone(),
            description: desc_raw.trim().to_string(),
            body: body_raw,
        };
        let saved_index = match editing_index {
            Some(idx) if idx < next.len() => {
                next[idx] = entry;
                idx
            }
            _ => {
                next.push(entry);
                next.len() - 1
            }
        };

        if let Err(err) = crate::snippets::save_to(&self.snippets_path, &next) {
            if let Some(modal) = self.snippet_modal.as_mut() {
                modal.error = Some(err);
                modal.notice = None;
            }
            cx.notify();
            return;
        }

        if let Ok(mut list) = self.snippets.write() {
            *list = next;
        }
        if let Some(modal) = self.snippet_modal.as_mut() {
            modal.editing_index = Some(saved_index);
            modal.error = None;
            modal.notice = Some(format!("已保存代码片段 \"{normalized_trigger}\""));
            modal
                .trigger_input
                .update(cx, |i, cx| i.set_value(normalized_trigger.clone(), window, cx));
        }
        self.status_detail = format!("已保存代码片段 \"{normalized_trigger}\"");
        cx.notify();
    }

    fn delete_snippet_in_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(idx) = self.snippet_modal.as_ref().and_then(|m| m.editing_index) else {
            return;
        };
        let mut next = match self.snippets.read() {
            Ok(list) => list.clone(),
            Err(_) => return,
        };
        if idx >= next.len() {
            return;
        }
        let removed = next.remove(idx);
        if let Err(err) = crate::snippets::save_to(&self.snippets_path, &next) {
            if let Some(modal) = self.snippet_modal.as_mut() {
                modal.error = Some(err);
                modal.notice = None;
            }
            cx.notify();
            return;
        }
        let next_sel = if next.is_empty() {
            None
        } else {
            Some(idx.min(next.len() - 1))
        };
        let next_item = next_sel.and_then(|i| next.get(i).cloned());
        if let Ok(mut list) = self.snippets.write() {
            *list = next;
        }
        if let Some(modal) = self.snippet_modal.as_mut() {
            modal.editing_index = next_sel;
            modal.error = None;
            modal.notice = Some(format!("已删除代码片段 \"{}\"", removed.trigger));
            if let Some(item) = next_item {
                modal
                    .trigger_input
                    .update(cx, |i, cx| i.set_value(item.trigger, window, cx));
                modal
                    .desc_input
                    .update(cx, |i, cx| i.set_value(item.description, window, cx));
                modal
                    .body_editor
                    .update(cx, |e, cx| e.set_value(item.body, window, cx));
            } else {
                modal
                    .trigger_input
                    .update(cx, |i, cx| i.set_value("", window, cx));
                modal
                    .desc_input
                    .update(cx, |i, cx| i.set_value("", window, cx));
                modal
                    .body_editor
                    .update(cx, |e, cx| e.set_value("", window, cx));
            }
        }
        self.status_detail = format!("已删除代码片段 \"{}\"", removed.trigger);
        cx.notify();
    }

    fn close_snippet_manager(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(modal) = self.snippet_modal.take() else {
            return;
        };
        if let Some(focus) = modal.previous_focus {
            focus.focus(window, cx);
        } else {
            self.focus_active_editor(window, cx);
        }
        cx.notify();
    }


    fn focused_target(&self, window: &Window, cx: &App) -> Option<FindTarget> {
        if self.panel_visible && self.bottom_tab == BottomTab::Log
            && (self.log_focus.is_focused(window)
                || (self.find.target == Some(FindTarget::Log)
                    && self.find.input.read(cx).focus_handle(cx).is_focused(window))
                || (self.goto_target == Some(FindTarget::Log)
                    && self.goto_input.read(cx).focus_handle(cx).is_focused(window)))
        {
            return Some(FindTarget::Log);
        }
        self.active_tab().and_then(Tab::editor).map(|e| FindTarget::Editor(e.entity_id()))
    }

    fn target_visible(&self, target: FindTarget) -> bool {
        match target {
            FindTarget::Log => self.panel_visible && self.bottom_tab == BottomTab::Log,
            FindTarget::Editor(id) => self.active_tab().and_then(Tab::editor).is_some_and(|e| e.entity_id() == id),
        }
    }

    fn reset_hidden_find(&mut self, cx: &mut App) {
        if self.find.target.is_some_and(|t| !self.target_visible(t)) {
            self.find.reset(cx);
        }
    }

    fn focus_target(&self, target: FindTarget, window: &mut Window, cx: &mut Context<Self>) {
        if target == FindTarget::Log {
            self.log_focus.focus(window, cx);
        } else {
            self.focus_active_editor(window, cx);
        }
    }

    fn open_find(&mut self, replace: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.focused_target(window, cx) else { return };
        if target == FindTarget::Log && replace { return; }
        self.cancel_goto();
        // 面板内重复按 Ctrl+F 或 Ctrl+H 时只选中输入内容，保留当前命中位置。
        if self.find.target == Some(target)
            && (self.find.input.read(cx).focus_handle(cx).is_focused(window)
                || self.find.replacement.read(cx).focus_handle(cx).is_focused(window))
        {
            self.find.replace_mode = replace;
            self.sync_find_selection_focus(cx);
            self.focus_find_input(false, window, cx);
            cx.notify();
            return;
        }
        let mut seed = None;
        match target {
            FindTarget::Log => {
                self.log_selection.stop_drag();
                self.log_jump = None;
                let (start, end) = self.log_selection.ordered();
                if start.row == end.row && self.log_focus.is_focused(window) {
                    seed = Some(self.log_selection.text(&self.log_lines, &self.log_index));
                }
            }
            FindTarget::Editor(_) => {
                let editor = self.active_tab().and_then(Tab::editor).unwrap().read(cx);
                if editor.focus_handle(cx).is_focused(window) && editor.selected_range().len() <= 4096 {
                    seed = Some(editor.selected_text().to_string());
                }
            }
        }
        if self.find.target != Some(target) {
            self.find.reset(cx);
            self.find.target = Some(target);
            if let FindTarget::Editor(_) = target {
                let editor = self.active_tab().and_then(Tab::editor).unwrap().clone();
                self.find.editor = Some(editor.downgrade());
                self.find.track_selection(editor.read(cx).selected_range());
                let (marks, current, selection_mark) = editor.update(cx, |state, cx| (
                    state.create_range_decorations_collection(Vec::new(), cx),
                    state.create_range_decorations_collection(Vec::new(), cx),
                    state.create_range_decorations_collection(Vec::new(), cx),
                ));
                self.find.marks = Some(marks);
                self.find.current_mark = Some(current);
                self.find.selection_mark = Some(selection_mark);
            }
        }
        if let FindTarget::Editor(_) = target {
            let editor = self.active_tab().and_then(Tab::editor).unwrap();
            self.find.track_selection(editor.read(cx).selected_range());
            self.sync_find_selection_focus(cx);
        }
        self.find.replace_mode = replace;
        if let Some(text) = seed.filter(|s| !s.is_empty() && s.len() <= 4096 && !s.contains(['\n', '\r', '\t'])) {
            let text = if self.find.query.regex { regex::escape(&text) } else { text };
            self.find.input.update(cx, |state, cx| state.set_value(text.clone(), window, cx));
            self.find.query.text = text;
        }
        let preserve_selection = matches!(target, FindTarget::Editor(_)) && self.find.selection.is_some();
        self.refresh_find(!preserve_selection, cx);
        self.focus_find_input(false, window, cx);
    }

    fn focus_find_input(&self, replace: bool, window: &mut Window, cx: &mut Context<Self>) {
        let input = if replace { &self.find.replacement } else { &self.find.input };
        input.update(cx, |state, cx| {
            state.focus(window, cx);
            state.select_all(window, cx);
        });
    }

    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(target) = self.find.target {
            self.find.reset(cx);
            self.focus_target(target, window, cx);
            cx.notify();
        }
    }

    fn refresh_find(&mut self, reveal: bool, cx: &mut Context<Self>) {
        self.reset_hidden_find(cx);
        let Some(target) = self.find.target else { return };
        self.find.pending = None;
        let mut results;
        match target {
            FindTarget::Log => {
                results = FindResults::compile(&self.find.query);
                results.append_log(&self.log_lines, &self.log_index);
                let (start, end) = self.log_selection.ordered();
                if start != end { results.seek(start.row, start.byte); }
            }
            FindTarget::Editor(id) => {
                let tab = self.active_tab().unwrap();
                let scope = if tab.is_sas() { self.find.scope } else { FindScope::All };
                let revision = tab.edit_revision;
                let editor = tab.editor().unwrap().read(cx);
                let selection = editor.selected_range();
                let source = editor.text();
                let background = source.len() >= FIND_ASYNC_BYTES;
                // 小文件立即使用结果，在这里核对；大文件只在防抖后的回填处核对分块。
                if !reveal || self.find.document.as_ref().is_some_and(|d| {
                    d.editor != id || d.revision != revision || d.source.len() != source.len()
                        || (!background && !d.matches_source(source))
                }) {
                    self.find.document = None;
                    self.find.revealed = None;
                    self.find.track_selection(selection.clone());
                }
                if self.find.query.text.is_empty() {
                    self.find.document = None;
                    results = FindResults::default();
                } else {
                    let document = self.find.document.get_or_insert_with(|| Arc::new(FindDocument {
                        editor: id, revision, source: source.clone(),
                        text: Default::default(), comments: Default::default(),
                    }));
                    if background {
                        self.schedule_find(scope, reveal.then_some(selection), cx);
                        return;
                    }
                    results = document.search(&self.find.query, scope, || false);
                    results.seek(0, selection.start);
                }
            }
        }
        self.find.results = results;
        self.paint_find_marks(cx);
        self.show_find_hit(reveal, cx);
    }

    fn schedule_find(&mut self, scope: FindScope, reveal_at: Option<Range<usize>>, cx: &mut Context<Self>) {
        // 等待期间不保留可以执行跳转或替换的旧范围。连续键入时只需清除一次装饰。
        if !self.find.results.hits.is_empty() {
            if let Some(marks) = &self.find.marks { marks.clear(cx); }
            if let Some(mark) = &self.find.current_mark { mark.clear(cx); }
        }
        self.find.results = FindResults::default();
        let query = search::Query {
            text: self.find.query.text.clone(),
            match_case: self.find.query.match_case,
            whole_word: self.find.query.whole_word,
            regex: self.find.query.regex,
            ..Default::default()
        };
        let document = self.find.document.as_ref().unwrap().clone();
        let ticket = Arc::new(());
        let request = Arc::downgrade(&ticket);
        let executor = cx.background_executor().clone();
        let task = cx.spawn(async move |this, cx| {
            executor.timer(std::time::Duration::from_millis(FIND_DEBOUNCE_MS)).await;
            if request.strong_count() == 0 { return; }
            let snapshot = document.clone();
            let cancel = request.clone();
            let results = executor.spawn(async move {
                snapshot.search(&query, scope, || cancel.strong_count() == 0)
            }).await;
            let _ = this.update(cx, |this, cx| this.finish_find(&request, &document, scope, results, cx));
        });
        self.find.pending = Some(PendingFind { ticket, _task: task, reveal_at, steps: 0 });
        cx.notify();
    }

    // 只在使用命中范围前核对快照，不在大文件查找框每次输入时遍历正文。
    fn ensure_find_current(&mut self, cx: &mut Context<Self>) -> bool {
        self.reset_hidden_find(cx);
        let Some(doc) = &self.find.document else { return true };
        if self.active_tab().is_some_and(|tab| tab.edit_revision == doc.revision
            && tab.editor().is_some_and(|e| e.entity_id() == doc.editor && doc.matches_source(e.read(cx).text())))
        {
            return true;
        }
        self.refresh_find(false, cx);
        false
    }

    fn finish_find(
        &mut self, request: &std::sync::Weak<()>, document: &Arc<FindDocument>, scope: FindScope,
        mut results: FindResults, cx: &mut Context<Self>,
    ) {
        if !self.find.pending.as_ref().is_some_and(|p| request.ptr_eq(&Arc::downgrade(&p.ticket)))
            || !self.find.document.as_ref().is_some_and(|d| Arc::ptr_eq(d, document))
            || self.find.target != Some(FindTarget::Editor(document.editor))
        {
            return;
        }
        if !self.ensure_find_current(cx) { return; }
        let Some(pending) = self.find.pending.take() else { return };
        let tab = self.active_tab().unwrap();
        let editor = tab.editor().unwrap().read(cx);
        let current_scope = if tab.is_sas() { self.find.scope } else { FindScope::All };
        if current_scope != scope {
            self.refresh_find(false, cx);
            return;
        }
        let selection = editor.selected_range();
        results.seek(0, selection.start);
        let reveal = pending.reveal_at.as_ref() == Some(&selection);
        if reveal { results.advance(pending.steps); }
        self.find.results = results;
        self.paint_find_marks(cx);
        self.show_find_hit(reveal, cx);
    }

    fn sync_find_selection_focus(&self, cx: &mut Context<Self>) {
        if let Some(editor) = self.find.editor.as_ref().and_then(WeakEntity::upgrade) {
            editor.update(cx, |state, cx| {
                state.set_selection_focus(Some(self.find.focus.clone()), cx);
            });
        }
    }

    fn paint_find_selection_mark(&self, cx: &mut Context<Self>) {
        if let Some(mark) = &self.find.selection_mark {
            if let Some(sel) = &self.find.selection
                && self.find.revealed.as_ref().is_some_and(|r| r != sel)
            {
                let fill = if ACTIVE_PALETTE.get() == Palette::OneDarkPro {
                    hsla(SELECTION)
                } else {
                    hsla(SELECTION).opacity(0.55)
                };
                mark.set(
                    vec![input::RangeDecoration::new(sel.clone())
                        .with_style(input::RangeDecorationStyle::Fill)
                        .with_color(fill)],
                    cx,
                );
            } else {
                mark.clear(cx);
            }
        }
    }

    fn paint_find_marks(&self, cx: &mut Context<Self>) {
        if let Some(marks) = &self.find.marks {
            let fill = if ACTIVE_PALETTE.get() == Palette::OneDarkPro {
                hsla(MATCH_FILL)
            } else {
                hsla(MATCH_FILL).opacity(0.35)
            };
            marks.set(self.find.results.hits.iter().map(|hit| {
                input::RangeDecoration::new(hit.range.clone())
                    .with_style(input::RangeDecorationStyle::Fill)
                    .with_color(fill)
            }).collect(), cx);
        }
        self.paint_find_selection_mark(cx);
    }

    fn show_find_hit(&mut self, reveal: bool, cx: &mut Context<Self>) {
        let hit = self.find.results.active();
        if let Some(mark) = &self.find.current_mark {
            mark.set(hit.into_iter().map(|h| {
                input::RangeDecoration::new(h.range.clone()).with_color(hsla(MATCH_OUTLINE))
            }).collect(), cx);
        }
        if reveal && let Some(hit) = hit {
            match self.find.target {
                Some(FindTarget::Log) => self.reveal_log_row(hit.line),
                Some(FindTarget::Editor(id)) => {
                    if let Some(editor) = self.active_tab().and_then(Tab::editor).filter(|e| e.entity_id() == id) {
                        editor.update(cx, |state, cx| state.set_selected_range(hit.range.clone(), cx));
                        self.find.revealed = Some(hit.range.clone());
                    }
                }
                None => {}
            }
        }
        self.paint_find_selection_mark(cx);
        cx.notify();
    }

    fn step_find(&mut self, previous: bool, cx: &mut Context<Self>) {
        if !self.ensure_find_current(cx) { return; }
        if self.find.pending.is_some() {
            let Some(editor) = self.active_tab().and_then(Tab::editor) else { return };
            let selection = editor.read(cx).selected_range();
            let pending = self.find.pending.as_mut().unwrap();
            if pending.reveal_at.as_ref() != Some(&selection) {
                pending.reveal_at = Some(selection);
                pending.steps = 0;
            }
            pending.steps += if previous { -1 } else { 1 };
            return;
        }
        self.find.results.step(previous);
        self.show_find_hit(true, cx);
    }

    fn replace_find(&mut self, target: ReplaceTarget, window: &mut Window, cx: &mut Context<Self>) {
        let Some(FindTarget::Editor(id)) = self.find.target else { return };
        let Some(editor) = self.active_tab().and_then(Tab::editor).filter(|e| e.entity_id() == id).cloned() else { return };
        if !self.find.replace_mode || self.find.pending.is_some() || self.find.results.hits.is_empty()
            || !editor.read(cx).is_replaceable() || !self.ensure_find_current(cx) { return; }
        let Some(text) = self.find.document.as_ref().and_then(|doc| doc.text.get()) else { return };
        let replacement = self.find.replacement.read(cx).value();
        let Some((range, output)) = self.find.replacement_edit(target, text, &replacement) else { return };
        editor.update(cx, |state, cx| {
            if target == ReplaceTarget::All {
                state.replace_all(output, window, cx);
            } else {
                let updated = range.start..range.start + output.len();
                state.set_selected_range(range, cx);
                state.replace(output, window, cx);
                if target == ReplaceTarget::Selection {
                    state.set_selected_range(updated, cx);
                }
            }
        });
        if target == ReplaceTarget::Selection { return; }
        // Change 订阅更新匹配范围，替换后再定位，普通编辑则不能移动用户的光标。
        cx.defer_in(window, move |app, _, cx| {
            if app.find.target == Some(FindTarget::Editor(id)) && app.target_visible(FindTarget::Editor(id))
                && app.ensure_find_current(cx)
            {
                if app.find.pending.is_some() {
                    let editor = app.active_tab().unwrap().editor().unwrap().read(cx);
                    app.find.pending.as_mut().unwrap().reveal_at = Some(editor.selected_range());
                } else {
                    app.show_find_hit(true, cx);
                }
            }
        });
    }

    fn open_workspace_search(
        &mut self,
        replace: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.search.replacing {
            return;
        }
        self.finish_explorer_create(true, window, cx);
        self.cancel_goto();
        self.find.reset(cx);
        self.sidebar_visible = true;
        self.active_view = ActivityView::Search;
        self.search.replace_mode = replace;
        let selected = self.active_tab().and_then(Tab::editor)
            .filter(|editor| editor.read(cx).focus_handle(cx).is_focused(window))
            .map(|editor| editor.read(cx).selected_text().to_string())
            .filter(|s| !s.is_empty() && !s.contains(['\r', '\n', '\t']));
        self.search.query.update(cx, |input, cx| {
            if let Some(text) = selected {
                input.set_value(text, window, cx);
            }
            input.focus(window, cx);
            input.select_all(window, cx);
        });
        self.run_workspace_search(false, cx);
    }

    fn pick_search_files(&self, window: &mut Window, cx: &mut Context<Self>) {
        let root = self.workspace_dir.clone();
        let executor = cx.background_executor().clone();
        cx.spawn_in(window, async move |this, cx| {
            let Some(files) = rfd::AsyncFileDialog::new()
                .set_directory(&root)
                .set_title("选择工作区中的文件")
                .add_filter("SAS 程序", &["sas"])
                .add_filter("所有文件", &["*"])
                .pick_files().await
            else { return };
            let dir = root.clone();
            let paths: HashSet<_> = executor.spawn(async move {
                files.into_iter().map(|file| {
                    let path = file.path().to_path_buf();
                    // 保留符号链接本身，让搜索跳过它，不要把目标加入替换范围。
                    if std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_file()) {
                        workspace_file_path(&dir, path)
                    } else {
                        path
                    }
                }).collect()
            }).await;
            let _ = this.update_in(cx, |this, _, cx| {
                if root != this.workspace_dir || this.search.replacing || paths.is_empty() {
                    return;
                }
                // 范围校验交给后台搜索；无效路径也不能退回到原来的全工作区结果。
                this.search.only = Some(paths);
                this.search.selection = None;
                this.run_workspace_search(false, cx);
            });
        }).detach();
    }

    fn search_buffers(
        &self,
        checked: Option<&HashSet<PathBuf>>,
        cx: &App,
    ) -> Result<HashMap<String, search::Buffer>, String> {
        let scope = checked.or(self.search.only.as_ref()).map(|paths| {
            paths.iter().map(|p| path_key(&p.to_string_lossy())).collect::<HashSet<_>>()
        });
        let mut buffers = HashMap::new();
        for tab in self.groups.iter().flat_map(|g| &g.tabs) {
            if checked.is_none() && !tab.dirty {
                continue;
            }
            let (Some(path), Some(editor)) = (&tab.path, tab.editor()) else { continue };
            let key = path_key(&path.to_string_lossy());
            if scope.as_ref().is_some_and(|paths| !paths.contains(&key)) {
                continue;
            }
            let mut text = editor.read(cx).text().to_string();
            // 搜索坐标基于解码后的 UTF-8 快照；只有磁盘 BOM 需要补回。
            if !tab.dirty && tab.disk_stamp.as_ref().is_some_and(|s| s.encoding == SourceEncoding::Utf8Bom) {
                text.insert(0, '\u{feff}');
            }
            let buffer = search::Buffer { text, dirty: tab.dirty };
            if buffers.insert(key, buffer).is_some() {
                return Err(format!("请先处理重复打开的文件：{}", path.display()));
            }
        }
        Ok(buffers)
    }

    fn run_workspace_search(&mut self, debounce: bool, cx: &mut Context<Self>) {
        let panel = &mut self.search;
        if panel.replacing {
            return;
        }
        // 更新票据使等待防抖和已经开始的旧扫描都失效，包括切换工作区的情况。
        panel.ticket = Arc::new(());
        panel.confirming = false;
        panel.message.clear();
        panel.results = None;
        panel.rows.clear();
        panel.collapsed.clear();
        let text = panel.query.read(cx).value().to_string();
        panel.searching = !text.is_empty();
        cx.notify();
        if !panel.searching {
            return;
        }
        let query = search::Query {
            text,
            match_case: panel.match_case,
            whole_word: panel.whole_word,
            regex: panel.regex,
            include: panel.include.read(cx).value().to_string(),
            exclude: panel.exclude.read(cx).value().to_string(),
            only: panel.only.clone(),
        };
        let ticket = Arc::downgrade(&panel.ticket);
        let root = self.workspace_dir.clone();
        let ignored = self.project_settings.ignored_folders.clone();
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            if debounce {
                executor.timer(std::time::Duration::from_millis(240)).await;
            }
            if ticket.strong_count() == 0 {
                return;
            }
            let Ok(buffers) = this.update(cx, |this, cx| this.search_buffers(None, cx)) else { return };
            let cancel = ticket.clone();
            let result = executor.spawn(async move {
                search::run(&root, &ignored, query, buffers?, || cancel.strong_count() == 0)
            }).await;
            if ticket.strong_count() == 0 {
                return;
            }
            let _ = this.update(cx, |this, cx| {
                this.search.searching = false;
                match result {
                    Ok(results) => {
                        this.search.results = Some(Arc::new(results));
                        this.search.rebuild_rows();
                    }
                    Err(e) => this.search.message = e,
                }
                cx.notify();
            });
        }).detach();
    }

    fn jump_to_hit(&mut self, i: usize, j: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(results) = self.search.results.clone() else { return };
        let Some(file) = results.files.get(i) else { return };
        let Some(hit) = file.hits.get(j) else { return };
        let key = path_key(&file.path.to_string_lossy());
        let prefix = file.text.len() - file.editor_text(&file.text).len();
        let range = hit.range.start - prefix..hit.range.end - prefix;
        let snapshot = results.clone();
        let action = Box::new(move |this: &mut Self, _window: &mut Window, cx: &mut Context<Self>| {
            let Some(editor) = this
                .active_tab()
                .filter(|t| {
                    t.path
                        .as_ref()
                        .is_some_and(|p| path_key(&p.to_string_lossy()) == key)
                })
                .and_then(Tab::editor)
                .cloned()
            else {
                return;
            };
            let source = &snapshot.files[i];
            if editor.read(cx).text() != source.editor_text(&source.text) {
                this.run_workspace_search(false, cx);
                this.search.message = "内容已变化，正在刷新匹配项".into();
                return;
            };
            editor.update(cx, |state, cx| state.set_selected_range(range, cx));
        });
        self.open_paths_with(&[file.path.clone()], None, None, Some(action), window, cx);
    }

    fn replace_checked(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.confirming_unsaved || self.file_operation_busy() {
            self.search.message = "文件操作尚未完成，请稍后再替换".into();
            cx.notify();
            return;
        }
        let panel = &mut self.search;
        if !panel.confirming || panel.replacing || !panel.replace_mode {
            return;
        }
        let Some(results) = panel.results.clone() else { return };
        let checked: HashSet<_> = results.files.iter().filter(|f| panel.is_checked(&f.path))
            .map(|f| f.path.clone()).collect();
        if checked.is_empty() {
            return;
        }
        let replacement = panel.replacement.read(cx).value().to_string();
        panel.confirming = false;
        let buffers = match self.search_buffers(Some(&checked), cx) {
            Ok(buffers) => buffers,
            Err(e) => {
                self.search.message = e;
                cx.notify();
                return;
            }
        };
        self.search.replacing = true;
        // GPUI 的 readonly 会清空撤销栈。暂时移走焦点并用遮罩阻止编辑。
        window.blur(cx);
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            let report = results.replace(&checked, &buffers, &replacement);
            let mut stamps: HashMap<String, FileDiskStamp> = HashMap::new();
            for change in &report.changes {
                let file = &results.files[change.index];
                if let (Some((len, content_crc32)), Some(encoding)) = (change.written, file.encoding) {
                    // 以实际写出的字节为基线；重新自动探测会把替换后只剩 ASCII 的旧编码误判成 UTF-8。
                    let modified = std::fs::metadata(&file.path).ok().and_then(|m| m.modified().ok());
                    stamps.insert(path_key(&file.path.to_string_lossy()), FileDiskStamp {
                        encoding, len, modified, content_crc32,
                    });
                }
            }
            (results, report, stamps)
        });
        cx.spawn_in(window, async move |this, cx| {
            let (results, report, stamps) = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.finish_workspace_replace(&results, report, &stamps, window, cx);
            });
        }).detach();
    }

    fn finish_workspace_replace(
        &mut self,
        results: &search::Results,
        report: search::Report,
        stamps: &HashMap<String, FileDiskStamp>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.search.replacing = false;
        let (mut files, mut hits, mut unsaved) = (0, 0, 0);
        let mut errors = report.errors;
        let mut refresh_find = false;
        for change in report.changes {
            let file = &results.files[change.index];
            let key = path_key(&file.path.to_string_lossy());
            if !change.buffer_only && is_sas_path(&file.path) && let Ok(mut nav) = self.macro_nav.write() {
                nav.invalidate_file(&file.path);
            }
            if !change.buffer_only && is_sas_path(&file.path) {
                self.lineage_index.update_disk_file(&file.path, &file.editor_text(&change.text));
            }
            let mut updated = false;
            for tab in self.groups.iter_mut().flat_map(|g| &mut g.tabs) {
                let Some(path) = &tab.path else { continue };
                if path_key(&path.to_string_lossy()) != key {
                    continue;
                }
                let Some(editor) = tab.editor() else { continue };
                let expected = file.editor_text(&file.text);
                if tab.dirty != change.buffer_only || editor.read(cx).text() != expected {
                    errors.push(format!("{}：编辑器已变化，未覆盖编辑内容", path.display()));
                    continue;
                }
                editor.update(cx, |state, cx| {
                    if change.buffer_only {
                        state.replace_all(change.text.clone(), window, cx);
                    } else {
                        state.set_value(file.editor_text(&change.text).to_string(), window, cx);
                    }
                });
                if !change.buffer_only {
                    refresh_find |= self.find.target == Some(FindTarget::Editor(editor.entity_id()));
                    if tab.is_sas() && !tab.detached_remote && let Ok(mut nav) = self.macro_nav.write() {
                        nav.upsert_open_tab(tab.nav_id, Some(path.clone()), None, tab.title.clone(), editor.read(cx).text());
                    }
                    if tab.is_sas() && !tab.detached_remote {
                        let parsed = crate::lineage::parse_open_tab_lineage(
                            tab.nav_id,
                            Some(path),
                            &tab.title,
                            &editor.read(cx).text().to_string(),
                            &self.workspace_dir,
                        );
                        self.lineage_index.upsert_parsed_open_tab(tab.nav_id, parsed);
                        self.lineage_dirty_tabs.remove(&tab.nav_id);
                        self.lineage_tab_sync_tasks.remove(&tab.nav_id);
                    }
                    if let Some(stamp) = stamps.get(&key) {
                        tab.disk_stamp = Some(stamp.clone());
                    }
                    tab.external_change = None;
                    tab.ignored_external_stamp = None;
                }
                updated = true;
            }
            if change.buffer_only {
                if !updated {
                    continue;
                }
                unsaved += 1;
            }
            files += 1;
            hits += file.hits.len();
        }
        if refresh_find { self.refresh_find(false, cx); }
        let mut message = format!("已替换 {files} 个文件中的 {hits} 处");
        if unsaved > 0 {
            message.push_str(&format!("，其中 {unsaved} 个待保存"));
        }
        if !errors.is_empty() {
            message.push_str(&format!("，{} 个异常（见日志）", errors.len()));
            for error in errors {
                self.push_error(error);
            }
        }
        self.run_workspace_search(false, cx);
        self.search.message = message;
        self.search.replacement.update(cx, |input, cx| input.focus(window, cx));
    }

    fn open_goto(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.focused_target(window, cx) else { return };
        self.cancel_goto();
        self.find.reset(cx);
        if target == FindTarget::Log {
            self.log_selection.stop_drag();
            self.log_goto_origin = self.log_scroll.0.borrow().base_handle.offset();
        }
        self.goto_target = Some(target);
        self.goto_input.update(cx, |input, cx| {
            input.set_value("", window, cx);
            input.focus(window, cx);
        });
        cx.notify();
    }

    fn log_goto_point(&self, raw: &str) -> Option<LogPoint> {
        let raw = raw.trim();
        let mut parts = raw.strip_prefix(':').unwrap_or(raw).split(':');
        let row = parts.next()?.trim().parse::<usize>().ok()?.checked_sub(1)?;
        let text = &self.log_lines.get(row)?.text;
        let col = match parts.next() {
            None => 0,
            Some(col) => col.trim().parse::<usize>().ok()?.checked_sub(1)?,
        };
        if parts.next().is_some() { return None; }
        let byte = text.char_indices().nth(col).map_or(text.len(), |(byte, _)| byte);
        Some(LogPoint { row, byte })
    }

    fn reveal_log_row(&self, row: usize) {
        if let Some(position) = self.log_index.position(row) {
            self.log_scroll.scroll_to_item_strict(position, ScrollStrategy::Center);
        }
    }

    fn preview_log_goto(&mut self, cx: &mut Context<Self>) {
        self.log_preview = self.log_goto_point(&self.goto_input.read(cx).value())
            .filter(|point| self.log_index.position(point.row).is_some());
        if let Some(point) = self.log_preview {
            self.reveal_log_row(point.row);
        } else {
            self.restore_log_scroll();
        }
        cx.notify();
    }

    fn restore_log_scroll(&self) {
        let mut scroll = self.log_scroll.0.borrow_mut();
        scroll.deferred_scroll_to_item = None;
        scroll.base_handle.set_offset(self.log_goto_origin);
    }

    fn cancel_goto(&mut self) {
        if self.goto_target.take() == Some(FindTarget::Log) {
            self.log_preview = None;
            self.restore_log_scroll();
        }
    }

    fn apply_goto(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.goto_target.filter(|t| self.target_visible(*t)) else { return };
        let raw = self.goto_input.read(cx).value().to_string();
        if target == FindTarget::Log {
            let Some(point) = self.log_goto_point(&raw) else { return };
            self.goto_target = None;
            self.log_preview = None;
            // 预览不改变筛选，确认跳到隐藏行时才恢复完整日志。
            if self.log_index.position(point.row).is_none() {
                self.log_index.filter = None;
            }
            self.log_jump = Some(point);
            self.log_selection = LogSelection { anchor: point, head: point, ..Default::default() };
            self.reveal_log_row(point.row);
            self.log_focus.focus(window, cx);
            cx.notify();
            return;
        }
        let mut parts = raw.trim().splitn(2, ':');
        let line = parts.next().and_then(|s| s.trim().parse::<usize>().ok());
        let col = parts
            .next()
            .and_then(|s| s.trim().parse::<usize>().ok())
            .unwrap_or(1);
        let Some(line) = line else {
            self.goto_input
                .update(cx, |input, cx| input.focus(window, cx));
            return;
        };
        let Some(editor) = self.active_tab().and_then(|tab| tab.editor().cloned()) else {
            return;
        };
        self.goto_target = None;
        editor.update(cx, |state, cx| {
            let lines = state.text().chars().filter(|c| *c == '\n').count() + 1;
            let target_line = line.clamp(1, lines) as u32;
            let target_col = col.max(1) as u32;
            state.set_cursor_position(
                Position::new(target_line - 1, target_col - 1),
                window,
                cx,
            );
        });
        cx.notify();
    }

    fn close_goto(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.goto_target else { return };
        self.cancel_goto();
        self.focus_target(target, window, cx);
        cx.notify();
    }

    fn on_escape(&mut self, _: &Escape, window: &mut Window, cx: &mut Context<Self>) {
        self.dismiss_overlays(window, cx);
    }

    fn show_shortcuts(&mut self, cx: &mut Context<Self>) {
        self.shortcuts_modal_open = true;
        cx.notify();
    }

    fn close_shortcuts_modal(&mut self, cx: &mut Context<Self>) {
        if self.shortcuts_modal_open {
            self.shortcuts_modal_open = false;
            cx.notify();
        }
    }

    fn open_column_stats_modal(
        &mut self,
        stats: crate::dataset_grid::ColumnQuickStats,
        cx: &mut Context<Self>,
    ) {
        self.column_stats_modal = Some(stats);
        cx.notify();
    }

    fn close_column_stats_modal(&mut self, cx: &mut Context<Self>) {
        if self.column_stats_modal.take().is_some() {
            cx.notify();
        }
    }

    fn show_about(&mut self, cx: &mut Context<Self>) {
        self.bottom_tab = BottomTab::Log;
        self.panel_visible = true;
        self.log_lines.push(LogLine {
            chklog: false,
            kind: LogKind::Note,
            text: format!(
                "[SASIDE] SAS IDE v{} · Rust + GPUI 界面，调用本机 SAS 9.4 COM 工作区 · 工作目录 {}",
                crate::updater::CURRENT_VERSION,
                self.workspace_dir.display()
            ),
        });
        self.follow_log();
        cx.notify();
    }

    fn open_update_modal(&mut self, force_check: bool, cx: &mut Context<Self>) {
        self.update_modal_open = true;
        let can_check = matches!(
            self.update_status,
            UpdateStatus::Idle | UpdateStatus::UpToDate { .. } | UpdateStatus::Error { .. }
        );
        if force_check && can_check {
            self.start_update_check(false, cx);
        } else if matches!(self.update_status, UpdateStatus::Idle) {
            self.start_update_check(false, cx);
        } else {
            cx.notify();
        }
    }

    fn close_update_modal(&mut self, cx: &mut Context<Self>) {
        if matches!(self.update_status, UpdateStatus::Extracting(_)) {
            return;
        }
        self.update_modal_open = false;
        cx.notify();
    }

    fn start_update_check(&mut self, silent: bool, cx: &mut Context<Self>) {
        if matches!(
            self.update_status,
            UpdateStatus::Downloading { .. } | UpdateStatus::Extracting(_)
        ) {
            return;
        }
        self.update_check_seq = self.update_check_seq.wrapping_add(1);
        let seq = self.update_check_seq;
        self.update_status = UpdateStatus::Checking;
        if !silent {
            cx.notify();
        }
        let (tx, rx) = async_channel::bounded(1);
        std::thread::spawn(move || {
            let res = crate::updater::check_for_update();
            let _ = tx.send_blocking(res);
        });
        cx.spawn(async move |this, cx| {
            let Ok(result) = rx.recv().await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                if this.update_check_seq != seq {
                    return;
                }
                match result {
                    Ok(crate::updater::CheckOutcome::UpdateAvailable(release)) => {
                        if silent {
                            this.push_log_lines(
                                LogKind::Note,
                                &format!(
                                    "[SASIDE] 发现新版本 {}（当前 v{}），可点击右下角版本号或“帮助 → 检查更新…”更新。",
                                    release.tag_name,
                                    crate::updater::CURRENT_VERSION
                                ),
                            );
                        }
                        this.update_status = UpdateStatus::Available(release);
                    }
                    Ok(crate::updater::CheckOutcome::UpToDate { latest_tag, .. }) => {
                        this.update_status = UpdateStatus::UpToDate { latest_tag };
                    }
                    Err(message) => {
                        if silent {
                            this.update_status = UpdateStatus::Idle;
                        } else {
                            this.update_status = UpdateStatus::Error {
                                message,
                                release_url: crate::updater::releases_latest_page_url(),
                            };
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn start_update_download(
        &mut self,
        release: crate::updater::ReleaseInfo,
        cx: &mut Context<Self>,
    ) {
        if matches!(
            self.update_status,
            UpdateStatus::Downloading { .. } | UpdateStatus::Extracting(_)
        ) {
            return;
        }
        self.update_download_seq = self.update_download_seq.wrapping_add(1);
        let seq = self.update_download_seq;
        let cancel = Arc::new(AtomicBool::new(false));
        self.update_cancel = Some(cancel.clone());
        let total = release.asset_size;
        let rel_for_thread = release.clone();
        self.update_status = UpdateStatus::Downloading {
            release: release.clone(),
            received: 0,
            total,
        };
        cx.notify();

        let (tx, rx) = async_channel::unbounded();
        std::thread::spawn(move || {
            let tx_prog = tx.clone();
            let tx_ext = tx.clone();
            let res = crate::updater::download_and_stage_update(
                &rel_for_thread,
                &cancel,
                move |received, total| {
                    let _ = tx_prog.try_send(UpdateDownloadEvent::Progress { received, total });
                },
                move || {
                    let _ = tx_ext.try_send(UpdateDownloadEvent::Extracting);
                },
            );
            let _ = tx.try_send(UpdateDownloadEvent::Finished(res));
        });

        cx.spawn(async move |this, cx| {
            while let Ok(evt) = rx.recv().await {
                let done = matches!(evt, UpdateDownloadEvent::Finished(_));
                let ok = this.update(cx, |this, cx| {
                    if this.update_download_seq != seq {
                        return;
                    }
                    match evt {
                        UpdateDownloadEvent::Progress { received, total } => {
                            if let UpdateStatus::Downloading {
                                received: r,
                                total: t,
                                ..
                            } = &mut this.update_status
                            {
                                *r = received;
                                *t = total.or(*t);
                            }
                        }
                        UpdateDownloadEvent::Extracting => {
                            this.update_status = UpdateStatus::Extracting(release.clone());
                        }
                        UpdateDownloadEvent::Finished(result) => {
                            this.update_cancel = None;
                            match result {
                                Ok(staged_exe) => {
                                    this.update_status = UpdateStatus::ReadyToRestart {
                                        release: release.clone(),
                                        staged_exe,
                                    };
                                }
                                Err(message) if message == "已取消下载" => {
                                    this.update_status = UpdateStatus::Available(release.clone());
                                }
                                Err(message) => {
                                    this.update_status = UpdateStatus::Error {
                                        message,
                                        release_url: release.html_url.clone(),
                                    };
                                }
                            }
                        }
                    }
                    cx.notify();
                });
                if ok.is_err() || done {
                    break;
                }
            }
        })
        .detach();
    }

    fn cancel_update_download(&mut self, cx: &mut Context<Self>) {
        if let Some(cancel) = &self.update_cancel {
            cancel.store(true, Ordering::SeqCst);
        }
        cx.notify();
    }

    fn restart_and_apply_update(&mut self, staged_exe: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.confirm_unsaved(None, "重启更新", window, cx, move |this, window, cx| {
            this.finish_exit(Some(staged_exe), window, cx);
        });
    }

    fn apply_confirmed_update(&mut self, staged_exe: PathBuf, cx: &mut Context<Self>) {
        let UpdateStatus::ReadyToRestart { release, staged_exe: current, .. } = &self.update_status else { return };
        if current != &staged_exe { return; }
        let release_url = release.html_url.clone();
        match crate::updater::apply_and_spawn_restart(&staged_exe, Some(&self.workspace_dir)) {
            Ok(()) => {
                self.engine.shutdown();
                cx.quit();
            }
            Err(message) => {
                self.update_status = UpdateStatus::Error {
                    message,
                    release_url,
                };
                cx.notify();
            }
        }
    }

    fn toggle_auto_check_updates(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.project_settings.auto_check_updates = enabled;
        if let Err(e) = save_auto_check_updates(&self.settings_path, enabled) {
            self.push_log_lines(
                LogKind::IdeWarning,
                &format!("[SASIDE] 保存自动检查更新设置失败：{e}"),
            );
        }
        cx.notify();
    }

    fn open_release_in_browser(&mut self, url: &str, cx: &mut Context<Self>) {
        if let Err(e) = crate::updater::open_url_in_browser(url) {
            self.push_log_lines(LogKind::IdeWarning, &format!("[SASIDE] {e}"));
            cx.notify();
        }
    }

    fn accepts_run(&mut self, cx: &mut Context<Self>) -> bool {
        if self.stop_request.is_some() { return false; }
        if !self.engine.session_open() || self.resetting_libraries || self.iom_connecting || matches!(self.status, EngineStatus::Failed(_)) {
            self.status_detail = "SAS 会话尚未就绪，程序未提交，请在连接成功后重新运行".into();
            cx.notify();
            return false;
        }
        true
    }

    fn submit_code(
        &mut self,
        code: String,
        running_file: Option<PathBuf>,
        batch: Option<BatchItem>,
        selection: Option<Range<usize>>,
        debug: bool,
        cx: &mut Context<Self>,
    ) {
        if code.trim().is_empty() || !self.accepts_run(cx) {
            if let Some(item) = batch {
                self.discard_pending_runs("会话不可用");
                self.record_batch_result(item, BatchOutcome::Skipped("未提交"));
            }
            return;
        }
        if self.explorer_delete_modal.as_ref().is_some_and(|modal| modal.busy
            && running_file.as_ref().is_some_and(|p| modal.items.iter().any(|(d, _)|
                crate::explorer_ops::path_is_same_or_descendant(p, d)))) {
            self.status_detail = "文件正在删除，未提交程序".into();
            cx.notify();
            return;
        }
        let batch_source = batch.as_ref().map(|item| item.source);
        let scope = match running_file.as_ref() {
            Some(path) => ProgramScope::file(path),
            None => self
                .active_tab()
                .and_then(|t| t.editor().map(|e| ProgramScope::Untitled(e.entity_id())))
                .unwrap_or_else(|| self.active_output_scope.clone()),
        };
        let line_count = code.lines().count();
        let expanded = crate::annotations::expand_annotations(&code);
        let code_to_submit = if self.fast_ods_staging {
            crate::sas::fast_io::stage_ods_outputs(&expanded.code).code
        } else {
            expanded.code
        };
        // 改写后的注解和 ODS 暂存代码不猜测映射；批量以排队快照而非当前磁盘为准。
        let log_source = (code_to_submit == code).then(|| {
            let document = if batch_source.is_some() {
                input::Rope::from(code.as_str())
            } else {
                self.active_tab()?.editor()?.read(cx).text().clone()
            };
            let selection = selection.unwrap_or(0..document.len());
            Some(LogSource { document, selection, rows: 0..0 })
        }).flatten();
        let sent = if debug {
            self.engine.submit_debug(&code_to_submit)
        } else {
            self.engine.submit(code_to_submit)
        };
        if !sent {
            self.discard_pending_runs("引擎不可用");
            if let Some(item) = batch {
                self.record_batch_result(item, BatchOutcome::Failed("引擎已停止，未提交".into()));
            }
            self.status_detail = "SAS 引擎已停止，无法提交程序".into();
            self.push_error(self.status_detail.clone());
            cx.notify();
            return;
        }
        let batch_file = batch_source.and_then(|_| running_file.as_deref().map(file_title));
        let source = batch_source.unwrap_or_else(|| if self.active_tab().is_some_and(|t| t.dirty) {
            "未保存编辑器"
        } else { "编辑器" });
        let batch_key = batch.as_ref().map(|item| item.key);
        if let Some(item) = batch {
            debug_assert!(self.submitted_files.is_empty() && self.submitted_batch.is_none());
            self.submitted_batch = Some(item);
        }
        self.submitted_files.push_back(running_file);
        self.submitted_scopes.push_back(scope.clone());
        self.status = EngineStatus::Running;
        self.status_detail = format!("已发送至引擎，等待执行（{} 项未结束）", self.submitted_files.len());
        if debug || self.bottom_tab != BottomTab::Datasets {
            self.bottom_tab = BottomTab::Log;
        }
        self.panel_visible = true;
        self.with_output_scope(scope, cx, |this, cx| {
            this.reset_log_panel(cx);
            this.log_index.batch_key = batch_key;
            this.log_index.source = log_source;
            if let Some(name) = batch_file {
                this.push_log_lines(LogKind::Separator, &format!("──── 运行 {name} ────"));
            }
            this.summary = LogSummary::default();
            this.last_elapsed_ms = None;
            let secs = crate::projects::now_unix() % 86400;
            this.push_log_lines(LogKind::Separator, &format!(
                "──── 提交 {line_count} 行 SAS 代码 · {source}快照 · {:02}:{:02}:{:02} UTC ────",
                secs / 3600, secs / 60 % 60, secs % 60));
            for d in &expanded.diagnostics {
                this.push_log_lines(
                    LogKind::IdeWarning,
                    &format!("[SASIDE 注解] 第 {} 行: {}", d.line, d.message),
                );
            }
        });
        cx.notify();
    }

    fn persist_iom_io_options(&mut self) {
        if cfg!(test) {
            return;
        }
        if let Ok(mut cfg) = crate::iom_config::load() {
            cfg.slow_disk_accel = self.iom_slow_disk_accel;
            cfg.fast_ods_staging = self.fast_ods_staging;
            if let Err(e) = crate::iom_config::save(&cfg) {
                self.push_log_lines(
                    LogKind::IdeWarning,
                    &format!("[SASIDE] 保存 IOM 加速选项失败: {e}"),
                );
            }
        }
        self.show_config_recovery();
    }

    fn toggle_slow_disk_accel(&mut self, cx: &mut Context<Self>) {
        self.iom_slow_disk_accel = !self.iom_slow_disk_accel;
        self.persist_iom_io_options();
        self.engine.apply_io_tuning(self.iom_slow_disk_accel);
        cx.notify();
    }

    fn toggle_fast_ods_staging(&mut self, cx: &mut Context<Self>) {
        self.fast_ods_staging = !self.fast_ods_staging;
        self.persist_iom_io_options();
        self.status_detail = if self.fast_ods_staging {
            "已开启 ODS 高速暂存（输出先写服务器 WORK 目录再 fcopy 回传）".into()
        } else {
            "已关闭 ODS 高速暂存".into()
        };
        cx.notify();
    }

    fn warm_current_program_inputs(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = self.active_tab().filter(|t| t.is_sas()).and_then(Tab::editor) else {
            self.status_detail = "请先打开一个 SAS 程序标签页".into();
            cx.notify();
            return;
        };
        let code = editor.read(cx).value().to_string();
        let inputs = crate::sas::fast_io::extract_readonly_input_tables(&code);
        if inputs.is_empty() {
            self.status_detail = "当前程序未检测到可缓存的只读外部输入表".into();
            self.push_log_lines(
                LogKind::Note,
                "NOTE: [SASIDE] 当前程序未检测到可缓存的只读外部输入表（仅缓存非 WORK/SASHELP 且不被写入的库）。",
            );
            cx.notify();
            return;
        }
        let lib_count = inputs.len();
        let tbl_count: usize = inputs.iter().map(|(_, t)| t.len()).sum();
        self.fast_cache_busy = true;
        self.status_detail = format!("正在预热 {lib_count} 个库共 {tbl_count} 张输入表到服务器高速盘...");
        for (lib, tables) in inputs {
            self.engine.cache_library(&lib, Some(tables), false);
        }
        cx.notify();
    }

    fn run_all(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.active_tab().filter(|t| t.is_sas()).and_then(Tab::editor) else {
            return;
        };
        let code = editor.read(cx).value().to_string();
        let path = self.active_tab().and_then(|tab| tab.path.clone());
        self.submit_code(code, path, None, None, false, cx);
    }

    fn run_selection(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.submit_selection(false, cx);
    }

    fn submit_selection(&mut self, debug: bool, cx: &mut Context<Self>) {
        let Some(editor) = self.active_tab().filter(|t| t.is_sas()).and_then(Tab::editor) else {
            return;
        };
        let full = editor.read(cx).value().to_string();
        let sel_range = editor.read(cx).selected_range();
        let selected = editor.read(cx).selected_text().to_string();
        let code = if selected.trim().is_empty() {
            full
        } else {
            crate::annotations::prepend_adjacent_annotations(&full, sel_range.start, &selected)
        };
        let path = self.active_tab().and_then(|tab| tab.path.clone());
        self.submit_code(code, path, None, (!selected.trim().is_empty()).then_some(sel_range), debug, cx);
    }

    fn has_run_work(&self) -> bool {
        self.status == EngineStatus::Running || !self.submitted_files.is_empty()
            || self.pending_run_load.is_some() || !self.pending_runs.is_empty()
    }

    fn cancel_run(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.stop_request.is_some() { return; }
        if self.pending_run_load.is_some() || !self.pending_runs.is_empty() {
            self.status_detail = "已取消待运行的程序".into();
            cx.notify();
        }
        self.discard_pending_runs("用户请求停止");
        if self.status == EngineStatus::Running || !self.submitted_files.is_empty() {
            // 不能猜测哪些提交已在执行。保留作用域直到引擎发来完成、失败或跳过的回执。
            if !self.engine.cancel() {
                self.on_engine_event(EngineEvent::Stopped, _window, cx);
                return;
            }
            self.status_detail = "已请求停止，等待 SAS 回执…".into();
            let executor = cx.background_executor().clone();
            let timeout = cx.spawn(async move |this, cx| {
                executor.timer(std::time::Duration::from_secs(5)).await;
                let _ = this.update(cx, |this, cx| {
                    let Some(stop) = &mut this.stop_request else { return };
                    stop.timed_out = true;
                    let message = "等待停止回执超时，SAS 可能仍在执行；可排队重置逻辑库，需等待当前调用返回";
                    this.status_detail = message.into();
                    let scope = this.active_running_scope.clone().unwrap_or_else(|| this.next_running_scope());
                    this.with_output_scope(scope, cx, |this, _| {
                        this.push_log_lines(LogKind::IdeWarning, &format!("[SASIDE] {message}"));
                    });
                    cx.notify();
                });
            });
            self.stop_request = Some(StopRequest { _timeout: timeout, timed_out: false, result: None });
            cx.notify();
        }
    }

    fn clear_output(&mut self, cx: &mut Context<Self>) {
        self.listing_lines.clear();
        self.output_files.clear();
        self.datasets.clear();
        self.dataset_selection = DatasetSelection::default();
        self.fetching_output_file = None;
        self.pending_rtf_preview = None;
        self.converting_rtf_pdf = None;
        self.summary = LogSummary::default();
        self.last_elapsed_ms = None;
        self.batch_overview_rev = self.batch_overview_rev.wrapping_add(1);
        self.clear_log(cx);
    }

    fn open_rtf_preview_tab(
        &mut self,
        local_path: PathBuf,
        display_key: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key_norm = path_key(&display_key);
        if let Some((gi, ti, view)) = self.groups.iter().enumerate().find_map(|(gi, g)| {
            g.tabs.iter().enumerate().find_map(|(ti, t)| {
                let TabContent::RtfPreview(view) = &t.content else {
                    return None;
                };
                (path_key(&view.read(cx).display_key) == key_norm)
                    .then_some((gi, ti, view.clone()))
            })
        }) {
            let gid = self.groups[gi].id;
            self.groups[gi].active_tab = ti;
            self.active_group_id = gid;
            self.reset_hidden_find(cx);
            view.update(cx, |v, cx| v.reload(local_path, window, cx));
            cx.notify();
            return;
        }

        let file_name = Path::new(&display_key)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| display_key.clone());
        let title = format!("预览 · {file_name}");
        let view = cx.new(|cx| {
            crate::rtf::RtfPreviewView::new(local_path, display_key, file_name, window, cx)
        });
        let nav_id = self.alloc_id();
        let gi = self.ensure_active_group();
        let group = &mut self.groups[gi];
        group.tabs.push(Tab {
            nav_id,
            nav_path: Arc::new(std::sync::RwLock::new(None)),
            remote_source: None,
            path: None,
            title,
            dirty: false,
            edit_revision: 0,
            detached_remote: false,
            disk_stamp: None,
            external_change: None,
            ignored_external_stamp: None,
            content: TabContent::RtfPreview(view),
            cursor_line: 1,
            cursor_col: 1,
            bracket_marks: None,
            _sub: None,
            _cursor_sub: None,
        });
        group.active_tab = group.tabs.len() - 1;
        self.reset_hidden_find(cx);
        cx.notify();
    }

    fn open_rtf_preview_file(
        &mut self,
        path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let local = Path::new(&path);
        if local.exists() {
            self.open_rtf_preview_tab(local.to_path_buf(), path, window, cx);
            return;
        }
        if self.fetching_output_file.is_some() {
            return;
        }
        self.fetching_output_file = Some(path.clone());
        self.pending_rtf_preview = Some(path.clone());
        self.status_detail = format!("正在获取远程 RTF 以便预览调列宽：{path}...");
        if let Err(e) = self.engine.fetch_output_file(&path) {
            self.fetching_output_file = None;
            self.pending_rtf_preview = None;
            self.push_error(e);
        }
        cx.notify();
    }

    fn open_output_file(&mut self, path: String, cx: &mut Context<Self>) {
        let local = Path::new(&path);
        if local.exists() {
            match crate::sas::com::open_with_default_app(local) {
                Ok(()) => self.status_detail = format!("已打开输出文件：{path}"),
                Err(e) => self.push_error(format!("无法打开输出文件 {path}: {e}")),
            }
            cx.notify();
            return;
        }
        if self.fetching_output_file.is_some() {
            return;
        }
        self.fetching_output_file = Some(path.clone());
        self.status_detail = format!("正在获取远程输出文件 {path}...");
        if let Err(e) = self.engine.fetch_output_file(&path) {
            self.fetching_output_file = None;
            self.push_error(e);
        }
        cx.notify();
    }

    fn convert_rtf_to_pdf_file(&mut self, path: String, cx: &mut Context<Self>) {
        if self.converting_rtf_pdf.is_some() {
            return;
        }
        self.converting_rtf_pdf = Some(path.clone());
        self.status_detail = format!("正在将 RTF 转换为 PDF：{path}...");
        if let Err(e) = self.engine.convert_rtf_to_pdf(&path) {
            self.converting_rtf_pdf = None;
            self.push_error(e);
        }
        cx.notify();
    }

    fn clear_log(&mut self, cx: &mut Context<Self>) {
        if let Some(key) = self.log_index.batch_key {
            for item in self.submitted_batch.iter_mut().chain(self.batch_history.iter_mut().map(|r| &mut r.item)) {
                if item.key == key { item.monitor.clear("存档已清除"); break; }
            }
            if self.archive_key == Some(key) { self.archive_key = None; }
        }
        self.reset_log_panel(cx);
    }

    fn reset_log_panel(&mut self, cx: &mut Context<Self>) {
        self.log_lines.clear();
        self.log_bytes = 0;
        self.log_truncated = false;
        self.log_index = LogIndex::default();
        self.log_selection = LogSelection::default();
        self.log_jump = None;
        self.log_preview = None;
        self.log_goto_origin = Point::default();
        self.log_scroll = UniformListScrollHandle::new();
        if !self.in_background_output_scope && self.find.target == Some(FindTarget::Log) {
            self.find.results = FindResults::compile(&self.find.query);
        }
        cx.notify();
    }

    fn refresh_open_dataset_tabs(&mut self) {
        let mut requests: Vec<(String, String, Option<String>, u64)> = Vec::new();
        let mut next_seq = self.next_id;
        for tab in self.groups.iter_mut().flat_map(|g| g.tabs.iter_mut()) {
            let TabContent::Dataset {
                info,
                status,
                applied_filter,
                filter_loading,
                filter_request_seq,
                ..
            } = &mut tab.content
            else {
                continue;
            };
            let Some(fresh) = self
                .datasets
                .iter()
                .find(|d| {
                    d.lib.eq_ignore_ascii_case(&info.lib) && d.name.eq_ignore_ascii_case(&info.name)
                })
                .cloned()
            else {
                continue;
            };
            let changed = fresh.updated
                || fresh.nobs != info.nobs
                || fresh.nvar != info.nvar
                || fresh.label != info.label;
            *info = fresh;
            if changed {
                if matches!(status, DatasetStatus::Error(_)) {
                    *status = DatasetStatus::Loading;
                }
                let req_seq = next_seq;
                next_seq += 1;
                *filter_request_seq = req_seq;
                *filter_loading = applied_filter.is_some();
                requests.push((
                    info.lib.clone(),
                    info.name.clone(),
                    applied_filter.clone(),
                    req_seq,
                ));
            }
        }
        self.next_id = next_seq;
        for (lib, name, filter, req_seq) in requests {
            self.engine
                .load_dataset_filtered(&lib, &name, MAX_DATASET_ROWS, filter, req_seq);
        }
    }

    fn apply_dataset_filter_by_input(&mut self, input_id: EntityId, cx: &mut Context<Self>) {
        if !self.engine.session_open() { return; }
        let mut request: Option<(String, String, Option<String>, u64)> = None;
        let next_seq = self.next_id;
        for tab in self.groups.iter_mut().flat_map(|g| g.tabs.iter_mut()) {
            let TabContent::Dataset {
                info,
                status,
                filter_input,
                filter_error,
                filter_loading,
                filter_request_seq,
                ..
            } = &mut tab.content
            else {
                continue;
            };
            if filter_input.entity_id() != input_id {
                continue;
            }
            let raw = filter_input.read(cx).value().to_string();
            let trimmed = raw.trim();
            let filter = (!trimmed.is_empty()).then(|| trimmed.to_string());
            *filter_request_seq = next_seq;
            *filter_error = None;
            *filter_loading = true;
            if matches!(status, DatasetStatus::Error(_)) {
                *status = DatasetStatus::Loading;
            }
            request = Some((info.lib.clone(), info.name.clone(), filter, next_seq));
            break;
        }
        if let Some((lib, name, filter, req_seq)) = request {
            self.next_id = next_seq + 1;
            self.engine
                .load_dataset_filtered(&lib, &name, MAX_DATASET_ROWS, filter, req_seq);
            cx.notify();
        }
    }

    fn clear_dataset_filter_by_input(
        &mut self,
        input_id: EntityId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.engine.session_open() { return; }
        let mut request: Option<(String, String, u64)> = None;
        let mut cleared_input: Option<Entity<InputState>> = None;
        let mut changed = false;
        let next_seq = self.next_id;
        for tab in self.groups.iter_mut().flat_map(|g| g.tabs.iter_mut()) {
            let TabContent::Dataset {
                info,
                status,
                filter_input,
                applied_filter,
                filter_error,
                filter_loading,
                filter_request_seq,
                ..
            } = &mut tab.content
            else {
                continue;
            };
            if filter_input.entity_id() != input_id {
                continue;
            }
            changed = true;
            cleared_input = Some(filter_input.clone());
            *filter_error = None;
            if applied_filter.is_some() || matches!(status, DatasetStatus::Error(_)) {
                *filter_request_seq = next_seq;
                *filter_loading = true;
                request = Some((info.lib.clone(), info.name.clone(), next_seq));
            }
            break;
        }
        if let Some(input) = cleared_input {
            input.update(cx, |state, cx| state.set_value("", window, cx));
        }
        if let Some((lib, name, req_seq)) = request {
            self.next_id = next_seq + 1;
            self.engine
                .load_dataset_filtered(&lib, &name, MAX_DATASET_ROWS, None, req_seq);
        }
        if changed {
            cx.notify();
        }
    }

    fn dismiss_dataset_filter_error_by_input(&mut self, input_id: EntityId, cx: &mut Context<Self>) {
        let mut changed = false;
        for tab in self.groups.iter_mut().flat_map(|g| g.tabs.iter_mut()) {
            let TabContent::Dataset {
                filter_input,
                filter_error,
                ..
            } = &mut tab.content
            else {
                continue;
            };
            if filter_input.entity_id() == input_id && filter_error.take().is_some() {
                changed = true;
                break;
            }
        }
        if changed {
            cx.notify();
        }
    }

    fn on_dataset_click(&mut self, ix: usize, mods: Modifiers, window: &mut Window, cx: &mut Context<Self>) {
        let Some(info) = self.datasets.get(ix) else { return };
        self.dataset_selection.click(ix, mods);
        if mods.control || mods.shift {
            self.dataset_focus.focus(window, cx);
            cx.notify();
        } else {
            self.open_dataset(info.clone(), window, cx);
        }
    }

    fn request_dataset_columns(&mut self, lib: &str, name: &str, _cx: &mut Context<Self>) -> bool {
        let claimed = self
            .dataset_catalog
            .write()
            .is_ok_and(|mut cat| cat.claim_columns_load(lib, name));
        if !claimed {
            let already_cached = self
                .dataset_catalog
                .read()
                .is_ok_and(|cat| cat.columns_for(lib, name).is_some());
            return already_cached;
        }
        let sent = self.engine.load_dataset_columns(lib, name);
        if !sent && let Ok(mut cat) = self.dataset_catalog.write() {
            cat.invalidate_dataset_columns(lib, name);
        }
        sent
    }

    fn show_dataset_properties(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let selected_datasets: Vec<DatasetInfo> = self
            .dataset_selection
            .rows
            .iter()
            .filter_map(|&ix| self.datasets.get(ix).cloned())
            .collect();
        let properties = self.dataset_selection.properties(&self.datasets);
        let count = properties.rows.len();
        if count == 0 { return; }
        let width = properties.widths.iter().sum::<f32>().max(660.) + 72.;
        let table = cx.new(|cx| {
            TableState::new(properties, window, cx)
                .cell_selectable(false)
                .row_selectable(false)
                .col_selectable(false)
        });
        let app = cx.entity().downgrade();
        let catalog = self.dataset_catalog.clone();
        let view = cx.new(|cx| {
            DatasetPropertiesView::new(app, selected_datasets, table, catalog, window, cx)
        });
        self.active_properties_view = Some(view.downgrade());
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .title(format!("数据集属性 ({count})"))
                .width(px(width))
                .child(view.clone())
        });
    }

    fn open_dataset(&mut self, info: DatasetInfo, window: &mut Window, cx: &mut Context<Self>) {
        if self.iom_connecting || self.resetting_libraries { return; }
        if let Some((gi, ti)) = self.groups.iter().enumerate().find_map(|(gi, g)| {
            g.tabs
                .iter()
                .position(|t| {
                    matches!(
                        &t.content,
                        TabContent::Dataset { info: i, .. }
                            if i.lib.eq_ignore_ascii_case(&info.lib)
                                && i.name.eq_ignore_ascii_case(&info.name)
                    )
                })
                .map(|ti| (gi, ti))
        }) {
            let gid = self.groups[gi].id;
            self.groups[gi].active_tab = ti;
            self.active_group_id = gid;
            self.reset_hidden_find(cx);
            let req_seq = self.alloc_id();
            let mut table_to_focus = None;
            let mut reload_filter = None;
            if let TabContent::Dataset {
                info: tab_info,
                status,
                table,
                applied_filter,
                filter_loading,
                filter_request_seq,
                ..
            } = &mut self.groups[gi].tabs[ti].content
            {
                *tab_info = info.clone();
                if matches!(status, DatasetStatus::Error(_)) {
                    *status = DatasetStatus::Loading;
                }
                *filter_request_seq = req_seq;
                *filter_loading = applied_filter.is_some();
                reload_filter = applied_filter.clone();
                table_to_focus = Some(table.clone());
            }
            self.engine.load_dataset_filtered(
                &info.lib,
                &info.name,
                MAX_DATASET_ROWS,
                reload_filter,
                req_seq,
            );
            if let Some(table) = table_to_focus {
                table.update(cx, |state, cx| {
                    state.focus_handle(cx).focus(window, cx);
                });
            }
            cx.notify();
            return;
        }

        let table = cx.new(|cx| {
            TableState::new(DatasetTable::default(), window, cx)
                .cell_selectable(false)
                .row_selectable(false)
                .col_selectable(false)
        });
        let filter_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("输入 SAS 筛选代码，例如：sex = 'F' and age > 12（回车应用）")
        });
        let filter_sub = cx.subscribe_in(
            &filter_input,
            window,
            |this: &mut IdeApp,
             input: &Entity<InputState>,
             event: &InputEvent,
             _window: &mut Window,
             cx: &mut Context<IdeApp>| match event {
                InputEvent::PressEnter { .. } => {
                    this.apply_dataset_filter_by_input(input.entity_id(), cx);
                }
                InputEvent::Change => {
                    cx.notify();
                }
                _ => {}
            },
        );
        let req_seq = self.alloc_id();
        let nav_id = self.alloc_id();
        let lib = info.lib.clone();
        let name = info.name.clone();
        let gi = self.ensure_active_group();
        let group = &mut self.groups[gi];
        group.tabs.push(Tab {
            nav_id,
            nav_path: Arc::new(std::sync::RwLock::new(None)),
            remote_source: None,
            path: None,
            title: format!("{}.{}", info.lib, info.name),
            dirty: false,
            edit_revision: 0,
            detached_remote: false,
            disk_stamp: None,
            external_change: None,
            ignored_external_stamp: None,
            content: TabContent::Dataset {
                info,
                status: DatasetStatus::Loading,
                table: table.clone(),
                filter_input,
                applied_filter: None,
                filter_error: None,
                filter_loading: false,
                filter_request_seq: req_seq,
                _filter_sub: filter_sub,
            },
            cursor_line: 1,
            cursor_col: 1,
            bracket_marks: None,
            _sub: None,
            _cursor_sub: None,
        });
        group.active_tab = group.tabs.len() - 1;
        self.reset_hidden_find(cx);
        self.engine
            .load_dataset_filtered(&lib, &name, MAX_DATASET_ROWS, None, req_seq);
        table.update(cx, |state, cx| {
            state.focus_handle(cx).focus(window, cx);
        });
        cx.notify();
    }

    fn collect_diff_libraries(&self) -> (Vec<String>, HashMap<String, Vec<String>>) {
        let libs = self.libraries.iter().map(|l| l.name.clone()).collect();
        let members = self
            .library_members
            .iter()
            .filter_map(|(k, v)| match v {
                LibMembers::Ready(list) => {
                    Some((k.clone(), list.iter().map(|d| d.name.clone()).collect()))
                }
                _ => None,
            })
            .collect();
        (libs, members)
    }

    fn sync_diff_tabs_libraries(&self, cx: &mut Context<Self>) {
        let (libs, members) = self.collect_diff_libraries();
        if let Ok(mut cat) = self.dataset_catalog.write() {
            cat.set_libraries(libs.clone());
            for (k, list) in &members {
                cat.set_members(k, list.clone());
            }
        }
        for tab in self.groups.iter().flat_map(|g| g.tabs.iter()) {
            if let TabContent::Diff(view) = &tab.content {
                view.update(cx, |v, cx| v.sync_libraries(libs.clone(), members.clone(), cx));
            } else if let TabContent::TflBuilder(view) = &tab.content {
                view.update(cx, |v, cx| v.sync_libraries(libs.clone(), members.clone(), cx));
            }
        }
    }

    fn notify_diff_library_members(&self, lib: &str, members: &[String], cx: &mut Context<Self>) {
        if let Ok(mut cat) = self.dataset_catalog.write() {
            cat.set_members(lib, members.to_vec());
        }
        for tab in self.groups.iter().flat_map(|g| g.tabs.iter()) {
            if let TabContent::Diff(view) = &tab.content {
                view.update(cx, |v, cx| v.set_library_members(lib, members.to_vec(), cx));
            } else if let TabContent::TflBuilder(view) = &tab.content {
                view.update(cx, |v, cx| v.set_library_members(lib, members.to_vec(), cx));
            }
        }
    }

    fn reset_diff_tabs_for_workspace(&self, cx: &mut Context<Self>) {
        if let Ok(mut cat) = self.dataset_catalog.write() {
            cat.clear();
        }
        for tab in self.groups.iter().flat_map(|g| g.tabs.iter()) {
            if let TabContent::Diff(view) = &tab.content {
                view.update(cx, |v, cx| v.reset_for_new_workspace(cx));
            } else if let TabContent::TflBuilder(view) = &tab.content {
                view.update(cx, |v, cx| v.reset_for_new_workspace(cx));
            }
        }
    }

    fn pending_tfl(&self, seq: u64, cx: &App) -> Option<Entity<crate::tfl::TflBuilderView>> {
        self.groups.iter().flat_map(|g| &g.tabs).find_map(|t| match &t.content {
            TabContent::TflBuilder(view) if view.read(cx).pending_seq == Some(seq) => Some(view.clone()),
            _ => None,
        })
    }

    fn open_tfl_builder_tab(
        &mut self,
        initial_module: Option<crate::tfl::TflModule>,
        initial_data: Option<(String, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (libs, members) = self.collect_diff_libraries();
        let cached_cols = self
            .dataset_catalog
            .read()
            .map(|c| c.cached_columns_map())
            .unwrap_or_default();

        if let Some((gi, ti, view)) = self.groups.iter().enumerate().find_map(|(gi, g)| {
            g.tabs.iter().enumerate().find_map(|(ti, t)| {
                let TabContent::TflBuilder(view) = &t.content else {
                    return None;
                };
                Some((gi, ti, view.clone()))
            })
        }) {
            let gid = self.groups[gi].id;
            self.groups[gi].active_tab = ti;
            self.active_group_id = gid;
            self.reset_hidden_find(cx);
            view.update(cx, |v, cx| {
                v.sync_libraries(libs, members, cx);
                for ((lib, ds), cols) in cached_cols {
                    v.set_dataset_columns(&lib, &ds, cols, cx);
                }
                match (initial_module, initial_data) {
                    (Some(m), Some((l, d))) => v.prefill_dataset_for_module(m, l, d, window, cx),
                    (Some(m), None) => v.switch_module(m, window, cx),
                    (None, Some((l, d))) => {
                        let m = v.module;
                        v.prefill_dataset_for_module(m, l, d, window, cx);
                    }
                    (None, None) => {}
                }
            });
            cx.notify();
            return;
        }

        let ide_entity = cx.entity().clone();
        let on_req_lib = std::rc::Rc::new({
            let app = ide_entity.clone();
            move |lib: String, _window: &mut Window, cx: &mut App| {
                let app = app.clone();
                cx.defer(move |cx| {
                    app.update(cx, |this, cx| {
                        let key = lib.to_ascii_uppercase();
                        if matches!(this.library_members.get(&key), Some(LibMembers::Ready(list)) if !list.is_empty()) {
                            let names: Vec<String> = match this.library_members.get(&key) {
                                Some(LibMembers::Ready(list)) => list.iter().map(|d| d.name.clone()).collect(),
                                _ => Vec::new(),
                            };
                            this.notify_diff_library_members(&key, &names, cx);
                        } else {
                            let m = LibMembers::request(&this.engine, &key);
                            this.library_members.insert(key, m);
                        }
                        cx.notify();
                    });
                });
            }
        });
        let on_req_cols = std::rc::Rc::new({
            let app = ide_entity.clone();
            move |lib: String, name: String, cx: &mut App| {
                let app = app.clone();
                cx.defer(move |cx| {
                    app.update(cx, |this, cx| {
                        let cached = this
                            .dataset_catalog
                            .read()
                            .ok()
                            .and_then(|c| c.columns_for(&lib, &name).map(|s| s.to_vec()));
                        if let Some(cols) = cached {
                            for tab in this.groups.iter().flat_map(|g| g.tabs.iter()) {
                                if let TabContent::TflBuilder(view) = &tab.content {
                                    view.update(cx, |v, cx| v.set_dataset_columns(&lib, &name, cols.clone(), cx));
                                }
                            }
                        } else {
                            this.engine.load_dataset_columns(&lib, &name);
                        }
                    });
                });
            }
        });
        let on_req_socpt = std::rc::Rc::new({
            let app = ide_entity.clone();
            move |seq: u64, req: crate::tfl::socpt::SocPtFetchRequest, cx: &mut App| {
                let app = app.clone();
                cx.defer(move |cx| {
                    app.update(cx, |this, cx| {
                        let Some(view) = this.pending_tfl(seq, cx) else { return };
                        if !this.engine.fetch_socpt_data(seq, req) {
                            view.update(cx, |v, cx| {
                                v.mark_fetch_failed(seq, "SAS 引擎未连接或已停止".into(), cx);
                            });
                        }
                    });
                });
            }
        });
        let on_req_shift = std::rc::Rc::new({
            let app = ide_entity.clone();
            move |seq: u64, req: crate::tfl::shift::ShiftFetchRequest, cx: &mut App| {
                let app = app.clone();
                cx.defer(move |cx| {
                    app.update(cx, |this, cx| {
                        let Some(view) = this.pending_tfl(seq, cx) else { return };
                        if !this.engine.fetch_shift_data(seq, req) {
                            view.update(cx, |v, cx| {
                                v.mark_fetch_failed(seq, "SAS 引擎未连接或已停止".into(), cx);
                            });
                        }
                    });
                });
            }
        });
        let on_req_chg_base = std::rc::Rc::new({
            let app = ide_entity.clone();
            move |seq: u64, req: crate::tfl::chg_base::ChgBaseFetchRequest, cx: &mut App| {
                let app = app.clone();
                cx.defer(move |cx| {
                    app.update(cx, |this, cx| {
                        let Some(view) = this.pending_tfl(seq, cx) else { return };
                        if !this.engine.fetch_chg_base_data(seq, req) {
                            view.update(cx, |v, cx| {
                                v.mark_fetch_failed(seq, "SAS 引擎未连接或已停止".into(), cx);
                            });
                        }
                    });
                });
            }
        });
        let on_req_baseline = std::rc::Rc::new({
            let app = ide_entity.clone();
            move |seq: u64, req: crate::tfl::baseline::BaselineFetchRequest, cx: &mut App| {
                let app = app.clone();
                cx.defer(move |cx| {
                    app.update(cx, |this, cx| {
                        let Some(view) = this.pending_tfl(seq, cx) else { return };
                        if !this.engine.fetch_baseline_data(seq, req) {
                            view.update(cx, |v, cx| {
                                v.mark_fetch_failed(seq, "SAS 引擎未连接或已停止".into(), cx);
                            });
                        }
                    });
                });
            }
        });
        let on_open_preview = std::rc::Rc::new({
            let app = ide_entity.clone();
            move |path: PathBuf, file_name: String, window: &mut Window, cx: &mut App| {
                app.update(cx, |this, cx| {
                    this.open_rtf_preview_tab(path, file_name, window, cx);
                });
            }
        });

        let start_module = initial_module.unwrap_or(crate::tfl::TflModule::SocPt);
        let view = cx.new(|cx| {
            crate::tfl::TflBuilderView::new(
                start_module,
                initial_data,
                libs,
                members,
                cached_cols,
                on_req_lib,
                on_req_cols,
                on_req_socpt,
                on_req_shift,
                on_req_chg_base,
                on_req_baseline,
                on_open_preview,
                window,
                cx,
            )
        });
        let nav_id = self.alloc_id();
        let gi = self.ensure_active_group();
        let group = &mut self.groups[gi];
        group.tabs.push(Tab {
            nav_id,
            nav_path: Arc::new(std::sync::RwLock::new(None)),
            remote_source: None,
            path: None,
            title: "快速出表 (TFL)".into(),
            dirty: false,
            edit_revision: 0,
            detached_remote: false,
            disk_stamp: None,
            external_change: None,
            ignored_external_stamp: None,
            content: TabContent::TflBuilder(view),
            cursor_line: 1,
            cursor_col: 1,
            bracket_marks: None,
            _sub: None,
            _cursor_sub: None,
        });
        group.active_tab = group.tabs.len() - 1;
        self.reset_hidden_find(cx);
        cx.notify();
    }

    fn pending_diff(&self, seq: u64, cx: &App) -> Option<Entity<DiffView>> {
        self.groups.iter().flat_map(|g| &g.tabs).find_map(|t| match &t.content {
            TabContent::Diff(view) if view.read(cx).pending_seq == Some(seq) => Some(view.clone()),
            _ => None,
        })
    }

    fn record_qc_event(
        &mut self,
        tab_nav_id: u64,
        origin: &crate::qc_summary::QcOrigin,
        event: crate::qc_summary::QcEvent,
        cx: &mut Context<Self>,
    ) {
        if origin.workspace_epoch != self.workspace_epoch || origin.session_epoch != self.session_epoch { return; }
        crate::qc_summary::apply_qc_event(&mut self.qc_records, tab_nav_id, origin, event);
        cx.notify();
    }

    fn current_qc_rows(&self) -> Vec<crate::qc_summary::QcTaskRecord> {
        self.qc_records.iter().filter(|r| {
            r.origin.workspace_epoch == self.workspace_epoch
                && r.origin.session_epoch == self.session_epoch
                && self.batch_filter.batch.is_none_or(|b| r.origin.batch == Some(b))
        }).cloned().collect()
    }

    fn export_qc_summary_csv_to(
        &mut self,
        destination: impl std::future::Future<Output = Option<PathBuf>> + 'static,
        cx: &mut Context<Self>,
    ) {
        let epoch = (self.workspace_epoch, self.session_epoch);
        let csv = crate::qc_summary::export_qc_summary_csv(&self.current_qc_rows());
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let Some(path) = destination.await else { return };
            if this.update(cx, |app, _| (app.workspace_epoch, app.session_epoch)).ok() != Some(epoch) { return; }
            let result = executor
                .spawn(async move {
                    crate::qc_summary::write_qc_summary_csv_no_overwrite(&path, &csv)
                        .map(|_| format!("QC 摘要已导出：{}", path.display()))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if (this.workspace_epoch, this.session_epoch) != epoch { return; }
                this.qc_export_notice = Some(result);
                cx.notify();
            });
        })
        .detach();
    }

    fn open_diff_tab(
        &mut self,
        initial: Option<CompareRequest>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_diff_tab_with_origin(initial, None, window, cx);
    }

    fn open_diff_tab_with_origin(
        &mut self,
        initial: Option<CompareRequest>,
        origin: Option<crate::qc_summary::QcOrigin>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (libs, members) = self.collect_diff_libraries();
        let resolved_origin = origin.unwrap_or_else(|| {
            crate::qc_summary::QcOrigin::manual(self.workspace_epoch, self.session_epoch)
        });

        // 若已有相同对比对或空白 QC 标签页，直接复用并刷新。
        let reusable = self.groups.iter().enumerate().find_map(|(gi, g)| {
            g.tabs.iter().enumerate().find_map(|(ti, t)| {
                let TabContent::Diff(view) = &t.content else {
                    return None;
                };
                let matched = match &initial {
                    Some(req) => view
                        .read(cx)
                        .current_request()
                        .is_some_and(|cur| cur.same_pair(req)),
                    None => view.read(cx).is_blank(),
                };
                matched.then_some((gi, ti, t.nav_id, view.clone()))
            })
        });

        if let Some((gi, ti, reused_nav_id, view)) = reusable {
            if let Some(cell) = self.qc_origins.get(&reused_nav_id) {
                *cell.borrow_mut() = resolved_origin;
            }
            let gid = self.groups[gi].id;
            self.groups[gi].active_tab = ti;
            self.active_group_id = gid;
            self.reset_hidden_find(cx);
            view.update(cx, |v, cx| {
                v.sync_libraries(libs, members, cx);
                if let Some(req) = &initial {
                    let seq = v.mark_loading(req, window, cx);
                    if !self.engine.load_diff(seq, req.clone(), MAX_DIFF_ROWS) { v.load_failed(cx); }
                }
            });
            cx.notify();
            return;
        }

        let nav_id = self.alloc_id();
        let origin_cell = std::rc::Rc::new(std::cell::RefCell::new(resolved_origin.clone()));
        self.qc_origins.insert(nav_id, origin_cell.clone());
        let ide_entity = cx.entity().clone();
        let on_req_lib = std::rc::Rc::new({
            let app = ide_entity.clone();
            move |lib: String, _window: &mut Window, cx: &mut App| {
                let app = app.clone();
                cx.defer(move |cx| {
                    app.update(cx, |this, cx| {
                        let key = lib.to_ascii_uppercase();
                        if matches!(this.library_members.get(&key), Some(LibMembers::Ready(list)) if !list.is_empty()) {
                            let names: Vec<String> = match this.library_members.get(&key) {
                                Some(LibMembers::Ready(list)) => list.iter().map(|d| d.name.clone()).collect(),
                                _ => Vec::new(),
                            };
                            this.notify_diff_library_members(&key, &names, cx);
                        } else {
                            let m = LibMembers::request(&this.engine, &key);
                            this.library_members.insert(key, m);
                        }
                        cx.notify();
                    });
                });
            }
        });
        let on_req_diff = std::rc::Rc::new({
            let app = ide_entity.clone();
            move |seq: u64, req: CompareRequest, full: Option<crate::diff::engine::FullOptions>, cx: &mut App| {
                let app = app.clone();
                cx.defer(move |cx| {
                    app.update(cx, |this, cx| {
                        let Some(view) = this.pending_diff(seq, cx) else { return };
                        let sent = match full {
                            Some(options) => this.engine.full_diff(seq, req, options),
                            None => this.engine.load_diff(seq, req, MAX_DIFF_ROWS),
                        };
                        if !sent { view.update(cx, |v, cx| v.load_failed(cx)); }
                    });
                });
            }
        });
        let on_title_changed = std::rc::Rc::new({
            let app = ide_entity.clone();
            move |new_title: String, cx: &mut App| {
                let app = app.clone();
                cx.defer(move |cx| {
                    app.update(cx, |this, cx| {
                        if let Some(tab) = this.groups.iter_mut().flat_map(|g| &mut g.tabs).find(|t| t.nav_id == nav_id) {
                            tab.title = new_title;
                        }
                        cx.notify();
                    });
                });
            }
        });
        let on_qc_event = std::rc::Rc::new({
            let app = ide_entity;
            let origin_cell = origin_cell.clone();
            move |event: crate::qc_summary::QcEvent, cx: &mut App| {
                let app = app.clone();
                let origin = origin_cell.borrow().clone();
                cx.defer(move |cx| {
                    app.update(cx, |this, cx| {
                        this.record_qc_event(nav_id, &origin, event, cx);
                    });
                });
            }
        });

        let title = match &initial {
            Some(req) => format!("QC: {} vs {}", req.base_label(), req.comp_label()),
            None => "数据集 QC 对比".to_string(),
        };
        let req_to_load = initial.clone();
        let diff_view = cx.new(|cx| {
            let mut view = DiffView::new(
                initial,
                libs,
                members,
                on_req_lib,
                on_req_diff,
                on_title_changed,
                window,
                cx,
            );
            view.set_qc_callback(on_qc_event);
            view
        });

        let pending_seq = diff_view.read(cx).pending_seq;
        if let (Some(seq), Some(req)) = (pending_seq, &req_to_load) {
            crate::qc_summary::apply_qc_event(
                &mut self.qc_records,
                nav_id,
                &resolved_origin,
                crate::qc_summary::QcEvent::Started {
                    seq,
                    left_table: req.base_label(),
                    right_table: req.comp_label(),
                    mode: crate::qc_summary::QcCompareMode::Quick,
                    keys: req.keys.clone(),
                    tolerance: req.tolerance,
                    hidden_columns: Vec::new(),
                },
            );
        }
        let gi = self.ensure_active_group();
        let group = &mut self.groups[gi];
        group.tabs.push(Tab {
            nav_id,
            nav_path: Arc::new(std::sync::RwLock::new(None)),
            remote_source: None,
            path: None,
            title,
            dirty: false,
            edit_revision: 0,
            detached_remote: false,
            disk_stamp: None,
            external_change: None,
            ignored_external_stamp: None,
            content: TabContent::Diff(diff_view),
            cursor_line: 1,
            cursor_col: 1,
            bracket_marks: None,
            _sub: None,
            _cursor_sub: None,
        });
        group.active_tab = group.tabs.len() - 1;
        self.reset_hidden_find(cx);

        if let (Some(seq), Some(req)) = (pending_seq, req_to_load)
            && !self.engine.load_diff(seq, req, MAX_DIFF_ROWS)
            && let Some(view) = self.pending_diff(seq, cx)
        {
            view.update(cx, |v, cx| v.load_failed(cx));
        }
        cx.notify();
    }


}

#[cfg(test)]
#[path = "tests.rs"]
mod search_tests;
