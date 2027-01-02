//! 底部日志/结果/数据集面板、日志筛选选区与状态栏。

use super::*;
use super::theme::hsla;

impl IdeApp {
    // ---------- 日志筛选与选区 ----------
    pub(super) fn log_issue_rows(&self) -> Vec<usize> {
        match self.log_index.filter {
            Some(LogFilter::Error) => self.log_index.errors.clone(),
            Some(LogFilter::Warning) => self.log_index.warnings.clone(),
            Some(LogFilter::Chklog) => self.log_index.chklog.clone(),
            Some(LogFilter::Diagnostics) => self.log_index.diagnostics.rows.clone(),
            _ => {
                let mut rows: Vec<usize> = self
                    .log_index
                    .errors
                    .iter()
                    .chain(&self.log_index.warnings)
                    .chain(&self.log_index.chklog)
                    .chain(&self.log_index.diagnostics.rows)
                    .copied()
                    .collect();
                rows.sort_unstable();
                rows.dedup();
                rows
            }
        }
    }

    pub(super) fn jump_log_issue(
        &mut self,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rows = self.log_issue_rows();
        if rows.is_empty() {
            return;
        }
        let target = match self.log_jump.map(|p| p.row) {
            None => {
                if forward {
                    rows[0]
                } else {
                    *rows.last().unwrap()
                }
            }
            Some(anchor) => {
                if forward {
                    rows.iter()
                        .copied()
                        .find(|&r| r > anchor)
                        .unwrap_or(rows[0])
                } else {
                    rows.iter()
                        .copied()
                        .rev()
                        .find(|&r| r < anchor)
                        .unwrap_or(*rows.last().unwrap())
                }
            }
        };
        self.bottom_tab = BottomTab::Log;
        self.panel_visible = true;
        let pt = LogPoint {
            row: target,
            byte: 0,
        };
        self.log_jump = Some(pt);
        self.log_selection = LogSelection {
            anchor: pt,
            head: pt,
            ..Default::default()
        };
        if let Some(pos) = self.log_index.position(target) {
            self.log_scroll.scroll_to_item(pos, ScrollStrategy::Center);
        }
        self.log_focus.focus(window, cx);
        cx.notify();
    }

