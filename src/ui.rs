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
use crate::sas::eg_config::{self, EgIomProfile};
use crate::sas::engine::{
    ConnectionConfig, DatasetInfo, DatasetPayload, EngineEvent, EngineHandle, LibraryInfo,
    OutputFileInfo, RtfPageCheck,
};
use crate::sas::log::{LogContext, LogKind, LogLine, LogStreamParser, LogSummary, export_log_bytes};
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
        SelectColorTheme,
        CommentLines,
        UncommentLines,
        AddSelectionToSnippet,
        OpenSnippetManager,
        ExplorerRevealInOS,
        ExplorerCut,
        ExplorerCopy,
        ExplorerPaste,
        ExplorerCopyPath,
        ExplorerCopyRelativePath,
        ExplorerRename,
        ExplorerDelete
    ]
);

// ---------- 工作台颜色主题 ----------
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Palette {
    Dark, Light, OneDark, Solarized, ContrastDark, ContrastLight, OneDarkPro,
}

impl Palette {
    fn mode(self) -> ThemeMode {
        match self {
            Self::Light | Self::Solarized | Self::ContrastLight => ThemeMode::Light,
            _ => ThemeMode::Dark,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
struct ColorTheme {
    id: &'static str,
    group: &'static str,
    palette: Option<Palette>,
}

const THEMES: &[ColorTheme] = &[
    ColorTheme { id: "System", group: "跟随系统", palette: None },
    ColorTheme { id: "Light Modern", group: "浅色", palette: Some(Palette::Light) },
    ColorTheme { id: "Solarized Light", group: "浅色", palette: Some(Palette::Solarized) },
    ColorTheme { id: "Dark Modern", group: "深色", palette: Some(Palette::Dark) },
    ColorTheme { id: "One Dark", group: "深色", palette: Some(Palette::OneDark) },
    ColorTheme { id: "One Dark Pro", group: "深色", palette: Some(Palette::OneDarkPro) },
    ColorTheme { id: "Dark High Contrast", group: "高对比度", palette: Some(Palette::ContrastDark) },
    ColorTheme { id: "Light High Contrast", group: "高对比度", palette: Some(Palette::ContrastLight) },
];

impl ColorTheme {
    fn lookup(id: &str) -> &'static Self {
        THEMES.iter().find(|t| t.id.eq_ignore_ascii_case(id.trim()))
            .unwrap_or_else(|| THEMES.iter().find(|t| t.palette == Some(Palette::Dark)).unwrap())
    }

    fn resolve(&self, appearance: WindowAppearance) -> Palette {
        self.palette.unwrap_or(match appearance {
            WindowAppearance::Dark | WindowAppearance::VibrantDark => Palette::Dark,
            _ => Palette::Light,
        })
    }
}

struct ThemePicker {
    input: Entity<InputState>,
    _sub: Subscription,
    previous_focus: Option<FocusHandle>,
    selected: Option<&'static ColorTheme>,
    error: Option<String>,
    confirming: bool,
}

impl ThemePicker {
    fn matches(&self, cx: &App) -> Vec<&'static ColorTheme> {
        let query = self.input.read(cx).value().to_ascii_lowercase();
        THEMES.iter().filter(|theme| {
            query.split_whitespace().all(|word| {
                theme.group.contains(word) || theme.id.to_ascii_lowercase().contains(word)
            })
        }).collect()
    }
}

// 与 GPUI 的应用级 Theme 同步，供没有 App 参数的绘制回调（图标、悬停、拖动等）使用。
thread_local! {
    static ACTIVE_PALETTE: std::cell::Cell<Palette> = const { std::cell::Cell::new(Palette::Dark) };
}

#[derive(Clone, Copy)]
struct Swatch([u32; 7]);

impl Swatch {
    const fn with(mut self, palette: Palette, color: u32) -> Self {
        self.0[palette as usize] = color;
        self
    }

    fn color(self, palette: Palette) -> Hsla {
        let value = self.0[palette as usize];
        if value > 0xffffff { rgba(value).into() } else { rgb(value).into() }
    }
}

fn hsla(color: Swatch) -> Hsla {
    color.color(ACTIVE_PALETTE.get())
}

// 每行一个语义色，列顺序同 Palette：Dark、Light、One Dark、Solarized、深/浅高对比度、One Dark Pro。
// One Dark Pro 参考 Binaryify 的 themes/OneDark-Pro.json（MIT），半透明色使用 RRGGBBAA。
const CHROME_BG: Swatch = Swatch([0x181818, 0xf8f8f8, 0x21252b, 0xeee8d5, 0x000000, 0xffffff, 0x21252b]);
const TITLE_ACTIVITY_BG: Swatch = CHROME_BG.with(Palette::OneDarkPro, 0x282c34);
const EDITOR_BG: Swatch = Swatch([0x1f1f1f, 0xffffff, 0x282c34, 0xfdf6e3, 0x000000, 0xffffff, 0x282c34]);
const SURFACE: Swatch = Swatch([0x252526, 0xffffff, 0x2c313a, 0xfffaee, 0x080808, 0xffffff, 0x21252b]);
const BORDER: Swatch = Swatch([0x2b2b2b, 0xe0e0e0, 0x3b4049, 0xd6cfb9, 0xffffff, 0x000000, 0x181a1f]);
const PANEL_BORDER: Swatch = BORDER.with(Palette::OneDarkPro, 0x3e4452);
const STRONG_BORDER: Swatch = Swatch([0x454545, 0xb9b9b9, 0x515865, 0xb1aa96, 0xffffff, 0x000000, 0x3e4452]);
const FG: Swatch = Swatch([0xcccccc, 0x333333, 0xabb2bf, 0x40575d, 0xffffff, 0x000000, 0xabb2bf]);
const STATUS_FG: Swatch = FG.with(Palette::OneDarkPro, 0x9da5b4);
const FG_BRIGHT: Swatch = Swatch([0xffffff, 0x171717, 0xf0f3fa, 0x002b36, 0xffffff, 0x000000, 0xd7dae0]);
const TAB_ACTIVE_FG: Swatch = FG_BRIGHT.with(Palette::OneDarkPro, 0xdcdcdc);
const MUTED: Swatch = Swatch([0x9d9d9d, 0x565656, 0x9ca5b5, 0x52676b, 0xf2f2f2, 0x161616, 0x9da5b4]);
const MUTED_DIM: Swatch = Swatch([0x909090, 0x656565, 0x939daf, 0x57696c, 0xdddddd, 0x252525, 0x7f848e]);
const LINE_NUMBER: Swatch = MUTED_DIM.with(Palette::OneDarkPro, 0x495162);
const ICON_IDLE: Swatch = MUTED_DIM;
const ICON_ACTIVE: Swatch = FG_BRIGHT;
const HOVER_BG: Swatch = Swatch([0x2a2d2e, 0xeaecef, 0x323842, 0xe6e0cc, 0x242424, 0xe2e2e2, 0x2c313a]);
const SELECTED_BG: Swatch = Swatch([0x37373d, 0xdceafa, 0x3b4353, 0xd6e4dd, 0x16394e, 0xc6e5ff, 0x2c313a]);
const ACCENT: Swatch = Swatch([0x0078d4, 0x005fb8, 0x61afef, 0x1169a0, 0x00ffff, 0x000080, 0x4d78cc]);
const ACCENT_HOVER: Swatch = Swatch([0x026ec1, 0x0052a0, 0x82c6ff, 0x095786, 0x89ffff, 0x000060, 0x528bff]);
const ACCENT_PRESSED: Swatch = Swatch([0x005fb8, 0x00478b, 0x4796d6, 0x054566, 0x00cccc, 0x000040, 0x4067ad]);
const ON_ACCENT: Swatch = Swatch([0xffffff, 0xffffff, 0x10151b, 0xffffff, 0x000000, 0xffffff, 0xf8fafd]);
const SAS_FILE_ICON: Swatch = Swatch([0x519aba, 0x176997, 0x61afef, 0x146495, 0x00ffff, 0x000080, 0x61afef]);
const DATASET_ICON: Swatch = Swatch([0x4fc1ff, 0x006a98, 0x56b6c2, 0x087471, 0x00ffff, 0x000080, 0x56b6c2]);
const FOLDER_ICON: Swatch = Swatch([0xdcb67a, 0x915908, 0xe5c07b, 0x865a08, 0xffff00, 0x592600, 0xe5c07b]);
const INPUT_BG: Swatch = Swatch([0x313131, 0xf1f1f1, 0x343a45, 0xf6efdb, 0x141414, 0xf5f5f5, 0x1d1f23]);
const BUTTON_BG: Swatch = INPUT_BG.with(Palette::OneDarkPro, 0x404754);
const INPUT_HOVER: Swatch = Swatch([0x3c3c3c, 0xe5e5e5, 0x414854, 0xe6dec9, 0x252525, 0xe5e5e5, 0x343a45]);
const SELECTION: Swatch = Swatch([0x264f78, 0xadd6ff, 0x394b63, 0xc7dfda, 0x003567, 0xbaddff, 0x67769660]);
const CARET: Swatch = Swatch([0xaeafad, 0x111111, 0x61afef, 0x073642, 0xffff00, 0x000080, 0x528bff]);
const ROW_ALT: Swatch = Swatch([0x232323, 0xf7f8fa, 0x2b303a, 0xf6efda, 0x101010, 0xf5f5f5, 0x2c313c]);
const TAB_HOVER_BG: Swatch = ROW_ALT.with(Palette::OneDarkPro, 0x323842);
const ACTIVE_LINE: Swatch = Swatch([0x282828, 0xf5f5f5, 0x303641, 0xeee8d5, 0x181818, 0xeeeeee, 0x2c313c]);
const SCROLL_THUMB: Swatch = Swatch([0x424242, 0xc1c1c1, 0x505766, 0xcac4b3, 0xffffff, 0x000000, 0x4e566660]);
const SCROLL_HOVER: Swatch = Swatch([0x555555, 0xa0a0a0, 0x626b7e, 0xaba694, 0x00ffff, 0x000080, 0x5a637580]);
const LINK: Swatch = Swatch([0x4daafc, 0x005fb8, 0x77c1ff, 0x106496, 0x00ffff, 0x000080, 0x61afef]);
const ERROR_FG: Swatch = Swatch([0xff6969, 0xb42318, 0xf5838d, 0xb42328, 0xff8787, 0x8b0000, 0xe06c75]);
const WARNING_FG: Swatch = Swatch([0xcca700, 0x825000, 0xe5c07b, 0x805700, 0xffff00, 0x572d00, 0xd19a66]);
const INFO_FG: Swatch = Swatch([0x58a6ff, 0x005fb8, 0x61afef, 0x09659c, 0x00ffff, 0x000080, 0x61afef]);
const CHKLOG_FG: Swatch = Swatch([0xd6a0ff, 0x7835a8, 0xd9a2fa, 0x804197, 0xffaaff, 0x650080, 0xd59aff]);
const SUCCESS_FG: Swatch = Swatch([0x89d185, 0x166b31, 0x98c379, 0x447000, 0x68ff68, 0x004000, 0x98c379]);
const ERROR_BG: Swatch = Swatch([0x391f20, 0xffecea, 0x402831, 0xffe7d8, 0x300000, 0xffeded, 0x402831]);
const WARNING_BG: Swatch = Swatch([0x332b21, 0xfff6da, 0x393428, 0xffefbf, 0x242000, 0xfffacd, 0x393428]);
const INFO_BG: Swatch = Swatch([0x1b2b3a, 0xe8f2ff, 0x273746, 0xe4efe8, 0x002039, 0xe1f2ff, 0x273746]);
const SUCCESS_BG: Swatch = Swatch([0x1f3a2a, 0xe4f8ea, 0x253b34, 0xe7efcf, 0x002000, 0xe1ffe1, 0x253b34]);
const DANGER_BG: Swatch = Swatch([0xc42b1c; 7]);
const DANGER_HOVER: Swatch = Swatch([0xaa241b; 7]);
const DANGER_ACTIVE: Swatch = Swatch([0x931c13; 7]);
const MATCH_BG: Swatch = Swatch([0x604621, 0xffedab, 0x584525, 0xffec97, 0x493d00, 0xffef75, 0xffffff22]);
const CURRENT_MATCH_BG: Swatch = Swatch([0x784211, 0xffca70, 0x6a3618, 0xffcd77, 0x632900, 0xffc45e, 0xd19a6644]);
const MATCH_FILL: Swatch = Swatch([0xd99737, 0xffcf46, 0xd19a66, 0xffcd33, 0xe7cb00, 0xffda00, 0xffffff22]);
const MATCH_OUTLINE: Swatch = Swatch([0xffb454, 0x9b4a00, 0xe5c07b, 0x8a4b00, 0xffff00, 0x6a2800, 0xffffff5a]);
const MAX_DATASET_ROWS: u64 = 50_000;
const MAX_DIFF_ROWS: u64 = 50_000;

static APP_LOGO: std::sync::LazyLock<Arc<Image>> = std::sync::LazyLock::new(|| {
    Arc::new(Image::from_bytes(ImageFormat::Svg, include_bytes!("../assets/saside.svg").to_vec()))
});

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
const ICON_STOP_ROUNDED: &[u8] = br#"<svg width="16" height="16" viewBox="0 0 16 16" xmlns="http://www.w3.org/2000/svg" fill="currentColor"><rect x="3" y="3" width="10" height="10" rx="2.5" ry="2.5"/></svg>"#;
const ICON_ELLIPSIS: &[u8] = include_bytes!("../assets/icons/ellipsis.svg");
const ICON_TABLE: &[u8] = include_bytes!("../assets/icons/table.svg");
const ICON_LIBRARY: &[u8] = include_bytes!("../assets/icons/library.svg");
const ICON_FOLDER: &[u8] = include_bytes!("../assets/icons/folder.svg");
const ICON_LIB_WORK: &[u8] = include_bytes!("../assets/icons/library-work.svg");
const ICON_PROJECT: &[u8] = include_bytes!("../assets/icons/project.svg");
const ICON_ADD: &[u8] = include_bytes!("../assets/icons/add.svg");
const ICON_REFRESH: &[u8] = include_bytes!("../assets/icons/refresh.svg");
const ICON_OPEN_NEW: &[u8] = include_bytes!("../assets/icons/open-new.svg");
const ICON_NEW_FILE: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-linejoin="round"><path d="M6.5 14.5H2.5v-13H9l4 4V7M8.5 1.5v5H13"/><circle cx="11.5" cy="11.5" r="4"/><path d="M9 11.5h5M11.5 9v5"/></svg>"#;
const ICON_NEW_FOLDER: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-linejoin="round"><path d="M6 13.5H1.5v-11H6l2 2h6.5V7M1.5 6.5h8"/><circle cx="11.5" cy="11.5" r="4"/><path d="M9 11.5h5M11.5 9v5"/></svg>"#;
const ICON_COLLAPSE_ALL: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor"><rect x="1.5" y="1.5" width="10" height="10" rx="1.5"/><path d="M4 6.5h5M4.5 13q0 1.5 1.5 1.5h7q1.5 0 1.5-1.5V6q0-1.5-1.5-1.5"/></svg>"#;
const ICON_LOADING: &[u8] = include_bytes!("../assets/icons/loading.svg");
const ICON_RTF_TO_PDF: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"><path d="M8.5 1.5H4.5L1.5 4.5v9h7"/><path d="M8.5 1.5v3h3"/><path d="M8 9h6M11.5 6.5 14 9l-2.5 2.5"/></svg>"#;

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
        ProjectSource::Saved => svg_icon(ICON_PROJECT, size, hsla(FOLDER_ICON)),
        ProjectSource::Detected(DetectedKind::Git) => {
            svg_icon(ICON_SOURCE_CONTROL, size, hsla(ERROR_FG))
        }
        ProjectSource::Detected(DetectedKind::VsCode) => {
            svg_icon(ICON_EXTENSIONS, size, hsla(INFO_FG))
        }
        ProjectSource::Detected(DetectedKind::Mercurial) => {
            svg_icon(ICON_FOLDER, size, hsla(DATASET_ICON))
        }
        ProjectSource::Detected(DetectedKind::Svn) => svg_icon(ICON_FOLDER, size, hsla(SUCCESS_FG)),
        ProjectSource::Detected(DetectedKind::Any) => svg_icon(ICON_FOLDER, size, hsla(FOLDER_ICON)),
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
        "WORK" => svg_icon(ICON_LIB_WORK, size, hsla(DATASET_ICON)),
        "SASHELP" | "SASUSER" => svg_icon(ICON_FOLDER, size, hsla(FOLDER_ICON)),
        _ => svg_icon(ICON_LIBRARY, size, hsla(DATASET_ICON)),
    }
}

fn apply_color_theme(choice: &ColorTheme, appearance: WindowAppearance, cx: &mut App) {
    let palette = choice.resolve(appearance);
    ACTIVE_PALETTE.set(palette);
    Theme::change(palette.mode(), None, cx);
    Theme::update(cx, |theme| {
        let c = &mut theme.colors;
        c.background = hsla(EDITOR_BG);
        c.foreground = hsla(FG);
        c.muted = hsla(HOVER_BG);
        c.muted_foreground = hsla(MUTED);
        c.border = hsla(BORDER);
        c.input = hsla(INPUT_BG);
        c.caret = hsla(CARET);
        c.selection = hsla(SELECTION);

        c.sidebar = hsla(CHROME_BG);
        c.sidebar_foreground = hsla(FG);
        c.sidebar_border = hsla(BORDER);
        c.sidebar_accent = hsla(SELECTED_BG);
        c.sidebar_accent_foreground = hsla(FG_BRIGHT);
        c.sidebar_primary = hsla(ACCENT);
        c.sidebar_primary_foreground = hsla(ON_ACCENT);

        c.title_bar = hsla(TITLE_ACTIVITY_BG);
        c.title_bar_border = hsla(BORDER);
        c.tab_bar = hsla(CHROME_BG);
        c.tab = hsla(CHROME_BG);
        c.tab_active = hsla(EDITOR_BG);
        c.tab_active_foreground = hsla(TAB_ACTIVE_FG);
        c.tab_foreground = hsla(MUTED);
        c.status_bar = hsla(CHROME_BG);
        c.status_bar_border = hsla(BORDER);

        c.list = hsla(CHROME_BG);
        c.list_hover = hsla(HOVER_BG);
        c.list_active = hsla(SELECTED_BG);
        c.list_active_border = hsla(ACCENT);
        c.list_head = hsla(CHROME_BG);

        c.table = hsla(EDITOR_BG);
        c.table_head = hsla(SURFACE);
        c.table_head_foreground = hsla(FG);
        c.table_hover = hsla(HOVER_BG);
        // gpui-component's DataTable paints `table_active` as an overlay above cell text;
        // keep it translucent so focused/selected cells remain readable.
        c.table_active = hsla(ACCENT).opacity(0.18);
        c.table_active_border = hsla(ACCENT);
        c.table_even = hsla(ROW_ALT);
        c.table_row_border = hsla(BORDER);

        c.primary = hsla(ACCENT);
        c.primary_hover = hsla(ACCENT_HOVER);
        c.primary_active = hsla(ACCENT_PRESSED);
        c.primary_foreground = hsla(ON_ACCENT);
        c.button_primary = hsla(ACCENT);
        c.button_primary_hover = hsla(ACCENT_HOVER);
        c.button_primary_active = hsla(ACCENT_PRESSED);
        c.button_primary_foreground = hsla(ON_ACCENT);

        c.accent = hsla(HOVER_BG);
        c.accent_foreground = hsla(FG_BRIGHT);
        c.ring = hsla(ACCENT);

        c.secondary = hsla(INPUT_BG);
        c.secondary_hover = hsla(INPUT_HOVER);
        c.secondary_active = hsla(SELECTED_BG);
        c.secondary_foreground = hsla(FG);
        c.button = hsla(BUTTON_BG);
        c.button_hover = hsla(INPUT_HOVER);
        c.button_active = hsla(SELECTED_BG);
        c.button_foreground = hsla(FG);

        c.danger = hsla(ERROR_FG);
        c.danger_foreground = white();
        c.danger_hover = hsla(DANGER_HOVER);
        c.danger_active = hsla(DANGER_ACTIVE);
        c.button_danger = hsla(DANGER_BG);
        c.button_danger_hover = hsla(DANGER_HOVER);
        c.button_danger_active = hsla(DANGER_ACTIVE);
        c.button_danger_foreground = white();
        c.warning = hsla(WARNING_FG);
        c.info = hsla(INFO_FG);
        c.success = hsla(SUCCESS_FG);

        c.popover = hsla(SURFACE);
        c.popover_foreground = hsla(FG);
        c.scrollbar = hsla(EDITOR_BG);
        c.scrollbar_thumb = hsla(SCROLL_THUMB);
        c.scrollbar_thumb_hover = hsla(SCROLL_HOVER);
        c.link = hsla(LINK);
        c.link_hover = hsla(LINK);
        c.link_active = hsla(LINK);

        theme.radius = px(4.);
        theme.radius_lg = px(8.);
        theme.focus_ring = false;
        theme.mono_font_size = px(14.);

        let mut hl = (*theme.highlight_theme).clone();
        hl.name = format!("SAS {}", choice.id);
        hl.appearance = palette.mode();
        hl.style.editor_background = Some(hsla(EDITOR_BG));
        hl.style.editor_foreground = Some(hsla(FG));
        hl.style.editor_active_line = Some(hsla(ACTIVE_LINE));
        hl.style.editor_line_number = Some(hsla(LINE_NUMBER));
        hl.style.editor_active_line_number = Some(hsla(FG));
        hl.style.editor_invisible = Some(hsla(SCROLL_THUMB));
        hl.style.editor_gutter_background = Some(hsla(EDITOR_BG));
        let syntax = &mut hl.style.syntax;
        // ThemeStyle 为非穷尽结构，使用 GPUI 的主题配置格式构造空样式。
        let plain: gpui_kit::component::highlighter::ThemeStyle =
            serde_json::from_str("{}").expect("empty token style");
        let token = |swatch| {
            let mut style = plain;
            style.color = Some(hsla(swatch));
            Some(style)
        };
        syntax.keyword = token(Swatch([0x569cd6, 0x0000ff, 0xc678dd, 0x155e9a, 0x64caff, 0x000080, 0xc678dd]));
        syntax.comment = token(Swatch([0x6a9955, 0x008000, 0x92a0ad, 0x607367, 0x91ff91, 0x004500, 0x7f848e]));
        if palette == Palette::OneDarkPro && let Some(comment) = &mut syntax.comment {
            comment.font_style = Some(gpui_kit::component::highlighter::FontStyle::Italic);
        }
        syntax.string = token(Swatch([0xce9178, 0xa31515, 0x98c379, 0x08746b, 0xffb584, 0x800000, 0x98c379]));
        syntax.number = token(Swatch([0xb5cea8, 0x086653, 0xd19a66, 0x9c4714, 0xbdff9e, 0x004040, 0xd19a66]));
        syntax.function = token(Swatch([0xdcdcaa, 0x795e26, 0x61afef, 0x805600, 0xffff80, 0x5a3500, 0x61afef]));
        syntax.type_ = token(Swatch([0x4ec9b0, 0x237268, 0xe5c07b, 0x506900, 0x5affdf, 0x004040, 0xe5c07b]));
        syntax.variable = token(Swatch([0x9cdcfe, 0x001080, 0xe88c94, 0x45598b, 0xa6ddff, 0x000064, 0xe06c75]));
        syntax.preproc = token(Swatch([0xc586c0, 0x871094, 0x56b6c2, 0xa62c68, 0xff91ff, 0x630063, 0xd19a66]));
        syntax.variable_special = if palette == Palette::OneDarkPro { syntax.preproc } else { syntax.variable };
        syntax.operator = token(FG);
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
enum RunIssue {
    Error,
    Warning,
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

enum OpenPathLoadError {
    Directory,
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
    Diff(Entity<DiffView>),
    RtfPreview(Entity<crate::rtf::RtfPreviewView>),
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
            TabContent::Dataset { .. } | TabContent::Diff(_) | TabContent::RtfPreview(_) => None,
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
}

fn display_width(s: &str) -> usize {
    s.chars()
        .map(|c| if c.is_ascii() { 1 } else { 2 })
        .sum()
}

fn cell_width(s: &str) -> f32 {
    (display_width(s) as f32 * 7.6 + 26.0).clamp(72.0, 320.0)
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
        Self::from_rows(payload.columns.clone(), payload.rows.clone())
    }

    fn from_rows(columns: Vec<String>, mut rows: Vec<Vec<String>>) -> Self {
        let col_count = columns.len();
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
        background_color: Some(hsla(MATCH_BG)),
        color: Some(hsla(FG_BRIGHT)),
        ..Default::default()
    })])
}

// 编辑器和只读日志共用查找控件。绑定具体的编辑器，防止切换标签后误替换。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum FindTarget {
    Editor(EntityId),
    Log,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum FindScope {
    All,
    Code,
    Comments,
}

impl FindScope {
    fn label(self) -> &'static str {
        match self {
            Self::All => "代码和注释",
            Self::Code => "仅代码",
            Self::Comments => "仅注释",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReplaceTarget {
    Current,
    All,
    Selection,
}

const FIND_LIMIT: usize = 50_000;
const FIND_DEFAULT_WIDTH: f32 = 419.;
const FIND_MIN_WIDTH: f32 = 320.;
const FIND_RIGHT_MARGIN: f32 = 6.;

#[derive(Default)]
struct FindResults {
    pattern: Option<regex::Regex>,
    error: Option<String>,
    // 日志按行保存行内字节范围，编辑器使用整篇文档的字节范围。
    hits: Vec<search::Hit>,
    current: usize,
    limited: bool,
    scanned_rows: usize,
}

impl FindResults {
    fn compile(query: &search::Query) -> Self {
        let mut results = Self::default();
        if !query.text.is_empty() {
            match query.pattern() {
                Ok(pattern) => results.pattern = Some(pattern),
                Err(error) => results.error = Some(error),
            }
        }
        results
    }

    fn scan(&mut self, line: usize, text: &str, scope: FindScope) {
        let Some(pattern) = &self.pattern else { return };
        let comments = if scope == FindScope::All { Vec::new() } else { crate::syntax::comment_ranges(text) };
        let mut comments = comments.iter().peekable();
        // 在原文上匹配以保留正则锚点和单词边界，只接受完全落在指定范围内的命中。
        for found in pattern.find_iter(text) {
            while comments.next_if(|r| r.end <= found.start()).is_some() {}
            let allowed = match scope {
                FindScope::All => true,
                FindScope::Code => comments.peek().is_none_or(|r| found.start() < r.start && found.end() <= r.start),
                FindScope::Comments => comments.peek().is_some_and(|r| r.start <= found.start() && found.end() <= r.end),
            };
            if !allowed { continue; }
            if self.hits.len() == FIND_LIMIT {
                self.limited = true;
                break;
            }
            self.hits.push(search::Hit { line, range: found.range() });
        }
    }

    fn append_log(&mut self, lines: &[LogLine], index: &LogIndex) {
        // 按可见位置增量查找：新错误可能让较早收到的源码行首次可见。
        let rows = index.filtered();
        let count = rows.map_or(lines.len(), <[usize]>::len);
        if self.pattern.is_some() {
            for position in self.scanned_rows..count {
                if self.limited { break; }
                let row = rows.map_or(position, |rows| rows[position]);
                self.scan(row, &lines[row].text, FindScope::All);
            }
        }
        self.scanned_rows = count;
    }

    fn seek(&mut self, row: usize, byte: usize) {
        let index = self.hits.partition_point(|hit| (hit.line, hit.range.start) < (row, byte));
        self.current = if index < self.hits.len() { index } else { 0 };
    }

    fn step(&mut self, previous: bool) {
        let n = self.hits.len();
        if n > 0 {
            self.current = (self.current + if previous { n - 1 } else { 1 }) % n;
        }
    }

    fn active(&self) -> Option<&search::Hit> {
        self.hits.get(self.current)
    }
}

struct FindPanel {
    target: Option<FindTarget>,
    width: f32,
    input: Entity<InputState>,
    replacement: Entity<InputState>,
    _subscriptions: [Subscription; 2],
    replace_mode: bool,
    query: search::Query,
    scope: FindScope,
    // 查找定位会改变编辑器选区，不能把自动选中的命中当成用户指定的替换范围。
    selection: Option<Range<usize>>,
    revealed: Option<Range<usize>>,
    results: FindResults,
    marks: Option<input::RangeDecorationCollection>,
    current_mark: Option<input::RangeDecorationCollection>,
}

impl FindPanel {
    fn new(window: &mut Window, cx: &mut Context<IdeApp>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("查找"));
        let replacement = cx.new(|cx| InputState::new(window, cx).placeholder("替换"));
        let query_sub = cx.subscribe_in(&input, window, |app, input, event, _, cx| {
            if app.find.target.is_none() { return; }
            match event {
                InputEvent::Change => {
                    let text = input.read(cx).value().to_string();
                    if app.find.query.text != text {
                        app.find.query.text = text;
                        app.refresh_find(true, cx);
                    }
                }
                InputEvent::PressEnter { shift, .. } => app.step_find(*shift, cx),
                _ => {}
            }
        });
        let replace_sub = cx.subscribe_in(&replacement, window, |app, _, event, window, cx| {
            if let InputEvent::PressEnter { secondary, .. } = event {
                let target = if *secondary { ReplaceTarget::All } else { ReplaceTarget::Current };
                app.replace_find(target, window, cx);
            }
        });
        Self {
            target: None,
            width: FIND_DEFAULT_WIDTH,
            input,
            replacement,
            _subscriptions: [query_sub, replace_sub],
            replace_mode: false,
            query: search::Query::default(),
            scope: FindScope::All,
            selection: None,
            revealed: None,
            results: FindResults::default(),
            marks: None,
            current_mark: None,
        }
    }

    fn track_selection(&mut self, range: Range<usize>) -> bool {
        if self.revealed.as_ref() == Some(&range) { return false; }
        self.revealed = None;
        let selection = (!range.is_empty()).then_some(range);
        if self.selection == selection { return false; }
        self.selection = selection;
        true
    }

    fn selection_hits(&self) -> &[search::Hit] {
        let Some(range) = &self.selection else { return &[] };
        let hits = &self.results.hits;
        let hits = &hits[hits.partition_point(|h| h.range.start < range.start)..];
        &hits[..hits.partition_point(|h| h.range.start < range.end && h.range.end <= range.end)]
    }

    fn replacement_edit(&self, target: ReplaceTarget, text: &str, replacement: &str) -> Option<(Range<usize>, String)> {
        if target != ReplaceTarget::Current && self.results.limited { return None; }
        let pattern = self.results.pattern.as_ref()?;
        let (range, hits) = match target {
            ReplaceTarget::Current => {
                let hit = self.results.active()?;
                (hit.range.clone(), std::slice::from_ref(hit))
            }
            ReplaceTarget::All => (0..text.len(), self.results.hits.as_slice()),
            ReplaceTarget::Selection => (self.selection.clone()?, self.selection_hits()),
        };
        if hits.is_empty() { return None; }
        // 仅替换已过滤的命中；一次提交整段更改，便于一次撤销。
        let mut output = String::with_capacity(range.len());
        let mut from = range.start;
        for hit in hits {
            output.push_str(text.get(from..hit.range.start)?);
            let captures = pattern.captures_at(text, hit.range.start)?;
            if captures.get(0)?.range() != hit.range { return None; }
            if self.query.regex {
                captures.expand(replacement, &mut output);
            } else {
                output.push_str(replacement);
            }
            from = hit.range.end;
        }
        output.push_str(text.get(from..range.end)?);
        Some((range, output))
    }

    fn reset(&mut self, cx: &mut App) {
        self.target = None;
        self.replace_mode = false;
        self.selection = None;
        self.revealed = None;
        self.results = FindResults::default();
        for marks in [self.marks.take(), self.current_mark.take()].into_iter().flatten() {
            marks.dispose(cx);
        }
    }
}

const LOG_ROW_HEIGHT: f32 = 18.;
const LOG_PADDING: f32 = 12.;
const LOG_FONT_SIZE: f32 = 12.5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LogFilter {
    Error,
    Warning,
    Note,
    Chklog,
}

fn log_line_display_cols(text: &str) -> usize {
    text.chars()
        .map(|c| match c {
            '\t' => 4,
            c if c.is_ascii() => 1,
            _ => 2,
        })
        .sum()
}

// 分类索引覆盖全部累计日志；选区、查找和跳行始终保存原始行号，只有列表使用可见位置。
#[derive(Default)]
struct LogIndex {
    indexed: usize,
    errors: Vec<usize>,
    warnings: Vec<usize>,
    notes: Vec<usize>,
    chklog: Vec<usize>,
    widest_all: Option<(usize, usize)>,
    context: LogContext,
    filter: Option<LogFilter>,
}

impl LogIndex {
    fn append(&mut self, lines: &[LogLine]) {
        for (row, line) in lines.iter().enumerate().skip(self.indexed) {
            let cols = log_line_display_cols(&line.text);
            if self.widest_all.is_none_or(|(_, best)| cols > best) {
                self.widest_all = Some((row, cols));
            }
            self.context.append(row, line);
            if line.chklog {
                self.chklog.push(row);
            }
            match line.kind {
                LogKind::Error => self.errors.push(row),
                LogKind::Warning => self.warnings.push(row),
                LogKind::Note => self.notes.push(row),
                _ => {}
            }
        }
        self.indexed = lines.len();
    }

    fn widest_visible_position(&self, lines: &[LogLine]) -> Option<usize> {
        match self.filtered() {
            None => self.widest_all.map(|(row, _)| row),
            Some(rows) => rows
                .iter()
                .enumerate()
                .max_by_key(|&(_, &row)| {
                    lines
                        .get(row)
                        .map_or(0, |line| log_line_display_cols(&line.text))
                })
                .map(|(pos, _)| pos),
        }
    }

    fn filtered(&self) -> Option<&[usize]> {
        match self.filter {
            Some(LogFilter::Error) => Some(&self.context.errors.rows),
            Some(LogFilter::Warning) => Some(&self.context.warnings.rows),
            Some(LogFilter::Note) => Some(&self.notes),
            Some(LogFilter::Chklog) => Some(&self.chklog),
            None => None,
        }
    }

    fn divider_before(&self, row: usize) -> bool {
        match self.filter {
            Some(LogFilter::Error) => self.context.errors.divider_before(row),
            Some(LogFilter::Warning) => self.context.warnings.divider_before(row),
            _ => false,
        }
    }

    fn len(&self) -> usize {
        self.filtered().map_or(self.indexed, |rows| rows.len())
    }

    fn row(&self, position: usize) -> Option<usize> {
        match self.filtered() {
            Some(rows) => rows.get(position).copied(),
            None => (position < self.indexed).then_some(position),
        }
    }

    fn position(&self, row: usize) -> Option<usize> {
        match self.filtered() {
            Some(rows) => rows.binary_search(&row).ok(),
            None => (row < self.indexed).then_some(row),
        }
    }

    fn visible_rows(&self, range: std::ops::Range<usize>) -> impl Iterator<Item = usize> {
        let rows = self.filtered();
        let positions = match rows {
            Some(rows) => rows.partition_point(|&r| r < range.start)..rows.partition_point(|&r| r < range.end),
            None => range,
        };
        positions.map(move |i| rows.map_or(i, |rows| rows[i]))
    }
}

// 选区不依赖 uniform_list 当前挂载的行。列是 UTF-8 字节偏移。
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

    fn styled_line(&self, row: usize, line: &str, color: Hsla, find: Option<&FindResults>) -> StyledText {
        let mut text = line.to_owned();
        let mut styles = Vec::new();
        let selection = self.row_range(row, text.len()).map(|(mut range, newline)| {
            if newline {
                text.push(' ');
                range.end += 1;
            }
            range
        });
        // StyledText 要求有序且不重叠。鼠标选区优先，不改变复制时的原始文本。
        if let Some(results) = find {
            let start = results.hits.partition_point(|hit| hit.line < row);
            for (i, hit) in results.hits.iter().enumerate().skip(start).take_while(|(_, h)| h.line == row) {
                let style = HighlightStyle {
                    background_color: Some(hsla(if i == results.current { CURRENT_MATCH_BG } else { MATCH_BG })),
                    color: Some(hsla(FG_BRIGHT)),
                    ..Default::default()
                };
                let range = hit.range.clone();
                if let Some(sel) = &selection && sel.start < range.end && range.start < sel.end {
                    if range.start < sel.start { styles.push((range.start..sel.start, style)); }
                    if sel.end < range.end { styles.push((sel.end..range.end, style)); }
                } else if !range.is_empty() {
                    styles.push((range, style));
                }
            }
        }
        if let Some(sel) = selection && !sel.is_empty() {
            let at = styles.partition_point(|(range, _)| range.start < sel.start);
            styles.insert(at, (sel, HighlightStyle { background_color: Some(color), ..Default::default() }));
        }
        StyledText::new(text).with_highlights(styles)
    }

    fn text(&self, lines: &[LogLine], index: &LogIndex) -> String {
        let (start, end) = self.ordered();
        let mut text = String::new();
        for row in index.visible_rows(start.row..(end.row + 1).min(lines.len())) {
            let line = &lines[row];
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

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum ProgramScope {
    Global,
    File(String),
    Untitled(EntityId),
}

impl ProgramScope {
    fn file(path: &Path) -> Self {
        Self::File(path_key(&path.to_string_lossy()))
    }
}

struct ProgramOutput {
    log_lines: Vec<LogLine>,
    log_index: LogIndex,
    log_scroll: UniformListScrollHandle,
    log_selection: LogSelection,
    log_jump: Option<LogPoint>,
    log_preview: Option<LogPoint>,
    log_goto_origin: Point<Pixels>,
    summary: LogSummary,
    listing_lines: Vec<String>,
    output_files: Vec<OutputFileInfo>,
    datasets: Vec<DatasetInfo>,
    dataset_selection: DatasetSelection,
    last_elapsed_ms: Option<u128>,
}

impl Default for ProgramOutput {
    fn default() -> Self {
        Self {
            log_lines: Vec::new(),
            log_index: LogIndex::default(),
            log_scroll: UniformListScrollHandle::new(),
            log_selection: LogSelection::default(),
            log_jump: None,
            log_preview: None,
            log_goto_origin: Point::default(),
            summary: LogSummary::default(),
            listing_lines: Vec::new(),
            output_files: Vec::new(),
            datasets: Vec::new(),
            dataset_selection: DatasetSelection::default(),
            last_elapsed_ms: None,
        }
    }
}

impl ProgramOutput {
    fn is_empty(&self) -> bool {
        self.log_lines.is_empty()
            && self.listing_lines.is_empty()
            && self.output_files.is_empty()
            && self.datasets.is_empty()
            && self.last_elapsed_ms.is_none()
    }
}

fn tab_output_scope(tab: &Tab) -> Option<ProgramScope> {
    if !tab.is_sas() {
        return None;
    }
    if let Some(path) = &tab.path {
        Some(ProgramScope::file(path))
    } else {
        tab.editor().map(|e| ProgramScope::Untitled(e.entity_id()))
    }
}

fn remap_scope_key(key: &str, moves: &[(PathBuf, PathBuf)]) -> Option<String> {
    let remapped = crate::explorer_ops::remap_path_after_move(Path::new(key), moves)?;
    Some(path_key(&remapped.to_string_lossy()))
}

fn remap_program_scope(scope: &ProgramScope, moves: &[(PathBuf, PathBuf)]) -> ProgramScope {
    match scope {
        ProgramScope::File(key) => remap_scope_key(key, moves)
            .map(ProgramScope::File)
            .unwrap_or_else(|| scope.clone()),
        other => other.clone(),
    }
}

fn scope_key_is_deleted(key: &str, deleted: &[PathBuf]) -> bool {
    let path = Path::new(key);
    deleted
        .iter()
        .any(|d| crate::explorer_ops::path_is_same_or_descendant(path, d))
}

pub struct IdeApp {
    engine: EngineHandle,
    status: EngineStatus,
    status_detail: String,
    workspace_dir: PathBuf,
    explorer: FileTree,
    explorer_state_path: Option<PathBuf>,
    explorer_state: crate::explorer_state::ExplorerState,
    explorer_refresh_seq: u64,
    explorer_create_seq: u64,
    project_open_seq: u64,
    search: WorkspaceSearch,
    pending_runs: VecDeque<PathBuf>,
    pending_run_clear_log: bool,
    pending_run_load: Option<PathBuf>,
    run_load_seq: u64,
    // 引擎按提交顺序返回结果。未命名编辑器也占一位，避免连续 F3 时标错文件。
    submitted_files: VecDeque<Option<PathBuf>>,
    submitted_scopes: VecDeque<ProgramScope>,
    active_running_scope: Option<ProgramScope>,
    active_output_scope: ProgramScope,
    saved_outputs: HashMap<ProgramScope, ProgramOutput>,
    in_background_output_scope: bool,
    run_issues: HashMap<PathBuf, RunIssue>,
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
    diff_seq: u64,
    datasets: Vec<DatasetInfo>,
    dataset_selection: DatasetSelection,
    dataset_focus: FocusHandle,
    libraries: Vec<LibraryInfo>,
    library_error: Option<String>,
    refreshing_libraries: bool,
    resetting_libraries: bool,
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
    update_check_seq: u64,
    update_download_seq: u64,
    update_cancel: Option<Arc<AtomicBool>>,
    update_notes_scroll: ScrollHandle,
    dataset_catalog: Arc<std::sync::RwLock<crate::annotations::DatasetCatalog>>,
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
    #[cfg(test)]
    last_revealed_paths: Vec<PathBuf>,
    #[cfg(test)]
    last_default_opened_paths: Vec<PathBuf>,
}

struct ExplorerClipboard {
    paths: Vec<PathBuf>,
    cut: bool,
}

struct ExplorerDeleteModal {
    items: Vec<(PathBuf, bool)>,
    dirty_count: usize,
    permanent: bool,
    error_hint: Option<String>,
    busy: bool,
    focus_handle: FocusHandle,
    previous_focus: Option<FocusHandle>,
}

struct FilePropertiesInfo {
    is_folder: bool,
    kind_label: &'static str,
    entry_path: String,
    physical_path: Result<String, String>,
    size_bytes: Option<u64>,
}

struct FilePropertiesModal {
    name: String,
    is_folder: bool,
    kind_label: &'static str,
    entry_path: String,
    physical_path: Result<String, String>,
    size_bytes: Option<u64>,
    loading: bool,
    copied: bool,
    focus_handle: FocusHandle,
    previous_focus: Option<FocusHandle>,
}

fn inspect_file_properties(path: &Path, is_folder_hint: bool) -> FilePropertiesInfo {
    let entry_path = crate::projects::clean_windows_path(&path.to_string_lossy());
    let link_meta = std::fs::symlink_metadata(path).ok();
    let is_reparse = link_meta.as_ref().is_some_and(is_link);
    let target_meta = std::fs::metadata(path).ok();
    let is_folder = target_meta
        .as_ref()
        .map(|m| m.is_dir())
        .or_else(|| link_meta.as_ref().map(|m| m.is_dir()))
        .unwrap_or(is_folder_hint);
    let kind_label = match (is_reparse, target_meta.as_ref()) {
        (true, Some(m)) if m.is_dir() => "符号链接 / 联接点（文件夹）",
        (true, Some(m)) if m.is_file() => "符号链接（文件）",
        (true, Some(_)) => "符号链接 / 联接点",
        (true, None) => "符号链接 / 联接点（目标不可用）",
        (false, Some(m)) if m.is_dir() => "文件夹",
        (false, Some(m)) if m.is_file() => "文件",
        (false, Some(_)) => "其他条目",
        (false, None) => {
            if is_folder_hint {
                "文件夹（无法访问）"
            } else {
                "文件（无法访问）"
            }
        }
    };
    let size_bytes = target_meta.as_ref().filter(|m| m.is_file()).map(|m| m.len());
    let physical_path = crate::projects::canonicalize_display_path(path);
    FilePropertiesInfo {
        is_folder,
        kind_label,
        entry_path,
        physical_path,
        size_bytes,
    }
}

fn open_in_file_explorer(path: &str, is_folder: bool) -> Result<(), String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let mut cmd = std::process::Command::new("explorer.exe");
        if is_folder {
            cmd.arg(path);
        } else {
            let safe = path.replace('"', "");
            cmd.raw_arg(format!("/select,\"{safe}\""));
        }
        cmd.spawn()
            .map(|_| ())
            .map_err(|e| format!("无法打开文件资源管理器：{e}"))
    }
    #[cfg(not(windows))]
    {
        let _ = (path, is_folder);
        Err("当前平台暂不支持此操作".to_string())
    }
}

struct SnippetModalState {
    editing_index: Option<usize>,
    filter_input: Entity<InputState>,
    trigger_input: Entity<InputState>,
    desc_input: Entity<InputState>,
    body_editor: Entity<EditorState>,
    error: Option<String>,
    notice: Option<String>,
    previous_focus: Option<FocusHandle>,
    _subscriptions: Vec<Subscription>,
}

#[derive(Clone, Debug)]
enum UpdateStatus {
    Idle,
    Checking,
    UpToDate { latest_tag: String },
    Available(crate::updater::ReleaseInfo),
    Downloading {
        release: crate::updater::ReleaseInfo,
        received: u64,
        total: Option<u64>,
    },
    Extracting(crate::updater::ReleaseInfo),
    ReadyToRestart {
        release: crate::updater::ReleaseInfo,
        staged_exe: PathBuf,
    },
    Error {
        message: String,
        release_url: String,
    },
}

enum UpdateDownloadEvent {
    Progress { received: u64, total: Option<u64> },
    Extracting,
    Finished(Result<PathBuf, String>),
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

fn is_rtf_path(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("rtf"))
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

struct ExplorerCreate {
    parent: PathBuf,
    index: usize,
    depth: usize,
    folder: bool,
    input: Entity<InputState>,
    _sub: Subscription,
    error: Option<String>,
}

impl ExplorerCreate {
    // 输入框占一个虚拟行，出错时下一行显示提示，不把临时条目混入文件选择或搜索范围。
    fn extra_rows(&self, rows: &[FileRow]) -> usize {
        let empty = rows.get(self.index).is_some_and(|row| row.kind == FileKind::Hint("空文件夹"));
        1 + usize::from(self.error.is_some()) - usize::from(empty)
    }

    fn create(
        root: &Path,
        parent: &Path,
        is_folder: bool,
        value: &str,
    ) -> Result<(PathBuf, bool), String> {
        let folder = is_folder || value.ends_with(['/', '\\']);
        let name = value.strip_suffix(['/', '\\']).unwrap_or(value);
        if name.is_empty() {
            return Err("请输入名称".into());
        }
        let mut target = parent.to_owned();
        for part in name.split(['/', '\\']) {
            let stem = part.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
            if part.is_empty() || part.ends_with([' ', '.']) || part.encode_utf16().count() > 255
                || part.chars().any(|c| c.is_control() || "<>:\"|?*".contains(c))
                || matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
                || stem.strip_prefix("COM").or_else(|| stem.strip_prefix("LPT"))
                    .is_some_and(|n| matches!(n, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"))
            {
                return Err("名称无效或为系统保留名".into());
            }
            target.push(part);
        }
        // 逐层检查，避免通过链接、联接点或已被替换的父目录写到工作区外。
        let relative = target.strip_prefix(root).map_err(|_| "路径不在工作区内")?;
        let root_meta = std::fs::symlink_metadata(root).map_err(|e| e.to_string())?;
        if !root_meta.is_dir() || is_link(&root_meta) {
            return Err("工作区目录不可用或为链接".into());
        }
        let mut dir = root.to_owned();
        for part in relative.parent().ok_or("路径无效")?.iter() {
            dir.push(part);
            match std::fs::symlink_metadata(&dir) {
                Ok(meta) if meta.is_dir() && !is_link(&meta) => {}
                Ok(_) => return Err("不能在文件或链接下新建".into()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound && !parent.starts_with(&dir) => {
                    std::fs::create_dir(&dir).map_err(|e| e.to_string())?;
                }
                Err(e) => return Err(e.to_string()),
            }
        }
        let result = if folder {
            std::fs::create_dir(&target)
        } else {
            std::fs::File::create_new(&target).map(drop)
        };
        result.map_err(|e| match e.kind() {
            std::io::ErrorKind::AlreadyExists => "同名文件或文件夹已存在".to_owned(),
            _ => e.to_string(),
        })?;
        Ok((workspace_file_path(root, target), folder))
    }
}

struct ExplorerRenameState {
    path: PathBuf,
    is_folder: bool,
    input: Entity<InputState>,
    _sub: Subscription,
    error: Option<String>,
    f2_cycle: u8,
}

struct FileTree {
    rows: Vec<FileRow>,
    focused: Option<PathBuf>,
    creating: Option<ExplorerCreate>,
    renaming: Option<ExplorerRenameState>,
    collapsed: bool,
    selected: HashSet<PathBuf>,
    anchor: Option<PathBuf>,
    scroll: UniformListScrollHandle,
}

impl FileTree {
    fn from_rows(rows: Vec<FileRow>) -> Self {
        Self {
            rows,
            focused: None,
            creating: None,
            renaming: None,
            collapsed: false,
            selected: HashSet::new(),
            anchor: None,
            scroll: UniformListScrollHandle::new(),
        }
    }

    fn extra_rows(&self) -> usize {
        if let Some(edit) = &self.creating {
            return edit.extra_rows(&self.rows);
        }
        if let Some(edit) = &self.renaming
            && edit.error.is_some()
            && self.rows.iter().any(|r| r.path == edit.path)
        {
            return 1;
        }
        0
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
            let kind = match entry.file_type() {
                Ok(ft) if ft.is_symlink() => FileKind::Special,
                Ok(ft) if ft.is_dir() => FileKind::Folder { expanded: false },
                Ok(ft) if ft.is_file() => FileKind::File,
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

    fn collapse_folders(&mut self) {
        self.creating = None;
        self.renaming = None;
        self.focused = None;
        self.rows.retain(|row| row.depth == 0);
        for row in &mut self.rows {
            if let FileKind::Folder { expanded } = &mut row.kind {
                *expanded = false;
            }
        }
        self.retain_visible_selection();
        self.scroll.scroll_to_item_strict(0, ScrollStrategy::Top);
    }

    fn collect(root: &Path, expanded: &HashSet<PathBuf>, reveal: Option<&Path>) -> Vec<FileRow> {
        let expanded_keys: HashSet<String> = expanded
            .iter()
            .map(|p| path_key(&p.to_string_lossy()))
            .collect();
        let mut rows = Vec::new();
        let mut pending = Self::children(root, 0);
        pending.reverse();
        while let Some(mut row) = pending.pop() {
            if let FileKind::Folder { expanded: open } = &mut row.kind {
                let is_expanded = !expanded_keys.is_empty()
                    && expanded_keys.contains(&path_key(&row.path.to_string_lossy()));
                if is_expanded || reveal.is_some_and(|p| p != row.path && p.starts_with(&row.path)) {
                    *open = true;
                    pending.extend(Self::children(&row.path, row.depth + 1).into_iter().rev());
                }
            }
            rows.push(row);
        }
        rows
    }

    fn retain_visible_selection(&mut self) {
        self.focused = self.focused.take().filter(|p| self.rows.iter().any(|r| {
            r.path == *p && matches!(r.kind, FileKind::File | FileKind::Folder { .. })
        }));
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

const UTF8_BOM: &[u8] = b"\xEF\xBB\xBF";

fn editor_save_bytes(path: &Path, text: &str, is_new_tab: bool) -> Vec<u8> {
    let add_bom = is_sas_path(path)
        && !text.starts_with('\u{feff}')
        && (is_new_tab || std::fs::metadata(path).is_ok_and(|meta| meta.len() == 0));
    let bytes = text.as_bytes();
    if !add_bom {
        return bytes.to_vec();
    }
    let mut out = Vec::with_capacity(bytes.len() + UTF8_BOM.len());
    out.extend_from_slice(UTF8_BOM);
    out.extend_from_slice(bytes);
    out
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

impl IdeApp {
    pub fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        initial_dir: Option<PathBuf>,
    ) -> Self {
        let explorer_state_path = if cfg!(test) {
            None
        } else {
            Some(crate::explorer_state::state_file())
        };
        Self::new_with_explorer_state(window, cx, initial_dir, explorer_state_path)
    }

    fn new_with_explorer_state(
        window: &mut Window,
        cx: &mut Context<Self>,
        initial_dir: Option<PathBuf>,
        explorer_state_path: Option<PathBuf>,
    ) -> Self {
        let explorer_state = explorer_state_path
            .as_deref()
            .and_then(|p| crate::explorer_state::load_from(p).ok())
            .unwrap_or_default();
        let workspace_dir = initial_dir
            .or_else(|| explorer_state.valid_last_workspace())
            .or_else(|| std::env::current_dir().ok())
            .map(|dir| std::path::absolute(&dir).unwrap_or(dir))
            .unwrap_or_else(|| PathBuf::from("."));
        let saved_ws = explorer_state.workspace_for(&workspace_dir);
        let initial_collapsed = saved_ws.is_some_and(|w| w.collapsed);
        let initial_expanded = saved_ws
            .map(|w| crate::explorer_state::expanded_paths_for(&workspace_dir, &w.expanded_dirs))
            .unwrap_or_default();
        // 工作区可能位于较慢的网络路径，文件树在后台加载，先显示空白窗口。
        let mut explorer = FileTree::from_rows(Vec::new());
        explorer.collapsed = initial_collapsed;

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
        let project_settings = load_settings(&settings_path).unwrap_or_default();
        let appearance = window.appearance();
        apply_color_theme(ColorTheme::lookup(&project_settings.color_theme), appearance, cx);
        let appearance_sub = cx.observe_window_appearance(window, |this, window, cx| {
            this.update_appearance(window.appearance(), cx);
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

        #[cfg(not(test))]
        let engine = EngineHandle::spawn();
        #[cfg(test)]
        let engine = EngineHandle::disconnected();
        let catalog_engine_tx = Arc::new(std::sync::RwLock::new(engine.command_sender()));
        let snippets_path = crate::snippets::snippets_file();
        let initial_snippets = crate::snippets::load_from(&snippets_path)
            .unwrap_or_else(|_| crate::snippets::default_snippets());

        let mut this = Self {
            engine,
            status: EngineStatus::Connecting,
            status_detail: "正在连接 SAS 9.4 工作区...".to_string(),
            workspace_dir,
            explorer,
            explorer_state_path,
            explorer_state,
            explorer_refresh_seq: 0,
            explorer_create_seq: 0,
            project_open_seq: 0,
            search: WorkspaceSearch::new(window, cx),
            pending_runs: VecDeque::new(),
            pending_run_clear_log: false,
            pending_run_load: None,
            run_load_seq: 0,
            submitted_files: VecDeque::new(),
            submitted_scopes: VecDeque::new(),
            active_running_scope: None,
            active_output_scope: ProgramScope::Global,
            saved_outputs: HashMap::new(),
            in_background_output_scope: false,
            run_issues: HashMap::new(),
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
            diff_seq: 0,
            datasets: Vec::new(),
            dataset_selection: DatasetSelection::default(),
            dataset_focus: cx.focus_handle(),
            libraries: Vec::new(),
            library_error: None,
            refreshing_libraries: false,
            resetting_libraries: false,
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
            update_check_seq: 0,
            update_download_seq: 0,
            update_cancel: None,
            update_notes_scroll: ScrollHandle::new(),
            dataset_catalog: Arc::new(std::sync::RwLock::new(
                crate::annotations::DatasetCatalog::default(),
            )),
            catalog_engine_tx,
            auto_preload_catalog: true,
            iom_slow_disk_accel: persisted_iom.as_ref().map_or(true, |c| c.slow_disk_accel),
            fast_ods_staging: persisted_iom.as_ref().is_some_and(|c| c.fast_ods_staging),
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
            #[cfg(test)]
            last_revealed_paths: Vec::new(),
            #[cfg(test)]
            last_default_opened_paths: Vec::new(),
        };
        if let Some(e) = iom_config_error {
            this.push_log_lines(LogKind::IdeError, &format!("[SASIDE] {e}"));
        }
        this.engine.start();
        this.spawn_engine_listener(window, cx);
        this.refresh_project_statuses(cx);
        this.scan_detected_projects(cx, ProjectScanNotice::Silent);
        this.load_initial_explorer(initial_expanded, window, cx);
        if !cfg!(test) && this.project_settings.auto_check_updates {
            this.start_update_check(true, cx);
        }
        this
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

    fn persist_explorer_state(&mut self) {
        let expanded_dirs = self.current_expanded_dirs();
        let collapsed = self.explorer.collapsed;
        self.explorer_state
            .record_workspace(&self.workspace_dir, collapsed, expanded_dirs.clone());
        let Some(path) = self.explorer_state_path.clone() else {
            return;
        };
        match crate::explorer_state::save_workspace(&path, &self.workspace_dir, collapsed, expanded_dirs) {
            Ok(state) => self.explorer_state = state,
            Err(e) => self.push_log_lines(
                LogKind::IdeWarning,
                &format!("[SASIDE] 保存资源管理器状态失败：{e}"),
            ),
        }
    }

    fn load_initial_explorer(
        &mut self,
        initial_expanded: HashSet<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let root = self.workspace_dir.clone();
        self.explorer_refresh_seq = self.explorer_refresh_seq.wrapping_add(1);
        let seq = self.explorer_refresh_seq;
        let executor = cx.background_executor().clone();
        cx.spawn_in(window, async move |this, cx| {
            let load_root = root.clone();
            let rows = executor
                .spawn(async move { FileTree::collect(&load_root, &initial_expanded, None) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.workspace_dir != root {
                    return;
                }
                let first = rows
                    .iter()
                    .filter(|row| row.depth == 0)
                    .filter_map(FileRow::file)
                    .find(|path| is_sas_path(path))
                    .cloned();
                if this.explorer_refresh_seq == seq {
                    this.explorer.rows = rows;
                    this.persist_explorer_state();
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
                self.clear_workspace_data(cx);
                self.apply_libraries(libraries, cx);
                if self.auto_preload_catalog {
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
                    self.clear_workspace_data(cx);
                    self.status = EngineStatus::Failed(error.clone());
                    self.status_detail = "SAS 工作区连接失败".to_string();
                }
                self.push_error(format!("SAS 工作区连接失败: {error}"));
                if !self.iom_open {
                    self.focus_active_editor(window, cx);
                }
            }
            EngineEvent::RunStarted { debug } => {
                let scope = self.next_running_scope();
                self.active_running_scope = Some(scope.clone());
                self.status = EngineStatus::Running;
                self.status_detail = "正在执行 SAS 程序...".to_string();
                self.pending_rtf_checks.clear();
                if scope == self.active_output_scope {
                    self.fetching_output_file = None;
                    self.pending_rtf_preview = None;
                    self.converting_rtf_pdf = None;
                }
                self.log_stream = LogStreamParser::for_run(debug);
                self.run_log_lines = 0;
                self.with_output_scope(scope, cx, |this, _| {
                    this.log_index.context.end_step();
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
                        this.log_lines.extend(lines);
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
                for req in reqs.into_iter().take(3) {
                    self.open_diff_tab(Some(req), window, cx);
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
                let issue = self.with_output_scope(scope, cx, |this, cx| {
                    this.last_elapsed_ms = Some(elapsed.as_millis());
                    if !log.is_empty() {
                        let lines = this.log_stream.push_chunk(&log);
                        this.run_log_lines += lines.len();
                        this.log_lines.extend(lines);
                    }
                    let tail = this.log_stream.finish();
                    this.run_log_lines += tail.len();
                    this.log_lines.extend(tail);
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
                    this.log_index.context.end_step();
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
                        this.listing_lines = listing
                            .lines()
                            .map(|l| l.trim_end_matches('\r').to_string())
                            .collect();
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
                    if rtf_mismatch { Some(RunIssue::Error) } else { issue }
                });
                self.finish_run(issue, cx);
            }
            EngineEvent::RunFailed(e) => {
                let scope = self
                    .active_running_scope
                    .take()
                    .unwrap_or_else(|| self.next_running_scope());
                self.with_output_scope(scope, cx, |this, _| {
                    let tail = this.log_stream.finish();
                    if !tail.is_empty() {
                        this.log_lines.extend(tail);
                        this.follow_log();
                    }
                    this.log_stream = LogStreamParser::new();
                    this.run_log_lines = 0;
                    this.status_detail = "运行时出错".to_string();
                    this.push_error(e);
                });
                self.finish_run(Some(RunIssue::Error), cx);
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
                ..
            } => {
                self.resetting_libraries = false;
                self.refreshing_libraries = false;
                self.cached_libs.clear();
                self.sasfile_pins.clear();
                self.fast_cache_busy = false;
                let ok = libraries.is_ok();
                self.apply_libraries(libraries, cx);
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
                if ok && self.auto_preload_catalog {
                    self.engine.load_completion_catalog(None);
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
                if let Ok(cols) = result {
                    if let Ok(mut cat) = self.dataset_catalog.write() {
                        cat.set_columns(&lib, &name, cols);
                    }
                }
                return;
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
                cached_libs,
                sasfile_pins,
                notice,
            } => {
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
                let target = self.groups.iter().flat_map(|g| g.tabs.iter()).find_map(|t| {
                    match &t.content {
                        TabContent::Diff(view) if view.read(cx).seq == seq => Some(view.clone()),
                        _ => None,
                    }
                });
                if let Some(view) = target {
                    view.update(cx, |v, cx| v.set_loaded(req, result, cx));
                }
            }
            EngineEvent::Stopped => {
                self.clear_workspace_data(cx);
                self.status = EngineStatus::Failed("已停止".to_string());
                self.status_detail = "SAS 引擎已停止".to_string();
                self.submitted_files.clear();
                self.submitted_scopes.clear();
                self.active_running_scope = None;
                self.pending_runs.clear();
                self.run_load_seq = self.run_load_seq.wrapping_add(1);
                self.pending_run_load = None;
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
            let active = group.tabs.iter().take(group.active_tab).filter(|t| t.is_editor() || t.is_diff() || t.is_rtf_preview()).count();
            group.tabs.retain(|t| t.is_editor() || t.is_diff() || t.is_rtf_preview());
            group.active_tab = active.min(group.tabs.len().saturating_sub(1));
            if group.tabs.is_empty() {
                empty_groups.push(group.id);
            }
        }
        for id in empty_groups {
            self.remove_group(id);
        }
        self.reset_diff_tabs_for_workspace(cx);
        self.sync_output_scope_to_active_tab();
    }

    fn reset_libraries(&mut self, from_project_switch: bool, cx: &mut Context<Self>) {
        self.clear_libraries_and_datasets(cx);
        if matches!(self.status, EngineStatus::Ready | EngineStatus::Running) {
            match self.engine.reset_libraries() {
                Ok(()) => {
                    self.resetting_libraries = true;
                    if !from_project_switch {
                        self.status_detail = "正在重置逻辑库…".into();
                    }
                }
                Err(e) => {
                    if !from_project_switch {
                        self.apply_libraries(Err(e), cx);
                    }
                }
            }
        } else if !from_project_switch {
            self.library_error = Some("SAS 工作区尚未连接".into());
        }
        cx.notify();
    }

    fn clear_workspace_data(&mut self, cx: &mut Context<Self>) {
        self.clear_libraries_and_datasets(cx);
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

    fn take_live_output(&mut self) -> ProgramOutput {
        ProgramOutput {
            log_lines: std::mem::take(&mut self.log_lines),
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
        }
    }

    fn install_live_output(&mut self, out: ProgramOutput) {
        self.log_lines = out.log_lines;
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
        let outgoing = self.take_live_output();
        if !outgoing.is_empty() {
            self.saved_outputs.insert(outgoing_scope, outgoing);
        } else {
            self.saved_outputs.remove(&outgoing_scope);
        }
        let incoming = self.saved_outputs.remove(&target).unwrap_or_default();
        self.install_live_output(incoming);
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

    fn sync_output_scope_to_active_tab(&mut self) {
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
        let Some(gi) = self.group_index(group_id) else {
            return;
        };
        if tab_index >= self.groups[gi].tabs.len() {
            return;
        }
        self.groups[gi].active_tab = tab_index;
        self.active_group_id = group_id;
        self.sync_output_scope_to_active_tab();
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
        self.sync_output_scope_to_active_tab();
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

    fn new_editor(&self, text: &str, sas: bool, window: &mut Window, cx: &mut Context<Self>) -> Entity<EditorState> {
        let catalog = self.dataset_catalog.clone();
        let snippets = self.snippets.clone();
        let tx_cell = self.catalog_engine_tx.clone();
        cx.new(|cx| {
            let mut state = EditorState::new(window, cx)
                .searchable(false)
                .tab_size(input::TabSize {
                    tab_size: 4,
                    hard_tabs: false,
                })
                .default_value(text.to_string());
            if sas {
                let fetcher: crate::completion::CatalogFetcher = Arc::new(move |req| {
                    if let Ok(tx) = tx_cell.read() {
                        match req {
                            crate::completion::CatalogFetch::Library(lib) => tx.load_library(&lib),
                            crate::completion::CatalogFetch::Columns(lib, ds) => {
                                tx.load_dataset_columns(&lib, &ds);
                            }
                        }
                    }
                });
                state = state.language("sas");
                state.set_highlighter_factory(sas_highlighter_factory(), cx);
                let lsp = state.lsp_mut();
                lsp.completion_provider = Some(std::rc::Rc::new(
                    crate::completion::SasCompletionProvider::new(catalog, snippets, Some(fetcher)),
                ));
                lsp.set_completion_highlighter(std::rc::Rc::new(
                    crate::completion::sas_completion_highlighter,
                ));
                lsp.completion_menu.max_width = px(400.);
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
        let editor = self.new_editor(text, path.as_deref().is_none_or(is_sas_path), window, cx);
        let sub = cx.subscribe(
            &editor,
            |this: &mut IdeApp,
             entity: Entity<EditorState>,
             event: &InputEvent,
             cx: &mut Context<IdeApp>| {
                if matches!(event, InputEvent::Change) {
                    if this.find.target == Some(FindTarget::Editor(entity.entity_id())) {
                        this.refresh_find(false, cx);
                    }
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
                if this.find.target == Some(FindTarget::Editor(editor.entity_id()))
                    && this.find.track_selection(editor.read(cx).selected_range())
                {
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
        self.sync_output_scope_to_active_tab();
        editor.update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    fn open_path(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.open_paths(&[path], None, None, window, cx);
    }

    fn accepts_file_drop(&self) -> bool {
        self.theme_picker.is_none() && !self.search.replacing && !self.iom_open
            && !self.picker_open && !self.save_project_open && self.snippet_modal.is_none()
            && self.file_properties.is_none() && self.explorer_delete_modal.is_none()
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
        if paths.is_empty() {
            if let Some(action) = after_open {
                action(self, window, cx);
            }
            return;
        }
        let paths = paths.to_vec();
        let workspace = self.workspace_dir.clone();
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
                        match read_editor_text(&path) {
                            Ok(text) => (path, Ok(text)),
                            Err(e) => (path, Err(OpenPathLoadError::Io(e.to_string()))),
                        }
                    })
                    .await;
                let (path, result) = loaded;
                let continue_open = this.update_in(cx, |this, window, cx| {
                    if this.workspace_dir != workspace {
                        return false;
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
                        this.activate_tab(gid, ti, window, cx);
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
                        Err(OpenPathLoadError::Io(error)) => {
                            this.push_error(format!("无法读取 {}: {error}", path.display()));
                            cx.notify();
                        }
                        Ok(text) => {
                            let title = file_title(&path);
                            this.push_tab(Some(path), title, &text, target, window, cx);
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
                    if this.workspace_dir == workspace && this.active_tab().is_none() {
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
        let is_new_tab = self
            .groups
            .iter()
            .find(|g| g.id == gid)
            .and_then(|g| g.tabs.get(idx))
            .is_some_and(|tab| tab.path.is_none());
        let workspace_dir = self.workspace_dir.clone();
        let saved_text = text.clone();
        let save_path = path.clone();
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let result = executor
                .spawn(async move {
                    let bytes = editor_save_bytes(&save_path, &saved_text, is_new_tab);
                    let write = std::fs::write(&save_path, bytes);
                    let normalized = if write.is_ok() && is_new_tab {
                        workspace_file_path(&workspace_dir, save_path.clone())
                    } else {
                        save_path.clone()
                    };
                    (save_path, normalized, write)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                let (path, normalized, write) = result;
                match write {
                    Ok(()) => {
                        let mut migrated = None;
                        if let Some(tab) = this
                            .groups
                            .iter_mut()
                            .find(|g| g.id == gid)
                            .and_then(|g| g.tabs.get_mut(idx))
                        {
                            let old_scope = tab_output_scope(tab);
                            // 保存期间继续输入时保留脏标记，不把新内容误标为已保存。
                            let unchanged = tab
                                .editor()
                                .map_or(true, |editor| editor.read(cx).value().as_str() == text);
                            tab.dirty = !unchanged;
                            tab.path = Some(normalized);
                            tab.title = file_title(&path);
                            let new_scope = tab_output_scope(tab);
                            if let (Some(old), Some(new)) = (old_scope, new_scope) {
                                migrated = Some((old, new));
                            }
                        }
                        if let Some((old, new)) = migrated {
                            this.migrate_output_scope(&old, &new);
                        }
                        if is_new_tab {
                            this.refresh_files(cx);
                        }
                        this.status_detail = format!("已保存 {}", path.display());
                        this.maybe_reload_config_after_save(&path, cx);
                    }
                    Err(e) => {
                        this.push_error(format!("保存失败: {e}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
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
        let closed_scope = tab_output_scope(&self.groups[gi].tabs[idx]);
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
        if let Some(ProgramScope::Untitled(eid)) = closed_scope {
            let scope = ProgramScope::Untitled(eid);
            let in_flight = self.active_running_scope.as_ref() == Some(&scope)
                || self.submitted_scopes.contains(&scope);
            if !in_flight {
                if self.active_output_scope == scope {
                    let _ = self.take_live_output();
                    self.active_output_scope = ProgramScope::Global;
                } else {
                    self.saved_outputs.remove(&scope);
                }
            }
        }
        self.sync_output_scope_to_active_tab();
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
                this.persist_explorer_state();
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
        self.persist_explorer_state();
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
            self.persist_explorer_state();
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
                this.persist_explorer_state();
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
                self.persist_explorer_state();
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
            if is_rtf_path(&path) {
                self.explorer_focus.focus(window, cx);
                self.open_explorer_with_default_app(&path, cx);
            } else {
                self.open_path(path, window, cx);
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

    fn set_explorer_clipboard(&mut self, paths: Vec<PathBuf>, cut: bool, cx: &mut Context<Self>) {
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
        cx.notify();
    }

    fn rewrite_moved_paths(&mut self, moves: &[(PathBuf, PathBuf)]) {
        if moves.is_empty() {
            return;
        }
        for group in &mut self.groups {
            for tab in &mut group.tabs {
                if let Some(old_path) = tab.path.as_ref()
                    && let Some(new_path) =
                        crate::explorer_ops::remap_path_after_move(old_path, moves)
                {
                    tab.title = file_title(&new_path);
                    tab.path = Some(new_path);
                }
            }
        }
        let old_issues = std::mem::take(&mut self.run_issues);
        for (p, issue) in old_issues {
            let key = crate::explorer_ops::remap_path_after_move(&p, moves).unwrap_or(p);
            self.run_issues.insert(key, issue);
        }
        for p in &mut self.pending_runs {
            if let Some(new_p) = crate::explorer_ops::remap_path_after_move(p, moves) {
                *p = new_p;
            }
        }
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
        if let Some(p) = self.pending_run_load.as_mut()
            && let Some(new_p) = crate::explorer_ops::remap_path_after_move(p, moves)
        {
            *p = new_p;
        }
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
        if self.search.replacing {
            self.status_detail = "正在替换，请稍后粘贴".into();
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
                if this.explorer_op_seq != op_seq || this.workspace_dir != root {
                    return;
                }
                match result {
                    Err(err) => {
                        this.status_detail = format!("粘贴失败：{err}");
                        this.push_error(format!("粘贴失败：{err}"));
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
                            this.rewrite_moved_paths(&moves);
                        }
                        let mut expanded: HashSet<PathBuf> = this
                            .explorer
                            .rows
                            .iter()
                            .filter(|row| matches!(row.kind, FileKind::Folder { expanded: true }))
                            .map(|row| row.path.clone())
                            .collect();
                        if dest_dir != root {
                            expanded.insert(dest_dir.clone());
                        }
                        let first_target = moves[0].1.clone();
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
                                this.explorer.focused = Some(first_target.clone());
                                if let Some(row) =
                                    this.explorer.rows.iter().find(|r| r.path == first_target)
                                {
                                    if row.kind == FileKind::File {
                                        this.explorer.selected = [first_target.clone()].into();
                                        this.explorer.anchor = Some(first_target.clone());
                                    }
                                    if let Some(i) = this
                                        .explorer
                                        .rows
                                        .iter()
                                        .position(|r| r.path == first_target)
                                    {
                                        this.explorer
                                            .scroll
                                            .scroll_to_item(i, ScrollStrategy::Center);
                                    }
                                }
                                this.persist_explorer_state();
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
        if self.search.replacing {
            self.status_detail = "正在替换，请稍后重命名".into();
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
                if this.workspace_dir != root {
                    return;
                }
                match result {
                    Ok(new_path) => {
                        let fresh = !blur && this.explorer_rename_seq == seq;
                        let is_folder = edit.is_folder;
                        this.rewrite_moved_paths(&[(old_path.clone(), new_path.clone())]);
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
                                this.persist_explorer_state();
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
        if self.search.replacing {
            self.status_detail = "正在替换，请稍后删除".into();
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
        let dirty_count = self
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
            .count();
        let previous_focus = if let Some(modal) = &self.explorer_delete_modal {
            modal.previous_focus.clone()
        } else {
            window.focused(cx)
        };
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);
        self.explorer_delete_modal = Some(ExplorerDeleteModal {
            items,
            dirty_count,
            permanent: false,
            error_hint: None,
            busy: false,
            focus_handle,
            previous_focus,
        });
        cx.notify();
    }

    fn close_explorer_delete_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
        let Some(modal) = self.explorer_delete_modal.as_mut() else {
            return;
        };
        if modal.busy {
            return;
        }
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
                    let to_close: Vec<(u64, Vec<usize>)> = this
                        .groups
                        .iter()
                        .map(|g| {
                            let idxs: Vec<usize> = g
                                .tabs
                                .iter()
                                .enumerate()
                                .filter_map(|(i, tab)| {
                                    let tp = tab.path.as_ref()?;
                                    deleted
                                        .iter()
                                        .any(|d| crate::explorer_ops::path_is_same_or_descendant(tp, d))
                                        .then_some(i)
                                })
                                .collect();
                            (g.id, idxs)
                        })
                        .filter(|(_, idxs)| !idxs.is_empty())
                        .collect();
                    for (gid, mut idxs) in to_close {
                        idxs.sort_unstable_by(|a, b| b.cmp(a));
                        for idx in idxs {
                            this.close_tab(gid, idx, window, cx);
                        }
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
                    this.pending_runs.retain(|p| {
                        !deleted
                            .iter()
                            .any(|d| crate::explorer_ops::path_is_same_or_descendant(p, d))
                    });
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
                    this.refresh_files(cx);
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
            });
        })
        .detach();
    }

    fn render_explorer_delete_modal(
        &self,
        modal: &ExplorerDeleteModal,
        entity: &Entity<IdeApp>,
        cx: &Context<IdeApp>,
    ) -> AnyElement {
        let cancel_bg = entity.clone();
        let cancel_x = entity.clone();
        let cancel_btn = entity.clone();
        let confirm_btn = entity.clone();
        let count = modal.items.len();
        let title = if modal.permanent {
            "确认永久删除"
        } else {
            "确认删除"
        };
        let message = if count == 1 {
            let (path, is_folder) = &modal.items[0];
            let name = file_title(path);
            match (modal.permanent, *is_folder) {
                (true, true) => format!("确定要永久删除文件夹“{name}”及其所有内容吗？此操作无法撤销。"),
                (true, false) => format!("确定要永久删除文件“{name}”吗？此操作无法撤销。"),
                (false, true) => format!("确定要将文件夹“{name}”及其所有内容移至回收站吗？"),
                (false, false) => format!("确定要将文件“{name}”移至回收站吗？"),
            }
        } else if modal.permanent {
            format!("确定要永久删除选中的 {count} 项吗？此操作无法撤销。")
        } else {
            format!("确定要将选中的 {count} 项移至回收站吗？")
        };
        let preview_names: Vec<String> = modal
            .items
            .iter()
            .take(8)
            .map(|(p, is_dir)| {
                let name = file_title(p);
                if *is_dir {
                    format!("{name}\\")
                } else {
                    name
                }
            })
            .collect();
        let more = count.saturating_sub(preview_names.len());
        let confirm_label = if modal.permanent {
            "永久删除"
        } else {
            "移至回收站"
        };

        div()
            .id("explorer-delete-backdrop")
            .test_support()
            .key_context("ExplorerDeleteModal")
            .track_focus(&modal.focus_handle)
            .absolute()
            .inset_0()
            .occlude()
            .bg(gpui_kit::black().opacity(0.45))
            .flex()
            .items_center()
            .justify_center()
            .on_click(move |_, window, cx| {
                cancel_bg.update(cx, |this, cx| this.close_explorer_delete_modal(window, cx));
            })
            .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                cx.stop_propagation();
                this.close_explorer_delete_modal(window, cx);
            }))
            .on_action(|_: &RunSelection, _, _| {})
            .on_action(|_: &SaveFile, _, _| {})
            .on_action(|_: &CommentLines, _, _| {})
            .on_action(|_: &UncommentLines, _, _| {})
            .on_action(|_: &NewFile, _, _| {})
            .on_action(|_: &OpenFile, _, _| {})
            .on_action(|_: &GoToLine, _, _| {})
            .on_action(|_: &EditorFind, _, _| {})
            .on_action(|_: &EditorReplace, _, _| {})
            .on_action(|_: &WorkspaceFind, _, _| {})
            .on_action(|_: &WorkspaceReplace, _, _| {})
            .on_action(|_: &SelectColorTheme, _, _| {})
            .on_action(|_: &AddSelectionToSnippet, _, _| {})
            .on_action(|_: &OpenSnippetManager, _, _| {})
            .child(
                v_flex()
                    .id("explorer-delete-modal")
                    .test_support()
                    .w(px(460.))
                    .max_w(relative(0.92))
                    .p(px(16.))
                    .gap_3()
                    .rounded(px(8.))
                    .bg(hsla(SURFACE))
                    .border_1()
                    .border_color(hsla(STRONG_BORDER))
                    .shadow_lg()
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(hsla(FG_BRIGHT))
                                    .child(title),
                            )
                            .child(
                                icon_action(
                                    "explorer-delete-close",
                                    svg_icon(ICON_CLOSE, 14., hsla(MUTED)),
                                    24.,
                                    14.,
                                    hsla(MUTED),
                                    hsla(HOVER_BG),
                                    move |_, window, cx| {
                                        cancel_x.update(cx, |this, cx| {
                                            this.close_explorer_delete_modal(window, cx)
                                        });
                                    },
                                )
                                .test_support(),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(hsla(FG))
                            .child(message),
                    )
                    .when(count > 1, |s| {
                        s.child(
                            v_flex()
                                .w_full()
                                .px(px(10.))
                                .py(px(6.))
                                .gap_0p5()
                                .rounded(px(5.))
                                .bg(hsla(EDITOR_BG))
                                .border_1()
                                .border_color(hsla(BORDER))
                                .text_size(px(12.))
                                .text_color(hsla(FG))
                                .children(preview_names.into_iter().map(|n| div().truncate().child(n)))
                                .when(more > 0, |s| {
                                    s.child(
                                        div()
                                            .text_color(hsla(MUTED))
                                            .child(format!("…还有 {more} 项")),
                                    )
                                }),
                        )
                    })
                    .when(modal.dirty_count > 0, |s| {
                        s.child(
                            div()
                                .id("explorer-delete-dirty-warning")
                                .test_support()
                                .w_full()
                                .px(px(10.))
                                .py(px(6.))
                                .rounded(px(5.))
                                .bg(hsla(WARNING_BG))
                                .text_size(px(12.))
                                .text_color(hsla(WARNING_FG))
                                .child(format!(
                                    "注意：其中包含 {} 个有未保存修改的打开文件，删除后未保存内容将丢失。",
                                    modal.dirty_count
                                )),
                        )
                    })
                    .when_some(modal.error_hint.clone(), |s, err| {
                        s.child(
                            div()
                                .id("explorer-delete-error")
                                .test_support()
                                .w_full()
                                .px(px(10.))
                                .py(px(6.))
                                .rounded(px(5.))
                                .bg(hsla(ERROR_BG))
                                .text_size(px(12.))
                                .text_color(hsla(ERROR_FG))
                                .child(err),
                        )
                    })
                    .child(
                        h_flex()
                            .items_center()
                            .justify_end()
                            .gap_2()
                            .pt_1()
                            .child(
                                Button::new("explorer-delete-cancel")
                                    .ghost()
                                    .label("取消")
                                    .h(px(28.))
                                    .px_3()
                                    .rounded(px(5.))
                                    .text_size(px(12.5))
                                    .disabled(modal.busy)
                                    .on_click(move |_, window, cx| {
                                        cancel_btn.update(cx, |this, cx| {
                                            this.close_explorer_delete_modal(window, cx)
                                        });
                                    }),
                            )
                            .child(
                                Button::new("explorer-delete-confirm")
                                    .danger()
                                    .label(confirm_label)
                                    .h(px(28.))
                                    .px_3()
                                    .rounded(px(5.))
                                    .text_size(px(12.5))
                                    .loading(modal.busy)
                                    .disabled(modal.busy)
                                    .on_click(move |_, window, cx| {
                                        confirm_btn.update(cx, |this, cx| {
                                            this.confirm_explorer_delete(window, cx)
                                        });
                                    }),
                            ),
                    ),
            )
            .into_any_element()
    }

    fn open_file_properties(
        &mut self,
        path: PathBuf,
        is_folder_hint: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let previous_focus = if let Some(modal) = &self.file_properties {
            modal.previous_focus.clone()
        } else {
            window.focused(cx)
        };
        let focus_handle = if let Some(modal) = &self.file_properties {
            modal.focus_handle.clone()
        } else {
            cx.focus_handle()
        };
        focus_handle.focus(window, cx);
        let name = file_title(&path);
        let entry_path = crate::projects::clean_windows_path(&path.to_string_lossy());
        self.file_properties_seq = self.file_properties_seq.wrapping_add(1);
        let seq = self.file_properties_seq;
        self.file_properties = Some(FilePropertiesModal {
            name,
            is_folder: is_folder_hint,
            kind_label: if is_folder_hint { "文件夹" } else { "文件" },
            entry_path,
            physical_path: Ok(String::new()),
            size_bytes: None,
            loading: true,
            copied: false,
            focus_handle,
            previous_focus,
        });
        cx.notify();
        let bg = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let info = bg
                .spawn(async move { inspect_file_properties(&path, is_folder_hint) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.file_properties_seq != seq {
                    return;
                }
                if let Some(modal) = this.file_properties.as_mut() {
                    modal.is_folder = info.is_folder;
                    modal.kind_label = info.kind_label;
                    modal.entry_path = info.entry_path;
                    modal.physical_path = info.physical_path;
                    modal.size_bytes = info.size_bytes;
                    modal.loading = false;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn close_file_properties(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.file_properties_seq = self.file_properties_seq.wrapping_add(1);
        let Some(modal) = self.file_properties.take() else {
            return;
        };
        if let Some(focus) = modal.previous_focus {
            focus.focus(window, cx);
        } else {
            self.focus_active_editor(window, cx);
        }
        cx.notify();
    }

    fn copy_file_properties_path(&mut self, cx: &mut Context<Self>) {
        let Some(modal) = self.file_properties.as_mut() else {
            return;
        };
        if modal.loading {
            return;
        }
        let text = match &modal.physical_path {
            Ok(real) if !real.is_empty() => real.clone(),
            _ => modal.entry_path.clone(),
        };
        cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
        modal.copied = true;
        self.status_detail = format!("已复制路径：{text}");
        cx.notify();
    }

    fn render_file_properties_modal(
        &self,
        modal: &FilePropertiesModal,
        entity: &Entity<IdeApp>,
        cx: &Context<IdeApp>,
    ) -> AnyElement {
        let close_bg = entity.clone();
        let close_x = entity.clone();
        let close_btn = entity.clone();
        let copy_app = entity.clone();
        let reveal_app = entity.clone();

        let title = if modal.is_folder {
            "文件夹属性"
        } else {
            "文件属性"
        };
        let header_icon = if modal.is_folder {
            svg_icon(ICON_FOLDER, 16., hsla(FOLDER_ICON))
        } else {
            file_icon(16.)
        };

        let mono = cx.theme().mono_font_family.clone();
        let real_path_opt = modal.physical_path.as_ref().ok().filter(|p| !p.is_empty());
        let show_entry_path = !modal.loading
            && match &modal.physical_path {
                Ok(real) => !real.is_empty() && !real.eq_ignore_ascii_case(&modal.entry_path),
                Err(_) => true,
            };

        let field_label = |text: &'static str| -> AnyElement {
            div()
                .flex_none()
                .w(px(80.))
                .text_size(px(12.))
                .text_color(hsla(MUTED))
                .child(text)
                .into_any_element()
        };

        let mut rows: Vec<AnyElement> = vec![
            h_flex()
                .items_start()
                .gap_2()
                .child(field_label("名称"))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(hsla(FG_BRIGHT))
                        .child(modal.name.clone()),
                )
                .into_any_element(),
            h_flex()
                .items_start()
                .gap_2()
                .child(field_label("类型"))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(12.))
                        .text_color(hsla(FG))
                        .child(modal.kind_label),
                )
                .into_any_element(),
        ];

        if let Some(bytes) = modal.size_bytes {
            rows.push(
                h_flex()
                    .items_start()
                    .gap_2()
                    .child(field_label("大小"))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(12.))
                            .text_color(hsla(FG))
                            .child(format!(
                                "{}（{} 字节）",
                                crate::updater::format_bytes(bytes),
                                bytes
                            )),
                    )
                    .into_any_element(),
            );
        }

        let physical_box: AnyElement = if modal.loading {
            div()
                .w_full()
                .px(px(10.))
                .py(px(8.))
                .rounded(px(5.))
                .bg(hsla(EDITOR_BG))
                .border_1()
                .border_color(hsla(BORDER))
                .text_size(px(12.))
                .text_color(hsla(MUTED))
                .child("正在解析真实物理路径…")
                .into_any_element()
        } else {
            match &modal.physical_path {
                Ok(real) => div()
                    .id("file-properties-physical-path-box")
                    .test_support()
                    .w_full()
                    .min_w_0()
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(5.))
                    .bg(hsla(EDITOR_BG))
                    .border_1()
                    .border_color(hsla(BORDER))
                    .font_family(mono.clone())
                    .text_size(px(12.))
                    .text_color(hsla(FG_BRIGHT))
                    .child(
                        SelectableText::new("file-properties-physical-path", real.clone())
                            .in_paint_order(),
                    )
                    .into_any_element(),
                Err(err) => div()
                    .w_full()
                    .min_w_0()
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(5.))
                    .bg(hsla(ERROR_BG))
                    .border_1()
                    .border_color(hsla(ERROR_FG).opacity(0.35))
                    .text_size(px(12.))
                    .text_color(hsla(ERROR_FG))
                    .child(err.clone())
                    .into_any_element(),
            }
        };

        let mut path_section = v_flex()
            .gap_1()
            .pt_1()
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(hsla(MUTED))
                    .child("真实物理路径"),
            )
            .child(physical_box);

        if show_entry_path {
            path_section = path_section
                .child(
                    div()
                        .pt_1()
                        .text_size(px(12.))
                        .text_color(hsla(MUTED))
                        .child("当前入口路径"),
                )
                .child(
                    div()
                        .id("file-properties-entry-path-box")
                        .test_support()
                        .w_full()
                        .min_w_0()
                        .px(px(10.))
                        .py(px(6.))
                        .rounded(px(5.))
                        .bg(hsla(EDITOR_BG).opacity(0.6))
                        .border_1()
                        .border_color(hsla(BORDER))
                        .font_family(mono)
                        .text_size(px(11.5))
                        .text_color(hsla(FG))
                        .child(
                            SelectableText::new(
                                "file-properties-entry-path",
                                modal.entry_path.clone(),
                            )
                            .in_paint_order(),
                        ),
                );
        }

        let reveal_target = real_path_opt.cloned();
        let reveal_is_folder = modal.is_folder;

        div()
            .id("file-properties-backdrop")
            .test_support()
            .key_context("FilePropertiesModal")
            .track_focus(&modal.focus_handle)
            .absolute()
            .inset_0()
            .occlude()
            .bg(gpui_kit::black().opacity(0.45))
            .flex()
            .items_center()
            .justify_center()
            .on_click(move |_, window, cx| {
                close_bg.update(cx, |this, cx| this.close_file_properties(window, cx));
            })
            .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                cx.stop_propagation();
                this.close_file_properties(window, cx);
            }))
            .on_action(|_: &RunSelection, _, _| {})
            .on_action(|_: &SaveFile, _, _| {})
            .on_action(|_: &CommentLines, _, _| {})
            .on_action(|_: &UncommentLines, _, _| {})
            .on_action(|_: &NewFile, _, _| {})
            .on_action(|_: &OpenFile, _, _| {})
            .on_action(|_: &GoToLine, _, _| {})
            .on_action(|_: &EditorFind, _, _| {})
            .on_action(|_: &EditorReplace, _, _| {})
            .on_action(|_: &WorkspaceFind, _, _| {})
            .on_action(|_: &WorkspaceReplace, _, _| {})
            .on_action(|_: &SelectColorTheme, _, _| {})
            .on_action(|_: &AddSelectionToSnippet, _, _| {})
            .on_action(|_: &OpenSnippetManager, _, _| {})
            .child(
                v_flex()
                    .id("file-properties-modal")
                    .test_support()
                    .w(px(520.))
                    .max_w(relative(0.92))
                    .p(px(16.))
                    .gap_3()
                    .rounded(px(8.))
                    .bg(hsla(SURFACE))
                    .border_1()
                    .border_color(hsla(STRONG_BORDER))
                    .shadow_lg()
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(header_icon)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(hsla(FG_BRIGHT))
                                    .child(title),
                            )
                            .child(icon_action(
                                "file-properties-close",
                                svg_icon(ICON_CLOSE, 14., hsla(MUTED)),
                                24.,
                                14.,
                                hsla(MUTED),
                                hsla(HOVER_BG),
                                move |_, window, cx| {
                                    close_x.update(cx, |this, cx| {
                                        this.close_file_properties(window, cx)
                                    });
                                },
                            ).test_support()),
                    )
                    .child(v_flex().gap_1p5().children(rows).child(path_section))
                    .child(
                        h_flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .pt_1()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(11.5))
                                    .text_color(hsla(SUCCESS_FG))
                                    .when(modal.copied, |s| s.child("已复制到剪贴板")),
                            )
                            .child(
                                h_flex()
                                    .flex_none()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        Button::new("file-properties-reveal")
                                            .outline()
                                            .label("在资源管理器中显示")
                                            .h(px(28.))
                                            .px_3()
                                            .rounded(px(5.))
                                            .text_size(px(12.5))
                                            .disabled(modal.loading || reveal_target.is_none())
                                            .on_click(move |_, _, cx| {
                                                let Some(path) = reveal_target.clone() else {
                                                    return;
                                                };
                                                reveal_app.update(cx, |this, cx| {
                                                    if let Err(err) =
                                                        open_in_file_explorer(&path, reveal_is_folder)
                                                    {
                                                        this.status_detail = err;
                                                        cx.notify();
                                                    }
                                                });
                                            }),
                                    )
                                    .child(
                                        Button::new("file-properties-copy")
                                            .primary()
                                            .label("复制路径")
                                            .h(px(28.))
                                            .px_3()
                                            .rounded(px(5.))
                                            .text_size(px(12.5))
                                            .disabled(modal.loading)
                                            .on_click(move |_, _, cx| {
                                                copy_app.update(cx, |this, cx| {
                                                    this.copy_file_properties_path(cx)
                                                });
                                            }),
                                    )
                                    .child(
                                        Button::new("file-properties-done")
                                            .ghost()
                                            .label("关闭")
                                            .h(px(28.))
                                            .px_3()
                                            .rounded(px(5.))
                                            .text_size(px(12.5))
                                            .on_click(move |_, window, cx| {
                                                close_btn.update(cx, |this, cx| {
                                                    this.close_file_properties(window, cx)
                                                });
                                            }),
                                    ),
                            ),
                    ),
            )
            .into_any_element()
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
        self.pending_run_clear_log = true;
        if self.status != EngineStatus::Running {
            self.start_next_pending_run(cx);
        }
    }

    fn finish_run(&mut self, issue: Option<RunIssue>, cx: &mut Context<Self>) {
        if let Some(Some(path)) = self.submitted_files.pop_front() {
            if let Some(issue) = issue {
                self.run_issues.insert(path, issue);
            } else {
                self.run_issues.remove(&path);
            }
        }
        if let Some(ProgramScope::Untitled(eid)) = self.submitted_scopes.pop_front() {
            let scope = ProgramScope::Untitled(eid);
            if !self.has_untitled_tab(eid)
                && self.active_output_scope != scope
                && !self.submitted_scopes.contains(&scope)
            {
                self.saved_outputs.remove(&scope);
            }
        }
        if self.submitted_files.is_empty() {
            self.status = EngineStatus::Ready;
            self.start_next_pending_run(cx);
        } else {
            self.status = EngineStatus::Running;
        }
    }

    fn start_next_pending_run(&mut self, cx: &mut Context<Self>) {
        if self.pending_run_load.is_some() {
            return;
        }
        let Some(path) = self.pending_runs.pop_front() else {
            return;
        };
        self.run_load_seq = self.run_load_seq.wrapping_add(1);
        let seq = self.run_load_seq;
        self.pending_run_load = Some(path.clone());
        cx.notify();
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let read_path = path.clone();
            let result = executor.spawn(async move { read_editor_text(&read_path) }).await;
            let _ = this.update(cx, |this, cx| {
                if this.run_load_seq != seq || this.pending_run_load.as_ref() != Some(&path) {
                    return;
                }
                this.pending_run_load = None;
                match result {
                    Ok(code) if code.trim().is_empty() => {
                        this.start_next_pending_run(cx);
                    }
                    Ok(code) => {
                        // 读取期间若已有其他程序在执行，重新排队，保持提交顺序。
                        if this.status == EngineStatus::Running || !this.submitted_files.is_empty() {
                            this.pending_runs.push_front(path);
                        } else {
                            let _ = std::mem::take(&mut this.pending_run_clear_log);
                            let scope = ProgramScope::file(&path);
                            this.with_output_scope(scope, cx, |this, cx| {
                                this.clear_log(cx);
                                this.push_log_lines(
                                    LogKind::Separator,
                                    &format!("──── 运行 {} ────", file_title(&path)),
                                );
                            });
                            this.submit_code(code, Some(path), false, false, cx);
                        }
                    }
                    Err(e) => {
                        this.push_error(format!("无法读取 {}: {e}", path.display()));
                        this.start_next_pending_run(cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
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

    // ---------- Project Manager ----------
    fn push_log_lines(&mut self, kind: LogKind, text: &str) {
        for line in text.lines() {
            self.log_lines.push(LogLine {
                chklog: false,
                kind,
                text: line.to_string(),
            });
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
        let fallback_state = self.explorer_state.clone();
        self.project_open_seq = self.project_open_seq.wrapping_add(1);
        let seq = self.project_open_seq;
        let executor = cx.background_executor().clone();
        cx.spawn_in(window, async move |this, cx| {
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
                this.sidebar_visible = true;
                this.active_view = ActivityView::Explorer;
                if target_key == current_key || display_key == current_key {
                    this.explorer.collapsed = false;
                    this.persist_explorer_state();
                    this.refresh_files(cx);
                    let name = this.current_project_name();
                    this.status_detail = format!("当前项目：{name}");
                    this.focus_active_editor(window, cx);
                    cx.notify();
                    return;
                }
                this.reset_editors();
                this.reset_libraries(true, cx);
                this.saved_outputs.clear();
                this.submitted_scopes.clear();
                this.active_running_scope = None;
                this.clear_output(cx);
                this.active_output_scope = ProgramScope::Global;
                this.search = WorkspaceSearch::new(window, cx);
                this.workspace_dir = workspace_dir;
                this.explorer = FileTree::from_rows(rows);
                this.explorer.collapsed = collapsed;
                this.explorer_delete_modal = None;
                this.explorer_refresh_seq = this.explorer_refresh_seq.wrapping_add(1);
                this.explorer_rename_seq = this.explorer_rename_seq.wrapping_add(1);
                this.explorer_op_seq = this.explorer_op_seq.wrapping_add(1);
                this.persist_explorer_state();

                let now = now_unix();
                let mut changed = false;
                for p in &mut this.projects {
                    let key = path_key(&p.root_path);
                    if key == target_key || key == display_key {
                        p.last_opened = now;
                        changed = true;
                    }
                }
                if changed {
                    if let Err(e) = save_projects(&this.projects) {
                        this.push_error(e);
                    }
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
        self.paint_find_marks(cx);
        self.show_find_hit(false, cx);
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
                .spawn(async move { save_color_theme(&save_path, choice_id) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                let updated = match result {
                    Ok(text) => text,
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

    fn render_snippet_modal(
        &self,
        entity: &Entity<IdeApp>,
        cx: &Context<IdeApp>,
    ) -> AnyElement {
        let Some(modal) = self.snippet_modal.as_ref() else {
            return div().into_any_element();
        };
        let all_snippets = self
            .snippets
            .read()
            .map(|l| l.clone())
            .unwrap_or_default();
        let filter_lower = modal.filter_input.read(cx).value().trim().to_ascii_lowercase();
        let filtered: Vec<(usize, crate::snippets::CodeSnippet)> = all_snippets
            .iter()
            .enumerate()
            .filter(|(_, s)| {
                filter_lower.is_empty()
                    || s.trigger.to_ascii_lowercase().contains(&filter_lower)
                    || s.description.to_ascii_lowercase().contains(&filter_lower)
            })
            .map(|(i, s)| (i, s.clone()))
            .collect();

        let live_trigger = modal.trigger_input.read(cx).value().trim().to_string();
        let live_conflict = !live_trigger.is_empty()
            && all_snippets.iter().enumerate().any(|(idx, s)| {
                Some(idx) != modal.editing_index && s.trigger.eq_ignore_ascii_case(&live_trigger)
            });

        let editing_existing = modal.editing_index.is_some();
        let total_count = all_snippets.len();
        let close_bg = entity.clone();
        let close_x = entity.clone();
        let close_btn = entity.clone();
        let new_btn = entity.clone();
        let save_btn = entity.clone();
        let delete_btn = entity.clone();
        let mono = cx.theme().mono_font_family.clone();

        let list_rows: Vec<AnyElement> = if filtered.is_empty() {
            vec![
                div()
                    .px_2()
                    .py_3()
                    .text_size(px(12.))
                    .text_color(hsla(MUTED_DIM))
                    .child(if all_snippets.is_empty() {
                        "暂无代码片段，点击下方新建"
                    } else {
                        "没有匹配的代码片段"
                    })
                    .into_any_element(),
            ]
        } else {
            filtered
                .into_iter()
                .map(|(idx, item)| {
                    let selected = modal.editing_index == Some(idx);
                    let app = entity.clone();
                    let preview = if !item.description.is_empty() {
                        item.description.clone()
                    } else {
                        item.body.lines().next().unwrap_or("").trim().to_string()
                    };
                    v_flex()
                        .id(("snippet-row", idx))
                        .test_support()
                        .w_full()
                        .px_2()
                        .py_1p5()
                        .gap_0p5()
                        .rounded(px(4.))
                        .cursor_pointer()
                        .bg(hsla(if selected { SELECTED_BG } else { CHROME_BG }))
                        .hover(|s| s.bg(hsla(if selected { SELECTED_BG } else { HOVER_BG })))
                        .on_click(move |_, window, cx| {
                            app.update(cx, |this, cx| {
                                this.select_snippet_in_modal(idx, window, cx)
                            });
                        })
                        .child(
                            div()
                                .font_family(mono.clone())
                                .text_size(px(12.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(hsla(if selected { FG_BRIGHT } else { INFO_FG }))
                                .truncate()
                                .child(item.trigger),
                        )
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(hsla(MUTED))
                                .truncate()
                                .child(preview),
                        )
                        .into_any_element()
                })
                .collect()
        };

        let error_box: Option<AnyElement> = modal.error.as_ref().map(|msg| {
            div()
                .id("snippet-modal-error")
                .test_support()
                .px_2p5()
                .py_1p5()
                .rounded(px(4.))
                .bg(hsla(ERROR_BG))
                .border_1()
                .border_color(hsla(ERROR_FG))
                .text_size(px(11.5))
                .text_color(hsla(ERROR_FG))
                .child(msg.clone())
                .into_any_element()
        });
        let notice_box: Option<AnyElement> = modal.notice.as_ref().map(|msg| {
            div()
                .id("snippet-modal-notice")
                .test_support()
                .px_2p5()
                .py_1p5()
                .rounded(px(4.))
                .bg(hsla(INFO_BG))
                .border_1()
                .border_color(hsla(INFO_FG))
                .text_size(px(11.5))
                .text_color(hsla(LINK))
                .child(msg.clone())
                .into_any_element()
        });

        div()
            .id("snippet-modal-backdrop")
            .test_support()
            .absolute()
            .inset_0()
            .occlude()
            .bg(gpui_kit::black().opacity(0.45))
            .flex()
            .items_center()
            .justify_center()
            .on_click(move |_, window, cx| {
                close_bg.update(cx, |this, cx| this.close_snippet_manager(window, cx));
            })
            .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                cx.stop_propagation();
                this.close_snippet_manager(window, cx);
            }))
            .on_action(|_: &RunSelection, _, _| {})
            .on_action(|_: &SaveFile, _, _| {})
            .on_action(|_: &CommentLines, _, _| {})
            .on_action(|_: &UncommentLines, _, _| {})
            .on_action(|_: &NewFile, _, _| {})
            .on_action(|_: &OpenFile, _, _| {})
            .on_action(|_: &GoToLine, _, _| {})
            .on_action(|_: &EditorFind, _, _| {})
            .on_action(|_: &EditorReplace, _, _| {})
            .on_action(|_: &WorkspaceFind, _, _| {})
            .on_action(|_: &WorkspaceReplace, _, _| {})
            .on_action(|_: &SelectColorTheme, _, _| {})
            .on_action(|_: &AddSelectionToSnippet, _, _| {})
            .on_action(|_: &OpenSnippetManager, _, _| {})
            .child(
                v_flex()
                    .id("snippet-modal")
                    .test_support()
                    .w(px(760.))
                    .h(px(500.))
                    .p(px(16.))
                    .gap_3()
                    .rounded(px(8.))
                    .bg(hsla(SURFACE))
                    .border_1()
                    .border_color(hsla(STRONG_BORDER))
                    .shadow_lg()
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(hsla(FG_BRIGHT))
                                    .child(if editing_existing {
                                        "代码片段管理"
                                    } else {
                                        "添加 / 管理代码片段"
                                    }),
                            )
                            .child(
                                div()
                                    .px(px(6.))
                                    .py(px(1.))
                                    .rounded(px(4.))
                                    .bg(hsla(BORDER))
                                    .text_size(px(11.))
                                    .text_color(hsla(MUTED))
                                    .child(format!("{total_count} 条")),
                            )
                            .child(div().flex_1())
                            .child(icon_action(
                                "snippet-modal-close",
                                svg_icon(ICON_CLOSE, 14., hsla(MUTED)),
                                24.,
                                14.,
                                hsla(MUTED),
                                hsla(HOVER_BG),
                                move |_, window, cx| {
                                    close_x.update(cx, |this, cx| {
                                        this.close_snippet_manager(window, cx)
                                    });
                                },
                            )),
                    )
                    .child(
                        h_flex()
                            .flex_1()
                            .min_h_0()
                            .gap_3()
                            .child(
                                v_flex()
                                    .w(px(230.))
                                    .h_full()
                                    .flex_none()
                                    .gap_2()
                                    .p(px(8.))
                                    .rounded(px(6.))
                                    .bg(hsla(CHROME_BG))
                                    .border_1()
                                    .border_color(hsla(BORDER))
                                    .child(Input::new(&modal.filter_input).small().w_full())
                                    .child(
                                        v_flex()
                                            .id("snippet-list")
                                            .flex_1()
                                            .min_h_0()
                                            .gap_1()
                                            .overflow_y_scroll()
                                            .children(list_rows),
                                    )
                                    .child(
                                        Button::new("snippet-new-btn")
                                            .small()
                                            .w_full()
                                            .label("+ 新建片段")
                                            .on_click(move |_, window, cx| {
                                                new_btn.update(cx, |this, cx| {
                                                    this.start_new_snippet_in_modal(window, cx)
                                                });
                                            }),
                                    ),
                            )
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .h_full()
                                    .gap_2()
                                    .child(
                                        v_flex()
                                            .gap_1()
                                            .child(
                                                h_flex()
                                                    .justify_between()
                                                    .child(
                                                        div()
                                                            .text_size(px(11.5))
                                                            .text_color(hsla(MUTED))
                                                            .child("快捷指令（唯一，输入后按 Tab 注入）"),
                                                    )
                                                    .when(live_conflict, |this| {
                                                        this.child(
                                                            div()
                                                                .text_size(px(11.))
                                                                .text_color(hsla(ERROR_FG))
                                                                .child("指令已存在"),
                                                        )
                                                    }),
                                            )
                                            .child(
                                                div()
                                                    .rounded(px(4.))
                                                    .when(live_conflict, |this| {
                                                        this.border_1().border_color(hsla(ERROR_FG))
                                                    })
                                                    .child(
                                                        Input::new(&modal.trigger_input)
                                                            .small()
                                                            .w_full(),
                                                    ),
                                            ),
                                    )
                                    .child(
                                        v_flex()
                                            .gap_1()
                                            .child(
                                                div()
                                                    .text_size(px(11.5))
                                                    .text_color(hsla(MUTED))
                                                    .child("说明（可选）"),
                                            )
                                            .child(Input::new(&modal.desc_input).small().w_full()),
                                    )
                                    .child(
                                        v_flex()
                                            .flex_1()
                                            .min_h_0()
                                            .gap_1()
                                            .child(
                                                div()
                                                    .text_size(px(11.5))
                                                    .text_color(hsla(MUTED))
                                                    .child("代码内容（可用 $0 标记展开后的光标位置，多行自动对齐当前缩进）"),
                                            )
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_h_0()
                                                    .rounded(px(4.))
                                                    .border_1()
                                                    .border_color(hsla(BORDER))
                                                    .bg(hsla(EDITOR_BG))
                                                    .overflow_hidden()
                                                    .child(
                                                        Editor::new(&modal.body_editor)
                                                            .bordered(false)
                                                            .appearance(true)
                                                            .h(relative(1.0)),
                                                    ),
                                            ),
                                    )
                                    .children(error_box)
                                    .children(notice_box)
                                    .child(
                                        h_flex()
                                            .gap_2()
                                            .items_center()
                                            .pt_1()
                                            .when(editing_existing, |this| {
                                                this.child(
                                                    Button::new("snippet-delete-btn")
                                                        .small()
                                                        .danger()
                                                        .label("删除")
                                                        .on_click(move |_, window, cx| {
                                                            delete_btn.update(cx, |this, cx| {
                                                                this.delete_snippet_in_modal(
                                                                    window, cx,
                                                                )
                                                            });
                                                        }),
                                                )
                                            })
                                            .child(div().flex_1())
                                            .child(
                                                Button::new("snippet-close-btn")
                                                    .small()
                                                    .ghost()
                                                    .label("关闭")
                                                    .on_click(move |_, window, cx| {
                                                        close_btn.update(cx, |this, cx| {
                                                            this.close_snippet_manager(window, cx)
                                                        });
                                                    }),
                                            )
                                            .child(
                                                Button::new("snippet-save-btn")
                                                    .small()
                                                    .primary()
                                                    .label("保存")
                                                    .on_click(move |_, window, cx| {
                                                        save_btn.update(cx, |this, cx| {
                                                            this.save_snippet_in_modal(window, cx)
                                                        });
                                                    }),
                                            ),
                                    ),
                            ),
                    ),
            )
            .into_any_element()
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
                self.find.track_selection(editor.read(cx).selected_range());
                let (marks, current) = editor.update(cx, |state, cx| (
                    state.create_range_decorations_collection(Vec::new(), cx),
                    state.create_range_decorations_collection(Vec::new(), cx),
                ));
                self.find.marks = Some(marks);
                self.find.current_mark = Some(current);
            }
        }
        self.find.replace_mode = replace;
        if let Some(text) = seed.filter(|s| !s.is_empty() && s.len() <= 4096 && !s.contains(['\n', '\r', '\t'])) {
            let text = if self.find.query.regex { regex::escape(&text) } else { text };
            self.find.input.update(cx, |state, cx| state.set_value(text.clone(), window, cx));
            self.find.query.text = text;
        }
        self.refresh_find(true, cx);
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
        let Some(target) = self.find.target.filter(|t| self.target_visible(*t)) else { return };
        let mut results = FindResults::compile(&self.find.query);
        match target {
            FindTarget::Log => {
                results.append_log(&self.log_lines, &self.log_index);
                let (start, end) = self.log_selection.ordered();
                if start != end { results.seek(start.row, start.byte); }
            }
            FindTarget::Editor(_) => {
                let tab = self.active_tab().unwrap();
                let scope = if tab.is_sas() { self.find.scope } else { FindScope::All };
                let editor = tab.editor().unwrap().read(cx);
                if results.pattern.is_some() {
                    results.scan(0, &editor.text().to_string(), scope);
                    results.seek(0, editor.selected_range().start);
                }
                if !reveal {
                    // 文本已变更，旧的选区字节位置不再可靠。
                    self.find.revealed = None;
                    self.find.track_selection(editor.selected_range());
                }
            }
        }
        self.find.results = results;
        self.paint_find_marks(cx);
        self.show_find_hit(reveal, cx);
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
        cx.notify();
    }

    fn step_find(&mut self, previous: bool, cx: &mut Context<Self>) {
        self.find.results.step(previous);
        self.show_find_hit(true, cx);
    }

    fn replace_find(&mut self, target: ReplaceTarget, window: &mut Window, cx: &mut Context<Self>) {
        let Some(FindTarget::Editor(id)) = self.find.target else { return };
        let Some(editor) = self.active_tab().and_then(Tab::editor).filter(|e| e.entity_id() == id).cloned() else { return };
        if !self.find.replace_mode || !editor.read(cx).is_replaceable() { return; }
        let text = editor.read(cx).text().to_string();
        let replacement = self.find.replacement.read(cx).value();
        let Some((range, output)) = self.find.replacement_edit(target, &text, &replacement) else { return };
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
            if app.find.target == Some(FindTarget::Editor(id)) {
                app.show_find_hit(true, cx);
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
        let range = hit.range.clone();
        let expected_text = file.text.clone();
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
            if editor.read(cx).text().to_string() != expected_text {
                this.run_workspace_search(false, cx);
                this.search.message = "内容已变化，正在刷新匹配项".into();
                return;
            }
            editor.update(cx, |state, cx| state.set_selected_range(range, cx));
        });
        self.open_paths_with(&[file.path.clone()], None, None, Some(action), window, cx);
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
        self.bottom_tab = BottomTab::Log;
        self.panel_visible = true;
        self.log_lines.push(LogLine {
            chklog: false,
            kind: LogKind::Note,
            text: "[SASIDE] 快捷键：F3 运行选中代码（未选中时运行整个 SAS 文件） · Ctrl+N 新建 · Ctrl+O 打开 · Ctrl+S 保存 · Ctrl+F 编辑器/日志查找 · Ctrl+H 替换 · Ctrl+Shift+F 全局搜索 · Ctrl+Shift+H 全局替换 · Ctrl+G 编辑器/日志跳转到行 · Ctrl+K Ctrl+T 颜色主题 · Ctrl+Z 撤销 · Ctrl+Y 重做 · Ctrl+A 全选".to_string(),
        });
        self.follow_log();
        cx.notify();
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

    fn restart_and_apply_update(&mut self, staged_exe: PathBuf, cx: &mut Context<Self>) {
        let release_url = match &self.update_status {
            UpdateStatus::ReadyToRestart { release, .. } => release.html_url.clone(),
            _ => crate::updater::releases_latest_page_url(),
        };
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

    fn submit_code(
        &mut self,
        code: String,
        running_file: Option<PathBuf>,
        clear_log_first: bool,
        debug: bool,
        cx: &mut Context<Self>,
    ) {
        if code.trim().is_empty() {
            return;
        }
        let scope = match running_file.as_ref() {
            Some(path) => ProgramScope::file(path),
            None => self
                .active_tab()
                .and_then(|t| t.editor().map(|e| ProgramScope::Untitled(e.entity_id())))
                .unwrap_or_else(|| self.active_output_scope.clone()),
        };
        self.submitted_files.push_back(running_file);
        self.submitted_scopes.push_back(scope.clone());
        self.status = EngineStatus::Running;
        self.status_detail = "正在执行 SAS 程序...".to_string();
        if debug || self.bottom_tab != BottomTab::Datasets {
            self.bottom_tab = BottomTab::Log;
        }
        self.panel_visible = true;
        let line_count = code.lines().count();
        let expanded = crate::annotations::expand_annotations(&code);
        self.with_output_scope(scope, cx, |this, cx| {
            if clear_log_first {
                this.clear_log(cx);
            }
            this.summary = LogSummary::default();
            this.last_elapsed_ms = None;
            this.push_log_lines(
                LogKind::Separator,
                &format!("──── 提交 {line_count} 行 SAS 代码 ────"),
            );
            for d in &expanded.diagnostics {
                this.push_log_lines(
                    LogKind::IdeWarning,
                    &format!("[SASIDE 注解] 第 {} 行: {}", d.line, d.message),
                );
            }
        });
        let code_to_submit = if self.fast_ods_staging {
            crate::sas::fast_io::stage_ods_outputs(&expanded.code).code
        } else {
            expanded.code
        };
        if debug {
            self.engine.submit_debug(&code_to_submit);
        } else {
            self.engine.submit(code_to_submit);
        }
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
        self.submit_code(code, path, true, false, cx);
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
        let is_full_file = selected.trim().is_empty() || selected == full;
        let code = if selected.trim().is_empty() {
            full
        } else {
            crate::annotations::prepend_adjacent_annotations(&full, sel_range.start, &selected)
        };
        let path = self.active_tab().and_then(|tab| tab.path.clone());
        self.submit_code(code, path, is_full_file, debug, cx);
    }

    fn cancel_run(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.status == EngineStatus::Running {
            self.pending_runs.clear();
            self.pending_run_clear_log = false;
            self.submitted_files.truncate(1);
            self.submitted_scopes.truncate(1);
            self.run_load_seq = self.run_load_seq.wrapping_add(1);
            self.pending_run_load = None;
            self.engine.cancel();
            self.status_detail = "正在请求中断 SAS 任务...".to_string();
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
        let gi = self.ensure_active_group();
        let group = &mut self.groups[gi];
        group.tabs.push(Tab {
            path: None,
            title,
            dirty: false,
            content: TabContent::RtfPreview(view),
            cursor_line: 1,
            cursor_col: 1,
            _sub: None,
            _cursor_sub: None,
        });
        group.active_tab = group.tabs.len() - 1;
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
        self.log_lines.clear();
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

    fn show_dataset_properties(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let properties = self.dataset_selection.properties(&self.datasets);
        let count = properties.rows.len();
        if count == 0 { return; }
        let width = properties.widths.iter().sum::<f32>() + 72.;
        let table = cx.new(|cx| TableState::new(properties, window, cx).cell_selectable(true));
        window.open_dialog(cx, move |dialog, window, _| {
            let height = px(54. + 30. * count as f32).min(window.viewport_size().height * 0.6);
            dialog.title(format!("数据集属性 ({count})"))
                .width(px(width))
                .child(div().id("dataset-properties").test_support().w_full().h(height).child(
                    DataTable::new(&table).small().stripe(true)
                        .scroll_bounce(false).scrollbar_visible(true, true),
                ))
        });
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
            }
        }
    }

    fn open_diff_tab(
        &mut self,
        initial: Option<CompareRequest>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (libs, members) = self.collect_diff_libraries();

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
                matched.then_some((gi, ti, view.clone()))
            })
        });

        if let Some((gi, ti, view)) = reusable {
            let gid = self.groups[gi].id;
            self.groups[gi].active_tab = ti;
            self.active_group_id = gid;
            view.update(cx, |v, cx| {
                v.sync_libraries(libs, members, cx);
                if let Some(req) = &initial {
                    let seq = v.seq;
                    v.mark_loading(req, cx);
                    self.engine.load_diff(seq, req.clone(), MAX_DIFF_ROWS);
                }
            });
            cx.notify();
            return;
        }

        self.diff_seq = self.diff_seq.wrapping_add(1);
        let seq = self.diff_seq;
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
            move |req: CompareRequest, _window: &mut Window, cx: &mut App| {
                let app = app.clone();
                cx.defer(move |cx| {
                    app.update(cx, |this, cx| {
                        this.engine.load_diff(seq, req, MAX_DIFF_ROWS);
                        cx.notify();
                    });
                });
            }
        });
        let on_title_changed = std::rc::Rc::new({
            let app = ide_entity;
            move |new_title: String, cx: &mut App| {
                let app = app.clone();
                cx.defer(move |cx| {
                    app.update(cx, |this, cx| {
                        for tab in this.groups.iter_mut().flat_map(|g| g.tabs.iter_mut()) {
                            if let TabContent::Diff(view) = &tab.content {
                                if view.read(cx).seq == seq {
                                    tab.title = new_title.clone();
                                    break;
                                }
                            }
                        }
                        cx.notify();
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
            DiffView::new(
                seq,
                initial,
                libs,
                members,
                on_req_lib,
                on_req_diff,
                on_title_changed,
                window,
                cx,
            )
        });

        let gi = self.ensure_active_group();
        let group = &mut self.groups[gi];
        group.tabs.push(Tab {
            path: None,
            title,
            dirty: false,
            content: TabContent::Diff(diff_view),
            cursor_line: 1,
            cursor_col: 1,
            _sub: None,
            _cursor_sub: None,
        });
        group.active_tab = group.tabs.len() - 1;

        if let Some(req) = req_to_load {
            self.engine.load_diff(seq, req, MAX_DIFF_ROWS);
        }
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
        let edit_menu = move |menu: PopupMenu, _: &mut Window, cx: &mut Context<PopupMenu>| {
            let from_log = e.update(cx, |app, _| std::mem::take(&mut app.edit_menu_log));
            let log = panel_on_log && (!has_editor || from_log);
            let has_selection = e.read(cx).active_editor_selected_text(cx).is_some();
            menu.item(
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
                menu_item(&e, "注释", |this, w, cx| {
                    this.comment_active_editor(false, false, w, cx)
                })
                .action(Box::new(CommentLines))
                .disabled(!has_editor),
            )
            .item(
                menu_item(&e, "取消注释", |this, w, cx| {
                    this.comment_active_editor(true, false, w, cx)
                })
                .action(Box::new(UncommentLines))
                .disabled(!has_editor),
            )
            .separator()
            .item(
                menu_item(&e, "查找", move |this, w, cx| {
                    if log { this.log_focus.focus(w, cx); }
                    this.open_find(false, w, cx)
                })
                .action(Box::new(EditorFind))
                .disabled(!has_editor && !log),
            )
            .item(
                menu_item(&e, "替换", |this, w, cx| {
                    this.open_find(true, w, cx)
                })
                .action(Box::new(EditorReplace))
                .disabled(!has_editor || log),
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
                menu_item(&e, "跳转到行…", move |this, w, cx| {
                    if log { this.log_focus.focus(w, cx); }
                    this.open_goto(w, cx)
                })
                .action(Box::new(GoToLine))
                .disabled(!has_editor && !log),
            )
            .separator()
            .item(
                menu_item(&e, "添加到代码片段…", |this, w, cx| {
                    this.open_add_snippet_from_selection(w, cx)
                })
                .action(Box::new(AddSelectionToSnippet))
                .disabled(!has_selection),
            )
            .item(
                menu_item(&e, "管理代码片段…", |this, w, cx| {
                    this.open_snippet_manager(None, w, cx)
                })
                .action(Box::new(OpenSnippetManager)),
            )
        };

        let e = entity.clone();
        let slow_disk_accel = self.iom_slow_disk_accel;
        let fast_ods_staging = self.fast_ods_staging;
        let has_fast_cache = !self.cached_libs.is_empty() || !self.sasfile_pins.is_empty();
        let can_reset_libraries = self.status == EngineStatus::Ready
            && !self.refreshing_libraries
            && !self.resetting_libraries;
        let run_menu = move |menu: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>| {
            menu.item(
                menu_item(&e, "运行全部 SAS 程序", |this, w, cx| {
                    this.run_all(w, cx)
                })
                .disabled(!can_run),
            )
            .item(
                menu_item(&e, "运行选中代码（未选中时运行全文）", |this, w, cx| {
                    this.run_selection(w, cx)
                })
                .action(Box::new(RunSelection))
                .disabled(!can_run),
            )
            .separator()
            .item(menu_item(&e, "数据集 QC 对比…", |this, w, cx| {
                this.open_diff_tab(None, w, cx)
            }))
            .item(menu_item(&e, "SAS IOM 连接配置…", |this, w, cx| {
                this.open_iom_connect_modal(w, cx)
            }))
            .separator()
            .item(menu_item(
                &e,
                if slow_disk_accel {
                    "✓ 慢盘 I/O 加速（大缓冲）"
                } else {
                    "慢盘 I/O 加速（大缓冲）"
                },
                |this, _, cx| this.toggle_slow_disk_accel(cx),
            ))
            .item(menu_item(
                &e,
                if fast_ods_staging {
                    "✓ ODS 输出高速暂存回传"
                } else {
                    "ODS 输出高速暂存回传"
                },
                |this, _, cx| this.toggle_fast_ods_staging(cx),
            ))
            .item(
                menu_item(&e, "预热当前程序输入表到服务器高速盘", |this, _, cx| {
                    this.warm_current_program_inputs(cx)
                })
                .disabled(!can_run),
            )
            .item(
                menu_item(&e, "清除全部服务器高速缓存", |this, _, cx| {
                    this.fast_cache_busy = true;
                    this.engine.clear_all_fast_cache();
                    cx.notify();
                })
                .disabled(!has_fast_cache),
            )
            .item(
                menu_item(&e, "重置逻辑库（清除自定义库与 WORK）", |this, _, cx| {
                    this.reset_libraries(false, cx)
                })
                .disabled(!can_reset_libraries),
            )
            .separator()
            .item(
                menu_item(&e, "停止运行", |this, w, cx| this.cancel_run(w, cx))
                    .disabled(!running),
            )
        };

        let e = entity.clone();
        let view_menu = move |menu: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>| {
            menu.item(
                menu_item(&e, "项目", |this, w, cx| {
                    this.finish_explorer_create(true, w, cx);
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
                menu_item(&e, "SAS 日志", |this, window, cx| {
                    this.bottom_tab = BottomTab::Log;
                    this.panel_visible = true;
                    this.log_focus.focus(window, cx);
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
            .separator()
            .item(theme_menu_item(&e))
        };

        let e = entity.clone();
        let help_menu = move |menu: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>| {
            menu.item(menu_item(&e, "快捷键说明", |this, _, cx| {
                this.show_shortcuts(cx)
            }))
            .item(menu_item(&e, "检查更新…", |this, _, cx| {
                this.open_update_modal(true, cx)
            }))
            .separator()
            .item(menu_item(&e, "关于 SAS IDE", |this, _, cx| {
                this.show_about(cx)
            }))
        };

        let menu_btn = |id: &'static str, label: &'static str| {
            Button::new(id)
                .ghost()
                .label(label)
                .h(px(24.))
                .px_2()
                .rounded(px(5.))
                .text_size(px(13.))
                .text_color(hsla(FG))
                .dropdown_caret(false)
        };
        // Popover 在构建菜单前就会抢走焦点，须在鼠标按下的捕获阶段记录原目标。
        let e = entity.clone();
        let edit_button = menu_btn("menu-edit", "编辑")
            .capture_any_mouse_down(move |event, window, cx| {
                if event.button == MouseButton::Left {
                    window.prevent_default();
                    e.update(cx, |app, cx| {
                        app.edit_menu_log = app.focused_target(window, cx) == Some(FindTarget::Log);
                    });
                }
            })
            .dropdown_menu(edit_menu);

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
                    .child(img(APP_LOGO.clone()).size(px(20.)).flex_none())
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(hsla(FG_BRIGHT))
                            .child("SAS IDE"),
                    ),
            )
            .child(menu_btn("menu-file", "文件").dropdown_menu(file_menu))
            .child(edit_button)
            .child(menu_btn("menu-run", "运行").dropdown_menu(run_menu))
            .child(theme_menu_button(menu_btn("menu-view", "视图"), entity).dropdown_menu(view_menu))
            .child(menu_btn("menu-help", "帮助").dropdown_menu(help_menu));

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
            .border_color(hsla(BORDER))
            .cursor_pointer()
            .hover(|s| s.bg(hsla(SURFACE)).border_color(hsla(INPUT_HOVER)))
            .child(svg_icon(ICON_SEARCH, 13., hsla(MUTED)))
            .child(
                div()
                    .text_size(px(12.5))
                    .text_color(hsla(FG))
                    .child(ws_name),
            );

        TitleBar::new()
            .bg(hsla(TITLE_ACTIVITY_BG))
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
            let button = Button::new("activity-settings").ghost().dropdown_caret(false)
                .size(px(40.)).icon(svg_icon(ICON_SETTINGS, 24., hsla(ICON_IDLE))).tooltip("设置");
            theme_menu_button(button, entity).dropdown_menu(move |menu, _, _| {
                menu.item(theme_menu_item(&app))
                    .item(menu_item(&app, "快捷键说明", |this, _, cx| this.show_shortcuts(cx)))
                    .item(menu_item(&app, "代码片段管理…", |this, w, cx| {
                        this.open_snippet_manager(None, w, cx)
                    }))
            })
        };

        v_flex()
            .w(px(ACTIVITY_BAR_WIDTH))
            .h_full()
            .flex_none()
            .items_center()
            .py_1()
            .gap_0p5()
            .bg(hsla(TITLE_ACTIVITY_BG))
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
            } else if self.resetting_libraries {
                "正在重置逻辑库...".to_string()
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
            cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                let mut items: Vec<AnyElement> = Vec::with_capacity(range.len());
                for ix in range {
                    let Some(row) = rows.get(ix) else { continue };
                    match row {
                        LibraryRow::Library { name, expanded } => {
                            let app = tree_app.clone();
                            let lib_name = name.clone();
                            let lib_up = name.to_ascii_uppercase();
                            let is_sys = matches!(lib_up.as_str(), "WORK" | "SASHELP" | "SASUSER")
                                || lib_up.starts_with("MAPS");
                            let cache_state = this.cached_libs.get(&lib_up).cloned();
                            let menu_app = tree_app.clone();
                            let menu_lib = lib_up.clone();
                            let mut el = h_flex()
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
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(13.))
                                        .text_color(hsla(FG))
                                        .child(name.clone()),
                                );
                            if let Some(st) = cache_state.as_ref() {
                                el = el.child(
                                    div()
                                        .flex_none()
                                        .rounded(px(3.))
                                        .px(px(4.))
                                        .text_size(px(10.))
                                        .text_color(hsla(INFO_FG))
                                        .bg(hsla(INFO_BG))
                                        .child(if st.full_cached {
                                            format!("缓存 {}", st.cached_tables)
                                        } else {
                                            format!("部分缓存 {}", st.cached_tables)
                                        }),
                                );
                            }
                            if !is_sys {
                                let has_cache = cache_state.is_some();
                                let el = el.context_menu(move |menu, _, _| {
                                    let lib_c = menu_lib.clone();
                                    let lib_r = menu_lib.clone();
                                    let lib_x = menu_lib.clone();
                                    let menu = menu
                                        .item(menu_item(
                                            &menu_app,
                                            if has_cache {
                                                "刷新全库高速盘缓存"
                                            } else {
                                                "缓存整个库到服务器高速盘"
                                            },
                                            move |this, _, cx| {
                                                this.fast_cache_busy = true;
                                                this.engine.cache_library(&lib_c, None, has_cache);
                                                cx.notify();
                                            },
                                        ));
                                    if has_cache {
                                        menu.item(menu_item(
                                            &menu_app,
                                            "恢复原始路径（清除缓存）",
                                            move |this, _, cx| {
                                                this.fast_cache_busy = true;
                                                this.engine.restore_library(&lib_x);
                                                cx.notify();
                                            },
                                        ))
                                    } else {
                                        menu.item(menu_item(
                                            &menu_app,
                                            "刷新逻辑库成员",
                                            move |this, _, cx| {
                                                let members = LibMembers::request(&this.engine, &lib_r);
                                                this.library_members.insert(lib_r.clone(), members);
                                                cx.notify();
                                            },
                                        ))
                                    }
                                });
                                items.push(el.into_any_element());
                            } else {
                                items.push(el.into_any_element());
                            }
                        }
                        LibraryRow::Dataset { info } => {
                            let app = tree_app.clone();
                            let ds = info.clone();
                            let ds_click = info.clone();
                            let pin_key = (info.lib.to_ascii_uppercase(), info.name.to_ascii_uppercase());
                            let pinned = this.sasfile_pins.contains(&pin_key);
                            let menu_app = tree_app.clone();
                            let pin_lib = pin_key.0.clone();
                            let pin_name = pin_key.1.clone();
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
                                    .context_menu(move |menu, _, _| {
                                        let lib = pin_lib.clone();
                                        let name = pin_name.clone();
                                        menu.item(menu_item(
                                            &menu_app,
                                            if pinned {
                                                "释放服务器内存 (SASFILE CLOSE)"
                                            } else {
                                                "常驻服务器内存 (SASFILE LOAD)"
                                            },
                                            move |this, _, cx| {
                                                this.fast_cache_busy = true;
                                                this.engine.sasfile_pin(&lib, &name, !pinned);
                                                cx.notify();
                                            },
                                        ))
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
                                    .when(pinned, |s| {
                                        s.child(
                                            div()
                                                .flex_none()
                                                .rounded(px(3.))
                                                .px(px(4.))
                                                .text_size(px(10.))
                                                .text_color(hsla(SUCCESS_FG))
                                                .bg(hsla(INFO_BG))
                                                .child("内存"),
                                        )
                                    })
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
                    .child(div().min_w_0().flex_1().truncate().text_color(hsla(LINK))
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
            controls = controls.child(div().text_color(hsla(WARNING_FG)).child(panel.message.clone()));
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
                controls = controls.child(div().text_color(hsla(WARNING_FG)).child("已达结果上限，请缩小范围。"));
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
                v_flex().gap_1().p_2().bg(hsla(WARNING_BG)).rounded(px(4.))
                    .text_color(hsla(WARNING_FG))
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
    fn render_explorer_actions(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let action = |id: &'static str, icon, title: &'static str, click: fn(&mut Self, &mut Window, &mut Context<Self>)| {
            icon_action(id, svg_icon(icon, 16., hsla(FG)), 20., 16., hsla(FG), hsla(INPUT_HOVER),
                cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    click(this, window, cx);
                    cx.notify();
                }))
                .test_support().flex_none().rounded(px(4.))
                .capture_any_mouse_down(|_, window, _| window.prevent_default())
                .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(title).build(w, cx))
        };
        h_flex().flex_none().gap(px(4.)).mr(px(6.))
            .when(self.explorer.creating.is_none(), |s| s.invisible().group_hover("explorer-heading", |s| s.visible()))
            .child(action("explorer-new-file", ICON_NEW_FILE, "新建文件…", |app, w, cx| {
                app.start_explorer_create(false, w, cx);
            }))
            .child(action("explorer-new-folder", ICON_NEW_FOLDER, "新建文件夹…", |app, w, cx| {
                app.start_explorer_create(true, w, cx);
            }))
            .child(action("explorer-refresh", ICON_REFRESH, "刷新文件树", |app, w, cx| {
                app.cancel_explorer_create(w, cx);
                app.cancel_explorer_rename(w, cx);
                app.refresh_files(cx);
            }))
            .child(action("explorer-collapse", ICON_COLLAPSE_ALL, "全部折叠", |app, w, cx| {
                app.cancel_explorer_create(w, cx);
                app.cancel_explorer_rename(w, cx);
                app.explorer.collapse_folders();
                app.persist_explorer_state();
                app.explorer_refresh_seq = app.explorer_refresh_seq.wrapping_add(1);
            }))
    }

    fn render_file_row(&self, mut i: usize, cx: &Context<Self>) -> AnyElement {
        if let Some(edit) = &self.explorer.creating && i >= edit.index {
            if i == edit.index {
                let indent = (30. + edit.depth as f32 * 14.).min(self.sidebar_width - 100.);
                return h_flex().id("explorer-name").test_support().w_full().h(px(23.))
                    .items_center().gap_1().pl(px(indent)).pr(px(10.))
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                        cx.stop_propagation();
                        this.cancel_explorer_create(window, cx);
                        cx.notify();
                    }))
                    .on_action(|_: &RunSelection, _, _| {})
                    .on_action(|_: &SaveFile, _, _| {})
                    .on_action(|_: &CommentLines, _, _| {})
                    .on_action(|_: &UncommentLines, _, _| {})
                    .on_action(|_: &AddSelectionToSnippet, _, _| {})
                    .on_action(|_: &OpenSnippetManager, _, _| {})
                    .child(if edit.folder { svg_icon(ICON_FOLDER, 16., hsla(FOLDER_ICON)) } else { file_icon(15.) })
                    .child(div().flex_1().min_w_0().h(px(22.)).bg(hsla(INPUT_BG)).border_1()
                        .border_color(hsla(if edit.error.is_some() { ERROR_FG } else { ACCENT }))
                        .child(Input::new(&edit.input).xsmall().appearance(false).w_full().h_full()))
                    .into_any_element();
            }
            if i == edit.index + 1 && let Some(message) = edit.error.clone() {
                let tooltip = message.clone();
                return div().id("explorer-create-error").test_support().w_full().h(px(23.)).px_2()
                    .bg(hsla(ERROR_BG)).text_color(hsla(ERROR_FG)).text_size(px(12.)).truncate()
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(tooltip.clone()).build(w, cx))
                    .child(message).into_any_element();
            }
            i -= edit.extra_rows(&self.explorer.rows);
        }
        if let Some(edit) = &self.explorer.renaming
            && let Some(ri) = self.explorer.rows.iter().position(|r| r.path == edit.path)
        {
            if i == ri {
                let row = &self.explorer.rows[ri];
                let indent = (10. + row.depth as f32 * 14.).min(self.sidebar_width - 100.);
                let icon_el: AnyElement = if edit.is_folder {
                    h_flex()
                        .flex_none()
                        .items_center()
                        .gap_1()
                        .child(svg_icon(
                            if matches!(row.kind, FileKind::Folder { expanded: true }) {
                                ICON_CHEVRON_DOWN
                            } else {
                                ICON_CHEVRON_RIGHT
                            },
                            16.,
                            hsla(MUTED),
                        ))
                        .child(svg_icon(ICON_FOLDER, 16., hsla(FOLDER_ICON)))
                        .into_any_element()
                } else {
                    file_icon(15.).into_any_element()
                };
                return h_flex()
                    .id("explorer-rename")
                    .test_support()
                    .w_full()
                    .h(px(23.))
                    .items_center()
                    .gap_1()
                    .pl(px(if edit.is_folder { indent } else { indent + 20. }))
                    .pr(px(10.))
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                        cx.stop_propagation();
                        this.cancel_explorer_rename(window, cx);
                        cx.notify();
                    }))
                    .capture_key_down(cx.listener(|this, event: &KeyDownEvent, _window, cx| {
                        let ks = &event.keystroke;
                        if ks.key == "f2"
                            && !ks.modifiers.control
                            && !ks.modifiers.alt
                            && !ks.modifiers.shift
                            && !ks.modifiers.platform
                        {
                            cx.stop_propagation();
                            this.cycle_explorer_rename_selection(cx);
                        }
                    }))
                    .on_action(|_: &RunSelection, _, _| {})
                    .on_action(|_: &SaveFile, _, _| {})
                    .on_action(|_: &CommentLines, _, _| {})
                    .on_action(|_: &UncommentLines, _, _| {})
                    .on_action(|_: &AddSelectionToSnippet, _, _| {})
                    .on_action(|_: &OpenSnippetManager, _, _| {})
                    .child(icon_el)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h(px(22.))
                            .bg(hsla(INPUT_BG))
                            .border_1()
                            .border_color(hsla(if edit.error.is_some() { ERROR_FG } else { ACCENT }))
                            .child(Input::new(&edit.input).xsmall().appearance(false).w_full().h_full()),
                    )
                    .into_any_element();
            }
            if edit.error.is_some() && i == ri + 1 {
                let message = edit.error.clone().unwrap_or_default();
                let tooltip = message.clone();
                return div()
                    .id("explorer-rename-error")
                    .test_support()
                    .w_full()
                    .h(px(23.))
                    .px_2()
                    .bg(hsla(ERROR_BG))
                    .text_color(hsla(ERROR_FG))
                    .text_size(px(12.))
                    .truncate()
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .tooltip(move |w, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(tooltip.clone()).build(w, cx)
                    })
                    .child(message)
                    .into_any_element();
            }
            if edit.error.is_some() && i > ri + 1 {
                i -= 1;
            }
        }
        let row = &self.explorer.rows[i];
        let path = &row.path;
        let is_cut = self.is_explorer_cut(path);
        let indent = (10. + row.depth as f32 * 14.).min(self.sidebar_width - 100.);
        let base = h_flex().w_full().h(px(23.)).pl(px(indent)).pr(px(8.))
            .items_center().gap_1().text_size(px(13.)).text_color(hsla(FG));
        let label = div().min_w_0().truncate().child(file_title(path));
        match row.kind {
            FileKind::Hint(text) => base.pl(px(indent + 20.)).text_color(hsla(MUTED))
                .text_size(px(12.)).child(text).into_any_element(),
            FileKind::Special => {
                let app = cx.entity();
                let target = path.clone();
                let explorer_focus = self.explorer_focus.clone();
                base.id(("special-row", i)).test_support()
                    .pl(px(indent + 20.)).text_color(hsla(MUTED))
                    .when(self.explorer.focused.as_ref() == Some(path), |s| s.bg(hsla(SELECTED_BG)))
                    .child(file_icon(15.).text_color(hsla(MUTED_DIM))).child(label)
                    .child(div().flex_none().text_size(px(11.)).child("链接或不可用"))
                    .context_menu(move |menu, window, cx| {
                        app.update(cx, |this, cx| {
                            this.finish_explorer_create(true, window, cx);
                            this.finish_explorer_rename(true, window, cx);
                            this.on_explorer_focus_row(&target, cx);
                        });
                        let reveal_p = target.clone();
                        let abs_p = target.clone();
                        let rel_p = target.clone();
                        let prop_p = target.clone();
                        menu.action_context(explorer_focus.clone())
                            .item(
                                menu_item(&app, "在文件资源管理器中显示", move |this, _, cx| {
                                    this.reveal_explorer_paths(vec![reveal_p.clone()], cx);
                                })
                                .action(Box::new(ExplorerRevealInOS)),
                            )
                            .separator()
                            .item(
                                menu_item(&app, "复制路径", move |this, _, cx| {
                                    this.copy_explorer_paths(std::slice::from_ref(&abs_p), false, cx);
                                })
                                .action(Box::new(ExplorerCopyPath)),
                            )
                            .item(
                                menu_item(&app, "复制相对路径", move |this, _, cx| {
                                    this.copy_explorer_paths(std::slice::from_ref(&rel_p), true, cx);
                                })
                                .action(Box::new(ExplorerCopyRelativePath)),
                            )
                            .separator()
                            .item(menu_item(&app, "属性", move |this, w, cx| {
                                this.open_file_properties(prop_p.clone(), false, w, cx);
                            }))
                    })
                    .into_any_element()
            }
            FileKind::Folder { expanded } => {
                let app = cx.entity();
                let target = path.clone();
                let explorer_focus = self.explorer_focus.clone();
                base.id(("folder-row", i)).test_support()
                    .cursor_pointer().hover(|s| s.bg(hsla(HOVER_BG)))
                    .when(self.explorer.focused.as_ref() == Some(path), |s| s.bg(hsla(SELECTED_BG)))
                    .when(is_cut, |s| s.opacity(0.55))
                    .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                        cx.stop_propagation();
                        this.on_explorer_click(i, event.modifiers(), window, cx);
                    }))
                    .context_menu(move |menu, window, cx| {
                        let has_clipboard = app.update(cx, |this, cx| {
                            this.finish_explorer_create(true, window, cx);
                            this.finish_explorer_rename(true, window, cx);
                            this.on_explorer_focus_row(&target, cx);
                            this.has_explorer_clipboard()
                        });
                        let reveal_p = target.clone();
                        let cut_p = target.clone();
                        let copy_p = target.clone();
                        let paste_p = target.clone();
                        let abs_p = target.clone();
                        let rel_p = target.clone();
                        let rename_p = target.clone();
                        let del_p = target.clone();
                        let prop_p = target.clone();
                        menu.action_context(explorer_focus.clone())
                            .item(
                                menu_item(&app, "在文件资源管理器中显示", move |this, _, cx| {
                                    this.reveal_explorer_paths(vec![reveal_p.clone()], cx);
                                })
                                .action(Box::new(ExplorerRevealInOS)),
                            )
                            .separator()
                            .item(
                                menu_item(&app, "剪切", move |this, _, cx| {
                                    this.set_explorer_clipboard(vec![cut_p.clone()], true, cx);
                                })
                                .action(Box::new(ExplorerCut)),
                            )
                            .item(
                                menu_item(&app, "复制", move |this, _, cx| {
                                    this.set_explorer_clipboard(vec![copy_p.clone()], false, cx);
                                })
                                .action(Box::new(ExplorerCopy)),
                            )
                            .item(
                                menu_item(&app, "粘贴", move |this, w, cx| {
                                    this.paste_explorer_into(paste_p.clone(), w, cx);
                                })
                                .action(Box::new(ExplorerPaste))
                                .disabled(!has_clipboard),
                            )
                            .separator()
                            .item(
                                menu_item(&app, "复制路径", move |this, _, cx| {
                                    this.copy_explorer_paths(std::slice::from_ref(&abs_p), false, cx);
                                })
                                .action(Box::new(ExplorerCopyPath)),
                            )
                            .item(
                                menu_item(&app, "复制相对路径", move |this, _, cx| {
                                    this.copy_explorer_paths(std::slice::from_ref(&rel_p), true, cx);
                                })
                                .action(Box::new(ExplorerCopyRelativePath)),
                            )
                            .separator()
                            .item(
                                menu_item(&app, "重命名...", move |this, w, cx| {
                                    this.start_explorer_rename(rename_p.clone(), w, cx);
                                })
                                .action(Box::new(ExplorerRename)),
                            )
                            .item(
                                menu_item(&app, "删除", move |this, w, cx| {
                                    this.request_explorer_delete(vec![del_p.clone()], w, cx);
                                })
                                .action(Box::new(ExplorerDelete))
                                .danger(),
                            )
                            .separator()
                            .item(menu_item(&app, "属性", move |this, w, cx| {
                                this.open_file_properties(prop_p.clone(), true, w, cx);
                            }))
                    })
                    .child(svg_icon(if expanded { ICON_CHEVRON_DOWN } else { ICON_CHEVRON_RIGHT }, 16., hsla(MUTED)))
                    .child(svg_icon(ICON_FOLDER, 16., hsla(FOLDER_ICON)))
                    .child(label).into_any_element()
            }
            FileKind::File => {
                let active = self.active_tab().and_then(|t| t.path.as_ref()) == Some(path);
                let running = self.submitted_files.front().and_then(Option::as_ref) == Some(path)
                    || self.pending_run_load.as_ref() == Some(path);
                let issue = if running { None } else { self.run_issues.get(path).copied() };
                let selected = self.explorer.selected.contains(path);
                let app = cx.entity();
                let target = path.clone();
                let explorer_focus = self.explorer_focus.clone();
                // 窄侧栏下为图标、文件名和完整的 WARNING 标记留出空间。
                let padding = (indent + 20.).min(self.sidebar_width - if issue.is_some() { 122. } else { 80. });
                base.id(("file-row", i)).test_support().pl(px(padding))
                    .cursor_pointer()
                    .when(selected || (active && self.explorer.selected.is_empty() && self.explorer.focused.is_none()), |s| s.bg(hsla(SELECTED_BG)))
                    .when(!selected, |s| s.hover(|s| s.bg(hsla(HOVER_BG))))
                    .when(active || selected, |s| s.text_color(hsla(FG_BRIGHT)))
                    .when(is_cut, |s| s.opacity(0.55))
                    .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                        cx.stop_propagation();
                        this.on_explorer_click(i, event.modifiers(), window, cx)
                    }))
                    .child(if is_sas_path(path) { file_icon(15.) } else { file_icon(15.).text_color(hsla(MUTED)) })
                    .child(label.when(issue.is_some(), |s| s.flex_1()))
                    .when_some(issue, |s, issue| {
                        let (id, text, fg, bg) = match issue {
                            RunIssue::Error => ("file-error", "ERROR", ERROR_FG, ERROR_BG),
                            RunIssue::Warning => ("file-warning", "WARNING", WARNING_FG, WARNING_BG),
                        };
                        s.child(div().id((id, i)).test_support().flex_none().whitespace_nowrap()
                            .rounded(px(3.)).px(px(4.)).text_size(px(11.)).font_weight(FontWeight::MEDIUM)
                            .text_color(hsla(fg)).bg(hsla(bg)).child(text))
                    })
                    .when(running, |s| s.child(loading_icon(("file-spinner", i), 14., hsla(INFO_FG))))
                    .context_menu(move |menu, window, cx| {
                        let (count, programs, targets) = app.update(cx, |this, cx| {
                            this.finish_explorer_create(true, window, cx);
                            this.finish_explorer_rename(true, window, cx);
                            this.on_explorer_right_click(&target, cx);
                            let targets = this.explorer_file_menu_targets(&target);
                            let selected = &this.explorer.selected;
                            (
                                selected.len(),
                                selected.iter().filter(|p| is_sas_path(p)).count(),
                                targets,
                            )
                        });
                        let menu = menu.action_context(explorer_focus.clone());
                        let menu = if is_rtf_path(&target) {
                            let path = target.clone();
                            let preview_path = target.clone();
                            let default_path = target.clone();
                            menu.item(menu_item(&app, "打开源码", move |this, w, cx| {
                                this.open_path(path.clone(), w, cx);
                            }))
                            .item(menu_item(&app, "RTF 排版预览与调列宽", move |this, w, cx| {
                                this.open_rtf_preview_tab(
                                    preview_path.clone(),
                                    preview_path.to_string_lossy().into_owned(),
                                    w,
                                    cx,
                                );
                            }))
                            .item(menu_item(&app, "使用默认应用打开", move |this, _, cx| {
                                this.open_explorer_with_default_app(&default_path, cx);
                            }))
                        } else {
                            menu
                        };
                        let menu = if programs > 0 {
                            let label = format!("运行选中的 SAS 程序 ({programs})");
                            menu.item(menu_item(&app, &label, |this, w, cx| this.run_explorer_selected(w, cx)))
                        } else {
                            menu
                        };
                        let reveal_targets = targets.clone();
                        let cut_targets = targets.clone();
                        let copy_targets = targets.clone();
                        let abs_targets = targets.clone();
                        let rel_targets = targets.clone();
                        let rename_target = target.clone();
                        let del_targets = targets;
                        let prop_path = target.clone();
                        menu.item(menu_item(&app, &format!("在选中文件中查找和替换 ({count})"), |this, w, cx| {
                            if !this.search.replacing {
                                this.search.only = Some(this.explorer.selected.clone());
                                this.search.selection = None;
                                this.open_workspace_search(true, w, cx);
                            }
                        }))
                        .separator()
                        .item(
                            menu_item(&app, "在文件资源管理器中显示", move |this, _, cx| {
                                this.reveal_explorer_paths(reveal_targets.clone(), cx);
                            })
                            .action(Box::new(ExplorerRevealInOS)),
                        )
                        .separator()
                        .item(
                            menu_item(&app, "剪切", move |this, _, cx| {
                                this.set_explorer_clipboard(cut_targets.clone(), true, cx);
                            })
                            .action(Box::new(ExplorerCut)),
                        )
                        .item(
                            menu_item(&app, "复制", move |this, _, cx| {
                                this.set_explorer_clipboard(copy_targets.clone(), false, cx);
                            })
                            .action(Box::new(ExplorerCopy)),
                        )
                        .separator()
                        .item(
                            menu_item(&app, "复制路径", move |this, _, cx| {
                                this.copy_explorer_paths(&abs_targets, false, cx);
                            })
                            .action(Box::new(ExplorerCopyPath)),
                        )
                        .item(
                            menu_item(&app, "复制相对路径", move |this, _, cx| {
                                this.copy_explorer_paths(&rel_targets, true, cx);
                            })
                            .action(Box::new(ExplorerCopyRelativePath)),
                        )
                        .separator()
                        .item(
                            menu_item(&app, "重命名...", move |this, w, cx| {
                                this.start_explorer_rename(rename_target.clone(), w, cx);
                            })
                            .action(Box::new(ExplorerRename)),
                        )
                        .item(
                            menu_item(&app, "删除", move |this, w, cx| {
                                this.request_explorer_delete(del_targets.clone(), w, cx);
                            })
                            .action(Box::new(ExplorerDelete))
                            .danger(),
                        )
                        .separator()
                        .item(menu_item(&app, "属性", move |this, w, cx| {
                            this.open_file_properties(prop_path.clone(), false, w, cx);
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
            div().into_any_element()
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
                .child(h_flex().group("explorer-heading").h(px(24.)).flex_none().items_center()
                    .hover(|s| s.bg(hsla(HOVER_BG)))
                    .child({
                        let root_menu_app = entity.clone();
                        let root_path = self.workspace_dir.clone();
                        let explorer_focus = self.explorer_focus.clone();
                        h_flex().id("explorer-root").test_support().flex_1().min_w_0().h_full()
                            .pl_2().pr_1().gap_1().items_center().cursor_pointer()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.cancel_explorer_create(window, cx);
                                this.cancel_explorer_rename(window, cx);
                                this.explorer.focused = None;
                                this.explorer.collapsed = !this.explorer.collapsed;
                                this.explorer_focus.focus(window, cx);
                                this.persist_explorer_state();
                                cx.notify();
                            }))
                            .context_menu(move |menu, window, cx| {
                                let has_clipboard = root_menu_app.update(cx, |this, cx| {
                                    this.finish_explorer_create(true, window, cx);
                                    this.finish_explorer_rename(true, window, cx);
                                    this.has_explorer_clipboard()
                                });
                                let reveal_p = root_path.clone();
                                let paste_p = root_path.clone();
                                let abs_p = root_path.clone();
                                let rel_p = root_path.clone();
                                let prop_p = root_path.clone();
                                menu.action_context(explorer_focus.clone())
                                    .item(
                                        menu_item(&root_menu_app, "在文件资源管理器中显示", move |this, _, cx| {
                                            this.reveal_explorer_paths(vec![reveal_p.clone()], cx);
                                        })
                                        .action(Box::new(ExplorerRevealInOS)),
                                    )
                                    .separator()
                                    .item(
                                        menu_item(&root_menu_app, "粘贴", move |this, w, cx| {
                                            this.paste_explorer_into(paste_p.clone(), w, cx);
                                        })
                                        .action(Box::new(ExplorerPaste))
                                        .disabled(!has_clipboard),
                                    )
                                    .separator()
                                    .item(
                                        menu_item(&root_menu_app, "复制路径", move |this, _, cx| {
                                            this.copy_explorer_paths(std::slice::from_ref(&abs_p), false, cx);
                                        })
                                        .action(Box::new(ExplorerCopyPath)),
                                    )
                                    .item(
                                        menu_item(&root_menu_app, "复制相对路径", move |this, _, cx| {
                                            this.copy_explorer_paths(std::slice::from_ref(&rel_p), true, cx);
                                        })
                                        .action(Box::new(ExplorerCopyRelativePath)),
                                    )
                                    .separator()
                                    .item(menu_item(&root_menu_app, "属性", move |this, w, cx| {
                                        this.open_file_properties(prop_p.clone(), true, w, cx);
                                    }))
                            })
                            .child(svg_icon(if collapsed { ICON_CHEVRON_RIGHT } else { ICON_CHEVRON_DOWN }, 16., hsla(FG)))
                            .child(div().min_w_0().truncate().text_size(px(12.5))
                                .font_weight(FontWeight::SEMIBOLD).text_color(hsla(FG)).child(ws_name))
                    })
                    .child(self.render_explorer_actions(cx)))
                .when(!collapsed, |tree| {
                    let list = uniform_list(
                        "explorer-tree",
                        self.explorer.rows.len() + self.explorer.extra_rows(),
                        cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                            range.map(|i| this.render_file_row(i, cx)).collect::<Vec<_>>()
                        }),
                    ).track_scroll(&self.explorer.scroll).h_full();
                    let body_menu_app = entity.clone();
                    let body_root = self.workspace_dir.clone();
                    let body_focus = self.explorer_focus.clone();
                    tree.child(div().id("explorer-body").test_support().relative().flex_1().min_h_0().overflow_hidden()
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.finish_explorer_create(true, window, cx);
                            this.finish_explorer_rename(true, window, cx);
                            this.explorer.focused = None;
                            this.explorer.selected.clear();
                            this.explorer.anchor = None;
                            this.explorer_focus.focus(window, cx);
                            cx.notify();
                        }))
                        .context_menu(move |menu, window, cx| {
                            let has_clipboard = body_menu_app.update(cx, |this, cx| {
                                this.finish_explorer_create(true, window, cx);
                                this.finish_explorer_rename(true, window, cx);
                                this.has_explorer_clipboard()
                            });
                            let reveal_p = body_root.clone();
                            let paste_p = body_root.clone();
                            let prop_p = body_root.clone();
                            menu.action_context(body_focus.clone())
                                .item(
                                    menu_item(&body_menu_app, "在文件资源管理器中显示", move |this, _, cx| {
                                        this.reveal_explorer_paths(vec![reveal_p.clone()], cx);
                                    })
                                    .action(Box::new(ExplorerRevealInOS)),
                                )
                                .separator()
                                .item(
                                    menu_item(&body_menu_app, "粘贴", move |this, w, cx| {
                                        this.paste_explorer_into(paste_p.clone(), w, cx);
                                    })
                                    .action(Box::new(ExplorerPaste))
                                    .disabled(!has_clipboard),
                                )
                                .separator()
                                .item(menu_item(&body_menu_app, "属性", move |this, w, cx| {
                                    this.open_file_properties(prop_p.clone(), true, w, cx);
                                }))
                        })
                        .child(list)
                        .child(div().absolute().top_0().right_0().bottom_0().w(Scrollbar::width())
                            .child(Scrollbar::vertical(&self.explorer.scroll).viewport_from_layout())))
                });
            let libraries_section = v_flex()
                .id("libraries-section").test_support()
                .relative()
                .h(px(self.libraries_height))
                .min_h(px(SIDEBAR_SECTION_MIN_HEIGHT))
                .child(
                    h_flex()
                        .h(px(29.))
                        .border_t_1()
                        .border_color(hsla(BORDER))
                        .px_2()
                        .flex_none()
                        .items_center()
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(11.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(hsla(FG))
                                .child("库 (Libraries)"),
                        )
                        .child(div().flex_1())
                        .when(self.resetting_libraries && !self.libraries.is_empty(), |s| {
                            s.child(div().text_size(px(11.)).text_color(hsla(MUTED)).child("重置中"))
                        })
                        .when(!self.resetting_libraries && self.refreshing_libraries && !self.libraries.is_empty(), |s| {
                            s.child(div().text_size(px(11.)).text_color(hsla(MUTED)).child("刷新中"))
                        })
                        .when(!self.resetting_libraries && !self.refreshing_libraries && self.library_error.is_some() && !self.libraries.is_empty(), |s| {
                            s.child(div().text_size(px(11.)).text_color(hsla(WARNING_FG)).child("未更新"))
                        })
                        .child(
                            Button::new("libraries-diff")
                                .xsmall()
                                .ghost()
                                .label("QC对比")
                                .tooltip("选择两个数据集进行差异对比")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_diff_tab(None, window, cx);
                                })),
                        )
                        .child(
                            Button::new("libraries-reset")
                                .xsmall()
                                .ghost()
                                .label("重置")
                                .tooltip("清除自定义逻辑库并清空 WORK")
                                .disabled(
                                    self.refreshing_libraries
                                        || self.resetting_libraries
                                        || self.status != EngineStatus::Ready,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.reset_libraries(false, cx);
                                })),
                        )
                        .child(Button::new("libraries-refresh").xsmall().ghost()
                            .icon(svg_icon(ICON_REFRESH, 15., hsla(FG)))
                            .tooltip(self.library_error.clone().unwrap_or_else(|| "刷新逻辑库".into()))
                            .disabled(
                                self.refreshing_libraries
                                    || self.resetting_libraries
                                    || self.status != EngineStatus::Ready,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                match this.engine.refresh_libraries() {
                                    Ok(()) => this.refreshing_libraries = true,
                                    Err(e) => this.apply_libraries(Err(e), cx),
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
                )
                .child(
                    resize_sash(
                        "sash-libraries", "sash-libraries", SashAxis::Horizontal, true,
                        self.active_resize == Some(ResizeDrag::LibrariesHeight),
                        ResizeDrag::LibrariesHeight, entity,
                    )
                    .test_support().absolute().top_0().left_0()
                    .capture_any_mouse_down(|_, window, _| window.prevent_default()),
                );
            v_flex()
                .size_full()
                .on_drag_move(cx.listener(|this, event: &DragMoveEvent<ResizeDrag>, _, cx| {
                    if *event.drag(cx) == ResizeDrag::LibrariesHeight {
                        this.on_resize_drag(&ResizeDrag::LibrariesHeight, event, cx);
                    }
                }))
                .child(
                    div()
                        .id("explorer-section").test_support()
                        .key_context("Explorer")
                        .track_focus(&self.explorer_focus)
                        .on_action(cx.listener(|this, _: &ExplorerRevealInOS, _, cx| {
                            let targets = this.explorer_keyboard_targets(true, true);
                            this.reveal_explorer_paths(targets, cx);
                        }))
                        .on_action(cx.listener(|this, _: &ExplorerCut, _, cx| {
                            let targets = this.explorer_keyboard_targets(false, false);
                            this.set_explorer_clipboard(targets, true, cx);
                        }))
                        .on_action(cx.listener(|this, _: &ExplorerCopy, _, cx| {
                            let targets = this.explorer_keyboard_targets(false, false);
                            this.set_explorer_clipboard(targets, false, cx);
                        }))
                        .on_action(cx.listener(|this, _: &ExplorerPaste, window, cx| {
                            let dest = this.explorer_paste_destination_for_keyboard();
                            this.paste_explorer_into(dest, window, cx);
                        }))
                        .on_action(cx.listener(|this, _: &ExplorerCopyPath, _, cx| {
                            let targets = this.explorer_keyboard_targets(true, true);
                            this.copy_explorer_paths(&targets, false, cx);
                        }))
                        .on_action(cx.listener(|this, _: &ExplorerCopyRelativePath, _, cx| {
                            let targets = this.explorer_keyboard_targets(true, true);
                            this.copy_explorer_paths(&targets, true, cx);
                        }))
                        .on_action(cx.listener(|this, _: &ExplorerRename, window, cx| {
                            if let Some(target) = this.explorer_keyboard_targets(false, false).into_iter().next() {
                                this.start_explorer_rename(target, window, cx);
                            }
                        }))
                        .on_action(cx.listener(|this, _: &ExplorerDelete, window, cx| {
                            let targets = this.explorer_keyboard_targets(false, true);
                            this.request_explorer_delete(targets, window, cx);
                        }))
                        .flex_1()
                        .min_h(px(SIDEBAR_SECTION_MIN_HEIGHT))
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
            let is_diff = tab.is_diff();
            let is_rtf_preview = tab.is_rtf_preview();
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
                    .when(selected && !is_active_group, |s| s.bg(hsla(HOVER_BG)))
                    .when(!selected, |s| s.hover(|s| s.bg(hsla(TAB_HOVER_BG))))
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
                    .child(if is_rtf_preview {
                        svg_icon(crate::components::ICON_COLUMNS, 14., hsla(INFO_FG))
                    } else if is_dataset || is_diff {
                        dataset_icon(15.)
                    } else {
                        file_icon(15.)
                    })
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(hsla(if active {
                                TAB_ACTIVE_FG
                            } else if selected {
                                FG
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
                            .hover(|s| s.bg(hsla(INPUT_HOVER)))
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
            let running = self.status == EngineStatus::Running;
            let run_btn = {
                let app = entity.clone();
                icon_action(
                    format!("tab-bar-run-{gid}"),
                    svg_icon(ICON_PLAY, 16., hsla(SUCCESS_FG)),
                    26.,
                    15.,
                    hsla(SUCCESS_FG),
                    hsla(HOVER_BG),
                    move |_, window, cx| app.update(cx, |this, cx| this.run_selection(window, cx)),
                ).test_support()
            };
            let debug_btn = {
                let app = entity.clone();
                icon_action(
                    format!("tab-bar-debug-{gid}"),
                    svg_icon(ICON_DEBUG, 16., hsla(SUCCESS_FG)),
                    26.,
                    16.,
                    hsla(SUCCESS_FG),
                    hsla(HOVER_BG),
                    move |_, _, cx| app.update(cx, |this, cx| this.submit_selection(true, cx)),
                ).test_support().tooltip(|w, cx| {
                    gpui_kit::component::tooltip::Tooltip::new("调试运行：忽略 PROC PRINTTO 的 LOG= 重定向").build(w, cx)
                })
            };
            let stop_btn = {
                let app = entity.clone();
                icon_action(
                    format!("tab-bar-stop-{gid}"),
                    svg_icon(ICON_STOP_ROUNDED, 16., hsla(ERROR_FG)),
                    26.,
                    15.,
                    hsla(ERROR_FG),
                    hsla(HOVER_BG),
                    move |_, window, cx| app.update(cx, |this, cx| this.cancel_run(window, cx)),
                ).test_support()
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
                .item(menu_item(&e, "SAS 日志", |this, window, cx| {
                    this.bottom_tab = BottomTab::Log;
                    this.panel_visible = true;
                    this.log_focus.focus(window, cx);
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
                    .when(running, |s| s.child(stop_btn))
                    .when(!running && can_run, |s| s.child(run_btn).child(debug_btn))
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
            .when(is_current, |s| s.bg(hsla(ERROR_BG)))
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
                                        ERROR_FG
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
                                        .bg(hsla(ERROR_FG))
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
                                .text_color(hsla(if !exists { ERROR_FG } else { MUTED_DIM }))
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
                    .bg(hsla(ERROR_BG))
                    .border_1()
                    .border_color(hsla(ERROR_FG))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(hsla(ERROR_FG))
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
                            .bg(hsla(ERROR_BG))
                            .cursor_pointer()
                            .hover(|s| s.bg(hsla(INPUT_HOVER)))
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
                            s.bg(hsla(ACCENT)).text_color(hsla(ON_ACCENT))
                        })
                        .when(!selected, |s| {
                            s.bg(hsla(INPUT_BG))
                                .text_color(hsla(MUTED))
                                .hover(|s| s.bg(hsla(INPUT_HOVER)))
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
                .bg(hsla(INFO_BG))
                .border_1()
                .border_color(hsla(INFO_FG))
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(hsla(LINK))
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
                .bg(hsla(ERROR_BG))
                .border_1()
                .border_color(hsla(ERROR_FG))
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(hsla(ERROR_FG))
                        .child(short),
                )
                .when(error_from_engine, |this| {
                    this.child(
                        div()
                            .text_size(px(10.5))
                            .text_color(hsla(ERROR_FG))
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
            .bg(black().opacity(0.45))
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
                    .bg(hsla(SURFACE))
                    .border_1()
                    .border_color(hsla(STRONG_BORDER))
                    .on_action(cx.listener(Self::on_escape))
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(svg_icon(ICON_SETTINGS, 16., hsla(DATASET_ICON)))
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
                h_flex()
                    .id("iom-slow-disk-toggle")
                    .gap_2()
                    .items_center()
                    .px(px(6.))
                    .py(px(4.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .hover(|s| s.bg(hsla(HOVER_BG)))
                    .on_click({
                        let app = entity.clone();
                        move |_, _, cx| {
                            app.update(cx, |this, cx| {
                                this.iom_slow_disk_accel = !this.iom_slow_disk_accel;
                                cx.notify();
                            });
                        }
                    })
                    .child(
                        div()
                            .size(px(14.))
                            .flex_none()
                            .rounded(px(3.))
                            .border_1()
                            .border_color(hsla(if self.iom_slow_disk_accel { INFO_FG } else { STRONG_BORDER }))
                            .bg(hsla(if self.iom_slow_disk_accel { INFO_BG } else { INPUT_BG }))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(10.))
                            .text_color(hsla(INFO_FG))
                            .child(if self.iom_slow_disk_accel { "✓" } else { "" }),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(hsla(FG))
                            .child("慢盘 I/O 加速（自动启用 bufsize=64k bufno=20 大缓冲）"),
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
            .bg(black().opacity(0.45))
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
                    .bg(hsla(SURFACE))
                    .border_1()
                    .border_color(hsla(STRONG_BORDER))
                    .on_action(cx.listener(Self::on_escape))
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(svg_icon(ICON_PROJECT, 16., hsla(FOLDER_ICON)))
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

    fn render_theme_picker(&self, picker: &ThemePicker, cx: &Context<Self>) -> AnyElement {
        let saved = ColorTheme::lookup(&self.project_settings.color_theme);
        let mut list = v_flex().gap_0p5();
        let mut group = "";
        for choice in picker.matches(cx) {
            if group != choice.group {
                group = choice.group;
                list = list.child(div().px_2().pt_1().text_size(px(11.)).text_color(hsla(MUTED)).child(group));
            }
            let palette = choice.resolve(self.appearance);
            let selected = Some(choice) == picker.selected;
            list = list.child(
                h_flex().id(choice.id).test_support().h(px(29.)).items_center().gap_2().px_2()
                    .rounded(px(4.)).cursor_pointer().border_1().border_color(transparent_black())
                    .when(selected, |s| s.bg(hsla(SELECTED_BG)).border_color(hsla(ACCENT)))
                    .on_mouse_move(cx.listener(move |this, _, _, cx| this.preview_theme(Some(choice), cx)))
                    .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.preview_theme(Some(choice), cx);
                        this.confirm_theme(window, cx);
                    }))
                    .child(div().flex_1().text_color(hsla(FG_BRIGHT)).child(choice.id))
                    .when(choice == saved, |s| s.child(div().text_size(px(12.)).text_color(hsla(MUTED)).child("当前")))
                    .child(h_flex().gap_0p5().children([EDITOR_BG, FG, ACCENT, SUCCESS_FG, ERROR_FG].map(|color| {
                        div().size(px(13.)).rounded(px(2.)).bg(color.color(palette))
                    }))),
            );
        }
        if picker.selected.is_none() {
            list = list.child(div().p_2().text_color(hsla(MUTED)).child("没有匹配的颜色主题"));
        }
        div().id("theme-backdrop").absolute().top_0().left_0().size_full().occlude()
            .child(v_flex().id("theme-dialog").test_support().absolute().top(px(42.)).left(relative(0.5))
                .ml(px(-230.)).w(px(460.)).gap_1().p_2().rounded(px(8.)).shadow_lg()
                .bg(hsla(SURFACE)).border_1().border_color(hsla(STRONG_BORDER)).text_size(px(13.))
                .on_mouse_down_out(cx.listener(|this, _, window, cx| {
                    window.prevent_default();
                    cx.stop_propagation();
                    this.close_theme_picker(window, cx);
                }))
                .capture_action(cx.listener(|this, _: &input::MoveUp, _, cx| this.step_theme(true, cx)))
                .capture_action(cx.listener(|this, _: &input::MoveDown, _, cx| this.step_theme(false, cx)))
                .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                    cx.stop_propagation();
                    this.close_theme_picker(window, cx);
                }))
                .on_action(cx.listener(|this, _: &input::IndentInline, _, cx| this.step_theme(false, cx)))
                .on_action(cx.listener(|this, _: &input::OutdentInline, _, cx| this.step_theme(true, cx)))
                // 输入框仍可剪切、粘贴和撤销，但不能操作背后的文件和工作台。
                .on_action(|_: &RunSelection, _, _| {})
                .on_action(|_: &SaveFile, _, _| {})
                .on_action(|_: &CommentLines, _, _| {})
                .on_action(|_: &UncommentLines, _, _| {})
                .on_action(|_: &AddSelectionToSnippet, _, _| {})
                .on_action(|_: &OpenSnippetManager, _, _| {})
                .on_action(|_: &NewFile, _, _| {})
                .on_action(|_: &OpenFile, _, _| {})
                .on_action(|_: &GoToLine, _, _| {})
                .on_action(|_: &EditorFind, _, _| {})
                .on_action(|_: &EditorReplace, _, _| {})
                .on_action(|_: &input::Search, _, _| {})
                .on_action(|_: &input::Replace, _, _| {})
                .on_action(|_: &WorkspaceFind, _, _| {})
                .on_action(|_: &WorkspaceReplace, _, _| {})
                .child(h_flex().items_center().px_1().pb_1()
                    .child(div().flex_1().font_weight(FontWeight::SEMIBOLD).child("颜色主题"))
                    .child(div().text_size(px(12.)).text_color(hsla(MUTED)).child("↑ ↓ 预览    Enter 确认    Esc 还原")))
                .child(Input::new(&picker.input).small())
                .child(list)
                .when_some(picker.error.clone(), |s, error| s.child(div().p_1().text_color(hsla(ERROR_FG)).child(error)))
            ).into_any_element()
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
                            ERROR_FG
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
                        .bg(hsla(INPUT_BG))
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
                        .text_color(hsla(if exists { MUTED } else { ERROR_FG }))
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
            .bg(black().opacity(0.4))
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
                    .bg(hsla(SURFACE))
                    .border_1()
                    .border_color(hsla(STRONG_BORDER))
                    .on_action(cx.listener(Self::on_escape))
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(svg_icon(ICON_PROJECT, 16., hsla(FOLDER_ICON)))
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
                    .text_color(hsla(MUTED_DIM))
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
                s.drag_over::<ExternalPaths>(|s, _, _, _| s.bg(hsla(INFO_BG)))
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
            black().opacity(0.)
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
                        this.sync_output_scope_to_active_tab();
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

    // 贴右并预留一行高度，避免遮住第一条匹配；窄侧栏中只压缩输入区。
    fn render_find(&self, cx: &Context<Self>) -> impl IntoElement {
        let panel = &self.find;
        let results = &panel.results;
        let editor = matches!(panel.target, Some(FindTarget::Editor(_)));
        let empty = results.hits.is_empty();
        let count = if results.error.is_some() {
            "正则错误".to_string()
        } else if panel.query.text.is_empty() {
            String::new()
        } else if empty {
            "无结果".to_string()
        } else {
            format!("{}/{}{}", results.current + 1, results.hits.len(), if results.limited { "+" } else { "" })
        };
        let button = |id: &'static str, title: &'static str| {
            Button::new(id).ghost().compact().xsmall().w(px(22.)).h(px(22.)).tooltip(title)
        };
        let option = |id, title, active, toggle: fn(&mut search::Query)| {
            button(id, title).selected(active).toggled(active)
                .on_click(cx.listener(move |this, _, w, cx| {
                    toggle(&mut this.find.query);
                    this.refresh_find(true, cx);
                    this.find.input.update(cx, |state, cx| state.focus(w, cx));
                }))
        };
        let options = h_flex().flex_none()
            .child(option("find-case", "区分大小写", panel.query.match_case, |q| q.match_case = !q.match_case)
                .icon(IconName::CaseSensitive))
            .child(option("find-word", "全字匹配", panel.query.whole_word, |q| q.whole_word = !q.whole_word)
                .icon(IconName::WholeWord))
            .child(option("find-regex", "使用正则表达式", panel.query.regex, |q| q.regex = !q.regex).label(".*"));
        let navigation = |previous| {
            let (id, icon, title) = if previous {
                ("find-previous", IconName::ArrowUp, "上一个 (Shift+Enter)")
            } else {
                ("find-next", IconName::ArrowDown, "下一个 (Enter)")
            };
            button(id, title).icon(icon).disabled(empty).on_click(cx.listener(move |this, _, w, cx| {
                this.step_find(previous, cx);
                this.find.input.update(cx, |state, cx| state.focus(w, cx));
            }))
        };
        let row = h_flex().w_full().items_center().gap(px(2.))
            .when(editor, |row| row.child(
                button("find-toggle", "展开或收起替换 (Ctrl+H)")
                    .icon(svg_icon(if panel.replace_mode { ICON_CHEVRON_DOWN } else { ICON_CHEVRON_RIGHT }, 14., hsla(FG)))
                    .on_click(cx.listener(|this, _, w, cx| {
                        this.find.replace_mode = !this.find.replace_mode;
                        this.focus_find_input(this.find.replace_mode, w, cx);
                        cx.notify();
                    })),
            ))
            .child(div().flex_1().min_w_0().child(
                Input::new(&panel.input).small().w_full().suffix(options),
            ))
            .child(div().flex_none().min_w(px(48.)).px_1().text_center().text_size(px(11.5))
                .text_color(hsla(if empty { ERROR_FG } else { FG })).child(count))
            .child(navigation(true)).child(navigation(false))
            .child(button("find-close", "关闭 (Esc)").icon(IconName::Close)
                .on_click(cx.listener(|this, _, w, cx| this.close_find(w, cx))));
        let sash = resize_sash(
            "find-resize", "find-resize", SashAxis::Vertical, true,
            self.active_resize == Some(ResizeDrag::FindWidth), ResizeDrag::FindWidth, &cx.entity(),
        )
        .test_support().absolute().left_0().top_0()
        .capture_any_mouse_down(|_, window, _| window.prevent_default());
        let widget = v_flex().id("find-widget").test_support().relative().w_full().max_w(px(panel.width)).min_w_0()
            .p(px(4.)).pl(px(7.)).gap(px(3.)).rounded_b(px(5.)).bg(hsla(SURFACE))
            .border_1().border_color(hsla(STRONG_BORDER)).shadow_md()
            .on_action(cx.listener(|this, _: &Escape, w, cx| this.close_find(w, cx)))
            .on_action(cx.listener(|this, _: &input::IndentInline, w, cx| this.cycle_find_focus(w, cx)))
            .on_action(cx.listener(|this, _: &input::OutdentInline, w, cx| this.cycle_find_focus(w, cx)))
            .child(row)
            .when(editor && panel.replace_mode, |widget| widget.child(
                h_flex().w_full().pl(px(24.)).gap_1()
                    .child(div().flex_1().min_w_0().child(Input::new(&panel.replacement).small().w_full()))
                    .child(Button::new("replace-next").ghost().xsmall().label("替换").disabled(empty)
                        .tooltip("替换当前项 (Enter)")
                        .on_click(cx.listener(|this, _, w, cx| this.replace_find(ReplaceTarget::Current, w, cx))))
                    .child(Button::new("replace-all").ghost().xsmall().label("全部替换")
                        .disabled(empty || results.limited).tooltip("全部替换 (Ctrl+Enter)")
                        .on_click(cx.listener(|this, _, w, cx| this.replace_find(ReplaceTarget::All, w, cx)))),
            ))
            .when(editor, |widget| {
                let sas = self.active_tab().is_some_and(Tab::is_sas);
                let scope = panel.scope;
                let app = cx.entity();
                widget.when(sas || panel.replace_mode, |widget| widget.child(
                    h_flex().w_full().pl(px(24.)).items_center().gap_1()
                        .when(sas, |row| row
                            .child(div().text_size(px(12.)).text_color(hsla(MUTED)).child("查找范围"))
                            .child(Button::new("find-scope").xsmall().label(scope.label()).dropdown_caret(true)
                                .dropdown_menu(move |mut menu, _, _| {
                                    for choice in [FindScope::All, FindScope::Code, FindScope::Comments] {
                                        menu = menu.item(menu_item(&app, choice.label(), move |this, _, cx| {
                                            this.find.scope = choice;
                                            this.refresh_find(true, cx);
                                        }).checked(scope == choice));
                                    }
                                    menu
                                })))
                        .child(div().flex_1())
                        .when(panel.replace_mode, |row| row.child(
                            Button::new("replace-selection").ghost().xsmall().label("选区内替换")
                                .disabled(results.limited || panel.selection_hits().is_empty())
                                .tooltip("仅替换手动选区内的所有匹配项")
                                .on_click(cx.listener(|this, _, w, cx| this.replace_find(ReplaceTarget::Selection, w, cx))),
                        )),
                ))
            })
            .when_some(results.error.clone(), |widget, error| widget.child(
                div().px_1().text_size(px(11.)).text_color(hsla(ERROR_FG)).truncate().child(error),
            ));
        // 以当前编辑器分组或日志面板为边界，而不是整个工作区。
        h_flex().flex_none().w_full().justify_end().pr(px(FIND_RIGHT_MARGIN))
            .on_drag_move(cx.listener(|this, event: &DragMoveEvent<ResizeDrag>, _, cx| {
                if *event.drag(cx) == ResizeDrag::FindWidth {
                    this.on_resize_drag(&ResizeDrag::FindWidth, event, cx);
                }
            }))
            .child(widget.child(sash))
    }

    fn cycle_find_focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        let replace = self.find.replace_mode && self.find.input.read(cx).focus_handle(cx).is_focused(window);
        self.focus_find_input(replace, window, cx);
    }

    fn render_log_goto(&self, cx: &Context<Self>) -> impl IntoElement {
        let raw = self.goto_input.read(cx).value();
        let rows = self.log_lines.len();
        let target = self.log_goto_point(&raw);
        let invalid = !raw.is_empty() && target.is_none();
        let hint = if rows == 0 {
            "暂无日志".to_string()
        } else if target.is_some_and(|p| self.log_index.position(p.row).is_none()) {
            "回车取消筛选并跳转".to_string()
        } else {
            format!("日志行 1–{rows}")
        };
        h_flex().flex_none().w_full().justify_end().pr(px(6.)).child(
            h_flex().id("log-goto").test_support().w_full().max_w(px(360.)).min_w_0()
                .gap_1().p(px(4.)).rounded_b(px(5.)).bg(hsla(SURFACE)).border_1()
                .border_color(hsla(if invalid { ERROR_FG } else { STRONG_BORDER }))
                .on_action(cx.listener(|this, _: &Escape, w, cx| this.close_goto(w, cx)))
                .child(div().flex_none().px_1().text_size(px(12.)).child(hint)
                    .text_color(hsla(if invalid { ERROR_FG } else { FG })))
                .child(div().flex_1().min_w_0().child(Input::new(&self.goto_input).small().w_full()))
                .child(Button::new("close-log-goto").ghost().xsmall().compact().icon(IconName::Close)
                    .tooltip("取消跳转 (Esc)")
                    .on_click(cx.listener(|this, _, w, cx| this.close_goto(w, cx)))),
        )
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
            TabContent::Diff(view) => {
                return view.clone().into_any_element();
            }
            TabContent::RtfPreview(view) => {
                return view.clone().into_any_element();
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
                    .text_color(hsla(MUTED))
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
            .with_line_number_color(hsla(LINE_NUMBER))
            .with_active_line_number_color(hsla(FG));

        let pane = v_flex()
            .size_full()
            .bg(hsla(EDITOR_BG))
            .child(crumbs)
            .when(is_active_group && self.find.target == Some(FindTarget::Editor(editor.entity_id())), |pane| {
                pane.child(self.render_find(cx))
            })
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .overflow_hidden()
                    .capture_action(cx.listener({
                        let editor = editor.clone();
                        move |this, _: &input::IndentInline, window, cx| {
                            if this.try_expand_snippet_in_editor(&editor, window, cx) {
                                cx.stop_propagation();
                            }
                        }
                    }))
                    .child(
                        Editor::new(editor)
                            .bordered(false)
                            .appearance(true)
                            .h(relative(1.0))
                            .gutter_style(gutter)
                            .context_menu({
                                let editor = editor.clone();
                                move |menu, _, cx| {
                                    let state = editor.read(cx);
                                    let caps = state.context_menu_capabilities();
                                    let has_selection = !state.selected_range().is_empty();
                                    input::default_context_menu(menu, caps)
                                        .separator()
                                        .menu_with_disabled(
                                            "添加到代码片段…",
                                            !has_selection,
                                            Box::new(AddSelectionToSnippet),
                                        )
                                        .menu("管理代码片段…", Box::new(OpenSnippetManager))
                                }
                            }),
                    ),
            );

        if !(matches!(self.goto_target, Some(FindTarget::Editor(_))) && is_active_group) {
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
            .bg(hsla(SURFACE))
            .border_1()
            .border_color(hsla(STRONG_BORDER))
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
                    .text_color(hsla(MUTED))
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
                            .text_color(hsla(MUTED))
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
            .bg(hsla(CHROME_BG))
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
                        .text_color(hsla(WARNING_FG))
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
                        .text_color(hsla(ERROR_FG))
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

    // ---------- 日志筛选与选区 ----------
    fn toggle_log_filter(&mut self, kind: LogFilter, window: &mut Window, cx: &mut Context<Self>) {
        self.bottom_tab = BottomTab::Log;
        self.cancel_goto();
        self.log_index.filter = (self.log_index.filter != Some(kind)).then_some(kind);
        self.log_scroll = UniformListScrollHandle::new();
        self.log_jump = None;
        let start = self.log_start();
        self.log_selection = LogSelection { anchor: start, head: start, ..Default::default() };
        if self.find.target == Some(FindTarget::Log) {
            self.refresh_find(true, cx);
        }
        self.log_focus.focus(window, cx);
        cx.notify();
    }

    fn log_gutter(&self) -> f32 {
        if self.log_index.filter.is_some() || self.log_jump.is_some()
            || self.goto_target == Some(FindTarget::Log) || self.find.target == Some(FindTarget::Log)
        {
            let digits = self.log_lines.len().max(1).ilog10() + 1;
            12. + digits.max(3) as f32 * 8.
        } else { 0. }
    }

    fn active_log_point(&self) -> Option<LogPoint> {
        if self.find.target == Some(FindTarget::Log) {
            self.find.results.active().map(|h| LogPoint { row: h.line, byte: h.range.start })
        } else {
            self.log_preview.or(self.log_jump)
        }
    }

    fn log_layout(text: &str, window: &Window, cx: &App) -> ShapedLine {
        let run = TextRun {
            len: text.len(),
            font: font(cx.theme().mono_font_family.clone()),
            ..Default::default()
        };
        window.text_system().shape_line(text.to_owned().into(), px(LOG_FONT_SIZE), &[run], None)
    }

    // 超长行在未手动横向滚动时只平移当前命中所在行，命中测试使用同一个偏移，不截断原始日志。
    fn log_shift(&self, row: usize, window: &Window, cx: &App) -> Pixels {
        let scroll = &self.log_scroll.0.borrow().base_handle;
        let scroll_left = (-scroll.offset().x).clamp(px(0.), scroll.max_offset().x.max(px(0.)));
        if scroll_left > px(0.) {
            return px(0.);
        }
        let Some(point) = self.active_log_point().filter(|p| p.row == row && p.byte > 0) else { return px(0.) };
        let width = scroll.bounds().size.width
            - px(2. * LOG_PADDING + self.log_gutter()) - Scrollbar::width();
        let layout = Self::log_layout(&self.log_lines[row].text, window, cx);
        let start = layout.x_for_index(point.byte);
        let end = if self.find.target == Some(FindTarget::Log) {
            layout.x_for_index(self.find.results.active().unwrap().range.end)
        } else { start + px(12.) };
        if end > width { (start - width * 0.25).max(px(0.)) } else { px(0.) }
    }

    fn log_point(&self, pos: Point<Pixels>, window: &Window, cx: &App) -> LogPoint {
        let scroll = &self.log_scroll.0.borrow().base_handle;
        let bounds = scroll.bounds();
        // 滚轮已修改 offset，但列表要到下一次布局才会限制滚动范围。
        let top = (-scroll.offset().y).clamp(px(0.), scroll.max_offset().y.max(px(0.)));
        let left = (-scroll.offset().x).clamp(px(0.), scroll.max_offset().x.max(px(0.)));
        let y = (pos.y - bounds.top()).clamp(px(0.), (bounds.size.height - px(0.1)).max(px(0.)));
        let position = (f32::from(top + y) / LOG_ROW_HEIGHT).floor() as usize;
        let Some(row) = self.log_index.row(position) else { return self.log_end() };
        let line = &self.log_lines[row];
        let x = pos.x - bounds.left() + left - px(LOG_PADDING + self.log_gutter());
        // 拖出上下边缘时优先选到行首或行尾，不受左右内边距影响。
        let byte = if pos.y < bounds.top() {
            0
        } else if pos.y >= bounds.bottom() || pos.x >= bounds.right() {
            line.text.len()
        } else if x <= px(0.) || line.text.is_empty() {
            0
        } else {
            // 与可见行使用同一字体排版，不能用固定列宽推算中文的字节偏移。
            let layout = Self::log_layout(&line.text, window, cx);
            let x = x + self.log_shift(row, window, cx);
            line.text.floor_char_boundary(layout.closest_index_for_x(x))
        };
        LogPoint { row, byte }
    }

    fn log_start(&self) -> LogPoint {
        LogPoint { row: self.log_index.row(0).unwrap_or(0), byte: 0 }
    }

    fn log_end(&self) -> LogPoint {
        let Some(row) = self.log_index.row(self.log_index.len().saturating_sub(1)) else {
            return LogPoint::default();
        };
        LogPoint { row, byte: self.log_lines[row].text.len() }
    }

    fn start_log_selection(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let (bounds, max_x) = {
            let scroll = &self.log_scroll.0.borrow().base_handle;
            (scroll.bounds(), scroll.max_offset().x)
        };
        if self.log_index.len() == 0
            || event.position.x >= bounds.right() - Scrollbar::width()
            || (max_x > px(0.) && event.position.y >= bounds.bottom() - Scrollbar::width())
        {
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
    // 同时将 Shift + 滚轮转换为日志面板水平滚动。
    fn log_drag_listener(&self, entity: &Entity<Self>) -> impl IntoElement {
        let view = entity.clone();
        canvas(|_, _, _| (), move |bounds, _, window, _| {
            let app = view.clone();
            let wheel_app = view.clone();
            let line_height = window.line_height();
            window.on_mouse_event(move |event: &ScrollEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture
                    && event.modifiers.shift
                    && bounds.contains(&event.position)
                {
                    let delta = event.delta.pixel_delta(line_height);
                    let dx = if !delta.x.is_zero() { delta.x } else { delta.y };
                    if !dx.is_zero() {
                        let changed = wheel_app.update(cx, |this, cx| {
                            let scroll = &this.log_scroll.0.borrow().base_handle;
                            let max_x = scroll.max_offset().x.max(px(0.));
                            let cur = scroll.offset();
                            let next_x = (cur.x + dx).clamp(-max_x, px(0.));
                            if next_x != cur.x {
                                scroll.set_offset(point(next_x, cur.y));
                                cx.notify();
                                true
                            } else {
                                false
                            }
                        });
                        if changed {
                            cx.stop_propagation();
                        }
                    }
                }
            });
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
        }).absolute().inset_0()
    }

    // ---------- 底部面板 ----------
    fn render_bottom_panel(&self, entity: &Entity<IdeApp>, cx: &Context<IdeApp>) -> AnyElement {
        let panel_tab = |id: &'static str, label: String, selected: bool, target: BottomTab| {
            let app = entity.clone();
            let drag_label = label.clone();
            h_flex()
                .id(id)
                .test_support()
                .h_full()
                .px_2()
                .items_center()
                .cursor_pointer()
                .text_size(px(12.))
                .text_color(hsla(if selected { FG_BRIGHT } else { MUTED }))
                .border_b_1()
                .border_color(hsla(if selected { ACCENT } else { CHROME_BG }))
                .when(!selected, |s| s.hover(|s| s.text_color(hsla(FG))))
                .on_click(move |_, window, cx| {
                    app.update(cx, |this, cx| {
                        this.bottom_tab = target;
                        match target {
                            BottomTab::Log => this.log_focus.focus(window, cx),
                            BottomTab::Datasets => this.dataset_focus.focus(window, cx),
                            BottomTab::Listing => this.focus_active_editor(window, cx),
                        }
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
        for (id, kind, label, count, color) in [
            ("log-filter-error", LogFilter::Error, "错误", self.log_index.errors.len(), ERROR_FG),
            ("log-filter-warning", LogFilter::Warning, "警告", self.log_index.warnings.len(), WARNING_FG),
            ("log-filter-note", LogFilter::Note, "NOTE", self.log_index.notes.len(), INFO_FG),
            ("log-filter-chklog", LogFilter::Chklog, "CHKLOG", self.log_index.chklog.len(), CHKLOG_FG),
        ] {
            if count == 0 { continue; }
            let active = self.log_index.filter == Some(kind);
            header_right.push(
                h_flex().id(id).test_support().flex_none().h(px(22.)).px(px(6.))
                    .rounded(px(4.)).cursor_pointer().whitespace_nowrap()
                    .text_size(px(11.5)).text_color(hsla(color))
                    .when(active, |s| s.bg(hsla(color).opacity(0.18)).border_1().border_color(hsla(color)))
                    .hover(move |s| s.bg(hsla(color).opacity(if active { 0.28 } else { 0.12 })))
                    .on_click(cx.listener(move |this, _, window, cx| this.toggle_log_filter(kind, window, cx)))
                    .child(format!("{label} {count}"))
                    .into_any_element(),
            );
        }
        if self.panel_dock == DockTarget::Bottom && let Some(ms) = self.last_elapsed_ms {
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
        } else if self.dataset_selection.rows.len() > 1 {
            format!("数据集 ({}/{})", self.dataset_selection.rows.len(), self.datasets.len())
        } else {
            format!("数据集 ({})", self.datasets.len())
        };
        let listing_label = if self.output_files.is_empty() {
            "结果 (Listing)".to_string()
        } else {
            format!("结果 ({})", self.output_files.len())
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
                listing_label,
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
                panel_header = panel_header.children(std::mem::take(&mut header_right));
            }
            if self.bottom_tab == BottomTab::Listing {
                panel_header = panel_header.child(clear_btn);
            }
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
                                .child("尚无日志输出。按 F3 运行程序，SAS 日志将显示在这里。"),
                        )
                        .into_any_element()
                } else {
                    let log_count = self.log_index.len();
                    let widest_pos = self.log_index.widest_visible_position(&self.log_lines);
                    div()
                        .relative()
                        .size_full()
                        .overflow_hidden()
                        .child(
                            uniform_list(
                                "log-lines",
                                log_count,
                                cx.processor(
                                    move |this, range: std::ops::Range<usize>, window, cx| {
                                        let mono = cx.theme().mono_font_family.clone();
                                        let gutter = this.log_gutter();
                                        let active = this.active_log_point();
                                        let find = (this.find.target == Some(FindTarget::Log)).then_some(&this.find.results);
                                        let mut items: Vec<AnyElement> = Vec::with_capacity(range.len());
                                        for position in range {
                                            let Some(ix) = this.log_index.row(position) else { continue };
                                            let line = &this.log_lines[ix];
                                            let color = match line.kind {
                                                LogKind::Error | LogKind::IdeError => hsla(ERROR_FG),
                                                LogKind::Warning | LogKind::IdeWarning => hsla(WARNING_FG),
                                                _ if line.chklog => hsla(CHKLOG_FG),
                                                LogKind::Note => hsla(INFO_FG),
                                                LogKind::Statement => hsla(FG).opacity(0.72),
                                                LogKind::Separator => hsla(MUTED_DIM),
                                                LogKind::Normal => hsla(FG),
                                            };
                                            let text = this.log_selection.styled_line(
                                                ix, &line.text, cx.theme().selection, find,
                                            );
                                            let current = active.is_some_and(|p| p.row == ix);
                                            let shift = this.log_shift(ix, window, cx);
                                            items.push(
                                                h_flex()
                                                    .min_w_full()
                                                    .h(px(LOG_ROW_HEIGHT))
                                                    .pl(px(LOG_PADDING))
                                                    .pr(px(LOG_PADDING) + Scrollbar::width() + px(16.))
                                                    .items_center()
                                                    .when(current, |row| row.bg(hsla(INFO_BG)))
                                                    .when(line.chklog, |row| row.relative().child(
                                                        div().absolute().left_0().top_0().bottom_0().w(px(3.)).bg(hsla(CHKLOG_FG)),
                                                    ))
                                                    .when(this.log_index.divider_before(ix), |row| {
                                                        row.border_t_1().border_color(hsla(MUTED).opacity(0.55))
                                                    })
                                                    .when(gutter > 0., |row| row.child(
                                                        div().flex_none().w(px(gutter)).pr(px(12.)).text_right()
                                                            .font_family(mono.clone()).text_size(px(11.5))
                                                            .text_color(hsla(if current { FG_BRIGHT } else { MUTED_DIM }))
                                                            .child((ix + 1).to_string()),
                                                    ))
                                                    .child(
                                                        div().flex_none().overflow_hidden().child(
                                                            div().ml(-shift).font_family(mono.clone())
                                                                .text_size(px(LOG_FONT_SIZE)).text_color(color)
                                                                .whitespace_nowrap().child(text),
                                                        ),
                                                    )
                                                    .into_any_element(),
                                            );
                                        }
                                        items
                                    },
                                ),
                            )
                            .with_horizontal_sizing_behavior(
                                ListHorizontalSizingBehavior::Unconstrained,
                            )
                            .with_width_from_item(widest_pos)
                            .pb(Scrollbar::width())
                            .track_scroll(&self.log_scroll)
                            .on_mouse_down(MouseButton::Left, cx.listener(Self::start_log_selection))
                            .cursor(CursorStyle::IBeam)
                            .h_full(),
                        )
                        .child(self.log_drag_listener(entity))
                        .child(
                            div()
                                .id("log-vscrollbar-wrap")
                                .absolute()
                                .top_0()
                                .right_0()
                                .bottom(Scrollbar::width())
                                .w(Scrollbar::width())
                                .child(
                                    Scrollbar::vertical(&self.log_scroll)
                                        .id("log-vscrollbar")
                                        .viewport_from_layout()
                                        .mode(ScrollbarMode::Always),
                                ),
                        )
                        .child(
                            div()
                                .id("log-hscrollbar-wrap")
                                .test_support()
                                .absolute()
                                .left_0()
                                .right(Scrollbar::width())
                                .bottom_0()
                                .h(Scrollbar::width())
                                .child(
                                    Scrollbar::horizontal(&self.log_scroll)
                                        .id("log-hscrollbar")
                                        .viewport_from_layout()
                                        .mode(ScrollbarMode::Always),
                                ),
                        )
                        .into_any_element()
                }
            }
            BottomTab::Listing => {
                if self.output_files.is_empty() && self.listing_lines.is_empty() {
                    v_flex()
                        .size_full()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(hsla(MUTED_DIM))
                                .child("尚无结果输出。运行生成 RTF/PDF 等输出文件或 PROC PRINT 的程序后，结果将显示在这里。"),
                        )
                        .into_any_element()
                } else {
                    let has_listing = !self.listing_lines.is_empty();
                    let file_count = self.output_files.len();
                    let files_section: Option<AnyElement> = if !self.output_files.is_empty() {
                        let mut list = v_flex()
                            .id("output-files-list")
                            .w_full()
                            .overflow_y_scroll()
                            .py_1();
                        for (ix, file) in self.output_files.iter().enumerate() {
                            let (badge_fg, badge_bg) = match file.kind.as_str() {
                                "PDF" => (ERROR_FG, ERROR_BG),
                                "RTF" | "DOCX" | "DOC" | "WORD" => (INFO_FG, INFO_BG),
                                "XLSX" | "XLS" | "XLSM" | "EXCEL" | "CSV" => (SUCCESS_FG, SUCCESS_BG),
                                "HTML" | "HTM" | "PPTX" | "PPT" | "POWERPOINT" | "PNG" | "SVG"
                                | "JPG" | "JPEG" => (WARNING_FG, WARNING_BG),
                                _ => (MUTED, HOVER_BG),
                            };
                            let fetching = self.fetching_output_file.as_deref()
                                == Some(file.path.as_str());
                            let is_rtf = file.kind.eq_ignore_ascii_case("RTF")
                                || Path::new(&file.path)
                                    .extension()
                                    .is_some_and(|e| e.eq_ignore_ascii_case("rtf"));
                            let converting = self.converting_rtf_pdf.as_deref()
                                == Some(file.path.as_str());
                            let preview_fetching = self.pending_rtf_preview.as_deref()
                                == Some(file.path.as_str());
                            let open_path = file.path.clone();
                            let convert_path = file.path.clone();
                            let preview_path = file.path.clone();
                            let app = entity.clone();
                            let convert_app = entity.clone();
                            let preview_app = entity.clone();
                            list = list.child(
                                h_flex()
                                    .id(("output-file-row", ix))
                                    .test_support()
                                    .w_full()
                                    .h(px(30.))
                                    .px(px(12.))
                                    .gap_2()
                                    .items_center()
                                    .cursor_pointer()
                                    .hover(|s| s.bg(hsla(HOVER_BG)))
                                    .on_click(move |_, _, cx| {
                                        let p = open_path.clone();
                                        app.update(cx, |this, cx| this.open_output_file(p, cx));
                                    })
                                    .child(
                                        div()
                                            .flex_none()
                                            .px(px(6.))
                                            .py(px(1.))
                                            .rounded(px(3.))
                                            .text_size(px(10.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(hsla(badge_fg))
                                            .bg(hsla(badge_bg))
                                            .child(file.kind.clone()),
                                    )
                                    .child(
                                        div()
                                            .flex_none()
                                            .text_size(px(12.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(hsla(FG_BRIGHT))
                                            .child(file.file_name().to_string()),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_size(px(11.5))
                                            .text_color(hsla(MUTED))
                                            .child(file.path.clone()),
                                    )
                                    .when(is_rtf, |row| {
                                        row.child(
                                            h_flex()
                                                .id(("output-file-preview", ix))
                                                .test_support()
                                                .flex_none()
                                                .gap_1()
                                                .items_center()
                                                .px(px(4.))
                                                .rounded(px(3.))
                                                .cursor_pointer()
                                                .hover(|s| s.bg(hsla(HOVER_BG)))
                                                .text_size(px(11.5))
                                                .text_color(hsla(if preview_fetching { INFO_FG } else { MUTED }))
                                                .on_click(move |_, w, cx| {
                                                    cx.stop_propagation();
                                                    let p = preview_path.clone();
                                                    preview_app.update(cx, |this, cx| {
                                                        this.open_rtf_preview_file(p, w, cx)
                                                    });
                                                })
                                                .child(if preview_fetching {
                                                    loading_icon(("output-preview-fetch", ix), 13., hsla(INFO_FG))
                                                        .into_any_element()
                                                } else {
                                                    svg_icon(crate::components::ICON_COLUMNS, 13., hsla(MUTED))
                                                        .into_any_element()
                                                })
                                                .child(if preview_fetching { "获取中…" } else { "调列宽预览" }),
                                        )
                                        .child(
                                            h_flex()
                                                .id(("output-file-pdf", ix))
                                                .test_support()
                                                .flex_none()
                                                .gap_1()
                                                .items_center()
                                                .px(px(4.))
                                                .rounded(px(3.))
                                                .cursor_pointer()
                                                .hover(|s| s.bg(hsla(HOVER_BG)))
                                                .text_size(px(11.5))
                                                .text_color(hsla(if converting { INFO_FG } else { MUTED }))
                                                .on_click(move |_, _, cx| {
                                                    cx.stop_propagation();
                                                    let p = convert_path.clone();
                                                    convert_app.update(cx, |this, cx| {
                                                        this.convert_rtf_to_pdf_file(p, cx)
                                                    });
                                                })
                                                .child(if converting {
                                                    loading_icon(("output-pdf-convert", ix), 13., hsla(INFO_FG))
                                                        .into_any_element()
                                                } else {
                                                    svg_icon(ICON_RTF_TO_PDF, 13., hsla(MUTED))
                                                        .into_any_element()
                                                })
                                                .child(if converting { "转换中…" } else { "转 PDF" }),
                                        )
                                    })
                                    .child(
                                        h_flex()
                                            .flex_none()
                                            .gap_1()
                                            .items_center()
                                            .text_size(px(11.5))
                                            .text_color(hsla(if fetching { INFO_FG } else { MUTED }))
                                            .child(if fetching {
                                                loading_icon(("output-fetch", ix), 13., hsla(INFO_FG))
                                                    .into_any_element()
                                            } else {
                                                svg_icon(ICON_OPEN_NEW, 13., hsla(MUTED))
                                                    .into_any_element()
                                            })
                                            .child(if fetching { "获取中…" } else { "打开" }),
                                    ),
                            );
                        }
                        let section = v_flex()
                            .w_full()
                            .min_h_0()
                            .when(has_listing, |s| {
                                s.max_h(px(160.))
                                    .border_b_1()
                                    .border_color(hsla(BORDER))
                                    .child(
                                        div()
                                            .flex_none()
                                            .px(px(12.))
                                            .py(px(4.))
                                            .text_size(px(11.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(hsla(MUTED))
                                            .child(format!("输出文件 ({file_count})")),
                                    )
                            })
                            .when(!has_listing, |s| s.flex_1())
                            .child(list.flex_1().min_h_0())
                            .into_any_element();
                        Some(section)
                    } else {
                        None
                    };

                    let listing_section: Option<AnyElement> = if has_listing {
                        let count = self.listing_lines.len();
                        Some(
                            div()
                                .flex_1()
                                .min_h_0()
                                .w_full()
                                .child(
                                    uniform_list(
                                        "listing-lines",
                                        count,
                                        cx.processor(
                                            move |this,
                                                  range: std::ops::Range<usize>,
                                                  _window,
                                                  cx| {
                                                let mono = cx.theme().mono_font_family.clone();
                                                let mut items: Vec<AnyElement> =
                                                    Vec::with_capacity(range.len());
                                                for ix in range {
                                                    let Some(line) = this.listing_lines.get(ix)
                                                    else {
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
                                .into_any_element(),
                        )
                    } else {
                        None
                    };

                    v_flex()
                        .size_full()
                        .min_h_0()
                        .children(files_section)
                        .children(listing_section)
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
                                .child("尚无输出数据集。按 F3 运行程序后，本次输出的数据集将显示在这里，点击即可打开数据表。"),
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
                                            let Some(ds) = this.datasets.get(ix) else { continue };
                                            let app = list_app.clone();
                                            let selected = this.dataset_selection.rows.contains(&ix);
                                            items.push(
                                                h_flex()
                                                    .id(("dataset-row", ix)).test_support()
                                                    .w_full().h(px(24.))
                                                    .px(px(12.))
                                                    .gap_2()
                                                    .items_center()
                                                    .cursor_pointer()
                                                    .when(selected, |s| s.bg(hsla(SELECTED_BG)))
                                                    .when(!selected, |s| s.hover(|s| s.bg(hsla(HOVER_BG))))
                                                    .on_click(cx.listener(move |this, event: &ClickEvent, w, cx| {
                                                        this.on_dataset_click(ix, event.modifiers(), w, cx);
                                                    }))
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
                                                                .bg(hsla(SUCCESS_BG))
                                                                .text_size(px(10.5))
                                                                .text_color(hsla(SUCCESS_FG))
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
                                                    .context_menu(move |menu, _, cx| {
                                                        let count = app.update(cx, |this, cx| {
                                                            let selection = &mut this.dataset_selection;
                                                            if ix < this.datasets.len() && !selection.rows.contains(&ix) {
                                                                selection.click(ix, Modifiers::default());
                                                                cx.notify();
                                                            }
                                                            selection.rows.len()
                                                        });
                                                        menu.item(menu_item(&app, &format!("数据集属性 ({count})"),
                                                            Self::show_dataset_properties))
                                                    })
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
                .border_color(hsla(PANEL_BORDER)),
            DockTarget::Left => v_flex()
                .relative()
                .w(px(self.panel_width))
                .h_full()
                .flex_none()
                .bg(hsla(CHROME_BG))
                .border_r_1()
                .border_color(hsla(PANEL_BORDER)),
            DockTarget::Right => v_flex()
                .relative()
                .w(px(self.panel_width))
                .h_full()
                .flex_none()
                .bg(hsla(CHROME_BG))
                .border_l_1()
                .border_color(hsla(PANEL_BORDER)),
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
        let panel_focus = if self.bottom_tab == BottomTab::Datasets {
            self.dataset_focus.clone()
        } else {
            self.log_focus.clone()
        };
        root.child(panel_header)
            .when(self.bottom_tab == BottomTab::Log && !header_right.is_empty(), |panel| {
                panel.child(h_flex().flex_none().flex_wrap().gap_1().px_2().py_1().children(header_right))
            })
            .when(self.find.target == Some(FindTarget::Log), |panel| panel.child(self.render_find(cx)))
            .when(self.goto_target == Some(FindTarget::Log), |panel| panel.child(self.render_log_goto(cx)))
            .child({
                let panel = div()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .overflow_hidden()
                    .track_focus(&panel_focus)
                    .when(self.bottom_tab == BottomTab::Log, |panel| panel.key_context("LogPanel"))
                    .when(self.bottom_tab == BottomTab::Datasets && !self.datasets.is_empty(), |panel| {
                        panel.on_action(cx.listener(|this, _: &input::SelectAll, _, cx| {
                            this.dataset_selection.rows = (0..this.datasets.len()).collect();
                            this.dataset_selection.anchor = Some(0);
                            cx.notify();
                        }))
                    })
                    .when(self.bottom_tab == BottomTab::Log && self.log_index.len() > 0, |panel| {
                        panel
                            .on_action(cx.listener(|this, _: &input::SelectAll, _, cx| {
                                this.log_selection = LogSelection {
                                    anchor: this.log_start(),
                                    head: this.log_end(),
                                    ..Default::default()
                                };
                                cx.notify();
                            }))
                            .on_action(cx.listener(|this, _: &input::Copy, _, cx| {
                                let text = this.log_selection.text(&this.log_lines, &this.log_index);
                                if !text.is_empty() {
                                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                                }
                            }))
                    })
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        panel_focus.focus(window, cx);
                    })
                    .child(panel_content);
                if self.bottom_tab == BottomTab::Log {
                    let app = entity.clone();
                    panel.id("log-panel").test_support().context_menu(move |menu, _, cx| {
                        let log = app.read(cx);
                        let empty = log.log_lines.is_empty();
                        let selection = &log.log_selection;
                        menu.action_context(log.log_focus.clone())
                            .menu_with_disabled("复制", Box::new(input::Copy), selection.anchor == selection.head)
                            .menu_with_disabled("全选", Box::new(input::SelectAll), log.log_index.len() == 0)
                            .separator()
                            .item(menu_item(&app, "清除日志", |this, _, cx| this.clear_log(cx)).disabled(empty))
                            .item(menu_item(&app, "导出日志…", Self::export_log_dialog).disabled(empty))
                    }).into_any_element()
                } else {
                    panel.into_any_element()
                }
            })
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
            Some(TabContent::Diff(_)) => div().child("QC 对比").into_any_element(),
            Some(TabContent::RtfPreview(_)) => div().child("RTF 调列宽预览").into_any_element(),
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
            .text_color(hsla(STATUS_FG))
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
                    .child("F3 运行 · Ctrl+F 编辑器/日志查找 · Ctrl+H 替换 · Ctrl+G 跳转到行 · Ctrl+S 保存"),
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
            .child({
                let upd_app = entity.clone();
                let (label, fg, bg) = match &self.update_status {
                    UpdateStatus::Available(r) => (
                        format!("↑ 新版本 {}", r.tag_name),
                        gpui_kit::white(),
                        hsla(ACCENT),
                    ),
                    UpdateStatus::Downloading {
                        received, total, ..
                    } => {
                        let txt = match total {
                            Some(t) if *t > 0 => format!(
                                "↓ 更新中 {:.0}%",
                                (*received as f64 / *t as f64 * 100.0).clamp(0.0, 100.0)
                            ),
                            _ => format!("↓ {}", crate::updater::format_bytes(*received)),
                        };
                        (txt, hsla(INFO_FG), hsla(INFO_BG))
                    }
                    UpdateStatus::Extracting(_) => {
                        ("正在解压更新…".to_string(), hsla(INFO_FG), hsla(INFO_BG))
                    }
                    UpdateStatus::ReadyToRestart { release, .. } => (
                        format!("↻ 重启更新 {}", release.tag_name),
                        hsla(EDITOR_BG),
                        hsla(SUCCESS_FG),
                    ),
                    _ => (
                        format!("v{}", crate::updater::CURRENT_VERSION),
                        hsla(MUTED),
                        gpui_kit::transparent_black(),
                    ),
                };
                div()
                    .id("status-update")
                    .test_support()
                    .flex_none()
                    .px(px(5.))
                    .py(px(1.))
                    .rounded(px(3.))
                    .bg(bg)
                    .text_color(fg)
                    .text_size(px(11.5))
                    .cursor_pointer()
                    .hover(|s| s.opacity(0.85))
                    .on_click(move |_, _, cx| {
                        upd_app.update(cx, |this, cx| this.open_update_modal(false, cx));
                    })
                    .child(label)
            })
    }

    fn render_update_modal(&self, entity: &Entity<IdeApp>, cx: &Context<IdeApp>) -> AnyElement {
        let colors = cx.theme();
        let current = crate::updater::CURRENT_VERSION;
        let close_app = entity.clone();
        let close_bg_app = entity.clone();
        let can_close = !matches!(self.update_status, UpdateStatus::Extracting(_));

        let (status_badge, badge_fg, badge_bg, release_opt): (
            String,
            Hsla,
            Hsla,
            Option<&crate::updater::ReleaseInfo>,
        ) = match &self.update_status {
            UpdateStatus::Idle => (
                "点击“检查更新”查询 GitHub Releases 最新版本".into(),
                hsla(MUTED),
                colors.muted.opacity(0.35),
                None,
            ),
            UpdateStatus::Checking => (
                "正在连接 GitHub Releases 检查更新…".into(),
                colors.primary,
                colors.primary.opacity(0.14),
                None,
            ),
            UpdateStatus::UpToDate { latest_tag } => (
                format!("当前已是最新版本（{latest_tag}）"),
                hsla(SUCCESS_FG),
                hsla(SUCCESS_FG).opacity(0.15),
                None,
            ),
            UpdateStatus::Available(r) => (
                format!("发现新版本 {}", r.tag_name),
                colors.primary,
                colors.primary.opacity(0.15),
                Some(r),
            ),
            UpdateStatus::Downloading { release, .. } => (
                format!("正在下载 {}…", release.tag_name),
                hsla(INFO_FG),
                hsla(INFO_BG),
                Some(release),
            ),
            UpdateStatus::Extracting(release) => (
                format!("正在解压并校验 {}…", release.tag_name),
                hsla(INFO_FG),
                hsla(INFO_BG),
                Some(release),
            ),
            UpdateStatus::ReadyToRestart { release, .. } => (
                format!("更新包 {} 已就绪，重启后生效", release.tag_name),
                hsla(SUCCESS_FG),
                hsla(SUCCESS_FG).opacity(0.16),
                Some(release),
            ),
            UpdateStatus::Error { message, .. } => (
                message.clone(),
                hsla(ERROR_FG),
                hsla(ERROR_BG),
                None,
            ),
        };

        let progress_el: Option<AnyElement> = match &self.update_status {
            UpdateStatus::Downloading { received, total, .. } => {
                let ratio = total
                    .filter(|&t| t > 0)
                    .map(|t| (*received as f32 / t as f32).clamp(0.0, 1.0));
                let detail = match total {
                    Some(t) if *t > 0 => {
                        let pct = ((*received as f64 / *t as f64) * 100.0).clamp(0.0, 100.0);
                        format!(
                            "{} / {} ({pct:.0}%)",
                            crate::updater::format_bytes(*received),
                            crate::updater::format_bytes(*t)
                        )
                    }
                    _ => format!("已下载 {}", crate::updater::format_bytes(*received)),
                };
                Some(
                    v_flex()
                        .gap_1()
                        .child(
                            div()
                                .w_full()
                                .h(px(6.))
                                .rounded_full()
                                .bg(hsla(BORDER))
                                .overflow_hidden()
                                .child(
                                    div()
                                        .h_full()
                                        .rounded_full()
                                        .bg(hsla(ACCENT))
                                        .w(relative(ratio.unwrap_or(0.35))),
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(hsla(MUTED))
                                .child(detail),
                        )
                        .into_any_element(),
                )
            }
            UpdateStatus::Extracting(_) => Some(
                div()
                    .w_full()
                    .h(px(6.))
                    .rounded_full()
                    .bg(hsla(ACCENT).opacity(0.5))
                    .into_any_element(),
            ),
            _ => None,
        };

        let release_details: Option<AnyElement> = release_opt.map(|r| {
            let mut meta_parts = vec![format!("资产：{}", r.asset_name)];
            if let Some(sz) = r.asset_size {
                meta_parts.push(format!("大小：{}", crate::updater::format_bytes(sz)));
            }
            if !r.published_at.is_empty() {
                let date = r.published_at.split('T').next().unwrap_or(&r.published_at);
                meta_parts.push(format!("发布：{date}"));
            }
            let notes = if r.body.trim().is_empty() {
                "该版本未提供更新说明。".to_string()
            } else {
                r.body.trim().to_string()
            };
            v_flex()
                .gap_1p5()
                .child(
                    h_flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_size(px(13.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(hsla(FG_BRIGHT))
                                .child(r.name.clone()),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(hsla(MUTED))
                                .child(format!("v{current} → {}", r.tag_name)),
                        ),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(hsla(MUTED))
                        .child(meta_parts.join("  ·  ")),
                )
                .child(
                    div()
                        .relative()
                        .w_full()
                        .h(px(180.))
                        .rounded(px(5.))
                        .border_1()
                        .border_color(hsla(BORDER))
                        .bg(hsla(EDITOR_BG))
                        .overflow_hidden()
                        .child(
                            div()
                                .id("update-notes-scroll")
                                .size_full()
                                .overflow_y_scroll()
                                .track_scroll(&self.update_notes_scroll)
                                .p(px(10.))
                                .pr(Scrollbar::width() + px(8.))
                                .text_size(px(12.))
                                .text_color(hsla(FG))
                                .child(notes),
                        )
                        .child(
                            div()
                                .absolute()
                                .top_0()
                                .right_0()
                                .bottom_0()
                                .w(Scrollbar::width())
                                .child(
                                    Scrollbar::vertical(&self.update_notes_scroll)
                                        .id("update-notes-vscrollbar")
                                        .viewport_from_layout()
                                        .mode(ScrollbarMode::Always),
                                ),
                        ),
                )
                .into_any_element()
        });

        let browser_url = match &self.update_status {
            UpdateStatus::Available(r)
            | UpdateStatus::Downloading { release: r, .. }
            | UpdateStatus::Extracting(r)
            | UpdateStatus::ReadyToRestart { release: r, .. } => r.html_url.clone(),
            UpdateStatus::Error { release_url, .. } => release_url.clone(),
            _ => crate::updater::releases_latest_page_url(),
        };
        let browser_app = entity.clone();

        let primary_btn: Option<AnyElement> = match &self.update_status {
            UpdateStatus::Idle | UpdateStatus::UpToDate { .. } | UpdateStatus::Error { .. } => {
                let app = entity.clone();
                Some(
                    Button::new("update-check-btn")
                        .primary()
                        .label("检查更新")
                        .h(px(28.))
                        .px_3()
                        .rounded(px(5.))
                        .text_size(px(12.5))
                        .on_click(move |_, _, cx| {
                            app.update(cx, |this, cx| this.start_update_check(false, cx));
                        })
                        .into_any_element(),
                )
            }
            UpdateStatus::Checking => Some(
                Button::new("update-checking-btn")
                    .primary()
                    .loading(true)
                    .disabled(true)
                    .label("检查中")
                    .h(px(28.))
                    .px_3()
                    .rounded(px(5.))
                    .text_size(px(12.5))
                    .into_any_element(),
            ),
            UpdateStatus::Available(r) => {
                let app = entity.clone();
                let rel = r.clone();
                Some(
                    Button::new("update-download-btn")
                        .primary()
                        .label("下载并准备更新")
                        .h(px(28.))
                        .px_3()
                        .rounded(px(5.))
                        .text_size(px(12.5))
                        .on_click(move |_, _, cx| {
                            app.update(cx, |this, cx| this.start_update_download(rel.clone(), cx));
                        })
                        .into_any_element(),
                )
            }
            UpdateStatus::Downloading { .. } => {
                let app = entity.clone();
                Some(
                    Button::new("update-cancel-dl-btn")
                        .outline()
                        .label("取消下载")
                        .h(px(28.))
                        .px_3()
                        .rounded(px(5.))
                        .text_size(px(12.5))
                        .on_click(move |_, _, cx| {
                            app.update(cx, |this, cx| this.cancel_update_download(cx));
                        })
                        .into_any_element(),
                )
            }
            UpdateStatus::Extracting(_) => Some(
                Button::new("update-extracting-btn")
                    .primary()
                    .loading(true)
                    .disabled(true)
                    .label("正在解压")
                    .h(px(28.))
                    .px_3()
                    .rounded(px(5.))
                    .text_size(px(12.5))
                    .into_any_element(),
            ),
            UpdateStatus::ReadyToRestart { staged_exe, .. } => {
                let app = entity.clone();
                let staged = staged_exe.clone();
                Some(
                    Button::new("update-restart-btn")
                        .primary()
                        .label("立即重启并更新")
                        .h(px(28.))
                        .px_3()
                        .rounded(px(5.))
                        .text_size(px(12.5))
                        .on_click(move |_, _, cx| {
                            app.update(cx, |this, cx| {
                                this.restart_and_apply_update(staged.clone(), cx)
                            });
                        })
                        .into_any_element(),
                )
            }
        };

        div()
            .id("update-modal-backdrop")
            .test_support()
            .absolute()
            .inset_0()
            .occlude()
            .bg(gpui_kit::black().opacity(0.45))
            .flex()
            .items_center()
            .justify_center()
            .on_click(move |_, _, cx| {
                close_bg_app.update(cx, |this, cx| this.close_update_modal(cx));
            })
            .capture_action(cx.listener(|this, _: &Escape, _, cx| {
                cx.stop_propagation();
                this.close_update_modal(cx);
            }))
            .child(
                v_flex()
                    .id("update-modal")
                    .test_support()
                    .w(px(520.))
                    .p(px(18.))
                    .gap_3()
                    .rounded(px(8.))
                    .bg(hsla(CHROME_BG))
                    .border_1()
                    .border_color(hsla(BORDER))
                    .shadow_lg()
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(
                        h_flex()
                            .items_center()
                            .justify_between()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .items_center()
                                    .child(
                                        div()
                                            .text_size(px(15.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(hsla(FG_BRIGHT))
                                            .child("软件更新"),
                                    )
                                    .child(
                                        div()
                                            .px(px(6.))
                                            .py(px(1.))
                                            .rounded(px(4.))
                                            .bg(hsla(BORDER))
                                            .text_size(px(11.))
                                            .text_color(hsla(FG))
                                            .child(format!("当前 v{current}")),
                                    ),
                            )
                            .child(
                                Button::new("update-modal-close")
                                    .xsmall()
                                    .ghost()
                                    .label("×")
                                    .disabled(!can_close)
                                    .on_click(move |_, _, cx| {
                                        close_app.update(cx, |this, cx| {
                                            this.close_update_modal(cx)
                                        });
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .px(px(10.))
                            .py(px(8.))
                            .rounded(px(5.))
                            .bg(badge_bg)
                            .text_size(px(12.))
                            .text_color(badge_fg)
                            .child(status_badge),
                    )
                    .children(release_details)
                    .children(progress_el)
                    .child(
                        h_flex()
                            .items_center()
                            .justify_between()
                            .pt_1()
                            .child(
                                Checkbox::new("update-auto-check")
                                    .small()
                                    .label("启动时自动检查更新")
                                    .checked(self.project_settings.auto_check_updates)
                                    .on_change(cx.listener(|this, checked: &bool, _, cx| {
                                        this.toggle_auto_check_updates(*checked, cx);
                                    })),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(hsla(MUTED_DIM))
                                    .child(crate::updater::github_repo()),
                            ),
                    )
                    .child(
                        h_flex()
                            .justify_end()
                            .gap_2()
                            .pt_1()
                            .child(
                                Button::new("update-open-browser")
                                    .ghost()
                                    .label("浏览器打开")
                                    .h(px(28.))
                                    .px_3()
                                    .rounded(px(5.))
                                    .text_size(px(12.5))
                                    .on_click(move |_, _, cx| {
                                        browser_app.update(cx, |this, cx| {
                                            this.open_release_in_browser(&browser_url, cx)
                                        });
                                    }),
                            )
                            .child(
                                Button::new("update-close-btn")
                                    .ghost()
                                    .label("关闭")
                                    .disabled(!can_close)
                                    .h(px(28.))
                                    .px_3()
                                    .rounded(px(5.))
                                    .text_size(px(12.5))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.close_update_modal(cx);
                                    })),
                            )
                            .children(primary_btn),
                    ),
            )
            .into_any_element()
    }
}

impl Render for IdeApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.find.target.is_some_and(|t| !self.target_visible(t)) {
            self.find.reset(cx);
        }
        if self.goto_target.is_some_and(|t| !self.target_visible(t)) {
            self.cancel_goto();
        }
        self.update_log_drag(window, cx);
        let entity = cx.entity();

        let (status_color, _) = match &self.status {
            EngineStatus::Connecting => (hsla(WARNING_FG), "连接中"),
            EngineStatus::Ready => (hsla(SUCCESS_FG), "就绪"),
            EngineStatus::Running => (hsla(INFO_FG), "运行中"),
            EngineStatus::Failed(_) => (hsla(ERROR_FG), "未连接"),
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
                    if !matches!(drag, ResizeDrag::FindWidth | ResizeDrag::LibrariesHeight) {
                        this.on_resize_drag(&drag, event, cx);
                    }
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
            .on_action(cx.listener(|this, _: &SelectColorTheme, window, cx| {
                this.open_theme_picker(window.focused(cx), window, cx);
            }))
            .on_action(cx.listener(|this, _: &CommentLines, window, cx| {
                this.comment_active_editor(false, true, window, cx);
            }))
            .on_action(cx.listener(|this, _: &UncommentLines, window, cx| {
                this.comment_active_editor(true, true, window, cx);
            }))
            .on_action(cx.listener(|this, _: &AddSelectionToSnippet, window, cx| {
                this.open_add_snippet_from_selection(window, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenSnippetManager, window, cx| {
                this.open_snippet_manager(None, window, cx);
            }))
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
            // GPUI 输入框优先匹配自身的快捷键；与菜单和全局动作共用入口。
            .on_action(cx.listener(|this, _: &input::Search, w, cx| this.open_find(false, w, cx)))
            .on_action(cx.listener(|this, _: &input::Replace, w, cx| this.open_find(true, w, cx)))
            .on_action(
                cx.listener(
                    |this: &mut IdeApp,
                     _: &EditorFind,
                     window: &mut Window,
                     cx: &mut Context<IdeApp>| {
                        this.open_find(false, window, cx);
                    },
                ),
            )
            .on_action(
                cx.listener(
                    |this: &mut IdeApp,
                     _: &EditorReplace,
                     window: &mut Window,
                     cx: &mut Context<IdeApp>| {
                        this.open_find(true, window, cx);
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
        if let Some(picker) = &self.theme_picker {
            root = root.child(self.render_theme_picker(picker, cx));
        }
        if self.iom_open {
            root = root.child(self.render_iom_connect_modal(&entity, cx));
        }
        if self.update_modal_open {
            root = root.child(self.render_update_modal(&entity, cx));
        }
        if self.snippet_modal.is_some() {
            root = root.child(self.render_snippet_modal(&entity, cx));
        }
        if let Some(modal) = &self.file_properties {
            root = root.child(self.render_file_properties_modal(modal, &entity, cx));
        }
        if let Some(modal) = &self.explorer_delete_modal {
            root = root.child(self.render_explorer_delete_modal(modal, &entity, cx));
        }
        if self.search.replacing {
            root = root.child(div().absolute().top_0().left_0().size_full().occlude());
        }
        root
    }
}

#[cfg(test)]
mod search_tests {
    use super::{ActivityView, FindTarget, IdeApp, LibMembers};
    use crate::sas::engine::{Command, DatasetInfo, EngineEvent, EngineHandle, LibraryInfo};
    use gpui_kit::base::Root;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{
        AppContext, Bounds, ElementId, Entity, ExternalPaths, FileDropEvent, Focusable, Modifiers, MouseButton,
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
            let app = cx.new(|cx| {
                let mut app = IdeApp::new(window, cx, Some(root.to_owned()));
                app.snippets_path = root.join("snippets.json");
                app.snippets = std::sync::Arc::new(std::sync::RwLock::new(
                    crate::snippets::default_snippets(),
                ));
                app
            });
            view = Some(app.clone());
            Root::new(app, window, cx)
        });
        cx.run_until_parked();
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
                app.log_index = super::LogIndex::default();
                app.log_index.append(&app.log_lines);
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

    #[test]
    fn local_find_utf8_options_and_incremental_results() {
        let mut lines = super::parse_log("错误 ERROR error errors\n\n错误 ERROR_1").0;
        let mut query = super::search::Query { text: "error".into(), ..Default::default() };
        for (case, word, n) in [(false, false, 4), (true, false, 2), (false, true, 2), (true, true, 1)] {
            query.match_case = case;
            query.whole_word = word;
            let mut results = super::FindResults::compile(&query);
            results.append_log(&lines, &super::LogIndex::default());
            assert_eq!(results.hits.len(), n);
        }
        query.regex = true;
        query.whole_word = false;
        query.text = "错误|ERROR_\\d".into();
        let mut results = super::FindResults::compile(&query);
        results.append_log(&lines, &super::LogIndex::default());
        assert_eq!(results.hits.len(), 3);
        results.step(true);
        let hit = results.active().unwrap();
        assert_eq!(hit.line, 2);
        assert_eq!(&lines[hit.line].text[hit.range.clone()], "ERROR_1");
        lines.extend(super::parse_log("错误错误").0);
        results.append_log(&lines, &super::LogIndex::default());
        assert_eq!((results.current, results.hits.len()), (2, 5));
        results.seek(3, "错误".len());
        assert_eq!(results.current, 4);
        results.step(false);
        assert_eq!(results.current, 0);
        query.text = "[".into();
        assert!(super::FindResults::compile(&query).error.is_some());
    }

    fn press(cx: &mut VisualTestContext, key: &str) {
        cx.update(|w, cx| {
            w.render_frame(cx);
            w.press(key, cx);
        });
        cx.update(|w, cx| w.render_frame(cx));
    }

    fn theme_shortcut(cx: &mut VisualTestContext) {
        press(cx, "ctrl-k");
        press(cx, "ctrl-t");
        bounds(cx, "theme-dialog");
    }

    #[test]
    fn theme_defaults_system_and_settings() {
        use super::{ColorTheme, Palette, WindowAppearance};
        use crate::projects::{load_settings, save_color_theme};
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        fs::write(&file, r#"{"groupList":false,"custom":{"a":42}}"#).unwrap();
        assert_eq!(load_settings(&file).unwrap().color_theme, "Dark Modern");
        assert_eq!(ColorTheme::lookup("unknown").palette, Some(Palette::Dark));
        let system = ColorTheme::lookup(" system ");
        assert_eq!(system.resolve(WindowAppearance::Dark), Palette::Dark);
        assert_eq!(system.resolve(WindowAppearance::Light), Palette::Light);
        for theme in super::THEMES {
            let text = save_color_theme(&file, theme.id).unwrap();
            let settings = load_settings(&file).unwrap();
            assert_eq!(settings.color_theme, theme.id);
            assert!(!settings.group_list);
            let json: serde_json::Value = serde_json::from_str(&text).unwrap();
            assert_eq!(json["custom"]["a"], 42);
            assert_eq!(json["workbench.colorTheme"], theme.id);
        }
        fs::write(&file, "{invalid").unwrap();
        assert!(save_color_theme(&file, "One Dark").is_err());
        assert_eq!(fs::read_to_string(file).unwrap(), "{invalid");
    }

    #[gpui_kit::test]
    fn theme_one_dark_pro_preview_and_save(cx: &mut TestAppContext) {
        use gpui_kit::component::ActiveTheme as _;
        use super::{FontStyle, Hsla, rgb, rgba};
        let dir = tempfile::tempdir().unwrap();
        let settings = dir.path().join("settings.json");
        crate::projects::save_color_theme(&settings, "One Dark").unwrap();
        fs::write(dir.path().join("test.sas"), "/* sample */\ndata test; x = &n; run;").unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        cx.update(|w, cx| view.update(cx, |app, cx| app.focus_active_editor(w, cx)));
        theme_shortcut(cx);
        cx.simulate_input("pro");
        cx.update(|_, cx| {
            assert_eq!(view.read(cx).current_theme().id, "One Dark Pro");
            let theme = cx.theme();
            assert_eq!(theme.title_bar, Hsla::from(rgb(0x282c34)));
            assert_eq!(theme.sidebar, Hsla::from(rgb(0x21252b)));
            assert_eq!(theme.table, Hsla::from(rgb(0x282c34)));
            assert_eq!(theme.input, Hsla::from(rgb(0x1d1f23)));
            assert_eq!(theme.caret, Hsla::from(rgb(0x528bff)));
            assert_eq!(theme.selection, Hsla::from(rgba(0x67769660)));
            let style = &theme.highlight_theme.style;
            assert_eq!(style.editor_active_line, Some(rgb(0x2c313c).into()));
            assert_eq!(style.editor_line_number, Some(rgb(0x495162).into()));
            assert_eq!(style.syntax.style("comment").unwrap().font_style, Some(FontStyle::Italic));
            for (name, color) in [
                ("keyword", 0xc678dd), ("comment", 0x7f848e), ("string", 0x98c379),
                ("number", 0xd19a66), ("function", 0x61afef), ("type", 0xe5c07b),
                ("variable", 0xe06c75), ("variable.special", 0xd19a66), ("preproc", 0xd19a66),
            ] {
                assert_eq!(style.syntax.style(name).unwrap().color, Some(rgb(color).into()), "{name}");
            }
        });
        press(cx, "escape");
        assert_eq!(crate::projects::load_settings(&settings).unwrap().color_theme, "One Dark");
        cx.update(|_, cx| {
            assert_eq!(view.read(cx).current_theme().id, "One Dark");
            assert!(cx.theme().highlight_theme.style.syntax.style("comment").unwrap().font_style.is_none());
        });
        theme_shortcut(cx);
        cx.update(|w, cx| w.click("One Dark Pro", cx));
        cx.run_until_parked();
        assert_eq!(crate::projects::load_settings(&settings).unwrap().color_theme, "One Dark Pro");
    }

    #[gpui_kit::test]
    fn theme_keyboard_preview_keeps_editor_and_find(cx: &mut TestAppContext) {
        use super::{ACTIVE_PALETTE, Palette};
        use gpui_kit::component::ActiveTheme as _;
        let dir = tempfile::tempdir().unwrap();
        let settings = dir.path().join("settings.json");
        fs::write(dir.path().join("test.sas"), "run;\nrun;").unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (commands, _events) = mock_iom(&view, cx);
        let editor = cx.update(|w, cx| view.update(cx, |app, cx| {
            app.focus_active_editor(w, cx);
            app.active_tab().unwrap().editor().unwrap().clone()
        }));
        press(cx, "ctrl-a");
        cx.simulate_input("data test;\nrun;\nrun;");
        press(cx, "ctrl-f");
        cx.simulate_input("run");
        press(cx, "enter");
        let keyword = cx.update(|_, cx| cx.theme().highlight_theme.style.syntax.style("keyword").unwrap().color);
        theme_shortcut(cx);
        press(cx, "tab");
        assert_eq!(ACTIVE_PALETTE.get(), Palette::OneDark);
        press(cx, "shift-tab");
        assert_eq!(ACTIVE_PALETTE.get(), Palette::Dark);
        press(cx, "f3");
        press(cx, "ctrl-s");
        assert!(commands.try_recv().is_err());
        assert_eq!(fs::read_to_string(dir.path().join("test.sas")).unwrap(), "run;\nrun;");
        press(cx, "up");
        cx.update(|_, cx| {
            assert_eq!(ACTIVE_PALETTE.get(), Palette::Solarized);
            assert_ne!(cx.theme().highlight_theme.style.syntax.style("keyword").unwrap().color, keyword);
            assert_eq!(cx.theme().table, super::EDITOR_BG.color(Palette::Solarized));
            assert_eq!(cx.theme().sidebar, super::CHROME_BG.color(Palette::Solarized));
            assert_eq!(cx.theme().danger, super::ERROR_FG.color(Palette::Solarized));
            assert_eq!(view.read(cx).find.results.current, 1);
            assert_eq!(editor.read(cx).selected_range(), 16..19);
        });
        cx.simulate_input("不存在");
        press(cx, "enter");
        cx.update(|_, cx| assert!(view.read(cx).theme_picker.as_ref().unwrap().selected.is_none()));
        press(cx, "ctrl-a");
        cx.simulate_input("高对比度");
        press(cx, "down");
        cx.update(|_, _| assert_eq!(ACTIVE_PALETTE.get(), Palette::ContrastLight));
        press(cx, "escape");
        assert!(!settings.exists());
        cx.update(|w, cx| {
            let app = view.read(cx);
            assert_eq!(ACTIVE_PALETTE.get(), Palette::Dark);
            assert!(app.theme_picker.is_none() && app.find.input.read(cx).focus_handle(cx).is_focused(w));
            assert_eq!(app.find.current_mark.as_ref().unwrap().get_ranges(cx), [16..19]);
        });
        theme_shortcut(cx);
        cx.simulate_input("one DARK");
        press(cx, "enter");
        cx.run_until_parked();
        assert_eq!(crate::projects::load_settings(&settings).unwrap().color_theme, "One Dark");
        cx.update(|w, cx| {
            let app = view.read(cx);
            assert_eq!(ACTIVE_PALETTE.get(), Palette::OneDark);
            assert!(app.active_tab().unwrap().dirty);
            assert_eq!(editor.read(cx).value().to_string(), "data test;\nrun;\nrun;");
            assert_eq!(editor.read(cx).selected_range(), 16..19);
            assert!(app.find.input.read(cx).focus_handle(cx).is_focused(w));
            assert_eq!(app.find.results.current, 1);
        });
    }

    #[gpui_kit::test]
    fn theme_menus_hover_click_and_cancel(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let settings = dir.path().join("settings.json");
        let original = crate::projects::save_color_theme(&settings, "Solarized Light").unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (area, lines) = log_fixture(&view, cx);
        cx.simulate_click(area.center(), Modifiers::default());
        let menu = |cx: &mut VisualTestContext, id: &'static str, index: usize| {
            cx.update(|w, cx| { w.render_frame(cx); w.click(id, cx); });
            cx.update(|w, cx| { w.render_frame(cx); w.within("popup-menu").click(index, cx); });
            bounds(cx, "theme-dialog");
            cx.update(|w, cx| {
                let picker = view.read(cx).theme_picker.as_ref().unwrap();
                assert!(picker.input.read(cx).focus_handle(cx).is_focused(w));
            });
        };
        menu(cx, "activity-settings", 0);
        let row = bounds(cx, "One Dark");
        cx.simulate_mouse_move(row.center(), None, Modifiers::default());
        cx.update(|_, cx| assert_eq!(view.read(cx).current_theme().id, "One Dark"));
        cx.simulate_click(point(px(30.), px(80.)), Modifiers::default());
        cx.update(|w, cx| {
            assert_eq!(super::ACTIVE_PALETTE.get(), super::Palette::Solarized);
            assert!(view.read(cx).theme_picker.is_none() && view.read(cx).log_focus.is_focused(w));
        });
        assert_eq!(fs::read_to_string(&settings).unwrap(), original);
        menu(cx, "menu-view", 12);
        cx.update(|w, cx| w.click("Light Modern", cx));
        cx.run_until_parked();
        cx.update(|w, cx| {
            let app = view.read(cx);
            assert!(app.theme_picker.is_none() && app.log_focus.is_focused(w));
            assert_eq!(app.log_lines.len(), lines.len());
            assert_eq!(app.log_lines[0].text, lines[0]);
        });
        assert_eq!(crate::projects::load_settings(&settings).unwrap().color_theme, "Light Modern");
    }

    #[gpui_kit::test]
    fn theme_system_changes_keep_dataset_and_preview(cx: &mut TestAppContext) {
        use super::{ACTIVE_PALETTE, Palette, TabContent, WindowAppearance};
        let dir = tempfile::tempdir().unwrap();
        crate::projects::save_color_theme(&dir.path().join("settings.json"), "System").unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let table = cx.update(|w, cx| view.update(cx, |app, cx| {
            app.open_dataset(DatasetInfo {
                lib: "WORK".into(), name: "TEST".into(), nobs: 1, nvar: 1, ..Default::default()
            }, w, cx);
            app.on_engine_event(EngineEvent::DatasetLoaded {
                lib: "WORK".into(), name: "TEST".into(),
                result: Ok(super::DatasetPayload {
                    columns: vec!["ID".into()], rows: vec![vec!["0001".into()]],
                }),
            }, w, cx);
            app.update_appearance(WindowAppearance::Light, cx);
            assert_eq!(ACTIVE_PALETTE.get(), Palette::Light);
            let TabContent::Dataset { table, .. } = &app.active_tab().unwrap().content else { panic!() };
            table.clone()
        }));
        theme_shortcut(cx);
        cx.simulate_input("solarized");
        cx.update(|_, cx| view.update(cx, |app, cx| {
            app.update_appearance(WindowAppearance::Dark, cx);
            assert_eq!(ACTIVE_PALETTE.get(), Palette::Solarized);
        }));
        press(cx, "escape");
        cx.update(|w, cx| {
            assert_eq!(ACTIVE_PALETTE.get(), Palette::Dark);
            let TabContent::Dataset { table: active, .. } = &view.read(cx).active_tab().unwrap().content else { panic!() };
            assert_eq!(table.entity_id(), active.entity_id());
            assert!(table.read(cx).focus_handle(cx).is_focused(w));
            assert_eq!(table.read(cx).delegate().rows[0][0], "0001");
        });
    }

    #[gpui_kit::test]
    fn theme_settings_editor_reload_and_conflict(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        fs::write(&path, "{}").unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        cx.update(|w, cx| view.update(cx, |app, cx| app.open_path(path.clone(), w, cx)));
        cx.run_until_parked();
        let editor = cx.update(|_, cx| {
            view.read(cx).active_tab().unwrap().editor().unwrap().clone()
        });
        theme_shortcut(cx);
        cx.simulate_input("system");
        press(cx, "enter");
        cx.run_until_parked();
        let saved = fs::read_to_string(&path).unwrap();
        assert!(saved.contains("System"));
        cx.update(|_, cx| {
            assert_eq!(editor.read(cx).value().to_string(), saved);
            assert!(!view.read(cx).active_tab().unwrap().dirty);
        });
        let draft = r#"{"workbench.colorTheme":"Dark High Contrast"}"#;
        press(cx, "ctrl-a");
        cx.simulate_input(draft);
        theme_shortcut(cx);
        press(cx, "down");
        press(cx, "enter");
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert!(view.read(cx).theme_picker.as_ref().unwrap().error.is_some());
            assert_eq!(editor.read(cx).value().to_string(), draft);
            assert!(view.read(cx).active_tab().unwrap().dirty);
        });
        assert_eq!(fs::read_to_string(&path).unwrap(), saved);
        press(cx, "escape");
        press(cx, "ctrl-s");
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(view.read(cx).current_theme().id, "Dark High Contrast");
            assert_eq!(super::ACTIVE_PALETTE.get(), super::Palette::ContrastDark);
        });
    }

    #[gpui_kit::test]
    fn local_find_log_keyboard_highlights_and_append(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (area, _) = log_fixture(&view, cx);
        let start = area.origin + point(px(13.), px(9.));
        cx.simulate_event(gpui_kit::MouseDownEvent {
            button: MouseButton::Left, position: start, click_count: 2,
            modifiers: Modifiers::default(), first_mouse: false,
        });
        cx.simulate_mouse_up(start, MouseButton::Left, Modifiers::default());
        press(cx, "ctrl-f");
        cx.update(|w, cx| {
            let app = view.read(cx);
            assert_eq!(app.find.target, Some(FindTarget::Log));
            assert!(app.find.input.read(cx).focus_handle(cx).is_focused(w));
            assert_eq!(app.find.input.read(cx).selected_text().to_string(), "日志");
            assert_eq!(app.find.results.hits.len(), 90);
            assert!(w.find("find-widget").bounds().bottom() <= app.log_scroll.0.borrow().base_handle.bounds().top());
        });
        press(cx, "ctrl-h");
        press(cx, "shift-enter");
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert!(!app.find.replace_mode);
            assert_eq!(app.find.results.active().unwrap().line, 99);
            assert!(app.log_scroll.0.borrow().base_handle.offset().y < px(-1000.));
        });
        press(cx, "ctrl-f");
        cx.update(|_, cx| assert_eq!(view.read(cx).find.results.active().unwrap().line, 99));
        press(cx, "enter");
        cx.update(|_, cx| assert_eq!(view.read(cx).find.results.active().unwrap().line, 0));
        press(cx, "ctrl-f");
        cx.simulate_input("099");
        cx.update(|w, cx| {
            w.render_frame(cx);
            let app = view.read(cx);
            assert_eq!(app.find.results.hits.len(), 1);
            assert_eq!(app.find.results.active().unwrap().range, 7..10);
            view.update(cx, |app, cx| {
                app.push_log_lines(super::LogKind::Warning, "新增 099");
                assert_eq!(app.find.results.hits.len(), 2);
                assert_eq!(app.find.results.active().unwrap().line, 99);
                app.clear_output(cx);
                assert!(app.find.results.active().is_none());
                app.push_log_lines(super::LogKind::Note, "099");
                assert_eq!(app.find.results.active().unwrap().line, 0);
            });
        });
        press(cx, "escape");
        cx.update(|w, cx| {
            let app = view.read(cx);
            assert!(app.find.target.is_none() && app.log_focus.is_focused(w));
        });
    }

    #[gpui_kit::test]
    fn local_find_log_goto_preview_cancel_and_confirm(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (area, _) = log_fixture(&view, cx);
        cx.simulate_click(area.center(), Modifiers::default());
        press(cx, "ctrl-f");
        press(cx, "ctrl-g");
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert_eq!(app.goto_target, Some(FindTarget::Log));
            assert!(app.find.target.is_none());
        });
        cx.simulate_input("90");
        cx.update(|w, cx| {
            w.render_frame(cx);
            let app = view.read(cx);
            assert_eq!(app.log_preview.unwrap().row, 89);
            assert!(app.log_scroll.0.borrow().base_handle.offset().y < px(-1000.));
        });
        press(cx, "escape");
        cx.update(|w, cx| {
            let app = view.read(cx);
            assert!(app.log_focus.is_focused(w));
            assert!(app.log_preview.is_none() && app.log_jump.is_none());
            assert_eq!(app.log_scroll.0.borrow().base_handle.offset().y, px(0.));
        });
        press(cx, "ctrl-g");
        cx.simulate_input("101");
        press(cx, "enter");
        cx.update(|_, cx| assert_eq!(view.read(cx).goto_target, Some(FindTarget::Log)));
        press(cx, "ctrl-a");
        cx.simulate_input("100:2");
        press(cx, "enter");
        cx.update(|w, cx| {
            let app = view.read(cx);
            let target = app.log_jump.unwrap();
            assert_eq!((target.row, target.byte), (99, "日".len()));
            assert!(app.goto_target.is_none() && app.log_focus.is_focused(w));
            assert!(app.log_scroll.0.borrow().base_handle.offset().y < px(-1000.));
            assert!(app.log_goto_point("0").is_none());
            assert!(app.log_goto_point("3:bad").is_none());
            assert_eq!(app.log_goto_point("6").unwrap().byte, 0);
        });
        press(cx, "escape");
        cx.update(|_, cx| assert!(view.read(cx).log_jump.is_none()));
    }

    #[gpui_kit::test]
    fn local_find_resize_editor_and_log(cx: &mut TestAppContext) {
        fn drag(cx: &mut VisualTestContext, dx: f32) -> Bounds<Pixels> {
            let start = bounds(cx, "find-resize").center();
            cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
            for distance in [dx.signum() * 5., dx] {
                let pos = start + point(px(distance), px(0.));
                cx.simulate_mouse_move(pos, Some(MouseButton::Left), Modifiers::default());
                cx.update(|w, cx| w.render_frame(cx));
            }
            cx.simulate_mouse_up(start + point(px(dx), px(0.)), MouseButton::Left, Modifiers::default());
            bounds(cx, "find-widget")
        }

        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("resize.sas"), "run;\nrun;").unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        cx.update(|w, cx| view.update(cx, |app, cx| {
            app.sidebar_visible = false;
            app.focus_active_editor(w, cx);
            cx.notify();
        }));
        press(cx, "ctrl-f");
        cx.simulate_input("run");
        let initial = bounds(cx, "find-widget");
        assert_eq!(initial.size.width, px(super::FIND_DEFAULT_WIDTH));
        let wider = drag(cx, -120.);
        assert_eq!(wider.right(), initial.right());
        assert!((wider.size.width - initial.size.width - px(120.)).abs() <= px(2.));
        cx.update(|w, cx| {
            let find = &view.read(cx).find;
            assert!(find.input.read(cx).focus_handle(cx).is_focused(w));
            assert_eq!(find.results.hits.len(), 2);
            w.click("find-toggle", cx);
        });
        let expanded = bounds(cx, "find-widget");
        assert_eq!(expanded.size.width, wider.size.width);
        assert!(bounds(cx, "find-resize").size.height > initial.size.height);
        assert_eq!(drag(cx, 300.).size.width, px(super::FIND_MIN_WIDTH));
        press(cx, "escape");
        let (area, _) = log_fixture(&view, cx);
        cx.simulate_click(area.center(), Modifiers::default());
        press(cx, "ctrl-f");
        assert_eq!(bounds(cx, "find-widget").size.width, px(super::FIND_MIN_WIDTH));
        let log = drag(cx, -180.);
        assert!(log.size.width > initial.size.width);
        cx.update(|_, cx| view.update(cx, |app, cx| app.dock_panel(super::DockTarget::Right, cx)));
        assert!(bounds(cx, "find-widget").size.width <= px(super::PANEL_DEFAULT_WIDTH));
        cx.update(|_, cx| view.update(cx, |app, cx| app.dock_panel(super::DockTarget::Bottom, cx)));
        assert_eq!(bounds(cx, "find-widget").size.width, log.size.width);
        let pos = bounds(cx, "find-resize").center();
        cx.simulate_event(gpui_kit::MouseDownEvent {
            button: MouseButton::Left, position: pos, click_count: 2,
            modifiers: Modifiers::default(), first_mouse: false,
        });
        cx.simulate_event(gpui_kit::MouseUpEvent {
            button: MouseButton::Left, position: pos, click_count: 2,
            modifiers: Modifiers::default(),
        });
        assert_eq!(bounds(cx, "find-widget").size.width, initial.size.width);
    }

    #[gpui_kit::test]
    fn local_find_editor_replace_goto_and_run_keys(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("focus.sas"), "data test;\nrun;\nrun;").unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (engine, commands, _events) = EngineHandle::channels();
        let editor = cx.update(|w, cx| view.update(cx, |app, cx| {
            app.engine = engine;
            app.focus_active_editor(w, cx);
            app.active_tab().unwrap().editor().unwrap().clone()
        }));
        press(cx, "ctrl-f");
        cx.simulate_input("run");
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert_eq!(app.find.target, Some(FindTarget::Editor(editor.entity_id())));
            assert_eq!(app.find.marks.as_ref().unwrap().get_ranges(cx), [11..14, 16..19]);
            assert_eq!(editor.read(cx).selected_text().to_string(), "run");
        });
        press(cx, "enter");
        cx.update(|_, cx| assert_eq!(editor.read(cx).selected_range(), 16..19));
        press(cx, "ctrl-h");
        press(cx, "tab");
        cx.update(|w, cx| {
            let panel = &view.read(cx).find;
            assert!(panel.replace_mode && panel.replacement.read(cx).focus_handle(cx).is_focused(w));
        });
        cx.simulate_input("quit");
        press(cx, "enter");
        cx.update(|_, cx| {
            assert_eq!(editor.read(cx).value().to_string(), "data test;\nrun;\nquit;");
            assert!(view.read(cx).active_tab().unwrap().dirty);
            assert_eq!(view.read(cx).find.results.hits.len(), 1);
        });
        press(cx, "escape");
        press(cx, "ctrl-g");
        cx.simulate_input("2:2");
        press(cx, "enter");
        cx.update(|w, cx| {
            assert_eq!(editor.read(cx).cursor_position(), super::Position::new(1, 1));
            assert!(editor.read(cx).focus_handle(cx).is_focused(w));
        });
        let full = "data test;\nrun;\nquit;";
        for (range, expected) in [(0..15, "data test;\nrun;"), (15..15, full), (15..16, full)] {
            cx.update(|_, cx| editor.update(cx, |state, cx| state.set_selected_range(range, cx)));
            press(cx, "f3");
            assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, debug: false }) if code == expected));
            // 执行期间绿色播放按钮应切换为红色停止按钮。
            cx.update(|w, cx| {
                let gid = view.read(cx).active_group_id;
                w.render_frame(cx);
                assert!(w.try_find(format!("tab-bar-run-{gid}")).is_none());
                assert!(w.try_find(format!("tab-bar-stop-{gid}")).is_some());
                view.update(cx, |app, cx| app.finish_run(None, cx));
                w.render_frame(cx);
                assert!(w.try_find(format!("tab-bar-stop-{gid}")).is_none());
                w.click(format!("tab-bar-run-{gid}"), cx);
            });
            assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, debug: false }) if code == expected));
            cx.update(|_, cx| {
                view.update(cx, |app, cx| app.finish_run(None, cx));
            });
        }
        // 点击红色停止按钮应发送 Cancel 并裁剪排队的 submitted_files。
        press(cx, "f3");
        press(cx, "f3");
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { .. })));
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { .. })));
        cx.update(|w, cx| {
            let gid = view.read(cx).active_group_id;
            assert_eq!(view.read(cx).submitted_files.len(), 2);
            w.render_frame(cx);
            w.click(format!("tab-bar-stop-{gid}"), cx);
            assert_eq!(view.read(cx).submitted_files.len(), 1);
            view.update(cx, |app, cx| app.finish_run(None, cx));
            assert!(view.read(cx).status == super::EngineStatus::Ready);
        });
        assert!(matches!(commands.try_recv(), Ok(Command::Cancel)));
        press(cx, "f8");
        assert!(commands.try_recv().is_err());
        press(cx, "ctrl-shift-h");
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert!(app.active_view == ActivityView::Search && app.search.replace_mode);
        });
    }

    #[test]
    fn local_find_sas_scopes_respect_comments_strings_and_boundaries() {
        use super::FindScope::{All, Code, Comments};
        let source = concat!(
            "\u{feff}* imp1; x=2*imp2; /* 中文\r\n imp3 */ %* imp4;\n",
            "s='it''s /* imp5 */'; t=\"%* imp6;\"; ** @CheckMaxLength(vars=imp7); /* imp8",
        );
        let matches = |scope, expr: &str| {
            let query = super::search::Query { text: expr.into(), regex: true, ..Default::default() };
            let mut results = super::FindResults::compile(&query);
            results.scan(0, source, scope);
            results.hits.into_iter().map(|h| &source[h.range]).collect::<Vec<_>>()
        };
        assert_eq!(matches(All, r"imp\d").len(), 8);
        assert_eq!(matches(Code, r"imp\d"), ["imp2", "imp5", "imp6"]);
        assert_eq!(matches(Comments, r"imp\d"), ["imp1", "imp3", "imp4", "imp7", "imp8"]);
        let crossing = r"imp2; /\*";
        assert_eq!(matches(All, crossing).len(), 1);
        assert!(matches(Code, crossing).is_empty());
        assert!(matches(Comments, crossing).is_empty());
    }

    fn choose_find_scope(cx: &mut VisualTestContext, index: usize) {
        cx.update(|w, cx| { w.render_frame(cx); w.click("find-scope", cx); });
        cx.update(|w, cx| { w.render_frame(cx); w.within("popup-menu").click(index, cx); });
    }

    #[gpui_kit::test]
    fn local_find_replace_selection_keeps_original_range_and_undo(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let original = "中文 v0; v1; /* v2 */\nv3; v4;";
        fs::write(dir.path().join("selection.sas"), original).unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let selection = original.find('0').unwrap()..original.find('4').unwrap();
        let editor = cx.update(|w, cx| {
            let editor = view.read(cx).active_tab().unwrap().editor().unwrap().clone();
            editor.update(cx, |state, cx| {
                state.focus(w, cx);
                state.set_selected_range(selection.clone(), cx);
            });
            editor
        });
        press(cx, "ctrl-h");
        cx.update(|w, cx| w.click("find-regex", cx));
        cx.simulate_input(r"v(\d+)");
        press(cx, "enter");
        press(cx, "tab");
        cx.simulate_input("值$1");
        choose_find_scope(cx, 1);
        cx.update(|w, cx| {
            w.render_frame(cx);
            let panel = &view.read(cx).find;
            assert_eq!(panel.scope, super::FindScope::Code);
            assert_eq!(panel.results.hits.len(), 4);
            assert_eq!(panel.selection, Some(selection));
            assert_eq!(panel.selection_hits().len(), 2);
            w.click("replace-selection", cx);
        });
        cx.update(|_, cx| {
            let state = editor.read(cx);
            assert_eq!(state.value().to_string(), "中文 v0; 值1; /* v2 */\n值3; v4;");
            assert_eq!(state.selected_text().to_string(), "0; 值1; /* v2 */\n值3; v");
            assert!(view.read(cx).find.selection_hits().is_empty());
        });
        press(cx, "escape");
        press(cx, "ctrl-z");
        cx.update(|_, cx| assert_eq!(editor.read(cx).value().to_string(), original));
    }

    #[gpui_kit::test]
    fn local_find_comments_only_and_live_selection(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let original = "imp; /* imp */ %* imp;\n* imp; imp;";
        fs::write(dir.path().join("comments.sas"), original).unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let editor = cx.update(|_, cx| view.read(cx).active_tab().unwrap().editor().unwrap().clone());
        press(cx, "ctrl-h");
        cx.simulate_input("imp");
        press(cx, "tab");
        cx.simulate_input("$1");
        choose_find_scope(cx, 2);
        cx.update(|_, cx| {
            let panel = &view.read(cx).find;
            assert_eq!(panel.marks.as_ref().unwrap().get_ranges(cx), [8..11, 18..21, 25..28]);
            assert!(panel.selection.is_none());
            assert!(panel.replacement_edit(super::ReplaceTarget::Selection, original, "$1").is_none());
            editor.update(cx, |state, cx| state.set_selected_range(8..21, cx));
        });
        cx.update(|_, cx| {
            assert_eq!(view.read(cx).find.selection_hits().len(), 2);
            editor.update(cx, |state, cx| state.set_selected_range(0..0, cx));
        });
        cx.update(|w, cx| {
            assert!(view.read(cx).find.selection.is_none());
            w.render_frame(cx);
            w.click("replace-next", cx);
        });
        cx.update(|w, cx| {
            assert_eq!(editor.read(cx).value().to_string(), "imp; /* $1 */ %* imp;\n* imp; imp;");
            assert!(view.read(cx).find.selection.is_none());
            w.render_frame(cx);
            w.click("replace-all", cx);
        });
        cx.update(|_, cx| assert_eq!(editor.read(cx).value().to_string(), "imp; /* $1 */ %* $1;\n* $1; imp;"));
        choose_find_scope(cx, 0);
        cx.update(|_, cx| assert_eq!(view.read(cx).find.results.hits.len(), 2));
    }

    #[gpui_kit::test]
    fn local_find_editor_regex_replace_undo_and_switch(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let original = "中文 v12;\nv34; v56;";
        fs::write(dir.path().join("regex.sas"), original).unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let editor = cx.update(|_, cx| view.read(cx).active_tab().unwrap().editor().unwrap().clone());
        press(cx, "ctrl-h");
        cx.update(|w, cx| w.click("find-regex", cx));
        cx.simulate_input(r"v(\d+)");
        press(cx, "tab");
        cx.simulate_input("值$1");
        press(cx, "enter");
        cx.update(|_, cx| {
            assert_eq!(editor.read(cx).value().to_string(), "中文 值12;\nv34; v56;");
            assert_eq!(editor.read(cx).selected_text().to_string(), "v34");
        });
        press(cx, "ctrl-enter");
        cx.update(|_, cx| {
            assert_eq!(editor.read(cx).value().to_string(), "中文 值12;\n值34; 值56;");
            assert!(view.read(cx).find.results.hits.is_empty());
        });
        press(cx, "escape");
        press(cx, "ctrl-z");
        cx.update(|_, cx| assert_eq!(editor.read(cx).value().to_string(), "中文 值12;\nv34; v56;"));
        press(cx, "ctrl-z");
        cx.update(|_, cx| assert_eq!(editor.read(cx).value().to_string(), original));
        press(cx, "ctrl-f");
        let marks = cx.update(|_, cx| view.read(cx).find.marks.clone().unwrap());
        press(cx, "ctrl-n");
        cx.update(|_, cx| {
            assert!(marks.get_ranges(cx).is_empty());
            assert!(view.read(cx).find.target.is_none());
            assert_eq!(editor.read(cx).value().to_string(), original);
        });
    }

    #[gpui_kit::test]
    fn local_find_log_menu_and_panel_switch(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (area, _) = log_fixture(&view, cx);
        cx.simulate_click(area.center(), Modifiers::default());
        let choose_edit = |cx: &mut VisualTestContext, index: usize| {
            cx.update(|w, cx| {
                w.render_frame(cx);
                w.click("menu-edit", cx);
            });
            cx.update(|w, cx| {
                w.render_frame(cx);
                w.within("popup-menu").click(index, cx);
            });
        };
        choose_edit(cx, 12); // 编辑 > 查找
        cx.update(|w, cx| {
            w.render_frame(cx);
            let app = view.read(cx);
            assert_eq!(app.find.target, Some(FindTarget::Log));
            assert!(app.find.input.read(cx).focus_handle(cx).is_focused(w));
        });
        cx.simulate_input("日志");
        cx.update(|w, cx| {
            w.render_frame(cx);
            w.click("find-next", cx);
            assert_eq!(view.read(cx).find.results.current, 1);
        });
        choose_edit(cx, 16); // 编辑 > 跳转到行
        cx.update(|w, cx| {
            w.render_frame(cx);
            let app = view.read(cx);
            assert_eq!(app.goto_target, Some(FindTarget::Log));
            assert!(app.goto_input.read(cx).focus_handle(cx).is_focused(w));
        });
        press(cx, "escape");
        cx.update(|w, cx| view.update(cx, |app, cx| app.focus_active_editor(w, cx)));
        choose_edit(cx, 12);
        cx.update(|w, cx| {
            w.render_frame(cx);
            assert!(matches!(view.read(cx).find.target, Some(FindTarget::Editor(_))));
            view.update(cx, |app, cx| app.close_active_tab(w, cx));
            assert!(view.read(cx).active_tab().is_none());
        });
        choose_edit(cx, 12);
        cx.update(|w, cx| {
            w.render_frame(cx);
            assert_eq!(view.read(cx).find.target, Some(FindTarget::Log));
            view.update(cx, |app, cx| app.toggle_panel(cx));
        });
        cx.update(|w, cx| {
            w.render_frame(cx);
            assert!(view.read(cx).find.target.is_none());
        });
    }

    #[gpui_kit::test]
    fn local_find_log_long_line_copy_and_empty_log(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let line = format!("{} 错误 END", "明细".repeat(300));
        cx.update(|w, cx| view.update(cx, |app, cx| {
            app.close_active_tab(w, cx);
            assert!(app.active_tab().is_none());
            app.clear_output(cx);
            app.log_focus.focus(w, cx);
        }));
        press(cx, "ctrl-g");
        cx.simulate_input("1");
        press(cx, "enter");
        cx.update(|_, cx| assert_eq!(view.read(cx).goto_target, Some(FindTarget::Log)));
        press(cx, "ctrl-f");
        cx.simulate_input("错误");
        cx.update(|_, cx| view.update(cx, |app, cx| {
            assert_eq!(app.find.target, Some(FindTarget::Log));
            assert!(app.find.results.hits.is_empty());
            app.push_log_lines(super::LogKind::Error, &line);
            cx.notify();
        }));
        let pos = cx.update(|w, cx| {
            w.render_frame(cx);
            let app = view.read(cx);
            let shift = app.log_shift(0, w, cx);
            assert!(shift > px(0.));
            let hit = app.find.results.active().unwrap();
            let x = IdeApp::log_layout(&line, w, cx).x_for_index(hit.range.start) - shift;
            let area = app.log_scroll.0.borrow().base_handle.bounds();
            assert!(x > px(0.) && x < area.size.width);
            area.origin + point(px(super::LOG_PADDING + app.log_gutter() + 1.) + x, px(9.))
        });
        cx.simulate_event(gpui_kit::MouseDownEvent {
            button: MouseButton::Left, position: pos, click_count: 2,
            modifiers: Modifiers::default(), first_mouse: false,
        });
        cx.simulate_mouse_up(pos, MouseButton::Left, Modifiers::default());
        assert_eq!(copy_text(cx).as_deref(), Some("错误"));
        press(cx, "ctrl-a");
        assert_eq!(copy_text(cx).as_deref(), Some(line.as_str()));
        press(cx, "escape");
        cx.update(|_, cx| assert!(view.read(cx).find.target.is_none()));
    }

    fn append_run(view: &Entity<IdeApp>, cx: &mut VisualTestContext, log: &str) {
        cx.update(|w, cx| view.update(cx, |app, cx| {
            app.on_engine_event(EngineEvent::RunFinished {
                log: log.into(), listing: String::new(), elapsed: Default::default(),
                datasets: Ok(vec![]), libraries: Ok(vec![]),
            }, w, cx);
        }));
    }

    fn click_log_filter(cx: &mut VisualTestContext, id: &'static str) {
        cx.update(|w, cx| {
            w.render_frame(cx);
            w.click(id, cx);
        });
        cx.update(|w, cx| w.render_frame(cx));
    }

    fn open_log_menu(cx: &mut VisualTestContext, position: Point<Pixels>) {
        cx.simulate_mouse_down(position, MouseButton::Right, Modifiers::default());
        cx.simulate_mouse_up(position, MouseButton::Right, Modifiers::default());
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            assert!(w.try_find("popup-menu").is_some());
        });
    }

    #[gpui_kit::test]
    fn log_context_menu_selection_and_focus(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        append_run(&view, cx, "ERROR: 甲\nNOTE: 乙\nERROR: 丙");
        click_log_filter(cx, "log-filter-error");
        let area = bounds(cx, "log-panel");
        let first = cx.update(|w, cx| {
            assert!(w.try_find("btn-clear-output").is_none());
            assert!(w.try_find("btn-export-log").is_none());
            area.origin + point(px(12. + view.read(cx).log_gutter()), px(9.))
        });
        open_log_menu(cx, area.center());
        cx.update(|w, cx| w.within("popup-menu").click(0usize, cx));
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            assert!(w.try_find("popup-menu").is_some(), "复制需要选区");
        });
        press(cx, "escape");
        let end = first + point(px(150.), px(0.));
        cx.simulate_mouse_down(first, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(end, Some(MouseButton::Left), Modifiers::default());
        cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
        cx.update(|w, cx| view.update(cx, |app, cx| app.focus_active_editor(w, cx)));
        press(cx, "ctrl-a");
        open_log_menu(cx, first + point(px(15.), px(0.)));
        cx.update(|w, cx| w.within("popup-menu").click(0usize, cx));
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            assert_eq!(cx.read_from_clipboard().unwrap().text().as_deref(), Some("ERROR: 甲"));
            assert!(view.read(cx).log_focus.is_focused(w));
        });
        open_log_menu(cx, area.center());
        cx.update(|w, cx| w.within("popup-menu").click(1usize, cx));
        cx.run_until_parked();
        assert_eq!(copy_text(cx).as_deref(), Some("ERROR: 甲\nERROR: 丙"));
        open_log_menu(cx, area.center());
        press(cx, "escape");
        cx.update(|w, cx| {
            assert!(w.try_find("popup-menu").is_none());
            assert!(view.read(cx).log_focus.is_focused(w));
        });
    }

    #[gpui_kit::test]
    fn log_context_menu_empty_and_listing(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        cx.update(|_, cx| view.update(cx, |app, cx| app.clear_output(cx)));
        let area = bounds(cx, "log-panel");
        open_log_menu(cx, area.center());
        for index in [0usize, 1, 3, 4] {
            cx.update(|w, cx| w.within("popup-menu").click(index, cx));
            cx.run_until_parked();
            cx.update(|w, cx| {
                w.render_frame(cx);
                assert!(w.try_find("popup-menu").is_some(), "empty menu item {index} should be disabled");
            });
        }
        press(cx, "escape");
        cx.update(|w, cx| w.click("bottom-tab-listing", cx));
        cx.update(|w, cx| {
            w.render_frame(cx);
            assert!(w.try_find("log-panel").is_none());
            assert!(w.try_find("btn-clear-output").is_some());
        });
    }

    #[gpui_kit::test]
    fn debug_printto_button_respects_selection_and_leaves_source_intact(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let part = "proc printto log='test.log' new;run;\n%put visible;";
        let full = format!("{part}\nproc printto;run;");
        let path = dir.path().join("debug.sas");
        fs::write(&path, &full).unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (engine, commands, _events) = EngineHandle::channels();
        let editor = cx.update(|w, cx| view.update(cx, |app, cx| {
            app.engine = engine;
            app.focus_active_editor(w, cx);
            app.active_tab().unwrap().editor().unwrap().clone()
        }));
        for (range, expected) in [(0..part.len(), part), (0..0, full.as_str())] {
            cx.update(|w, cx| {
                editor.update(cx, |state, cx| state.set_selected_range(range, cx));
                let gid = view.read(cx).active_group_id;
                w.render_frame(cx);
                w.click(format!("tab-bar-debug-{gid}"), cx);
                w.render_frame(cx);
                assert!(w.try_find(format!("tab-bar-debug-{gid}")).is_none());
                assert!(w.try_find(format!("tab-bar-stop-{gid}")).is_some());
                assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, debug: true }) if code == expected.replace("'test.log'", "log")));
                assert_eq!(editor.read(cx).value().to_string(), full);
                assert!(!view.read(cx).active_tab().unwrap().dirty);
                view.update(cx, |app, cx| app.finish_run(None, cx));
            });
            press(cx, "f3");
            assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, debug: false }) if code == expected));
            cx.update(|_, cx| view.update(cx, |app, cx| app.finish_run(None, cx)));
        }
        assert_eq!(fs::read_to_string(path).unwrap(), full);
    }

    #[gpui_kit::test]
    fn log_filter_chklog_debug_only_stream_copy_and_clear(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        cx.update(|w, cx| view.update(cx, |app, cx| {
            app.on_engine_event(EngineEvent::RunStarted { debug: true }, w, cx);
            app.on_engine_event(EngineEvent::LogChunk("1 data test;\nNOTE: MER".into()), w, cx);
            app.on_engine_event(EngineEvent::IdeWarning("WARNING: [SASIDE] MERGE".into()), w, cx);
            assert!(app.log_index.chklog.is_empty());
            app.on_engine_event(EngineEvent::LogChunk("GE invalid data\r".into()), w, cx);
            app.on_engine_event(EngineEvent::LogChunk("\nERROR: missing\n2 run;\nWARNING: issue\n".into()), w, cx);
            assert_eq!(app.log_index.chklog, [2, 3, 5]);
        }));
        append_run(&view, cx, "WARNING: scheduled to expire\nINFO: division by zero");
        cx.update(|w, cx| {
            w.render_frame(cx);
            let app = view.read(cx);
            assert_eq!((app.summary.errors, app.summary.warnings, app.summary.notes), (1, 2, 1));
            assert_eq!(app.log_index.context.errors.rows, [0, 3, 4]);
            assert_eq!(app.log_index.warnings, [5, 6]);
            assert_eq!(app.log_index.notes, [2]);
            assert_eq!(app.log_index.chklog, [2, 3, 5, 7]);
            let origin = app.log_scroll.0.borrow().base_handle.bounds().origin;
            let quads = w.painted_quads();
            for row in 0..8 {
                let sample = (origin + point(px(1.5), px((row as f32 + 0.5) * super::LOG_ROW_HEIGHT))).scale(w.scale_factor());
                let marked = quads.iter().any(|q| q.background.as_solid() == Some(super::hsla(super::CHKLOG_FG))
                    && q.bounds.intersect(&q.content_mask.bounds).contains(&sample));
                assert_eq!(marked, app.log_lines[row].chklog, "row {row}");
            }
        });
        click_log_filter(cx, "log-filter-chklog");
        press(cx, "ctrl-a");
        assert_eq!(copy_text(cx).unwrap(), "NOTE: MERGE invalid data\nERROR: missing\nWARNING: issue\nINFO: division by zero");
        press(cx, "ctrl-f");
        cx.simulate_input("late_hit");
        cx.update(|w, cx| view.update(cx, |app, cx| {
            app.on_engine_event(EngineEvent::RunStarted { debug: false }, w, cx);
        }));
        append_run(&view, cx, "NOTE: late_hit invalid data");
        cx.update(|w, cx| view.update(cx, |app, cx| {
            assert!(app.find.results.hits.is_empty());
            app.on_engine_event(EngineEvent::RunStarted { debug: true }, w, cx);
        }));
        append_run(&view, cx, "NOTE: late_hit invalid data");
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert_eq!(app.log_index.filtered().unwrap(), [2, 3, 5, 7, 9]);
            assert_eq!(app.log_index.position(9), Some(4));
            assert_eq!(app.find.results.active().unwrap().line, 9);
            let bytes = super::export_log_bytes(&app.log_lines);
            let text = std::str::from_utf8(&bytes).unwrap();
            assert_eq!(text.matches("late_hit").count(), 2);
            assert!(text.contains("[SASIDE]") && text.contains("scheduled to expire"));
        });
        click_log_filter(cx, "log-filter-chklog");
        cx.update(|_, cx| assert_eq!(view.read(cx).log_index.len(), 10));
        click_log_filter(cx, "log-filter-chklog");
        cx.update(|_, cx| view.update(cx, |app, cx| {
            app.clear_log(cx);
            assert!(app.log_index.chklog.is_empty() && app.log_index.filter.is_none());
            assert!(app.find.results.hits.is_empty());
        }));
    }

    #[gpui_kit::test]
    fn log_filter_excludes_ide_messages_without_breaking_sas_steps(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        cx.update(|w, cx| view.update(cx, |app, cx| {
            app.on_engine_event(EngineEvent::RunStarted { debug: false }, w, cx);
            app.on_engine_event(EngineEvent::LogChunk("1 data test;\nERR".into()), w, cx);
            app.push_error("保存失败\nERROR: 系统详情".into());
            app.on_engine_event(EngineEvent::IdeWarning("WARNING: [SASIDE] 调试提示\n  详情".into()), w, cx);
            assert!(app.log_index.errors.is_empty() && app.log_index.warnings.is_empty());
            assert_eq!((app.summary.errors, app.summary.warnings), (0, 0));
            app.on_engine_event(EngineEvent::LogChunk("OR: SAS error\n2 run;\n".into()), w, cx);
        }));
        append_run(&view, cx, "WARNING: SAS warning");
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert_eq!((app.summary.errors, app.summary.warnings), (1, 1));
            assert_eq!(app.log_index.errors, [5]);
            assert_eq!(app.log_index.warnings, [7]);
            assert_eq!(app.log_index.len(), 8);
            let bytes = super::export_log_bytes(&app.log_lines);
            let text = std::str::from_utf8(&bytes).unwrap();
            assert!(text.contains("[SASIDE] 保存失败") && text.contains("WARNING: [SASIDE] 调试提示"));
        });
        click_log_filter(cx, "log-filter-error");
        cx.update(|_, cx| assert_eq!(view.read(cx).log_index.filtered().unwrap(), [0, 5, 6]));
        click_log_filter(cx, "log-filter-warning");
        cx.update(|_, cx| assert_eq!(view.read(cx).log_index.filtered().unwrap(), [0, 6, 7]));
    }

    #[gpui_kit::test]
    fn log_filter_steps_stream_search_and_dividers(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let log = concat!(
            "1 data ok; run;\nNOTE: done\n",
            "2 DATA fail;\n3  set work.missing;\nERROR: not found\n4 run;\n",
            "NOTE: stopped\nWARNING: incomplete\n",
            "5 proc sql;\n6 select bad from t;\n         ---\n         22\n",
            "ERROR 22-322: syntax\n  details\nERROR: second\n7 quit;\n",
            "8 data clean; run;\n9 proc sort data=x;run;\n警告：重复\n",
        );
        append_run(&view, cx, log);
        click_log_filter(cx, "log-filter-error");
        cx.update(|_, cx| {
            let index = &view.read(cx).log_index;
            assert_eq!(index.filtered().unwrap(), [2,3,4,5,8,9,10,11,12,13,14,15]);
            assert_eq!(index.errors, [4,12,13,14]);
            assert!(index.divider_before(8) && index.divider_before(14));
            assert!(!index.divider_before(2) && !index.divider_before(13));
            assert_eq!(index.position(9), Some(5));
        });
        press(cx, "ctrl-a");
        let copied = copy_text(cx).unwrap();
        assert!(copied.starts_with("2 DATA fail;\n3  set work.missing;\nERROR: not found\n4 run;\n5 proc sql;"));
        assert!(!copied.contains("WARNING") && !copied.contains("NOTE:"));
        click_log_filter(cx, "log-filter-warning");
        cx.update(|_, cx| {
            let index = &view.read(cx).log_index;
            assert_eq!(index.filtered().unwrap(), [2,3,5,7,17,18]);
            assert!(index.divider_before(17));
        });
        press(cx, "ctrl-f");
        cx.simulate_input("late_code");
        cx.update(|w, cx| view.update(cx, |app, cx| {
            app.on_engine_event(EngineEvent::RunStarted { debug: false }, w, cx);
            app.on_engine_event(EngineEvent::LogChunk("10 data late_code;\n11 set x;\n".into()), w, cx);
            assert!(app.find.results.hits.is_empty());
            app.on_engine_event(EngineEvent::LogChunk("12 run;\nWARNING: late\n".into()), w, cx);
            assert_eq!(app.find.results.active().unwrap().line, 19);
            assert!(app.log_index.divider_before(19));
            assert_eq!(app.log_index.filtered().unwrap(), [2,3,5,7,17,18,19,20,21,22]);
        }));
    }

    #[gpui_kit::test]
    fn log_filter_click_drag_copy_and_export(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let log = "1 run;\n错误：甲\n  详情\nWARNING: 乙\nNOTE: 丙\nERROR: fail\n结束";
        append_run(&view, cx, log);
        click_log_filter(cx, "log-filter-error");
        let start = cx.update(|w, cx| {
            let app = view.read(cx);
            assert!(app.log_focus.is_focused(w) && app.log_gutter() > 0.);
            assert_eq!(app.log_index.errors, [1, 2, 5]);
            assert_eq!(app.log_index.len(), 3);
            let bytes = super::export_log_bytes(&app.log_lines);
            assert_eq!(std::str::from_utf8(&bytes[3..]).unwrap(), format!("{}\r\n", log.replace('\n', "\r\n")));
            app.log_scroll.0.borrow().base_handle.bounds().origin + point(px(12. + app.log_gutter()), px(27.))
        });
        let end = start + point(px(180.), px(18.));
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(end, Some(MouseButton::Left), Modifiers::default());
        cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
        assert_eq!(copy_text(cx).as_deref(), Some("  详情\nERROR: fail"));
        press(cx, "ctrl-a");
        assert_eq!(copy_text(cx).as_deref(), Some("错误：甲\n  详情\nERROR: fail"));
        cx.update(|_, cx| view.update(cx, |app, cx| app.dock_panel(super::DockTarget::Right, cx)));
        for (id, expected) in [("log-filter-warning", "WARNING: 乙"), ("log-filter-note", "NOTE: 丙"), ("log-filter-note", log)] {
            click_log_filter(cx, id);
            press(cx, "ctrl-a");
            assert_eq!(copy_text(cx).as_deref(), Some(expected));
        }
    }

    #[gpui_kit::test]
    fn log_filter_search_append_and_clear(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        append_run(&view, cx, "NOTE: hit\nERROR: hit\nWARNING: other\nERROR: hit");
        click_log_filter(cx, "log-filter-error");
        press(cx, "ctrl-f");
        cx.simulate_input("hit");
        press(cx, "enter");
        cx.update(|_, cx| {
            let results = &view.read(cx).find.results;
            assert_eq!(results.hits.len(), 2);
            assert_eq!(results.active().unwrap().line, 3);
        });
        click_log_filter(cx, "log-filter-warning");
        cx.update(|_, cx| assert!(view.read(cx).find.results.hits.is_empty()));
        append_run(&view, cx, "NOTE: hit\n警告：hit");
        cx.update(|_, cx| view.update(cx, |app, cx| {
            assert_eq!((app.summary.errors, app.summary.warnings), (0, 1));
            assert_eq!(app.log_index.warnings, [2, 5]);
            assert_eq!(app.find.results.active().unwrap().line, 5);
            app.push_log_lines(super::LogKind::Error, "hidden hit");
            app.push_log_lines(super::LogKind::Warning, "visible hit");
            assert_eq!(app.find.results.hits.len(), 2);
            assert_eq!(app.find.results.hits[1].line, 7);
            cx.notify();
        }));
        click_log_filter(cx, "log-filter-warning");
        cx.update(|_, cx| assert_eq!(view.read(cx).find.results.hits.len(), 7));
        click_log_filter(cx, "log-filter-note");
        press(cx, "ctrl-a");
        cx.update(|_, cx| view.update(cx, |app, _| app.listing_lines.push("结果".into())));
        let area = bounds(cx, "log-panel");
        open_log_menu(cx, area.center());
        cx.update(|w, cx| w.within("popup-menu").click(3usize, cx));
        cx.run_until_parked();
        cx.update(|_, cx| view.update(cx, |app, _| {
            assert!(app.log_lines.is_empty());
            assert_eq!(app.listing_lines, ["结果"]);
            assert_eq!((app.summary.warnings, app.last_elapsed_ms), (1, Some(0)));
            assert!(app.log_selection.anchor == app.log_selection.head);
            assert!(app.log_jump.is_none() && app.log_preview.is_none());
            assert_eq!(app.log_index.len(), 0);
            assert!(app.log_index.filter.is_none() && app.find.results.hits.is_empty());
            app.push_log_lines(super::LogKind::Error, "new hit");
            assert_eq!(app.log_index.errors, [0]);
            assert_eq!(app.find.results.active().unwrap().line, 0);
        }));
    }

    #[gpui_kit::test]
    fn log_filter_goto_original_rows(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        append_run(&view, cx, &"normal\nNOTE: 测试\n".repeat(100));
        click_log_filter(cx, "log-filter-note");
        press(cx, "ctrl-g");
        cx.simulate_input("100");
        press(cx, "enter");
        let offset = cx.update(|_, cx| {
            let app = view.read(cx);
            assert_eq!(app.log_jump.unwrap().row, 99);
            assert_eq!(app.log_index.position(99), Some(49));
            let y = app.log_scroll.0.borrow().base_handle.offset().y;
            assert!(y < px(-700.) && y > px(-950.));
            y
        });
        press(cx, "ctrl-g");
        cx.simulate_input("151");
        press(cx, "escape");
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert_eq!(app.log_index.filter, Some(super::LogFilter::Note));
            assert_eq!(app.log_scroll.0.borrow().base_handle.offset().y, offset);
        });
        press(cx, "ctrl-g");
        cx.simulate_input("151");
        press(cx, "enter");
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert!(app.log_index.filter.is_none());
            assert_eq!(app.log_jump.unwrap().row, 150);
            assert!(app.log_scroll.0.borrow().base_handle.offset().y < px(-2400.));
        });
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
                assert_eq!(sel.text(&app.log_lines, &app.log_index), lines[..=row].join("\n"));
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
            assert_eq!(app.log_selection.text(&app.log_lines, &app.log_index), lines[..=26].join("\n"));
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
                assert_eq!(sel.text(&app.log_lines, &app.log_index), expected);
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
    fn explorer_toolbar_create_refresh_and_collapse(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let folder = root.join("程序");
        let program = folder.join("test.sas");
        let (view, cx) = open_workspace(cx, root);
        cx.update(|w, cx| {
            w.click("explorer-root", cx);
            assert!(view.read(cx).explorer.collapsed);
            w.hover("explorer-root", cx);
            let mut right = w.find("explorer-root").bounds().right();
            for id in ["explorer-new-file", "explorer-new-folder", "explorer-refresh", "explorer-collapse"] {
                let button = w.find(id).bounds();
                assert!(button.left() >= right);
                right = button.right();
            }
            assert!(right <= w.find("explorer-section").bounds().right());
            w.click("explorer-new-folder", cx);
            assert!(!view.read(cx).explorer.collapsed);
        });
        cx.update(|w, cx| w.input("程序", cx));
        press(cx, "enter");
        cx.run_until_parked();
        cx.update(|w, cx| {
            assert!(folder.is_dir());
            assert_eq!(view.read(cx).explorer.focused.as_ref(), Some(&folder));
            w.hover("explorer-root", cx);
            w.click("explorer-new-file", cx);
            assert_eq!(w.find("explorer-name").bounds().top(), w.find(("folder-row", 0usize)).bounds().bottom());
        });
        cx.update(|w, cx| w.input("test.sas", cx));
        press(cx, "enter");
        cx.run_until_parked();
        cx.update(|w, cx| {
            assert_eq!(fs::read(&program).unwrap().len(), 0);
            let tab = view.read(cx).active_tab().unwrap();
            assert_eq!(tab.path.as_ref(), Some(&program));
            assert!(tab.is_sas() && !tab.dirty);
            w.input("run;", cx);
        });
        cx.update(|w, cx| {
            assert!(view.read(cx).active_tab().unwrap().dirty);
            w.hover("explorer-root", cx);
            w.click("explorer-new-folder", cx);
        });
        cx.update(|w, cx| w.input("a/b", cx));
        press(cx, "enter");
        cx.run_until_parked();
        cx.update(|w, cx| {
            assert!(folder.join("a/b").is_dir());
            assert_eq!(view.read(cx).explorer.rows[2].depth, 2);
            let extra = folder.join("a/c.log");
            fs::write(&extra, "test").unwrap();
            w.hover("explorer-root", cx);
            w.click("explorer-refresh", cx);
        });
        cx.run_until_parked();
        cx.update(|w, cx| {
            let extra = folder.join("a/c.log");
            assert_eq!(view.read(cx).explorer.rows[3].path, extra);
            w.click(("file-row", 3usize), cx);
            w.hover("explorer-root", cx);
            w.click("explorer-collapse", cx);
            let tree = &view.read(cx).explorer;
            assert!(!tree.collapsed && tree.rows.len() == 1);
            assert!(tree.selected.is_empty() && tree.anchor.is_none());
            assert!(matches!(tree.rows[0].kind, super::FileKind::Folder { expanded: false }));
            w.click(("folder-row", 0usize), cx);
        });
        cx.run_until_parked();
        cx.update(|w, cx| {
            assert!(matches!(view.read(cx).explorer.rows[1].kind, super::FileKind::Folder { expanded: false }));
            w.click(("file-row", 2usize), cx);
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let tab = view.read(cx).active_tab().unwrap();
            assert!(tab.dirty);
            assert_eq!(tab.editor().unwrap().read(cx).value().as_str(), "run;");
        });
    }

    #[gpui_kit::test]
    fn explorer_toolbar_validation_retry_and_cancel(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        fs::create_dir(&root).unwrap();
        let existing = root.join("keep.sas");
        fs::write(&existing, "run;").unwrap();
        let (view, cx) = open_workspace(cx, &root);
        // GPUI 只在活动窗口中分发控件之间的焦点切换。
        cx.update(|w, _| w.activate_window());
        cx.run_until_parked();
        cx.update(|w, cx| {
            assert!(w.is_window_active());
            view.update(cx, |app, cx| {
                app.sidebar_width = super::SIDEBAR_MIN_WIDTH;
                cx.notify();
            });
            w.hover("explorer-root", cx);
            w.click("explorer-new-file", cx);
        });
        for name in ["", "../outside.sas", "bad:name", "aux.txt", "keep.sas"] {
            press(cx, "ctrl-a");
            if !name.is_empty() { cx.update(|w, cx| w.input(name, cx)); }
            press(cx, "enter");
            cx.run_until_parked();
            cx.update(|w, cx| {
                w.render_frame(cx);
                let edit = view.read(cx).explorer.creating.as_ref().unwrap();
                assert!(edit.error.is_some(), "{name}");
                assert!(edit.input.read(cx).focus_handle(cx).is_focused(w));
                assert!(w.find("explorer-create-error").bounds().size.width > px(0.));
            });
        }
        assert!(!dir.path().join("outside.sas").exists());
        assert_eq!(fs::read_to_string(&existing).unwrap(), "run;");
        press(cx, "ctrl-a");
        cx.update(|w, cx| w.input("ok.txt", cx));
        press(cx, "enter");
        cx.run_until_parked();
        cx.update(|w, cx| {
            assert!(root.join("ok.txt").is_file());
            w.hover("explorer-root", cx);
            w.click("explorer-new-folder", cx);
        });
        cx.update(|w, cx| {
            w.input("cancel", cx);
            w.press("escape", cx);
            assert!(!root.join("cancel").exists());
            assert!(view.read(cx).explorer.creating.is_none());
            w.hover("explorer-root", cx);
            w.click("explorer-new-file", cx);
        });
        cx.update(|w, cx| {
            w.input("draft", cx);
            w.click("explorer-new-folder", cx);
        });
        cx.update(|w, cx| {
            assert!(!root.join("draft").exists());
            w.input("new", cx);
        });
        cx.update(|w, cx| {
            w.render_frame(cx);
            let edit = view.read(cx).explorer.creating.as_ref().unwrap();
            assert!(edit.folder && edit.input.read(cx).focus_handle(cx).is_focused(w));
            assert_eq!(edit.input.read(cx).value().as_str(), "new");
            let handle = edit.input.read(cx).focus_handle(cx);
            view.update(cx, |app, cx| app.focus_active_editor(w, cx));
            assert!(!handle.is_focused(w));
            w.render_frame(cx);
        });
        cx.run_until_parked();
        assert!(root.join("new").is_dir());
    }

    #[gpui_kit::test]
    fn explorer_toolbar_targets_and_project_switch(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let next = tempfile::tempdir().unwrap();
        let root = dir.path();
        let folder = root.join("z");
        fs::create_dir(&folder).unwrap();
        let (view, cx) = open_workspace(cx, root);
        cx.update(|w, _| w.activate_window());
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.hover("explorer-root", cx);
            w.click("explorer-new-folder", cx);
        });
        cx.update(|w, cx| w.input("a", cx));
        cx.update(|w, cx| w.click(("folder-row", 0usize), cx));
        cx.run_until_parked();
        cx.update(|w, cx| {
            let tree = &view.read(cx).explorer;
            assert!(root.join("a").is_dir());
            assert_eq!(tree.focused.as_ref(), Some(&folder));
            assert!(matches!(tree.rows[1].kind, super::FileKind::Folder { expanded: true }));
            w.hover("explorer-root", cx);
            w.click("explorer-new-file", cx);
            assert_eq!(view.read(cx).explorer.creating.as_ref().unwrap().parent, folder);
        });
        cx.update(|w, cx| w.input("draft.sas", cx));
        cx.update(|w, cx| {
            w.click("explorer-refresh", cx);
            assert!(view.read(cx).explorer.creating.is_none());
            w.click("explorer-body", cx);
            w.hover("explorer-root", cx);
            w.click("explorer-new-file", cx);
            assert_eq!(view.read(cx).explorer.creating.as_ref().unwrap().parent, root);
        });
        cx.update(|w, cx| w.input("other.sas", cx));
        cx.update(|w, cx| {
            view.update(cx, |app, cx| app.open_project_path(&next.path().to_string_lossy(), w, cx));
            w.render_frame(cx);
        });
        cx.run_until_parked();
        assert!(!folder.join("draft.sas").exists());
        assert!(!root.join("other.sas").exists() && !next.path().join("other.sas").exists());
        cx.update(|_, cx| assert!(view.read(cx).explorer.creating.is_none()));
    }

    #[cfg(windows)]
    #[gpui_kit::test]
    fn explorer_toolbar_rejects_junction(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        let outside = dir.path().join("outside");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&outside).unwrap();
        let result = std::process::Command::new("cmd.exe").current_dir(dir.path())
            .args(["/D", "/C", "mklink", "/J", r"project\link", "outside"]).output().unwrap();
        assert!(result.status.success(), "{result:?}");
        assert_eq!(fs::canonicalize(root.join("link")).unwrap(), fs::canonicalize(&outside).unwrap());
        let (view, cx) = open_workspace(cx, &root);
        cx.update(|w, cx| {
            w.hover("explorer-root", cx);
            w.click("explorer-new-file", cx);
        });
        cx.update(|w, cx| w.input("link/nested/test.sas", cx));
        press(cx, "enter");
        cx.run_until_parked();
        cx.update(|_, cx| {
            let edit = view.read(cx).explorer.creating.as_ref().unwrap();
            assert_eq!(edit.error.as_deref(), Some("不能在文件或链接下新建"));
        });
        assert!(!outside.join("nested").exists());
    }

    #[gpui_kit::test]
    fn explorer_hover_and_click_across_full_row(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("src");
        fs::create_dir(&folder).unwrap();
        let note = folder.join("a.txt");
        let program = dir.path().join("b.sas");
        fs::write(&note, "hello").unwrap();
        fs::write(&program, "run;").unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let hover = |cx: &mut VisualTestContext, id: (&'static str, usize)| {
            let section = bounds(cx, "explorer-section");
            let row = bounds(cx, id);
            assert_eq!((row.left(), row.right()), (section.left(), section.right()));
            let pos = point(section.right() - px(16.), row.center().y);
            cx.simulate_mouse_move(pos, None, Modifiers::default());
            cx.update(|w, cx| {
                w.render_frame(cx);
                let expected = row.scale(w.scale_factor());
                assert!(w.painted_quads().iter().any(|q| {
                    q.background.as_solid() == Some(super::hsla(super::HOVER_BG))
                        && q.bounds.intersect(&q.content_mask.bounds) == expected
                }), "missing full-width hover background for {id:?}");
            });
            pos
        };
        let pos = hover(cx, ("folder-row", 0));
        cx.simulate_mouse_down(pos, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_up(pos, MouseButton::Left, Modifiers::default());
        cx.update(|_, cx| view.update(cx, |app, cx| {
            assert_eq!(app.explorer.rows[1].path, note);
            app.sidebar_width += 90.;
            app.project_settings.color_theme = "One Dark Pro".into();
            app.repaint_theme(cx);
            cx.notify();
        }));
        let pos = hover(cx, ("file-row", 1));
        cx.simulate_mouse_down(pos, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_up(pos, MouseButton::Left, Modifiers::default());
        cx.update(|_, cx| assert_eq!(view.read(cx).active_tab().unwrap().path.as_ref(), Some(&note)));
        let pos = hover(cx, ("file-row", 2));
        cx.simulate_mouse_down(pos, MouseButton::Right, Modifiers::default());
        cx.simulate_mouse_up(pos, MouseButton::Right, Modifiers::default());
        cx.run_until_parked();
        bounds(cx, "popup-menu");
        cx.update(|_, cx| assert_eq!(view.read(cx).explorer.selected, [program].into()));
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
        });
        cx.run_until_parked();
        cx.update(|w, cx| w.click(("folder-row", 1usize), cx));
        cx.run_until_parked();
        cx.update(|w, cx| {
            let rows = &view.read(cx).explorer.rows;
            assert_eq!(rows[2].depth, 2);
            assert_eq!(rows[2].path, note);
            w.click(("file-row", 2usize), cx);
        });
        cx.run_until_parked();
        cx.update(|w, cx| {
            let tab = view.read(cx).active_tab().unwrap();
            assert!(!tab.is_sas());
            assert_eq!(tab.path.as_ref(), Some(&note));
            w.press("f3", cx);
            assert!(view.read(cx).submitted_files.is_empty());
            w.press("ctrl-a", cx);
            w.input("new needle", cx);
            w.press("ctrl-s", cx);
        });
        cx.run_until_parked();
        cx.update(|w, cx| {
            assert_eq!(fs::read_to_string(&note).unwrap(), "new needle");
            let shift = Modifiers { shift: true, ..Default::default() };
            w.click_with_modifiers(("file-row", 4usize), shift, cx);
            let expected = [note.clone(), program.clone()].into();
            assert_eq!(view.read(cx).explorer.selected, expected);
            let extra = nested.join(".hidden");
            fs::write(&extra, "needle").unwrap();
            w.hover("explorer-root", cx);
            w.click("explorer-refresh", cx);
        });
        cx.run_until_parked();
        cx.update(|w, cx| {
            let shift = Modifiers { shift: true, ..Default::default() };
            let expected = [note.clone(), program.clone()].into();
            let extra = nested.join(".hidden");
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
        });
        cx.run_until_parked();
        cx.update(|w, cx| {
            let ctrl = Modifiers { control: true, ..Default::default() };
            w.click_with_modifiers(("file-row", 3usize), ctrl, cx);
            assert_eq!(view.read(cx).explorer.selected, [note.clone(), program.clone()].into());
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
        let next = tempfile::tempdir().unwrap();
        fs::write(next.path().join("README"), "hello").unwrap();
        cx.update(|w, cx| {
            assert_eq!(view.read(cx).search.results.as_ref().unwrap().files.len(), 2);
            view.update(cx, |app, cx| app.open_project_path(&next.path().to_string_lossy(), w, cx));
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert!(app.sidebar_visible && app.active_view == ActivityView::Explorer);
            assert!(app.explorer.selected.is_empty() && app.explorer.anchor.is_none());
            assert_eq!(app.explorer.rows.len(), 1);
            assert_eq!(app.explorer.rows[0].path, next.path().join("README"));
            assert!(app.active_tab().unwrap().path.is_none());
        });
    }

    fn assert_run_badge(cx: &mut VisualTestContext, row: usize, expected: Option<super::RunIssue>) {
        cx.update(|w, cx| {
            w.render_frame(cx);
            let file = w.find(("file-row", row)).bounds();
            for (id, issue, bg) in [
                ("file-error", super::RunIssue::Error, super::ERROR_BG),
                ("file-warning", super::RunIssue::Warning, super::WARNING_BG),
            ] {
                let badge = w.try_find((id, row));
                assert_eq!(badge.is_some(), expected == Some(issue), "{id} at row {row}");
                if let Some(badge) = badge {
                    let bounds = badge.bounds();
                    assert!(bounds.size.width > px(30.) && bounds.right() <= file.right());
                    assert!(file.right() - bounds.right() <= px(10.));
                    // GPUI 分块绘制圆角背景，分别检查左右边缘与中心的实际可见颜色。
                    let quads = w.painted_quads();
                    for x in [bounds.left() + px(2.), bounds.center().x, bounds.right() - px(2.)] {
                        let sample = point(x, bounds.center().y).scale(w.scale_factor());
                        assert!(quads.iter().any(|q| {
                            q.background.as_solid() == Some(super::hsla(bg))
                                && q.bounds.intersect(&q.content_mask.bounds).contains(&sample)
                        }), "missing {id} background at {sample:?}");
                    }
                }
            }
        });
    }

    #[gpui_kit::test]
    fn explorer_run_badge_priority_and_rerun(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("src").join("reports");
        fs::create_dir_all(&nested).unwrap();
        fs::write(nested.join("very_long_program_name_for_a_narrow_sidebar.sas"), "run;").unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (engine, commands, _events) = EngineHandle::channels();
        cx.update(|w, cx| {
            view.update(cx, |app, cx| {
                app.engine = engine;
                app.sidebar_width = super::SIDEBAR_MIN_WIDTH;
                cx.notify();
            });
            w.click(("folder-row", 0usize), cx);
        });
        cx.run_until_parked();
        cx.update(|w, cx| w.click(("folder-row", 1usize), cx));
        cx.run_until_parked();
        cx.update(|w, cx| w.click(("file-row", 2usize), cx));
        cx.run_until_parked();
        press(cx, "f3");
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, debug: false }) if code == "run;"));
        append_run(&view, cx, "WARNING: check\nERROR 180-322: invalid statement\n警告：检查");
        assert_run_badge(cx, 2, Some(super::RunIssue::Error));
        press(cx, "f3");
        assert_run_badge(cx, 2, None);
        append_run(&view, cx, "警告：请检查");
        assert_run_badge(cx, 2, Some(super::RunIssue::Warning));
        cx.update(|w, cx| {
            view.update(cx, |app, cx| app.clear_log(cx));
            w.hover("explorer-root", cx);
            w.click("explorer-refresh", cx);
        });
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.click(("folder-row", 1usize), cx);
            w.click(("folder-row", 1usize), cx);
        });
        cx.run_until_parked();
        assert_run_badge(cx, 2, Some(super::RunIssue::Warning));
        cx.update(|w, cx| view.update(cx, |app, cx| app.run_all(w, cx)));
        append_run(&view, cx, "NOTE: completed");
        assert_run_badge(cx, 2, None);
        cx.update(|_, cx| assert!(view.read(cx).run_issues.is_empty()));
    }

    #[gpui_kit::test]
    fn explorer_run_badge_tracks_selection_and_untitled_fifo(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("sub")).unwrap();
        fs::write(dir.path().join("same.sas"), "run;\nquit;").unwrap();
        fs::write(dir.path().join("sub/same.sas"), "data b; run;").unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (engine, commands, _events) = EngineHandle::channels();
        cx.update(|w, cx| view.update(cx, |app, cx| {
            app.engine = engine;
            app.focus_active_editor(w, cx);
            app.active_tab().unwrap().editor().unwrap().update(cx, |state, cx| {
                state.set_selected_range(0..4, cx);
            });
        }));
        press(cx, "f3");
        press(cx, "ctrl-n");
        press(cx, "f3"); // 空编辑器不能占用队列位置。
        cx.simulate_input("quit;");
        press(cx, "f3");
        cx.update(|w, cx| w.click(("folder-row", 0usize), cx));
        cx.run_until_parked();
        cx.update(|w, cx| w.click(("file-row", 1usize), cx));
        cx.run_until_parked();
        press(cx, "f3");
        for expected in ["run;", "quit;", "data b; run;"] {
            assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, debug: false }) if code == expected));
        }
        assert!(commands.try_recv().is_err());
        append_run(&view, cx, "错误：语句无效");
        assert_run_badge(cx, 2, Some(super::RunIssue::Error));
        assert_run_badge(cx, 1, None);
        append_run(&view, cx, "ERROR: untitled");
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert!(app.status == super::EngineStatus::Running);
            assert_eq!(app.run_issues.len(), 1);
            assert_eq!(app.submitted_files.front(), Some(&Some(dir.path().join("sub/same.sas"))));
        });
        append_run(&view, cx, "WARNING: check");
        assert_run_badge(cx, 1, Some(super::RunIssue::Warning));
        assert_run_badge(cx, 2, Some(super::RunIssue::Error));
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert!(app.submitted_files.is_empty() && app.status == super::EngineStatus::Ready);
        });
    }

    #[gpui_kit::test]
    fn explorer_run_badge_batch_failure_and_interleaved_f3(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        for (name, code) in [
            ("a.sas", "run;"), ("b.log", "skip"), ("c.sas", "  "),
            ("d.SAS", "quit;"), ("e.sas", "data e; run;"),
        ] {
            fs::write(dir.path().join(name), code).unwrap();
        }
        let (view, cx) = open_workspace(cx, dir.path());
        let (engine, commands, _events) = EngineHandle::channels();
        cx.update(|w, cx| {
            w.click(("file-row", 0usize), cx);
            let shift = Modifiers { shift: true, ..Default::default() };
            w.click_with_modifiers(("file-row", 4usize), shift, cx);
            view.update(cx, |app, cx| {
                app.auto_preload_catalog = false;
                app.engine = engine;
                app.run_explorer_selected(w, cx);
                assert_eq!(app.pending_runs.len(), 3);
            });
        });
        cx.run_until_parked();
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, debug: false }) if code == "run;"));
        assert!(commands.try_recv().is_err());
        cx.update(|w, cx| view.update(cx, |app, cx| {
            app.on_engine_event(EngineEvent::RunFailed("工作区尚未就绪".into()), w, cx);
        }));
        cx.run_until_parked();
        assert_run_badge(cx, 0, Some(super::RunIssue::Error));
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, debug: false }) if code == "quit;"));
        press(cx, "f3");
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, debug: false }) if code == "run;"));
        append_run(&view, cx, "WARNING: check");
        assert_run_badge(cx, 3, Some(super::RunIssue::Warning));
        assert_run_badge(cx, 0, None);
        assert!(commands.try_recv().is_err());
        append_run(&view, cx, "NOTE: completed");
        cx.run_until_parked();
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, debug: false }) if code == "data e; run;"));
        append_run(&view, cx, "");
        assert_run_badge(cx, 0, None);
        assert_run_badge(cx, 3, Some(super::RunIssue::Warning));
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert!(app.pending_runs.is_empty() && app.submitted_files.is_empty());
            assert_eq!(app.run_issues.len(), 1);
        });
    }

    #[gpui_kit::test]
    fn explorer_open_rtf_source_reuses_dirty_tab(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("b 报告.RtF");
        let source = r"{\rtf1\ansi{\b Test}\par \'d6\'d0}";
        fs::write(dir.path().join("a.sas"), "run;").unwrap();
        fs::write(&path, source).unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let open_source = |cx: &mut VisualTestContext| {
            cx.update(|w, cx| w.right_click(("file-row", 1usize), cx));
            cx.run_until_parked();
            cx.update(|w, cx| {
                w.render_frame(cx);
                w.within("popup-menu").click(0usize, cx);
            });
            cx.run_until_parked();
        };
        cx.update(|w, cx| {
            w.click(("file-row", 0usize), cx);
            w.click_with_modifiers(("file-row", 1usize), Modifiers { control: true, ..Default::default() }, cx);
        });
        cx.run_until_parked();
        open_source(cx);
        let editor = cx.update(|w, cx| {
            let app = view.read(cx);
            let tab = app.active_tab().unwrap();
            assert_eq!(tab.path.as_ref(), Some(&path));
            assert!(!tab.is_sas() && !tab.dirty);
            let editor = tab.editor().unwrap().clone();
            assert_eq!(editor.read(cx).value().to_string(), source);
            w.press("ctrl-a", cx);
            w.input("修改", cx);
            editor
        });
        cx.update(|w, cx| w.click(("file-row", 0usize), cx));
        cx.run_until_parked();
        open_source(cx);
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert_eq!(app.active_group().unwrap().tabs.len(), 2);
            let tab = app.active_tab().unwrap();
            assert!(tab.dirty);
            assert_eq!(tab.editor().unwrap().entity_id(), editor.entity_id());
            assert_eq!(editor.read(cx).value().to_string(), "修改");
        });
        assert_eq!(fs::read_to_string(path).unwrap(), source);
    }

    #[gpui_kit::test]
    fn explorer_properties_modal_shows_physical_path_for_file_folder_and_root(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("workspace");
        let sub = root.join("programs");
        let file = sub.join("hello.sas");
        fs::create_dir_all(&sub).unwrap();
        fs::write(&file, "data a; run;").unwrap();
        let expected_root = crate::projects::canonicalize_display_path(&root).unwrap();
        let expected_sub = crate::projects::canonicalize_display_path(&sub).unwrap();
        let expected_file = crate::projects::canonicalize_display_path(&file).unwrap();

        let (view, cx) = open_workspace(cx, &root);

        // 1. 根目录右键 -> 属性
        cx.update(|w, cx| w.right_click("explorer-root", cx));
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            // 根目录菜单：0 显示，1 sep，2 粘贴，3 sep，4 复制路径，5 复制相对路径，6 sep，7 属性
            w.within("popup-menu").click(7usize, cx);
        });
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            assert!(w.try_find("file-properties-modal").is_some());
            let modal = view.read(cx).file_properties.as_ref().unwrap();
            assert!(modal.is_folder);
            assert!(!modal.loading);
            assert_eq!(modal.physical_path.as_deref(), Ok(expected_root.as_str()));
            assert!(w.try_find("file-properties-physical-path-box").is_some());
            assert!(w.try_find("file-properties-entry-path-box").is_none());
            w.click("file-properties-done", cx);
        });
        cx.run_until_parked();
        cx.update(|_, cx| assert!(view.read(cx).file_properties.is_none()));

        // 2. 子文件夹右键 -> 属性（不污染 file selected）
        cx.update(|w, cx| w.right_click(("folder-row", 0usize), cx));
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            // 文件夹菜单：0 显示，1 sep，2 剪切，3 复制，4 粘贴，5 sep，6 复制路径，7 复制相对路径，8 sep，9 重命名，10 删除，11 sep，12 属性
            w.within("popup-menu").click(12usize, cx);
        });
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            let app = view.read(cx);
            assert!(app.explorer.selected.is_empty());
            let modal = app.file_properties.as_ref().unwrap();
            assert!(modal.is_folder);
            assert_eq!(modal.physical_path.as_deref(), Ok(expected_sub.as_str()));
            w.click("file-properties-close", cx);
        });
        cx.run_until_parked();
        cx.update(|_, cx| assert!(view.read(cx).file_properties.is_none()));

        // 3. 展开文件夹后，文件右键 -> 属性 -> 复制路径 -> Escape 关闭
        cx.update(|w, cx| w.click(("folder-row", 0usize), cx));
        cx.run_until_parked();
        cx.update(|w, cx| w.right_click(("file-row", 1usize), cx));
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            // 文件菜单：0 运行，1 查找和替换，2 sep，3 显示，4 sep，5 剪切，6 复制，7 sep，8 复制路径，9 复制相对路径，10 sep，11 重命名，12 删除，13 sep，14 属性
            w.within("popup-menu").click(14usize, cx);
        });
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            let modal = view.read(cx).file_properties.as_ref().unwrap();
            assert!(!modal.is_folder);
            assert_eq!(modal.physical_path.as_deref(), Ok(expected_file.as_str()));
            assert_eq!(modal.size_bytes, Some("data a; run;".len() as u64));
            w.click("file-properties-copy", cx);
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert!(view.read(cx).file_properties.as_ref().unwrap().copied);
            assert_eq!(
                cx.read_from_clipboard().and_then(|item| item.text()),
                Some(expected_file)
            );
        });
        press(cx, "escape");
        cx.run_until_parked();
        cx.update(|_, cx| assert!(view.read(cx).file_properties.is_none()));
    }

    #[cfg(windows)]
    #[gpui_kit::test]
    fn explorer_properties_modal_resolves_junction_target(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        let outside = dir.path().join("real_outside");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&outside).unwrap();
        let result = std::process::Command::new("cmd.exe")
            .current_dir(dir.path())
            .args(["/D", "/C", "mklink", "/J", r"project\link", "real_outside"])
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        let expected_target = crate::projects::canonicalize_display_path(&outside).unwrap();
        let expected_entry = crate::projects::clean_windows_path(&root.join("link").to_string_lossy());

        let (view, cx) = open_workspace(cx, &root);
        cx.update(|w, cx| {
            w.render_frame(cx);
            w.right_click(("special-row", 0usize), cx);
        });
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            // 链接菜单：0 显示，1 sep，2 复制路径，3 复制相对路径，4 sep，5 属性
            w.within("popup-menu").click(5usize, cx);
        });
        cx.run_until_parked();
        let corner = cx.update(|w, cx| {
            w.render_frame(cx);
            let modal = view.read(cx).file_properties.as_ref().unwrap();
            assert!(!modal.loading);
            assert!(modal.is_folder);
            assert_eq!(modal.kind_label, "符号链接 / 联接点（文件夹）");
            assert_eq!(modal.entry_path, expected_entry);
            assert_eq!(modal.physical_path.as_deref(), Ok(expected_target.as_str()));
            assert!(w.try_find("file-properties-physical-path-box").is_some());
            assert!(w.try_find("file-properties-entry-path-box").is_some());
            w.find("file-properties-backdrop").bounds().origin + point(px(12.), px(12.))
        });
        cx.simulate_click(corner, Modifiers::default());
        cx.run_until_parked();
        cx.update(|_, cx| assert!(view.read(cx).file_properties.is_none()));
    }

    #[gpui_kit::test]
    fn explorer_context_menu_reveal_and_copy_paths(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("ws");
        let sub = root.join("sub");
        let a = sub.join("a.sas");
        let b = sub.join("b.sas");
        fs::create_dir_all(&sub).unwrap();
        fs::write(&a, "run;").unwrap();
        fs::write(&b, "run;").unwrap();
        let (view, cx) = open_workspace(cx, &root);

        // 展开 sub
        cx.update(|w, cx| w.click(("folder-row", 0usize), cx));
        cx.run_until_parked();

        // 文件夹：在文件资源管理器中显示 (0)
        cx.update(|w, cx| w.right_click(("folder-row", 0usize), cx));
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            w.within("popup-menu").click(0usize, cx);
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(view.read(cx).last_revealed_paths, vec![sub.clone()]);
        });

        // 文件夹：复制路径 (6) / 复制相对路径 (7)
        cx.update(|w, cx| w.right_click(("folder-row", 0usize), cx));
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            w.within("popup-menu").click(6usize, cx);
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(
                cx.read_from_clipboard().and_then(|i| i.text()),
                Some(crate::projects::clean_windows_path(&sub.to_string_lossy()))
            );
        });
        cx.update(|w, cx| w.right_click(("folder-row", 0usize), cx));
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            w.within("popup-menu").click(7usize, cx);
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(
                cx.read_from_clipboard().and_then(|i| i.text()),
                Some("sub".to_string())
            );
        });

        // 文件：显示 (3)、多选复制路径 (8) 与复制相对路径 (9)
        cx.update(|w, cx| w.right_click(("file-row", 1usize), cx));
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            w.within("popup-menu").click(3usize, cx);
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(view.read(cx).last_revealed_paths, vec![sub.clone(), a.clone()]);
        });

        cx.update(|w, cx| {
            let ctrl = Modifiers { control: true, ..Default::default() };
            w.click(("file-row", 1usize), cx);
            w.click_with_modifiers(("file-row", 2usize), ctrl, cx);
            w.right_click(("file-row", 2usize), cx);
        });
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            w.within("popup-menu").click(8usize, cx);
        });
        cx.run_until_parked();
        let sep = if cfg!(windows) { "\r\n" } else { "\n" };
        cx.update(|_, cx| {
            let expected = format!(
                "{}{sep}{}",
                crate::projects::clean_windows_path(&a.to_string_lossy()),
                crate::projects::clean_windows_path(&b.to_string_lossy())
            );
            assert_eq!(cx.read_from_clipboard().and_then(|i| i.text()), Some(expected));
        });
        cx.update(|w, cx| w.right_click(("file-row", 2usize), cx));
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            w.within("popup-menu").click(9usize, cx);
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let expected = format!(
                "sub{}a.sas{sep}sub{}b.sas",
                std::path::MAIN_SEPARATOR,
                std::path::MAIN_SEPARATOR
            );
            assert_eq!(cx.read_from_clipboard().and_then(|i| i.text()), Some(expected));
        });
    }

    #[gpui_kit::test]
    fn explorer_context_menu_cut_copy_paste_file_and_folder(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("ws");
        let src = root.join("src");
        let dst = root.join("dst");
        let file = src.join("hello.sas");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&dst).unwrap();
        fs::write(&file, "data x; run;").unwrap();

        let (view, cx) = open_workspace(cx, &root);

        // 展开 src (index 1) 并打开文件
        cx.update(|w, cx| w.click(("folder-row", 1usize), cx));
        cx.run_until_parked();
        cx.update(|w, cx| w.click(("file-row", 2usize), cx));
        cx.run_until_parked();

        // 复制文件 (6) -> 粘贴到 dst (folder-row 0 -> item 4)
        cx.update(|w, cx| w.right_click(("file-row", 2usize), cx));
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            w.within("popup-menu").click(6usize, cx);
        });
        cx.run_until_parked();
        cx.update(|w, cx| w.right_click(("folder-row", 0usize), cx));
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            w.within("popup-menu").click(4usize, cx);
        });
        cx.run_until_parked();
        assert_eq!(fs::read_to_string(dst.join("hello.sas")).unwrap(), "data x; run;");

        // 再次粘贴到 dst -> 自动递增 hello copy.sas
        cx.update(|w, cx| w.right_click(("folder-row", 0usize), cx));
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            w.within("popup-menu").click(4usize, cx);
        });
        cx.run_until_parked();
        assert_eq!(fs::read_to_string(dst.join("hello copy.sas")).unwrap(), "data x; run;");

        // 剪切 src 文件夹 -> Escape 取消剪切
        let src_row = cx.update(|_, cx| {
            view.read(cx).explorer.rows.iter().position(|r| r.path == src).unwrap()
        });
        cx.update(|w, cx| w.right_click(("folder-row", src_row), cx));
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            w.within("popup-menu").click(2usize, cx);
        });
        cx.run_until_parked();
        cx.update(|w, cx| {
            assert!(view.read(cx).is_explorer_cut(&src));
            assert!(view.read(cx).is_explorer_cut(&file));
            let focus = view.read(cx).explorer_focus.clone();
            focus.focus(w, cx);
        });
        press(cx, "escape");
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert!(view.read(cx).explorer_clipboard.is_none());
            assert!(!view.read(cx).is_explorer_cut(&src));
        });

        // 重新剪切 src -> 粘贴到 dst -> 打开的标签路径同步更新，剪贴板清空
        cx.update(|w, cx| w.right_click(("folder-row", src_row), cx));
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            w.within("popup-menu").click(2usize, cx);
        });
        cx.run_until_parked();
        cx.update(|w, cx| w.right_click(("folder-row", 0usize), cx));
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            w.within("popup-menu").click(4usize, cx);
        });
        cx.run_until_parked();
        assert!(!src.exists());
        assert!(dst.join("src/hello.sas").exists());
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert!(app.explorer_clipboard.is_none());
            assert_eq!(app.active_tab().unwrap().path.as_ref(), Some(&dst.join("src/hello.sas")));
        });
    }

    #[gpui_kit::test]
    fn explorer_context_menu_rename_inline_and_updates_open_tab(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("ws");
        let folder = root.join("mod_a");
        let a = folder.join("adae.sas");
        let b = folder.join("adsl.sas");
        fs::create_dir_all(&folder).unwrap();
        fs::write(&a, "data adae; run;").unwrap();
        fs::write(&b, "data adsl; run;").unwrap();

        let (view, cx) = open_workspace(cx, &root);

        cx.update(|w, cx| w.click(("folder-row", 0usize), cx));
        cx.run_until_parked();
        cx.update(|w, cx| w.click(("file-row", 1usize), cx));
        cx.run_until_parked();

        // 右键重命名 (11)：初始选中主名 adae，按 F2 切换选区
        cx.update(|w, cx| w.right_click(("file-row", 1usize), cx));
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            w.within("popup-menu").click(11usize, cx);
        });
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            assert!(w.try_find("explorer-rename").is_some());
            let edit = view.read(cx).explorer.renaming.as_ref().unwrap();
            assert_eq!(edit.input.read(cx).selected_range(), 0..4);
        });
        press(cx, "f2");
        cx.run_until_parked();
        cx.update(|_, cx| {
            let edit = view.read(cx).explorer.renaming.as_ref().unwrap();
            assert_eq!(edit.input.read(cx).selected_range(), 0..8);
        });
        press(cx, "f2");
        cx.run_until_parked();
        cx.update(|_, cx| {
            let edit = view.read(cx).explorer.renaming.as_ref().unwrap();
            assert_eq!(edit.input.read(cx).selected_range(), 5..8);
        });
        // 输入同名冲突 adsl.sas 并回车 -> 显示错误
        press(cx, "f2");
        cx.update(|w, cx| w.input("adsl", cx));
        press(cx, "enter");
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            assert!(w.try_find("explorer-rename-error").is_some());
        });
        // 改为合法名 adae_v2.sas 并回车 -> 重命名并更新打开的标签
        press(cx, "ctrl-a");
        cx.update(|w, cx| w.input("adae_v2.sas", cx));
        press(cx, "enter");
        cx.run_until_parked();
        let renamed_file = folder.join("adae_v2.sas");
        assert!(!a.exists());
        assert!(renamed_file.exists());
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert!(app.explorer.renaming.is_none());
            let tab = app.active_tab().unwrap();
            assert_eq!(tab.path.as_ref(), Some(&renamed_file));
            assert_eq!(tab.title, "adae_v2.sas");
        });

        // 键盘 F2 重命名文件夹 -> 更新内部打开标签路径
        cx.update(|w, cx| {
            view.update(cx, |app, cx| {
                app.explorer.focused = Some(folder.clone());
                app.explorer_focus.focus(w, cx);
                cx.notify();
            });
        });
        press(cx, "f2");
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            assert!(w.try_find("explorer-rename").is_some());
            w.input("mod_b", cx);
        });
        press(cx, "enter");
        cx.run_until_parked();
        assert!(!folder.exists());
        let renamed_inside = root.join("mod_b/adae_v2.sas");
        assert!(renamed_inside.exists());
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert_eq!(app.active_tab().unwrap().path.as_ref(), Some(&renamed_inside));
        });

        // F2 开始重命名后 Escape 取消
        press(cx, "f2");
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            assert!(w.try_find("explorer-rename").is_some());
        });
        press(cx, "escape");
        cx.run_until_parked();
        cx.update(|_, cx| assert!(view.read(cx).explorer.renaming.is_none()));
    }

    #[gpui_kit::test]
    fn explorer_context_menu_delete_confirms_and_closes_tabs(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("ws");
        let folder = root.join("to_del");
        let nested = folder.join("inner.sas");
        let file = root.join("single.sas");
        fs::create_dir_all(&folder).unwrap();
        fs::write(&nested, "run;").unwrap();
        fs::write(&file, "data a; run;").unwrap();

        let (view, cx) = open_workspace(cx, &root);

        // 打开 single.sas 并产生未保存修改
        cx.update(|w, cx| w.click(("file-row", 1usize), cx));
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.input("/* dirty */", cx);
        });
        cx.run_until_parked();

        // 右键删除 (12) -> 弹出确认框并显示脏文件警告 -> Escape 取消不删除
        cx.update(|w, cx| w.right_click(("file-row", 1usize), cx));
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            w.within("popup-menu").click(12usize, cx);
        });
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            assert!(w.try_find("explorer-delete-modal").is_some());
            assert!(w.try_find("explorer-delete-dirty-warning").is_some());
            assert_eq!(view.read(cx).explorer_delete_modal.as_ref().unwrap().dirty_count, 1);
        });
        press(cx, "escape");
        cx.run_until_parked();
        assert!(file.exists());
        cx.update(|_, cx| assert!(view.read(cx).explorer_delete_modal.is_none()));

        // 再次右键删除 -> 点击确认 -> 文件删除且标签关闭
        cx.update(|w, cx| w.right_click(("file-row", 1usize), cx));
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            w.within("popup-menu").click(12usize, cx);
        });
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            w.click("explorer-delete-confirm", cx);
        });
        cx.run_until_parked();
        assert!(!file.exists());
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert!(app.explorer_delete_modal.is_none());
            assert!(
                app.groups
                    .iter()
                    .flat_map(|g| g.tabs.iter())
                    .all(|t| t.path.as_ref() != Some(&file))
            );
        });

        // 文件夹右键删除 (10) -> 确认递归删除
        cx.update(|w, cx| w.right_click(("folder-row", 0usize), cx));
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            w.within("popup-menu").click(10usize, cx);
        });
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            w.click("explorer-delete-confirm", cx);
        });
        cx.run_until_parked();
        assert!(!folder.exists());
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
        cx.update(|w, cx| w.click(("folder-row", 0usize), cx));
        cx.run_until_parked();
        cx.update(|w, cx| {
            assert!(matches!(view.read(cx).explorer.rows[1].kind, super::FileKind::Hint("空文件夹")));
            w.click(("folder-row", 0usize), cx);
            w.click(("file-row", 1usize), cx);
            w.click(("file-row", 2usize), cx);
        });
        cx.run_until_parked();
        cx.update(|w, cx| {
            assert_eq!(view.read(cx).active_group().unwrap().tabs.len(), 1);
            w.click(("file-row", 3usize), cx);
            let ctrl = Modifiers { control: true, ..Default::default() };
            w.click_with_modifiers(("file-row", 4usize), ctrl, cx);
        });
        cx.run_until_parked();
        cx.update(|w, cx| {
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
        let editor = cx.update(|_, cx| {
            let app = view.read(cx);
            assert!(app.search.only.is_none() && app.search.results.is_none());
            assert!(app.search.query.read(cx).value().is_empty());
            app.active_tab().unwrap().editor().unwrap().clone()
        });
        for (key, replace) in [("ctrl-f", false), ("ctrl-h", true)] {
            press(cx, key);
            cx.update(|w, cx| {
                let panel = &view.read(cx).find;
                assert_eq!(panel.target, Some(FindTarget::Editor(editor.entity_id())));
                assert_eq!(panel.replace_mode, replace);
                assert!(panel.input.read(cx).focus_handle(cx).is_focused(w));
                assert!(!editor.read(cx).search_session().open);
            });
        }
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
            view.update(cx, |app, cx| app.open_path(alias, w, cx));
        });
        cx.run_until_parked();
        cx.update(|w, cx| {
            let app = view.read(cx);
            assert_eq!(app.active_group().unwrap().tabs.len(), 1);
            assert!(app.active_tab().unwrap().dirty);
            let selected = super::workspace_file_path(dir.path(), dir.path().join("draft.sas"));
            view.update(cx, |app, _| app.search.only = Some([selected].into()));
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
        });
        cx.run_until_parked();
        cx.update(|w, cx| {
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
        });
        cx.run_until_parked();
        cx.update(|w, cx| {
            let tab = view.read(cx).active_tab().unwrap();
            assert!(tab.dirty);
            let editor = tab.editor().unwrap().clone();
            assert_eq!(editor.read(cx).text().to_string(), "new draft");
            w.press("ctrl-z", cx);
            assert_eq!(editor.read(cx).text().to_string(), "old draft");
        });
    }

    #[gpui_kit::test]
    fn new_sas_file_saves_with_utf8_bom(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let (view, cx) = open_workspace(cx, root);
        let code = "data test;\n  x = 1;\nrun;\n";
        let (gid, idx) = cx.update(|_, cx| {
            let app = view.read(cx);
            let group = app.active_group().unwrap();
            (group.id, group.active_tab)
        });
        let new_path = root.join("new.sas");
        view.update(cx, |app, cx| {
            app.finish_save(new_path.clone(), code.into(), gid, idx, cx);
        });
        cx.run_until_parked();
        let bytes = fs::read(&new_path).unwrap();
        assert_eq!(bytes, [b"\xEF\xBB\xBF".as_slice(), code.as_bytes()].concat());

        // 已存在的非空文件保持原编码，不额外添加 BOM。
        let legacy = root.join("legacy.sas");
        fs::write(&legacy, "run;").unwrap();
        view.update(cx, |app, cx| {
            app.finish_save(legacy.clone(), "quit;".into(), gid, idx, cx);
        });
        cx.run_until_parked();
        assert_eq!(fs::read(&legacy).unwrap(), b"quit;");

        // 资源管理器新建的空 .sas 文件首次保存时补上 BOM。
        let empty = root.join("EMPTY.SAS");
        fs::write(&empty, "").unwrap();
        view.update(cx, |app, cx| {
            app.finish_save(empty.clone(), "run;".into(), gid, idx, cx);
        });
        cx.run_until_parked();
        assert_eq!(fs::read(&empty).unwrap(), b"\xEF\xBB\xBFrun;");

        assert_eq!(super::editor_save_bytes(&root.join("note.txt"), "text", true), b"text");
        assert_eq!(
            super::editor_save_bytes(&root.join("bom.sas"), "\u{feff}run;", true),
            "\u{feff}run;".as_bytes()
        );
    }

    fn mock_iom(
        view: &Entity<IdeApp>,
        cx: &mut VisualTestContext,
    ) -> (std::sync::mpsc::Receiver<Command>, async_channel::Sender<EngineEvent>) {
        let (engine, commands, events) = EngineHandle::channels();
        cx.update(|w, cx| {
            view.update(cx, |app, cx| {
                if let Ok(mut slot) = app.catalog_engine_tx.write() {
                    *slot = engine.command_sender();
                }
                app.auto_preload_catalog = false;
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
    fn libraries_resize_explorer_and_reset(cx: &mut TestAppContext) {
        fn drag(cx: &mut VisualTestContext, dy: f32) -> Bounds<Pixels> {
            let start = bounds(cx, "sash-libraries").center();
            cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
            for distance in [dy.signum() * 5., dy] {
                let pos = start + point(px(0.), px(distance));
                cx.simulate_mouse_move(pos, Some(MouseButton::Left), Modifiers::default());
                cx.update(|w, cx| w.render_frame(cx));
            }
            cx.simulate_mouse_up(start + point(px(0.), px(dy)), MouseButton::Left, Modifiers::default());
            bounds(cx, "libraries-section")
        }

        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("resize.sas"), "run;").unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (commands, events) = mock_iom(&view, cx);
        events.try_send(EngineEvent::WorkspaceReady {
            info: "mock IOM".into(), libraries: Ok(libs(&["WORK"])),
        }).unwrap();
        cx.run_until_parked();
        let initial = bounds(cx, "libraries-section");
        let tree = bounds(cx, "explorer-section");
        assert_eq!(initial.size.height, px(super::LIBRARIES_DEFAULT_HEIGHT));
        assert_eq!(bounds(cx, "sash-libraries").top(), initial.top());
        let taller = drag(cx, -80.);
        assert_eq!(taller.bottom(), initial.bottom());
        assert_eq!(taller.size.width, initial.size.width);
        assert_eq!(taller.size.height, initial.size.height + px(80.));
        assert_eq!(bounds(cx, "explorer-section").size.height, tree.size.height - px(80.));
        cx.update(|w, cx| {
            w.click("explorer-root", cx);
            assert!(view.read(cx).explorer.collapsed);
            view.update(cx, |app, cx| app.activate_view(ActivityView::Search, w, cx));
            w.render_frame(cx);
            assert!(w.try_find("sash-libraries").is_none());
            view.update(cx, |app, cx| app.activate_view(ActivityView::Explorer, w, cx));
        });
        assert_eq!(bounds(cx, "libraries-section"), taller);
        let min = px(super::SIDEBAR_SECTION_MIN_HEIGHT);
        let viewport = cx.update(|w, _| w.viewport_size());
        let largest = drag(cx, -f32::from(viewport.height));
        assert_eq!(largest.top(), tree.top() + min);
        cx.simulate_resize(gpui_kit::size(viewport.width, viewport.height - px(100.)));
        assert_eq!(bounds(cx, "explorer-section").size.height, min);
        assert_eq!(bounds(cx, "libraries-section").size.height, largest.size.height - px(100.));
        cx.simulate_resize(viewport);
        assert_eq!(bounds(cx, "libraries-section"), largest);
        assert_eq!(drag(cx, f32::from(viewport.height)).size.height, min);
        cx.update(|w, cx| {
            w.click(("library-row", 0usize), cx);
            assert!(matches!(commands.try_recv(), Ok(Command::LoadLibrary { lib }) if lib == "WORK"));
            w.click("libraries-refresh", cx);
            assert!(matches!(commands.try_recv(), Ok(Command::RefreshLibraries)));
        });
        let position = bounds(cx, "sash-libraries").center();
        cx.simulate_event(gpui_kit::MouseDownEvent {
            button: MouseButton::Left, position, click_count: 2,
            modifiers: Modifiers::default(), first_mouse: false,
        });
        cx.simulate_event(gpui_kit::MouseUpEvent {
            button: MouseButton::Left, position, click_count: 2, modifiers: Modifiers::default(),
        });
        assert_eq!(bounds(cx, "libraries-section"), initial);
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
        events.try_send(EngineEvent::RunStarted { debug: false }).unwrap();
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
            assert_eq!(warning.kind, super::LogKind::IdeWarning);
            assert!(app.log_index.warnings.is_empty());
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

    #[gpui_kit::test]
    fn libraries_reset_automatically_on_project_switch(cx: &mut TestAppContext) {
        let dir_a = tempfile::tempdir().unwrap();
        let dir_b = tempfile::tempdir().unwrap();
        fs::write(dir_a.path().join("a.sas"), "run;").unwrap();
        fs::write(dir_b.path().join("b.sas"), "run;").unwrap();
        let (view, cx) = open_workspace(cx, dir_a.path());
        let (commands, events) = mock_iom(&view, cx);

        events
            .try_send(EngineEvent::WorkspaceReady {
                info: "mock IOM".into(),
                libraries: Ok(libs(&["RAWDATA1", "SASHELP", "WORK"])),
            })
            .unwrap();
        cx.run_until_parked();
        cx.update(|w, cx| {
            view.update(cx, |app, _| {
                app.cached_libs.insert(
                    "RAWDATA1".into(),
                    crate::sas::engine::CachedLibState {
                        lib: "RAWDATA1".into(),
                        cached_tables: 2,
                        full_cached: true,
                    },
                );
            });
            w.render_frame(cx);
            w.click(("library-row", 0usize), cx);
            assert!(matches!(commands.try_recv(), Ok(Command::LoadLibrary { lib }) if lib == "RAWDATA1"));
        });
        events
            .try_send(EngineEvent::LibraryMembers {
                lib: "RAWDATA1".into(),
                result: Ok(vec![DatasetInfo {
                    lib: "RAWDATA1".into(),
                    name: "AE".into(),
                    ..Default::default()
                }]),
            })
            .unwrap();
        cx.run_until_parked();

        // 切换到项目 B：应立即清空库状态并发送 ResetLibraries
        cx.update(|w, cx| {
            view.update(cx, |app, cx| {
                app.open_project_path(&dir_b.path().to_string_lossy(), w, cx);
            });
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert!(app.resetting_libraries);
            assert!(app.libraries.is_empty());
            assert!(app.library_members.is_empty());
            assert!(app.cached_libs.is_empty());
            assert!(matches!(commands.try_recv(), Ok(Command::ResetLibraries)));
        });

        // 模拟引擎重置完成
        events
            .try_send(EngineEvent::LibrariesReset {
                libraries: Ok(libs(&["SASHELP", "WORK"])),
                cleared_libs: 1,
                notice: Ok("已重置逻辑库：清除 1 个自定义库并清空 WORK".into()),
            })
            .unwrap();
        cx.run_until_parked();
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert!(!app.resetting_libraries);
            let names: Vec<&str> = app.libraries.iter().map(|l| l.name.as_str()).collect();
            assert_eq!(names, vec!["SASHELP", "WORK"]);
            assert!(app.status_detail.contains("已重置逻辑库"));
        });

        // 重新打开同一个项目 B：不应再次触发 ResetLibraries
        cx.update(|w, cx| {
            view.update(cx, |app, cx| {
                app.open_project_path(&dir_b.path().to_string_lossy(), w, cx);
            });
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert!(!view.read(cx).resetting_libraries);
            assert!(commands.try_recv().is_err());
        });
    }

    #[gpui_kit::test]
    fn libraries_manual_reset_button_clears_state_and_closes_dataset_tabs(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("test.sas"), "saved").unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (commands, events) = mock_iom(&view, cx);
        let ds = DatasetInfo {
            lib: "RAWDATA1".into(),
            name: "AE".into(),
            updated: true,
            ..Default::default()
        };
        events
            .try_send(EngineEvent::WorkspaceReady {
                info: "mock IOM".into(),
                libraries: Ok(libs(&["RAWDATA1", "WORK"])),
            })
            .unwrap();
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.press("ctrl-a", cx);
            w.input("draft", cx);
            w.click(("library-row", 0usize), cx);
            assert!(matches!(commands.try_recv(), Ok(Command::LoadLibrary { lib }) if lib == "RAWDATA1"));
        });
        events
            .try_send(EngineEvent::LibraryMembers {
                lib: "RAWDATA1".into(),
                result: Ok(vec![ds.clone()]),
            })
            .unwrap();
        cx.run_until_parked();
        cx.update(|w, cx| {
            view.update(cx, |app, _| {
                app.datasets = vec![ds];
                app.cached_libs.insert(
                    "RAWDATA1".into(),
                    crate::sas::engine::CachedLibState {
                        lib: "RAWDATA1".into(),
                        cached_tables: 1,
                        full_cached: true,
                    },
                );
            });
            w.render_frame(cx);
            w.click(("library-dataset-row", 1usize), cx);
            assert!(view.read(cx).active_tab().unwrap().is_dataset());
            // Drain LoadDataset triggered by opening the dataset tab.
            assert!(matches!(commands.try_recv(), Ok(Command::LoadDataset { .. })));
            w.click("libraries-reset", cx);
            assert!(matches!(commands.try_recv(), Ok(Command::ResetLibraries)));
            let app = view.read(cx);
            assert!(app.resetting_libraries);
            assert!(app.libraries.is_empty());
            assert!(app.library_members.is_empty());
            assert!(app.datasets.is_empty());
            assert!(app.cached_libs.is_empty());
            assert_eq!(app.active_group().unwrap().tabs.len(), 1);
            let tab = app.active_tab().unwrap();
            assert!(tab.dirty);
            assert_eq!(tab.editor().unwrap().read(cx).text().to_string(), "draft");
        });
        events
            .try_send(EngineEvent::LibrariesReset {
                libraries: Ok(libs(&["SASHELP", "WORK"])),
                cleared_libs: 1,
                notice: Ok("已重置逻辑库：清除 1 个自定义库并清空 WORK".into()),
            })
            .unwrap();
        cx.run_until_parked();
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert!(!app.resetting_libraries);
            let names: Vec<&str> = app.libraries.iter().map(|l| l.name.as_str()).collect();
            assert_eq!(names, vec!["SASHELP", "WORK"]);
        });
    }

    #[gpui_kit::test]
    fn streaming_log_chunks_update_log_index_summary_and_issue_incrementally(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("stream_test.sas");
        fs::write(&file, "run;").unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (_commands, events) = mock_iom(&view, cx);
        cx.update(|_, cx| {
            view.update(cx, |app, _| {
                app.submitted_files.push_back(Some(file.clone()));
            });
        });

        events.try_send(EngineEvent::RunStarted { debug: false }).unwrap();
        events.try_send(EngineEvent::LogChunk("NOTE: 第一行\r".into())).unwrap();
        cx.run_until_parked();
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert!(app.status == super::EngineStatus::Running);
            assert_eq!(app.log_lines.len(), 0);
            assert_eq!(app.summary.notes, 0);
        });

        events.try_send(EngineEvent::LogChunk("\n      续行\r\nWARNING: 注意\r\n".into())).unwrap();
        cx.run_until_parked();
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert_eq!(app.log_lines.len(), 3);
            assert_eq!(app.log_index.len(), 3);
            assert_eq!(app.log_lines[0].kind, super::LogKind::Note);
            assert_eq!(app.log_lines[1].kind, super::LogKind::Note);
            assert_eq!(app.log_lines[2].kind, super::LogKind::Warning);
            assert_eq!((app.summary.notes, app.summary.warnings), (2, 1));
        });

        events.try_send(EngineEvent::LogChunk("ERROR: 末尾无换行".into())).unwrap();
        events.try_send(EngineEvent::RunFinished {
            log: String::new(),
            listing: String::new(),
            elapsed: std::time::Duration::from_millis(120),
            datasets: Ok(vec![]),
            libraries: Ok(vec![]),
        }).unwrap();
        cx.run_until_parked();
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert!(app.status == super::EngineStatus::Ready);
            assert_eq!(app.log_lines.len(), 4);
            assert_eq!(app.log_lines[3].kind, super::LogKind::Error);
            assert_eq!(app.log_lines[3].text, "ERROR: 末尾无换行");
            assert_eq!((app.summary.errors, app.summary.warnings, app.summary.notes), (1, 1, 2));
            assert!(matches!(app.run_issues.get(&file), Some(super::RunIssue::Error)));
            assert!(app.log_lines.iter().all(|l| !l.text.contains("没有日志输出")));
        });
    }

    #[gpui_kit::test]
    fn dataset_properties_multi_select_menu_and_preview(cx: &mut TestAppContext) {
        use gpui_kit::component::WindowExt as _;
        let dir = tempfile::tempdir().unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (commands, events) = mock_iom(&view, cx);
        let datasets = [("WORK", "A", 0, 2, "空表"), ("WORK", "B", 3, 6, ""),
                        ("OUT", "A", 50001, 81, "受试者数据"), ("OUT", "C", 8, 1, "")]
            .into_iter().map(|(lib, name, nobs, nvar, label)| DatasetInfo {
                lib: lib.into(), name: name.into(), label: label.into(), nobs, nvar, updated: true,
            }).collect();
        events.try_send(EngineEvent::RunFinished {
            log: String::new(), listing: String::new(), elapsed: Default::default(),
            datasets: Ok(datasets), libraries: Ok(vec![]),
        }).unwrap();
        cx.run_until_parked();
        cx.update(|w, cx| w.click("bottom-tab-datasets", cx));
        let click = |cx: &mut VisualTestContext, ix: usize, mods: Modifiers| {
            let pos = bounds(cx, ("dataset-row", ix)).center();
            cx.simulate_mouse_down(pos, MouseButton::Left, mods);
            cx.simulate_mouse_up(pos, MouseButton::Left, mods);
            cx.run_until_parked();
        };
        let selected = |cx: &mut VisualTestContext| cx.update(|_, cx| {
            view.read(cx).dataset_selection.rows.iter().copied().collect::<Vec<_>>()
        });
        let ctrl = Modifiers { control: true, ..Default::default() };
        let shift = Modifiers { shift: true, ..Default::default() };
        press(cx, "ctrl-a");
        assert_eq!(selected(cx), [0, 1, 2, 3]);
        click(cx, 2, ctrl);
        assert_eq!(selected(cx), [0, 1, 3]);
        click(cx, 0, shift);
        assert_eq!(selected(cx), [0, 1, 2]);
        click(cx, 3, shift);
        assert_eq!(selected(cx), [2, 3]);
        click(cx, 3, ctrl);
        click(cx, 0, ctrl);
        assert_eq!(selected(cx), [0, 2]);
        for (ix, expected) in [(2usize, vec![0, 2]), (1, vec![1])] {
            let pos = bounds(cx, ("dataset-row", ix)).center();
            cx.simulate_mouse_down(pos, MouseButton::Right, Modifiers::default());
            cx.simulate_mouse_up(pos, MouseButton::Right, Modifiers::default());
            cx.run_until_parked();
            assert_eq!(selected(cx), expected);
            cx.update(|w, cx| {
                w.render_frame(cx);
                let app = view.read(cx);
                let table = app.dataset_selection.properties(&app.datasets);
                assert_eq!(table.columns, ["逻辑库", "数据集", "行数", "列数", "标签"]);
                if ix == 2 {
                    assert_eq!(table.rows[0], ["WORK", "A", "0", "2", "空表"]);
                    assert_eq!(table.rows[1], ["OUT", "A", "50001", "81", "受试者数据"]);
                } else {
                    assert_eq!(table.rows[0], ["WORK", "B", "3", "6", ""]);
                }
                w.within("popup-menu").click(0usize, cx);
            });
            cx.run_until_parked();
            let area = bounds(cx, "dataset-properties");
            assert!(area.size.width > px(500.) && area.size.height > px(60.));
            press(cx, "escape");
            cx.update(|w, cx| assert!(!w.has_active_dialog(cx)));
            assert_eq!(selected(cx), expected);
        }
        assert!(commands.try_recv().is_err(), "多选和属性不应读取数据或提交代码");
        click(cx, 0, Modifiers::default());
        assert_eq!(selected(cx), [0]);
        assert!(matches!(commands.try_recv(), Ok(Command::LoadDataset { lib, name, .. })
            if lib == "WORK" && name == "A"));
        assert!(commands.try_recv().is_err());
    }

    #[gpui_kit::test]
    fn dataset_selection_reset_on_refresh_clear_and_reconnect(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        cx.update(|w, cx| view.update(cx, |app, cx| {
            for i in 0..3 {
                app.datasets = vec![DatasetInfo { name: "OLD".into(), ..Default::default() }];
                app.dataset_selection.click(0, Modifiers::default());
                app.clear_log(cx);
                assert_eq!(app.dataset_selection.rows.len(), 1);
                match i {
                    0 => app.on_engine_event(EngineEvent::RunFinished {
                        log: String::new(), listing: String::new(), elapsed: Default::default(),
                        datasets: Ok(vec![DatasetInfo { name: "NEW".into(), ..Default::default() }]),
                        libraries: Ok(vec![]),
                    }, w, cx),
                    1 => app.clear_output(cx),
                    _ => app.clear_workspace_data(cx),
                }
                assert!(app.dataset_selection.rows.is_empty());
                assert!(app.dataset_selection.anchor.is_none());
            }
        }));
    }

    #[gpui_kit::test]
    fn results_tab_lists_output_files_and_fetches_remote_on_click(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("out.sas"), "run;").unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (commands, events) = mock_iom(&view, cx);

        let remote_rtf = r"\\nonexistent-saside-host\share\table1.rtf".to_string();
        let remote_pdf = r"\\nonexistent-saside-host\share\report1.pdf".to_string();
        events.try_send(EngineEvent::RunStarted { debug: false }).unwrap();
        events.try_send(EngineEvent::OutputFiles(vec![
            super::OutputFileInfo { path: remote_rtf.clone(), kind: "RTF".into() },
            super::OutputFileInfo { path: remote_pdf.clone(), kind: "PDF".into() },
        ])).unwrap();
        events.try_send(EngineEvent::RunFinished {
            log: "NOTE: ok".into(),
            listing: String::new(),
            elapsed: std::time::Duration::from_millis(20),
            datasets: Ok(vec![]),
            libraries: Ok(vec![]),
        }).unwrap();
        cx.run_until_parked();

        cx.update(|w, cx| {
            w.click("bottom-tab-listing", cx);
            w.render_frame(cx);
            assert!(w.try_find(("output-file-row", 0usize)).is_some());
            assert!(w.try_find(("output-file-row", 1usize)).is_some());
            w.click(("output-file-row", 1usize), cx);
            assert_eq!(
                view.read(cx).fetching_output_file.as_deref(),
                Some(remote_pdf.as_str())
            );
            // RTF 行有“转 PDF”按钮，PDF 行没有。
            assert!(w.try_find(("output-file-pdf", 0usize)).is_some());
            assert!(w.try_find(("output-file-pdf", 1usize)).is_none());
            w.click(("output-file-pdf", 0usize), cx);
            assert_eq!(
                view.read(cx).converting_rtf_pdf.as_deref(),
                Some(remote_rtf.as_str())
            );
            assert_eq!(
                view.read(cx).fetching_output_file.as_deref(),
                Some(remote_pdf.as_str())
            );
        });
        assert!(matches!(
            commands.try_recv(),
            Ok(Command::FetchOutputFile { path }) if path == remote_pdf
        ));
        assert!(matches!(
            commands.try_recv(),
            Ok(Command::ConvertRtfToPdf { path }) if path == remote_rtf
        ));
        events
            .try_send(EngineEvent::RtfPdfConverted {
                path: remote_rtf.clone(),
                result: Err("boom".into()),
            })
            .unwrap();
        cx.run_until_parked();
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert!(app.converting_rtf_pdf.is_none());
            assert!(app.log_lines.iter().any(|l| l.kind == super::LogKind::IdeError && l.text.contains("boom")));
            assert!(app.log_index.errors.is_empty());
        });

        // 新一次运行或清空输出应清空列表。
        events.try_send(EngineEvent::RunStarted { debug: false }).unwrap();
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert!(view.read(cx).output_files.is_empty());
            assert!(view.read(cx).fetching_output_file.is_none());
            assert!(view.read(cx).converting_rtf_pdf.is_none());
        });
    }

    #[gpui_kit::test]
    fn full_file_run_clears_log_while_partial_selection_appends(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let sas_path = dir.path().join("demo.sas");
        fs::write(&sas_path, "data a;\nrun;\nquit;").unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (engine, commands, _events) = EngineHandle::channels();
        let editor = cx.update(|w, cx| {
            view.update(cx, |app, cx| {
                app.engine = engine;
                app.focus_active_editor(w, cx);
                app.active_tab().unwrap().editor().unwrap().clone()
            })
        });

        // 1. 仅运行选中片段时，保留已有日志并追加。
        cx.update(|_, cx| {
            view.update(cx, |app, _| {
                app.push_log_lines(super::LogKind::Note, "NOTE: old log");
            });
            editor.update(cx, |state, cx| state.set_selected_range(0..7, cx));
        });
        press(cx, "f3");
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, debug: false }) if code == "data a;"));
        cx.update(|_, cx| {
            let texts: Vec<_> = view.read(cx).log_lines.iter().map(|l| l.text.as_str()).collect();
            assert!(texts.contains(&"NOTE: old log"), "{texts:?}");
            assert!(texts.iter().any(|t| t.contains("提交 1 行 SAS 代码")), "{texts:?}");
        });

        // 2. 未选中文本按 F3 运行整份文件时，先清空旧日志。
        cx.update(|_, cx| {
            view.update(cx, |app, cx| app.finish_run(None, cx));
            editor.update(cx, |state, cx| state.set_selected_range(0..0, cx));
        });
        press(cx, "f3");
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, debug: false }) if code == "data a;\nrun;\nquit;"));
        cx.update(|_, cx| {
            let texts: Vec<_> = view.read(cx).log_lines.iter().map(|l| l.text.as_str()).collect();
            assert_eq!(texts, vec!["──── 提交 3 行 SAS 代码 ────"]);
        });

        // 3. 调用 run_all 运行整份文件时，先清空旧日志。
        cx.update(|w, cx| {
            view.update(cx, |app, cx| {
                app.finish_run(None, cx);
                app.push_log_lines(super::LogKind::Note, "NOTE: stale before run_all");
                app.run_all(w, cx);
            });
        });
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { .. })));
        cx.update(|_, cx| {
            let texts: Vec<_> = view.read(cx).log_lines.iter().map(|l| l.text.as_str()).collect();
            assert_eq!(texts, vec!["──── 提交 3 行 SAS 代码 ────"]);
        });

        // 4. 资源管理器运行整份文件时，先清空旧日志并保留“运行/提交”分隔行。
        cx.update(|w, cx| {
            view.update(cx, |app, cx| {
                app.finish_run(None, cx);
                app.push_log_lines(super::LogKind::Note, "NOTE: stale before explorer run");
            });
            w.click(("file-row", 0usize), cx);
            view.update(cx, |app, cx| app.run_explorer_selected(w, cx));
        });
        cx.run_until_parked();
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { .. })));
        cx.update(|_, cx| {
            let texts: Vec<_> = view.read(cx).log_lines.iter().map(|l| l.text.as_str()).collect();
            assert_eq!(
                texts,
                vec!["──── 运行 demo.sas ────", "──── 提交 3 行 SAS 代码 ────"]
            );
        });

        // 5. 空文件运行不应清空已有日志。
        press(cx, "ctrl-n");
        cx.update(|w, cx| {
            view.update(cx, |app, cx| {
                app.finish_run(None, cx);
                app.push_log_lines(super::LogKind::Note, "NOTE: keep on empty");
                app.run_all(w, cx);
            });
        });
        assert!(commands.try_recv().is_err());
        cx.update(|_, cx| {
            assert!(view.read(cx).log_lines.iter().any(|l| l.text == "NOTE: keep on empty"));
        });
    }

    #[gpui_kit::test]
    fn rtf_page_check_logs_note_on_match_and_error_on_mismatch(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (_commands, events) = mock_iom(&view, cx);

        // 1. 页码一致 -> NOTE，不计为 error。
        events.try_send(EngineEvent::RunStarted { debug: false }).unwrap();
        events.try_send(EngineEvent::RtfPageChecks(vec![super::RtfPageCheck {
            path: r"C:\out\ok.rtf".into(),
            file_name: "ok.rtf".into(),
            result: Ok(crate::rtf::RtfPageCount { actual: 3, planned: 3 }),
        }])).unwrap();
        events.try_send(EngineEvent::RunFinished {
            log: String::new(),
            listing: String::new(),
            elapsed: std::time::Duration::from_millis(10),
            datasets: Ok(vec![]),
            libraries: Ok(vec![]),
        }).unwrap();
        cx.run_until_parked();
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert_eq!(app.summary.errors, 0);
            assert!(app.log_lines.iter().any(|l| {
                l.kind == super::LogKind::Note
                    && l.text.contains("ok.rtf")
                    && l.text.contains("真实页码: 3")
                    && l.text.contains("计划页码: 3")
            }), "{:?}", app.log_lines);
        });

        // 2. 页码不一致仍显示红色提示，不计入 SAS 的 ERROR。
        events.try_send(EngineEvent::RunStarted { debug: false }).unwrap();
        events.try_send(EngineEvent::RtfPageChecks(vec![super::RtfPageCheck {
            path: r"C:\out\bad.rtf".into(),
            file_name: "bad.rtf".into(),
            result: Ok(crate::rtf::RtfPageCount { actual: 4, planned: 2 }),
        }])).unwrap();
        events.try_send(EngineEvent::RunFinished {
            log: String::new(),
            listing: String::new(),
            elapsed: std::time::Duration::from_millis(10),
            datasets: Ok(vec![]),
            libraries: Ok(vec![]),
        }).unwrap();
        cx.run_until_parked();
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert_eq!(app.summary.errors, 0);
            assert!(app.log_index.errors.is_empty() && app.log_index.context.errors.rows.is_empty());
            assert!(app.status_detail.contains("RTF 页码不一致"));
            assert!(app.log_lines.iter().any(|l| {
                l.kind == super::LogKind::IdeError
                    && l.text.contains("bad.rtf")
                    && l.text.contains("真实页码: 4")
                    && l.text.contains("计划页码: 2")
            }), "{:?}", app.log_lines);
        });
    }

    #[gpui_kit::test]
    fn libraries_diff_button_opens_qc_diff_tab(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        cx.update(|w, cx| {
            w.render_frame(cx);
            w.click("libraries-diff", cx);
            w.render_frame(cx);
            let app = view.read(cx);
            assert!(app.active_tab().unwrap().is_diff());
            assert_eq!(app.active_tab().unwrap().title, "数据集 QC 对比");
        });
    }

    #[gpui_kit::test]
    fn proc_compare_event_opens_diff_tab_and_renders_loaded_diff(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (commands, events) = mock_iom(&view, cx);

        let req = crate::diff::CompareRequest {
            base_lib: "WORK".into(),
            base_name: "A".into(),
            comp_lib: "WORK".into(),
            comp_name: "B".into(),
            keys: vec!["ID".into()],
            tolerance: 0.0,
        };
        events
            .try_send(EngineEvent::ProcCompareDetected(vec![req.clone()]))
            .unwrap();
        cx.run_until_parked();

        let seq = match commands.try_recv() {
            Ok(Command::LoadDiff { seq, req: r, .. }) => {
                assert_eq!(r, req);
                seq
            }
            Ok(_) => panic!("expected LoadDiff command"),
            Err(e) => panic!("expected LoadDiff command, got {e:?}"),
        };

        let mk = |name: &str, val: f64| crate::diff::Dataset {
            lib: "WORK".into(),
            name: name.into(),
            metadata: Some(crate::diff::DatasetMetadata {
                name: format!("WORK.{name}"),
                row_count: 1,
                column_count: 2,
                ..Default::default()
            }),
            variables: vec![
                crate::diff::ColumnMeta { name: "ID".into(), is_numeric: false, length: 8, varnum: 1, ..Default::default() },
                crate::diff::ColumnMeta { name: "X".into(), is_numeric: true, length: 8, varnum: 2, ..Default::default() },
            ],
            names: vec!["ID".into(), "X".into()],
            formats: vec![None, None],
            columns: vec![
                vec![crate::diff::Cell::Text("001".into())],
                vec![crate::diff::Cell::Number(val)],
            ],
            rows: 1,
        };

        events
            .try_send(EngineEvent::DiffLoaded {
                seq,
                req,
                result: Ok((mk("A", 1.0), mk("B", 2.0))),
            })
            .unwrap();
        cx.run_until_parked();

        cx.update(|w, cx| {
            w.render_frame(cx);
            let app = view.read(cx);
            let tab = app.active_tab().unwrap();
            assert!(tab.is_diff());
            assert_eq!(tab.title, "QC: WORK.A vs WORK.B");
            if let super::TabContent::Diff(dv) = &tab.content {
                let d = dv.read(cx).diff.as_ref().unwrap();
                assert_eq!(d.changed_rows, 1);
                assert_eq!(d.changed_cells, 1);
            } else {
                panic!("expected Diff tab");
            }
        });
    }

    fn open_with_explorer_state<'a>(
        cx: &'a mut TestAppContext,
        initial_dir: Option<&Path>,
        state_path: &Path,
    ) -> (Entity<IdeApp>, &'a mut VisualTestContext) {
        let mut view = None;
        let initial = initial_dir.map(Path::to_owned);
        let state = state_path.to_owned();
        let (_, cx) = cx.add_window_view(|window, cx| {
            let app = cx.new(|cx| IdeApp::new_with_explorer_state(window, cx, initial, Some(state)));
            view = Some(app.clone());
            Root::new(app, window, cx)
        });
        cx.run_until_parked();
        (view.unwrap(), cx)
    }

    #[gpui_kit::test]
    fn explorer_state_persists_and_restores_workspace_and_expanded_folders(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
            crate::bind_keys(cx);
        });
        let ws_dir = tempfile::tempdir().unwrap();
        let state_dir = tempfile::tempdir().unwrap();
        let state_path = state_dir.path().join("explorer.json");
        let root = ws_dir.path();
        fs::create_dir_all(root.join("a/b")).unwrap();
        fs::write(root.join("a/b/deep.sas"), "data x; run;").unwrap();
        fs::create_dir_all(root.join("c")).unwrap();
        fs::write(root.join("c/other.sas"), "data y; run;").unwrap();

        let (view, vcx) = open_with_explorer_state(cx, Some(root), &state_path);
        vcx.update(|w, cx| {
            w.activate_window();
            w.click(("folder-row", 0usize), cx); // 展开 a
        });
        vcx.run_until_parked();
        vcx.update(|w, cx| {
            w.click(("folder-row", 1usize), cx); // 展开 a/b
        });
        vcx.run_until_parked();
        vcx.update(|_, cx| {
            assert!(view.read(cx).explorer.rows.iter().any(|r| r.path == root.join("a/b/deep.sas")));
        });
        let saved = crate::explorer_state::load_from(&state_path).unwrap();
        assert_eq!(saved.workspace_for(root).unwrap().expanded_dirs, vec!["a", "a/b"]);

        // 模拟重启软件（不传入 initial_dir）。
        let (view, vcx) = open_with_explorer_state(cx, None, &state_path);
        vcx.update(|_, cx| {
            let app = view.read(cx);
            assert_eq!(
                crate::projects::path_key(&app.workspace_dir.to_string_lossy()),
                crate::projects::path_key(&root.to_string_lossy())
            );
            assert!(!app.explorer.collapsed);
            assert!(app.explorer.rows.iter().any(|r| r.path == root.join("a/b/deep.sas")));
            assert!(!app.explorer.rows.iter().any(|r| r.path == root.join("c/other.sas")));
            let c_row = app.explorer.rows.iter().find(|r| r.path == root.join("c")).unwrap();
            assert!(matches!(c_row.kind, super::FileKind::Folder { expanded: false }));
        });

        // 折叠根目录后重启，应保持根目录折叠状态。
        vcx.update(|w, cx| {
            w.click("explorer-root", cx);
        });
        vcx.run_until_parked();
        let (view, vcx) = open_with_explorer_state(cx, None, &state_path);
        vcx.update(|_, cx| {
            assert!(view.read(cx).explorer.collapsed);
        });

        // 展开根目录并点击“全部折叠”后重启，所有子文件夹应为折叠状态。
        vcx.update(|w, cx| {
            w.click("explorer-root", cx);
            w.hover("explorer-root", cx);
            w.click("explorer-collapse", cx);
        });
        vcx.run_until_parked();
        let (view, vcx) = open_with_explorer_state(cx, None, &state_path);
        vcx.update(|_, cx| {
            let app = view.read(cx);
            assert!(!app.explorer.collapsed);
            assert!(!app.explorer.rows.iter().any(|r| r.path == root.join("a/b/deep.sas")));
            assert!(app.explorer.rows.iter().all(|r| !matches!(r.kind, super::FileKind::Folder { expanded: true })));
        });
    }

    #[gpui_kit::test]
    fn explorer_state_prunes_deleted_subfolder_and_preserves_per_workspace_trees(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
            crate::bind_keys(cx);
        });
        let ws1_dir = tempfile::tempdir().unwrap();
        let ws2_dir = tempfile::tempdir().unwrap();
        let state_dir = tempfile::tempdir().unwrap();
        let state_path = state_dir.path().join("explorer.json");
        let ws1 = ws1_dir.path();
        let ws2 = ws2_dir.path();
        fs::create_dir_all(ws1.join("a/b")).unwrap();
        fs::write(ws1.join("a/b/deep.sas"), "data x; run;").unwrap();
        fs::create_dir_all(ws2.join("x")).unwrap();
        fs::write(ws2.join("x/inner.sas"), "data y; run;").unwrap();

        let (view, vcx) = open_with_explorer_state(cx, Some(ws1), &state_path);
        vcx.update(|w, cx| {
            w.activate_window();
            w.click(("folder-row", 0usize), cx); // ws1: 展开 a
        });
        vcx.run_until_parked();
        vcx.update(|w, cx| {
            w.click(("folder-row", 1usize), cx); // ws1: 展开 a/b
        });
        vcx.run_until_parked();

        // 切换到 ws2 并展开 x。
        vcx.update(|w, cx| {
            view.update(cx, |app, cx| app.open_project_path(&ws2.to_string_lossy(), w, cx));
        });
        vcx.run_until_parked();
        vcx.update(|w, cx| {
            w.click(("folder-row", 0usize), cx); // ws2: 展开 x
        });
        vcx.run_until_parked();
        vcx.update(|_, cx| {
            assert!(view.read(cx).explorer.rows.iter().any(|r| r.path == ws2.join("x/inner.sas")));
        });

        // 切回 ws1，应恢复 ws1 独立的展开状态（a 和 a/b）。
        vcx.update(|w, cx| {
            view.update(cx, |app, cx| app.open_project_path(&ws1.to_string_lossy(), w, cx));
        });
        vcx.run_until_parked();
        vcx.update(|_, cx| {
            let app = view.read(cx);
            assert!(app.explorer.rows.iter().any(|r| r.path == ws1.join("a/b/deep.sas")));
        });

        // 删除磁盘上的 a/b 后重启，不应报错且应自动清理已删除记录，同时保留 a 展开。
        fs::remove_dir_all(ws1.join("a/b")).unwrap();
        let (view, vcx) = open_with_explorer_state(cx, None, &state_path);
        vcx.update(|_, cx| {
            let app = view.read(cx);
            let a_row = app.explorer.rows.iter().find(|r| r.path == ws1.join("a")).unwrap();
            assert!(matches!(a_row.kind, super::FileKind::Folder { expanded: true }));
            assert!(!app.explorer.rows.iter().any(|r| r.path == ws1.join("a/b")));
        });
        let saved = crate::explorer_state::load_from(&state_path).unwrap();
        assert_eq!(saved.workspace_for(ws1).unwrap().expanded_dirs, vec!["a"]);
        assert_eq!(saved.workspace_for(ws2).unwrap().expanded_dirs, vec!["x"]);
    }

    #[gpui_kit::test]
    fn diff_table_has_scrollbars_vertical_wheel_and_ctrl_wheel_zoom(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (_commands, events) = mock_iom(&view, cx);

        let req = crate::diff::CompareRequest {
            base_lib: "WORK".into(),
            base_name: "WIDE_A".into(),
            comp_lib: "WORK".into(),
            comp_name: "WIDE_B".into(),
            keys: vec!["COL_00".into()],
            tolerance: 0.0,
        };

        let row_count = 60usize;
        let col_count = 16usize;
        let mk = |name: &str, bump: f64| {
            let variables: Vec<crate::diff::ColumnMeta> = (0..col_count)
                .map(|c| crate::diff::ColumnMeta {
                    name: format!("COL_{c:02}"),
                    is_numeric: c > 0,
                    length: 12,
                    varnum: c + 1,
                    ..Default::default()
                })
                .collect();
            let names: Vec<String> = variables.iter().map(|v| v.name.clone()).collect();
            let columns: Vec<Vec<crate::diff::Cell>> = (0..col_count)
                .map(|c| {
                    (0..row_count)
                        .map(|r| {
                            if c == 0 {
                                crate::diff::Cell::Text(format!("ID_{r:03}").into())
                            } else {
                                crate::diff::Cell::Number(r as f64 + c as f64 * 0.1 + if r == 2 && c == 1 { bump } else { 0.0 })
                            }
                        })
                        .collect()
                })
                .collect();
            crate::diff::Dataset {
                lib: "WORK".into(),
                name: name.into(),
                metadata: Some(crate::diff::DatasetMetadata {
                    name: format!("WORK.{name}"),
                    row_count: row_count as u64,
                    column_count: col_count,
                    ..Default::default()
                }),
                variables,
                names,
                formats: vec![None; col_count],
                columns,
                rows: row_count,
            }
        };

        cx.update(|w, cx| {
            view.update(cx, |app, cx| app.open_diff_tab(Some(req.clone()), w, cx));
        });
        cx.run_until_parked();
        let seq = cx.update(|_, cx| {
            let tab = view.read(cx).active_tab().unwrap();
            match &tab.content {
                super::TabContent::Diff(dv) => dv.read(cx).seq,
                _ => panic!("expected Diff tab"),
            }
        });
        events
            .try_send(EngineEvent::DiffLoaded {
                seq,
                req,
                result: Ok((mk("WIDE_A", 0.0), mk("WIDE_B", 1.0))),
            })
            .unwrap();
        cx.run_until_parked();

        let (dv, grid_center) = cx.update(|w, cx| {
            w.render_frame(cx);
            let grid_bounds = w.find("diff-grid-root").bounds();
            assert!(grid_bounds.size.width > px(0.) && grid_bounds.size.height > px(0.));
            let tab = view.read(cx).active_tab().unwrap();
            let dv = match &tab.content {
                super::TabContent::Diff(dv) => dv.clone(),
                _ => panic!("expected Diff tab"),
            };
            let v_max = dv.read(cx).row_scroll.0.borrow().base_handle.max_offset().y;
            let h_max = dv.read(cx).h_scroll.max_offset().x;
            assert!(v_max > px(0.), "expected vertical overflow, got {v_max:?}");
            assert!(h_max > px(0.), "expected horizontal overflow, got {h_max:?}");
            (dv, grid_bounds.center())
        });

        // 普通滚轮垂直滚动。
        cx.simulate_event(ScrollEvent {
            position: grid_center,
            delta: ScrollDelta::Lines(point(0., -3.)),
            touch_phase: gpui_kit::TouchPhase::Moved,
            ..Default::default()
        });
        cx.update(|w, cx| w.render_frame(cx));
        let (vy_after_wheel, hx_after_wheel) = cx.update(|_, cx| {
            let v = dv.read(cx);
            (v.row_scroll.0.borrow().base_handle.offset().y, v.h_scroll.offset().x)
        });
        assert!(vy_after_wheel < px(0.), "expected vertical wheel scroll, got {vy_after_wheel:?}");
        assert_eq!(hx_after_wheel, px(0.), "vertical wheel should not scroll horizontally");

        // Ctrl + 滚轮向上放大表格且不滚动。
        cx.simulate_event(ScrollEvent {
            position: grid_center,
            delta: ScrollDelta::Lines(point(0., 1.)),
            modifiers: Modifiers { control: true, ..Default::default() },
            touch_phase: gpui_kit::TouchPhase::Moved,
            ..Default::default()
        });
        cx.update(|w, cx| w.render_frame(cx));
        cx.update(|_, cx| {
            let v = dv.read(cx);
            assert!((v.table_zoom - 1.1).abs() < 1e-4, "expected zoom 1.1, got {}", v.table_zoom);
            assert_eq!(v.row_scroll.0.borrow().base_handle.offset().y, vy_after_wheel);
            assert_eq!(v.h_scroll.offset().x, hx_after_wheel);
        });

        // Ctrl + 滚轮向下缩小表格回 1.0 且不滚动。
        cx.simulate_event(ScrollEvent {
            position: grid_center,
            delta: ScrollDelta::Lines(point(0., -1.)),
            modifiers: Modifiers { control: true, ..Default::default() },
            touch_phase: gpui_kit::TouchPhase::Moved,
            ..Default::default()
        });
        cx.update(|w, cx| w.render_frame(cx));
        cx.update(|_, cx| {
            let v = dv.read(cx);
            assert!((v.table_zoom - 1.0).abs() < 1e-4, "expected zoom 1.0, got {}", v.table_zoom);
            assert_eq!(v.row_scroll.0.borrow().base_handle.offset().y, vy_after_wheel);
            assert_eq!(v.h_scroll.offset().x, hx_after_wheel);
        });

        // Shift + 滚轮水平滚动且不触发垂直滚动。
        cx.simulate_event(ScrollEvent {
            position: grid_center,
            delta: ScrollDelta::Lines(point(0., -3.)),
            modifiers: Modifiers { shift: true, ..Default::default() },
            touch_phase: gpui_kit::TouchPhase::Moved,
            ..Default::default()
        });
        cx.update(|w, cx| w.render_frame(cx));
        cx.update(|_, cx| {
            let v = dv.read(cx);
            assert!(v.h_scroll.offset().x < px(0.), "expected horizontal shift+wheel scroll, got {:?}", v.h_scroll.offset().x);
            assert_eq!(v.row_scroll.0.borrow().base_handle.offset().y, vy_after_wheel);
        });

        // 左右双表：左右面板各一个水平滚动条且联动。
        cx.update(|w, cx| {
            w.click("diff-mode-split", cx);
            w.render_frame(cx);
            assert!(dv.read(cx).is_split_mode());
        });
        cx.run_until_parked();
        let right_bounds = cx.update(|w, cx| {
            w.render_frame(cx);
            let v = dv.read(cx);
            assert_eq!(v.split_h_scroll.offset_x(), px(0.));
            assert!(v.split_panel_w.get() > 0.0, "split panel width should be measured");
            let left = w.find("diff-grid-hscrollbar-left-wrap").bounds();
            let right = w.find("diff-grid-hscrollbar-right-wrap").bounds();
            assert!(left.size.width > px(0.) && right.size.width > px(0.));
            assert!(right.left() >= left.right(), "split scrollbars should be side by side");
            assert_eq!(left.bottom(), right.bottom());
            assert!((left.size.width - right.size.width).abs() <= px(1.));
            let root = w.find("diff-grid-root").bounds();
            assert_eq!(left.bottom(), root.bottom());
            right
        });
        // Shift + 滚轮联动左右面板水平滚动。
        cx.simulate_event(ScrollEvent {
            position: grid_center,
            delta: ScrollDelta::Lines(point(0., -3.)),
            modifiers: Modifiers { shift: true, ..Default::default() },
            touch_phase: gpui_kit::TouchPhase::Moved,
            ..Default::default()
        });
        cx.update(|w, cx| w.render_frame(cx));
        let split_off_before = cx.update(|_, cx| {
            let v = dv.read(cx);
            let off = v.split_h_scroll.offset_x();
            assert!(off < px(0.), "expected split horizontal shift+wheel scroll, got {off:?}");
            assert_eq!(v.row_scroll.0.borrow().base_handle.offset().y, vy_after_wheel);
            off
        });
        // 点击右侧水平滚动条轨道，共享偏移更新，左右面板同步。
        let click_pos = point(right_bounds.right() - px(20.), right_bounds.center().y);
        cx.simulate_mouse_move(click_pos, None, Modifiers::default());
        cx.update(|w, cx| w.render_frame(cx));
        cx.simulate_click(click_pos, Modifiers::default());
        cx.update(|w, cx| w.render_frame(cx));
        cx.update(|_, cx| {
            let off_after = dv.read(cx).split_h_scroll.offset_x();
            assert_ne!(off_after, split_off_before, "clicking right scrollbar track should update linked offset");
        });
    }

    #[gpui_kit::test]
    fn diff_metadata_panel_scrolls(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (_commands, events) = mock_iom(&view, cx);

        let req = crate::diff::CompareRequest {
            base_lib: "WORK".into(),
            base_name: "META_A".into(),
            comp_lib: "WORK".into(),
            comp_name: "META_B".into(),
            keys: vec!["ID".into()],
            tolerance: 0.0,
        };
        let mk = |name: &str| {
            let variables: Vec<crate::diff::ColumnMeta> = (0..30)
                .map(|c| crate::diff::ColumnMeta {
                    name: format!("VAR_{c:02}"),
                    is_numeric: c > 0,
                    length: 8 + c as u32,
                    varnum: c + 1,
                    label: format!("变量标签 {c}"),
                    ..Default::default()
                })
                .collect();
            let names: Vec<String> = variables.iter().map(|v| v.name.clone()).collect();
            crate::diff::Dataset {
                lib: "WORK".into(),
                name: name.into(),
                metadata: Some(crate::diff::DatasetMetadata {
                    name: format!("WORK.{name}"),
                    label: "数据集标签".into(),
                    row_count: 10,
                    column_count: 30,
                    ..Default::default()
                }),
                variables,
                names,
                formats: vec![None; 30],
                columns: (0..30)
                    .map(|c| {
                        (0..10)
                            .map(|r| {
                                if c == 0 {
                                    crate::diff::Cell::Text(format!("ID_{r:03}").into())
                                } else {
                                    crate::diff::Cell::Number(r as f64 + c as f64 * 0.1)
                                }
                            })
                            .collect()
                    })
                    .collect(),
                rows: 10,
            }
        };
        cx.update(|w, cx| {
            view.update(cx, |app, cx| app.open_diff_tab(Some(req.clone()), w, cx));
        });
        cx.run_until_parked();
        let seq = cx.update(|_, cx| {
            let tab = view.read(cx).active_tab().unwrap();
            match &tab.content {
                super::TabContent::Diff(dv) => dv.read(cx).seq,
                _ => panic!("expected Diff tab"),
            }
        });
        events
            .try_send(EngineEvent::DiffLoaded {
                seq,
                req,
                result: Ok((mk("META_A"), mk("META_B"))),
            })
            .unwrap();
        cx.run_until_parked();
        let (dv, center) = cx.update(|w, cx| {
            w.click("diff-tab-meta", cx);
            w.render_frame(cx);
            let tab = view.read(cx).active_tab().unwrap();
            let super::TabContent::Diff(dv) = &tab.content else { panic!("expected Diff tab") };
            let v = dv.read(cx);
            assert!(v.meta_scroll.max_offset().y > px(0.), "expected metadata vertical overflow");
            (dv.clone(), v.meta_scroll.bounds().center())
        });
        cx.simulate_event(ScrollEvent {
            position: center,
            delta: ScrollDelta::Lines(point(0., -3.)),
            touch_phase: gpui_kit::TouchPhase::Moved,
            ..Default::default()
        });
        cx.update(|w, cx| {
            w.render_frame(cx);
            assert!(
                dv.read(cx).meta_scroll.offset().y < px(0.),
                "expected metadata wheel scroll"
            );
        });
    }

    #[gpui_kit::test]
    fn diff_segmented_control_and_combobox_pickers(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (commands, events) = mock_iom(&view, cx);
        cx.update(|w, cx| {
            w.render_frame(cx);
            w.click("libraries-diff", cx);
            w.render_frame(cx);
        });
        let dv = cx.update(|w, cx| {
            let tab = view.read(cx).active_tab().unwrap();
            let super::TabContent::Diff(dv) = &tab.content else {
                panic!("expected Diff tab");
            };
            let dv = dv.clone();
            dv.update(cx, |v, cx| {
                v.sync_libraries(
                    vec!["SASHELP".into(), "WORK".into()],
                    std::collections::HashMap::from([
                        ("SASHELP".to_string(), vec!["CLASS".to_string()]),
                        ("WORK".to_string(), vec!["A".to_string(), "B".to_string()]),
                    ]),
                    cx,
                );
            });
            w.render_frame(cx);
            dv
        });

        // 打开逻辑库 combobox：下拉应锚定在触发器下方，并支持输入过滤。
        cx.update(|w, cx| {
            w.render_frame(cx);
            w.click("diff-left-lib", cx);
            w.render_frame(cx);
            let trigger = w.find("diff-left-lib").bounds();
            let row = w.find(("diff-left-lib", 0usize)).bounds();
            assert!(row.top() >= trigger.bottom(), "popup should be anchored below trigger");
            assert!(w.try_find(("diff-left-lib", 1usize)).is_some());
        });
        cx.simulate_input("work");
        cx.update(|w, cx| {
            w.render_frame(cx);
            assert!(w.try_find(("diff-left-lib", 0usize)).is_some());
            assert!(w.try_find(("diff-left-lib", 1usize)).is_none());
        });
        press(cx, "enter");
        cx.update(|w, cx| {
            assert_eq!(dv.read(cx).left_lib, "WORK");
            assert!(w.try_find(("diff-left-ds", 0usize)).is_some());
            assert!(w.try_find(("diff-left-lib", 0usize)).is_none());
            w.click(("diff-left-ds", 0usize), cx);
            w.render_frame(cx);
            assert_eq!(dv.read(cx).left_ds, "A");
            assert!(!dv.read(cx).picker_is_open());
        });

        // 右侧用方向键 + Enter 选择逻辑库与数据集，并在选完后自动发起对比。
        cx.update(|w, cx| {
            w.click("diff-right-lib", cx);
            w.render_frame(cx);
        });
        press(cx, "down");
        press(cx, "enter");
        cx.update(|w, cx| {
            assert_eq!(dv.read(cx).right_lib, "SASHELP");
            w.render_frame(cx);
            assert!(w.try_find(("diff-right-ds", 0usize)).is_some());
        });
        press(cx, "enter");
        cx.update(|w, cx| {
            w.render_frame(cx);
            assert_eq!(dv.read(cx).right_ds, "CLASS");
        });
        let Ok(Command::LoadDiff { seq, req, .. }) = commands.try_recv() else {
            panic!("expected LoadDiff command");
        };
        assert_eq!(req.base_lib, "WORK");
        assert_eq!(req.base_name, "A");
        assert_eq!(req.comp_lib, "SASHELP");
        assert_eq!(req.comp_name, "CLASS");
        let mk = |name: &str, bump: f64| crate::diff::Dataset {
            lib: if name == "A" { "WORK".into() } else { "SASHELP".into() },
            name: name.into(),
            metadata: Some(crate::diff::DatasetMetadata {
                name: format!("{name}"),
                row_count: 2,
                column_count: 2,
                ..Default::default()
            }),
            variables: vec![
                crate::diff::ColumnMeta { name: "ID".into(), is_numeric: false, length: 8, varnum: 1, ..Default::default() },
                crate::diff::ColumnMeta { name: "X".into(), is_numeric: true, length: 8, varnum: 2, ..Default::default() },
            ],
            names: vec!["ID".into(), "X".into()],
            formats: vec![None, None],
            columns: vec![
                vec![crate::diff::Cell::Text("001".into()), crate::diff::Cell::Text("002".into())],
                vec![
                    crate::diff::Cell::Number(1.0),
                    crate::diff::Cell::Number(2.0 + bump),
                ],
            ],
            rows: 2,
        };
        events
            .try_send(EngineEvent::DiffLoaded {
                seq,
                req,
                result: Ok((mk("A", 0.0), mk("CLASS", 1.0))),
            })
            .unwrap();
        cx.run_until_parked();

        // 分段器切换单表 / 左右双表，以及数据 / 元数据页签。
        cx.update(|w, cx| {
            w.render_frame(cx);
            w.click("diff-mode-split", cx);
            w.render_frame(cx);
            assert!(dv.read(cx).is_split_mode());
            w.click("diff-mode-unified", cx);
            w.render_frame(cx);
            assert!(!dv.read(cx).is_split_mode());
            w.click("diff-tab-meta", cx);
            w.render_frame(cx);
            w.click("diff-tab-data", cx);
            w.render_frame(cx);
        });

        // 主键多选 combobox：点击后保持打开，Esc 关闭。
        cx.update(|w, cx| {
            w.render_frame(cx);
            w.click("diff-keys-btn", cx);
            w.render_frame(cx);
            assert!(dv.read(cx).picker_is_open());
            w.click(("diff-keys-btn", 0usize), cx);
            w.render_frame(cx);
            w.click(("diff-keys-btn", 1usize), cx);
            w.render_frame(cx);
            assert_eq!(dv.read(cx).active_keys(), &["ID".to_string(), "X".to_string()]);
            assert!(dv.read(cx).picker_is_open(), "multi-select should keep popup open");
        });
        press(cx, "escape");
        let outside = cx.update(|w, cx| {
            assert!(!dv.read(cx).picker_is_open());
            w.click("diff-cols-btn", cx);
            w.render_frame(cx);
            assert!(dv.read(cx).picker_is_open());
            w.find("diff-grid-root").bounds().center()
        });
        cx.simulate_click(outside, Modifiers::default());
        cx.update(|w, cx| {
            w.render_frame(cx);
            assert!(!dv.read(cx).picker_is_open());
        });
    }

    #[gpui_kit::test]
    fn update_modal_and_status_bar_reflect_states_and_toggle_auto_check(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (view, cx) = open_workspace(cx, dir.path());

        let mock_release = crate::updater::ReleaseInfo {
            tag_name: "v9.9.9".into(),
            version: "9.9.9".into(),
            name: "SAS IDE v9.9.9".into(),
            body: "- 新增自动更新功能\n- 优化 diff 表格滚动条".into(),
            html_url: "https://github.com/fzxbl237/saside/releases/tag/v9.9.9".into(),
            published_at: "2026-12-28T00:00:00Z".into(),
            asset_name: "saside-v9.9.9-windows-x64.zip".into(),
            download_url: "https://example.com/saside-v9.9.9-windows-x64.zip".into(),
            asset_size: Some(12 * 1024 * 1024),
        };

        cx.update(|w, cx| {
            w.render_frame(cx);
            assert!(w.find("status-update").bounds().size.width > px(0.));
            assert!(!view.read(cx).update_modal_open);
            assert!(view.read(cx).project_settings.auto_check_updates);
        });

        // 模拟发现新版本后点击右下角版本徽章打开更新弹窗。
        cx.update(|w, cx| {
            view.update(cx, |app, cx| {
                app.update_status = super::UpdateStatus::Available(mock_release.clone());
                cx.notify();
            });
            w.render_frame(cx);
            w.click("status-update", cx);
            w.render_frame(cx);
            assert!(view.read(cx).update_modal_open);
            assert!(w.find("update-modal").bounds().size.width > px(0.));
            assert!(w.find("update-download-btn").bounds().size.width > px(0.));
        });

        // 切换下载中状态与就绪待重启状态。
        cx.update(|w, cx| {
            view.update(cx, |app, cx| {
                app.update_status = super::UpdateStatus::Downloading {
                    release: mock_release.clone(),
                    received: 6 * 1024 * 1024,
                    total: Some(12 * 1024 * 1024),
                };
                cx.notify();
            });
            w.render_frame(cx);
            assert!(w.find("update-cancel-dl-btn").bounds().size.width > px(0.));

            view.update(cx, |app, cx| {
                app.update_status = super::UpdateStatus::ReadyToRestart {
                    release: mock_release.clone(),
                    staged_exe: dir.path().join("saside.exe.new"),
                };
                cx.notify();
            });
            w.render_frame(cx);
            assert!(w.find("update-restart-btn").bounds().size.width > px(0.));
        });

        // 切换“启动时自动检查更新”并确认持久化到 settings.json。
        cx.update(|w, cx| {
            w.click("update-auto-check", cx);
            w.render_frame(cx);
            assert!(!view.read(cx).project_settings.auto_check_updates);
        });
        let settings_text = std::fs::read_to_string(dir.path().join("settings.json")).unwrap();
        let settings_json: serde_json::Value = serde_json::from_str(&settings_text).unwrap();
        assert_eq!(settings_json.get("autoCheckUpdates"), Some(&serde_json::Value::Bool(false)));
    }

    #[gpui_kit::test]
    fn annotation_expansion_submits_injected_check_and_completion_provider_attaches_to_sas_editor(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (commands, _events) = mock_iom(&view, cx);

        let src = "** @CheckRowNumberConsistency(with=sashelp.class);\ndata work.dm1;\n  set sashelp.class;\nrun;\n";
        cx.update(|w, cx| {
            let editor = view.read(cx).active_tab().unwrap().editor().unwrap().clone();
            assert!(editor.read(cx).lsp().completion_provider.is_some());
            editor.update(cx, |state, cx| {
                state.set_value(src, w, cx);
                let start = src.find("data work.dm1;").unwrap();
                state.set_selected_range(start..src.len(), cx);
            });
            // F3 选区运行：未选中注解行也应自动吸附并展开。
            view.update(cx, |app, cx| app.run_selection(w, cx));
        });

        match commands.try_recv() {
            Ok(Command::Submit { code, .. }) => {
                assert!(code.contains("%macro _saside_chk_nobs"));
                assert!(code.contains("%_saside_chk_nobs(ds=work.dm1, with=sashelp.class, line=1);"));
            }
            Ok(_) => panic!("expected Submit command"),
            Err(e) => panic!("expected Submit command, got {e:?}"),
        }

        // 验证补全数据集联动
        let mut catalog = crate::annotations::DatasetCatalog::default();
        catalog.set_libraries(vec!["RAW".into()]);
        catalog.set_members("RAW", vec!["DM".into()]);
        let items = crate::annotations::build_completion_items("** @", 4, &catalog);
        assert!(items.iter().any(|i| i.label == "@CheckRowNumberConsistency"));
    }

    #[gpui_kit::test]
    fn opens_and_runs_utf8_bom_sas_file_with_chinese_and_annotation_after_iom_connect(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let sas_path = dir.path().join("bom_cn.sas");
        let src = "\u{feff}%put 开始运行中文;\n** @CheckMaxLength();\ndata work.bom_out;\n  set sashelp.class;\nrun;\n";
        fs::write(&sas_path, src.as_bytes()).unwrap();

        let (view, cx) = open_workspace(cx, dir.path());
        let (commands, events) = mock_iom(&view, cx);
        events
            .try_send(EngineEvent::WorkspaceReady {
                info: "mock IOM".into(),
                libraries: Ok(libs(&["WORK", "SASHELP"])),
            })
            .unwrap();
        cx.run_until_parked();

        cx.update(|w, cx| {
            view.update(cx, |app, cx| {
                app.run_all(w, cx);
            });
        });

        match commands.try_recv() {
            Ok(Command::Submit { code, debug: false }) => {
                assert!(!code.contains('\u{feff}'), "BOM leaked into submitted code: {code}");
                assert!(code.contains("%macro _saside_chk_maxlen("));
                assert!(code.contains("%_saside_chk_maxlen(ds=work.bom_out, vars=_ALL_, max=200, line=2);"));
            }
            Ok(_) => panic!("expected Submit command"),
            Err(e) => panic!("expected Submit command, got {e:?}"),
        }
    }

    #[gpui_kit::test]
    fn comment_and_uncomment_shortcuts_support_single_multiline_and_undo(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let sas_path = dir.path().join("comment_test.sas");
        let initial = "data work.a;\n  set sashelp.class;\nrun;\n";
        fs::write(&sas_path, initial).unwrap();

        let (view, cx) = open_workspace(cx, dir.path());
        let editor = cx.update(|w, cx| {
            let editor = view.read(cx).active_tab().unwrap().editor().unwrap().clone();
            editor.update(cx, |state, cx| {
                state.focus(w, cx);
                state.set_selected_range(2..2, cx);
            });
            editor
        });

        // 1. 单行 Ctrl+/ 注释并标记 dirty；Ctrl+Z 一步撤销
        cx.simulate_keystrokes("ctrl-/");
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(
                editor.read(cx).value().as_str(),
                "/* data work.a; */\n  set sashelp.class;\nrun;\n"
            );
            assert!(view.read(cx).active_tab().unwrap().dirty);
        });
        cx.simulate_keystrokes("ctrl-z");
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(editor.read(cx).value().as_str(), initial);
        });

        // 2. 多行选区 Ctrl+/ 注释，再用 Ctrl+Shift+/ 取消注释还原
        cx.update(|_, cx| {
            let end = initial.find("run;").unwrap();
            editor.update(cx, |state, cx| state.set_selected_range(0..end, cx));
        });
        cx.simulate_keystrokes("ctrl-/");
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(
                editor.read(cx).value().as_str(),
                "/* data work.a; */\n  /* set sashelp.class; */\nrun;\n"
            );
        });
        cx.simulate_keystrokes("ctrl-shift-/");
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(editor.read(cx).value().as_str(), initial);
        });

        // 3. 光标置于多行块注释内部，Ctrl+Shift+/ 取消整块注释
        let block = "/*\n  x = 1;\n  y = 2;\n*/\nrun;\n";
        cx.update(|w, cx| {
            editor.update(cx, |state, cx| {
                state.set_value(block, w, cx);
                let pos = block.find("x = 1;").unwrap();
                state.set_selected_range(pos..pos, cx);
            });
        });
        cx.simulate_keystrokes("ctrl-shift-/");
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(editor.read(cx).value().as_str(), "  x = 1;\n  y = 2;\nrun;\n");
        });
    }

    #[gpui_kit::test]
    fn sas_eg_completion_suggests_procs_and_datasets_and_accepts_enter(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("eg_comp.sas"), "").unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (_commands, events) = mock_iom(&view, cx);
        events
            .try_send(EngineEvent::WorkspaceReady {
                info: "mock".into(),
                libraries: Ok(libs(&["WORK", "RAW", "SASHELP"])),
            })
            .unwrap();
        events
            .try_send(EngineEvent::CompletionCatalogLoaded(Ok(vec![
                ("WORK".into(), vec!["DM1".into()]),
                ("RAW".into(), vec!["AE".into()]),
                ("SASHELP".into(), vec!["CLASS".into()]),
            ])))
            .unwrap();
        cx.run_until_parked();

        // 1. 直接验证编辑器挂接的 catalog 已同步全部逻辑库数据集
        cx.update(|_, cx| {
            let mut cat = view.read(cx).dataset_catalog.write().unwrap();
            let proc_items = crate::completion::build_sas_completion_items("proc c", 6, false, &mut cat, None);
            assert_eq!(proc_items.first().map(|i| i.label.as_str()), Some("compare"));

            let ds_items = crate::completion::build_sas_completion_items("set ", 4, false, &mut cat, None);
            let ds_labels: Vec<&str> = ds_items.iter().map(|i| i.label.as_str()).collect();
            assert!(ds_labels.contains(&"WORK.DM1"), "{ds_labels:?}");
            assert!(ds_labels.contains(&"RAW.AE"), "{ds_labels:?}");
            assert!(ds_labels.contains(&"SASHELP.CLASS"), "{ds_labels:?}");
        });

        // 2. 聚焦编辑器输入 `proc c` -> 弹出补全菜单并回车接受 `compare`
        let editor = cx.update(|w, cx| {
            let editor = view.read(cx).active_tab().unwrap().editor().unwrap().clone();
            editor.update(cx, |state, cx| state.focus(w, cx));
            editor
        });
        cx.simulate_input("proc c");
        cx.run_until_parked();
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(editor.read(cx).value().as_str(), "proc compare");
        });
    }

    #[gpui_kit::test]
    fn fast_io_controls_warm_inputs_toggle_tuning_and_update_badges(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let src = "data work.dm1; set raw.dm sdtm.sv; run;\n";
        fs::write(dir.path().join("fast.sas"), src).unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (commands, events) = mock_iom(&view, cx);

        cx.update(|_, cx| {
            view.update(cx, |app, cx| {
                app.toggle_slow_disk_accel(cx);
                app.warm_current_program_inputs(cx);
            });
        });

        assert!(matches!(commands.try_recv(), Ok(Command::ApplyIoTuning { enabled: false })));
        assert!(matches!(
            commands.try_recv(),
            Ok(Command::CacheLibrary { lib, tables: Some(tbls), refresh: false })
                if lib == "RAW" && tbls == vec!["DM".to_string()]
        ));
        assert!(matches!(
            commands.try_recv(),
            Ok(Command::CacheLibrary { lib, tables: Some(tbls), refresh: false })
                if lib == "SDTM" && tbls == vec!["SV".to_string()]
        ));

        events
            .try_send(EngineEvent::FastCacheStatus {
                cached_libs: vec![crate::sas::engine::CachedLibState {
                    lib: "RAW".into(),
                    cached_tables: 1,
                    full_cached: false,
                }],
                sasfile_pins: vec![("RAW".into(), "DM".into())],
                notice: Ok("已缓存 RAW".into()),
            })
            .unwrap();
        cx.run_until_parked();
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert!(app.cached_libs.contains_key("RAW"));
            assert!(app.sasfile_pins.contains(&("RAW".to_string(), "DM".to_string())));
            assert!(!app.fast_cache_busy);
        });
    }

    #[gpui_kit::test]
    fn snippets_add_from_selection_manage_uniqueness_and_tab_expand(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let src = "    proc report data=sashelp.class;\n        column name sex;\n    run;\n";
        fs::write(dir.path().join("snip.sas"), src).unwrap();
        let (view, cx) = open_workspace(cx, dir.path());

        // 1. 打开文件并选中带缩进的多行代码
        let editor = cx.update(|w, cx| {
            view.update(cx, |app, cx| {
                app.open_path(dir.path().join("snip.sas"), w, cx);
                let editor = app.active_tab().unwrap().editor().unwrap().clone();
                let len = editor.read(cx).value().len();
                editor.update(cx, |state, cx| {
                    state.focus(w, cx);
                    state.set_selected_range(0..len, cx);
                });
                editor
            })
        });

        // 2. 触发「添加到代码片段…」并验证正文已自动剥离公共缩进
        cx.update(|w, cx| {
            w.render_frame(cx);
            w.dispatch_action(Box::new(super::AddSelectionToSnippet), cx);
        });
        cx.update(|w, cx| {
            w.render_frame(cx);
            let app = view.read(cx);
            let modal = app.snippet_modal.as_ref().expect("snippet modal opened");
            assert_eq!(modal.editing_index, None);
            assert_eq!(
                modal.body_editor.read(cx).value().as_ref(),
                "proc report data=sashelp.class;\n    column name sex;\nrun;"
            );
        });

        // 3. 输入冲突指令 SQL（忽略大小写），验证唯一性拦截
        cx.update(|w, cx| {
            view.update(cx, |app, cx| {
                let modal = app.snippet_modal.as_ref().unwrap();
                modal.trigger_input.update(cx, |i, cx| i.set_value("SQL", w, cx));
                app.save_snippet_in_modal(w, cx);
            });
            w.render_frame(cx);
            let modal = view.read(cx).snippet_modal.as_ref().unwrap();
            assert!(modal.error.as_deref().unwrap_or("").contains("已存在"));
            assert!(!dir.path().join("snippets.json").exists());
        });

        // 4. 修改为唯一指令 myrpt 并保存
        cx.update(|w, cx| {
            view.update(cx, |app, cx| {
                let modal = app.snippet_modal.as_ref().unwrap();
                modal.trigger_input.update(cx, |i, cx| i.set_value("myrpt", w, cx));
                modal.desc_input.update(cx, |i, cx| i.set_value("自定义报表", w, cx));
                app.save_snippet_in_modal(w, cx);
            });
            w.render_frame(cx);
            let modal = view.read(cx).snippet_modal.as_ref().unwrap();
            assert!(modal.error.is_none());
            assert!(modal.notice.as_deref().unwrap_or("").contains("myrpt"));
        });
        let saved = crate::snippets::load_from(&dir.path().join("snippets.json")).unwrap();
        assert!(saved.iter().any(|s| s.trigger == "myrpt" && s.description == "自定义报表"));

        // 5. 编辑说明并新增后删除临时片段
        cx.update(|w, cx| {
            view.update(cx, |app, cx| {
                let modal = app.snippet_modal.as_ref().unwrap();
                modal.desc_input.update(cx, |i, cx| i.set_value("报表模板v2", w, cx));
                app.save_snippet_in_modal(w, cx);
                app.start_new_snippet_in_modal(w, cx);
                let modal = app.snippet_modal.as_ref().unwrap();
                modal.trigger_input.update(cx, |i, cx| i.set_value("tmp_del", w, cx));
                modal.body_editor.update(cx, |e, cx| e.set_value("%put tmp;", w, cx));
                app.save_snippet_in_modal(w, cx);
                app.delete_snippet_in_modal(w, cx);
                app.close_snippet_manager(w, cx);
            });
        });
        let saved = crate::snippets::load_from(&dir.path().join("snippets.json")).unwrap();
        assert!(saved.iter().any(|s| s.trigger == "myrpt" && s.description == "报表模板v2"));
        assert!(!saved.iter().any(|s| s.trigger == "tmp_del"));

        // 6. 在缩进 4 空格的行输入 sql 后按 Tab（IndentInline）展开并对齐缩进 + $0 光标 + 一次撤销
        cx.update(|w, cx| {
            editor.update(cx, |state, cx| {
                state.set_value("    sql", w, cx);
                state.set_selected_range(7..7, cx);
                state.focus(w, cx);
            });
            w.render_frame(cx);
            w.dispatch_action(Box::new(gpui_kit::component::input::IndentInline), cx);
        });
        cx.update(|w, cx| {
            let state = editor.read(cx);
            let expected = "    proc sql;\n        create table  as\n        select *\n        from ;\n    quit;";
            assert_eq!(state.value().as_ref(), expected);
            let expected_caret = "    proc sql;\n        create table ".len();
            assert_eq!(state.selected_range(), expected_caret..expected_caret);
            w.dispatch_action(Box::new(gpui_kit::component::input::Undo), cx);
        });
        cx.update(|_, cx| {
            assert_eq!(editor.read(cx).value().as_ref(), "    sql");
        });

        // 7. 非片段词按 Tab 仍正常插入 4 个空格
        cx.update(|w, cx| {
            editor.update(cx, |state, cx| {
                state.set_value("hello", w, cx);
                state.set_selected_range(5..5, cx);
                state.focus(w, cx);
            });
            w.render_frame(cx);
            w.dispatch_action(Box::new(gpui_kit::component::input::IndentInline), cx);
        });
        cx.update(|_, cx| {
            assert_eq!(editor.read(cx).value().as_ref(), "hello    ");
        });
    }

    #[gpui_kit::test]
    fn log_panel_horizontal_scrollbar_scroll_and_selection(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let long_line = format!(
            "[SASIDE] 快捷键：{} TAIL_MARKER",
            "F3 运行选中代码 · Ctrl+N 新建 · Ctrl+O 打开 · ".repeat(8)
        );
        let bounds = cx.update(|w, cx| {
            view.update(cx, |app, cx| {
                app.log_lines = super::parse_log(&format!("short line\n{long_line}")).0;
                app.log_index = super::LogIndex::default();
                app.log_index.append(&app.log_lines);
                cx.notify();
            });
            w.render_frame(cx);
            assert!(w.try_find("log-hscrollbar-wrap").is_some());
            let scroll = &view.read(cx).log_scroll.0.borrow().base_handle;
            assert!(
                scroll.max_offset().x > px(0.),
                "expected horizontal overflow, got {:?}",
                scroll.max_offset()
            );
            scroll.bounds()
        });

        // Shift + 滚轮横向滚动，不影响纵向偏移
        let pos = bounds.origin + point(px(120.), px(27.));
        scroll_log(
            cx,
            pos,
            ScrollDelta::Pixels(point(px(0.), px(-200.))),
        );
        cx.update(|w, cx| {
            w.render_frame(cx);
            let scroll = &view.read(cx).log_scroll.0.borrow().base_handle;
            assert_eq!(scroll.offset().x, px(0.));
        });
        cx.simulate_event(ScrollEvent {
            position: pos,
            delta: ScrollDelta::Pixels(point(px(0.), px(-2000.))),
            modifiers: Modifiers {
                shift: true,
                ..Default::default()
            },
            touch_phase: gpui_kit::TouchPhase::Moved,
            ..Default::default()
        });
        let tail_pos = cx.update(|w, cx| {
            w.render_frame(cx);
            let app = view.read(cx);
            let scroll = &app.log_scroll.0.borrow().base_handle;
            assert!(scroll.offset().x < px(0.), "offset={:?}", scroll.offset());
            assert_eq!(scroll.offset().y, px(0.));
            let left = (-scroll.offset().x).clamp(px(0.), scroll.max_offset().x);
            let tail_byte = long_line.find("TAIL_MARKER").unwrap() + 2;
            let x = IdeApp::log_layout(&long_line, w, cx).x_for_index(tail_byte);
            let screen_x = bounds.left() + px(super::LOG_PADDING) + x - left;
            point(screen_x, bounds.top() + px(super::LOG_ROW_HEIGHT + 9.))
        });
        cx.simulate_event(gpui_kit::MouseDownEvent {
            button: MouseButton::Left,
            position: tail_pos,
            click_count: 2,
            modifiers: Modifiers::default(),
            first_mouse: false,
        });
        cx.simulate_mouse_up(tail_pos, MouseButton::Left, Modifiers::default());
        assert_eq!(copy_text(cx).as_deref(), Some("TAIL_MARKER"));

        // 点击水平滚动条区域不应误触发文本拖选
        let hbar = point(bounds.center().x, bounds.bottom() - px(4.));
        cx.simulate_mouse_down(hbar, MouseButton::Left, Modifiers::default());
        cx.update(|_, cx| assert!(view.read(cx).log_selection.drag.is_none()));
        cx.simulate_mouse_up(hbar, MouseButton::Left, Modifiers::default());
    }

    #[gpui_kit::test]
    fn rtf_preview_tab_tunes_columns_alerts_overflow_and_copies(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let rtf_path = dir.path().join("ae_table.rtf");
        let mut rtf = String::from(
            r"{\rtf1\ansi\deff0{\fonttbl{\f0 Times New Roman;}}\paperw12240\paperh15840\margl720\margr720\margt720\margb720",
        );
        rtf.push_str(r"\trowd\trhdr\cellx4320\cellx7920\cellx10800\pard\intbl\fs20 Adverse Event Term\cell\pard\intbl Count\cell\pard\intbl Percent\cell\row");
        for r in 0..26 {
            rtf.push_str(&format!(
                r"\trowd\cellx4320\cellx7920\cellx10800\pard\intbl\fs20 LongTerm Alpha Beta Gamma Delta {r}\cell\pard\intbl {r}\cell\pard\intbl 12.5%\cell\row"
            ));
        }
        rtf.push_str(r"\pard\sect\sectd\paperw12240\paperh15840\margl720\margr720\margt720\margb720");
        rtf.push_str(r"\trowd\trhdr\cellx4320\cellx7920\cellx10800\pard\intbl\fs20 Adverse Event Term\cell\pard\intbl Count\cell\pard\intbl Percent\cell\row");
        rtf.push_str(r"\trowd\cellx4320\cellx7920\cellx10800\pard\intbl\fs20 Short\cell\pard\intbl 1\cell\pard\intbl 5.0%\cell\row}");
        fs::write(&rtf_path, rtf.as_bytes()).unwrap();

        let (view, cx) = open_workspace(cx, dir.path());
        let (_commands, events) = mock_iom(&view, cx);
        let path_str = rtf_path.to_string_lossy().into_owned();
        events
            .try_send(EngineEvent::OutputFiles(vec![super::OutputFileInfo {
                path: path_str.clone(),
                kind: "RTF".into(),
            }]))
            .unwrap();
        cx.run_until_parked();

        cx.update(|w, cx| {
            w.click("bottom-tab-listing", cx);
            w.render_frame(cx);
            assert!(w.try_find(("output-file-preview", 0usize)).is_some());
            w.click(("output-file-preview", 0usize), cx);
        });
        cx.run_until_parked();

        let preview = cx.update(|w, cx| {
            w.render_frame(cx);
            let app = view.read(cx);
            let tab = app.active_tab().unwrap();
            assert!(tab.is_rtf_preview());
            let super::TabContent::RtfPreview(pv) = &tab.content else {
                panic!("expected RtfPreview tab");
            };
            pv.clone()
        });

        // Wait for background load to finish.
        for _ in 0..80 {
            let ready = cx.update(|_, cx| preview.read(cx).is_ready());
            if ready {
                break;
            }
            cx.background_executor.advance_clock(std::time::Duration::from_millis(20));
            cx.run_until_parked();
        }
        let initial_total: i32 = cx.update(|_, cx| {
            let pv = preview.read(cx);
            assert!(pv.is_ready(), "preview should finish loading");
            let rep = pv.current_report().unwrap();
            assert!(rep.is_consistent(), "expected consistent 2/2, got {rep:?}");
            pv.current_widths_twips().iter().sum()
        });

        // Narrow column 0 drastically while keeping total table width strictly constant.
        cx.update(|_, cx| {
            preview.update(cx, |pv, cx| {
                pv.resize_col_by_twips(0, -3400, cx);
            });
        });
        for _ in 0..100 {
            cx.background_executor.advance_clock(std::time::Duration::from_millis(30));
            cx.run_until_parked();
            let done = cx.update(|_, cx| !preview.read(cx).is_checking());
            if done {
                break;
            }
        }
        cx.update(|w, cx| {
            w.render_frame(cx);
            let pv = preview.read(cx);
            assert_eq!(pv.current_widths_twips().iter().sum::<i32>(), initial_total);
            let rep = pv.current_report().unwrap();
            assert!(!rep.is_consistent(), "narrowed col should overflow, got {rep:?}");
            assert!(rep.actual_pages > rep.planned_pages);
            assert!(w.try_find("rtf-page-status-overflow").is_some());
        });

        // Verify one-click copy ratio / width / SAS code.
        cx.update(|w, cx| w.click("rtf-copy-ratio", cx));
        let ratio_clip = copy_text(cx).unwrap();
        assert!(ratio_clip.starts_with("1 "), "ratio_clip={ratio_clip}");

        cx.update(|w, cx| w.click("rtf-copy-width", cx));
        let width_clip = copy_text(cx).unwrap();
        assert!(width_clip.contains("in"), "width_clip={width_clip}");

        cx.update(|w, cx| w.click("rtf-copy-sas", cx));
        let sas_clip = copy_text(cx).unwrap();
        assert!(sas_clip.contains("cellwidth="), "sas_clip={sas_clip}");

        // Reset restores consistent 2/2 pagination.
        cx.update(|w, cx| w.click("rtf-reset-widths", cx));
        for _ in 0..100 {
            cx.background_executor.advance_clock(std::time::Duration::from_millis(30));
            cx.run_until_parked();
            let done = cx.update(|_, cx| !preview.read(cx).is_checking());
            if done {
                break;
            }
        }
        cx.update(|w, cx| {
            w.render_frame(cx);
            let rep = preview.read(cx).current_report().unwrap();
            assert!(rep.is_consistent(), "expected restored 2/2, got {rep:?}");
            assert!(w.try_find("rtf-page-status-ok").is_some());
        });

        // Verify continuous vertical scrolling moves smoothly from page 1 toward page 2 without clicking page buttons.
        let scroll_pos = cx.update(|w, cx| {
            w.render_frame(cx);
            let bounds = w.find("rtf-preview-root").bounds();
            assert_eq!(preview.read(cx).current_page_num(), 1);
            point(bounds.center().x, bounds.bottom() - px(120.))
        });
        cx.simulate_event(ScrollEvent {
            position: scroll_pos,
            delta: ScrollDelta::Pixels(point(px(0.), px(-1300.))),
            touch_phase: gpui_kit::TouchPhase::Moved,
            ..Default::default()
        });
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            w.render_frame(cx);
            let pv = preview.read(cx);
            assert!(
                pv.scroll_offset_y() < px(-200.),
                "expected vertical scroll offset < -200, got {:?}",
                pv.scroll_offset_y()
            );
            assert_eq!(
                pv.current_page_num(),
                2,
                "expected live page indicator to advance to page 2 after scrolling"
            );
        });
    }

    #[gpui_kit::test]
    fn program_outputs_are_isolated_across_tab_switches_and_reopen(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let t1 = dir.path().join("T1.sas");
        let t2 = dir.path().join("T2.sas");
        fs::write(&t1, "data t1_ds; run;").unwrap();
        fs::write(&t2, "data t2_ds; run;").unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (commands, events) = mock_iom(&view, cx);

        let rtf1 = dir.path().join("T1.rtf").to_string_lossy().into_owned();
        let rtf2 = dir.path().join("T2.rtf").to_string_lossy().into_owned();
        let send_run = |rtf: &str, note: &str, listing: &str, ds: &str| {
            events.try_send(EngineEvent::RunStarted { debug: false }).unwrap();
            events.try_send(EngineEvent::LogChunk(format!("{note}\n"))).unwrap();
            events.try_send(EngineEvent::OutputFiles(vec![super::OutputFileInfo {
                path: rtf.to_string(),
                kind: "RTF".into(),
            }])).unwrap();
            events.try_send(EngineEvent::RunFinished {
                log: String::new(),
                listing: listing.to_string(),
                elapsed: std::time::Duration::from_millis(10),
                datasets: Ok(vec![DatasetInfo {
                    lib: "WORK".into(),
                    name: ds.into(),
                    updated: true,
                    ..Default::default()
                }]),
                libraries: Ok(vec![]),
            }).unwrap();
        };

        // 1. 运行 T1.sas
        press(cx, "f3");
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { .. })));
        send_run(&rtf1, "NOTE: T1", "T1 LIST", "T1_DS");
        cx.run_until_parked();
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert_eq!(app.output_files.iter().map(|f| f.file_name()).collect::<Vec<_>>(), vec!["T1.rtf"]);
            assert!(app.log_lines.iter().any(|l| l.text == "NOTE: T1"));
            assert_eq!(app.listing_lines, vec!["T1 LIST"]);
            assert_eq!(app.datasets.iter().map(|d| d.name.as_str()).collect::<Vec<_>>(), vec!["T1_DS"]);
        });

        // 2. 打开 T2.sas，底部面板应为空（不串显示 T1.rtf）
        cx.update(|w, cx| {
            view.update(cx, |app, cx| app.open_path(t2.clone(), w, cx));
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert!(app.output_files.is_empty());
            assert!(app.log_lines.is_empty());
            assert!(app.listing_lines.is_empty());
            assert!(app.datasets.is_empty());
        });

        // 3. 运行 T2.sas
        press(cx, "f3");
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { .. })));
        send_run(&rtf2, "NOTE: T2", "T2 LIST", "T2_DS");
        cx.run_until_parked();
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert_eq!(app.output_files.iter().map(|f| f.file_name()).collect::<Vec<_>>(), vec!["T2.rtf"]);
            assert!(app.log_lines.iter().any(|l| l.text == "NOTE: T2"));
            assert!(!app.log_lines.iter().any(|l| l.text == "NOTE: T1"));
            assert_eq!(app.listing_lines, vec!["T2 LIST"]);
            assert_eq!(app.datasets.iter().map(|d| d.name.as_str()).collect::<Vec<_>>(), vec!["T2_DS"]);
        });

        // 4. 切回 T1.sas：应显示 T1.rtf、T1 日志/Listing/数据集
        cx.update(|w, cx| {
            view.update(cx, |app, cx| {
                let gid = app.active_group_id;
                app.activate_tab(gid, 0, w, cx);
            });
        });
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert_eq!(app.output_files.iter().map(|f| f.file_name()).collect::<Vec<_>>(), vec!["T1.rtf"]);
            assert!(app.log_lines.iter().any(|l| l.text == "NOTE: T1"));
            assert!(!app.log_lines.iter().any(|l| l.text == "NOTE: T2"));
            assert_eq!(app.listing_lines, vec!["T1 LIST"]);
            assert_eq!(app.datasets.iter().map(|d| d.name.as_str()).collect::<Vec<_>>(), vec!["T1_DS"]);
        });

        // 5. 关闭 T1.sas（切到 T2.sas），再重新打开 T1.sas：仍应恢复 T1 的输出
        cx.update(|w, cx| {
            view.update(cx, |app, cx| app.close_active_tab(w, cx));
        });
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert_eq!(app.output_files.iter().map(|f| f.file_name()).collect::<Vec<_>>(), vec!["T2.rtf"]);
        });
        cx.update(|w, cx| {
            view.update(cx, |app, cx| app.open_path(t1.clone(), w, cx));
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert_eq!(app.output_files.iter().map(|f| f.file_name()).collect::<Vec<_>>(), vec!["T1.rtf"]);
            assert!(app.log_lines.iter().any(|l| l.text == "NOTE: T1"));
            assert_eq!(app.listing_lines, vec!["T1 LIST"]);
            assert_eq!(app.datasets.iter().map(|d| d.name.as_str()).collect::<Vec<_>>(), vec!["T1_DS"]);
        });
    }

    #[gpui_kit::test]
    fn background_run_events_and_preview_tabs_preserve_isolation(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let t1 = dir.path().join("T1.sas");
        let t2 = dir.path().join("T2.sas");
        let rtf1_path = dir.path().join("T1.rtf");
        fs::write(&t1, "data t1_ds; run;").unwrap();
        fs::write(&t2, "data t2_ds; run;").unwrap();
        fs::write(&rtf1_path, r"{\rtf1\ansi{\b T1}\par}").unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (commands, events) = mock_iom(&view, cx);

        let rtf1 = rtf1_path.to_string_lossy().into_owned();
        let rtf2 = dir.path().join("T2.rtf").to_string_lossy().into_owned();

        // 运行 T1.sas 完成
        press(cx, "f3");
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { .. })));
        events.try_send(EngineEvent::RunStarted { debug: false }).unwrap();
        events.try_send(EngineEvent::LogChunk("NOTE: T1 fg\n".into())).unwrap();
        events.try_send(EngineEvent::OutputFiles(vec![super::OutputFileInfo {
            path: rtf1.clone(),
            kind: "RTF".into(),
        }])).unwrap();
        events.try_send(EngineEvent::RunFinished {
            log: String::new(),
            listing: String::new(),
            elapsed: std::time::Duration::from_millis(5),
            datasets: Ok(vec![]),
            libraries: Ok(vec![]),
        }).unwrap();
        cx.run_until_parked();

        // 打开 T2.sas 并提交，但在返回事件前切回 T1.sas
        cx.update(|w, cx| {
            view.update(cx, |app, cx| app.open_path(t2.clone(), w, cx));
        });
        cx.run_until_parked();
        press(cx, "f3");
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { .. })));
        cx.update(|w, cx| {
            view.update(cx, |app, cx| {
                let gid = app.active_group_id;
                app.activate_tab(gid, 0, w, cx);
            });
        });

        // 后台完成 T2.sas
        events.try_send(EngineEvent::RunStarted { debug: false }).unwrap();
        events.try_send(EngineEvent::LogChunk("NOTE: T2 bg\n".into())).unwrap();
        events.try_send(EngineEvent::OutputFiles(vec![super::OutputFileInfo {
            path: rtf2.clone(),
            kind: "RTF".into(),
        }])).unwrap();
        events.try_send(EngineEvent::RunFinished {
            log: String::new(),
            listing: String::new(),
            elapsed: std::time::Duration::from_millis(5),
            datasets: Ok(vec![]),
            libraries: Ok(vec![]),
        }).unwrap();
        cx.run_until_parked();

        // 当前在 T1.sas：仍应显示 T1.rtf 和 T1 日志
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert_eq!(app.output_files.iter().map(|f| f.file_name()).collect::<Vec<_>>(), vec!["T1.rtf"]);
            assert!(app.log_lines.iter().any(|l| l.text == "NOTE: T1 fg"));
            assert!(!app.log_lines.iter().any(|l| l.text == "NOTE: T2 bg"));
        });

        // 打开 RTF 预览标签页：底部面板仍保留 T1.rtf
        cx.update(|w, cx| {
            view.update(cx, |app, cx| app.open_rtf_preview_file(rtf1.clone(), w, cx));
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert!(app.active_tab().unwrap().is_rtf_preview());
            assert_eq!(app.output_files.iter().map(|f| f.file_name()).collect::<Vec<_>>(), vec!["T1.rtf"]);
        });

        // 切到 T2.sas 应显示 T2.rtf，并验证清空 T2 不影响 T1
        cx.update(|w, cx| {
            view.update(cx, |app, cx| {
                let gid = app.active_group_id;
                app.activate_tab(gid, 1, w, cx);
            });
        });
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert_eq!(app.output_files.iter().map(|f| f.file_name()).collect::<Vec<_>>(), vec!["T2.rtf"]);
            assert!(app.log_lines.iter().any(|l| l.text == "NOTE: T2 bg"));
        });
        cx.update(|w, cx| {
            view.update(cx, |app, cx| {
                app.clear_output(cx);
                let gid = app.active_group_id;
                app.activate_tab(gid, 0, w, cx);
            });
        });
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert_eq!(app.output_files.iter().map(|f| f.file_name()).collect::<Vec<_>>(), vec!["T1.rtf"]);
            assert!(app.log_lines.iter().any(|l| l.text == "NOTE: T1 fg"));
        });
    }

    #[gpui_kit::test]
    fn program_output_scope_migrates_on_save_and_rename(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let saved = dir.path().join("saved_u1.sas");
        let renamed = dir.path().join("renamed_u1.sas");
        let (view, cx) = open_workspace(cx, dir.path());
        let (commands, events) = mock_iom(&view, cx);
        let u1_rtf = dir.path().join("U1.rtf").to_string_lossy().into_owned();

        // 在未命名标签中运行
        cx.simulate_input("data u1; run;");
        press(cx, "f3");
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { .. })));
        events.try_send(EngineEvent::RunStarted { debug: false }).unwrap();
        events.try_send(EngineEvent::LogChunk("NOTE: U1\n".into())).unwrap();
        events.try_send(EngineEvent::OutputFiles(vec![super::OutputFileInfo {
            path: u1_rtf.clone(),
            kind: "RTF".into(),
        }])).unwrap();
        events.try_send(EngineEvent::RunFinished {
            log: String::new(),
            listing: String::new(),
            elapsed: std::time::Duration::from_millis(5),
            datasets: Ok(vec![]),
            libraries: Ok(vec![]),
        }).unwrap();
        cx.run_until_parked();

        // 保存为 saved_u1.sas，然后切到新标签再切回
        cx.update(|_, cx| {
            view.update(cx, |app, cx| {
                let gid = app.active_group_id;
                app.finish_save(saved.clone(), "data u1; run;".into(), gid, 0, cx);
            });
        });
        cx.run_until_parked();
        press(cx, "ctrl-n");
        cx.update(|_, cx| {
            assert!(view.read(cx).output_files.is_empty());
        });
        cx.update(|w, cx| {
            view.update(cx, |app, cx| {
                let gid = app.active_group_id;
                app.activate_tab(gid, 0, w, cx);
            });
        });
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert_eq!(app.output_files.iter().map(|f| f.file_name()).collect::<Vec<_>>(), vec!["U1.rtf"]);
            assert!(app.log_lines.iter().any(|l| l.text == "NOTE: U1"));
        });

        // 重命名 saved_u1.sas -> renamed_u1.sas，切走再切回仍保留 U1.rtf
        cx.update(|w, cx| {
            view.update(cx, |app, cx| {
                app.rewrite_moved_paths(&[(saved.clone(), renamed.clone())]);
                let gid = app.active_group_id;
                app.activate_tab(gid, 1, w, cx);
                assert!(app.output_files.is_empty());
                app.activate_tab(gid, 0, w, cx);
            });
        });
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert_eq!(app.output_files.iter().map(|f| f.file_name()).collect::<Vec<_>>(), vec!["U1.rtf"]);
            assert!(app.log_lines.iter().any(|l| l.text == "NOTE: U1"));
        });
    }

    #[gpui_kit::test]
    fn explorer_clicking_rtf_opens_with_windows_default_app_instead_of_source(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let sas_path = dir.path().join("a.sas");
        let rtf_path = dir.path().join("report.RtF");
        fs::write(&sas_path, "run;").unwrap();
        fs::write(&rtf_path, r"{\rtf1\ansi{\b Report}\par}").unwrap();
        let (view, cx) = open_workspace(cx, dir.path());

        // 左键点击 .rtf：调用 Windows 默认应用打开，不打开源码标签页。
        cx.update(|w, cx| w.click(("file-row", 1usize), cx));
        cx.run_until_parked();
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert_eq!(app.last_default_opened_paths, vec![rtf_path.clone()]);
            assert_eq!(app.active_group().unwrap().tabs.len(), 1);
            assert_eq!(app.active_tab().unwrap().path.as_ref(), Some(&sas_path));
            assert!(app.explorer.selected.contains(&rtf_path));
        });

        // 右键“打开源码”(0) 仍可在编辑器中打开 RTF 源码。
        cx.update(|w, cx| w.right_click(("file-row", 1usize), cx));
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            w.within("popup-menu").click(0usize, cx);
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert_eq!(app.active_group().unwrap().tabs.len(), 2);
            assert_eq!(app.active_tab().unwrap().path.as_ref(), Some(&rtf_path));
        });

        // 右键“使用默认应用打开”(2) 再次触发默认应用打开。
        cx.update(|w, cx| w.right_click(("file-row", 1usize), cx));
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            w.within("popup-menu").click(2usize, cx);
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(
                view.read(cx).last_default_opened_paths,
                vec![rtf_path.clone(), rtf_path]
            );
        });
    }
}
