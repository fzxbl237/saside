//! 工作台主框架渲染（标题栏、活动栏、侧栏、标签栏、分屏编辑区与数据集视图）。

use super::*;
use super::theme::hsla;

impl IdeApp {
    // ---------- 标题栏 ----------
    pub(super) fn render_title_bar(&self, entity: &Entity<IdeApp>) -> TitleBar {
        let ws_name = self
            .workspace_dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.workspace_dir.display().to_string());
        let has_tabs = !self.groups.is_empty();
        let has_editor = self.active_tab().and_then(|t| t.editor()).is_some();
        let can_run = self.active_tab().is_some_and(Tab::is_sas) && self.stop_request.is_none();
        let running = self.has_run_work() && self.stop_request.is_none();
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
            .item(
                menu_item(&e, "转为小写", |this, w, cx| {
                    this.transform_active_editor_case(false, false, w, cx)
                })
                .action(Box::new(TransformToLowercase))
                .disabled(!has_editor || !has_selection),
            )
            .item(
                menu_item(&e, "转为大写", |this, w, cx| {
                    this.transform_active_editor_case(true, false, w, cx)
                })
                .action(Box::new(TransformToUppercase))
                .disabled(!has_editor || !has_selection),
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
        let can_reset_libraries = self.can_reset_libraries();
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
            .item(menu_item(&e, "快速出表 · SOC/PT 汇总表…", |this, w, cx| {
                this.open_tfl_builder_tab(Some(crate::tfl::TflModule::SocPt), None, w, cx)
            }))
            .item(menu_item(&e, "快速出表 · Shift 偏移表…", |this, w, cx| {
                this.open_tfl_builder_tab(Some(crate::tfl::TflModule::Shift), None, w, cx)
            }))
            .item(menu_item(&e, "快速出表 · Change from Baseline 较基线变化…", |this, w, cx| {
                this.open_tfl_builder_tab(Some(crate::tfl::TflModule::ChangeFromBaseline), None, w, cx)
            }))
            .item(menu_item(&e, "快速出表 · Baseline Summary 基线汇总…", |this, w, cx| {
                this.open_tfl_builder_tab(Some(crate::tfl::TflModule::BaselineSummary), None, w, cx)
            }))
            .item(menu_item(&e, "数据集血缘与影响分析…", |this, w, cx| {
                this.open_lineage_tab(None, w, cx)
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
                menu_item(&e, "重置逻辑库（重连 SAS 服务器）", |this, _, cx| {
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

        let (sas_dot_color, sas_short_label) = match &self.status {
            EngineStatus::Connecting => (hsla(WARNING_FG), "连接中"),
            EngineStatus::Ready => (hsla(SUCCESS_FG), "SAS 就绪"),
            EngineStatus::Running => (hsla(INFO_FG), "运行中"),
            EngineStatus::Failed(_) => (hsla(ERROR_FG), "未连接"),
        };
        let proj_app = entity.clone();
        let left = h_flex()
            .h_full()
            .items_center()
            .gap(px(4.))
            .child(
                h_flex()
                    .items_center()
                    .gap(px(7.))
                    .pl(px(8.))
                    .pr(px(6.))
                    .child(img(APP_LOGO.clone()).size(px(20.)).flex_none())
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::BOLD)
                            .text_color(hsla(FG_BRIGHT))
                            .child("SASIDE"),
                    ),
            )
            .child(
                h_flex()
                    .id("titlebar-workspace-pill")
                    .h(px(22.))
                    .px(px(8.))
                    .gap(px(5.))
                    .items_center()
                    .rounded(px(999.))
                    .bg(hsla(SURFACE))
                    .border_1()
                    .border_color(hsla(BORDER))
                    .cursor_pointer()
                    .hover(|s| s.bg(hsla(HOVER_BG)).border_color(hsla(STRONG_BORDER)))
                    .on_click(move |_, window, cx| {
                        proj_app.update(cx, |this, cx| this.open_project_picker(false, window, cx));
                    })
                    .child(svg_icon(ICON_FOLDER, 12., hsla(FOLDER_ICON)))
                    .child(
                        div()
                            .max_w(px(150.))
                            .truncate()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(hsla(FG))
                            .child(ws_name),
                    ),
            )
            .child(div().w(px(1.)).h(px(14.)).mx(px(4.)).bg(hsla(BORDER)))
            .child(menu_btn("menu-file", "文件").dropdown_menu(file_menu))
            .child(edit_button)
            .child(menu_btn("menu-run", "运行").dropdown_menu(run_menu))
            .child(theme_menu_button(menu_btn("menu-view", "视图"), entity).dropdown_menu(view_menu))
            .child(menu_btn("menu-help", "帮助").dropdown_menu(help_menu));

        let run_pill_app = entity.clone();
        let sas_pill_app = entity.clone();
        let right_actions = h_flex()
            .h_full()
            .items_center()
            .gap(px(6.))
            .pr(px(14.))
            .child(if running {
                h_flex()
                    .id("titlebar-run-btn")
                    .h(px(22.))
                    .px(px(9.))
                    .gap(px(4.))
                    .items_center()
                    .rounded(px(999.))
                    .bg(hsla(ERROR_BG))
                    .border_1()
                    .border_color(hsla(ERROR_FG).opacity(0.55))
                    .text_size(px(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(hsla(ERROR_FG))
                    .cursor_pointer()
                    .hover(|s| s.opacity(0.88))
                    .on_click(move |_, window, cx| {
                        run_pill_app.update(cx, |this, cx| this.cancel_run(window, cx));
                    })
                    .child(svg_icon(ICON_STOP_ROUNDED, 11., hsla(ERROR_FG)))
                    .child("停止")
                    .into_any_element()
            } else {
                h_flex()
                    .id("titlebar-run-btn")
                    .h(px(22.))
                    .px(px(10.))
                    .gap(px(4.))
                    .items_center()
                    .rounded(px(999.))
                    .when(can_run, |s| {
                        s.bg(hsla(ACCENT))
                            .text_color(hsla(ON_ACCENT))
                            .cursor_pointer()
                            .hover(|s| s.bg(hsla(ACCENT_HOVER)))
                            .on_click(move |_, window, cx| {
                                run_pill_app.update(cx, |this, cx| this.run_selection(window, cx));
                            })
                    })
                    .when(!can_run, |s| {
                        s.bg(hsla(HOVER_BG))
                            .text_color(hsla(MUTED_DIM))
                            .opacity(0.65)
                    })
                    .text_size(px(11.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(svg_icon(
                        ICON_PLAY,
                        11.,
                        hsla(if can_run { ON_ACCENT } else { MUTED_DIM }),
                    ))
                    .child("运行 F3")
                    .into_any_element()
            })
            .child(
                h_flex()
                    .id("titlebar-sas-status")
                    .h(px(22.))
                    .px(px(8.))
                    .gap(px(5.))
                    .items_center()
                    .rounded(px(999.))
                    .bg(hsla(SURFACE))
                    .border_1()
                    .border_color(hsla(BORDER))
                    .cursor_pointer()
                    .hover(|s| s.bg(hsla(HOVER_BG)).border_color(hsla(STRONG_BORDER)))
                    .on_click(move |_, window, cx| {
                        sas_pill_app.update(cx, |this, cx| this.open_iom_connect_modal(window, cx));
                    })
                    .child(div().size(px(7.)).rounded_full().bg(sas_dot_color))
                    .child(
                        div()
                            .text_size(px(11.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(hsla(FG))
                            .child(sas_short_label),
                    ),
            );

        let app = entity.clone();
        TitleBar::new()
            .on_close_window(move |_, window, cx| {
                app.update(cx, |this, cx| this.request_close_window(window, cx));
            })
            .bg(hsla(TITLE_ACTIVITY_BG))
            .border_color(hsla(BORDER))
            .child(
                h_flex()
                    .w_full()
                    .h_full()
                    .items_center()
                    .justify_between()
                    .child(left)
                    .child(right_actions),
            )
    }

    // ---------- 导航栏（Labeled Studio Rail） ----------
    pub(super) fn render_activity_bar(&self, entity: &Entity<IdeApp>) -> impl IntoElement {
        let mut top_items: Vec<AnyElement> = Vec::new();
        for view in [
            ActivityView::Explorer,
            ActivityView::Tables,
            ActivityView::Run,
            ActivityView::Search,
            ActivityView::Projects,
        ] {
            let active = self.sidebar_visible && self.active_view == view;
            let app = entity.clone();
            top_items.push(
                div()
                    .id(("activity", view as usize))
                    .test_support()
                    .relative()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .on_click(move |_, window, cx| {
                        app.update(cx, |this, cx| this.activate_view(view, window, cx));
                    })
                    .when(active, |el| {
                        el.child(
                            div()
                                .absolute()
                                .left(px(0.))
                                .top(px(12.))
                                .bottom(px(12.))
                                .w(px(3.))
                                .rounded_r(px(3.))
                                .bg(hsla(ACCENT)),
                        )
                    })
                    .child(
                        v_flex()
                            .w(px(48.))
                            .h(px(46.))
                            .rounded(px(10.))
                            .items_center()
                            .justify_center()
                            .gap(px(3.))
                            .when(active, |s| s.bg(hsla(ACCENT).opacity(0.14)))
                            .when(!active, |s| s.hover(|s| s.bg(hsla(HOVER_BG))))
                            .child(svg_icon(
                                view.icon(),
                                18.,
                                hsla(if active { ACCENT } else { ICON_IDLE }),
                            ))
                            .child(
                                div()
                                    .text_size(px(10.))
                                    .font_weight(if active {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(hsla(if active { FG_BRIGHT } else { MUTED }))
                                    .child(view.short_label()),
                            ),
                    )
                    .into_any_element(),
            );
        }

        let diff_shortcut = {
            let app = entity.clone();
            icon_action(
                "activity-diff",
                svg_icon(ICON_QC_DIFF, 17., hsla(ICON_IDLE)),
                34.,
                17.,
                hsla(ICON_IDLE),
                hsla(HOVER_BG),
                move |_, window, cx| app.update(cx, |this, cx| this.open_diff_tab(None, window, cx)),
            )
            .tooltip(|w, cx| gpui_kit::component::tooltip::Tooltip::new("数据集 QC 对比").build(w, cx))
        };
        let lineage_shortcut = {
            let app = entity.clone();
            icon_action(
                "activity-lineage",
                svg_icon(ICON_LINEAGE, 17., hsla(ICON_IDLE)),
                34.,
                17.,
                hsla(ICON_IDLE),
                hsla(HOVER_BG),
                move |_, window, cx| app.update(cx, |this, cx| this.open_lineage_tab(None, window, cx)),
            )
            .tooltip(|w, cx| gpui_kit::component::tooltip::Tooltip::new("数据集血缘与影响分析").build(w, cx))
        };
        let account = {
            let app = entity.clone();
            icon_action(
                "activity-account",
                svg_icon(ICON_ACCOUNT, 17., hsla(ICON_IDLE)),
                34.,
                17.,
                hsla(ICON_IDLE),
                hsla(HOVER_BG),
                move |_, _, cx| app.update(cx, |this, cx| this.show_about(cx)),
            )
        };
        let settings = {
            let app = entity.clone();
            let button = Button::new("activity-settings").ghost().dropdown_caret(false)
                .size(px(34.)).icon(svg_icon(ICON_SETTINGS, 17., hsla(ICON_IDLE))).tooltip("设置");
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
            .py(px(8.))
            .gap(px(4.))
            .bg(hsla(TITLE_ACTIVITY_BG))
            .border_r_1()
            .border_color(hsla(BORDER))
            .children(top_items)
            .child(div().flex_1())
            .child(div().w(px(28.)).h(px(1.)).bg(hsla(BORDER)).my(px(4.)))
            .child(diff_shortcut)
            .child(lineage_shortcut)
            .child(settings)
            .child(account)
    }

    // ---------- 自动出表侧边栏 ----------
    pub(super) fn render_tables_sidebar(
        &self,
        entity: &Entity<IdeApp>,
        _cx: &Context<IdeApp>,
    ) -> AnyElement {
        let launch_card = |id: &'static str,
                           icon: &'static [u8],
                           tint: Swatch,
                           title: &'static str,
                           desc: &'static str,
                           module: crate::tfl::TflModule| {
            let app = entity.clone();
            h_flex()
                .id(id)
                .test_support()
                .w_full()
                .p(px(10.))
                .gap(px(10.))
                .items_center()
                .rounded(px(8.))
                .border_1()
                .border_color(hsla(BORDER))
                .bg(hsla(EDITOR_BG))
                .cursor_pointer()
                .hover(|s| s.border_color(hsla(ACCENT).opacity(0.6)).bg(hsla(HOVER_BG)))
                .on_click(move |_, window, cx| {
                    app.update(cx, |this, cx| {
                        this.open_tfl_builder_tab(Some(module), None, window, cx)
                    });
                })
                .child(
                    div()
                        .size(px(32.))
                        .flex_none()
                        .rounded(px(8.))
                        .bg(hsla(tint).opacity(0.14))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(svg_icon(icon, 16., hsla(tint))),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(hsla(FG_BRIGHT))
                                .truncate()
                                .child(title),
                        )
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(hsla(MUTED))
                                .truncate()
                                .child(desc),
                        ),
                )
                .child(svg_icon(ICON_CHEVRON_RIGHT, 14., hsla(MUTED_DIM)))
        };

        let adam_loaded = self.library_members.get("ADAM");
        let adam_exists = self.libraries.iter().any(|l| l.name.eq_ignore_ascii_case("ADAM"));
        let quick_ds_section: AnyElement = match adam_loaded {
            Some(LibMembers::Ready(list)) if !list.is_empty() => {
                let mut rows: Vec<AnyElement> = Vec::new();
                for ds in list.iter().take(8) {
                    let up = ds.name.to_ascii_uppercase();
                    let (label, target_mod, badge_color) = if up == "ADSL" {
                        ("基线汇总", crate::tfl::TflModule::BaselineSummary, SUCCESS_FG)
                    } else if up == "ADAE" {
                        ("SOC/PT", crate::tfl::TflModule::SocPt, ACCENT)
                    } else if up == "ADLB" {
                        ("Shift", crate::tfl::TflModule::Shift, INFO_FG)
                    } else if matches!(up.as_str(), "ADVS" | "ADEG" | "ADQS" | "ADEFF") {
                        ("基线变化", crate::tfl::TflModule::ChangeFromBaseline, WARNING_FG)
                    } else {
                        ("出表", crate::tfl::TflModule::SocPt, MUTED)
                    };
                    let app = entity.clone();
                    let ds_name = ds.name.clone();
                    rows.push(
                        h_flex()
                            .id(format!("tables-ds-{up}"))
                            .test_support()
                            .w_full()
                            .h(px(28.))
                            .px(px(8.))
                            .gap(px(6.))
                            .items_center()
                            .rounded(px(6.))
                            .cursor_pointer()
                            .hover(|s| s.bg(hsla(HOVER_BG)))
                            .on_click(move |_, window, cx| {
                                let name = ds_name.clone();
                                app.update(cx, |this, cx| {
                                    this.open_tfl_builder_tab(
                                        Some(target_mod),
                                        Some(("ADAM".into(), name)),
                                        window,
                                        cx,
                                    )
                                });
                            })
                            .child(dataset_icon(14.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(12.))
                                    .text_color(hsla(FG))
                                    .child(format!("ADAM.{}", ds.name)),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .px(px(6.))
                                    .py(px(1.))
                                    .rounded(px(4.))
                                    .bg(hsla(badge_color).opacity(0.14))
                                    .text_size(px(10.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(hsla(badge_color))
                                    .child(label),
                            )
                            .into_any_element(),
                    );
                }
                v_flex().w_full().gap(px(2.)).children(rows).into_any_element()
            }
            Some(LibMembers::Loading) => div()
                .p(px(10.))
                .rounded(px(8.))
                .border_1()
                .border_color(hsla(BORDER))
                .bg(hsla(EDITOR_BG))
                .text_size(px(11.5))
                .text_color(hsla(MUTED))
                .child("正在读取 ADAM 逻辑库成员…")
                .into_any_element(),
            _ => {
                let open_app = entity.clone();
                let load_app = entity.clone();
                v_flex()
                    .w_full()
                    .p(px(10.))
                    .gap(px(8.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(hsla(BORDER))
                    .bg(hsla(EDITOR_BG))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(hsla(MUTED))
                            .child(if adam_exists {
                                "检测到 ADAM 逻辑库，点击加载表列表以快捷出表。"
                            } else {
                                "连接 SAS 后自动发现 ADAM.ADSL / ADAE / ADLB。"
                            }),
                    )
                    .child(
                        h_flex()
                            .gap(px(6.))
                            .when(adam_exists, |el| {
                                el.child(
                                    Button::new("tables-load-adam")
                                        .xsmall()
                                        .outline()
                                        .label("加载 ADAM")
                                        .on_click(move |_, _, cx| {
                                            load_app.update(cx, |this, cx| {
                                                let members = LibMembers::request(&this.engine, "ADAM");
                                                this.library_members.insert("ADAM".into(), members);
                                                cx.notify();
                                            });
                                        }),
                                )
                            })
                            .child(
                                Button::new("tables-open-workbench")
                                    .xsmall()
                                    .primary()
                                    .label("打开出表工作台")
                                    .on_click(move |_, window, cx| {
                                        open_app.update(cx, |this, cx| {
                                            this.open_tfl_builder_tab(None, None, window, cx)
                                        });
                                    }),
                            ),
                    )
                    .into_any_element()
            }
        };

        let tool_row = |id: &'static str, icon: &'static [u8], label: &'static str, on_open: Box<dyn Fn(&mut IdeApp, &mut Window, &mut Context<IdeApp>)>| {
            let app = entity.clone();
            h_flex()
                .id(id)
                .test_support()
                .w_full()
                .h(px(30.))
                .px(px(8.))
                .gap(px(8.))
                .items_center()
                .rounded(px(6.))
                .cursor_pointer()
                .hover(|s| s.bg(hsla(HOVER_BG)))
                .on_click(move |_, window, cx| {
                    app.update(cx, |this, cx| on_open(this, window, cx));
                })
                .child(svg_icon(icon, 15., hsla(MUTED)))
                .child(div().flex_1().text_size(px(12.)).text_color(hsla(FG)).child(label))
                .child(svg_icon(ICON_CHEVRON_RIGHT, 13., hsla(MUTED_DIM)))
        };

        div()
            .id("tables-sidebar")
            .test_support()
            .size_full()
            .overflow_y_scroll()
            .child(
                v_flex()
                    .w_full()
                    .p(px(10.))
                    .gap(px(14.))
                    .child(
                        v_flex()
                            .w_full()
                            .gap(px(6.))
                            .child(
                                div()
                                    .px(px(2.))
                                    .text_size(px(11.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(hsla(MUTED))
                                    .child("出表模块"),
                            )
                            .child(launch_card(
                                "tables-launch-socpt",
                                ICON_SOCPT,
                                ACCENT,
                                "SOC / PT 汇总表",
                                "不良事件 · 默认分母 ADAM.ADSL",
                                crate::tfl::TflModule::SocPt,
                            ))
                            .child(launch_card(
                                "tables-launch-shift",
                                ICON_SHIFT,
                                INFO_FG,
                                "Shift Table 偏移表",
                                "基线 vs 基线后 · 二层跨列表头",
                                crate::tfl::TflModule::Shift,
                            ))
                            .child(launch_card(
                                "tables-launch-chgbase",
                                ICON_CHG_BASE,
                                WARNING_FG,
                                "Change from Baseline",
                                "实测值与较基线变化 · 连续变量",
                                crate::tfl::TflModule::ChangeFromBaseline,
                            ))
                            .child(launch_card(
                                "tables-launch-baseline",
                                ICON_BASELINE,
                                SUCCESS_FG,
                                "Baseline Summary 基线汇总",
                                "人口学与基线特征 · 默认 ADAM.ADSL",
                                crate::tfl::TflModule::BaselineSummary,
                            )),
                    )
                    .child(
                        v_flex()
                            .w_full()
                            .gap(px(6.))
                            .child(
                                div()
                                    .px(px(2.))
                                    .text_size(px(11.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(hsla(MUTED))
                                    .child("快捷数据集 (ADAM)"),
                            )
                            .child(quick_ds_section),
                    )
                    .child(
                        v_flex()
                            .w_full()
                            .gap(px(2.))
                            .child(
                                div()
                                    .px(px(2.))
                                    .pb(px(2.))
                                    .text_size(px(11.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(hsla(MUTED))
                                    .child("关联分析工具"),
                            )
                            .child(tool_row(
                                "tables-open-diff",
                                ICON_QC_DIFF,
                                "数据集 QC 对比",
                                Box::new(|this, w, cx| this.open_diff_tab(None, w, cx)),
                            ))
                            .child(tool_row(
                                "tables-open-lineage",
                                ICON_LINEAGE,
                                "血缘与变更影响分析",
                                Box::new(|this, w, cx| this.open_lineage_tab(None, w, cx)),
                            )),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn render_library_tree(&self, entity: &Entity<IdeApp>, cx: &Context<IdeApp>) -> AnyElement {
        if self.libraries.is_empty() {
            let msg = if self.resetting_libraries {
                "正在重连服务器并重置逻辑库...".to_string()
            } else if self.status == EngineStatus::Connecting {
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
                                        let tfl_lib = pin_lib.clone();
                                        let tfl_name = pin_name.clone();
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
                                        .separator()
                                        .item(menu_item(
                                            &menu_app,
                                            "以此表快速出表 (SOC/PT)…",
                                            move |this, w, cx| {
                                                this.open_tfl_builder_tab(
                                                    Some(crate::tfl::TflModule::SocPt),
                                                    Some((tfl_lib.clone(), tfl_name.clone())),
                                                    w,
                                                    cx,
                                                );
                                            },
                                        ))
                                        .item({
                                            let s_lib = pin_lib.clone();
                                            let s_name = pin_name.clone();
                                            menu_item(
                                                &menu_app,
                                                "以此表快速出表 (Shift 偏移表)…",
                                                move |this, w, cx| {
                                                    this.open_tfl_builder_tab(
                                                        Some(crate::tfl::TflModule::Shift),
                                                        Some((s_lib.clone(), s_name.clone())),
                                                        w,
                                                        cx,
                                                    );
                                                },
                                            )
                                        })
                                        .item({
                                            let c_lib = pin_lib.clone();
                                            let c_name = pin_name.clone();
                                            menu_item(
                                                &menu_app,
                                                "以此表快速出表 (Change from Baseline)…",
                                                move |this, w, cx| {
                                                    this.open_tfl_builder_tab(
                                                        Some(crate::tfl::TflModule::ChangeFromBaseline),
                                                        Some((c_lib.clone(), c_name.clone())),
                                                        w,
                                                        cx,
                                                    );
                                                },
                                            )
                                        })
                                        .item({
                                            let b_lib = pin_lib.clone();
                                            let b_name = pin_name.clone();
                                            menu_item(
                                                &menu_app,
                                                "以此表快速出表 (Baseline Summary)…",
                                                move |this, w, cx| {
                                                    this.open_tfl_builder_tab(
                                                        Some(crate::tfl::TflModule::BaselineSummary),
                                                        Some((b_lib.clone(), b_name.clone())),
                                                        w,
                                                        cx,
                                                    );
                                                },
                                            )
                                        })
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
    pub(super) fn render_search_actions(&self, cx: &Context<Self>) -> AnyElement {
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

    pub(super) fn render_workspace_search(&self, cx: &Context<Self>) -> AnyElement {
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
                let reasons = result.skip_reasons.join("\n");
                controls = controls.child(div().id("search-skipped").test_support().text_color(hsla(WARNING_FG))
                    .child(format!("跳过 {} 项（悬停查看原因，最多 5 项）", result.skipped))
                    .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(reasons.clone()).build(w, cx)));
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

    pub(super) fn render_replace_controls(&self, result: &search::Results, cx: &Context<Self>) -> AnyElement {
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

    pub(super) fn render_search_row(&self, row: usize, cx: &Context<Self>) -> Option<AnyElement> {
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
        let encoding = file.encoding.map(SourceEncoding::label).unwrap_or_else(|| "未保存".into());
        let tooltip = format!("{relative} · {encoding}");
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
                .child(div().flex_none().text_color(hsla(MUTED)).text_size(px(11.)).child(encoding))
                .child(div().flex_none().px_1p5().rounded_full().bg(hsla(SELECTED_BG))
                    .text_size(px(11.)).child(file.hits.len().to_string())))
            .into_any_element())
    }

    // ---------- 侧边栏 ----------
    pub(super) fn render_explorer_actions(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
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
                app.persist_explorer_state(cx);
                app.explorer_refresh_seq = app.explorer_refresh_seq.wrapping_add(1);
            }))
    }

    pub(super) fn render_file_row(&self, mut i: usize, cx: &Context<Self>) -> AnyElement {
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
                    .on_action(|_: &TransformToLowercase, _, _| {})
                    .on_action(|_: &TransformToUppercase, _, _| {})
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
                    .on_action(|_: &TransformToLowercase, _, _| {})
                    .on_action(|_: &TransformToUppercase, _, _| {})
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
                        this.on_explorer_click(i, event.modifiers(), event.click_count(), window, cx);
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
                                menu_item(&app, "剪切", move |this, w, cx| {
                                    this.set_explorer_clipboard(vec![cut_p.clone()], true, w, cx);
                                })
                                .action(Box::new(ExplorerCut)),
                            )
                            .item(
                                menu_item(&app, "复制", move |this, w, cx| {
                                    this.set_explorer_clipboard(vec![copy_p.clone()], false, w, cx);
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
                // 窄侧栏下为图标、状态圆标/加载图标和文件名留出空间。
                let padding = (indent + 20.).min(self.sidebar_width - if issue.is_some() || running { 98. } else { 80. });
                base.id(("file-row", i)).test_support().pl(px(padding))
                    .cursor_pointer()
                    .when(selected || (active && self.explorer.selected.is_empty() && self.explorer.focused.is_none()), |s| s.bg(hsla(SELECTED_BG)))
                    .when(!selected, |s| s.hover(|s| s.bg(hsla(HOVER_BG))))
                    .when(active || selected, |s| s.text_color(hsla(FG_BRIGHT)))
                    .when(is_cut, |s| s.opacity(0.55))
                    .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                        cx.stop_propagation();
                        this.on_explorer_click(i, event.modifiers(), event.click_count(), window, cx)
                    }))
                    .child(if is_sas_path(path) { file_icon(15.) } else { file_icon(15.).text_color(hsla(MUTED)) })
                    .when(running, |s| {
                        s.child(
                            div()
                                .id(("file-spinner", i))
                                .test_support()
                                .flex_none()
                                .size(px(14.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(loading_icon(("file-spinner-anim", i), 14., hsla(INFO_FG))),
                        )
                    })
                    .when_some(issue, |s, issue| {
                        let id = match issue {
                            RunIssue::Error => "file-error",
                            RunIssue::Warning => "file-warning",
                        };
                        s.child(run_issue_circle_icon((id, i), issue, 14.))
                    })
                    .child(label.id(("file-label", i)).test_support().flex_1())
                    .context_menu(move |menu, window, cx| {
                        let (count, programs, targets, has_clipboard, paste_dir) = app.update(cx, |this, cx| {
                            this.finish_explorer_create(true, window, cx);
                            this.finish_explorer_rename(true, window, cx);
                            this.on_explorer_right_click(&target, cx);
                            let targets = this.explorer_file_menu_targets(&target);
                            let selected = &this.explorer.selected;
                            let has_clipboard = this.has_explorer_clipboard();
                            let paste_dir = target
                                .parent()
                                .map(Path::to_path_buf)
                                .unwrap_or_else(|| this.workspace_dir.clone());
                            (
                                selected.len(),
                                selected.iter().filter(|p| is_sas_path(p)).count(),
                                targets,
                                has_clipboard,
                                paste_dir,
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
                        let lineage_target = (count == 1 && is_sas_path(&target)).then(|| target.clone());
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
                            menu_item(&app, "剪切", move |this, w, cx| {
                                this.set_explorer_clipboard(cut_targets.clone(), true, w, cx);
                            })
                            .action(Box::new(ExplorerCut)),
                        )
                        .item(
                            menu_item(&app, "复制", move |this, w, cx| {
                                this.set_explorer_clipboard(copy_targets.clone(), false, w, cx);
                            })
                            .action(Box::new(ExplorerCopy)),
                        )
                        .item(
                            menu_item(&app, "粘贴", move |this, w, cx| {
                                this.paste_explorer_into(paste_dir.clone(), w, cx);
                            })
                            .action(Box::new(ExplorerPaste))
                            .disabled(!has_clipboard),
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
                        .when_some(lineage_target, |m, lin_path| {
                            m.separator().item(menu_item(
                                &app,
                                "查看程序血缘与下游影响",
                                move |this, w, cx| {
                                    this.open_program_lineage_tab(lin_path.clone(), w, cx);
                                },
                            ))
                        })
                    })
                    .into_any_element()
            }
        }
    }


    pub(super) fn render_sidebar(&self, entity: &Entity<IdeApp>, cx: &Context<IdeApp>) -> AnyElement {
        let header_right: AnyElement = if self.active_view == ActivityView::Search {
            self.render_search_actions(cx)
        } else if self.active_view == ActivityView::Run {
            Button::new("batch-stop").xsmall().ghost().label("停止全部")
                .tooltip("取消待运行项并请求停止已提交的程序（含 F3）")
                .disabled(!self.has_run_work() || self.stop_request.is_some())
                .on_click(cx.listener(|this, _, window, cx| this.cancel_run(window, cx)))
                .into_any_element()
        } else if self.active_view == ActivityView::Explorer {
            div().into_any_element()
        } else if self.active_view == ActivityView::Tables {
            let app = entity.clone();
            icon_action(
                "tables-header-open",
                svg_icon(ICON_OPEN_NEW, 15., hsla(MUTED)),
                22.,
                15.,
                hsla(MUTED),
                hsla(HOVER_BG),
                move |_, window, cx| {
                    app.update(cx, |this, cx| this.open_tfl_builder_tab(None, None, window, cx));
                },
            )
            .into_any_element()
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
        } else if self.active_view == ActivityView::Tables {
            self.render_tables_sidebar(entity, cx)
        } else if self.active_view == ActivityView::Run {
            self.render_batch_queue(cx)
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
                                this.persist_explorer_state(cx);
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
                            s.child(div().text_size(px(11.)).text_color(hsla(MUTED)).child("重连中"))
                        })
                        .when(!self.resetting_libraries && self.refreshing_libraries && !self.libraries.is_empty(), |s| {
                            s.child(div().text_size(px(11.)).text_color(hsla(MUTED)).child("刷新中"))
                        })
                        .when(!self.resetting_libraries && !self.refreshing_libraries && self.library_error.is_some() && !self.libraries.is_empty(), |s| {
                            s.child(div().text_size(px(11.)).text_color(hsla(WARNING_FG)).child("未更新"))
                        })
                        .child(
                            Button::new("libraries-tfl")
                                .xsmall()
                                .ghost()
                                .label("出表")
                                .tooltip("快速出表（SOC/PT / Shift 偏移表）")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_tfl_builder_tab(None, None, window, cx);
                                })),
                        )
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
                                .tooltip("重连 SAS 服务器，销毁已占用逻辑库并清空 WORK")
                                .disabled(!self.can_reset_libraries())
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
                        .on_action(cx.listener(|this, _: &ExplorerCut, window, cx| {
                            let targets = this.explorer_keyboard_targets(false, false);
                            this.set_explorer_clipboard(targets, true, window, cx);
                        }))
                        .on_action(cx.listener(|this, _: &ExplorerCopy, window, cx| {
                            let targets = this.explorer_keyboard_targets(false, false);
                            this.set_explorer_clipboard(targets, false, window, cx);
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
            .rounded(px(10.))
            .overflow_hidden()
            .bg(hsla(SURFACE))
            .border_1()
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

    pub(super) fn tab_is_running(&self, tab: &Tab) -> bool {
        if !tab.is_sas() {
            return false;
        }
        if let Some(path) = tab.path.as_ref() {
            self.submitted_files.front().and_then(Option::as_ref) == Some(path)
                || self.pending_run_load.as_ref() == Some(path)
        } else if let Some(editor) = tab.editor() {
            self.submitted_scopes.front() == Some(&ProgramScope::Untitled(editor.entity_id()))
        } else {
            false
        }
    }

    pub(super) fn tab_run_issue(&self, tab: &Tab) -> Option<RunIssue> {
        if !tab.is_sas() || self.tab_is_running(tab) {
            return None;
        }
        if let Some(path) = tab.path.as_ref() {
            self.run_issues.get(path).copied()
        } else if let Some(editor) = tab.editor() {
            self.untitled_run_issues.get(&editor.entity_id()).copied()
        } else {
            None
        }
    }

    // ---------- 标签栏 ----------
    pub(super) fn render_tab_bar(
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
            let is_tfl_builder = tab.is_tfl_builder();
            let is_batch_overview = tab.is_batch_overview();
            let is_lineage = tab.is_lineage();
            let tab_running = self.tab_is_running(tab);
            let tab_issue = self.tab_run_issue(tab);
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
                    .h(px(28.))
                    .px(px(10.))
                    .gap(px(6.))
                    .items_center()
                    .cursor_pointer()
                    .rounded(px(7.))
                    .border_1()
                    .border_color(if active {
                        hsla(STRONG_BORDER).opacity(0.65)
                    } else {
                        gpui_kit::transparent_black()
                    })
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
                    .child(if is_batch_overview {
                        svg_icon(ICON_DEBUG, 14., hsla(ACCENT))
                    } else if is_lineage {
                        svg_icon(ICON_LINEAGE, 14., hsla(ACCENT))
                    } else if is_rtf_preview {
                        svg_icon(crate::components::ICON_COLUMNS, 14., hsla(INFO_FG))
                    } else if is_tfl_builder {
                        svg_icon(ICON_TFL, 14., hsla(ACCENT))
                    } else if is_diff {
                        svg_icon(ICON_QC_DIFF, 14., hsla(DATASET_ICON))
                    } else if is_dataset {
                        dataset_icon(14.)
                    } else {
                        file_icon(14.)
                    })
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(5.))
                            .when(tab_running, |s| {
                                s.child(
                                    div()
                                        .id(format!("tab-spinner-{gid}-{i}"))
                                        .test_support()
                                        .flex_none()
                                        .size(px(14.))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(loading_icon(
                                            format!("tab-spinner-anim-{gid}-{i}"),
                                            14.,
                                            hsla(INFO_FG),
                                        )),
                                )
                            })
                            .when_some(tab_issue, |s, issue| {
                                let prefix = match issue {
                                    RunIssue::Error => "tab-error",
                                    RunIssue::Warning => "tab-warning",
                                };
                                s.child(run_issue_circle_icon(format!("{prefix}-{gid}-{i}"), issue, 14.))
                            })
                            .child(
                                div()
                                    .id(format!("tab-title-{gid}-{i}"))
                                    .test_support()
                                    .text_size(px(13.))
                                    .text_color(hsla(if active {
                                        TAB_ACTIVE_FG
                                    } else if selected {
                                        FG
                                    } else {
                                        MUTED
                                    }))
                                    .child(tab.title.clone()),
                            ),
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
            let running = self.has_run_work();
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
                    .when(running && self.stop_request.is_none(), |s| s.child(stop_btn))
                    .when(self.stop_request.is_some(), |s| s.child(loading_icon("waiting-for-stop", 15., hsla(WARNING_FG))))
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
            .h(px(38.))
            .flex_none()
            .w_full()
            .items_center()
            .px(px(6.))
            .gap(px(4.))
            .bg(hsla(SURFACE))
            .border_b_1()
            .border_color(hsla(BORDER))
            .child(tabs_row)
            .child(div().flex_1());
        if let Some(right) = right_controls {
            bar = bar.child(right);
        }
        bar.into_any_element()
    }

    // ---------- 项目侧边栏 ----------
    pub(super) fn render_project_group_header(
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

    pub(super) fn render_project_entry_row(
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

    pub(super) fn render_projects_sidebar(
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


    pub(super) fn render_empty_editor(&self) -> AnyElement {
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

    pub(super) fn render_empty_workbench(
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
            .rounded(px(10.))
            .overflow_hidden()
            .border_1()
            .border_color(hsla(BORDER))
            .bg(hsla(EDITOR_BG))
            .when(self.accepts_file_drop(), |s| {
                s.drag_over::<ExternalPaths>(|s, _, _, _| s.bg(hsla(INFO_BG)))
            })
            .child(
                h_flex()
                    .h(px(38.))
                    .flex_none()
                    .w_full()
                    .items_center()
                    .px(px(6.))
                    .bg(hsla(SURFACE))
                    .border_b_1()
                    .border_color(hsla(BORDER))
                    .child(add_tab),
            )
            .child(div().flex_1().min_h_0().min_w_0().child(self.render_empty_editor()))
            .into_any_element()
    }

    pub(super) fn render_editor_area(&self, entity: &Entity<IdeApp>, cx: &mut Context<IdeApp>) -> AnyElement {
        match &self.layout {
            Some(root) => self.render_layout_node(root, entity, cx),
            None => self.render_empty_workbench(entity, cx),
        }
    }

    pub(super) fn render_layout_node(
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

    pub(super) fn render_layout_sash(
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

    pub(super) fn render_editor_group(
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
            .rounded(px(10.))
            .overflow_hidden()
            .border_1()
            .border_color(hsla(BORDER))
            .bg(hsla(EDITOR_BG))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this: &mut IdeApp, _event: &MouseDownEvent, _window, cx| {
                    if this.active_group_id != gid && this.group_index(gid).is_some() {
                        this.active_group_id = gid;
                        this.sync_output_scope_to_active_tab(cx);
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
    pub(super) fn render_find(&self, cx: &Context<Self>) -> impl IntoElement {
        let panel = &self.find;
        let results = &panel.results;
        let editor = matches!(panel.target, Some(FindTarget::Editor(_)));
        let empty = results.hits.is_empty();
        let pending = panel.pending.is_some();
        let count = if pending {
            "查找中…".to_string()
        } else if results.error.is_some() {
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
            button(id, title).icon(icon).disabled(empty && !pending).on_click(cx.listener(move |this, _, w, cx| {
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
                .text_color(hsla(if empty && !pending { ERROR_FG } else { FG })).child(count))
            .child(navigation(true)).child(navigation(false))
            .child(button("find-close", "关闭 (Esc)").icon(IconName::Close)
                .on_click(cx.listener(|this, _, w, cx| this.close_find(w, cx))));
        let sash = resize_sash(
            "find-resize", "find-resize", SashAxis::Vertical, true,
            self.active_resize == Some(ResizeDrag::FindWidth), ResizeDrag::FindWidth, &cx.entity(),
        )
        .test_support().absolute().left_0().top_0()
        .capture_any_mouse_down(|_, window, _| window.prevent_default());
        let widget = v_flex().id("find-widget").test_support().track_focus(&panel.focus).when(editor, |w| w.occlude()).relative().w_full().max_w(px(panel.width)).min_w_0()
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
        // 编辑器中浮动在右上角，避免打开查找/替换面板时正文下移；日志面板保持原流式布局。
        if editor {
            h_flex()
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .justify_end()
                .pr(px(FIND_RIGHT_MARGIN))
                .child(widget.child(sash))
        } else {
            h_flex().flex_none().w_full().justify_end().pr(px(FIND_RIGHT_MARGIN))
                .on_drag_move(cx.listener(|this, event: &DragMoveEvent<ResizeDrag>, _, cx| {
                    if *event.drag(cx) == ResizeDrag::FindWidth {
                        this.on_resize_drag(&ResizeDrag::FindWidth, event, cx);
                    }
                }))
                .child(widget.child(sash))
        }
    }

    pub(super) fn cycle_find_focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        let replace = self.find.replace_mode && self.find.input.read(cx).focus_handle(cx).is_focused(window);
        self.focus_find_input(replace, window, cx);
    }

    pub(super) fn render_log_goto(&self, cx: &Context<Self>) -> impl IntoElement {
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

    pub(super) fn render_editor_pane(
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
            TabContent::Dataset {
                info,
                status,
                table,
                filter_input,
                applied_filter,
                filter_error,
                filter_loading,
                ..
            } => {
                return self.render_dataset_pane(
                    &ws_name,
                    info,
                    status,
                    table,
                    filter_input,
                    applied_filter.as_deref(),
                    filter_error.as_deref(),
                    *filter_loading,
                    cx,
                );
            }
            TabContent::Diff(view) => {
                return view.clone().into_any_element();
            }
            TabContent::RtfPreview(view) => {
                return view.clone().into_any_element();
            }
            TabContent::TflBuilder(view) => {
                return view.clone().into_any_element();
            }
            TabContent::BatchOverview => {
                return self.render_batch_overview_pane(cx);
            }
            TabContent::Lineage => {
                return self.render_lineage_pane(cx);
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

        let external_banner = tab.external_change.as_ref().map(|change| {
            let nav_id = tab.nav_id;
            let dirty = tab.dirty;
            let syncing = change.syncing;
            let message = if dirty {
                "该文件已在外部被修改（当前有未保存更改），是否放弃未保存更改并同步更新？"
            } else {
                "该文件已在外部被修改，是否同步更新为最新内容？"
            };
            let sync_btn = Button::new(("external-change-sync", nav_id as usize))
                .xsmall()
                .compact()
                .label(if dirty { "放弃更改并同步" } else { "同步更新" })
                .loading(syncing)
                .disabled(syncing)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.sync_tab_from_disk(nav_id, window, cx);
                }));
            let sync_btn = if dirty { sync_btn.danger() } else { sync_btn.primary() };
            let dismiss_btn = Button::new(("external-change-dismiss", nav_id as usize))
                .ghost()
                .xsmall()
                .compact()
                .label(if dirty { "保留当前内容" } else { "暂不同步" })
                .disabled(syncing)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.dismiss_tab_external_change(nav_id, cx);
                }));
            h_flex()
                .id(("external-change-banner", nav_id as usize))
                .test_support()
                .flex_none()
                .w_full()
                .px(px(14.))
                .py(px(6.))
                .gap_2()
                .items_center()
                .bg(hsla(WARNING_BG))
                .border_b_1()
                .border_color(hsla(WARNING_FG).opacity(0.45))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(12.))
                        .text_color(hsla(WARNING_FG))
                        .child(message),
                )
                .child(
                    h_flex()
                        .flex_none()
                        .gap_1p5()
                        .items_center()
                        .child(sync_btn)
                        .child(dismiss_btn),
                )
        });

        let show_find = is_active_group
            && self.find.target == Some(FindTarget::Editor(editor.entity_id()));
        let pane = v_flex()
            .size_full()
            .bg(hsla(EDITOR_BG))
            .child(crumbs)
            .when_some(external_banner, |pane, banner| pane.child(banner))
            .child(
                div()
                    .id(format!("editor-body-{}", tab.nav_id))
                    .test_support()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .overflow_hidden()
                    .on_drag_move(cx.listener(|this, event: &DragMoveEvent<ResizeDrag>, _, cx| {
                        if *event.drag(cx) == ResizeDrag::FindWidth {
                            this.on_resize_drag(&ResizeDrag::FindWidth, event, cx);
                        }
                    }))
                    .capture_action(cx.listener({
                        let editor = editor.clone();
                        move |this, _: &input::Backspace, window, cx| {
                            if this.try_smart_backspace_in_editor(&editor, window, cx) {
                                cx.stop_propagation();
                            }
                        }
                    }))
                    .capture_action(cx.listener({
                        let editor = editor.clone();
                        move |this, _: &input::IndentInline, window, cx| {
                            if this.try_expand_snippet_in_editor(&editor, window, cx) {
                                cx.stop_propagation();
                            }
                        }
                    }))
                    .capture_action(cx.listener({
                        let editor = editor.clone();
                        move |_, _: &input::ShowCompletions, window, cx| {
                            editor.update(cx, |state, cx| {
                                state.dismiss_completion_overlay(cx);
                                state.show_completions(window, cx);
                            });
                            cx.stop_propagation();
                        }
                    }))
                    .capture_action(cx.listener(|this, _: &ViewLineageAtCursor, window, cx| {
                        if let Some(ds) = this.dataset_at_active_editor_cursor(cx) {
                            this.open_lineage_tab(Some(ds.key()), window, cx);
                        } else if let Some(path) = this.active_tab().and_then(|t| t.path.clone()) {
                            this.open_program_lineage_tab(path, window, cx);
                        }
                        cx.stop_propagation();
                    }))
                    .child(
                        Editor::new(editor)
                            .bordered(false)
                            .appearance(true)
                            .h(relative(1.0))
                            .gutter_style(gutter)
                            .context_menu({
                                let editor = editor.clone();
                                let is_sas = tab.is_sas();
                                let has_path = tab.path.is_some();
                                let can_nav_back = !self.nav_back_stack.is_empty();
                                move |menu, _, cx| {
                                    let state = editor.read(cx);
                                    let caps = state.context_menu_capabilities();
                                    let has_selection = !state.selected_range().is_empty();
                                    let ds_at_cursor = is_sas
                                        .then(|| {
                                            crate::lineage::extract_dataset_ref_at(
                                                &state.text().to_string(),
                                                state.selected_range().end,
                                            )
                                        })
                                        .flatten();
                                    let menu = input::default_context_menu(menu, caps);
                                    let menu = if is_sas {
                                        let menu = menu
                                            .separator()
                                            .menu("转到宏定义", Box::new(GoToMacroDefinition))
                                            .menu_with_disabled(
                                                "返回上一位置",
                                                !can_nav_back,
                                                Box::new(NavigateBack),
                                            );
                                        if let Some((ds, true)) = ds_at_cursor {
                                            menu.menu(
                                                format!("查看数据集血缘 ({})", ds.key()),
                                                Box::new(ViewLineageAtCursor),
                                            )
                                        } else if has_path {
                                            menu.menu(
                                                "查看当前程序血缘与影响",
                                                Box::new(ViewLineageAtCursor),
                                            )
                                        } else {
                                            menu
                                        }
                                    } else {
                                        menu
                                    };
                                    menu.separator()
                                        .menu_with_disabled(
                                            "添加到代码片段…",
                                            !has_selection,
                                            Box::new(AddSelectionToSnippet),
                                        )
                                        .menu("管理代码片段…", Box::new(OpenSnippetManager))
                                }
                            }),
                    )
                    .when(show_find, |body| body.child(self.render_find(cx))),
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

    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_dataset_pane(
        &self,
        ws_name: &str,
        info: &DatasetInfo,
        status: &DatasetStatus,
        table: &Entity<TableState<DatasetTable>>,
        filter_input: &Entity<InputState>,
        applied_filter: Option<&str>,
        filter_error: Option<&str>,
        filter_loading: bool,
        cx: &mut Context<IdeApp>,
    ) -> AnyElement {
        let mono = cx.theme().mono_font_family.clone();
        let input_id = filter_input.entity_id();
        let has_input = !filter_input.read(cx).value().trim().is_empty();
        let is_applied = applied_filter.is_some();
        let show_clear = is_applied || has_input || filter_error.is_some();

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
        if is_applied
            && let DatasetStatus::Ready { loaded, truncated } = status
        {
            let text = if *truncated {
                format!("已筛选：前 {loaded} 行 / 共 {} 行", info.nobs)
            } else {
                format!("已筛选：{loaded} / {} 行", info.nobs)
            };
            info_bar = info_bar.child(
                h_flex()
                    .id("dataset-filter-badge")
                    .test_support()
                    .px(px(6.))
                    .py(px(1.))
                    .rounded(px(4.))
                    .bg(hsla(INFO_BG))
                    .text_size(px(11.5))
                    .text_color(hsla(INFO_FG))
                    .child(text),
            );
            info_bar = info_bar.child(
                div()
                    .text_size(px(12.))
                    .text_color(hsla(MUTED))
                    .child(format!("{} 列", info.nvar)),
            );
        } else {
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
            if let DatasetStatus::Ready { loaded, truncated } = status {
                let (is_virt, cached, total, loading_pages) = {
                    let d = table.read(cx).delegate();
                    (d.is_virtual(), d.cached_rows(), d.total_rows(), d.pages.is_loading())
                };
                if is_virt {
                    let msg = if loading_pages {
                        format!("按需虚拟分页 · 正在加载…（已缓存 {cached} / {total} 行）")
                    } else {
                        format!("按需虚拟分页 · 已缓存 {cached} / {total} 行")
                    };
                    info_bar = info_bar.child(
                        div()
                            .id("dataset-virtual-badge")
                            .test_support()
                            .text_size(px(12.))
                            .text_color(hsla(INFO_FG))
                            .child(msg),
                    );
                } else if *truncated || (*loaded as u64) < info.nobs {
                    info_bar = info_bar.child(
                        div()
                            .text_size(px(12.))
                            .text_color(hsla(WARNING_FG))
                            .child(format!("仅加载前 {loaded} 行")),
                    );
                }
            }
        }
        let sel_summary = {
            let d = table.read(cx).delegate();
            d.selection.summary_label(d.total_rows(), d.columns.len())
        };
        if let Some(summary) = sel_summary {
            info_bar = info_bar.child(
                div()
                    .id("dataset-selection-badge")
                    .test_support()
                    .px(px(6.))
                    .py(px(1.))
                    .rounded(px(4.))
                    .bg(hsla(INFO_BG))
                    .text_size(px(11.5))
                    .text_color(hsla(INFO_FG))
                    .child(summary),
            );
        }
        info_bar = info_bar.child(div().flex_1()).child(
            div()
                .text_size(px(11.5))
                .text_color(hsla(MUTED_DIM))
                .child("拖动 / Shift / Ctrl 多选单元格，Ctrl+C 复制，Ctrl+Shift+C 含列名复制"),
        );

        let filter_bar = h_flex()
            .id("dataset-filter-bar")
            .h(px(36.))
            .flex_none()
            .px(px(14.))
            .gap_2()
            .items_center()
            .bg(hsla(CHROME_BG))
            .border_b_1()
            .border_color(hsla(BORDER))
            .child(
                div()
                    .flex_none()
                    .px(px(6.))
                    .py(px(2.))
                    .rounded(px(4.))
                    .font_family(mono.clone())
                    .text_size(px(11.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(hsla(if is_applied { ACCENT } else { MUTED }))
                    .bg(hsla(if is_applied { INFO_BG } else { HOVER_BG }))
                    .child("WHERE"),
            )
            .child(
                div()
                    .id("dataset-filter-input")
                    .test_support()
                    .flex_1()
                    .min_w_0()
                    .child(Input::new(filter_input).small().w_full()),
            )
            .child(
                Button::new("dataset-filter-apply")
                    .ghost()
                    .label(if filter_loading { "筛选中…" } else { "筛选" })
                    .h(px(24.))
                    .px_2()
                    .rounded(px(5.))
                    .text_size(px(12.))
                    .text_color(hsla(if is_applied || has_input {
                        FG_BRIGHT
                    } else {
                        MUTED
                    }))
                    .disabled(filter_loading)
                    .tooltip("应用 SAS 筛选条件 (Enter)")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.apply_dataset_filter_by_input(input_id, cx);
                    })),
            )
            .when(show_clear, |bar| {
                bar.child(
                    Button::new("dataset-filter-clear")
                        .ghost()
                        .label("清除")
                        .h(px(24.))
                        .px_2()
                        .rounded(px(5.))
                        .text_size(px(12.))
                        .text_color(hsla(MUTED))
                        .tooltip("清除筛选并显示全部数据")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.clear_dataset_filter_by_input(input_id, window, cx);
                        })),
                )
            });

        let error_bar = filter_error.map(|err| {
            h_flex()
                .id("dataset-filter-error")
                .test_support()
                .flex_none()
                .px(px(14.))
                .py(px(5.))
                .gap_2()
                .items_center()
                .bg(hsla(ERROR_BG))
                .border_b_1()
                .border_color(hsla(BORDER))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .font_family(mono.clone())
                        .text_size(px(11.5))
                        .text_color(hsla(ERROR_FG))
                        .child(err.to_string()),
                )
                .child(
                    Button::new("dataset-filter-error-close")
                        .ghost()
                        .xsmall()
                        .compact()
                        .icon(IconName::Close)
                        .tooltip("关闭错误提示")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.dismiss_dataset_filter_error_by_input(input_id, cx);
                        })),
                )
        });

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
            DatasetStatus::Ready { .. } => wrap_dataset_table_element(
                div().id("dataset-table-wrap").size_full(),
                table.clone(),
                cx.entity().downgrade(),
                DataTable::new(table)
                    .small()
                    .stripe(false)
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
            .child(filter_bar)
            .children(error_bar)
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


}

impl Render for IdeApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.reset_hidden_find(cx);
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
                .gap(px(6.))
                .child(build_editor())
                .child(bottom_panel)
                .into_any_element(),
            (true, DockTarget::Left) => h_flex()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .h_full()
                .gap(px(6.))
                .items_stretch()
                .child(bottom_panel)
                .child(build_editor())
                .into_any_element(),
            (true, DockTarget::Right) => h_flex()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .h_full()
                .gap(px(6.))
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
            .bg(hsla(CHROME_BG))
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
        let mut cards = h_flex()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .h_full()
            .p(px(6.))
            .gap(px(6.))
            .items_stretch();
        if self.sidebar_visible {
            cards = cards.child(sidebar);
        }
        cards = cards.child(main_col);
        body = body.child(cards);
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
            .bg(hsla(CHROME_BG))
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
            .on_action(cx.listener(|this, _: &TransformToLowercase, window, cx| {
                this.transform_active_editor_case(false, true, window, cx);
            }))
            .on_action(cx.listener(|this, _: &TransformToUppercase, window, cx| {
                this.transform_active_editor_case(true, true, window, cx);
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
                     _: &GoToMacroDefinition,
                     window: &mut Window,
                     cx: &mut Context<IdeApp>| {
                        this.go_to_macro_definition(window, cx);
                    },
                ),
            )
            .on_action(
                cx.listener(
                    |this: &mut IdeApp,
                     _: &NavigateBack,
                     window: &mut Window,
                     cx: &mut Context<IdeApp>| {
                        this.navigate_back(window, cx);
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
        if self.shortcuts_modal_open {
            root = root.child(self.render_shortcuts_modal(&entity, cx));
        }
        if let Some(stats) = &self.column_stats_modal {
            root = root.child(self.render_column_stats_modal(stats, &entity, cx));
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


