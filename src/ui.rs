//! SAS IDE 主界面（参照 rscode / VS Code Dark Modern）：自定义标题栏、活动栏、资源管理器、
//! 圆角标签、面包屑、VS Code 配色编辑器、日志/结果面板与状态栏。

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;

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
    ThemeMode, TitleBar, h_flex, v_flex,
};
use gpui_kit::base::{InteractiveElementExt as _, SelectableText};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::projects::{
    DetectedKind, DetectedProject, Project, ProjectSettings, ProjectSort, display_path_for_save,
    ensure_projects_file, ensure_settings_file, git_branch, load_projects,
    load_settings, normalize_path, now_unix, path_key, projects_file, resolve_path, save_projects,
    save_settings, scan_projects, search, settings_file,
};
use crate::sas::eg_config::{self, EgIomProfile};
use crate::sas::engine::{
    ConnectionConfig, DatasetInfo, DatasetPayload, EngineEvent, EngineHandle, LibraryInfo,
};
use crate::sas::log::{LogKind, LogLine, LogSummary, export_log_bytes, parse_log};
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
        WorkspaceFind,
        WorkspaceReplace,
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

    fn is_sas(&self) -> bool {
        self.is_editor() && self.path.as_deref().is_none_or(is_sas_path)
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

struct WorkspaceSearch {
    query: Entity<InputState>,
    replacement: Entity<InputState>,
    include: Entity<InputState>,
    exclude: Entity<InputState>,
    _subscriptions: Vec<Subscription>,
    replace_mode: bool,
    match_case: bool,
    whole_word: bool,
    regex: bool,
    only: Option<HashSet<PathBuf>>,
    // None 表示默认全选；手动选择后只保留明确选中的路径，刷新不会扩大范围。
    selection: Option<HashSet<PathBuf>>,
    results: Option<Arc<search::Results>>,
    collapsed: HashSet<usize>,
    rows: Vec<(usize, Option<usize>)>,
    ticket: Arc<()>,
    searching: bool,
    confirming: bool,
    replacing: bool,
    message: String,
}

impl WorkspaceSearch {
    fn new(window: &mut Window, cx: &mut Context<IdeApp>) -> Self {
        let query = cx.new(|cx| InputState::new(window, cx).placeholder("搜索"));
        let replacement = cx.new(|cx| InputState::new(window, cx).placeholder("替换为（留空即删除）"));
        let include = cx.new(|cx| InputState::new(window, cx).placeholder("包含文件：默认 *.sas"));
        let exclude = cx.new(|cx| InputState::new(window, cx).placeholder("排除文件：如 **/old/**"));
        let mut subscriptions = Vec::new();
        for input in [&query, &include, &exclude] {
            subscriptions.push(cx.subscribe(input, |this, _, event: &InputEvent, cx| match event {
                InputEvent::Change => this.run_workspace_search(true, cx),
                InputEvent::PressEnter { .. } => this.run_workspace_search(false, cx),
                _ => {}
            }));
        }
        subscriptions.push(cx.subscribe(&replacement, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.search.confirming = false;
                cx.notify();
            }
        }));
        Self {
            query,
            replacement,
            include,
            exclude,
            _subscriptions: subscriptions,
            replace_mode: false,
            match_case: false,
            whole_word: false,
            regex: false,
            only: None,
            selection: None,
            results: None,
            collapsed: HashSet::new(),
            rows: Vec::new(),
            ticket: Arc::new(()),
            searching: false,
            confirming: false,
            replacing: false,
            message: String::new(),
        }
    }

    fn rebuild_rows(&mut self) {
        self.rows.clear();
        if let Some(results) = &self.results {
            for (i, file) in results.files.iter().enumerate() {
                self.rows.push((i, None));
                if !self.collapsed.contains(&i) {
                    self.rows.extend((0..file.hits.len()).map(|j| (i, Some(j))));
                }
            }
        }
    }

    fn is_checked(&self, path: &Path) -> bool {
        self.selection.as_ref().is_none_or(|paths| paths.contains(path))
    }

    fn check_file(&mut self, path: &Path, checked: bool) {
        let Some(results) = &self.results else { return };
        let paths = self.selection.get_or_insert_with(|| {
            results.files.iter().map(|f| f.path.clone()).collect()
        });
        if checked {
            paths.insert(path.to_path_buf());
        } else {
            paths.remove(path);
        }
        self.confirming = false;
    }
}

fn search_preview(text: &str, hit: &search::Hit) -> StyledText {
    let start = hit.range.start;
    let end = hit.range.end;
    let before = text[..start].char_indices().rev().take(12)
        .take_while(|(_, ch)| *ch != '\n').last().map_or(start, |(i, _)| i);
    let mut snippet = text[before..start].trim_start().replace('\t', " ");
    let left = snippet.len();
    if start == end {
        snippet.push('│');
    } else {
        snippet.extend(text[start..end].chars().take(80).map(|ch| match ch {
            '\n' | '\r' | '\t' => ' ',
            other => other,
        }));
    }
    let right = snippet.len();
    snippet.extend(text[end..].chars().take(60).take_while(|ch| !matches!(ch, '\r' | '\n')));
    StyledText::new(snippet).with_highlights([(left..right, HighlightStyle {
        background_color: Some(hsla(0x674b26)),
        color: Some(hsla(FG_BRIGHT)),
        ..Default::default()
    })])
}

const LOG_ROW_HEIGHT: f32 = 18.;
const LOG_PADDING: f32 = 12.;
const LOG_FONT_SIZE: f32 = 12.5;

// 选区属于整份日志，不依赖 uniform_list 当前挂载的行。列是 UTF-8 字节偏移。
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
struct LogPoint {
    row: usize,
    byte: usize,
}

#[derive(Default)]
struct LogSelection {
    anchor: LogPoint,
    head: LogPoint,
    drag: Option<Point<Pixels>>,
    edge_since: Option<std::time::Instant>,
}

impl LogSelection {
    fn stop_drag(&mut self) {
        self.drag = None;
        self.edge_since = None;
    }

    fn ordered(&self) -> (LogPoint, LogPoint) {
        (self.anchor.min(self.head), self.anchor.max(self.head))
    }

    // 换行单独处理：绘制时占一格，复制时保留真正的换行（包括空行）。
    fn row_range(&self, row: usize, len: usize) -> Option<(std::ops::Range<usize>, bool)> {
        let (start, end) = self.ordered();
        if row < start.row || row > end.row || start == end {
            return None;
        }
        let left = if row == start.row { start.byte } else { 0 };
        let right = if row == end.row { end.byte } else { len };
        Some((left..right, row < end.row))
    }

    fn styled_line(&self, row: usize, line: &str, color: Hsla) -> StyledText {
        let mut text = line.to_owned();
        let Some((mut range, newline)) = self.row_range(row, text.len()) else {
            return StyledText::new(text);
        };
        if newline {
            text.push(' ');
            range.end += 1;
        }
        StyledText::new(text).with_highlights([(range, HighlightStyle {
            background_color: Some(color),
            ..Default::default()
        })])
    }

    fn text(&self, lines: &[LogLine]) -> String {
        let (start, end) = self.ordered();
        let mut text = String::new();
        for (row, line) in lines.iter().enumerate().take(end.row + 1).skip(start.row) {
            if let Some((range, newline)) = self.row_range(row, line.text.len()) {
                text.push_str(&line.text[range]);
                if newline {
                    text.push('\n');
                }
            }
        }
        text
    }
}

