//! SAS 语言语法高亮（自定义 InputHighlighter，不依赖额外 crate）。

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

use gpui_kit::base::input::{
    EditorState, FoldRange, HighlightStyleResolver, InputEdit, InputHighlighter,
    InputHighlighterFactory, Rope,
};
use gpui_kit::{Context, HighlightStyle, SharedString, Window};

pub fn sas_highlighter_factory() -> InputHighlighterFactory {
    Rc::new(|language: &str| -> Option<Box<dyn InputHighlighter>> {
        if language.eq_ignore_ascii_case("sas") {
            Some(Box::new(SasHighlighter::default()))
        } else {
            None
        }
    })
}

type Token = (Range<usize>, &'static str);
const LEX_BLOCK: usize = 8 * 1024;

#[derive(Default)]
struct HighlightCache {
    // 只在词法器确认的语句结束处重启，不能把字符串或注释中的分号当作边界。
    restarts: Vec<usize>,
    covered: Range<usize>,
    tokens: Vec<Token>,
}

impl HighlightCache {
    fn invalidate(&mut self, start: usize) {
        self.restarts.truncate(self.restarts.partition_point(|&p| p <= start));
        self.covered = 0..0;
        self.tokens.clear();
    }

    fn visible(&mut self, text: &Rope, range: &Range<usize>) -> &[Token] {
        let end = range.end.min(text.len());
        if range.start >= end { return &[]; }
        if range.start < self.covered.start || end > self.covered.end {
            let n = self.restarts.partition_point(|&p| p <= range.start);
            let mut start = if n == 0 { 0 } else { self.restarts[n - 1] };
            self.tokens.clear();
            self.covered = start..start;
            while start < end {
                // 若试读窗口在多行语句内结束，扩大窗口，绝不把临时 EOF 当作语句结束。
                let mut size = LEX_BLOCK * 2;
                let (tokens, next) = loop {
                    let limit = text.floor_char_boundary((start + size).min(text.len()));
                    let source = text.slice(start..limit).to_string();
                    let (tokens, boundary) = lex_block(&source, LEX_BLOCK);
                    if let Some(offset) = boundary {
                        let next = start + offset;
                        if self.restarts.last().is_none_or(|&last| next > last) {
                            self.restarts.push(next);
                        }
                        break (tokens, next);
                    }
                    if limit == text.len() { break (tokens, limit); }
                    size *= 2;
                };
                if next > range.start {
                    self.tokens.extend(tokens.into_iter().map(|(r, kind)| {
                        (start + r.start..start + r.end, kind)
                    }));
                } else {
                    self.covered.start = next;
                }
                start = next;
            }
            self.covered.end = start;
        }
        let first = self.tokens.partition_point(|(r, _)| r.end <= range.start);
        let count = self.tokens[first..].partition_point(|(r, _)| r.start < end);
        &self.tokens[first..first + count]
    }
}

#[derive(Default)]
pub struct SasHighlighter {
    text: Rope,
    cache: RefCell<HighlightCache>,
}

impl InputHighlighter for SasHighlighter {
    fn language(&self) -> SharedString {
        "sas".into()
    }

    fn update(
        &mut self,
        edit: Option<InputEdit>,
        text: &Rope,
        _folding: bool,
        _window: &mut Window,
        _cx: &mut Context<EditorState>,
    ) {
        self.cache.get_mut().invalidate(edit.map_or(0, |e| e.start_byte));
        self.text = text.clone();
    }

    fn update_batch(
        &mut self,
        edits: &[(InputEdit, Rope)],
        _folding: bool,
        _window: &mut Window,
        _cx: &mut Context<EditorState>,
    ) {
        if let Some((_, text)) = edits.last() {
            let first = edits.iter().map(|(e, _)| e.start_byte).min().unwrap_or(0);
            self.cache.get_mut().invalidate(first);
            self.text = text.clone();
        }
    }

    fn styles(
        &self,
        range: &Range<usize>,
        resolver: &dyn HighlightStyleResolver,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        let mut cache = self.cache.borrow_mut();
        let mut out: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
        let mut pos = range.start;
        for (r, name) in cache.visible(&self.text, range) {
            let start = r.start.max(range.start);
            let end = r.end.min(range.end);
            if start >= end {
                continue;
            }
            if start > pos {
                out.push((pos..start, HighlightStyle::default()));
            }
            let style = resolver.style(name).unwrap_or_default();
            out.push((start..end, style));
            pos = end;
        }
        if pos < range.end {
            out.push((pos..range.end, HighlightStyle::default()));
        }
        out
    }

    fn fold_ranges(&self, _text: &Rope) -> Vec<FoldRange> {
        Vec::new()
    }
}

const KEYWORDS: &[&str] = &[
    // DATA step
    "data", "run", "quit", "set", "merge", "by", "if", "then", "else", "do", "end", "output",
    "drop", "keep", "retain", "format", "informat", "length", "label", "where", "rename", "in",
    "not", "and", "or", "eq", "ne", "lt", "gt", "le", "ge", "like", "contains", "between", "is",
    "null", "missing", "array", "dim", "put", "input", "infile", "file", "cards", "datalines",
    "lines", "stop", "return", "goto", "link", "call", "ifc", "ifn", "first", "last", "of",
    "else", "to", "by", "_null_", "_all_", "nmiss", "double", "char", "numeric", "obs", "point",
    // PROC step 常用
    "proc", "sql", "select", "from", "create", "table", "as", "group", "order", "having", "insert",
    "into", "values", "update", "delete", "distinct", "case", "when", "join", "left", "right",
    "full", "inner", "outer", "union", "all", "on", "using", "index", "view", "where", "by",
    "class", "var", "tables", "model", "means", "freq", "sort", "transpose", "contents", "print",
    "report", "tabulate", "summary", "univariate", "reg", "logistic", "glm", "mixed", "anova",
    "ttest", "npar1way", "corr", "plot", "gplot", "sgplot", "gchart", "display", "ods", "out",
    "noprint", "noobs", "nway", "desc", "asc", "id", "weight", "subset", "title", "footnote",
    "libname", "filename", "options", "quit", "means", "n", "mean", "std", "stderr", "min",
    "max", "median", "sum", "range", "cv", "uss", "css", "p1", "p5", "p10", "p25", "p50", "p75",
    "p90", "p95", "p99", "q1", "q3", "skewness", "kurtosis", "missing", "median", "round", "int",
    "abs", "sqrt", "log", "exp", "substr", "trim", "left", "right", "upcase", "lowcase", "scan",
    "index", "length", "compress", "catx", "cats", "cat", "today", "date", "time", "mdy", "year",
    "month", "day", "intnx", "intck", "n", "nmiss", "colmin", "colmax", "colsum", "colmean",
];

const MACRO_STATEMENTS: &[&str] = &[
    "macro", "mend", "let", "put", "do", "end", "if", "then", "else", "to", "by", "while",
    "global", "local", "include", "sysfunc", "eval", "str", "nrstr", "scan", "substr", "upcase",
    "lowcase", "trim", "left", "right", "index", "length", "verify", "sysget", "syslibname",
    "syslput", "symdel", "abort", "goto", "return", "window", "display", "sysexec", "copy",
    "inc", "qscan", "qsubstr", "qupcase", "qlowcase", "qtrim", "qleft", "qright", "qsysfunc",
    "syscall", "sysmacname", "sysmacexec", "sysprod", "sysinfo", "symexists",
];

/// 这些关键字之后出现的标识符视为数据集名（或变量列表中的名字），用 "type" 着色。
const DATASET_CONTEXT: &[&str] = &[
    "data", "set", "merge", "update", "by", "from", "into", "table", "join", "using", "out",
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum NameCtx {
    None,
    ProcName,
    DataName,
}

#[cfg(test)]
fn lex_sas(text: &str) -> Vec<Token> {
    lex_block(text, usize::MAX).0
}

// 只在语句开头识别内联数据；未遇到终止行时不能在数据内按分号重启。
pub(crate) fn inline_data(text: &str, word_end: usize, word: &str) -> Option<(Range<usize>, bool)> {
    let term = crate::macro_nav::datalines_terminator(word)?;
    let tail = text[word_end..].trim_start().strip_prefix(';')?;
    let start = text.len() - tail.len();
    let mut end = start;
    for line in tail.split_inclusive('\n') {
        end += line.len();
        if line.trim_start().starts_with(term) {
            return Some((start..end, true));
        }
    }
    Some((start..end, false))
}

fn lex_block(text: &str, min_end: usize) -> (Vec<Token>, Option<usize>) {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut out: Vec<(Range<usize>, &'static str)> = Vec::new();
    let mut i = 0usize;
    // 上一个有效字符；用于识别“语句起始位置的星号注释”
    let mut prev_sig: u8 = b';';
    let mut name_ctx = NameCtx::None;

    while i < len {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b >= 0x80 {
            let ch = text[i..].chars().next().unwrap_or('\u{FFFD}');
            if ch != '\u{feff}' && !ch.is_whitespace() {
                prev_sig = b;
            }
            i += ch.len_utf8();
            continue;
        }

        // 块注释 /* ... */（/* @... */ 支持注解高亮）
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            let start = i;
            i += 2;
            while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = if i + 1 < len { i + 2 } else { len };
            if let Some(tokens) = crate::annotations::lex_comment_annotation_tokens(text, start..i) {
                out.extend(tokens);
            } else {
                out.push((start..i, "comment"));
            }
            continue;
        }

        // 宏注释 %* ... ;
        if b == b'%' && i + 1 < len && bytes[i + 1] == b'*' {
            let start = i;
            i += 2;
            while i < len && bytes[i] != b';' {
                i += 1;
            }
            if i < len {
                i += 1;
            }
            out.push((start..i, "comment"));
            continue;
        }

        // 星号注释 * ... ;（仅在语句开头有效，** @...; 支持注解高亮）
        if b == b'*' && prev_sig == b';' {
            let start = i;
            i += 1;
            while i < len && bytes[i] != b';' {
                i += 1;
            }
            if i < len {
                i += 1;
            }
            if let Some(tokens) = crate::annotations::lex_comment_annotation_tokens(text, start..i) {
                out.extend(tokens);
            } else {
                out.push((start..i, "comment"));
            }
            if i >= min_end && bytes[i - 1] == b';' { return (out, Some(i)); }
            prev_sig = b';';
            name_ctx = NameCtx::None;
            continue;
        }

        // 字符串 '...' / "..."
        if b == b'\'' || b == b'"' {
            let quote = b;
            let start = i;
            i += 1;
            while i < len {
                if bytes[i] == quote {
                    if i + 1 < len && bytes[i + 1] == quote {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
            out.push((start..i, "string"));
            prev_sig = quote;
            continue;
        }

        // 宏变量 &name / &&name
        if b == b'&' {
            let start = i;
            let mut j = i + 1;
            while j < len && bytes[j] == b'&' {
                j += 1;
            }
            let name_start = j;
            while j < len && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_') {
                j += 1;
            }
            if j > name_start {
                out.push((start..j, "variable.special"));
                i = j;
                prev_sig = b'a';
                continue;
            }
            out.push((i..i + 1, "operator"));
            i += 1;
            prev_sig = b'&';
            continue;
        }

        // 宏语句 / 宏函数 %name
        if b == b'%' {
            let start = i;
            let mut j = i + 1;
            while j < len && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_') {
                j += 1;
            }
            if j > i + 1 {
                let word = text[i + 1..j].to_ascii_lowercase();
                let name = if MACRO_STATEMENTS.contains(&word.as_str()) {
                    "preproc"
                } else {
                    "function"
                };
                out.push((start..j, name));
                i = j;
                prev_sig = b'a';
                continue;
            }
            out.push((i..i + 1, "operator"));
            i += 1;
            prev_sig = b'%';
            continue;
        }

        // 数字
        if b.is_ascii_digit() {
            let start = i;
            i += 1;
            while i < len && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                i += 1;
            }
            out.push((start..i, "number"));
            prev_sig = b'0';
            continue;
        }

        // 标识符 / 关键字
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            i += 1;
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let raw = &text[start..i];
            let word = raw.to_ascii_lowercase();
            let lower = word.as_str();
            if prev_sig == b';' && let Some((data, _)) = inline_data(text, i, lower) {
                out.push((start..i, "keyword"));
                i = data.end;
                if !data.is_empty() { out.push((data, "string")); }
                name_ctx = NameCtx::None;
                continue;
            }
            if KEYWORDS.contains(&lower) {
                out.push((start..i, "keyword"));
                name_ctx = if lower == "proc" {
                    NameCtx::ProcName
                } else if DATASET_CONTEXT.contains(&lower) {
                    NameCtx::DataName
                } else {
                    NameCtx::None
                };
            } else {
                match name_ctx {
                    NameCtx::ProcName => {
                        out.push((start..i, "function"));
                        name_ctx = NameCtx::None;
                    }
                    NameCtx::DataName => {
                        out.push((start..i, "type"));
                    }
                    NameCtx::None => {
                        // 函数调用：标识符后紧跟 '('，例如 mean(...)
                        if i < len && bytes[i] == b'(' {
                            out.push((start..i, "function"));
                        } else {
                            out.push((start..i, "variable"));
                        }
                    }
                }
            }
            prev_sig = b'a';
            continue;
        }

        // 运算符与标点
        match b {
            b';' => {
                if i + 1 >= min_end { return (out, Some(i + 1)); }
                name_ctx = NameCtx::None;
                prev_sig = b';';
            }
            b'=' | b'<' | b'>' | b'+' | b'-' | b'*' | b'/' | b'^' | b'~' | b'|' | b'@' | b'$'
            | b'!' => {
                out.push((i..i + 1, "operator"));
                prev_sig = b;
            }
            _ => {
                prev_sig = b;
            }
        }
        i += 1;
    }
    (out, None)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextEditResult {
    pub replace_range: Range<usize>,
    pub replacement: String,
    pub new_selection: Range<usize>,
}

fn floor_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn find_block_comments(text: &str) -> Vec<Range<usize>> {
    let mut ranges = comment_ranges(text);
    ranges.retain(|range| text[range.start..].starts_with("/*"));
    ranges
}

/// 返回包含定界符的完整注释范围，注解也属于注释，字符串中的标记除外。
pub fn comment_ranges(text: &str) -> Vec<Range<usize>> {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut out = Vec::new();
    let mut i = 0usize;
    let mut prev_sig = b';';

    while i < len {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b >= 0x80 {
            let ch = text[i..].chars().next().unwrap_or('\u{FFFD}');
            if ch != '\u{feff}' && !ch.is_whitespace() {
                prev_sig = b;
            }
            i += ch.len_utf8();
            continue;
        }
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            let start = i;
            i += 2;
            while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = if i + 1 < len { i + 2 } else { len };
            out.push(start..i);
            continue;
        }
        let macro_comment = b == b'%' && bytes.get(i + 1) == Some(&b'*');
        if macro_comment || (b == b'*' && prev_sig == b';') {
            let start = i;
            while i < len && bytes[i] != b';' {
                i += 1;
            }
            if i < len {
                i += 1;
            }
            out.push(start..i);
            continue;
        }
        if b == b'\'' || b == b'"' {
            let quote = b;
            i += 1;
            while i < len {
                if bytes[i] == quote {
                    if i + 1 < len && bytes[i + 1] == quote {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
            prev_sig = quote;
            continue;
        }
        // 内联数据中的引号和注释符号不影响后续 SAS 代码的注释范围。
        if prev_sig == b';' && matches!(b.to_ascii_lowercase(), b'd' | b'c' | b'l' | b'p') {
            let start = i;
            i += 1;
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            if let Some((data, _)) = inline_data(text, i, &text[start..i].to_ascii_lowercase()) {
                i = data.end;
                continue;
            }
            prev_sig = b;
            continue;
        }
        prev_sig = b;
        i += 1;
    }
    out
}

fn selected_line_bounds(text: &str, selection: Range<usize>) -> (usize, usize) {
    let sel_start = floor_char_boundary(text, selection.start.min(selection.end));
    let sel_end = floor_char_boundary(text, selection.start.max(selection.end));
    let block_start = text[..sel_start].rfind('\n').map_or(0, |p| p + 1);
    let effective_end = if sel_end > sel_start && text.as_bytes()[sel_end - 1] == b'\n' {
        sel_end - 1
    } else {
        sel_end
    };
    let line_end = text[effective_end..]
        .find('\n')
        .map_or(text.len(), |rel| effective_end + rel);
    let block_end = if line_end > block_start && text.as_bytes()[line_end - 1] == b'\r' {
        line_end - 1
    } else {
        line_end
    };
    (block_start, block_end)
}

fn is_bracket_byte(b: u8) -> bool {
    matches!(b, b'(' | b')' | b'[' | b']' | b'{' | b'}')
}

/// 在 SAS 代码中查找与当前选区或光标相邻的配对括号（支持 `()`、`[]`、`{}`）。
/// 跳过 `/* ... */`、`* ... ;`、`%* ... ;` 注释，单双引号字符串（含 `''`/`""` 转义）及内联数据块。
pub fn find_matching_bracket(
    text: &str,
    selection: Range<usize>,
) -> Option<(Range<usize>, Range<usize>)> {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let start = selection.start.min(selection.end);
    let end = selection.start.max(selection.end);
    if end > len || end - start > 1 {
        return None;
    }

    let (cand0, cand1) = if end - start == 1 {
        if !is_bracket_byte(bytes[start]) {
            return None;
        }
        (Some(start), None)
    } else {
        let right = (start < len && is_bracket_byte(bytes[start])).then_some(start);
        let left = (start > 0 && is_bracket_byte(bytes[start - 1])).then_some(start - 1);
        match (right, left) {
            (Some(r), Some(l)) => (Some(r), Some(l)),
            (Some(r), None) => (Some(r), None),
            (None, Some(l)) => (Some(l), None),
            (None, None) => return None,
        }
    };

    let mut parens = Vec::new();
    let mut brackets = Vec::new();
    let mut braces = Vec::new();
    let mut match0: Option<(Range<usize>, Range<usize>)> = None;
    let mut match1: Option<(Range<usize>, Range<usize>)> = None;

    let mut i = 0;
    let mut prev_sig = b';';

    while i < len {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b >= 0x80 {
            let ch = text[i..].chars().next().unwrap_or('\u{FFFD}');
            if ch != '\u{feff}' && !ch.is_whitespace() {
                prev_sig = b;
            }
            i += ch.len_utf8();
            continue;
        }
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = if i + 1 < len { i + 2 } else { len };
            continue;
        }
        let macro_comment = b == b'%' && bytes.get(i + 1) == Some(&b'*');
        if macro_comment || (b == b'*' && prev_sig == b';') {
            while i < len && bytes[i] != b';' {
                i += 1;
            }
            if i < len {
                i += 1;
            }
            continue;
        }
        if b == b'\'' || b == b'"' {
            let quote = b;
            i += 1;
            while i < len {
                if bytes[i] == quote {
                    if i + 1 < len && bytes[i + 1] == quote {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
            prev_sig = quote;
            continue;
        }
        if prev_sig == b';' && matches!(b.to_ascii_lowercase(), b'd' | b'c' | b'l' | b'p') {
            let word_start = i;
            i += 1;
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            if let Some((data, _)) = inline_data(text, i, &text[word_start..i].to_ascii_lowercase()) {
                i = data.end;
                continue;
            }
            prev_sig = b;
            continue;
        }

        match b {
            b'(' => parens.push(i),
            b'[' => brackets.push(i),
            b'{' => braces.push(i),
            b')' | b']' | b'}' => {
                let open_pos = match b {
                    b')' => parens.pop(),
                    b']' => brackets.pop(),
                    b'}' => braces.pop(),
                    _ => None,
                };
                if let Some(open) = open_pos {
                    let pair = (open..open + 1, i..i + 1);
                    if cand0 == Some(open) || cand0 == Some(i) {
                        match0 = Some(pair.clone());
                    }
                    if cand1 == Some(open) || cand1 == Some(i) {
                        match1 = Some(pair);
                    }
                }
            }
            _ => {}
        }
        prev_sig = b;
        i += 1;
    }

    match0.or(match1)
}

struct LineSlice<'a> {
    content: &'a str,
    eol: &'a str,
    start: usize,
    end: usize,
}

fn split_lines_preserving_eol(text: &str, block_start: usize, block_end: usize) -> Vec<LineSlice<'_>> {
    let mut lines = Vec::new();
    let mut pos = block_start;
    loop {
        let rel_nl = text[pos..block_end].find('\n');
        let line_end_raw = rel_nl.map_or(block_end, |rel| pos + rel);
        let has_cr = line_end_raw > pos && text.as_bytes()[line_end_raw - 1] == b'\r';
        let content_end = if has_cr { line_end_raw - 1 } else { line_end_raw };
        let eol = if rel_nl.is_some() {
            if has_cr { "\r\n" } else { "\n" }
        } else {
            ""
        };
        lines.push(LineSlice {
            content: &text[pos..content_end],
            eol,
            start: pos,
            end: content_end,
        });
        if rel_nl.is_some() {
            pos = line_end_raw + 1;
        } else {
            break;
        }
    }
    lines
}

fn leading_indent_len(content: &str, line_start: usize) -> usize {
    let mut i = 0usize;
    if line_start == 0 && content.starts_with('\u{feff}') {
        i += '\u{feff}'.len_utf8();
    }
    let bytes = content.as_bytes();
    while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') {
        i += 1;
    }
    i
}

fn unwrap_inline_block_comment(comment: &str) -> &str {
    let after_open = comment.strip_prefix("/*").unwrap_or(comment);
    let inner = after_open.strip_suffix("*/").unwrap_or(after_open);
    let s = inner.strip_prefix(' ').unwrap_or(inner);
    s.strip_suffix(' ').unwrap_or(s)
}

/// 注释当前行或选中的多行（使用 SAS 块注释 `/* ... */`）。
pub fn comment_lines(text: &str, selection: Range<usize>) -> Option<TextEditResult> {
    let sel_start = floor_char_boundary(text, selection.start.min(selection.end));
    let sel_end = floor_char_boundary(text, selection.start.max(selection.end));
    let collapsed = sel_start == sel_end;
    let block_comments = find_block_comments(text);
    let (block_start, block_end) = selected_line_bounds(text, sel_start..sel_end);
    let lines = split_lines_preserving_eol(text, block_start, block_end);
    let single_line = lines.len() == 1;

    let mut out = String::with_capacity(block_end - block_start + lines.len() * 6);
    let mut changed = false;
    let mut blank_caret: Option<usize> = None;
    let mut single_line_cursor: Option<usize> = None;

    for line in &lines {
        let indent_len = leading_indent_len(line.content, line.start);
        let indent = &line.content[..indent_len];
        let rest = &line.content[indent_len..];
        let body = rest.trim_end_matches([' ', '\t']);
        let trail = &rest[body.len()..];
        let body_start = line.start + indent_len;
        let body_end = body_start + body.len();

        if body.is_empty() {
            if single_line {
                out.push_str(indent);
                out.push_str("/*  */");
                changed = true;
                blank_caret = Some(block_start + indent.len() + 3);
            } else {
                out.push_str(line.content);
            }
            out.push_str(line.eol);
            continue;
        }

        let covered = block_comments
            .iter()
            .any(|c| c.start <= body_start && body_end <= c.end);
        if covered {
            out.push_str(line.content);
            if single_line && collapsed {
                single_line_cursor = Some(sel_start);
            }
            out.push_str(line.eol);
            continue;
        }

        let overlapping: Vec<&Range<usize>> = block_comments
            .iter()
            .filter(|c| c.start < body_end && c.end > body_start)
            .collect();

        if overlapping.is_empty() {
            out.push_str(indent);
            out.push_str("/* ");
            out.push_str(body);
            out.push_str(" */");
            out.push_str(trail);
            changed = true;
            if single_line && collapsed {
                let cursor = if sel_start <= body_start {
                    sel_start
                } else if sel_start <= body_end {
                    sel_start + 3
                } else {
                    sel_start + 6
                };
                single_line_cursor = Some(cursor);
            }
        } else {
            out.push_str(indent);
            let mut pos = body_start;
            let mut shift = 0usize;
            let wrap_segment = |seg_start: usize, seg_end: usize, out: &mut String, changed: &mut bool, shift: &mut usize| {
                let seg = &text[seg_start..seg_end];
                let lead_len = seg.len() - seg.trim_start_matches([' ', '\t']).len();
                let core = seg[lead_len..].trim_end_matches([' ', '\t']);
                if core.is_empty() {
                    out.push_str(seg);
                    return;
                }
                let trail_len = seg.len() - lead_len - core.len();
                let core_start = seg_start + lead_len;
                let core_end = core_start + core.len();
                out.push_str(&seg[..lead_len]);
                out.push_str("/* ");
                out.push_str(core);
                out.push_str(" */");
                out.push_str(&seg[lead_len + core.len()..]);
                debug_assert_eq!(seg.len() - lead_len - core.len(), trail_len);
                *changed = true;
                if single_line && collapsed {
                    if sel_start > core_start {
                        *shift += 3;
                    }
                    if sel_start > core_end {
                        *shift += 3;
                    }
                }
            };
            for c in overlapping {
                let seg_end = c.start.min(body_end);
                if pos < seg_end {
                    wrap_segment(pos, seg_end, &mut out, &mut changed, &mut shift);
                }
                let c_start = c.start.max(body_start);
                let c_end = c.end.min(body_end);
                if c_start < c_end {
                    out.push_str(&text[c_start..c_end]);
                }
                pos = c_end;
            }
            if pos < body_end {
                wrap_segment(pos, body_end, &mut out, &mut changed, &mut shift);
            }
            out.push_str(trail);
            if single_line && collapsed {
                single_line_cursor = Some(sel_start + shift);
            }
        }
        out.push_str(line.eol);
    }

    if !changed {
        return None;
    }

    let new_end = block_start + out.len();
    let new_selection = if let Some(caret) = blank_caret {
        let p = caret.clamp(block_start, new_end);
        p..p
    } else if single_line && collapsed {
        let p = single_line_cursor.unwrap_or(sel_start).clamp(block_start, new_end);
        p..p
    } else {
        block_start..new_end
    };

    Some(TextEditResult {
        replace_range: block_start..block_end,
        replacement: out,
        new_selection,
    })
}

/// 取消当前行、选中的多行或光标所在多行块注释的 `/* ... */` 注释。
pub fn uncomment_lines(text: &str, selection: Range<usize>) -> Option<TextEditResult> {
    let sel_start = floor_char_boundary(text, selection.start.min(selection.end));
    let sel_end = floor_char_boundary(text, selection.start.max(selection.end));
    let collapsed = sel_start == sel_end;
    let block_comments = find_block_comments(text);
    let (block_start, block_end) = selected_line_bounds(text, sel_start..sel_end);

    let sel_trim = {
        let s = &text[block_start..block_end];
        let s = if block_start == 0 {
            s.strip_prefix('\u{feff}').unwrap_or(s)
        } else {
            s
        };
        s.trim()
    };

    // 1. 优先识别真正的多行块注释（`/* ... \n ... */`）
    if let Some(c) = block_comments.iter().find(|c| {
        let raw = &text[c.start..c.end];
        if !raw.contains('\n') {
            return false;
        }
        (c.start <= sel_start && sel_end <= c.end) || sel_trim == raw
    }) {
        let raw = &text[c.start..c.end];
        let has_close = raw.ends_with("*/");
        let open_line_start = text[..c.start].rfind('\n').map_or(0, |p| p + 1);
        let open_line_end = text[c.start..]
            .find('\n')
            .map_or(text.len(), |rel| c.start + rel);
        let close_line_start = text[..c.end].rfind('\n').map_or(0, |p| p + 1);
        let close_line_end_raw = text[c.end..]
            .find('\n')
            .map_or(text.len(), |rel| c.end + rel);
        let close_line_end = if close_line_end_raw > close_line_start
            && text.as_bytes()[close_line_end_raw - 1] == b'\r'
        {
            close_line_end_raw - 1
        } else {
            close_line_end_raw
        };

        let open_prefix = &text[open_line_start..c.start];
        let after_open = &text[c.start + 2..open_line_end];
        let open_alone = open_prefix
            .trim_matches(|ch| matches!(ch, ' ' | '\t' | '\u{feff}'))
            .is_empty()
            && after_open
                .trim_matches(|ch| matches!(ch, ' ' | '\t' | '\r'))
                .is_empty();

        let close_content_end = if has_close { c.end - 2 } else { c.end };
        let close_prefix = &text[close_line_start..close_content_end];
        let close_suffix = &text[c.end..close_line_end];
        let close_alone = has_close
            && close_prefix
                .trim_matches(|ch| matches!(ch, ' ' | '\t'))
                .is_empty()
            && close_suffix
                .trim_matches(|ch| matches!(ch, ' ' | '\t'))
                .is_empty();

        let body_start = if open_alone {
            (open_line_end + 1).min(text.len())
        } else {
            c.start + 2
        };
        let body_end = if close_alone {
            close_line_start
        } else {
            close_content_end
        };

        let mut inner = if body_start <= body_end {
            &text[body_start..body_end]
        } else {
            ""
        };
        if !open_alone {
            inner = inner.strip_prefix(' ').unwrap_or(inner);
        }
        if close_alone {
            if let Some(stripped) = inner.strip_suffix('\n') {
                inner = stripped.strip_suffix('\r').unwrap_or(stripped);
            }
        } else if has_close {
            inner = inner.strip_suffix(' ').unwrap_or(inner);
        }

        let mut replacement = String::with_capacity(inner.len() + open_prefix.len() + close_suffix.len());
        if open_alone {
            if open_line_start == 0 && text.starts_with('\u{feff}') {
                replacement.push('\u{feff}');
            }
        } else {
            replacement.push_str(open_prefix);
        }
        replacement.push_str(inner);
        if !close_alone {
            replacement.push_str(close_suffix);
        }

        let new_end = open_line_start + replacement.len();
        return Some(TextEditResult {
            replace_range: open_line_start..close_line_end,
            replacement,
            new_selection: open_line_start..new_end,
        });
    }

    // 2. 逐行取消单行 `/* ... */` 注释
    let lines = split_lines_preserving_eol(text, block_start, block_end);
    let single_line = lines.len() == 1;
    let mut out = String::with_capacity(block_end - block_start);
    let mut changed = false;
    let mut single_line_cursor: Option<usize> = None;

    for line in &lines {
        let indent_len = leading_indent_len(line.content, line.start);
        let indent = &line.content[..indent_len];
        let rest = &line.content[indent_len..];
        let body = rest.trim_end_matches([' ', '\t']);
        let trail = &rest[body.len()..];
        let body_start = line.start + indent_len;
        let body_end = body_start + body.len();

        let line_comments: Vec<&Range<usize>> = block_comments
            .iter()
            .filter(|c| c.start >= body_start && c.end <= body_end)
            .collect();

        let target: Option<&Range<usize>> = if let Some(whole) = line_comments
            .iter()
            .copied()
            .find(|c| c.start == body_start && c.end == body_end)
        {
            Some(whole)
        } else if let Some(first) = line_comments
            .first()
            .copied()
            .filter(|c| c.start == body_start && c.end < body_end)
        {
            Some(first)
        } else if single_line && collapsed {
            line_comments
                .iter()
                .copied()
                .find(|c| c.start <= sel_start && sel_start <= c.end)
        } else {
            None
        };

        if let Some(c) = target {
            let raw_comment = &text[c.start..c.end];
            let unwrapped = unwrap_inline_block_comment(raw_comment);
            let after_open = raw_comment.strip_prefix("/*").unwrap_or(raw_comment);
            let inner = after_open.strip_suffix("*/").unwrap_or(after_open);
            let lead_removed = 2 + usize::from(inner.starts_with(' '));
            let prefix = &text[line.start..c.start];
            let suffix = &text[c.end..line.end];
            debug_assert_eq!(trail.len(), body_end.max(line.end) - body_end);
            out.push_str(prefix);
            out.push_str(unwrapped);
            out.push_str(suffix);
            let _ = indent;
            changed = true;

            if single_line && collapsed {
                let unwrapped_start = c.start;
                let unwrapped_end = unwrapped_start + unwrapped.len();
                let cursor = if sel_start <= c.start {
                    sel_start
                } else if sel_start >= c.end {
                    let removed = raw_comment.len().saturating_sub(unwrapped.len());
                    sel_start.saturating_sub(removed)
                } else {
                    sel_start
                        .saturating_sub(lead_removed.min(sel_start - c.start))
                        .clamp(unwrapped_start, unwrapped_end)
                };
                single_line_cursor = Some(cursor);
            }
        } else {
            out.push_str(line.content);
            if single_line && collapsed {
                single_line_cursor = Some(sel_start);
            }
        }
        out.push_str(line.eol);
    }

    if !changed {
        return None;
    }

    let new_end = block_start + out.len();
    let new_selection = if single_line && collapsed {
        let p = single_line_cursor.unwrap_or(sel_start).clamp(block_start, new_end);
        p..p
    } else {
        block_start..new_end
    };

    Some(TextEditResult {
        replace_range: block_start..block_end,
        replacement: out,
        new_selection,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply_edit(text: &str, edit: &TextEditResult) -> String {
        let mut out = String::with_capacity(text.len());
        out.push_str(&text[..edit.replace_range.start]);
        out.push_str(&edit.replacement);
        out.push_str(&text[edit.replace_range.end..]);
        out
    }

    #[test]
    fn visible_blocks_match_full_scan_across_multiline_tokens() {
        let text = format!("\u{feff}data 中文;\r\n/* {} */\r\n** @CheckNotEmpty(ds=work.a);\r\n\
            %* 说明; * 中文; x='{}'';仍在字符串中';\r\n\
            datalines4;\n{};;;;\r\nrun;\nproc means;\n/* {}@CheckNotEmpty(ds=work.b) */\nquit;\n{}",
            "前缀;\r\n".repeat(3200), "中文;\n".repeat(4600), "' %not_code;\r\n".repeat(2000),
            " ".repeat(20000), "没有分号".repeat(2300));
        let rope = Rope::from(text.as_str());
        let full = lex_sas(&text);
        assert!(full.windows(2).all(|pair| pair[0].0.end <= pair[1].0.start));
        assert!(!full.iter().any(|(r, _)| &text[r.clone()] == "%not_code"));
        let mut cache = HighlightCache::default();
        for start in (0..text.len()).step_by(3127).chain([text.len() - 17, 50, 8191, 0]) {
            let range = start..start + 9765;
            let expected: Vec<_> = full.iter().filter(|(r, _)| r.end > start && r.start < range.end).cloned().collect();
            assert_eq!(cache.visible(&rope, &range), expected);
        }
        assert!(cache.visible(&rope, &(text.len()..text.len() + 5)).is_empty());
    }

    #[test]
    fn visible_blocks_only_retain_viewport_and_reuse_prefix_after_tail_edit() {
        let mut text = "data work.a; x='中文'; run;\r\n".repeat(40000);
        let mut cache = HighlightCache::default();
        let rope = Rope::from(text.as_str());
        assert!(!cache.visible(&rope, &(0..100)).is_empty());
        assert!(cache.covered.end <= 2 * LEX_BLOCK);
        let end = text.len();
        cache.visible(&rope, &(end - 20..end));
        let count = cache.restarts.len();
        assert!(count > 100);
        cache.invalidate(end);
        assert_eq!(cache.restarts.len(), count);
        text.push_str("%tail_macro;");
        let rope = Rope::from(text.as_str());
        assert_eq!(cache.visible(&rope, &(end..text.len())), &[(end..end + 11, "function")]);
        assert!(cache.covered.start >= end - 2 * LEX_BLOCK);
        cache.invalidate(0);
        assert!(cache.restarts.is_empty());
        text.insert_str(0, "/*");
        let rope = Rope::from(text.as_str());
        assert_eq!(cache.visible(&rope, &(end..text.len())), &[(0..text.len(), "comment")]);
        cache.invalidate(0);
        assert!(cache.visible(&Rope::from(""), &(0..10)).is_empty());
    }

    #[test]
    fn comment_ranges_ignore_inline_data_until_the_right_terminator() {
        for name in ["DataLines", "CARDS", "lines", "parmcards", "datalines4", "Cards4", "LINES4", "parmcards4"] {
            let four = name.ends_with('4');
            let term = if four { ";;;;" } else { ";" };
            let extra = if four { ";\r\n;;;\r\n/* 仍在数据内 */\r\n" } else { "" };
            let data = format!("\u{feff}data x;\r\n{name} ;\r\n{extra}中文 /* 假 */ %* 假;\r\n'未闭合 \" /*\r\n");
            assert!(comment_ranges(&data).is_empty(), "{name}");
            let text = format!("{data}  {term}\r\n* 真实; run; /* 中文 */ %* 宏;");
            let comments: Vec<_> = comment_ranges(&text).into_iter().map(|r| &text[r]).collect();
            assert_eq!(comments, ["* 真实;", "/* 中文 */", "%* 宏;"], "{name}");
        }
        let ordinary = "set cards; datalines_var=2; /* 注释 */";
        assert_eq!(comment_ranges(ordinary), [ordinary.find('/').unwrap()..ordinary.len()]);
    }

    #[test]
    fn highlights_comment_annotations() {
        for src in [
            "** @CheckRowNumberConsistency(ds=work.a, with=raw.dm);",
            "/* @CheckRowNumberConsistency(ds=work.a, with=raw.dm) */",
        ] {
            let tokens = lex_sas(src);
            let pairs: Vec<(&str, &str)> = tokens
                .iter()
                .map(|(r, kind)| (&src[r.clone()], *kind))
                .collect();
            assert!(pairs.contains(&("@CheckRowNumberConsistency", "preproc")), "{src}");
            assert!(pairs.contains(&("ds", "variable.special")), "{src}");
            assert!(pairs.contains(&("with", "variable.special")), "{src}");
            assert!(pairs.contains(&("work.a", "type")), "{src}");
            assert!(pairs.contains(&("raw.dm", "type")), "{src}");
        }

        let plain = "/* 普通注释 */";
        assert_eq!(lex_sas(plain), vec![(0..plain.len(), "comment")]);

        let bom_ann = "\u{feff}** @CheckMaxLength(vars=aeterm);";
        let bom_pairs: Vec<(&str, &str)> = lex_sas(bom_ann)
            .iter()
            .map(|(r, kind)| (&bom_ann[r.clone()], *kind))
            .collect();
        assert!(bom_pairs.contains(&("@CheckMaxLength", "preproc")), "{bom_pairs:?}");

        // 同一注释内多条注解均应高亮
        for multi in [
            "** @CheckRowNumberConsistency(with=raw.dm) @CheckEnum(vars=sex, values='F, M');",
            "/*\n * @CheckRowNumberConsistency(with=raw.dm)\n * @CheckEnum(vars=sex, values='F, M')\n */",
        ] {
            let tokens = lex_sas(multi);
            let pairs: Vec<(&str, &str)> = tokens
                .iter()
                .map(|(r, kind)| (&multi[r.clone()], *kind))
                .collect();
            assert!(pairs.contains(&("@CheckRowNumberConsistency", "preproc")), "{multi}");
            assert!(pairs.contains(&("@CheckEnum", "preproc")), "{multi}");
        }
    }

    #[test]
    fn comment_and_uncomment_single_blank_and_inline_lines() {
        // 1. 单行注释与取消注释（保留缩进与光标位置）
        let src = "  data work.a;\n";
        let c = comment_lines(src, 4..4).unwrap();
        let commented = apply_edit(src, &c);
        assert_eq!(commented, "  /* data work.a; */\n");
        assert_eq!(c.new_selection, 7..7);
        let u = uncomment_lines(&commented, c.new_selection).unwrap();
        assert_eq!(apply_edit(&commented, &u), src);
        assert_eq!(u.new_selection, 4..4);

        // 2. 空行注释生成 `/*  */` 并将光标置于空格之间
        let blank = "  \n";
        let cb = comment_lines(blank, 2..2).unwrap();
        let blank_commented = apply_edit(blank, &cb);
        assert_eq!(blank_commented, "  /*  */\n");
        assert_eq!(cb.new_selection, 5..5);
        let ub = uncomment_lines(&blank_commented, cb.new_selection).unwrap();
        assert_eq!(apply_edit(&blank_commented, &ub), blank);

        // 3. 行内已有注释：`  x = 1; /* note */` 往返不嵌套
        let inline = "  x = 1; /* note */";
        let ci = comment_lines(inline, 2..2).unwrap();
        let inline_commented = apply_edit(inline, &ci);
        assert_eq!(inline_commented, "  /* x = 1; */ /* note */");
        let ui = uncomment_lines(&inline_commented, 4..4).unwrap();
        assert_eq!(apply_edit(&inline_commented, &ui), inline);

        // 4. 光标位于普通代码后的行内注释内，单独取消该注释
        let pos_in_note = inline.find("note").unwrap();
        let unote = uncomment_lines(inline, pos_in_note..pos_in_note).unwrap();
        assert_eq!(apply_edit(inline, &unote), "  x = 1; note");
    }

    #[test]
    fn comment_and_uncomment_multiline_blocks_bom_and_crlf() {
        // 1. 多行选择（含空行与末尾换行符），往返一致且跳过已注释行
        let src = "data a;\n\n  /* already */\n  set b;\nrun;\n";
        let sel_end = src.find("run;").unwrap(); // 包含 `  set b;\n` 的末尾换行
        let c = comment_lines(src, 0..sel_end).unwrap();
        let commented = apply_edit(src, &c);
        assert_eq!(
            commented,
            "/* data a; */\n\n  /* already */\n  /* set b; */\nrun;\n"
        );
        let u = uncomment_lines(&commented, c.new_selection).unwrap();
        assert_eq!(
            apply_edit(&commented, &u),
            "data a;\n\n  already\n  set b;\nrun;\n"
        );

        // 2. 再次对纯注释行执行 comment_lines 返回 None（幂等、不嵌套）
        let already = "/* line1 */\n";
        assert_eq!(comment_lines(already, 0..already.len()), None);

        // 3. 真正的多行块注释：光标在内部与全选均可取消
        let blk1 = "/*\n  line1\n  line2\n*/\nrun;";
        let cur = blk1.find("line1").unwrap();
        let u1 = uncomment_lines(blk1, cur..cur).unwrap();
        assert_eq!(apply_edit(blk1, &u1), "  line1\n  line2\nrun;");
        let u1_sel = uncomment_lines(blk1, 0..blk1.find("run;").unwrap()).unwrap();
        assert_eq!(apply_edit(blk1, &u1_sel), "  line1\n  line2\nrun;");

        let blk2 = "/* line1\nline2 */";
        let u2 = uncomment_lines(blk2, 5..5).unwrap();
        assert_eq!(apply_edit(blk2, &u2), "line1\nline2");

        // 4. UTF-8 BOM + 中文 + CRLF 保留
        let bom_crlf = "\u{feff}data 中文;\r\n  x = '好';\r\nrun;\r\n";
        let cb = comment_lines(bom_crlf, 0..bom_crlf.len()).unwrap();
        let cb_out = apply_edit(bom_crlf, &cb);
        assert_eq!(
            cb_out,
            "\u{feff}/* data 中文; */\r\n  /* x = '好'; */\r\n/* run; */\r\n"
        );
        let ub = uncomment_lines(&cb_out, cb.new_selection).unwrap();
        assert_eq!(apply_edit(&cb_out, &ub), bom_crlf);

        let bom_blk = "\u{feff}/*\r\nline1\r\nline2\r\n*/\r\n";
        let ub_blk = uncomment_lines(bom_blk, 8..8).unwrap();
        assert_eq!(apply_edit(bom_blk, &ub_blk), "\u{feff}line1\r\nline2\r\n");
    }

    #[test]
    fn find_matching_bracket_handles_nested_and_selection_modes() {
        let code = "x = coalesce(strip(put(a, best.)), 'N/A');";
        let outer_open = code.find('(').unwrap();
        let outer_close = code.rfind(')').unwrap();
        let strip_open = code.find("(put").unwrap();
        let strip_close = code.find("))").unwrap() + 1;
        let inner_open = code.find("(a").unwrap();
        let inner_close = code.find(".)").unwrap() + 1;

        // 选中单个左/右括号
        assert_eq!(
            find_matching_bracket(code, outer_open..outer_open + 1),
            Some((outer_open..outer_open + 1, outer_close..outer_close + 1))
        );
        assert_eq!(
            find_matching_bracket(code, outer_close..outer_close + 1),
            Some((outer_open..outer_open + 1, outer_close..outer_close + 1))
        );

        // 光标紧邻左括号前 / 右括号后
        assert_eq!(
            find_matching_bracket(code, inner_open..inner_open),
            Some((inner_open..inner_open + 1, inner_close..inner_close + 1))
        );
        assert_eq!(
            find_matching_bracket(code, outer_close + 1..outer_close + 1),
            Some((outer_open..outer_open + 1, outer_close..outer_close + 1))
        );
        // 连续右括号 `))` 之间优先匹配光标右侧括号
        assert_eq!(
            find_matching_bracket(code, inner_close + 1..inner_close + 1),
            Some((strip_open..strip_open + 1, strip_close..strip_close + 1))
        );
        assert_eq!(
            find_matching_bracket(code, inner_close..inner_close),
            Some((inner_open..inner_open + 1, inner_close..inner_close + 1))
        );

        // 支持 [] 与 {}
        let arr = "array x{3} a1-a3; y = x[1];";
        let brace_open = arr.find('{').unwrap();
        let brace_close = arr.find('}').unwrap();
        let sq_open = arr.find('[').unwrap();
        let sq_close = arr.find(']').unwrap();
        assert_eq!(
            find_matching_bracket(arr, brace_open..brace_open + 1),
            Some((brace_open..brace_open + 1, brace_close..brace_close + 1))
        );
        assert_eq!(
            find_matching_bracket(arr, sq_close..sq_close + 1),
            Some((sq_open..sq_open + 1, sq_close..sq_close + 1))
        );

        // 多字符选区不高亮
        assert_eq!(find_matching_bracket(code, outer_open - 2..outer_open + 1), None);

        // 未配对括号返回 None
        assert_eq!(find_matching_bracket("x = (a + b;", 4..5), None);
        assert_eq!(find_matching_bracket("x = a + b);", 9..10), None);
    }

    #[test]
    fn find_matching_bracket_ignores_sas_comments_strings_and_datalines() {
        let code = concat!(
            "/* ( */\n",
            "* ( ;\n",
            "%* ( ;\n",
            "data t;\n",
            "  y = coalesce('a''(b', \"foo(bar)\");\n",
            "  cards;\n",
            "(\n",
            ";\n",
            "run;\n",
        );
        let real_open = code.find("('a").unwrap();
        let real_close = code.find("\");").unwrap() + 1;
        assert_eq!(
            find_matching_bracket(code, real_open..real_open + 1),
            Some((real_open..real_open + 1, real_close..real_close + 1))
        );
        assert_eq!(
            find_matching_bracket(code, real_close..real_close + 1),
            Some((real_open..real_open + 1, real_close..real_close + 1))
        );

        // 光标/选区在注释、字符串或 cards 数据块中的括号上时返回 None
        for needle in ["/* (", "* (", "%* (", "a''(", "foo(", "\n(\n"] {
            let paren_pos = code.find(needle).unwrap() + needle.find('(').unwrap();
            assert_eq!(
                find_matching_bracket(code, paren_pos..paren_pos + 1),
                None,
                "unexpected match for {needle:?}"
            );
        }

        // 外层括号包裹含不平衡括号的注释/字符串时仍正确配对
        let wrapped = "x = f(/* ) */ ')', \"(\");";
        let w_open = wrapped.find('(').unwrap();
        let w_close = wrapped.rfind(')').unwrap();
        assert_eq!(
            find_matching_bracket(wrapped, w_open..w_open + 1),
            Some((w_open..w_open + 1, w_close..w_close + 1))
        );
    }
}

