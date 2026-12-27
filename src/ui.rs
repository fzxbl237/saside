//! SAS IDE 主界面（参照 rscode / VS Code Dark Modern）：自定义标题栏、活动栏、资源管理器、
//! 圆角标签、面包屑、VS Code 配色编辑器、日志/结果面板与状态栏。

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui_kit::component::button::{Button, ButtonVariants as _, ButtonRounded};
use gpui_kit::component::input::{
    self, Editor, EditorState, Escape, GutterStyle, Input, InputEvent, InputState, Position,
};
use gpui_kit::component::menu::{
    ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem,
};
use gpui_kit::component::scroll::{
    ScrollableElement as _, Scrollbar, ScrollbarMode,
};
use gpui_kit::component::table::{Column, ColumnSort, DataTable, TableDelegate, TableState};
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _, Theme, ThemeMode, TitleBar, h_flex, v_flex,
};
use gpui_kit::base::{InteractiveElementExt as _, SelectableText};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::projects::{
    DetectedKind, DetectedProject, Project, ProjectSettings, ProjectSort, display_path_for_save,
    ensure_projects_file, ensure_settings_file, git_branch, load_projects,
    load_settings, normalize_path, now_unix, path_key, projects_file, resolve_path, save_projects,
    save_settings, scan_projects, settings_file,
};
use crate::sas::eg_config::{self, EgIomProfile};
use crate::sas::engine::{
    ConnectionConfig, DatasetInfo, DatasetPayload, EngineEvent, EngineHandle, LibraryInfo,
};
use crate::sas::log::{LogKind, LogLine, LogSummary, parse_log};
use crate::syntax::sas_highlighter_factory;

gpui_kit::actions!(
    saside,
    [
        RunAll,
        RunSelection,
        NewFile,
        OpenFile,
        SaveFile,
        CancelRun,
        EditorFind,
        EditorReplace,
        GoToLine
    ]
);

// ---------- VS Code Dark Modern 配色 ----------
fn hsla(hex: u32) -> Hsla {
    rgb(hex).into()
}

const CHROME_BG: u32 = 0x181818;
const EDITOR_BG: u32 = 0x1f1f1f;
const BORDER: u32 = 0x2b2b2b;
const FG: u32 = 0xcccccc;
const FG_BRIGHT: u32 = 0xffffff;
const MUTED: u32 = 0x9d9d9d;
const MUTED_DIM: u32 = 0x868686;
const ICON_IDLE: u32 = 0x868686;
const ICON_ACTIVE: u32 = 0xffffff;
const HOVER_BG: u32 = 0x2a2d2e;
const SELECTED_BG: u32 = 0x37373d;
const ACCENT: u32 = 0x0078d4;
const SAS_FILE_ICON: u32 = 0x519aba;
const DATASET_ICON: u32 = 0x4fc1ff;
const MAX_DATASET_ROWS: u64 = 50_000;

// 内嵌 codicon SVG（来源于 @vscode/codicons）
const ICON_FILES: &[u8] = include_bytes!("../assets/icons/files.svg");
const ICON_SEARCH: &[u8] = include_bytes!("../assets/icons/search.svg");
const ICON_SOURCE_CONTROL: &[u8] = include_bytes!("../assets/icons/source-control.svg");
const ICON_DEBUG: &[u8] = include_bytes!("../assets/icons/debug-alt.svg");
const ICON_EXTENSIONS: &[u8] = include_bytes!("../assets/icons/extensions.svg");
const ICON_ACCOUNT: &[u8] = include_bytes!("../assets/icons/account.svg");
const ICON_SETTINGS: &[u8] = include_bytes!("../assets/icons/settings-gear.svg");
const ICON_CHEVRON_DOWN: &[u8] = include_bytes!("../assets/icons/chevron-down.svg");
const ICON_CHEVRON_RIGHT: &[u8] = include_bytes!("../assets/icons/chevron-right.svg");
const ICON_CLOSE: &[u8] = include_bytes!("../assets/icons/close.svg");
const ICON_PLAY: &[u8] = include_bytes!("../assets/icons/play.svg");
const ICON_STOP: &[u8] = include_bytes!("../assets/icons/debug-stop.svg");
const ICON_ELLIPSIS: &[u8] = include_bytes!("../assets/icons/ellipsis.svg");
const ICON_TABLE: &[u8] = include_bytes!("../assets/icons/table.svg");
const ICON_LIBRARY: &[u8] = include_bytes!("../assets/icons/library.svg");
const ICON_FOLDER: &[u8] = include_bytes!("../assets/icons/folder.svg");
const ICON_LIB_WORK: &[u8] = include_bytes!("../assets/icons/library-work.svg");
const ICON_PROJECT: &[u8] = include_bytes!("../assets/icons/project.svg");
const ICON_ADD: &[u8] = include_bytes!("../assets/icons/add.svg");
const ICON_REFRESH: &[u8] = include_bytes!("../assets/icons/refresh.svg");
const ICON_OPEN_NEW: &[u8] = include_bytes!("../assets/icons/open-new.svg");
const ICON_LOADING: &[u8] = include_bytes!("../assets/icons/loading.svg");

fn svg_icon(data: &'static [u8], size: f32, color: Hsla) -> Icon {
    Icon::default().data(data).with_size(px(size)).text_color(color)
}

fn loading_icon(id: impl Into<ElementId>, size: f32, color: Hsla) -> impl IntoElement {
    svg_icon(ICON_LOADING, size, color).with_animation(
        id,
        Animation::new(std::time::Duration::from_millis(800))
            .repeat()
            .with_easing(ease_in_out),
        |this, delta| this.rotate(percentage(delta.clamp(0., 1.))),
    )
}

fn parent_dir_name(root: &str) -> String {
    Path::new(root)
        .parent()
        .and_then(|p| p.file_name())
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn source_icon(source: ProjectSource, size: f32) -> Icon {
    match source {
        ProjectSource::Saved => svg_icon(ICON_PROJECT, size, hsla(0xdcb67a)),
        ProjectSource::Detected(DetectedKind::Git) => {
            svg_icon(ICON_SOURCE_CONTROL, size, hsla(0xf05033))
        }
        ProjectSource::Detected(DetectedKind::VsCode) => {
            svg_icon(ICON_EXTENSIONS, size, hsla(0x3794ff))
        }
        ProjectSource::Detected(DetectedKind::Mercurial) => {
            svg_icon(ICON_FOLDER, size, hsla(0x4fc1ff))
        }
        ProjectSource::Detected(DetectedKind::Svn) => svg_icon(ICON_FOLDER, size, hsla(0x89d185)),
        ProjectSource::Detected(DetectedKind::Any) => svg_icon(ICON_FOLDER, size, hsla(0xdcb67a)),
    }
}

fn file_icon(size: f32) -> Icon {
    Icon::new(IconName::FileText)
        .with_size(px(size))
        .text_color(hsla(SAS_FILE_ICON))
}

fn dataset_icon(size: f32) -> Icon {
    svg_icon(ICON_TABLE, size, hsla(DATASET_ICON))
}

fn library_icon(name: &str, size: f32) -> Icon {
    let up = name.to_ascii_uppercase();
    match up.as_str() {
        "WORK" => svg_icon(ICON_LIB_WORK, size, hsla(0x4fc1ff)),
        "SASHELP" | "SASUSER" => svg_icon(ICON_FOLDER, size, hsla(0xdcb67a)),
        _ => svg_icon(ICON_LIBRARY, size, hsla(0x4fc1ff)),
    }
}

fn apply_vscode_theme(cx: &mut App) {
    Theme::change(ThemeMode::Dark, None, cx);
    Theme::update(cx, |theme| {
        let c = &mut theme.colors;
        c.background = hsla(EDITOR_BG);
        c.foreground = hsla(FG);
        c.muted = hsla(0x2a2d2e);
        c.muted_foreground = hsla(MUTED);
        c.border = hsla(BORDER);
        c.input = hsla(0x313131);
        c.caret = hsla(0xaeafad);
        c.selection = hsla(0x264f78);

        c.sidebar = hsla(CHROME_BG);
        c.sidebar_foreground = hsla(FG);
        c.sidebar_border = hsla(BORDER);
        c.sidebar_accent = hsla(SELECTED_BG);
        c.sidebar_accent_foreground = hsla(FG_BRIGHT);
        c.sidebar_primary = hsla(ACCENT);
        c.sidebar_primary_foreground = hsla(FG_BRIGHT);

        c.title_bar = hsla(CHROME_BG);
        c.title_bar_border = hsla(BORDER);
        c.tab_bar = hsla(CHROME_BG);
        c.tab = hsla(CHROME_BG);
        c.tab_active = hsla(EDITOR_BG);
        c.tab_active_foreground = hsla(FG_BRIGHT);
        c.tab_foreground = hsla(MUTED);
        c.status_bar = hsla(CHROME_BG);
        c.status_bar_border = hsla(BORDER);

        c.list = hsla(CHROME_BG);
        c.list_hover = hsla(HOVER_BG);
        c.list_active = hsla(SELECTED_BG);
        c.list_active_border = hsla(ACCENT);
        c.list_head = hsla(CHROME_BG);

        c.table = hsla(EDITOR_BG);
        c.table_head = hsla(0x252526);
        c.table_head_foreground = hsla(FG);
        c.table_hover = hsla(HOVER_BG);
        c.table_active = hsla(SELECTED_BG);
        c.table_active_border = hsla(ACCENT);
        c.table_even = hsla(0x232323);
        c.table_row_border = hsla(BORDER);

        c.primary = hsla(ACCENT);
        c.primary_hover = hsla(0x026ec1);
        c.primary_active = hsla(0x005fb8);
        c.primary_foreground = hsla(FG_BRIGHT);
        c.button_primary = hsla(ACCENT);
        c.button_primary_hover = hsla(0x026ec1);
        c.button_primary_active = hsla(0x005fb8);
        c.button_primary_foreground = hsla(FG_BRIGHT);

        c.accent = hsla(HOVER_BG);
        c.accent_foreground = hsla(FG_BRIGHT);
        c.ring = hsla(ACCENT);

        c.secondary = hsla(0x313131);
        c.secondary_hover = hsla(0x3c3c3c);
        c.secondary_active = hsla(0x454545);
        c.secondary_foreground = hsla(FG);
        c.button = hsla(0x313131);
        c.button_hover = hsla(0x3c3c3c);
        c.button_active = hsla(0x454545);
        c.button_foreground = hsla(FG);

        c.danger = hsla(0xf14c4c);
        c.danger_foreground = hsla(FG_BRIGHT);
        c.danger_hover = hsla(0xe51400);
        c.danger_active = hsla(0xc42b1c);
        c.button_danger = hsla(0xd13438);
        c.button_danger_hover = hsla(0xe51400);
        c.button_danger_active = hsla(0xc42b1c);
        c.button_danger_foreground = hsla(FG_BRIGHT);
        c.warning = hsla(0xcca700);
        c.info = hsla(0x3794ff);
        c.success = hsla(0x89d185);

        c.popover = hsla(0x252526);
        c.popover_foreground = hsla(FG);
        c.scrollbar = hsla(EDITOR_BG);
        c.scrollbar_thumb = hsla(0x424242);
        c.scrollbar_thumb_hover = hsla(0x4f4f4f);
        c.link = hsla(0x4daafc);
        c.link_hover = hsla(0x4daafc);
        c.link_active = hsla(0x4daafc);

        theme.radius = px(4.);
        theme.radius_lg = px(8.);
        theme.focus_ring = false;
        theme.mono_font_size = px(14.);

        let mut hl = (*theme.highlight_theme).clone();
        hl.name = "SAS Dark Modern".to_string();
        hl.style.editor_background = Some(hsla(EDITOR_BG));
        hl.style.editor_foreground = Some(hsla(FG));
        hl.style.editor_active_line = Some(hsla(0x282828));
        hl.style.editor_line_number = Some(hsla(0x858585));
        hl.style.editor_active_line_number = Some(hsla(0xc6c6c6));
        hl.style.editor_invisible = Some(hsla(0x404040));
        hl.style.editor_gutter_background = Some(hsla(EDITOR_BG));
        theme.highlight_theme = Arc::new(hl);
    });
}

const SAMPLE_SAS: &str = r#"/* SASIDE 示例程序：浏览 SASHELP.CLASS 数据 */
data class;
    set sashelp.class;
run;

title "SASIDE 示例：PROC MEANS 描述性统计";
proc means data=class n mean std min max;
    var height weight;
run;

title "SASIDE 示例：PROC PRINT 前 8 条观测";
proc print data=class(obs=8);
    var name sex age height weight;
run;
title;
"#;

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

#[derive(Clone, Copy, PartialEq, Eq)]
enum ActivityView {
    Explorer,
    Projects,
    Search,
    SourceControl,
    Run,
    Extensions,
}

impl ActivityView {
    fn title(self) -> &'static str {
        match self {
            Self::Explorer => "资源管理器",
            Self::Projects => "项目 (Projects)",
            Self::Search => "搜索",
            Self::SourceControl => "源代码管理",
            Self::Run => "运行和调试",
            Self::Extensions => "扩展",
        }
    }

    fn icon(self) -> &'static [u8] {
        match self {
            Self::Explorer => ICON_FILES,
            Self::Projects => ICON_PROJECT,
            Self::Search => ICON_SEARCH,
            Self::SourceControl => ICON_SOURCE_CONTROL,
            Self::Run => ICON_DEBUG,
            Self::Extensions => ICON_EXTENSIONS,
        }
    }
}

enum LibMembers {
    Loading,
    Ready(Vec<DatasetInfo>),
    Error(String),
}

enum LibraryRow {
    Library { name: String, expanded: bool },
    Dataset { info: DatasetInfo },
    Hint { text: String },
}