pub struct IdeApp {
    engine: EngineHandle,
    status: EngineStatus,
    status_detail: String,
    workspace_dir: PathBuf,
    explorer: FileTree,
    search: WorkspaceSearch,
    pending_runs: VecDeque<PathBuf>,
    running_file: Option<PathBuf>,
    groups: Vec<EditorGroup>,
    layout: Option<LayoutNode>,
    active_group_id: u64,
    next_id: u64,
    tab_drop_target: Option<TabDropTarget>,
    tab_drag_source: Option<(u64, usize)>,
    pending_external_paths: Option<ExternalPaths>,
    split_drag_active: Option<u64>,
    log_lines: Vec<LogLine>,
    log_scroll: UniformListScrollHandle,
    log_focus: FocusHandle,
    log_selection: LogSelection,
    summary: LogSummary,
    listing_lines: Vec<String>,
    datasets: Vec<DatasetInfo>,
    libraries: Vec<LibraryInfo>,
    library_error: Option<String>,
    refreshing_libraries: bool,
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

// 与精确搜索使用相同的工作区相对路径，避免通过目录别名打开时漏掉未保存的编辑。
fn workspace_file_path(root: &Path, path: PathBuf) -> PathBuf {
    let (Ok(base), Ok(file)) = (std::fs::canonicalize(root), std::fs::canonicalize(&path)) else {
        return path;
    };
    match file.strip_prefix(base) {
        Ok(relative) => root.join(relative),
        Err(_) => path,
    }
}

fn is_sas_path(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("sas"))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FileKind {
    Folder { expanded: bool },
    File,
    Special,
    Hint(&'static str),
}

struct FileRow {
    path: PathBuf,
    depth: usize,
    kind: FileKind,
}

impl FileRow {
    fn file(&self) -> Option<&PathBuf> {
        (self.kind == FileKind::File).then_some(&self.path)
    }
}

struct FileTree {
    rows: Vec<FileRow>,
    collapsed: bool,
    selected: HashSet<PathBuf>,
    anchor: Option<PathBuf>,
    scroll: UniformListScrollHandle,
}

impl FileTree {
    fn new(root: &Path) -> Self {
        Self {
            rows: Self::children(root, 0),
            collapsed: false,
            selected: HashSet::new(),
            anchor: None,
            scroll: UniformListScrollHandle::new(),
        }
    }

    fn first_program(&self) -> Option<PathBuf> {
        self.rows.iter().filter(|row| row.depth == 0).filter_map(FileRow::file)
            .find(|path| is_sas_path(path)).cloned()
    }

    // 仅枚举一层，不应用项目扫描或搜索的忽略规则。链接和联接点只展示，不跟随。
    fn children(dir: &Path, depth: usize) -> Vec<FileRow> {
        let hint = |text| FileRow { path: dir.to_owned(), depth, kind: FileKind::Hint(text) };
        let Ok(entries) = std::fs::read_dir(dir) else {
            return vec![hint("无法读取此文件夹")];
        };
        let mut rows = Vec::new();
        let mut incomplete = false;
        for entry in entries {
            let Ok(entry) = entry else {
                incomplete = true;
                continue;
            };
            let kind = match entry.metadata() {
                Ok(meta) if is_link(&meta) => FileKind::Special,
                Ok(meta) if meta.is_dir() => FileKind::Folder { expanded: false },
                Ok(meta) if meta.is_file() => FileKind::File,
                _ => FileKind::Special,
            };
            rows.push(FileRow { path: entry.path(), depth, kind });
        }
        rows.sort_by_cached_key(|row| {
            (!matches!(row.kind, FileKind::Folder { .. }), file_title(&row.path).to_lowercase())
        });
        if incomplete {
            rows.push(hint("部分条目无法读取"));
        } else if rows.is_empty() {
            rows.push(hint("空文件夹"));
        }
        rows
    }

    fn toggle(&mut self, index: usize) {
        let Some(row) = self.rows.get_mut(index) else { return };
        let FileKind::Folder { expanded } = &mut row.kind else { return };
        *expanded = !*expanded;
        let start = index + 1;
        let depth = row.depth;
        if *expanded {
            let children = Self::children(&row.path, depth + 1);
            self.rows.splice(start..start, children);
        } else {
            let count = self.rows[start..].iter().take_while(|r| r.depth > depth).count();
            for row in self.rows.drain(start..start + count) {
                self.selected.remove(&row.path);
                if self.anchor.as_ref() == Some(&row.path) {
                    self.anchor = None;
                }
            }
        }
    }

    fn refresh(&mut self, root: &Path) {
        let expanded: HashSet<_> = self.rows.drain(..)
            .filter(|row| matches!(row.kind, FileKind::Folder { expanded: true }))
            .map(|row| row.path).collect();
        let mut pending = Self::children(root, 0);
        pending.reverse();
        while let Some(mut row) = pending.pop() {
            if let FileKind::Folder { expanded: open } = &mut row.kind {
                if expanded.contains(&row.path) {
                    *open = true;
                    pending.extend(Self::children(&row.path, row.depth + 1).into_iter().rev());
                }
            }
            self.rows.push(row);
        }
        let visible: HashSet<_> = self.rows.iter().filter_map(FileRow::file).collect();
        self.selected.retain(|p| visible.contains(p));
        self.anchor = self.anchor.take().filter(|p| visible.contains(p));
    }
}

fn is_link(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    meta.is_symlink()
}

fn read_editor_text(path: &Path) -> std::io::Result<String> {
    use std::io::{Error, Read};
    const LIMIT: u64 = 16 * 1024 * 1024;
    let file = std::fs::File::open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() > LIMIT {
        return Err(Error::other("仅支持打开不超过 16 MiB 的文本文件"));
    }
    let mut bytes = Vec::new();
    file.take(LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LIMIT || bytes.contains(&0) {
        return Err(Error::other("文件过大或包含二进制数据"));
    }
    String::from_utf8(bytes).map_err(|_| Error::other("不是有效的 UTF-8 文本"))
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
            .map(|dir| std::path::absolute(&dir).unwrap_or(dir))
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from("."));
        let explorer = FileTree::new(&workspace_dir);

        // 无窗口测试只使用传入的临时工作区，不加载用户项目或连接 SAS。
        let (projects, projects_error, project_settings) = if cfg!(test) {
            (Vec::new(), None, ProjectSettings::default())
        } else {
            let _ = ensure_projects_file();
            let _ = ensure_settings_file();
            let (projects, error) = match load_projects() {
                Ok(list) => (list, None),
                Err(e) => (Vec::new(), Some(e)),
            };
            (projects, error, load_settings().unwrap_or_default())
        };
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
        let (persisted_iom, iom_config_error) = if cfg!(test) {
            (None, None)
        } else {
            match crate::iom_config::load() {
                Ok(cfg) => (Some(cfg), None),
                Err(e) => (None, Some(e)),
            }
        };
        let (initial_host, initial_port, initial_user, initial_password) =
            if !cfg!(test) && !env_conn.is_local_default() {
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
            #[cfg(not(test))]
            engine: EngineHandle::spawn(),
            #[cfg(test)]
            engine: EngineHandle::disconnected(),
            status: EngineStatus::Connecting,
            status_detail: "正在连接 SAS 9.4 工作区...".to_string(),
            workspace_dir,
            explorer,
            search: WorkspaceSearch::new(window, cx),
            pending_runs: VecDeque::new(),
            running_file: None,
            groups: Vec::new(),
            layout: None,
            active_group_id: 0,
            next_id: 1,
            tab_drop_target: None,
            tab_drag_source: None,
            pending_external_paths: None,
            split_drag_active: None,
            log_lines: Vec::new(),
            log_scroll: UniformListScrollHandle::new(),
            log_focus: cx.focus_handle(),
            log_selection: LogSelection::default(),
            summary: LogSummary::default(),
            listing_lines: Vec::new(),
            datasets: Vec::new(),
            libraries: Vec::new(),
            library_error: None,
            refreshing_libraries: false,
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

        if let Some(first) = this.explorer.first_program() {
            this.open_path(first, window, cx);
        }
        if this.active_tab().is_none() {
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
                self.clear_workspace_data();
                self.apply_libraries(libraries);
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
                self.clear_workspace_data();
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
                    self.clear_workspace_data();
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
                self.follow_log();
                self.apply_libraries(libraries);
                match datasets {
                    Ok(datasets) => {
                        self.datasets = datasets;
                        self.refresh_open_dataset_tabs();
                    }
                    Err(e) => {
                        for d in &mut self.datasets {
                            d.updated = false;
                        }
                        self.push_log_lines(LogKind::Warning, &format!("[SASIDE] 刷新数据集列表失败：{e}"));
                    }
                }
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
            EngineEvent::LibrariesRefreshed(result) => {
                if self.refreshing_libraries {
                    self.refreshing_libraries = false;
                    self.apply_libraries(result);
                }
            }
            EngineEvent::LibraryMembers { lib, result } => {
                let key = lib.to_ascii_uppercase();
                // 切换工作区或取消分配后，旧请求不应重新填充成员缓存。
                if !matches!(self.library_members.get(&key), Some(LibMembers::Loading)) {
                    return;
                }
                let members = match result {
                    Ok(members) => LibMembers::Ready(members),
                    Err(e) => {
                        self.push_log_lines(LogKind::Warning, &format!("[SASIDE] 读取库 {key} 失败：{e}"));
                        LibMembers::Error(e)
                    }
                };
                self.library_members.insert(key, members);
            }
            EngineEvent::Stopped => {
                self.clear_workspace_data();
                self.status = EngineStatus::Failed("已停止".to_string());
                self.status_detail = "SAS 引擎已停止".to_string();
                self.running_file = None;
                self.pending_runs.clear();
            }
        }
        cx.notify();
    }

    fn clear_workspace_data(&mut self) {
        self.refreshing_libraries = false;
        self.library_error = None;
        self.libraries.clear();
        self.expanded_libs.clear();
        self.library_members.clear();
        self.datasets.clear();
        // 同名库（特别是 WORK）在新会话中可能完全不同。只移除数据集，保留编辑器及未保存内容。
        let mut empty_groups = Vec::new();
        for group in &mut self.groups {
            if !group.tabs.iter().any(Tab::is_dataset) {
                continue;
            }
            let active = group.tabs.iter().take(group.active_tab).filter(|t| t.is_editor()).count();
            group.tabs.retain(Tab::is_editor);
            group.active_tab = active.min(group.tabs.len().saturating_sub(1));
            if group.tabs.is_empty() {
                empty_groups.push(group.id);
            }
        }
        for id in empty_groups {
            self.remove_group(id);
        }
    }

    fn apply_libraries(&mut self, result: Result<Vec<LibraryInfo>, String>) {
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
            }
            Err(e) => {
                self.push_log_lines(LogKind::Warning, &format!("[SASIDE] 刷新逻辑库失败：{e}"));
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

    fn reset_editors(&mut self) {
        self.groups.clear();
        self.layout = None;
        self.active_group_id = 0;
        self.tab_drop_target = None;
        self.tab_drag_source = None;
        self.pending_external_paths = None;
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
                self.split_with_tab(group_id, side, tab);
                self.focus_active_editor(window, cx);
            }
        }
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

    fn new_editor(text: &str, sas: bool, window: &mut Window, cx: &mut Context<Self>) -> Entity<EditorState> {
        cx.new(|cx| {
            let mut state = EditorState::new(window, cx).default_value(text.to_string());
            if sas {
                state = state.language("sas");
                state.set_highlighter_factory(sas_highlighter_factory(), cx);
            }
            state
        })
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
        let editor = Self::new_editor(text, path.as_deref().is_none_or(is_sas_path), window, cx);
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
        let tab = Tab {
            path,
            title,
            dirty: false,
            content: TabContent::Editor(editor.clone()),
            cursor_line: 1,
            cursor_col: 1,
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
        editor.update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    fn open_path(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.open_paths(&[path], None, window, cx);
    }

    fn accepts_file_drop(&self) -> bool {
        !self.search.replacing && !self.iom_open && !self.picker_open && !self.save_project_open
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
        self.open_paths(paths.paths(), Some(target), window, cx);
    }

    fn open_paths(
        &mut self,
        paths: &[PathBuf],
        mut target: Option<TabDropTarget>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for path in paths {
            let path = std::path::absolute(path).unwrap_or_else(|_| path.clone());
            let path = workspace_file_path(&self.workspace_dir, path);
            let key = path_key(&path.to_string_lossy());
            if let Some((gid, ti)) = self.groups.iter().find_map(|g| {
                g.tabs
                    .iter()
                    .position(|t| t.path.as_ref().is_some_and(|p| path_key(&p.to_string_lossy()) == key))
                    .map(|ti| (g.id, ti))
            }) {
                self.activate_tab(gid, ti, window, cx);
                continue;
            }
            if path.is_dir() {
                self.push_error(format!("已跳过文件夹 {}，请使用“打开文件夹”", path.display()));
                cx.notify();
                continue;
            }
            let text = match read_editor_text(&path) {
                Ok(text) => text,
                Err(e) => {
                    self.push_error(format!("无法读取 {}: {e}", path.display()));
                    cx.notify();
                    continue;
                }
            };
            let title = file_title(&path);
            self.push_tab(Some(path), title, &text, target, window, cx);
            // 首个可读的新文件才创建分屏；其余文件沿用落点，不受中途激活旧标签影响。
            let group_id = self.active_group_id;
            target = Some(match target {
                Some(TabDropTarget::TabBar { index, .. }) => TabDropTarget::TabBar {
                    group_id,
                    index: index + 1,
                },
                _ => TabDropTarget::Center { group_id },
            });
        }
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
            let raw = display_path_for_save(folder.path());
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
            let result = std::fs::write(&path, bytes);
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
        if self.search.replacing {
            return;
        }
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
        if self.search.replacing {
            self.push_error("正在替换，请稍后再保存".into());
            cx.notify();
            return;
        }
        match std::fs::write(&path, text.as_bytes()) {
            Ok(()) => {
                if let Some(tab) = self
                    .groups
                    .iter_mut()
                    .find(|g| g.id == gid)
                    .and_then(|g| g.tabs.get_mut(idx))
                {
                    tab.dirty = false;
                    tab.path = Some(workspace_file_path(&self.workspace_dir, path.clone()));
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
        if self.search.replacing || idx >= self.groups[gi].tabs.len() {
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
        self.explorer.refresh(&self.workspace_dir);
    }

    fn on_explorer_click(
        &mut self,
        index: usize,
        mods: Modifiers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tree = &mut self.explorer;
        let Some(path) = tree.rows.get(index).and_then(FileRow::file).cloned() else { return };
        if mods.shift {
            let anchor = tree.anchor.as_ref()
                .and_then(|p| tree.rows.iter().position(|r| r.file() == Some(p)))
                .unwrap_or(index);
            tree.selected = tree.rows[anchor.min(index)..=anchor.max(index)]
                .iter().filter_map(FileRow::file).cloned().collect();
            tree.anchor = Some(tree.rows[anchor].path.clone());
        } else if mods.control {
            if !tree.selected.remove(&path) {
                tree.selected.insert(path.clone());
            }
            tree.anchor = Some(path);
        } else {
            tree.selected = [path.clone()].into();
            tree.anchor = Some(path.clone());
            self.open_path(path, window, cx);
        }
        cx.notify();
    }

    fn on_explorer_right_click(&mut self, path: &Path, cx: &mut Context<Self>) {
        if !self.explorer.selected.contains(path) {
            self.explorer.selected = [path.to_owned()].into();
            self.explorer.anchor = Some(path.to_owned());
            cx.notify();
        }
    }

    fn run_explorer_selected(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let paths: Vec<PathBuf> = self.explorer.rows.iter()
            .filter_map(FileRow::file)
            .filter(|p| is_sas_path(p) && self.explorer.selected.contains(*p))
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
            match read_editor_text(&path) {
                Ok(code) if code.trim().is_empty() => continue,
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

    fn activate_view(&mut self, view: ActivityView, window: &mut Window, cx: &mut Context<Self>) {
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

    // ---------- Project Manager ----------
    fn push_log_lines(&mut self, kind: LogKind, text: &str) {
        for line in text.lines() {
            self.log_lines.push(LogLine {
                kind,
                text: line.to_string(),
            });
        }
        self.follow_log();
    }

    fn follow_log(&self) {
        if self.log_selection.drag.is_none() {
            self.log_scroll.scroll_to_bottom();
        }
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
        if self.search.replacing {
            self.status_detail = "正在替换，请稍后切换项目".into();
            cx.notify();
            return;
        }
        let target_key = path_key(&root);
        self.sidebar_visible = true;
        self.active_view = ActivityView::Explorer;
        if target_key == path_key(&self.workspace_dir.to_string_lossy()) {
            self.explorer.collapsed = false;
            self.refresh_files();
            let name = self.current_project_name();
            self.status_detail = format!("当前项目：{name}");
            self.focus_active_editor(window, cx);
            cx.notify();
            return;
        }
        self.reset_editors();
        self.search = WorkspaceSearch::new(window, cx);
        self.workspace_dir = std::path::absolute(&path).unwrap_or_else(|_| path.clone());
        self.explorer = FileTree::new(&self.workspace_dir);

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
        if let Some(first) = self.explorer.first_program() {
            self.open_path(first, window, cx);
        }
        if self.active_tab().is_none() {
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
        } else if self.search.confirming {
            self.search.confirming = false;
            cx.notify();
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

    fn open_workspace_search(
        &mut self,
        replace: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.search.replacing {
            return;
        }
        self.goto_open = false;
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
            let buffer = search::Buffer { text: editor.read(cx).text().to_string(), dirty: tab.dirty };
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
        self.open_path(file.path.clone(), window, cx);
        let Some(editor) = self.active_tab()
            .filter(|t| t.path.as_ref().is_some_and(|p| path_key(&p.to_string_lossy()) == key))
            .and_then(Tab::editor).cloned() else { return };
        if editor.read(cx).text().to_string() != file.text {
            self.run_workspace_search(false, cx);
            self.search.message = "内容已变化，正在刷新匹配项".into();
            return;
        }
        editor.update(cx, |state, cx| state.set_selected_range(hit.range.clone(), cx));
    }

    fn replace_checked(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
            (results, report)
        });
        cx.spawn_in(window, async move |this, cx| {
            let (results, report) = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.finish_workspace_replace(&results, report, window, cx);
            });
        }).detach();
    }

    fn finish_workspace_replace(
        &mut self,
        results: &search::Results,
        report: search::Report,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.search.replacing = false;
        let (mut files, mut hits, mut unsaved) = (0, 0, 0);
        let mut errors = report.errors;
        for change in report.changes {
            let file = &results.files[change.index];
            let key = path_key(&file.path.to_string_lossy());
            let mut updated = false;
            for tab in self.groups.iter_mut().flat_map(|g| &mut g.tabs) {
                let Some(path) = &tab.path else { continue };
                if path_key(&path.to_string_lossy()) != key {
                    continue;
                }
                let Some(editor) = tab.editor() else { continue };
                if tab.dirty != change.buffer_only || editor.read(cx).text().to_string() != file.text {
                    errors.push(format!("{}：编辑器已变化，未覆盖编辑内容", path.display()));
                    continue;
                }
                editor.update(cx, |state, cx| {
                    if change.buffer_only {
                        state.replace_all(change.text.clone(), window, cx);
                    } else {
                        state.set_value(change.text.clone(), window, cx);
                    }
                });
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
            text: "[SASIDE] 快捷键：F8 运行全部 · F3 运行选中 · Ctrl+N 新建 · Ctrl+O 打开 · Ctrl+S 保存 · Ctrl+F 查找 · Ctrl+H 替换 · Ctrl+Shift+F 全局搜索 · Ctrl+Shift+H 全局替换 · Ctrl+G 跳转到行 · Ctrl+Z 撤销 · Ctrl+Y 重做 · Ctrl+A 全选".to_string(),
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
        let Some(editor) = self.active_tab().filter(|t| t.is_sas()).and_then(Tab::editor) else {
            return;
        };
        let code = editor.read(cx).value().to_string();
        let path = self.active_tab().and_then(|tab| tab.path.clone());
        self.submit_code(code, path, cx);
    }

    fn run_selection(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.active_tab().filter(|t| t.is_sas()).and_then(Tab::editor) else {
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
        self.log_selection = LogSelection::default();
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
        let can_run = self.active_tab().is_some_and(Tab::is_sas);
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
                menu_item(&e, "在文件中查找…", |this, w, cx| {
                    this.open_workspace_search(false, w, cx)
                })
                .action(Box::new(WorkspaceFind)),
            )
            .item(
                menu_item(&e, "在文件中替换…", |this, w, cx| {
                    this.open_workspace_search(true, w, cx)
                })
                .action(Box::new(WorkspaceReplace)),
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
                .disabled(!can_run),
            )
            .item(
                menu_item(&e, "运行选中内容", |this, w, cx| {
                    this.run_selection(w, cx)
                })
                .disabled(!can_run),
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
                    .on_click(move |_, window, cx| {
                        app.update(cx, |this, cx| this.activate_view(view, window, cx));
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
                "正在连接 SAS 工作区...".to_string()
            } else if self.refreshing_libraries {
                "正在刷新逻辑库...".to_string()
            } else if let Some(error) = &self.library_error {
                format!("读取逻辑库失败：{error}")
            } else if matches!(self.status, EngineStatus::Failed(_)) {
                "未连接 SAS 工作区，请检查连接配置。".to_string()
            } else {
                "当前会话暂无逻辑库。".to_string()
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
                                    .test_support()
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
                                    .test_support()
                                    .h(px(24.))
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
                            let tooltip = text.clone();
                            items.push(
                                h_flex()
                                    .id(("library-hint", ix))
                                    .h(px(24.))
                                    .tooltip(move |w, cx| {
                                        gpui_kit::component::tooltip::Tooltip::new(tooltip.clone()).build(w, cx)
                                    })
                                    .pl(px(34.))
                                    .pr(px(8.))
                                    .items_center()
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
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

    // ---------- 工作区搜索 ----------
    fn render_search_actions(&self, cx: &Context<Self>) -> AnyElement {
        let panel = &self.search;
        h_flex()
            .gap_1()
            .child(
                Button::new("search-replace-mode")
                    .xsmall().ghost().compact()
                    .label("替换")
                    .tooltip("切换替换 (Ctrl+Shift+H)")
                    .selected(panel.replace_mode).toggled(panel.replace_mode)
                    .disabled(panel.replacing)
                    .on_click(cx.listener(|this, _, window, cx| {
                        let panel = &mut this.search;
                        panel.replace_mode = !panel.replace_mode;
                        panel.confirming = false;
                        let input = if panel.replace_mode { &panel.replacement } else { &panel.query };
                        input.update(cx, |input, cx| input.focus(window, cx));
                        cx.notify();
                    })),
            )
            .child(
                Button::new("search-refresh")
                    .xsmall().ghost()
                    .icon(svg_icon(ICON_REFRESH, 15., hsla(FG)))
                    .tooltip("重新搜索 (Enter)")
                    .disabled(panel.replacing)
                    .on_click(cx.listener(|this, _, _, cx| this.run_workspace_search(false, cx))),
            )
            .into_any_element()
    }

    fn render_workspace_search(&self, cx: &Context<Self>) -> AnyElement {
        let panel = &self.search;
        if panel.replacing {
            return h_flex().p_3().gap_2().text_size(px(12.))
                .child(loading_icon("replacing", 14., hsla(ACCENT)))
                .child("正在替换选中文件…").into_any_element();
        }
        let option = |id: &'static str, active, title: &'static str, toggle: fn(&mut WorkspaceSearch)| {
            Button::new(id).xsmall().ghost().compact().selected(active).toggled(active)
                .tooltip(title)
                .on_click(cx.listener(move |this, _, _, cx| {
                    toggle(&mut this.search);
                    this.run_workspace_search(false, cx);
                }))
        };
        let mut controls = v_flex().flex_none().px_2().gap_1().pb_2()
            .text_size(px(12.)).text_color(hsla(MUTED))
            .child(Input::new(&panel.query).small().cleanable(true).w_full())
            .when(panel.replace_mode, |el| {
                el.child(Input::new(&panel.replacement).small().cleanable(true).w_full())
            })
            .child(
                h_flex().gap_1().flex_wrap()
                    .child(option("search-case", panel.match_case, "区分大小写", |s| s.match_case = !s.match_case)
                        .icon(IconName::CaseSensitive))
                    .child(option("search-word", panel.whole_word, "全字匹配", |s| s.whole_word = !s.whole_word)
                        .icon(IconName::WholeWord))
                    .child(option("search-regex", panel.regex, "正则表达式（替换支持 $1）", |s| s.regex = !s.regex)
                        .label(".*"))
                    .child(div().flex_1())
                    .child(Button::new("search-files").xsmall().compact().ghost()
                        .label("指定文件…")
                        .tooltip("从工作区选择一个或多个文件")
                        .on_click(cx.listener(|this, _, w, cx| this.pick_search_files(w, cx)))),
            );
        if let Some(paths) = &panel.only {
            let mut names: Vec<_> = paths.iter().map(|p| {
                p.strip_prefix(&self.workspace_dir).unwrap_or(p).display().to_string()
            }).collect();
            names.sort();
            controls = controls.child(
                h_flex().gap_1()
                    .child(div().min_w_0().flex_1().truncate().text_color(hsla(0x75beff))
                        .child(format!("仅 {} 个文件：{}", paths.len(), names.join(", "))))
                    .child(Button::new("search-clear-scope").xsmall().ghost().compact()
                        .label("清除").tooltip("恢复工作区搜索")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.search.only = None;
                            this.search.selection = None;
                            this.run_workspace_search(false, cx);
                        }))),
            );
        } else {
            controls = controls
                .child(Input::new(&panel.include).small().cleanable(true).w_full())
                .child(Input::new(&panel.exclude).small().cleanable(true).w_full());
        }
        if !panel.message.is_empty() {
            controls = controls.child(div().text_color(hsla(0xdeb887)).child(panel.message.clone()));
        }
        if panel.searching {
            controls = controls.child(h_flex().gap_1p5()
                .child(loading_icon("searching", 14., hsla(ACCENT))).child("正在搜索…"));
        } else if let Some(result) = &panel.results {
            let count = result.files.len();
            let total: usize = result.files.iter().map(|f| f.hits.len()).sum();
            let summary = if count == 0 { "没有匹配项".into() } else { format!("{count} 个文件 · {total} 处") };
            controls = controls.child(
                h_flex().justify_between().flex_wrap().child(summary)
                    .when(count > 0, |el| {
                        let collapse = panel.collapsed.len() < count;
                        el.child(Button::new("search-fold").xsmall().ghost().compact()
                            .label(if collapse { "全部折叠" } else { "全部展开" })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if collapse {
                                    this.search.collapsed = (0..count).collect();
                                } else {
                                    this.search.collapsed.clear();
                                }
                                this.search.rebuild_rows();
                                cx.notify();
                            })))
                    }),
            );
            if result.limited {
                controls = controls.child(div().text_color(hsla(0xcca700)).child("已达结果上限，请缩小范围。"));
            }
            if result.skipped > 0 {
                controls = controls.child(format!("跳过 {} 项（非 UTF-8、二进制、超过 8 MiB 或不可读）", result.skipped));
            }
            if panel.replace_mode && count > 0 {
                controls = controls.child(self.render_replace_controls(result, cx));
            }
        } else if panel.message.is_empty() {
            controls = controls.child("默认搜索工作区及子目录中的 .sas 文件。多个文件名或通配符用逗号分隔；* 匹配所有文件。");
        }

        v_flex().size_full()
            .child(controls)
            .child(div().flex_1().min_h_0().overflow_hidden().child(
                uniform_list("workspace-results", panel.rows.len(), cx.processor(
                    |this, range: std::ops::Range<usize>, _, cx| {
                        range.filter_map(|row| this.render_search_row(row, cx)).collect::<Vec<_>>()
                    },
                )).h_full(),
            ))
            .into_any_element()
    }

    fn render_replace_controls(&self, result: &search::Results, cx: &Context<Self>) -> AnyElement {
        let panel = &self.search;
        let count = result.files.len();
        let (mut selected, mut hits) = (0, 0);
        for file in &result.files {
            if panel.is_checked(&file.path) {
                selected += 1;
                hits += file.hits.len();
            }
        }
        let mut controls = v_flex().gap_1().child(
            h_flex().justify_between().flex_wrap().gap_1()
                .child(Checkbox::new("search-select-all").small()
                    .label(format!("已选 {selected}/{count}"))
                    .checked(selected == count).indeterminate(selected > 0 && selected < count)
                    .on_change(cx.listener(|this, checked, _, cx| {
                        this.search.selection = if *checked { None } else { Some(HashSet::new()) };
                        this.search.confirming = false;
                        cx.notify();
                    })))
                .when(!panel.confirming, |el| {
                    el.child(Button::new("search-prepare-replace").small().compact().primary()
                        .label(format!("替换 {hits} 处")).disabled(hits == 0)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.search.confirming = true;
                            cx.notify();
                        })))
                }),
        );
        if panel.confirming {
            let delete = panel.replacement.read(cx).value().is_empty();
            let action = if delete { "删除" } else { "替换" };
            controls = controls.child(
                v_flex().gap_1().p_2().bg(hsla(0x332b21)).rounded(px(4.))
                    .text_color(hsla(0xf1ce96))
                    .child(format!("{action}已选 {selected} 个文件中的 {hits} 处匹配？有未保存修改的文件只更新编辑器，其余直接写入磁盘。"))
                    .child(h_flex().gap_1().flex_wrap()
                        .child(Button::new("search-cancel").small().compact().label("取消")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.search.confirming = false;
                                cx.notify();
                            })))
                        .child(Button::new("search-confirm").small().compact().danger()
                            .label(format!("确认{action}"))
                            .on_click(cx.listener(|this, _, w, cx| this.replace_checked(w, cx))))),
            );
        }
        controls.into_any_element()
    }

    fn render_search_row(&self, row: usize, cx: &Context<Self>) -> Option<AnyElement> {
        let panel = &self.search;
        let &(i, hit) = panel.rows.get(row)?;
        let file = panel.results.as_ref()?.files.get(i)?;
        let selected = panel.is_checked(&file.path);
        let base = h_flex().h(px(24.)).w_full().px_2().gap_1().items_center()
            .text_size(px(12.)).text_color(hsla(FG))
            .hover(|el| el.bg(hsla(HOVER_BG)));
        if let Some(j) = hit {
            let hit = file.hits.get(j)?;
            return Some(base.id(("search-hit", row)).test_support().cursor_pointer()
                .when(panel.replace_mode && !selected, |el| el.opacity(0.6))
                .on_click(cx.listener(move |this, _, w, cx| this.jump_to_hit(i, j, w, cx)))
                .child(div().flex_none().min_w(px(28.)).text_right()
                    .text_color(hsla(MUTED_DIM)).child(hit.line.to_string()))
                .child(div().min_w_0().flex_1().truncate()
                    .font_family(cx.theme().mono_font_family.clone())
                    .child(search_preview(&file.text, hit)))
                .into_any_element());
        }
        let path = file.path.clone();
        let relative = path.strip_prefix(&self.workspace_dir).unwrap_or(&path).display().to_string();
        let tooltip = relative.clone();
        let collapsed = panel.collapsed.contains(&i);
        Some(base.id(("search-file", i))
            .when(panel.replace_mode, |el| {
                el.child(Checkbox::new(("search-check", i)).small().checked(selected)
                    .on_change(cx.listener(move |this, checked, _, cx| {
                        this.search.check_file(&path, *checked);
                        cx.notify();
                    })))
            })
            .child(h_flex().id(("search-toggle", i)).flex_1().min_w_0().gap_1().cursor_pointer()
                .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(tooltip.clone()).build(w, cx))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if !this.search.collapsed.remove(&i) {
                        this.search.collapsed.insert(i);
                    }
                    this.search.rebuild_rows();
                    cx.notify();
                }))
                .child(svg_icon(if collapsed { ICON_CHEVRON_RIGHT } else { ICON_CHEVRON_DOWN }, 14., hsla(MUTED)))
                .child(file_icon(14.))
                .child(div().min_w_0().flex_1().truncate().child(relative))
                .child(div().flex_none().px_1p5().rounded_full().bg(hsla(SELECTED_BG))
                    .text_size(px(11.)).child(file.hits.len().to_string())))
            .into_any_element())
    }

