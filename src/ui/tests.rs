    use super::{ActivityView, FindTarget, IdeApp, LibMembers};
    use crate::sas::engine::{Command, DatasetInfo, EngineEvent, EngineHandle, LibraryInfo};
    use gpui_kit::base::Root;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{
        AppContext, Bounds, ElementId, Entity, ExternalPaths, FileDropEvent, Focusable, Modifiers, MouseButton,
        Pixels, Point, ScrollDelta, ScrollEvent, TestAppContext, VisualTestContext, point, px,
    };
    use std::{fs, path::Path};

    fn successful_run() -> super::BatchOutcome {
        super::BatchOutcome::Finished { summary: Default::default(), elapsed_ms: 0, rtf_mismatch: false }
    }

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
                filter: None, request_seq: 0,
                result: Ok(super::DatasetPayload {
                    columns: vec!["ID".into()], rows: vec![vec!["0001".into()]], truncated: false,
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
    fn theme_reload_reports_recovery_without_rewriting_empty_main(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let (view, cx) = open_workspace(cx, dir.path());
        fs::write(&path, "").unwrap();
        fs::write(crate::projects::backup_path(&path), r#"{"workbench.colorTheme":"One Dark"}"#).unwrap();
        cx.update(|_, cx| view.update(cx, |app, cx| {
            app.maybe_reload_config_after_save(&path, cx);
            assert_eq!(app.current_theme().id, "One Dark");
            assert!(app.log_lines.iter().any(|line| line.text.contains("settings.json 文件损坏")));
            assert!(app.status_detail.contains("已从备份"));
        }));
        assert_eq!(fs::read_to_string(path).unwrap(), "");
    }

    #[gpui_kit::test]
    fn theme_settings_bom_editor_saves_and_reloads(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let original = "\u{feff}{}\r\n";
        fs::write(&path, original).unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        cx.update(|w, cx| view.update(cx, |app, cx| app.open_path(path.clone(), w, cx)));
        cx.run_until_parked();
        let draft = r#"{"workbench.colorTheme":"One Dark"}"#;
        press(cx, "ctrl-a");
        cx.simulate_input(draft);
        press(cx, "ctrl-s");
        cx.run_until_parked();
        assert_eq!(fs::read_to_string(&path).unwrap(), format!("\u{feff}{draft}"));
        assert_eq!(fs::read_to_string(crate::projects::backup_path(&path)).unwrap(), original);
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert_eq!(app.current_theme().id, "One Dark");
            assert!(!app.active_tab().unwrap().dirty);
            assert!(!app.log_lines.iter().any(|line| line.text.contains("settings.json 文件损坏")));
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
            assert_eq!(fs::read_to_string(crate::projects::backup_path(&path)).unwrap(), saved);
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
            assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, debug: false, .. }) if code == expected));
            // 执行期间绿色播放按钮应切换为红色停止按钮。
            cx.update(|w, cx| {
                let gid = view.read(cx).active_group_id;
                w.render_frame(cx);
                assert!(w.try_find(format!("tab-bar-run-{gid}")).is_none());
                assert!(w.try_find(format!("tab-bar-stop-{gid}")).is_some());
                view.update(cx, |app, cx| app.finish_run(successful_run(), cx));
                w.render_frame(cx);
                assert!(w.try_find(format!("tab-bar-stop-{gid}")).is_none());
                w.click(format!("tab-bar-run-{gid}"), cx);
            });
            assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, debug: false, .. }) if code == expected));
            cx.update(|_, cx| {
                view.update(cx, |app, cx| app.finish_run(successful_run(), cx));
            });
        }
        // 停止后等待每条提交的实际回执，不能提前进入 Ready。
        press(cx, "f3");
        press(cx, "f3");
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { .. })));
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { .. })));
        cx.update(|w, cx| {
            let gid = view.read(cx).active_group_id;
            assert_eq!(view.read(cx).submitted_files.len(), 2);
            w.render_frame(cx);
            w.click(format!("tab-bar-stop-{gid}"), cx);
            assert_eq!(view.read(cx).submitted_files.len(), 2);
            view.update(cx, |app, cx| app.finish_run(successful_run(), cx));
            assert!(view.read(cx).status == super::EngineStatus::Running);
            view.update(cx, |app, cx| app.on_engine_event(EngineEvent::RunSkipped, w, cx));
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

    fn large_find_text(tail: &str) -> String {
        format!("{}{tail}", "x='中文';\r\n".repeat(11000))
    }

    fn advance_find(cx: &mut VisualTestContext, millis: u64) {
        cx.run_until_parked();
        cx.background_executor.advance_clock(std::time::Duration::from_millis(millis));
        cx.run_until_parked();
    }

    #[gpui_kit::test]
    fn local_find_large_debounce_cache_scope_and_pending_steps(cx: &mut TestAppContext) {
        use std::sync::Arc;
        let dir = tempfile::tempdir().unwrap();
        let text = large_find_text("目标; 目标x;\r\n/* 目标 */\r\n'目标';");
        let ranges: Vec<_> = text.match_indices("目标").map(|(i, s)| i..i + s.len()).collect();
        fs::write(dir.path().join("large.sas"), &text).unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let editor = cx.update(|_, cx| view.read(cx).active_tab().unwrap().editor().unwrap().clone());
        press(cx, "ctrl-f");
        cx.simulate_input("目");
        advance_find(cx, 80);
        let (old, doc) = cx.update(|_, cx| {
            let panel = &view.read(cx).find;
            (Arc::downgrade(&panel.pending.as_ref().unwrap().ticket), panel.document.clone().unwrap())
        });
        cx.simulate_input("标");
        press(cx, "enter");
        press(cx, "shift-enter");
        cx.update(|w, cx| w.click("find-previous", cx));
        advance_find(cx, 119);
        assert_eq!(old.strong_count(), 0);
        cx.update(|_, cx| view.update(cx, |app, cx| {
            // 同一份正文、不同的请求：迟到的错误不能覆盖新查询，也不能拿走它的步进。
            let stale = super::FindResults { error: Some("old".into()), ..Default::default() };
            app.finish_find(&old, &doc, super::FindScope::All, stale, cx);
            assert_eq!(app.find.pending.as_ref().unwrap().steps, -1);
            assert!(app.find.results.hits.is_empty() && app.find.results.error.is_none());
            assert!(doc.text.get().is_none());
            assert_eq!(editor.read(cx).selected_range(), 0..0);
        }));
        advance_find(cx, 1);
        cx.update(|w, cx| {
            let panel = &view.read(cx).find;
            assert!(panel.pending.is_none());
            assert_eq!(panel.marks.as_ref().unwrap().get_ranges(cx), ranges);
            assert_eq!(editor.read(cx).selected_range(), ranges[3]);
            assert_eq!(panel.results.current, 3);
            assert!(doc.text.get().is_some() && doc.comments.get().is_none());
            w.render_frame(cx);
            w.click("find-word", cx);
        });
        cx.update(|w, cx| {
            let panel = &view.read(cx).find;
            assert!(panel.results.hits.is_empty());
            assert!(panel.marks.as_ref().unwrap().get_ranges(cx).is_empty());
            assert!(panel.current_mark.as_ref().unwrap().get_ranges(cx).is_empty());
            w.render_frame(cx);
            w.click("find-next", cx);
        });
        advance_find(cx, 120);
        cx.update(|_, cx| {
            let panel = &view.read(cx).find;
            assert_eq!(panel.results.hits.len(), 3);
            assert_eq!(editor.read(cx).selected_range(), ranges[0]);
        });
        choose_find_scope(cx, 1);
        advance_find(cx, 120);
        cx.update(|_, cx| {
            let panel = &view.read(cx).find;
            assert_eq!(panel.marks.as_ref().unwrap().get_ranges(cx), [ranges[0].clone(), ranges[3].clone()]);
            assert_eq!(doc.comments.get().unwrap().len(), 1);
        });
        choose_find_scope(cx, 2);
        advance_find(cx, 120);
        cx.update(|w, cx| {
            let panel = &view.read(cx).find;
            assert!(Arc::ptr_eq(panel.document.as_ref().unwrap(), &doc));
            assert_eq!(panel.marks.as_ref().unwrap().get_ranges(cx), [ranges[2].clone()]);
            w.render_frame(cx);
            w.click("find-regex", cx);
        });
        press(cx, "ctrl-a");
        cx.simulate_input("[");
        advance_find(cx, 120);
        cx.update(|_, cx| assert!(view.read(cx).find.results.error.is_some()));
        press(cx, "ctrl-a");
        cx.simulate_input("^目标");
        choose_find_scope(cx, 1);
        advance_find(cx, 120);
        cx.update(|_, cx| {
            let panel = &view.read(cx).find;
            assert!(panel.results.error.is_none());
            assert_eq!(panel.marks.as_ref().unwrap().get_ranges(cx), [ranges[0].clone()]);
            assert!(Arc::ptr_eq(panel.document.as_ref().unwrap(), &doc));
        });
        press(cx, "ctrl-f");
        press(cx, "backspace");
        cx.update(|_, cx| {
            let panel = &view.read(cx).find;
            assert!(panel.query.text.is_empty() && panel.pending.is_none() && panel.document.is_none());
            assert!(panel.marks.as_ref().unwrap().get_ranges(cx).is_empty());
        });
    }

    #[gpui_kit::test]
    fn local_find_large_cursor_edit_and_undo_supersede_navigation(cx: &mut TestAppContext) {
        use std::sync::Arc;
        let dir = tempfile::tempdir().unwrap();
        let text = large_find_text("one; one;");
        fs::write(dir.path().join("large.sas"), &text).unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let editor = cx.update(|_, cx| view.read(cx).active_tab().unwrap().editor().unwrap().clone());
        press(cx, "ctrl-f");
        cx.simulate_input("one");
        press(cx, "enter");
        let doc = cx.update(|w, cx| {
            let doc = view.read(cx).find.document.clone().unwrap();
            editor.update(cx, |state, cx| {
                state.set_selected_range(1..1, cx);
                state.focus(w, cx);
            });
            doc
        });
        cx.update(|_, cx| {
            let pending = view.read(cx).find.pending.as_ref().unwrap();
            assert!(pending.reveal_at.is_none());
            assert_eq!(pending.steps, 0);
        });
        advance_find(cx, 120);
        cx.update(|_, cx| assert_eq!(editor.read(cx).selected_range(), 1..1));
        cx.simulate_input("one;");
        let changed = cx.update(|_, cx| {
            let app = view.read(cx);
            let changed = app.find.document.clone().unwrap();
            assert!(!Arc::ptr_eq(&doc, &changed));
            assert_eq!(changed.revision, app.active_tab().unwrap().edit_revision);
            assert!(changed.revision > doc.revision);
            assert!(app.find.results.hits.is_empty());
            changed
        });
        advance_find(cx, 120);
        cx.update(|_, cx| {
            assert_eq!(view.read(cx).find.results.hits.len(), 3);
            assert_eq!(editor.read(cx).selected_range(), 5..5);
        });
        press(cx, "ctrl-z");
        advance_find(cx, 120);
        cx.update(|_, cx| {
            let panel = &view.read(cx).find;
            assert!(!Arc::ptr_eq(&changed, panel.document.as_ref().unwrap()));
            assert_eq!(panel.results.hits.len(), 2);
            assert!(editor.read(cx).text() == text.as_str());
            assert_eq!(editor.read(cx).selected_range(), 1..1);
        });
    }

    #[gpui_kit::test]
    fn local_find_large_replace_waits_then_reselects_and_undoes(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let original = large_find_text("中文 v12;\r\nv34; v56;");
        fs::write(dir.path().join("large.sas"), &original).unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let editor = cx.update(|_, cx| view.read(cx).active_tab().unwrap().editor().unwrap().clone());
        press(cx, "ctrl-h");
        cx.update(|w, cx| w.click("find-regex", cx));
        cx.simulate_input(r"v(\d+)");
        press(cx, "tab");
        cx.simulate_input("值$1");
        press(cx, "enter");
        press(cx, "ctrl-enter");
        advance_find(cx, 120);
        cx.update(|_, cx| {
            assert!(!view.read(cx).active_tab().unwrap().dirty);
            assert!(editor.read(cx).text() == original.as_str());
            assert_eq!(editor.read(cx).selected_text().to_string(), "v12");
        });
        press(cx, "enter");
        press(cx, "ctrl-enter");
        advance_find(cx, 120);
        let first = original.replacen("v12", "值12", 1);
        cx.update(|_, cx| {
            assert!(editor.read(cx).text() == first.as_str());
            assert_eq!(editor.read(cx).selected_text().to_string(), "v34");
            assert_eq!(view.read(cx).find.results.hits.len(), 2);
        });
        press(cx, "ctrl-enter");
        advance_find(cx, 120);
        cx.update(|_, cx| {
            assert!(editor.read(cx).text() == original.replace('v', "值").as_str());
            assert!(view.read(cx).find.results.hits.is_empty());
        });
        press(cx, "escape");
        press(cx, "ctrl-z");
        cx.update(|_, cx| assert!(editor.read(cx).text() == first.as_str()));
        press(cx, "ctrl-z");
        cx.update(|_, cx| assert!(editor.read(cx).text() == original.as_str()));
    }

    #[gpui_kit::test]
    fn local_find_large_replace_selection_preserves_user_range(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let original = large_find_text("中文 v0; v1; /* v2 */\r\nv3; v4;");
        fs::write(dir.path().join("large.sas"), &original).unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let range = original.find('0').unwrap()..original.find('4').unwrap();
        let editor = cx.update(|w, cx| {
            let editor = view.read(cx).active_tab().unwrap().editor().unwrap().clone();
            editor.update(cx, |s, cx| {
                s.set_selected_range(range.clone(), cx);
                s.focus(w, cx);
            });
            editor
        });
        press(cx, "ctrl-h");
        cx.update(|w, cx| w.click("find-regex", cx));
        cx.simulate_input(r"v(\d+)");
        press(cx, "tab");
        cx.simulate_input("值$1");
        choose_find_scope(cx, 1);
        cx.update(|w, cx| view.update(cx, |app, cx| {
            app.replace_find(super::ReplaceTarget::Selection, w, cx);
            assert!(editor.read(cx).text() == original.as_str());
        }));
        advance_find(cx, 120);
        cx.update(|w, cx| {
            let panel = &view.read(cx).find;
            assert_eq!(panel.selection, Some(range));
            assert_eq!(panel.selection_hits().len(), 2);
            w.render_frame(cx);
            w.click("replace-selection", cx);
        });
        advance_find(cx, 120);
        cx.update(|_, cx| {
            let expected = original.replace("v1", "值1").replace("v3", "值3");
            assert!(editor.read(cx).text() == expected.as_str());
            assert_eq!(editor.read(cx).selected_text().to_string(), "0; 值1; /* v2 */\r\n值3; v");
            assert!(view.read(cx).find.selection_hits().is_empty());
            assert_eq!(view.read(cx).find.results.hits.len(), 2);
        });
        press(cx, "escape");
        press(cx, "ctrl-z");
        cx.update(|_, cx| assert!(editor.read(cx).text() == original.as_str()));
    }

    #[gpui_kit::test]
    fn local_find_large_same_size_change_blocks_old_replace_and_navigation(cx: &mut TestAppContext) {
        use std::sync::Arc;
        let dir = tempfile::tempdir().unwrap();
        let a = large_find_text("old; new; new;");
        let b = large_find_text("new; old; new;");
        let c = large_find_text("new; new; old;");
        fs::write(dir.path().join("large.sas"), &a).unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        press(cx, "ctrl-h");
        cx.simulate_input("old");
        press(cx, "tab");
        cx.simulate_input("bad");
        advance_find(cx, 120);
        let editor = cx.update(|w, cx| view.update(cx, |app, cx| {
            let editor = app.active_tab().unwrap().editor().unwrap().clone();
            let original = app.find.document.clone().unwrap();
            assert_eq!(app.find.results.active().unwrap().range.start, a.find("old").unwrap());
            // set_value 不发送 Change；模拟在调用方显式刷新之前立即执行替换。
            editor.update(cx, |s, cx| s.set_value(b.clone(), w, cx));
            assert_eq!(app.active_tab().unwrap().edit_revision, original.revision);
            app.replace_find(super::ReplaceTarget::All, w, cx);
            assert!(editor.read(cx).text() == b.as_str());
            assert!(!Arc::ptr_eq(app.find.document.as_ref().unwrap(), &original));
            assert!(app.find.pending.is_some() && app.find.results.hits.is_empty());
            editor
        }));
        advance_find(cx, 120);
        cx.update(|w, cx| view.update(cx, |app, cx| {
            assert_eq!(app.find.results.active().unwrap().range.start, b.find("old").unwrap());
            editor.update(cx, |s, cx| s.set_value(c.clone(), w, cx));
            app.step_find(false, cx);
            assert_eq!(editor.read(cx).selected_range(), 0..0);
            assert!(app.find.pending.is_some() && app.find.results.hits.is_empty());
        }));
        advance_find(cx, 120);
        cx.update(|_, cx| {
            assert_eq!(view.read(cx).find.results.active().unwrap().range.start, c.find("old").unwrap());
            assert!(!view.read(cx).active_tab().unwrap().dirty);
        });
    }

    #[gpui_kit::test]
    fn local_find_large_same_size_change_during_scan_rejects_old_result(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let before = large_find_text("old; new;");
        let after = large_find_text("new; old;");
        fs::write(dir.path().join("large.sas"), &before).unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        press(cx, "ctrl-f");
        cx.simulate_input("old");
        let editor = cx.update(|w, cx| view.update(cx, |app, cx| {
            let editor = app.active_tab().unwrap().editor().unwrap().clone();
            let request = std::sync::Arc::downgrade(&app.find.pending.as_ref().unwrap().ticket);
            let doc = app.find.document.clone().unwrap();
            let results = doc.search(&app.find.query, super::FindScope::All, || request.strong_count() == 0);
            assert_eq!(results.active().unwrap().range.start, before.find("old").unwrap());
            editor.update(cx, |s, cx| s.set_value(after.clone(), w, cx));
            app.finish_find(&request, &doc, super::FindScope::All, results, cx);
            assert!(app.find.pending.is_some() && app.find.results.hits.is_empty());
            assert!(app.find.marks.as_ref().unwrap().get_ranges(cx).is_empty());
            assert_eq!(editor.read(cx).selected_range(), 0..0);
            editor
        }));
        advance_find(cx, 120);
        cx.update(|_, cx| {
            assert_eq!(view.read(cx).find.results.active().unwrap().range.start, after.find("old").unwrap());
            assert_eq!(editor.read(cx).selected_range(), 0..0);
        });
    }

    #[gpui_kit::test]
    fn local_find_large_disk_sync_and_extension_change_refresh_scope(cx: &mut TestAppContext) {
        use std::sync::Arc;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("large.sas");
        let plain = path.with_extension("txt");
        let before = large_find_text("old; new; /* old */");
        let after = large_find_text("new; old; /* old */");
        fs::write(&path, &before).unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        press(cx, "ctrl-f");
        cx.simulate_input("old");
        choose_find_scope(cx, 1);
        advance_find(cx, 120);
        let old = cx.update(|w, cx| view.update(cx, |app, cx| {
            assert_eq!(app.find.results.hits.len(), 1);
            assert_eq!(app.find.results.active().unwrap().range.start, before.find("old").unwrap());
            app.refresh_find(true, cx);
            fs::write(&path, &after).unwrap();
            app.check_visible_tabs_external_changes(w, cx);
            (Arc::downgrade(&app.find.pending.as_ref().unwrap().ticket), app.find.document.clone().unwrap())
        }));
        cx.run_until_parked();
        cx.update(|w, cx| view.update(cx, |app, cx| {
            let tab = app.active_tab().unwrap();
            assert!(tab.external_change.is_some());
            app.sync_tab_from_disk(tab.nav_id, w, cx);
        }));
        cx.run_until_parked();
        cx.update(|_, cx| view.update(cx, |app, cx| {
            let tab = app.active_tab().unwrap();
            assert!(tab.external_change.is_none() && !tab.dirty);
            assert!(tab.editor().unwrap().read(cx).text() == after.as_str());
            assert_eq!(old.0.strong_count(), 0);
            assert!(!Arc::ptr_eq(app.find.document.as_ref().unwrap(), &old.1));
            let current = Arc::downgrade(&app.find.pending.as_ref().unwrap().ticket);
            // 即使票据匹配，旧的正文快照也不能取走当前任务。
            for request in [&old.0, &current] {
                app.finish_find(request, &old.1, super::FindScope::Code, Default::default(), cx);
                assert_eq!(current.strong_count(), 1);
            }
        }));
        advance_find(cx, 120);
        cx.update(|_, cx| view.update(cx, |app, cx| {
            assert_eq!(app.find.results.hits.len(), 1);
            assert_eq!(app.find.results.active().unwrap().range.start, after.find("old").unwrap());
            fs::rename(&path, &plain).unwrap();
            app.rewrite_moved_paths(&[(path.clone(), plain.clone())], cx);
            assert!(app.find.results.hits.is_empty());
        }));
        advance_find(cx, 120);
        cx.update(|_, cx| view.update(cx, |app, cx| {
            assert_eq!(app.find.results.hits.len(), 2);
            fs::rename(&plain, &path).unwrap();
            app.rewrite_moved_paths(&[(plain, path)], cx);
        }));
        advance_find(cx, 120);
        cx.update(|_, cx| assert_eq!(view.read(cx).find.results.hits.len(), 1));
    }

    #[gpui_kit::test]
    fn local_find_large_workspace_replace_updates_clean_buffer(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("large.sas");
        let body = large_find_text("old; new;");
        fs::write(&path, format!("\u{feff}{body}")).unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        press(cx, "ctrl-shift-h");
        cx.simulate_input("old");
        press(cx, "enter");
        cx.run_until_parked();
        cx.update(|w, cx| view.update(cx, |app, cx| {
            assert_eq!(app.search.results.as_ref().unwrap().files.len(), 1);
            app.search.replacement.update(cx, |s, cx| s.set_value("new", w, cx));
            app.focus_active_editor(w, cx);
        }));
        press(cx, "ctrl-f");
        cx.simulate_input("new");
        advance_find(cx, 120);
        cx.update(|w, cx| {
            assert_eq!(view.read(cx).find.results.hits.len(), 1);
            w.render_frame(cx);
            w.click("search-prepare-replace", cx);
            w.click("search-confirm", cx);
        });
        advance_find(cx, 120);
        let expected = body.replace("old", "new");
        assert_eq!(fs::read_to_string(path).unwrap(), format!("\u{feff}{expected}"));
        cx.update(|_, cx| {
            let app = view.read(cx);
            let tab = app.active_tab().unwrap();
            assert!(!tab.dirty && tab.editor().unwrap().read(cx).text() == expected.as_str());
            assert_eq!(app.find.results.hits.len(), 2);
            assert_eq!(app.find.results.active().unwrap().range.start, expected.find("new").unwrap());
        });
    }

    #[gpui_kit::test]
    fn local_find_large_theme_write_replaces_snapshot(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let settings = serde_json::json!({ "custom": vec!["中文内容"; 11000], "workbench.colorTheme": "One Dark" });
        fs::write(&path, serde_json::to_string_pretty(&settings).unwrap()).unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        cx.update(|w, cx| view.update(cx, |app, cx| app.open_path(path.clone(), w, cx)));
        cx.run_until_parked();
        press(cx, "ctrl-f");
        cx.simulate_input("System");
        advance_find(cx, 120);
        let doc = cx.update(|_, cx| {
            let panel = &view.read(cx).find;
            assert!(panel.results.hits.is_empty());
            panel.document.clone().unwrap()
        });
        theme_shortcut(cx);
        cx.simulate_input("system");
        press(cx, "enter");
        advance_find(cx, 120);
        let saved = fs::read_to_string(&path).unwrap();
        cx.update(|_, cx| {
            let app = view.read(cx);
            let tab = app.active_tab().unwrap();
            assert!(!tab.dirty && tab.editor().unwrap().read(cx).text() == saved.as_str());
            assert!(!std::sync::Arc::ptr_eq(app.find.document.as_ref().unwrap(), &doc));
            assert_eq!(app.find.results.active().unwrap().range.start, saved.find("System").unwrap());
        });
    }

    #[gpui_kit::test]
    fn local_find_large_panel_tabs_and_workspace_discard_pending(cx: &mut TestAppContext) {
        use std::sync::Arc;
        let dir = tempfile::tempdir().unwrap();
        let next = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("large.sas"), large_find_text("needle;")).unwrap();
        fs::write(next.path().join("next.sas"), "run;").unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        press(cx, "ctrl-f");
        cx.simulate_input("needle");
        let ticket = |app: &IdeApp| Arc::downgrade(&app.find.pending.as_ref().unwrap().ticket);
        let closed = cx.update(|_, cx| ticket(view.read(cx)));
        press(cx, "escape");
        assert_eq!(closed.strong_count(), 0);
        press(cx, "ctrl-f");
        cx.update(|w, cx| view.update(cx, |app, cx| {
            let gid = app.active_group_id;
            let old = ticket(app);
            let doc = app.find.document.clone().unwrap();
            app.push_tab(None, "other.sas".into(), &large_find_text("needle; needle;"), None, w, cx);
            assert!(app.find.target.is_none() && app.find.document.is_none());
            assert_eq!(old.strong_count(), 0);
            let other = app.active_tab().unwrap().editor().unwrap().clone();
            let other_id = app.active_tab().unwrap().nav_id;
            app.open_find(false, w, cx);
            let current = ticket(app);
            let stale = super::FindResults { error: Some("old".into()), ..Default::default() };
            app.finish_find(&old, &doc, super::FindScope::All, stale, cx);
            assert_eq!(app.find.target, Some(FindTarget::Editor(other.entity_id())));
            assert!(ticket(app).ptr_eq(&current) && app.find.results.error.is_none());
            assert_eq!(other.read(cx).selected_range(), 0..0);
            app.activate_tab(gid, 0, w, cx);
            app.activate_tab(gid, 1, w, cx);
            assert_eq!(current.strong_count(), 0);
            assert!(app.find.target.is_none());
            app.open_find(false, w, cx);
            let closing = ticket(app);
            app.close_confirmed_tab(other_id, w, cx);
            assert_eq!(closing.strong_count(), 0);
            // 新建及复用空白 QC 标签；在下一帧之前就要清掉任务。
            for _ in 0..2 {
                app.open_find(false, w, cx);
                let active = ticket(app);
                app.open_diff_tab(None, w, cx);
                assert!(app.find.target.is_none() && app.find.document.is_none());
                assert_eq!(active.strong_count(), 0);
                app.activate_tab(gid, 0, w, cx);
            }
            assert_eq!(app.groups[0].tabs.len(), 2);
            app.open_find(false, w, cx);
        }));
        advance_find(cx, 120);
        let switching = cx.update(|w, cx| view.update(cx, |app, cx| {
            let marks = app.find.marks.clone().unwrap();
            assert_eq!(marks.get_ranges(cx).len(), 1);
            app.refresh_find(true, cx);
            assert!(marks.get_ranges(cx).is_empty());
            app.open_project_path(&next.path().to_string_lossy(), w, cx);
            ticket(app)
        }));
        advance_find(cx, 120);
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert_eq!(switching.strong_count(), 0);
            assert_eq!(app.workspace_dir, next.path());
            assert!(app.find.target.is_none() && app.find.pending.is_none() && app.find.document.is_none());
            assert_eq!(app.active_tab().unwrap().editor().unwrap().read(cx).selected_range(), 0..0);
        });
    }

    #[gpui_kit::test]
    fn local_find_small_unchanged_hits_now_in_a_comment_cannot_be_replaced(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let code = "   old; old;   ";
        let comment = "/* old; old; */";
        fs::write(dir.path().join("scope.sas"), code).unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        press(cx, "ctrl-h");
        cx.simulate_input("old");
        press(cx, "tab");
        cx.simulate_input("bad");
        choose_find_scope(cx, 1);
        cx.update(|w, cx| view.update(cx, |app, cx| {
            let editor = app.active_tab().unwrap().editor().unwrap().clone();
            assert_eq!(app.find.results.hits.len(), 2);
            editor.update(cx, |s, cx| s.set_value(comment, w, cx));
            app.replace_find(super::ReplaceTarget::All, w, cx);
            assert!(editor.read(cx).text() == comment);
            assert!(app.find.pending.is_none() && app.find.results.hits.is_empty());
            editor.update(cx, |s, cx| s.set_value(code, w, cx));
            app.refresh_find(true, cx);
            assert_eq!(app.find.results.hits.len(), 2);
            editor.update(cx, |s, cx| s.set_value(comment, w, cx));
            app.step_find(false, cx);
            assert_eq!(editor.read(cx).selected_range(), 0..0);
            assert!(app.find.results.hits.is_empty());
            assert!(app.find.marks.as_ref().unwrap().get_ranges(cx).is_empty());
        }));
        cx.update(|_, cx| assert!(!view.read(cx).active_tab().unwrap().dirty));
    }

    #[gpui_kit::test]
    fn local_find_large_unchanged_hits_now_in_a_comment_clear_on_repaint(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let code = large_find_text(&format!("   old; old;   \r\n{}", large_find_text("")));
        let comment = code.replace("   old; old;   ", "/* old; old; */");
        assert_eq!(code.len(), comment.len());
        assert_eq!(code.find("old"), comment.find("old"));
        fs::write(dir.path().join("scope.sas"), code).unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        press(cx, "ctrl-f");
        cx.simulate_input("old");
        choose_find_scope(cx, 1);
        advance_find(cx, 120);
        let editor = cx.update(|w, cx| view.update(cx, |app, cx| {
            let editor = app.active_tab().unwrap().editor().unwrap().clone();
            assert_eq!(app.find.results.hits.len(), 2);
            editor.update(cx, |s, cx| s.set_value(comment, w, cx));
            app.repaint_theme(cx);
            assert!(app.find.pending.is_some() && app.find.results.hits.is_empty());
            assert!(app.find.marks.as_ref().unwrap().get_ranges(cx).is_empty());
            assert!(app.find.current_mark.as_ref().unwrap().get_ranges(cx).is_empty());
            editor
        }));
        advance_find(cx, 120);
        cx.update(|_, cx| {
            let panel = &view.read(cx).find;
            assert!(panel.pending.is_none() && panel.results.hits.is_empty());
            assert_eq!(editor.read(cx).selected_range(), 0..0);
        });
    }

    #[gpui_kit::test]
    fn local_find_large_limit_blocks_bulk_replace_but_keeps_navigation(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let line = "x='中文';\r\n";
        let text = line.repeat(super::FIND_LIMIT + 1);
        fs::write(dir.path().join("limit.sas"), &text).unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        press(cx, "ctrl-h");
        cx.simulate_input("中");
        advance_find(cx, 120);
        cx.update(|w, cx| view.update(cx, |app, cx| {
            let editor = app.active_tab().unwrap().editor().unwrap().clone();
            assert!(app.find.results.limited);
            assert_eq!(app.find.results.hits.len(), super::FIND_LIMIT);
            app.find.selection = Some(0..text.len());
            app.replace_find(super::ReplaceTarget::All, w, cx);
            app.replace_find(super::ReplaceTarget::Selection, w, cx);
            assert!(editor.read(cx).text() == text.as_str());
            app.step_find(true, cx);
            let last = (super::FIND_LIMIT - 1) * line.len() + line.find('中').unwrap();
            assert_eq!(editor.read(cx).selected_range(), last..last + '中'.len_utf8());
            assert_eq!(app.find.marks.as_ref().unwrap().get_ranges(cx).len(), super::FIND_LIMIT);
        }));
        cx.update(|_, cx| assert!(!view.read(cx).active_tab().unwrap().dirty));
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
        choose_edit(cx, 14); // 编辑 > 查找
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
        choose_edit(cx, 18); // 编辑 > 跳转到行
        cx.update(|w, cx| {
            w.render_frame(cx);
            let app = view.read(cx);
            assert_eq!(app.goto_target, Some(FindTarget::Log));
            assert!(app.goto_input.read(cx).focus_handle(cx).is_focused(w));
        });
        press(cx, "escape");
        cx.update(|w, cx| view.update(cx, |app, cx| app.focus_active_editor(w, cx)));
        choose_edit(cx, 14);
        cx.update(|w, cx| {
            w.render_frame(cx);
            assert!(matches!(view.read(cx).find.target, Some(FindTarget::Editor(_))));
            view.update(cx, |app, cx| app.close_active_tab(w, cx));
            assert!(view.read(cx).active_tab().is_none());
        });
        choose_edit(cx, 14);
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

    #[gpui_kit::test]
    fn log_diagnostics_locate_selection_and_reject_stale_editor(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let code = "set work.x;\r\n/* 中文 */\r\ndata b;\r\n  set work.x;\r\nrun;";
        fs::write(dir.path().join("demo.sas"), code).unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (_commands, events) = mock_iom(&view, cx);
        let editor = cx.update(|_, cx| view.update(cx, |app, cx| {
            let editor = app.active_tab().unwrap().editor().unwrap().clone();
            editor.update(cx, |s, cx| s.set_selected_range(code.find("data").unwrap()..code.len(), cx));
            app.submit_selection(true, cx);
            editor
        }));
        events.try_send(EngineEvent::RunStarted { debug: true }).unwrap();
        events.try_send(EngineEvent::LogChunk("982     set work.x;\nERROR: File WORK.X does not exist.\n".into())).unwrap();
        cx.run_until_parked();
        append_run(&view, cx, "ERROR: File WORK.X does not exist.");
        click_log_filter(cx, "log-filter-diagnostics");
        let row = cx.update(|w, cx| {
            let app = view.read(cx);
            assert_eq!(app.log_index.len(), 1);
            let row = app.log_index.row(0).unwrap();
            assert_eq!(app.log_index.diagnostics.get(row).unwrap().count, 2);
            assert_eq!(app.log_index.errors.len(), 2);
            w.click(("log-diagnostic", row), cx);
            row
        });
        cx.run_until_parked();
        cx.update(|w, cx| {
            let start = code.rfind("set").unwrap();
            assert_eq!(editor.read(cx).selected_range(), start..start + "set work.x;".len());
            editor.update(cx, |s, cx| {
                s.set_value(code.replace("data b", "data c"), w, cx);
                s.set_selected_range(0..0, cx);
            });
            view.update(cx, |app, cx| {
                app.jump_diagnostic(row, w, cx);
                assert!(app.status_detail.contains("变化"));
                assert_eq!(editor.read(cx).selected_range(), 0..0);
                app.clear_log(cx);
                assert!(app.log_index.source.is_none() && app.log_index.diagnostics.rows.is_empty());
            });
        });
    }

    #[gpui_kit::test]
    fn log_diagnostics_reject_ambiguous_echo_and_previous_submission(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let code = "data a;\nset b;\nset b;\nrun;";
        fs::write(dir.path().join("a.sas"), code).unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (_commands, _events) = mock_iom(&view, cx);
        cx.update(|w, cx| view.update(cx, |app, cx| {
            app.run_all(w, cx);
            app.run_all(w, cx);
            app.on_engine_event(EngineEvent::RunStarted { debug: false }, w, cx);
        }));
        append_run(&view, cx, "2 data a;\nWARNING: old");
        cx.update(|w, cx| view.update(cx, |app, cx| {
            app.on_engine_event(EngineEvent::RunStarted { debug: false }, w, cx);
            app.on_engine_event(EngineEvent::LogChunk("3 set b;\nERROR: partial".into()), w, cx);
            app.on_engine_event(EngineEvent::RunCancelled {
                listing: String::new(), elapsed: Default::default(), reset: false, libraries: vec![],
            }, w, cx);
            let rows = &app.log_index.diagnostics.rows;
            assert_eq!(rows.len(), 2);
            assert!(app.log_index.diagnostic_echo(&app.log_lines, rows[0]).is_none());
            let last = rows[1];
            assert!(app.log_index.diagnostic_echo(&app.log_lines, last).is_some());
            app.jump_diagnostic(last, w, cx);
            assert!(app.status_detail.contains("唯一"));
        }));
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
                assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, debug: true, .. }) if code == expected.replace("'test.log'", "log")));
                assert_eq!(editor.read(cx).value().to_string(), full);
                assert!(!view.read(cx).active_tab().unwrap().dirty);
                view.update(cx, |app, cx| app.finish_run(successful_run(), cx));
            });
            press(cx, "f3");
            assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, debug: false, .. }) if code == expected));
            cx.update(|_, cx| view.update(cx, |app, cx| app.finish_run(successful_run(), cx)));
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
            view.update(cx, |app, cx| app.focus_active_editor(w, cx));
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
            let label = w.find(("file-label", row)).bounds();
            for (id, issue, bg) in [
                ("file-error", super::RunIssue::Error, super::ERROR_FG),
                ("file-warning", super::RunIssue::Warning, super::WARNING_FG),
            ] {
                let badge = w.try_find((id, row));
                assert_eq!(badge.is_some(), expected == Some(issue), "{id} at row {row}");
                if let Some(badge) = badge {
                    let bounds = badge.bounds();
                    assert!((bounds.size.width - bounds.size.height).abs() <= px(0.5));
                    assert!(bounds.size.width >= px(12.) && bounds.size.width <= px(18.));
                    assert!(bounds.left() >= file.left() && bounds.right() <= label.left());
                    let quads = w.painted_quads();
                    let sample = bounds.center().scale(w.scale_factor());
                    assert!(quads.iter().any(|q| {
                        q.background.as_solid() == Some(super::hsla(bg))
                            && q.bounds.intersect(&q.content_mask.bounds).contains(&sample)
                    }), "missing {id} circle background at {sample:?}");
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
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, debug: false, .. }) if code == "run;"));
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
            assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, debug: false, .. }) if code == expected));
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

    fn queue_programs(view: &Entity<IdeApp>, cx: &mut VisualTestContext, names: &[&str]) {
        cx.update(|w, cx| view.update(cx, |app, cx| {
            app.explorer.selected.clear();
            for name in names {
                app.explorer.selected.insert(app.workspace_dir.join(name));
            }
            app.run_explorer_selected(w, cx);
        }));
        cx.run_until_parked();
    }

    fn click_queue(cx: &mut VisualTestContext, id: impl Into<ElementId>) {
        cx.update(|w, cx| {
            w.render_frame(cx);
            w.click(id, cx);
        });
        cx.run_until_parked();
    }

    #[gpui_kit::test]
    fn batch_guard_freezes_snapshots_and_blocks_only_dependent_runs_behind_f3(cx: &mut TestAppContext) {
        use crate::batch_overview::{OverviewStatus, analyze_performance};
        let dir = tempfile::tempdir().unwrap();
        let files = ["a.sas", "b.sas", "c.sas", "d.sas", "e.sas", "f.sas", "g.sas"];
        let codes = ["data sdtm.dm;set raw.dm;run;", "  ", "data ae;set SDTM.DM;run;",
            "data adae;merge work.ae raw.ae;run;", "data vs;set raw.dm;run;",
            "data sdtm.dm;set raw.repair;run;", "data adsl;merge sdtm.dm vs;run;"];
        for (file, code) in files.into_iter().zip(codes) { fs::write(dir.path().join(file), code).unwrap(); }
        let (view, cx) = open_workspace(cx, dir.path());
        let (commands, _events) = mock_iom(&view, cx);
        cx.update(|_, cx| assert!(!view.read(cx).batch_dependency_guard));
        click_queue(cx, ("activity", ActivityView::Run as usize));
        click_queue(cx, "batch-dependency-guard");
        queue_programs(&view, cx, &files);
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, .. }) if code == codes[0]));
        click_queue(cx, "batch-dependency-guard");
        queue_programs(&view, cx, &["a.sas", "c.sas"]);
        let first = cx.update(|w, cx| view.update(cx, |app, cx| {
            let submitted = app.submitted_batch.as_ref().unwrap();
            assert!(!app.batch_dependency_guard && submitted.guard.is_some());
            let batch = submitted.key.batch;
            assert_eq!(app.pending_runs[0].item.key.ordinal, 2);
            assert_eq!(app.pending_runs[4].item.guard.as_ref().unwrap().inputs.len(), 2);
            assert!(app.pending_runs[5].item.guard.is_none() && !app.can_swap_pending(4, 5));
            app.new_untitled(Some("quit;"), w, cx);
            batch
        }));
        fs::write(dir.path().join("c.sas"), "data changed;run;").unwrap();
        press(cx, "f3");
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, .. }) if code == "quit;"));
        append_run(&view, cx, "ERROR: first producer");
        assert!(commands.try_recv().is_err());
        click_queue(cx, "batch-issues-only");
        click_queue(cx, "batch-open-overview");
        cx.update(|w, cx| {
            w.render_frame(cx);
            let app = view.read(cx);
            assert!(app.submitted_batch.is_none() && app.submitted_files.front() == Some(&None));
            assert!(app.batch_filter.issues_only);
            let snap = app.build_batch_overview(app.batch_filter);
            assert_eq!((snap.blocked_programs, snap.total_errors, snap.skipped_programs), (2, 1, 0));
            assert_eq!((snap.rows.len(), app.visible_batch_rows().len()), (3, 3));
            assert!(app.qc_records.is_empty());
            for (ordinal, parent, table) in [(2, 1, "SDTM.DM"), (3, 3, "WORK.AE")] {
                let row = snap.rows.iter().find(|r| r.ordinal == ordinal).unwrap();
                assert_eq!(row.status, OverviewStatus::Blocked);
                assert_eq!(row.log_check_text, format!("#{first}-{parent} 未成功 · 依赖 {table}"));
                assert!(!row.log_available && row.digest.is_none() && row.elapsed_ms.is_none() && row.wait_ms.is_none());
                let result = app.batch_history.iter().find(|r| r.item.key.ordinal == ordinal).unwrap();
                assert!(result.item.guard.is_none() && !result.item.monitor.has_archive());
                assert!(!app.run_issues.contains_key(&row.path));
            }
            assert_eq!(analyze_performance(snap.rows).finished, 1);
        });
        // 普通 F3 的错误不影响批次；覆盖写不读旧版本，WARNING 不阻断新版本的消费者。
        append_run(&view, cx, "ERROR: unrelated F3");
        for (i, log) in [(4, ""), (5, "WARNING: check"), (6, ""), (0, "ERROR: guard off"), (2, "")] {
            assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, .. }) if code == codes[i]), "{i}");
            append_run(&view, cx, log);
        }
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert!(!app.has_run_work() && app.submitted_scopes.is_empty());
            assert_eq!(app.batch_history.len(), 8);
            assert_ne!(app.batch_history[0].item.key.batch, first);
        });
        assert!(commands.try_recv().is_err());
    }

    #[gpui_kit::test]
    fn batch_guard_reorder_removal_and_history_clear_keep_original_dependencies(cx: &mut TestAppContext) {
        use super::{BatchOutcome, QueueAction};
        let dir = tempfile::tempdir().unwrap();
        let files = ["a.sas", "b.sas", "c.sas", "d.sas", "e.sas", "f.sas"];
        let codes = ["data a;run;", "data b;run;", "data c;set b;run;", "data d;run;",
            "data e;set c;run;", "data b;set raw.b;run;"];
        for (file, code) in files.into_iter().zip(codes) { fs::write(dir.path().join(file), code).unwrap(); }
        let (view, cx) = open_workspace(cx, dir.path());
        let (commands, _events) = mock_iom(&view, cx);
        click_queue(cx, ("activity", ActivityView::Run as usize));
        click_queue(cx, "batch-dependency-guard");
        queue_programs(&view, cx, &files);
        queue_programs(&view, cx, &["d.sas"]);
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, .. }) if code == codes[0]));
        let producer = cx.update(|_, cx| view.update(cx, |app, cx| {
            assert!(!app.can_swap_pending(0, 1) && !app.can_swap_pending(4, 5));
            app.batch_filter.batch = Some(app.pending_runs[0].item.key.batch);
            cx.notify();
            app.pending_runs[0].item.key
        }));
        click_queue(cx, ("batch-up", 2usize)); // c 不能越过 b
        click_queue(cx, ("batch-up", 3usize)); // d 与 c 独立
        cx.update(|_, cx| view.update(cx, |app, cx| {
            assert_eq!(app.pending_runs.iter().map(|r| r.item.key.ordinal).collect::<Vec<_>>(), [1, 3, 2, 4, 5, 0]);
            app.edit_pending_run(producer, QueueAction::Down, cx);
            app.edit_pending_run(producer, QueueAction::Down, cx);
            assert_eq!(app.pending_runs[1].item.key, producer);
        }));
        click_queue(cx, ("batch-remove", 2usize));
        cx.update(|_, cx| view.update(cx, |app, cx| {
            app.edit_pending_run(producer, QueueAction::Remove, cx);
            assert_eq!(app.batch_history.len(), 3);
            assert!(matches!(app.batch_history[2].outcome, BatchOutcome::Skipped("已从队列移除")));
            assert!(matches!(&app.batch_history[1].outcome, BatchOutcome::Blocked(s) if s.contains("WORK.B")));
            assert!(matches!(&app.batch_history[0].outcome, BatchOutcome::Blocked(s) if s.contains("WORK.C")));
            assert_eq!(app.pending_runs.len(), 3);
            for ordinal in 0..super::BATCH_HISTORY_LIMIT {
                app.record_batch_result(super::BatchItem {
                    key: super::BatchKey { batch: 0, ordinal }, path: dir.path().join("old.sas"),
                    monitor: Default::default(), guard: None, source: "磁盘",
                }, successful_run());
            }
            assert_eq!(app.batch_evicted.get(&producer.batch), Some(&3));
            app.clear_batch_history(cx);
        }));
        for i in [3, 5, 3] {
            append_run(&view, cx, "");
            assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, .. }) if code == codes[i]));
        }
        append_run(&view, cx, "");
        assert!(commands.try_recv().is_err());
        cx.update(|_, cx| assert!(!view.read(cx).has_run_work()));
    }

    #[gpui_kit::test]
    fn batch_guard_uncertain_barrier_and_stop_on_error_are_batch_local(cx: &mut TestAppContext) {
        use super::BatchOutcome;
        let dir = tempfile::tempdir().unwrap();
        let files = ["a.sas", "b.sas", "c.sas", "d.sas"];
        let codes = ["data first;run;", "data other;run;", "data &lib..x;run;", "data last;run;"];
        for (file, code) in files.into_iter().zip(codes) { fs::write(dir.path().join(file), code).unwrap(); }
        let (view, cx) = open_workspace(cx, dir.path());
        let (commands, events) = mock_iom(&view, cx);
        cx.update(|_, cx| view.update(cx, |app, _| app.batch_dependency_guard = true));
        queue_programs(&view, cx, &files);
        queue_programs(&view, cx, &files[2..]);
        queue_programs(&view, cx, &files);
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, .. }) if code == codes[0]));
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert!(!app.can_swap_pending(0, 1) && !app.can_swap_pending(1, 2));
        });
        events.try_send(EngineEvent::RunSkipped).unwrap();
        cx.run_until_parked();
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, .. }) if code == codes[1]));
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert_eq!(app.batch_history.len(), 3);
            assert!(matches!(app.batch_history[0].outcome, BatchOutcome::Skipped("引擎未执行")));
            assert!(matches!(&app.batch_history[1].outcome, BatchOutcome::Blocked(s) if s.contains("-3 未成功") && s.contains("保守阻断")));
            assert!(matches!(&app.batch_history[2].outcome, BatchOutcome::Blocked(s) if s.contains("-1 未成功")));
        });
        append_run(&view, cx, "");
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, .. }) if code == codes[2]));
        events.try_send(EngineEvent::RunFailed("failed".into())).unwrap();
        cx.run_until_parked();
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, .. }) if code == codes[0]));
        cx.update(|_, cx| view.update(cx, |app, _| {
            assert!(matches!(&app.batch_history[1].outcome, BatchOutcome::Blocked(s) if s.contains("保守阻断")));
            app.batch_stop_on_error = true;
        }));
        append_run(&view, cx, "ERROR: stop");
        assert!(commands.try_recv().is_err());
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert_eq!(app.batch_history.len(), 10);
            assert!(app.batch_history.iter().skip(1).take(3).all(|r| matches!(r.outcome, BatchOutcome::Skipped("本批前序程序出错"))));
        });
    }

    fn mapped_libraries(shared: bool) -> Vec<LibraryInfo> {
        ["ALIAS", "RAW", "WORK"].into_iter().map(|name| LibraryInfo {
            name: name.into(),
            alias_group: Some(if shared && name == "RAW" { "ALIAS" } else { name }.into()),
        }).collect()
    }

    #[gpui_kit::test]
    fn batch_guard_alias_conflict_blocks_frozen_reader_without_polluting_same_file_f3(cx: &mut TestAppContext) {
        use super::BatchOutcome;
        let dir = tempfile::tempdir().unwrap();
        let files = ["a.sas", "b.sas", "c.sas"];
        let codes = ["data raw.dm;run;", "proc print data=alias.dm;run;", "data work.other;run;"];
        for (file, code) in files.into_iter().zip(codes) { fs::write(dir.path().join(file), code).unwrap(); }
        let (view, cx) = open_workspace(cx, dir.path());
        let (commands, events) = mock_iom(&view, cx);
        events.try_send(EngineEvent::WorkspaceReady { info: "mock".into(), libraries: Ok(mapped_libraries(true)) }).unwrap();
        cx.run_until_parked();
        cx.update(|_, cx| view.update(cx, |app, _| app.batch_dependency_guard = true));
        queue_programs(&view, cx, &files);
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, .. }) if code == codes[0]));
        // 入队后映射变更不能改写旧批次；同文件的下一次 F3 则有自己的输出和源码身份。
        events.try_send(EngineEvent::LibraryMappingChanged(Ok(mapped_libraries(false)))).unwrap();
        cx.run_until_parked();
        press(cx, "f3");
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, .. }) if code == codes[0]));
        let reason = "未提交 SAS 程序：数据集访问冲突：请先释放 SASFILE 常驻表";
        events.try_send(EngineEvent::RunFailed(reason.into())).unwrap();
        cx.run_until_parked();
        assert!(commands.try_recv().is_err());
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert_eq!(app.submitted_scopes.len(), 1);
            assert!(app.active_running_scope.is_none() && app.submitted_batch.is_none());
            assert!(app.log_index.source.is_some() && app.log_index.batch_key.is_none());
            assert!(!app.log_lines.iter().any(|l| l.text.contains("SASFILE")));
            assert_eq!(app.batch_history.len(), 2);
            let failed = &app.batch_history[0];
            assert!(matches!(&failed.outcome, BatchOutcome::Failed(e) if e == reason));
            assert!(failed.item.monitor.started.is_none() && !failed.item.monitor.has_archive());
            assert!(failed.item.monitor.access_hint.contains("读写：ALIAS.DM"));
            assert!(matches!(&app.batch_history[1].outcome, BatchOutcome::Blocked(e) if e.contains("ALIAS.DM")));
            let snap = app.build_batch_overview(Default::default());
            assert_eq!((snap.blocked_programs, snap.total_errors, snap.skipped_programs), (1, 0, 0));
            assert!(snap.rows.iter().all(|r| r.wait_ms.is_none() && r.elapsed_ms.is_none()));
            assert_eq!(crate::batch_overview::analyze_performance(snap.rows).finished, 0);
        });
        events.try_send(EngineEvent::RunStarted { debug: false }).unwrap();
        cx.run_until_parked();
        append_run(&view, cx, "NOTE: F3 only");
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, .. }) if code == codes[2]));
        append_run(&view, cx, "NOTE: independent");
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert!(!app.has_run_work() && app.qc_records.is_empty());
            assert!(app.log_lines.iter().any(|l| l.text == "NOTE: F3 only"));
            assert_eq!(app.batch_history.len(), 3);
        });
        assert!(commands.try_recv().is_err());
    }

    #[gpui_kit::test]
    fn access_rejection_before_f3_start_is_an_ide_error_not_a_sas_result(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.sas"), "data raw.dm;run;").unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (commands, events) = mock_iom(&view, cx);
        press(cx, "f3");
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { .. })));
        let reason = "未提交 SAS 程序：数据集访问冲突：请先释放 SASFILE 常驻表";
        events.try_send(EngineEvent::RunFailed(reason.into())).unwrap();
        cx.run_until_parked();
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert_eq!(app.status_detail, reason);
            let last = app.log_lines.last().unwrap();
            assert!(last.kind == super::LogKind::IdeError && last.text.contains(reason));
            assert!(app.log_index.source.is_none() && app.last_elapsed_ms.is_none());
            assert_eq!((app.summary.errors, app.summary.warnings), (0, 0));
            assert!(app.batch_history.is_empty() && app.qc_records.is_empty() && !app.has_run_work());
        });
        assert!(commands.try_recv().is_err());
    }

    #[gpui_kit::test]
    fn batch_guard_sort_failure_blocks_only_same_batch_side_output_readers(cx: &mut TestAppContext) {
        use super::BatchOutcome;
        let dir = tempfile::tempdir().unwrap();
        let sort = "proc sort data=raw.dm nodupkey dupout=qc.checks out=work.dm;by id;run;";
        let report = "data report;set qc.checks;run;";
        fs::write(dir.path().join("a.sas"), sort).unwrap();
        fs::write(dir.path().join("b.sas"), report).unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (commands, _events) = mock_iom(&view, cx);
        cx.update(|_, cx| view.update(cx, |app, _| app.batch_dependency_guard = true));
        queue_programs(&view, cx, &["a.sas", "b.sas"]);
        queue_programs(&view, cx, &["b.sas"]);
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, .. }) if code == sort));
        let (first, second) = cx.update(|_, cx| {
            let app = view.read(cx);
            assert!(app.pending_runs.iter().all(|r| r.item.guard.is_some()));
            (app.pending_runs[0].item.key, app.pending_runs[1].item.key)
        });
        assert_ne!(first.batch, second.batch);
        append_run(&view, cx, "ERROR: sort failed");
        cx.update(|_, cx| {
            let app = view.read(cx);
            let blocked = &app.batch_history[1];
            assert_eq!(blocked.item.key, first);
            assert!(matches!(&blocked.outcome, BatchOutcome::Blocked(reason) if reason.contains("QC.CHECKS")));
            assert_eq!(app.submitted_batch.as_ref().unwrap().key, second);
        });
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, .. }) if code == report));
        append_run(&view, cx, "");
        assert!(commands.try_recv().is_err());
        cx.update(|_, cx| assert!(!view.read(cx).has_run_work()));
    }

    #[gpui_kit::test]
    fn batch_guard_non_success_receipts_never_release_a_reader(cx: &mut TestAppContext) {
        use super::BatchOutcome;
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.sas"), "data a;run;").unwrap();
        fs::write(dir.path().join("b.sas"), "proc print data=a;run;").unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (commands, events) = mock_iom(&view, cx);
        for outcome in [
            BatchOutcome::Failed("failed".into()), BatchOutcome::Skipped("引擎未执行"),
            BatchOutcome::Cancelled { elapsed_ms: 2, reset: false },
            BatchOutcome::Finished { summary: Default::default(), elapsed_ms: 4, rtf_mismatch: true },
        ] {
            cx.update(|_, cx| view.update(cx, |app, cx| {
                app.batch_dependency_guard = true;
                app.prepare_run_batch(vec![dir.path().join("a.sas"), dir.path().join("b.sas")], cx);
                app.batch_dependency_guard = false; // 后台快照尚未返回
            }));
            cx.run_until_parked();
            assert!(matches!(commands.try_recv(), Ok(Command::Submit { .. })));
            cx.update(|_, cx| view.update(cx, |app, cx| {
                app.finish_run(outcome, cx);
                assert!(!app.has_run_work());
                assert!(matches!(&app.batch_history[1].outcome, BatchOutcome::Blocked(s) if s.contains("WORK.A")));
            }));
            assert!(commands.try_recv().is_err());
        }
        cx.update(|_, cx| view.update(cx, |app, _| app.batch_dependency_guard = true));
        queue_programs(&view, cx, &["a.sas", "b.sas"]);
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { .. })));
        events.try_send(EngineEvent::RunConnectionLost("lost".into())).unwrap();
        cx.run_until_parked();
        assert!(matches!(commands.try_recv(), Ok(Command::ResetLibraries)));
        events.try_send(EngineEvent::LibrariesReset {
            libraries: Ok(libs(&["WORK"])), notice: Ok("reset".into()), reconnected: true,
        }).unwrap();
        cx.run_until_parked();
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert_eq!(app.batch_history.len(), 10);
            assert!(matches!(app.batch_history[1].outcome, BatchOutcome::Skipped("连接中断")));
            assert_eq!(app.build_batch_overview(Default::default()).blocked_programs, 4);
            assert!(!app.has_run_work());
        });
        assert!(commands.try_recv().is_err());
    }

    #[gpui_kit::test]
    fn batch_guard_explicit_stop_and_session_rotation_skip_pending_readers(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let files = ["a.sas", "b.sas", "c.sas"];
        for (file, code) in files.into_iter().zip(["data a;run;", "data b;set a;run;", "data c;set b;run;"]) {
            fs::write(dir.path().join(file), code).unwrap();
        }
        let (view, cx) = open_workspace(cx, dir.path());
        let (commands, events) = mock_iom(&view, cx);
        cx.update(|_, cx| view.update(cx, |app, _| app.batch_dependency_guard = true));
        queue_programs(&view, cx, &files);
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { .. })));
        cx.update(|w, cx| view.update(cx, |app, cx| {
            app.cancel_run(w, cx);
            assert!(app.submitted_batch.is_some() && app.stop_request.is_some());
            assert_eq!(app.batch_history.len(), 2);
            assert!(app.batch_history.iter().all(|r| matches!(r.outcome, super::BatchOutcome::Skipped("用户请求停止"))));
        }));
        assert!(matches!(commands.try_recv(), Ok(Command::Cancel)));
        events.try_send(EngineEvent::RunCancelled {
            listing: String::new(), elapsed: Default::default(), reset: false, libraries: vec![],
        }).unwrap();
        cx.run_until_parked();
        press(cx, "f3");
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { .. })));
        queue_programs(&view, cx, &files);
        cx.update(|_, cx| view.update(cx, |app, _| {
            assert_eq!(app.pending_runs.len(), 3);
            app.resume_workspace(true);
            assert!(app.pending_runs.is_empty());
            assert_eq!(app.batch_history.len(), 6);
            assert!(app.batch_history.iter().take(3).all(|r| matches!(r.outcome, super::BatchOutcome::Skipped("SAS 会话已切换"))));
        }));
        events.try_send(EngineEvent::RunSkipped).unwrap();
        cx.run_until_parked();
        assert!(commands.try_recv().is_err());
        cx.update(|_, cx| assert!(!view.read(cx).has_run_work()));
    }

    #[gpui_kit::test]
    fn batch_guard_rename_and_delete_block_only_their_downstream(cx: &mut TestAppContext) {
        use super::BatchOutcome;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let files = ["a.sas", "b.sas", "c.sas", "d.sas", "e.sas", "f.sas"];
        let codes = ["data a;run;", "data b;run;", "data c;set b;run;", "data d;run;", "data e;set d;run;", "data f;run;"];
        for (file, code) in files.into_iter().zip(codes) { fs::write(root.join(file), code).unwrap(); }
        let (view, cx) = open_workspace(cx, root);
        let (commands, _events) = mock_iom(&view, cx);
        cx.update(|_, cx| view.update(cx, |app, _| app.batch_dependency_guard = true));
        queue_programs(&view, cx, &files);
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { .. })));
        cx.update(|w, cx| view.update(cx, |app, cx| {
            app.start_explorer_rename(root.join("b.sas"), w, cx);
            let input = app.explorer.renaming.as_ref().unwrap().input.clone();
            input.update(cx, |s, cx| s.set_value("b.txt", w, cx));
            app.finish_explorer_rename(false, w, cx);
        }));
        cx.run_until_parked();
        cx.update(|w, cx| view.update(cx, |app, cx| {
            assert!(root.join("b.txt").is_file());
            assert!(matches!(app.batch_history[1].outcome, BatchOutcome::Skipped("已改为非 SAS 文件")));
            assert!(matches!(&app.batch_history[0].outcome, BatchOutcome::Blocked(s) if s.contains("WORK.B")));
            app.request_explorer_delete(vec![root.join("d.sas")], w, cx);
            app.confirm_explorer_delete(w, cx);
            app.finish_run(successful_run(), cx);
            assert!(app.deleting_files() && commands.try_recv().is_err());
        }));
        cx.run_until_parked();
        assert!(!root.join("d.sas").exists());
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, .. }) if code == codes[5]));
        append_run(&view, cx, "");
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert_eq!(app.batch_history.len(), files.len());
            assert!(matches!(app.batch_history[2].outcome, BatchOutcome::Skipped("文件已删除")));
            assert!(matches!(&app.batch_history[1].outcome, BatchOutcome::Blocked(s) if s.contains("WORK.D")));
            assert!(!app.has_run_work());
        });
        assert!(commands.try_recv().is_err());
    }

    #[gpui_kit::test]
    fn batch_run_archive_tracks_chunks_across_same_path_f3_and_reruns(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.sas"), "data x;run;").unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (commands, events) = mock_iom(&view, cx);
        queue_programs(&view, cx, &["a.sas"]);
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { .. })));
        events.try_send(EngineEvent::RunStarted { debug: false }).unwrap();
        events.try_send(EngineEvent::LogChunk("NOTE: 批次\r\nERR".into())).unwrap();
        cx.run_until_parked();
        press(cx, "f3");
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { .. })));
        append_run(&view, cx, "OR: 第一轮");
        events.try_send(EngineEvent::RunStarted { debug: false }).unwrap();
        cx.run_until_parked();
        append_run(&view, cx, "NOTE: F3");
        queue_programs(&view, cx, &["a.sas"]);
        append_run(&view, cx, "NOTE: 第二轮");
        let key = cx.update(|_, cx| {
            let app = view.read(cx);
            assert_eq!(app.batch_history.len(), 2);
            let first = &app.batch_history[1];
            assert_eq!(first.item.monitor.log.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(), ["NOTE: 批次", "ERROR: 第一轮"]);
            assert_eq!(first.digest.as_ref().unwrap().errors, 1);
            assert_eq!(app.batch_history[0].item.monitor.log[0].text, "NOTE: 第二轮");
            assert!(!app.batch_log_available(first.item.key, &first.item.path));
            first.item.key
        });
        click_queue(cx, ("activity", ActivityView::Run as usize));
        click_queue(cx, ("batch-archive", 1usize));
        cx.update(|w, cx| {
            w.render_frame(cx);
            assert!(w.try_find("batch-archive-pane").is_some());
            assert_eq!(view.read(cx).archive_key, Some(key));
        });
        click_queue(cx, "archive-clear");
        cx.update(|_, cx| view.update(cx, |app, cx| {
            app.open_batch_archive(key, cx);
            assert!(app.archive_key.is_none());
            assert!(!app.batch_history[1].item.monitor.has_archive());
            assert!(app.batch_history[0].item.monitor.has_archive());
        }));
    }

    #[gpui_kit::test]
    fn batch_performance_tracks_engine_times_filters_and_clear(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.sas"), "data x;run;").unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (_commands, events) = mock_iom(&view, cx);
        for (ms, log) in [(0, "NOTE: ok"), (145, "ERROR: failed step")] {
            queue_programs(&view, cx, &["a.sas"]);
            if ms != 0 {
                events.try_send(EngineEvent::RunStarted { debug: false }).unwrap();
            }
            events.try_send(EngineEvent::RunFinished {
                log: log.into(), listing: String::new(), elapsed: std::time::Duration::from_millis(ms),
                datasets: Ok(vec![]), libraries: Ok(vec![]),
            }).unwrap();
            cx.run_until_parked();
        }
        click_queue(cx, ("activity", ActivityView::Run as usize));
        click_queue(cx, "batch-open-overview");
        click_queue(cx, "overview-performance");
        let clean_batch = cx.update(|w, cx| {
            w.render_frame(cx);
            assert!(w.try_find("batch-performance-pane").is_some());
            assert!(w.try_find(("performance-row", 1usize)).is_some());
            let app = view.read(cx);
            let stats = crate::batch_overview::analyze_performance(app.build_batch_overview(app.batch_filter).rows);
            assert_eq!(stats.waiting.unwrap().samples, 1);
            assert_eq!(stats.execution.unwrap().total_ms, 145);
            assert_eq!(stats.ranked[0].batch, app.batch_history[0].item.key.batch);
            assert_eq!(stats.ranked[1].elapsed_ms, Some(0));
            stats.ranked[1].batch
        });
        click_queue(cx, "overview-issues-only");
        cx.update(|w, cx| {
            w.render_frame(cx);
            assert!(w.try_find(("performance-row", 0usize)).is_some());
            assert!(w.try_find(("performance-row", 1usize)).is_none());
            view.update(cx, |app, cx| {
                app.batch_filter.batch = Some(clean_batch);
                cx.notify();
            });
        });
        cx.update(|w, cx| {
            w.render_frame(cx);
            assert!(w.try_find("performance-empty").is_some());
        });
        click_queue(cx, "overview-issues-only");
        cx.update(|w, cx| {
            w.render_frame(cx);
            assert!(w.try_find(("performance-row", 0usize)).is_some());
            let app = view.read(cx);
            let stats = crate::batch_overview::analyze_performance(app.build_batch_overview(app.batch_filter).rows);
            assert_eq!(stats.execution.unwrap().total_ms, 0);
            assert!(stats.waiting.is_none());
        });
        click_queue(cx, "overview-clear");
        cx.update(|w, cx| {
            w.render_frame(cx);
            assert!(w.try_find("performance-empty").is_some());
            assert!(view.read(cx).batch_history.is_empty());
        });
        click_queue(cx, "overview-performance");
        cx.update(|_, cx| assert!(!view.read(cx).batch_performance));
    }

    #[gpui_kit::test]
    fn batch_run_monitor_uses_frozen_access_and_stops_ticking_after_receipt(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.sas"), "data sdtm.dm;run;").unwrap();
        fs::write(dir.path().join("b.sas"), "proc print data=SDTM.DM;run;").unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (_commands, events) = mock_iom(&view, cx);
        queue_programs(&view, cx, &["a.sas", "b.sas"]);
        fs::write(dir.path().join("b.sas"), "run;").unwrap();
        cx.update(|_, cx| {
            let app = view.read(cx);
            let monitor = &app.submitted_batch.as_ref().unwrap().monitor;
            assert!(monitor.wait_ms().is_none() && monitor.live_label().contains("等待"));
            assert!(monitor.access_hint.contains("读写：SDTM.DM"));
            assert!(app.pending_runs[0].item.monitor.access_hint.contains("本程序读"));
        });
        events.try_send(EngineEvent::RunStarted { debug: false }).unwrap();
        events.try_send(EngineEvent::LogChunk("NOTE: partial".into())).unwrap();
        cx.run_until_parked();
        cx.update(|_, cx| view.update(cx, |app, cx| {
            let monitor = &app.submitted_batch.as_ref().unwrap().monitor;
            assert!(monitor.wait_ms().is_some() && monitor.live_label().contains("运行"));
            app.clear_log(cx);
        }));
        append_run(&view, cx, " tail");
        append_run(&view, cx, "");
        cx.background_executor.advance_clock(std::time::Duration::from_secs(2));
        cx.run_until_parked();
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert!(app.batch_tick.is_none());
            assert!(!app.batch_history[0].item.monitor.has_archive());
            assert_eq!(app.batch_history[1].item.monitor.removed, Some("存档已清除"));
            assert!(app.batch_history[1].item.monitor.log.is_empty());
        });
    }

    #[gpui_kit::test]
    fn batch_run_partial_archives_survive_failure_cancel_and_disconnect(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.sas"), "run;").unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (_commands, events) = mock_iom(&view, cx);
        for (i, end) in [EngineEvent::RunFailed("fail".into()), EngineEvent::RunCancelled {
            listing: String::new(), elapsed: Default::default(), reset: false, libraries: vec![],
        }, EngineEvent::RunConnectionLost("lost".into())].into_iter().enumerate() {
            queue_programs(&view, cx, &["a.sas"]);
            events.try_send(EngineEvent::RunStarted { debug: false }).unwrap();
            events.try_send(EngineEvent::LogChunk(format!("WARNING: partial {i}"))).unwrap();
            events.try_send(end).unwrap();
            cx.run_until_parked();
        }
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert_eq!(app.batch_history.len(), 3);
            for (i, result) in app.batch_history.iter().rev().enumerate() {
                assert_eq!(result.item.monitor.log.len(), 1);
                assert_eq!(result.item.monitor.log[0].text, format!("WARNING: partial {i}"));
            }
        });
    }

    #[gpui_kit::test]
    fn qc_summary_session_rotation_rejects_late_events_and_scopes_export(cx: &mut TestAppContext) {
        use crate::qc_summary::{QcOrigin, QcEvent, QcCompareMode};
        let dir = tempfile::tempdir().unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (_commands, _events) = mock_iom(&view, cx);
        let path = dir.path().join("scoped.csv");
        cx.update(|_, cx| view.update(cx, |app, cx| {
            let event = |seq| QcEvent::Started {
                seq, left_table: format!("WORK.LEFT{seq}"), right_table: "WORK.R".into(),
                mode: QcCompareMode::Quick, keys: vec![], tolerance: 0., hidden_columns: vec![],
            };
            let old = QcOrigin::manual(app.workspace_epoch, app.session_epoch);
            app.record_qc_event(1, &old, event(1), cx);
            app.resume_workspace(false);
            assert_eq!(app.current_qc_rows().len(), 1);
            app.resume_workspace(true);
            app.record_qc_event(1, &old, event(2), cx);
            assert_eq!(app.qc_records.len(), 1);
            assert!(app.current_qc_rows().is_empty());
            let mut new = QcOrigin::manual(app.workspace_epoch, app.session_epoch);
            app.record_qc_event(1, &new, event(3), cx);
            new.batch = Some(7);
            new.ordinal = Some(0);
            app.record_qc_event(2, &new, event(4), cx);
            app.batch_filter.batch = Some(7);
            assert_eq!(app.current_qc_rows().len(), 1);
            app.export_qc_summary_csv_to(std::future::ready(Some(path.clone())), cx);
        }));
        cx.run_until_parked();
        let csv = fs::read_to_string(path).unwrap();
        assert!(csv.contains("WORK.LEFT4"));
        assert!(!csv.contains("WORK.LEFT1") && !csv.contains("WORK.LEFT3"));
    }

    #[gpui_kit::test]
    fn batch_run_sidebar_reorders_snapshots_and_opens_only_matching_log(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let files = ["a.sas", "b.sas", "c.sas", "d.sas"];
        for name in files { fs::write(dir.path().join(name), format!("%put {name};")).unwrap(); }
        let (view, cx) = open_workspace(cx, dir.path());
        let (commands, events) = mock_iom(&view, cx);
        queue_programs(&view, cx, &files);
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, .. }) if code == "%put a.sas;"));
        click_queue(cx, ("activity", ActivityView::Run as usize));
        let c_key = cx.update(|w, cx| {
            w.render_frame(cx);
            assert!(w.try_find(("batch-remove", 0usize)).is_none());
            let app = view.read(cx);
            assert!(app.active_view == ActivityView::Run && !app.batch_stop_on_error);
            assert_eq!(app.submitted_batch.as_ref().unwrap().source, "编辑器");
            app.pending_runs[1].item.key
        });
        click_queue(cx, ("batch-up", 2usize));     // c, b, d
        click_queue(cx, ("batch-down", 2usize));   // c, d, b
        click_queue(cx, ("batch-remove", 2usize)); // c, b
        fs::write(dir.path().join("c.sas"), "changed;").unwrap();
        append_run(&view, cx, "NOTE: first");
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, .. }) if code == "%put c.sas;"));
        cx.update(|_, cx| view.update(cx, |app, cx| {
            app.edit_pending_run(c_key, super::QueueAction::Remove, cx);
            assert_eq!(app.submitted_batch.as_ref().unwrap().key, c_key);
            assert_eq!(app.pending_runs.len(), 1);
            assert_eq!(app.batch_history[1].item.path, dir.path().join("d.sas"));
            assert!(matches!(app.batch_history[1].outcome, super::BatchOutcome::Skipped("已从队列移除")));
        }));
        events.try_send(EngineEvent::RunStarted { debug: false }).unwrap();
        events.try_send(EngineEvent::RunFinished {
            log: "WARNING: from C\nERROR: from C".into(), listing: String::new(),
            elapsed: std::time::Duration::from_millis(23), datasets: Ok(vec![]), libraries: Ok(vec![]),
        }).unwrap();
        cx.run_until_parked();
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, .. }) if code == "%put b.sas;"));
        append_run(&view, cx, "NOTE: last");
        cx.update(|_, cx| view.update(cx, |app, _| {
            assert!(!app.has_run_work() && app.submitted_batch.is_none());
            assert_eq!(app.batch_history.len(), 4);
            let result = &app.batch_history[1];
            assert_eq!(result.item.key, c_key);
            assert_eq!(result.item.source, "磁盘");
            assert!(matches!(result.outcome, super::BatchOutcome::Finished { summary, elapsed_ms: 23, rtf_mismatch: false }
                if summary.errors == 1 && summary.warnings == 1));
            app.bottom_tab = super::BottomTab::Listing;
            app.panel_visible = false;
        }));
        click_queue(cx, ("batch-log", 1usize));
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert_eq!(app.active_tab().unwrap().path.as_ref().unwrap(), &dir.path().join("c.sas"));
            assert!(app.panel_visible && app.bottom_tab == super::BottomTab::Log);
            assert_eq!(app.log_index.batch_key, Some(c_key));
            assert!(app.log_lines.iter().any(|l| l.text == "ERROR: from C"));
        });
        press(cx, "f3");
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, .. }) if code == "changed;"));
        append_run(&view, cx, "NOTE: new run");
        cx.update(|w, cx| view.update(cx, |app, cx| {
            app.open_batch_log(c_key, &dir.path().join("c.sas"), w, cx);
            assert!(app.status_detail.contains("后续提交替换"));
            assert_eq!(app.batch_history.len(), 4);
        }));
        click_queue(cx, "batch-clear");
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert!(app.batch_history.is_empty());
            assert!(app.log_lines.iter().any(|l| l.text == "NOTE: new run"));
        });
    }

    #[gpui_kit::test]
    fn batch_run_stop_on_error_skips_only_its_batch_and_preserves_f3_fifo(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let files = ["a.sas", "b.sas", "c.sas"];
        for name in files { fs::write(dir.path().join(name), format!("%put {name};")).unwrap(); }
        let (view, cx) = open_workspace(cx, dir.path());
        let (commands, _events) = mock_iom(&view, cx);
        queue_programs(&view, cx, &files);
        queue_programs(&view, cx, &files[1..]);
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, .. }) if code == "%put a.sas;"));
        click_queue(cx, ("activity", ActivityView::Run as usize));
        click_queue(cx, "batch-stop-on-error");
        click_queue(cx, ("batch-up", 3usize)); // b1, b2, c1, c2
        let (first, second) = cx.update(|w, cx| view.update(cx, |app, cx| {
            assert!(app.batch_stop_on_error);
            let first = app.submitted_batch.as_ref().unwrap().key.batch;
            let second = app.pending_runs[1].item.key.batch;
            assert_ne!(first, second);
            app.new_untitled(Some("quit;"), w, cx);
            (first, second)
        }));
        press(cx, "f3");
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, .. }) if code == "quit;"));
        append_run(&view, cx, "ERROR: stop first");
        assert!(commands.try_recv().is_err());
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert!(app.submitted_batch.is_none());
            assert_eq!(app.submitted_files.front(), Some(&None));
            assert_eq!(app.batch_history.len(), 3);
            assert!(app.batch_history.iter().all(|r| r.item.key.batch == first));
            assert!(app.batch_history.iter().skip(1).all(|r| matches!(r.outcome, super::BatchOutcome::Skipped("本批前序程序出错"))));
            assert_eq!(app.pending_runs.len(), 2);
            assert!(app.pending_runs.iter().all(|r| r.item.key.batch == second));
        });
        append_run(&view, cx, "ERROR: unrelated F3");
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, .. }) if code == "%put b.sas;"));
        append_run(&view, cx, "WARNING: continue");
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, .. }) if code == "%put c.sas;"));
        append_run(&view, cx, "");
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert_eq!(app.batch_history.len(), 5);
            assert!(app.batch_history[1].outcome.issue() == Some(super::RunIssue::Warning));
            assert!(app.batch_history[0].outcome.issue().is_none());
            assert!(!app.has_run_work() && app.submitted_scopes.is_empty());
        });
    }

    #[gpui_kit::test]
    fn batch_run_stop_waits_for_cancel_or_skip_and_keeps_previous_badge(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.sas");
        fs::write(&a, "run;").unwrap();
        fs::write(dir.path().join("b.sas"), "quit;").unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (commands, events) = mock_iom(&view, cx);
        cx.update(|_, cx| view.update(cx, |app, _| { app.run_issues.insert(a.clone(), super::RunIssue::Error); }));
        queue_programs(&view, cx, &["a.sas", "b.sas"]);
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { .. })));
        events.try_send(EngineEvent::RunStarted { debug: false }).unwrap();
        cx.run_until_parked();
        click_queue(cx, ("activity", ActivityView::Run as usize));
        click_queue(cx, "batch-stop");
        assert!(matches!(commands.try_recv(), Ok(Command::Cancel)));
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert!(app.stop_request.is_some() && app.pending_runs.is_empty());
            assert_eq!(app.submitted_batch.as_ref().unwrap().path, a);
            assert_eq!(app.batch_history.len(), 1);
            assert!(matches!(app.batch_history[0].outcome, super::BatchOutcome::Skipped("用户请求停止")));
        });
        events.try_send(EngineEvent::RunCancelled {
            listing: "partial".into(), elapsed: std::time::Duration::from_millis(18), reset: true, libraries: vec![],
        }).unwrap();
        cx.run_until_parked();
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert!(!app.has_run_work() && app.stop_request.is_none());
            assert!(matches!(app.batch_history[0].outcome, super::BatchOutcome::Cancelled { elapsed_ms: 18, reset: true }));
            assert_eq!(app.listing_lines, ["partial"]);
        });
        queue_programs(&view, cx, &["a.sas"]);
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { .. })));
        click_queue(cx, "batch-stop");
        assert!(matches!(commands.try_recv(), Ok(Command::Cancel)));
        events.try_send(EngineEvent::RunSkipped).unwrap();
        events.try_send(EngineEvent::RunSkipped).unwrap();
        cx.run_until_parked();
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert_eq!(app.batch_history.len(), 3);
            assert!(matches!(app.batch_history[0].outcome, super::BatchOutcome::Skipped("引擎未执行")));
            assert!(app.log_index.source.is_none());
            assert!(app.run_issues.get(&a) == Some(&super::RunIssue::Error));
            assert!(!app.has_run_work() && app.submitted_batch.is_none());
        });
        assert!(commands.try_recv().is_err());
    }

    #[gpui_kit::test]
    fn batch_run_failure_and_rtf_mismatch_stop_without_inventing_sas_errors(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let files = ["a.sas", "b.sas"];
        for name in files { fs::write(dir.path().join(name), "run;").unwrap(); }
        let (view, cx) = open_workspace(cx, dir.path());
        let (commands, events) = mock_iom(&view, cx);
        cx.update(|_, cx| view.update(cx, |app, _| app.batch_stop_on_error = true));
        queue_programs(&view, cx, &files);
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { .. })));
        events.try_send(EngineEvent::RunFailed("失败".repeat(200))).unwrap();
        cx.run_until_parked();
        assert!(commands.try_recv().is_err());
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert_eq!(app.batch_history.len(), 2);
            assert!(matches!(&app.batch_history[0].outcome, super::BatchOutcome::Failed(e) if e.chars().count() == 256));
            assert!(matches!(app.batch_history[1].outcome, super::BatchOutcome::Skipped(_)));
            assert!(app.log_index.source.is_none());
        });
        queue_programs(&view, cx, &files);
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { .. })));
        events.try_send(EngineEvent::RunStarted { debug: false }).unwrap();
        events.try_send(EngineEvent::RtfPageChecks(vec![super::RtfPageCheck {
            path: "bad.rtf".into(), file_name: "bad.rtf".into(),
            result: Ok(crate::rtf::RtfPageCount { actual: 4, planned: 2 }),
        }])).unwrap();
        cx.run_until_parked();
        append_run(&view, cx, "NOTE: done");
        assert!(commands.try_recv().is_err());
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert_eq!(app.batch_history.len(), 4);
            assert!(matches!(app.batch_history[0].outcome, super::BatchOutcome::Finished { summary, rtf_mismatch: true, .. }
                if summary.errors == 0));
            assert!(app.batch_history[0].outcome.issue() == Some(super::RunIssue::Error));
            assert!(matches!(app.batch_history[1].outcome, super::BatchOutcome::Skipped("本批前序程序出错")));
            assert_eq!(app.summary.errors, 0);
        });
    }

    #[gpui_kit::test]
    fn batch_run_disconnect_stop_and_closed_sender_never_replay(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let files = ["a.sas", "b.sas"];
        for name in files { fs::write(dir.path().join(name), "run;").unwrap(); }
        let (view, cx) = open_workspace(cx, dir.path());
        let (commands, events) = mock_iom(&view, cx);
        queue_programs(&view, cx, &files);
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { .. })));
        events.try_send(EngineEvent::RunConnectionLost("lost".into())).unwrap();
        cx.run_until_parked();
        assert!(matches!(commands.try_recv(), Ok(Command::ResetLibraries)));
        events.try_send(EngineEvent::LibrariesReset {
            libraries: Ok(libs(&["WORK"])), notice: Ok("reset".into()), reconnected: true,
        }).unwrap();
        cx.run_until_parked();
        assert!(commands.try_recv().is_err());
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert_eq!(app.batch_history.len(), 2);
            assert!(matches!(app.batch_history[0].outcome, super::BatchOutcome::Unknown("连接中断，未重跑")));
            assert!(matches!(app.batch_history[1].outcome, super::BatchOutcome::Skipped("连接中断")));
            assert!(!app.has_run_work() && app.submitted_batch.is_none());
        });
        queue_programs(&view, cx, &files);
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { .. })));
        events.try_send(EngineEvent::Stopped).unwrap();
        cx.run_until_parked();
        assert!(commands.try_recv().is_err());
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert_eq!(app.batch_history.len(), 4);
            assert!(matches!(app.batch_history[0].outcome, super::BatchOutcome::Unknown("引擎停止，未收到回执")));
            assert!(matches!(app.batch_history[1].outcome, super::BatchOutcome::Skipped("引擎已停止")));
            assert!(!app.has_run_work() && app.submitted_batch.is_none());
        });
        let (next, events) = mock_iom(&view, cx);
        events.try_send(EngineEvent::WorkspaceReady { info: "next".into(), libraries: Ok(vec![]) }).unwrap();
        cx.run_until_parked();
        assert!(next.try_recv().is_err());
        drop(next);
        queue_programs(&view, cx, &files);
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert_eq!(app.batch_history.len(), 6);
            assert!(matches!(&app.batch_history[0].outcome, super::BatchOutcome::Failed(e) if e.contains("未提交")));
            assert!(matches!(app.batch_history[1].outcome, super::BatchOutcome::Skipped("引擎不可用")));
            assert!(!app.has_run_work() && app.submitted_batch.is_none());
        });
    }

    #[gpui_kit::test]
    fn batch_run_session_change_invalidates_inflight_load_and_approval(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.sas");
        fs::write(&a, "run;").unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (commands, _events) = mock_iom(&view, cx);
        let ready = || EngineEvent::WorkspaceReady { info: "new workspace".into(), libraries: Ok(vec![]) };
        cx.update(|w, cx| view.update(cx, |app, cx| {
            app.explorer.selected.insert(a.clone());
            app.run_explorer_selected(w, cx);
            assert!(app.pending_run_load.is_some());
            app.on_engine_event(ready(), w, cx);
        }));
        cx.run_until_parked();
        assert!(commands.try_recv().is_err());
        edit_active(&view, cx, "quit;");
        cx.update(|w, cx| view.update(cx, |app, cx| {
            app.run_explorer_selected(w, cx);
            assert!(app.confirming_unsaved);
            app.on_engine_event(ready(), w, cx);
        }));
        cx.simulate_prompt_answer("使用编辑器内容运行");
        cx.run_until_parked();
        assert!(commands.try_recv().is_err());
        cx.update(|_, cx| assert!(!view.read(cx).has_run_work() && !view.read(cx).confirming_unsaved));
    }

    #[gpui_kit::test]
    fn batch_run_stale_log_open_cannot_activate_new_run_or_cleared_log(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let b = dir.path().join("b.sas");
        fs::write(dir.path().join("a.sas"), "run;").unwrap();
        fs::write(&b, "quit;").unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (commands, _events) = mock_iom(&view, cx);
        queue_programs(&view, cx, &["b.sas"]);
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { .. })));
        append_run(&view, cx, "NOTE: first B");
        queue_programs(&view, cx, &["a.sas", "b.sas"]);
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { .. })));
        let old = cx.update(|w, cx| view.update(cx, |app, cx| {
            let key = app.batch_history[0].item.key;
            app.open_batch_log(key, &b, w, cx);
            // 读取 B 尚未回调，A 完成并触发下一次 B 提交。
            app.finish_run(successful_run(), cx);
            key
        }));
        cx.run_until_parked();
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, .. }) if code == "quit;"));
        cx.update(|_, cx| view.update(cx, |app, cx| {
            assert!(app.status_detail.contains("打开期间运行日志已变化"));
            assert_eq!(app.active_tab().unwrap().title, "a.sas");
            let key = app.submitted_batch.as_ref().unwrap().key;
            assert!(!app.batch_log_available(old, &b) && app.batch_log_available(key, &b));
            app.with_output_scope(super::ProgramScope::file(&b), cx, |app, cx| app.clear_log(cx));
            assert!(!app.batch_log_available(key, &b));
        }));
    }

    #[gpui_kit::test]
    fn batch_run_rename_waits_for_result_and_resumes_after_conflict_and_noop(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let files = ["a.sas", "b.sas", "c.sas", "d.sas", "e.sas"];
        for name in files { fs::write(root.join(name), format!("%put {name};")).unwrap(); }
        let (view, cx) = open_workspace(cx, root);
        let (commands, _events) = mock_iom(&view, cx);
        queue_programs(&view, cx, &files);
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, .. }) if code == "%put a.sas;"));
        let rename = |cx: &mut VisualTestContext, old: &str, new: &str| {
            cx.update(|w, cx| view.update(cx, |app, cx| {
                app.start_explorer_rename(root.join(old), w, cx);
                let input = app.explorer.renaming.as_ref().unwrap().input.clone();
                input.update(cx, |state, cx| state.set_value(new.to_owned(), w, cx));
                app.finish_explorer_rename(false, w, cx);
                // 上一程序先结束，路径操作尚未回调，不能提前派发旧路径。
                app.finish_run(successful_run(), cx);
                assert!(app.explorer_paths_busy && app.submitted_files.is_empty());
                assert!(commands.try_recv().is_err());
            }));
            cx.run_until_parked();
        };
        rename(cx, "b.sas", "c.sas");
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, .. }) if code == "%put b.sas;"));
        cx.update(|w, cx| view.update(cx, |app, cx| {
            assert!(app.explorer.renaming.as_ref().unwrap().error.is_some());
            app.cancel_explorer_rename(w, cx);
        }));
        rename(cx, "c.sas", "c.txt");
        assert!(root.join("c.txt").is_file());
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, .. }) if code == "%put d.sas;"));
        cx.update(|w, cx| view.update(cx, |app, cx| {
            assert_eq!(app.batch_history[0].item.path, root.join("c.txt"));
            assert!(matches!(app.batch_history[0].outcome, super::BatchOutcome::Skipped("已改为非 SAS 文件")));
            app.set_explorer_clipboard(vec![root.join("e.sas")], true, w, cx);
            app.paste_explorer_into(root.to_owned(), w, cx);
            app.finish_run(successful_run(), cx);
            assert!(commands.try_recv().is_err());
        }));
        cx.run_until_parked();
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, .. }) if code == "%put e.sas;"));
        append_run(&view, cx, "NOTE: done");
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert!(!app.has_run_work() && app.batch_history.len() == files.len());
        });
    }

    #[gpui_kit::test]
    fn batch_run_directory_move_tracks_live_saved_and_pending_programs(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let files = ["a.sas", "b.sas", "c.sas"];
        for name in files { fs::write(root.join(name), format!("%put {name};")).unwrap(); }
        let pack = root.join("pack");
        let dest = root.join("dest");
        fs::create_dir(&pack).unwrap();
        fs::create_dir(&dest).unwrap();
        let (view, cx) = open_workspace(cx, root);
        let (commands, events) = mock_iom(&view, cx);
        queue_programs(&view, cx, &files);
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, .. }) if code == "%put a.sas;"));
        append_run(&view, cx, "WARNING: A");
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, .. }) if code == "%put b.sas;"));
        events.try_send(EngineEvent::RunStarted { debug: false }).unwrap();
        cx.run_until_parked();
        for (sources, target) in [(files.map(|name| root.join(name)).to_vec(), &pack), (vec![pack.clone()], &dest)] {
            cx.update(|w, cx| view.update(cx, |app, cx| {
                app.set_explorer_clipboard(sources, true, w, cx);
                app.paste_explorer_into(target.clone(), w, cx);
            }));
            cx.run_until_parked();
        }
        let moved = dest.join("pack");
        let [a, b, c] = files.map(|name| moved.join(name));
        assert!(a.is_file() && b.is_file() && c.is_file());
        let key = cx.update(|w, cx| view.update(cx, |app, cx| {
            let scope = super::ProgramScope::file(&b);
            assert_eq!(app.active_tab().unwrap().path.as_ref(), Some(&a));
            assert_eq!(app.active_output_scope, super::ProgramScope::file(&a));
            assert_eq!(app.batch_history[0].item.path, a);
            assert!(app.batch_log_available(app.batch_history[0].item.key, &a));
            assert!(app.run_issues.get(&a) == Some(&super::RunIssue::Warning));
            let item = app.submitted_batch.as_ref().unwrap();
            assert_eq!(item.path, b);
            let key = item.key;
            assert!(app.batch_log_available(key, &b) && !app.batch_log_available(key, &root.join("b.sas")));
            assert_eq!(app.submitted_files[0].as_ref(), Some(&b));
            assert_eq!(app.submitted_scopes[0], scope);
            assert_eq!(app.active_running_scope.as_ref(), Some(&scope));
            assert_eq!(app.pending_runs[0].item.path, c);
            app.request_explorer_delete(vec![moved.clone()], w, cx);
            app.confirm_explorer_delete(w, cx);
            assert!(!app.deleting_files());
            assert!(app.explorer_delete_modal.as_ref().unwrap().error_hint.as_deref().unwrap().contains("已提交"));
            app.close_explorer_delete_modal(w, cx);
            key
        }));
        fs::write(&c, "changed;").unwrap();
        append_run(&view, cx, "ERROR: moved B");
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, .. }) if code == "%put c.sas;"));
        append_run(&view, cx, "NOTE: C");
        cx.update(|w, cx| view.update(cx, |app, cx| {
            assert!(app.run_issues.get(&b) == Some(&super::RunIssue::Error));
            assert_eq!(app.batch_history[0].item.path, c);
            assert_eq!(app.batch_history[1].item.key, key);
            app.open_batch_log(key, &b, w, cx);
        }));
        cx.run_until_parked();
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert_eq!(app.active_tab().unwrap().path.as_ref(), Some(&b));
            assert!(app.log_lines.iter().any(|l| l.text == "ERROR: moved B"));
            assert!(!app.has_run_work());
        });
    }

    #[gpui_kit::test]
    fn batch_run_partial_move_resumes_at_actual_paths(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let files = ["a.sas", "b.sas", "c.sas"];
        for name in files { fs::write(root.join(name), format!("%put {name};")).unwrap(); }
        let dest = root.join("dest");
        fs::create_dir(&dest).unwrap();
        fs::write(dest.join("c.sas"), "existing;").unwrap();
        let (view, cx) = open_workspace(cx, root);
        let (commands, _events) = mock_iom(&view, cx);
        queue_programs(&view, cx, &files);
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, .. }) if code == "%put a.sas;"));
        cx.update(|w, cx| view.update(cx, |app, cx| {
            app.set_explorer_clipboard(vec![root.join("b.sas"), root.join("c.sas")], true, w, cx);
            app.paste_explorer_into(dest.clone(), w, cx);
            app.finish_run(successful_run(), cx);
            assert!(commands.try_recv().is_err());
        }));
        cx.run_until_parked();
        assert!(dest.join("b.sas").is_file() && !root.join("b.sas").exists());
        assert_eq!(fs::read_to_string(dest.join("c.sas")).unwrap(), "existing;");
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, .. }) if code == "%put b.sas;"));
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert_eq!(app.submitted_batch.as_ref().unwrap().path, dest.join("b.sas"));
            assert_eq!(app.pending_runs[0].item.path, root.join("c.sas"));
            assert_eq!(app.explorer_clipboard.as_ref().unwrap().paths, vec![root.join("c.sas")]);
            assert!(app.log_lines.iter().any(|l| l.text.contains("同名")));
        });
        append_run(&view, cx, "ERROR: moved");
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, .. }) if code == "%put c.sas;"));
        append_run(&view, cx, "NOTE: not moved");
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert_eq!(app.batch_history[0].item.path, root.join("c.sas"));
            assert!(app.batch_log_available(app.batch_history[1].item.key, &dest.join("b.sas")));
            assert!(!app.has_run_work());
        });
    }

    #[gpui_kit::test]
    fn batch_run_delete_blocks_submitted_skips_removed_and_resumes_after_partial_failure(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for name in ["a.sas", "b.sas", "c.sas", "other.txt"] {
            fs::write(root.join(name), format!("%put {name};")).unwrap();
        }
        let a = root.join("a.sas");
        let b = root.join("b.sas");
        let other = root.join("other.txt");
        let (view, cx) = open_workspace(cx, root);
        let (commands, _events) = mock_iom(&view, cx);
        queue_programs(&view, cx, &["a.sas", "b.sas"]);
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, .. }) if code == "%put a.sas;"));
        append_run(&view, cx, "ERROR: A");
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, .. }) if code == "%put b.sas;"));
        queue_programs(&view, cx, &["a.sas", "c.sas"]);
        let old = cx.update(|w, cx| view.update(cx, |app, cx| {
            let old = app.batch_history[0].item.key;
            assert!(app.batch_log_available(old, &a));
            app.request_explorer_delete(vec![b.clone()], w, cx);
            app.confirm_explorer_delete(w, cx);
            assert!(!app.deleting_files());
            assert!(app.explorer_delete_modal.as_ref().unwrap().error_hint.as_deref().unwrap().contains("已提交"));
            app.close_explorer_delete_modal(w, cx);
            app.request_explorer_delete(vec![a.clone(), other.clone()], w, cx);
            fs::rename(&other, root.join("elsewhere.txt")).unwrap();
            app.confirm_explorer_delete(w, cx);
            assert!(app.deleting_files());
            app.run_selection(w, cx);
            assert!(app.status_detail.contains("正在删除"));
            app.finish_run(successful_run(), cx);
            assert!(commands.try_recv().is_err());
            old
        }));
        cx.run_until_parked();
        assert!(!a.exists() && b.is_file());
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, .. }) if code == "%put c.sas;"));
        cx.update(|w, cx| view.update(cx, |app, cx| {
            let modal = app.explorer_delete_modal.as_ref().unwrap();
            assert!(!modal.busy && modal.error_hint.is_some());
            assert_eq!(modal.items, vec![(other, false)]);
            assert!(!app.batch_log_available(old, &a) && !app.run_issues.contains_key(&a));
            assert!(app.batch_history.iter().all(|r| r.item.key != old));
            assert_eq!(app.batch_history[0].item.path, a);
            assert!(matches!(app.batch_history[0].outcome, super::BatchOutcome::Skipped("文件已删除")));
            app.close_explorer_delete_modal(w, cx);
        }));
        append_run(&view, cx, "NOTE: C");
        cx.update(|_, cx| assert!(!view.read(cx).has_run_work()));
    }

    #[gpui_kit::test]
    fn batch_run_history_evicts_oldest_summaries(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        cx.update(|_, cx| view.update(cx, |app, _| {
            for ordinal in 0..=super::BATCH_HISTORY_LIMIT {
                app.record_batch_result(super::BatchItem {
                    monitor: Default::default(),
                    guard: None,
                    key: super::BatchKey { batch: 1, ordinal }, path: dir.path().join("test.sas"), source: "磁盘",
                }, successful_run());
            }
            assert_eq!(app.batch_history.len(), super::BATCH_HISTORY_LIMIT);
            assert_eq!(app.batch_history.front().unwrap().item.key.ordinal, super::BATCH_HISTORY_LIMIT);
            assert_eq!(app.batch_history.back().unwrap().item.key.ordinal, 1);
        }));
    }

    #[gpui_kit::test]
    fn batch_run_confirms_editor_and_freezes_disk_before_first_submit(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.sas");
        let b = dir.path().join("b.sas");
        fs::write(&a, "old;").unwrap();
        fs::write(&b, "original;").unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (commands, _events) = mock_iom(&view, cx);
        edit_active(&view, cx, "new;");
        let batch = |cx: &mut VisualTestContext, answer: &str| {
            cx.update(|w, cx| view.update(cx, |app, cx| {
                app.explorer.selected.extend([a.clone(), b.clone()]);
                app.run_explorer_selected(w, cx);
            }));
            assert!(commands.try_recv().is_err());
            cx.simulate_prompt_answer(answer);
            cx.run_until_parked();
        };
        batch(cx, "取消");
        batch(cx, "使用编辑器内容运行");
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, .. }) if code == "new;"));
        assert_eq!(fs::read_to_string(&a).unwrap(), "old;");
        fs::write(&b, "changed;").unwrap();
        append_run(&view, cx, "");
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, .. }) if code == "original;"));
        append_run(&view, cx, "");
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert_eq!(app.batch_history[1].item.source, "未保存编辑器");
            assert_eq!(app.batch_history[0].item.source, "磁盘");
        });
        batch(cx, "保存并运行");
        assert_eq!(fs::read_to_string(&a).unwrap(), "new;");
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, .. }) if code == "new;"));
        cx.update(|_, cx| assert!(!view.read(cx).active_tab().unwrap().dirty));
    }

    #[gpui_kit::test]
    fn batch_run_rejects_stale_confirmation_cancelled_load_and_missing_file(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.sas");
        let b = dir.path().join("b.sas");
        fs::write(&a, "old;").unwrap();
        fs::write(&b, "original;").unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (commands, _events) = mock_iom(&view, cx);
        edit_active(&view, cx, "new;");
        cx.update(|w, cx| view.update(cx, |app, cx| {
            app.explorer.selected.extend([a.clone(), b.clone()]);
            app.run_explorer_selected(w, cx);
        }));
        edit_active(&view, cx, "different;");
        cx.simulate_prompt_answer("使用编辑器内容运行");
        cx.run_until_parked();
        assert!(commands.try_recv().is_err());
        cx.update(|w, cx| view.update(cx, |app, cx| {
            app.explorer.selected.remove(&a);
            app.run_explorer_selected(w, cx);
            app.cancel_run(w, cx);
        }));
        cx.run_until_parked();
        fs::remove_file(&b).unwrap();
        cx.update(|w, cx| view.update(cx, |app, cx| {
            app.explorer.selected.insert(a.clone());
            app.run_explorer_selected(w, cx);
        }));
        cx.simulate_prompt_answer("使用编辑器内容运行");
        cx.run_until_parked();
        assert!(commands.try_recv().is_err());
        cx.update(|_, cx| assert!(view.read(cx).pending_run_load.is_none()));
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
                assert!(app.pending_run_load.is_some());
            });
        });
        cx.run_until_parked();
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, debug: false, .. }) if code == "run;"));
        assert!(commands.try_recv().is_err());
        cx.update(|w, cx| view.update(cx, |app, cx| {
            app.on_engine_event(EngineEvent::RunFailed("工作区尚未就绪".into()), w, cx);
        }));
        cx.run_until_parked();
        assert_run_badge(cx, 0, Some(super::RunIssue::Error));
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, debug: false, .. }) if code == "quit;"));
        press(cx, "f3");
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, debug: false, .. }) if code == "run;"));
        append_run(&view, cx, "WARNING: check");
        assert_run_badge(cx, 3, Some(super::RunIssue::Warning));
        assert_run_badge(cx, 0, None);
        assert!(commands.try_recv().is_err());
        append_run(&view, cx, "NOTE: completed");
        cx.run_until_parked();
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, debug: false, .. }) if code == "data e; run;"));
        append_run(&view, cx, "");
        assert_run_badge(cx, 0, None);
        assert_run_badge(cx, 3, Some(super::RunIssue::Warning));
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert!(app.pending_runs.is_empty() && app.submitted_files.is_empty());
            assert_eq!(app.run_issues.len(), 1);
            assert_eq!(app.batch_history.len(), 3);
            assert!(matches!(&app.batch_history[2].outcome, super::BatchOutcome::Failed(e) if e == "工作区尚未就绪"));
            assert!(app.batch_history[1].outcome.issue() == Some(super::RunIssue::Warning));
            assert!(app.batch_history[0].outcome.issue().is_none());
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
            // 文件菜单：0 运行，1 查找和替换，2 sep，3 显示，4 sep，5 剪切，6 复制，7 粘贴，8 sep，9 复制路径，10 复制相对路径，11 sep，12 重命名，13 删除，14 sep，15 属性
            w.within("popup-menu").click(15usize, cx);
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

        // 文件：显示 (3)、多选复制路径 (9) 与复制相对路径 (10)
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
            w.within("popup-menu").click(9usize, cx);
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
            w.within("popup-menu").click(10usize, cx);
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

        // 右键重命名 (12)：初始选中主名 adae，按 F2 切换选区
        cx.update(|w, cx| w.right_click(("file-row", 1usize), cx));
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            w.within("popup-menu").click(12usize, cx);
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
            view.update(cx, |app, cx| app.focus_active_editor(w, cx));
            w.input("/* dirty */", cx);
        });
        cx.run_until_parked();

        // 右键删除 (13) -> 弹出确认框并显示脏文件警告 -> Escape 取消不删除
        cx.update(|w, cx| w.right_click(("file-row", 1usize), cx));
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            w.within("popup-menu").click(13usize, cx);
        });
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            assert!(w.try_find("explorer-delete-modal").is_some());
            assert!(w.try_find("explorer-delete-dirty-warning").is_some());
            assert_eq!(view.read(cx).explorer_delete_modal.as_ref().unwrap().dirty_versions.len(), 1);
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
            w.within("popup-menu").click(13usize, cx);
        });
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            w.click("explorer-delete-confirm", cx);
            view.update(cx, |app, cx| {
                app.close_explorer_delete_modal(w, cx);
                assert!(app.deleting_files());
            });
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
            let app = view.read(cx);
            assert_eq!(app.active_group().unwrap().tabs.len(), 1);
            assert_eq!(
                app.last_default_opened_paths,
                vec![root.join("a.bin"), root.join("b.txt")]
            );
            w.click(("file-row", 3usize), cx);
            let ctrl = Modifiers { control: true, ..Default::default() };
            w.click_with_modifiers(("file-row", 4usize), ctrl, cx);
        });
        cx.run_until_parked();
        cx.update(|w, cx| {
            view.update(cx, |app, cx| {
                assert!(!app.engine.session_open());
                app.run_explorer_selected(w, cx);
                assert!(app.status_detail.contains("尚未就绪"));
                assert!(!app.has_run_work());
            });
        });
        let (commands, events) = mock_iom(&view, cx);
        events.try_send(EngineEvent::WorkspaceReady {
            info: "mock IOM".into(), libraries: Ok(libs(&["WORK"])),
        }).unwrap();
        cx.run_until_parked();
        assert!(commands.try_recv().is_err());
        cx.update(|w, cx| {
            view.update(cx, |app, cx| {
                assert!(app.status == super::EngineStatus::Ready && !app.has_run_work());
                app.status = super::EngineStatus::Running;
                app.run_explorer_selected(w, cx);
            });
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert_eq!(app.pending_runs.len(), 1);
            assert_eq!(app.pending_runs.front().map(|r| &r.item.path), Some(&program));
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
    fn workspace_replace_gb18030_jump_and_keep_encoding_after_ascii(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.sas");
        let encoding = super::SourceEncoding::Gb18030;
        fs::write(&path, encoding.encode("x='中文𠀀';\r\n").unwrap()).unwrap();
        fs::write(dir.path().join("bad.sas"), b"binary\0").unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        cx.update(|w, cx| {
            w.press("ctrl-shift-h", cx);
            w.input("中文𠀀", cx);
            w.press("enter", cx);
        });
        cx.run_until_parked();
        cx.update(|w, cx| {
            let results = view.read(cx).search.results.as_ref().unwrap();
            assert_eq!(results.files[0].encoding, Some(encoding));
            assert!(results.skip_reasons[0].contains("bad.sas"));
            w.render_frame(cx);
            assert!(w.try_find("search-skipped").is_some());
            w.click(("search-hit", 1usize), cx);
        });
        cx.run_until_parked();
        cx.update(|w, cx| {
            let tab = view.read(cx).active_tab().unwrap();
            assert_eq!(tab.editor().unwrap().read(cx).selected_text().to_string(), "中文𠀀");
            w.click(("input", view.read(cx).search.replacement.entity_id()), cx);
            w.input("ascii", cx);
            w.click("search-prepare-replace", cx);
            w.click("search-confirm", cx);
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let tab = view.read(cx).active_tab().unwrap();
            let stamp = tab.disk_stamp.as_ref().unwrap();
            let bytes = fs::read(&path).unwrap();
            assert_eq!(bytes, b"x='ascii';\r\n");
            assert_eq!(stamp.encoding, encoding);
            assert_eq!(stamp.content_crc32, crc32fast::hash(&bytes));
            assert_eq!(stamp.len, bytes.len() as u64);
            assert!(!tab.dirty && tab.editor().unwrap().read(cx).text() == "x='ascii';\r\n");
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
            assert_eq!(tab.editor().unwrap().read(cx).text().to_string(), &expected[3..]);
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

    #[test]
    fn save_checks_content_deletion_and_bom_before_replacing() {
        use super::{SaveError, write_editor_checked};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("check.sas");
        let stamp = write_editor_checked(&path, "abc", None, None).unwrap();
        let stamp = write_editor_checked(&path, "def", Some(stamp.encoding), Some(&stamp)).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"\xEF\xBB\xBFdef");
        fs::write(&path, b"\xEF\xBB\xBFxyz").unwrap();
        let Err(SaveError::Conflict(Some(current))) = write_editor_checked(&path, "local", Some(stamp.encoding), Some(&stamp))
            else { panic!("must detect same-size changes") };
        assert_eq!(fs::read(&path).unwrap(), b"\xEF\xBB\xBFxyz");
        assert!(matches!(write_editor_checked(&path, "new", None, None), Err(SaveError::Conflict(Some(_)))));
        fs::remove_file(&path).unwrap();
        assert!(matches!(write_editor_checked(&path, "abc", Some(stamp.encoding), Some(&current)), Err(SaveError::Conflict(None))));
        assert!(!path.exists());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    fn edit_active(view: &Entity<IdeApp>, cx: &mut VisualTestContext, text: &str) {
        cx.update(|w, cx| view.update(cx, |app, cx| app.focus_active_editor(w, cx)));
        press(cx, "ctrl-a");
        cx.simulate_input(text);
        cx.run_until_parked();
        cx.update(|_, cx| assert!(view.read(cx).active_tab().unwrap().dirty));
    }

    #[gpui_kit::test]
    fn unsaved_close_targets_original_tab_and_saves_before_removal(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.sas");
        fs::write(&file, "old").unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        edit_active(&view, cx, "new");
        cx.update(|w, cx| view.update(cx, |app, cx| {
            app.close_active_tab(w, cx);
            app.request_close_window(w, cx);
        }));
        cx.simulate_prompt_answer("取消");
        cx.run_until_parked();
        assert!(!cx.has_pending_prompt());
        assert_eq!(fs::read_to_string(&file).unwrap(), "old");
        cx.update(|w, cx| view.update(cx, |app, cx| {
            assert!(app.active_tab().unwrap().dirty);
            app.close_active_tab(w, cx);
            app.new_untitled(None, w, cx);
            app.groups[0].tabs.swap(0, 1);
        }));
        cx.simulate_prompt_answer("保存");
        cx.run_until_parked();
        assert_eq!(fs::read_to_string(file).unwrap(), "new");
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert_eq!(app.groups[0].tabs.len(), 1);
            assert!(app.active_tab().unwrap().path.is_none());
        });
    }

    #[gpui_kit::test]
    fn unsaved_untitled_cancel_restart_window_and_discard(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        edit_active(&view, cx, "first");
        cx.update(|w, cx| view.update(cx, |app, cx| app.request_close_window(w, cx)));
        cx.simulate_prompt_answer("取消");
        cx.run_until_parked();
        cx.update(|w, cx| view.update(cx, |app, cx| {
            app.restart_and_apply_update(dir.path().join("unused.exe"), w, cx);
        }));
        cx.simulate_prompt_answer("取消");
        cx.run_until_parked();
        cx.update(|w, cx| view.update(cx, |app, cx| app.close_active_tab(w, cx)));
        cx.simulate_prompt_answer("保存"); // 测试环境模拟另存为取消。
        cx.run_until_parked();
        cx.update(|w, cx| view.update(cx, |app, cx| {
            assert!(app.active_tab().unwrap().dirty);
            app.close_active_tab(w, cx);
        }));
        edit_active(&view, cx, "edited again");
        cx.simulate_prompt_answer("不保存");
        cx.run_until_parked();
        cx.update(|w, cx| view.update(cx, |app, cx| {
            assert_eq!(app.active_tab().unwrap().editor().unwrap().read(cx).value().as_str(), "edited again");
            app.close_active_tab(w, cx);
        }));
        cx.simulate_prompt_answer("不保存");
        cx.run_until_parked();
        cx.update(|_, cx| assert!(view.read(cx).active_tab().is_none()));
    }

    #[gpui_kit::test]
    fn unsaved_switch_checks_all_tabs_and_rechecks_disk_conflicts(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let next = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.sas");
        let b = dir.path().join("b.sas");
        fs::write(&a, "old a").unwrap();
        fs::write(&b, "old b").unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        edit_active(&view, cx, "new a");
        cx.update(|w, cx| view.update(cx, |app, cx| app.open_path(b.clone(), w, cx)));
        cx.run_until_parked();
        edit_active(&view, cx, "new b");
        let switch = |cx: &mut VisualTestContext| {
            cx.update(|w, cx| view.update(cx, |app, cx| {
                app.open_project_path(&next.path().to_string_lossy(), w, cx);
            }));
            cx.run_until_parked();
        };
        switch(cx);
        cx.simulate_prompt_answer("取消");
        cx.run_until_parked();
        cx.update(|_, cx| assert_eq!(view.read(cx).workspace_dir, dir.path()));
        fs::write(&b, "other").unwrap();
        switch(cx);
        cx.simulate_prompt_answer("全部保存");
        cx.run_until_parked();
        assert_eq!(fs::read_to_string(&a).unwrap(), "new a");
        fs::write(&b, "again").unwrap();
        cx.simulate_prompt_answer("覆盖磁盘文件");
        cx.run_until_parked();
        cx.simulate_prompt_answer("取消");
        cx.run_until_parked();
        assert_eq!(fs::read_to_string(&b).unwrap(), "again");
        cx.update(|_, cx| {
            assert_eq!(view.read(cx).workspace_dir, dir.path());
            assert!(view.read(cx).active_tab().unwrap().dirty);
        });
        switch(cx);
        cx.simulate_prompt_answer("保存");
        cx.run_until_parked();
        cx.simulate_prompt_answer("覆盖磁盘文件");
        cx.run_until_parked();
        assert_eq!(fs::read_to_string(&b).unwrap(), "new b");
        cx.update(|_, cx| assert_eq!(view.read(cx).workspace_dir, next.path()));
    }

    #[gpui_kit::test]
    fn unsaved_save_failure_or_in_progress_keeps_editor(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.sas");
        fs::write(&file, "old").unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        edit_active(&view, cx, "new");
        fs::remove_file(&file).unwrap();
        fs::create_dir(&file).unwrap();
        cx.update(|w, cx| view.update(cx, |app, cx| {
            app.save_active(w, cx);
            app.close_active_tab(w, cx);
        }));
        cx.run_until_parked();
        assert!(!cx.has_pending_prompt());
        cx.update(|w, cx| view.update(cx, |app, cx| app.close_active_tab(w, cx)));
        cx.simulate_prompt_answer("保存");
        cx.run_until_parked();
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert!(!app.confirming_unsaved && app.saving_tabs.is_empty());
            assert!(app.active_tab().unwrap().dirty);
        });
    }

    #[gpui_kit::test]
    fn editor_encoding_follows_sync_not_conflict_target(cx: &mut TestAppContext) {
        use super::SourceEncoding;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.sas");
        fs::write(&path, b"%put \xd6\xd0\xce\xc4;").unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        cx.update(|_, cx| {
            let tab = view.read(cx).active_tab().unwrap();
            assert_eq!(tab.editor().unwrap().read(cx).value().as_str(), "%put 中文;");
            assert_eq!(tab.disk_stamp.as_ref().unwrap().encoding, SourceEncoding::Gb18030);
        });
        edit_active(&view, cx, "%put 中文1;");
        fs::write(&path, "\u{feff}conflict;").unwrap();
        cx.update(|w, cx| view.update(cx, |app, cx| app.save_active(w, cx)));
        cx.run_until_parked();
        cx.simulate_prompt_answer("覆盖磁盘文件");
        cx.run_until_parked();
        assert_eq!(fs::read(&path).unwrap(), b"%put \xd6\xd0\xce\xc41;");
        fs::write(&path, "\u{feff}同步;").unwrap();
        cx.update(|w, cx| view.update(cx, |app, cx| app.check_visible_tabs_external_changes(w, cx)));
        cx.run_until_parked();
        cx.update(|w, cx| view.update(cx, |app, cx| {
            app.sync_tab_from_disk(app.active_tab().unwrap().nav_id, w, cx);
        }));
        cx.run_until_parked();
        cx.update(|_, cx| {
            let tab = view.read(cx).active_tab().unwrap();
            assert_eq!(tab.editor().unwrap().read(cx).value().as_str(), "同步;");
            assert_eq!(tab.disk_stamp.as_ref().unwrap().encoding, SourceEncoding::Utf8Bom);
        });
        edit_active(&view, cx, "保存;");
        cx.update(|w, cx| view.update(cx, |app, cx| app.save_active(w, cx)));
        cx.run_until_parked();
        assert_eq!(fs::read_to_string(&path).unwrap(), "\u{feff}保存;");
        let (_, stamp) = super::read_editor_text_with_stamp(&path).unwrap();
        assert!(matches!(super::write_editor_checked(&path, "中文", Some(SourceEncoding::Ansi(1252)), Some(&stamp)),
            Err(super::SaveError::Io(_))));
        assert_eq!(fs::read_to_string(&path).unwrap(), "\u{feff}保存;");
    }

    #[gpui_kit::test]
    fn save_repeats_in_order_and_sync_keeps_new_edits(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.sas");
        fs::write(&path, "one").unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        cx.update(|w, cx| {
            let editor = view.read(cx).active_tab().unwrap().editor().unwrap().clone();
            for text in ["two", "three", "four"] {
                editor.update(cx, |e, cx| e.set_value(text, w, cx));
                view.update(cx, |app, cx| app.save_active(w, cx));
            }
        });
        cx.run_until_parked();
        assert_eq!(fs::read_to_string(&path).unwrap(), "four");
        fs::write(&path, "external").unwrap();
        cx.update(|w, cx| view.update(cx, |app, cx| app.check_visible_tabs_external_changes(w, cx)));
        cx.run_until_parked();
        cx.update(|w, cx| {
            let tab = view.read(cx).active_tab().unwrap();
            let id = tab.nav_id;
            let editor = tab.editor().unwrap().clone();
            assert!(tab.external_change.is_some());
            view.update(cx, |app, cx| app.sync_tab_from_disk(id, w, cx));
            editor.update(cx, |e, cx| e.set_value("during sync", w, cx));
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let tab = view.read(cx).active_tab().unwrap();
            assert_eq!(tab.editor().unwrap().read(cx).value().as_str(), "during sync");
            assert!(!tab.external_change.as_ref().unwrap().syncing);
        });
    }

    #[gpui_kit::test]
    fn save_and_sync_do_not_race_explorer_path_changes(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.sas");
        let dest = dir.path().join("sub");
        fs::create_dir(&dest).unwrap();
        fs::write(&path, "original").unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        fs::write(&path, "external").unwrap();
        cx.update(|w, cx| view.update(cx, |app, cx| app.check_visible_tabs_external_changes(w, cx)));
        cx.run_until_parked();
        cx.update(|w, cx| view.update(cx, |app, cx| {
            let id = app.active_tab().unwrap().nav_id;
            app.set_explorer_clipboard(vec![path.clone()], true, w, cx);
            app.sync_tab_from_disk(id, w, cx);
            assert!(app.file_operation_busy());
            app.start_explorer_rename(path.clone(), w, cx);
            app.paste_explorer_into(dest.clone(), w, cx);
            assert!(app.explorer.renaming.is_none() && !app.explorer_paths_busy);
        }));
        cx.run_until_parked();
        cx.update(|_, cx| assert!(!view.read(cx).file_operation_busy()));
        assert_eq!(fs::read_to_string(&path).unwrap(), "external");
        edit_active(&view, cx, "local");
        cx.update(|w, cx| view.update(cx, |app, cx| {
            app.paste_explorer_into(dest.clone(), w, cx);
            assert!(app.explorer_paths_busy);
            app.save_active(w, cx);
            assert!(app.saving_tabs.is_empty());
        }));
        cx.run_until_parked();
        let moved = dest.join("a.sas");
        cx.update(|w, cx| view.update(cx, |app, cx| {
            assert!(!app.file_operation_busy());
            assert_eq!(app.active_tab().unwrap().path.as_ref(), Some(&moved));
            assert!(app.active_tab().unwrap().dirty);
            app.save_active(w, cx);
            app.start_explorer_rename(moved.clone(), w, cx);
            assert!(app.explorer.renaming.is_none());
        }));
        cx.run_until_parked();
        assert!(!path.exists());
        assert_eq!(fs::read_to_string(moved).unwrap(), "local");
    }

    #[gpui_kit::test]
    fn new_sas_file_saves_with_utf8_bom(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let (view, cx) = open_workspace(cx, root);
        let code = "data test;\n  x = 1;\nrun;\n";
        let new_path = root.join("new.sas");
        cx.update(|w, cx| view.update(cx, |app, cx| {
            let id = app.active_tab().unwrap().nav_id;
            app.save_snapshot(id, Some(new_path.clone()), code.into(), w, cx).detach();
        }));
        cx.run_until_parked();
        let bytes = fs::read(&new_path).unwrap();
        assert_eq!(bytes, [b"\xEF\xBB\xBF".as_slice(), code.as_bytes()].concat());

        // 已存在的非空文件保持原编码，不额外添加 BOM。
        let legacy = root.join("legacy.sas");
        fs::write(&legacy, "run;").unwrap();
        let (_, stamp) = super::read_editor_text_with_stamp(&legacy).unwrap();
        super::write_editor_checked(&legacy, "quit;", Some(stamp.encoding), Some(&stamp)).unwrap();
        assert_eq!(fs::read(&legacy).unwrap(), b"quit;");

        // 资源管理器新建的空 .sas 文件首次保存时补上 BOM。
        let empty = root.join("EMPTY.SAS");
        fs::write(&empty, "").unwrap();
        let (_, stamp) = super::read_editor_text_with_stamp(&empty).unwrap();
        super::write_editor_checked(&empty, "run;", super::source_encoding(Some(&stamp)), Some(&stamp)).unwrap();
        assert_eq!(fs::read(&empty).unwrap(), b"\xEF\xBB\xBFrun;");

        let note = root.join("note.txt");
        super::write_editor_checked(&note, "text", None, None).unwrap();
        assert_eq!(fs::read(&note).unwrap(), b"text");
        let bom = root.join("bom.sas");
        super::write_editor_checked(&bom, "\u{feff}run;", None, None).unwrap();
        assert_eq!(fs::read(&bom).unwrap(), "\u{feff}run;".as_bytes());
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
        names.iter().map(|&name| LibraryInfo { name: name.into(), ..Default::default() }).collect()
    }

    #[gpui_kit::test]
    fn completion_request_debounce_and_session_isolation(cx: &mut TestAppContext) {
        use lsp_types::{CompletionContext, CompletionResponse, CompletionTriggerKind};
        use std::sync::{Arc, Mutex};
        use std::time::Duration;
        let root = tempfile::tempdir().unwrap();
        let (view, cx) = open_workspace(cx, root.path());
        let (commands, _events) = mock_iom(&view, cx);
        cx.update(|w, cx| view.update(cx, |app, cx| {
            app.new_untitled(None, w, cx);
            app.dataset_catalog.write().unwrap().set_libraries(vec!["OLD".into(), "NEW".into()]);
        }));
        let prefix = format!("/* {} */\n", "中".repeat(45000));
        let request = |cx: &mut VisualTestContext, code: &str, manual: bool| {
            let response = Arc::new(Mutex::new(None));
            let slot = response.clone();
            cx.update(|w, cx| {
                let state = view.read(cx).active_tab().unwrap().editor().unwrap().read(cx);
                let provider = state.lsp().completion_provider.clone().unwrap();
                let text = gpui_kit::base::input::Rope::from(format!("{prefix}{code}").as_str());
                let trigger = CompletionContext {
                    trigger_kind: if manual { CompletionTriggerKind::INVOKED } else { CompletionTriggerKind::TRIGGER_CHARACTER },
                    trigger_character: None,
                };
                let task = provider.completions(&text, text.len(), trigger, w, cx);
                cx.spawn(async move |_| {
                    let CompletionResponse::Array(items) = task.await.unwrap() else { panic!() };
                    *slot.lock().unwrap() = Some(items.len());
                }).detach();
            });
            cx.run_until_parked();
            response
        };
        let advance = |cx: &mut VisualTestContext, millis| {
            cx.background_executor.advance_clock(Duration::from_millis(millis));
            cx.run_until_parked();
        };
        let first = request(cx, "set old.", false);
        let next = request(cx, "set new.", false);
        advance(cx, 149);
        assert!(commands.try_recv().is_err());
        assert!(next.lock().unwrap().is_none());
        advance(cx, 1);
        assert_eq!(*first.lock().unwrap(), Some(0));
        assert!(next.lock().unwrap().is_some());
        assert!(matches!(commands.try_recv(), Ok(Command::LoadLibrary { lib }) if lib == "NEW"));
        assert!(commands.try_recv().is_err());
        let manual = request(cx, "proc c", true);
        assert!(manual.lock().unwrap().unwrap() > 0);
        for new_workspace in [true, false] {
            let stale = request(cx, "set old.", false);
            cx.update(|_, cx| view.update(cx, |app, _| {
                app.engine.pause_session();
                app.resume_workspace(new_workspace);
            }));
            advance(cx, 150);
            assert_eq!(*stale.lock().unwrap(), Some(0));
            assert!(commands.try_recv().is_err());
        }
        request(cx, "set old.", true);
        assert!(matches!(commands.try_recv(), Ok(Command::LoadLibrary { lib }) if lib == "OLD"));
        request(cx, "data out; set work.test(keep=", true);
        request(cx, "data out; set work.test(keep=", true);
        assert!(matches!(commands.try_recv(), Ok(Command::LoadDatasetColumns { lib, name }) if lib == "WORK" && name == "TEST"));
        assert!(commands.try_recv().is_err());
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
    fn libraries_aliases_expire_on_actual_start_not_rejected_f3(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.sas"), "data raw.dm;run;").unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (commands, events) = mock_iom(&view, cx);
        events.try_send(EngineEvent::WorkspaceReady { info: "mock".into(), libraries: Ok(mapped_libraries(true)) }).unwrap();
        cx.run_until_parked();
        press(cx, "f3");
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { .. })));
        events.try_send(EngineEvent::RunFailed("未提交 SAS 程序：数据集访问冲突".into())).unwrap();
        cx.run_until_parked();
        cx.update(|_, cx| assert_eq!(view.read(cx).libraries[1].alias_group.as_deref(), Some("ALIAS")));

        press(cx, "f3");
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { .. })));
        events.try_send(EngineEvent::RunStarted { debug: false }).unwrap();
        cx.run_until_parked();
        cx.update(|_, cx| assert!(view.read(cx).libraries.iter().all(|l| l.alias_group.is_none())));
        events.try_send(EngineEvent::RunFailed("提交异常".into())).unwrap();
        cx.run_until_parked();
        cx.update(|_, cx| view.update(cx, |app, _| {
            assert_eq!(app.libraries.len(), 3);
            app.batch_dependency_guard = true;
        }));
        queue_programs(&view, cx, &["a.sas"]);
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { .. })));
        cx.update(|_, cx| assert!(view.read(cx).submitted_batch.as_ref().unwrap().guard.as_ref().unwrap().uncertain));
        events.try_send(EngineEvent::RunStarted { debug: false }).unwrap();
        events.try_send(EngineEvent::RunFinished {
            log: String::new(), listing: String::new(), elapsed: std::time::Duration::ZERO,
            datasets: Ok(vec![]), libraries: Ok(mapped_libraries(false)),
        }).unwrap();
        cx.run_until_parked();
        cx.update(|_, cx| assert_eq!(view.read(cx).libraries[1].alias_group.as_deref(), Some("RAW")));
    }

    #[gpui_kit::test]
    fn libraries_aliases_follow_cache_filter_refresh_and_session_barrier(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.sas"), "data raw.dm;run;").unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (commands, events) = mock_iom(&view, cx);
        let pinned = ("RAW".to_string(), "DM".to_string());
        let cache_event = || EngineEvent::FastCacheStatus {
            libraries: Some(Ok(mapped_libraries(true))), cached_libs: vec![],
            sasfile_pins: vec![pinned.clone()], notice: Err("未确认释放".into()),
        };
        events.try_send(EngineEvent::WorkspaceReady { info: "mock".into(), libraries: Ok(mapped_libraries(false)) }).unwrap();
        events.try_send(cache_event()).unwrap();
        cx.run_until_parked();
        cx.update(|_, cx| view.update(cx, |app, _| {
            assert_eq!(app.libraries[1].alias_group.as_deref(), Some("ALIAS"));
            assert!(app.sasfile_pins.contains(&pinned) && !app.fast_cache_busy);
            app.refreshing_libraries = true;
            app.batch_dependency_guard = true;
        }));
        events.try_send(EngineEvent::LibraryMappingChanged(Ok(mapped_libraries(false)))).unwrap();
        cx.run_until_parked();
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert!(app.refreshing_libraries);
            assert_eq!(app.libraries[1].alias_group.as_deref(), Some("RAW"));
        });
        events.try_send(EngineEvent::LibrariesRefreshed(Err("映射不可用".into()))).unwrap();
        cx.run_until_parked();
        queue_programs(&view, cx, &["a.sas"]);
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { .. })));
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert!(!app.refreshing_libraries && app.libraries.len() == 3);
            assert!(app.libraries.iter().all(|lib| lib.alias_group.is_none()));
            assert!(app.submitted_batch.as_ref().unwrap().guard.as_ref().unwrap().uncertain);
        });
        events.try_send(EngineEvent::RunFailed("未提交 SAS 程序：数据集访问冲突".into())).unwrap();
        cx.run_until_parked();
        cx.update(|_, cx| view.update(cx, |app, cx| app.reset_libraries(false, cx)));
        assert!(matches!(commands.try_recv(), Ok(Command::ResetLibraries)));
        events.try_send(cache_event()).unwrap();
        events.try_send(EngineEvent::LibraryMappingChanged(Ok(mapped_libraries(true)))).unwrap();
        cx.run_until_parked();
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert!(app.resetting_libraries && app.libraries.is_empty() && app.sasfile_pins.is_empty());
        });
        events.try_send(EngineEvent::LibrariesReset {
            libraries: Ok(mapped_libraries(false)), notice: Ok("new".into()), reconnected: true,
        }).unwrap();
        cx.run_until_parked();
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert!(!app.resetting_libraries && app.sasfile_pins.is_empty());
            assert_eq!(app.libraries[1].alias_group.as_deref(), Some("RAW"));
        });
        assert!(commands.try_recv().is_err());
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
    fn stop_waits_for_each_receipt_and_keeps_cancelled_output(cx: &mut TestAppContext) {
        use std::time::Duration;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("run.sas");
        fs::write(&path, "run;").unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (commands, events) = mock_iom(&view, cx);
        cx.update(|w, cx| view.update(cx, |app, cx| {
            app.run_issues.insert(path.clone(), super::RunIssue::Error);
            app.run_all(w, cx);
            app.run_all(w, cx);
            app.cancel_run(w, cx);
            app.cancel_run(w, cx);
            app.run_all(w, cx);
            app.explorer.selected.insert(path.clone());
            app.run_explorer_selected(w, cx);
            assert!(!app.can_reset_libraries());
        }));
        cx.run_until_parked();
        for _ in 0..2 { assert!(matches!(commands.try_recv(), Ok(Command::Submit { .. }))); }
        assert!(matches!(commands.try_recv(), Ok(Command::Cancel)));
        assert!(commands.try_recv().is_err());
        events.try_send(EngineEvent::RunStarted { debug: false }).unwrap();
        events.try_send(EngineEvent::LogChunk("NOTE: late log".into())).unwrap();
        events.try_send(EngineEvent::RunCancelled {
            listing: "partial".into(), elapsed: Duration::from_millis(23), reset: false, libraries: libs(&["WORK"]),
        }).unwrap();
        cx.run_until_parked();
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert!(app.status == super::EngineStatus::Running && app.stop_request.is_some());
            assert_eq!(app.submitted_files.len(), 1);
            assert_eq!(app.last_elapsed_ms, Some(23));
            assert_eq!(app.listing_lines, ["partial"]);
            assert!(app.log_lines.iter().any(|l| l.text.contains("late log")));
            assert!(app.log_lines.iter().any(|l| l.text.contains("输出可能不完整")));
            assert_eq!(app.libraries[0].name, "WORK");
        });
        events.try_send(EngineEvent::RunSkipped).unwrap();
        cx.run_until_parked();
        cx.update(|w, cx| view.update(cx, |app, cx| {
            assert!(app.status == super::EngineStatus::Ready && app.stop_request.is_none());
            assert!(app.status_detail.contains("已响应停止"));
            assert!(matches!(app.run_issues.get(&path), Some(super::RunIssue::Error)));
            app.run_all(w, cx);
        }));
        cx.background_executor.advance_clock(Duration::from_secs(6));
        cx.run_until_parked();
        cx.update(|w, cx| view.update(cx, |app, cx| {
            assert!(!app.status_detail.contains("超时"));
            app.cancel_run(w, cx);
        }));
        append_run(&view, cx, "NOTE: finished");
        cx.update(|_, cx| assert!(view.read(cx).status_detail.contains("未中断本次执行")));
    }

    #[gpui_kit::test]
    fn stop_timeout_preserves_running_state_until_reset_receipts(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("run.sas"), "run;").unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (commands, events) = mock_iom(&view, cx);
        cx.update(|w, cx| view.update(cx, |app, cx| {
            app.run_all(w, cx);
            app.cancel_run(w, cx);
            app.reset_libraries(false, cx);
            assert!(!app.resetting_libraries);
        }));
        cx.run_until_parked();
        cx.background_executor.advance_clock(std::time::Duration::from_secs(5));
        cx.run_until_parked();
        cx.update(|_, cx| view.update(cx, |app, cx| {
            assert!(app.status_detail.contains("超时") && app.can_reset_libraries());
            assert!(app.project_switch_blocked_by_run(cx));
            app.reset_libraries(false, cx);
            app.reset_libraries(false, cx);
            assert!(app.status == super::EngineStatus::Running && app.resetting_libraries);
            assert!(!app.can_reset_libraries());
            assert_eq!(app.submitted_scopes.len(), 1);
        }));
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { .. })));
        assert!(matches!(commands.try_recv(), Ok(Command::Cancel)));
        assert!(matches!(commands.try_recv(), Ok(Command::ResetLibraries)));
        assert!(commands.try_recv().is_err());
        events.try_send(EngineEvent::RunCancelled {
            listing: String::new(), elapsed: Default::default(), reset: true, libraries: libs(&["OLD"]),
        }).unwrap();
        cx.run_until_parked();
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert!(app.status == super::EngineStatus::Connecting && app.libraries.is_empty());
            assert!(app.status_detail.contains("已重置 SAS 语言服务"));
        });
        events.try_send(EngineEvent::LibrariesReset {
            libraries: Ok(libs(&["NEW"])), notice: Ok("reset".into()), reconnected: true,
        }).unwrap();
        cx.run_until_parked();
        cx.update(|_, cx| view.update(cx, |app, cx| {
            assert!(app.status == super::EngineStatus::Ready && app.stop_request.is_none());
            assert!(!app.project_switch_blocked_by_run(cx));
            assert_eq!(app.libraries[0].name, "NEW");
        }));
    }

    #[gpui_kit::test]
    fn stop_connection_loss_and_closed_channel_do_not_report_ready(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("run.sas"), "run;").unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (commands, events) = mock_iom(&view, cx);
        cx.update(|w, cx| view.update(cx, |app, cx| {
            app.run_all(w, cx);
            app.run_all(w, cx);
            app.cancel_run(w, cx);
        }));
        events.try_send(EngineEvent::RunConnectionLost("reset failed".into())).unwrap();
        events.try_send(EngineEvent::RunSkipped).unwrap();
        cx.run_until_parked();
        cx.update(|w, cx| view.update(cx, |app, cx| {
            assert!(app.status == super::EngineStatus::Connecting);
            assert!(app.stop_request.is_none() && !app.can_reset_libraries());
            assert!(app.status_detail.contains("连接异常"));
            assert!(app.log_lines.iter().any(|l| l.text.contains("reset failed")));
            app.run_all(w, cx);
            assert!(app.submitted_files.is_empty());
        }));
        assert_eq!(commands.try_iter().filter(|c| matches!(c, Command::ResetLibraries)).count(), 1);
        drop(events);
        cx.run_until_parked();
        cx.update(|_, cx| view.update(cx, |app, _| {
            assert!(app.submitted_files.is_empty() && app.stop_request.is_none());
            assert!(matches!(app.status, super::EngineStatus::Failed(_)));
            assert!(app.status_detail.contains("已停止"));
        }));
    }

    #[gpui_kit::test]
    fn reconnect_reuses_timeout_reset_and_keeps_remote_edits_isolated(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("run.sas"), "run;").unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (commands, events) = mock_iom(&view, cx);
        let path = "/auto/m.sas";
        cx.update(|w, cx| view.update(cx, |app, cx| {
            app.run_all(w, cx);
            app.cancel_run(w, cx);
            app.open_remote_macro_tab(path.into(), "%macro m; %mend;".into(), Default::default(), w, cx);
        }));
        edit_active(&view, cx, "local draft;");
        cx.background_executor.advance_clock(std::time::Duration::from_secs(5));
        cx.run_until_parked();
        cx.update(|_, cx| view.update(cx, |app, cx| {
            app.reset_libraries(false, cx);
            assert!(app.resetting_libraries);
        }));
        events.try_send(EngineEvent::RunConnectionLost("lost".into())).unwrap();
        cx.run_until_parked();
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { .. })));
        assert!(matches!(commands.try_recv(), Ok(Command::Cancel)));
        assert!(matches!(commands.try_recv(), Ok(Command::ResetLibraries)));
        assert!(commands.try_recv().is_err());
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert!(app.recovering_session && app.find_tab_by_remote_source(path).is_none());
            let tab = app.active_tab().unwrap();
            assert!(tab.dirty && tab.detached_remote && tab.title.contains("旧会话"));
            assert_eq!(tab.editor().unwrap().read(cx).value().as_str(), "local draft;");
        });
    }

    #[gpui_kit::test]
    fn reconnect_only_on_loss_and_restore_original_sender_on_switch_error(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("run.sas"), "run;").unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (commands, events) = mock_iom(&view, cx);
        cx.update(|w, cx| view.update(cx, |app, cx| app.run_all(w, cx)));
        events.try_send(EngineEvent::RunFailed("ordinary error".into())).unwrap();
        cx.run_until_parked();
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { .. })));
        assert!(commands.try_recv().is_err());
        let old = cx.update(|w, cx| view.update(cx, |app, cx| {
            assert!(app.status == super::EngineStatus::Ready);
            let old = app.engine.command_sender();
            app.iom_open = true;
            app.iom_host_input.update(cx, |input, cx| input.set_value("mock", w, cx));
            app.iom_port_input.update(cx, |input, cx| input.set_value("8591", w, cx));
            app.apply_iom_connect(w, cx);
            old
        }));
        assert!(matches!(commands.try_recv(), Ok(Command::Connect { .. })));
        assert!(!old.load_dataset_page("WORK", "X", None, 10, 10, 1));
        let catalog = cx.update(|_, cx| view.read(cx).dataset_catalog.clone());
        assert!(catalog.write().unwrap().claim_columns_load("WORK", "X"));
        events.try_send(EngineEvent::ConnectFailed { error: "failed".into(), still_connected: Some("original".into()) }).unwrap();
        cx.run_until_parked();
        assert!(catalog.write().unwrap().claim_columns_load("WORK", "X"));
        assert!(old.load_dataset_page("WORK", "X", None, 10, 10, 1));
        assert!(matches!(commands.try_recv(), Ok(Command::LoadDatasetPage { .. })));
        cx.update(|w, cx| view.update(cx, |app, cx| app.apply_iom_connect(w, cx)));
        assert!(matches!(commands.try_recv(), Ok(Command::Connect { .. })));
        events.try_send(EngineEvent::WorkspaceReady { info: "new".into(), libraries: Ok(vec![]) }).unwrap();
        cx.run_until_parked();
        assert!(!old.load_dataset_page("WORK", "X", None, 10, 10, 1));
        assert!(commands.try_recv().is_err());
        cx.update(|w, cx| view.update(cx, |app, cx| {
            app.run_all(w, cx);
            assert!(matches!(commands.try_recv(), Ok(Command::Submit { .. })));
            drop(commands);
            app.cancel_run(w, cx);
            assert!(matches!(app.status, super::EngineStatus::Failed(_)) && app.submitted_files.is_empty());
        }));
    }

    #[gpui_kit::test]
    fn reconnect_discards_old_requests_and_does_not_replay(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("run.sas"), "run;").unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (commands, events) = mock_iom(&view, cx);
        cx.update(|w, cx| view.update(cx, |app, cx| {
            app.run_all(w, cx);
            app.run_all(w, cx);
            app.pending_runs.push_back(super::PendingRun {
                item: super::BatchItem {
                    monitor: Default::default(),
                    guard: None,
                    key: super::BatchKey { batch: 1, ordinal: 0 },
                    path: dir.path().join("old.sas"), source: "磁盘",
                },
                code: "old;".into(),
            });
        }));
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { .. })));
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { .. })));
        events.try_send(EngineEvent::RunConnectionLost("lost".into())).unwrap();
        events.try_send(EngineEvent::WorkspaceReady { info: "late".into(), libraries: Ok(libs(&["OLD"])) }).unwrap();
        events.try_send(EngineEvent::LibrariesRefreshed(Ok(libs(&["OLD"])))).unwrap();
        events.try_send(EngineEvent::RunConnectionLost("duplicate".into())).unwrap();
        cx.run_until_parked();
        cx.update(|w, cx| view.update(cx, |app, cx| {
            assert!(app.recovering_session && app.libraries.is_empty() && app.pending_runs.is_empty());
            assert_eq!(app.submitted_files.len(), 1);
            app.reset_libraries(false, cx);
            app.run_all(w, cx);
            assert!(app.project_switch_blocked_by_run(cx));
            app.iom_open = true;
            app.apply_iom_connect(w, cx);
            assert!(!app.iom_connecting);
            app.iom_open = false;
        }));
        assert!(matches!(commands.try_recv(), Ok(Command::ResetLibraries)));
        events.try_send(EngineEvent::RunSkipped).unwrap();
        for name in ["NEW", "STALE"] {
            events.try_send(EngineEvent::LibrariesReset {
                libraries: Ok(libs(&[name])), notice: Ok("reset".into()), reconnected: true,
            }).unwrap();
        }
        cx.run_until_parked();
        assert!(commands.try_recv().is_err());
        cx.update(|w, cx| view.update(cx, |app, cx| {
            assert!(app.status == super::EngineStatus::Ready && app.submitted_scopes.is_empty());
            assert_eq!(app.libraries[0].name, "NEW");
            assert!(app.status_detail.contains("未重跑"));
            app.run_all(w, cx);
        }));
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { .. })));
        assert!(commands.try_recv().is_err());
    }

    #[gpui_kit::test]
    fn reconnect_failed_probe_requires_manual_retry_and_ignores_old_channel(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("run.sas"), "run;").unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (_, stale) = mock_iom(&view, cx);
        let (commands, events) = mock_iom(&view, cx);
        cx.update(|w, cx| view.update(cx, |app, cx| app.run_all(w, cx)));
        events.try_send(EngineEvent::RunConnectionLost("lost".into())).unwrap();
        events.try_send(EngineEvent::LibrariesReset {
            libraries: Err("probe failed".into()), notice: Ok("reset".into()), reconnected: true,
        }).unwrap();
        cx.run_until_parked();
        stale.try_send(EngineEvent::WorkspaceReady { info: "old".into(), libraries: Ok(libs(&["OLD"])) }).unwrap();
        drop(stale);
        cx.run_until_parked();
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { .. })));
        assert!(matches!(commands.try_recv(), Ok(Command::ResetLibraries)));
        cx.update(|w, cx| view.update(cx, |app, cx| {
            assert!(matches!(app.status, super::EngineStatus::Failed(_)) && app.can_reset_libraries());
            assert!(app.libraries.is_empty() && app.status_detail.contains("自动重连失败"));
            app.run_all(w, cx);
            assert!(commands.try_recv().is_err());
            app.reset_libraries(false, cx);
            assert!(matches!(commands.try_recv(), Ok(Command::ResetLibraries)));
        }));
    }

    #[gpui_kit::test]
    fn project_switch_waits_for_running_and_submitted_programs(cx: &mut TestAppContext) {
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        let a1 = a.path().join("a1.sas");
        let a2 = a.path().join("a2.sas");
        fs::write(&a1, "data a1; run;").unwrap();
        fs::write(&a2, "data a2; run;").unwrap();
        fs::write(b.path().join("b.sas"), "data b; run;").unwrap();
        let (view, cx) = open_workspace(cx, a.path());
        let (commands, events) = mock_iom(&view, cx);
        let switch = |cx: &mut VisualTestContext| {
            cx.update(|w, cx| view.update(cx, |app, cx| {
                app.open_project_path(&b.path().to_string_lossy(), w, cx);
            }));
            cx.run_until_parked();
        };
        cx.update(|w, cx| view.update(cx, |app, cx| {
            app.explorer.selected.extend([a1.clone(), a2.clone()]);
            app.run_explorer_selected(w, cx);
        }));
        cx.run_until_parked();
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, .. }) if code == "data a1; run;"));
        events.try_send(EngineEvent::RunStarted { debug: false }).unwrap();
        cx.run_until_parked();
        switch(cx);
        cx.update(|w, cx| view.update(cx, |app, cx| {
            assert_eq!(app.workspace_dir, a.path());
            assert!(app.status_detail.contains("停止"));
            assert_eq!(app.pending_runs.front().map(|r| &r.item.path), Some(&a2));
            app.run_all(w, cx);
            app.cancel_run(w, cx);
            assert!(app.pending_runs.is_empty());
            assert_eq!(app.submitted_scopes.len(), 2);
        }));
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { .. })));
        assert!(matches!(commands.try_recv(), Ok(Command::Cancel)));
        // 同步回退路径中，停止请求后仍可能收到旧程序的完整输出。
        events.try_send(EngineEvent::LogChunk("ERROR: old project\n".into())).unwrap();
        events.try_send(EngineEvent::RunFinished {
            log: String::new(), listing: "old listing".into(), elapsed: Default::default(),
            datasets: Ok(vec![]), libraries: Ok(vec![]),
        }).unwrap();
        cx.run_until_parked();
        // 即使状态因其他事件变回 Ready，也不能把未回执的提交留给项目 B。
        cx.update(|_, cx| view.update(cx, |app, _| app.status = super::EngineStatus::Ready));
        switch(cx);
        assert!(commands.try_recv().is_err());
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert_eq!(app.workspace_dir, a.path());
            assert_eq!(app.submitted_files.len(), 1);
            assert!(app.log_lines.iter().any(|l| l.text.contains("old project")));
            assert_eq!(app.batch_history.len(), 2);
            assert!(matches!(app.batch_history[0].outcome, super::BatchOutcome::Finished { summary, .. } if summary.errors == 1));
            assert!(!app.batch_log_available(app.batch_history[0].item.key, &a1));
        });
        events.try_send(EngineEvent::RunSkipped).unwrap();
        cx.run_until_parked();
        switch(cx);
        assert!(matches!(commands.try_recv(), Ok(Command::ResetLibraries)));
        cx.update(|w, cx| view.update(cx, |app, cx| {
            assert_eq!(app.workspace_dir, b.path());
            assert!(app.submitted_files.is_empty() && app.submitted_scopes.is_empty());
            assert!(app.active_running_scope.is_none() && app.run_issues.is_empty());
            assert!(app.batch_history.is_empty() && app.submitted_batch.is_none());
            assert!(app.listing_lines.is_empty() && app.saved_outputs.is_empty());
            app.run_all(w, cx);
            assert!(app.submitted_files.is_empty() && app.status_detail.contains("尚未就绪"));
        }));
        events.try_send(EngineEvent::LibrariesReset {
            libraries: Ok(libs(&["WORK"])), notice: Ok("reset".into()), reconnected: true,
        }).unwrap();
        cx.run_until_parked();
        assert!(commands.try_recv().is_err());
        cx.update(|w, cx| view.update(cx, |app, cx| app.run_all(w, cx)));
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, .. }) if code == "data b; run;"));
        events.try_send(EngineEvent::RunStarted { debug: false }).unwrap();
        events.try_send(EngineEvent::LogChunk("NOTE: new project\n".into())).unwrap();
        cx.run_until_parked();
        append_run(&view, cx, "");
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert!(app.log_lines.iter().any(|l| l.text.contains("new project")));
            assert!(!app.log_lines.iter().any(|l| l.text.contains("old project")));
            assert!(app.submitted_scopes.is_empty() && app.submitted_files.is_empty());
        });
        assert!(commands.try_recv().is_err());
    }

    #[gpui_kit::test]
    fn project_switch_invalidates_pending_read_only_after_approval(cx: &mut TestAppContext) {
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        let file = a.path().join("a.sas");
        fs::write(&file, "run;").unwrap();
        let (view, cx) = open_workspace(cx, a.path());
        let (commands, _events) = mock_iom(&view, cx);
        let switch = |cx: &mut VisualTestContext, path: &Path| {
            cx.update(|w, cx| view.update(cx, |app, cx| {
                app.open_project_path(&path.to_string_lossy(), w, cx);
            }));
            cx.run_until_parked();
        };
        edit_active(&view, cx, "quit;");
        // 固定在后台读取尚未回调的状态，不依赖文件系统与 UI 调度的先后顺序。
        cx.update(|_, cx| view.update(cx, |app, _| {
            app.pending_runs.push_back(super::PendingRun {
                item: super::BatchItem {
                    monitor: Default::default(),
                    guard: None,
                    key: super::BatchKey { batch: 7, ordinal: 0 },
                    path: file.clone(), source: "磁盘",
                },
                code: "run;".into(),
            });
            app.pending_run_load = Some(file.clone());
            app.run_load_seq = 7;
        }));
        switch(cx, &b.path().join("missing"));
        assert!(!cx.has_pending_prompt());
        switch(cx, b.path());
        cx.simulate_prompt_answer("取消");
        cx.run_until_parked();
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert_eq!(app.workspace_dir, a.path());
            assert_eq!(app.run_load_seq, 7);
            assert_eq!(app.pending_run_load.as_ref(), Some(&file));
            assert_eq!(app.pending_runs.front().map(|r| &r.item.path), Some(&file));
        });
        switch(cx, b.path());
        cx.simulate_prompt_answer("不保存");
        cx.run_until_parked();
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert_eq!(app.workspace_dir, b.path());
            assert_ne!(app.run_load_seq, 7);
            assert!(app.pending_run_load.is_none() && app.pending_runs.is_empty());
        });
        assert!(commands.try_recv().is_err());
    }

    #[gpui_kit::test]
    fn project_switch_rechecks_submits_during_unsaved_prompt(cx: &mut TestAppContext) {
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        fs::write(a.path().join("a.sas"), "run;").unwrap();
        let (view, cx) = open_workspace(cx, a.path());
        let (commands, events) = mock_iom(&view, cx);
        edit_active(&view, cx, "quit;");
        cx.update(|w, cx| view.update(cx, |app, cx| {
            app.open_project_path(&b.path().to_string_lossy(), w, cx);
        }));
        cx.run_until_parked();
        assert!(cx.has_pending_prompt());
        cx.update(|w, cx| view.update(cx, |app, cx| app.run_all(w, cx)));
        cx.simulate_prompt_answer("不保存");
        cx.run_until_parked();
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, .. }) if code == "quit;"));
        assert!(commands.try_recv().is_err());
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert_eq!(app.workspace_dir, a.path());
            assert!(app.active_tab().unwrap().dirty);
        });
        events.try_send(EngineEvent::RunFailed("failed".into())).unwrap();
        cx.run_until_parked();
        cx.update(|_, cx| assert!(view.read(cx).submitted_scopes.is_empty()));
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
            assert!(matches!(app.status, super::EngineStatus::Connecting));
            assert!(app.libraries.is_empty());
            assert!(app.library_members.is_empty());
            assert!(app.cached_libs.is_empty());
            assert!(matches!(commands.try_recv(), Ok(Command::ResetLibraries)));
        });

        // 模拟引擎重置完成
        events
            .try_send(EngineEvent::LibrariesReset {
                libraries: Ok(libs(&["SASHELP", "WORK"])),
                notice: Ok("已重连 SAS 服务器并重置逻辑库".into()),
                reconnected: true,
            })
            .unwrap();
        cx.run_until_parked();
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert!(!app.resetting_libraries);
            assert!(matches!(app.status, super::EngineStatus::Ready));
            let names: Vec<&str> = app.libraries.iter().map(|l| l.name.as_str()).collect();
            assert_eq!(names, vec!["SASHELP", "WORK"]);
            assert!(app.status_detail.contains("已重连 SAS 服务器"));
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
            assert!(matches!(app.status, super::EngineStatus::Connecting));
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
                notice: Ok("已重连 SAS 服务器并重置逻辑库".into()),
                reconnected: true,
            })
            .unwrap();
        cx.run_until_parked();
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert!(!app.resetting_libraries);
            assert!(matches!(app.status, super::EngineStatus::Ready));
            let names: Vec<&str> = app.libraries.iter().map(|l| l.name.as_str()).collect();
            assert_eq!(names, vec!["SASHELP", "WORK"]);
        });
    }

    #[gpui_kit::test]
    fn libraries_reset_reconnect_failure_allows_retry_and_reapplies_session_setup(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("test.sas"), "saved").unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (commands, events) = mock_iom(&view, cx);
        events
            .try_send(EngineEvent::WorkspaceReady {
                info: "mock IOM".into(),
                libraries: Ok(libs(&["RAWDATA1", "WORK"])),
            })
            .unwrap();
        cx.run_until_parked();

        cx.update(|w, cx| {
            w.render_frame(cx);
            w.click("libraries-reset", cx);
            assert!(matches!(commands.try_recv(), Ok(Command::ResetLibraries)));
            let app = view.read(cx);
            assert!(app.resetting_libraries);
            assert!(matches!(app.status, super::EngineStatus::Connecting));
        });

        events
            .try_send(EngineEvent::LibrariesReset {
                libraries: Err("timeout".into()),
                notice: Err("重连 SAS 服务器失败：timeout".into()),
                reconnected: false,
            })
            .unwrap();
        cx.run_until_parked();
        cx.update(|w, cx| {
            let app = view.read(cx);
            assert!(!app.resetting_libraries);
            assert!(matches!(app.status, super::EngineStatus::Failed(_)));
            assert!(app.library_error.as_deref().is_some_and(|e| e.contains("timeout")));

            view.update(cx, |app, _| {
                app.auto_preload_catalog = true;
                app.iom_slow_disk_accel = true;
            });
            w.render_frame(cx);
            w.click("libraries-reset", cx);
            assert!(matches!(commands.try_recv(), Ok(Command::ResetLibraries)));
            let app = view.read(cx);
            assert!(app.resetting_libraries);
            assert!(matches!(app.status, super::EngineStatus::Connecting));
        });

        events
            .try_send(EngineEvent::LibrariesReset {
                libraries: Ok(libs(&["SASHELP", "WORK"])),
                notice: Ok("已重连 SAS 服务器并重置逻辑库".into()),
                reconnected: true,
            })
            .unwrap();
        cx.run_until_parked();
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert!(!app.resetting_libraries);
            assert!(matches!(app.status, super::EngineStatus::Ready));
            let names: Vec<&str> = app.libraries.iter().map(|l| l.name.as_str()).collect();
            assert_eq!(names, vec!["SASHELP", "WORK"]);
            assert!(matches!(commands.try_recv(), Ok(Command::QuerySasautos)));
            assert!(matches!(
                commands.try_recv(),
                Ok(Command::ApplyIoTuning { enabled: true })
            ));
            assert!(matches!(
                commands.try_recv(),
                Ok(Command::LoadCompletionCatalog { libs: None })
            ));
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
        cx.update(|w, cx| {
            w.render_frame(cx);
            assert!(w.try_find("bottom-tab-datasets-badge").is_none());
        });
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
        cx.update(|w, cx| {
            w.click("bottom-tab-datasets", cx);
            w.render_frame(cx);
            assert!(w.try_find("bottom-tab-datasets-badge").is_some());
        });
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
        cx.update(|w, cx| {
            w.render_frame(cx);
            assert!(w.try_find("bottom-tab-datasets-badge").is_some());
        });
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
        cx.update(|w, cx| {
            view.update(cx, |app, cx| app.clear_output(cx));
            w.render_frame(cx);
            assert!(w.try_find("bottom-tab-datasets-badge").is_none());
        });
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
            assert!(w.try_find("bottom-tab-listing-badge").is_some());
            assert!(w.try_find("bottom-tab-datasets-badge").is_none());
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
        cx.update(|w, cx| {
            w.render_frame(cx);
            assert!(w.try_find("bottom-tab-listing-badge").is_none());
            assert!(view.read(cx).output_files.is_empty());
            assert!(view.read(cx).fetching_output_file.is_none());
            assert!(view.read(cx).converting_rtf_pdf.is_none());
        });
    }

    #[gpui_kit::test]
    fn every_program_run_clears_log(cx: &mut TestAppContext) {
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

        // 1. 仅运行选中片段时，同样先清空旧日志。
        cx.update(|_, cx| {
            view.update(cx, |app, _| {
                app.push_log_lines(super::LogKind::Note, "NOTE: old log");
            });
            editor.update(cx, |state, cx| state.set_selected_range(0..7, cx));
        });
        press(cx, "f3");
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, debug: false, .. }) if code == "data a;"));
        cx.update(|_, cx| {
            let texts: Vec<_> = view.read(cx).log_lines.iter().map(|l| l.text.as_str()).collect();
            assert_eq!(texts.len(), 1);
            assert!(texts[0].starts_with("──── 提交 1 行 SAS 代码 · 编辑器快照"));
        });

        // 1b. 调试运行选中片段时，同样先清空旧日志。
        cx.update(|_, cx| {
            view.update(cx, |app, cx| {
                app.finish_run(successful_run(), cx);
                app.push_log_lines(super::LogKind::Note, "NOTE: stale before debug");
                app.submit_selection(true, cx);
            });
        });
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, debug: true, .. }) if code == "data a;"));
        cx.update(|_, cx| {
            let texts: Vec<_> = view.read(cx).log_lines.iter().map(|l| l.text.as_str()).collect();
            assert_eq!(texts.len(), 1);
            assert!(texts[0].starts_with("──── 提交 1 行 SAS 代码 · 编辑器快照"));
        });

        // 2. 未选中文本按 F3 运行整份文件时，先清空旧日志。
        cx.update(|_, cx| {
            view.update(cx, |app, cx| {
                app.finish_run(successful_run(), cx);
                app.push_log_lines(super::LogKind::Note, "NOTE: stale before full f3");
            });
            editor.update(cx, |state, cx| state.set_selected_range(0..0, cx));
        });
        press(cx, "f3");
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, debug: false, .. }) if code == "data a;\nrun;\nquit;"));
        cx.update(|_, cx| {
            let texts: Vec<_> = view.read(cx).log_lines.iter().map(|l| l.text.as_str()).collect();
            assert_eq!(texts.len(), 1);
            assert!(texts[0].starts_with("──── 提交 3 行 SAS 代码 · 编辑器快照"));
        });

        // 3. 调用 run_all 运行整份文件时，先清空旧日志。
        cx.update(|w, cx| {
            view.update(cx, |app, cx| {
                app.finish_run(successful_run(), cx);
                app.push_log_lines(super::LogKind::Note, "NOTE: stale before run_all");
                app.run_all(w, cx);
            });
        });
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { .. })));
        cx.update(|_, cx| {
            let texts: Vec<_> = view.read(cx).log_lines.iter().map(|l| l.text.as_str()).collect();
            assert_eq!(texts.len(), 1);
            assert!(texts[0].starts_with("──── 提交 3 行 SAS 代码 · 编辑器快照"));
        });

        // 4. 资源管理器运行整份文件时，先清空旧日志并保留“运行/提交”分隔行。
        cx.update(|w, cx| {
            view.update(cx, |app, cx| {
                app.finish_run(successful_run(), cx);
                app.push_log_lines(super::LogKind::Note, "NOTE: stale before explorer run");
            });
            w.click(("file-row", 0usize), cx);
            view.update(cx, |app, cx| app.run_explorer_selected(w, cx));
        });
        cx.run_until_parked();
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { .. })));
        cx.update(|_, cx| {
            let texts: Vec<_> = view.read(cx).log_lines.iter().map(|l| l.text.as_str()).collect();
            assert_eq!(texts.len(), 2);
            assert_eq!(texts[0], "──── 运行 demo.sas ────");
            assert!(texts[1].starts_with("──── 提交 3 行 SAS 代码 · 编辑器快照"));
        });

        // 5. 空文件运行不应清空已有日志。
        press(cx, "ctrl-n");
        cx.update(|w, cx| {
            view.update(cx, |app, cx| {
                app.finish_run(successful_run(), cx);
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
    fn diff_reuse_and_workspace_reset_discard_stale_loads(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (commands, events) = mock_iom(&view, cx);
        let req = crate::diff::CompareRequest {
            base_lib: "WORK".into(), base_name: "A".into(),
            comp_lib: "WORK".into(), comp_name: "B".into(),
            keys: vec![], tolerance: 0.0,
        };
        let load = |cx: &mut VisualTestContext| {
            cx.update(|w, cx| view.update(cx, |app, cx| app.open_diff_tab(Some(req.clone()), w, cx)));
            cx.run_until_parked();
            let Ok(Command::LoadDiff { seq, .. }) = commands.try_recv() else { panic!("expected LoadDiff") };
            seq
        };
        let reply = |seq| events.try_send(EngineEvent::DiffLoaded {
            seq, req: req.clone(), result: Ok(Default::default()),
        }).unwrap();
        let first = load(cx);
        let dv = cx.update(|_, cx| {
            let super::TabContent::Diff(dv) = &view.read(cx).active_tab().unwrap().content else { panic!() };
            dv.clone()
        });
        let second = load(cx);
        assert_ne!(first, second);
        reply(first);
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(dv.read(cx).pending_seq, Some(second));
            assert!(dv.read(cx).diff.is_none());
        });
        reply(second);
        cx.run_until_parked();
        cx.update(|_, cx| assert!(dv.read(cx).diff.is_some()));
        let third = load(cx);
        cx.update(|_, cx| view.update(cx, |app, cx| app.reset_diff_tabs_for_workspace(cx)));
        reply(third);
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(dv.read(cx).pending_seq, None);
            assert!(dv.read(cx).diff.is_none());
        });
    }

    #[gpui_kit::test]
    fn full_diff_routes_only_current_request_and_cancels_without_stopping_sas(cx: &mut TestAppContext) {
        use crate::diff::{Cell, CompareRequest, Dataset};
        let dir = tempfile::tempdir().unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (commands, events) = mock_iom(&view, cx);
        let req = CompareRequest {
            base_lib: "WORK".into(), base_name: "A".into(),
            comp_lib: "WORK".into(), comp_name: "B".into(),
            keys: vec!["ID".into()], tolerance: 0.001,
        };
        cx.update(|w, cx| view.update(cx, |app, cx| app.open_diff_tab(Some(req.clone()), w, cx)));
        let Ok(Command::LoadDiff { seq, max_rows: 50_000, .. }) = commands.try_recv() else { panic!() };
        let data = Dataset {
            names: vec!["ID".into(), "X".into()], rows: 1,
            columns: vec![vec![Cell::number(1.)], vec![Cell::number(2.)]],
            ..Default::default()
        };
        events.try_send(EngineEvent::DiffLoaded {
            seq, req: req.clone(), result: Ok((data.clone(), data.clone())),
        }).unwrap();
        cx.run_until_parked();
        let dv = cx.update(|w, cx| {
            let super::TabContent::Diff(dv) = &view.read(cx).active_tab().unwrap().content else { panic!() };
            let dv = dv.clone();
            assert!(dv.read(cx).diff.is_some());
            w.render_frame(cx);
            w.click("diff-full-mode", cx);
            w.render_frame(cx);
            assert!(dv.read(cx).diff.is_none());
            w.click("diff-cols-btn", cx);
            w.render_frame(cx);
            w.click(("diff-cols-btn", 1usize), cx);
            dv
        });
        press(cx, "escape");
        let start = |cx: &mut VisualTestContext| {
            cx.update(|w, cx| {
                w.render_frame(cx);
                w.click("diff-run", cx);
            });
            cx.run_until_parked();
            let Ok(Command::FullDiff { seq, req: submitted, options }) = commands.try_recv() else { panic!("expected FullDiff") };
            assert_eq!(submitted, req);
            assert!(options.hidden.contains("X"));
            assert_eq!(options.active.strong_count(), 1);
            (seq, options)
        };
        let (first, first_job) = start(cx);
        events.try_send(EngineEvent::FullDiffProgress { seq: first, left: 50_001, right: 50_000 }).unwrap();
        cx.run_until_parked();
        cx.update(|w, cx| {
            assert_eq!(dv.read(cx).full_progress(), Some((50_001, 50_000)));
            w.render_frame(cx);
            w.click("diff-full-cancel", cx);
        });
        cx.run_until_parked();
        assert_eq!(first_job.active.strong_count(), 0);
        assert!(commands.try_recv().is_err(), "QC 取消不能向运行队列发送 Cancel");
        let (second, job) = start(cx);
        assert_ne!(first, second);
        events.try_send(EngineEvent::FullDiffProgress { seq: first, left: 55_000, right: 55_000 }).unwrap();
        events.try_send(EngineEvent::FullDiffLoaded { seq: first, result: Err("过期".into()) }).unwrap();
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(dv.read(cx).pending_seq, Some(second));
            assert_eq!(dv.read(cx).full_progress(), None);
        });
        let rows = || std::iter::once(Ok(vec![Cell::number(1.), Cell::number(2.)]));
        let result = crate::diff::engine::compare_full(&data.names, &data.names, rows(), rows(),
            &req.keys, &job.hidden, req.tolerance, |_, _| true).map(|report| report.for_request(&req));
        events.try_send(EngineEvent::FullDiffLoaded { seq: second, result }).unwrap();
        cx.run_until_parked();
        assert_eq!(job.active.strong_count(), 0);
        cx.update(|w, cx| {
            w.render_frame(cx);
            assert!(w.try_find("diff-full-export").is_some());
            assert!(w.try_find("diff-full-next").is_none());
            assert_eq!(dv.read(cx).pending_seq, None);
        });
        let (_, job) = start(cx);
        cx.update(|w, cx| {
            w.render_frame(cx);
            w.click("diff-quick-mode", cx);
            w.render_frame(cx);
            assert_eq!(job.active.strong_count(), 0);
            w.click("diff-full-mode", cx);
        });
        let (_, job) = start(cx);
        cx.update(|w, cx| view.update(cx, |app, cx| {
            app.close_confirmed_tab(app.active_tab().unwrap().nav_id, w, cx);
        }));
        assert_eq!(job.active.strong_count(), 0);
        cx.update(|_, cx| assert!(dv.read(cx).pending_seq.is_none()));
    }

    #[gpui_kit::test]
    fn full_diff_workspace_reset_and_channel_failure_end_loading(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (commands, events) = mock_iom(&view, cx);
        let dv = cx.update(|w, cx| {
            view.update(cx, |app, cx| app.open_diff_tab(None, w, cx));
            let super::TabContent::Diff(dv) = &view.read(cx).active_tab().unwrap().content else { panic!() };
            let dv = dv.clone();
            dv.update(cx, |v, _| {
                v.left_lib = "WORK".into();
                v.right_lib = "WORK".into();
                v.left_ds = "A".into();
                v.right_ds = "B".into();
            });
            w.render_frame(cx);
            w.click("diff-full-mode", cx);
            dv
        });
        let start = |cx: &mut VisualTestContext| {
            cx.update(|w, cx| {
                w.render_frame(cx);
                w.click("diff-run", cx);
            });
            cx.run_until_parked();
        };
        start(cx);
        let Ok(Command::FullDiff { options, .. }) = commands.try_recv() else { panic!() };
        cx.update(|_, cx| view.update(cx, |app, cx| app.reset_diff_tabs_for_workspace(cx)));
        assert_eq!(options.active.strong_count(), 0);
        start(cx);
        let Ok(Command::FullDiff { options, .. }) = commands.try_recv() else { panic!() };
        drop(events);
        cx.run_until_parked();
        assert_eq!(options.active.strong_count(), 0);
        cx.update(|_, cx| {
            assert!(matches!(view.read(cx).status, super::EngineStatus::Failed(_)));
            assert!(dv.read(cx).pending_seq.is_none());
        });
        drop(commands);
        start(cx);
        cx.update(|w, cx| {
            w.render_frame(cx);
            assert!(dv.read(cx).pending_seq.is_none());
            assert!(w.try_find("diff-full-cancel").is_none());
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
            truncated: false,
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
            formatted_columns: vec![None, None],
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

    #[test]
    fn startup_directory_priority_and_config_errors() {
        let dir = tempfile::tempdir().unwrap();
        let saved = dir.path().join("saved");
        let explicit = dir.path().join("explicit");
        let path = dir.path().join("explorer.json");
        fs::create_dir(&saved).unwrap();
        fs::create_dir(&explicit).unwrap();
        crate::explorer_state::save_workspace(&path, &saved, true, vec![]).unwrap();
        let load = |root| super::StartupData::load(Some(root), Some(path.clone()));
        assert_eq!(load(explicit.clone()).workspace_dir, explicit);
        let fallback = load(path.clone());
        assert_eq!(fallback.workspace_dir, saved);
        assert!(fallback.explorer_state.workspace_for(&saved).unwrap().collapsed);
        fs::write(&path, "{broken").unwrap();
        fs::write(explicit.join("settings.json"), "{broken").unwrap();
        let data = load(explicit.clone());
        assert_eq!(data.workspace_dir, explicit);
        assert!(data.errors.iter().any(|e| e.contains("explorer.json")));
        assert!(data.errors.iter().any(|e| e.contains("settings.json")));
    }

    #[gpui_kit::test]
    fn startup_view_loads_once_and_ignores_closed_window(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
            crate::bind_keys(cx);
        });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("main.sas");
        fs::write(&path, "data first; run;").unwrap();
        fs::write(dir.path().join("settings.json"), r#"{"groupList":false}"#).unwrap();
        let mut startup = None;
        let (_, vcx) = cx.add_window_view(|w, cx| {
            let view = cx.new(|cx| super::StartupView::new(w, cx, Some(dir.path().to_owned())));
            assert!(view.read(cx).app.is_none());
            startup = Some(view.clone());
            Root::new(view, w, cx)
        });
        let startup = startup.unwrap();
        let late = vcx.update(|w, cx| {
            w.render_frame(cx);
            let app = startup.read(cx).app.as_ref().unwrap().read(cx);
            assert_eq!(app.workspace_dir, dir.path());
            assert!(!app.project_settings.group_list);
            assert!(!app.engine.session_open());
            assert_eq!(app.groups[0].tabs.len(), 1);
            assert_eq!(app.active_tab().unwrap().path.as_ref(), Some(&path));
            let late = cx.new(|cx| super::StartupView::new(w, cx, Some(dir.path().to_owned())));
            w.remove_window();
            late
        });
        vcx.run_until_parked();
        assert!(vcx.windows().is_empty());
        vcx.cx.read(|cx| assert!(late.read(cx).app.is_none()));
    }

    #[gpui_kit::test]
    fn startup_scan_and_read_yield_to_user_actions_and_workspace_epoch(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let file = dir.path().join("auto.sas");
        fs::write(&file, "data auto; run;").unwrap();
        for refresh in [false, true] {
            cx.update(|w, cx| view.update(cx, |app, cx| {
                app.reset_editors(cx);
                app.load_initial_explorer(Default::default(), w, cx);
                if refresh {
                    app.refresh_files(cx);
                } else {
                    app.new_untitled(None, w, cx);
                    app.close_active_tab(w, cx);
                }
            }));
            cx.run_until_parked();
            cx.update(|_, cx| assert!(view.read(cx).active_tab().is_none()));
        }
        cx.update(|w, cx| view.update(cx, |app, cx| {
            app.open_paths(std::slice::from_ref(&file), None, Some("fallback"), w, cx);
            app.new_untitled(Some("manual"), w, cx);
        }));
        cx.run_until_parked();
        cx.update(|w, cx| view.update(cx, |app, cx| {
            assert_eq!(app.groups[0].tabs.len(), 1);
            assert_eq!(app.active_tab().unwrap().editor().unwrap().read(cx).value().as_str(), "manual");
            app.open_paths(std::slice::from_ref(&file), None, None, w, cx);
            app.workspace_epoch += 2; // A -> B -> A：同一路径，旧代际。
        }));
        cx.run_until_parked();
        cx.update(|w, cx| view.update(cx, |app, cx| {
            assert_eq!(app.groups[0].tabs.len(), 1);
            app.open_paths(std::slice::from_ref(&file), None, None, w, cx);
            app.new_untitled(None, w, cx);
        }));
        cx.run_until_parked();
        cx.update(|_, cx| assert_eq!(view.read(cx).active_tab().unwrap().path.as_ref(), Some(&file)));
    }

    #[gpui_kit::test]
    fn workspace_write_coalesces_merges_and_flushes_before_close(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("first");
        let other = dir.path().join("second");
        let path = dir.path().join("explorer.json");
        fs::create_dir_all(root.join("sub")).unwrap();
        fs::create_dir(&other).unwrap();
        let (view, cx) = open_workspace(cx, &root);
        crate::explorer_state::save_workspace(&path, dir.path(), true, vec![]).unwrap();
        let wait = cx.update(|w, cx| view.update(cx, |app, cx| {
            app.explorer_state_path = Some(path.clone());
            app.persist_explorer_state(cx);
            app.queue_workspace_write(super::WorkspaceWrite::Tree {
                path: path.clone(), root: other.clone(), collapsed: false, dirs: vec!["nested".into()],
            }, cx);
            app.explorer.rows[0].kind = super::FileKind::Folder { expanded: true };
            app.explorer.collapsed = true;
            app.persist_explorer_state(cx);
            assert_eq!(app.workspace_writes.len(), 2);
            assert!(app.explorer_state.workspace_for(&root).unwrap().collapsed);
            assert!(crate::explorer_state::load_from(&path).unwrap().workspace_for(&root).is_none());
            app.request_close_window(w, cx);
            app.request_close_window(w, cx);
            assert!(app.confirming_unsaved);
            app.workspace_saving.clone().unwrap()
        }));
        assert_eq!(cx.windows().len(), 1);
        cx.run_until_parked();
        assert!(cx.windows().is_empty());
        assert!(wait.is_closed());
        let saved = crate::explorer_state::load_from(&path).unwrap();
        assert_eq!(saved.valid_last_workspace().as_ref(), Some(&root));
        assert_eq!(saved.workspace_for(&root).unwrap().expanded_dirs, ["sub"]);
        assert!(saved.workspace_for(&root).unwrap().collapsed);
        assert_eq!(saved.workspace_for(&other).unwrap().expanded_dirs, ["nested"]);
        assert!(saved.workspace_for(dir.path()).unwrap().collapsed);
        cx.cx.read(|cx| {
            let app = view.read(cx);
            assert!(app.workspace_saving.is_none() && app.workspace_writes.is_empty());
            assert_eq!(app.explorer_state, saved);
        });
    }

    #[gpui_kit::test]
    fn workspace_write_surfaces_recovery_and_refuses_corrupt_copies(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("explorer.json");
        let backup = crate::projects::backup_path(&path);
        let (view, cx) = open_workspace(cx, dir.path());
        fs::write(&backup, "{}").unwrap();
        for broken in [false, true] {
            fs::write(&path, "{corrupt").unwrap();
            if broken { fs::write(&backup, "{old").unwrap(); }
            cx.update(|_, cx| view.update(cx, |app, cx| {
                app.explorer_state_path = Some(path.clone());
                app.persist_explorer_state(cx);
            }));
            cx.run_until_parked();
            cx.update(|_, cx| {
                let app = view.read(cx);
                assert!(app.workspace_saving.is_none());
                let message = if broken { "保存资源管理器状态失败" } else { "explorer.json 文件损坏" };
                assert!(app.log_lines.iter().any(|l| l.text.contains(message)));
            });
        }
        assert_eq!(fs::read_to_string(&path).unwrap(), "{corrupt");
        assert_eq!(fs::read_to_string(&backup).unwrap(), "{old");
    }

    #[gpui_kit::test]
    fn workspace_write_switch_waits_and_only_latest_project_can_open(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a");
        let b = dir.path().join("b");
        let c = dir.path().join("c");
        for root in [&a, &b, &c] { fs::create_dir(root).unwrap(); }
        let (view, cx) = open_workspace(cx, &a);
        let (done, wait) = async_channel::bounded(1);
        cx.update(|w, cx| view.update(cx, |app, cx| {
            app.workspace_saving = Some(wait);
            app.open_project_path(&b.to_string_lossy(), w, cx);
            app.open_project_path(&c.to_string_lossy(), w, cx);
        }));
        cx.run_until_parked();
        cx.update(|_, cx| view.update(cx, |app, _| {
            assert_eq!(app.workspace_dir, a);
            assert_eq!(app.workspace_epoch, 0);
            app.workspace_saving = None;
        }));
        drop(done);
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(view.read(cx).workspace_dir, c);
            assert_eq!(view.read(cx).workspace_epoch, 1);
        });
    }

    #[gpui_kit::test]
    fn finish_exit_waits_for_next_batch_and_rechecks_update_path(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let first = dir.path().join("old.exe");
        let second = dir.path().join("changed.exe");
        let (done, wait) = async_channel::bounded(1);
        let (done_again, wait_again) = async_channel::bounded(1);
        cx.update(|w, cx| view.update(cx, |app, cx| {
            app.workspace_saving = Some(wait);
            app.update_status = super::UpdateStatus::ReadyToRestart {
                release: mock_update_release(), staged_exe: first.clone(),
            };
            app.restart_and_apply_update(first, w, cx);
            assert!(app.confirming_unsaved);
            app.workspace_saving = Some(wait_again);
            app.update_status = super::UpdateStatus::ReadyToRestart {
                release: mock_update_release(), staged_exe: second.clone(),
            };
        }));
        drop(done);
        cx.run_until_parked();
        cx.update(|_, cx| view.update(cx, |app, _| {
            assert!(app.confirming_unsaved);
            app.workspace_saving = None;
        }));
        drop(done_again);
        cx.run_until_parked();
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert!(!app.confirming_unsaved);
            assert!(matches!(&app.update_status, super::UpdateStatus::ReadyToRestart { staged_exe, .. }
                if staged_exe == &second));
        });
    }

    #[gpui_kit::test]
    fn finish_exit_rechecks_edits_and_file_operations_after_wait(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        edit_active(&view, cx, "first");
        for busy in [false, true] {
            let (done, wait) = async_channel::bounded(1);
            cx.update(|w, cx| view.update(cx, |app, cx| {
                app.workspace_saving = Some(wait);
                app.request_close_window(w, cx);
            }));
            cx.simulate_prompt_answer("不保存");
            cx.run_until_parked();
            if !busy { edit_active(&view, cx, "latest"); }
            cx.update(|_, cx| view.update(cx, |app, _| {
                assert!(app.confirming_unsaved);
                app.workspace_saving = None;
                app.explorer_paths_busy = busy;
            }));
            drop(done);
            cx.run_until_parked();
            cx.update(|_, cx| {
                let app = view.read(cx);
                assert!(!app.confirming_unsaved);
                assert!(app.status_detail.contains("已取消退出"));
                let tab = app.active_tab().unwrap();
                assert!(tab.dirty);
                assert_eq!(tab.editor().unwrap().read(cx).value().as_str(), "latest");
            });
        }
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
                truncated: false,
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
                formatted_columns: vec![None; col_count],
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
                super::TabContent::Diff(dv) => dv.read(cx).pending_seq.unwrap(),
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
                truncated: false,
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
                formatted_columns: vec![None; 30],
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
                super::TabContent::Diff(dv) => dv.read(cx).pending_seq.unwrap(),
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
            truncated: false,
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
            formatted_columns: vec![None, None],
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

    fn mock_update_release() -> crate::updater::ReleaseInfo {
        crate::updater::ReleaseInfo {
            tag_name: "v9.9.9".into(),
            version: "9.9.9".into(),
            name: "SAS IDE v9.9.9".into(),
            body: "- 新增自动更新功能\n- 优化 diff 表格滚动条".into(),
            html_url: "https://github.com/fzxbl237/saside/releases/tag/v9.9.9".into(),
            published_at: "2026-12-28T00:00:00Z".into(),
            asset_name: "saside-v9.9.9-windows-x64.zip".into(),
            download_url: "https://example.com/saside-v9.9.9-windows-x64.zip".into(),
            asset_size: Some(12 * 1024 * 1024),
        }
    }

    #[gpui_kit::test]
    fn update_modal_and_status_bar_reflect_states_and_toggle_auto_check(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let mock_release = mock_update_release();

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
            Ok(Command::Submit { code, debug: false, .. }) => {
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

        // 4. Windows 实际发送的 ctrl-?（Shift+/）也应能取消注释
        cx.update(|w, cx| {
            editor.update(cx, |state, cx| {
                state.set_value("/* a = 1; */\n", w, cx);
                state.set_selected_range(0..0, cx);
            });
        });
        cx.simulate_keystrokes("ctrl-?");
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(editor.read(cx).value().as_str(), "a = 1;\n");
        });
    }

    #[gpui_kit::test]
    fn editor_case_transform_shortcuts_convert_selection_and_support_undo(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let initial = "Data Work.MyTable;\n  Set SasHelp.Class;\nRun;\n";
        fs::write(dir.path().join("case.sas"), initial).unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let editor = cx.update(|w, cx| {
            let editor = view.read(cx).active_tab().unwrap().editor().unwrap().clone();
            editor.update(cx, |state, cx| {
                state.focus(w, cx);
                state.set_selected_range(0..0, cx);
            });
            editor
        });

        // 无选区时 Ctrl+Shift+U / Ctrl+Shift+L 不应改动内容
        cx.simulate_keystrokes("ctrl-shift-u");
        cx.simulate_keystrokes("ctrl-shift-l");
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(editor.read(cx).value().as_str(), initial);
            assert!(!view.read(cx).active_tab().unwrap().dirty);
        });

        // 选中 "Work.MyTable" -> 大写 -> 小写（保留选区），并支持逐步撤销
        let start = initial.find("Work.MyTable").unwrap();
        let end = start + "Work.MyTable".len();
        cx.update(|_, cx| {
            editor.update(cx, |state, cx| state.set_selected_range(start..end, cx));
        });
        cx.simulate_keystrokes("ctrl-shift-u");
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(
                editor.read(cx).value().as_str(),
                "Data WORK.MYTABLE;\n  Set SasHelp.Class;\nRun;\n"
            );
            assert!(view.read(cx).active_tab().unwrap().dirty);
            assert_eq!(editor.read(cx).selected_text().to_string(), "WORK.MYTABLE");
        });

        cx.simulate_keystrokes("ctrl-shift-l");
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(
                editor.read(cx).value().as_str(),
                "Data work.mytable;\n  Set SasHelp.Class;\nRun;\n"
            );
            assert_eq!(editor.read(cx).selected_text().to_string(), "work.mytable");
        });

        // 已经为小写时再次按下应为 no-op
        cx.simulate_keystrokes("ctrl-shift-l");
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(
                editor.read(cx).value().as_str(),
                "Data work.mytable;\n  Set SasHelp.Class;\nRun;\n"
            );
        });

        // 逐步撤销
        cx.simulate_keystrokes("ctrl-z");
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(
                editor.read(cx).value().as_str(),
                "Data WORK.MYTABLE;\n  Set SasHelp.Class;\nRun;\n"
            );
        });
        cx.simulate_keystrokes("ctrl-z");
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(editor.read(cx).value().as_str(), initial);
        });

        // 混合中文与 ASCII 文本转换
        let mixed = "/* 测试 AbC */\n";
        cx.update(|w, cx| {
            editor.update(cx, |state, cx| {
                state.set_value(mixed, w, cx);
                state.set_selected_range(0..mixed.len() - 1, cx);
            });
        });
        cx.simulate_keystrokes("ctrl-shift-u");
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(editor.read(cx).value().as_str(), "/* 测试 ABC */\n");
        });
        cx.simulate_keystrokes("ctrl-shift-l");
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(editor.read(cx).value().as_str(), "/* 测试 abc */\n");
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
                libraries: None,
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

        // 7. 非片段词按 Tab 插入真实制表符 \t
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
            assert_eq!(editor.read(cx).value().as_ref(), "hello\t");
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
        send_run(&rtf1, "NOTE: T1\n177 data t1_ds; run;\nWARNING: T1", "T1 LIST", "T1_DS");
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
            assert!(app.log_index.diagnostics.rows.is_empty() && app.log_index.source.is_none());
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
            let row = app.log_index.diagnostics.rows[0];
            assert_eq!(app.log_lines[row].text, "WARNING: T1");
            assert!(app.log_index.diagnostic_echo(&app.log_lines, row).is_some());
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
        cx.update(|w, cx| {
            view.update(cx, |app, cx| {
                let id = app.active_group().unwrap().tabs[0].nav_id;
                app.save_snapshot(id, Some(saved.clone()), "data u1; run;".into(), w, cx).detach();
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
                app.rewrite_moved_paths(&[(saved.clone(), renamed.clone())], cx);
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

    #[gpui_kit::test]
    fn explorer_clicking_excel_and_unreadable_files_opens_with_default_app(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let sas_path = root.join("main.sas");
        let xlsx_path = root.join("report.xlsx");
        let xls_path = root.join("legacy.xls");
        let bin_path = root.join("data.bin");
        let bad_utf8_path = root.join("bad_utf8.dat");
        fs::write(&sas_path, "run;").unwrap();
        fs::write(&xlsx_path, [b'P', b'K', 0x03, 0x04, 0x00]).unwrap();
        fs::write(&xls_path, "<?xml version=\"1.0\"?><Workbook/>").unwrap();
        fs::write(&bin_path, [0x01, 0x00, 0x02]).unwrap();
        fs::write(&bad_utf8_path, [0xff, 0xfe]).unwrap();

        let (view, cx) = open_workspace(cx, root);
        let row_of = |cx: &mut VisualTestContext, target: &Path| {
            cx.update(|_, cx| {
                view.read(cx)
                    .explorer
                    .rows
                    .iter()
                    .position(|r| r.path == target)
                    .unwrap()
            })
        };

        for path in [&xlsx_path, &xls_path, &bin_path, &bad_utf8_path] {
            let row = row_of(cx, path);
            cx.update(|w, cx| w.click(("file-row", row), cx));
            cx.run_until_parked();
        }

        cx.update(|w, cx| {
            let app = view.read(cx);
            assert_eq!(
                app.last_default_opened_paths,
                vec![xlsx_path, xls_path, bin_path, bad_utf8_path]
            );
            assert_eq!(app.active_group().unwrap().tabs.len(), 1);
            assert_eq!(app.active_tab().unwrap().path.as_ref(), Some(&sas_path));
            assert!(
                !app.log_lines.iter().any(|l| l.text.contains("无法读取")),
                "should not log read error for default-app fallback"
            );
            assert!(app.explorer_focus.is_focused(w));
        });
    }

    #[gpui_kit::test]
    fn explorer_copy_paste_file_creates_duplicate_and_refreshes_tree(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("ws");
        let sub = root.join("sub");
        let hello = sub.join("hello.sas");
        fs::create_dir_all(&sub).unwrap();
        fs::write(&hello, "data a; run;").unwrap();

        let (view, cx) = open_workspace(cx, &root);
        cx.update(|w, cx| w.click(("folder-row", 0usize), cx));
        cx.run_until_parked();

        // 1. 单击文件 -> Ctrl+C -> Ctrl+V 创建副本并刷新显示
        let hello_row = cx.update(|_, cx| {
            view.read(cx)
                .explorer
                .rows
                .iter()
                .position(|r| r.path == hello)
                .unwrap()
        });
        cx.update(|w, cx| w.click(("file-row", hello_row), cx));
        cx.run_until_parked();
        press(cx, "ctrl-c");
        cx.run_until_parked();
        press(cx, "ctrl-v");
        cx.run_until_parked();

        let copy1 = sub.join("hello copy.sas");
        assert_eq!(fs::read_to_string(&copy1).unwrap(), "data a; run;");
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert!(app.explorer.rows.iter().any(|r| r.path == copy1));
            assert_eq!(app.explorer.focused.as_ref(), Some(&copy1));
            assert!(app.explorer.selected.contains(&copy1));
        });

        // 2. 右键文件“复制”(6) -> 右键文件“粘贴”(7) 创建第二份副本并刷新显示
        cx.update(|w, cx| w.right_click(("file-row", hello_row), cx));
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            w.within("popup-menu").click(6usize, cx);
        });
        cx.run_until_parked();
        cx.update(|w, cx| w.right_click(("file-row", hello_row), cx));
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            w.within("popup-menu").click(7usize, cx);
        });
        cx.run_until_parked();

        let copy2 = sub.join("hello copy 2.sas");
        assert_eq!(fs::read_to_string(&copy2).unwrap(), "data a; run;");
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert!(app.explorer.rows.iter().any(|r| r.path == copy2));
            assert_eq!(app.explorer.focused.as_ref(), Some(&copy2));
            assert!(app.explorer.selected.contains(&copy2));
        });

        // 3. 右键文件“复制”(6) -> 直接按 Ctrl+V 创建第三份副本并刷新显示
        cx.update(|w, cx| w.right_click(("file-row", hello_row), cx));
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            w.within("popup-menu").click(6usize, cx);
        });
        cx.run_until_parked();
        press(cx, "ctrl-v");
        cx.run_until_parked();

        let copy3 = sub.join("hello copy 3.sas");
        assert_eq!(fs::read_to_string(&copy3).unwrap(), "data a; run;");
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert!(app.explorer.rows.iter().any(|r| r.path == copy3));
            assert_eq!(app.explorer.focused.as_ref(), Some(&copy3));
            assert!(app.explorer.selected.contains(&copy3));
        });
    }

    #[gpui_kit::test]
    fn dataset_filter_input_submits_where_shows_errors_clears_and_preserves_on_refresh(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (commands, events) = mock_iom(&view, cx);

        let info = DatasetInfo {
            lib: "WORK".into(),
            name: "CLASS".into(),
            nobs: 19,
            nvar: 5,
            ..Default::default()
        };
        let init_seq = cx.update(|w, cx| {
            view.update(cx, |app, cx| {
                app.open_dataset(info.clone(), w, cx);
                let super::TabContent::Dataset {
                    filter_request_seq, ..
                } = &app.active_tab().unwrap().content
                else {
                    panic!("expected Dataset tab");
                };
                *filter_request_seq
            })
        });
        assert!(matches!(
            commands.try_recv(),
            Ok(Command::LoadDataset { lib, name, filter: None, request_seq, .. })
                if lib == "WORK" && name == "CLASS" && request_seq == init_seq
        ));

        // 初始数据加载
        events
            .try_send(EngineEvent::DatasetLoaded {
                lib: "WORK".into(),
                name: "CLASS".into(),
                filter: None,
                request_seq: init_seq,
                result: Ok(super::DatasetPayload {
                    columns: vec!["Name".into(), "Sex".into(), "Age".into()],
                    rows: vec![
                        vec!["Alice".into(), "F".into(), "13".into()],
                        vec!["Bob".into(), "M".into(), "12".into()],
                        vec!["Carol".into(), "F".into(), "14".into()],
                        vec!["Jane".into(), "F".into(), "12".into()],
                    ],
                    truncated: false,
                }),
            })
            .unwrap();
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            assert!(w.try_find("dataset-filter-input").is_some());
            assert!(w.try_find("dataset-filter-badge").is_none());
            assert!(w.try_find("dataset-filter-error").is_none());
            assert!(w.try_find("dataset-filter-clear").is_none());
        });

        // 输入 SAS 筛选条件并回车应用
        let filter_input = cx.update(|_, cx| {
            let super::TabContent::Dataset { filter_input, .. } =
                &view.read(cx).active_tab().unwrap().content
            else {
                panic!("expected Dataset tab");
            };
            filter_input.clone()
        });
        cx.update(|w, cx| {
            filter_input.update(cx, |state, cx| {
                state.focus(w, cx);
                state.set_value("sex = 'F' and age > 12", w, cx);
            });
            w.render_frame(cx);
        });
        press(cx, "enter");
        cx.run_until_parked();

        let flt_seq = match commands.try_recv() {
            Ok(Command::LoadDataset {
                lib,
                name,
                filter,
                request_seq,
                ..
            }) => {
                assert_eq!(lib, "WORK");
                assert_eq!(name, "CLASS");
                assert_eq!(filter.as_deref(), Some("sex = 'F' and age > 12"));
                request_seq
            }
            other => panic!("expected filtered LoadDataset, got {:?}", other.is_ok()),
        };

        events
            .try_send(EngineEvent::DatasetLoaded {
                lib: "WORK".into(),
                name: "CLASS".into(),
                filter: Some("sex = 'F' and age > 12".into()),
                request_seq: flt_seq,
                result: Ok(super::DatasetPayload {
                    columns: vec!["Name".into(), "Sex".into(), "Age".into()],
                    rows: vec![
                        vec!["Alice".into(), "F".into(), "13".into()],
                        vec!["Carol".into(), "F".into(), "14".into()],
                    ],
                    truncated: false,
                }),
            })
            .unwrap();
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            assert!(w.try_find("dataset-filter-badge").is_some());
            assert!(w.try_find("dataset-filter-clear").is_some());
            assert!(w.try_find("dataset-filter-error").is_none());
            let super::TabContent::Dataset {
                table,
                applied_filter,
                ..
            } = &view.read(cx).active_tab().unwrap().content
            else {
                panic!();
            };
            assert_eq!(applied_filter.as_deref(), Some("sex = 'F' and age > 12"));
            assert_eq!(table.read(cx).delegate().rows.len(), 2);
        });

        // 输入错误筛选条件：保留现有筛选表格并展示内联错误条
        cx.update(|w, cx| {
            filter_input.update(cx, |state, cx| {
                state.focus(w, cx);
                state.set_value("bad_var = 1", w, cx);
            });
            w.render_frame(cx);
            w.click("dataset-filter-apply", cx);
        });
        cx.run_until_parked();
        let bad_seq = match commands.try_recv() {
            Ok(Command::LoadDataset {
                filter,
                request_seq,
                ..
            }) => {
                assert_eq!(filter.as_deref(), Some("bad_var = 1"));
                request_seq
            }
            other => panic!("expected bad LoadDataset, got {:?}", other.is_ok()),
        };
        events
            .try_send(EngineEvent::DatasetLoaded {
                lib: "WORK".into(),
                name: "CLASS".into(),
                filter: Some("bad_var = 1".into()),
                request_seq: bad_seq,
                result: Err("筛选条件执行失败：ERROR: Variable BAD_VAR is not on file.".into()),
            })
            .unwrap();
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            assert!(w.try_find("dataset-filter-error").is_some());
            let super::TabContent::Dataset {
                table,
                applied_filter,
                ..
            } = &view.read(cx).active_tab().unwrap().content
            else {
                panic!();
            };
            assert_eq!(applied_filter.as_deref(), Some("sex = 'F' and age > 12"));
            assert_eq!(table.read(cx).delegate().rows.len(), 2);
        });

        // 数据集更新后自动重跑时保留已应用的筛选条件
        events
            .try_send(EngineEvent::RunFinished {
                log: String::new(),
                listing: String::new(),
                elapsed: std::time::Duration::from_millis(10),
                datasets: Ok(vec![DatasetInfo {
                    updated: true,
                    ..info.clone()
                }]),
                libraries: Ok(vec![]),
            })
            .unwrap();
        cx.run_until_parked();
        assert!(matches!(
            commands.try_recv(),
            Ok(Command::LoadDataset { lib, name, filter, .. })
                if lib == "WORK" && name == "CLASS" && filter.as_deref() == Some("sex = 'F' and age > 12")
        ));

        // 点击清除按钮恢复全部数据
        cx.update(|w, cx| {
            w.render_frame(cx);
            w.click("dataset-filter-clear", cx);
        });
        cx.run_until_parked();
        assert_eq!(
            cx.update(|_, cx| filter_input.read(cx).value().to_string()),
            ""
        );
        assert!(matches!(
            commands.try_recv(),
            Ok(Command::LoadDataset { lib, name, filter: None, .. })
                if lib == "WORK" && name == "CLASS"
        ));
        cx.update(|w, cx| {
            w.render_frame(cx);
            assert!(w.try_find("dataset-filter-error").is_none());
        });
    }

    #[gpui_kit::test]
    fn large_editor_tail_input_macro_jump_and_save_exact_bytes(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("large.sas");
        let source = "data work.x; x='中文'; run;\r\n".repeat(40000);
        let tail = "%macro unique_tail; %put 末尾; %mend; %unique_tail;";
        let bom = "\u{feff}";
        fs::write(&path, format!("{bom}{source}")).unwrap();
        let (view, cx) = open_workspace(cx, root.path());
        cx.update(|w, cx| view.update(cx, |app, cx| app.open_path(path.clone(), w, cx)));
        cx.run_until_parked();
        let editor = cx.update(|w, cx| {
            let editor = view.read(cx).active_tab().unwrap().editor().unwrap().clone();
            editor.update(cx, |state, cx| {
                assert!(state.text() == source.as_str());
                state.set_selected_range(source.len()..source.len(), cx);
                state.focus(w, cx);
            });
            editor
        });
        cx.simulate_input(tail);
        cx.run_until_parked();
        let offset = source.len() + tail.len() - 1;
        cx.update(|w, cx| {
            assert!(view.read(cx).active_tab().unwrap().dirty);
            assert!(editor.read(cx).text() == format!("{source}{tail}").as_str());
            editor.update(cx, |s, cx| s.set_selected_range(offset..offset, cx));
            view.update(cx, |app, cx| app.go_to_macro_definition(w, cx));
            editor.update(cx, |s, cx| s.set_selected_range(0..0, cx));
        });
        cx.run_until_parked();
        cx.update(|w, cx| {
            assert_eq!(editor.read(cx).selected_range(), 0..0);
            editor.update(cx, |s, cx| s.set_selected_range(offset..offset, cx));
            view.update(cx, |app, cx| app.go_to_macro_definition(w, cx));
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let start = source.len() + tail.find("unique_tail").unwrap();
            assert_eq!(editor.read(cx).selected_range(), start..start + "unique_tail".len());
        });
        press(cx, "ctrl-s");
        cx.run_until_parked();
        assert!(fs::read(&path).unwrap() == format!("{bom}{source}{tail}").as_bytes());
        cx.update(|w, cx| view.update(cx, |app, cx| {
            let tab = app.active_tab().unwrap();
            assert!(!tab.dirty);
            app.close_confirmed_tab(tab.nav_id, w, cx);
            app.open_path(path.clone(), w, cx);
        }));
        cx.run_until_parked();
        cx.update(|_, cx| {
            let reopened = view.read(cx).active_tab().unwrap().editor().unwrap();
            assert_ne!(editor.entity_id(), reopened.entity_id());
            assert!(reopened.read(cx).text() == format!("{source}{tail}").as_str());
        });
    }

    #[gpui_kit::test]
    fn macro_nav_same_file_and_back(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let main_path = dir.path().join("main.sas");
        let code = "%macro helper(x=1);\n    %put &x;\n%mend;\n\n%helper(x=2);\n";
        fs::write(&main_path, code).unwrap();

        let (view, cx) = open_workspace(cx, dir.path());
        cx.update(|w, cx| {
            view.update(cx, |app, cx| app.open_path(main_path.clone(), w, cx));
        });
        cx.run_until_parked();

        let call_offset = code.find("%helper").unwrap() + 3;
        let def_start = code.find("helper(x=1)").unwrap();
        let def_end = def_start + "helper".len();

        cx.update(|w, cx| {
            let editor = view.read(cx).active_tab().unwrap().editor().unwrap().clone();
            editor.update(cx, |state, cx| {
                state.set_selected_range(call_offset..call_offset, cx);
                state.focus(w, cx);
            });
            view.update(cx, |app, cx| app.go_to_macro_definition(w, cx));
        });
        cx.run_until_parked();

        cx.update(|_, cx| {
            let editor = view.read(cx).active_tab().unwrap().editor().unwrap();
            assert_eq!(editor.read(cx).selected_range(), def_start..def_end);
        });

        cx.update(|w, cx| {
            view.update(cx, |app, cx| app.navigate_back(w, cx));
        });
        cx.run_until_parked();

        cx.update(|_, cx| {
            let editor = view.read(cx).active_tab().unwrap().editor().unwrap();
            assert_eq!(editor.read(cx).cursor(), call_offset);
        });
    }

    #[gpui_kit::test]
    fn macro_nav_cross_file_and_back(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let mac_dir = dir.path().join("macros");
        fs::create_dir_all(&mac_dir).unwrap();
        let main_path = dir.path().join("main.sas");
        let mac_path = mac_dir.join("m_chklog.sas");
        let main_code = "%m_chklog(pgm_type=Tables, pgm_name=T1);\n";
        let mac_code = "/* 检查日志 */\n%macro m_chklog(pgm_type=, pgm_name=);\n%mend;\n";
        fs::write(&main_path, main_code).unwrap();
        fs::write(&mac_path, mac_code).unwrap();

        let (view, cx) = open_workspace(cx, dir.path());
        cx.update(|w, cx| {
            view.update(cx, |app, cx| app.open_path(main_path.clone(), w, cx));
        });
        cx.run_until_parked();

        let call_offset = main_code.find("%m_chklog").unwrap() + 4;
        let def_start = mac_code.find("m_chklog").unwrap();
        let def_end = def_start + "m_chklog".len();

        cx.update(|w, cx| {
            let editor = view.read(cx).active_tab().unwrap().editor().unwrap().clone();
            editor.update(cx, |state, cx| {
                state.set_selected_range(call_offset..call_offset, cx);
                state.focus(w, cx);
            });
            view.update(cx, |app, cx| app.go_to_macro_definition(w, cx));
        });
        cx.run_until_parked();

        cx.update(|_, cx| {
            let tab = view.read(cx).active_tab().unwrap();
            assert_eq!(tab.path.as_deref(), Some(mac_path.as_path()));
            let editor = tab.editor().unwrap();
            assert_eq!(editor.read(cx).selected_range(), def_start..def_end);
        });

        cx.update(|w, cx| {
            view.update(cx, |app, cx| app.navigate_back(w, cx));
        });
        cx.run_until_parked();

        cx.update(|_, cx| {
            let tab = view.read(cx).active_tab().unwrap();
            assert_eq!(tab.path.as_deref(), Some(main_path.as_path()));
            assert_eq!(tab.editor().unwrap().read(cx).cursor(), call_offset);
        });
    }

    #[gpui_kit::test]
    fn macro_nav_external_sasautos_and_provider_link(cx: &mut TestAppContext) {
        let ws = tempfile::tempdir().unwrap();
        let ext = tempfile::tempdir().unwrap();
        let main_path = ws.path().join("caller.sas");
        let ext_mac = ext.path().join("m_global.sas");
        let main_code = "%m_global(x=42);\n";
        let ext_code = "%macro m_global(x=);\n%mend;\n";
        fs::write(&main_path, main_code).unwrap();
        fs::write(&ext_mac, ext_code).unwrap();

        let (engine, _commands, events) = EngineHandle::channels();
        let (view, cx) = open_workspace(cx, ws.path());
        cx.update(|w, cx| {
            view.update(cx, |app, cx| {
                app.engine = engine;
                app.spawn_engine_listener(w, cx);
                app.open_path(main_path.clone(), w, cx);
            });
        });
        cx.run_until_parked();

        events
            .try_send(EngineEvent::SasautosLoaded(Ok(
                crate::sas::engine::SasautosInfo {
                    dirs: vec![ext.path().display().to_string()],
                    remote_files: std::collections::HashMap::new(),
                },
            )))
            .unwrap();
        cx.run_until_parked();

        // 验证 LSP DefinitionProvider 返回正确的 origin_selection_range（含 % 前缀）
        let call_offset = main_code.find("%m_global").unwrap() + 3;
        let out = std::sync::Arc::new(std::sync::Mutex::new(None));
        let out_slot = out.clone();
        cx.update(|w, cx| {
            let editor = view.read(cx).active_tab().unwrap().editor().unwrap().clone();
            let (provider, text) = {
                let state = editor.read(cx);
                (
                    state.lsp().definition_provider.clone().unwrap(),
                    state.text().clone(),
                )
            };
            let task = provider.definitions(&text, call_offset, w, cx);
            cx.spawn(async move |_| {
                *out_slot.lock().unwrap() = Some(task.await.unwrap());
            })
            .detach();
        });
        cx.run_until_parked();
        let links = out.lock().unwrap().take().unwrap();
        assert_eq!(links.len(), 1);
        let origin = links[0].origin_selection_range.unwrap();
        assert_eq!(origin.start.line, 0);
        assert_eq!(origin.start.character, 0);
        assert_eq!(origin.end.character, "%m_global".len() as u32);
        assert_eq!(
            crate::macro_nav::parse_nav_uri(&links[0].target_uri),
            Some(crate::macro_nav::NavUriTarget::LocalFile(ext_mac.clone()))
        );

        // 通过 GoToMacroDefinition 打开外部源目录文件
        cx.update(|w, cx| {
            let editor = view.read(cx).active_tab().unwrap().editor().unwrap().clone();
            editor.update(cx, |state, cx| {
                state.set_selected_range(call_offset..call_offset, cx);
                state.focus(w, cx);
            });
            view.update(cx, |app, cx| app.go_to_macro_definition(w, cx));
        });
        cx.run_until_parked();

        cx.update(|_, cx| {
            let tab = view.read(cx).active_tab().unwrap();
            assert_eq!(tab.path.as_deref(), Some(ext_mac.as_path()));
            let def_start = ext_code.find("m_global").unwrap();
            assert_eq!(
                tab.editor().unwrap().read(cx).selected_range(),
                def_start..def_start + "m_global".len()
            );
        });
    }

    #[gpui_kit::test]
    fn macro_nav_local_load_rechecks_cursor_and_history_before_open(cx: &mut TestAppContext) {
        let ws = tempfile::tempdir().unwrap();
        let path = ws.path().join("helper.sas");
        let (view, cx) = open_workspace(cx, ws.path());
        // 启动会自动打开首个 SAS 文件；在这之后才创建尚未打开的跳转目标。
        fs::write(&path, "%macro helper; %mend;").unwrap();
        cx.update(|w, cx| view.update(cx, |app, cx| app.new_untitled(Some("%helper;"), w, cx)));
        for action in ["move", "back", "missing", "switch"] {
            cx.update(|w, cx| view.update(cx, |app, cx| {
                let editor = app.active_tab().unwrap().editor().unwrap().clone();
                editor.update(cx, |s, cx| s.set_selected_range(2..2, cx));
                let jump = app.begin_macro_jump(cx).unwrap();
                let file = if action == "missing" { ws.path().join("gone.sas") } else { path.clone() };
                app.navigate_macro_target(jump, crate::macro_nav::NavUriTarget::LocalFile(file),
                    Default::default(), "stale".into(), w, cx);
                match action {
                    "move" => editor.update(cx, |s, cx| s.set_selected_range(1..1, cx)),
                    "back" => app.navigate_back(w, cx),
                    "switch" => app.new_untitled(None, w, cx),
                    _ => {}
                }
            }));
            cx.run_until_parked();
            cx.update(|_, cx| {
                let app = view.read(cx);
                assert!(app.nav_back_stack.is_empty());
                assert!(app.groups.iter().flat_map(|g| &g.tabs).all(|tab| tab.path.is_none()));
                assert_ne!(app.status_detail, "stale");
            });
        }
    }

    #[gpui_kit::test]
    fn macro_nav_remote_rechecks_source_before_and_after_parsing(cx: &mut TestAppContext) {
        let ws = tempfile::tempdir().unwrap();
        let (view, cx) = open_workspace(cx, ws.path());
        let (commands, _events) = mock_iom(&view, cx);
        let path = "/sas/auto/helper.sas";
        let editor = cx.update(|w, cx| view.update(cx, |app, cx| {
            app.new_untitled(Some("%helper;"), w, cx);
            app.macro_nav.write().unwrap().set_iom_sasautos(Vec::new(),
                [("helper".into(), vec![path.into()])].into());
            app.active_tab().unwrap().editor().unwrap().clone()
        }));
        let fetch = |cx: &mut VisualTestContext| {
            cx.update(|w, cx| {
                editor.update(cx, |s, cx| s.set_selected_range(3..3, cx));
                view.update(cx, |app, cx| app.go_to_macro_definition(w, cx));
            });
            cx.run_until_parked();
            let Command::FetchRemoteMacroSource { seq, .. } = commands.try_recv().unwrap() else { panic!() };
            seq
        };
        let event = |seq| EngineEvent::RemoteMacroFetched {
            seq, macro_name: "helper".into(), remote_path: path.into(),
            result: Ok("%macro helper; %mend;".into()),
        };
        let old = fetch(cx);
        edit_active(&view, cx, "%helper; /* changed */");
        cx.update(|w, cx| {
            editor.update(cx, |s, cx| s.set_selected_range(3..3, cx));
            view.update(cx, |app, cx| app.on_engine_event(event(old), w, cx));
        });
        cx.run_until_parked();
        let first = fetch(cx);
        let second = fetch(cx);
        cx.update(|w, cx| view.update(cx, |app, cx| {
            app.on_engine_event(event(first), w, cx);
            assert_eq!(app.macro_fetch.as_ref().unwrap().seq, second);
            app.on_engine_event(event(second), w, cx);
            editor.update(cx, |s, cx| s.set_selected_range(0..0, cx));
        }));
        cx.run_until_parked();
        let third = fetch(cx);
        cx.update(|w, cx| view.update(cx, |app, cx| {
            assert!(app.nav_back_stack.is_empty());
            assert!(app.find_tab_by_remote_source(path).is_none());
            app.on_engine_event(event(third), w, cx);
        }));
        cx.run_until_parked();
        edit_active(&view, cx, "/* removed */");
        cx.update(|w, cx| view.update(cx, |app, cx| {
            app.navigate_back(w, cx);
            app.go_to_macro_definition(w, cx);
        }));
        cx.run_until_parked();
        assert!(commands.try_recv().is_err());
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert!(app.nav_back_stack.is_empty());
            assert!(app.status_detail.contains("未找到宏"));
            let (gid, ti) = app.find_tab_by_remote_source(path).unwrap();
            let tab = &app.groups[app.group_index(gid).unwrap()].tabs[ti];
            assert!(tab.dirty && tab.editor().unwrap().read(cx).text() == "/* removed */");
        });
    }

    #[gpui_kit::test]
    fn macro_nav_remote_sasautos_fetch_and_tab_reuse(cx: &mut TestAppContext) {
        let ws = tempfile::tempdir().unwrap();
        let main_path = ws.path().join("run.sas");
        let main_code = "%m_remote(a=1);\n";
        fs::write(&main_path, main_code).unwrap();

        let (engine, commands, events) = EngineHandle::channels();
        let (view, cx) = open_workspace(cx, ws.path());
        cx.update(|w, cx| {
            view.update(cx, |app, cx| {
                app.engine = engine;
                app.spawn_engine_listener(w, cx);
                app.open_path(main_path.clone(), w, cx);
            });
        });
        cx.run_until_parked();

        let remote_path = "/opt/sas/autocall/m_remote.sas".to_string();
        let mut remote_files = std::collections::HashMap::new();
        remote_files.insert("m_remote".to_string(), vec![remote_path.clone()]);
        events
            .try_send(EngineEvent::SasautosLoaded(Ok(
                crate::sas::engine::SasautosInfo {
                    dirs: vec!["/opt/sas/autocall".to_string()],
                    remote_files,
                },
            )))
            .unwrap();
        cx.run_until_parked();

        cx.update(|w, cx| {
            let editor = view.read(cx).active_tab().unwrap().editor().unwrap().clone();
            editor.update(cx, |state, cx| {
                state.set_selected_range(3..3, cx);
                state.focus(w, cx);
            });
            view.update(cx, |app, cx| app.go_to_macro_definition(w, cx));
        });
        cx.run_until_parked();

        let fetch_seq = match commands.try_recv() {
            Ok(Command::FetchRemoteMacroSource {
                seq,
                macro_name,
                remote_path: rp,
            }) => {
                assert_eq!(macro_name, "m_remote");
                assert_eq!(rp, remote_path);
                seq
            }
            other => panic!("expected FetchRemoteMacroSource, got {:?}", other.is_ok()),
        };

        let remote_src = "%macro m_remote(a=);\n%mend;\n".to_string();
        events
            .try_send(EngineEvent::RemoteMacroFetched {
                seq: fetch_seq,
                macro_name: "m_remote".to_string(),
                remote_path: remote_path.clone(),
                result: Ok(remote_src.clone()),
            })
            .unwrap();
        cx.run_until_parked();

        cx.update(|_, cx| {
            let app = view.read(cx);
            let tab = app.active_tab().unwrap();
            assert_eq!(tab.title, "m_remote.sas [远程]");
            assert_eq!(tab.remote_source.as_deref(), Some(remote_path.as_str()));
            let def_start = remote_src.find("m_remote").unwrap();
            assert_eq!(
                tab.editor().unwrap().read(cx).selected_range(),
                def_start..def_start + "m_remote".len()
            );
        });

        // 返回原文件并再次跳转，应复用已打开的远程标签页而不重复请求
        cx.update(|w, cx| {
            view.update(cx, |app, cx| app.navigate_back(w, cx));
        });
        cx.run_until_parked();
        cx.update(|w, cx| {
            view.update(cx, |app, cx| app.go_to_macro_definition(w, cx));
        });
        cx.run_until_parked();

        assert!(commands.try_recv().is_err(), "should reuse existing remote tab");
        cx.update(|_, cx| {
            let app = view.read(cx);
            let count = app
                .groups
                .iter()
                .flat_map(|g| &g.tabs)
                .filter(|t| t.remote_source.as_deref() == Some(remote_path.as_str()))
                .count();
            assert_eq!(count, 1);
            assert_eq!(
                app.active_tab().unwrap().remote_source.as_deref(),
                Some(remote_path.as_str())
            );
        });
    }

    #[gpui_kit::test]
    fn ctrl_space_opens_all_snippets_even_when_menu_already_open(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let main_path = dir.path().join("snippets_ctrl_space.sas");
        fs::write(&main_path, "").unwrap();

        let (view, cx) = open_workspace(cx, dir.path());
        cx.update(|w, cx| {
            view.update(cx, |app, cx| {
                let mut list = crate::snippets::default_snippets();
                list.push(crate::snippets::CodeSnippet {
                    trigger: "%custom_mac".into(),
                    description: "自定义宏".into(),
                    body: "%custom_mac();".into(),
                });
                list.push(crate::snippets::CodeSnippet {
                    trigger: "@hdr".into(),
                    description: "文件头".into(),
                    body: "/** header */".into(),
                });
                *app.snippets.write().unwrap() = list;
                app.open_path(main_path.clone(), w, cx);
            });
        });
        cx.run_until_parked();

        let expected_count = crate::snippets::default_snippets().len() + 2;

        // 空文件按 Ctrl+Space：顶部展示全部代码片段
        cx.update(|w, cx| {
            let editor = view.read(cx).active_tab().unwrap().editor().unwrap().clone();
            editor.update(cx, |state, cx| state.focus(w, cx));
            w.render_frame(cx);
            w.press("ctrl-space", cx);
        });
        cx.run_until_parked();

        cx.update(|_, cx| {
            let editor = view.read(cx).active_tab().unwrap().editor().unwrap();
            let menu = editor.read(cx).completion_menu_state();
            assert!(menu.open, "completion menu should open on Ctrl+Space");
            let top_snips: Vec<&str> = menu
                .items
                .iter()
                .take_while(|i| i.kind == Some(lsp_types::CompletionItemKind::SNIPPET))
                .map(|i| i.label.as_str())
                .collect();
            assert_eq!(top_snips.len(), expected_count);
            assert!(top_snips.contains(&"%custom_mac"));
            assert!(top_snips.contains(&"@hdr"));
            assert!(menu.items.len() > expected_count);
        });

        // 模拟自动补全弹窗已打开（无代码片段），在 `proc ` 后再次按 Ctrl+Space 应刷新并置顶全部片段
        cx.update(|w, cx| {
            let editor = view.read(cx).active_tab().unwrap().editor().unwrap().clone();
            editor.update(cx, |state, cx| {
                state.set_value("proc ".to_string(), w, cx);
                state.set_selected_range(5..5, cx);
                state.present_completion_items(
                    5,
                    "",
                    vec![lsp_types::CompletionItem {
                        label: "compare".into(),
                        kind: Some(lsp_types::CompletionItemKind::CLASS),
                        ..Default::default()
                    }],
                    cx,
                );
                state.focus(w, cx);
            });
            w.render_frame(cx);
            w.press("ctrl-space", cx);
        });
        cx.run_until_parked();

        cx.update(|_, cx| {
            let editor = view.read(cx).active_tab().unwrap().editor().unwrap();
            let menu = editor.read(cx).completion_menu_state();
            assert!(menu.open);
            let top_snips = menu
                .items
                .iter()
                .take_while(|i| i.kind == Some(lsp_types::CompletionItemKind::SNIPPET))
                .count();
            assert_eq!(top_snips, expected_count);
            assert!(
                menu.items
                    .iter()
                    .skip(expected_count)
                    .any(|i| i.label == "compare"),
                "PROC completion items should remain below snippets"
            );
        });
    }

    #[test]
    fn startup_iom_fallback_respects_env_override_and_saved_config() {
        let local_env = super::ConnectionConfig {
            host: "localhost".into(),
            protocol: 0,
            port: 0,
            user: String::new(),
            password: String::new(),
        };
        let remote_env =
            super::ConnectionConfig::iom("env-sas.example.com".into(), 8591, "u".into(), "p".into());
        let saved = crate::iom_config::IomConfig::new("saved-sas.example.com", 8591, "alice", "secret").unwrap();
        let empty = crate::iom_config::IomConfig::default();

        let fallback = super::startup_iom_fallback(&local_env, Some(&saved)).expect("should fall back");
        assert_eq!(fallback.host, "saved-sas.example.com");
        assert_eq!(fallback.protocol, 2);
        assert_eq!(fallback.port, 8591);
        assert_eq!(fallback.user, "alice");
        assert_eq!(fallback.password, "secret");

        assert!(super::startup_iom_fallback(&remote_env, Some(&saved)).is_none());
        assert!(super::startup_iom_fallback(&local_env, Some(&empty)).is_none());
        assert!(super::startup_iom_fallback(&local_env, None).is_none());
    }

    #[gpui_kit::test]
    fn startup_auto_connect_iom_transitions_on_success_and_failure(cx: &mut TestAppContext) {
        let ws = tempfile::tempdir().unwrap();
        let (engine, _commands, events) = EngineHandle::channels();
        let (view, cx) = open_workspace(cx, ws.path());
        cx.update(|w, cx| {
            view.update(cx, |app, cx| {
                app.auto_preload_catalog = false;
                app.engine = engine;
                app.spawn_engine_listener(w, cx);
            });
        });
        cx.run_until_parked();

        // 1. 本地 SAS 失败后自动发起 IOM 连接
        events
            .try_send(EngineEvent::AutoConnectingIom {
                host: "sas.corp.local".into(),
                port: 8591,
                local_error: "Class not registered\n详细信息".into(),
            })
            .unwrap();
        cx.run_until_parked();

        cx.update(|_, cx| {
            let app = view.read(cx);
            assert!(matches!(app.status, super::EngineStatus::Connecting));
            assert!(app.iom_connecting);
            assert!(app.status_detail.contains("sas.corp.local:8591"));
            assert!(app.log_lines.iter().any(|l| {
                l.kind == super::LogKind::Note
                    && l.text.contains("自动连接 IOM sas.corp.local:8591")
            }));
            assert!(!app.log_lines.iter().any(|l| l.kind == super::LogKind::IdeError));
        });

        // 2. 自动连接成功 -> Ready + 清除 iom_connecting + 加载逻辑库
        events
            .try_send(EngineEvent::WorkspaceReady {
                info: "SAS 9.4 工作区已连接（IOM sas.corp.local:8591）".into(),
                libraries: Ok(vec![LibraryInfo {
                    name: "WORK".into(),
                    ..Default::default()
                }]),
            })
            .unwrap();
        cx.run_until_parked();

        cx.update(|_, cx| {
            let app = view.read(cx);
            assert!(matches!(app.status, super::EngineStatus::Ready));
            assert!(!app.iom_connecting);
            assert!(app.iom_error.is_none());
            assert_eq!(app.libraries.len(), 1);
            assert_eq!(app.libraries[0].name, "WORK");
        });

        // 3. 自动连接失败 -> Failed + 记录 iom_error + 清除 iom_connecting
        events
            .try_send(EngineEvent::AutoConnectingIom {
                host: "sas.corp.local".into(),
                port: 8591,
                local_error: "local unavailable".into(),
            })
            .unwrap();
        events
            .try_send(EngineEvent::ConnectFailed {
                error: "无法连接 sas.corp.local:8591".into(),
                still_connected: None,
            })
            .unwrap();
        cx.run_until_parked();

        cx.update(|_, cx| {
            let app = view.read(cx);
            assert!(!app.iom_connecting);
            assert!(matches!(app.status, super::EngineStatus::Failed(_)));
            assert_eq!(
                app.iom_error.as_deref(),
                Some("无法连接 sas.corp.local:8591")
            );
        });
    }

    #[gpui_kit::test]
    fn dataset_table_multi_cell_select_and_copy(cx: &mut TestAppContext) {
        let ws = tempfile::tempdir().unwrap();
        let (engine, _commands, events) = EngineHandle::channels();
        let (view, cx) = open_workspace(cx, ws.path());
        let info = DatasetInfo {
            lib: "WORK".into(),
            name: "CLASS".into(),
            nobs: 3,
            nvar: 3,
            ..Default::default()
        };
        cx.update(|w, cx| {
            view.update(cx, |app, cx| {
                app.auto_preload_catalog = false;
                app.engine = engine;
                *app.catalog_engine_tx.write().unwrap() = app.engine.command_sender();
                app.spawn_engine_listener(w, cx);
                app.open_dataset(info.clone(), w, cx);
            });
        });
        cx.run_until_parked();

        events
            .try_send(EngineEvent::DatasetLoaded {
                lib: "WORK".into(),
                name: "CLASS".into(),
                filter: None,
                request_seq: 0,
                result: Ok(super::DatasetPayload {
                    columns: vec!["Name".into(), "Sex".into(), "Age".into()],
                    rows: vec![
                        vec!["Alice".into(), "F".into(), "13".into()],
                        vec!["Bob".into(), "M".into(), "14".into()],
                        vec!["Carol".into(), "F".into(), "15".into()],
                    ],
                    truncated: false,
                }),
            })
            .unwrap();
        cx.run_until_parked();

        let table = cx.update(|w, cx| {
            w.render_frame(cx);
            let super::TabContent::Dataset { table, .. } =
                &view.read(cx).active_tab().unwrap().content
            else {
                panic!();
            };
            table.clone()
        });

        // 1. 单击单元格并键盘 Shift+Right / Shift+Down 扩展矩形选区
        cx.update(|w, cx| {
            table.update(cx, |state, cx| {
                state.delegate_mut().selection.mouse_down(0, 0, false, false);
                state.delegate_mut().selection.stop_drag();
                state.focus_handle(cx).focus(w, cx);
                cx.notify();
            });
            w.render_frame(cx);
            w.press("shift-right", cx);
            w.press("shift-down", cx);
        });
        cx.run_until_parked();

        assert_eq!(
            cx.update(|_, cx| table.read(cx).delegate().selection.selected_count(3, 3)),
            4
        );
        // Ctrl+C 复制 2×2 矩形 TSV
        assert_eq!(copy_text(cx).as_deref(), Some("Alice\tF\nBob\tM"));

        // Ctrl+Shift+C 复制含列名 TSV
        cx.update(|w, cx| {
            w.render_frame(cx);
            w.press("ctrl-shift-c", cx);
        });
        assert_eq!(
            cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text())).as_deref(),
            Some("Name\tSex\nAlice\tF\nBob\tM")
        );

        // 2. Ctrl+Click 追加非连续单元格并复制
        cx.update(|w, cx| {
            table.update(cx, |state, cx| {
                state.delegate_mut().selection.mouse_down(2, 2, false, true);
                state.delegate_mut().selection.stop_drag();
                cx.notify();
            });
            w.render_frame(cx);
            w.press("ctrl-c", cx);
        });
        assert_eq!(
            cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text())).as_deref(),
            Some("Alice\tF\t\nBob\tM\t\n\t\t15")
        );

        // 3. Ctrl+A 全选，Escape 清除
        cx.update(|w, cx| {
            w.render_frame(cx);
            w.press("ctrl-a", cx);
        });
        assert_eq!(
            cx.update(|_, cx| table.read(cx).delegate().selection.selected_count(3, 3)),
            9
        );
        cx.update(|w, cx| {
            w.render_frame(cx);
            w.press("escape", cx);
        });
        assert!(cx.update(|_, cx| table.read(cx).delegate().selection.is_empty()));
    }

    #[gpui_kit::test]
    fn dataset_table_multi_selection_border_and_copy_flash_animation(cx: &mut TestAppContext) {
        let ws = tempfile::tempdir().unwrap();
        let (engine, _commands, events) = EngineHandle::channels();
        let (view, cx) = open_workspace(cx, ws.path());
        let info = DatasetInfo {
            lib: "WORK".into(),
            name: "CLASS".into(),
            nobs: 3,
            nvar: 3,
            ..Default::default()
        };
        cx.update(|w, cx| {
            view.update(cx, |app, cx| {
                app.auto_preload_catalog = false;
                app.engine = engine;
                *app.catalog_engine_tx.write().unwrap() = app.engine.command_sender();
                app.spawn_engine_listener(w, cx);
                app.open_dataset(info.clone(), w, cx);
            });
        });
        cx.run_until_parked();
        events
            .try_send(EngineEvent::DatasetLoaded {
                lib: "WORK".into(),
                name: "CLASS".into(),
                filter: None,
                request_seq: 0,
                result: Ok(super::DatasetPayload {
                    columns: vec!["Name".into(), "Sex".into(), "Age".into()],
                    rows: vec![
                        vec!["Alice".into(), "F".into(), "13".into()],
                        vec!["Bob".into(), "M".into(), "14".into()],
                        vec!["Carol".into(), "F".into(), "15".into()],
                    ],
                    truncated: false,
                }),
            })
            .unwrap();
        cx.run_until_parked();

        let table = cx.update(|w, cx| {
            w.render_frame(cx);
            let table = match &view.read(cx).active_tab().unwrap().content {
                super::TabContent::Dataset { table, .. } => table.clone(),
                _ => panic!(),
            };
            table.update(cx, |state, cx| {
                state.delegate_mut().selection.mouse_down(0, 0, false, false);
                state.delegate_mut().selection.drag_to(1, 1);
                state.delegate_mut().selection.stop_drag();
                state.focus_handle(cx).focus(w, cx);
                cx.notify();
            });
            w.render_frame(cx);
            table
        });

        use gpui_kit::{Hsla, Rgba, Window};
        let color_eq = |a: Hsla, b: Hsla| {
            let ra = Rgba::from(a);
            let rb = Rgba::from(b);
            (ra.r - rb.r).abs() < 0.01
                && (ra.g - rb.g).abs() < 0.01
                && (ra.b - rb.b).abs() < 0.01
                && (ra.a - rb.a).abs() < 0.01
        };
        let top_solid = |w: &Window, pt: Point<Pixels>| -> Option<Hsla> {
            let scaled = pt.scale(w.scale_factor());
            w.painted_quads()
                .iter()
                .rev()
                .find(|q| {
                    q.background.as_solid().is_some_and(|c| c.a > 0.0)
                        && q.bounds.intersect(&q.content_mask.bounds).contains(&scaled)
                })
                .and_then(|q| q.background.as_solid())
        };
        let cell_id = |r: usize, c: usize| ("ds-cell", (r as u64) << 20 | (c as u64));

        // 验证多选无内部边框线，外围具有整体 2px ACCENT 边框
        let expected_sel_bg = cx.update(|w, _cx| {
            let sel_bg = super::dataset_cell_selected_bg();
            let accent = super::hsla(super::ACCENT);
            let c00 = w.find(cell_id(0, 0)).bounds();
            let c01 = w.find(cell_id(0, 1)).bounds();
            let c10 = w.find(cell_id(1, 0)).bounds();

            // 内部垂直/水平接缝必须是选中背景色（无 BORDER 或 ACCENT）
            let inner_v_left = top_solid(w, point(c00.right() - px(0.5), c00.center().y))
                .expect("inner vertical seam left");
            let inner_v_right = top_solid(w, point(c01.left() + px(0.5), c01.center().y))
                .expect("inner vertical seam right");
            let inner_h_top = top_solid(w, point(c00.center().x, c00.bottom() - px(0.5)))
                .expect("inner horizontal seam top");
            let inner_h_bottom = top_solid(w, point(c10.center().x, c10.top() + px(0.5)))
                .expect("inner horizontal seam bottom");
            assert!(color_eq(inner_v_left, sel_bg), "got {inner_v_left:?}, expected {sel_bg:?}");
            assert!(color_eq(inner_v_right, sel_bg), "got {inner_v_right:?}, expected {sel_bg:?}");
            assert!(color_eq(inner_h_top, sel_bg), "got {inner_h_top:?}, expected {sel_bg:?}");
            assert!(color_eq(inner_h_bottom, sel_bg), "got {inner_h_bottom:?}, expected {sel_bg:?}");

            // 外围四条边必须是 ACCENT
            let outer_top = top_solid(w, point(c00.center().x, c00.top() + px(0.5)))
                .expect("outer top");
            let outer_left = top_solid(w, point(c00.left() + px(0.5), c00.center().y))
                .expect("outer left");
            let outer_right = top_solid(w, point(c01.right() - px(0.5), c01.center().y))
                .expect("outer right");
            let outer_bottom = top_solid(w, point(c10.center().x, c10.bottom() - px(0.5)))
                .expect("outer bottom");
            assert!(color_eq(outer_top, accent), "got {outer_top:?}, expected {accent:?}");
            assert!(color_eq(outer_left, accent), "got {outer_left:?}, expected {accent:?}");
            assert!(color_eq(outer_right, accent), "got {outer_right:?}, expected {accent:?}");
            assert!(color_eq(outer_bottom, accent), "got {outer_bottom:?}, expected {accent:?}");
            sel_bg
        });

        // 触发 Ctrl+C：t = 0 时处于峰值闪光背景且已调度下一帧动画
        cx.update(|w, cx| {
            w.press("ctrl-c", cx);
            w.render_frame(cx);
            let d = table.read(cx).delegate();
            let now = cx.background_executor().now();
            let flash = d.copy_flash.as_ref().expect("copy_flash should be active");
            assert!(d.copy_flash_scheduled, "animation frame should be scheduled");
            assert_eq!(flash.cell_intensity(0, 0, now), 1.0);
            assert_eq!(flash.cell_intensity(2, 2, now), 0.0);

            let c00 = w.find(cell_id(0, 0)).bounds();
            let peak_bg = expected_sel_bg.blend(super::dataset_copy_flash_overlay(1.0));
            let actual_bg = top_solid(w, point(c00.left() + px(4.), c00.top() + px(4.)))
                .expect("cell (0,0) peak flash bg");
            assert!(color_eq(actual_bg, peak_bg), "got {actual_bg:?}, expected {peak_bg:?}");
        });

        // 前进 240ms：处于衰减区间 (0, 1)
        cx.background_executor.advance_clock(std::time::Duration::from_millis(240));
        cx.update(|w, cx| {
            w.simulate_next_frame(cx);
            w.render_frame(cx);
            let d = table.read(cx).delegate();
            let now = cx.background_executor().now();
            let flash = d.copy_flash.as_ref().expect("copy_flash should still be active");
            let mid_intensity = flash.cell_intensity(0, 0, now);
            assert!(mid_intensity > 0.0 && mid_intensity < 1.0, "got {mid_intensity}");
            let c00 = w.find(cell_id(0, 0)).bounds();
            let mid_bg = expected_sel_bg.blend(super::dataset_copy_flash_overlay(mid_intensity));
            let actual_bg = top_solid(w, point(c00.left() + px(4.), c00.top() + px(4.)))
                .expect("cell (0,0) mid flash bg");
            assert!(color_eq(actual_bg, mid_bg), "got {actual_bg:?}, expected {mid_bg:?}");
        });

        // 再前进 300ms（总计 540ms > COPY_FLASH_DURATION_MS）：动画结束并恢复常态背景
        cx.background_executor.advance_clock(std::time::Duration::from_millis(300));
        cx.update(|w, cx| {
            w.simulate_next_frame(cx);
            w.render_frame(cx);
            let d = table.read(cx).delegate();
            assert!(d.copy_flash.is_none(), "copy_flash should finish");
            assert!(!d.copy_flash_scheduled, "no more frames should be scheduled");
            let c00 = w.find(cell_id(0, 0)).bounds();
            let actual_bg = top_solid(w, point(c00.left() + px(4.), c00.top() + px(4.)))
                .expect("cell (0,0) restored bg");
            assert!(color_eq(actual_bg, expected_sel_bg), "got {actual_bg:?}, expected {expected_sel_bg:?}");
        });
    }

    #[gpui_kit::test]
    fn dataset_copy_missing_or_oversize_keeps_clipboard_and_selection(cx: &mut TestAppContext) {
        use super::{DatasetCopyTarget as Mode, copy_dataset_table_selection};
        let ws = tempfile::tempdir().unwrap();
        let (view, cx) = open_workspace(cx, ws.path());
        cx.update(|w, cx| {
            let mut d = super::DatasetTable::from_rows(vec!["ID".into()], vec![vec!["原值".into()]]);
            d.pages = crate::dataset_grid::VirtualPageCache::new_virtual(1500, false);
            d.right_clicked_cell = Some(crate::dataset_grid::CellCoord { row: 0, col: 0 });
            d.selection.select_all(1500, 1);
            let table = cx.new(|cx| super::TableState::new(d, w, cx));
            for mode in [Mode::Row, Mode::Column, Mode::WithHeaders] {
                copy_dataset_table_selection(&table, &view.downgrade(), mode, cx);
                assert_eq!(cx.read_from_clipboard().and_then(|i| i.text()).as_deref(), Some("原值"));
            }
            assert!(view.read(cx).status_detail.contains("尚未加载"));
            assert!(table.read(cx).delegate().selection.is_selected(1499, 0));
            table.update(cx, |state, _| {
                state.delegate_mut().pages = crate::dataset_grid::VirtualPageCache::new_virtual(1_000_000, false);
                state.delegate_mut().copy_flash = None;
            });
            copy_dataset_table_selection(&table, &view.downgrade(), Mode::Column, cx);
            assert!(view.read(cx).status_detail.contains("超过"));
            assert!(table.read(cx).delegate().copy_flash.is_none());
            assert_eq!(cx.read_from_clipboard().and_then(|i| i.text()).as_deref(), Some("原值"));
        });
    }

    #[gpui_kit::test]
    fn dataset_table_virtual_paging_handles_large_dataset(cx: &mut TestAppContext) {
        let ws = tempfile::tempdir().unwrap();
        let (engine, commands, events) = EngineHandle::channels();
        let (view, cx) = open_workspace(cx, ws.path());
        let info = DatasetInfo {
            lib: "BIG".into(),
            name: "MILLION".into(),
            nobs: 1_000_000,
            nvar: 2,
            ..Default::default()
        };
        cx.update(|w, cx| {
            view.update(cx, |app, cx| {
                app.auto_preload_catalog = false;
                app.engine = engine;
                *app.catalog_engine_tx.write().unwrap() = app.engine.command_sender();
                app.spawn_engine_listener(w, cx);
                app.open_dataset(info.clone(), w, cx);
            });
        });
        cx.run_until_parked();
        let req_seq = match commands.try_recv() {
            Ok(Command::LoadDataset { request_seq, .. }) => request_seq,
            other => panic!("expected LoadDataset, got {:?}", other.is_ok()),
        };

        let page0: Vec<Vec<String>> = (0..crate::dataset_grid::DATASET_PAGE_SIZE)
            .map(|i| vec![i.to_string(), format!("r{i}")])
            .collect();
        events
            .try_send(EngineEvent::DatasetLoaded {
                lib: "BIG".into(),
                name: "MILLION".into(),
                filter: None,
                request_seq: req_seq,
                result: Ok(super::DatasetPayload {
                    columns: vec!["ID".into(), "VAL".into()],
                    rows: page0,
                    truncated: true,
                }),
            })
            .unwrap();
        cx.run_until_parked();

        let table = cx.update(|w, cx| {
            w.render_frame(cx);
            let super::TabContent::Dataset { table, .. } =
                &view.read(cx).active_tab().unwrap().content
            else {
                panic!();
            };
            assert!(w.try_find("dataset-virtual-badge").is_some());
            assert_eq!(table.read(cx).delegate().total_rows(), 1_000_000);
            assert!(table.read(cx).delegate().order.is_none());
            assert!(table.read(cx).delegate().is_virtual());
            table.clone()
        });

        // 滚动到第 500,000 行附近，触发 50ms 防抖后应请求 offset=500_000 的分页
        cx.update(|w, cx| {
            table.update(cx, |state, cx| {
                use gpui_kit::component::table::TableDelegate as _;
                state.delegate_mut().visible_rows_changed(500_000..500_020, w, cx);
            });
        });
        cx.background_executor.advance_clock(std::time::Duration::from_millis(80));
        cx.run_until_parked();

        let mut seen_offsets = Vec::new();
        while let Ok(cmd) = commands.try_recv() {
            if let Command::LoadDatasetPage {
                lib,
                name,
                offset,
                limit,
                request_seq: seq,
                ..
            } = cmd
            {
                assert_eq!(lib, "BIG");
                assert_eq!(name, "MILLION");
                assert_eq!(limit, crate::dataset_grid::DATASET_PAGE_SIZE as u64);
                assert_eq!(seq, req_seq);
                seen_offsets.push(offset);
            }
        }
        assert!(
            seen_offsets.contains(&500_000),
            "expected page fetch for 500_000, got {seen_offsets:?}"
        );

        // 新筛选失败后仍显示原表：错代回执不能释放在途槽位，原代回执仍有效。
        cx.update(|w, cx| view.update(cx, |app, cx| {
            let tab = app.groups.iter_mut().flat_map(|g| &mut g.tabs)
                .find(|t| matches!(t.content, super::TabContent::Dataset { .. })).unwrap();
            let super::TabContent::Dataset { filter_request_seq, .. } = &mut tab.content else { panic!() };
            *filter_request_seq = req_seq + 1;
            app.on_engine_event(EngineEvent::DatasetLoaded {
                lib: "BIG".into(), name: "MILLION".into(), filter: Some("bad".into()),
                request_seq: req_seq + 1, result: Err("bad filter".into()),
            }, w, cx);
            app.on_engine_event(EngineEvent::DatasetPageLoaded {
                lib: "BIG".into(), name: "MILLION".into(), filter: None, offset: 500_000,
                request_seq: req_seq + 1, result: Err("stale".into()),
            }, w, cx);
            assert!(table.read(cx).delegate().pages.awaiting(500_000));
        }));
        let page500: Vec<Vec<String>> = (500_000..501_000)
            .map(|i| vec![i.to_string(), format!("r{i}")])
            .collect();
        events
            .try_send(EngineEvent::DatasetPageLoaded {
                lib: "BIG".into(),
                name: "MILLION".into(),
                filter: None,
                offset: 500_000,
                request_seq: req_seq,
                result: Ok(crate::sas::engine::DatasetPagePayload {
                    rows: page500,
                    has_more: true,
                    total_rows: None,
                }),
            })
            .unwrap();
        cx.run_until_parked();

        cx.update(|w, cx| {
            let d = table.read(cx).delegate();
            assert_eq!(d.cell_value(500_005, 0), Some("500005"));
            assert_eq!(d.cell_value(500_005, 1), Some("r500005"));
            table.update(cx, |state, cx| {
                state.delegate_mut().selection.mouse_down(500_005, 0, false, false);
                state.delegate_mut().selection.drag_to(500_005, 1);
                state.delegate_mut().selection.stop_drag();
                state.focus_handle(cx).focus(w, cx);
                cx.notify();
            });
            w.render_frame(cx);
            w.press("ctrl-c", cx);
        });
        assert_eq!(
            cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text())).as_deref(),
            Some("500005\tr500005")
        );
    }

    #[gpui_kit::test]
    fn diff_table_displays_custom_sas_formats_and_detail_panel(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (_commands, events) = mock_iom(&view, cx);

        let req = crate::diff::CompareRequest {
            base_lib: "WORK".into(),
            base_name: "FMT_A".into(),
            comp_lib: "WORK".into(),
            comp_name: "FMT_B".into(),
            keys: vec!["ID".into()],
            tolerance: 0.0,
        };

        let mk = |name: &str, flag_val: Option<f64>, flag_fmt: &str, arm_val: &str, arm_fmt: &str| {
            crate::diff::Dataset {
                truncated: false,
                lib: "WORK".into(),
                name: name.into(),
                metadata: Some(crate::diff::DatasetMetadata {
                    name: format!("WORK.{name}"),
                    row_count: 2,
                    column_count: 3,
                    ..Default::default()
                }),
                variables: vec![
                    crate::diff::ColumnMeta { name: "ID".into(), is_numeric: false, length: 8, varnum: 1, ..Default::default() },
                    crate::diff::ColumnMeta { name: "FLAG".into(), is_numeric: true, length: 8, format: "STATUS.".into(), varnum: 2, ..Default::default() },
                    crate::diff::ColumnMeta { name: "ARM".into(), is_numeric: false, length: 8, format: "$GROUP.".into(), varnum: 3, ..Default::default() },
                ],
                names: vec!["ID".into(), "FLAG".into(), "ARM".into()],
                formats: vec![None, None, None],
                formatted_columns: vec![
                    None,
                    Some(vec![flag_fmt.into(), "Unknown".into()]),
                    Some(vec![arm_fmt.into(), "丙组".into()]),
                ],
                columns: vec![
                    vec![crate::diff::Cell::Text("001".into()), crate::diff::Cell::Text("002".into())],
                    vec![
                        match flag_val {
                            Some(v) => crate::diff::Cell::Number(v),
                            None => crate::diff::Cell::Missing(None),
                        },
                        crate::diff::Cell::Missing(None),
                    ],
                    vec![crate::diff::Cell::Text(arm_val.into()), crate::diff::Cell::Text("C".into())],
                ],
                rows: 2,
            }
        };

        cx.update(|w, cx| {
            view.update(cx, |app, cx| app.open_diff_tab(Some(req.clone()), w, cx));
        });
        cx.run_until_parked();
        let seq = cx.update(|_, cx| {
            let tab = view.read(cx).active_tab().unwrap();
            match &tab.content {
                super::TabContent::Diff(dv) => dv.read(cx).pending_seq.unwrap(),
                _ => panic!("expected Diff tab"),
            }
        });
        events
            .try_send(EngineEvent::DiffLoaded {
                seq,
                req,
                result: Ok((
                    mk("FMT_A", Some(1.0), "Yes", "A", "甲组"),
                    mk("FMT_B", Some(2.0), "No", "B", "乙组"),
                )),
            })
            .unwrap();
        cx.run_until_parked();

        let dv = cx.update(|w, cx| {
            w.render_frame(cx);
            let tab = view.read(cx).active_tab().unwrap();
            let super::TabContent::Diff(dv) = &tab.content else {
                panic!("expected Diff tab");
            };
            let d = dv.read(cx).diff.as_ref().unwrap();
            assert_eq!(d.changed_cells, 2);
            assert_eq!(
                d.formatted_for(0, 1, crate::diff::engine::CellDiff::Changed, Some(crate::diff::engine::GridPane::Unified)),
                (Some("Yes".into()), Some("No".into()))
            );
            assert_eq!(
                d.search_matches("甲组", &[0, 1], &[0, 1, 2]),
                vec![(0, 2)]
            );
            assert_eq!(
                d.search_matches("Unknown", &[0, 1], &[0, 1, 2]),
                vec![(1, 1)]
            );
            dv.clone()
        });

        // Switch to Split view and back to Unified, ensuring both render cleanly.
        cx.update(|w, cx| {
            w.click("diff-mode-split", cx);
            w.render_frame(cx);
            assert!(dv.read(cx).is_split_mode());
            w.click("diff-mode-unified", cx);
            w.render_frame(cx);
            assert!(!dv.read(cx).is_split_mode());
        });

        // First changed cell (FLAG) is auto-selected on load; copy left & right values.
        cx.update(|w, cx| {
            w.render_frame(cx);
            w.click("diff-copy-left", cx);
        });
        assert_eq!(
            cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text())).as_deref(),
            Some("Yes")
        );
        cx.update(|w, cx| {
            w.click("diff-copy-right", cx);
        });
        assert_eq!(
            cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text())).as_deref(),
            Some("No")
        );

        // Advance to the next changed cell (ARM, custom character format) and copy left & right values.
        cx.update(|w, cx| {
            w.click("diff-next", cx);
            w.render_frame(cx);
            w.click("diff-copy-left", cx);
        });
        assert_eq!(
            cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text())).as_deref(),
            Some("甲组")
        );
        cx.update(|w, cx| {
            w.click("diff-copy-right", cx);
        });
        assert_eq!(
            cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text())).as_deref(),
            Some("乙组")
        );
    }

    #[test]
    fn leading_space_backspace_len_rules() {
        let len = IdeApp::leading_space_backspace_len;
        assert_eq!(len("", 4), 0);
        assert_eq!(len("\t", 4), 0);
        assert_eq!(len("    \t", 4), 0);
        assert_eq!(len("data a;\t", 4), 0);
        assert_eq!(len("data a;    ", 4), 0);
        assert_eq!(len(" ", 4), 0);
        assert_eq!(len("  ", 4), 2);
        assert_eq!(len("   ", 4), 3);
        assert_eq!(len("    ", 4), 4);
        assert_eq!(len("      ", 4), 4);
        assert_eq!(len("\t    ", 4), 4);
        assert_eq!(len("\t   ", 4), 3);
    }

    #[gpui_kit::test]
    fn editor_tab_and_smart_backspace_behavior(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let editor = cx.update(|_, cx| {
            view.read(cx).active_tab().unwrap().editor().unwrap().clone()
        });

        let set_and_focus = |cx: &mut VisualTestContext, text: &'static str, range: std::ops::Range<usize>| {
            cx.update(|w, cx| {
                editor.update(cx, |state, cx| {
                    state.set_value(text, w, cx);
                    state.set_selected_range(range, cx);
                    state.focus(w, cx);
                });
                w.render_frame(cx);
            });
        };

        // 1. Tab inserts real '\t'; Backspace deletes the single '\t'.
        set_and_focus(cx, "data a;", 7..7);
        cx.update(|w, cx| {
            w.dispatch_action(Box::new(gpui_kit::component::input::IndentInline), cx);
        });
        cx.update(|_, cx| {
            assert_eq!(editor.read(cx).value().as_ref(), "data a;\t");
            assert_eq!(editor.read(cx).selected_range(), 8..8);
        });
        cx.update(|w, cx| {
            w.dispatch_action(Box::new(gpui_kit::component::input::Backspace), cx);
        });
        cx.update(|_, cx| {
            assert_eq!(editor.read(cx).value().as_ref(), "data a;");
            assert_eq!(editor.read(cx).selected_range(), 7..7);
        });

        // 2. Mid-line 4 spaces: Backspace deletes only 1 space.
        set_and_focus(cx, "data a;    ", 11..11);
        cx.update(|w, cx| {
            w.dispatch_action(Box::new(gpui_kit::component::input::Backspace), cx);
        });
        cx.update(|_, cx| {
            assert_eq!(editor.read(cx).value().as_ref(), "data a;   ");
            assert_eq!(editor.read(cx).selected_range(), 10..10);
        });

        // 3. Leading 4 spaces: Backspace deletes all 4 spaces; Undo restores collapsed cursor at 4.
        set_and_focus(cx, "    x = 1;", 4..4);
        cx.update(|w, cx| {
            w.dispatch_action(Box::new(gpui_kit::component::input::Backspace), cx);
        });
        cx.update(|_, cx| {
            assert_eq!(editor.read(cx).value().as_ref(), "x = 1;");
            assert_eq!(editor.read(cx).selected_range(), 0..0);
        });
        cx.update(|w, cx| {
            w.dispatch_action(Box::new(gpui_kit::component::input::Undo), cx);
        });
        cx.update(|_, cx| {
            assert_eq!(editor.read(cx).value().as_ref(), "    x = 1;");
            assert_eq!(editor.read(cx).selected_range(), 4..4);
        });

        // 4. Leading 6 spaces: Backspace deletes 4 -> 2, second Backspace deletes remaining 2 -> 0.
        set_and_focus(cx, "      ", 6..6);
        cx.update(|w, cx| {
            w.dispatch_action(Box::new(gpui_kit::component::input::Backspace), cx);
        });
        cx.update(|_, cx| {
            assert_eq!(editor.read(cx).value().as_ref(), "  ");
            assert_eq!(editor.read(cx).selected_range(), 2..2);
        });
        cx.update(|w, cx| {
            w.dispatch_action(Box::new(gpui_kit::component::input::Backspace), cx);
        });
        cx.update(|_, cx| {
            assert_eq!(editor.read(cx).value().as_ref(), "");
            assert_eq!(editor.read(cx).selected_range(), 0..0);
        });

        // 5. Leading 3 spaces: Backspace deletes back to line start (0).
        set_and_focus(cx, "   ", 3..3);
        cx.update(|w, cx| {
            w.dispatch_action(Box::new(gpui_kit::component::input::Backspace), cx);
        });
        cx.update(|_, cx| {
            assert_eq!(editor.read(cx).value().as_ref(), "");
            assert_eq!(editor.read(cx).selected_range(), 0..0);
        });

        // 6. Multi-byte CJK previous line: UTF-16 offset stays accurate.
        let cjk = "/* 中文注释 */\n    x = 1;";
        let caret = "/* 中文注释 */\n    ".len();
        set_and_focus(cx, cjk, caret..caret);
        cx.update(|w, cx| {
            w.dispatch_action(Box::new(gpui_kit::component::input::Backspace), cx);
        });
        cx.update(|_, cx| {
            let line2_start = "/* 中文注释 */\n".len();
            assert_eq!(editor.read(cx).value().as_ref(), "/* 中文注释 */\nx = 1;");
            assert_eq!(editor.read(cx).selected_range(), line2_start..line2_start);
        });

        // 7. Non-empty selection inside leading spaces: deletes only selected range.
        set_and_focus(cx, "    ", 2..4);
        cx.update(|w, cx| {
            w.dispatch_action(Box::new(gpui_kit::component::input::Backspace), cx);
        });
        cx.update(|_, cx| {
            assert_eq!(editor.read(cx).value().as_ref(), "  ");
            assert_eq!(editor.read(cx).selected_range(), 2..2);
        });
    }

    #[test]
    fn explorer_children_uses_windows_logical_sort_order() {
        let dir = tempfile::tempdir().unwrap();
        for folder in ["T14_10_1", "T14_9_1", "T14_8_1", "T14_2_1"] {
            fs::create_dir(dir.path().join(folder)).unwrap();
        }
        for file in [
            "T14_10_1.sas",
            "T14_9_1.sas",
            "T14_8_1.sas",
            "T14_1_1.sas",
            "T14_10_2.sas",
            "T14_9_10.sas",
            "T14_9_2.sas",
            "a10.sas",
            "a2.sas",
            "B1.sas",
        ] {
            fs::write(dir.path().join(file), "").unwrap();
        }

        let rows = super::FileTree::children(dir.path(), 0);
        let names: Vec<String> = rows.iter().map(|r| super::file_title(&r.path)).collect();
        assert_eq!(
            names,
            [
                "T14_2_1",
                "T14_8_1",
                "T14_9_1",
                "T14_10_1",
                "a2.sas",
                "a10.sas",
                "B1.sas",
                "T14_1_1.sas",
                "T14_8_1.sas",
                "T14_9_1.sas",
                "T14_9_2.sas",
                "T14_9_10.sas",
                "T14_10_1.sas",
                "T14_10_2.sas",
            ]
        );
    }

    #[gpui_kit::test]
    fn external_file_modification_prompts_and_syncs_clean_and_dirty_tabs(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.sas");
        fs::write(&file, "data old;\nrun;\n").unwrap();
        let (view, cx) = open_workspace(cx, dir.path());

        let nav_id = cx.update(|w, cx| {
            w.render_frame(cx);
            let app = view.read(cx);
            let tab = app.active_tab().unwrap();
            assert_eq!(tab.path.as_ref(), Some(&file));
            assert!(tab.disk_stamp.is_some());
            assert!(w.try_find(("external-change-banner", tab.nav_id as usize)).is_none());
            tab.nav_id
        });

        // 同长度修改验证 CRC 检测
        fs::write(&file, "data new;\nrun;\n").unwrap();
        cx.update(|w, cx| {
            view.update(cx, |app, cx| app.check_visible_tabs_external_changes(w, cx));
        });
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            assert!(w.try_find(("external-change-banner", nav_id as usize)).is_some());
            w.click(("external-change-sync", nav_id as usize), cx);
        });
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            let app = view.read(cx);
            let tab = app.active_tab().unwrap();
            assert!(!tab.dirty);
            assert_eq!(tab.editor().unwrap().read(cx).text().to_string(), "data new;\nrun;\n");
            assert!(w.try_find(("external-change-banner", nav_id as usize)).is_none());

            // 本地编辑变为脏状态
            view.update(cx, |app, cx| app.focus_active_editor(w, cx));
            w.input("/* draft */", cx);
        });
        cx.update(|_, cx| {
            assert!(view.read(cx).active_tab().unwrap().dirty);
        });

        // 外部再次修改 -> 提示 -> 选择保留当前内容
        fs::write(&file, "data v2;\nrun;\n").unwrap();
        cx.update(|w, cx| {
            view.update(cx, |app, cx| app.check_visible_tabs_external_changes(w, cx));
        });
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            assert!(w.try_find(("external-change-banner", nav_id as usize)).is_some());
            w.click(("external-change-dismiss", nav_id as usize), cx);
        });
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            assert!(w.try_find(("external-change-banner", nav_id as usize)).is_none());
            let tab = view.read(cx).active_tab().unwrap();
            assert!(tab.dirty);
            assert!(tab.editor().unwrap().read(cx).text().to_string().contains("/* draft */"));
            view.update(cx, |app, cx| app.check_visible_tabs_external_changes(w, cx));
        });
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            assert!(w.try_find(("external-change-banner", nav_id as usize)).is_none());
        });

        // 外部第三次修改 -> 重新提示 -> 放弃更改并同步
        fs::write(&file, "data v3;\nrun;\n").unwrap();
        cx.update(|w, cx| {
            view.update(cx, |app, cx| app.check_visible_tabs_external_changes(w, cx));
        });
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            assert!(w.try_find(("external-change-banner", nav_id as usize)).is_some());
            w.click(("external-change-sync", nav_id as usize), cx);
        });
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            let tab = view.read(cx).active_tab().unwrap();
            assert!(!tab.dirty);
            assert_eq!(tab.editor().unwrap().read(cx).text().to_string(), "data v3;\nrun;\n");
            assert!(w.try_find(("external-change-banner", nav_id as usize)).is_none());
        });
    }

    #[gpui_kit::test]
    fn external_change_ignores_self_save_clears_on_revert_and_checks_on_tab_switch(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.sas");
        let b = dir.path().join("b.sas");
        fs::write(&a, "data a;\nrun;\n").unwrap();
        fs::write(&b, "data b;\nrun;\n").unwrap();
        let (view, cx) = open_workspace(cx, dir.path());

        let a_nav_id = cx.update(|w, cx| {
            view.update(cx, |app, cx| app.open_path(b.clone(), w, cx));
            let tab = view.read(cx).active_tab().unwrap();
            assert_eq!(tab.path.as_ref(), Some(&a));
            tab.nav_id
        });
        cx.run_until_parked();

        // 切到 a.sas 并执行本地保存，不应误报外部修改
        cx.update(|w, cx| {
            let gid = view.read(cx).active_group_id;
            view.update(cx, |app, cx| {
                app.activate_tab(gid, 0, w, cx);
                app.focus_active_editor(w, cx);
            });
            w.press("ctrl-a", cx);
            w.input("data a_saved;\nrun;\n", cx);
            w.press("ctrl-s", cx);
        });
        cx.run_until_parked();
        cx.update(|w, cx| {
            view.update(cx, |app, cx| app.check_visible_tabs_external_changes(w, cx));
        });
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            assert!(w.try_find(("external-change-banner", a_nav_id as usize)).is_none());
            assert_eq!(fs::read_to_string(&a).unwrap(), "data a_saved;\nrun;\n");
        });

        // 切到 b.sas 后在外部修改 a.sas，再切回 a.sas 时应立即提示
        cx.update(|w, cx| {
            let gid = view.read(cx).active_group_id;
            view.update(cx, |app, cx| app.activate_tab(gid, 1, w, cx));
        });
        cx.run_until_parked();
        fs::write(&a, "data a_ext;\nrun;\n").unwrap();
        cx.update(|w, cx| {
            let gid = view.read(cx).active_group_id;
            view.update(cx, |app, cx| app.activate_tab(gid, 0, w, cx));
        });
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            assert!(w.try_find(("external-change-banner", a_nav_id as usize)).is_some());
        });

        // 磁盘内容还原为已加载内容后，提示条应自动消失
        fs::write(&a, "data a_saved;\nrun;\n").unwrap();
        cx.update(|w, cx| {
            view.update(cx, |app, cx| app.check_visible_tabs_external_changes(w, cx));
        });
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            assert!(w.try_find(("external-change-banner", a_nav_id as usize)).is_none());
        });
    }

    #[gpui_kit::test]
    fn sas_editor_highlights_matching_bracket_on_selection_and_caret(cx: &mut TestAppContext) {
        let code = "data t; /* ( */ x = coalesce(strip(put(a, best.)), '中文('); run;";
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("brackets.sas");
        fs::write(&file, code).unwrap();
        let (view, cx) = open_workspace(cx, dir.path());

        let outer_open = code.find("coalesce(").unwrap() + "coalesce".len();
        let outer_close = code.rfind(')').unwrap();
        let strip_open = code.find("strip(").unwrap() + "strip".len();
        let strip_close = code.find("))").unwrap() + 1;
        let inner_open = code.find("put(").unwrap() + "put".len();
        let inner_close = code.find(".)").unwrap() + 1;
        let chinese_end = code.find("中文").unwrap() + "中文".len();
        let string_paren = code.find("中文(").unwrap() + "中文".len();
        let multi_start = code.find("coalesce(").unwrap();

        let editor = cx.update(|w, cx| {
            view.update(cx, |app, cx| app.open_path(file.clone(), w, cx));
            view.read(cx).active_tab().unwrap().editor().unwrap().clone()
        });
        cx.run_until_parked();

        let get_ranges = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| {
                let marks = view
                    .read(cx)
                    .active_tab()
                    .unwrap()
                    .bracket_marks
                    .as_ref()
                    .unwrap();
                (marks.fill.get_ranges(cx), marks.frame.get_ranges(cx))
            })
        };

        // 选中左括号
        cx.update(|_, cx| {
            editor.update(cx, |state, cx| state.set_selected_range(outer_open..outer_open + 1, cx));
        });
        cx.run_until_parked();
        let expected_outer = vec![outer_open..outer_open + 1, outer_close..outer_close + 1];
        assert_eq!(get_ranges(cx), (expected_outer.clone(), expected_outer.clone()));

        // 选中右括号
        cx.update(|_, cx| {
            editor.update(cx, |state, cx| state.set_selected_range(outer_close..outer_close + 1, cx));
        });
        cx.run_until_parked();
        assert_eq!(get_ranges(cx), (expected_outer.clone(), expected_outer));

        // 光标紧跟内层右括号（`put(...)` 与 `strip(...)` 之间优先右侧 `strip` 的 `)`）
        cx.update(|_, cx| {
            editor.update(cx, |state, cx| state.set_selected_range(inner_close + 1..inner_close + 1, cx));
        });
        cx.run_until_parked();
        let expected_strip = vec![strip_open..strip_open + 1, strip_close..strip_close + 1];
        assert_eq!(get_ranges(cx), (expected_strip.clone(), expected_strip));

        // 光标紧靠内层右括号左侧
        cx.update(|_, cx| {
            editor.update(cx, |state, cx| state.set_selected_range(inner_close..inner_close, cx));
        });
        cx.run_until_parked();
        let expected_inner = vec![inner_open..inner_open + 1, inner_close..inner_close + 1];
        assert_eq!(get_ranges(cx), (expected_inner.clone(), expected_inner));

        // 光标紧跟最外层右括号（右侧是 `;`）
        cx.update(|_, cx| {
            editor.update(cx, |state, cx| state.set_selected_range(outer_close + 1..outer_close + 1, cx));
        });
        cx.run_until_parked();
        let expected_outer = vec![outer_open..outer_open + 1, outer_close..outer_close + 1];
        assert_eq!(get_ranges(cx), (expected_outer.clone(), expected_outer));

        // 光标在多字节中文字符后（不 panic 且不误高亮）
        cx.update(|_, cx| {
            editor.update(cx, |state, cx| state.set_selected_range(chinese_end..chinese_end, cx));
        });
        cx.run_until_parked();
        assert_eq!(get_ranges(cx), (vec![], vec![]));

        // 字符串内的括号不高亮
        cx.update(|_, cx| {
            editor.update(cx, |state, cx| state.set_selected_range(string_paren..string_paren + 1, cx));
        });
        cx.run_until_parked();
        assert_eq!(get_ranges(cx), (vec![], vec![]));

        // 多字符选区清空高亮
        cx.update(|_, cx| {
            editor.update(cx, |state, cx| state.set_selected_range(outer_open..outer_open + 1, cx));
        });
        cx.run_until_parked();
        assert!(!get_ranges(cx).0.is_empty());
        cx.update(|_, cx| {
            editor.update(cx, |state, cx| state.set_selected_range(multi_start..outer_open + 1, cx));
        });
        cx.run_until_parked();
        assert_eq!(get_ranges(cx), (vec![], vec![]));
    }

    #[gpui_kit::test]
    fn non_sas_editor_does_not_highlight_brackets(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("notes.txt");
        fs::write(&file, "(abc)").unwrap();
        let (view, cx) = open_workspace(cx, dir.path());

        let editor = cx.update(|w, cx| {
            view.update(cx, |app, cx| app.open_path(file.clone(), w, cx));
            view.read(cx).active_tab().unwrap().editor().unwrap().clone()
        });
        cx.run_until_parked();

        cx.update(|_, cx| {
            editor.update(cx, |state, cx| state.set_selected_range(0..1, cx));
        });
        cx.run_until_parked();

        cx.update(|_, cx| {
            let marks = view
                .read(cx)
                .active_tab()
                .unwrap()
                .bracket_marks
                .as_ref()
                .unwrap();
            assert!(marks.fill.get_ranges(cx).is_empty());
            assert!(marks.frame.get_ranges(cx).is_empty());
        });
    }

    #[gpui_kit::test]
    fn tab_header_and_explorer_show_circular_run_issue_icons_before_name(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let demo = dir.path().join("demo.sas");
        fs::write(&demo, "run;").unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (engine, commands, _events) = EngineHandle::channels();
        let gid = cx.update(|_, cx| {
            view.update(cx, |app, _| {
                app.engine = engine;
                app.active_group_id
            })
        });

        let assert_tab_badge = |cx: &mut VisualTestContext, idx: usize, expected: Option<super::RunIssue>| {
            cx.update(|w, cx| {
                w.render_frame(cx);
                let title = w.find(format!("tab-title-{gid}-{idx}")).bounds();
                for (prefix, issue, bg) in [
                    ("tab-error", super::RunIssue::Error, super::ERROR_FG),
                    ("tab-warning", super::RunIssue::Warning, super::WARNING_FG),
                ] {
                    let badge = w.try_find(format!("{prefix}-{gid}-{idx}"));
                    assert_eq!(badge.is_some(), expected == Some(issue), "{prefix} at tab {idx}");
                    if let Some(badge) = badge {
                        let bounds = badge.bounds();
                        assert!((bounds.size.width - bounds.size.height).abs() <= px(0.5));
                        assert!(bounds.size.width >= px(12.) && bounds.size.width <= px(18.));
                        assert!(bounds.right() <= title.left());
                        let sample = bounds.center().scale(w.scale_factor());
                        assert!(w.painted_quads().iter().any(|q| {
                            q.background.as_solid() == Some(super::hsla(bg))
                                && q.bounds.intersect(&q.content_mask.bounds).contains(&sample)
                        }), "missing {prefix} circle background at {sample:?}");
                    }
                }
            });
        };

        let assert_spinners = |cx: &mut VisualTestContext, row: Option<usize>, tab_idx: usize, expected: bool| {
            cx.update(|w, cx| {
                w.render_frame(cx);
                if let Some(row) = row {
                    let file_spinner = w.try_find(("file-spinner", row));
                    assert_eq!(file_spinner.is_some(), expected, "file-spinner at row {row}");
                    if let Some(spinner) = file_spinner {
                        let label = w.find(("file-label", row)).bounds();
                        assert!(spinner.bounds().right() <= label.left());
                    }
                }
                let tab_spinner = w.try_find(format!("tab-spinner-{gid}-{tab_idx}"));
                assert_eq!(tab_spinner.is_some(), expected, "tab-spinner at tab {tab_idx}");
                if let Some(spinner) = tab_spinner {
                    let title = w.find(format!("tab-title-{gid}-{tab_idx}")).bounds();
                    assert!(spinner.bounds().right() <= title.left());
                }
            });
        };

        // 1. 运行 demo.sas 期间显示前置 loading，结束为 ERROR
        press(cx, "f3");
        assert!(matches!(commands.try_recv(), Ok(Command::Submit { code, debug: false, .. }) if code == "run;"));
        assert_spinners(cx, Some(0), 0, true);
        append_run(&view, cx, "ERROR: invalid statement");
        assert_spinners(cx, Some(0), 0, false);
        assert_run_badge(cx, 0, Some(super::RunIssue::Error));
        assert_tab_badge(cx, 0, Some(super::RunIssue::Error));

        // 2. 重跑期间隐藏问题圆标并显示前置 loading，结束为 WARNING
        press(cx, "f3");
        assert_run_badge(cx, 0, None);
        assert_tab_badge(cx, 0, None);
        assert_spinners(cx, Some(0), 0, true);
        append_run(&view, cx, "WARNING: check output");
        assert_spinners(cx, Some(0), 0, false);
        assert_run_badge(cx, 0, Some(super::RunIssue::Warning));
        assert_tab_badge(cx, 0, Some(super::RunIssue::Warning));

        // 3. 干净重跑后清除
        press(cx, "f3");
        assert_spinners(cx, Some(0), 0, true);
        append_run(&view, cx, "NOTE: ok");
        assert_spinners(cx, Some(0), 0, false);
        assert_run_badge(cx, 0, None);
        assert_tab_badge(cx, 0, None);

        // 4. 未保存新建标签页运行 loading、出错与清除
        while commands.try_recv().is_ok() {}
        press(cx, "ctrl-n");
        cx.simulate_input("run;");
        press(cx, "f3");
        let mut saw_submit = false;
        while let Ok(cmd) = commands.try_recv() {
            if matches!(cmd, Command::Submit { code, debug: false, .. } if code == "run;") {
                saw_submit = true;
            }
        }
        assert!(saw_submit, "expected Submit(run;) for untitled tab");
        assert_spinners(cx, None, 1, true);
        append_run(&view, cx, "ERROR: untitled failed");
        assert_spinners(cx, None, 1, false);
        assert_tab_badge(cx, 1, Some(super::RunIssue::Error));
        press(cx, "f3");
        assert_tab_badge(cx, 1, None);
        assert_spinners(cx, None, 1, true);
        append_run(&view, cx, "NOTE: fixed");
        assert_spinners(cx, None, 1, false);
        assert_tab_badge(cx, 1, None);
    }

    #[gpui_kit::test]
    fn ctrl_h_preserves_editor_selection_highlight_and_range(cx: &mut TestAppContext) {
        let code = "data demo;\n  x = foo;\n  y = foo;\nrun;\n";
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("replace_sel.sas");
        fs::write(&file, code).unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (editor, nav_id) = cx.update(|w, cx| {
            let tab = view.read(cx).active_tab().unwrap();
            let editor = tab.editor().unwrap().clone();
            let nav_id = tab.nav_id;
            editor.update(cx, |state, cx| state.focus(w, cx));
            (editor, nav_id)
        });
        let body_id = format!("editor-body-{nav_id}");
        let body_before = cx.update(|w, cx| {
            w.render_frame(cx);
            w.find(body_id.clone()).bounds()
        });

        // 1. 单行选中后按 Ctrl+H，焦点切到查找/替换输入框期间仍保持高亮与选区，且代码区域不下移
        let single_start = code.find("foo").unwrap();
        let single_range = single_start..single_start + 3;
        cx.update(|w, cx| {
            editor.update(cx, |state, cx| {
                state.focus(w, cx);
                state.set_selected_range(single_range.clone(), cx);
            });
        });
        press(cx, "ctrl-h");
        let left_click_pos = cx.update(|w, cx| {
            w.render_frame(cx);
            let body_after = w.find(body_id.clone()).bounds();
            let widget = w.find("find-widget").bounds();
            assert_eq!(body_after.top(), body_before.top());
            assert_eq!(body_after.size.height, body_before.size.height);
            assert_eq!(widget.top(), body_after.top());
            assert!(widget.right() <= body_after.right());
            assert_eq!(editor.read(cx).selected_range(), single_range);
            assert!(editor.read(cx).has_selection_focus(w, cx));
            point(body_after.left() + px(24.), body_after.top() + px(12.))
        });
        // 切换展开/收起替换行也不应让代码区域上下跳动
        cx.update(|w, cx| w.click("find-toggle", cx));
        cx.update(|w, cx| {
            w.render_frame(cx);
            let body_collapsed = w.find(body_id.clone()).bounds();
            assert_eq!(body_collapsed.top(), body_before.top());
            assert_eq!(body_collapsed.size.height, body_before.size.height);
            w.click("find-toggle", cx);
        });
        press(cx, "tab");
        cx.update(|w, cx| {
            w.render_frame(cx);
            assert_eq!(editor.read(cx).selected_range(), single_range);
            assert!(editor.read(cx).has_selection_focus(w, cx));
        });
        // 点击浮动查找条左侧代码区域应穿透命中并聚焦编辑器
        cx.simulate_click(left_click_pos, Modifiers::default());
        cx.update(|w, cx| {
            assert!(editor.read(cx).focus_handle(cx).is_focused(w));
        });
        // 恢复单行选区并按 Ctrl+H -> Esc 确认关闭后布局与选区一致
        cx.update(|_, cx| {
            editor.update(cx, |state, cx| state.set_selected_range(single_range.clone(), cx));
        });
        press(cx, "ctrl-h");
        press(cx, "escape");
        cx.update(|w, cx| {
            w.render_frame(cx);
            let body_closed = w.find(body_id.clone()).bounds();
            assert_eq!(body_closed.top(), body_before.top());
            assert_eq!(body_closed.size.height, body_before.size.height);
            assert_eq!(editor.read(cx).selected_range(), single_range);
            assert!(editor.read(cx).focus_handle(cx).is_focused(w));
        });

        // 2. 已有旧查询词时，多行选中再按 Ctrl+H 不得覆盖用户选区；输入新查询词预览命中时保留选区装饰
        let multi_start = code.find("  x =").unwrap();
        let multi_end = code.find("run;").unwrap();
        let multi_range = multi_start..multi_end;
        cx.update(|w, cx| {
            editor.update(cx, |state, cx| {
                state.focus(w, cx);
                state.set_selected_range(multi_range.clone(), cx);
            });
        });
        press(cx, "ctrl-h");
        cx.update(|w, cx| {
            w.render_frame(cx);
            let app = view.read(cx);
            assert_eq!(editor.read(cx).selected_range(), multi_range);
            assert_eq!(app.find.selection, Some(multi_range.clone()));
            assert!(editor.read(cx).has_selection_focus(w, cx));
            // 此时原生选区仍覆盖 multi_range，不重复绘制 selection_mark
            assert!(app.find.selection_mark.as_ref().unwrap().get_ranges(cx).is_empty());
        });
        // 输入新查询词触发预览跳转后，原多行选区仍通过 selection_mark 保持可见
        cx.simulate_input("run");
        cx.update(|w, cx| {
            w.render_frame(cx);
            let app = view.read(cx);
            assert_eq!(app.find.selection, Some(multi_range.clone()));
            assert_eq!(
                app.find.selection_mark.as_ref().unwrap().get_ranges(cx),
                vec![multi_range]
            );
        });
        // 关闭查找替换面板后清除 selection_focus 与 selection_mark
        press(cx, "escape");
        cx.update(|_, cx| {
            assert!(view.read(cx).find.selection_mark.is_none());
        });
    }

    #[gpui_kit::test]
    fn batch_quality_overview_filters_diagnostics_eviction_and_stale_log_safety(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let a_dir = dir.path().join("a");
        let b_dir = dir.path().join("b");
        let other_dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(&a_dir).unwrap();
        fs::create_dir_all(&b_dir).unwrap();
        let a_same = a_dir.join("same.sas");
        let b_same = b_dir.join("same.sas");
        let warn_file = dir.path().join("warn.sas");
        let clean_file = dir.path().join("clean.sas");
        fs::write(&a_same, "data a;\n  bad_stmt;\nrun;\n").unwrap();
        fs::write(&b_same, "data b;\n  y = x;\nrun;\n").unwrap();
        fs::write(&warn_file, "data w;\nrun;\n").unwrap();
        fs::write(&clean_file, "data c;\nrun;\n").unwrap();
        fs::write(other_dir.path().join("other.sas"), "run;").unwrap();

        let (view, cx) = open_workspace(cx, dir.path());
        let (engine, commands, _events) = EngineHandle::channels();
        cx.update(|_, cx| view.update(cx, |app, _| app.engine = engine));

        // 展开 a/ 与 b/ 文件夹，让嵌套的同名文件进入 explorer.rows
        cx.update(|w, cx| {
            w.render_frame(cx);
            w.click(("folder-row", 0usize), cx);
        });
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            w.click(("folder-row", 2usize), cx);
        });
        cx.run_until_parked();

        // 启动批量运行：a/same.sas (ERROR), b/same.sas (风险 NOTE×6，raw errors=0), warn.sas (WARNING), clean.sas (OK)
        cx.update(|w, cx| {
            view.update(cx, |app, cx| {
                app.explorer.selected.clear();
                for p in [&a_same, &b_same, &warn_file, &clean_file] {
                    app.explorer.selected.insert(p.clone());
                }
                app.run_explorer_selected(w, cx);
            });
        });
        cx.run_until_parked();

        // 按 explorer 实际提交顺序喂入对应结果
        let submit_log = |path: &Path| {
            if path == a_same {
                "1          data a;\n2            bad_stmt;\nERROR 180-322: Statement is not valid.\n3          run;\n".to_string()
            } else if path == b_same {
                "NOTE: Variable x is uninitialized.\n".repeat(6)
            } else if path == warn_file {
                "WARNING: check output.\n".to_string()
            } else {
                "NOTE: ok.\n".to_string()
            }
        };
        for _ in 0..4 {
            while commands.try_recv().is_ok() {}
            let current = cx.update(|_, cx| {
                view.read(cx).submitted_batch.as_ref().unwrap().path.clone()
            });
            let log = submit_log(&current);
            cx.update(|w, cx| view.update(cx, |app, cx| {
                app.on_engine_event(EngineEvent::RunStarted { debug: false }, w, cx);
                app.on_engine_event(EngineEvent::RunFinished {
                    log, listing: String::new(), elapsed: Default::default(),
                    datasets: Ok(vec![]), libraries: Ok(vec![]),
                }, w, cx);
            }));
            cx.run_until_parked();
        }

        let (err_key, snap_all) = cx.update(|_, cx| {
            let app = view.read(cx);
            let err_item = app.batch_history.iter().find(|r| r.item.path == a_same).unwrap();
            let note_item = app.batch_history.iter().find(|r| r.item.path == b_same).unwrap();
            let note_digest = note_item.digest.as_ref().unwrap();
            assert_eq!(note_digest.errors, 0);
            assert_eq!(note_digest.warnings, 0);
            assert_eq!(note_digest.risk_note_groups, 1);
            assert_eq!(note_digest.risk_note_occurrences, 6);
            (err_item.item.key, app.build_batch_overview(crate::batch_overview::BatchFilter::default()))
        });
        assert_eq!(snap_all.total_programs, 4);
        assert_eq!(snap_all.issue_programs, 3);
        assert_eq!(snap_all.error_programs, 1);
        assert_eq!(snap_all.warning_programs, 1);
        assert_eq!(snap_all.risk_note_programs, 1);

        // 打开质量总览标签页并切换“只看问题”
        cx.update(|w, cx| {
            view.update(cx, |app, cx| {
                app.active_view = ActivityView::Run;
                app.sidebar_visible = true;
                cx.notify();
            });
            w.render_frame(cx);
            w.click("batch-open-overview", cx);
        });
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            assert!(view.read(cx).active_tab().is_some_and(super::Tab::is_batch_overview));
            assert!(w.try_find("batch-overview-pane").is_some());
            w.click("overview-issues-only", cx);
        });
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            let app = view.read(cx);
            assert!(app.batch_filter.issues_only);
            let filtered = app.build_batch_overview(app.batch_filter);
            assert_eq!(filtered.rows.len(), 3);
            assert!(filtered.rows.iter().all(|r| r.has_issue));
        });

        // 从总览点击打开 a/same.sas 的首条诊断并定位到源码
        let err_diag_row = cx.update(|_, cx| {
            let app = view.read(cx);
            let row = app
                .build_batch_overview(app.batch_filter)
                .rows
                .into_iter()
                .find(|r| r.path == a_same)
                .unwrap();
            assert_eq!(row.next_action_label, "打开首条诊断");
            row.first_diagnostic_row
        });
        cx.update(|w, cx| view.update(cx, |app, cx| {
            app.open_batch_diagnostic(err_key, &a_same, err_diag_row, w, cx);
        }));
        cx.run_until_parked();
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert_eq!(app.active_tab().and_then(|t| t.path.as_ref()), Some(&a_same));
            assert!(app.bottom_tab == super::BottomTab::Log);
            assert_eq!(app.log_index.filter, Some(super::LogFilter::Diagnostics));
            assert_eq!(app.log_index.batch_key, Some(err_key));
        });

        // 对同一文件再次运行 F3 后，旧 BatchKey 摘要仍保留但标为“原日志不可用”，不会串到新一轮日志
        press(cx, "f3");
        cx.update(|w, cx| view.update(cx, |app, cx| {
            app.on_engine_event(EngineEvent::RunFinished {
                log: "NOTE: clean rerun.\n".into(), listing: String::new(), elapsed: Default::default(),
                datasets: Ok(vec![]), libraries: Ok(vec![]),
            }, w, cx);
            assert!(!app.batch_log_available(err_key, &a_same));
            let snap = app.build_batch_overview(crate::batch_overview::BatchFilter::default());
            let old_row = snap.rows.iter().find(|r| r.batch == err_key.batch && r.ordinal == err_key.ordinal).unwrap();
            assert_eq!(old_row.next_action_label, "原日志不可用");
            assert_eq!(old_row.digest.as_ref().unwrap().errors, 1);
            app.open_batch_diagnostic(err_key, &a_same, err_diag_row, w, cx);
            assert!(app.status_detail.contains("原日志不可用"));
        }));

        // 超过 BATCH_HISTORY_LIMIT 后显示淘汰告警横幅
        cx.update(|w, cx| {
            view.update(cx, |app, cx| {
                for ordinal in 0..=super::BATCH_HISTORY_LIMIT {
                    app.record_batch_result(
                        super::BatchItem {
                            monitor: Default::default(),
                            guard: None,
                            key: super::BatchKey { batch: 99, ordinal },
                            path: clean_file.clone(),
                            source: "磁盘",
                        },
                        successful_run(),
                    );
                }
                app.open_batch_overview_tab(cx);
            });
            w.render_frame(cx);
            assert!(w.try_find("overview-evicted-banner").is_some());
        });

        // 切换工作区后清空旧项目记录与淘汰计数
        cx.update(|w, cx| view.update(cx, |app, cx| {
            app.open_project_path(&other_dir.path().to_string_lossy(), w, cx);
        }));
        cx.run_until_parked();
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert!(app.batch_history.is_empty());
            assert!(app.batch_evicted.is_empty());
            assert!(!app.batch_filter.is_active());
        });
    }

    #[gpui_kit::test]
    fn dataset_properties_variable_structure_search_copy_and_on_demand_load(
        cx: &mut TestAppContext,
    ) {
        use crate::annotations::ColumnMeta;
        let dir = tempfile::tempdir().unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (commands, events) = mock_iom(&view, cx);

        let datasets = vec![
            DatasetInfo {
                lib: "WORK".into(),
                name: "A".into(),
                label: "人口学".into(),
                nobs: 10,
                nvar: 3,
                updated: true,
            },
            DatasetInfo {
                lib: "WORK".into(),
                name: "B".into(),
                label: "未缓存".into(),
                nobs: 5,
                nvar: 2,
                updated: true,
            },
        ];
        events.try_send(EngineEvent::RunFinished {
            log: String::new(),
            listing: String::new(),
            elapsed: Default::default(),
            datasets: Ok(datasets),
            libraries: Ok(vec![]),
        }).unwrap();
        cx.run_until_parked();
        while commands.try_recv().is_ok() {}

        // 仅预缓存 WORK.A 的变量结构，不加载任何数据行
        cx.update(|_, cx| {
            let mut cat = view.read(cx).dataset_catalog.write().unwrap();
            cat.set_libraries(vec!["WORK".into()]);
            cat.set_columns(
                "WORK",
                "A",
                vec![
                    ColumnMeta { name: "USUBJID".into(), is_char: true, length: 40, format: "$40.".into() },
                    ColumnMeta { name: "AGE".into(), is_char: false, length: 8, format: "BEST12.".into() },
                    ColumnMeta { name: "SEX".into(), is_char: true, length: 1, format: "$1.".into() },
                ],
            );
        });

        // 打开 WORK.A 属性 dialog：不会自动发命令
        cx.update(|w, cx| {
            view.update(cx, |app, cx| {
                app.dataset_selection.rows.clear();
                app.dataset_selection.rows.insert(0);
                app.show_dataset_properties(w, cx);
            });
            w.render_frame(cx);
            assert!(w.try_find("dataset-vars-list").is_some());
            assert!(commands.try_recv().is_err());
        });

        // 搜索 "age" 并复制变量名 / 结构
        cx.update(|w, cx| {
            let props = view.read(cx).active_properties_view.as_ref().unwrap().upgrade().unwrap();
            let search = props.read(cx).search_input.clone();
            search.update(cx, |s, cx| s.set_value("age", w, cx));
            w.render_frame(cx);
            w.click("dataset-vars-copy", cx);
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(cx.read_from_clipboard().unwrap().text().as_deref(), Some("AGE"));
        });
        cx.update(|w, cx| w.click("dataset-vars-copy-tsv", cx));
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(
                cx.read_from_clipboard().unwrap().text().as_deref(),
                Some("列名\t类型\t长度\t格式\nAGE\t数值\t8\tBEST12.")
            );
        });
        press(cx, "escape");

        // 打开未缓存的 WORK.B 属性 dialog：仍不自动发命令，点击“加载变量结构”才按需请求
        cx.update(|w, cx| {
            view.update(cx, |app, cx| {
                app.dataset_selection.rows.clear();
                app.dataset_selection.rows.insert(1);
                app.show_dataset_properties(w, cx);
            });
            w.render_frame(cx);
            assert!(w.try_find("dataset-vars-load").is_some());
            assert!(commands.try_recv().is_err());
            w.click("dataset-vars-load", cx);
        });
        cx.run_until_parked();
        assert!(matches!(
            commands.try_recv(),
            Ok(Command::LoadDatasetColumns { lib, name }) if lib == "WORK" && name == "B"
        ));

        // 引擎返回列元数据后，打开的 dialog 自动刷新显示列列表
        events.try_send(EngineEvent::DatasetColumnsLoaded {
            lib: "WORK".into(),
            name: "B".into(),
            result: Ok(vec![
                ColumnMeta { name: "VISIT".into(), is_char: true, length: 20, format: "$20.".into() },
                ColumnMeta { name: "VAL".into(), is_char: false, length: 8, format: "8.2".into() },
            ]),
        }).unwrap();
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            assert!(w.try_find("dataset-vars-load").is_none());
            assert!(w.try_find("dataset-vars-list").is_some());
        });
    }

    #[gpui_kit::test]
    fn qc_summary_multi_pair_incomplete_stale_csv_export_and_temp_cleanup(
        cx: &mut TestAppContext,
    ) {
        use crate::diff::engine::{compare_full, Cell, CompareRequest, Dataset};
        use crate::qc_summary::{summarize_program_qc, QcCompareMode, QcRollupKind, QcTaskStatus};

        let dir = tempfile::tempdir().unwrap();
        let prog = dir.path().join("qc_prog.sas");
        fs::write(&prog, "proc compare base=PROD.A compare=QC.A; run;\n").unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (commands, events) = mock_iom(&view, cx);

        // 1. 批量运行 qc_prog.sas，触发两组 ProcCompareDetected
        cx.update(|w, cx| {
            view.update(cx, |app, cx| {
                app.explorer.selected.clear();
                app.explorer.selected.insert(prog.clone());
                app.run_explorer_selected(w, cx);
            });
        });
        cx.run_until_parked();
        while commands.try_recv().is_ok() {}

        let batch_key = cx.update(|_, cx| {
            view.read(cx).submitted_batch.as_ref().unwrap().key
        });
        let req1 = CompareRequest {
            base_lib: "PROD".into(),
            base_name: "A".into(),
            comp_lib: "QC".into(),
            comp_name: "A".into(),
            keys: vec!["ID".into()],
            tolerance: 0.0,
        };
        let req2 = CompareRequest {
            base_lib: "PROD".into(),
            base_name: "B".into(),
            comp_lib: "QC".into(),
            comp_name: "B".into(),
            keys: vec!["ID".into()],
            tolerance: 0.0,
        };

        events
            .try_send(EngineEvent::RunStarted { debug: false })
            .unwrap();
        events
            .try_send(EngineEvent::ProcCompareDetected(vec![req1.clone(), req2.clone()]))
            .unwrap();
        events
            .try_send(EngineEvent::RunFinished {
                log: "NOTE: ok.\n".into(),
                listing: String::new(),
                elapsed: Default::default(),
                datasets: Ok(vec![]),
                libraries: Ok(vec![]),
            })
            .unwrap();
        cx.run_until_parked();
        while commands.try_recv().is_ok() {}

        // 2. Pair 1 切换为全量模式并完成（0 差异 -> RawValuesEqual）
        let pair1_nav_id = cx.update(|w, cx| {
            let tab = view
                .read(cx)
                .groups
                .iter()
                .flat_map(|g| &g.tabs)
                .find(|t| t.title == "QC: PROD.A vs QC.A")
                .unwrap();
            let nid = tab.nav_id;
            let super::TabContent::Diff(dv) = &tab.content else { panic!() };
            let dv = dv.clone();
            let gid = view.read(cx).active_group_id;
            let ti = view.read(cx).groups[0].tabs.iter().position(|t| t.nav_id == nid).unwrap();
            view.update(cx, |app, cx| app.activate_tab(gid, ti, w, cx));
            w.render_frame(cx);
            w.click("diff-full-mode", cx);
            w.render_frame(cx);
            w.click("diff-run", cx);
            let _ = dv;
            nid
        });
        cx.run_until_parked();
        let seq1 = match commands.try_recv() {
            Ok(Command::FullDiff { seq, .. }) => seq,
            _ => panic!("expected FullDiff for pair1"),
        };
        let names = ["ID".to_string(), "VAL".to_string()];
        let equal_rows = || (0..3).map(|i| Ok(vec![Cell::number(i as f64), Cell::number(10.0)]));
        let report1 = compare_full(
            &names,
            &names,
            equal_rows(),
            equal_rows(),
            &["ID".into()],
            &Default::default(),
            0.0,
            |_, _| true,
        )
        .unwrap();
        events
            .try_send(EngineEvent::FullDiffLoaded {
                seq: seq1,
                result: Ok(report1),
            })
            .unwrap();
        cx.run_until_parked();

        // 3. Pair 2 切换为全量模式后取消（Cancelled）
        cx.update(|w, cx| {
            let gid = view.read(cx).active_group_id;
            let ti = view.read(cx).groups[0]
                .tabs
                .iter()
                .position(|t| t.title == "QC: PROD.B vs QC.B")
                .unwrap();
            view.update(cx, |app, cx| app.activate_tab(gid, ti, w, cx));
            w.render_frame(cx);
            w.click("diff-full-mode", cx);
            w.render_frame(cx);
            w.click("diff-run", cx);
        });
        cx.run_until_parked();
        let seq2 = match commands.try_recv() {
            Ok(Command::FullDiff { seq, .. }) => seq,
            _ => panic!("expected FullDiff for pair2"),
        };
        cx.update(|w, cx| {
            w.render_frame(cx);
            w.click("diff-full-cancel", cx);
        });
        cx.run_until_parked();

        // 同一程序一组全量无差异、一组已取消 => 汇总必须为“未完成”（且切换模式取消的初始快速任务也会如实记录）
        cx.update(|_, cx| {
            let app = view.read(cx);
            let rollup = summarize_program_qc(
                &app.qc_records,
                app.workspace_epoch,
                app.session_epoch,
                batch_key.batch,
                batch_key.ordinal,
            );
            assert_eq!(rollup.kind, QcRollupKind::Incomplete);
            assert!(rollup.label.contains("1 项无差异") && rollup.label.contains("已取消"), "{}", rollup.label);
            assert!(app.qc_records.iter().any(|r| r.seq == seq1 && r.status == QcTaskStatus::RawValuesEqual && r.mode == QcCompareMode::Full));
            assert!(app.qc_records.iter().any(|r| r.seq == seq2 && r.status == QcTaskStatus::Cancelled && r.mode == QcCompareMode::Full));
        });

        // 4. 手工比较（截断快速模式）单独列出，不猜测归属到程序
        cx.update(|w, cx| {
            view.update(cx, |app, cx| app.open_diff_tab(None, w, cx));
            let super::TabContent::Diff(dv) = &view.read(cx).active_tab().unwrap().content else { panic!() };
            let dv = dv.clone();
            dv.update(cx, |v, cx| {
                v.left_lib = "WORK".into();
                v.left_ds = "M1".into();
                v.right_lib = "WORK".into();
                v.right_ds = "M2".into();
                cx.notify();
            });
            w.render_frame(cx);
            w.click("diff-run", cx);
        });
        cx.run_until_parked();
        let (manual_seq, manual_req) = match commands.try_recv() {
            Ok(Command::LoadDiff { seq, req, .. }) => (seq, req),
            _ => panic!("expected LoadDiff for manual compare"),
        };
        let truncated_ds = Dataset {
            names: vec!["ID".into(), "V".into()],
            rows: 2,
            columns: vec![
                vec![Cell::number(1.0), Cell::number(2.0)],
                vec![Cell::number(1.0), Cell::number(2.0)],
            ],
            truncated: true,
            ..Default::default()
        };
        events
            .try_send(EngineEvent::DiffLoaded {
                seq: manual_seq,
                req: manual_req,
                result: Ok((truncated_ds.clone(), truncated_ds)),
            })
            .unwrap();
        cx.run_until_parked();
        cx.update(|_, cx| {
            let app = view.read(cx);
            let manual_rec = app.qc_records.iter().find(|r| r.seq == manual_seq).unwrap();
            assert!(manual_rec.origin.batch.is_none());
            assert!(manual_rec.origin.program_display.is_none());
            assert_eq!(manual_rec.status, QcTaskStatus::PartialNoDiffs);
        });

        // 5. 关闭 Pair 1 全量报告标签页后，汇总摘要依然保留且不持有 FullReport
        cx.update(|w, cx| {
            view.update(cx, |app, cx| app.close_confirmed_tab(pair1_nav_id, w, cx));
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert!(app.qc_records.iter().any(|r| r.seq == seq1 && r.status == QcTaskStatus::RawValuesEqual));
            assert!(!app.qc_origins.contains_key(&pair1_nav_id));
        });

        // 6. 打开批次质量总览并导出 UTF-8 CSV（校验不覆盖、无绝对路径）
        let csv_path = dir.path().join("qc-summary.csv");
        let csv_path_dup = csv_path.clone();
        cx.update(|w, cx| {
            view.update(cx, |app, cx| {
                app.open_batch_overview_tab(cx);
                app.export_qc_summary_csv_to(std::future::ready(Some(csv_path.clone())), cx);
            });
            w.render_frame(cx);
            assert!(w.try_find("overview-qc-section").is_some());
        });
        cx.run_until_parked();
        let csv = fs::read_to_string(&csv_path).unwrap();
        assert!(csv.starts_with('\u{feff}'));
        assert!(csv.contains("qc_prog.sas"));
        assert!(!csv.contains(&dir.path().display().to_string()));
        assert!(csv.contains("所选列原始值无差异"));
        assert!(csv.contains("已取消"));
        assert!(csv.contains("部分范围，未发现差异"));

        // 二次导出到同一文件必须报错且不覆盖
        cx.update(|_, cx| {
            view.update(cx, |app, cx| {
                app.export_qc_summary_csv_to(std::future::ready(Some(csv_path_dup)), cx);
            });
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert!(matches!(
                &view.read(cx).qc_export_notice,
                Some(Err(msg)) if msg.contains("不覆盖")
            ));
        });
        assert_eq!(fs::read_to_string(&csv_path).unwrap(), csv);
    }

    #[gpui_kit::test]
    fn dataset_lineage_impact_unsaved_override_cycles_and_no_sas_submit(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path();

        let d_dm = ws.join("d_dm.sas");
        let adsl = ws.join("adsl.sas");
        let t_01 = ws.join("t_01.sas");
        let cyc_a = ws.join("cyc_a.sas");
        let cyc_b = ws.join("cyc_b.sas");
        let dyn_p = ws.join("dyn.sas");
        let w1 = ws.join("w1.sas");
        let w2 = ws.join("w2.sas");

        fs::write(
            &d_dm,
            "/* data sdtm.fake_comment; set raw.fake; run; */\ndata sdtm.dm sdtm.dm_extra;\n    set raw.dm(where=(age>18));\nrun;\ndata work.dl;\n    input x $;\ndatalines;\ndata sdtm.fake_dl;\n;\n",
        )
        .unwrap();
        fs::write(
            &adsl,
            "proc sql;\n    create table adam.adsl as\n    select a.usubjid from sdtm.dm a\n    left join (select usubjid from raw.ex) b on a.usubjid = b.usubjid;\nquit;\n",
        )
        .unwrap();
        fs::write(&t_01, "proc means data=adam.adsl noprint;\n    output out=work.t01;\nrun;\n").unwrap();
        fs::write(&cyc_a, "data sdtm.cyc2; set sdtm.cyc1; run;\n").unwrap();
        fs::write(&cyc_b, "data sdtm.cyc1; set sdtm.cyc2; run;\n").unwrap();
        fs::write(&dyn_p, "data &outlib..&ds; set sdtm.dm; run;\n").unwrap();
        fs::write(&w1, "data work.tmp; set raw.dm; run;\n").unwrap();
        fs::write(&w2, "data adam.should_not_link; set work.tmp; run;\n").unwrap();

        let (view, cx) = open_workspace(cx, ws);
        let (commands, events) = mock_iom(&view, cx);
        while commands.try_recv().is_ok() {}
        cx.update(|w, cx| {
            view.update(cx, |app, cx| {
                app.open_lineage_tab(Some("SDTM.DM".into()), w, cx);
            });
        });
        cx.run_until_parked();

        // 1. 校验 SDTM.DM 上游/直接下游/间接下游/动态未解析/假注释过滤/WORK 隔离
        cx.update(|w, cx| {
            w.render_frame(cx);
            assert!(w.try_find("lineage-pane").is_some());
            let app = view.read(cx);
            let res = app.lineage_index.query_dataset(&crate::lineage::DatasetId::new("SDTM", "DM"));
            assert_eq!(res.upstream_producers.iter().map(|p| p.display_name.as_str()).collect::<Vec<_>>(), vec!["d_dm.sas"]);
            let direct: Vec<&str> = res.downstream_direct.iter().map(|p| p.display_name.as_str()).collect();
            assert!(direct.contains(&"adsl.sas"), "direct={direct:?}");
            assert!(direct.contains(&"dyn.sas"), "direct={direct:?}");
            let indirect: Vec<&str> = res.downstream_indirect.iter().map(|p| p.display_name.as_str()).collect();
            assert_eq!(indirect, vec!["t_01.sas"]);
            assert!(res.unresolved_dynamic.iter().any(|d| d.raw_expr.contains("&outlib")));
            let known_keys: Vec<String> = app.lineage_index.known_datasets().into_iter().map(|d| d.key()).collect();
            assert!(!known_keys.contains(&"SDTM.FAKE_COMMENT".to_string()));
            assert!(!known_keys.contains(&"SDTM.FAKE_DL".to_string()));

            // RAW.DM 不得经 WORK.TMP 跨文件串联到 w2.sas
            let raw_res = app.lineage_index.query_dataset(&crate::lineage::DatasetId::new("RAW", "DM"));
            assert!(!raw_res.downstream_indirect.iter().any(|p| p.display_name == "w2.sas"));

            // 循环依赖检测并终止
            let cyc_res = app.lineage_index.query_dataset(&crate::lineage::DatasetId::new("SDTM", "CYC1"));
            assert!(!cyc_res.cycles.is_empty());
        });

        // 2. 打开 adsl.sas 做未保存修改：改为读取 SDTM.AE 而非 SDTM.DM
        cx.update(|w, cx| {
            view.update(cx, |app, cx| {
                app.open_paths(&[adsl.clone()], None, None, w, cx);
            });
        });
        cx.run_until_parked();
        cx.update(|w, cx| {
            let editor = view.read(cx).active_tab().unwrap().editor().unwrap().clone();
            editor.update(cx, |state, cx| {
                state.replace_all("data adam.adsl; set sdtm.ae; run;\n".to_string(), w, cx);
            });
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let app = view.read(cx);
            let dm_res = app.lineage_index.query_dataset(&crate::lineage::DatasetId::new("SDTM", "DM"));
            assert!(!dm_res.downstream_direct.iter().any(|p| p.display_name == "adsl.sas"));
            let ae_res = app.lineage_index.query_dataset(&crate::lineage::DatasetId::new("SDTM", "AE"));
            assert!(ae_res.downstream_direct.iter().any(|p| p.display_name == "adsl.sas" && p.from_unsaved_tab));
        });

        // 3. 模拟 RunFinished 观察到运行时输出 SDTM.RUNTIME_ONLY（不反推输入）
        cx.update(|_, cx| {
            view.update(cx, |app, _| {
                app.submitted_files.push_back(Some(d_dm.clone()));
            });
        });
        events
            .try_send(EngineEvent::RunFinished {
                log: String::new(),
                listing: String::new(),
                elapsed: std::time::Duration::from_millis(12),
                datasets: Ok(vec![crate::sas::engine::DatasetInfo {
                    lib: "SDTM".into(),
                    name: "RUNTIME_ONLY".into(),
                    label: String::new(),
                    nobs: 3,
                    nvar: 2,
                    updated: true,
                }]),
                libraries: Ok(Vec::new()),
            })
            .unwrap();
        cx.run_until_parked();
        cx.update(|_, cx| {
            let app = view.read(cx);
            let rt_res = app.lineage_index.query_dataset(&crate::lineage::DatasetId::new("SDTM", "RUNTIME_ONLY"));
            assert_eq!(rt_res.upstream_producers.len(), 1);
            assert_eq!(
                rt_res.upstream_producers[0].evidence[0].source,
                crate::lineage::EvidenceSource::RuntimeObserved
            );
        });

        // 4. 切换工作区后旧血缘与运行时观察必须彻底清空
        let other = tempfile::tempdir().unwrap();
        cx.update(|w, cx| {
            view.update(cx, |app, cx| {
                if let Some(tab) = app.groups.iter_mut().flat_map(|g| &mut g.tabs).find(|t| t.dirty) {
                    tab.dirty = false;
                }
                app.open_project_path(&other.path().to_string_lossy(), w, cx);
            });
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert!(app.lineage_index.known_datasets().is_empty());
            assert_eq!(app.lineage_index.runtime_output_count(), 0);
        });

        // 5. 全过程绝不向 SAS 引擎发送 Command::Submit
        while let Ok(cmd) = commands.try_recv() {
            assert!(
                !matches!(cmd, crate::sas::engine::Command::Submit { .. }),
                "lineage analysis must NEVER submit SAS code"
            );
        }
    }

    #[gpui_kit::test]
    fn shortcuts_modal_and_lazy_lineage_flush_work(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let prog = dir.path().join("lazy.sas");
        fs::write(&prog, "data sdtm.before; set raw.in; run;\n").unwrap();

        let (view, cx) = open_workspace(cx, dir.path());

        // 1. 快捷键说明以弹窗打开且不污染 log_lines
        cx.update(|w, cx| {
            let log_len_before = view.read(cx).log_lines.len();
            view.update(cx, |app, cx| app.show_shortcuts(cx));
            w.render_frame(cx);
            assert!(view.read(cx).shortcuts_modal_open);
            assert!(w.try_find("shortcuts-modal").is_some());
            assert_eq!(view.read(cx).log_lines.len(), log_len_before);
            view.update(cx, |app, cx| app.dismiss_overlays(w, cx));
            w.render_frame(cx);
            assert!(!view.read(cx).shortcuts_modal_open);
            assert!(w.try_find("shortcuts-modal").is_none());
        });

        // 2. 未打开血缘标签页时编辑 SAS 文件：仅标脏，不立即同步解析
        cx.update(|w, cx| {
            view.update(cx, |app, cx| {
                app.open_paths(&[prog.clone()], None, None, w, cx);
            });
        });
        cx.run_until_parked();
        let nav_id = cx.update(|w, cx| {
            let tab = view.read(cx).active_tab().unwrap();
            let nid = tab.nav_id;
            let editor = tab.editor().unwrap().clone();
            editor.update(cx, |state, cx| {
                state.replace_all("data sdtm.after_lazy; set raw.in; run;\n".to_string(), w, cx);
            });
            nid
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert!(!app.has_open_lineage_tab());
            assert!(app.lineage_dirty_tabs.contains(&nav_id));
            assert!(app.lineage_index.query_dataset(&crate::lineage::DatasetId::new("SDTM", "AFTER_LAZY")).upstream_producers.is_empty());
        });

        // 3. 打开血缘标签页时自动 flush 脏标签并在后台完成解析
        cx.update(|w, cx| {
            view.update(cx, |app, cx| {
                app.open_lineage_tab(Some("SDTM.AFTER_LAZY".into()), w, cx);
            });
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let app = view.read(cx);
            assert!(!app.lineage_dirty_tabs.contains(&nav_id));
            let res = app.lineage_index.query_dataset(&crate::lineage::DatasetId::new("SDTM", "AFTER_LAZY"));
            assert_eq!(res.upstream_producers.len(), 1);
            assert!(res.upstream_producers[0].from_unsaved_tab);
        });
    }

    #[gpui_kit::test]
    fn saved_outputs_lru_budget_and_live_log_cap_work(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.sas");
        let b = dir.path().join("b.sas");
        let c = dir.path().join("c.sas");
        fs::write(&a, "data work.a; run;\n").unwrap();
        fs::write(&b, "data work.b; run;\n").unwrap();
        fs::write(&c, "data work.c; run;\n").unwrap();

        let (view, cx) = open_workspace(cx, dir.path());
        let (commands, events) = mock_iom(&view, cx);
        while commands.try_recv().is_ok() {}

        cx.update(|_, cx| {
            view.update(cx, |app, _| {
                app.live_log_budget_bytes = 1024;
                app.saved_outputs_budget_bytes = 1500;
            });
        });

        let run_file = |path: &Path, log_body: &str, cx: &mut VisualTestContext| {
            cx.update(|w, cx| {
                view.update(cx, |app, cx| {
                    app.open_paths(&[path.to_path_buf()], None, None, w, cx);
                });
            });
            cx.run_until_parked();
            cx.update(|w, cx| {
                view.update(cx, |app, cx| {
                    app.explorer.selected.clear();
                    app.explorer.selected.insert(path.to_path_buf());
                    app.run_explorer_selected(w, cx);
                });
            });
            cx.run_until_parked();
            while commands.try_recv().is_ok() {}
            events.try_send(EngineEvent::RunStarted { debug: false }).unwrap();
            events.try_send(EngineEvent::LogChunk(log_body.to_string())).unwrap();
            events
                .try_send(EngineEvent::RunFinished {
                    log: String::new(),
                    listing: String::new(),
                    elapsed: std::time::Duration::from_millis(5),
                    datasets: Ok(Vec::new()),
                    libraries: Ok(Vec::new()),
                })
                .unwrap();
            cx.run_until_parked();
        };

        // 1. 运行 a.sas（随后关闭）、b.sas（保持打开）、c.sas（当前激活）
        let filler = (0..12)
            .map(|i| format!("NOTE: fill line {i} {}\n", "p".repeat(60)))
            .collect::<String>();
        run_file(&a, &filler, cx);
        let a_nav = cx.update(|_, cx| {
            view.read(cx)
                .groups
                .iter()
                .flat_map(|g| &g.tabs)
                .find(|t| t.path.as_deref() == Some(a.as_path()))
                .unwrap()
                .nav_id
        });
        run_file(&b, &filler, cx);
        cx.update(|w, cx| {
            view.update(cx, |app, cx| app.close_confirmed_tab(a_nav, w, cx));
        });
        cx.run_until_parked();
        run_file(&c, &filler, cx);

        cx.update(|_, cx| {
            let app = view.read(cx);
            let a_scope = super::ProgramScope::file(&a);
            let b_scope = super::ProgramScope::file(&b);
            let c_scope = super::ProgramScope::file(&c);
            assert!(
                !app.saved_outputs.contains_key(&a_scope),
                "closed tab a.sas must be evicted first when over saved_outputs budget"
            );
            assert_eq!(app.active_output_scope, c_scope);
            assert!(
                app.saved_outputs.contains_key(&b_scope) || app.saved_outputs.is_empty(),
                "open tab b.sas should only be evicted after closed tab a.sas"
            );
            let a_hist_key = app
                .batch_history
                .iter()
                .find(|r| r.item.path == a)
                .unwrap()
                .item
                .key;
            assert!(!app.batch_log_available(a_hist_key, &a));
        });

        // 2. 单次运行日志超限时截断常规行，但保留末尾 ERROR 并保持原始错误计数完整
        let mut big_log = (0..40)
            .map(|i| format!("NOTE: spam {i} {}\n", "m".repeat(80)))
            .collect::<String>();
        big_log.push_str("ERROR: critical tail error\n");
        run_file(&c, &big_log, cx);

        cx.update(|_, cx| {
            let app = view.read(cx);
            assert!(app.log_truncated);
            assert_eq!(app.summary.errors, 1);
            assert!(app.log_lines.len() < 40);
            assert!(app.log_lines.iter().any(|l| l.text.contains("ERROR: critical tail error")));
            assert_eq!(app.log_index.errors.len(), 1);
        });
    }

    #[gpui_kit::test]
    fn remaining_optimizations_let_lineage_log_nav_and_col_stats_work(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path();
        let p_dm = ws.join("d_dm.sas");
        let p_adsl = ws.join("adsl.sas");
        fs::write(
            &p_dm,
            "%let outlib = sdtm;\n%let ds = dm;\ndata &outlib..&ds;\n    set raw.dm;\nrun;\n",
        )
        .unwrap();
        fs::write(&p_adsl, "data adam.adsl; set sdtm.dm; run;\n").unwrap();

        let (view, cx) = open_workspace(cx, ws);

        // 1. 同文件唯一 %let 展开 + 程序视角血缘影响面板
        cx.update(|w, cx| {
            view.update(cx, |app, cx| {
                app.open_program_lineage_tab(p_dm.clone(), w, cx);
            });
        });
        cx.run_until_parked();
        cx.update(|w, cx| {
            w.render_frame(cx);
            assert!(w.try_find("lineage-program-pane").is_some());
            let app = view.read(cx);
            let pres = app.lineage_index.query_program(&p_dm).unwrap();
            assert_eq!(pres.writes[0].dataset.key(), "SDTM.DM");
            assert_eq!(
                pres.writes[0].source,
                crate::lineage::EvidenceSource::SameFileMacroLet
            );
            assert_eq!(
                pres.downstream_direct
                    .iter()
                    .map(|p| p.display_name.as_str())
                    .collect::<Vec<_>>(),
                vec!["adsl.sas"]
            );
        });

        // 2. 日志上一处/下一处问题导航与环绕
        cx.update(|w, cx| {
            view.update(cx, |app, _cx| {
                app.bottom_tab = super::BottomTab::Log;
                app.panel_visible = true;
                app.push_log_lines(
                    super::LogKind::Normal,
                    "line 0\nline 1\nline 2\n",
                );
                app.push_log_lines(super::LogKind::Warning, "WARNING: first warn\n");
                app.push_log_lines(super::LogKind::Normal, "line 4\n");
                app.push_log_lines(super::LogKind::Error, "ERROR: second err\n");
            });
            w.render_frame(cx);
            assert!(w.try_find("log-prev-issue").is_some());
            assert!(w.try_find("log-next-issue").is_some());

            view.update(cx, |app, cx| app.jump_log_issue(true, w, cx));
            assert_eq!(view.read(cx).log_jump.map(|p| p.row), Some(3));
            view.update(cx, |app, cx| app.jump_log_issue(true, w, cx));
            assert_eq!(view.read(cx).log_jump.map(|p| p.row), Some(5));
            // 环绕到首处
            view.update(cx, |app, cx| app.jump_log_issue(true, w, cx));
            assert_eq!(view.read(cx).log_jump.map(|p| p.row), Some(3));
            // 反向环绕到末处
            view.update(cx, |app, cx| app.jump_log_issue(false, w, cx));
            assert_eq!(view.read(cx).log_jump.map(|p| p.row), Some(5));
        });

        // 3. 数据集单列快速统计弹窗打开与 Esc 关闭
        let stats = crate::dataset_grid::compute_column_quick_stats(
            "ADAM.ADSL".into(),
            "AGE".into(),
            10,
            ["20", "30", ".", "40"].iter().copied(),
        );
        cx.update(|w, cx| {
            view.update(cx, |app, cx| app.open_column_stats_modal(stats, cx));
            w.render_frame(cx);
            assert!(w.try_find("column-stats-modal").is_some());
            assert!(view.read(cx).column_stats_modal.as_ref().unwrap().is_partial_sample);
            view.update(cx, |app, cx| app.dismiss_overlays(w, cx));
            w.render_frame(cx);
            assert!(view.read(cx).column_stats_modal.is_none());
            assert!(w.try_find("column-stats-modal").is_none());
        });
    }

    #[gpui_kit::test]
    fn tfl_builder_socpt_pickers_generate_preview_and_repack_without_overflow(
        cx: &mut TestAppContext,
    ) {
        use crate::annotations::ColumnMeta;
        use crate::sas::engine::{Command, DatasetInfo, EngineEvent, LibraryInfo};
        use crate::tfl::socpt::{DenomRecord, EventRecord, SocPtRawData, TableLang};

        let dir = tempfile::tempdir().unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (commands, events) = mock_iom(&view, cx);

        // 先下发逻辑库 ADAM
        events
            .try_send(EngineEvent::WorkspaceReady {
                info: "mock-sas".into(),
                libraries: Ok(vec![LibraryInfo {
                    name: "ADAM".into(),
                    alias_group: None,
                }]),
            })
            .unwrap();
        cx.run_until_parked();

        // 点击「库 (Libraries)」面板上的「出表」按钮
        cx.update(|w, cx| {
            w.render_frame(cx);
            w.click("libraries-tfl", cx);
            w.render_frame(cx);
        });
        cx.run_until_parked();

        let tfl = cx.update(|_, cx| {
            let tab = view.read(cx).active_tab().unwrap();
            assert!(tab.is_tfl_builder());
            let super::TabContent::TflBuilder(tv) = &tab.content else {
                panic!("expected TflBuilder tab");
            };
            let v = tv.read(cx);
            assert_eq!(v.denom_lib, "ADAM");
            assert_eq!(v.denom_ds, "ADSL");
            assert_eq!(v.denom_trt_num, "TRT01AN");
            assert_eq!(v.denom_trt_label, "TRT01A");
            tv.clone()
        });

        // 清空触发的成员请求，返回 ADAM.ADSL 与 ADAM.ADAE
        while commands.try_recv().is_ok() {}
        events
            .try_send(EngineEvent::LibraryMembers {
                lib: "ADAM".into(),
                result: Ok(vec![
                    DatasetInfo { lib: "ADAM".into(), name: "ADSL".into(), ..Default::default() },
                    DatasetInfo { lib: "ADAM".into(), name: "ADAE".into(), ..Default::default() },
                ]),
            })
            .unwrap();
        cx.run_until_parked();

        // 应自动选中 ADAM.ADAE
        cx.update(|_, cx| {
            let v = tfl.read(cx);
            assert_eq!(v.event_lib, "ADAM");
            assert_eq!(v.event_ds, "ADAE");
        });

        // 返回 ADSL 与 ADAE 变量元数据
        let col = |name: &str, is_char: bool| ColumnMeta {
            name: name.into(),
            is_char,
            length: 40,
            format: String::new(),
        };
        events
            .try_send(EngineEvent::DatasetColumnsLoaded {
                lib: "ADAM".into(),
                name: "ADSL".into(),
                result: Ok(vec![
                    col("USUBJID", true),
                    col("TRT01AN", false),
                    col("TRT01A", true),
                    col("SAFFL", true),
                ]),
            })
            .unwrap();
        events
            .try_send(EngineEvent::DatasetColumnsLoaded {
                lib: "ADAM".into(),
                name: "ADAE".into(),
                result: Ok(vec![
                    col("USUBJID", true),
                    col("AEBODSYS", true),
                    col("AEDECOD", true),
                    col("TRTEMFL", true),
                ]),
            })
            .unwrap();
        cx.run_until_parked();

        while commands.try_recv().is_ok() {}
        cx.update(|w, cx| {
            tfl.update(cx, |v, cx| v.trigger_generate(false, w, cx));
        });
        cx.run_until_parked();

        let fetch_seq = match commands.try_recv() {
            Ok(Command::FetchSocPtData { seq, req }) => {
                assert_eq!(req.denom_lib, "ADAM");
                assert_eq!(req.denom_ds, "ADSL");
                assert_eq!(req.denom_trt_num, "TRT01AN");
                assert_eq!(req.denom_trt_label, "TRT01A");
                assert_eq!(req.event_lib, "ADAM");
                assert_eq!(req.event_ds, "ADAE");
                assert_eq!(req.event_soc, "AEBODSYS");
                assert_eq!(req.event_pt, "AEDECOD");
                seq
            }
            _ => panic!("expected FetchSocPtData"),
        };

        // 构造 3 组（1, 2, 10）、60 条中英双语 SOC/PT 记录，确保跨多页且零超页
        let mut denom = Vec::new();
        for i in 0..30 {
            let (n, l) = match i % 3 {
                0 => (1.0, "安慰剂"),
                1 => (2.0, "低剂量"),
                _ => (10.0, "高剂量"),
            };
            denom.push(DenomRecord {
                usubjid: format!("S{i:03}"),
                trt_num: Some(n),
                trt_num_text: format!("{}", n as i32),
                trt_label: l.into(),
            });
        }
        let mut evs = Vec::new();
        for s in 0..5 {
            for p in 0..11 {
                evs.push(EventRecord {
                    usubjid: format!("S{:03}", (s * 7 + p * 3) % 30),
                    soc: format!("系统器官分类 {s}"),
                    pt: format!("首选术语 {s}-{p}"),
                    trt_num: None,
                    trt_num_text: String::new(),
                    trt_label: String::new(),
                });
            }
        }
        events
            .try_send(EngineEvent::SocPtDataLoaded {
                seq: fetch_seq,
                result: Ok(SocPtRawData {
                    denom,
                    events: evs,
                    denom_truncated: false,
                    event_truncated: false,
                }),
            })
            .unwrap();
        cx.run_until_parked();

        // 等后台排版任务及内嵌 RtfPreviewView 加载完成
        for _ in 0..20 {
            let ready = cx.update(|w, cx| {
                w.render_frame(cx);
                let v = tfl.read(cx);
                v.is_ready() && v.preview_is_ready(cx)
            });
            if ready {
                break;
            }
            cx.run_until_parked();
        }
        cx.update(|_, cx| {
            let v = tfl.read(cx);
            assert!(v.is_ready());
            assert!(v.preview_is_ready(cx));
            let g = v.generated.as_ref().unwrap();
            assert!(g.planned_pages >= 2, "expected >=2 pages, got {}", g.planned_pages);
            assert_eq!(g.actual_pages, g.planned_pages);
            let sum = v.summary.as_ref().unwrap();
            assert_eq!(
                sum.arms.iter().map(|a| a.label.as_str()).collect::<Vec<_>>(),
                vec!["安慰剂", "低剂量", "高剂量"]
            );
        });

        // 切换语言为 English：应在本地直接重排，不向 SAS 引擎发送新的 FetchSocPtData
        while commands.try_recv().is_ok() {}
        cx.update(|w, cx| {
            tfl.update(cx, |v, cx| v.set_lang_for_test(TableLang::English, w, cx));
        });
        cx.run_until_parked();
        assert!(commands.try_recv().is_err(), "local repack must not refetch from SAS");
        cx.update(|_, cx| {
            let v = tfl.read(cx);
            let g = v.generated.as_ref().unwrap();
            assert_eq!(g.actual_pages, g.planned_pages);
            assert!(String::from_utf8_lossy(&g.bytes).contains("Page "));
        });
    }

    #[gpui_kit::test]
    fn tfl_builder_shift_module_switch_pickers_generate_and_local_repack(
        cx: &mut TestAppContext,
    ) {
        use crate::annotations::ColumnMeta;
        use crate::sas::engine::{Command, DatasetInfo, EngineEvent, LibraryInfo};
        use crate::tfl::TflModule;
        use crate::tfl::shift::{ShiftDenomMode, ShiftRawData, ShiftRecord};
        use crate::tfl::socpt::{DenomRecord, TableLang};

        let dir = tempfile::tempdir().unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (commands, events) = mock_iom(&view, cx);

        events
            .try_send(EngineEvent::WorkspaceReady {
                info: "mock-sas".into(),
                libraries: Ok(vec![LibraryInfo {
                    name: "ADAM".into(),
                    alias_group: None,
                }]),
            })
            .unwrap();
        cx.run_until_parked();

        cx.update(|w, cx| {
            w.render_frame(cx);
            w.click("libraries-tfl", cx);
            w.render_frame(cx);
        });
        cx.run_until_parked();

        let tfl = cx.update(|_, cx| {
            let tab = view.read(cx).active_tab().unwrap();
            let super::TabContent::TflBuilder(tv) = &tab.content else {
                panic!("expected TflBuilder tab");
            };
            tv.clone()
        });

        while commands.try_recv().is_ok() {}
        events
            .try_send(EngineEvent::LibraryMembers {
                lib: "ADAM".into(),
                result: Ok(vec![
                    DatasetInfo { lib: "ADAM".into(), name: "ADSL".into(), ..Default::default() },
                    DatasetInfo { lib: "ADAM".into(), name: "ADLB".into(), ..Default::default() },
                ]),
            })
            .unwrap();
        cx.run_until_parked();

        let col = |name: &str, is_char: bool| ColumnMeta {
            name: name.into(),
            is_char,
            length: 40,
            format: String::new(),
        };
        events
            .try_send(EngineEvent::DatasetColumnsLoaded {
                lib: "ADAM".into(),
                name: "ADSL".into(),
                result: Ok(vec![
                    col("USUBJID", true),
                    col("TRT01AN", false),
                    col("TRT01A", true),
                    col("SAFFL", true),
                ]),
            })
            .unwrap();
        events
            .try_send(EngineEvent::DatasetColumnsLoaded {
                lib: "ADAM".into(),
                name: "ADLB".into(),
                result: Ok(vec![
                    col("USUBJID", true),
                    col("PARAM", true),
                    col("PARAMN", false),
                    col("BNRIND", true),
                    col("ANRIND", true),
                    col("AVISIT", true),
                    col("AVISITN", false),
                    col("ABLFL", true),
                ]),
            })
            .unwrap();
        cx.run_until_parked();

        // 切换到 Shift 偏移表模块
        cx.update(|w, cx| {
            w.render_frame(cx);
            w.click("tfl-mod-shift", cx);
            w.render_frame(cx);
        });
        cx.run_until_parked();

        cx.update(|_, cx| {
            let v = tfl.read(cx);
            assert_eq!(v.module, TflModule::Shift);
            assert_eq!(v.denom_lib, "ADAM");
            assert_eq!(v.denom_ds, "ADSL");
            assert_eq!(v.denom_trt_num, "TRT01AN");
            assert_eq!(v.denom_trt_label, "TRT01A");
            assert_eq!(v.shift_lib, "ADAM");
            assert_eq!(v.shift_ds, "ADLB");
            assert_eq!(v.shift_param, "PARAM");
            assert_eq!(v.shift_param_order, "PARAMN");
            assert_eq!(v.shift_baseline, "BNRIND");
            assert_eq!(v.shift_post, "ANRIND");
            assert_eq!(v.shift_visit, "AVISIT");
            assert_eq!(v.shift_visit_order, "AVISITN");
        });

        while commands.try_recv().is_ok() {}
        cx.update(|w, cx| {
            tfl.update(cx, |v, cx| v.trigger_generate(false, w, cx));
        });
        cx.run_until_parked();

        let fetch_seq = match commands.try_recv() {
            Ok(Command::FetchShiftData { seq, req }) => {
                assert_eq!(req.denom_lib, "ADAM");
                assert_eq!(req.denom_ds, "ADSL");
                assert_eq!(req.data_lib, "ADAM");
                assert_eq!(req.data_ds, "ADLB");
                assert_eq!(req.param_col, "PARAM");
                assert_eq!(req.param_order_col.as_deref(), Some("PARAMN"));
                assert_eq!(req.baseline_col, "BNRIND");
                assert_eq!(req.post_col, "ANRIND");
                assert_eq!(req.visit_col.as_deref(), Some("AVISIT"));
                assert_eq!(req.visit_order_col.as_deref(), Some("AVISITN"));
                seq
            }
            _ => panic!("expected FetchShiftData"),
        };

        let mut denom = Vec::new();
        for i in 0..30 {
            let (n, l) = match i % 3 {
                0 => (1.0, "安慰剂"),
                1 => (2.0, "低剂量"),
                _ => (10.0, "高剂量"),
            };
            denom.push(DenomRecord {
                usubjid: format!("S{i:03}"),
                trt_num: Some(n),
                trt_num_text: format!("{}", n as i32),
                trt_label: l.into(),
            });
        }
        let mut records = Vec::new();
        for pi in 0..6 {
            for i in 0..30 {
                records.push(ShiftRecord {
                    usubjid: format!("S{i:03}"),
                    param: format!("指标 {pi} (Lab Param {pi})"),
                    param_num: Some((pi + 1) as f64),
                    param_num_text: format!("{}", pi + 1),
                    baseline: ["LOW", "NORMAL", "HIGH"][i % 3].into(),
                    post: ["LOW", "NORMAL", "HIGH"][(i + pi) % 3].into(),
                    visit: "Week 4".into(),
                    visit_num: Some(4.0),
                    visit_num_text: "4".into(),
                    trt_num: None,
                    trt_num_text: String::new(),
                    trt_label: String::new(),
                });
            }
        }
        events
            .try_send(EngineEvent::ShiftDataLoaded {
                seq: fetch_seq,
                result: Ok(ShiftRawData {
                    denom,
                    records,
                    denom_truncated: false,
                    data_truncated: false,
                }),
            })
            .unwrap();
        cx.run_until_parked();

        for _ in 0..20 {
            let ready = cx.update(|w, cx| {
                w.render_frame(cx);
                let v = tfl.read(cx);
                v.is_ready() && v.preview_is_ready(cx)
            });
            if ready {
                break;
            }
            cx.run_until_parked();
        }
        cx.update(|_, cx| {
            let v = tfl.read(cx);
            assert!(v.is_ready());
            assert!(v.preview_is_ready(cx));
            let g = v.shift_generated.as_ref().unwrap();
            assert!(g.planned_pages >= 2, "expected >=2 pages, got {}", g.planned_pages);
            assert_eq!(g.actual_pages, g.planned_pages);
            let sum = v.shift_summary.as_ref().unwrap();
            assert_eq!(sum.blocks.len(), 6);
        });

        // 切换分母口径与语言：必须在本地直接重排，不向 SAS 引擎发送新的 FetchShiftData
        while commands.try_recv().is_ok() {}
        cx.update(|w, cx| {
            tfl.update(cx, |v, cx| {
                v.set_shift_denom_mode_for_test(ShiftDenomMode::BaselineRowTotal, w, cx);
                v.set_shift_lang_for_test(TableLang::English, w, cx);
            });
        });
        cx.run_until_parked();
        assert!(commands.try_recv().is_err(), "local repack must not refetch from SAS");
        cx.update(|_, cx| {
            let v = tfl.read(cx);
            let g = v.shift_generated.as_ref().unwrap();
            assert_eq!(g.actual_pages, g.planned_pages);
            let txt = String::from_utf8_lossy(&g.bytes);
            assert!(txt.contains("Worst Post-Baseline"));
            assert!(txt.contains("Page "));
        });
    }

    #[gpui_kit::test]
    fn sidebar_tables_panel_launches_socpt_and_shift_modules(cx: &mut TestAppContext) {
        use crate::sas::engine::{DatasetInfo, EngineEvent, LibraryInfo};
        use crate::tfl::TflModule;

        let dir = tempfile::tempdir().unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (_commands, events) = mock_iom(&view, cx);

        events
            .try_send(EngineEvent::WorkspaceReady {
                info: "mock-sas".into(),
                libraries: Ok(vec![LibraryInfo {
                    name: "ADAM".into(),
                    alias_group: None,
                }]),
            })
            .unwrap();
        cx.run_until_parked();

        // 切换到侧边栏「自动出表」面板
        cx.update(|w, cx| {
            w.render_frame(cx);
            w.click(("activity", ActivityView::Tables as usize), cx);
            w.render_frame(cx);
            assert!(view.read(cx).active_view == ActivityView::Tables);
            assert!(w.try_find("tables-sidebar").is_some());
            assert!(w.try_find("tables-launch-socpt").is_some());
            assert!(w.try_find("tables-launch-shift").is_some());
        });

        // 下发 ADAM 成员，确认快捷数据集入口出现
        cx.update(|_, cx| {
            view.update(cx, |app, _| {
                app.library_members.insert(
                    "ADAM".into(),
                    LibMembers::Ready(vec![
                        DatasetInfo { lib: "ADAM".into(), name: "ADSL".into(), ..Default::default() },
                        DatasetInfo { lib: "ADAM".into(), name: "ADAE".into(), ..Default::default() },
                        DatasetInfo { lib: "ADAM".into(), name: "ADLB".into(), ..Default::default() },
                    ]),
                );
            });
        });

        // 点击 SOC/PT 启动卡片
        cx.update(|w, cx| {
            w.render_frame(cx);
            w.click("tables-launch-socpt", cx);
            w.render_frame(cx);
            let tab = view.read(cx).active_tab().unwrap();
            let super::TabContent::TflBuilder(tv) = &tab.content else {
                panic!("expected TflBuilder tab");
            };
            assert_eq!(tv.read(cx).module, TflModule::SocPt);
        });

        // 点击 Shift Table 启动卡片
        cx.update(|w, cx| {
            w.click("tables-launch-shift", cx);
            w.render_frame(cx);
            let tab = view.read(cx).active_tab().unwrap();
            let super::TabContent::TflBuilder(tv) = &tab.content else {
                panic!("expected TflBuilder tab");
            };
            assert_eq!(tv.read(cx).module, TflModule::Shift);
        });

        // 点击 Change from Baseline 启动卡片
        cx.update(|w, cx| {
            assert!(w.try_find("tables-launch-chgbase").is_some());
            w.click("tables-launch-chgbase", cx);
            w.render_frame(cx);
            let tab = view.read(cx).active_tab().unwrap();
            let super::TabContent::TflBuilder(tv) = &tab.content else {
                panic!("expected TflBuilder tab");
            };
            assert_eq!(tv.read(cx).module, TflModule::ChangeFromBaseline);
        });

        // 点击 Baseline Summary 启动卡片
        cx.update(|w, cx| {
            assert!(w.try_find("tables-launch-baseline").is_some());
            w.click("tables-launch-baseline", cx);
            w.render_frame(cx);
            let tab = view.read(cx).active_tab().unwrap();
            let super::TabContent::TflBuilder(tv) = &tab.content else {
                panic!("expected TflBuilder tab");
            };
            assert_eq!(tv.read(cx).module, TflModule::BaselineSummary);
        });

        // 切回 SOC/PT 后点击快捷数据集 ADAM.ADSL，应直接打开 BaselineSummary
        cx.update(|w, cx| {
            w.click("tables-launch-socpt", cx);
            w.render_frame(cx);
            assert!(w.try_find("tables-ds-ADSL").is_some());
            w.click("tables-ds-ADSL", cx);
            w.render_frame(cx);
            let tab = view.read(cx).active_tab().unwrap();
            let super::TabContent::TflBuilder(tv) = &tab.content else {
                panic!("expected TflBuilder tab");
            };
            assert_eq!(tv.read(cx).module, TflModule::BaselineSummary);
        });
    }

    #[gpui_kit::test]
    fn tfl_builder_chg_base_module_switch_generate_and_local_repack(cx: &mut TestAppContext) {
        use crate::annotations::ColumnMeta;
        use crate::sas::engine::{Command, DatasetInfo, EngineEvent, LibraryInfo};
        use crate::tfl::TflModule;
        use crate::tfl::chg_base::{ChgBaseLayoutMode, ChgBaseRawData, ChgBaseRecord};
        use crate::tfl::socpt::{DenomRecord, TableLang};

        let dir = tempfile::tempdir().unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (commands, events) = mock_iom(&view, cx);

        events
            .try_send(EngineEvent::WorkspaceReady {
                info: "mock-sas".into(),
                libraries: Ok(vec![LibraryInfo {
                    name: "ADAM".into(),
                    alias_group: None,
                }]),
            })
            .unwrap();
        cx.run_until_parked();

        cx.update(|_, cx| {
            view.update(cx, |app, _| {
                app.library_members.insert(
                    "ADAM".into(),
                    LibMembers::Ready(vec![
                        DatasetInfo { lib: "ADAM".into(), name: "ADSL".into(), ..Default::default() },
                        DatasetInfo { lib: "ADAM".into(), name: "ADLB".into(), ..Default::default() },
                    ]),
                );
            });
        });

        let tfl = cx.update(|w, cx| {
            view.update(cx, |app, cx| {
                app.open_tfl_builder_tab(None, None, w, cx);
                let tab = app.active_tab().unwrap();
                let super::TabContent::TflBuilder(t) = &tab.content else {
                    panic!("expected TflBuilder tab");
                };
                t.clone()
            })
        });
        cx.run_until_parked();

        let col = |n: &str, is_char: bool| ColumnMeta {
            name: n.into(),
            is_char,
            length: if is_char { 32 } else { 8 },
            format: String::new(),
        };
        events
            .try_send(EngineEvent::DatasetColumnsLoaded {
                lib: "ADAM".into(),
                name: "ADLB".into(),
                result: Ok(vec![
                    col("USUBJID", true),
                    col("PARAM", true),
                    col("PARAMN", false),
                    col("AVISIT", true),
                    col("AVISITN", false),
                    col("AVAL", false),
                    col("BASE", false),
                    col("CHG", false),
                    col("PCHG", false),
                    col("ABLFL", true),
                ]),
            })
            .unwrap();
        cx.run_until_parked();

        cx.update(|w, cx| {
            w.render_frame(cx);
            w.click("tfl-mod-chgbase", cx);
            w.render_frame(cx);
        });
        cx.run_until_parked();

        cx.update(|_, cx| {
            let v = tfl.read(cx);
            assert_eq!(v.module, TflModule::ChangeFromBaseline);
            assert_eq!(v.chg_lib, "ADAM");
            assert_eq!(v.chg_ds, "ADLB");
            assert_eq!(v.chg_aval, "AVAL");
            assert_eq!(v.chg_base, "BASE");
            assert_eq!(v.chg_chg, "CHG");
            assert_eq!(v.chg_pchg, "PCHG");
            assert_eq!(v.chg_ablfl, "ABLFL");
        });

        while commands.try_recv().is_ok() {}
        cx.update(|w, cx| {
            tfl.update(cx, |v, cx| v.trigger_generate(false, w, cx));
        });
        cx.run_until_parked();

        let fetch_seq = match commands.try_recv() {
            Ok(Command::FetchChgBaseData { seq, req }) => {
                assert_eq!(req.data_lib, "ADAM");
                assert_eq!(req.data_ds, "ADLB");
                assert_eq!(req.aval_col, "AVAL");
                assert_eq!(req.base_col.as_deref(), Some("BASE"));
                assert_eq!(req.chg_col.as_deref(), Some("CHG"));
                seq
            }
            _ => panic!("expected FetchChgBaseData"),
        };

        let mut denom = Vec::new();
        for i in 0..24 {
            let (n, l) = if i % 2 == 0 { (1.0, "安慰剂") } else { (2.0, "试验药") };
            denom.push(DenomRecord {
                usubjid: format!("S{i:03}"),
                trt_num: Some(n),
                trt_num_text: format!("{}", n as i32),
                trt_label: l.into(),
            });
        }
        let mut records = Vec::new();
        for pi in 0..4 {
            for vi in 0..4 {
                let (vname, ablfl) = if vi == 0 {
                    ("Baseline".to_string(), "Y".to_string())
                } else {
                    (format!("Week {}", vi * 4), String::new())
                };
                for i in 0..24 {
                    let base = 20.0 + (i % 5) as f64 * 2.0;
                    let aval = base + (vi * 2) as f64 + (i % 3) as f64;
                    records.push(ChgBaseRecord {
                        usubjid: format!("S{i:03}"),
                        param: format!("指标 {pi} (Lab {pi})"),
                        param_num: Some((pi + 1) as f64),
                        param_num_text: format!("{}", pi + 1),
                        visit: vname.clone(),
                        visit_num: Some((vi * 4) as f64),
                        visit_num_text: format!("{}", vi * 4),
                        aval: Some(aval),
                        base: Some(base),
                        chg: None,
                        pchg: None,
                        ablfl: ablfl.clone(),
                        trt_num: None,
                        trt_num_text: String::new(),
                        trt_label: String::new(),
                    });
                }
            }
        }
        events
            .try_send(EngineEvent::ChgBaseDataLoaded {
                seq: fetch_seq,
                result: Ok(ChgBaseRawData {
                    denom,
                    records,
                    denom_truncated: false,
                    data_truncated: false,
                }),
            })
            .unwrap();
        cx.run_until_parked();

        for _ in 0..20 {
            let ready = cx.update(|w, cx| {
                w.render_frame(cx);
                let v = tfl.read(cx);
                v.is_ready() && v.preview_is_ready(cx)
            });
            if ready {
                break;
            }
            cx.run_until_parked();
        }
        cx.update(|_, cx| {
            let v = tfl.read(cx);
            assert!(v.is_ready());
            assert!(v.preview_is_ready(cx));
            let g = v.chg_generated.as_ref().unwrap();
            assert!(g.planned_pages >= 2, "expected >=2 pages, got {}", g.planned_pages);
            assert_eq!(g.actual_pages, g.planned_pages);
            assert_eq!(v.chg_summary.as_ref().unwrap().params.len(), 4);
        });

        // 切换纵向版式与英文：纯本地重排，不发新的 FetchChgBaseData
        while commands.try_recv().is_ok() {}
        cx.update(|w, cx| {
            tfl.update(cx, |v, cx| {
                v.set_chg_layout_for_test(ChgBaseLayoutMode::Stacked, w, cx);
                v.set_chg_lang_for_test(TableLang::English, w, cx);
            });
        });
        cx.run_until_parked();
        assert!(commands.try_recv().is_err(), "local repack must not refetch from SAS");
        cx.update(|_, cx| {
            let v = tfl.read(cx);
            let g = v.chg_generated.as_ref().unwrap();
            assert_eq!(g.actual_pages, g.planned_pages);
            let txt = String::from_utf8_lossy(&g.bytes);
            assert!(txt.contains("Change from Baseline"));
            assert!(txt.contains("Page "));
        });
    }

    #[gpui_kit::test]
    fn tfl_builder_baseline_summary_auto_vars_toggle_type_generate_and_local_repack(
        cx: &mut TestAppContext,
    ) {
        use crate::annotations::ColumnMeta;
        use crate::sas::engine::{Command, DatasetInfo, EngineEvent, LibraryInfo};
        use crate::tfl::TflModule;
        use crate::tfl::baseline::{
            BaselineCell, BaselineRawData, BaselineRecord, BaselineVarSummary, BaselineVarType,
        };
        use crate::tfl::socpt::{DenomRecord, TableLang};

        let dir = tempfile::tempdir().unwrap();
        let (view, cx) = open_workspace(cx, dir.path());
        let (commands, events) = mock_iom(&view, cx);

        events
            .try_send(EngineEvent::WorkspaceReady {
                info: "mock-sas".into(),
                libraries: Ok(vec![LibraryInfo {
                    name: "ADAM".into(),
                    alias_group: None,
                }]),
            })
            .unwrap();
        cx.run_until_parked();

        cx.update(|_, cx| {
            view.update(cx, |app, _| {
                app.library_members.insert(
                    "ADAM".into(),
                    LibMembers::Ready(vec![DatasetInfo {
                        lib: "ADAM".into(),
                        name: "ADSL".into(),
                        ..Default::default()
                    }]),
                );
            });
        });

        let tfl = cx.update(|w, cx| {
            view.update(cx, |app, cx| {
                app.open_tfl_builder_tab(None, None, w, cx);
                let tab = app.active_tab().unwrap();
                let super::TabContent::TflBuilder(t) = &tab.content else {
                    panic!("expected TflBuilder tab");
                };
                t.clone()
            })
        });
        cx.run_until_parked();

        let col = |n: &str, is_char: bool| ColumnMeta {
            name: n.into(),
            is_char,
            length: if is_char { 32 } else { 8 },
            format: String::new(),
        };
        events
            .try_send(EngineEvent::DatasetColumnsLoaded {
                lib: "ADAM".into(),
                name: "ADSL".into(),
                result: Ok(vec![
                    col("USUBJID", true),
                    col("TRT01AN", false),
                    col("TRT01A", true),
                    col("AGE", false),
                    col("SEX", true),
                    col("BMIBL", false),
                ]),
            })
            .unwrap();
        cx.run_until_parked();

        cx.update(|w, cx| {
            w.render_frame(cx);
            w.click("tfl-mod-baseline", cx);
            w.render_frame(cx);
        });
        cx.run_until_parked();

        cx.update(|_, cx| {
            let v = tfl.read(cx);
            assert_eq!(v.module, TflModule::BaselineSummary);
            let pairs: Vec<(&str, BaselineVarType)> = v
                .base_params
                .vars
                .iter()
                .map(|item| (item.col_name.as_str(), item.var_type))
                .collect();
            assert_eq!(
                pairs,
                vec![
                    ("AGE", BaselineVarType::Continuous),
                    ("SEX", BaselineVarType::Categorical),
                    ("BMIBL", BaselineVarType::Continuous),
                ]
            );
        });

        while commands.try_recv().is_ok() {}
        cx.update(|w, cx| {
            tfl.update(cx, |v, cx| v.trigger_generate(false, w, cx));
        });
        cx.run_until_parked();

        let fetch_seq = match commands.try_recv() {
            Ok(Command::FetchBaselineData { seq, req }) => {
                assert_eq!(req.denom_lib, "ADAM");
                assert_eq!(req.denom_ds, "ADSL");
                assert!(req.data_source.is_none());
                assert_eq!(req.vars, vec!["AGE", "SEX", "BMIBL"]);
                seq
            }
            _ => panic!("expected FetchBaselineData"),
        };

        let mut denom = Vec::new();
        let mut records = Vec::new();
        for i in 0..24 {
            let (n, l) = if i % 2 == 0 { (1.0, "安慰剂") } else { (2.0, "试验药") };
            denom.push(DenomRecord {
                usubjid: format!("S{i:03}"),
                trt_num: Some(n),
                trt_num_text: format!("{}", n as i32),
                trt_label: l.into(),
            });
            let age = 30.0 + i as f64;
            let bmi = 20.0 + (i % 7) as f64 * 0.8;
            records.push(BaselineRecord {
                usubjid: format!("S{i:03}"),
                trt_num: None,
                trt_num_text: String::new(),
                trt_label: String::new(),
                values: vec![
                    BaselineCell { num: Some(age), text: format!("{age}") },
                    BaselineCell {
                        num: None,
                        text: if i % 2 == 0 { "M" } else { "F" }.into(),
                    },
                    BaselineCell { num: Some(bmi), text: format!("{bmi}") },
                ],
            });
        }
        events
            .try_send(EngineEvent::BaselineDataLoaded {
                seq: fetch_seq,
                result: Ok(BaselineRawData {
                    denom,
                    var_names: vec!["AGE".into(), "SEX".into(), "BMIBL".into()],
                    records,
                    denom_truncated: false,
                    data_truncated: false,
                }),
            })
            .unwrap();
        cx.run_until_parked();

        for _ in 0..20 {
            let ready = cx.update(|w, cx| {
                w.render_frame(cx);
                let v = tfl.read(cx);
                v.is_ready() && v.preview_is_ready(cx)
            });
            if ready {
                break;
            }
            cx.run_until_parked();
        }
        cx.update(|_, cx| {
            let v = tfl.read(cx);
            assert!(v.is_ready());
            assert!(v.preview_is_ready(cx));
            let g = v.base_generated.as_ref().unwrap();
            assert_eq!(g.actual_pages, g.planned_pages);
            assert_eq!(v.base_summary.as_ref().unwrap().variables.len(), 3);
        });

        // 本地将 AGE 切换为 Categorical 并切换语言为 English，不得向 SAS 发新命令
        while commands.try_recv().is_ok() {}
        cx.update(|w, cx| {
            tfl.update(cx, |v, cx| {
                v.toggle_baseline_var_type_for_test(0, w, cx);
                v.set_baseline_lang_for_test(TableLang::English, w, cx);
            });
        });
        cx.run_until_parked();
        assert!(commands.try_recv().is_err(), "local toggle must not refetch from SAS");
        cx.update(|_, cx| {
            let v = tfl.read(cx);
            let sum = v.base_summary.as_ref().unwrap();
            assert!(matches!(&sum.variables[0], BaselineVarSummary::Categorical { .. }));
            let g = v.base_generated.as_ref().unwrap();
            assert_eq!(g.actual_pages, g.planned_pages);
            let txt = String::from_utf8_lossy(&g.bytes);
            assert!(txt.contains("Characteristic / Statistic"));
            assert!(txt.contains("Page "));
        });
    }

