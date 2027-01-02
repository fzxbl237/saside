// Release 构建使用 Windows GUI 子系统，避免弹出控制台窗口；debug 构建保留控制台便于查看日志。
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod components;
mod annotations;
mod batch_overview;
mod completion;
mod dataset_grid;
mod diff;
mod explorer_ops;
mod explorer_state;
mod iom_config;
mod lineage;
mod macro_nav;
mod projects;
mod qc_summary;
mod rtf;
mod sas;
mod sas_lexer;
mod snippets;
mod syntax;
mod tfl;
mod ui;
mod updater;

use gpui_kit::component::TitleBar;
use gpui_kit::component::input;
use gpui_kit::*;

fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("f3", ui::RunSelection, None),
        KeyBinding::new("ctrl-s", ui::SaveFile, None),
        KeyBinding::new("ctrl-n", ui::NewFile, None),
        KeyBinding::new("ctrl-o", ui::OpenFile, None),
        KeyBinding::new("ctrl-f", ui::EditorFind, None),
        KeyBinding::new("ctrl-h", ui::EditorReplace, None),
        KeyBinding::new("ctrl-shift-f", ui::WorkspaceFind, None),
        KeyBinding::new("ctrl-shift-h", ui::WorkspaceReplace, None),
        KeyBinding::new("ctrl-g", ui::GoToLine, None),
        KeyBinding::new("f12", ui::GoToMacroDefinition, None),
        KeyBinding::new("alt-left", ui::NavigateBack, None),
        KeyBinding::new("ctrl-k ctrl-t", ui::SelectColorTheme, None),
        KeyBinding::new("ctrl-/", ui::CommentLines, None),
        KeyBinding::new("ctrl-?", ui::UncommentLines, None),
        KeyBinding::new("ctrl-shift-/", ui::UncommentLines, None),
        KeyBinding::load(
            "ctrl-shift-/",
            Box::new(ui::UncommentLines),
            None,
            true,
            None,
            cx,
        )
        .unwrap(),
        KeyBinding::new("ctrl-shift-l", ui::TransformToLowercase, None),
        KeyBinding::new("ctrl-shift-u", ui::TransformToUppercase, None),
        KeyBinding::new("ctrl-space", input::ShowCompletions, None),
        KeyBinding::new("escape", input::Escape, Some("LogPanel")),
        KeyBinding::new("escape", input::Escape, Some("FilePropertiesModal")),
        KeyBinding::new("ctrl-z", input::Undo, None),
        KeyBinding::new("ctrl-y", input::Redo, None),
        KeyBinding::new("ctrl-x", input::Cut, None),
        KeyBinding::new("ctrl-v", input::Paste, None),
        KeyBinding::new("ctrl-a", input::SelectAll, None),
        KeyBinding::new("escape", input::Escape, Some("ExplorerDeleteModal")),
        KeyBinding::new("escape", input::Escape, Some("Explorer && !Input")),
        KeyBinding::new("shift-alt-r", ui::ExplorerRevealInOS, Some("Explorer && !Input")),
        KeyBinding::new("ctrl-x", ui::ExplorerCut, Some("Explorer && !Input")),
        KeyBinding::new("ctrl-c", ui::ExplorerCopy, Some("Explorer && !Input")),
        KeyBinding::new("ctrl-v", ui::ExplorerPaste, Some("Explorer && !Input")),
        KeyBinding::new("shift-alt-c", ui::ExplorerCopyPath, Some("Explorer && !Input")),
        KeyBinding::new("ctrl-k ctrl-shift-c", ui::ExplorerCopyRelativePath, Some("Explorer && !Input")),
        KeyBinding::new("f2", ui::ExplorerRename, Some("Explorer && !Input")),
        KeyBinding::new("delete", ui::ExplorerDelete, Some("Explorer && !Input")),
        KeyBinding::new("ctrl-c", ui::DatasetCopy, Some("DataTable")),
        KeyBinding::new("ctrl-shift-c", ui::DatasetCopyWithHeaders, Some("DataTable")),
        KeyBinding::new("shift-left", ui::DatasetExtendLeft, Some("DataTable")),
        KeyBinding::new("shift-right", ui::DatasetExtendRight, Some("DataTable")),
    ]);
}

fn install_panic_logger() {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let dir = projects::data_dir();
        let _ = std::fs::create_dir_all(&dir);
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let loc = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "<unknown>".to_string());
        let bt = std::backtrace::Backtrace::force_capture();
        let entry = format!("[{ts}] PANIC at {loc}: {info}\n{bt}\n\n");
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("crash.log"))
        {
            use std::io::Write as _;
            let _ = file.write_all(entry.as_bytes());
        }
        prev(info);
    }));
}

fn main() {
    install_panic_logger();
    updater::cleanup_old_binary();
    let args: Vec<String> = std::env::args().collect();
    if let Some(pos) = args.iter().position(|a| a == "--engine-test") {
        let code = args
            .get(pos + 1)
            .cloned()
            .unwrap_or_else(|| "data class; set sashelp.class; run; proc print data=class(obs=5); run;".to_string());
        std::process::exit(sas::engine::run_engine_cli(code));
    }

    let initial_dir = args
        .iter()
        .skip(1)
        .find(|a| !a.starts_with("--"))
        .map(std::path::PathBuf::from);

    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(|cx| {
            gpui_kit::init(cx);
            // Windows Server / RDP 默认关闭系统客户端区域动画（SPI_GETCLIENTAREAANIMATION=FALSE），
            // gpui-base 会据此开启 reduce_motion 导致所有 loading 动画静止。
            gpui_kit::base::set_reduce_motion_preference(
                gpui_kit::base::ReduceMotionPreference::Allow,
                cx,
            );
            gpui_kit::component::set_locale("zh-CN");
            bind_keys(cx);
            let bounds = Bounds::new(point(px(40.), px(40.)), size(px(1320.), px(800.)));
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(880.), px(560.))),
                titlebar: Some(TitlebarOptions {
                    title: Some("SAS IDE — Rust + GPUI".into()),
                    ..TitleBar::title_bar_options()
                }),
                ..TitleBar::window_options()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| ui::StartupView::new(window, cx, initial_dir))
            })
            .detach_and_log_err(cx);
            cx.activate(true);
        });
}