    // ---------- 侧边栏 ----------
    fn render_file_row(&self, i: usize, cx: &Context<Self>) -> AnyElement {
        let row = &self.explorer.rows[i];
        let path = &row.path;
        let indent = (10. + row.depth as f32 * 14.).min(self.sidebar_width - 100.);
        let base = h_flex().h(px(23.)).pl(px(indent)).pr(px(8.))
            .items_center().gap_1().text_size(px(13.)).text_color(hsla(FG));
        let label = div().min_w_0().truncate().child(file_title(path));
        match row.kind {
            FileKind::Hint(text) => base.pl(px(indent + 20.)).text_color(hsla(MUTED))
                .text_size(px(12.)).child(text).into_any_element(),
            FileKind::Special => base.pl(px(indent + 20.)).text_color(hsla(MUTED))
                .child(file_icon(15.).text_color(hsla(MUTED_DIM))).child(label)
                .child(div().flex_none().text_size(px(11.)).child("链接或不可用"))
                .into_any_element(),
            FileKind::Folder { expanded } => base.id(("folder-row", i)).test_support()
                .cursor_pointer().hover(|s| s.bg(hsla(HOVER_BG)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.explorer.toggle(i);
                    cx.notify();
                }))
                .child(svg_icon(if expanded { ICON_CHEVRON_DOWN } else { ICON_CHEVRON_RIGHT }, 16., hsla(MUTED)))
                .child(svg_icon(ICON_FOLDER, 16., hsla(0xdcb67a)))
                .child(label).into_any_element(),
            FileKind::File => {
                let active = self.active_tab().and_then(|t| t.path.as_ref()) == Some(path);
                let running = self.running_file.as_ref() == Some(path);
                let selected = self.explorer.selected.contains(path);
                let app = cx.entity();
                let target = path.clone();
                base.id(("file-row", i)).test_support().pl(px(indent + 20.))
                    .cursor_pointer()
                    .when(selected || (active && self.explorer.selected.is_empty()), |s| s.bg(hsla(SELECTED_BG)))
                    .when(!selected, |s| s.hover(|s| s.bg(hsla(HOVER_BG))))
                    .when(active || selected, |s| s.text_color(hsla(FG_BRIGHT)))
                    .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                        this.on_explorer_click(i, event.modifiers(), window, cx)
                    }))
                    .child(if is_sas_path(path) { file_icon(15.) } else { file_icon(15.).text_color(hsla(MUTED)) })
                    .child(label)
                    .when(running, |s| s.child(loading_icon(("file-spinner", i), 14., hsla(0x3794ff))))
                    .context_menu(move |menu, _, cx| {
                        let (count, programs) = app.update(cx, |this, cx| {
                            this.on_explorer_right_click(&target, cx);
                            let selected = &this.explorer.selected;
                            (selected.len(), selected.iter().filter(|p| is_sas_path(p)).count())
                        });
                        let menu = if programs > 0 {
                            let label = format!("运行选中的 SAS 程序 ({programs})");
                            menu.item(menu_item(&app, &label, |this, w, cx| this.run_explorer_selected(w, cx)))
                        } else {
                            menu
                        };
                        menu.item(menu_item(&app, &format!("在选中文件中查找和替换 ({count})"), |this, w, cx| {
                            if !this.search.replacing {
                                this.search.only = Some(this.explorer.selected.clone());
                                this.search.selection = None;
                                this.open_workspace_search(true, w, cx);
                            }
                        }))
                    })
                    .into_any_element()
            }
        }
    }

    fn render_sidebar(&self, entity: &Entity<IdeApp>, cx: &Context<IdeApp>) -> AnyElement {
        let header_right: AnyElement = if self.active_view == ActivityView::Search {
            self.render_search_actions(cx)
        } else if self.active_view == ActivityView::Explorer {
            Button::new("explorer-refresh").xsmall().ghost()
                .icon(svg_icon(ICON_REFRESH, 15., hsla(FG))).tooltip("刷新文件树")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.refresh_files();
                    cx.notify();
                })).into_any_element()
        } else if self.active_view == ActivityView::Projects {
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

        let content: AnyElement = if self.active_view == ActivityView::Search {
            self.render_workspace_search(cx)
        } else if self.active_view == ActivityView::Projects {
            self.render_projects_sidebar(entity, cx)
        } else if self.active_view == ActivityView::Explorer {
            let ws_name = self
                .workspace_dir
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| self.workspace_dir.display().to_string());
            let collapsed = self.explorer.collapsed;
            let tree = v_flex().size_full()
                .child(h_flex().id("explorer-root").test_support()
                    .h(px(24.)).flex_none().px_2().gap_1().items_center()
                    .cursor_pointer().hover(|s| s.bg(hsla(HOVER_BG)))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.explorer.collapsed = !this.explorer.collapsed;
                        cx.notify();
                    }))
                    .child(svg_icon(if collapsed { ICON_CHEVRON_RIGHT } else { ICON_CHEVRON_DOWN }, 16., hsla(FG)))
                    .child(div().min_w_0().truncate().text_size(px(12.5))
                        .font_weight(FontWeight::SEMIBOLD).text_color(hsla(FG)).child(ws_name)))
                .when(!collapsed, |tree| {
                    let list = uniform_list(
                        "explorer-tree",
                        self.explorer.rows.len(),
                        cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                            range.map(|i| this.render_file_row(i, cx)).collect::<Vec<_>>()
                        }),
                    ).track_scroll(&self.explorer.scroll).h_full();
                    tree.child(div().relative().flex_1().min_h_0().overflow_hidden()
                        .child(list)
                        .child(div().absolute().top_0().right_0().bottom_0().w(Scrollbar::width())
                            .child(Scrollbar::vertical(&self.explorer.scroll).viewport_from_layout())))
                });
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
                        )
                        .child(div().flex_1())
                        .when(self.refreshing_libraries && !self.libraries.is_empty(), |s| {
                            s.child(div().text_size(px(11.)).text_color(hsla(MUTED)).child("刷新中"))
                        })
                        .when(!self.refreshing_libraries && self.library_error.is_some() && !self.libraries.is_empty(), |s| {
                            s.child(div().text_size(px(11.)).text_color(hsla(0xcca700)).child("未更新"))
                        })
                        .child(Button::new("libraries-refresh").xsmall().ghost()
                            .icon(svg_icon(ICON_REFRESH, 15., hsla(FG)))
                            .tooltip(self.library_error.clone().unwrap_or_else(|| "刷新逻辑库".into()))
                            .disabled(self.refreshing_libraries || self.status != EngineStatus::Ready)
                            .on_click(cx.listener(|this, _, _, cx| {
                                match this.engine.refresh_libraries() {
                                    Ok(()) => this.refreshing_libraries = true,
                                    Err(e) => this.apply_libraries(Err(e)),
                                }
                                cx.notify();
                            }))),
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
                        .overflow_hidden()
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
                    .test_support()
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
                    .on_drag_move(cx.listener(move |this, event: &DragMoveEvent<ExternalPaths>, _, cx| {
                        if event.bounds.contains(&event.event.position)
                            && matches!(this.tab_drop_target,
                                Some(TabDropTarget::TabBar { group_id, .. }) if group_id == gid)
                        {
                            let target = TabDropTarget::TabBar { group_id: gid, index: i };
                            this.set_tab_drag_state(None, Some(target), cx);
                        }
                    }))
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
            let can_run = self.active_tab().is_some_and(Tab::is_sas);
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
                }).disabled(!can_run))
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
                    .when(can_run, |s| s.child(run_btn))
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
            .test_support()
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
                    .child("拖入文件即可打开，或按 Ctrl+N 新建、Ctrl+O 打开"),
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
            .id("empty-workbench")
            .test_support()
            .flex_1()
            .w_full()
            .h_full()
            .min_w_0()
            .min_h_0()
            .bg(hsla(EDITOR_BG))
            .when(self.accepts_file_drop(), |s| {
                s.drag_over::<ExternalPaths>(|s, _, _, _| s.bg(hsla(0x243649)))
            })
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
        let tab_count = group.tabs.len();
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
            let external = self.tab_drag_source.is_none();
            let preview: Option<AnyElement> = match target {
                TabDropTarget::Split { group_id, side } if group_id == gid => {
                    Some(group_drop_preview(Some(side), external))
                }
                TabDropTarget::Center { group_id } if group_id == gid && !same_source => {
                    Some(group_drop_preview(None, external))
                }
                _ => None,
            };
            if let Some(preview) = preview {
                pane_wrap = pane_wrap.child(preview);
            }
        }
        v_flex()
            .id(format!("editor-group-{gid}"))
            .test_support()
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
                    let target = TabDropTarget::in_group(gid, event.bounds, event.event.position);
                    this.set_tab_drag_state(Some(source), target, cx);
                },
            ))
            .on_drag_move(cx.listener(move |this, event: &DragMoveEvent<ExternalPaths>, _, cx| {
                let position = event.event.position;
                if this.accepts_file_drop() && event.bounds.contains(&position) {
                    let target = TabDropTarget::in_group(gid, event.bounds, position)
                        .unwrap_or(TabDropTarget::TabBar { group_id: gid, index: tab_count });
                    this.set_tab_drag_state(None, Some(target), cx);
                }
            }))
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

    // ---------- 日志选区 ----------
    fn log_point(&self, pos: Point<Pixels>, window: &Window, cx: &App) -> LogPoint {
        let scroll = &self.log_scroll.0.borrow().base_handle;
        let bounds = scroll.bounds();
        // 滚轮已修改 offset，但列表要到下一次布局才会限制滚动范围。
        let top = (-scroll.offset().y).clamp(px(0.), scroll.max_offset().y);
        let y = (pos.y - bounds.top()).clamp(px(0.), (bounds.size.height - px(0.1)).max(px(0.)));
        let row = (f32::from(top + y) / LOG_ROW_HEIGHT).floor() as usize;
        let Some(line) = self.log_lines.get(row) else {
            return self.log_end();
        };
        let x = pos.x - bounds.left() - px(LOG_PADDING);
        // 拖出上下边缘时优先选到行首或行尾，不受左右内边距影响。
        let byte = if pos.y < bounds.top() {
            0
        } else if pos.y >= bounds.bottom() || pos.x >= bounds.right() {
            line.text.len()
        } else if x <= px(0.) || line.text.is_empty() {
            0
        } else {
            // 与可见行使用同一字体排版，不能用固定列宽推算中文的字节偏移。
            let run = TextRun {
                len: line.text.len(),
                font: font(cx.theme().mono_font_family.clone()),
                ..Default::default()
            };
            let layout = window.text_system().shape_line(
                line.text.clone().into(), px(LOG_FONT_SIZE), &[run], None,
            );
            line.text.floor_char_boundary(layout.closest_index_for_x(x))
        };
        LogPoint { row, byte }
    }

    fn log_end(&self) -> LogPoint {
        LogPoint {
            row: self.log_lines.len().saturating_sub(1),
            byte: self.log_lines.last().map_or(0, |line| line.text.len()),
        }
    }

    fn start_log_selection(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let bounds = self.log_scroll.0.borrow().base_handle.bounds();
        if self.log_lines.is_empty() || event.position.x >= bounds.right() - Scrollbar::width() {
            return;
        }
        let point = self.log_point(event.position, window, cx);
        let mut selection = LogSelection {
            anchor: point,
            head: point,
            ..Default::default()
        };
        if event.click_count >= 2 {
            let text = &self.log_lines[point.row].text;
            if event.click_count >= 3 {
                selection.anchor.byte = 0;
                selection.head.byte = text.len();
            } else if !text.is_empty() {
                let at = point.byte.min(text.floor_char_boundary(text.len() - 1));
                let word = |ch: char| ch.is_alphanumeric() || ch == '_';
                let ch = text[at..].chars().next().unwrap();
                let same = |c: char| if word(ch) { word(c) } else { c == ch };
                selection.anchor.byte = text[..at].trim_end_matches(same).len();
                selection.head.byte = text.len() - text[at..].trim_start_matches(same).len();
            }
        } else {
            if event.modifiers.shift && self.log_focus.is_focused(window) {
                selection.anchor = self.log_selection.anchor;
            }
            selection.drag = Some(event.position);
        }
        self.log_focus.focus(window, cx);
        self.log_selection = selection;
        cx.stop_propagation();
        cx.notify();
    }

    // 滚轮也会触发重绘。即使指针没有移动，仍要用滚动后的偏移重算终点。
    fn update_log_drag(&mut self, window: &Window, cx: &App) {
        let Some(pos) = self.log_selection.drag else { return };
        if !self.panel_visible || self.bottom_tab != BottomTab::Log || !self.log_focus.is_focused(window) {
            self.log_selection.stop_drag();
            return;
        }
        let scroll = &self.log_scroll.0.borrow().base_handle;
        let bounds = scroll.bounds();
        let distance = pos.y - pos.y.clamp(bounds.top(), bounds.bottom());
        if distance != px(0.) {
            // 拖出上下边缘时按帧滚动，离视口越远越快，到达文档边界后停止。
            let now = std::time::Instant::now();
            let last = self.log_selection.edge_since.replace(now).unwrap_or(now);
            let dt = (now - last).as_secs_f32().min(0.05);
            let speed = (f32::from(distance).abs() * 12.).clamp(240., 2400.);
            let mut offset = scroll.offset();
            let limit = if distance > px(0.) { -scroll.max_offset().y } else { px(0.) };
            if offset.y != limit {
                offset.y = (offset.y - px(speed * dt * f32::from(distance).signum()))
                    .clamp(-scroll.max_offset().y, px(0.));
                scroll.set_offset(offset);
                window.request_animation_frame();
            }
        } else {
            self.log_selection.edge_since = None;
        }
        self.log_selection.head = self.log_point(pos, window, cx);
    }

    // 捕获阶段也能收到面板外的移动和松键；没有从日志开始拖选时不介入。
    fn log_drag_listener(&self, entity: &Entity<Self>) -> impl IntoElement {
        let view = entity.clone();
        canvas(|_, _, _| (), move |_, _, window, _| {
            let app = view.clone();
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                if phase.capture() && app.read(cx).log_selection.drag.is_some() {
                    app.update(cx, |this, cx| {
                        if event.dragging() && !cx.has_active_drag() {
                            this.log_selection.drag = Some(event.position);
                        } else {
                            this.log_selection.stop_drag();
                        }
                        cx.notify();
                    });
                }
            });
            window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                if phase.capture() && event.button == MouseButton::Left && view.read(cx).log_selection.drag.is_some() {
                    view.update(cx, |this, cx| {
                        this.log_selection.head = this.log_point(event.position, window, cx);
                        this.log_selection.stop_drag();
                        cx.notify();
                    });
                }
            });
        }).absolute().size_full()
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
        let export_log_btn = {
            let app = entity.clone();
            Button::new("btn-export-log")
                .ghost()
                .label("导出")
                .h(px(24.))
                .px_2()
                .rounded(px(5.))
                .text_size(px(12.))
                .text_color(hsla(MUTED))
                .disabled(self.log_lines.is_empty())
                .on_click(move |_, window, cx| {
                    app.update(cx, |this, cx| this.export_log_dialog(window, cx));
                })
        };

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
            if self.bottom_tab == BottomTab::Log {
                panel_header = panel_header.child(export_log_btn);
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
                                            let text = this.log_selection.styled_line(
                                                ix, &line.text, cx.theme().selection,
                                            );
                                            items.push(
                                                h_flex()
                                                    .w_full()
                                                    .h(px(LOG_ROW_HEIGHT))
                                                    .px(px(LOG_PADDING))
                                                    .items_center()
                                                    .overflow_hidden()
                                                    .child(
                                                        div()
                                                            .font_family(mono.clone())
                                                            .text_size(px(LOG_FONT_SIZE))
                                                            .text_color(color)
                                                            .whitespace_nowrap()
                                                            .child(text),
                                                    )
                                                    .into_any_element(),
                                            );
                                        }
                                        items
                                    },
                                ),
                            )
                            .track_scroll(&self.log_scroll)
                            .on_mouse_down(MouseButton::Left, cx.listener(Self::start_log_selection))
                            .cursor(CursorStyle::IBeam)
                            .h_full(),
                        )
                        .child(self.log_drag_listener(entity))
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
                    .when(self.bottom_tab == BottomTab::Log && !self.log_lines.is_empty(), |panel| {
                        panel
                            .on_action(cx.listener(|this, _: &input::SelectAll, _, cx| {
                                this.log_selection = LogSelection {
                                    head: this.log_end(),
                                    ..Default::default()
                                };
                                cx.notify();
                            }))
                            .on_action(cx.listener(|this, _: &input::Copy, _, cx| {
                                let text = this.log_selection.text(&this.log_lines);
                                if !text.is_empty() {
                                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                                }
                            }))
                    })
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
            .when_some(self.active_tab().filter(|t| t.is_editor()), |s, tab| {
                s.child(div().child(if tab.is_sas() { "SAS" } else { "纯文本" }))
            })
            .child(
                Icon::new(IconName::Bell)
                    .with_size(px(14.))
                    .text_color(hsla(FG)),
            )
    }
}

