//! 批次队列、归档查看、性能统计与批次质量总览。

use super::*;
use super::theme::hsla;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct BatchKey {
    pub(super) batch: u64,
    pub(super) ordinal: usize,
}

pub(super) struct BatchItem {
    pub(super) monitor: crate::batch_overview::RunMonitor,
    pub(super) guard: Option<crate::lineage::BatchDependencies>,
    pub(super) key: BatchKey,
    pub(super) path: PathBuf,
    pub(super) source: &'static str,
}

pub(super) struct PendingRun {
    pub(super) item: BatchItem,
    pub(super) code: String,
}

// 历史摘要与只读日志分别限额；只有原输出作用域可提供源码定位。
pub(super) const BATCH_HISTORY_LIMIT: usize = 1_000;

#[derive(Debug)]
pub(super) enum BatchOutcome {
    Finished { summary: LogSummary, elapsed_ms: u128, rtf_mismatch: bool },
    Failed(String),
    Cancelled { elapsed_ms: u128, reset: bool },
    Skipped(&'static str),
    Blocked(String),
    Unknown(&'static str),
}

impl BatchOutcome {
    pub(super) fn issue(&self) -> Option<RunIssue> {
        match self {
            Self::Finished { summary, rtf_mismatch, .. } => {
                if *rtf_mismatch || summary.errors > 0 { Some(RunIssue::Error) }
                else if summary.warnings > 0 { Some(RunIssue::Warning) }
                else { None }
            }
            Self::Failed(_) | Self::Unknown(_) => Some(RunIssue::Error),
            Self::Cancelled { .. } | Self::Skipped(_) | Self::Blocked(_) => None,
        }
    }
}

pub(super) struct BatchResult {
    pub(super) item: BatchItem,
    pub(super) outcome: BatchOutcome,
    pub(super) digest: Option<crate::batch_overview::RunDiagnosticDigest>,
}


#[derive(Clone, Copy)]
pub(super) enum QueueAction { Up, Down, Remove }

pub(super) enum WorkspaceWrite {
    Tree { path: PathBuf, root: PathBuf, collapsed: bool, dirs: Vec<String> },
    Recent { target_key: String, display_key: String, opened: u64 },
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct BatchOverviewCacheKey {
    pub(super) workspace_epoch: u64,
    pub(super) rev: u64,
    pub(super) filter: crate::batch_overview::BatchFilter,
    pub(super) pending_len: usize,
    pub(super) pending_first: Option<BatchKey>,
    pub(super) pending_last: Option<BatchKey>,
    pub(super) history_len: usize,
    pub(super) history_first: Option<BatchKey>,
    pub(super) history_last: Option<BatchKey>,
    pub(super) evicted_total: usize,
    pub(super) stop_requested: bool,
    pub(super) running_scope_active: bool,
    pub(super) active_log_batch: Option<BatchKey>,
    pub(super) saved_outputs_len: usize,
}


impl IdeApp {
    pub(super) fn batch_log_available(&self, key: BatchKey, path: &Path) -> bool {
        if !is_sas_path(path) { return false; }
        let scope = ProgramScope::file(path);
        if scope == self.active_output_scope {
            self.log_index.batch_key == Some(key)
        } else {
            self.saved_outputs.get(&scope).is_some_and(|out| out.log_index.batch_key == Some(key))
        }
    }

    pub(super) fn open_batch_log(&mut self, key: BatchKey, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        if !self.batch_log_available(key, path) {
            self.status_detail = "该次运行日志已清除或被后续提交替换".into();
            cx.notify();
            return;
        }
        let scope = ProgramScope::file(path);
        let show = Box::new(move |this: &mut Self, _: &mut Window, cx: &mut Context<Self>| {
            if this.active_output_scope == scope && this.log_index.batch_key == Some(key) {
                this.panel_visible = true;
                this.bottom_tab = BottomTab::Log;
            } else {
                this.status_detail = "打开期间运行日志已变化，请重新选择".into();
            }
            cx.notify();
        });
        self.open_paths_internal(&[path.to_path_buf()], None, None, Some(show),
            Some(OpenGuard::BatchLog(key)), true, false, window, cx);
    }

    pub(super) fn render_batch_row(&self, row: usize, cx: &Context<Self>) -> Option<AnyElement> {
        let active = usize::from(self.submitted_batch.is_some());
        let pending = (active..active + self.pending_runs.len()).contains(&row);
        let (item, label, color, detail) = if row < active {
            let label = if self.stop_request.is_some() { "等待停止回执" }
                else if self.active_running_scope.is_some() { "运行中" } else { "等待引擎" };
            let item = self.submitted_batch.as_ref()?;
            (item, label, ACCENT, item.monitor.live_label())
        } else if pending {
            let item = &self.pending_runs.get(row - active)?.item;
            (item, "待运行", MUTED, item.monitor.live_label())
        } else {
            let result = self.batch_history.get(row - active - self.pending_runs.len())?;
            let (label, color, detail) = match &result.outcome {
                BatchOutcome::Finished { summary, elapsed_ms, rtf_mismatch } => {
                    let (label, color) = if *rtf_mismatch { ("RTF 页码不一致", ERROR_FG) }
                        else if summary.errors > 0 { ("错误", ERROR_FG) }
                        else if summary.warnings > 0 { ("警告", WARNING_FG) }
                        else { ("完成", SUCCESS_FG) };
                    (label, color, format!("{} 错 · {} 警 · {elapsed_ms} ms", summary.errors, summary.warnings))
                }
                BatchOutcome::Failed(e) => ("失败", ERROR_FG, e.clone()),
                BatchOutcome::Unknown(reason) => ("结果未知", ERROR_FG, (*reason).into()),
                BatchOutcome::Skipped(reason) => ("跳过", MUTED, (*reason).into()),
                BatchOutcome::Blocked(reason) => ("依赖阻断", WARNING_FG, reason.clone()),
                BatchOutcome::Cancelled { elapsed_ms, reset } => ("已停止", WARNING_FG,
                    format!("{}{} ms", if *reset { "已重置 · " } else { "" }, elapsed_ms)),
            };
            (&result.item, label, color, detail)
        };
        let key = item.key;
        let path = item.path.clone();
        let available = !pending && self.batch_log_available(key, &path);
        let relative = path.strip_prefix(&self.workspace_dir).unwrap_or(&path).display().to_string();
        let hint = if available { "点击查看本次日志" } else if pending { "仅待运行项可调整" } else { "本次日志不可用" };
        let monitor = &item.monitor;
        let access = &monitor.access_hint;
        let mut tooltip = format!("{}\n批次 #{} · 原序号 {} · {}快照\n{label} {detail}\n{hint}", path.display(), key.batch, key.ordinal + 1, item.source);
        if let Some(deps) = &item.guard {
            tooltip.push_str("\n依赖保护：仅允许同批独立项交换顺序");
            if deps.uncertain {
                tooltip.push_str("\n表访问未确定，任一前序未成功将阻断本项及后续程序");
            } else if !deps.inputs.is_empty() {
                tooltip.push_str(&format!("\n直接上游 {} 项（代表表）：", deps.inputs.len()));
                for (ordinal, table) in deps.inputs.iter().take(4) {
                    tooltip.push_str(&format!("\n#{}-{} · {}", key.batch, ordinal + 1, table.key()));
                }
                if deps.inputs.len() > 4 { tooltip.push('…'); }
            }
        }
        if let Some(ms) = monitor.wait_ms() { tooltip.push_str(&format!("\n入队至开始回执：{ms} ms")); }
        if let Some(reason) = monitor.removed { tooltip.push_str(&format!("\n{reason}")); }
        if !access.is_empty() {
            tooltip.push_str(&format!("\n入队时的表访问分析（同目录别名用代表库名，移除或重绑后不更新）：\n{access}"));
        }
        let title = h_flex().id(("batch-log", row)).test_support().w_full().gap_1()
            .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(tooltip.clone()).build(w, cx))
            .when(item.guard.is_some(), |el| el.child(div().flex_none().text_color(hsla(ACCENT)).child("保护")))
            .when(!access.is_empty(), |el| el.child(div().flex_none().text_color(hsla(WARNING_FG))
                .child(if item.guard.as_ref().is_some_and(|g| g.uncertain) || !access.contains('写') { "待核" } else { "同表" })))
            .child(div().flex_1().min_w_0().truncate().child(relative))
            .child(div().flex_none().text_color(hsla(MUTED)).child(format!("#{}-{}", key.batch, key.ordinal + 1)))
            .when(available, |el| el.cursor_pointer()
                .child(div().flex_none().text_color(hsla(ACCENT)).child("日志"))
                .on_click(cx.listener(move |this, _, window, cx| this.open_batch_log(key, &path, window, cx))));
        let mut line = h_flex().gap_1().w_full().text_size(px(11.))
            .child(div().flex_none().text_color(hsla(color)).child(label))
            .child(div().min_w_0().flex_1().truncate().text_color(hsla(MUTED))
                .child(if detail.is_empty() { item.source.to_string() } else { detail }));
        if row >= active + self.pending_runs.len() && monitor.has_archive() {
            line = line.child(Button::new(("batch-archive", row)).xsmall().compact().ghost()
                .label(if monitor.truncated { "部分存档" } else { "存档" })
                .tooltip("查看本次只读日志；仅驻留内存，单次 1 MiB、历史共 16 MiB 预算")
                .on_click(cx.listener(move |this, _, _, cx| this.open_batch_archive(key, cx))));
        }
        if pending {
            // row 已经由筛选后的可见行映射回原队列。
            let i = row - active;
            for (id, label, action, enabled) in [
                ("batch-up", "上移", QueueAction::Up, i > 0 && self.can_swap_pending(i, i - 1)),
                ("batch-down", "下移", QueueAction::Down, self.can_swap_pending(i, i + 1)),
                ("batch-remove", "移除", QueueAction::Remove, true),
            ] {
                line = line.child(Button::new((id, row)).xsmall().compact().ghost().label(label)
                    .when(!enabled, |b| b.tooltip("没有可交换的相邻项；受保护程序只能与同批独立项交换"))
                    .when(item.guard.is_some() && matches!(action, QueueAction::Remove), |b| {
                        b.tooltip("移除后，依赖该程序的同批下游也会被阻断")
                    })
                    .disabled(!enabled).on_click(cx.listener(move |this, _, _, cx| {
                        this.edit_pending_run(key, action, cx);
                    })));
            }
        }
        Some(v_flex().w_full().h(px(50.)).px_2().justify_center().text_size(px(12.))
            .hover(|s| s.bg(hsla(HOVER_BG))).child(title).child(line).into_any_element())
    }

    pub(super) fn open_batch_archive(&mut self, key: BatchKey, cx: &mut Context<Self>) {
        if !self.batch_history.iter().any(|r| r.item.key == key && r.item.monitor.has_archive()) {
            self.status_detail = "该次日志存档已清除或淘汰".into();
            cx.notify();
            return;
        }
        self.open_batch_overview_tab(cx);
        self.archive_key = Some(key);
    }

    pub(super) fn render_batch_archive(&self, result: &BatchResult, cx: &Context<Self>) -> AnyElement {
        let item = &result.item;
        let key = item.key;
        let lines = &item.monitor.log;
        let widest = lines.iter().enumerate().max_by_key(|(_, l)| l.text.len()).map_or(0, |(i, _)| i);
        let path = item.path.strip_prefix(&self.workspace_dir).unwrap_or(&item.path);
        let status = match &result.outcome {
            BatchOutcome::Finished { .. } => "已结束",
            BatchOutcome::Cancelled { .. } => "已停止，输出可能不完整",
            BatchOutcome::Unknown(_) => "结果未知，输出可能不完整",
            BatchOutcome::Failed(_) => "失败，输出可能不完整",
            BatchOutcome::Skipped(_) => "跳过",
            BatchOutcome::Blocked(_) => "依赖阻断，未提交",
        };
        let title = format!("只读存档 #{}-{} · {} · {status} · {} 行", key.batch, key.ordinal + 1, path.display(), lines.len());
        v_flex().id("batch-archive-pane").test_support().size_full().bg(hsla(EDITOR_BG)).text_color(hsla(FG))
            .child(h_flex().flex_none().gap_2().p_2().text_size(px(12.))
                .child(Button::new("archive-back").xsmall().label("返回总览")
                    .on_click(cx.listener(|this, _, _, cx| { this.archive_key = None; cx.notify(); })))
                .child(div().flex_1().min_w_0().truncate().child(title))
                .child(Button::new("archive-clear").xsmall().ghost().label("清除此存档")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.archive_key != Some(key) { return; }
                        if let Some(r) = this.batch_history.iter_mut().find(|r| r.item.key == key) {
                            r.item.monitor.clear("存档已清除");
                        }
                        this.archive_key = None;
                        cx.notify();
                    }))))
            .when(item.monitor.truncated, |el| el.child(div().px_2().text_size(px(12.))
                .text_color(hsla(WARNING_FG)).child("超过单次 1 MiB 存档预算，仅保留开头的完整行。")))
            .when(!lines.is_empty(), |pane| pane.child(div().flex_1().min_h_0().overflow_hidden().child(
                uniform_list(SharedString::from(format!("archive-{}-{}", key.batch, key.ordinal)), lines.len(),
                    cx.processor(move |this, range: Range<usize>, _, _| {
                        let run = this.batch_history.iter().find(|r| r.item.key == key);
                        range.filter_map(|ix| {
                            let line = run?.item.monitor.log.get(ix)?;
                            let color = match line.kind {
                                LogKind::Error | LogKind::IdeError => ERROR_FG,
                                LogKind::Warning | LogKind::IdeWarning => WARNING_FG,
                                LogKind::Note => ACCENT,
                                _ => FG,
                            };
                            Some(div().px_2().h(px(21.)).font_family("Consolas").text_size(px(13.))
                                .whitespace_nowrap().text_color(hsla(color)).child(format!("{:>5}  {}", ix + 1, line.text)))
                        }).collect::<Vec<_>>()
                    })).with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
                    .with_width_from_item(Some(widest)).h_full()
            )))
            .into_any_element()
    }

    pub(super) fn open_batch_overview_tab(&mut self, cx: &mut Context<Self>) {
        self.archive_key = None;
        self.batch_performance = false;
        if let Some((gi, ti)) = self.groups.iter().enumerate().find_map(|(gi, g)| {
            g.tabs
                .iter()
                .position(Tab::is_batch_overview)
                .map(|ti| (gi, ti))
        }) {
            let gid = self.groups[gi].id;
            self.groups[gi].active_tab = ti;
            self.active_group_id = gid;
            self.reset_hidden_find(cx);
            cx.notify();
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
            title: "批次质量总览".to_string(),
            dirty: false,
            edit_revision: 0,
            detached_remote: false,
            disk_stamp: None,
            external_change: None,
            ignored_external_stamp: None,
            content: TabContent::BatchOverview,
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

    pub(super) fn batch_overview_cache_key(
        &self,
        filter: crate::batch_overview::BatchFilter,
    ) -> BatchOverviewCacheKey {
        BatchOverviewCacheKey {
            workspace_epoch: self.workspace_epoch,
            rev: self.batch_overview_rev,
            filter,
            pending_len: self.pending_runs.len(),
            pending_first: self.pending_runs.front().map(|r| r.item.key),
            pending_last: self.pending_runs.back().map(|r| r.item.key),
            history_len: self.batch_history.len(),
            history_first: self.batch_history.front().map(|r| r.item.key),
            history_last: self.batch_history.back().map(|r| r.item.key),
            evicted_total: self.batch_evicted.values().copied().sum(),
            stop_requested: self.stop_request.is_some(),
            running_scope_active: self.active_running_scope.is_some(),
            active_log_batch: self.log_index.batch_key,
            saved_outputs_len: self.saved_outputs.len(),
        }
    }

    pub(super) fn cached_batch_overview(
        &self,
        filter: crate::batch_overview::BatchFilter,
    ) -> std::rc::Rc<crate::batch_overview::BatchOverviewSnapshot> {
        if self.submitted_batch.is_some() {
            return std::rc::Rc::new(self.build_batch_overview_uncached(filter));
        }
        let key = self.batch_overview_cache_key(filter);
        {
            let cache = self.batch_overview_cache.borrow();
            if let Some((cached_key, snapshot)) = cache.as_ref()
                && *cached_key == key
            {
                return std::rc::Rc::clone(snapshot);
            }
        }
        let snapshot = std::rc::Rc::new(self.build_batch_overview_uncached(filter));
        *self.batch_overview_cache.borrow_mut() = Some((key, std::rc::Rc::clone(&snapshot)));
        snapshot
    }

    #[cfg(test)]
    pub(super) fn build_batch_overview(
        &self,
        filter: crate::batch_overview::BatchFilter,
    ) -> crate::batch_overview::BatchOverviewSnapshot {
        (*self.cached_batch_overview(filter)).clone()
    }

    pub(super) fn build_batch_overview_uncached(
        &self,
        filter: crate::batch_overview::BatchFilter,
    ) -> crate::batch_overview::BatchOverviewSnapshot {
        use crate::batch_overview::{OverviewInput, OverviewStatus};
        let rel = |p: &Path| {
            p.strip_prefix(&self.workspace_dir)
                .unwrap_or(p)
                .display()
                .to_string()
        };
        let mut inputs: Vec<OverviewInput> = Vec::new();
        if let Some(item) = &self.submitted_batch {
            let status = if self.stop_request.is_some() {
                OverviewStatus::WaitingStop
            } else if self.active_running_scope.is_some() {
                OverviewStatus::Running
            } else {
                OverviewStatus::Submitted
            };
            inputs.push(OverviewInput {
                batch: item.key.batch,
                ordinal: item.key.ordinal,
                path: item.path.clone(),
                display_path: rel(&item.path),
                source: item.source,
                status,
                status_detail: item.monitor.live_label(),
                elapsed_ms: None,
                wait_ms: item.monitor.wait_ms(),
                digest: None,
                log_available: self.batch_log_available(item.key, &item.path),
            });
        }
        for run in &self.pending_runs {
            inputs.push(OverviewInput {
                batch: run.item.key.batch,
                ordinal: run.item.key.ordinal,
                path: run.item.path.clone(),
                display_path: rel(&run.item.path),
                source: run.item.source,
                status: OverviewStatus::Pending,
                status_detail: run.item.monitor.live_label(),
                elapsed_ms: None,
                wait_ms: None,
                digest: None,
                log_available: false,
            });
        }
        for result in &self.batch_history {
            let (status, status_detail, elapsed_ms) = match &result.outcome {
                BatchOutcome::Finished {
                    elapsed_ms,
                    rtf_mismatch,
                    ..
                } => (
                    if *rtf_mismatch {
                        OverviewStatus::RtfMismatch
                    } else {
                        OverviewStatus::Finished
                    },
                    String::new(),
                    Some(*elapsed_ms),
                ),
                BatchOutcome::Failed(e) => (OverviewStatus::Failed, e.clone(), None),
                BatchOutcome::Unknown(reason) => (OverviewStatus::Unknown, (*reason).into(), None),
                BatchOutcome::Skipped(reason) => (OverviewStatus::Skipped, (*reason).into(), None),
                BatchOutcome::Blocked(reason) => (OverviewStatus::Blocked, reason.clone(), None),
                BatchOutcome::Cancelled { elapsed_ms, reset } => (
                    OverviewStatus::Cancelled,
                    if *reset { "已重置".into() } else { String::new() },
                    Some(*elapsed_ms),
                ),
            };
            inputs.push(OverviewInput {
                batch: result.item.key.batch,
                ordinal: result.item.key.ordinal,
                path: result.item.path.clone(),
                display_path: rel(&result.item.path),
                source: result.item.source,
                status,
                status_detail,
                elapsed_ms,
                wait_ms: result.item.monitor.wait_ms(),
                digest: result.digest.clone(),
                log_available: status != OverviewStatus::Blocked && self.batch_log_available(result.item.key, &result.item.path),
            });
        }
        crate::batch_overview::build_overview(&inputs, &self.batch_evicted, filter)
    }

    pub(super) fn clear_batch_history(&mut self, cx: &mut Context<Self>) {
        self.archive_key = None;
        self.batch_history.clear();
        self.batch_evicted.clear();
        self.batch_filter.batch = None;
        self.batch_overview_rev = self.batch_overview_rev.wrapping_add(1);
        self.batch_overview_cache.borrow_mut().take();
        cx.notify();
    }

    pub(super) fn open_batch_diagnostic(
        &mut self,
        key: BatchKey,
        path: &Path,
        diagnostic_row: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.batch_log_available(key, path) {
            self.status_detail = "原日志不可用：该次运行日志已清除或被后续提交替换".into();
            cx.notify();
            return;
        }
        let scope = ProgramScope::file(path);
        let show = Box::new(move |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            if this.active_output_scope == scope && this.log_index.batch_key == Some(key) {
                this.panel_visible = true;
                this.bottom_tab = BottomTab::Log;
                if let Some(row) = diagnostic_row
                    && this.log_index.diagnostics.rows.binary_search(&row).is_ok()
                {
                    this.log_index.filter = Some(LogFilter::Diagnostics);
                    this.log_scroll = UniformListScrollHandle::new();
                    if let Some(pos) = this.log_index.position(row) {
                        this.log_scroll.scroll_to_item(pos, ScrollStrategy::Center);
                    }
                    this.jump_diagnostic(row, window, cx);
                }
            } else {
                this.status_detail = "打开期间运行日志已变化，请重新选择".into();
            }
            cx.notify();
        });
        self.open_paths_internal(
            &[path.to_path_buf()],
            None,
            None,
            Some(show),
            Some(OpenGuard::BatchLog(key)),
            true,
            false,
            window,
            cx,
        );
    }

    pub(super) fn batch_entry_matches_filter(&self, item: &BatchItem, is_issue: bool) -> bool {
        if let Some(target_batch) = self.batch_filter.batch
            && item.key.batch != target_batch
        {
            return false;
        }
        if self.batch_filter.issues_only && !is_issue {
            return false;
        }
        true
    }

    pub(super) fn visible_batch_rows(&self) -> Vec<usize> {
        let active = usize::from(self.submitted_batch.is_some());
        let mut out = Vec::new();
        if let Some(item) = &self.submitted_batch
            && self.batch_entry_matches_filter(item, false)
        {
            out.push(0);
        }
        for (i, run) in self.pending_runs.iter().enumerate() {
            if self.batch_entry_matches_filter(&run.item, false) {
                out.push(active + i);
            }
        }
        for (i, result) in self.batch_history.iter().enumerate() {
            let is_issue = match &result.outcome {
                BatchOutcome::Finished { rtf_mismatch, .. } => {
                    *rtf_mismatch
                        || result
                            .digest
                            .as_ref()
                            .is_some_and(crate::batch_overview::RunDiagnosticDigest::has_any_issue)
                        || result.outcome.issue().is_some()
                }
                BatchOutcome::Failed(_)
                | BatchOutcome::Unknown(_)
                | BatchOutcome::Blocked(_)
                | BatchOutcome::Cancelled { .. } => true,
                BatchOutcome::Skipped(_) => false,
            };
            if self.batch_entry_matches_filter(&result.item, is_issue) {
                out.push(active + self.pending_runs.len() + i);
            }
        }
        out
    }

    pub(super) fn render_batch_queue(&self, cx: &Context<Self>) -> AnyElement {
        let snapshot = self.cached_batch_overview(self.batch_filter);
        let filter_active = self.batch_filter.is_active();
        let visible_rows: Vec<usize> = if filter_active {
            self.visible_batch_rows()
        } else {
            Vec::new()
        };
        let total_count =
            usize::from(self.submitted_batch.is_some()) + self.pending_runs.len() + self.batch_history.len();
        let count = if filter_active {
            visible_rows.len()
        } else {
            total_count
        };
        let batch_label = match self.batch_filter.batch {
            Some(id) => format!("批次 #{id}"),
            None => "全部批次".to_string(),
        };
        let batch_ids = snapshot.batch_ids.clone();
        let app = cx.entity();
        let message = if self.pending_run_load.is_some() { "正在准备批量运行快照…" }
            else if self.submitted_batch.is_none() && !self.pending_runs.is_empty() {
                if self.explorer_paths_busy || self.deleting_files() { "等待文件操作结束" } else { "等待已提交程序结束" }
            } else if total_count == 0 { "在资源管理器中选择 SAS 文件，右键运行。" }
            else if filter_active && count == 0 { "当前筛选条件下没有匹配记录。" }
            else { "" };
        let summary_text = if filter_active {
            format!(
                "显示 {} / {} · 问题 {}",
                count, snapshot.total_programs, snapshot.issue_programs
            )
        } else {
            format!(
                "待运行 {} · 结果 {}",
                self.pending_runs.len(),
                self.batch_history.len()
            )
        };
        v_flex().size_full().text_color(hsla(FG))
            .child(v_flex().p_2().gap_2().flex_none().text_size(px(12.))
                .child(div().text_size(px(11.)).text_color(hsla(MUTED)).child("单会话串行 · 悬停查看同表风险（非锁）"))
                .child(div().id("batch-guard-help")
                    .tooltip(|w, cx| gpui_kit::component::tooltip::Tooltip::new(
                        "仅保护新批次：按入队顺序和当时的库映射分析，同目录别名合并。\n有依赖的程序放在同一批，上游在前。不同批次和 F3 不传播失败。\n上游未成功时阻断同批下游，访问不确定时保守阻断。遇错停止本批优先。\n无论是否勾选，引擎都会检查本进程内的读写冲突，冲突时拒绝操作。\n仍为单会话串行，不替代 SAS 文件锁。"
                    ).build(w, cx))
                    .child(Checkbox::new("batch-dependency-guard").small().label("依赖保护（仅新批次）")
                        .checked(self.batch_dependency_guard).on_change(cx.listener(|this, checked, _, cx| {
                            this.batch_dependency_guard = *checked;
                            cx.notify();
                        }))))
                .child(Checkbox::new("batch-stop-on-error").small().label("遇错停止本批")
                    .checked(self.batch_stop_on_error).on_change(cx.listener(|this, checked, _, cx| {
                        this.batch_stop_on_error = *checked;
                        cx.notify();
                    })))
                .child(h_flex().flex_wrap().items_center().justify_between().gap_1()
                    .child(Checkbox::new("batch-issues-only").small().label("只看问题")
                        .checked(self.batch_filter.issues_only)
                        .on_change(cx.listener(|this, checked, _, cx| {
                            this.batch_filter.issues_only = *checked;
                            cx.notify();
                        })))
                    .child(Button::new("batch-filter-select").xsmall().compact().ghost()
                        .label(batch_label)
                        .dropdown_caret(true)
                        .dropdown_menu(move |mut menu, _, _| {
                            let all_app = app.clone();
                            menu = menu.item(menu_item(&all_app, "全部批次", |this, _, cx| {
                                this.batch_filter.batch = None;
                                cx.notify();
                            }));
                            for id in &batch_ids {
                                let bid = *id;
                                menu = menu.item(menu_item(&app, &format!("批次 #{bid}"), move |this, _, cx| {
                                    this.batch_filter.batch = Some(bid);
                                    cx.notify();
                                }));
                            }
                            menu
                        })))
                .child(h_flex().flex_wrap().justify_between().items_center().gap_1()
                    .child(summary_text)
                    .child(h_flex().gap_1().items_center()
                        .child(Button::new("batch-open-overview").xsmall().compact().ghost().label("质量总览")
                            .tooltip("在主编辑区打开批次质量总览与项目级日志检查")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.open_batch_overview_tab(cx);
                            })))
                        .child(Button::new("batch-clear").xsmall().compact().ghost().label("清空结果")
                            .tooltip("清空历史摘要和只读存档，不清除程序日志面板")
                            .disabled(self.batch_history.is_empty() && self.batch_evicted.is_empty())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.clear_batch_history(cx);
                            })))))
                .when(snapshot.evicted_count > 0, |el| el.child(
                    div().text_size(px(11.)).text_color(hsla(WARNING_FG))
                        .child(format!("已淘汰 {} 条较早摘要，当前统计不完整", snapshot.evicted_count))
                ))
                .when(!message.is_empty(), |el| el.child(div().text_color(hsla(MUTED)).child(message))))
            .child(div().flex_1().min_h_0().overflow_hidden().child(
                uniform_list("batch-queue", count, cx.processor(move |this, range: Range<usize>, _, cx| {
                    if filter_active {
                        range.filter_map(|ix| visible_rows.get(ix).and_then(|&row| this.render_batch_row(row, cx)))
                            .collect::<Vec<_>>()
                    } else {
                        range.filter_map(|row| this.render_batch_row(row, cx)).collect::<Vec<_>>()
                    }
                })).h_full(),
            )).into_any_element()
    }

    pub(super) fn render_batch_performance(
        &self,
        rows: Vec<crate::batch_overview::OverviewRow>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let visible = rows.len();
        let stats = crate::batch_overview::analyze_performance(rows);
        let distribution = |label: &str, timing: Option<&crate::batch_overview::TimingStats>| {
            match timing {
                Some(t) => format!("{label}（{} 次）  P50 {} · P95 {} · 最长 {} ms", t.samples, t.p50_ms, t.p95_ms, t.max_ms),
                None => format!("{label}：暂无有效样本"),
            }
        };
        let total = stats.execution.as_ref().map(|t| t.total_ms);
        let cumulative = total.map_or_else(|| "—".to_string(), |ms| format!("{ms} ms"));
        let header = v_flex().id("batch-performance-pane").test_support().flex_1().min_h_0().w_full()
            .text_size(px(12.))
            .child(v_flex().flex_none().px(px(16.)).py_2().gap_1().border_b_1().border_color(hsla(BORDER))
                .child(div().font_weight(FontWeight::SEMIBOLD).text_color(hsla(FG_BRIGHT))
                    .child(format!("当前筛选 · 完成回执 {}/{visible} · 累计执行 {cumulative}（非批次用时）", stats.finished)))
                .child(div().text_color(hsla(ACCENT)).child(distribution("引擎执行", stats.execution.as_ref())))
                .child(div().child(distribution("入队至开始回执", stats.waiting.as_ref())))
                .child(div().text_size(px(11.)).text_color(hsla(MUTED))
                    .child("单会话串行 · 仅统计已完成的运行，含日志或 RTF 有问题的记录。缺失回执不计入对应分布。")));
        let ranked = stats.ranked;
        if ranked.is_empty() {
            return header.child(div().id("performance-empty").test_support().p_3().text_color(hsla(MUTED))
                .child("当前筛选下暂无可排名的执行耗时。")).into_any_element();
        }
        header.child(h_flex().flex_none().px(px(16.)).h(px(28.)).gap_3().bg(hsla(SURFACE)).text_color(hsla(MUTED))
            .child(div().flex_1().min_w_0().truncate().child("慢程序排名 · 批次-原序号"))
            .child(div().w(px(96.)).flex_none().text_right().child("等待 (ms)"))
            .child(div().w(px(96.)).flex_none().text_right().child("执行 (ms)"))
            .child(div().w(px(105.)).flex_none().text_right().child("占累计执行")))
            .child(div().flex_1().min_h_0().overflow_hidden().child(
                uniform_list("performance-rankings", ranked.len(), cx.processor(move |_, range: Range<usize>, _, _| {
                    range.filter_map(|ix| {
                        let row = ranked.get(ix)?;
                        let ms = row.elapsed_ms?;
                        let share = total.filter(|&sum| sum > 0).map(|sum| ms as f64 / sum as f64);
                        let wait = row.wait_ms.map_or_else(|| "—".to_string(), |v| v.to_string());
                        let label = format!("{}.  {}   #{}-{}", ix + 1, row.display_path, row.batch, row.ordinal + 1);
                        let tip = format!("{label}\n{}快照 · {}", row.source, row.log_check_text);
                        Some(h_flex().id(("performance-row", ix)).test_support().h(px(42.)).px(px(16.)).gap_3()
                            .when(ix % 2 == 1, |r| r.bg(hsla(ROW_ALT))).hover(|r| r.bg(hsla(HOVER_BG)))
                            .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(w, cx))
                            .child(v_flex().flex_1().min_w_0()
                                .child(div().truncate().text_color(hsla(FG_BRIGHT)).child(label))
                                .child(div().truncate().text_size(px(11.)).text_color(hsla(if row.has_issue { WARNING_FG } else { MUTED }))
                                    .child(row.log_check_text.clone())))
                            .child(div().w(px(96.)).flex_none().text_right().text_color(hsla(MUTED)).child(wait))
                            .child(div().w(px(96.)).flex_none().text_right().child(ms.to_string()))
                            .child(v_flex().w(px(105.)).flex_none().gap_1()
                                .child(div().text_right().child(share.map_or_else(|| "—".to_string(), |p| format!("{:.1}%", p * 100.))))
                                .when_some(share, |col, p| col.child(div().w_full().h(px(3.)).bg(hsla(BORDER))
                                    .child(div().h_full().w(relative(p as f32)).bg(hsla(ACCENT)))))))
                    }).collect::<Vec<_>>()
                })).h_full()
            )).into_any_element()
    }

    pub(super) fn render_batch_overview_pane(&self, cx: &mut Context<IdeApp>) -> AnyElement {
        use crate::batch_overview::OverviewStatus;
        if let Some(key) = self.archive_key
            && let Some(result) = self.batch_history.iter().find(|r| r.item.key == key && r.item.monitor.has_archive())
        {
            return self.render_batch_archive(result, cx);
        }
        let archives: HashSet<_> = self.batch_history.iter().filter(|r| r.item.monitor.has_archive())
            .map(|r| (r.item.key.batch, r.item.key.ordinal)).collect();
        let snapshot = self.cached_batch_overview(self.batch_filter);
        let batch_label = match self.batch_filter.batch {
            Some(id) => format!("批次 #{id}"),
            None => "全部批次".to_string(),
        };
        let batch_ids = snapshot.batch_ids.clone();
        let app = cx.entity();
        let chip = |label: &str, count: usize, color: Swatch| {
            h_flex()
                .flex_none()
                .px_2()
                .py(px(2.))
                .gap_1()
                .rounded(px(4.))
                .bg(hsla(ROW_ALT))
                .border_1()
                .border_color(hsla(BORDER))
                .text_size(px(11.5))
                .child(div().text_color(hsla(MUTED)).child(label.to_string()))
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(hsla(if count > 0 { color } else { MUTED }))
                        .child(count.to_string()),
                )
        };
        let row_count = snapshot.rows.len();
        let rows_snapshot = std::rc::Rc::clone(&snapshot);
        let qc_notice = self.qc_export_notice.clone();
        let qc_rows = self.current_qc_rows();
        let export_dir = self.workspace_dir.clone();

        let pane = v_flex()
            .id("batch-overview-pane")
            .test_support()
            .size_full()
            .bg(hsla(EDITOR_BG))
            .text_color(hsla(FG))
            .child(
                h_flex()
                    .flex_none()
                    .flex_wrap()
                    .w_full()
                    .px(px(16.))
                    .py(px(10.))
                    .gap_3()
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
                                    .child("批次质量总览"),
                            )
                            .child(
                                Checkbox::new("overview-issues-only")
                                    .small()
                                    .label("只看问题")
                                    .checked(self.batch_filter.issues_only)
                                    .on_change(cx.listener(|this, checked, _, cx| {
                                        this.batch_filter.issues_only = *checked;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("overview-batch-filter")
                                    .xsmall()
                                    .compact()
                                    .label(batch_label)
                                    .dropdown_caret(true)
                                    .dropdown_menu(move |mut menu, _, _| {
                                        let all_app = app.clone();
                                        menu = menu.item(menu_item(&all_app, "全部批次", |this, _, cx| {
                                            this.batch_filter.batch = None;
                                            cx.notify();
                                        }));
                                        for id in &batch_ids {
                                            let bid = *id;
                                            menu = menu.item(menu_item(
                                                &app,
                                                &format!("批次 #{bid}"),
                                                move |this, _, cx| {
                                                    this.batch_filter.batch = Some(bid);
                                                    cx.notify();
                                                },
                                            ));
                                        }
                                        menu
                                    }),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(
                                Button::new("overview-open-lineage")
                                    .xsmall()
                                    .compact()
                                    .ghost()
                                    .label("血缘分析")
                                    .tooltip("打开数据集血缘与变更影响分析")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.open_lineage_tab(None, window, cx);
                                    })),
                            )
                            .child(
                                Button::new("overview-export-qc-csv")
                                    .xsmall()
                                    .compact()
                                    .label("导出 QC 摘要 CSV")
                                    .disabled(qc_rows.is_empty())
                                    .tooltip("导出 UTF-8 CSV 摘要（不含原始数据、源码与绝对路径，不覆盖已有文件）")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let dir = export_dir.clone();
                                        this.export_qc_summary_csv_to(
                                            async move {
                                                if cfg!(test) {
                                                    return None;
                                                }
                                                let file = rfd::AsyncFileDialog::new()
                                                    .set_title("导出 QC 摘要 CSV")
                                                    .add_filter("CSV 文件", &["csv"])
                                                    .set_directory(&dir)
                                                    .set_file_name("qc-summary.csv")
                                                    .save_file()
                                                    .await?;
                                                let mut path = file.path().to_path_buf();
                                                if path.extension().is_none() {
                                                    path.set_extension("csv");
                                                }
                                                Some(path)
                                            },
                                            cx,
                                        );
                                    })),
                            )
                            .child(
                                Button::new("overview-clear")
                                    .xsmall()
                                    .compact()
                                    .ghost()
                                    .label("清空结果")
                                    .disabled(self.batch_history.is_empty() && self.batch_evicted.is_empty())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.clear_batch_history(cx);
                                    })),
                            ),
                    ),
            )
            .when_some(qc_notice, |pane, notice| {
                let (fg, bg, msg) = match notice {
                    Ok(m) => (SUCCESS_FG, SUCCESS_BG, m),
                    Err(e) => (ERROR_FG, ERROR_BG, e),
                };
                pane.child(
                    h_flex()
                        .id("overview-qc-notice")
                        .test_support()
                        .flex_none()
                        .w_full()
                        .px(px(16.))
                        .py(px(5.))
                        .bg(hsla(bg))
                        .border_b_1()
                        .border_color(hsla(fg).opacity(0.4))
                        .text_size(px(12.))
                        .text_color(hsla(fg))
                        .child(msg),
                )
            })
            .child(
                h_flex()
                    .flex_none()
                    .flex_wrap()
                    .px(px(16.))
                    .py(px(8.))
                    .gap_2()
                    .border_b_1()
                    .border_color(hsla(BORDER))
                    .child(Button::new("overview-performance").xsmall().compact()
                        .label(if self.batch_performance { "返回质量明细" } else { "性能分析" })
                        .tooltip("按所选批次和问题筛选查看耗时分布与慢程序排名")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.batch_performance = !this.batch_performance;
                            cx.notify();
                        })))
                    .child(chip("总计", snapshot.total_programs, FG_BRIGHT))
                    .child(chip("问题", snapshot.issue_programs, WARNING_FG))
                    .child(chip("ERROR", snapshot.error_programs, ERROR_FG))
                    .child(chip("WARNING", snapshot.warning_programs, WARNING_FG))
                    .child(chip("风险 NOTE", snapshot.risk_note_programs, CHKLOG_FG))
                    .child(chip("失败/未知", snapshot.failed_or_unknown_programs, ERROR_FG))
                    .child(chip("已停止", snapshot.cancelled_programs, WARNING_FG))
                    .child(chip("依赖阻断", snapshot.blocked_programs, WARNING_FG))
                    .child(chip("跳过", snapshot.skipped_programs, MUTED)),
            )
            .when(snapshot.evicted_count > 0, |pane| {
                pane.child(
                    h_flex()
                        .id("overview-evicted-banner")
                        .test_support()
                        .flex_none()
                        .w_full()
                        .px(px(16.))
                        .py(px(6.))
                        .bg(hsla(WARNING_BG))
                        .border_b_1()
                        .border_color(hsla(WARNING_FG).opacity(0.45))
                        .text_size(px(12.))
                        .text_color(hsla(WARNING_FG))
                        .child(format!(
                            "历史摘要上限 {BATCH_HISTORY_LIMIT} 条：当前范围内已有 {} 条较早记录被淘汰，汇总不完整。",
                            snapshot.evicted_count
                        )),
                )
            });
        if self.batch_performance {
            return pane
                .child(self.render_batch_performance(rows_snapshot.rows.clone(), cx))
                .into_any_element();
        }
        let qc_rollups: Vec<crate::qc_summary::ProgramQcRollup> = rows_snapshot
            .rows
            .iter()
            .map(|row| {
                crate::qc_summary::summarize_program_qc(
                    &self.qc_records,
                    self.workspace_epoch,
                    self.session_epoch,
                    row.batch,
                    row.ordinal,
                )
            })
            .collect();
        pane.child(
                h_flex()
                    .flex_none()
                    .w_full()
                    .h(px(30.))
                    .px(px(16.))
                    .gap_3()
                    .items_center()
                    .bg(hsla(SURFACE))
                    .border_b_1()
                    .border_color(hsla(BORDER))
                    .text_size(px(11.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(hsla(MUTED))
                    .child(div().w(px(210.)).flex_none().child("程序"))
                    .child(div().w(px(100.)).flex_none().child("执行状态"))
                    .child(div().flex_1().min_w_0().child("日志检查"))
                    .child(div().w(px(170.)).flex_none().child("QC 状态"))
                    .child(div().w(px(76.)).flex_none().text_right().child("耗时"))
                    .child(div().w(px(110.)).flex_none().text_right().child("用户下一步")),
            )
            .child(if row_count == 0 {
                v_flex()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .text_size(px(13.))
                    .text_color(hsla(MUTED))
                    .child(if self.batch_filter.is_active() {
                        "当前筛选条件下没有匹配的运行记录。"
                    } else {
                        "暂无批量运行记录。在左侧资源管理器选中 SAS 程序并右键运行。"
                    })
                    .into_any_element()
            } else {
                div()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(
                        uniform_list(
                            "batch-overview-list",
                            row_count,
                            cx.processor(move |_, range: Range<usize>, _, cx| {
                                range
                                    .filter_map(|ix| rows_snapshot.rows.get(ix).map(|row| (ix, row)))
                                    .map(|(ix, row)| {
                                        let status_color = match row.status {
                                            OverviewStatus::Finished if !row.has_issue => SUCCESS_FG,
                                            OverviewStatus::Finished => {
                                                let has_err = row
                                                    .digest
                                                    .as_ref()
                                                    .is_some_and(|d| d.errors > 0);
                                                let has_warn = row
                                                    .digest
                                                    .as_ref()
                                                    .is_some_and(|d| d.warnings > 0);
                                                if has_err {
                                                    ERROR_FG
                                                } else if has_warn {
                                                    WARNING_FG
                                                } else {
                                                    CHKLOG_FG
                                                }
                                            }
                                            OverviewStatus::RtfMismatch
                                            | OverviewStatus::Failed
                                            | OverviewStatus::Unknown => ERROR_FG,
                                            OverviewStatus::Cancelled | OverviewStatus::Blocked => WARNING_FG,
                                            OverviewStatus::Running
                                            | OverviewStatus::WaitingStop
                                            | OverviewStatus::Submitted => ACCENT,
                                            OverviewStatus::Pending | OverviewStatus::Skipped => MUTED,
                                        };
                                        let elapsed_text = row
                                            .elapsed_ms
                                            .map(|ms| format!("{ms} ms"))
                                            .unwrap_or_else(|| if row.status.is_active_or_pending() {
                                                row.status_detail.clone()
                                            } else { "—".to_string() });
                                        let key = BatchKey {
                                            batch: row.batch,
                                            ordinal: row.ordinal,
                                        };
                                        let path = row.path.clone();
                                        let diag_row = row.first_diagnostic_row;
                                        let action_el: AnyElement = if row.log_available {
                                            Button::new(("overview-open", ix))
                                                .xsmall()
                                                .compact()
                                                .ghost()
                                                .label(row.next_action_label)
                                                .text_color(hsla(ACCENT))
                                                .on_click(cx.listener(move |this, _, window, cx| {
                                                    this.open_batch_diagnostic(
                                                        key, &path, diag_row, window, cx,
                                                    );
                                                }))
                                                .into_any_element()
                                        } else if archives.contains(&(row.batch, row.ordinal)) {
                                            Button::new(("overview-archive", ix)).xsmall().compact().ghost().label("查看存档")
                                                .on_click(cx.listener(move |this, _, _, cx| this.open_batch_archive(key, cx)))
                                                .into_any_element()
                                        } else {
                                            div()
                                                .text_size(px(11.5))
                                                .text_color(hsla(MUTED))
                                                .child(row.next_action_label)
                                                .into_any_element()
                                        };
                                        let qc_rollup = qc_rollups.get(ix);
                                        let qc_color = match qc_rollup.map(|q| q.kind) {
                                            Some(crate::qc_summary::QcRollupKind::AllRawValuesEqual) => SUCCESS_FG,
                                            Some(crate::qc_summary::QcRollupKind::HasDiffs)
                                            | Some(crate::qc_summary::QcRollupKind::Failed) => ERROR_FG,
                                            Some(crate::qc_summary::QcRollupKind::PartialNoDiffs)
                                            | Some(crate::qc_summary::QcRollupKind::Incomplete)
                                            | Some(crate::qc_summary::QcRollupKind::Stale) => WARNING_FG,
                                            _ => MUTED,
                                        };
                                        let qc_label = qc_rollup
                                            .map(|q| q.label.clone())
                                            .unwrap_or_else(|| "未关联".to_string());
                                        let extra = if row.status_detail.is_empty() || row.status_detail == row.log_check_text {
                                            String::new()
                                        } else {
                                            format!("（{}）", row.status_detail)
                                        };
                                        let row_tip = format!(
                                            "{}\n批次 #{}-{} · {}快照\n{}{extra} · {}",
                                            row.path.display(), row.batch, row.ordinal + 1, row.source,
                                            row.status_label, row.log_check_text
                                        );
                                        h_flex()
                                            .id(("overview-row", ix))
                                            .test_support()
                                            .w_full()
                                            .h(px(40.))
                                            .px(px(16.))
                                            .gap_3()
                                            .items_center()
                                            .border_b_1()
                                            .border_color(hsla(BORDER).opacity(0.45))
                                            .when(ix % 2 == 1, |r| r.bg(hsla(ROW_ALT)))
                                            .hover(|s| s.bg(hsla(HOVER_BG)))
                                            .tooltip(move |w, cx| {
                                                gpui_kit::component::tooltip::Tooltip::new(
                                                    row_tip.clone(),
                                                )
                                                .build(w, cx)
                                            })
                                            .child(
                                                v_flex()
                                                    .w(px(210.))
                                                    .flex_none()
                                                    .min_w_0()
                                                    .child(
                                                        div()
                                                            .truncate()
                                                            .text_size(px(12.5))
                                                            .text_color(hsla(FG_BRIGHT))
                                                            .child(row.display_path.clone()),
                                                    )
                                                    .child(
                                                        div()
                                                            .truncate()
                                                            .text_size(px(10.5))
                                                            .text_color(hsla(MUTED))
                                                            .child(format!(
                                                                "#{}-{} · {}快照",
                                                                row.batch, row.ordinal + 1, row.source
                                                            )),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .w(px(100.))
                                                    .flex_none()
                                                    .truncate()
                                                    .text_size(px(12.))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(hsla(status_color))
                                                    .child(row.status_label),
                                            )
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .truncate()
                                                    .text_size(px(12.))
                                                    .text_color(hsla(if row.has_issue {
                                                        FG
                                                    } else {
                                                        MUTED
                                                    }))
                                                    .child(row.log_check_text.clone()),
                                            )
                                            .child(
                                                div()
                                                    .w(px(170.))
                                                    .flex_none()
                                                    .truncate()
                                                    .text_size(px(11.5))
                                                    .text_color(hsla(qc_color))
                                                    .child(qc_label),
                                            )
                                            .child(
                                                div()
                                                    .w(px(76.))
                                                    .flex_none()
                                                    .text_right()
                                                    .text_size(px(11.5))
                                                    .text_color(hsla(MUTED))
                                                    .child(elapsed_text),
                                            )
                                            .child(
                                                h_flex()
                                                    .w(px(110.))
                                                    .flex_none()
                                                    .justify_end()
                                                    .child(action_el),
                                            )
                                            .into_any_element()
                                    })
                                    .collect::<Vec<_>>()
                            }),
                        )
                        .h_full(),
                    )
                    .into_any_element()
            })
            .when(!qc_rows.is_empty(), |pane| {
                let qc_count = qc_rows.len();
                pane.child(
                    v_flex()
                        .id("overview-qc-section")
                        .test_support()
                        .flex_none()
                        .max_h(px(220.))
                        .w_full()
                        .border_t_1()
                        .border_color(hsla(BORDER))
                        .child(
                            h_flex()
                                .flex_none()
                                .h(px(28.))
                                .px(px(16.))
                                .gap_3()
                                .items_center()
                                .bg(hsla(SURFACE))
                                .border_b_1()
                                .border_color(hsla(BORDER))
                                .text_size(px(11.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(hsla(MUTED))
                                .child(div().w(px(160.)).flex_none().child(format!("QC 比较汇总 ({qc_count})")))
                                .child(div().w(px(190.)).flex_none().child("对比表"))
                                .child(div().w(px(50.)).flex_none().child("模式"))
                                .child(div().flex_1().min_w_0().child("实际范围"))
                                .child(div().w(px(64.)).flex_none().text_right().child("差异数"))
                                .child(div().w(px(160.)).flex_none().text_right().child("完成状态")),
                        )
                        .child(
                            div()
                                .id("overview-qc-list")
                                .w_full()
                                .max_h(px(190.))
                                .overflow_y_scroll()
                                .children(qc_rows.into_iter().enumerate().map(|(ix, rec)| {
                                    let status_color = match rec.status {
                                        crate::qc_summary::QcTaskStatus::RawValuesEqual => SUCCESS_FG,
                                        crate::qc_summary::QcTaskStatus::DiffsFound
                                        | crate::qc_summary::QcTaskStatus::PartialWithDiffs
                                        | crate::qc_summary::QcTaskStatus::Failed => ERROR_FG,
                                        crate::qc_summary::QcTaskStatus::PartialNoDiffs
                                        | crate::qc_summary::QcTaskStatus::Cancelled
                                        | crate::qc_summary::QcTaskStatus::NoCommonColumns
                                        | crate::qc_summary::QcTaskStatus::Stale => WARNING_FG,
                                        crate::qc_summary::QcTaskStatus::Running => ACCENT,
                                    };
                                    let origin_text = match (&rec.origin.program_display, rec.origin.batch) {
                                        (Some(p), Some(b)) => format!("{p} (#{b})"),
                                        (Some(p), None) => p.clone(),
                                        (None, _) => "手工比较（未关联）".to_string(),
                                    };
                                    let diffs = rec
                                        .diff_count
                                        .map(|d| d.to_string())
                                        .unwrap_or_else(|| "—".to_string());
                                    h_flex()
                                        .id(("overview-qc-row", ix))
                                        .w_full()
                                        .h(px(28.))
                                        .px(px(16.))
                                        .gap_3()
                                        .items_center()
                                        .text_size(px(11.5))
                                        .border_b_1()
                                        .border_color(hsla(BORDER).opacity(0.45))
                                        .when(ix % 2 == 1, |r| r.bg(hsla(ROW_ALT)))
                                        .child(
                                            div()
                                                .w(px(160.))
                                                .flex_none()
                                                .truncate()
                                                .text_color(hsla(MUTED))
                                                .child(origin_text),
                                        )
                                        .child(
                                            div()
                                                .w(px(190.))
                                                .flex_none()
                                                .truncate()
                                                .text_color(hsla(FG_BRIGHT))
                                                .child(format!("{} vs {}", rec.left_table, rec.right_table)),
                                        )
                                        .child(
                                            div()
                                                .w(px(50.))
                                                .flex_none()
                                                .text_color(hsla(MUTED))
                                                .child(rec.mode.label()),
                                        )
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .truncate()
                                                .text_color(hsla(MUTED))
                                                .child(rec.scope_text),
                                        )
                                        .child(
                                            div()
                                                .w(px(64.))
                                                .flex_none()
                                                .text_right()
                                                .text_color(hsla(FG))
                                                .child(diffs),
                                        )
                                        .child(
                                            div()
                                                .w(px(160.))
                                                .flex_none()
                                                .truncate()
                                                .text_right()
                                                .text_color(hsla(status_color))
                                                .child(rec.status.label()),
                                        )
                                })),
                        ),
                )
            })
            .into_any_element()
    }


}
