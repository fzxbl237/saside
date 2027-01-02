//! IDE 各类模态弹窗（删除确认、文件属性、代码片段、IOM、项目管理、主题、快捷键、更新）。

use super::*;
use super::theme::hsla;

pub(super) struct SnippetModalState {
    pub(super) editing_index: Option<usize>,
    pub(super) filter_input: Entity<InputState>,
    pub(super) trigger_input: Entity<InputState>,
    pub(super) desc_input: Entity<InputState>,
    pub(super) body_editor: Entity<EditorState>,
    pub(super) error: Option<String>,
    pub(super) notice: Option<String>,
    pub(super) previous_focus: Option<FocusHandle>,
    pub(super) _subscriptions: Vec<Subscription>,
}

#[derive(Clone, Debug)]
pub(super) enum UpdateStatus {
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

pub(super) enum UpdateDownloadEvent {
    Progress { received: u64, total: Option<u64> },
    Extracting,
    Finished(Result<PathBuf, String>),
}


impl IdeApp {
    pub(super) fn render_explorer_delete_modal(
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
            .on_action(|_: &TransformToLowercase, _, _| {})
            .on_action(|_: &TransformToUppercase, _, _| {})
            .on_action(|_: &NewFile, _, _| {})
            .on_action(|_: &OpenFile, _, _| {})
            .on_action(|_: &GoToLine, _, _| {})
            .on_action(|_: &GoToMacroDefinition, _, _| {})
            .on_action(|_: &NavigateBack, _, _| {})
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
                    .when(!modal.dirty_versions.is_empty(), |s| {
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
                                    modal.dirty_versions.len()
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

    pub(super) fn open_file_properties(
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

    pub(super) fn close_file_properties(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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

    pub(super) fn copy_file_properties_path(&mut self, cx: &mut Context<Self>) {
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

    pub(super) fn render_file_properties_modal(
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
            .on_action(|_: &TransformToLowercase, _, _| {})
            .on_action(|_: &TransformToUppercase, _, _| {})
            .on_action(|_: &NewFile, _, _| {})
            .on_action(|_: &OpenFile, _, _| {})
            .on_action(|_: &GoToLine, _, _| {})
            .on_action(|_: &GoToMacroDefinition, _, _| {})
            .on_action(|_: &NavigateBack, _, _| {})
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


    pub(super) fn render_snippet_modal(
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
            .on_action(|_: &TransformToLowercase, _, _| {})
            .on_action(|_: &TransformToUppercase, _, _| {})
            .on_action(|_: &NewFile, _, _| {})
            .on_action(|_: &OpenFile, _, _| {})
            .on_action(|_: &GoToLine, _, _| {})
            .on_action(|_: &GoToMacroDefinition, _, _| {})
            .on_action(|_: &NavigateBack, _, _| {})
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


    pub(super) fn render_iom_connect_modal(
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

    pub(super) fn render_save_project_modal(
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

    pub(super) fn render_theme_picker(&self, picker: &ThemePicker, cx: &Context<Self>) -> AnyElement {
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
                .on_action(|_: &TransformToLowercase, _, _| {})
                .on_action(|_: &TransformToUppercase, _, _| {})
                .on_action(|_: &AddSelectionToSnippet, _, _| {})
                .on_action(|_: &OpenSnippetManager, _, _| {})
                .on_action(|_: &NewFile, _, _| {})
                .on_action(|_: &OpenFile, _, _| {})
                .on_action(|_: &GoToLine, _, _| {})
                .on_action(|_: &GoToMacroDefinition, _, _| {})
                .on_action(|_: &NavigateBack, _, _| {})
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

    pub(super) fn render_project_picker_modal(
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

    pub(super) fn render_shortcuts_modal(
        &self,
        entity: &Entity<IdeApp>,
        cx: &Context<IdeApp>,
    ) -> AnyElement {
        let close_bg = entity.clone();
        let close_btn = entity.clone();
        let close_footer = entity.clone();
        let groups: &[(&str, &[(&str, &str)])] = &[
            (
                "运行与调试",
                &[("F3", "运行选中代码（未选中时运行全文）")],
            ),
            (
                "文件与项目",
                &[
                    ("Ctrl+N", "新建 SAS 文件"),
                    ("Ctrl+O", "打开文件"),
                    ("Ctrl+S", "保存当前文件"),
                    ("Ctrl+K Ctrl+T", "切换颜色主题"),
                ],
            ),
            (
                "编辑与代码",
                &[
                    ("Ctrl+Space", "触发代码补全"),
                    ("Ctrl+/", "注释选中行"),
                    ("Ctrl+Shift+/", "取消注释选中行"),
                    ("Ctrl+Shift+L", "选中文本转小写"),
                    ("Ctrl+Shift+U", "选中文本转大写"),
                    ("Ctrl+Z / Ctrl+Y", "撤销 / 重做"),
                    ("Ctrl+X / C / V / A", "剪切 / 复制 / 粘贴 / 全选"),
                ],
            ),
            (
                "搜索与导航",
                &[
                    ("Ctrl+F", "编辑器 / 日志查找"),
                    ("Ctrl+H", "编辑器替换"),
                    ("Ctrl+Shift+F", "工作区查找"),
                    ("Ctrl+Shift+H", "工作区替换"),
                    ("Ctrl+G", "跳转到行"),
                    ("F12", "转到宏定义"),
                    ("Alt+Left", "返回上一位置"),
                ],
            ),
            (
                "资源管理器",
                &[
                    ("F2", "重命名"),
                    ("Delete", "删除"),
                    ("Ctrl+C / X / V", "复制 / 剪切 / 粘贴"),
                    ("Shift+Alt+R", "在系统资源管理器中显示"),
                    ("Shift+Alt+C", "复制绝对路径"),
                    ("Ctrl+K Ctrl+Shift+C", "复制相对路径"),
                ],
            ),
            (
                "数据集表格",
                &[
                    ("Ctrl+C", "复制选区"),
                    ("Ctrl+Shift+C", "复制选区（含表头）"),
                    ("Shift+Left / Right", "向左 / 向右扩展选区"),
                ],
            ),
        ];

        div()
            .id("shortcuts-modal-backdrop")
            .occlude()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(gpui_kit::black().opacity(0.45))
            .on_click(move |_, _, cx| {
                close_bg.update(cx, |this, cx| this.close_shortcuts_modal(cx));
            })
            .child(
                v_flex()
                    .id("shortcuts-modal")
                    .test_support()
                    .w(px(580.))
                    .max_h(px(540.))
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
                            .flex_none()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(15.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(hsla(FG_BRIGHT))
                                    .child("快捷键速查"),
                            )
                            .child(
                                Button::new("shortcuts-modal-close")
                                    .xsmall()
                                    .ghost()
                                    .label("×")
                                    .on_click(move |_, _, cx| {
                                        close_btn.update(cx, |this, cx| {
                                            this.close_shortcuts_modal(cx)
                                        });
                                    }),
                            ),
                    )
                    .child(
                        v_flex()
                            .id("shortcuts-modal-scroll")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .gap_3()
                            .pr(px(4.))
                            .children(groups.iter().map(|(section, items)| {
                                v_flex()
                                    .gap_1()
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(hsla(ACCENT))
                                            .pb(px(2.))
                                            .border_b_1()
                                            .border_color(hsla(BORDER))
                                            .child(*section),
                                    )
                                    .children(items.iter().map(|(keys, desc)| {
                                        h_flex()
                                            .items_center()
                                            .justify_between()
                                            .py(px(3.))
                                            .gap_3()
                                            .child(
                                                div()
                                                    .text_size(px(12.))
                                                    .text_color(hsla(FG))
                                                    .child(*desc),
                                            )
                                            .child(
                                                div()
                                                    .flex_none()
                                                    .px(px(6.))
                                                    .py(px(1.))
                                                    .rounded(px(4.))
                                                    .bg(hsla(EDITOR_BG))
                                                    .border_1()
                                                    .border_color(hsla(BORDER))
                                                    .font_family(
                                                        cx.theme().mono_font_family.clone(),
                                                    )
                                                    .text_size(px(11.))
                                                    .text_color(hsla(FG_BRIGHT))
                                                    .child(*keys),
                                            )
                                    }))
                            })),
                    )
                    .child(
                        h_flex()
                            .flex_none()
                            .items_center()
                            .justify_between()
                            .pt_1()
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(hsla(MUTED_DIM))
                                    .child("按 Esc 关闭"),
                            )
                            .child(
                                Button::new("shortcuts-modal-ok")
                                    .outline()
                                    .small()
                                    .label("关闭")
                                    .on_click(move |_, _, cx| {
                                        close_footer.update(cx, |this, cx| {
                                            this.close_shortcuts_modal(cx)
                                        });
                                    }),
                            ),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn render_update_modal(&self, entity: &Entity<IdeApp>, cx: &Context<IdeApp>) -> AnyElement {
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
                        .on_click(move |_, window, cx| {
                            app.update(cx, |this, cx| {
                                this.restart_and_apply_update(staged.clone(), window, cx)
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

    pub(super) fn render_column_stats_modal(
        &self,
        stats: &crate::dataset_grid::ColumnQuickStats,
        entity: &Entity<IdeApp>,
        cx: &Context<IdeApp>,
    ) -> AnyElement {
        let close_bg = entity.clone();
        let close_btn = entity.clone();
        let close_footer = entity.clone();
        let summary_text = stats.format_summary_text();
        let missing_pct = stats.missing_pct();
        let stat_card = |label: &'static str, value: String, color: Swatch| {
            v_flex()
                .flex_1()
                .min_w_0()
                .px(px(10.))
                .py(px(7.))
                .gap_0p5()
                .rounded(px(5.))
                .bg(hsla(EDITOR_BG))
                .border_1()
                .border_color(hsla(BORDER))
                .child(div().text_size(px(11.)).text_color(hsla(MUTED)).child(label))
                .child(
                    div()
                        .font_family(cx.theme().mono_font_family.clone())
                        .text_size(px(13.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(hsla(color))
                        .child(value),
                )
        };
        let scope_text = if stats.is_partial_sample {
            format!(
                "统计范围：当前已加载 {} / 共 {} 行（分页表未加载全表）",
                stats.loaded_rows, stats.total_rows
            )
        } else {
            format!("统计范围：全部 {} 行", stats.loaded_rows)
        };

        div()
            .id("column-stats-backdrop")
            .occlude()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(gpui_kit::black().opacity(0.45))
            .on_click(move |_, _, cx| {
                close_bg.update(cx, |this, cx| this.close_column_stats_modal(cx));
            })
            .child(
                v_flex()
                    .id("column-stats-modal")
                    .test_support()
                    .w(px(520.))
                    .max_h(px(520.))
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
                                v_flex()
                                    .gap_0p5()
                                    .child(
                                        div()
                                            .text_size(px(15.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(hsla(FG_BRIGHT))
                                            .child(format!("单列快速统计：{}", stats.column_name)),
                                    )
                                    .child(
                                        div()
                                            .font_family(cx.theme().mono_font_family.clone())
                                            .text_size(px(11.5))
                                            .text_color(hsla(MUTED))
                                            .child(stats.dataset_label.clone()),
                                    ),
                            )
                            .child(
                                Button::new("col-stats-close")
                                    .xsmall()
                                    .ghost()
                                    .label("×")
                                    .on_click(move |_, _, cx| {
                                        close_btn.update(cx, |this, cx| {
                                            this.close_column_stats_modal(cx)
                                        });
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .px(px(10.))
                            .py(px(5.))
                            .rounded(px(5.))
                            .bg(hsla(if stats.is_partial_sample {
                                WARNING_BG
                            } else {
                                INFO_BG
                            }))
                            .text_size(px(11.5))
                            .text_color(hsla(if stats.is_partial_sample {
                                WARNING_FG
                            } else {
                                INFO_FG
                            }))
                            .child(scope_text),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .child(stat_card("非空", stats.non_missing.to_string(), SUCCESS_FG))
                            .child(stat_card("缺失", stats.missing.to_string(), if stats.missing > 0 { WARNING_FG } else { FG_BRIGHT }))
                            .child(stat_card("缺失率", format!("{missing_pct:.1}%"), if stats.missing > 0 { WARNING_FG } else { FG_BRIGHT }))
                            .child(stat_card("唯一值", stats.unique_non_missing.to_string(), ACCENT)),
                    )
                    .when_some(stats.numeric.as_ref(), |el, num| {
                        el.child(
                            v_flex()
                                .gap_1()
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(hsla(MUTED))
                                        .child("数值分布"),
                                )
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .child(stat_card("最小值", crate::dataset_grid::format_stat_num(num.min), FG_BRIGHT))
                                        .child(stat_card("中位数", crate::dataset_grid::format_stat_num(num.median), FG_BRIGHT))
                                        .child(stat_card("均值", crate::dataset_grid::format_stat_num(num.mean), ACCENT))
                                        .child(stat_card("最大值", crate::dataset_grid::format_stat_num(num.max), FG_BRIGHT)),
                                ),
                        )
                    })
                    .child(
                        v_flex()
                            .gap_1()
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(hsla(MUTED))
                                    .child("高频取值（Top 8）"),
                            )
                            .child(if stats.top_values.is_empty() {
                                div()
                                    .p(px(10.))
                                    .rounded(px(5.))
                                    .bg(hsla(EDITOR_BG))
                                    .text_size(px(12.))
                                    .text_color(hsla(MUTED_DIM))
                                    .child("无非空取值")
                                    .into_any_element()
                            } else {
                                v_flex()
                                    .id("col-stats-top-values")
                                    .max_h(px(190.))
                                    .overflow_y_scroll()
                                    .rounded(px(5.))
                                    .border_1()
                                    .border_color(hsla(BORDER))
                                    .bg(hsla(EDITOR_BG))
                                    .children(stats.top_values.iter().enumerate().map(|(ix, (val, cnt))| {
                                        let pct = if stats.non_missing == 0 {
                                            0.0
                                        } else {
                                            (*cnt as f64) * 100.0 / (stats.non_missing as f64)
                                        };
                                        h_flex()
                                            .px(px(10.))
                                            .py(px(4.))
                                            .gap_2()
                                            .items_center()
                                            .justify_between()
                                            .text_size(px(12.))
                                            .when(ix > 0, |s| s.border_t_1().border_color(hsla(BORDER).opacity(0.45)))
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .truncate()
                                                    .font_family(cx.theme().mono_font_family.clone())
                                                    .text_color(hsla(FG_BRIGHT))
                                                    .child(val.clone()),
                                            )
                                            .child(
                                                div()
                                                    .flex_none()
                                                    .font_family(cx.theme().mono_font_family.clone())
                                                    .text_size(px(11.5))
                                                    .text_color(hsla(MUTED))
                                                    .child(format!("{cnt} ({pct:.1}%)")),
                                            )
                                    }))
                                    .into_any_element()
                            }),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .justify_between()
                            .pt_1()
                            .child(
                                Button::new("col-stats-copy")
                                    .small()
                                    .outline()
                                    .label("复制统计摘要")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(summary_text.clone()));
                                        this.status_detail = "已复制单列统计摘要".into();
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("col-stats-ok")
                                    .small()
                                    .primary()
                                    .label("关闭")
                                    .on_click(move |_, _, cx| {
                                        close_footer.update(cx, |this, cx| {
                                            this.close_column_stats_modal(cx)
                                        });
                                    }),
                            ),
                    ),
            )
            .into_any_element()
    }
}