impl Render for IdeApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.update_log_drag(window, cx);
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
            self.pending_external_paths = None;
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
            // 捕获阶段从窗口到分组再到标签逐层确定落点，只在根节点打开一次。
            .on_drag_move(cx.listener(|this, event: &DragMoveEvent<ExternalPaths>, window, cx| {
                this.set_tab_drag_state(None, None, cx);
                if this.accepts_file_drop() && !window.has_active_prompt() {
                    let paths = event.drag(cx);
                    if this.pending_external_paths.as_ref() != Some(paths) {
                        this.pending_external_paths = Some(paths.clone());
                    }
                } else {
                    this.pending_external_paths = None;
                }
            }))
            .on_file_drop_exit(cx.listener(|this, _, _, cx| {
                this.pending_external_paths = None;
                this.set_tab_drag_state(None, None, cx);
            }))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_file_mouse_up_out))
            .on_drop(cx.listener(Self::on_file_drop))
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
            .on_action(cx.listener(|this, _: &WorkspaceFind, window, cx| {
                this.open_workspace_search(false, window, cx);
            }))
            .on_action(cx.listener(|this, _: &WorkspaceReplace, window, cx| {
                this.open_workspace_search(true, window, cx);
            }))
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
        if self.search.replacing {
            root = root.child(div().absolute().top_0().left_0().size_full().occlude());
        }
        root
    }
}

