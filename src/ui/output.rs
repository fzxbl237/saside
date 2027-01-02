//! 运行日志索引、筛选、选区与程序级输出快照。

use super::*;
use super::theme::hsla;

pub(super) const LOG_ROW_HEIGHT: f32 = 18.;
pub(super) const LOG_PADDING: f32 = 12.;
pub(super) const LOG_FONT_SIZE: f32 = 12.5;
pub(super) const SAVED_OUTPUTS_BUDGET_BYTES: usize = 64 * 1024 * 1024;
pub(super) const LIVE_LOG_BUDGET_BYTES: usize = 32 * 1024 * 1024;
pub(super) const LIVE_LOG_CRITICAL_EXTRA_BYTES: usize = 4 * 1024 * 1024;
pub(super) const LIVE_LISTING_BUDGET_BYTES: usize = 16 * 1024 * 1024;
const LOG_TRUNCATED_NOTICE: &str =
    "[SASIDE] 日志已达内存上限，后续常规日志行已省略（错误、警告及风险 NOTE 仍保留且计数完整）";
const LISTING_TRUNCATED_NOTICE: &str = "（Listing 已达内存上限，后续内容已省略）";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LogFilter {
    Error,
    Warning,
    Note,
    Chklog,
    Diagnostics,
}

// 按提交时正文和实际选择范围校验，不使用 SAS 会话的累计行号。
pub(super) struct LogSource {
    pub(super) document: input::Rope,
    pub(super) selection: Range<usize>,
    pub(super) rows: Range<usize>,
}

impl LogSource {
    pub(super) fn locate(&self, current: &input::Rope, echo: &str) -> Option<Range<usize>> {
        if current != &self.document { return None; }
        let text = current.to_string();
        let mut offset = 0;
        let mut found = None;
        for line in text.split_inclusive('\n') {
            if line.trim() == echo {
                let start = offset + line.len() - line.trim_start().len();
                let end = start + echo.len();
                if start >= self.selection.start && end <= self.selection.end {
                    if found.is_some() { return None; }
                    found = Some(start..end);
                }
            }
            offset += line.len();
        }
        found
    }
}

