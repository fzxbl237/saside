//! 数据集血缘扫描、后台防抖同步与只读影响分析面板。

use super::*;
use super::theme::hsla;

impl IdeApp {
    pub(super) fn schedule_lineage_scan(&mut self, cx: &mut Context<Self>) {
        self.lineage_scan_seq = self.lineage_scan_seq.wrapping_add(1);
        let seq = self.lineage_scan_seq;
        let epoch = self.workspace_epoch;
        let root = self.workspace_dir.clone();
        self.lineage_scanning = true;
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let (files, coverage) = executor
                .spawn(async move {
                    crate::lineage::scan_workspace_disk(
                        &root,
                        crate::lineage::MAX_LINEAGE_FILES,
                        crate::lineage::MAX_LINEAGE_FILE_BYTES,
                    )
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.workspace_epoch != epoch || this.lineage_scan_seq != seq {
                    return;
                }
                this.lineage_index.apply_disk_scan(files, coverage);
                this.lineage_scanning = false;
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn has_open_lineage_tab(&self) -> bool {
        self.groups
            .iter()
            .flat_map(|g| &g.tabs)
            .any(Tab::is_lineage)
    }

    pub(super) fn schedule_lineage_tab_sync(
        &mut self,
        nav_id: u64,
        debounce: bool,
        cx: &mut Context<Self>,
    ) {
        let Some((epoch, rev, workspace)) = self
            .groups
            .iter()
            .flat_map(|g| &g.tabs)
            .find(|t| t.nav_id == nav_id)
            .filter(|t| t.is_sas() && !t.detached_remote && t.remote_source.is_none())
            .map(|t| (self.workspace_epoch, t.edit_revision, self.workspace_dir.clone()))
        else {
            self.lineage_dirty_tabs.remove(&nav_id);
            self.lineage_tab_sync_tasks.remove(&nav_id);
            return;
        };
        let executor = cx.background_executor().clone();
        let task = cx.spawn(async move |this, cx| {
            if debounce && !cfg!(test) {
                executor
                    .timer(std::time::Duration::from_millis(300))
                    .await;
            }
            let Some(snapshot) = this
                .update(cx, |this, cx| {
                    if this.workspace_epoch != epoch {
                        return None;
                    }
                    let tab = this
                        .groups
                        .iter()
                        .flat_map(|g| &g.tabs)
                        .find(|t| t.nav_id == nav_id)?;
                    if tab.edit_revision != rev
                        || !tab.is_sas()
                        || tab.detached_remote
                        || tab.remote_source.is_some()
                    {
                        return None;
                    }
                    let editor = tab.editor()?;
                    Some((
                        tab.path.clone(),
                        tab.title.clone(),
                        editor.read(cx).text().to_string(),
                    ))
                })
                .ok()
                .flatten()
            else {
                return;
            };
            let (path, title, text) = snapshot;
            let parsed = executor
                .spawn(async move {
                    crate::lineage::parse_open_tab_lineage(
                        nav_id,
                        path.as_deref(),
                        &title,
                        &text,
                        &workspace,
                    )
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.workspace_epoch != epoch {
                    return;
                }
                let still_current = this
                    .groups
                    .iter()
                    .flat_map(|g| &g.tabs)
                    .find(|t| t.nav_id == nav_id)
                    .is_some_and(|t| {
                        t.edit_revision == rev
                            && t.is_sas()
                            && !t.detached_remote
                            && t.remote_source.is_none()
                    });
                if !still_current {
                    return;
                }
                this.lineage_index.upsert_parsed_open_tab(nav_id, parsed);
                this.lineage_dirty_tabs.remove(&nav_id);
                this.lineage_tab_sync_tasks.remove(&nav_id);
                cx.notify();
            });
        });
        self.lineage_tab_sync_tasks.insert(nav_id, task);
    }

    pub(super) fn flush_dirty_lineage_tabs(&mut self, cx: &mut Context<Self>) {
        let dirty: Vec<u64> = self.lineage_dirty_tabs.iter().copied().collect();
        for nav_id in dirty {
            self.schedule_lineage_tab_sync(nav_id, false, cx);
        }
    }

    pub(super) fn open_program_lineage_tab(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.lineage_selected_dataset = None;
        self.lineage_selected_program = Some(path);
        self.open_lineage_tab(None, window, cx);
    }

    pub(super) fn dataset_at_active_editor_cursor(
        &self,
        cx: &App,
    ) -> Option<crate::lineage::DatasetId> {
        let tab = self.active_tab()?;
        if !tab.is_sas() {
            return None;
        }
        let editor = tab.editor()?;
        let state = editor.read(cx);
        let text = state.text().to_string();
        let offset = state.selected_range().end;
        let (ds, two_level) = crate::lineage::extract_dataset_ref_at(&text, offset)?;
        if two_level || self.lineage_index.known_datasets().contains(&ds) {
            Some(ds)
        } else {
            None
        }
    }

    pub(super) fn open_lineage_tab(
        &mut self,
        prefill: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(ds_str) = prefill {
            let trimmed = ds_str.trim().to_string();
            self.lineage_filter_text = trimmed.clone();
            self.lineage_selected_program = None;
            self.lineage_selected_dataset = crate::lineage::DatasetId::parse_user_query(&trimmed);
            self.lineage_query_input.update(cx, |input, cx| {
                input.set_value(trimmed, window, cx);
            });
        }
        self.flush_dirty_lineage_tabs(cx);
        if self.lineage_index.coverage.total_sas_files == 0 && !self.lineage_scanning {
            self.schedule_lineage_scan(cx);
        }
        if let Some((gi, ti)) = self.groups.iter().enumerate().find_map(|(gi, g)| {
            g.tabs
                .iter()
                .position(Tab::is_lineage)
                .map(|ti| (gi, ti))
        }) {
            let gid = self.groups[gi].id;
            self.activate_tab(gid, ti, window, cx);
            return;
        }
        let nav_id = self.alloc_id();
        let gi = self.ensure_active_group();
        let group = &mut self.groups[gi];
        group.tabs.push(Tab {
            nav_id,
            nav_path: Arc::new(std::sync::RwLock::new(None)),
            remote_source: None,
            path: None,
            title: "血缘与影响分析".to_string(),
            dirty: false,
            edit_revision: 0,
            detached_remote: false,
            disk_stamp: None,
            external_change: None,
            ignored_external_stamp: None,
            content: TabContent::Lineage,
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

    pub(super) fn jump_to_lineage_source(
        &mut self,
        loc: &crate::lineage::SourceLocation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target_line = loc.line.max(1);
        if let Some(nav_id) = loc.tab_nav_id
            && let Some((gid, ti)) = self.find_tab_by_nav_id(nav_id)
        {
            self.activate_tab(gid, ti, window, cx);
            if let Some(editor) = self.active_tab().and_then(|t| t.editor().cloned()) {
                editor.update(cx, |state, cx| {
                    let lines = state.text().chars().filter(|c| *c == '\n').count() + 1;
                    let ln = target_line.clamp(1, lines) as u32;
                    state.set_cursor_position(Position::new(ln - 1, 0), window, cx);
                    state.focus(window, cx);
                });
            }
            cx.notify();
            return;
        }
        if let Some(path) = loc.file_path.clone() {
            let show = Box::new(move |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
                if let Some(editor) = this.active_tab().and_then(|t| t.editor().cloned()) {
                    editor.update(cx, |state, cx| {
                        let lines = state.text().chars().filter(|c| *c == '\n').count() + 1;
                        let ln = target_line.clamp(1, lines) as u32;
                        state.set_cursor_position(Position::new(ln - 1, 0), window, cx);
                        state.focus(window, cx);
                    });
                }
                cx.notify();
            });
            self.open_paths_internal(&[path], None, None, Some(show), None, true, false, window, cx);
        }
    }

    pub(super) fn render_lineage_pane(&self, cx: &mut Context<IdeApp>) -> AnyElement {
        use crate::lineage::EvidenceSource;
        let cov = &self.lineage_index.coverage;
        let known = self.lineage_index.known_datasets();
        let filter_upper = self.lineage_filter_text.trim().to_ascii_uppercase();
        let filtered_known: Vec<crate::lineage::DatasetId> = known
            .iter()
            .filter(|ds| {
                filter_upper.is_empty()
                    || ds.key().contains(&filter_upper)
                    || ds.name.contains(&filter_upper)
            })
            .take(40)
            .cloned()
            .collect();
        let matching_total = known
            .iter()
            .filter(|ds| {
                filter_upper.is_empty()
                    || ds.key().contains(&filter_upper)
                    || ds.name.contains(&filter_upper)
            })
            .count();

        let coverage_text = if self.lineage_scanning {
            "正在后台扫描 .sas 文件…".to_string()
        } else if cov.truncated_by_file_limit {
            format!(
                "已扫描 {}/{} 个文件（受限于上限 {} 个）",
                cov.scanned_files, cov.total_sas_files, cov.max_files
            )
        } else if cov.skipped_large_files > 0 {
            format!(
                "已扫描 {}/{} 个文件（跳过 {} 个超大文件）",
                cov.scanned_files, cov.total_sas_files, cov.skipped_large_files
            )
        } else {
            format!("已扫描 {}/{} 个 .sas 文件", cov.scanned_files, cov.total_sas_files)
        };
        let coverage_warn = cov.truncated_by_file_limit || cov.skipped_large_files > 0;

        let badge = |label: &'static str, fg: Swatch, bg: Swatch| {
            div()
                .flex_none()
                .px(px(6.))
                .py(px(1.))
                .rounded(px(4.))
                .bg(hsla(bg))
                .text_size(px(10.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(hsla(fg))
                .child(label)
        };

        let render_impact_list = |section_id: &'static str,
                                  title: &'static str,
                                  subtitle: &'static str,
                                  items: Vec<crate::lineage::ProgramImpact>,
                                  is_indirect: bool,
                                  cx: &mut Context<IdeApp>|
         -> AnyElement {
            let count = items.len();
            v_flex()
                .id(section_id)
                .test_support()
                .w_full()
                .rounded(px(6.))
                .border_1()
                .border_color(hsla(BORDER))
                .bg(hsla(SURFACE))
                .overflow_hidden()
                .child(
                    h_flex()
                        .w_full()
                        .px(px(12.))
                        .py(px(7.))
                        .gap_2()
                        .items_center()
                        .border_b_1()
                        .border_color(hsla(BORDER))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(hsla(FG_BRIGHT))
                                .child(format!("{title} ({count})")),
                        )
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(hsla(MUTED))
                                .child(subtitle),
                        ),
                )
                .child(if items.is_empty() {
                    div()
                        .px(px(12.))
                        .py(px(10.))
                        .text_size(px(12.))
                        .text_color(hsla(MUTED_DIM))
                        .child("未发现匹配程序")
                        .into_any_element()
                } else {
                    v_flex()
                        .w_full()
                        .children(items.into_iter().enumerate().map(|(pi, prog)| {
                            let depth_text = if prog.depth <= 1 {
                                "直接".to_string()
                            } else {
                                format!("间接 · {} 层", prog.depth)
                            };
                            let chain_text = prog.via_chain.join(" → ");
                            let ev_rows: Vec<AnyElement> = prog
                                .evidence
                                .into_iter()
                                .enumerate()
                                .map(|(ei, ev)| {
                                    let (ev_fg, ev_bg) = match ev.source {
                                        EvidenceSource::StaticSource => (INFO_FG, SELECTED_BG),
                                        EvidenceSource::SameFileMacroLet => (ACCENT, INFO_BG),
                                        EvidenceSource::RuntimeObserved => (SUCCESS_FG, SUCCESS_BG),
                                        EvidenceSource::DynamicUnresolved => (WARNING_FG, WARNING_BG),
                                    };
                                    let loc_text = if ev.location.line == 0 {
                                        format!("{}（文件级观察）", ev.location.display_name)
                                    } else {
                                        format!("{}:{}", ev.location.display_name, ev.location.line)
                                    };
                                    let include_note = ev.via_include.clone();
                                    let jump_loc = ev.location.clone();
                                    let jump_btn_id = format!("{section_id}-jump-{pi}-{ei}");
                                    h_flex()
                                        .w_full()
                                        .gap_2()
                                        .items_center()
                                        .text_size(px(11.5))
                                        .child(badge(ev.source.label(), ev_fg, ev_bg))
                                        .child(
                                            div()
                                                .flex_none()
                                                .text_color(hsla(MUTED))
                                                .child(ev.kind.label()),
                                        )
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .truncate()
                                                .font_family(cx.theme().mono_font_family.clone())
                                                .text_color(hsla(FG))
                                                .child(if let Some(inc) = include_note {
                                                    format!("{loc_text} [经 %include {inc}]")
                                                } else {
                                                    loc_text
                                                }),
                                        )
                                        .child(
                                            Button::new(jump_btn_id)
                                                .xsmall()
                                                .compact()
                                                .ghost()
                                                .label("定位源码")
                                                .on_click(cx.listener(move |this, _, window, cx| {
                                                    this.jump_to_lineage_source(&jump_loc, window, cx);
                                                })),
                                        )
                                        .into_any_element()
                                })
                                .collect();
                            v_flex()
                                .w_full()
                                .px(px(12.))
                                .py(px(8.))
                                .gap_1()
                                .when(pi > 0, |s| s.border_t_1().border_color(hsla(BORDER).opacity(0.5)))
                                .child(
                                    h_flex()
                                        .w_full()
                                        .gap_2()
                                        .items_center()
                                        .child(
                                            div()
                                                .font_family(cx.theme().mono_font_family.clone())
                                                .text_size(px(12.5))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(hsla(FG_BRIGHT))
                                                .child(prog.display_name),
                                        )
                                        .child(badge(
                                            if prog.depth <= 1 { "直接" } else { "间接" },
                                            if prog.depth <= 1 { ACCENT } else { MUTED },
                                            if prog.depth <= 1 { SELECTED_BG } else { HOVER_BG },
                                        ))
                                        .when(prog.from_unsaved_tab, |s| {
                                            s.child(badge("未保存缓冲", WARNING_FG, WARNING_BG))
                                        })
                                        .when(is_indirect, |s| {
                                            s.child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .truncate()
                                                    .text_size(px(11.))
                                                    .text_color(hsla(MUTED))
                                                    .child(format!("{depth_text} · {chain_text}")),
                                            )
                                        }),
                                )
                                .children(ev_rows)
                        }))
                        .into_any_element()
                })
                .into_any_element()
        };

        let result_body: AnyElement = if let Some(prog_path) = &self.lineage_selected_program
            && self.lineage_selected_dataset.is_none()
        {
            if let Some(pres) = self.lineage_index.query_program(prog_path) {
                let mut read_keys: Vec<String> = pres.reads.iter().map(|e| e.dataset.key()).collect();
                read_keys.sort();
                read_keys.dedup();
                let mut write_keys: Vec<String> = pres.writes.iter().map(|e| e.dataset.key()).collect();
                write_keys.sort();
                write_keys.dedup();
                let dyn_count = pres.unresolved_dynamic.len();
                let chip_row = |id_prefix: &'static str, keys: Vec<String>, cx: &mut Context<IdeApp>| {
                    if keys.is_empty() {
                        div()
                            .text_size(px(12.))
                            .text_color(hsla(MUTED_DIM))
                            .child("无")
                            .into_any_element()
                    } else {
                        h_flex()
                            .flex_wrap()
                            .gap_1()
                            .children(keys.into_iter().enumerate().map(|(ix, key)| {
                                let click_key = key.clone();
                                Button::new(format!("{id_prefix}-{ix}"))
                                    .xsmall()
                                    .compact()
                                    .ghost()
                                    .label(key)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.open_lineage_tab(Some(click_key.clone()), window, cx);
                                    }))
                            }))
                            .into_any_element()
                    }
                };
                v_flex()
                    .id("lineage-program-pane")
                    .test_support()
                    .w_full()
                    .gap_3()
                    .child(
                        h_flex()
                            .w_full()
                            .gap_2()
                            .items_center()
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(hsla(FG_BRIGHT))
                                    .child(format!("程序血缘与影响：{}", pres.display_name)),
                            )
                            .when(pres.from_unsaved_tab, |s| {
                                s.child(badge("未保存缓冲", WARNING_FG, WARNING_BG))
                            })
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(hsla(MUTED))
                                    .child(format!(
                                        "读取 {} · 写入 {} · 直接下游 {} · 间接下游 {} · 动态未解析 {}",
                                        read_keys.len(),
                                        write_keys.len(),
                                        pres.downstream_direct.len(),
                                        pres.downstream_indirect.len(),
                                        dyn_count
                                    )),
                            ),
                    )
                    .child(
                        v_flex()
                            .w_full()
                            .p(px(12.))
                            .gap_2()
                            .rounded(px(6.))
                            .border_1()
                            .border_color(hsla(BORDER))
                            .bg(hsla(SURFACE))
                            .child(
                                h_flex()
                                    .gap_2()
                                    .items_center()
                                    .child(div().w(px(64.)).flex_none().text_size(px(12.)).text_color(hsla(MUTED)).child("读取的表"))
                                    .child(div().flex_1().min_w_0().child(chip_row("lineage-prog-read", read_keys, cx))),
                            )
                            .child(
                                h_flex()
                                    .gap_2()
                                    .items_center()
                                    .child(div().w(px(64.)).flex_none().text_size(px(12.)).text_color(hsla(MUTED)).child("写入的表"))
                                    .child(div().flex_1().min_w_0().child(chip_row("lineage-prog-write", write_keys, cx))),
                            ),
                    )
                    .when(!pres.cycles.is_empty(), |el| {
                        let cyc_lines: Vec<AnyElement> = pres
                            .cycles
                            .iter()
                            .map(|c| {
                                div()
                                    .font_family(cx.theme().mono_font_family.clone())
                                    .text_size(px(11.5))
                                    .text_color(hsla(ERROR_FG))
                                    .child(format!("↻ {}", c.join(" → ")))
                                    .into_any_element()
                            })
                            .collect();
                        el.child(
                            v_flex()
                                .id("lineage-program-cycles")
                                .test_support()
                                .w_full()
                                .px(px(12.))
                                .py(px(7.))
                                .gap_1()
                                .rounded(px(6.))
                                .bg(hsla(ERROR_BG))
                                .border_1()
                                .border_color(hsla(ERROR_FG).opacity(0.45))
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(hsla(ERROR_FG))
                                        .child(format!("检测到 {} 处循环依赖（已停止展开）：", pres.cycles.len())),
                                )
                                .children(cyc_lines),
                        )
                    })
                    .child(render_impact_list(
                        "lineage-prog-downstream-direct",
                        "直接下游程序",
                        "直接读取本程序输出的永久表",
                        pres.downstream_direct,
                        false,
                        cx,
                    ))
                    .child(render_impact_list(
                        "lineage-prog-downstream-indirect",
                        "间接下游程序",
                        "经中间永久表链式受影响（不跨越 WORK 表）",
                        pres.downstream_indirect,
                        true,
                        cx,
                    ))
                    .into_any_element()
            } else {
                div()
                    .id("lineage-program-empty")
                    .p(px(14.))
                    .text_size(px(12.))
                    .text_color(hsla(MUTED))
                    .child("尚未索引到该程序的血缘信息，请稍候扫描完成或点击「重新扫描」。")
                    .into_any_element()
            }
        } else if let Some(selected) = &self.lineage_selected_dataset {
            let res = self.lineage_index.query_dataset_cached(selected);
            let target_key = res.target.key();
            let dyn_count = res.unresolved_dynamic.len();
            v_flex()
                .w_full()
                .gap_3()
                .child(
                    h_flex()
                        .w_full()
                        .gap_2()
                        .items_center()
                        .child(
                            div()
                                .text_size(px(13.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(hsla(FG_BRIGHT))
                                .child(format!("查询目标：{target_key}")),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(hsla(MUTED))
                                .child(format!(
                                    "上游 {} · 直接下游 {} · 间接下游 {} · 动态未解析 {}",
                                    res.upstream_producers.len(),
                                    res.downstream_direct.len(),
                                    res.downstream_indirect.len(),
                                    dyn_count
                                )),
                        ),
                )
                .when_some(res.work_table_note.clone(), |el, note| {
                    el.child(
                        div()
                            .id("lineage-work-note")
                            .test_support()
                            .w_full()
                            .px(px(12.))
                            .py(px(7.))
                            .rounded(px(6.))
                            .bg(hsla(WARNING_BG))
                            .border_1()
                            .border_color(hsla(WARNING_FG).opacity(0.45))
                            .text_size(px(12.))
                            .text_color(hsla(WARNING_FG))
                            .child(note),
                    )
                })
                .when(!res.cycles.is_empty(), |el| {
                    let cyc_lines: Vec<AnyElement> = res
                        .cycles
                        .iter()
                        .map(|c| {
                            div()
                                .font_family(cx.theme().mono_font_family.clone())
                                .text_size(px(11.5))
                                .text_color(hsla(ERROR_FG))
                                .child(format!("↻ {}", c.join(" → ")))
                                .into_any_element()
                        })
                        .collect();
                    el.child(
                        v_flex()
                            .id("lineage-cycles-banner")
                            .test_support()
                            .w_full()
                            .px(px(12.))
                            .py(px(7.))
                            .gap_1()
                            .rounded(px(6.))
                            .bg(hsla(ERROR_BG))
                            .border_1()
                            .border_color(hsla(ERROR_FG).opacity(0.45))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(hsla(ERROR_FG))
                                    .child(format!(
                                        "检测到 {} 处循环依赖（已停止进一步展开）：",
                                        res.cycles.len()
                                    )),
                            )
                            .children(cyc_lines),
                    )
                })
                .child(render_impact_list(
                    "lineage-upstream",
                    "生成该表的程序（上游）",
                    "保留多写者证据，不强行合并条件分支",
                    res.upstream_producers.clone(),
                    true,
                    cx,
                ))
                .child(render_impact_list(
                    "lineage-downstream-direct",
                    "直接下游程序",
                    "直接读取该表，改动后优先复查",
                    res.downstream_direct.clone(),
                    false,
                    cx,
                ))
                .child(render_impact_list(
                    "lineage-downstream-indirect",
                    "间接下游程序",
                    "经中间永久表链式受影响（不跨越 WORK 表）",
                    res.downstream_indirect.clone(),
                    true,
                    cx,
                ))
                .child(
                    v_flex()
                        .id("lineage-dynamic")
                        .test_support()
                        .w_full()
                        .rounded(px(6.))
                        .border_1()
                        .border_color(hsla(BORDER))
                        .bg(hsla(SURFACE))
                        .overflow_hidden()
                        .child(
                            h_flex()
                                .w_full()
                                .px(px(12.))
                                .py(px(7.))
                                .gap_2()
                                .items_center()
                                .border_b_1()
                                .border_color(hsla(BORDER))
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(hsla(FG_BRIGHT))
                                        .child(format!("动态名称未解析 ({dyn_count})")),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(hsla(MUTED))
                                        .child("含宏变量或宏函数的表名未猜测合并，请人工确认"),
                                ),
                        )
                        .child(if res.unresolved_dynamic.is_empty() {
                            div()
                                .px(px(12.))
                                .py(px(10.))
                                .text_size(px(12.))
                                .text_color(hsla(MUTED_DIM))
                                .child("未发现未解析的动态表名引用")
                                .into_any_element()
                        } else {
                            v_flex()
                                .w_full()
                                .children(res.unresolved_dynamic.iter().cloned().enumerate().map(|(di, d)| {
                                    let jump_loc = d.location.clone();
                                    let loc_text = format!("{}:{}", d.location.display_name, d.location.line);
                                    h_flex()
                                        .w_full()
                                        .px(px(12.))
                                        .py(px(6.))
                                        .gap_2()
                                        .items_center()
                                        .text_size(px(11.5))
                                        .when(di > 0, |s| s.border_t_1().border_color(hsla(BORDER).opacity(0.45)))
                                        .child(badge(d.source().label(), WARNING_FG, WARNING_BG))
                                        .child(div().flex_none().text_color(hsla(MUTED)).child(d.role.label()))
                                        .child(
                                            div()
                                                .flex_none()
                                                .font_family(cx.theme().mono_font_family.clone())
                                                .text_color(hsla(FG_BRIGHT))
                                                .child(d.raw_expr),
                                        )
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .truncate()
                                                .text_color(hsla(MUTED))
                                                .child(if let Some(inc) = d.via_include {
                                                    format!("{loc_text} [经 %include {inc}]")
                                                } else {
                                                    loc_text
                                                }),
                                        )
                                        .child(
                                            Button::new(format!("lineage-dyn-jump-{di}"))
                                                .xsmall()
                                                .compact()
                                                .ghost()
                                                .label("定位源码")
                                                .on_click(cx.listener(move |this, _, window, cx| {
                                                    this.jump_to_lineage_source(&jump_loc, window, cx);
                                                })),
                                        )
                                }))
                                .into_any_element()
                        }),
                )
                .into_any_element()
        } else {
            let dyn_all = self.lineage_index.unresolved_dynamic_count();
            v_flex()
                .w_full()
                .gap_2()
                .px(px(14.))
                .py(px(16.))
                .rounded(px(6.))
                .border_1()
                .border_color(hsla(BORDER))
                .bg(hsla(SURFACE))
                .child(
                    div()
                        .text_size(px(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(hsla(FG_BRIGHT))
                        .child("请选择或输入数据集名开始分析"),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(hsla(MUTED))
                        .child(format!(
                            "当前索引共发现 {} 张数据集、{} 处未解析动态表名。分析仅做只读静态解析与运行时输出叠加，绝不会提交 SAS 代码。",
                            known.len(),
                            dyn_all
                        )),
                )
                .into_any_element()
        };

        v_flex()
            .id("lineage-pane")
            .test_support()
            .size_full()
            .bg(hsla(EDITOR_BG))
            .child(
                h_flex()
                    .flex_none()
                    .h(px(44.))
                    .px(px(16.))
                    .items_center()
                    .justify_between()
                    .border_b_1()
                    .border_color(hsla(BORDER))
                    .child(
                        h_flex()
                            .gap_3()
                            .items_center()
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(hsla(FG_BRIGHT))
                                    .child("数据集血缘与变更影响分析"),
                            )
                            .child(
                                div()
                                    .id("lineage-coverage")
                                    .test_support()
                                    .px(px(8.))
                                    .py(px(2.))
                                    .rounded(px(4.))
                                    .bg(hsla(if coverage_warn { WARNING_BG } else { HOVER_BG }))
                                    .text_size(px(11.5))
                                    .text_color(hsla(if coverage_warn { WARNING_FG } else { MUTED }))
                                    .child(coverage_text),
                            ),
                    )
                    .child(
                        Button::new("lineage-rescan")
                            .xsmall()
                            .compact()
                            .label(if self.lineage_scanning { "扫描中…" } else { "重新扫描" })
                            .disabled(self.lineage_scanning)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.schedule_lineage_scan(cx);
                            })),
                    ),
            )
            .child(
                v_flex()
                    .flex_none()
                    .w_full()
                    .px(px(16.))
                    .py(px(10.))
                    .gap_2()
                    .border_b_1()
                    .border_color(hsla(BORDER))
                    .child(
                        h_flex()
                            .w_full()
                            .gap_2()
                            .items_center()
                            .child(div().flex_1().min_w_0().child(Input::new(&self.lineage_query_input).small()))
                            .child(
                                Button::new("lineage-query-btn")
                                    .small()
                                    .primary()
                                    .label("查询")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        let val = this.lineage_query_input.read(cx).value().to_string();
                                        this.lineage_filter_text = val.clone();
                                        this.lineage_selected_dataset =
                                            crate::lineage::DatasetId::parse_user_query(&val);
                                        cx.notify();
                                    })),
                            ),
                    )
                    .when(!filtered_known.is_empty(), |el| {
                        let chips = filtered_known.into_iter().enumerate().map(|(ix, ds)| {
                            let label = ds.key();
                            let active = self.lineage_selected_dataset.as_ref() == Some(&ds);
                            let ds_click = ds.clone();
                            let label_click = label.clone();
                            Button::new(format!("lineage-ds-chip-{ix}"))
                                .xsmall()
                                .compact()
                                .label(label)
                                .when(active, Button::primary)
                                .when(!active, Button::ghost)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.lineage_selected_dataset = Some(ds_click.clone());
                                    this.lineage_filter_text = label_click.clone();
                                    this.lineage_query_input.update(cx, |input, cx| {
                                        input.set_value(label_click.clone(), window, cx);
                                    });
                                    cx.notify();
                                }))
                        });
                        el.child(
                            h_flex()
                                .w_full()
                                .flex_wrap()
                                .gap_1()
                                .items_center()
                                .children(chips)
                                .when(matching_total > 40, |s| {
                                    s.child(
                                        div()
                                            .text_size(px(11.))
                                            .text_color(hsla(MUTED_DIM))
                                            .child(format!("…共 {matching_total} 项")),
                                    )
                                }),
                        )
                    }),
            )
            .child(
                div()
                    .id("lineage-scroll")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_y_scroll()
                    .px(px(16.))
                    .py(px(12.))
                    .child(result_body),
            )
            .into_any_element()
    }


}