#[cfg(test)]
mod search_tests {
    use super::{ActivityView, IdeApp, LibMembers};
    use crate::sas::engine::{Command, DatasetInfo, EngineEvent, EngineHandle, LibraryInfo};
    use gpui_kit::base::Root;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{
        AppContext, Bounds, ElementId, Entity, ExternalPaths, FileDropEvent, Modifiers, MouseButton,
        Pixels, Point, ScrollDelta, ScrollEvent, TestAppContext, VisualTestContext, point, px,
    };
    use std::{fs, path::Path};

    fn open_workspace<'a>(
        cx: &'a mut TestAppContext,
        root: &Path,
    ) -> (Entity<IdeApp>, &'a mut VisualTestContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
            crate::bind_keys(cx);
        });
        let mut view = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let app = cx.new(|cx| IdeApp::new(window, cx, Some(root.to_owned())));
            view = Some(app.clone());
            Root::new(app, window, cx)
        });
        (view.unwrap(), cx)
    }

    fn bounds(cx: &mut VisualTestContext, id: impl Into<ElementId>) -> Bounds<Pixels> {
        cx.update(|w, cx| {
            w.render_frame(cx);
            w.find(id).bounds()
        })
    }

    fn log_fixture(view: &Entity<IdeApp>, cx: &mut VisualTestContext) -> (Bounds<Pixels>, Vec<String>) {
        let lines: Vec<_> = (0..100)
            .map(|i| if i % 10 == 5 { String::new() } else { format!("日志 {i:03}") })
            .collect();
        let bounds = cx.update(|w, cx| {
            view.update(cx, |app, cx| {
                app.log_lines = super::parse_log(&lines.join("\n")).0;
                cx.notify();
            });
            w.render_frame(cx);
            view.read(cx).log_scroll.0.borrow().base_handle.bounds()
        });
        assert!(bounds.size.height > px(54.) && bounds.size.height < px(432.));
        (bounds, lines)
    }

    fn scroll_log(cx: &mut VisualTestContext, position: Point<Pixels>, delta: ScrollDelta) {
        cx.simulate_event(ScrollEvent {
            position,
            delta,
            touch_phase: gpui_kit::TouchPhase::Moved,
            ..Default::default()
        });
        cx.update(|w, cx| w.render_frame(cx));
    }

    fn copy_text(cx: &mut VisualTestContext) -> Option<String> {
        cx.update(|w, cx| {
            w.render_frame(cx);
            w.press("ctrl-c", cx);
            cx.read_from_clipboard().and_then(|item| item.text())
        })
    }

    #[gpui_kit::test]
    fn log_selection_follows_wheel_without_mouse_motion(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (bounds, lines) = log_fixture(&view, cx);
        let start = bounds.origin + point(px(12.), px(9.));
        let end = bounds.origin + point(px(220.), px(45.));
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(end, Some(MouseButton::Left), Modifiers::default());
        for row in [8, 14, 20, 26] {
            scroll_log(cx, end, ScrollDelta::Pixels(point(px(0.), px(-108.))));
            // 松键也会重新命中终点，必须在松键前检查每次滚动后的高亮范围。
            cx.update(|_, cx| {
                let app = view.read(cx);
                let sel = &app.log_selection;
                assert_eq!(sel.drag, Some(end));
                assert_eq!((sel.anchor.row, sel.anchor.byte), (0, 0));
                assert_eq!((sel.head.row, sel.head.byte), (row, lines[row].len()));
                assert_eq!(sel.row_range(row, lines[row].len()), Some((0..lines[row].len(), false)));
                assert_eq!(sel.row_range(5, 0), Some((0..0, true)));
                assert_eq!(sel.text(&app.log_lines), lines[..=row].join("\n"));
            });
        }
        cx.update(|_, cx| {
            assert_eq!(view.read(cx).log_scroll.0.borrow().base_handle.offset().y, px(-432.));
        });
        cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
        assert_eq!(copy_text(cx), Some(lines[..=26].join("\n")));
        scroll_log(cx, end, ScrollDelta::Lines(point(0., 3.)));
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert!(app.log_selection.drag.is_none());
            assert!(app.log_scroll.0.borrow().base_handle.offset().y > px(-432.));
            assert_eq!(app.log_selection.text(&app.log_lines), lines[..=26].join("\n"));
        });
    }

    #[gpui_kit::test]
    fn log_selection_reverses_across_anchor_with_wheel_only(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (bounds, lines) = log_fixture(&view, cx);
        let pos = bounds.origin + point(px(12.), px(9.));
        scroll_log(cx, pos, ScrollDelta::Pixels(point(px(0.), px(-720.))));
        cx.simulate_mouse_down(pos, MouseButton::Left, Modifiers::default());
        // 直接滚轮：从第 40 行往上选，缩回锚点，再越过锚点往下选。
        for (dy, row) in [(432., 16), (-432., 40), (-432., 64)] {
            scroll_log(cx, pos, ScrollDelta::Pixels(point(px(0.), px(dy))));
            cx.update(|_, cx| {
                let app = view.read(cx);
                let sel = &app.log_selection;
                assert_eq!((sel.anchor.row, sel.head.row), (40, row));
                let expected = lines[row.min(40)..row.max(40)].iter()
                    .map(|s| format!("{s}\n")).collect::<String>();
                assert_eq!(sel.text(&app.log_lines), expected);
            });
        }
        scroll_log(cx, pos, ScrollDelta::Lines(point(0., 100.)));
        cx.update(|_, cx| assert_eq!(view.read(cx).log_selection.head.row, 0));
        cx.simulate_mouse_up(pos, MouseButton::Left, Modifiers::default());
        assert_eq!(copy_text(cx), Some(format!("{}\n", lines[..40].join("\n"))));
    }

    #[gpui_kit::test]
    fn log_selection_handles_chinese_shift_and_editor_focus(cx: &mut TestAppContext) {
        use gpui_kit::component::ActiveTheme as _;
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("focus.sas"), "run;").unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (bounds, lines) = log_fixture(&view, cx);
        let x = cx.update(|w, cx| {
            let run = gpui_kit::TextRun {
                len: lines[0].len(),
                font: gpui_kit::font(cx.theme().mono_font_family.clone()),
                ..Default::default()
            };
            w.text_system().shape_line(lines[0].clone().into(), px(super::LOG_FONT_SIZE), &[run], None)
                .x_for_index("日".len())
        });
        let start = bounds.origin + point(px(12.) + x, px(9.));
        let end = start + point(px(0.), px(36.));
        for (click_count, expected) in [(2, "日志"), (3, "日志 000")] {
            cx.simulate_event(gpui_kit::MouseDownEvent {
                button: MouseButton::Left,
                position: start,
                click_count,
                modifiers: Modifiers::default(),
                first_mouse: false,
            });
            cx.simulate_mouse_up(start, MouseButton::Left, Modifiers::default());
            assert_eq!(copy_text(cx).as_deref(), Some(expected));
        }
        cx.simulate_click(start, Modifiers::default());
        cx.simulate_click(end, Modifiers { shift: true, ..Default::default() });
        assert_eq!(copy_text(cx).as_deref(), Some("志 000\n日志 001\n日"));
        cx.update(|w, cx| w.press("ctrl-a", cx));
        assert_eq!(copy_text(cx), Some(lines.join("\n")));
        cx.update(|w, cx| {
            view.update(cx, |app, cx| app.focus_active_editor(w, cx));
            w.render_frame(cx);
            w.press("ctrl-a", cx);
        });
        assert_eq!(copy_text(cx).as_deref(), Some("run;"));
    }

    #[gpui_kit::test]
    fn log_selection_includes_last_line_and_cancels_on_lost_button(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (bounds, lines) = log_fixture(&view, cx);
        let start = bounds.origin + point(px(12.), px(9.));
        let below = point(start.x, bounds.bottom() + px(4.));
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
        scroll_log(cx, start, ScrollDelta::Lines(point(0., -120.)));
        // 鼠标沿行首拖出底边时，选区也应到达最后一行末尾。
        cx.simulate_mouse_move(below, Some(MouseButton::Left), Modifiers::default());
        cx.update(|w, cx| {
            w.render_frame(cx);
            let head = view.read(cx).log_selection.head;
            assert_eq!((head.row, head.byte), (99, lines[99].len()));
        });
        cx.simulate_mouse_up(below, MouseButton::Left, Modifiers::default());
        assert_eq!(copy_text(cx), Some(lines.join("\n")));

        let bar = bounds.right_center() - point(px(2.), px(0.));
        cx.simulate_mouse_down(bar, MouseButton::Left, Modifiers::default());
        cx.update(|_, cx| assert!(view.read(cx).log_selection.drag.is_none()));
        cx.simulate_mouse_up(bar, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(below, Some(MouseButton::Left), Modifiers::default());
        cx.update(|w, cx| w.render_frame(cx));
        cx.simulate_mouse_move(start, None, Modifiers::default());
        cx.update(|_, cx| {
            let sel = &view.read(cx).log_selection;
            assert!(sel.drag.is_none() && sel.edge_since.is_none());
        });
    }

    #[gpui_kit::test]
    fn log_selection_survives_append_and_stops_outside_panel(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (bounds, lines) = log_fixture(&view, cx);
        let pos = bounds.origin + point(px(220.), px(9.));
        scroll_log(cx, pos, ScrollDelta::Pixels(point(px(0.), px(-540.))));
        cx.simulate_mouse_down(pos, MouseButton::Left, Modifiers::default());
        cx.update(|w, cx| {
            view.update(cx, |app, cx| {
                app.push_log_lines(super::LogKind::Note, "NOTE: 追加");
                cx.notify();
            });
            w.render_frame(cx);
            assert_eq!(view.read(cx).log_scroll.0.borrow().base_handle.offset().y, px(-540.));
        });
        let above = pos - point(px(0.), px(69.));
        cx.simulate_mouse_move(above, Some(MouseButton::Left), Modifiers::default());
        let top = cx.update(|w, cx| {
            w.render_frame(cx);
            view.update(cx, |app, cx| {
                // 模拟一帧的时间间隔，不让测试依赖机器速度。
                let last = app.log_selection.edge_since.as_mut().unwrap();
                *last -= std::time::Duration::from_millis(50);
                cx.notify();
            });
            w.render_frame(cx);
            let app = view.read(cx);
            assert!(app.log_scroll.0.borrow().base_handle.offset().y > px(-540.));
            assert!(app.log_selection.head.row < 30);
            app.log_selection.head.row
        });
        cx.simulate_mouse_up(above, MouseButton::Left, Modifiers::default());
        assert_eq!(copy_text(cx), Some(lines[top..=30].join("\n")));
        cx.update(|_, cx| {
            let sel = &view.read(cx).log_selection;
            assert!(sel.drag.is_none() && sel.edge_since.is_none());
        });
        cx.simulate_mouse_down(pos, MouseButton::Left, Modifiers::default());
        cx.update(|w, cx| {
            view.update(cx, |app, cx| app.clear_output(cx));
            w.render_frame(cx);
            let app = view.read(cx);
            assert!(app.log_lines.is_empty() && app.log_selection.drag.is_none());
            assert_eq!((app.log_selection.anchor.row, app.log_selection.head.row), (0, 0));
        });
        cx.simulate_mouse_up(pos, MouseButton::Left, Modifiers::default());
    }

    fn drop_files(cx: &mut VisualTestContext, position: Point<Pixels>, files: &[&Path]) {
        let paths = ExternalPaths(files.iter().map(|p| p.to_path_buf()).collect());
        cx.simulate_event(FileDropEvent::Entered { position, paths });
        cx.simulate_event(FileDropEvent::Pending { position });
        cx.update(|w, cx| w.render_frame(cx));
        cx.simulate_event(FileDropEvent::Submit { position });
        cx.run_until_parked();
        cx.update(|w, cx| w.render_frame(cx));
    }

    #[gpui_kit::test]
    fn file_drop_opens_external_files_and_reuses_dirty_editor(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("start.sas"), "start;").unwrap();
        let program = dir.path().join("分析.SAS");
        let note = dir.path().join("说明 文件.txt");
        fs::write(&program, "run;").unwrap();
        fs::write(&note, "原文").unwrap();
        let (view, cx) = open_workspace(cx, &root);
        let (commands, _events) = mock_iom(&view, cx);
        let gid = cx.update(|_, cx| view.read(cx).active_group_id);
        let center = bounds(cx, format!("editor-group-{gid}")).center();
        drop_files(cx, center, &[&program, &program, &note]);
        let editor = cx.update(|w, cx| {
            let app = view.read(cx);
            assert_eq!(app.workspace_dir, root);
            let tabs = &app.active_group().unwrap().tabs;
            assert_eq!(tabs.len(), 3);
            assert!(tabs[1].is_sas() && !tabs[2].is_sas());
            assert_eq!(tabs[1].path.as_ref(), Some(&program));
            assert_eq!(tabs[1].editor().unwrap().read(cx).text().to_string(), "run;");
            let tab = app.active_tab().unwrap();
            assert_eq!(tab.path.as_ref(), Some(&note));
            let editor = tab.editor().unwrap().clone();
            // input 逐字发送按键，只做一次选区替换，避免依赖连续输入的撤销分组。
            w.press("ctrl-a", cx);
            w.input("改", cx);
            editor
        });
        // 在侧栏放下不复制文件，也不能用磁盘内容覆盖另一路径打开的缓冲区。
        let sidebar = bounds(cx, "explorer-root").center();
        let alias = root.join("..").join("说明 文件.txt");
        drop_files(cx, sidebar, &[&program]);
        cx.update(|_, cx| {
            assert_eq!(view.read(cx).active_tab().unwrap().path.as_ref(), Some(&program));
        });
        drop_files(cx, sidebar, &[&alias]);
        cx.update(|w, cx| {
            let app = view.read(cx);
            assert_eq!(app.groups.len(), 1);
            assert_eq!(app.active_group().unwrap().tabs.len(), 3);
            let tab = app.active_tab().unwrap();
            assert!(tab.dirty);
            assert_eq!(tab.editor().unwrap().entity_id(), editor.entity_id());
            assert_eq!(editor.read(cx).text().to_string(), "改");
            assert_eq!(fs::read_to_string(&note).unwrap(), "原文");
            assert!(!root.join("说明 文件.txt").exists());
            w.press("ctrl-z", cx);
            assert_eq!(editor.read(cx).text().to_string(), "原文");
        });
        assert!(commands.try_recv().is_err());
    }

    #[gpui_kit::test]
    fn file_drop_targets_tabs_and_splits_only_once(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let [a, b, c, d, e, f] = ["a.sas", "b.txt", "c.txt", "d.txt", "e.txt", "f.txt"]
            .map(|name| dir.path().join(name));
        for path in [&a, &b, &c, &d, &e, &f] {
            fs::write(path, "data").unwrap();
        }
        let (view, cx) = open_workspace(cx, dir.path());
        let left = cx.update(|_, cx| view.read(cx).active_group_id);
        let group = bounds(cx, format!("editor-group-{left}"));
        let edge = group.right_center() - point(px(12.), px(0.));
        drop_files(cx, edge, &[&b, &a, &c]);
        let right = cx.update(|_, cx| {
            let app = view.read(cx);
            assert_eq!(app.groups.len(), 2);
            assert_ne!(app.active_group_id, left);
            let tabs = &app.active_group().unwrap().tabs;
            assert_eq!(tabs.len(), 2);
            assert_eq!(tabs[0].path.as_ref(), Some(&b));
            assert_eq!(tabs[1].path.as_ref(), Some(&c));
            app.active_group_id
        });
        let tab = bounds(cx, format!("tab-{left}-0")).center();
        drop_files(cx, tab, &[&d, &e]);
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert_eq!(app.active_group_id, left);
            let tabs = &app.active_group().unwrap().tabs;
            let names: Vec<_> = tabs.iter().map(|t| t.title.as_str()).collect();
            assert_eq!(names, ["d.txt", "e.txt", "a.sas"]);
            assert_eq!(app.active_tab().unwrap().path.as_ref(), Some(&e));
        });
        let bar = bounds(cx, format!("tab-bar-{right}"));
        drop_files(cx, bar.right_center() - point(px(12.), px(0.)), &[&f]);
        cx.update(|w, cx| {
            let app = view.read(cx);
            assert_eq!(app.active_group_id, right);
            assert_eq!(app.active_group().unwrap().active_tab, 2);
            assert_eq!(app.active_tab().unwrap().path.as_ref(), Some(&f));
            // 同一个窗口随后仍可以用内部标签拖放跨组移动。
            w.drag_to(format!("tab-{right}-0"), format!("editor-group-{left}"), cx);
            let app = view.read(cx);
            assert_eq!(app.active_group_id, left);
            assert_eq!(app.active_group().unwrap().tabs.len(), 4);
            assert_eq!(app.active_tab().unwrap().path.as_ref(), Some(&b));
        });
    }

    #[gpui_kit::test]
    fn file_drop_skips_bad_files_without_switching_project(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        fs::create_dir(&root).unwrap();
        let [bin, invalid, missing, large, valid] = ["a.bin", "b.txt", "gone", "big", "ok.txt"]
            .map(|name| dir.path().join(name));
        fs::write(&bin, [0, 1]).unwrap();
        fs::write(&invalid, [0xff]).unwrap();
        fs::File::create(&large).unwrap().set_len(16 * 1024 * 1024 + 1).unwrap();
        fs::write(&valid, "ok").unwrap();
        let (view, cx) = open_workspace(cx, &root);
        let gid = cx.update(|w, cx| {
            w.press("ctrl-a", cx);
            w.input("draft", cx);
            assert!(w.last_input_was_keyboard());
            view.read(cx).active_group_id
        });
        let group = bounds(cx, format!("editor-group-{gid}"));
        let edge = group.left_center() + point(px(12.), px(0.));
        drop_files(cx, edge, &[dir.path(), &bin, &invalid, &large]);
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert_eq!(app.groups.len(), 1);
            assert_eq!(app.workspace_dir, root);
            assert!(app.active_tab().unwrap().dirty);
            for message in ["跳过文件夹", "二进制", "UTF-8", "16 MiB"] {
                assert_eq!(
                    app.log_lines.iter().filter(|line| line.text.contains(message)).count(), 1,
                    "应仅提示一次 {message}，实际日志：{:?}", app.log_lines
                );
            }
        });
        drop_files(cx, group.center(), &[&missing, &valid, &bin]);
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert_eq!(app.active_tab().unwrap().path.as_ref(), Some(&valid));
            let tabs = &app.active_group().unwrap().tabs;
            assert_eq!(tabs.len(), 2);
            assert!(tabs[0].dirty);
            assert_eq!(tabs[0].editor().unwrap().read(cx).text().to_string(), "draft");
            assert!(app.log_lines.iter().any(|line| line.text.contains("gone")));
        });
    }

    #[gpui_kit::test]
    fn file_drop_respects_cancel_modals_and_empty_window(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let note = dir.path().join("note.txt");
        fs::write(&note, "text").unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let gid = cx.update(|_, cx| view.read(cx).active_group_id);
        let position = bounds(cx, format!("editor-group-{gid}")).center();
        cx.update(|w, cx| w.press("ctrl-a", cx));
        let paths = ExternalPaths(vec![note.clone()].into());
        cx.simulate_event(FileDropEvent::Entered { position, paths: paths.clone() });
        cx.simulate_event(FileDropEvent::Pending { position });
        cx.update(|_, cx| assert!(view.read(cx).tab_drop_target.is_some()));
        cx.simulate_event(FileDropEvent::Exited);
        cx.simulate_event(gpui_kit::MouseUpEvent { position, ..Default::default() });
        cx.update(|w, cx| {
            w.render_frame(cx);
            assert!(view.read(cx).pending_external_paths.is_none());
            assert!(view.read(cx).tab_drop_target.is_none());
            assert_eq!(view.read(cx).active_group().unwrap().tabs.len(), 1);
        });
        cx.simulate_event(FileDropEvent::Entered { position, paths });
        cx.simulate_event(FileDropEvent::Submit { position: point(px(-1.), position.y) });
        cx.update(|w, cx| {
            w.render_frame(cx);
            assert!(view.read(cx).pending_external_paths.is_none());
            view.update(cx, |app, cx| {
                assert!(app.tab_drop_target.is_none());
                assert_eq!(app.active_group().unwrap().tabs.len(), 1);
                app.search.replacing = true;
                cx.notify();
            });
            w.render_frame(cx);
        });
        drop_files(cx, position, &[&note]);
        cx.update(|w, cx| {
            view.update(cx, |app, cx| {
                assert_eq!(app.active_group().unwrap().tabs.len(), 1);
                app.search.replacing = false;
                app.iom_open = true;
                cx.notify();
            });
            w.render_frame(cx);
        });
        drop_files(cx, position, &[&note]);
        cx.update(|w, cx| view.update(cx, |app, cx| {
            assert!(app.iom_open);
            assert_eq!(app.active_group().unwrap().tabs.len(), 1);
            app.iom_open = false;
            app.close_active_tab(w, cx);
        }));
        let empty = bounds(cx, "empty-workbench").center();
        drop_files(cx, empty, &[&note]);
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert_eq!(app.groups.len(), 1);
            assert_eq!(app.active_tab().unwrap().path.as_ref(), Some(&note));
        });
    }

    #[gpui_kit::test]
    fn explorer_tree_expands_refreshes_and_limits_cross_folder_search(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let nested = root.join("src").join("deep");
        fs::create_dir_all(&nested).unwrap();
        fs::create_dir(root.join("target")).unwrap();
        let note = nested.join("说明.txt");
        let program = root.join("A.SAS");
        fs::write(&note, "needle").unwrap();
        fs::write(&program, "needle;").unwrap();
        fs::write(root.join("b.csv"), "needle").unwrap();
        let (view, cx) = open_workspace(cx, root);
        cx.update(|w, cx| {
            let app = view.read(cx);
            let names: Vec<_> = app.explorer.rows.iter().map(|r| super::file_title(&r.path)).collect();
            assert_eq!(names, ["src", "target", "A.SAS", "b.csv"]);
            assert_eq!(app.active_tab().unwrap().path.as_ref(), Some(&program));
            w.click("explorer-root", cx);
            assert!(view.read(cx).explorer.collapsed);
            w.click("explorer-root", cx);
            w.click(("folder-row", 0usize), cx);
            w.click(("folder-row", 1usize), cx);
            let rows = &view.read(cx).explorer.rows;
            assert_eq!(rows[2].depth, 2);
            assert_eq!(rows[2].path, note);
            w.click(("file-row", 2usize), cx);
            let tab = view.read(cx).active_tab().unwrap();
            assert!(!tab.is_sas());
            assert_eq!(tab.path.as_ref(), Some(&note));
            w.press("f8", cx);
            w.press("f3", cx);
            assert!(view.read(cx).running_file.is_none());
            w.press("ctrl-a", cx);
            w.input("new needle", cx);
            w.press("ctrl-s", cx);
            assert_eq!(fs::read_to_string(&note).unwrap(), "new needle");
            let shift = Modifiers { shift: true, ..Default::default() };
            w.click_with_modifiers(("file-row", 4usize), shift, cx);
            let expected = [note.clone(), program.clone()].into();
            assert_eq!(view.read(cx).explorer.selected, expected);
            let extra = nested.join(".hidden");
            fs::write(&extra, "needle").unwrap();
            w.click("explorer-refresh", cx);
            let tree = &view.read(cx).explorer;
            assert_eq!(tree.rows[2].path, extra);
            assert_eq!(tree.selected, expected);
            w.click_with_modifiers(("file-row", 5usize), shift, cx);
            assert_eq!(view.read(cx).explorer.selected, expected);
            w.click(("folder-row", 1usize), cx);
            let tree = &view.read(cx).explorer;
            assert_eq!(tree.selected, [program.clone()].into());
            assert!(tree.anchor.is_none());
            w.click(("folder-row", 1usize), cx);
            let ctrl = Modifiers { control: true, ..Default::default() };
            w.click_with_modifiers(("file-row", 3usize), ctrl, cx);
            assert_eq!(view.read(cx).explorer.selected, expected);
            w.right_click(("file-row", 3usize), cx);
        });
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            w.within("popup-menu").click(1usize, cx);
            assert_eq!(view.read(cx).search.only, Some([note, program].into()));
            w.input("needle", cx);
            w.press("enter", cx);
        });
        cx.run_until_parked();
        cx.update(|w, cx| {
            assert_eq!(view.read(cx).search.results.as_ref().unwrap().files.len(), 2);
            let next = tempfile::tempdir().unwrap();
            fs::write(next.path().join("README"), "hello").unwrap();
            view.update(cx, |app, cx| app.open_project_path(&next.path().to_string_lossy(), w, cx));
            let app = view.read(cx);
            assert!(app.sidebar_visible && app.active_view == ActivityView::Explorer);
            assert!(app.explorer.selected.is_empty() && app.explorer.anchor.is_none());
            assert_eq!(app.explorer.rows.len(), 1);
            assert_eq!(app.explorer.rows[0].path, next.path().join("README"));
            assert!(app.active_tab().unwrap().path.is_none());
        });
    }

    #[gpui_kit::test]
    fn explorer_tree_skips_binary_edits_and_runs_only_programs(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir(root.join(".git")).unwrap();
        let program = root.join("last.sas");
        fs::write(root.join("a.bin"), [1, 0, 2]).unwrap();
        fs::write(root.join("b.txt"), [0xff]).unwrap();
        fs::write(root.join("c.log"), "plain").unwrap();
        fs::write(&program, "run;").unwrap();
        let (view, cx) = open_workspace(cx, root);
        cx.update(|w, cx| {
            w.click(("folder-row", 0usize), cx);
            assert!(matches!(view.read(cx).explorer.rows[1].kind, super::FileKind::Hint("空文件夹")));
            w.click(("folder-row", 0usize), cx);
            w.click(("file-row", 1usize), cx);
            w.click(("file-row", 2usize), cx);
            assert_eq!(view.read(cx).active_group().unwrap().tabs.len(), 1);
            w.click(("file-row", 3usize), cx);
            let ctrl = Modifiers { control: true, ..Default::default() };
            w.click_with_modifiers(("file-row", 4usize), ctrl, cx);
            view.update(cx, |app, cx| {
                app.status = super::EngineStatus::Running;
                app.run_explorer_selected(w, cx);
                assert_eq!(app.pending_runs.len(), 1);
                assert_eq!(app.pending_runs.front(), Some(&program));
            });
        });
    }

    #[gpui_kit::test]
    fn explorer_selection_limits_search_and_resets_on_project_switch(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let next = tempfile::tempdir().unwrap();
        let [a, b, c] = ["a.sas", "b.sas", "c.sas"].map(|name| dir.path().join(name));
        for path in [&a, &b, &c] {
            fs::write(path, "old;").unwrap();
        }
        let (view, cx) = open_workspace(cx, dir.path());
        cx.update(|w, cx| {
            w.click(("file-row", 0usize), cx);
            let control = Modifiers {
                control: true,
                ..Default::default()
            };
            w.click_with_modifiers(("file-row", 2usize), control, cx);
            w.right_click(("file-row", 2usize), cx);
        });
        // GPUI 在右键事件分派结束后才创建菜单。
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            w.within("popup-menu").click(1usize, cx);
        });
        cx.run_until_parked();
        cx.update(|w, cx| {
            let panel = &view.read(cx).search;
            assert!(panel.replace_mode);
            assert_eq!(panel.only, Some([a.clone(), c.clone()].into()));
            w.input("old", cx);
            w.press("enter", cx);
        });
        cx.run_until_parked();
        cx.update(|w, cx| {
            assert_eq!(view.read(cx).search.rows.len(), 4);
            w.click("search-fold", cx);
            assert_eq!(view.read(cx).search.rows.len(), 2);
            w.click("search-prepare-replace", cx);
            assert!(view.read(cx).search.confirming);
            w.press("escape", cx);
            assert!(!view.read(cx).search.confirming);
            w.click("search-prepare-replace", cx);
            w.click("search-confirm", cx);
        });
        cx.run_until_parked();
        assert_eq!(fs::read_to_string(a).unwrap(), ";");
        assert_eq!(fs::read_to_string(b).unwrap(), "old;");
        assert_eq!(fs::read_to_string(c).unwrap(), ";");
        cx.update(|w, cx| {
            assert!(view.read(cx).search.only.is_some());
            view.update(cx, |app, cx| {
                app.open_project_path(&next.path().to_string_lossy(), w, cx);
            });
        });
        cx.run_until_parked();
        cx.update(|w, cx| {
            let app = view.read(cx);
            assert!(app.search.only.is_none() && app.search.results.is_none());
            assert!(app.search.query.read(cx).value().is_empty());
            let editor = app.active_tab().unwrap().editor().unwrap().clone();
            w.press("ctrl-f", cx);
            assert!(editor.read(cx).search_session().open);
            assert!(!editor.read(cx).search_session().replace_mode);
            w.press("ctrl-h", cx);
            assert!(editor.read(cx).search_session().replace_mode);
        });
    }

    #[gpui_kit::test]
    fn search_reuses_dirty_tab_opened_by_another_path(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("nested");
        fs::create_dir(&nested).unwrap();
        let path = dir.path().join("draft.sas");
        fs::write(&path, "saved").unwrap();
        fs::write(dir.path().join("other.sas"), "draft").unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        cx.update(|w, cx| {
            w.press("ctrl-a", cx);
            w.input("draft", cx);
        });
        cx.update(|w, cx| {
            let alias = nested.join("..").join("draft.sas");
            view.update(cx, |app, cx| {
                app.open_path(alias.clone(), w, cx);
                assert_eq!(app.active_group().unwrap().tabs.len(), 1);
                assert!(app.active_tab().unwrap().dirty);
                let selected = super::workspace_file_path(dir.path(), alias);
                app.search.only = Some([selected].into());
            });
            w.press("ctrl-shift-h", cx);
            w.input("draft", cx);
            w.press("enter", cx);
        });
        cx.run_until_parked();
        cx.update(|w, cx| {
            let result = view.read(cx).search.results.as_ref().unwrap();
            assert_eq!(result.files.len(), 1);
            assert_eq!(result.files[0].path, path);
            w.click("search-clear-scope", cx);
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let panel = &view.read(cx).search;
            assert!(panel.only.is_none());
            assert_eq!(panel.results.as_ref().unwrap().files.len(), 2);
            assert_eq!(fs::read_to_string(path).unwrap(), "saved");
        });
    }

    #[gpui_kit::test]
    fn workspace_replace_checks_scope_and_keeps_unsaved_edits(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let [a, b, c] = ["a.sas", "b.sas", "c.sas"].map(|name| dir.path().join(name));
        fs::write(&a, "saved").unwrap();
        fs::write(&b, "\u{feff}中文\r\nold;\r\n").unwrap();
        fs::write(&c, "old").unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        cx.update(|w, cx| {
            w.press("ctrl-a", cx);
            w.input("old draft", cx);
        });
        cx.update(|w, cx| {
            assert!(view.read(cx).active_tab().unwrap().dirty);
            w.press("ctrl-shift-f", cx);
            assert!(view.read(cx).active_view == ActivityView::Search);
            assert!(!view.read(cx).search.replace_mode);
            w.input("old", cx);
            w.press("enter", cx);
        });
        cx.run_until_parked();
        cx.update(|w, cx| {
            assert_eq!(view.read(cx).search.rows.len(), 6);
            w.click(("search-hit", 3usize), cx);
            let tab = view.read(cx).active_tab().unwrap();
            assert_eq!(tab.path.as_ref(), Some(&b));
            assert_eq!(tab.editor().unwrap().read(cx).selected_text().to_string(), "old");
            w.press("ctrl-shift-h", cx);
            let panel = &view.read(cx).search;
            assert!(panel.replace_mode);
            w.click(("input", panel.replacement.entity_id()), cx);
            w.input("new", cx);
        });
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.click("search-select-all", cx);
            assert!(!view.read(cx).search.is_checked(&a));
            w.click("search-prepare-replace", cx);
            assert!(!view.read(cx).search.confirming);
            w.click(("search-check", 0usize), cx);
            w.click(("search-check", 1usize), cx);
            assert!(!view.read(cx).search.is_checked(&c));
            w.click("search-prepare-replace", cx);
            assert!(view.read(cx).search.confirming);
            assert_eq!(fs::read_to_string(&b).unwrap(), "\u{feff}中文\r\nold;\r\n");
            w.click("search-cancel", cx);
            assert!(!view.read(cx).search.confirming);
            w.click("search-prepare-replace", cx);
            w.click("search-confirm", cx);
        });
        cx.run_until_parked();
        cx.update(|w, cx| {
            let app = view.read(cx);
            assert_eq!(app.search.message, "已替换 2 个文件中的 2 处，其中 1 个待保存");
            assert_eq!(app.search.rows.len(), 2);
            assert!(!app.search.is_checked(&c));
            let tab = app.active_tab().unwrap();
            assert!(!tab.dirty);
            let expected = "\u{feff}中文\r\nnew;\r\n";
            assert_eq!(tab.editor().unwrap().read(cx).text().to_string(), expected);
            assert_eq!(fs::read_to_string(&b).unwrap(), expected);
            assert_eq!(fs::read_to_string(&c).unwrap(), "old");
            assert_eq!(fs::read_to_string(&a).unwrap(), "saved");
            view.update(cx, |app, cx| app.open_path(a.clone(), w, cx));
            let tab = view.read(cx).active_tab().unwrap();
            assert!(tab.dirty);
            let editor = tab.editor().unwrap().clone();
            assert_eq!(editor.read(cx).text().to_string(), "new draft");
            w.press("ctrl-z", cx);
            assert_eq!(editor.read(cx).text().to_string(), "old draft");
        });
    }

    fn mock_iom(
        view: &Entity<IdeApp>,
        cx: &mut VisualTestContext,
    ) -> (std::sync::mpsc::Receiver<Command>, async_channel::Sender<EngineEvent>) {
        let (engine, commands, events) = EngineHandle::channels();
        cx.update(|w, cx| {
            view.update(cx, |app, cx| {
                app.engine = engine;
                app.spawn_engine_listener(w, cx);
            });
        });
        (commands, events)
    }

    fn libs(names: &[&str]) -> Vec<LibraryInfo> {
        names.iter().map(|&name| LibraryInfo { name: name.into() }).collect()
    }

    #[gpui_kit::test]
    fn libraries_follow_libname_and_reload_expanded_members(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (commands, events) = mock_iom(&view, cx);
        events.try_send(EngineEvent::WorkspaceReady {
            info: "mock IOM".into(),
            libraries: Ok(libs(&["SASHELP", "WORK"])),
        }).unwrap();
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            w.click(("library-row", 0usize), cx);
            assert!(matches!(commands.try_recv(), Ok(Command::LoadLibrary { lib }) if lib == "SASHELP"));
            assert!(matches!(view.read(cx).library_members["SASHELP"], LibMembers::Loading));
        });
        let class = DatasetInfo {
            lib: "SASHELP".into(), name: "CLASS".into(), nobs: 19, nvar: 5, ..Default::default()
        };
        events.try_send(EngineEvent::LibraryMembers {
            lib: "SASHELP".into(), result: Ok(vec![class]),
        }).unwrap();
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            assert!(w.try_find(("library-dataset-row", 1usize)).is_some());
            w.click(("library-row", 0usize), cx);
            w.click(("library-row", 1usize), cx);
            assert!(matches!(commands.try_recv(), Ok(Command::LoadLibrary { lib }) if lib == "WORK"));
        });
        events.try_send(EngineEvent::LibraryMembers { lib: "WORK".into(), result: Ok(vec![]) }).unwrap();
        events.try_send(EngineEvent::RunStarted).unwrap();
        events.try_send(EngineEvent::RunFinished {
            log: "NOTE: Libref RAWDATA1 was successfully assigned.".into(),
            listing: "user output".into(),
            elapsed: std::time::Duration::from_millis(42),
            datasets: Ok(vec![]),
            libraries: Ok(libs(&["RAWDATA1", "SASHELP", "WORK"])),
        }).unwrap();
        cx.run_until_parked();
        cx.update(|w, cx| {
            let app = view.read(cx);
            assert_eq!(app.libraries[0].name, "RAWDATA1");
            assert_eq!(app.expanded_libs, ["WORK"]);
            assert_eq!(app.library_members.len(), 1);
            assert!(matches!(app.library_members["WORK"], LibMembers::Loading));
            assert!(matches!(commands.try_recv(), Ok(Command::LoadLibrary { lib }) if lib == "WORK"));
            assert_eq!(app.listing_lines, ["user output"]);
            assert_eq!((app.summary.errors, app.summary.notes), (0, 1));
            assert_eq!(app.last_elapsed_ms, Some(42));
            w.render_frame(cx);
            w.click(("library-row", 0usize), cx);
            assert!(matches!(commands.try_recv(), Ok(Command::LoadLibrary { lib }) if lib == "RAWDATA1"));
            w.click("libraries-refresh", cx);
            assert!(matches!(commands.try_recv(), Ok(Command::RefreshLibraries)));
            assert!(view.read(cx).refreshing_libraries);
        });
        events.try_send(EngineEvent::LibrariesRefreshed(Ok(libs(&["WORK"])))).unwrap();
        events.try_send(EngineEvent::LibraryMembers { lib: "RAWDATA1".into(), result: Ok(vec![]) }).unwrap();
        events.try_send(EngineEvent::LibraryMembers { lib: "WORK".into(), result: Ok(vec![]) }).unwrap();
        cx.run_until_parked();
        cx.update(|w, cx| {
            let app = view.read(cx);
            assert!(!app.refreshing_libraries);
            assert_eq!(app.expanded_libs, ["WORK"]);
            assert!(!app.library_members.contains_key("RAWDATA1"));
            assert!(matches!(&app.library_rows()[1], super::LibraryRow::Hint { text } if text == "（空库）"));
            w.render_frame(cx);
            w.click("libraries-refresh", cx);
            assert!(view.read(cx).refreshing_libraries);
        });
        events.try_send(EngineEvent::Stopped).unwrap();
        cx.run_until_parked();
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert!(!app.refreshing_libraries && app.libraries.is_empty());
            assert!(app.library_members.is_empty());
            assert!(matches!(app.status, super::EngineStatus::Failed(_)));
        });
    }

    #[gpui_kit::test]
    fn libraries_keep_same_session_on_error_and_reset_on_reconnect(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("test.sas"), "saved").unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (commands, events) = mock_iom(&view, cx);
        let ds = DatasetInfo {
            lib: "RAWDATA1".into(), name: "AE".into(), updated: true, ..Default::default()
        };
        events.try_send(EngineEvent::WorkspaceReady {
            info: "mock IOM".into(), libraries: Ok(libs(&["RAWDATA1"])),
        }).unwrap();
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.press("ctrl-a", cx);
            w.input("draft", cx);
            w.click(("library-row", 0usize), cx);
        });
        events.try_send(EngineEvent::LibraryMembers {
            lib: "RAWDATA1".into(), result: Ok(vec![ds.clone()]),
        }).unwrap();
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            w.click(("library-dataset-row", 1usize), cx);
            assert!(view.read(cx).active_tab().unwrap().is_dataset());
            w.click("libraries-refresh", cx);
            assert!(view.read(cx).refreshing_libraries);
        });
        events.try_send(EngineEvent::LibrariesRefreshed(Err("模拟刷新失败".into()))).unwrap();
        cx.run_until_parked();
        cx.update(|w, cx| {
            let app = view.read(cx);
            assert!(!app.refreshing_libraries);
            assert_eq!(app.libraries[0].name, "RAWDATA1");
            assert!(matches!(&app.library_members["RAWDATA1"], LibMembers::Ready(v) if v[0].name == "AE"));
            assert_eq!(app.library_error.as_deref(), Some("模拟刷新失败"));
            let warning = app.log_lines.last().unwrap();
            assert_eq!(warning.kind, super::LogKind::Warning);
            assert!(warning.text.contains("刷新逻辑库失败：模拟刷新失败"));
            w.render_frame(cx);
            w.click("libraries-refresh", cx);
        });
        events.try_send(EngineEvent::LibrariesRefreshed(Ok(libs(&["RAWDATA1"])))).unwrap();
        events.try_send(EngineEvent::LibraryMembers {
            lib: "RAWDATA1".into(), result: Err("权限不足".into()),
        }).unwrap();
        cx.run_until_parked();
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert!(app.library_error.is_none());
            assert!(matches!(&app.library_rows()[1], super::LibraryRow::Hint { text } if text.contains("权限不足")));
        });
        events.try_send(EngineEvent::RunFinished {
            log: "NOTE: OK".into(), listing: String::new(), elapsed: Default::default(),
            datasets: Ok(vec![ds]), libraries: Ok(libs(&["RAWDATA1"])),
        }).unwrap();
        events.try_send(EngineEvent::RunFinished {
            log: "NOTE: OK".into(), listing: String::new(), elapsed: Default::default(),
            datasets: Err("VTABLE failed".into()), libraries: Err("VLIBNAM failed".into()),
        }).unwrap();
        events.try_send(EngineEvent::ConnectFailed {
            error: "连接失败".into(), still_connected: Some("mock IOM".into()),
        }).unwrap();
        cx.run_until_parked();
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert_eq!(app.libraries[0].name, "RAWDATA1");
            assert_eq!(app.datasets[0].name, "AE");
            assert!(!app.datasets[0].updated);
            assert_eq!((app.summary.errors, app.summary.warnings), (0, 0));
            assert!(app.log_lines.iter().any(|l| l.text.contains("VTABLE failed")));
        });
        events.try_send(EngineEvent::WorkspaceReady {
            info: "new IOM".into(), libraries: Err("新会话查询失败".into()),
        }).unwrap();
        events.try_send(EngineEvent::LibraryMembers { lib: "RAWDATA1".into(), result: Ok(vec![]) }).unwrap();
        cx.run_until_parked();
        drop(commands);
        cx.update(|w, cx| {
            let app = view.read(cx);
            assert!(app.libraries.is_empty() && app.library_members.is_empty());
            assert!(app.expanded_libs.is_empty() && app.datasets.is_empty());
            assert_eq!(app.library_error.as_deref(), Some("新会话查询失败"));
            assert_eq!(app.active_group().unwrap().tabs.len(), 1);
            let tab = app.active_tab().unwrap();
            assert!(tab.dirty);
            assert_eq!(tab.editor().unwrap().read(cx).text().to_string(), "draft");
            w.render_frame(cx);
            w.click("libraries-refresh", cx);
            assert_eq!(view.read(cx).library_error.as_deref(), Some("SAS 引擎已停止"));
            assert!(!view.read(cx).refreshing_libraries);
        });
    }
}