const ACTIVITY_BAR_WIDTH: f32 = 48.;
const SIDEBAR_DEFAULT_WIDTH: f32 = 240.;
const SIDEBAR_MIN_WIDTH: f32 = 160.;
const SIDEBAR_MAX_WIDTH: f32 = 560.;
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
    PanelHeight,
    PanelWidthLeft,
    PanelWidthRight,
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
            .bg(hsla(0x252526))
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
            .bg(hsla(0x252526))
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum TabDropTarget {
    TabBar { group_id: u64, index: usize },
    Split { group_id: u64, side: DropSide },
    Center { group_id: u64 },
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
        hsla(0x000000).opacity(0.)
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

fn group_drop_preview(side: Option<DropSide>) -> AnyElement {
    let label = match side {
        Some(s) => s.label(),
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
    Ready { loaded: usize },
    Error(String),
}

enum TabContent {
    Editor(Entity<EditorState>),
    Dataset {
        info: DatasetInfo,
        status: DatasetStatus,
        table: Entity<TableState<DatasetTable>>,
    },
}

struct Tab {
    path: Option<PathBuf>,
    title: String,
    dirty: bool,
    content: TabContent,
    cursor_line: u32,
    cursor_col: u32,
    _sub: Option<Subscription>,
    _cursor_sub: Option<Subscription>,
}

impl Tab {
    fn editor(&self) -> Option<&Entity<EditorState>> {
        match &self.content {
            TabContent::Editor(editor) => Some(editor),
            TabContent::Dataset { .. } => None,
        }
    }

    fn is_editor(&self) -> bool {
        matches!(self.content, TabContent::Editor(_))
    }

    fn is_dataset(&self) -> bool {
        matches!(self.content, TabContent::Dataset { .. })
    }
}

fn display_width(s: &str) -> usize {
    s.chars()
        .map(|c| if c.is_ascii() { 1 } else { 2 })
        .sum()
}

fn cell_width(s: &str) -> f32 {
    (display_width(s) as f32 * 7.6 + 26.0).clamp(72.0, 320.0)
}

#[derive(Clone, Default)]
struct DatasetTable {
    columns: Vec<String>,
    widths: Vec<f32>,
    numeric: Vec<bool>,
    rows: Vec<Vec<String>>,
    order: Vec<usize>,
}

impl DatasetTable {
    fn from_payload(payload: &DatasetPayload) -> Self {
        let columns = payload.columns.clone();
        let col_count = columns.len();
        let mut rows = payload.rows.clone();
        let mut widths: Vec<f32> = columns.iter().map(|c| cell_width(c)).collect();
        let mut numeric = vec![true; col_count];
        for row in rows.iter_mut() {
            row.resize(col_count, String::new());
            for (i, cell) in row.iter().enumerate() {
                let w = cell_width(cell);
                if w > widths[i] {
                    widths[i] = w;
                }
                if numeric[i] && !cell.is_empty() && cell != "." && cell.parse::<f64>().is_err() {
                    numeric[i] = false;
                }
            }
        }
        let order = (0..rows.len()).collect();
        Self {
            columns,
            widths,
            numeric,
            rows,
            order,
        }
    }
}

impl TableDelegate for DatasetTable {
    fn columns_count(&self, _: &App) -> usize {
        self.columns.len()
    }

    fn rows_count(&self, _: &App) -> usize {
        self.order.len()
    }

    fn column(&self, col_ix: usize, _: &App) -> Column {
        let name = self.columns.get(col_ix).cloned().unwrap_or_default();
        let width = self.widths.get(col_ix).copied().unwrap_or(120.);
        let col = Column::new(format!("ds-col-{col_ix}"), name)
            .width(px(width))
            .sortable();
        if self.numeric.get(col_ix).copied().unwrap_or(false) {
            col.text_right()
        } else {
            col
        }
    }

    fn perform_sort(
        &mut self,
        col_ix: usize,
        sort: ColumnSort,
        _window: &mut Window,
        _cx: &mut Context<TableState<Self>>,
    ) {
        self.order = (0..self.rows.len()).collect();
        if matches!(sort, ColumnSort::Default) {
            return;
        }
        let numeric = self.numeric.get(col_ix).copied().unwrap_or(false);
        let desc = matches!(sort, ColumnSort::Descending);
        let rows = &self.rows;
        let value = |row_ix: usize| -> &str {
            rows.get(row_ix)
                .and_then(|r| r.get(col_ix))
                .map(String::as_str)
                .unwrap_or("")
        };
        self.order.sort_by(|&a, &b| {
            let va = value(a);
            let vb = value(b);
            let ma = va.is_empty() || va == ".";
            let mb = vb.is_empty() || vb == ".";
            let ord = match (ma, mb) {
                (true, true) => std::cmp::Ordering::Equal,
                (true, false) => std::cmp::Ordering::Greater,
                (false, true) => std::cmp::Ordering::Less,
                (false, false) => {
                    if numeric {
                        match (va.parse::<f64>(), vb.parse::<f64>()) {
                            (Ok(x), Ok(y)) => {
                                x.partial_cmp(&y).unwrap_or(std::cmp::Ordering::Equal)
                            }
                            _ => va.cmp(vb),
                        }
                    } else {
                        va.cmp(vb)
                    }
                }
            };
            if desc {
                ord.reverse()
            } else {
                ord
            }
        });
    }

    fn render_td(
        &mut self,
        row_ix: usize,
        col_ix: usize,
        _window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let text = self
            .order
            .get(row_ix)
            .and_then(|&r| self.rows.get(r))
            .and_then(|row| row.get(col_ix))
            .cloned()
            .unwrap_or_default();
        let mono = cx.theme().mono_font_family.clone();
        div()
            .font_family(mono)
            .text_size(px(13.))
            .text_color(hsla(FG))
            .child(text)
    }

    fn cell_label(&self, row_ix: usize, col_ix: usize, _cx: &App) -> Option<SharedString> {
        self.order
            .get(row_ix)
            .and_then(|&r| self.rows.get(r))
            .and_then(|row| row.get(col_ix))
            .map(|s| SharedString::from(s.clone()))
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

pub struct IdeApp {
    engine: EngineHandle,
    status: EngineStatus,
    status_detail: String,
    workspace_dir: PathBuf,
    files: Vec<PathBuf>,
    explorer_selected: Vec<PathBuf>,
    explorer_anchor: Option<usize>,
    pending_runs: VecDeque<PathBuf>,
    running_file: Option<PathBuf>,
    groups: Vec<EditorGroup>,
    layout: Option<LayoutNode>,
    active_group_id: u64,
    next_id: u64,
    tab_drop_target: Option<TabDropTarget>,
    tab_drag_source: Option<(u64, usize)>,
    split_drag_active: Option<u64>,
    log_lines: Vec<LogLine>,
    log_scroll: UniformListScrollHandle,
    log_focus: FocusHandle,
    summary: LogSummary,
    listing_lines: Vec<String>,
    datasets: Vec<DatasetInfo>,
    libraries: Vec<LibraryInfo>,
    expanded_libs: Vec<String>,
    library_members: HashMap<String, LibMembers>,
    bottom_tab: BottomTab,
    last_elapsed_ms: Option<u128>,
    sidebar_visible: bool,
    active_view: ActivityView,
    panel_visible: bool,
    panel_dock: DockTarget,
    sidebar_width: f32,
    panel_height: f32,
    panel_width: f32,
    active_resize: Option<ResizeDrag>,
    dock_drop_target: Option<DockTarget>,
    goto_open: bool,
    goto_input: Entity<InputState>,
    _goto_sub: Subscription,
    projects: Vec<Project>,
    project_settings: ProjectSettings,
    projects_error: Option<String>,
    detected_projects: Vec<DetectedProject>,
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
    iom_host_input: Entity<InputState>,
    iom_port_input: Entity<InputState>,
    iom_user_input: Entity<InputState>,
    iom_password_input: Entity<InputState>,
    _iom_host_sub: Subscription,
    _iom_port_sub: Subscription,
    _iom_user_sub: Subscription,
    _iom_password_sub: Subscription,
}

fn file_title(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

fn list_sas_files(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| {
                    p.is_file()
                        && p.extension()
                            .and_then(|e| e.to_str())
                            .map(|s| s.eq_ignore_ascii_case("sas"))
                            .unwrap_or(false)
                })
                .collect()
        })
        .unwrap_or_default();
    files.sort_by_key(|p| file_title(p).to_lowercase());
    files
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

impl IdeApp {
    pub fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        initial_dir: Option<PathBuf>,
    ) -> Self {
        apply_vscode_theme(cx);

        let workspace_dir = initial_dir
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from("."));
        let files = list_sas_files(&workspace_dir);

        let _ = ensure_projects_file();
        let _ = ensure_settings_file();
        let (projects, projects_error) = match load_projects() {
            Ok(list) => (list, None),
            Err(e) => (Vec::new(), Some(e)),
        };
        let project_settings = load_settings().unwrap_or_default();
        let detected_projects = scan_projects(&project_settings);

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
                InputEvent::PressEnter { .. } if this.goto_open => {
                    this.apply_goto(window, cx);
                }
                InputEvent::Blur if this.goto_open => {
                    this.goto_open = false;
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

        let env_conn = ConnectionConfig::from_env();
        let (persisted_iom, iom_config_error) = match crate::iom_config::load() {
            Ok(cfg) => (Some(cfg), None),
            Err(e) => (None, Some(e)),
        };
        let (initial_host, initial_port, initial_user, initial_password) =
            if !env_conn.is_local_default() {
                (
                    env_conn.host.clone(),
                    if env_conn.port > 0 {
                        env_conn.port.to_string()
                    } else {
                        String::new()
                    },
                    env_conn.user.clone(),
                    env_conn.password.clone(),
                )
            } else if let Some(cfg) = persisted_iom
                .as_ref()
                .filter(|cfg| !cfg.host.trim().is_empty())
            {
                (
                    cfg.host.clone(),
                    if cfg.port > 0 {
                        cfg.port.to_string()
                    } else {
                        String::new()
                    },
                    cfg.user.clone(),
                    cfg.password(),
                )
            } else {
                (String::new(), String::new(), String::new(), String::new())
            };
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

        let mut this = Self {
            engine: EngineHandle::spawn(),
            status: EngineStatus::Connecting,
            status_detail: "正在连接 SAS 9.4 工作区...".to_string(),
            workspace_dir,
            files,
            explorer_selected: Vec::new(),
            explorer_anchor: None,
            pending_runs: VecDeque::new(),
            running_file: None,
            groups: Vec::new(),
            layout: None,
            active_group_id: 0,
            next_id: 1,
            tab_drop_target: None,
            tab_drag_source: None,
            split_drag_active: None,
            log_lines: Vec::new(),
            log_scroll: UniformListScrollHandle::new(),
            log_focus: cx.focus_handle(),
            summary: LogSummary::default(),
            listing_lines: Vec::new(),
            datasets: Vec::new(),
            libraries: Vec::new(),
            expanded_libs: Vec::new(),
            library_members: HashMap::new(),
            bottom_tab: BottomTab::Log,
            last_elapsed_ms: None,
            sidebar_visible: true,
            active_view: ActivityView::Explorer,
            panel_visible: true,
            panel_dock: DockTarget::Bottom,
            sidebar_width: SIDEBAR_DEFAULT_WIDTH,
            panel_height: PANEL_DEFAULT_HEIGHT,
            panel_width: PANEL_DEFAULT_WIDTH,
            active_resize: None,
            dock_drop_target: None,
            goto_open: false,
            goto_input,
            _goto_sub: goto_sub,
            projects,
            project_settings,
            projects_error,
            detected_projects,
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
            iom_host_input,
            iom_port_input,
            iom_user_input,
            iom_password_input,
            _iom_host_sub: iom_host_sub,
            _iom_port_sub: iom_port_sub,
            _iom_user_sub: iom_user_sub,
            _iom_password_sub: iom_password_sub,
        };
        if let Some(e) = iom_config_error {
            this.push_log_lines(LogKind::Error, &format!("[SASIDE] {e}"));
        }
        this.engine.start();
        this.spawn_engine_listener(window, cx);

        if let Some(first) = this.files.first().cloned() {
            this.open_path(first, window, cx);
        } else {
            this.new_untitled(Some(SAMPLE_SAS), window, cx);
        }
        this
    }

    fn spawn_engine_listener(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let events = self.engine.events();
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(event) = events.recv().await {
                let stopped = matches!(event, EngineEvent::Stopped);
                if this
                    .update_in(cx, |this, window, cx| {
                        this.on_engine_event(event, window, cx)
                    })
                    .is_err()
                {
                    break;
                }
                if stopped {
                    break;
                }
            }
        })
        .detach();
    }

    fn on_engine_event(
        &mut self,
        event: EngineEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            EngineEvent::WorkspaceReady { info, libraries } => {
                let manual_connect = self.iom_connecting;
                if manual_connect {
                    self.iom_connecting = false;
                    self.iom_error = None;
                    self.iom_error_from_engine = false;
                    self.iom_eg_profiles.clear();
                    self.iom_eg_notice = None;
                    if self.iom_open {
                        self.iom_open = false;
                        self.focus_active_editor(window, cx);
                    }
                    self.libraries = libraries;
                    self.expanded_libs.clear();
                    self.library_members.clear();
                    self.datasets.clear();
                    self.status = EngineStatus::Ready;
                    self.status_detail = info;
                } else {
                    if !libraries.is_empty() {
                        self.libraries = libraries;
                    }
                    if self.status != EngineStatus::Running && self.status != EngineStatus::Ready {
                        self.status = EngineStatus::Ready;
                        self.status_detail = info;
                    } else if self.status == EngineStatus::Connecting {
                        self.status = EngineStatus::Ready;
                        self.status_detail = info;
                    }
                }
            }
            EngineEvent::WorkspaceFailed(e) => {
                self.status = EngineStatus::Failed(e.clone());
                self.status_detail = "SAS 工作区连接失败".to_string();
                self.push_error(format!("SAS 工作区连接失败: {e}"));
            }
            EngineEvent::ConnectFailed {
                error,
                still_connected,
            } => {
                self.iom_connecting = false;
                self.iom_error = Some(error.clone());
                self.iom_error_from_engine = true;
                if let Some(info) = still_connected {
                    self.status = EngineStatus::Ready;
                    self.status_detail = info;
                } else {
                    self.status = EngineStatus::Failed(error.clone());
                    self.status_detail = "SAS 工作区连接失败".to_string();
                }
                self.push_error(format!("SAS 工作区连接失败: {error}"));
                if !self.iom_open {
                    self.focus_active_editor(window, cx);
                }
            }
            EngineEvent::RunStarted => {
                self.status = EngineStatus::Running;
                self.status_detail = "正在执行 SAS 程序...".to_string();
                self.listing_lines.clear();
            }
            EngineEvent::RunFinished {
                log,
                listing,
                elapsed,
                datasets,
                libraries,
            } => {
                self.datasets = datasets;
                if !libraries.is_empty() {
                    self.libraries = libraries;
                }
                // 运行会改变 WORK 等库的内容，重新加载当前展开的库成员。
                for lib in self.expanded_libs.clone() {
                    if !self.library_members.contains_key(&lib) {
                        self.library_members.insert(lib.clone(), LibMembers::Loading);
                    }
                    self.engine.load_library(&lib);
                }
                self.refresh_open_dataset_tabs();
                self.last_elapsed_ms = Some(elapsed.as_millis());
                let (lines, summary) = parse_log(&log);
                self.summary = summary;
                if lines.is_empty() {
                    self.log_lines.push(LogLine {
                        kind: LogKind::Normal,
                        text: "（本次运行没有日志输出）".to_string(),
                    });
                } else {
                    self.log_lines.extend(lines);
                }
                self.log_scroll.scroll_to_bottom();
                if !listing.trim().is_empty() {
                    self.listing_lines = listing
                        .lines()
                        .map(|l| l.trim_end_matches('\r').to_string())
                        .collect();
                }
                self.status = EngineStatus::Ready;
                self.status_detail = if self.summary.errors > 0 {
                    format!(
                        "运行结束：{} 个错误，{} 个警告，用时 {} ms",
                        self.summary.errors,
                        self.summary.warnings,
                        elapsed.as_millis()
                    )
                } else if self.summary.warnings > 0 {
                    format!(
                        "运行结束：{} 个警告，用时 {} ms",
                        self.summary.warnings,
                        elapsed.as_millis()
                    )
                } else {
                    format!("运行完成，用时 {} ms", elapsed.as_millis())
                };
                self.running_file = None;
                self.start_next_pending_run(cx);
            }
            EngineEvent::RunFailed(e) => {
                self.status = EngineStatus::Ready;
                self.status_detail = "运行时出错".to_string();
                self.push_error(e);
                self.running_file = None;
                self.start_next_pending_run(cx);
            }
            EngineEvent::DatasetLoaded { lib, name, result } => {
                for tab in self.groups.iter_mut().flat_map(|g| g.tabs.iter_mut()) {
                    let TabContent::Dataset {
                        info,
                        status,
                        table,
                    } = &mut tab.content
                    else {
                        continue;
                    };
                    if !info.lib.eq_ignore_ascii_case(&lib)
                        || !info.name.eq_ignore_ascii_case(&name)
                    {
                        continue;
                    }
                    match &result {
                        Ok(payload) => {
                            let loaded = payload.rows.len();
                            let delegate = DatasetTable::from_payload(payload);
                            table.update(cx, |state, cx| {
                                *state.delegate_mut() = delegate;
                                state.refresh(cx);
                            });
                            *status = DatasetStatus::Ready { loaded };
                        }
                        Err(e) => {
                            *status = DatasetStatus::Error(e.clone());
                        }
                    }
                }
            }
            EngineEvent::LibraryMembers { lib, result } => {
                let key = lib.to_ascii_uppercase();
                match result {
                    Ok(members) => {
                        self.library_members.insert(key, LibMembers::Ready(members));
                    }
                    Err(e) => {
                        self.library_members.insert(key, LibMembers::Error(e));
                    }
                }
            }
            EngineEvent::Stopped => {
                self.status = EngineStatus::Failed("已停止".to_string());
                self.status_detail = "SAS 引擎已停止".to_string();
                self.running_file = None;
                self.pending_runs.clear();
            }
        }
        cx.notify();
    }

    fn toggle_library(&mut self, name: &str, cx: &mut Context<Self>) {
        let key = name.to_ascii_uppercase();
        if let Some(pos) = self.expanded_libs.iter().position(|l| l == &key) {
            self.expanded_libs.remove(pos);
        } else {
            self.expanded_libs.push(key.clone());
            let needs_load = !matches!(self.library_members.get(&key), Some(LibMembers::Ready(_)));
            if needs_load {
                self.library_members.insert(key.clone(), LibMembers::Loading);
                self.engine.load_library(&key);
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

    fn reset_editors(&mut self) {
        self.groups.clear();
        self.layout = None;
        self.active_group_id = 0;
        self.tab_drop_target = None;
        self.tab_drag_source = None;
        self.split_drag_active = None;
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

    fn activate_tab(
        &mut self,
        group_id: u64,
        tab_index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(gi) = self.group_index(group_id) else {
            return;
        };
        if tab_index >= self.groups[gi].tabs.len() {
            return;
        }
        self.groups[gi].active_tab = tab_index;
        self.active_group_id = group_id;
        self.focus_tab_editor(group_id, tab_index, window, cx);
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
                let new_id = self.alloc_id();
                self.groups.push(EditorGroup {
                    id: new_id,
                    tabs: vec![tab],
                    active_tab: 0,
                });
                let (dir, new_first) = match side {
                    DropSide::Left => (SplitDir::Horizontal, true),
                    DropSide::Right => (SplitDir::Horizontal, false),
                    DropSide::Up => (SplitDir::Vertical, true),
                    DropSide::Down => (SplitDir::Vertical, false),
                };
                let (first, second) = if new_first {
                    (
                        Box::new(LayoutNode::Group(new_id)),
                        Box::new(LayoutNode::Group(group_id)),
                    )
                } else {
                    (
                        Box::new(LayoutNode::Group(group_id)),
                        Box::new(LayoutNode::Group(new_id)),
                    )
                };
                let node_id = self.alloc_id();
                let replacement = LayoutNode::Split {
                    node_id,
                    dir,
                    ratio: 0.5,
                    first,
                    second,
                };
                let mut replaced = false;
                if let Some(root) = self.layout.as_mut() {
                    replaced = layout_replace_group(root, group_id, replacement);
                }
                if !replaced {
                    self.layout = Some(LayoutNode::Group(new_id));
                }
                self.active_group_id = new_id;
                self.focus_tab_editor(new_id, 0, window, cx);
            }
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

    fn new_editor(text: &str, window: &mut Window, cx: &mut Context<Self>) -> Entity<EditorState> {
        cx.new(|cx| {
            let mut state = EditorState::new(window, cx)
                .default_value(text.to_string())
                .language("sas");
            state.set_highlighter_factory(sas_highlighter_factory(), cx);
            state
        })
    }

    fn push_tab(
        &mut self,
        path: Option<PathBuf>,
        title: String,
        text: &str,
        dirty: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let editor = Self::new_editor(text, window, cx);
        let sub = cx.subscribe(
            &editor,
            |this: &mut IdeApp,
             entity: Entity<EditorState>,
             event: &InputEvent,
             cx: &mut Context<IdeApp>| {
                if matches!(event, InputEvent::Change) {
                    if let Some(tab) = this
                        .groups
                        .iter_mut()
                        .flat_map(|g| g.tabs.iter_mut())
                        .find(|t| {
                            t.editor()
                                .map(|e| e.entity_id() == entity.entity_id())
                                .unwrap_or(false)
                        })
                    {
                        if !tab.dirty {
                            tab.dirty = true;
                            cx.notify();
                        }
                    }
                }
            },
        );
        let cursor_sub = cx.observe(
            &editor,
            |this: &mut IdeApp, editor: Entity<EditorState>, cx: &mut Context<IdeApp>| {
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
            },
        );
        let gi = self.ensure_active_group();
        let group = &mut self.groups[gi];
        group.tabs.push(Tab {
            path,
            title,
            dirty,
            content: TabContent::Editor(editor.clone()),
            cursor_line: 1,
            cursor_col: 1,
            _sub: Some(sub),
            _cursor_sub: Some(cursor_sub),
        });
        group.active_tab = group.tabs.len() - 1;
        editor.update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    fn open_path(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((gi, ti)) = self.groups.iter().enumerate().find_map(|(gi, g)| {
            g.tabs
                .iter()
                .position(|t| t.path.as_deref() == Some(path.as_path()))
                .map(|ti| (gi, ti))
        }) {
            self.groups[gi].active_tab = ti;
            let gid = self.groups[gi].id;
            self.active_group_id = gid;
            self.focus_tab_editor(gid, ti, window, cx);
            cx.notify();
            return;
        }
        let text = match std::fs::read(&path) {
            Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            Err(e) => {
                self.push_error(format!("无法读取 {}: {e}", path.display()));
                cx.notify();
                return;
            }
        };
        let title = file_title(&path);
        self.push_tab(Some(path), title, &text, false, window, cx);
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
        self.push_tab(None, title, text, false, window, cx);
    }

    fn open_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dir = self.workspace_dir.clone();
        cx.spawn_in(window, async move |this, cx| {
            let Some(file) = rfd::AsyncFileDialog::new()
                .add_filter("SAS 程序", &["sas"])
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
            let raw = display_path_for_save(folder.path());
            let _ = this.update_in(cx, |this, window, cx| {
                this.open_project_path(&raw, window, cx);
            });
        })
        .detach();
    }

    fn save_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(group) = self.active_group() else {
            return;
        };
        let Some(tab) = group.tabs.get(group.active_tab) else {
            return;
        };
        let Some(editor) = tab.editor() else {
            return;
        };
        let text = editor.read(cx).value().to_string();
        let existing = tab.path.clone();
        let dir = self.workspace_dir.clone();
        let default_name = tab.title.clone();
        let gid = group.id;
        let idx = group.active_tab;

        let Some(existing) = existing else {
            cx.spawn_in(window, async move |this, cx| {
                let Some(file) = rfd::AsyncFileDialog::new()
                    .add_filter("SAS 程序", &["sas"])
                    .set_directory(&dir)
                    .set_file_name(default_name)
                    .save_file()
                    .await
                else {
                    return;
                };
                let mut path = file.path().to_path_buf();
                if path.extension().is_none() {
                    path.set_extension("sas");
                }
                let _ = this.update_in(cx, |this, _window, cx| {
                    this.finish_save(path, text, gid, idx, cx);
                });
            })
            .detach();
            return;
        };
        self.finish_save(existing, text, gid, idx, cx);
    }

    fn finish_save(
        &mut self,
        path: PathBuf,
        text: String,
        gid: u64,
        idx: usize,
        cx: &mut Context<Self>,
    ) {
        match std::fs::write(&path, text.as_bytes()) {
            Ok(()) => {
                if let Some(tab) = self
                    .groups
                    .iter_mut()
                    .find(|g| g.id == gid)
                    .and_then(|g| g.tabs.get_mut(idx))
                {
                    tab.dirty = false;
                    tab.path = Some(path.clone());
                    tab.title = file_title(&path);
                }
                self.refresh_files();
                self.status_detail = format!("已保存 {}", path.display());
                self.maybe_reload_config_after_save(&path);
            }
            Err(e) => {
                self.push_error(format!("保存失败: {e}"));
            }
        }
        cx.notify();
    }

    fn close_tab(
        &mut self,
        group_id: u64,
        idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(gi) = self.group_index(group_id) else {
            return;
        };
        if idx >= self.groups[gi].tabs.len() {
            return;
        }
        self.groups[gi].tabs.remove(idx);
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
        self.focus_active_editor(window, cx);
        cx.notify();
    }

    fn close_active_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(group) = self.active_group() else {
            return;
        };
        let (gid, idx) = (group.id, group.active_tab);
        self.close_tab(gid, idx, window, cx);
    }

    fn refresh_files(&mut self) {
        self.files = list_sas_files(&self.workspace_dir);
        self.explorer_selected.retain(|p| self.files.contains(p));
        self.explorer_anchor = None;
    }

    fn on_explorer_click(
        &mut self,
        index: usize,
        mods: Modifiers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(path) = self.files.get(index).cloned() else {
            return;
        };
        if mods.shift {
            let anchor = self
                .explorer_anchor
                .unwrap_or(index)
                .min(self.files.len().saturating_sub(1));
            let (lo, hi) = if anchor <= index {
                (anchor, index)
            } else {
                (index, anchor)
            };
            self.explorer_selected = self.files[lo..=hi].to_vec();
            self.explorer_anchor = Some(anchor);
            cx.notify();
            return;
        }
        if mods.control {
            if let Some(pos) = self.explorer_selected.iter().position(|p| p == &path) {
                self.explorer_selected.remove(pos);
            } else {
                self.explorer_selected.push(path);
            }
            self.explorer_anchor = Some(index);
            cx.notify();
            return;
        }
        self.explorer_selected = vec![path.clone()];
        self.explorer_anchor = Some(index);
        self.open_path(path, window, cx);
    }

    fn on_explorer_right_click(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(path) = self.files.get(index).cloned() else {
            return;
        };
        if !self.explorer_selected.contains(&path) {
            self.explorer_selected = vec![path];
            self.explorer_anchor = Some(index);
        }
        cx.notify();
    }

    fn run_explorer_selected(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let paths: Vec<PathBuf> = self
            .files
            .iter()
            .filter(|p| self.explorer_selected.contains(p))
            .cloned()
            .collect();
        if paths.is_empty() {
            return;
        }
        self.pending_runs = paths.into_iter().collect();
        if self.status != EngineStatus::Running {
            self.start_next_pending_run(cx);
        }
    }

    fn start_next_pending_run(&mut self, cx: &mut Context<Self>) {
        while let Some(path) = self.pending_runs.pop_front() {
            match std::fs::read_to_string(&path) {
                Ok(code) => {
                    self.push_log_lines(
                        LogKind::Separator,
                        &format!("──── 运行 {} ────", file_title(&path)),
                    );
                    self.submit_code(code, Some(path), cx);
                    return;
                }
                Err(e) => {
                    self.push_error(format!("无法读取 {}: {e}", path.display()));
                }
            }
        }
    }

    fn activate_view(&mut self, view: ActivityView, cx: &mut Context<Self>) {
        if self.sidebar_visible && self.active_view == view {
            self.sidebar_visible = false;
        } else {
            self.sidebar_visible = true;
            self.active_view = view;
        }
        cx.notify();
    }

    // ---------- Project Manager ----------
    fn push_log_lines(&mut self, kind: LogKind, text: &str) {
        for line in text.lines() {
            self.log_lines.push(LogLine {
                kind,
                text: line.to_string(),
            });
        }
        self.log_scroll.scroll_to_bottom();
    }

    fn push_error(&mut self, message: String) {
        let text = format!("[SASIDE] {message}");
        self.push_log_lines(LogKind::Error, &text);
        self.bottom_tab = BottomTab::Log;
        self.panel_visible = true;
    }

    fn focus_active_editor(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(group) = self.active_group() else {
            return;
        };
        let (gid, idx) = (group.id, group.active_tab);
        self.focus_tab_editor(gid, idx, window, cx);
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
            let absolute = resolve_path(&root);
            let exists = absolute.is_dir();
            let parent = parent_dir_name(&root);
            let branch = if exists {
                git_branch(&absolute)
            } else {
                None
            };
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
            let absolute = resolve_path(&root);
            let exists = absolute.is_dir();
            let branch = if d.kind == DetectedKind::Git && exists {
                git_branch(&absolute)
            } else {
                None
            };
            detected.push(ProjectEntry {
                duplicate: counts.get(&d.name.to_lowercase()).copied().unwrap_or(0) > 1,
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

    fn open_project_path(
        &mut self,
        raw_root: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.picker_open = false;
        self.save_project_open = false;
        self.goto_open = false;
        let root = normalize_path(raw_root);
        let path = resolve_path(&root);
        if !path.is_dir() {
            self.status_detail = format!("项目路径不存在：{root}");
            self.push_error(format!("项目路径不存在：{root}"));
            cx.notify();
            return;
        }
        let target_key = path_key(&root);
        if target_key == path_key(&self.workspace_dir.to_string_lossy()) {
            let name = self.current_project_name();
            self.status_detail = format!("当前项目：{name}");
            self.focus_active_editor(window, cx);
            cx.notify();
            return;
        }
        self.reset_editors();
        self.workspace_dir = path.clone();
        self.refresh_files();

        let display = display_path_for_save(&path);
        let display_key = path_key(&display);
        let now = now_unix();
        let mut changed = false;
        for p in &mut self.projects {
            let key = path_key(&p.root_path);
            if key == target_key || key == display_key {
                p.last_opened = now;
                changed = true;
            }
        }
        if changed {
            if let Err(e) = save_projects(&self.projects) {
                self.push_error(e);
            }
        }

        let name = self.current_project_name();
        self.status_detail = format!("已打开项目：{name}");
        if let Some(first) = self.files.first().cloned() {
            self.open_path(first, window, cx);
        } else {
            self.new_untitled(None, window, cx);
        }
        cx.notify();
    }

    fn open_project_new_window(&mut self, raw_root: &str, cx: &mut Context<Self>) {
        self.picker_open = false;
        let root = normalize_path(raw_root);
        let path = resolve_path(&root);
        if !path.is_dir() {
            self.status_detail = format!("项目路径不存在：{root}");
            self.push_error(format!("项目路径不存在：{root}"));
            cx.notify();
            return;
        }
        let result = std::env::current_exe().and_then(|exe| {
            std::process::Command::new(exe)
                .arg(&path)
                .current_dir(&path)
                .spawn()
        });
        match result {
            Ok(_) => {
                let name = Path::new(&root)
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| root.clone());
                self.status_detail = format!("已在新窗口打开项目：{name}");
            }
            Err(e) => {
                self.status_detail = format!("无法打开新窗口：{e}");
                self.push_error(format!("无法在新窗口打开项目：{e}"));
            }
        }
        cx.notify();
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
        self.goto_open = false;

        let scan = eg_config::scan();
        self.iom_eg_profiles = scan.iom_servers;
        let host_empty = self.iom_host_input.read(cx).value().trim().is_empty();
        let prefilled = if self.iom_eg_profiles.len() == 1 && host_empty {
            let profile = self.iom_eg_profiles[0].clone();
            self.fill_iom_profile(&profile, window, cx);
            self.iom_eg_notice = Some(format!(
                "已从 SAS EG 配置填入：{}（{}:{}）。密码未自动读取，请手动输入。",
                profile.name, profile.host, profile.port
            ));
            true
        } else {
            match self.iom_eg_profiles.len() {
                0 => {}
                1 => {
                    self.iom_eg_notice = Some(
                        "发现 1 个 SAS EG 工作区服务器配置，点击下方条目填入。".to_string(),
                    );
                }
                n => {
                    self.iom_eg_notice = Some(format!(
                        "发现 {n} 个 SAS EG 工作区服务器配置，点击下方条目填入。"
                    ));
                }
            }
            false
        };
        if prefilled {
            self.iom_password_input
                .update(cx, |input, cx| input.focus(window, cx));
        } else {
            self.iom_host_input
                .update(cx, |input, cx| input.focus(window, cx));
        }
        cx.notify();
    }

    fn close_iom_connect_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.iom_open {
            return;
        }
        self.iom_open = false;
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
        let scan = eg_config::scan();
        let empty_notice = scan.empty_notice();
        self.iom_eg_profiles = scan.iom_servers;
        self.iom_error = None;
        self.iom_error_from_engine = false;
        if self.iom_eg_profiles.is_empty() {
            self.iom_eg_notice = Some(empty_notice);
        } else if self.iom_eg_profiles.len() == 1 {
            let profile = self.iom_eg_profiles[0].clone();
            self.fill_iom_profile(&profile, window, cx);
            self.iom_eg_notice = Some(format!(
                "已从 SAS EG 配置填入：{}（{}:{}）。密码未自动读取，请手动输入。",
                profile.name, profile.host, profile.port
            ));
            self.iom_password_input
                .update(cx, |input, cx| input.focus(window, cx));
        } else {
            self.iom_eg_notice = Some(format!(
                "发现 {} 个 SAS EG 工作区服务器配置，点击下方条目填入。",
                self.iom_eg_profiles.len()
            ));
        }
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
        let save_result = crate::iom_config::IomConfig::new(&host, port as u16, &user, &password)
            .and_then(|cfg| crate::iom_config::save(&cfg));
        if let Err(e) = save_result {
            self.push_log_lines(
                LogKind::Error,
                &format!("[SASIDE] 保存 IOM 连接配置失败: {e}"),
            );
        }
        self.iom_error = None;
        self.iom_error_from_engine = false;
        self.iom_eg_notice = None;
        self.iom_connecting = true;
        self.status = EngineStatus::Connecting;
        self.status_detail = format!("正在连接 SAS IOM 工作区 {host}:{port}...");
        self.engine
            .connect(ConnectionConfig::iom(host, port, user, password));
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
        self.goto_open = false;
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
        let root_display = display_path_for_save(&self.workspace_dir);
        let key = path_key(&root_display);
        let now = now_unix();
        if let Some(existing) = self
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
            self.projects.push(Project {
                name: name.clone(),
                root_path: root_display,
                tags,
                enabled: true,
                last_opened: now,
                profile: None,
            });
        }
        match save_projects(&self.projects) {
            Ok(()) => {
                self.projects_error = None;
                self.status_detail = format!("已保存项目：{name}");
            }
            Err(e) => {
                self.projects_error = Some(e.clone());
                self.push_error(e);
            }
        }
        self.save_project_open = false;
        self.focus_active_editor(window, cx);
        cx.notify();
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
        self.goto_open = false;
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
        match load_settings() {
            Ok(settings) => self.project_settings = settings,
            Err(e) => {
                self.status_detail = e.clone();
                self.push_error(e);
            }
        }
        self.detected_projects = scan_projects(&self.project_settings);
        let fav_count = self.projects.iter().filter(|p| p.enabled).count();
        let det_count = self.detected_projects.len();
        self.status_detail = format!("项目已刷新：{fav_count} 个收藏，{det_count} 个自动检测");
        cx.notify();
    }

    fn maybe_reload_config_after_save(&mut self, path: &Path) {
        let key = path_key(&path.to_string_lossy());
        if key == path_key(&projects_file().to_string_lossy()) {
            match load_projects() {
                Ok(list) => {
                    self.projects = list;
                    self.projects_error = None;
                    self.status_detail = "projects.json 已保存并重新加载".to_string();
                }
                Err(e) => {
                    self.projects_error = Some(e.clone());
                    self.status_detail = "projects.json 格式错误，未应用更改".to_string();
                    self.push_error(e);
                }
            }
        } else if key == path_key(&settings_file().to_string_lossy()) {
            match load_settings() {
                Ok(settings) => {
                    self.project_settings = settings;
                    self.detected_projects = scan_projects(&self.project_settings);
                    self.status_detail = format!(
                        "settings.json 已保存并重新加载：{} 个自动检测项目",
                        self.detected_projects.len()
                    );
                }
                Err(e) => {
                    self.status_detail = "settings.json 格式错误，未应用更改".to_string();
                    self.push_error(e);
                }
            }
        }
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

    fn dismiss_overlays(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.iom_open {
            self.close_iom_connect_modal(window, cx);
        } else if self.save_project_open {
            self.close_save_project_modal(window, cx);
        } else if self.picker_open {
            self.close_project_picker(window, cx);
        } else {
            self.close_goto(window, cx);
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
            ResizeDrag::Sidebar => self.sidebar_width = SIDEBAR_DEFAULT_WIDTH,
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
            ResizeDrag::Sidebar => {
                let max = (width - ACTIVITY_BAR_WIDTH - EDITOR_MIN_WIDTH)
                    .clamp(SIDEBAR_MIN_WIDTH, SIDEBAR_MAX_WIDTH);
                let new = (x - left - ACTIVITY_BAR_WIDTH).clamp(SIDEBAR_MIN_WIDTH, max);
                if (new - self.sidebar_width).abs() > 0.5 {
                    self.sidebar_width = new;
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

    fn open_editor_search(
        &mut self,
        replace_mode: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = self.active_tab().and_then(|tab| tab.editor().cloned()) else {
            return;
        };
        self.goto_open = false;
        editor.update(cx, |state, cx| {
            state.focus(window, cx);
            state.open_search(replace_mode, cx);
        });
        cx.notify();
    }

    fn open_goto(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.active_tab().and_then(|t| t.editor()).is_none() {
            return;
        }
        self.goto_open = true;
        self.goto_input.update(cx, |input, cx| {
            input.set_value("", window, cx);
            input.focus(window, cx);
        });
        cx.notify();
    }

    fn apply_goto(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw = self.goto_input.read(cx).value().to_string();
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
        self.goto_open = false;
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
        if !self.goto_open {
            return;
        }
        self.goto_open = false;
        if let Some(editor) = self.active_tab().and_then(|tab| tab.editor().cloned()) {
            editor.update(cx, |state, cx| state.focus(window, cx));
        }
        cx.notify();
    }

    fn on_escape(&mut self, _: &Escape, window: &mut Window, cx: &mut Context<Self>) {
        self.dismiss_overlays(window, cx);
    }

    fn show_shortcuts(&mut self, cx: &mut Context<Self>) {
        self.bottom_tab = BottomTab::Log;
        self.panel_visible = true;
        self.log_lines.push(LogLine {
            kind: LogKind::Note,
            text: "[SASIDE] 快捷键：F8 运行全部 · F3 运行选中 · Ctrl+N 新建 · Ctrl+O 打开 · Ctrl+S 保存 · Ctrl+F 查找 · Ctrl+H 替换 · Ctrl+G 跳转到行 · Ctrl+Z 撤销 · Ctrl+Y 重做 · Ctrl+A 全选".to_string(),
        });
        cx.notify();
    }

    fn show_about(&mut self, cx: &mut Context<Self>) {
        self.bottom_tab = BottomTab::Log;
        self.panel_visible = true;
        self.log_lines.push(LogLine {
            kind: LogKind::Note,
            text: format!(
                "[SASIDE] SAS IDE · Rust + GPUI 界面，调用本机 SAS 9.4 COM 工作区 · 工作目录 {}",
                self.workspace_dir.display()
            ),
        });
        cx.notify();
    }

    fn submit_code(&mut self, code: String, running_file: Option<PathBuf>, cx: &mut Context<Self>) {
        if code.trim().is_empty() {
            return;
        }
        self.running_file = running_file;
        self.status = EngineStatus::Running;
        self.status_detail = "正在执行 SAS 程序...".to_string();
        if self.bottom_tab != BottomTab::Datasets {
            self.bottom_tab = BottomTab::Log;
        }
        self.panel_visible = true;
        self.summary = LogSummary::default();
        self.last_elapsed_ms = None;
        let line_count = code.lines().count();
        self.push_log_lines(
            LogKind::Separator,
            &format!("──── 提交 {line_count} 行 SAS 代码 ────"),
        );
        self.engine.submit(code);
        cx.notify();
    }

    fn run_all(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.active_tab().and_then(|tab| tab.editor()) else {
            return;
        };
        let code = editor.read(cx).value().to_string();
        let path = self.active_tab().and_then(|tab| tab.path.clone());
        self.submit_code(code, path, cx);
    }

    fn run_selection(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.active_tab().and_then(|tab| tab.editor()) else {
            return;
        };
        let selected = editor.read(cx).selected_text().to_string();
        let code = if selected.trim().is_empty() {
            editor.read(cx).value().to_string()
        } else {
            selected
        };
        let path = self.active_tab().and_then(|tab| tab.path.clone());
        self.submit_code(code, path, cx);
    }

    fn cancel_run(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.status == EngineStatus::Running {
            self.pending_runs.clear();
            self.engine.cancel();
            self.status_detail = "正在请求中断 SAS 任务...".to_string();
            cx.notify();
        }
    }

    fn clear_output(&mut self, cx: &mut Context<Self>) {
        self.log_lines.clear();
        self.listing_lines.clear();
        self.summary = LogSummary::default();
        self.last_elapsed_ms = None;
        cx.notify();
    }

    fn refresh_open_dataset_tabs(&mut self) {
        let mut requests: Vec<(String, String)> = Vec::new();
        for tab in self.groups.iter_mut().flat_map(|g| g.tabs.iter_mut()) {
            let TabContent::Dataset { info, status, .. } = &mut tab.content else {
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
                requests.push((info.lib.clone(), info.name.clone()));
            }
        }
        for (lib, name) in requests {
            self.engine.load_dataset(&lib, &name, MAX_DATASET_ROWS);
        }
    }

    fn open_dataset(&mut self, info: DatasetInfo, window: &mut Window, cx: &mut Context<Self>) {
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
            let mut table_to_focus = None;
            if let TabContent::Dataset {
                info: tab_info,
                status,
                table,
            } = &mut self.groups[gi].tabs[ti].content
            {
                *tab_info = info.clone();
                if matches!(status, DatasetStatus::Error(_)) {
                    *status = DatasetStatus::Loading;
                }
                table_to_focus = Some(table.clone());
            }
            self.engine.load_dataset(&info.lib, &info.name, MAX_DATASET_ROWS);
            if let Some(table) = table_to_focus {
                table.update(cx, |state, cx| {
                state.focus_handle(cx).focus(window, cx);
            });
            }
            cx.notify();
            return;
        }

        let table = cx.new(|cx| {
            TableState::new(DatasetTable::default(), window, cx).cell_selectable(true)
        });
        let lib = info.lib.clone();
        let name = info.name.clone();
        let gi = self.ensure_active_group();
        let group = &mut self.groups[gi];
        group.tabs.push(Tab {
            path: None,
            title: format!("{}.{}", info.lib, info.name),
            dirty: false,
            content: TabContent::Dataset {
                info,
                status: DatasetStatus::Loading,
                table: table.clone(),
            },
            cursor_line: 1,
            cursor_col: 1,
            _sub: None,
            _cursor_sub: None,
        });
        group.active_tab = group.tabs.len() - 1;
        self.engine.load_dataset(&lib, &name, MAX_DATASET_ROWS);
        table.update(cx, |state, cx| {
                state.focus_handle(cx).focus(window, cx);
            });
        cx.notify();
    }

    // ---------- 标题栏 ----------
    fn render_title_bar(&self, entity: &Entity<IdeApp>) -> TitleBar {
        let ws_name = self
            .workspace_dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.workspace_dir.display().to_string());
        let has_tabs = !self.groups.is_empty();
        let has_editor = self.active_tab().and_then(|t| t.editor()).is_some();
        let running = self.status == EngineStatus::Running;
        let sidebar_on_explorer =
            self.sidebar_visible && self.active_view == ActivityView::Explorer;
        let sidebar_on_projects =
            self.sidebar_visible && self.active_view == ActivityView::Projects;
        let panel_on_log = self.panel_visible && self.bottom_tab == BottomTab::Log;
        let panel_on_listing = self.panel_visible && self.bottom_tab == BottomTab::Listing;
        let panel_on_datasets = self.panel_visible && self.bottom_tab == BottomTab::Datasets;
        let panel_visible = self.panel_visible;
        let panel_on_bottom = self.panel_visible && self.panel_dock == DockTarget::Bottom;
        let panel_on_left = self.panel_visible && self.panel_dock == DockTarget::Left;
        let panel_on_right = self.panel_visible && self.panel_dock == DockTarget::Right;

        let e = entity.clone();
        let file_menu = move |menu: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>| {
            menu.item(menu_item(&e, "新建 SAS 程序", |this, w, cx| {
                this.new_untitled(None, w, cx)
            }))
            .item(menu_item(&e, "打开文件…", |this, w, cx| {
                this.open_dialog(w, cx)
            }))
            .item(menu_item(&e, "打开文件夹…", |this, w, cx| {
                this.open_folder_dialog(w, cx)
            }))
            .item(menu_item(&e, "保存", |this, w, cx| {
                this.save_active(w, cx)
            }))
            .separator()
            .item(menu_item(&e, "保存当前文件夹为项目…", |this, w, cx| {
                this.open_save_project_modal(w, cx)
            }))
            .item(menu_item(&e, "打开项目…", |this, w, cx| {
                this.open_project_picker(false, w, cx)
            }))
            .item(menu_item(&e, "在新窗口中打开项目…", |this, w, cx| {
                this.open_project_picker(true, w, cx)
            }))
            .separator()
            .item(menu_item(&e, "编辑 projects.json", |this, w, cx| {
                this.open_projects_json(w, cx)
            }))
            .item(menu_item(&e, "编辑项目设置 (settings.json)", |this, w, cx| {
                this.open_project_settings(w, cx)
            }))
            .item(menu_item(&e, "SAS IOM 连接配置…", |this, w, cx| {
                this.open_iom_connect_modal(w, cx)
            }))
            .separator()
            .item(
                menu_item(&e, "关闭当前标签页", |this, w, cx| {
                    this.close_active_tab(w, cx);
                })
                .disabled(!has_tabs),
            )
        };

        let e = entity.clone();
        let edit_menu = move |menu: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>| {            menu.item(
                menu_item(&e, "撤销", |this, w, cx| {
                    this.editor_command(Box::new(input::Undo), w, cx)
                })
                .action(Box::new(input::Undo))
                .disabled(!has_editor),
            )
            .item(
                menu_item(&e, "重做", |this, w, cx| {
                    this.editor_command(Box::new(input::Redo), w, cx)
                })
                .action(Box::new(input::Redo))
                .disabled(!has_editor),
            )
            .separator()
            .item(
                menu_item(&e, "剪切", |this, w, cx| {
                    this.editor_command(Box::new(input::Cut), w, cx)
                })
                .action(Box::new(input::Cut))
                .disabled(!has_editor),
            )
            .item(
                menu_item(&e, "复制", |this, w, cx| {
                    this.editor_command(Box::new(input::Copy), w, cx)
                })
                .action(Box::new(input::Copy))
                .disabled(!has_editor),
            )
            .item(
                menu_item(&e, "粘贴", |this, w, cx| {
                    this.editor_command(Box::new(input::Paste), w, cx)
                })
                .action(Box::new(input::Paste))
                .disabled(!has_editor),
            )
            .separator()
            .item(
                menu_item(&e, "全选", |this, w, cx| {
                    this.editor_command(Box::new(input::SelectAll), w, cx)
                })
                .action(Box::new(input::SelectAll))
                .disabled(!has_editor),
            )
            .separator()
            .item(
                menu_item(&e, "查找", |this, w, cx| {
                    this.open_editor_search(false, w, cx)
                })
                .action(Box::new(EditorFind))
                .disabled(!has_editor),
            )
            .item(
                menu_item(&e, "替换", |this, w, cx| {
                    this.open_editor_search(true, w, cx)
                })
                .action(Box::new(EditorReplace))
                .disabled(!has_editor),
            )
            .item(
                menu_item(&e, "跳转到行…", |this, w, cx| this.open_goto(w, cx))
                    .action(Box::new(GoToLine))
                    .disabled(!has_editor),
            )
        };

        let e = entity.clone();
        let run_menu = move |menu: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>| {
            menu.item(
                menu_item(&e, "运行全部 SAS 程序", |this, w, cx| {
                    this.run_all(w, cx)
                })
                .disabled(!has_editor),
            )
            .item(
                menu_item(&e, "运行选中内容", |this, w, cx| {
                    this.run_selection(w, cx)
                })
                .disabled(!has_editor),
            )
            .separator()
            .item(menu_item(&e, "SAS IOM 连接配置…", |this, w, cx| {
                this.open_iom_connect_modal(w, cx)
            }))
            .separator()
            .item(
                menu_item(&e, "停止运行", |this, w, cx| this.cancel_run(w, cx))
                    .disabled(!running),
            )
        };

        let e = entity.clone();
        let view_menu = move |menu: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>| {
            menu.item(
                menu_item(&e, "项目", |this, _, cx| {
                    this.sidebar_visible = true;
                    this.active_view = ActivityView::Projects;
                    cx.notify();
                })
                .checked(sidebar_on_projects),
            )
            .item(
                menu_item(&e, "资源管理器", |this, _, cx| {
                    this.sidebar_visible = true;
                    this.active_view = ActivityView::Explorer;
                    cx.notify();
                })
                .checked(sidebar_on_explorer),
            )
            .separator()
            .item(
                menu_item(&e, "SAS 日志", |this, _, cx| {
                    this.bottom_tab = BottomTab::Log;
                    this.panel_visible = true;
                    cx.notify();
                })
                .checked(panel_on_log),
            )
            .item(
                menu_item(&e, "结果 (Listing)", |this, _, cx| {
                    this.bottom_tab = BottomTab::Listing;
                    this.panel_visible = true;
                    cx.notify();
                })
                .checked(panel_on_listing),
            )
            .item(
                menu_item(&e, "数据集", |this, _, cx| {
                    this.bottom_tab = BottomTab::Datasets;
                    this.panel_visible = true;
                    cx.notify();
                })
                .checked(panel_on_datasets),
            )
            .item(
                menu_item(&e, "底部面板", |this, _, cx| this.toggle_panel(cx))
                    .checked(panel_visible),
            )
            .separator()
            .item(
                menu_item(&e, "面板停靠到底部", |this, _, cx| {
                    this.dock_panel(DockTarget::Bottom, cx)
                })
                .checked(panel_on_bottom),
            )
            .item(
                menu_item(&e, "面板停靠到左侧", |this, _, cx| {
                    this.dock_panel(DockTarget::Left, cx)
                })
                .checked(panel_on_left),
            )
            .item(
                menu_item(&e, "面板停靠到右侧", |this, _, cx| {
                    this.dock_panel(DockTarget::Right, cx)
                })
                .checked(panel_on_right),
            )
        };

        let e = entity.clone();
        let help_menu = move |menu: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>| {
            menu.item(menu_item(&e, "快捷键说明", |this, _, cx| {
                this.show_shortcuts(cx)
            }))
            .item(menu_item(&e, "关于 SAS IDE", |this, _, cx| {
                this.show_about(cx)
            }))
        };

        let menu_btn = |id: &'static str,
                        label: &'static str,
                        builder: Box<
            dyn Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static,
        >| {
            Button::new(id)
                .ghost()
                .label(label)
                .h(px(24.))
                .px_2()
                .rounded(px(5.))
                .text_size(px(13.))
                .text_color(hsla(FG))
                .dropdown_caret(false)
                .dropdown_menu(move |menu, window, cx| builder(menu, window, cx))
        };

        let left = h_flex()
            .h_full()
            .items_center()
            .gap_0p5()
            .child(
                h_flex()
                    .items_center()
                    .gap_1p5()
                    .pl(px(4.))
                    .pr(px(6.))
                    .child(
                        div()
                            .size(px(18.))
                            .rounded(px(4.))
                            .bg(hsla(ACCENT))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(hsla(FG_BRIGHT))
                                    .child("S"),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(hsla(FG_BRIGHT))
                            .child("SAS IDE"),
                    ),
            )
            .child(menu_btn("menu-file", "文件", Box::new(file_menu)))
            .child(menu_btn("menu-edit", "编辑", Box::new(edit_menu)))
            .child(menu_btn("menu-run", "运行", Box::new(run_menu)))
            .child(menu_btn("menu-view", "视图", Box::new(view_menu)))
            .child(menu_btn("menu-help", "帮助", Box::new(help_menu)));

        let command_center = div()
            .id("command-center")
            .absolute()
            .top(px(5.))
            .left(relative(0.5))
            .ml(px(-210.))
            .w(px(420.))
            .h(px(24.))
            .px(px(10.))
            .flex()
            .items_center()
            .justify_center()
            .gap_1p5()
            .rounded(px(6.))
            .bg(hsla(EDITOR_BG))
            .border_1()
            .border_color(hsla(0x2f2f2f))
            .cursor_pointer()
            .hover(|s| s.bg(hsla(0x252526)).border_color(hsla(0x3c3c3c)))
            .child(svg_icon(ICON_SEARCH, 13., hsla(MUTED)))
            .child(
                div()
                    .text_size(px(12.5))
                    .text_color(hsla(0xd0d0d0))
                    .child(ws_name),
            );

        TitleBar::new()
            .bg(hsla(CHROME_BG))
            .border_color(hsla(BORDER))
            .child(left)
            .child(command_center)
    }

    // ---------- 活动栏 ----------
    fn render_activity_bar(&self, entity: &Entity<IdeApp>) -> impl IntoElement {
        let mut top_items: Vec<AnyElement> = Vec::new();
        for view in [
            ActivityView::Explorer,
            ActivityView::Projects,
            ActivityView::Search,
            ActivityView::SourceControl,
            ActivityView::Run,
            ActivityView::Extensions,
        ] {
            let active = self.sidebar_visible && self.active_view == view;
            let app = entity.clone();
            top_items.push(
                div()
                    .id(("activity", view as usize))
                    .w_full()
                    .h(px(48.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(|s| s.bg(hsla(HOVER_BG)))
                    .on_click(move |_, _, cx| {
                        app.update(cx, |this, cx| this.activate_view(view, cx));
                    })
                    .child(
                        div()
                            .size(px(40.))
                            .rounded(px(8.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(active, |s| s.bg(hsla(HOVER_BG)))
                            .child(svg_icon(
                                view.icon(),
                                24.,
                                hsla(if active { ICON_ACTIVE } else { ICON_IDLE }),
                            )),
                    )
                    .into_any_element(),
            );
        }

        let account = {
            let app = entity.clone();
            icon_action(
                "activity-account",
                svg_icon(ICON_ACCOUNT, 24., hsla(ICON_IDLE)),
                40.,
                24.,
                hsla(ICON_IDLE),
                hsla(HOVER_BG),
                move |_, _, cx| app.update(cx, |this, cx| this.show_about(cx)),
            )
        };
        let settings = {
            let app = entity.clone();
            icon_action(
                "activity-settings",
                svg_icon(ICON_SETTINGS, 24., hsla(ICON_IDLE)),
                40.,
                24.,
                hsla(ICON_IDLE),
                hsla(HOVER_BG),
                move |_, _, cx| app.update(cx, |this, cx| this.show_shortcuts(cx)),
            )
        };

        v_flex()
            .w(px(ACTIVITY_BAR_WIDTH))
            .h_full()
            .flex_none()
            .items_center()
            .py_1()
            .gap_0p5()
            .bg(hsla(CHROME_BG))
            .border_r_1()
            .border_color(hsla(BORDER))
            .children(top_items)
            .child(div().flex_1())
            .child(account)
            .child(settings)
    }

    fn render_library_tree(&self, entity: &Entity<IdeApp>, cx: &Context<IdeApp>) -> AnyElement {
        if self.libraries.is_empty() {
            let msg = if self.status == EngineStatus::Connecting {
                "正在连接 SAS 工作区，随后将列出逻辑库..."
            } else {
                "尚无 SAS 逻辑库。运行程序或连接工作区后将显示在这里。"
            };
            return v_flex()
                .px(px(14.))
                .py_2()
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(hsla(MUTED))
                        .child(msg),
                )
                .into_any_element();
        }
        let rows = std::rc::Rc::new(self.library_rows());
        let count = rows.len();
        let tree_app = entity.clone();
        uniform_list(
            "library-tree",
            count,
            cx.processor(move |_this, range: std::ops::Range<usize>, _window, cx| {
                let mut items: Vec<AnyElement> = Vec::with_capacity(range.len());
                for ix in range {
                    let Some(row) = rows.get(ix) else { continue };
                    match row {
                        LibraryRow::Library { name, expanded } => {
                            let app = tree_app.clone();
                            let lib_name = name.clone();
                            items.push(
                                h_flex()
                                    .id(("library-row", ix))
                                    .h(px(24.))
                                    .pl(px(6.))
                                    .pr(px(8.))
                                    .gap_1()
                                    .items_center()
                                    .cursor_pointer()
                                    .hover(|s| s.bg(hsla(HOVER_BG)))
                                    .on_click(move |_, _, cx| {
                                        let lib_name = lib_name.clone();
                                        app.update(cx, |this, cx| {
                                            this.toggle_library(&lib_name, cx)
                                        });
                                    })
                                    .child(svg_icon(
                                        if *expanded {
                                            ICON_CHEVRON_DOWN
                                        } else {
                                            ICON_CHEVRON_RIGHT
                                        },
                                        16.,
                                        hsla(MUTED),
                                    ))
                                    .child(library_icon(name, 16.))
                                    .child(
                                        div()
                                            .text_size(px(13.))
                                            .text_color(hsla(FG))
                                            .child(name.clone()),
                                    )
                                    .into_any_element(),
                            );
                        }
                        LibraryRow::Dataset { info } => {
                            let app = tree_app.clone();
                            let ds = info.clone();
                            let ds_click = info.clone();
                            items.push(
                                h_flex()
                                    .id(("library-dataset-row", ix))
                                    .h(px(22.))
                                    .pl(px(34.))
                                    .pr(px(8.))
                                    .gap_1p5()
                                    .items_center()
                                    .cursor_pointer()
                                    .hover(|s| s.bg(hsla(HOVER_BG)))
                                    .on_click(move |_, window, cx| {
                                        let ds = ds_click.clone();
                                        app.update(cx, |this, cx| {
                                            this.open_dataset(ds, window, cx)
                                        });
                                    })
                                    .child(dataset_icon(14.))
                                    .child(
                                        div()
                                            .min_w_0()
                                            .flex_1()
                                            .truncate()
                                            .font_family(cx.theme().mono_font_family.clone())
                                            .text_size(px(12.5))
                                            .text_color(hsla(FG))
                                            .child(ds.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .flex_none()
                                            .text_size(px(11.))
                                            .text_color(hsla(MUTED_DIM))
                                            .child(format!("{}×{}", ds.nobs, ds.nvar)),
                                    )
                                    .into_any_element(),
                            );
                        }
                        LibraryRow::Hint { text } => {
                            items.push(
                                h_flex()
                                    .h(px(22.))
                                    .pl(px(34.))
                                    .pr(px(8.))
                                    .items_center()
                                    .child(
                                        div()
                                            .text_size(px(11.5))
                                            .text_color(hsla(MUTED_DIM))
                                            .child(text.clone()),
                                    )
                                    .into_any_element(),
                            );
                        }
                    }
                }
                items
            }),
        )
        .h_full()
        .into_any_element()
    }

    // ---------- 侧边栏 ----------
    fn render_sidebar(&self, entity: &Entity<IdeApp>, cx: &Context<IdeApp>) -> AnyElement {
        let header_right: AnyElement = if self.active_view == ActivityView::Projects {
            let save_app = entity.clone();
            let refresh_app = entity.clone();
            h_flex()
                .gap_0p5()
                .items_center()
                .child(icon_action(
                    "project-header-save",
                    svg_icon(ICON_ADD, 16., hsla(FG)),
                    22.,
                    15.,
                    hsla(FG),
                    hsla(HOVER_BG),
                    move |_, window, cx| {
                        save_app.update(cx, |this, cx| this.open_save_project_modal(window, cx));
                    },
                ))
                .child(icon_action(
                    "project-header-refresh",
                    svg_icon(ICON_REFRESH, 16., hsla(MUTED)),
                    22.,
                    15.,
                    hsla(MUTED),
                    hsla(HOVER_BG),
                    move |_, _, cx| {
                        refresh_app.update(cx, |this, cx| this.refresh_projects(cx));
                    },
                ))
                .into_any_element()
        } else {
            div()
                .id("sidebar-more")
                .size(px(22.))
                .rounded(px(5.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|s| s.bg(hsla(HOVER_BG)))
                .child(svg_icon(ICON_ELLIPSIS, 16., hsla(MUTED)))
                .into_any_element()
        };

        let header = h_flex()
            .h(px(35.))
            .flex_none()
            .pl(px(16.))
            .pr(px(8.))
            .items_center()
            .justify_between()
            .child(
                div()
                    .text_size(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(hsla(FG))
                    .child(self.active_view.title()),
            )
            .child(header_right);

        let content: AnyElement = if self.active_view == ActivityView::Projects {
            self.render_projects_sidebar(entity, cx)
        } else if self.active_view == ActivityView::Explorer {
            let ws_name = self
                .workspace_dir
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| self.workspace_dir.display().to_string());
            let active_path = self.active_tab().and_then(|t| t.path.clone());

            let file_rows: Vec<AnyElement> = self
                .files
                .iter()
                .enumerate()
                .map(|(i, path)| {
                    let is_active = active_path.as_deref() == Some(path.as_path());
                    let is_running = self.running_file.as_deref() == Some(path.as_path());
                    let is_selected = self.explorer_selected.contains(path);
                    let highlighted = is_active || is_selected;
                    let name = file_title(path);
                    let click_app = entity.clone();
                    let ctx_app = entity.clone();
                    h_flex()
                        .id(("file-row", i))
                        .h(px(22.))
                        .pl(px(22.))
                        .pr(px(6.))
                        .gap_1p5()
                        .items_center()
                        .rounded(px(5.))
                        .cursor_pointer()
                        .when(highlighted, |s| s.bg(hsla(SELECTED_BG)))
                        .when(!highlighted, |s| s.hover(|s| s.bg(hsla(HOVER_BG))))
                        .on_click(move |event, window, cx| {
                            let mods = event.modifiers();
                            click_app.update(cx, |this, cx| {
                                this.on_explorer_click(i, mods, window, cx)
                            });
                        })
                        .child(file_icon(15.))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(13.))
                                .text_color(hsla(if highlighted { FG_BRIGHT } else { FG }))
                                .child(name),
                        )
                        .when(is_running, |s| {
                            s.child(loading_icon(("file-spinner", i), 14., hsla(0x3794ff)))
                        })
                        .context_menu(move |menu, _window, cx| {
                            let count = ctx_app.update(cx, |this, cx| {
                                this.on_explorer_right_click(i, cx);
                                this.explorer_selected.len()
                            });
                            let label = if count > 1 {
                                format!("运行选中项 ({count})")
                            } else {
                                "运行".to_string()
                            };
                            let run_app = ctx_app.clone();
                            menu.item(menu_item(&run_app, &label, |this, w, cx| {
                                this.run_explorer_selected(w, cx)
                            }))
                        })
                        .into_any_element()
                })
                .collect();

            let mut tree = v_flex()
                .w_full()
                .pt_0p5()
                .child(
                    h_flex()
                        .h(px(22.))
                        .px_2()
                        .gap_1()
                        .items_center()
                        .child(svg_icon(ICON_CHEVRON_DOWN, 16., hsla(FG)))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(hsla(FG))
                                .child(ws_name),
                        ),
                );
            if file_rows.is_empty() {
                tree = tree.child(
                    v_flex()
                        .px_3()
                        .py_2()
                        .gap_1()
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(hsla(MUTED))
                                .child("目录中没有 .sas 文件"),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(hsla(MUTED_DIM))
                                .child("点击“文件 › 新建 SAS 程序”创建"),
                        ),
                );
            } else {
                tree = tree.child(
                    v_flex()
                        .px_2()
                        .gap(px(1.))
                        .children(file_rows),
                );
            }
            let libraries_section = v_flex()
                .flex_none()
                .h(px(226.))
                .border_t_1()
                .border_color(hsla(BORDER))
                .child(
                    h_flex()
                        .h(px(28.))
                        .px_2()
                        .flex_none()
                        .items_center()
                        .child(
                            div()
                                .text_size(px(11.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(hsla(FG))
                                .child("库 (Libraries)"),
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .overflow_hidden()
                        .child(self.render_library_tree(entity, cx)),
                );
            v_flex()
                .size_full()
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scrollbar()
                        .child(tree),
                )
                .child(libraries_section)
                .into_any_element()
        } else {
            v_flex()
                .size_full()
                .px(px(14.))
                .py_3()
                .gap_2()
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(hsla(FG))
                        .child(self.active_view.title()),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(hsla(MUTED))
                        .child("此视图暂未实现，当前版本聚焦于 SAS 程序编辑与运行。"),
                )
                .into_any_element()
        };

        let sidebar = v_flex()
            .relative()
            .w(px(self.sidebar_width))
            .h_full()
            .flex_none()
            .bg(hsla(CHROME_BG))
            .border_r_1()
            .border_color(hsla(BORDER))
            .child(header)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(content),
            );
        sidebar.child(
            resize_sash(
                "sash-sidebar",
                "sash-sidebar",
                SashAxis::Vertical,
                false,
                self.active_resize == Some(ResizeDrag::Sidebar),
                ResizeDrag::Sidebar,
                entity,
            )
            .absolute()
            .top_0()
            .right(px(0.)),
        )
        .into_any_element()
    }

    // ---------- 标签栏 ----------
    fn render_tab_bar(
        &self,
        group: &EditorGroup,
        is_active_group: bool,
        entity: &Entity<IdeApp>,
        cx: &mut Context<IdeApp>,
    ) -> AnyElement {
        let gid = group.id;
        let len = group.tabs.len();
        let mut tab_items: Vec<AnyElement> = Vec::new();
        for (i, tab) in group.tabs.iter().enumerate() {
            let selected = i == group.active_tab;
            let active = selected && is_active_group;
            let app = entity.clone();
            let closer = entity.clone();
            let title = tab.title.clone();
            let is_dataset = tab.is_dataset();
            let show_left = matches!(
                self.tab_drop_target,
                Some(TabDropTarget::TabBar { group_id, index }) if group_id == gid && index == i
            );
            let show_right = i + 1 == len
                && matches!(
                    self.tab_drop_target,
                    Some(TabDropTarget::TabBar { group_id, index }) if group_id == gid && index == len
                );
            tab_items.push(
                h_flex()
                    .id(format!("tab-{gid}-{i}"))
                    .relative()
                    .h(px(35.))
                    .px(px(11.))
                    .gap_2()
                    .items_center()
                    .cursor_pointer()
                    .rounded_t(px(8.))
                    .when(active, |s| s.bg(hsla(EDITOR_BG)))
                    .when(selected && !is_active_group, |s| s.bg(hsla(0x2a2d2e)))
                    .when(!selected, |s| s.hover(|s| s.bg(hsla(0x222222))))
                    .on_click(move |_, window, cx| {
                        app.update(cx, |this, cx| this.activate_tab(gid, i, window, cx));
                    })
                    .on_drag(
                        TabDrag {
                            group_id: gid,
                            tab_index: i,
                            title,
                            is_dataset,
                        },
                        |drag, _, _, cx| cx.new(|_| drag.clone()),
                    )
                    .on_drag_move(cx.listener(
                        move |this: &mut IdeApp,
                              event: &DragMoveEvent<TabDrag>,
                              _window: &mut Window,
                              cx: &mut Context<IdeApp>| {
                            let source = {
                                let drag = event.drag(&**cx);
                                (drag.group_id, drag.tab_index)
                            };
                            if !event.bounds.contains(&event.event.position) {
                                return;
                            }
                            let x = f32::from(event.event.position.x);
                            let left = f32::from(event.bounds.left());
                            let width = f32::from(event.bounds.size.width);
                            let index = if x < left + width / 2. { i } else { i + 1 };
                            this.set_tab_drag_state(
                                Some(source),
                                Some(TabDropTarget::TabBar {
                                    group_id: gid,
                                    index,
                                }),
                                cx,
                            );
                        },
                    ))
                    .child(if is_dataset {
                        dataset_icon(15.)
                    } else {
                        file_icon(15.)
                    })
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(hsla(if active {
                                FG_BRIGHT
                            } else if selected {
                                0xbfbfbf
                            } else {
                                MUTED
                            }))
                            .child(tab.title.clone()),
                    )
                    .when(tab.dirty, |s| {
                        s.child(
                            div()
                                .size(px(7.))
                                .rounded_full()
                                .bg(hsla(if active { FG } else { MUTED })),
                        )
                    })
                    .child(
                        div()
                            .id(format!("tab-close-{gid}-{i}"))
                            .size(px(18.))
                            .rounded(px(4.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(|s| s.bg(hsla(0x3c3c3c)))
                            .on_click(move |_, window, cx| {
                                cx.stop_propagation();
                                closer.update(cx, |this, cx| {
                                    this.close_tab(gid, i, window, cx);
                                });
                            })
                            .child(svg_icon(
                                ICON_CLOSE,
                                14.,
                                hsla(if active { FG } else { MUTED }),
                            )),
                    )
                    .when(show_left, |s| {
                        s.child(
                            div()
                                .absolute()
                                .top(px(4.))
                                .bottom(px(4.))
                                .left(px(0.))
                                .w(px(2.))
                                .rounded(px(1.))
                                .bg(hsla(ACCENT)),
                        )
                    })
                    .when(show_right, |s| {
                        s.child(
                            div()
                                .absolute()
                                .top(px(4.))
                                .bottom(px(4.))
                                .right(px(0.))
                                .w(px(2.))
                                .rounded(px(1.))
                                .bg(hsla(ACCENT)),
                        )
                    })
                    .into_any_element(),
            );
        }

        let add_tab = {
            let app = entity.clone();
            icon_action(
                format!("tab-bar-add-{gid}"),
                Icon::new(IconName::Plus).with_size(px(16.)).text_color(hsla(MUTED)),
                26.,
                16.,
                hsla(MUTED),
                hsla(HOVER_BG),
                move |_, window, cx| app.update(cx, |this, cx| this.new_untitled(None, window, cx)),
            )
        };

        let right_controls: Option<AnyElement> = if is_active_group {
            let run_btn = {
                let app = entity.clone();
                icon_action(
                    format!("tab-bar-run-{gid}"),
                    svg_icon(ICON_PLAY, 16., hsla(0x89d185)),
                    26.,
                    15.,
                    hsla(0x89d185),
                    hsla(HOVER_BG),
                    move |_, window, cx| app.update(cx, |this, cx| this.run_all(window, cx)),
                )
            };
            let stop_btn = {
                let app = entity.clone();
                icon_action(
                    format!("tab-bar-stop-{gid}"),
                    svg_icon(ICON_STOP, 16., hsla(FG)),
                    26.,
                    15.,
                    hsla(FG),
                    hsla(HOVER_BG),
                    move |_, window, cx| app.update(cx, |this, cx| this.cancel_run(window, cx)),
                )
            };
            let panel_btn = {
                let app = entity.clone();
                icon_action(
                    format!("tab-bar-panel-{gid}"),
                    Icon::new(IconName::PanelBottom)
                        .with_size(px(16.))
                        .text_color(hsla(FG)),
                    26.,
                    16.,
                    hsla(FG),
                    hsla(HOVER_BG),
                    move |_, _, cx| app.update(cx, |this, cx| this.toggle_panel(cx)),
                )
            };
            let e = entity.clone();
            let more_menu = move |menu: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>| {
                menu.item(menu_item(&e, "新建 SAS 程序", |this, w, cx| {
                    this.new_untitled(None, w, cx)
                }))
                .item(menu_item(&e, "运行全部 SAS 程序", |this, w, cx| {
                    this.run_all(w, cx)
                }))
                .item(menu_item(&e, "清空输出", |this, _, cx| {
                    this.clear_output(cx)
                }))
                .separator()
                .item(menu_item(&e, "SAS 日志", |this, _, cx| {
                    this.bottom_tab = BottomTab::Log;
                    this.panel_visible = true;
                    cx.notify();
                }))
                .item(menu_item(&e, "结果 (Listing)", |this, _, cx| {
                    this.bottom_tab = BottomTab::Listing;
                    this.panel_visible = true;
                    cx.notify();
                }))
                .item(menu_item(&e, "数据集", |this, _, cx| {
                    this.bottom_tab = BottomTab::Datasets;
                    this.panel_visible = true;
                    cx.notify();
                }))
            };
            let more_btn = Button::new(format!("tab-bar-more-{gid}"))
                .ghost()
                .icon(svg_icon(ICON_ELLIPSIS, 16., hsla(FG)))
                .with_size(px(26.))
                .rounded(ButtonRounded::Medium)
                .dropdown_caret(false)
                .dropdown_menu(more_menu);
            Some(
                h_flex()
                    .h_full()
                    .items_center()
                    .gap_0p5()
                    .child(run_btn)
                    .child(stop_btn)
                    .child(panel_btn)
                    .child(more_btn)
                    .into_any_element(),
            )
        } else {
            None
        };

        let tabs_row = h_flex()
            .h_full()
            .items_end()
            .gap_0p5()
            .min_w_0()
            .overflow_hidden()
            .on_drag_move(cx.listener(
                move |this: &mut IdeApp,
                      event: &DragMoveEvent<TabDrag>,
                      _window: &mut Window,
                      cx: &mut Context<IdeApp>| {
                    let source = {
                        let drag = event.drag(&**cx);
                        (drag.group_id, drag.tab_index)
                    };
                    if !event.bounds.contains(&event.event.position) {
                        return;
                    }
                    let len = this
                        .groups
                        .iter()
                        .find(|g| g.id == gid)
                        .map(|g| g.tabs.len())
                        .unwrap_or(0);
                    this.set_tab_drag_state(
                        Some(source),
                        Some(TabDropTarget::TabBar {
                            group_id: gid,
                            index: len,
                        }),
                        cx,
                    );
                },
            ))
            .children(tab_items)
            .child(div().h_full().flex().items_center().child(add_tab));

        let mut bar = h_flex()
            .id(format!("tab-bar-{gid}"))
            .h(px(35.))
            .flex_none()
            .w_full()
            .items_end()
            .pl(px(8.))
            .pr(px(6.))
            .gap_0p5()
            .bg(hsla(CHROME_BG))
            .child(tabs_row)
            .child(div().flex_1());
        if let Some(right) = right_controls {
            bar = bar.child(right);
        }
        bar.into_any_element()
    }

    // ---------- 项目侧边栏 ----------
    fn render_project_group_header(
        &self,
        entity: &Entity<IdeApp>,
        id: usize,
        key: &str,
        label: &str,
        count: usize,
    ) -> AnyElement {
        let collapsed = self
            .collapsed_project_groups
            .iter()
            .any(|k| k == key);
        let app = entity.clone();
        let key_owned = key.to_string();
        h_flex()
            .id(("project-group", id))
            .h(px(24.))
            .px(px(6.))
            .gap_1()
            .items_center()
            .rounded(px(4.))
            .cursor_pointer()
            .hover(|s| s.bg(hsla(HOVER_BG)))
            .on_click(move |_, _, cx| {
                let k = key_owned.clone();
                app.update(cx, |this, cx| this.toggle_project_group(&k, cx));
            })
            .child(svg_icon(
                if collapsed {
                    ICON_CHEVRON_RIGHT
                } else {
                    ICON_CHEVRON_DOWN
                },
                14.,
                hsla(MUTED),
            ))
            .child(
                div()
                    .text_size(px(11.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(hsla(FG))
                    .child(label.to_string()),
            )
            .child(
                div()
                    .text_size(px(10.5))
                    .text_color(hsla(MUTED_DIM))
                    .child(count.to_string()),
            )
            .into_any_element()
    }

    fn render_project_entry_row(
        &self,
        entity: &Entity<IdeApp>,
        id: usize,
        entry: &ProjectEntry,
    ) -> AnyElement {
        let is_current = entry.is_current;
        let exists = entry.exists;
        let is_fav = entry.source.is_favorite();
        let mut sub_parts: Vec<String> = Vec::new();
        if !exists {
            sub_parts.push("路径不存在".to_string());
        }
        if let Some(branch) = &entry.branch {
            if !branch.is_empty() {
                sub_parts.push(format!("⎇ {branch}"));
            }
        }
        if is_fav && !entry.tags.is_empty() {
            sub_parts.push(entry.tags.join(" · "));
        }
        if entry.duplicate && !entry.parent.is_empty() {
            sub_parts.push(format!("位于 {}", entry.parent));
        }
        let sub = sub_parts.join("  ·  ");
        let label = if entry.duplicate && !entry.parent.is_empty() {
            format!("{} ({})", entry.name, entry.parent)
        } else {
            entry.name.clone()
        };

        let app = entity.clone();
        let root = entry.root_path.clone();
        let new_app = entity.clone();
        let root_new = entry.root_path.clone();
        let mut row = h_flex()
            .id(("project-row", id))
            .w_full()
            .px(px(6.))
            .py(px(4.))
            .gap_1p5()
            .items_center()
            .rounded(px(5.))
            .cursor_pointer()
            .when(is_current, |s| s.bg(hsla(0x2a1715)))
            .when(!is_current, |s| s.hover(|s| s.bg(hsla(HOVER_BG))))
            .on_click(move |_, window, cx| {
                let root = root.clone();
                app.update(cx, |this, cx| this.open_project_path(&root, window, cx));
            })
            .child(source_icon(entry.source, 15.))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(
                        h_flex()
                            .gap_1()
                            .items_center()
                            .min_w_0()
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(12.5))
                                    .font_weight(if is_current {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(hsla(if is_current {
                                        0xe13015
                                    } else if exists {
                                        FG
                                    } else {
                                        MUTED_DIM
                                    }))
                                    .child(label),
                            )
                            .when(is_current, |s| {
                                s.child(
                                    div()
                                        .flex_none()
                                        .px(px(4.))
                                        .rounded(px(3.))
                                        .bg(hsla(0xe13015))
                                        .text_size(px(9.))
                                        .text_color(hsla(FG_BRIGHT))
                                        .child("当前"),
                                )
                            }),
                    )
                    .when(!sub.is_empty(), |s| {
                        s.child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(10.5))
                                .text_color(hsla(if !exists { 0xf14c4c } else { MUTED_DIM }))
                                .child(sub),
                        )
                    }),
            )
            .child(icon_action(
                ("project-new", id),
                svg_icon(ICON_OPEN_NEW, 14., hsla(MUTED)),
                22.,
                13.,
                hsla(MUTED),
                hsla(HOVER_BG),
                move |_, _, cx| {
                    cx.stop_propagation();
                    let root = root_new.clone();
                    new_app.update(cx, |this, cx| this.open_project_new_window(&root, cx));
                },
            ));
        if is_fav {
            let remove_app = entity.clone();
            let root_remove = entry.root_path.clone();
            row = row.child(icon_action(
                ("project-remove", id),
                svg_icon(ICON_CLOSE, 13., hsla(MUTED)),
                22.,
                12.,
                hsla(MUTED),
                hsla(HOVER_BG),
                move |_, _, cx| {
                    cx.stop_propagation();
                    let root = root_remove.clone();
                    remove_app.update(cx, |this, cx| this.remove_project(&root, cx));
                },
            ));
        }
        row.into_any_element()
    }

    fn render_projects_sidebar(
        &self,
        entity: &Entity<IdeApp>,
        cx: &Context<IdeApp>,
    ) -> AnyElement {
        let query = self.project_search.read(cx).value().to_string();
        let entries = self.project_entries(&query, true);
        let favs: Vec<ProjectEntry> = entries
            .iter()
            .filter(|e| e.source.is_favorite())
            .cloned()
            .collect();
        let detected: Vec<ProjectEntry> = entries
            .iter()
            .filter(|e| !e.source.is_favorite())
            .cloned()
            .collect();
        let tags = self.style_tags();
        let sort_label = self.project_settings.sort_list.label();
        let group_on = self.project_settings.group_list;

        let section_header = |label: &'static str, count: usize| -> AnyElement {
            h_flex()
                .h(px(24.))
                .px(px(6.))
                .pt(px(4.))
                .gap_1()
                .items_center()
                .child(
                    div()
                        .text_size(px(11.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(hsla(FG))
                        .child(label),
                )
                .child(
                    div()
                        .text_size(px(10.5))
                        .text_color(hsla(MUTED_DIM))
                        .child(count.to_string()),
                )
                .into_any_element()
        };
        let hint_block = |text: &'static str| -> AnyElement {
            div()
                .px(px(10.))
                .py(px(4.))
                .text_size(px(11.))
                .line_height(px(16.))
                .text_color(hsla(MUTED_DIM))
                .child(text)
                .into_any_element()
        };

        let mut list = v_flex()
            .id("projects-scroll")
            .size_full()
            .px(px(4.))
            .pb_2()
            .gap_0p5()
            .overflow_y_scroll();

        if let Some(err) = &self.projects_error {
            let app = entity.clone();
            list = list.child(
                v_flex()
                    .mx(px(4.))
                    .mt(px(4.))
                    .p_2()
                    .gap_1()
                    .rounded(px(6.))
                    .bg(hsla(0x3a1d1d))
                    .border_1()
                    .border_color(hsla(0x6b2b2b))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(hsla(0xf48771))
                            .child("projects.json 解析失败"),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(hsla(MUTED))
                            .child(err.clone()),
                    )
                    .child(
                        div()
                            .id("project-open-json-error")
                            .px(px(6.))
                            .py(px(2.))
                            .rounded(px(4.))
                            .bg(hsla(0x5a2a2a))
                            .cursor_pointer()
                            .hover(|s| s.bg(hsla(0x6e3333)))
                            .text_size(px(11.))
                            .text_color(hsla(FG_BRIGHT))
                            .child("编辑 projects.json")
                            .on_click(move |_, window, cx| {
                                app.update(cx, |this, cx| this.open_projects_json(window, cx));
                            }),
                    ),
            );
        }

        let mut row_id = 0usize;
        let mut gid = 0usize;

        list = list.child(section_header("收藏项目", favs.len()));
        if favs.is_empty() {
            let hint = if self.projects.is_empty() {
                "暂无收藏项目。点击标题栏 + 或“文件 → 保存当前文件夹为项目”。"
            } else {
                "没有匹配的收藏项目。"
            };
            list = list.child(div().pt(px(4.)).child(hint_block(hint)));
        } else if self.project_settings.group_list {
            let mut groups: Vec<(String, String, Vec<usize>)> = Vec::new();
            let mut covered = vec![false; favs.len()];
            for tag in &tags {
                let idxs: Vec<usize> = favs
                    .iter()
                    .enumerate()
                    .filter(|(_, e)| e.tags.iter().any(|t| t.eq_ignore_ascii_case(tag)))
                    .map(|(i, _)| i)
                    .collect();
                if !idxs.is_empty() {
                    for &i in &idxs {
                        covered[i] = true;
                    }
                    groups.push((format!("tag:{}", tag.to_lowercase()), tag.clone(), idxs));
                }
            }
            let untagged: Vec<usize> = favs
                .iter()
                .enumerate()
                .filter(|(i, _)| !covered[*i])
                .map(|(i, _)| i)
                .collect();
            if !untagged.is_empty() {
                groups.push(("tag:__untagged".to_string(), "未分类".to_string(), untagged));
            }
            for (key, label, idxs) in groups {
                list = list.child(self.render_project_group_header(
                    entity,
                    gid,
                    &key,
                    &label,
                    idxs.len(),
                ));
                gid += 1;
                if !self.collapsed_project_groups.iter().any(|k| k == &key) {
                    for i in idxs {
                        list = list
                            .child(self.render_project_entry_row(entity, row_id, &favs[i]));
                        row_id += 1;
                    }
                }
            }
        } else {
            for entry in &favs {
                list = list.child(self.render_project_entry_row(entity, row_id, entry));
                row_id += 1;
            }
        }

        list = list.child(section_header("自动检测", detected.len()));
        if detected.is_empty() {
            let hint = if query.trim().is_empty()
                && self.project_settings.base_folders.is_empty()
                && self.project_settings.any_folders.is_empty()
            {
                "未配置扫描目录。打开“文件 → 编辑项目设置 (settings.json)”，在 baseFolders / anyFolders 中添加目录后点击刷新。"
            } else if !query.trim().is_empty() {
                "没有匹配的自动检测项目。"
            } else {
                "未在扫描目录中发现项目。"
            };
            list = list.child(div().pt(px(4.)).child(hint_block(hint)));
        } else if self.project_settings.group_list {
            for kind in [
                DetectedKind::Git,
                DetectedKind::Mercurial,
                DetectedKind::Svn,
                DetectedKind::VsCode,
                DetectedKind::Any,
            ] {
                let idxs: Vec<usize> = detected
                    .iter()
                    .enumerate()
                    .filter(|(_, e)| e.source == ProjectSource::Detected(kind))
                    .map(|(i, _)| i)
                    .collect();
                if idxs.is_empty() {
                    continue;
                }
                let key = format!("kind:{kind:?}");
                list = list.child(self.render_project_group_header(
                    entity,
                    gid,
                    &key,
                    kind.label(),
                    idxs.len(),
                ));
                gid += 1;
                if !self.collapsed_project_groups.iter().any(|k| k == &key) {
                    for i in idxs {
                        list = list
                            .child(self.render_project_entry_row(entity, row_id, &detected[i]));
                        row_id += 1;
                    }
                }
            }
        } else {
            for entry in &detected {
                list = list.child(self.render_project_entry_row(entity, row_id, entry));
                row_id += 1;
            }
        }

        let sort_btn = {
            let app = entity.clone();
            div()
                .id("project-sort-btn")
                .px(px(6.))
                .py(px(2.))
                .rounded(px(4.))
                .cursor_pointer()
                .hover(|s| s.bg(hsla(HOVER_BG)))
                .text_size(px(11.))
                .text_color(hsla(MUTED))
                .child(format!("排序：{sort_label}"))
                .on_click(move |_, _, cx| {
                    app.update(cx, |this, cx| this.cycle_project_sort(cx));
                })
        };
        let group_btn = {
            let app = entity.clone();
            div()
                .id("project-group-btn")
                .px(px(6.))
                .py(px(2.))
                .rounded(px(4.))
                .cursor_pointer()
                .hover(|s| s.bg(hsla(HOVER_BG)))
                .text_size(px(11.))
                .text_color(hsla(MUTED))
                .child(format!("分组：{}", if group_on { "开" } else { "关" }))
                .on_click(move |_, _, cx| {
                    app.update(cx, |this, cx| this.toggle_project_grouping(cx));
                })
        };

        let mut sidebar = v_flex()
            .size_full()
            .child(
                div()
                    .px(px(8.))
                    .pt(px(8.))
                    .pb(px(4.))
                    .child(Input::new(&self.project_search).small().w_full()),
            )
            .child(
                h_flex()
                    .px(px(8.))
                    .pb(px(4.))
                    .gap_1()
                    .items_center()
                    .child(sort_btn)
                    .child(group_btn),
            );

        if !tags.is_empty() {
            let mut chips: Vec<AnyElement> = Vec::new();
            for (i, tag) in tags.iter().enumerate() {
                let selected = self
                    .selected_project_tags
                    .iter()
                    .any(|t| t.eq_ignore_ascii_case(tag));
                let app = entity.clone();
                let tag_c = tag.clone();
                chips.push(
                    div()
                        .id(("project-tag-chip", i))
                        .px(px(7.))
                        .py(px(2.))
                        .rounded(px(10.))
                        .cursor_pointer()
                        .text_size(px(10.5))
                        .when(selected, |s| {
                            s.bg(hsla(ACCENT)).text_color(hsla(FG_BRIGHT))
                        })
                        .when(!selected, |s| {
                            s.bg(hsla(0x2d2d30))
                                .text_color(hsla(MUTED))
                                .hover(|s| s.bg(hsla(0x3a3a3d)))
                        })
                        .on_click(move |_, _, cx| {
                            let tag_c = tag_c.clone();
                            app.update(cx, |this, cx| this.toggle_tag_filter(&tag_c, cx));
                        })
                        .child(tag.clone())
                        .into_any_element(),
                );
            }
            if !self.selected_project_tags.is_empty() {
                let app = entity.clone();
                chips.push(
                    div()
                        .id("project-tag-clear")
                        .px(px(7.))
                        .py(px(2.))
                        .rounded(px(10.))
                        .cursor_pointer()
                        .text_size(px(10.5))
                        .text_color(hsla(MUTED))
                        .hover(|s| s.bg(hsla(HOVER_BG)))
                        .child("清除")
                        .on_click(move |_, _, cx| {
                            app.update(cx, |this, cx| {
                                this.selected_project_tags.clear();
                                cx.notify();
                            });
                        })
                        .into_any_element(),
                );
            }
            sidebar = sidebar.child(
                h_flex()
                    .id("project-tags")
                    .flex_wrap()
                    .items_center()
                    .gap_1()
                    .px(px(8.))
                    .pb(px(4.))
                    .children(chips),
            );
        }

        sidebar
            .child(div().flex_1().min_h_0().child(list))
            .into_any_element()
    }

    fn render_iom_connect_modal(
        &self,
        entity: &Entity<IdeApp>,
        cx: &Context<IdeApp>,
    ) -> AnyElement {
        let cancel_app = entity.clone();
        let connect_app = entity.clone();
        let close_app = entity.clone();
        let reload_app = entity.clone();
        let connecting = self.iom_connecting;
        let error_from_engine = self.iom_error_from_engine;
        let label = |text: &'static str| -> AnyElement {
            div()
                .text_size(px(11.5))
                .text_color(hsla(MUTED))
                .child(text)
                .into_any_element()
        };
        let notice_box: Option<AnyElement> = self.iom_eg_notice.as_ref().map(|notice| {
            v_flex()
                .gap_0p5()
                .p(px(8.))
                .rounded(px(5.))
                .bg(hsla(0x1b2b3a))
                .border_1()
                .border_color(hsla(0x2b4b66))
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(hsla(0x9cdcfe))
                        .child(notice.clone()),
                )
                .into_any_element()
        });
        let profiles_list: Option<AnyElement> = if self.iom_eg_profiles.is_empty() {
            None
        } else {
            let rows = self
                .iom_eg_profiles
                .iter()
                .enumerate()
                .map(|(idx, profile)| {
                    let profile_for_click = profile.clone();
                    let pick_app = entity.clone();
                    let user_part = if profile.user.is_empty() {
                        String::new()
                    } else {
                        format!("  ·  {}", profile.user)
                    };
                    h_flex()
                        .id(("iom-eg-profile", idx))
                        .w_full()
                        .gap_2()
                        .items_center()
                        .px(px(8.))
                        .py(px(5.))
                        .rounded(px(4.))
                        .cursor_pointer()
                        .hover(|s| s.bg(hsla(HOVER_BG)))
                        .on_click(move |_, window, cx| {
                            pick_app.update(cx, |this, cx| {
                                this.pick_eg_iom_profile(&profile_for_click, window, cx)
                            });
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(11.5))
                                .text_color(hsla(FG))
                                .child(profile.name.clone()),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(11.))
                                .text_color(hsla(MUTED))
                                .child(format!("{}:{}{}", profile.host, profile.port, user_part)),
                        )
                });
            Some(
                v_flex()
                    .id("iom-eg-profiles")
                    .w_full()
                    .max_h(px(104.))
                    .gap_0p5()
                    .overflow_y_scroll()
                    .children(rows)
                    .into_any_element(),
            )
        };
        let error_box: Option<AnyElement> = self.iom_error.as_ref().map(|e| {
            let first = e
                .lines()
                .map(str::trim)
                .find(|l| !l.is_empty())
                .unwrap_or(e);
            let short = if first.chars().count() > 180 {
                let mut s: String = first.chars().take(180).collect();
                s.push('…');
                s
            } else {
                first.to_string()
            };
            v_flex()
                .gap_0p5()
                .p(px(8.))
                .rounded(px(5.))
                .bg(hsla(0x5a1d1d))
                .border_1()
                .border_color(hsla(0xbe1100))
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(hsla(0xf48771))
                        .child(short),
                )
                .when(error_from_engine, |this| {
                    this.child(
                        div()
                            .text_size(px(10.5))
                            .text_color(hsla(0xd16969))
                            .child("详细错误已写入底部 SAS 日志"),
                    )
                })
                .into_any_element()
        });
        div()
            .id("iom-connect-backdrop")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .occlude()
            .bg(hsla(0x000000).opacity(0.45))
            .child(
                v_flex()
                    .id("iom-connect-dialog")
                    .absolute()
                    .top(px(96.))
                    .left(relative(0.5))
                    .ml(px(-250.))
                    .w(px(500.))
                    .gap_2()
                    .p(px(16.))
                    .rounded(px(10.))
                    .bg(hsla(0x252526))
                    .border_1()
                    .border_color(hsla(0x454545))
                    .on_action(cx.listener(Self::on_escape))
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(svg_icon(ICON_SETTINGS, 16., hsla(0x4fc1ff)))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(13.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(hsla(FG_BRIGHT))
                            .child("SAS IOM 连接配置"),
                    )
                    .child(
                        Button::new("iom-eg-refresh")
                            .ghost()
                            .label("读取 SAS EG 配置")
                            .h(px(24.))
                            .px_2()
                            .rounded(px(4.))
                            .text_size(px(11.5))
                            .on_click(move |_, window, cx| {
                                reload_app.update(cx, |this, cx| {
                                    this.reload_eg_iom_profiles(window, cx)
                                });
                            }),
                    )
                    .child(icon_action(
                        "iom-connect-close",
                        svg_icon(ICON_CLOSE, 14., hsla(MUTED)),
                        24.,
                        14.,
                        hsla(MUTED),
                        hsla(HOVER_BG),
                        move |_, window, cx| {
                            close_app.update(cx, |this, cx| {
                                this.close_iom_connect_modal(window, cx)
                            });
                        },
                    )),
            )
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(hsla(MUTED))
                    .child("输入远程工作区服务器的地址、端口和凭据，通过 IOM Bridge（协议 2）连接。"),
            )
            .children(notice_box)
            .children(profiles_list)
            .child(
                h_flex()
                    .gap_2()
                    .items_start()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .child(label("服务器地址"))
                            .child(Input::new(&self.iom_host_input).small().w_full()),
                    )
                    .child(
                        v_flex()
                            .w(px(112.))
                            .flex_none()
                            .gap_1()
                            .child(label("端口"))
                            .child(Input::new(&self.iom_port_input).small().w_full()),
                    ),
            )
            .child(
                v_flex()
                    .gap_1()
                    .child(label("用户名（可选）"))
                    .child(
                        Input::new(&self.iom_user_input)
                            .small()
                            .w_full()
                            .content_type(input::InputContentType::Username),
                    ),
            )
            .child(
                v_flex()
                    .gap_1()
                    .child(label("密码（可选）"))
                    .child(
                        Input::new(&self.iom_password_input)
                            .small()
                            .w_full()
                            .mask_toggle()
                            .content_type(input::InputContentType::Password),
                    ),
            )
            .child(
                div()
                    .text_size(px(10.5))
                    .text_color(hsla(MUTED_DIM))
                    .child("连接配置会保存为本地 iom.json；密码使用 Windows 当前用户加密存储。"),
            )
            .children(error_box)
            .child(
                h_flex()
                    .justify_end()
                    .gap_2()
                    .pt_1()
                    .child(
                        Button::new("iom-connect-cancel")
                            .ghost()
                            .label("取消")
                            .h(px(28.))
                            .px_3()
                            .rounded(px(5.))
                            .text_size(px(12.5))
                            .on_click(move |_, window, cx| {
                                cancel_app.update(cx, |this, cx| {
                                    this.close_iom_connect_modal(window, cx)
                                });
                            }),
                    )
                    .child(
                        Button::new("iom-connect-confirm")
                            .primary()
                            .loading(connecting)
                            .label(if connecting { "连接中" } else { "连接" })
                            .h(px(28.))
                            .px_3()
                            .rounded(px(5.))
                            .text_size(px(12.5))
                            .on_click(move |_, window, cx| {
                                connect_app.update(cx, |this, cx| {
                                    this.apply_iom_connect(window, cx)
                                });
                            }),
                    ),
            ),
            )
            .into_any_element()
    }

    fn render_save_project_modal(
        &self,
        entity: &Entity<IdeApp>,
        cx: &Context<IdeApp>,
    ) -> AnyElement {
        let path_text = normalize_path(&self.workspace_dir.to_string_lossy());
        let cancel_app = entity.clone();
        let save_app = entity.clone();
        let close_app = entity.clone();
        let label = |text: &'static str| -> AnyElement {
            div()
                .text_size(px(11.5))
                .text_color(hsla(MUTED))
                .child(text)
                .into_any_element()
        };
        div()
            .id("save-project-backdrop")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .occlude()
            .bg(hsla(0x000000).opacity(0.45))
            .child(
                v_flex()
                    .id("save-project-dialog")
                    .absolute()
                    .top(px(110.))
                    .left(relative(0.5))
                    .ml(px(-240.))
                    .w(px(480.))
                    .gap_2()
                    .p(px(16.))
                    .rounded(px(10.))
                    .bg(hsla(0x252526))
                    .border_1()
                    .border_color(hsla(0x454545))
                    .on_action(cx.listener(Self::on_escape))
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(svg_icon(ICON_PROJECT, 16., hsla(0xdcb67a)))
                            .child(
                                div()
                                    .flex_1()
                                    .text_size(px(13.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(hsla(FG_BRIGHT))
                                    .child("保存当前文件夹为项目"),
                            )
                            .child(icon_action(
                                "save-project-close",
                                svg_icon(ICON_CLOSE, 14., hsla(MUTED)),
                                24.,
                                14.,
                                hsla(MUTED),
                                hsla(HOVER_BG),
                                move |_, window, cx| {
                                    close_app.update(cx, |this, cx| {
                                        this.close_save_project_modal(window, cx)
                                    });
                                },
                            )),
                    )
                    .child(
                        v_flex()
                            .gap_0p5()
                            .child(label("项目路径"))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(11.5))
                                    .text_color(hsla(FG))
                                    .child(path_text),
                            ),
                    )
                    .child(
                        v_flex()
                            .gap_1()
                            .child(label("项目名称"))
                            .child(Input::new(&self.save_name_input).small().w_full()),
                    )
                    .child(
                        v_flex()
                            .gap_1()
                            .child(label("标签（可选）"))
                            .child(Input::new(&self.save_tags_input).small().w_full())
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(hsla(MUTED_DIM))
                                    .child("多个标签用逗号分隔，例如：Work, SAS"),
                            ),
                    )
                    .child(
                        h_flex()
                            .justify_end()
                            .gap_2()
                            .pt_1()
                            .child(
                                Button::new("save-project-cancel")
                                    .ghost()
                                    .label("取消")
                                    .h(px(28.))
                                    .px_3()
                                    .rounded(px(5.))
                                    .text_size(px(12.5))
                                    .on_click(move |_, window, cx| {
                                        cancel_app.update(cx, |this, cx| {
                                            this.close_save_project_modal(window, cx)
                                        });
                                    }),
                            )
                            .child(
                                Button::new("save-project-confirm")
                                    .primary()
                                    .label("保存项目")
                                    .h(px(28.))
                                    .px_3()
                                    .rounded(px(5.))
                                    .text_size(px(12.5))
                                    .on_click(move |_, window, cx| {
                                        save_app.update(cx, |this, cx| {
                                            this.apply_save_project(window, cx)
                                        });
                                    }),
                            ),
                    ),
            )
            .into_any_element()
    }

    fn render_project_picker_modal(
        &self,
        entity: &Entity<IdeApp>,
        cx: &Context<IdeApp>,
    ) -> AnyElement {
        let entries = self.picker_entries(cx);
        let new_window_default = self.picker_new_window;
        let mode_text = if new_window_default {
            "在新窗口中打开"
        } else {
            "在当前窗口中打开"
        };
        let close_app = entity.clone();
        let mut rows: Vec<AnyElement> = Vec::new();
        for (ix, entry) in entries.iter().enumerate().take(100) {
            let is_current = entry.is_current;
            let exists = entry.exists;
            let label = if entry.duplicate && !entry.parent.is_empty() {
                format!("{} ({})", entry.name, entry.parent)
            } else {
                entry.name.clone()
            };
            let app = entity.clone();
            let root = entry.root_path.clone();
            let new_app = entity.clone();
            let root_new = entry.root_path.clone();
            let mut row = h_flex()
                .id(("picker-row", ix))
                .w_full()
                .min_h(px(30.))
                .px(px(8.))
                .py(px(4.))
                .gap_2()
                .items_center()
                .rounded(px(5.))
                .cursor_pointer()
                .hover(|s| s.bg(hsla(HOVER_BG)))
                .on_click(move |_, window, cx| {
                    let root = root.clone();
                    if new_window_default {
                        app.update(cx, |this, cx| this.open_project_new_window(&root, cx));
                    } else {
                        app.update(cx, |this, cx| this.open_project_path(&root, window, cx));
                    }
                })
                .child(source_icon(entry.source, 15.))
                .child(
                    div()
                        .flex_none()
                        .max_w(px(170.))
                        .truncate()
                        .text_size(px(12.5))
                        .font_weight(if is_current {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(hsla(if is_current {
                            0xe13015
                        } else if exists {
                            FG_BRIGHT
                        } else {
                            MUTED_DIM
                        }))
                        .child(label),
                );
            for tag in entry.tags.iter().take(3) {
                row = row.child(
                    div()
                        .flex_none()
                        .px(px(5.))
                        .py(px(1.))
                        .rounded(px(8.))
                        .bg(hsla(0x2d2d30))
                        .text_size(px(10.))
                        .text_color(hsla(MUTED))
                        .child(tag.clone()),
                );
            }
            row = row
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(11.))
                        .text_color(hsla(if exists { MUTED } else { 0xf14c4c }))
                        .child(if exists {
                            entry.root_path.clone()
                        } else {
                            format!("{}（路径不存在）", entry.root_path)
                        }),
                )
                .child(icon_action(
                    ("picker-new", ix),
                    svg_icon(ICON_OPEN_NEW, 14., hsla(MUTED)),
                    22.,
                    13.,
                    hsla(MUTED),
                    hsla(HOVER_BG),
                    move |_, _, cx| {
                        cx.stop_propagation();
                        let root = root_new.clone();
                        new_app.update(cx, |this, cx| this.open_project_new_window(&root, cx));
                    },
                ));
            rows.push(row.into_any_element());
        }

        let list_area: AnyElement = if entries.is_empty() {
            v_flex()
                .h(px(84.))
                .items_center()
                .justify_center()
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(hsla(MUTED_DIM))
                        .child("没有匹配的项目。可通过“文件 → 保存当前文件夹为项目”添加。"),
                )
                .into_any_element()
        } else {
            v_flex()
                .id("picker-list")
                .max_h(px(330.))
                .gap_0p5()
                .overflow_y_scroll()
                .children(rows)
                .into_any_element()
        };

        div()
            .id("picker-backdrop")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .occlude()
            .bg(hsla(0x000000).opacity(0.4))
            .child(
                v_flex()
                    .id("picker-dialog")
                    .absolute()
                    .top(px(78.))
                    .left(relative(0.5))
                    .ml(px(-280.))
                    .w(px(560.))
                    .gap_2()
                    .p(px(14.))
                    .rounded(px(10.))
                    .bg(hsla(0x252526))
                    .border_1()
                    .border_color(hsla(0x454545))
                    .on_action(cx.listener(Self::on_escape))
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(svg_icon(ICON_PROJECT, 16., hsla(0xdcb67a)))
                            .child(
                                div()
                                    .text_size(px(13.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(hsla(FG_BRIGHT))
                                    .child("打开项目"),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .text_size(px(11.))
                                    .text_color(hsla(MUTED_DIM))
                                    .child(mode_text),
                            )
                            .child(icon_action(
                                "picker-close",
                                svg_icon(ICON_CLOSE, 14., hsla(MUTED)),
                                24.,
                                14.,
                                hsla(MUTED),
                                hsla(HOVER_BG),
                                move |_, window, cx| {
                                    close_app.update(cx, |this, cx| {
                                        this.close_project_picker(window, cx)
                                    });
                                },
                            )),
                    )
                    .child(Input::new(&self.picker_input).small().w_full())
                    .child(list_area)
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(hsla(MUTED_DIM))
                            .child(if new_window_default {
                                "Enter 在新窗口打开首个匹配项 · 点击行或 ↗ 均在新窗口打开 · Esc 取消"
                            } else {
                                "Enter 在当前窗口打开首个匹配项 · 点击 ↗ 在新窗口打开 · Esc 取消"
                            }),
                    ),
            )
            .into_any_element()
    }

    // ---------- 编辑器区域 ----------
    fn render_empty_editor(&self) -> AnyElement {
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_2()
            .child(
                div()
                    .text_size(px(18.))
                    .text_color(hsla(0x5a5a5a))
                    .child("没有打开的文件"),
            )
            .child(
                div()
                    .text_size(px(12.5))
                    .text_color(hsla(MUTED_DIM))
                    .child("按 Ctrl+N 新建 SAS 程序，或按 Ctrl+O 打开已有文件"),
            )
            .into_any_element()
    }

    fn render_empty_workbench(
        &self,
        entity: &Entity<IdeApp>,
        cx: &mut Context<IdeApp>,
    ) -> AnyElement {
        let app = entity.clone();
        let add_tab = icon_action(
            "tab-bar-add",
            Icon::new(IconName::Plus).with_size(px(16.)).text_color(hsla(MUTED)),
            26.,
            16.,
            hsla(MUTED),
            hsla(HOVER_BG),
            move |_, window, cx| app.update(cx, |this, cx| this.new_untitled(None, window, cx)),
        );
        let _ = cx;
        v_flex()
            .flex_1()
            .w_full()
            .h_full()
            .min_w_0()
            .min_h_0()
            .bg(hsla(EDITOR_BG))
            .child(
                h_flex()
                    .h(px(35.))
                    .flex_none()
                    .w_full()
                    .items_center()
                    .pl(px(8.))
                    .bg(hsla(CHROME_BG))
                    .child(add_tab),
            )
            .child(div().flex_1().min_h_0().min_w_0().child(self.render_empty_editor()))
            .into_any_element()
    }

    fn render_editor_area(&self, entity: &Entity<IdeApp>, cx: &mut Context<IdeApp>) -> AnyElement {
        match &self.layout {
            Some(root) => self.render_layout_node(root, entity, cx),
            None => self.render_empty_workbench(entity, cx),
        }
    }

    fn render_layout_node(
        &self,
        node: &LayoutNode,
        entity: &Entity<IdeApp>,
        cx: &mut Context<IdeApp>,
    ) -> AnyElement {
        match node {
            LayoutNode::Group(gid) => {
                if let Some(group) = self.groups.iter().find(|g| g.id == *gid) {
                    self.render_editor_group(group, entity, cx)
                } else {
                    self.render_empty_editor()
                }
            }
            LayoutNode::Split {
                node_id,
                dir,
                ratio,
                first,
                second,
            } => {
                let node_id = *node_id;
                let ratio = ratio.clamp(0.15, 0.85);
                let first_el = self.render_layout_node(first, entity, cx);
                let second_el = self.render_layout_node(second, entity, cx);
                let sash = self.render_layout_sash(node_id, *dir, entity);
                match dir {
                    SplitDir::Horizontal => h_flex()
                        .id(format!("layout-split-{node_id}"))
                        .relative()
                        .flex_1()
                        .w_full()
                        .h_full()
                        .min_w_0()
                        .min_h_0()
                        .items_stretch()
                        .on_drag_move(cx.listener(
                            move |this: &mut IdeApp,
                                  event: &DragMoveEvent<SplitDrag>,
                                  _window: &mut Window,
                                  cx: &mut Context<IdeApp>| {
                                this.on_split_drag_move(node_id, event, cx);
                            },
                        ))
                        .child(
                            div()
                                .w(relative(ratio))
                                .h_full()
                                .flex_none()
                                .min_w_0()
                                .min_h_0()
                                .child(first_el),
                        )
                        .child(sash)
                        .child(
                            div()
                                .flex_1()
                                .h_full()
                                .min_w_0()
                                .min_h_0()
                                .child(second_el),
                        )
                        .into_any_element(),
                    SplitDir::Vertical => v_flex()
                        .id(format!("layout-split-{node_id}"))
                        .relative()
                        .flex_1()
                        .w_full()
                        .h_full()
                        .min_w_0()
                        .min_h_0()
                        .on_drag_move(cx.listener(
                            move |this: &mut IdeApp,
                                  event: &DragMoveEvent<SplitDrag>,
                                  _window: &mut Window,
                                  cx: &mut Context<IdeApp>| {
                                this.on_split_drag_move(node_id, event, cx);
                            },
                        ))
                        .child(
                            div()
                                .w_full()
                                .h(relative(ratio))
                                .flex_none()
                                .min_w_0()
                                .min_h_0()
                                .child(first_el),
                        )
                        .child(sash)
                        .child(
                            div()
                                .flex_1()
                                .w_full()
                                .min_w_0()
                                .min_h_0()
                                .child(second_el),
                        )
                        .into_any_element(),
                }
            }
        }
    }

    fn render_layout_sash(
        &self,
        node_id: u64,
        dir: SplitDir,
        entity: &Entity<IdeApp>,
    ) -> Stateful<Div> {
        let active = self.split_drag_active == Some(node_id);
        let line_color = if active {
            hsla(ACCENT)
        } else {
            hsla(0x000000).opacity(0.)
        };
        let app = entity.clone();
        let root = div()
            .id(format!("layout-sash-{node_id}"))
            .flex()
            .flex_none()
            .on_drag(SplitDrag { node_id }, |drag, _, _, cx| cx.new(|_| *drag))
            .on_double_click(move |_, _, cx| {
                app.update(cx, |this, cx| this.reset_split_ratio(node_id, cx));
            });
        let root = match dir {
            SplitDir::Horizontal => root
                .w(px(6.))
                .h_full()
                .flex_row()
                .justify_center()
                .cursor_col_resize(),
            SplitDir::Vertical => root
                .h(px(6.))
                .w_full()
                .flex_col()
                .justify_center()
                .cursor_row_resize(),
        };
        root.hover(|s| s.bg(hsla(ACCENT).opacity(0.35))).child(
            div()
                .when(dir == SplitDir::Horizontal, |s| s.w(px(2.)).h_full())
                .when(dir == SplitDir::Vertical, |s| s.h(px(2.)).w_full())
                .bg(line_color),
        )
    }

    fn render_editor_group(
        &self,
        group: &EditorGroup,
        entity: &Entity<IdeApp>,
        cx: &mut Context<IdeApp>,
    ) -> AnyElement {
        let gid = group.id;
        let is_active_group = self.active_group().map(|g| g.id).unwrap_or(0) == gid;
        let tab_bar = self.render_tab_bar(group, is_active_group, entity, cx);
        let editor_pane = match group.tabs.get(group.active_tab) {
            Some(tab) => self.render_editor_pane(tab, is_active_group, cx),
            None => self.render_empty_editor(),
        };
        let mut pane_wrap = div()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .relative()
            .overflow_hidden()
            .child(editor_pane);
        if let Some(target) = self.tab_drop_target {
            let same_source = self.tab_drag_source.map(|(g, _)| g) == Some(gid);
            let preview: Option<AnyElement> = match target {
                TabDropTarget::Split { group_id, side } if group_id == gid => {
                    Some(group_drop_preview(Some(side)))
                }
                TabDropTarget::Center { group_id } if group_id == gid && !same_source => {
                    Some(group_drop_preview(None))
                }
                _ => None,
            };
            if let Some(preview) = preview {
                pane_wrap = pane_wrap.child(preview);
            }
        }
        v_flex()
            .id(format!("editor-group-{gid}"))
            .relative()
            .flex_1()
            .w_full()
            .h_full()
            .min_w_0()
            .min_h_0()
            .bg(hsla(EDITOR_BG))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this: &mut IdeApp, _event: &MouseDownEvent, _window, cx| {
                    if this.active_group_id != gid && this.group_index(gid).is_some() {
                        this.active_group_id = gid;
                        cx.notify();
                    }
                }),
            )
            .on_drag_move(cx.listener(
                move |this: &mut IdeApp,
                      event: &DragMoveEvent<TabDrag>,
                      _window: &mut Window,
                      cx: &mut Context<IdeApp>| {
                    let source = {
                        let drag = event.drag(&**cx);
                        (drag.group_id, drag.tab_index)
                    };
                    if !event.bounds.contains(&event.event.position) {
                        return;
                    }
                    let bounds = event.bounds;
                    let left = f32::from(bounds.left());
                    let top = f32::from(bounds.top()) + 35.;
                    let width = f32::from(bounds.size.width);
                    let height = f32::from(bounds.size.height) - 35.;
                    let x = f32::from(event.event.position.x);
                    let y = f32::from(event.event.position.y);
                    if width <= 1. || height <= 1. || y < top {
                        this.set_tab_drag_state(Some(source), None, cx);
                        return;
                    }
                    let rx = ((x - left) / width).clamp(0., 1.);
                    let ry = ((y - top) / height).clamp(0., 1.);
                    let edge = 0.26;
                    let target = if rx < edge {
                        TabDropTarget::Split {
                            group_id: gid,
                            side: DropSide::Left,
                        }
                    } else if rx > 1. - edge {
                        TabDropTarget::Split {
                            group_id: gid,
                            side: DropSide::Right,
                        }
                    } else if ry < edge {
                        TabDropTarget::Split {
                            group_id: gid,
                            side: DropSide::Up,
                        }
                    } else if ry > 1. - edge {
                        TabDropTarget::Split {
                            group_id: gid,
                            side: DropSide::Down,
                        }
                    } else {
                        TabDropTarget::Center { group_id: gid }
                    };
                    this.set_tab_drag_state(Some(source), Some(target), cx);
                },
            ))
            .child(tab_bar)
            .child(pane_wrap)
            .into_any_element()
    }

    fn render_editor_pane(
        &self,
        tab: &Tab,
        is_active_group: bool,
        cx: &mut Context<IdeApp>,
    ) -> AnyElement {
        let ws_name = self
            .workspace_dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.workspace_dir.display().to_string());
        let editor = match &tab.content {
            TabContent::Editor(editor) => editor,
            TabContent::Dataset { info, status, table } => {
                return self.render_dataset_pane(&ws_name, info, status, table);
            }
        };
        let crumbs = h_flex()
            .h(px(24.))
            .flex_none()
            .px(px(14.))
            .gap_1()
            .items_center()
            .child(svg_icon(ICON_CHEVRON_RIGHT, 14., hsla(MUTED_DIM)))
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(hsla(0xa9a9a9))
                    .child(ws_name),
            )
            .child(svg_icon(ICON_CHEVRON_RIGHT, 14., hsla(MUTED_DIM)))
            .child(file_icon(13.))
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(hsla(FG))
                    .child(tab.title.clone()),
            );

        let gutter = GutterStyle::default()
            .with_gap(px(16.))
            .with_line_number_color(hsla(0x858585))
            .with_active_line_number_color(hsla(0xc6c6c6));

        let pane = v_flex()
            .size_full()
            .bg(hsla(EDITOR_BG))
            .child(crumbs)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .overflow_hidden()
                    .child(
                        Editor::new(editor)
                            .bordered(false)
                            .appearance(true)
                            .h(relative(1.0))
                            .gutter_style(gutter),
                    ),
            );

        if !(self.goto_open && is_active_group) {
            return pane.into_any_element();
        }

        let overlay = v_flex()
            .id("goto-line-overlay")
            .occlude()
            .absolute()
            .top(px(34.))
            .left(relative(0.5))
            .ml(px(-180.))
            .w(px(360.))
            .p(px(8.))
            .gap_1p5()
            .rounded(px(8.))
            .bg(hsla(0x252526))
            .border_1()
            .border_color(hsla(0x454545))
            .on_action(cx.listener(Self::on_escape))
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(12.))
                            .text_color(hsla(MUTED))
                            .child("跳转到行"),
                    )
                    .child(Input::new(&self.goto_input).small().w_full()),
            )
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(hsla(MUTED_DIM))
                    .child("行号或 行:列，Enter 确认，Esc 取消"),
            );

        div()
            .relative()
            .size_full()
            .child(pane)
            .child(overlay)
            .into_any_element()
    }

    fn render_dataset_pane(
        &self,
        ws_name: &str,
        info: &DatasetInfo,
        status: &DatasetStatus,
        table: &Entity<TableState<DatasetTable>>,
    ) -> AnyElement {
        let crumbs = h_flex()
            .h(px(24.))
            .flex_none()
            .px(px(14.))
            .gap_1()
            .items_center()
            .child(svg_icon(ICON_CHEVRON_RIGHT, 14., hsla(MUTED_DIM)))
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(hsla(0xa9a9a9))
                    .child(ws_name.to_string()),
            )
            .child(svg_icon(ICON_CHEVRON_RIGHT, 14., hsla(MUTED_DIM)))
            .child(
                h_flex()
                    .gap_1()
                    .items_center()
                    .child(dataset_icon(13.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(hsla(0xa9a9a9))
                            .child("数据集"),
                    ),
            )
            .child(svg_icon(ICON_CHEVRON_RIGHT, 14., hsla(MUTED_DIM)))
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(hsla(FG))
                    .child(format!("{}.{}", info.lib, info.name)),
            );

        let mut info_bar = h_flex()
            .h(px(32.))
            .flex_none()
            .px(px(14.))
            .gap_3()
            .items_center()
            .bg(hsla(0x1b1b1b))
            .border_t_1()
            .border_b_1()
            .border_color(hsla(BORDER));
        if !info.label.is_empty() {
            info_bar = info_bar.child(
                div()
                    .text_size(px(12.5))
                    .text_color(hsla(FG_BRIGHT))
                    .child(info.label.clone()),
            );
        }
        info_bar = info_bar
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(hsla(MUTED))
                    .child(format!("{} 行", info.nobs)),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(hsla(MUTED))
                    .child(format!("{} 列", info.nvar)),
            );
        if let DatasetStatus::Ready { loaded } = status {
            if (*loaded as u64) < info.nobs {
                info_bar = info_bar.child(
                    div()
                        .text_size(px(12.))
                        .text_color(hsla(0xcca700))
                        .child(format!("仅加载前 {loaded} 行")),
                );
            }
        }
        info_bar = info_bar.child(div().flex_1()).child(
            div()
                .text_size(px(11.5))
                .text_color(hsla(MUTED_DIM))
                .child("点击列头的排序图标可排序，拖动列边界可调整宽度"),
        );

        let body: AnyElement = match status {
            DatasetStatus::Loading => v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(hsla(MUTED))
                        .child(format!("正在加载数据集 {} ...", info.name)),
                )
                .into_any_element(),
            DatasetStatus::Error(e) => v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .px(px(32.))
                .gap_2()
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(hsla(0xf14c4c))
                        .child("无法打开数据集"),
                )
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(hsla(MUTED))
                        .child(e.clone()),
                )
                .into_any_element(),
            DatasetStatus::Ready { .. } => div()
                .size_full()
                .child(
                    DataTable::new(table)
                        .small()
                        .stripe(true)
                        .bordered(false)
                        .scroll_bounce(false)
                        .scrollbar_visible(true, true),
                )
                .into_any_element(),
        };

        v_flex()
            .size_full()
            .bg(hsla(EDITOR_BG))
            .child(crumbs)
            .child(info_bar)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .overflow_hidden()
                    .child(body),
            )
            .into_any_element()
    }

    // ---------- 底部面板 ----------
    fn render_bottom_panel(&self, entity: &Entity<IdeApp>, cx: &Context<IdeApp>) -> AnyElement {
        let panel_tab = |id: &'static str, label: String, selected: bool, target: BottomTab| {
            let app = entity.clone();
            let drag_label = label.clone();
            h_flex()
                .id(id)
                .h_full()
                .px_2()
                .items_center()
                .cursor_pointer()
                .text_size(px(12.))
                .text_color(hsla(if selected { FG_BRIGHT } else { MUTED }))
                .border_b_1()
                .border_color(hsla(if selected { ACCENT } else { CHROME_BG }))
                .when(!selected, |s| s.hover(|s| s.text_color(hsla(FG))))
                .on_click(move |_, _, cx| {
                    app.update(cx, |this, cx| {
                        this.bottom_tab = target;
                        cx.notify();
                    });
                })
                .on_drag(
                    PanelDrag { label: drag_label },
                    |drag, _, _, cx| cx.new(|_| drag.clone()),
                )
                .child(label)
        };

        let mut header_right: Vec<AnyElement> = Vec::new();
        if self.summary.errors > 0 {
            header_right.push(
                div()
                    .px(px(6.))
                    .rounded(px(4.))
                    .text_size(px(11.5))
                    .text_color(hsla(0xf14c4c))
                    .child(format!("错误 {}", self.summary.errors))
                    .into_any_element(),
            );
        }
        if self.summary.warnings > 0 {
            header_right.push(
                div()
                    .px(px(6.))
                    .rounded(px(4.))
                    .text_size(px(11.5))
                    .text_color(hsla(0xcca700))
                    .child(format!("警告 {}", self.summary.warnings))
                    .into_any_element(),
            );
        }
        if self.summary.notes > 0 {
            header_right.push(
                div()
                    .px(px(6.))
                    .rounded(px(4.))
                    .text_size(px(11.5))
                    .text_color(hsla(0x3794ff))
                    .child(format!("NOTE {}", self.summary.notes))
                    .into_any_element(),
            );
        }
        if let Some(ms) = self.last_elapsed_ms {
            header_right.push(
                div()
                    .px(px(6.))
                    .text_size(px(11.5))
                    .text_color(hsla(MUTED_DIM))
                    .child(format!("上次运行 {ms} ms"))
                    .into_any_element(),
            );
        }
        let clear_btn = {
            let app = entity.clone();
            Button::new("btn-clear-output")
                .ghost()
                .label("清空")
                .h(px(24.))
                .px_2()
                .rounded(px(5.))
                .text_size(px(12.))
                .text_color(hsla(MUTED))
                .on_click(move |_, _, cx| {
                    app.update(cx, |this, cx| this.clear_output(cx));
                })
        };

        let dataset_label = if self.datasets.is_empty() {
            "数据集".to_string()
        } else {
            format!("数据集 ({})", self.datasets.len())
        };
        let active_panel_label = match self.bottom_tab {
            BottomTab::Log => "SAS 日志",
            BottomTab::Listing => "结果 (Listing)",
            BottomTab::Datasets => "数据集",
        };
        let drag_grip = h_flex()
            .id("panel-drag-grip")
            .size(px(22.))
            .flex_none()
            .items_center()
            .justify_center()
            .rounded(px(4.))
            .cursor_move()
            .hover(|s| s.bg(hsla(HOVER_BG)))
            .on_drag(
                PanelDrag {
                    label: active_panel_label.to_string(),
                },
                |drag, _, _, cx| cx.new(|_| drag.clone()),
            )
            .child(grip_dots(hsla(MUTED)));
        let mut panel_header = h_flex()
            .id("panel-header")
            .h(px(34.))
            .flex_none()
            .pl(px(4.))
            .pr(px(8.))
            .gap_1()
            .items_center()
            .overflow_hidden()
            .bg(hsla(CHROME_BG))
            .border_b_1()
            .border_color(hsla(BORDER))
            .child(drag_grip)
            .child(panel_tab(
                "bottom-tab-log",
                "SAS 日志".to_string(),
                self.bottom_tab == BottomTab::Log,
                BottomTab::Log,
            ))
            .child(panel_tab(
                "bottom-tab-listing",
                "结果 (Listing)".to_string(),
                self.bottom_tab == BottomTab::Listing,
                BottomTab::Listing,
            ))
            .child(panel_tab(
                "bottom-tab-datasets",
                dataset_label,
                self.bottom_tab == BottomTab::Datasets,
                BottomTab::Datasets,
            ))
            .child(div().flex_1());
        if self.bottom_tab != BottomTab::Datasets {
            if self.panel_dock == DockTarget::Bottom {
                panel_header = panel_header.children(header_right);
            }
            panel_header = panel_header.child(clear_btn);
        }

        let panel_content: AnyElement = match self.bottom_tab {
            BottomTab::Log => {
                if self.log_lines.is_empty() {
                    v_flex()
                        .size_full()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(hsla(MUTED_DIM))
                                .child("尚无日志输出。按 F8 运行程序，SAS 日志将显示在这里。"),
                        )
                        .into_any_element()
                } else {
                    let log_count = self.log_lines.len();
                    div()
                        .relative()
                        .size_full()
                        .overflow_hidden()
                        .child(
                            uniform_list(
                                "log-lines",
                                log_count,
                                cx.processor(
                                    move |this, range: std::ops::Range<usize>, _window, cx| {
                                        let mono = cx.theme().mono_font_family.clone();
                                        let mut items: Vec<AnyElement> =
                                            Vec::with_capacity(range.len());
                                        for ix in range {
                                            let Some(line) = this.log_lines.get(ix) else {
                                                continue;
                                            };
                                            let color = match line.kind {
                                                LogKind::Error => hsla(0xf14c4c),
                                                LogKind::Warning => hsla(0xcca700),
                                                LogKind::Note => hsla(0x3794ff),
                                                LogKind::Statement => hsla(FG).opacity(0.72),
                                                LogKind::Separator => hsla(0x6e7681),
                                                LogKind::Normal => hsla(FG),
                                            };
                                            let text = if line.text.is_empty() {
                                                " ".to_string()
                                            } else {
                                                line.text.clone()
                                            };
                                            items.push(
                                                h_flex()
                                                    .w_full()
                                                    .h(px(18.))
                                                    .px(px(12.))
                                                    .items_center()
                                                    .overflow_hidden()
                                                    .child(
                                                        div()
                                                            .font_family(mono.clone())
                                                            .text_size(px(12.5))
                                                            .text_color(color)
                                                            .whitespace_nowrap()
                                                            .child(
                                                                SelectableText::new(
                                                                    ("log-line", ix),
                                                                    text,
                                                                )
                                                                .in_paint_order(),
                                                            ),
                                                    )
                                                    .into_any_element(),
                                            );
                                        }
                                        items
                                    },
                                ),
                            )
                            .track_scroll(&self.log_scroll)
                            .h_full(),
                        )
                        .child(
                            div()
                                .absolute()
                                .top_0()
                                .right_0()
                                .bottom_0()
                                .w(Scrollbar::width())
                                .child(
                                    Scrollbar::vertical(&self.log_scroll)
                                        .viewport_from_layout()
                                        .mode(ScrollbarMode::Always),
                                ),
                        )
                        .into_any_element()
                }
            }
            BottomTab::Listing => {
                if self.listing_lines.is_empty() {
                    v_flex()
                        .size_full()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(hsla(MUTED_DIM))
                                .child("尚无结果输出。执行 PROC PRINT 等过程后，LISTING 结果将显示在这里。"),
                        )
                        .into_any_element()
                } else {
                    let count = self.listing_lines.len();
                    div()
                        .size_full()
                        .child(
                            uniform_list(
                                "listing-lines",
                                count,
                                cx.processor(
                                    move |this, range: std::ops::Range<usize>, _window, cx| {
                                        let mono = cx.theme().mono_font_family.clone();
                                        let mut items: Vec<AnyElement> =
                                            Vec::with_capacity(range.len());
                                        for ix in range {
                                            let Some(line) = this.listing_lines.get(ix) else {
                                                continue;
                                            };
                                            let text = if line.is_empty() {
                                                " ".to_string()
                                            } else {
                                                line.clone()
                                            };
                                            items.push(
                                                h_flex()
                                                    .h(px(18.))
                                                    .px(px(12.))
                                                    .items_center()
                                                    .child(
                                                        div()
                                                            .font_family(mono.clone())
                                                            .text_size(px(12.5))
                                                            .text_color(hsla(FG))
                                                            .whitespace_nowrap()
                                                            .child(
                                                                SelectableText::new(
                                                                    ("listing-line", ix),
                                                                    text,
                                                                )
                                                                .in_paint_order(),
                                                            ),
                                                    )
                                                    .into_any_element(),
                                            );
                                        }
                                        items
                                    },
                                ),
                            )
                            .h_full(),
                        )
                        .into_any_element()
                }
            }
            BottomTab::Datasets => {
                if self.datasets.is_empty() {
                    v_flex()
                        .size_full()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(hsla(MUTED_DIM))
                                .child("尚无数据集。按 F8 运行程序后，创建的数据集将显示在这里，点击即可打开数据表。"),
                        )
                        .into_any_element()
                } else {
                    let count = self.datasets.len();
                    let list_app = entity.clone();
                    div()
                        .size_full()
                        .child(
                            uniform_list(
                                "dataset-list",
                                count,
                                cx.processor(
                                    move |this, range: std::ops::Range<usize>, _window, cx| {
                                        let mut items: Vec<AnyElement> =
                                            Vec::with_capacity(range.len());
                                        for ix in range {
                                            let Some(ds) = this.datasets.get(ix).cloned() else {
                                                continue;
                                            };
                                            let app = list_app.clone();
                                            let info = ds.clone();
                                            items.push(
                                                h_flex()
                                                    .id(("dataset-row", ix))
                                                    .h(px(24.))
                                                    .px(px(12.))
                                                    .gap_2()
                                                    .items_center()
                                                    .cursor_pointer()
                                                    .hover(|s| s.bg(hsla(HOVER_BG)))
                                                    .on_click(move |_, window, cx| {
                                                        let info = info.clone();
                                                        app.update(cx, |this, cx| {
                                                            this.open_dataset(info, window, cx)
                                                        });
                                                    })
                                                    .child(dataset_icon(14.))
                                                    .child(
                                                        div()
                                                            .font_family(
                                                                cx.theme().mono_font_family.clone(),
                                                            )
                                                            .text_size(px(12.5))
                                                            .text_color(hsla(FG_BRIGHT))
                                                            .child(format!(
                                                                "{}.{}",
                                                                ds.lib, ds.name
                                                            )),
                                                    )
                                                    .when(ds.updated, |s| {
                                                        s.child(
                                                            div()
                                                                .px(px(5.))
                                                                .rounded(px(3.))
                                                                .bg(hsla(0x1f3a2a))
                                                                .text_size(px(10.5))
                                                                .text_color(hsla(0x89d185))
                                                                .child("本次"),
                                                        )
                                                    })
                                                    .when(!ds.label.is_empty(), |s| {
                                                        s.child(
                                                            div()
                                                                .text_size(px(12.))
                                                                .text_color(hsla(MUTED))
                                                                .child(ds.label.clone()),
                                                        )
                                                    })
                                                    .child(div().flex_1())
                                                    .child(
                                                        div()
                                                            .text_size(px(11.5))
                                                            .text_color(hsla(MUTED_DIM))
                                                            .child(format!(
                                                                "{} 行 × {} 列",
                                                                ds.nobs, ds.nvar
                                                            )),
                                                    )
                                                    .into_any_element(),
                                            );
                                        }
                                        items
                                    },
                                ),
                            )
                            .h_full(),
                        )
                        .h_full()
                        .into_any_element()
                }
            }
        };

        let root = match self.panel_dock {
            DockTarget::Bottom => v_flex()
                .relative()
                .h(px(self.panel_height))
                .w_full()
                .flex_none()
                .bg(hsla(CHROME_BG))
                .border_t_1()
                .border_color(hsla(BORDER)),
            DockTarget::Left => v_flex()
                .relative()
                .w(px(self.panel_width))
                .h_full()
                .flex_none()
                .bg(hsla(CHROME_BG))
                .border_r_1()
                .border_color(hsla(BORDER)),
            DockTarget::Right => v_flex()
                .relative()
                .w(px(self.panel_width))
                .h_full()
                .flex_none()
                .bg(hsla(CHROME_BG))
                .border_l_1()
                .border_color(hsla(BORDER)),
        };
        let sash = match self.panel_dock {
            DockTarget::Bottom => resize_sash(
                "sash-panel-bottom",
                "sash-panel-bottom",
                SashAxis::Horizontal,
                true,
                self.active_resize == Some(ResizeDrag::PanelHeight),
                ResizeDrag::PanelHeight,
                entity,
            )
            .absolute()
            .top(px(0.))
            .left(px(0.)),
            DockTarget::Left => resize_sash(
                "sash-panel-left",
                "sash-panel-left",
                SashAxis::Vertical,
                false,
                self.active_resize == Some(ResizeDrag::PanelWidthLeft),
                ResizeDrag::PanelWidthLeft,
                entity,
            )
            .absolute()
            .top(px(0.))
            .right(px(0.)),
            DockTarget::Right => resize_sash(
                "sash-panel-right",
                "sash-panel-right",
                SashAxis::Vertical,
                true,
                self.active_resize == Some(ResizeDrag::PanelWidthRight),
                ResizeDrag::PanelWidthRight,
                entity,
            )
            .absolute()
            .top(px(0.))
            .left(px(0.)),
        };
        let log_focus = self.log_focus.clone();
        root.child(panel_header)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .overflow_hidden()
                    .track_focus(&self.log_focus)
                    .key_context("LogPanel")
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        log_focus.focus(window, cx);
                    })
                    .child(panel_content),
            )
            .child(sash)
            .into_any_element()
    }

    // ---------- 状态栏 ----------
    fn render_status_bar(
        &self,
        entity: &Entity<IdeApp>,
        status_color: Hsla,
    ) -> impl IntoElement {
        let active_tab = self.active_tab();
        let (ln, col) = active_tab
            .filter(|t| t.is_editor())
            .map(|t| (t.cursor_line, t.cursor_col))
            .unwrap_or((1, 1));
        let position: AnyElement = match active_tab.map(|t| &t.content) {
            Some(TabContent::Dataset { info, .. }) => div()
                .child(format!("{} 行 × {} 列", info.nobs, info.nvar))
                .into_any_element(),
            _ => div().child(format!("Ln {ln}, Col {col}")).into_any_element(),
        };
        let project_badge: Option<AnyElement> = if self
            .project_settings
            .show_project_name_in_status_bar
        {
            let app = entity.clone();
            let name = self.current_project_name();
            Some(
                h_flex()
                    .id("status-project")
                    .gap_1()
                    .items_center()
                    .px(px(4.))
                    .rounded(px(3.))
                    .cursor_pointer()
                    .hover(|s| s.bg(hsla(HOVER_BG)))
                    .on_click(move |_, window, cx| {
                        let new_window = app.read(cx).project_settings.open_in_new_window_when_clicking_in_status_bar;
                        app.update(cx, |this, cx| {
                            this.open_project_picker(new_window, window, cx)
                        });
                    })
                    .child(svg_icon(ICON_PROJECT, 13., hsla(MUTED)))
                    .child(div().text_color(hsla(FG)).child(name))
                    .into_any_element(),
            )
        } else {
            None
        };
        let status_app = entity.clone();
        let iom_app = entity.clone();
        h_flex()
            .h(px(22.))
            .flex_none()
            .w_full()
            .px(px(10.))
            .gap_3()
            .items_center()
            .bg(hsla(CHROME_BG))
            .border_t_1()
            .border_color(hsla(BORDER))
            .text_size(px(12.))
            .text_color(hsla(FG))
            .child(
                h_flex()
                    .id("status-connection")
                    .gap_1p5()
                    .items_center()
                    .px(px(4.))
                    .rounded(px(3.))
                    .cursor_pointer()
                    .hover(|s| s.bg(hsla(HOVER_BG)))
                    .on_click(move |_, window, cx| {
                        status_app.update(cx, |this, cx| {
                            this.open_iom_connect_modal(window, cx)
                        });
                    })
                    .child(div().size(px(8.)).rounded_full().bg(status_color))
                    .child(div().child(self.status_detail.clone())),
            )
            .child(
                h_flex()
                    .id("status-iom-config")
                    .flex_none()
                    .gap_1()
                    .items_center()
                    .px(px(5.))
                    .rounded(px(3.))
                    .cursor_pointer()
                    .hover(|s| s.bg(hsla(HOVER_BG)))
                    .on_click(move |_, window, cx| {
                        iom_app.update(cx, |this, cx| {
                            this.open_iom_connect_modal(window, cx)
                        });
                    })
                    .child(svg_icon(ICON_SETTINGS, 12., hsla(MUTED)))
                    .child(div().text_color(hsla(MUTED)).child("IOM 连接")),
            )
            .children(project_badge)
            .child(div().flex_1())
            .child(
                div()
                    .text_color(hsla(MUTED_DIM))
                    .child("F8 运行 · Ctrl+F 查找 · Ctrl+H 替换 · Ctrl+G 跳转到行 · Ctrl+S 保存"),
            )
            .child(position)
            .child(div().child("空格: 4"))
            .child(div().child("UTF-8"))
            .child(div().child("LF"))
            .child(div().child("SAS"))
            .child(
                Icon::new(IconName::Bell)
                    .with_size(px(14.))
                    .text_color(hsla(FG)),
            )
    }
}

