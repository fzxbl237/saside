//! 编辑器/日志本地查找面板与工作区搜索状态。

use super::*;
use super::theme::hsla;

pub(super) struct WorkspaceSearch {
    pub(super) query: Entity<InputState>,
    pub(super) replacement: Entity<InputState>,
    pub(super) include: Entity<InputState>,
    pub(super) exclude: Entity<InputState>,
    pub(super) _subscriptions: Vec<Subscription>,
    pub(super) replace_mode: bool,
    pub(super) match_case: bool,
    pub(super) whole_word: bool,
    pub(super) regex: bool,
    pub(super) only: Option<HashSet<PathBuf>>,
    // None 表示默认全选；手动选择后只保留明确选中的路径，刷新不会扩大范围。
    pub(super) selection: Option<HashSet<PathBuf>>,
    pub(super) results: Option<Arc<search::Results>>,
    pub(super) collapsed: HashSet<usize>,
    pub(super) rows: Vec<(usize, Option<usize>)>,
    pub(super) ticket: Arc<()>,
    pub(super) searching: bool,
    pub(super) confirming: bool,
    pub(super) replacing: bool,
    pub(super) message: String,
}

impl WorkspaceSearch {
    pub(super) fn new(window: &mut Window, cx: &mut Context<IdeApp>) -> Self {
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

    pub(super) fn rebuild_rows(&mut self) {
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

    pub(super) fn is_checked(&self, path: &Path) -> bool {
        self.selection.as_ref().is_none_or(|paths| paths.contains(path))
    }

    pub(super) fn check_file(&mut self, path: &Path, checked: bool) {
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

pub(super) fn search_preview(text: &str, hit: &search::Hit) -> StyledText {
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
pub(super) enum FindTarget {
    Editor(EntityId),
    Log,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum FindScope {
    All,
    Code,
    Comments,
}

impl FindScope {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::All => "代码和注释",
            Self::Code => "仅代码",
            Self::Comments => "仅注释",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ReplaceTarget {
    Current,
    All,
    Selection,
}

pub(super) const FIND_LIMIT: usize = 50_000;
pub(super) const FIND_ASYNC_BYTES: usize = 128 * 1024;
pub(super) const FIND_DEBOUNCE_MS: u64 = 120;
pub(super) const FIND_DEFAULT_WIDTH: f32 = 419.;
pub(super) const FIND_MIN_WIDTH: f32 = 320.;
pub(super) const FIND_RIGHT_MARGIN: f32 = 6.;

#[derive(Default)]
pub(super) struct FindResults {
    pub(super) pattern: Option<regex::Regex>,
    pub(super) error: Option<String>,
    // 日志按行保存行内字节范围，编辑器使用整篇文档的字节范围。
    pub(super) hits: Vec<search::Hit>,
    pub(super) current: usize,
    pub(super) limited: bool,
    pub(super) scanned_rows: usize,
}

impl FindResults {
    pub(super) fn compile(query: &search::Query) -> Self {
        let mut results = Self::default();
        if !query.text.is_empty() {
            match query.pattern() {
                Ok(pattern) => results.pattern = Some(pattern),
                Err(error) => results.error = Some(error),
            }
        }
        results
    }

    pub(super) fn scan(&mut self, line: usize, text: &str, scope: FindScope) {
        if self.pattern.is_none() || self.limited { return; }
        let comments = if scope == FindScope::All { Vec::new() } else { crate::syntax::comment_ranges(text) };
        self.scan_ranges(line, text, scope, &comments, || false);
    }

    pub(super) fn scan_ranges(
        &mut self, line: usize, text: &str, scope: FindScope, comments: &[Range<usize>],
        cancelled: impl Fn() -> bool,
    ) {
        let Some(pattern) = &self.pattern else { return };
        let mut comments = comments.iter().peekable();
        // 在原文上匹配以保留正则锚点和单词边界，只接受完全落在指定范围内的命中。
        for found in pattern.find_iter(text) {
            if cancelled() { break; }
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

    pub(super) fn append_log(&mut self, lines: &[LogLine], index: &LogIndex) {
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

    pub(super) fn seek(&mut self, row: usize, byte: usize) {
        let index = self.hits.partition_point(|hit| (hit.line, hit.range.start) < (row, byte));
        self.current = if index < self.hits.len() { index } else { 0 };
    }

    pub(super) fn advance(&mut self, steps: i64) {
        let n = self.hits.len() as i64;
        if n > 0 {
            self.current = ((self.current as i64 + steps % n).rem_euclid(n)) as usize;
        }
    }

    pub(super) fn step(&mut self, previous: bool) {
        self.advance(if previous { -1 } else { 1 });
    }

    pub(super) fn active(&self) -> Option<&search::Hit> {
        self.hits.get(self.current)
    }
}

// 只缓存当前查找目标的一个版本。大文件的正文转换和注释索引均在后台完成。
pub(super) struct FindDocument {
    pub(super) editor: EntityId,
    pub(super) revision: u64,
    pub(super) source: input::Rope,
    pub(super) text: std::sync::OnceLock<String>,
    pub(super) comments: std::sync::OnceLock<Vec<Range<usize>>>,
}

impl FindDocument {
    pub(super) fn matches_source(&self, current: &input::Rope) -> bool {
        // set_value 不发 Change。核对所有分块，未修改的快照共享切片，不必逐字节比较。
        self.source.len() == current.len() && self.source.chunks().zip(current.chunks())
            .all(|(a, b)| std::ptr::eq(a, b) || a == b)
    }

    pub(super) fn search(&self, query: &search::Query, scope: FindScope, cancelled: impl Fn() -> bool) -> FindResults {
        if cancelled() { return FindResults::default(); }
        let mut results = FindResults::compile(query);
        if results.pattern.is_none() || cancelled() { return results; }
        let text = self.text.get_or_init(|| self.source.to_string());
        if cancelled() { return results; }
        let comments: &[Range<usize>] = if scope == FindScope::All {
            &[]
        } else {
            self.comments.get_or_init(|| crate::syntax::comment_ranges(text))
        };
        if !cancelled() { results.scan_ranges(0, text, scope, comments, cancelled); }
        results
    }
}

pub(super) struct PendingFind {
    pub(super) ticket: Arc<()>,
    pub(super) _task: Task<()>,
    pub(super) reveal_at: Option<Range<usize>>,
    pub(super) steps: i64,
}

pub(super) struct FindPanel {
    pub(super) target: Option<FindTarget>,
    pub(super) focus: FocusHandle,
    pub(super) editor: Option<WeakEntity<EditorState>>,
    pub(super) width: f32,
    pub(super) input: Entity<InputState>,
    pub(super) replacement: Entity<InputState>,
    pub(super) _subscriptions: [Subscription; 2],
    pub(super) replace_mode: bool,
    pub(super) query: search::Query,
    pub(super) scope: FindScope,
    // 查找定位会改变编辑器选区，不能把自动选中的命中当成用户指定的替换范围。
    pub(super) selection: Option<Range<usize>>,
    pub(super) revealed: Option<Range<usize>>,
    pub(super) results: FindResults,
    pub(super) document: Option<Arc<FindDocument>>,
    pub(super) pending: Option<PendingFind>,
    pub(super) marks: Option<input::RangeDecorationCollection>,
    pub(super) current_mark: Option<input::RangeDecorationCollection>,
    pub(super) selection_mark: Option<input::RangeDecorationCollection>,
}

impl FindPanel {
    pub(super) fn new(window: &mut Window, cx: &mut Context<IdeApp>) -> Self {
        let focus = cx.focus_handle();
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
                InputEvent::Focus => app.sync_find_selection_focus(cx),
                _ => {}
            }
        });
        let replace_sub = cx.subscribe_in(&replacement, window, |app, _, event, window, cx| {
            match event {
                InputEvent::PressEnter { secondary, .. } => {
                    let target = if *secondary { ReplaceTarget::All } else { ReplaceTarget::Current };
                    app.replace_find(target, window, cx);
                }
                InputEvent::Focus => app.sync_find_selection_focus(cx),
                _ => {}
            }
        });
        Self {
            target: None,
            focus,
            editor: None,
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
            document: None,
            pending: None,
            marks: None,
            current_mark: None,
            selection_mark: None,
        }
    }

    pub(super) fn track_selection(&mut self, range: Range<usize>) -> bool {
        if let Some(pending) = &mut self.pending
            && pending.reveal_at.as_ref().is_some_and(|start| *start != range)
        {
            pending.reveal_at = None;
            pending.steps = 0;
        }
        if self.revealed.as_ref() == Some(&range) { return false; }
        self.revealed = None;
        let selection = (!range.is_empty()).then_some(range);
        if self.selection == selection { return false; }
        self.selection = selection;
        true
    }

    pub(super) fn selection_hits(&self) -> &[search::Hit] {
        let Some(range) = &self.selection else { return &[] };
        let hits = &self.results.hits;
        let hits = &hits[hits.partition_point(|h| h.range.start < range.start)..];
        &hits[..hits.partition_point(|h| h.range.start < range.end && h.range.end <= range.end)]
    }

    pub(super) fn replacement_edit(&self, target: ReplaceTarget, text: &str, replacement: &str) -> Option<(Range<usize>, String)> {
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

    pub(super) fn reset(&mut self, cx: &mut App) {
        if let Some(editor) = self.editor.take().and_then(|e| e.upgrade()) {
            editor.update(cx, |state, cx| state.set_selection_focus(None, cx));
        }
        self.target = None;
        self.replace_mode = false;
        self.selection = None;
        self.revealed = None;
        self.pending = None;
        self.document = None;
        self.results = FindResults::default();
        for marks in [self.marks.take(), self.current_mark.take(), self.selection_mark.take()].into_iter().flatten() {
            marks.dispose(cx);
        }
    }
}


