//! 工作台颜色主题、图标资源与主题应用。

use super::*;

// ---------- 工作台颜色主题 ----------
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Palette {
    Dark, Light, OneDark, Solarized, ContrastDark, ContrastLight, OneDarkPro,
}

impl Palette {
    pub(super) fn mode(self) -> ThemeMode {
        match self {
            Self::Light | Self::Solarized | Self::ContrastLight => ThemeMode::Light,
            _ => ThemeMode::Dark,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct ColorTheme {
    pub(super) id: &'static str,
    pub(super) group: &'static str,
    pub(super) palette: Option<Palette>,
}

pub(super) const THEMES: &[ColorTheme] = &[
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
    pub(super) fn lookup(id: &str) -> &'static Self {
        THEMES.iter().find(|t| t.id.eq_ignore_ascii_case(id.trim()))
            .unwrap_or_else(|| THEMES.iter().find(|t| t.palette == Some(Palette::Dark)).unwrap())
    }

    pub(super) fn resolve(&self, appearance: WindowAppearance) -> Palette {
        self.palette.unwrap_or(match appearance {
            WindowAppearance::Dark | WindowAppearance::VibrantDark => Palette::Dark,
            _ => Palette::Light,
        })
    }
}

pub(super) struct ThemePicker {
    pub(super) input: Entity<InputState>,
    pub(super) _sub: Subscription,
    pub(super) previous_focus: Option<FocusHandle>,
    pub(super) selected: Option<&'static ColorTheme>,
    pub(super) error: Option<String>,
    pub(super) confirming: bool,
}

impl ThemePicker {
    pub(super) fn matches(&self, cx: &App) -> Vec<&'static ColorTheme> {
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
    pub(super) static ACTIVE_PALETTE: std::cell::Cell<Palette> = const { std::cell::Cell::new(Palette::Dark) };
}

#[derive(Clone, Copy)]
pub(super) struct Swatch([u32; 7]);

impl Swatch {
    const fn with(mut self, palette: Palette, color: u32) -> Self {
        self.0[palette as usize] = color;
        self
    }

    pub(super) fn color(self, palette: Palette) -> Hsla {
        let value = self.0[palette as usize];
        if value > 0xffffff { rgba(value).into() } else { rgb(value).into() }
    }
}

pub(super) fn hsla(color: Swatch) -> Hsla {
    color.color(ACTIVE_PALETTE.get())
}

// 每行一个语义色，列顺序同 Palette：Dark、Light、One Dark、Solarized、深/浅高对比度、One Dark Pro。
// One Dark Pro 参考 Binaryify 的 themes/OneDark-Pro.json（MIT），半透明色使用 RRGGBBAA。
pub(super) const CHROME_BG: Swatch = Swatch([0x181818, 0xf8f8f8, 0x21252b, 0xeee8d5, 0x000000, 0xffffff, 0x21252b]);
pub(super) const TITLE_ACTIVITY_BG: Swatch = CHROME_BG.with(Palette::OneDarkPro, 0x282c34);
pub(super) const EDITOR_BG: Swatch = Swatch([0x1f1f1f, 0xffffff, 0x282c34, 0xfdf6e3, 0x000000, 0xffffff, 0x282c34]);
pub(super) const SURFACE: Swatch = Swatch([0x252526, 0xffffff, 0x2c313a, 0xfffaee, 0x080808, 0xffffff, 0x21252b]);
pub(super) const BORDER: Swatch = Swatch([0x2b2b2b, 0xe0e0e0, 0x3b4049, 0xd6cfb9, 0xffffff, 0x000000, 0x181a1f]);
pub(super) const PANEL_BORDER: Swatch = BORDER.with(Palette::OneDarkPro, 0x3e4452);
pub(super) const STRONG_BORDER: Swatch = Swatch([0x454545, 0xb9b9b9, 0x515865, 0xb1aa96, 0xffffff, 0x000000, 0x3e4452]);
pub(super) const FG: Swatch = Swatch([0xcccccc, 0x333333, 0xabb2bf, 0x40575d, 0xffffff, 0x000000, 0xabb2bf]);
pub(super) const STATUS_FG: Swatch = FG.with(Palette::OneDarkPro, 0x9da5b4);
pub(super) const FG_BRIGHT: Swatch = Swatch([0xffffff, 0x171717, 0xf0f3fa, 0x002b36, 0xffffff, 0x000000, 0xd7dae0]);
pub(super) const TAB_ACTIVE_FG: Swatch = FG_BRIGHT.with(Palette::OneDarkPro, 0xdcdcdc);
pub(super) const MUTED: Swatch = Swatch([0x9d9d9d, 0x565656, 0x9ca5b5, 0x52676b, 0xf2f2f2, 0x161616, 0x9da5b4]);
pub(super) const MUTED_DIM: Swatch = Swatch([0x909090, 0x656565, 0x939daf, 0x57696c, 0xdddddd, 0x252525, 0x7f848e]);
pub(super) const LINE_NUMBER: Swatch = MUTED_DIM.with(Palette::OneDarkPro, 0x495162);
pub(super) const ICON_IDLE: Swatch = MUTED_DIM;
pub(super) const ICON_ACTIVE: Swatch = FG_BRIGHT;
pub(super) const HOVER_BG: Swatch = Swatch([0x2a2d2e, 0xeaecef, 0x323842, 0xe6e0cc, 0x242424, 0xe2e2e2, 0x2c313a]);
pub(super) const SELECTED_BG: Swatch = Swatch([0x37373d, 0xdceafa, 0x3b4353, 0xd6e4dd, 0x16394e, 0xc6e5ff, 0x2c313a]);
pub(super) const ACCENT: Swatch = Swatch([0x0078d4, 0x005fb8, 0x61afef, 0x1169a0, 0x00ffff, 0x000080, 0x4d78cc]);
pub(super) const ACCENT_HOVER: Swatch = Swatch([0x026ec1, 0x0052a0, 0x82c6ff, 0x095786, 0x89ffff, 0x000060, 0x528bff]);
pub(super) const ACCENT_PRESSED: Swatch = Swatch([0x005fb8, 0x00478b, 0x4796d6, 0x054566, 0x00cccc, 0x000040, 0x4067ad]);
pub(super) const ON_ACCENT: Swatch = Swatch([0xffffff, 0xffffff, 0x10151b, 0xffffff, 0x000000, 0xffffff, 0xf8fafd]);
pub(super) const SAS_FILE_ICON: Swatch = Swatch([0x519aba, 0x176997, 0x61afef, 0x146495, 0x00ffff, 0x000080, 0x61afef]);
pub(super) const DATASET_ICON: Swatch = Swatch([0x4fc1ff, 0x006a98, 0x56b6c2, 0x087471, 0x00ffff, 0x000080, 0x56b6c2]);
pub(super) const FOLDER_ICON: Swatch = Swatch([0xdcb67a, 0x915908, 0xe5c07b, 0x865a08, 0xffff00, 0x592600, 0xe5c07b]);
pub(super) const INPUT_BG: Swatch = Swatch([0x313131, 0xf1f1f1, 0x343a45, 0xf6efdb, 0x141414, 0xf5f5f5, 0x1d1f23]);
pub(super) const BUTTON_BG: Swatch = INPUT_BG.with(Palette::OneDarkPro, 0x404754);
pub(super) const INPUT_HOVER: Swatch = Swatch([0x3c3c3c, 0xe5e5e5, 0x414854, 0xe6dec9, 0x252525, 0xe5e5e5, 0x343a45]);
pub(super) const SELECTION: Swatch = Swatch([0x264f78, 0xadd6ff, 0x394b63, 0xc7dfda, 0x003567, 0xbaddff, 0x67769660]);
pub(super) const CARET: Swatch = Swatch([0xaeafad, 0x111111, 0x61afef, 0x073642, 0xffff00, 0x000080, 0x528bff]);
pub(super) const ROW_ALT: Swatch = Swatch([0x232323, 0xf7f8fa, 0x2b303a, 0xf6efda, 0x101010, 0xf5f5f5, 0x2c313c]);
pub(super) const TAB_HOVER_BG: Swatch = ROW_ALT.with(Palette::OneDarkPro, 0x323842);
pub(super) const ACTIVE_LINE: Swatch = Swatch([0x282828, 0xf5f5f5, 0x303641, 0xeee8d5, 0x181818, 0xeeeeee, 0x2c313c]);
pub(super) const SCROLL_THUMB: Swatch = Swatch([0x424242, 0xc1c1c1, 0x505766, 0xcac4b3, 0xffffff, 0x000000, 0x4e566660]);
pub(super) const SCROLL_HOVER: Swatch = Swatch([0x555555, 0xa0a0a0, 0x626b7e, 0xaba694, 0x00ffff, 0x000080, 0x5a637580]);
pub(super) const LINK: Swatch = Swatch([0x4daafc, 0x005fb8, 0x77c1ff, 0x106496, 0x00ffff, 0x000080, 0x61afef]);
pub(super) const ERROR_FG: Swatch = Swatch([0xff6969, 0xb42318, 0xf5838d, 0xb42328, 0xff8787, 0x8b0000, 0xe06c75]);
pub(super) const WARNING_FG: Swatch = Swatch([0xcca700, 0x825000, 0xe5c07b, 0x805700, 0xffff00, 0x572d00, 0xd19a66]);
pub(super) const INFO_FG: Swatch = Swatch([0x58a6ff, 0x005fb8, 0x61afef, 0x09659c, 0x00ffff, 0x000080, 0x61afef]);
pub(super) const CHKLOG_FG: Swatch = Swatch([0xd6a0ff, 0x7835a8, 0xd9a2fa, 0x804197, 0xffaaff, 0x650080, 0xd59aff]);
pub(super) const SUCCESS_FG: Swatch = Swatch([0x89d185, 0x166b31, 0x98c379, 0x447000, 0x68ff68, 0x004000, 0x98c379]);
pub(super) const ERROR_BG: Swatch = Swatch([0x391f20, 0xffecea, 0x402831, 0xffe7d8, 0x300000, 0xffeded, 0x402831]);
pub(super) const WARNING_BG: Swatch = Swatch([0x332b21, 0xfff6da, 0x393428, 0xffefbf, 0x242000, 0xfffacd, 0x393428]);
pub(super) const INFO_BG: Swatch = Swatch([0x1b2b3a, 0xe8f2ff, 0x273746, 0xe4efe8, 0x002039, 0xe1f2ff, 0x273746]);
pub(super) const SUCCESS_BG: Swatch = Swatch([0x1f3a2a, 0xe4f8ea, 0x253b34, 0xe7efcf, 0x002000, 0xe1ffe1, 0x253b34]);
pub(super) const DANGER_BG: Swatch = Swatch([0xc42b1c; 7]);
pub(super) const DANGER_HOVER: Swatch = Swatch([0xaa241b; 7]);
pub(super) const DANGER_ACTIVE: Swatch = Swatch([0x931c13; 7]);
pub(super) const MATCH_BG: Swatch = Swatch([0x604621, 0xffedab, 0x584525, 0xffec97, 0x493d00, 0xffef75, 0xffffff22]);
pub(super) const CURRENT_MATCH_BG: Swatch = Swatch([0x784211, 0xffca70, 0x6a3618, 0xffcd77, 0x632900, 0xffc45e, 0xd19a6644]);
pub(super) const MATCH_FILL: Swatch = Swatch([0xd99737, 0xffcf46, 0xd19a66, 0xffcd33, 0xe7cb00, 0xffda00, 0xffffff22]);
pub(super) const MATCH_OUTLINE: Swatch = Swatch([0xffb454, 0x9b4a00, 0xe5c07b, 0x8a4b00, 0xffff00, 0x6a2800, 0xffffff5a]);
pub(super) const BRACKET_MATCH_FILL: Swatch = Swatch([0x22a6b3, 0x0097a7, 0x56b6c2, 0x2aa198, 0x00ffff, 0x006064, 0x56b6c2]);
pub(super) const BRACKET_MATCH_OUTLINE: Swatch = Swatch([0x4ec9b0, 0x00796b, 0x56b6c2, 0x0f766e, 0x00ffff, 0x004d40, 0x56b6c2]);
pub(super) const MAX_DATASET_ROWS: u64 = crate::dataset_grid::DATASET_PAGE_SIZE as u64;
pub(super) const MAX_DIFF_ROWS: u64 = 50_000;

pub(super) static APP_LOGO: std::sync::LazyLock<Arc<Image>> = std::sync::LazyLock::new(|| {
    Arc::new(Image::from_bytes(ImageFormat::Svg, include_bytes!("../../assets/saside.svg").to_vec()))
});

// 内嵌 codicon SVG（来源于 @vscode/codicons）
pub(super) const ICON_FILES: &[u8] = include_bytes!("../../assets/icons/files.svg");
pub(super) const ICON_SEARCH: &[u8] = include_bytes!("../../assets/icons/search.svg");
pub(super) const ICON_SOURCE_CONTROL: &[u8] = include_bytes!("../../assets/icons/source-control.svg");
pub(super) const ICON_DEBUG: &[u8] = include_bytes!("../../assets/icons/debug-alt.svg");
pub(super) const ICON_EXTENSIONS: &[u8] = include_bytes!("../../assets/icons/extensions.svg");
pub(super) const ICON_ACCOUNT: &[u8] = include_bytes!("../../assets/icons/account.svg");
pub(super) const ICON_SETTINGS: &[u8] = include_bytes!("../../assets/icons/settings-gear.svg");
pub(super) const ICON_CHEVRON_DOWN: &[u8] = include_bytes!("../../assets/icons/chevron-down.svg");
pub(super) const ICON_CHEVRON_RIGHT: &[u8] = include_bytes!("../../assets/icons/chevron-right.svg");
pub(super) const ICON_CLOSE: &[u8] = include_bytes!("../../assets/icons/close.svg");
pub(super) const ICON_PLAY: &[u8] = include_bytes!("../../assets/icons/play.svg");
pub(super) const ICON_STOP_ROUNDED: &[u8] = br#"<svg width="16" height="16" viewBox="0 0 16 16" xmlns="http://www.w3.org/2000/svg" fill="currentColor"><rect x="3" y="3" width="10" height="10" rx="2.5" ry="2.5"/></svg>"#;
pub(super) const ICON_ELLIPSIS: &[u8] = include_bytes!("../../assets/icons/ellipsis.svg");
pub(super) const ICON_TABLE: &[u8] = include_bytes!("../../assets/icons/table.svg");
pub(super) const ICON_LIBRARY: &[u8] = include_bytes!("../../assets/icons/library.svg");
pub(super) const ICON_FOLDER: &[u8] = include_bytes!("../../assets/icons/folder.svg");
pub(super) const ICON_LIB_WORK: &[u8] = include_bytes!("../../assets/icons/library-work.svg");
pub(super) const ICON_PROJECT: &[u8] = include_bytes!("../../assets/icons/project.svg");
pub(super) const ICON_ADD: &[u8] = include_bytes!("../../assets/icons/add.svg");
pub(super) const ICON_REFRESH: &[u8] = include_bytes!("../../assets/icons/refresh.svg");
pub(super) const ICON_OPEN_NEW: &[u8] = include_bytes!("../../assets/icons/open-new.svg");
pub(super) const ICON_NEW_FILE: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-linejoin="round"><path d="M6.5 14.5H2.5v-13H9l4 4V7M8.5 1.5v5H13"/><circle cx="11.5" cy="11.5" r="4"/><path d="M9 11.5h5M11.5 9v5"/></svg>"#;
pub(super) const ICON_NEW_FOLDER: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-linejoin="round"><path d="M6 13.5H1.5v-11H6l2 2h6.5V7M1.5 6.5h8"/><circle cx="11.5" cy="11.5" r="4"/><path d="M9 11.5h5M11.5 9v5"/></svg>"#;
pub(super) const ICON_COLLAPSE_ALL: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor"><rect x="1.5" y="1.5" width="10" height="10" rx="1.5"/><path d="M4 6.5h5M4.5 13q0 1.5 1.5 1.5h7q1.5 0 1.5-1.5V6q0-1.5-1.5-1.5"/></svg>"#;
pub(super) const ICON_LOADING: &[u8] = include_bytes!("../../assets/icons/loading.svg");
pub(super) const ICON_RTF_TO_PDF: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"><path d="M8.5 1.5H4.5L1.5 4.5v9h7"/><path d="M8.5 1.5v3h3"/><path d="M8 9h6M11.5 6.5 14 9l-2.5 2.5"/></svg>"#;
pub(super) const ICON_ISSUE_ERROR_MARK: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round"><path d="M5 5l6 6M11 5l-6 6"/></svg>"#;
pub(super) const ICON_ISSUE_WARNING_MARK: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round"><path d="M8 4.2v4.6"/><circle cx="8" cy="11.7" r="1.1" fill="currentColor" stroke="none"/></svg>"#;

pub(super) fn run_issue_circle_icon(id: impl Into<ElementId>, issue: RunIssue, size: f32) -> impl IntoElement {
    let (bg, mark, tip) = match issue {
        RunIssue::Error => (ERROR_FG, ICON_ISSUE_ERROR_MARK, "运行包含 ERROR"),
        RunIssue::Warning => (WARNING_FG, ICON_ISSUE_WARNING_MARK, "运行包含 WARNING"),
    };
    let glyph_color: Hsla = match ACTIVE_PALETTE.get().mode() {
        ThemeMode::Light => rgb(0xffffff).into(),
        ThemeMode::Dark => hsla(EDITOR_BG),
    };
    div()
        .id(id)
        .test_support()
        .flex_none()
        .size(px(size))
        .rounded_full()
        .bg(hsla(bg))
        .flex()
        .items_center()
        .justify_center()
        .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(tip).build(w, cx))
        .child(svg_icon(mark, size - 2., glyph_color))
}

pub(super) fn svg_icon(data: &'static [u8], size: f32, color: Hsla) -> Icon {
    Icon::default().data(data).with_size(px(size)).text_color(color)
}

pub(super) fn loading_icon(id: impl Into<ElementId>, size: f32, color: Hsla) -> impl IntoElement {
    svg_icon(ICON_LOADING, size, color).with_animation(
        id,
        Animation::new(std::time::Duration::from_millis(800))
            .repeat()
            .with_easing(ease_in_out),
        |this, delta| this.rotate(percentage(delta.clamp(0., 1.))),
    )
}

pub(super) fn parent_dir_name(root: &str) -> String {
    Path::new(root)
        .parent()
        .and_then(|p| p.file_name())
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

pub(super) fn source_icon(source: ProjectSource, size: f32) -> Icon {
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

pub(super) fn file_icon(size: f32) -> Icon {
    Icon::new(IconName::FileText)
        .with_size(px(size))
        .text_color(hsla(SAS_FILE_ICON))
}

pub(super) fn dataset_icon(size: f32) -> Icon {
    svg_icon(ICON_TABLE, size, hsla(DATASET_ICON))
}

pub(super) fn library_icon(name: &str, size: f32) -> Icon {
    let up = name.to_ascii_uppercase();
    match up.as_str() {
        "WORK" => svg_icon(ICON_LIB_WORK, size, hsla(DATASET_ICON)),
        "SASHELP" | "SASUSER" => svg_icon(ICON_FOLDER, size, hsla(FOLDER_ICON)),
        _ => svg_icon(ICON_LIBRARY, size, hsla(DATASET_ICON)),
    }
}

pub(super) fn apply_color_theme(choice: &ColorTheme, appearance: WindowAppearance, cx: &mut App) {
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
        syntax.link_text = token(LINK);
        theme.highlight_theme = Arc::new(hl);
    });
}

pub(super) const SAMPLE_SAS: &str = r#"/* SASIDE 示例程序：浏览 SASHELP.CLASS 数据 */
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