impl Render for IdeApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let entity = cx.entity();

        let (status_color, _) = match &self.status {
            EngineStatus::Connecting => (hsla(0xcca700), "连接中"),
            EngineStatus::Ready => (hsla(0x89d185), "就绪"),
            EngineStatus::Running => (hsla(0x3794ff), "运行中"),
            EngineStatus::Failed(_) => (hsla(0xf14c4c), "未连接"),
        };

        if !cx.has_active_drag() {
            self.active_resize = None;
            self.dock_drop_target = None;
            self.tab_drop_target = None;
            self.tab_drag_source = None;
            self.split_drag_active = None;
        }

        let title_bar = self.render_title_bar(&entity);
        let activity_bar = self.render_activity_bar(&entity);
        let sidebar = self.render_sidebar(&entity, cx);
        let editor_area = self.render_editor_area(&entity, cx);
        let bottom_panel = self.render_bottom_panel(&entity, cx);
        let status_bar = self.render_status_bar(&entity, status_color);

        let build_editor = move || editor_area;

        let main_col: AnyElement = match (self.panel_visible, self.panel_dock) {
            (true, DockTarget::Bottom) => v_flex()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .h_full()
                .bg(hsla(EDITOR_BG))
                .child(build_editor())
                .child(bottom_panel)
                .into_any_element(),
            (true, DockTarget::Left) => h_flex()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .h_full()
                .items_stretch()
                .child(bottom_panel)
                .child(build_editor())
                .into_any_element(),
            (true, DockTarget::Right) => h_flex()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .h_full()
                .items_stretch()
                .child(build_editor())
                .child(bottom_panel)
                .into_any_element(),
            _ => build_editor().into_any_element(),
        };

        let mut body = h_flex()
            .id("workbench-body")
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .items_stretch()
            .on_drag_move(cx.listener(
                |this: &mut IdeApp,
                 event: &DragMoveEvent<ResizeDrag>,
                 _window: &mut Window,
                 cx: &mut Context<IdeApp>| {
                    let drag = *event.drag(&**cx);
                    this.on_resize_drag(&drag, event, cx);
                },
            ))
            .on_drag_move(cx.listener(
                |this: &mut IdeApp,
                 event: &DragMoveEvent<PanelDrag>,
                 _window: &mut Window,
                 cx: &mut Context<IdeApp>| {
                    this.on_panel_drag_move(event, cx);
                },
            ))
            .on_drag_move(cx.listener(
                |this: &mut IdeApp,
                 event: &DragMoveEvent<TabDrag>,
                 _window: &mut Window,
                 cx: &mut Context<IdeApp>| {
                    let source = {
                        let drag = event.drag(&**cx);
                        (drag.group_id, drag.tab_index)
                    };
                    this.set_tab_drag_state(Some(source), None, cx);
                },
            ))
            .on_drop(cx.listener(
                |this: &mut IdeApp,
                 drag: &PanelDrag,
                 _window: &mut Window,
                 cx: &mut Context<IdeApp>| {
                    this.on_panel_drop(drag, cx);
                },
            ))
            .on_drop(cx.listener(
                |this: &mut IdeApp,
                 drag: &TabDrag,
                 window: &mut Window,
                 cx: &mut Context<IdeApp>| {
                    this.on_tab_drop(drag, window, cx);
                },
            ))
            .on_drop(cx.listener(
                |this: &mut IdeApp,
                 _drag: &SplitDrag,
                 _window: &mut Window,
                 cx: &mut Context<IdeApp>| {
                    if this.split_drag_active.take().is_some() {
                        cx.notify();
                    }
                },
            ))
            .child(activity_bar);
        if self.sidebar_visible {
            body = body.child(sidebar);
        }
        body = body.child(main_col);
        if let Some(target) = self.dock_drop_target {
            body = body.child(
                h_flex()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(px(ACTIVITY_BAR_WIDTH))
                    .right_0()
                    .child(drop_zone(DockTarget::Left, target))
                    .child(drop_zone(DockTarget::Bottom, target))
                    .child(drop_zone(DockTarget::Right, target)),
            );
        }

        let mut root = v_flex()
            .relative()
            .size_full()
            .bg(hsla(EDITOR_BG))
            .text_color(hsla(FG))
            .on_action(
                cx.listener(
                    |this: &mut IdeApp, _: &RunAll, window: &mut Window, cx: &mut Context<IdeApp>| {
                        this.run_all(window, cx);
                    },
                ),
            )
            .on_action(
                cx.listener(
                    |this: &mut IdeApp,
                     _: &RunSelection,
                     window: &mut Window,
                     cx: &mut Context<IdeApp>| {
                        this.run_selection(window, cx);
                    },
                ),
            )
            .on_action(
                cx.listener(
                    |this: &mut IdeApp,
                     _: &NewFile,
                     window: &mut Window,
                     cx: &mut Context<IdeApp>| {
                        this.new_untitled(None, window, cx);
                    },
                ),
            )
            .on_action(
                cx.listener(
                    |this: &mut IdeApp,
                     _: &OpenFile,
                     window: &mut Window,
                     cx: &mut Context<IdeApp>| {
                        this.open_dialog(window, cx);
                    },
                ),
            )
            .on_action(
                cx.listener(
                    |this: &mut IdeApp,
                     _: &SaveFile,
                     window: &mut Window,
                     cx: &mut Context<IdeApp>| {
                        this.save_active(window, cx);
                    },
                ),
            )
            .on_action(
                cx.listener(
                    |this: &mut IdeApp,
                     _: &CancelRun,
                     window: &mut Window,
                     cx: &mut Context<IdeApp>| {
                        this.cancel_run(window, cx);
                    },
                ),
            )
            .on_action(
                cx.listener(
                    |this: &mut IdeApp,
                     _: &EditorFind,
                     window: &mut Window,
                     cx: &mut Context<IdeApp>| {
                        this.open_editor_search(false, window, cx);
                    },
                ),
            )
            .on_action(
                cx.listener(
                    |this: &mut IdeApp,
                     _: &EditorReplace,
                     window: &mut Window,
                     cx: &mut Context<IdeApp>| {
                        this.open_editor_search(true, window, cx);
                    },
                ),
            )
            .on_action(
                cx.listener(
                    |this: &mut IdeApp,
                     _: &GoToLine,
                     window: &mut Window,
                     cx: &mut Context<IdeApp>| {
                        this.open_goto(window, cx);
                    },
                ),
            )
            .on_action(
                cx.listener(
                    |this: &mut IdeApp,
                     _: &Escape,
                     window: &mut Window,
                     cx: &mut Context<IdeApp>| {
                        this.dismiss_overlays(window, cx);
                    },
                ),
            )
            .child(title_bar)
            .child(body)
            .child(status_bar);
        if self.save_project_open {
            root = root.child(self.render_save_project_modal(&entity, cx));
        }
        if self.picker_open {
            root = root.child(self.render_project_picker_modal(&entity, cx));
        }
        if self.iom_open {
            root = root.child(self.render_iom_connect_modal(&entity, cx));
        }
        root
    }
}
