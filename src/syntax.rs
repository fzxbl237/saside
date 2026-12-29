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

#[derive(Default)]
pub struct SasHighlighter {
    highlights: RefCell<Vec<(Range<usize>, &'static str)>>,
    folds: RefCell<Vec<FoldRange>>,
}

impl InputHighlighter for SasHighlighter {
    fn language(&self) -> SharedString {
        "sas".into()
    }

    fn update(
        &mut self,
        _edit: Option<InputEdit>,
        text: &Rope,
        _folding: bool,
        _window: &mut Window,
        _cx: &mut Context<EditorState>,
    ) {
        let source = text.to_string();
        *self.highlights.borrow_mut() = lex_sas(&source);
    }

    fn styles(
        &self,
        range: &Range<usize>,
        resolver: &dyn HighlightStyleResolver,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        let highlights = self.highlights.borrow();
        let mut out: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
        let mut pos = range.start;
        for (r, name) in highlights.iter() {
            if r.end <= range.start {
                continue;
            }
            if r.start >= range.end {
                break;
            }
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
        self.folds.borrow().clone()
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

fn lex_sas(text: &str) -> Vec<(Range<usize>, &'static str)> {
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
    out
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

/// 扫描文本中的全部 `/* ... */` 块注释范围（跳过字符串、`%* ... ;` 及语句首 `* ... ;`）。
fn find_block_comments(text: &str) -> Vec<Range<usize>> {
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
        if b == b'%' && i + 1 < len && bytes[i + 1] == b'*' {
            i += 2;
            while i < len && bytes[i] != b';' {
                i += 1;
            }
            if i < len {
                i += 1;
            }
            continue;
        }
        if b == b'*' && prev_sig == b';' {
            i += 1;
            while i < len && bytes[i] != b';' {
                i += 1;
            }
            if i < len {
                i += 1;
            }
            prev_sig = b';';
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
}