    pub(super) fn toggle_log_filter(&mut self, kind: LogFilter, window: &mut Window, cx: &mut Context<Self>) {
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

    pub(super) fn jump_diagnostic(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>) {
        let target = (|| {
            let tab = self.active_tab()?;
            if tab_output_scope(tab)? != self.active_output_scope { return None; }
            let editor = tab.editor()?.clone();
            let index = &self.log_index;
            let echo = index.diagnostic_echo(&self.log_lines, row)?;
            let code = direct_echo(&self.log_lines[echo])?;
            let range = index.source.as_ref()?.locate(editor.read(cx).text(), code)?;
            Some((editor, range))
        })();
        if let Some((editor, range)) = target {
            self.cancel_goto();
            editor.update(cx, |state, cx| state.set_selected_range(range, cx));
            self.focus_active_editor(window, cx);
            self.status_detail = format!("已定位日志第 {} 行对应的源码", row + 1);
        } else {
            self.status_detail = "源码已变化或无法唯一匹配，请查看原始日志上下文".into();
        }
        cx.notify();
    }

    pub(super) fn log_gutter(&self) -> f32 {
        if self.log_index.filter.is_some() || self.log_jump.is_some()
            || self.goto_target == Some(FindTarget::Log) || self.find.target == Some(FindTarget::Log)
        {
            let digits = self.log_lines.len().max(1).ilog10() + 1;
            let badge = if self.log_index.filter == Some(LogFilter::Diagnostics) { 154. } else { 0. };
            badge + 12. + digits.max(3) as f32 * 8.
        } else { 0. }
    }

    pub(super) fn active_log_point(&self) -> Option<LogPoint> {
        if self.find.target == Some(FindTarget::Log) {
            self.find.results.active().map(|h| LogPoint { row: h.line, byte: h.range.start })
        } else {
            self.log_preview.or(self.log_jump)
        }
    }

    pub(super) fn log_layout(text: &str, window: &Window, cx: &App) -> ShapedLine {
        let run = TextRun {
            len: text.len(),
            font: font(cx.theme().mono_font_family.clone()),
            ..Default::default()
        };
        window.text_system().shape_line(text.to_owned().into(), px(LOG_FONT_SIZE), &[run], None)
    }

    // 超长行在未手动横向滚动时只平移当前命中所在行，命中测试使用同一个偏移，不截断原始日志。
    pub(super) fn log_shift(&self, row: usize, window: &Window, cx: &App) -> Pixels {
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

    pub(super) fn log_point(&self, pos: Point<Pixels>, window: &Window, cx: &App) -> LogPoint {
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

    pub(super) fn log_start(&self) -> LogPoint {
        LogPoint { row: self.log_index.row(0).unwrap_or(0), byte: 0 }
    }

    pub(super) fn log_end(&self) -> LogPoint {
        let Some(row) = self.log_index.row(self.log_index.len().saturating_sub(1)) else {
            return LogPoint::default();
        };
        LogPoint { row, byte: self.log_lines[row].text.len() }
    }

    pub(super) fn start_log_selection(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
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
    pub(super) fn update_log_drag(&mut self, window: &Window, cx: &App) {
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
    pub(super) fn log_drag_listener(&self, entity: &Entity<Self>) -> impl IntoElement {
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
    pub(super) fn render_bottom_panel(&self, entity: &Entity<IdeApp>, cx: &Context<IdeApp>) -> AnyElement {
        let panel_tab = |id: &'static str,
                         label: String,
                         badge: Option<(&'static str, String)>,
                         selected: bool,
                         target: BottomTab| {
            let app = entity.clone();
            let drag_label = match &badge {
                Some((_, count)) => format!("{label} ({count})"),
                None => label.clone(),
            };
            h_flex()
                .id(id)
                .test_support()
                .flex_none()
                .whitespace_nowrap()
                .h_full()
                .px_2()
                .gap(px(5.))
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
                .when_some(badge, |el, (badge_id, count)| {
                    el.child(
                        div()
                            .id(badge_id)
                            .test_support()
                            .flex_none()
                            .min_w(px(16.))
                            .h(px(16.))
                            .px(px(5.))
                            .rounded_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(hsla(ACCENT))
                            .text_size(px(10.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .line_height(px(16.))
                            .text_color(hsla(ON_ACCENT))
                            .child(count),
                    )
                })
        };

        let mut header_right: Vec<AnyElement> = Vec::new();
        for (id, kind, label, count, color) in [
            ("log-filter-error", LogFilter::Error, "错误", self.log_index.errors.len(), ERROR_FG),
            ("log-filter-warning", LogFilter::Warning, "警告", self.log_index.warnings.len(), WARNING_FG),
            ("log-filter-note", LogFilter::Note, "NOTE", self.log_index.notes.len(), INFO_FG),
            ("log-filter-chklog", LogFilter::Chklog, "CHKLOG", self.log_index.chklog.len(), CHKLOG_FG),
            ("log-filter-diagnostics", LogFilter::Diagnostics, "诊断", self.log_index.diagnostics.rows.len(), ACCENT),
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
        if self.bottom_tab == BottomTab::Log && !self.log_issue_rows().is_empty() {
            header_right.push(
                div()
                    .id("log-prev-issue")
                    .test_support()
                    .child(
                        Button::new("log-prev-issue-btn")
                            .xsmall()
                            .compact()
                            .ghost()
                            .label("↑ 上一处")
                            .tooltip("跳转到上一处错误/警告/风险 NOTE/诊断")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.jump_log_issue(false, window, cx);
                            })),
                    )
                    .into_any_element(),
            );
            header_right.push(
                div()
                    .id("log-next-issue")
                    .test_support()
                    .child(
                        Button::new("log-next-issue-btn")
                            .xsmall()
                            .compact()
                            .ghost()
                            .label("↓ 下一处")
                            .tooltip("跳转到下一处错误/警告/风险 NOTE/诊断")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.jump_log_issue(true, window, cx);
                            })),
                    )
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

        let (dataset_label, dataset_badge) = if self.datasets.is_empty() {
            ("数据集".to_string(), None)
        } else if self.dataset_selection.rows.len() > 1 {
            (
                "数据集".to_string(),
                Some((
                    "bottom-tab-datasets-badge",
                    format!("{}/{}", self.dataset_selection.rows.len(), self.datasets.len()),
                )),
            )
        } else {
            (
                "数据集".to_string(),
                Some(("bottom-tab-datasets-badge", self.datasets.len().to_string())),
            )
        };
        let (listing_label, listing_badge) = if self.output_files.is_empty() {
            ("结果 (Listing)".to_string(), None)
        } else {
            (
                "结果".to_string(),
                Some(("bottom-tab-listing-badge", self.output_files.len().to_string())),
            )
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
                None,
                self.bottom_tab == BottomTab::Log,
                BottomTab::Log,
            ))
            .child(panel_tab(
                "bottom-tab-listing",
                listing_label,
                listing_badge,
                self.bottom_tab == BottomTab::Listing,
                BottomTab::Listing,
            ))
            .child(panel_tab(
                "bottom-tab-datasets",
                dataset_label,
                dataset_badge,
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
                                            let diagnostic = (this.log_index.filter == Some(LogFilter::Diagnostics))
                                                .then(|| this.log_index.diagnostics.get(ix)).flatten();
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
                                                    .when_some(diagnostic, |row, d| {
                                                        let can_jump = this.log_index.diagnostic_echo(&this.log_lines, ix).is_some();
                                                        let action = if can_jump { "点击核对并定位源码" } else { "无可靠源码回显" };
                                                        let tip = format!("{} · {action}", d.hint);
                                                        row.child(div().id(("log-diagnostic", ix)).test_support()
                                                            .flex_none().w(px(154.)).truncate().text_size(px(11.5)).text_color(color)
                                                            .child(format!("{} ×{}{}", d.category, d.count, if can_jump { " · 定位" } else { "" }))
                                                            .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(w, cx))
                                                            .when(can_jump, |el| el.cursor_pointer()
                                                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                                                .on_click(cx.listener(move |this, _, w, cx| this.jump_diagnostic(ix, w, cx)))))
                                                    })
                                                    .when(gutter > 0., |row| row.child(
                                                        div().flex_none().w(px(gutter - if diagnostic.is_some() { 154. } else { 0. })).pr(px(12.)).text_right()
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
                                                        let (count, ds_key) = app.update(cx, |this, cx| {
                                                            let selection = &mut this.dataset_selection;
                                                            if ix < this.datasets.len() && !selection.rows.contains(&ix) {
                                                                selection.click(ix, Modifiers::default());
                                                                cx.notify();
                                                            }
                                                            let key = this.datasets.get(ix).map(|d| format!("{}.{}", d.lib, d.name));
                                                            (selection.rows.len(), key)
                                                        });
                                                        let menu = menu.item(menu_item(&app, &format!("数据集属性 ({count})"),
                                                            Self::show_dataset_properties));
                                                        if let Some(key) = ds_key {
                                                            menu.item(menu_item(&app, "查看血缘与影响分析", move |this, w, cx| {
                                                                this.open_lineage_tab(Some(key.clone()), w, cx);
                                                            }))
                                                        } else {
                                                            menu
                                                        }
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
                .rounded(px(10.))
                .overflow_hidden()
                .bg(hsla(SURFACE))
                .border_1()
                .border_color(hsla(BORDER)),
            DockTarget::Left => v_flex()
                .relative()
                .w(px(self.panel_width))
                .h_full()
                .flex_none()
                .rounded(px(10.))
                .overflow_hidden()
                .bg(hsla(SURFACE))
                .border_1()
                .border_color(hsla(BORDER)),
            DockTarget::Right => v_flex()
                .relative()
                .w(px(self.panel_width))
                .h_full()
                .flex_none()
                .rounded(px(10.))
                .overflow_hidden()
                .bg(hsla(SURFACE))
                .border_1()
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
    pub(super) fn render_status_bar(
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
            Some(TabContent::TflBuilder(_)) => div().child("快速出表 (TFL)").into_any_element(),
            Some(TabContent::BatchOverview) => div().child("批次质量总览").into_any_element(),
            Some(TabContent::Lineage) => div().child("血缘与影响分析").into_any_element(),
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
            .h(px(26.))
            .flex_none()
            .w_full()
            .px(px(12.))
            .gap_3()
            .items_center()
            .bg(hsla(TITLE_ACTIVITY_BG))
            .border_t_1()
            .border_color(hsla(BORDER))
            .text_size(px(11.5))
            .text_color(hsla(STATUS_FG))
            .child(
                h_flex()
                    .id("status-connection")
                    .gap_1p5()
                    .items_center()
                    .px(px(6.))
                    .py(px(1.))
                    .rounded(px(999.))
                    .cursor_pointer()
                    .hover(|s| s.bg(hsla(HOVER_BG)))
                    .on_click(move |_, window, cx| {
                        status_app.update(cx, |this, cx| {
                            this.open_iom_connect_modal(window, cx)
                        });
                    })
                    .child(div().size(px(7.)).rounded_full().bg(status_color))
                    .child(div().child(match &self.stop_request {
                        Some(_) if self.resetting_libraries => "重置逻辑库已排队，等待当前 SAS 调用返回".to_string(),
                        Some(stop) if stop.timed_out => "停止等待超时，SAS 可能仍在执行".to_string(),
                        Some(_) => "已请求停止，等待 SAS 回执…".to_string(),
                        None => self.status_detail.clone(),
                    })),
            )
            .child(
                h_flex()
                    .id("status-iom-config")
                    .flex_none()
                    .gap_1()
                    .items_center()
                    .px(px(6.))
                    .py(px(1.))
                    .rounded(px(5.))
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
                    .child("F3 运行 · Ctrl+S 保存 · Ctrl+Shift+F 搜索"),
            )
            .child(position)
            .when_some(self.active_tab().filter(|t| t.is_editor()), |s, tab| {
                let encoding = source_encoding(tab.disk_stamp.as_ref()).unwrap_or(if tab.is_sas() {
                    SourceEncoding::Utf8Bom
                } else { SourceEncoding::Utf8 });
                s.child(
                    div()
                        .px(px(6.))
                        .py(px(1.))
                        .rounded(px(4.))
                        .bg(hsla(HOVER_BG).opacity(0.6))
                        .child(encoding.label()),
                )
            })
            .when_some(self.active_tab().filter(|t| t.is_editor()), |s, tab| {
                s.child(
                    div()
                        .px(px(6.))
                        .py(px(1.))
                        .rounded(px(4.))
                        .bg(hsla(ACCENT).opacity(0.14))
                        .text_color(hsla(ACCENT))
                        .child(if tab.is_sas() { "SAS" } else { "文本" }),
                )
            })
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


}