pub(super) fn log_line_display_cols(text: &str) -> usize {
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
pub(super) struct LogIndex {
    pub(super) batch_key: Option<BatchKey>,
    pub(super) indexed: usize,
    pub(super) errors: Vec<usize>,
    pub(super) warnings: Vec<usize>,
    pub(super) notes: Vec<usize>,
    pub(super) chklog: Vec<usize>,
    pub(super) widest_all: Option<(usize, usize)>,
    pub(super) context: LogContext,
    pub(super) diagnostics: Diagnostics,
    pub(super) source: Option<LogSource>,
    pub(super) filter: Option<LogFilter>,
}

impl LogIndex {
    pub(super) fn end_step(&mut self) {
        self.context.end_step();
        self.diagnostics.end_step();
        if let Some(source) = &mut self.source && source.rows.end == usize::MAX {
            source.rows.end = self.indexed;
            // 干净运行和没有直接回显的日志不需要长期持有程序快照。
            if !self.diagnostics.rows.iter().rev().take_while(|&&r| r >= source.rows.start)
                .any(|&r| self.diagnostics.get(r).is_some_and(|d| d.echo_row.is_some()))
            {
                self.source = None;
            }
        }
    }

    pub(super) fn diagnostic_echo(&self, lines: &[LogLine], row: usize) -> Option<usize> {
        let echo = self.diagnostics.get(row)?.echo_row?;
        let rows = &self.source.as_ref()?.rows;
        (rows.contains(&row) && rows.contains(&echo) && lines.get(echo).is_some()).then_some(echo)
    }

    pub(super) fn append(&mut self, lines: &[LogLine]) {
        for (row, line) in lines.iter().enumerate().skip(self.indexed) {
            let cols = log_line_display_cols(&line.text);
            if self.widest_all.is_none_or(|(_, best)| cols > best) {
                self.widest_all = Some((row, cols));
            }
            self.context.append(row, line);
            self.diagnostics.append(row, line);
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

    pub(super) fn widest_visible_position(&self, lines: &[LogLine]) -> Option<usize> {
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

    pub(super) fn filtered(&self) -> Option<&[usize]> {
        match self.filter {
            Some(LogFilter::Error) => Some(&self.context.errors.rows),
            Some(LogFilter::Warning) => Some(&self.context.warnings.rows),
            Some(LogFilter::Note) => Some(&self.notes),
            Some(LogFilter::Chklog) => Some(&self.chklog),
            Some(LogFilter::Diagnostics) => Some(&self.diagnostics.rows),
            None => None,
        }
    }

    pub(super) fn divider_before(&self, row: usize) -> bool {
        match self.filter {
            Some(LogFilter::Error) => self.context.errors.divider_before(row),
            Some(LogFilter::Warning) => self.context.warnings.divider_before(row),
            _ => false,
        }
    }

    pub(super) fn len(&self) -> usize {
        self.filtered().map_or(self.indexed, |rows| rows.len())
    }

    pub(super) fn row(&self, position: usize) -> Option<usize> {
        match self.filtered() {
            Some(rows) => rows.get(position).copied(),
            None => (position < self.indexed).then_some(position),
        }
    }

    pub(super) fn position(&self, row: usize) -> Option<usize> {
        match self.filtered() {
            Some(rows) => rows.binary_search(&row).ok(),
            None => (row < self.indexed).then_some(row),
        }
    }

    pub(super) fn visible_rows(&self, range: std::ops::Range<usize>) -> impl Iterator<Item = usize> {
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
pub(super) struct LogPoint {
    pub(super) row: usize,
    pub(super) byte: usize,
}

#[derive(Default)]
pub(super) struct LogSelection {
    pub(super) anchor: LogPoint,
    pub(super) head: LogPoint,
    pub(super) drag: Option<Point<Pixels>>,
    pub(super) edge_since: Option<std::time::Instant>,
}

impl LogSelection {
    pub(super) fn stop_drag(&mut self) {
        self.drag = None;
        self.edge_since = None;
    }

    pub(super) fn ordered(&self) -> (LogPoint, LogPoint) {
        (self.anchor.min(self.head), self.anchor.max(self.head))
    }

    // 换行单独处理：绘制时占一格，复制时保留真正的换行（包括空行）。
    pub(super) fn row_range(&self, row: usize, len: usize) -> Option<(std::ops::Range<usize>, bool)> {
        let (start, end) = self.ordered();
        if row < start.row || row > end.row || start == end {
            return None;
        }
        let left = if row == start.row { start.byte } else { 0 };
        let right = if row == end.row { end.byte } else { len };
        Some((left..right, row < end.row))
    }

    pub(super) fn styled_line(&self, row: usize, line: &str, color: Hsla, find: Option<&FindResults>) -> StyledText {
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

    pub(super) fn text(&self, lines: &[LogLine], index: &LogIndex) -> String {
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
pub(super) enum ProgramScope {
    Global,
    File(String),
    Untitled(EntityId),
}

impl ProgramScope {
    pub(super) fn file(path: &Path) -> Self {
        Self::File(path_key(&path.to_string_lossy()))
    }
}

pub(super) struct ProgramOutput {
    pub(super) log_lines: Vec<LogLine>,
    pub(super) log_bytes: usize,
    pub(super) log_truncated: bool,
    pub(super) log_index: LogIndex,
    pub(super) log_scroll: UniformListScrollHandle,
    pub(super) log_selection: LogSelection,
    pub(super) log_jump: Option<LogPoint>,
    pub(super) log_preview: Option<LogPoint>,
    pub(super) log_goto_origin: Point<Pixels>,
    pub(super) summary: LogSummary,
    pub(super) listing_lines: Vec<String>,
    pub(super) output_files: Vec<OutputFileInfo>,
    pub(super) datasets: Vec<DatasetInfo>,
    pub(super) dataset_selection: DatasetSelection,
    pub(super) last_elapsed_ms: Option<u128>,
    pub(super) last_used_seq: u64,
}

impl Default for ProgramOutput {
    fn default() -> Self {
        Self {
            log_lines: Vec::new(),
            log_bytes: 0,
            log_truncated: false,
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
            last_used_seq: 0,
        }
    }
}

pub(super) fn log_line_estimated_bytes(line: &LogLine) -> usize {
    line.text.len() + 3 * std::mem::size_of::<LogLine>()
}

impl ProgramOutput {
    pub(super) fn is_empty(&self) -> bool {
        self.log_lines.is_empty()
            && self.listing_lines.is_empty()
            && self.output_files.is_empty()
            && self.datasets.is_empty()
            && self.last_elapsed_ms.is_none()
    }

    pub(super) fn estimated_bytes(&self) -> usize {
        let log_mem = self.log_bytes.max(
            self.log_lines
                .iter()
                .map(log_line_estimated_bytes)
                .sum::<usize>(),
        );
        let idx_rows = self.log_index.errors.len()
            + self.log_index.warnings.len()
            + self.log_index.notes.len()
            + self.log_index.chklog.len()
            + self.log_index.context.errors.rows.len()
            + self.log_index.context.warnings.rows.len()
            + self.log_index.diagnostics.rows.len();
        let idx_mem = idx_rows * std::mem::size_of::<usize>()
            + self
                .log_index
                .source
                .as_ref()
                .map_or(0, |s| s.document.len());
        let listing_mem: usize = self
            .listing_lines
            .iter()
            .map(|l| l.len() + std::mem::size_of::<String>())
            .sum();
        let files_mem: usize = self
            .output_files
            .iter()
            .map(|f| f.path.len() + f.kind.len() + std::mem::size_of::<OutputFileInfo>())
            .sum();
        let datasets_mem = self.datasets.len() * (std::mem::size_of::<DatasetInfo>() + 64);
        log_mem + idx_mem + listing_mem + files_mem + datasets_mem
    }
}

/// 按 LRU 淘汰 `saved_outputs` 超出预算的历史输出：
/// 优先淘汰已关闭标签页（按最久未使用顺序），仍超限时才淘汰非受保护的后台打开标签页。
/// `protected`（当前激活视图与在途提交）绝不会被淘汰。
pub(super) fn trim_saved_outputs(
    saved: &mut HashMap<ProgramScope, ProgramOutput>,
    protected: &HashSet<ProgramScope>,
    open_scopes: &HashSet<ProgramScope>,
    budget_bytes: usize,
) -> usize {
    let mut total: usize = saved.values().map(ProgramOutput::estimated_bytes).sum();
    if total <= budget_bytes {
        return 0;
    }
    let mut candidates: Vec<(bool, u64, ProgramScope, usize)> = saved
        .iter()
        .filter(|(scope, _)| !protected.contains(*scope))
        .map(|(scope, out)| {
            (
                open_scopes.contains(scope),
                out.last_used_seq,
                scope.clone(),
                out.estimated_bytes(),
            )
        })
        .collect();
    candidates.sort_by_key(|(is_open, seq, _, _)| (*is_open, *seq));
    let mut evicted = 0usize;
    for (_, _, scope, bytes) in candidates {
        if total <= budget_bytes {
            break;
        }
        if saved.remove(&scope).is_some() {
            total = total.saturating_sub(bytes);
            evicted += 1;
        }
    }
    evicted
}

/// 向实时日志追加一行：常规行受 `budget_bytes` 限制；首次超限时插入一条提示，
/// 此后仅保留错误、警告及风险 NOTE（受 `critical_extra_bytes` 保护上限约束）。
pub(super) fn push_bounded_log_line(
    log_lines: &mut Vec<LogLine>,
    log_bytes: &mut usize,
    log_truncated: &mut bool,
    budget_bytes: usize,
    critical_extra_bytes: usize,
    line: LogLine,
) -> bool {
    let cost = log_line_estimated_bytes(&line);
    if !*log_truncated && log_bytes.saturating_add(cost) <= budget_bytes {
        log_lines.push(line);
        *log_bytes = log_bytes.saturating_add(cost);
        return true;
    }
    if !*log_truncated {
        *log_truncated = true;
        let notice = LogLine {
            chklog: false,
            kind: LogKind::IdeWarning,
            text: LOG_TRUNCATED_NOTICE.to_string(),
        };
        *log_bytes = log_bytes.saturating_add(log_line_estimated_bytes(&notice));
        log_lines.push(notice);
    }
    let critical = matches!(
        line.kind,
        LogKind::Error | LogKind::Warning | LogKind::IdeError | LogKind::IdeWarning
    ) || line.chklog;
    if critical && log_bytes.saturating_add(cost) <= budget_bytes.saturating_add(critical_extra_bytes)
    {
        log_lines.push(line);
        *log_bytes = log_bytes.saturating_add(cost);
        true
    } else {
        false
    }
}

/// 收集受字节预算约束的 Listing 文本行；超出上限时追加提示行。
pub(super) fn collect_bounded_listing(listing: &str, budget_bytes: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut used = 0usize;
    for raw in listing.lines() {
        let line = raw.trim_end_matches('\r');
        let cost = line.len() + std::mem::size_of::<String>();
        if used.saturating_add(cost) > budget_bytes {
            out.push(LISTING_TRUNCATED_NOTICE.to_string());
            break;
        }
        used = used.saturating_add(cost);
        out.push(line.to_string());
    }
    out
}

pub(super) fn tab_output_scope(tab: &Tab) -> Option<ProgramScope> {
    if !tab.is_sas() {
        return None;
    }
    if let Some(path) = &tab.path {
        Some(ProgramScope::file(path))
    } else {
        tab.editor().map(|e| ProgramScope::Untitled(e.entity_id()))
    }
}

pub(super) fn remap_scope_key(key: &str, moves: &[(PathBuf, PathBuf)]) -> Option<String> {
    let remapped = crate::explorer_ops::remap_path_after_move(Path::new(key), moves)?;
    Some(path_key(&remapped.to_string_lossy()))
}

pub(super) fn remap_program_scope(scope: &ProgramScope, moves: &[(PathBuf, PathBuf)]) -> ProgramScope {
    match scope {
        ProgramScope::File(key) => remap_scope_key(key, moves)
            .map(ProgramScope::File)
            .unwrap_or_else(|| scope.clone()),
        other => other.clone(),
    }
}

pub(super) fn scope_key_is_deleted(key: &str, deleted: &[PathBuf]) -> bool {
    let path = Path::new(key);
    deleted
        .iter()
        .any(|d| crate::explorer_ops::path_is_same_or_descendant(path, d))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_output(seq: u64, payload_len: usize) -> ProgramOutput {
        let line = LogLine {
            chklog: false,
            kind: LogKind::Normal,
            text: "x".repeat(payload_len),
        };
        let bytes = log_line_estimated_bytes(&line);
        ProgramOutput {
            log_lines: vec![line],
            log_bytes: bytes,
            last_used_seq: seq,
            ..Default::default()
        }
    }

    #[core::prelude::v1::test]
    fn trim_saved_outputs_evicts_closed_tabs_before_open_and_preserves_protected() {
        let s_closed_old = ProgramScope::File("closed_old.sas".into());
        let s_closed_new = ProgramScope::File("closed_new.sas".into());
        let s_open = ProgramScope::File("open.sas".into());
        let s_protected = ProgramScope::File("protected.sas".into());

        let one = make_output(1, 200);
        let one_size = one.estimated_bytes();

        let mut saved = HashMap::new();
        saved.insert(s_closed_old.clone(), one);
        saved.insert(s_closed_new.clone(), make_output(5, 200));
        saved.insert(s_open.clone(), make_output(2, 200));
        saved.insert(s_protected.clone(), make_output(0, 200));

        let mut protected = HashSet::new();
        protected.insert(s_protected.clone());
        let mut open_scopes = HashSet::new();
        open_scopes.insert(s_open.clone());

        // 只允许保留 2 项：必须先淘汰 closed_old 和 closed_new，保留 open 和 protected。
        let evicted = trim_saved_outputs(&mut saved, &protected, &open_scopes, one_size * 2);
        assert_eq!(evicted, 2);
        assert!(!saved.contains_key(&s_closed_old));
        assert!(!saved.contains_key(&s_closed_new));
        assert!(saved.contains_key(&s_open));
        assert!(saved.contains_key(&s_protected));

        // 预算极小时也不能淘汰 protected。
        let evicted2 = trim_saved_outputs(&mut saved, &protected, &open_scopes, 0);
        assert_eq!(evicted2, 1);
        assert!(!saved.contains_key(&s_open));
        assert!(saved.contains_key(&s_protected));
    }

    #[core::prelude::v1::test]
    fn push_bounded_log_line_truncates_normal_but_keeps_late_errors_and_warnings() {
        let mut lines = Vec::new();
        let mut bytes = 0usize;
        let mut truncated = false;
        let budget = 300usize;
        let extra = 500usize;

        for i in 0..20 {
            push_bounded_log_line(
                &mut lines,
                &mut bytes,
                &mut truncated,
                budget,
                extra,
                LogLine {
                    chklog: false,
                    kind: LogKind::Normal,
                    text: format!("NOTE: filler line {i} {}", "a".repeat(60)),
                },
            );
        }
        assert!(truncated);
        assert_eq!(
            lines.iter().filter(|l| l.text == LOG_TRUNCATED_NOTICE).count(),
            1
        );

        let kept_err = push_bounded_log_line(
            &mut lines,
            &mut bytes,
            &mut truncated,
            budget,
            extra,
            LogLine {
                chklog: false,
                kind: LogKind::Error,
                text: "ERROR: late failure".into(),
            },
        );
        let kept_warn = push_bounded_log_line(
            &mut lines,
            &mut bytes,
            &mut truncated,
            budget,
            extra,
            LogLine {
                chklog: false,
                kind: LogKind::Warning,
                text: "WARNING: late warning".into(),
            },
        );
        let kept_normal = push_bounded_log_line(
            &mut lines,
            &mut bytes,
            &mut truncated,
            budget,
            extra,
            LogLine {
                chklog: false,
                kind: LogKind::Normal,
                text: "regular after cap".into(),
            },
        );
        assert!(kept_err);
        assert!(kept_warn);
        assert!(!kept_normal);
        assert!(lines.iter().any(|l| l.text == "ERROR: late failure"));
        assert!(lines.iter().any(|l| l.text == "WARNING: late warning"));
    }

    #[core::prelude::v1::test]
    fn collect_bounded_listing_truncates_cleanly_at_budget() {
        let mut raw = String::new();
        for i in 0..50 {
            raw.push_str(&format!("line {i} {}\r\n", "z".repeat(30)));
        }
        let collected = collect_bounded_listing(&raw, 200);
        assert!(collected.len() < 50);
        assert_eq!(collected.last().map(String::as_str), Some(LISTING_TRUNCATED_NOTICE));
    }
}

