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

#[cfg(test)]
mod tests {
    use super::*;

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
    }
}

