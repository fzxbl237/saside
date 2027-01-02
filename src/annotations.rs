//! SAS 注解系统（同时支持双星注释 `** @Annotation(...);` 与块注释 `/* @Annotation(...) */`）。
//!
//! 特点：
//! - 源文件完全兼容原生 SAS（支持 `** @...;` 语句注释与 `/* @... */` 块注释，裸 `@` 补全默认生成 `** @...;`）。
//! - 提交运行前仅在内存中把注解展开为紧跟对应 `DATA` / `PROC` 步结束后的校验宏调用，不修改源文件。
//! - 提供可扩展的注解注册表、语法高亮词法切分及 `CompletionProvider` 自动补全（注解名、参数名、数据集名）。

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

use lsp_types::{
    CompletionItem, CompletionItemKind, CompletionTextEdit, Documentation, Position, TextEdit,
};

pub const LOG_FILTER_BEGIN: &str = "__SASIDE_ANN_BEGIN__";
pub const LOG_FILTER_END: &str = "__SASIDE_ANN_END__";

/// ISO 8601 日期/时间部分值正则（无逗号、`%`、`&`、引号，可直接嵌入 SAS `prxparse`）。
///
/// 允许：空值、`YYYY`、`YYYY-MM`、`YYYY-MM-DD`、`YYYY-MM-DDTHH`、`YYYY-MM-DDTHH:MM`，
/// 以及任意元素替换为 `-`（但最后一个元素不能是 `-`）；月/日/时/分必须为两位数字。
pub const ISO8601_DATE_REGEX: &str = r"^(?:\d{4}|(?:\d{4}|-)-(?:0[1-9]|1[0-2])|(\d{4}|-)-(0[1-9]|1[0-2]|-)-(0[1-9]|[12]\d|3[01])(?:$|T(?:[01]\d|2[0-3])$|T(?:[01]\d|2[0-3]|-):[0-5]\d$)|(?:\d{4}|-)-(?:0[1-9]|1[0-2]|-)--T(?:(?:[01]\d|2[0-3])|(?:[01]\d|2[0-3]|-):[0-5]\d))$";

#[cfg(test)]
fn is_leap_year(year: u32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

/// Rust 端参考校验函数，与 SAS 宏 `%_saside_chk_iso8601` 规则完全一致。
#[cfg(test)]
pub fn is_valid_iso8601_date(raw: &str) -> bool {
    static RE: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(ISO8601_DATE_REGEX).unwrap());
    let s = raw.trim_end_matches(' ');
    if s.is_empty() {
        return true;
    }
    let Some(caps) = RE.captures(s) else {
        return false;
    };
    if let (Some(m), Some(d)) = (caps.get(2), caps.get(3)) {
        if m.as_str() != "-" {
            let month: u32 = m.as_str().parse().unwrap_or(0);
            let day: u32 = d.as_str().parse().unwrap_or(0);
            let year: u32 = caps
                .get(1)
                .map(|y| y.as_str())
                .filter(|y| *y != "-")
                .and_then(|y| y.parse().ok())
                .unwrap_or(2020);
            let max_day = match month {
                4 | 6 | 9 | 11 => 30,
                2 if is_leap_year(year) => 29,
                2 => 28,
                _ => 31,
            };
            if day > max_day {
                return false;
            }
        }
    }
    true
}

pub struct ParamSpec {
    pub name: &'static str,
    pub required: bool,
    pub description: &'static str,
}

pub struct AnnotationSpec {
    pub name: &'static str,
    pub summary: &'static str,
    pub detail: &'static str,
    pub default_param: &'static str,
    pub params: &'static [ParamSpec],
}

pub const CHECK_ROW_NUMBER_PARAMS: &[ParamSpec] = &[
    ParamSpec {
        name: "with",
        required: true,
        description: "对比目标数据集（必填），如 raw.dm",
    },
    ParamSpec {
        name: "ds",
        required: false,
        description: "待检查数据集（可选，默认取紧邻 DATA/PROC 步输出数据集）",
    },
];

pub const CHECK_ISO8601_PARAMS: &[ParamSpec] = &[
    ParamSpec {
        name: "vars",
        required: true,
        description: "待检测的字符型日期变量（必填，多个变量用空格分隔），如 aestdtc aeendtc",
    },
    ParamSpec {
        name: "ds",
        required: false,
        description: "待检查数据集（可选，默认取紧邻 DATA/PROC 步输出数据集）",
    },
];

pub const CHECK_REGEX_PARAMS: &[ParamSpec] = &[
    ParamSpec {
        name: "vars",
        required: true,
        description: "待检测的字符型变量（必填，多个变量用空格分隔）",
    },
    ParamSpec {
        name: "pattern",
        required: true,
        description: "正则表达式（必填，建议用单引号包裹），如 '^[A-Z]{2}\\d{4}$'",
    },
    ParamSpec {
        name: "allow_missing",
        required: false,
        description: "是否豁免空值（可选，默认 true）",
    },
    ParamSpec {
        name: "ds",
        required: false,
        description: "待检查数据集（可选，默认取紧邻 DATA/PROC 步输出数据集）",
    },
];

pub const CHECK_ENUM_PARAMS: &[ParamSpec] = &[
    ParamSpec {
        name: "vars",
        required: true,
        description: "待检测变量（必填，支持字符型与数值型，多个变量用空格分隔）",
    },
    ParamSpec {
        name: "values",
        required: true,
        description: "允许的枚举值列表（必填，用逗号或 | 分隔），如 'F, M' 或 '男|女'",
    },
    ParamSpec {
        name: "allow_missing",
        required: false,
        description: "是否豁免空值（可选，默认 true）",
    },
    ParamSpec {
        name: "ds",
        required: false,
        description: "待检查数据集（可选，默认取紧邻 DATA/PROC 步输出数据集）",
    },
];

pub const CHECK_NOT_ENUM_PARAMS: &[ParamSpec] = &[
    ParamSpec {
        name: "vars",
        required: true,
        description: "待检测变量（必填，支持字符型与数值型，多个变量用空格分隔）",
    },
    ParamSpec {
        name: "values",
        required: true,
        description: "禁止包含的枚举值列表（必填，用逗号或 | 分隔），如 'U, UNKNOWN'",
    },
    ParamSpec {
        name: "allow_missing",
        required: false,
        description: "是否豁免空值（可选，默认 true）",
    },
    ParamSpec {
        name: "ds",
        required: false,
        description: "待检查数据集（可选，默认取紧邻 DATA/PROC 步输出数据集）",
    },
];

pub const CHECK_MAX_LENGTH_PARAMS: &[ParamSpec] = &[
    ParamSpec {
        name: "vars",
        required: false,
        description: "待检测的字符型变量（可选，多个用空格分隔；省略或填 _char_/_all_ 表示检测所有字符型变量）",
    },
    ParamSpec {
        name: "max",
        required: false,
        description: "允许的最大长度（可选，默认 200）",
    },
    ParamSpec {
        name: "ds",
        required: false,
        description: "待检查数据集（可选，默认取紧邻 DATA/PROC 步输出数据集）",
    },
];

pub const CHECK_UNIQUE_KEY_PARAMS: &[ParamSpec] = &[
    ParamSpec {
        name: "by",
        required: true,
        description: "主键变量列表（必填，多个变量用空格分隔），如 usubjid visitnum",
    },
    ParamSpec {
        name: "ds",
        required: false,
        description: "待检查数据集（可选，默认取紧邻 DATA/PROC 步输出数据集）",
    },
];

pub const CHECK_NOT_EMPTY_PARAMS: &[ParamSpec] = &[
    ParamSpec {
        name: "ds",
        required: false,
        description: "待检查数据集（可选，默认取紧邻 DATA/PROC 步输出数据集）",
    },
];

pub const CHECK_NO_MISSING_PARAMS: &[ParamSpec] = &[
    ParamSpec {
        name: "vars",
        required: true,
        description: "待检测的非空变量（必填，支持字符型与数值型，多个变量用空格分隔）",
    },
    ParamSpec {
        name: "ds",
        required: false,
        description: "待检查数据集（可选，默认取紧邻 DATA/PROC 步输出数据集）",
    },
];

pub const ANNOTATION_SPECS: &[AnnotationSpec] = &[
    AnnotationSpec {
        name: "CheckRowNumberConsistency",
        summary: "检查两个数据集的观测数是否一致",
        detail: "在紧邻的 DATA/PROC 步结束后检查逻辑观测数 (NLOBS)，不一致时输出 WARNING。\n语法：** @CheckRowNumberConsistency(with=raw.dm); 或 /* @CheckRowNumberConsistency(with=raw.dm) */",
        default_param: "with",
        params: CHECK_ROW_NUMBER_PARAMS,
    },
    AnnotationSpec {
        name: "CheckIso8601Date",
        summary: "检测字符型变量是否符合 ISO 8601 日期格式",
        detail: "仅适用于字符型变量。允许空值及 YYYY/YYYY-MM/YYYY-MM-DD/YYYY-MM-DDTHH/YYYY-MM-DDTHH:MM（任意元素可替换为 -，但末尾元素不能为 -，月/日/时/分须为两位数）。\n语法：** @CheckIso8601Date(vars=aestdtc); 或 /* @CheckIso8601Date(ds=work.ae, vars=aestdtc aeendtc) */",
        default_param: "vars",
        params: CHECK_ISO8601_PARAMS,
    },
    AnnotationSpec {
        name: "CheckRegex",
        summary: "检测字符型变量是否匹配正则表达式",
        detail: "仅适用于字符型变量，默认豁免空值（可设 allow_missing=false）。\n语法：** @CheckRegex(vars=usubjid, pattern='^[A-Z]{2}-\\d{4}$');",
        default_param: "vars",
        params: CHECK_REGEX_PARAMS,
    },
    AnnotationSpec {
        name: "CheckEnum",
        summary: "检测变量取值是否必须在指定枚举值之中",
        detail: "支持字符型与数值型变量，默认豁免空值（可设 allow_missing=false）。\n语法：** @CheckEnum(vars=sex, values='F, M'); 或 ** @CheckEnum(vars=sex, values='男|女');",
        default_param: "vars",
        params: CHECK_ENUM_PARAMS,
    },
    AnnotationSpec {
        name: "CheckNotEnum",
        summary: "检测变量取值不能包含指定枚举值",
        detail: "支持字符型与数值型变量，默认豁免空值（可设 allow_missing=false）。\n语法：** @CheckNotEnum(vars=flag, values='U, UNKNOWN');",
        default_param: "vars",
        params: CHECK_NOT_ENUM_PARAMS,
    },
    AnnotationSpec {
        name: "CheckMaxLength",
        summary: "检测字符型变量长度是否超过指定长度（默认 200）",
        detail: "仅适用于字符型变量，使用 lengthn() 检测实际字节长度。省略 vars 时检测数据集内全部字符型变量。\n语法：** @CheckMaxLength(); 或 ** @CheckMaxLength(vars=aeterm, max=200);",
        default_param: "vars",
        params: CHECK_MAX_LENGTH_PARAMS,
    },
    AnnotationSpec {
        name: "CheckUniqueKey",
        summary: "检查数据集主键组合是否唯一（无重复记录）",
        detail: "通过 PROC SQL GROUP BY 检查指定主键变量组合是否存在重复记录，存在重复时输出 WARNING。\n语法：** @CheckUniqueKey(by=usubjid visitnum); 或 /* @CheckUniqueKey(ds=work.vs, by=usubjid visitnum) */",
        default_param: "by",
        params: CHECK_UNIQUE_KEY_PARAMS,
    },
    AnnotationSpec {
        name: "CheckNotEmpty",
        summary: "检查数据集是否非空（观测数 > 0）",
        detail: "检查数据集逻辑观测数 (NLOBS)，视图自动回退至 SQL COUNT(*)。观测数为 0 时输出 WARNING。\n语法：** @CheckNotEmpty(); 或 ** @CheckNotEmpty(ds=work.dm);",
        default_param: "ds",
        params: CHECK_NOT_EMPTY_PARAMS,
    },
    AnnotationSpec {
        name: "CheckNoMissing",
        summary: "检查关键变量是否存在缺失值",
        detail: "支持字符型与数值型变量（含 .A-.Z 特殊缺失值），存在缺失时输出 WARNING 及首次出现行号。\n语法：** @CheckNoMissing(vars=usubjid trt01p);",
        default_param: "vars",
        params: CHECK_NO_MISSING_PARAMS,
    },
];

pub fn find_spec(name: &str) -> Option<&'static AnnotationSpec> {
    ANNOTATION_SPECS
        .iter()
        .find(|s| s.name.eq_ignore_ascii_case(name))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedAnnotation {
    pub name: String,
    pub args: Vec<(String, String)>,
    pub line: usize,
    pub span: Range<usize>,
}

impl ParsedAnnotation {
    pub fn arg(&self, key: &str) -> Option<&str> {
        self.args
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v.as_str())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AnnotationDiagnostic {
    pub line: usize,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExpandedCode {
    pub code: String,
    pub annotation_count: usize,
    pub diagnostics: Vec<AnnotationDiagnostic>,
}

fn comment_inner_bounds(comment: &str) -> Option<(usize, usize)> {
    if comment.starts_with("**") {
        let end = if comment.ends_with(';') && comment.len() >= 3 {
            comment.len() - 1
        } else {
            comment.len()
        };
        Some((2, end))
    } else if comment.starts_with("/*") {
        let end = if comment.ends_with("*/") && comment.len() >= 4 {
            comment.len() - 2
        } else {
            comment.len()
        };
        Some((2, end))
    } else {
        None
    }
}

/// 解析注释载体中的**所有** `@Name` 或 `@Name(k=v, ...)` 注解（支持单条或多条，以及多行注释内的 `*` 行首装饰）。
/// 返回每条注解的 `(name, args, inner_annotation_span_within_comment)`；若注释夹杂普通正文则返回空 `Vec`。
pub fn parse_comment_annotations(
    comment: &str,
) -> Vec<(String, Vec<(String, String)>, Range<usize>)> {
    let Some((inner_start, inner_end)) = comment_inner_bounds(comment) else {
        return Vec::new();
    };
    if inner_start >= inner_end {
        return Vec::new();
    }
    let is_block = comment.starts_with("/*");
    let inner = &comment[inner_start..inner_end];
    let bytes = inner.as_bytes();
    let mut i = 0usize;
    let mut results = Vec::new();
    let mut saw_newline = false;

    loop {
        // 跳过空白（块注释多行写法还跳过新行开头的装饰性 `*`）。
        while i < bytes.len() {
            let b = bytes[i];
            if b == b'\n' {
                saw_newline = true;
                i += 1;
            } else if b.is_ascii_whitespace() {
                i += 1;
            } else if is_block && saw_newline && b == b'*' {
                while i < bytes.len() && bytes[i] == b'*' {
                    i += 1;
                }
                saw_newline = false;
            } else {
                break;
            }
        }
        if i >= bytes.len() {
            break;
        }
        if bytes[i] != b'@' {
            // 夹杂普通说明文字，整条注释不视为注解载体。
            return Vec::new();
        }
        let at_rel = i;
        i += 1;
        let name_start = i;
        while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
            i += 1;
        }
        if i == name_start {
            return Vec::new();
        }
        let name = inner[name_start..i].to_string();
        let mut end_rel = i;
        let mut args = Vec::new();

        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i < bytes.len() && bytes[i] == b'(' {
            i += 1;
            let args_start = i;
            let mut depth = 1usize;
            let mut quote: Option<u8> = None;
            let mut close_pos = None;
            while i < bytes.len() {
                let b = bytes[i];
                if let Some(q) = quote {
                    if b == q {
                        if i + 1 < bytes.len() && bytes[i + 1] == q {
                            i += 2;
                            continue;
                        }
                        quote = None;
                    }
                } else if b == b'\'' || b == b'"' {
                    quote = Some(b);
                } else if b == b'(' {
                    depth += 1;
                } else if b == b')' {
                    depth -= 1;
                    if depth == 0 {
                        close_pos = Some(i);
                        break;
                    }
                }
                i += 1;
            }
            let Some(close) = close_pos else {
                return Vec::new();
            };
            args = parse_annotation_args(&inner[args_start..close]);
            end_rel = close + 1;
            i = end_rel;
        }
        saw_newline = false;
        results.push((name, args, (inner_start + at_rel)..(inner_start + end_rel)));
    }

    results
}

fn parse_annotation_args(raw: &str) -> Vec<(String, String)> {
    let mut args = Vec::new();
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut quote: Option<u8> = None;
    let bytes = raw.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == q {
                if i + 1 < bytes.len() && bytes[i + 1] == q {
                    i += 2;
                    continue;
                }
                quote = None;
            }
        } else if b == b'\'' || b == b'"' {
            quote = Some(b);
        } else if b == b',' {
            parts.push(&raw[start..i]);
            start = i + 1;
        }
        i += 1;
    }
    if start <= raw.len() {
        parts.push(&raw[start..]);
    }
    for part in parts {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some((k, v)) = trimmed.split_once('=') {
            let key = k.trim();
            let v_trim = v.trim();
            let val: String = if v_trim.starts_with('"') && v_trim.ends_with('"') && v_trim.len() >= 2 {
                v_trim[1..v_trim.len() - 1].replace("\"\"", "\"")
            } else if v_trim.starts_with('\'') && v_trim.ends_with('\'') && v_trim.len() >= 2 {
                v_trim[1..v_trim.len() - 1].replace("''", "'")
            } else {
                v_trim.to_string()
            };
            if !key.is_empty() && !val.is_empty() {
                args.push((key.to_string(), val));
            }
        }
    }
    args
}

/// 解析枚举值列表：优先按 `|` 分隔，其次 `,`，最后按空白分隔。
pub fn parse_enum_values(raw: &str) -> Vec<String> {
    let sep_split = if raw.contains('|') {
        raw.split('|')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
    } else if raw.contains(',') {
        raw.split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
    } else {
        raw.split_whitespace()
            .map(|s| s.to_string())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
    };
    sep_split
}

fn parse_bool_arg(raw: Option<&str>, default: bool) -> Result<bool, String> {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(default);
    };
    match s.to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "y" => Ok(true),
        "false" | "0" | "no" | "n" => Ok(false),
        other => Err(format!("allow_missing 参数值无效: {other}（请使用 true 或 false）")),
    }
}

fn sas_single_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

fn parse_var_list(raw: &str) -> Option<Vec<String>> {
    let vars: Vec<String> = raw
        .split(|c: char| c.is_ascii_whitespace() || c == ',')
        .filter(|v| {
            !v.is_empty()
                && v.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'&' | b'.'))
        })
        .map(str::to_string)
        .collect();
    (!vars.is_empty()).then_some(vars)
}

fn parse_vars_arg(ann: &ParsedAnnotation) -> Option<Vec<String>> {
    let raw_vars = ann
        .arg("vars")
        .or_else(|| ann.arg("var"))
        .map(str::trim)
        .unwrap_or("");
    parse_var_list(raw_vars)
}

/// 为 `src/syntax.rs` 切分注释载体注解内部的高亮 token（支持同一注释内多条注解）。
pub fn lex_comment_annotation_tokens(
    text: &str,
    comment_span: Range<usize>,
) -> Option<Vec<(Range<usize>, &'static str)>> {
    let comment = text.get(comment_span.clone())?;
    let anns = parse_comment_annotations(comment);
    if anns.is_empty() {
        return None;
    }
    let bytes = text.as_bytes();
    let mut tokens = Vec::new();
    let mut cursor = comment_span.start;

    for (_name, _args, rel_span) in anns {
        let abs_start = comment_span.start + rel_span.start;
        let abs_end = comment_span.start + rel_span.end;
        if abs_start > cursor {
            tokens.push((cursor..abs_start, "comment"));
        }

        let mut i = abs_start;
        // @AnnotationName
        let mut j = i + 1;
        while j < abs_end && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_') {
            j += 1;
        }
        tokens.push((i..j, "preproc"));
        i = j;

        // 括号与参数列表
        let mut expect_value = false;
        while i < abs_end {
            let b = bytes[i];
            if b.is_ascii_whitespace() {
                i += 1;
                continue;
            }
            if b == b'(' || b == b')' || b == b',' || b == b'=' {
                tokens.push((i..i + 1, "operator"));
                if b == b'=' {
                    expect_value = true;
                } else if b == b',' || b == b')' {
                    expect_value = false;
                }
                i += 1;
                continue;
            }
            if b == b'\'' || b == b'"' {
                let q = b;
                let s = i;
                i += 1;
                while i < abs_end {
                    if bytes[i] == q {
                        if i + 1 < abs_end && bytes[i + 1] == q {
                            i += 2;
                            continue;
                        }
                        i += 1;
                        break;
                    }
                    i += 1;
                }
                tokens.push((s..i, "string"));
                continue;
            }
            let s = i;
            while i < abs_end
                && !bytes[i].is_ascii_whitespace()
                && !matches!(bytes[i], b'(' | b')' | b',' | b'=')
            {
                i += 1;
            }
            if i > s {
                tokens.push((s..i, if expect_value { "type" } else { "variable.special" }));
            } else {
                i += text[i..].chars().next().map_or(1, char::len_utf8);
            }
        }
        cursor = abs_end;
    }

    if cursor < comment_span.end {
        tokens.push((cursor..comment_span.end, "comment"));
    }
    Some(tokens)
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum TokKind {
    Word,
    String,
    Comment,
    Punct,
}

#[derive(Clone, Debug)]
struct Tok {
    kind: TokKind,
    span: Range<usize>,
}

fn tokenize_sas(code: &str) -> Vec<Tok> {
    let bytes = code.as_bytes();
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
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            let start = i;
            i += 2;
            while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = if i + 1 < len { i + 2 } else { len };
            out.push(Tok {
                kind: TokKind::Comment,
                span: start..i,
            });
            continue;
        }
        if b == b'%' && i + 1 < len && bytes[i + 1] == b'*' {
            let start = i;
            i += 2;
            while i < len && bytes[i] != b';' {
                i += 1;
            }
            if i < len {
                i += 1;
            }
            out.push(Tok {
                kind: TokKind::Comment,
                span: start..i,
            });
            continue;
        }
        if b == b'*' && prev_sig == b';' {
            let start = i;
            i += 1;
            while i < len && bytes[i] != b';' {
                i += 1;
            }
            if i < len {
                i += 1;
            }
            out.push(Tok {
                kind: TokKind::Comment,
                span: start..i,
            });
            prev_sig = b';';
            continue;
        }
        if b == b'\'' || b == b'"' {
            let q = b;
            let start = i;
            i += 1;
            while i < len {
                if bytes[i] == q {
                    if i + 1 < len && bytes[i + 1] == q {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
            out.push(Tok {
                kind: TokKind::String,
                span: start..i,
            });
            prev_sig = q;
            continue;
        }
        if b.is_ascii_alphanumeric() || matches!(b, b'_' | b'&' | b'.' | b'%') {
            let start = i;
            i += 1;
            while i < len
                && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b'_' | b'&' | b'.'))
            {
                i += 1;
            }
            let word = &code[start..i];
            out.push(Tok {
                kind: TokKind::Word,
                span: start..i,
            });
            // 与高亮和补全使用相同的内联数据边界，不在数据中识别注解或数据集名。
            if prev_sig == b';'
                && let Some((data, _)) = crate::syntax::inline_data(code, i, &word.to_ascii_lowercase())
            {
                out.push(Tok { kind: TokKind::Punct, span: data.start - 1..data.start });
                i = data.end;
                continue;
            }
            prev_sig = b'a';
            continue;
        }
        let ch_len = if b < 0x80 {
            1
        } else {
            let ch = code[i..].chars().next().unwrap_or('\u{FFFD}');
            if ch == '\u{feff}' || ch.is_whitespace() {
                i += ch.len_utf8();
                continue;
            }
            ch.len_utf8()
        };
        out.push(Tok {
            kind: TokKind::Punct,
            span: i..i + ch_len,
        });
        prev_sig = b;
        i += ch_len;
    }
    out
}

fn floor_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn line_number_at(text: &str, byte_offset: usize) -> usize {
    let end = byte_offset.min(text.len());
    text.as_bytes()[..end].iter().filter(|&&b| b == b'\n').count() + 1
}

/// F3 选区运行时，自动向前吸附紧邻在选区之前的注释注解（中间仅允许空白与注释）。
pub fn prepend_adjacent_annotations(full: &str, selection_start: usize, selected: &str) -> String {
    let end = floor_char_boundary(full, selection_start);
    if end == 0 {
        return selected.to_string();
    }
    let before = &full[..end];
    let toks = tokenize_sas(before);
    let mut kept_comments: Vec<&str> = Vec::new();
    for tok in toks.iter().rev() {
        if tok.kind != TokKind::Comment {
            break;
        }
        let raw = &full[tok.span.clone()];
        if !parse_comment_annotations(raw).is_empty() {
            kept_comments.push(raw);
        }
    }
    if kept_comments.is_empty() {
        return selected.to_string();
    }
    kept_comments.reverse();
    let mut out = String::new();
    for c in kept_comments {
        out.push_str(c);
        out.push('\n');
    }
    out.push_str(selected);
    out
}

fn is_valid_ds_token(s: &str) -> bool {
    let trimmed = s.trim();
    !trimmed.is_empty()
        && !trimmed.eq_ignore_ascii_case("_null_")
        && !trimmed.starts_with('/')
        && !trimmed.starts_with(';')
        && (trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'&'))
            && trimmed
                .bytes()
                .next()
                .is_some_and(|b| b.is_ascii_alphabetic() || matches!(b, b'_' | b'&')))
}

struct Statement<'a> {
    toks: Vec<&'a Tok>,
    end_byte: usize,
}

fn split_statements<'a>(toks: &'a [Tok], code: &str) -> Vec<Statement<'a>> {
    let mut stmts = Vec::new();
    let mut cur = Vec::new();
    for tok in toks {
        if tok.kind == TokKind::Punct && &code[tok.span.clone()] == ";" {
            if !cur.is_empty() {
                stmts.push(Statement {
                    toks: cur,
                    end_byte: tok.span.end,
                });
                cur = Vec::new();
            }
        } else {
            cur.push(tok);
        }
    }
    if !cur.is_empty() {
        let end_byte = cur.last().map_or(0, |t| t.span.end);
        stmts.push(Statement { toks: cur, end_byte });
    }
    stmts
}

fn non_comment_toks<'a>(stmt: &Statement<'a>) -> Vec<&'a Tok> {
    stmt.toks
        .iter()
        .copied()
        .filter(|t| t.kind != TokKind::Comment)
        .collect()
}

fn tok_text<'a>(tok: &Tok, code: &'a str) -> &'a str {
    &code[tok.span.clone()]
}

fn find_option_ds(toks: &[&Tok], code: &str, opt_name: &str) -> Option<String> {
    let mut i = 0usize;
    let mut paren_depth = 0usize;
    while i + 2 < toks.len() {
        let t = tok_text(toks[i], code);
        if t == "(" {
            paren_depth += 1;
            i += 1;
            continue;
        }
        if t == ")" {
            paren_depth = paren_depth.saturating_sub(1);
            i += 1;
            continue;
        }
        if paren_depth == 0
            && toks[i].kind == TokKind::Word
            && t.eq_ignore_ascii_case(opt_name)
            && tok_text(toks[i + 1], code) == "="
            && toks[i + 2].kind == TokKind::Word
        {
            let val = tok_text(toks[i + 2], code);
            if is_valid_ds_token(val) {
                return Some(val.to_string());
            }
        }
        i += 1;
    }
    None
}

fn infer_data_step_ds(header: &[&Tok], code: &str) -> Option<String> {
    let mut i = 1usize; // skip "data"
    while i < header.len() {
        let t = tok_text(header[i], code);
        if t == "/" {
            break;
        }
        if t == "(" {
            let mut depth = 1usize;
            i += 1;
            while i < header.len() && depth > 0 {
                let p = tok_text(header[i], code);
                if p == "(" {
                    depth += 1;
                } else if p == ")" {
                    depth -= 1;
                }
                i += 1;
            }
            continue;
        }
        if header[i].kind == TokKind::Word {
            let lower = t.to_ascii_lowercase();
            if matches!(lower.as_str(), "view" | "pgm") {
                if i + 2 < header.len() && tok_text(header[i + 1], code) == "=" {
                    let val = tok_text(header[i + 2], code);
                    if is_valid_ds_token(val) {
                        return Some(val.to_string());
                    }
                    i += 3;
                    continue;
                }
            }
            if lower == "_null_" {
                return None;
            }
            if is_valid_ds_token(t) {
                return Some(t.to_string());
            }
        }
        i += 1;
    }
    None
}

fn is_step_start(nct: &[&Tok], code: &str) -> Option<(bool, String)> {
    let first = nct.first()?;
    if first.kind != TokKind::Word {
        return None;
    }
    let kw = tok_text(first, code).to_ascii_lowercase();
    if kw == "data" {
        // 排除 `data = ...` 赋值语句（若出现）
        if nct.get(1).is_some_and(|t| tok_text(t, code) == "=") {
            return None;
        }
        Some((true, String::new()))
    } else if kw == "proc" {
        let pname = nct
            .get(1)
            .filter(|t| t.kind == TokKind::Word)
            .map(|t| tok_text(t, code).to_ascii_lowercase())
            .unwrap_or_default();
        Some((false, pname))
    } else {
        None
    }
}

fn is_step_end(nct: &[&Tok], code: &str, proc_name: &str) -> bool {
    let Some(first) = nct.first() else {
        return false;
    };
    if first.kind != TokKind::Word {
        return false;
    }
    let kw = tok_text(first, code).to_ascii_lowercase();
    if kw == "quit" {
        return true;
    }
    if kw == "run" {
        let needs_quit = matches!(proc_name, "sql" | "datasets" | "iml" | "optmodel");
        if !needs_quit {
            return true;
        }
    }
    false
}

fn infer_step_output_ds(
    is_data: bool,
    proc_name: &str,
    step_stmts: &[&[&Tok]],
    code: &str,
) -> Option<String> {
    let header = step_stmts.first()?;
    if is_data {
        return infer_data_step_ds(header, code);
    }
    if proc_name == "sql" {
        let mut last = None;
        for st in &step_stmts[1..] {
            if st.len() >= 3
                && st[0].kind == TokKind::Word
                && tok_text(st[0], code).eq_ignore_ascii_case("create")
                && st[1].kind == TokKind::Word
                && matches!(
                    tok_text(st[1], code).to_ascii_lowercase().as_str(),
                    "table" | "view"
                )
                && st[2].kind == TokKind::Word
            {
                let ds = tok_text(st[2], code);
                if is_valid_ds_token(ds) {
                    last = Some(ds.to_string());
                }
            }
        }
        return last;
    }
    // 优先检查 PROC 头部的 out=
    if let Some(ds) = find_option_ds(header, code, "out") {
        return Some(ds);
    }
    // 检查步骤体内的 output out= / tables ... / out=
    for st in &step_stmts[1..] {
        if let Some(first) = st.first() {
            let kw = tok_text(first, code).to_ascii_lowercase();
            if kw == "output" || kw == "tables" || kw == "table" {
                if let Some(ds) = find_option_ds(st, code, "out") {
                    return Some(ds);
                }
            }
        }
    }
    // PROC SORT 无 out= 时为原地排序，回退至 data=
    if proc_name == "sort" {
        if let Some(ds) = find_option_ds(header, code, "data") {
            return Some(ds);
        }
    }
    None
}

fn check_macro_definition() -> &'static str {
    concat!(
        "\n/* __SASIDE_ANN_BEGIN__ */\n",
        "%macro _saside_chk_nobs(ds=, with=, line=);\n",
        "    %local _d1 _d2 _n1 _n2 _rc _ok1 _ok2 _oldnotes;\n",
        "    %let _ok1 = 0;\n",
        "    %let _ok2 = 0;\n",
        "    %let _oldnotes = %sysfunc(getoption(notes));\n",
        "    %let _d1 = %sysfunc(open(&ds, i));\n",
        "    %if &_d1 > 0 %then %do;\n",
        "        %let _n1 = %sysfunc(attrn(&_d1, nlobs));\n",
        "        %let _rc = %sysfunc(close(&_d1));\n",
        "        %let _ok1 = 1;\n",
        "        %if &_n1 < 0 %then %do;\n",
        "            options nonotes;\n",
        "            proc sql noprint;\n",
        "                select count(*) into :_n1 trimmed from &ds;\n",
        "            quit;\n",
        "            options &_oldnotes;\n",
        "        %end;\n",
        "    %end;\n",
        "    %let _d2 = %sysfunc(open(&with, i));\n",
        "    %if &_d2 > 0 %then %do;\n",
        "        %let _n2 = %sysfunc(attrn(&_d2, nlobs));\n",
        "        %let _rc = %sysfunc(close(&_d2));\n",
        "        %let _ok2 = 1;\n",
        "        %if &_n2 < 0 %then %do;\n",
        "            options nonotes;\n",
        "            proc sql noprint;\n",
        "                select count(*) into :_n2 trimmed from &with;\n",
        "            quit;\n",
        "            options &_oldnotes;\n",
        "        %end;\n",
        "    %end;\n",
        "    %if &_ok1 = 0 %then %do;\n",
        "        %put WARNING: [SASIDE @CheckRowNumberConsistency] 第 &line 行: 无法打开数据集 &ds;\n",
        "    %end;\n",
        "    %else %if &_ok2 = 0 %then %do;\n",
        "        %put WARNING: [SASIDE @CheckRowNumberConsistency] 第 &line 行: 无法打开对比数据集 &with;\n",
        "    %end;\n",
        "    %else %if &_n1 ne &_n2 %then %do;\n",
        "        %put WARNING: [SASIDE @CheckRowNumberConsistency] 第 &line 行: 数据集 &ds (&_n1 条观测) 与 &with (&_n2 条观测) 观测数不一致！;\n",
        "    %end;\n",
        "    %else %do;\n",
        "        %put NOTE: [SASIDE @CheckRowNumberConsistency] 第 &line 行: 数据集 &ds 与 &with 观测数一致 (&_n1 条观测)。;\n",
        "    %end;\n",
        "%mend _saside_chk_nobs;\n",
        "/* __SASIDE_ANN_END__ */\n",
    )
}

fn iso8601_macro_definition() -> String {
    format!(
        concat!(
            "\n/* __SASIDE_ANN_BEGIN__ */\n",
            "%macro _saside_chk_iso8601(ds=, vars=, line=);\n",
            "    %local _d _v _vnum _vtype _vcnt _i _k _keep _oldnotes _cnt _bad _row _ex;\n",
            "    %let _vcnt = 0;\n",
            "    %let _keep = ;\n",
            "    %let _d = %sysfunc(open(&ds, i));\n",
            "    %if &_d = 0 %then %do;\n",
            "        %put WARNING: [SASIDE @CheckIso8601Date] 第 &line 行: 无法打开数据集 &ds;\n",
            "        %return;\n",
            "    %end;\n",
            "    %let _i = 1;\n",
            "    %do %while(%qscan(&vars, &_i, %str( )) ne );\n",
            "        %let _v = %qscan(&vars, &_i, %str( ));\n",
            "        %let _vnum = %sysfunc(varnum(&_d, &_v));\n",
            "        %if &_vnum = 0 %then %do;\n",
            "            %put WARNING: [SASIDE @CheckIso8601Date] 第 &line 行: 数据集 &ds 中不存在变量 &_v;\n",
            "        %end;\n",
            "        %else %do;\n",
            "            %let _vtype = %sysfunc(vartype(&_d, &_vnum));\n",
            "            %if &_vtype ne C %then %do;\n",
            "                %put WARNING: [SASIDE @CheckIso8601Date] 第 &line 行: 变量 &ds..&_v 不是字符型（@CheckIso8601Date 仅适用于字符型变量）;\n",
            "            %end;\n",
            "            %else %do;\n",
            "                %let _vcnt = %eval(&_vcnt + 1);\n",
            "                %local _v&_vcnt _bad&_vcnt _row&_vcnt _ex&_vcnt;\n",
            "                %let _v&_vcnt = &_v;\n",
            "                %let _bad&_vcnt = 0;\n",
            "                %let _row&_vcnt = ;\n",
            "                %let _ex&_vcnt = ;\n",
            "                %let _keep = &_keep &_v;\n",
            "            %end;\n",
            "        %end;\n",
            "        %let _i = %eval(&_i + 1);\n",
            "    %end;\n",
            "    %let _d = %sysfunc(close(&_d));\n",
            "    %if &_vcnt = 0 %then %return;\n",
            "    %let _oldnotes = %sysfunc(getoption(notes));\n",
            "    options nonotes;\n",
            "    data _null_;\n",
            "        length _saside_v $2000 _saside_y $4 _saside_m $2 _saside_d $2\n",
            "            %do _k = 1 %to &_vcnt; _saside_ex&_k $64 %end;\n",
            "            ;\n",
            "        retain _saside_rx %do _k = 1 %to &_vcnt; _saside_bad&_k _saside_row&_k _saside_ex&_k %end; ;\n",
            "        if _n_ = 1 then do;\n",
            "            _saside_rx = prxparse('/{regex}/');\n",
            "            %do _k = 1 %to &_vcnt;\n",
            "                _saside_bad&_k = 0;\n",
            "                _saside_row&_k = 0;\n",
            "                _saside_ex&_k = '';\n",
            "            %end;\n",
            "        end;\n",
            "        set &ds(keep=&_keep) end=_saside_eof;\n",
            "        %do _k = 1 %to &_vcnt;\n",
            "            _saside_v = trimn(&&_v&_k);\n",
            "            _saside_ok = 1;\n",
            "            if trimn(&&_v&_k) ne '' then do;\n",
            "                if prxmatch(_saside_rx, trimn(&&_v&_k)) = 0 then _saside_ok = 0;\n",
            "                else do;\n",
            "                    _saside_y = prxposn(_saside_rx, 1, trimn(&&_v&_k));\n",
            "                    _saside_m = prxposn(_saside_rx, 2, trimn(&&_v&_k));\n",
            "                    _saside_d = prxposn(_saside_rx, 3, trimn(&&_v&_k));\n",
            "                    if _saside_m ne '' and _saside_m ne '-' and _saside_d ne '' then do;\n",
            "                        _saside_mn = input(_saside_m, 2.);\n",
            "                        _saside_dn = input(_saside_d, 2.);\n",
            "                        _saside_yn = ifn(_saside_y = '-', 2020, input(_saside_y, 4.));\n",
            "                        select (_saside_mn);\n",
            "                            when (4, 6, 9, 11) _saside_maxd = 30;\n",
            "                            when (2) _saside_maxd = ifn((mod(_saside_yn, 4) = 0 and mod(_saside_yn, 100) ne 0) or mod(_saside_yn, 400) = 0, 29, 28);\n",
            "                            otherwise _saside_maxd = 31;\n",
            "                        end;\n",
            "                        if _saside_dn > _saside_maxd then _saside_ok = 0;\n",
            "                    end;\n",
            "                end;\n",
            "            end;\n",
            "            if _saside_ok = 0 then do;\n",
            "                _saside_bad&_k + 1;\n",
            "                if _saside_bad&_k = 1 then do;\n",
            "                    _saside_row&_k = _n_;\n",
            "                    _saside_ex&_k = substr(_saside_v, 1, min(length(_saside_v), 64));\n",
            "                end;\n",
            "            end;\n",
            "        %end;\n",
            "        if _saside_eof then do;\n",
            "            %do _k = 1 %to &_vcnt;\n",
            "                call symputx(\"_bad&_k\", _saside_bad&_k, 'L');\n",
            "                call symputx(\"_row&_k\", _saside_row&_k, 'L');\n",
            "                call symputx(\"_ex&_k\", _saside_ex&_k, 'L');\n",
            "            %end;\n",
            "        end;\n",
            "    run;\n",
            "    options &_oldnotes;\n",
            "    %do _k = 1 %to &_vcnt;\n",
            "        %if &&_bad&_k > 0 %then %do;\n",
            "            %put WARNING: [SASIDE @CheckIso8601Date] 第 &line 行: 变量 &ds..&&_v&_k 有 &&_bad&_k 条记录不符合 ISO 8601 日期格式（如第 &&_row&_k 行: \"%superq(_ex&_k)\"）！;\n",
            "        %end;\n",
            "        %else %do;\n",
            "            %put NOTE: [SASIDE @CheckIso8601Date] 第 &line 行: 变量 &ds..&&_v&_k 全部符合 ISO 8601 日期格式。;\n",
            "        %end;\n",
            "    %end;\n",
            "%mend _saside_chk_iso8601;\n",
            "/* __SASIDE_ANN_END__ */\n",
        ),
        regex = ISO8601_DATE_REGEX,
    )
}

fn regex_macro_definition() -> &'static str {
    concat!(
        "\n/* __SASIDE_ANN_BEGIN__ */\n",
        "%macro _saside_chk_regex(ds=, vars=, allow_missing=1, line=);\n",
        "    %local _d _v _vnum _vtype _vcnt _i _k _keep _oldnotes _rx_err;\n",
        "    %let _vcnt = 0;\n",
        "    %let _keep = ;\n",
        "    %let _rx_err = 0;\n",
        "    %let _d = %sysfunc(open(&ds, i));\n",
        "    %if &_d = 0 %then %do;\n",
        "        %put WARNING: [SASIDE @CheckRegex] 第 &line 行: 无法打开数据集 &ds;\n",
        "        %return;\n",
        "    %end;\n",
        "    %let _i = 1;\n",
        "    %do %while(%qscan(&vars, &_i, %str( )) ne );\n",
        "        %let _v = %qscan(&vars, &_i, %str( ));\n",
        "        %let _vnum = %sysfunc(varnum(&_d, &_v));\n",
        "        %if &_vnum = 0 %then %do;\n",
        "            %put WARNING: [SASIDE @CheckRegex] 第 &line 行: 数据集 &ds 中不存在变量 &_v;\n",
        "        %end;\n",
        "        %else %do;\n",
        "            %let _vtype = %sysfunc(vartype(&_d, &_vnum));\n",
        "            %if &_vtype ne C %then %do;\n",
        "                %put WARNING: [SASIDE @CheckRegex] 第 &line 行: 变量 &ds..&_v 不是字符型（@CheckRegex 仅适用于字符型变量）;\n",
        "            %end;\n",
        "            %else %do;\n",
        "                %let _vcnt = %eval(&_vcnt + 1);\n",
        "                %local _v&_vcnt _bad&_vcnt _row&_vcnt _ex&_vcnt;\n",
        "                %let _v&_vcnt = &_v;\n",
        "                %let _bad&_vcnt = 0;\n",
        "                %let _row&_vcnt = ;\n",
        "                %let _ex&_vcnt = ;\n",
        "                %let _keep = &_keep &_v;\n",
        "            %end;\n",
        "        %end;\n",
        "        %let _i = %eval(&_i + 1);\n",
        "    %end;\n",
        "    %let _d = %sysfunc(close(&_d));\n",
        "    %if &_vcnt = 0 %then %return;\n",
        "    %let _oldnotes = %sysfunc(getoption(notes));\n",
        "    options nonotes;\n",
        "    data _null_;\n",
        "        length _saside_pat $2000 _saside_delim $1 %do _k = 1 %to &_vcnt; _saside_ex&_k $64 %end; ;\n",
        "        retain _saside_rx %do _k = 1 %to &_vcnt; _saside_bad&_k _saside_row&_k _saside_ex&_k %end; ;\n",
        "        if _n_ = 1 then do;\n",
        "            _saside_pat = trimn(symget('_saside_rx_pat'));\n",
        "            _saside_delim = '/';\n",
        "            if index(_saside_pat, '/') > 0 then do;\n",
        "                if index(_saside_pat, '#') = 0 then _saside_delim = '#';\n",
        "                else if index(_saside_pat, '|') = 0 then _saside_delim = '|';\n",
        "                else if index(_saside_pat, '~') = 0 then _saside_delim = '~';\n",
        "                else _saside_delim = '!';\n",
        "            end;\n",
        "            _saside_rx = prxparse(cats(_saside_delim, _saside_pat, _saside_delim));\n",
        "            if _saside_rx <= 0 then do;\n",
        "                call symputx('_rx_err', 1, 'L');\n",
        "                stop;\n",
        "            end;\n",
        "            %do _k = 1 %to &_vcnt;\n",
        "                _saside_bad&_k = 0;\n",
        "                _saside_row&_k = 0;\n",
        "                _saside_ex&_k = '';\n",
        "            %end;\n",
        "        end;\n",
        "        set &ds(keep=&_keep) end=_saside_eof;\n",
        "        %do _k = 1 %to &_vcnt;\n",
        "            _saside_ok = 1;\n",
        "            if missing(&&_v&_k) then do;\n",
        "                %if &allow_missing = 0 %then %do; _saside_ok = 0; %end;\n",
        "            end;\n",
        "            else if prxmatch(_saside_rx, trimn(&&_v&_k)) = 0 then do;\n",
        "                _saside_ok = 0;\n",
        "            end;\n",
        "            if _saside_ok = 0 then do;\n",
        "                _saside_bad&_k + 1;\n",
        "                if _saside_bad&_k = 1 then do;\n",
        "                    _saside_row&_k = _n_;\n",
        "                    if missing(&&_v&_k) then _saside_ex&_k = '<空值>';\n",
        "                    else _saside_ex&_k = substr(trimn(&&_v&_k), 1, min(length(trimn(&&_v&_k)), 64));\n",
        "                end;\n",
        "            end;\n",
        "        %end;\n",
        "        if _saside_eof then do;\n",
        "            %do _k = 1 %to &_vcnt;\n",
        "                call symputx(\"_bad&_k\", _saside_bad&_k, 'L');\n",
        "                call symputx(\"_row&_k\", _saside_row&_k, 'L');\n",
        "                call symputx(\"_ex&_k\", _saside_ex&_k, 'L');\n",
        "            %end;\n",
        "        end;\n",
        "    run;\n",
        "    options &_oldnotes;\n",
        "    %if &_rx_err = 1 %then %do;\n",
        "        %put WARNING: [SASIDE @CheckRegex] 第 &line 行: 正则表达式语法无效！;\n",
        "        %return;\n",
        "    %end;\n",
        "    %do _k = 1 %to &_vcnt;\n",
        "        %if &&_bad&_k > 0 %then %do;\n",
        "            %put WARNING: [SASIDE @CheckRegex] 第 &line 行: 变量 &ds..&&_v&_k 有 &&_bad&_k 条记录不匹配正则（如第 &&_row&_k 行: \"%superq(_ex&_k)\"）！;\n",
        "        %end;\n",
        "        %else %do;\n",
        "            %put NOTE: [SASIDE @CheckRegex] 第 &line 行: 变量 &ds..&&_v&_k 全部匹配正则表达式。;\n",
        "        %end;\n",
        "    %end;\n",
        "%mend _saside_chk_regex;\n",
        "/* __SASIDE_ANN_END__ */\n",
    )
}

fn enum_macro_definition() -> &'static str {
    concat!(
        "\n/* __SASIDE_ANN_BEGIN__ */\n",
        "%macro _saside_chk_enum(ds=, vars=, mode=IN, allow_missing=1, nvals=0, line=);\n",
        "    %local _d _v _vnum _vtype _vcnt _i _k _j _keep _oldnotes _tag;\n",
        "    %if &mode = NOTIN %then %let _tag = @CheckNotEnum;\n",
        "    %else %let _tag = @CheckEnum;\n",
        "    %let _vcnt = 0;\n",
        "    %let _keep = ;\n",
        "    %let _d = %sysfunc(open(&ds, i));\n",
        "    %if &_d = 0 %then %do;\n",
        "        %put WARNING: [SASIDE &_tag] 第 &line 行: 无法打开数据集 &ds;\n",
        "        %return;\n",
        "    %end;\n",
        "    %let _i = 1;\n",
        "    %do %while(%qscan(&vars, &_i, %str( )) ne );\n",
        "        %let _v = %qscan(&vars, &_i, %str( ));\n",
        "        %let _vnum = %sysfunc(varnum(&_d, &_v));\n",
        "        %if &_vnum = 0 %then %do;\n",
        "            %put WARNING: [SASIDE &_tag] 第 &line 行: 数据集 &ds 中不存在变量 &_v;\n",
        "        %end;\n",
        "        %else %do;\n",
        "            %let _vtype = %sysfunc(vartype(&_d, &_vnum));\n",
        "            %let _vcnt = %eval(&_vcnt + 1);\n",
        "            %local _v&_vcnt _t&_vcnt _bad&_vcnt _row&_vcnt _ex&_vcnt;\n",
        "            %let _v&_vcnt = &_v;\n",
        "            %let _t&_vcnt = &_vtype;\n",
        "            %let _bad&_vcnt = 0;\n",
        "            %let _row&_vcnt = ;\n",
        "            %let _ex&_vcnt = ;\n",
        "            %let _keep = &_keep &_v;\n",
        "        %end;\n",
        "        %let _i = %eval(&_i + 1);\n",
        "    %end;\n",
        "    %let _d = %sysfunc(close(&_d));\n",
        "    %if &_vcnt = 0 %then %return;\n",
        "    %let _oldnotes = %sysfunc(getoption(notes));\n",
        "    options nonotes;\n",
        "    data _null_;\n",
        "        length _saside_ev $2000 %do _k = 1 %to &_vcnt; _saside_ex&_k $64 %end; ;\n",
        "        retain %do _k = 1 %to &_vcnt; _saside_bad&_k _saside_row&_k _saside_ex&_k %end; ;\n",
        "        if _n_ = 1 then do;\n",
        "            %do _k = 1 %to &_vcnt;\n",
        "                _saside_bad&_k = 0;\n",
        "                _saside_row&_k = 0;\n",
        "                _saside_ex&_k = '';\n",
        "            %end;\n",
        "        end;\n",
        "        set &ds(keep=&_keep) end=_saside_eof;\n",
        "        %do _k = 1 %to &_vcnt;\n",
        "            _saside_ok = 1;\n",
        "            if missing(&&_v&_k) then do;\n",
        "                %if &allow_missing = 0 %then %do; _saside_ok = 0; %end;\n",
        "            end;\n",
        "            else do;\n",
        "                _saside_hit = 0;\n",
        "                %do _j = 1 %to &nvals;\n",
        "                    if _saside_hit = 0 then do;\n",
        "                        _saside_ev = trimn(symget(\"_saside_ev&_j\"));\n",
        "                        %if &&_t&_k = C %then %do;\n",
        "                            if trimn(&&_v&_k) = _saside_ev then _saside_hit = 1;\n",
        "                        %end;\n",
        "                        %else %do;\n",
        "                            _saside_en = input(_saside_ev, ?? best32.);\n",
        "                            if not missing(_saside_en) and abs(&&_v&_k - _saside_en) < 1e-12 then _saside_hit = 1;\n",
        "                        %end;\n",
        "                    end;\n",
        "                %end;\n",
        "                %if &mode = NOTIN %then %do;\n",
        "                    if _saside_hit = 1 then _saside_ok = 0;\n",
        "                %end;\n",
        "                %else %do;\n",
        "                    if _saside_hit = 0 then _saside_ok = 0;\n",
        "                %end;\n",
        "            end;\n",
        "            if _saside_ok = 0 then do;\n",
        "                _saside_bad&_k + 1;\n",
        "                if _saside_bad&_k = 1 then do;\n",
        "                    _saside_row&_k = _n_;\n",
        "                    if missing(&&_v&_k) then _saside_ex&_k = '<空值>';\n",
        "                    %if &&_t&_k = C %then %do;\n",
        "                        else _saside_ex&_k = substr(trimn(&&_v&_k), 1, min(length(trimn(&&_v&_k)), 64));\n",
        "                    %end;\n",
        "                    %else %do;\n",
        "                        else _saside_ex&_k = strip(put(&&_v&_k, best32.));\n",
        "                    %end;\n",
        "                end;\n",
        "            end;\n",
        "        %end;\n",
        "        if _saside_eof then do;\n",
        "            %do _k = 1 %to &_vcnt;\n",
        "                call symputx(\"_bad&_k\", _saside_bad&_k, 'L');\n",
        "                call symputx(\"_row&_k\", _saside_row&_k, 'L');\n",
        "                call symputx(\"_ex&_k\", _saside_ex&_k, 'L');\n",
        "            %end;\n",
        "        end;\n",
        "    run;\n",
        "    options &_oldnotes;\n",
        "    %do _k = 1 %to &_vcnt;\n",
        "        %if &&_bad&_k > 0 %then %do;\n",
        "            %if &mode = NOTIN %then %do;\n",
        "                %put WARNING: [SASIDE @CheckNotEnum] 第 &line 行: 变量 &ds..&&_v&_k 有 &&_bad&_k 条记录包含禁止的枚举值（如第 &&_row&_k 行: \"%superq(_ex&_k)\"）！;\n",
        "            %end;\n",
        "            %else %do;\n",
        "                %put WARNING: [SASIDE @CheckEnum] 第 &line 行: 变量 &ds..&&_v&_k 有 &&_bad&_k 条记录不在允许的枚举值中（如第 &&_row&_k 行: \"%superq(_ex&_k)\"）！;\n",
        "            %end;\n",
        "        %end;\n",
        "        %else %do;\n",
        "            %if &mode = NOTIN %then %do;\n",
        "                %put NOTE: [SASIDE @CheckNotEnum] 第 &line 行: 变量 &ds..&&_v&_k 不包含禁止的枚举值。;\n",
        "            %end;\n",
        "            %else %do;\n",
        "                %put NOTE: [SASIDE @CheckEnum] 第 &line 行: 变量 &ds..&&_v&_k 全部符合枚举要求。;\n",
        "            %end;\n",
        "        %end;\n",
        "    %end;\n",
        "%mend _saside_chk_enum;\n",
        "/* __SASIDE_ANN_END__ */\n",
    )
}

fn maxlen_macro_definition() -> &'static str {
    concat!(
        "\n/* __SASIDE_ANN_BEGIN__ */\n",
        "%macro _saside_chk_maxlen(ds=, vars=_ALL_, max=200, line=);\n",
        "    %local _d _v _vnum _vtype _vlen _nvars _vcnt _char_cnt _fail_cnt _i _k _keep _oldnotes _is_all;\n",
        "    %let _vcnt = 0;\n",
        "    %let _char_cnt = 0;\n",
        "    %let _fail_cnt = 0;\n",
        "    %let _keep = ;\n",
        "    %if %upcase(&vars) = _ALL_ %then %let _is_all = 1;\n",
        "    %else %let _is_all = 0;\n",
        "    %let _d = %sysfunc(open(&ds, i));\n",
        "    %if &_d = 0 %then %do;\n",
        "        %put WARNING: [SASIDE @CheckMaxLength] 第 &line 行: 无法打开数据集 &ds;\n",
        "        %return;\n",
        "    %end;\n",
        "    %if &_is_all = 1 %then %do;\n",
        "        %let _nvars = %sysfunc(attrn(&_d, nvars));\n",
        "        %do _i = 1 %to &_nvars;\n",
        "            %let _vtype = %sysfunc(vartype(&_d, &_i));\n",
        "            %if &_vtype = C %then %do;\n",
        "                %let _char_cnt = %eval(&_char_cnt + 1);\n",
        "                %let _vlen = %sysfunc(varlen(&_d, &_i));\n",
        "                %if &_vlen > &max %then %do;\n",
        "                    %let _v = %sysfunc(varname(&_d, &_i));\n",
        "                    %let _vcnt = %eval(&_vcnt + 1);\n",
        "                    %local _v&_vcnt _bad&_vcnt _max&_vcnt _row&_vcnt _rlen&_vcnt;\n",
        "                    %let _v&_vcnt = &_v;\n",
        "                    %let _bad&_vcnt = 0;\n",
        "                    %let _max&_vcnt = 0;\n",
        "                    %let _row&_vcnt = 0;\n",
        "                    %let _rlen&_vcnt = 0;\n",
        "                    %let _keep = &_keep &_v;\n",
        "                %end;\n",
        "            %end;\n",
        "        %end;\n",
        "    %end;\n",
        "    %else %do;\n",
        "        %let _i = 1;\n",
        "        %do %while(%qscan(&vars, &_i, %str( )) ne );\n",
        "            %let _v = %qscan(&vars, &_i, %str( ));\n",
        "            %let _vnum = %sysfunc(varnum(&_d, &_v));\n",
        "            %if &_vnum = 0 %then %do;\n",
        "                %put WARNING: [SASIDE @CheckMaxLength] 第 &line 行: 数据集 &ds 中不存在变量 &_v;\n",
        "            %end;\n",
        "            %else %do;\n",
        "                %let _vtype = %sysfunc(vartype(&_d, &_vnum));\n",
        "                %if &_vtype ne C %then %do;\n",
        "                    %put WARNING: [SASIDE @CheckMaxLength] 第 &line 行: 变量 &ds..&_v 不是字符型（vartype=&_vtype.），无法执行长度检测;\n",
        "                %end;\n",
        "                %else %do;\n",
        "                    %let _vlen = %sysfunc(varlen(&_d, &_vnum));\n",
        "                    %if &_vlen <= &max %then %do;\n",
        "                        %put NOTE: [SASIDE @CheckMaxLength] 第 &line 行: 变量 &ds..&_v 长度未超过 &max.（定义长度 &_vlen.）。;\n",
        "                    %end;\n",
        "                    %else %do;\n",
        "                        %let _vcnt = %eval(&_vcnt + 1);\n",
        "                        %local _v&_vcnt _bad&_vcnt _max&_vcnt _row&_vcnt _rlen&_vcnt;\n",
        "                        %let _v&_vcnt = &_v;\n",
        "                        %let _bad&_vcnt = 0;\n",
        "                        %let _max&_vcnt = 0;\n",
        "                        %let _row&_vcnt = 0;\n",
        "                        %let _rlen&_vcnt = 0;\n",
        "                        %let _keep = &_keep &_v;\n",
        "                    %end;\n",
        "                %end;\n",
        "            %end;\n",
        "            %let _i = %eval(&_i + 1);\n",
        "        %end;\n",
        "    %end;\n",
        "    %let _d = %sysfunc(close(&_d));\n",
        "    %if &_vcnt = 0 %then %do;\n",
        "        %if &_is_all = 1 %then %do;\n",
        "            %if &_char_cnt = 0 %then %do;\n",
        "                %put NOTE: [SASIDE @CheckMaxLength] 第 &line 行: 数据集 &ds 无字符型变量需要检测。;\n",
        "            %end;\n",
        "            %else %do;\n",
        "                %put NOTE: [SASIDE @CheckMaxLength] 第 &line 行: 数据集 &ds 所有字符型变量（共 &_char_cnt 个）长度均不超过 &max.。;\n",
        "            %end;\n",
        "        %end;\n",
        "        %return;\n",
        "    %end;\n",
        "    %let _oldnotes = %sysfunc(getoption(notes));\n",
        "    options nonotes;\n",
        "    data _null_;\n",
        "        retain %do _k = 1 %to &_vcnt; _saside_bad&_k _saside_max&_k _saside_row&_k _saside_rlen&_k %end; ;\n",
        "        if _n_ = 1 then do;\n",
        "            %do _k = 1 %to &_vcnt;\n",
        "                _saside_bad&_k = 0;\n",
        "                _saside_max&_k = 0;\n",
        "                _saside_row&_k = 0;\n",
        "                _saside_rlen&_k = 0;\n",
        "            %end;\n",
        "        end;\n",
        "        set &ds(keep=&_keep) end=_saside_eof;\n",
        "        %do _k = 1 %to &_vcnt;\n",
        "            _saside_l = lengthn(&&_v&_k);\n",
        "            if _saside_l > _saside_max&_k then _saside_max&_k = _saside_l;\n",
        "            if _saside_l > &max then do;\n",
        "                _saside_bad&_k + 1;\n",
        "                if _saside_bad&_k = 1 then do;\n",
        "                    _saside_row&_k = _n_;\n",
        "                    _saside_rlen&_k = _saside_l;\n",
        "                end;\n",
        "            end;\n",
        "        %end;\n",
        "        if _saside_eof then do;\n",
        "            %do _k = 1 %to &_vcnt;\n",
        "                call symputx(\"_bad&_k\", _saside_bad&_k, 'L');\n",
        "                call symputx(\"_max&_k\", _saside_max&_k, 'L');\n",
        "                call symputx(\"_row&_k\", _saside_row&_k, 'L');\n",
        "                call symputx(\"_rlen&_k\", _saside_rlen&_k, 'L');\n",
        "            %end;\n",
        "        end;\n",
        "    run;\n",
        "    options &_oldnotes;\n",
        "    %do _k = 1 %to &_vcnt;\n",
        "        %if &&_bad&_k > 0 %then %do;\n",
        "            %let _fail_cnt = %eval(&_fail_cnt + 1);\n",
        "            %put WARNING: [SASIDE @CheckMaxLength] 第 &line 行: 变量 &ds..&&_v&_k 有 &&_bad&_k 条记录长度超过 &max.（最大长度 &&_max&_k..，如第 &&_row&_k 行: 长度 &&_rlen&_k..）！;\n",
        "        %end;\n",
        "        %else %if &_is_all = 0 %then %do;\n",
        "            %put NOTE: [SASIDE @CheckMaxLength] 第 &line 行: 变量 &ds..&&_v&_k 长度未超过 &max.（最大实际长度 &&_max&_k..）。;\n",
        "        %end;\n",
        "    %end;\n",
        "    %if &_is_all = 1 and &_fail_cnt = 0 %then %do;\n",
        "        %put NOTE: [SASIDE @CheckMaxLength] 第 &line 行: 数据集 &ds 所有字符型变量（共 &_char_cnt 个）长度均不超过 &max.。;\n",
        "    %end;\n",
        "%mend _saside_chk_maxlen;\n",
        "/* __SASIDE_ANN_END__ */\n",
    )
}

fn unique_key_macro_definition() -> &'static str {
    concat!(
        "\n/* __SASIDE_ANN_BEGIN__ */\n",
        "%macro _saside_chk_unique(ds=, by=, line=);\n",
        "    %local _d _v _vnum _vtype _i _kcnt _missing _by_sql _ex_expr _ex_part _dup_keys _dup_rows _dup_ex _dup_ex_c _oldnotes;\n",
        "    %let _kcnt = 0;\n",
        "    %let _missing = 0;\n",
        "    %let _by_sql = ;\n",
        "    %let _ex_expr = ;\n",
        "    %let _d = %sysfunc(open(&ds, i));\n",
        "    %if &_d = 0 %then %do;\n",
        "        %put WARNING: [SASIDE @CheckUniqueKey] 第 &line. 行: 无法打开数据集 &ds.;\n",
        "        %return;\n",
        "    %end;\n",
        "    %let _i = 1;\n",
        "    %do %while(%qscan(&by, &_i, %str( )) ne );\n",
        "        %let _v = %qscan(&by, &_i, %str( ));\n",
        "        %let _vnum = %sysfunc(varnum(&_d, &_v));\n",
        "        %if &_vnum = 0 %then %do;\n",
        "            %put WARNING: [SASIDE @CheckUniqueKey] 第 &line. 行: 数据集 &ds. 中不存在主键变量 &_v.;\n",
        "            %let _missing = 1;\n",
        "        %end;\n",
        "        %else %do;\n",
        "            %let _kcnt = %eval(&_kcnt + 1);\n",
        "            %let _vtype = %sysfunc(vartype(&_d, &_vnum));\n",
        "            %if &_vtype = C %then %do;\n",
        "                %let _ex_part = cats(\"&_v.=\", coalescec(strip(&_v.), '<空值>'));\n",
        "            %end;\n",
        "            %else %do;\n",
        "                %let _ex_part = cats(\"&_v.=\", ifc(missing(&_v.), '<空值>', strip(put(&_v., best32.))));\n",
        "            %end;\n",
        "            %if &_kcnt = 1 %then %do;\n",
        "                %let _by_sql = &_v;\n",
        "                %let _ex_expr = &_ex_part;\n",
        "            %end;\n",
        "            %else %do;\n",
        "                %let _by_sql = &_by_sql, &_v;\n",
        "                %let _ex_expr = &_ex_expr, &_ex_part;\n",
        "            %end;\n",
        "        %end;\n",
        "        %let _i = %eval(&_i + 1);\n",
        "    %end;\n",
        "    %let _d = %sysfunc(close(&_d));\n",
        "    %if &_missing = 1 or &_kcnt = 0 %then %return;\n",
        "    %let _dup_keys = 0;\n",
        "    %let _dup_rows = 0;\n",
        "    %let _dup_ex = ;\n",
        "    %let _dup_ex_c = 0;\n",
        "    %let _oldnotes = %sysfunc(getoption(notes));\n",
        "    options nonotes;\n",
        "    proc sql noprint;\n",
        "        select count(*), coalesce(sum(_saside_c), 0)\n",
        "            into :_dup_keys trimmed, :_dup_rows trimmed\n",
        "        from (\n",
        "            select count(*) as _saside_c\n",
        "            from &ds\n",
        "            group by &_by_sql\n",
        "            having count(*) > 1\n",
        "        );\n",
        "        %if &_dup_keys > 0 %then %do;\n",
        "            select substrn(catx(', ', &_ex_expr), 1, 120), _saside_c\n",
        "                into :_dup_ex trimmed, :_dup_ex_c trimmed\n",
        "            from (\n",
        "                select &_by_sql, count(*) as _saside_c\n",
        "                from &ds\n",
        "                group by &_by_sql\n",
        "                having count(*) > 1\n",
        "            );\n",
        "        %end;\n",
        "    quit;\n",
        "    options &_oldnotes;\n",
        "    %if &_dup_keys > 0 %then %do;\n",
        "        %put WARNING: [SASIDE @CheckUniqueKey] 第 &line. 行: 数据集 &ds. 按主键 (&by.) 存在 &_dup_keys. 组重复（共 &_dup_rows. 条记录，如 \"%superq(_dup_ex)\" 出现 &_dup_ex_c. 次）！;\n",
        "    %end;\n",
        "    %else %do;\n",
        "        %put NOTE: [SASIDE @CheckUniqueKey] 第 &line. 行: 数据集 &ds. 按主键 (&by.) 唯一（无重复记录）。;\n",
        "    %end;\n",
        "%mend _saside_chk_unique;\n",
        "/* __SASIDE_ANN_END__ */\n",
    )
}

fn not_empty_macro_definition() -> &'static str {
    concat!(
        "\n/* __SASIDE_ANN_BEGIN__ */\n",
        "%macro _saside_chk_notempty(ds=, line=);\n",
        "    %local _d _n _rc _oldnotes;\n",
        "    %let _d = %sysfunc(open(&ds, i));\n",
        "    %if &_d = 0 %then %do;\n",
        "        %put WARNING: [SASIDE @CheckNotEmpty] 第 &line. 行: 无法打开数据集 &ds.;\n",
        "        %return;\n",
        "    %end;\n",
        "    %let _n = %sysfunc(attrn(&_d, nlobs));\n",
        "    %let _rc = %sysfunc(close(&_d));\n",
        "    %if &_n < 0 %then %do;\n",
        "        %let _oldnotes = %sysfunc(getoption(notes));\n",
        "        options nonotes;\n",
        "        proc sql noprint;\n",
        "            select count(*) into :_n trimmed from &ds;\n",
        "        quit;\n",
        "        options &_oldnotes;\n",
        "    %end;\n",
        "    %if &_n <= 0 %then %do;\n",
        "        %put WARNING: [SASIDE @CheckNotEmpty] 第 &line. 行: 数据集 &ds. 为空（0 条观测）！;\n",
        "    %end;\n",
        "    %else %do;\n",
        "        %put NOTE: [SASIDE @CheckNotEmpty] 第 &line. 行: 数据集 &ds. 非空（共 &_n. 条观测）。;\n",
        "    %end;\n",
        "%mend _saside_chk_notempty;\n",
        "/* __SASIDE_ANN_END__ */\n",
    )
}

fn no_missing_macro_definition() -> &'static str {
    concat!(
        "\n/* __SASIDE_ANN_BEGIN__ */\n",
        "%macro _saside_chk_nomiss(ds=, vars=, line=);\n",
        "    %local _d _v _vnum _vcnt _i _k _keep _oldnotes;\n",
        "    %let _vcnt = 0;\n",
        "    %let _keep = ;\n",
        "    %let _d = %sysfunc(open(&ds, i));\n",
        "    %if &_d = 0 %then %do;\n",
        "        %put WARNING: [SASIDE @CheckNoMissing] 第 &line. 行: 无法打开数据集 &ds.;\n",
        "        %return;\n",
        "    %end;\n",
        "    %let _i = 1;\n",
        "    %do %while(%qscan(&vars, &_i, %str( )) ne );\n",
        "        %let _v = %qscan(&vars, &_i, %str( ));\n",
        "        %let _vnum = %sysfunc(varnum(&_d, &_v));\n",
        "        %if &_vnum = 0 %then %do;\n",
        "            %put WARNING: [SASIDE @CheckNoMissing] 第 &line. 行: 数据集 &ds. 中不存在变量 &_v.;\n",
        "        %end;\n",
        "        %else %do;\n",
        "            %let _vcnt = %eval(&_vcnt + 1);\n",
        "            %local _v&_vcnt _bad&_vcnt _row&_vcnt;\n",
        "            %let _v&_vcnt = &_v;\n",
        "            %let _bad&_vcnt = 0;\n",
        "            %let _row&_vcnt = 0;\n",
        "            %let _keep = &_keep &_v;\n",
        "        %end;\n",
        "        %let _i = %eval(&_i + 1);\n",
        "    %end;\n",
        "    %let _d = %sysfunc(close(&_d));\n",
        "    %if &_vcnt = 0 %then %return;\n",
        "    %let _oldnotes = %sysfunc(getoption(notes));\n",
        "    options nonotes;\n",
        "    data _null_;\n",
        "        retain %do _k = 1 %to &_vcnt; _saside_bad&_k _saside_row&_k %end; ;\n",
        "        if _n_ = 1 then do;\n",
        "            %do _k = 1 %to &_vcnt;\n",
        "                _saside_bad&_k = 0;\n",
        "                _saside_row&_k = 0;\n",
        "            %end;\n",
        "        end;\n",
        "        set &ds(keep=&_keep) end=_saside_eof;\n",
        "        %do _k = 1 %to &_vcnt;\n",
        "            if missing(&&_v&_k) then do;\n",
        "                _saside_bad&_k + 1;\n",
        "                if _saside_bad&_k = 1 then _saside_row&_k = _n_;\n",
        "            end;\n",
        "        %end;\n",
        "        if _saside_eof then do;\n",
        "            %do _k = 1 %to &_vcnt;\n",
        "                call symputx(\"_bad&_k\", _saside_bad&_k, 'L');\n",
        "                call symputx(\"_row&_k\", _saside_row&_k, 'L');\n",
        "            %end;\n",
        "        end;\n",
        "    run;\n",
        "    options &_oldnotes;\n",
        "    %do _k = 1 %to &_vcnt;\n",
        "        %if &&_bad&_k > 0 %then %do;\n",
        "            %put WARNING: [SASIDE @CheckNoMissing] 第 &line. 行: 变量 &ds..&&_v&_k 有 &&_bad&_k 条缺失记录（首次出现于第 &&_row&_k 行）！;\n",
        "        %end;\n",
        "        %else %do;\n",
        "            %put NOTE: [SASIDE @CheckNoMissing] 第 &line. 行: 变量 &ds..&&_v&_k 无缺失值。;\n",
        "        %end;\n",
        "    %end;\n",
        "%mend _saside_chk_nomiss;\n",
        "/* __SASIDE_ANN_END__ */\n",
    )
}

#[derive(Default)]
struct MacroNeeds {
    nobs: bool,
    iso8601: bool,
    regex: bool,
    enum_chk: bool,
    maxlen: bool,
    unique_key: bool,
    not_empty: bool,
    no_missing: bool,
}

fn validate_and_render_call(
    ann: &ParsedAnnotation,
    inferred_ds: Option<&str>,
    diagnostics: &mut Vec<AnnotationDiagnostic>,
    needs: &mut MacroNeeds,
) -> Option<String> {
    if find_spec(&ann.name).is_none() {
        diagnostics.push(AnnotationDiagnostic {
            line: ann.line,
            message: format!("未知注解 @{}", ann.name),
        });
        return None;
    }
    if ann.name.eq_ignore_ascii_case("CheckRowNumberConsistency") {
        let with = match ann.arg("with") {
            Some(v) if !v.trim().is_empty() => v.trim(),
            _ => {
                diagnostics.push(AnnotationDiagnostic {
                    line: ann.line,
                    message: "@CheckRowNumberConsistency 缺少必填参数 with=".into(),
                });
                return None;
            }
        };
        let ds = ann
            .arg("ds")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or(inferred_ds);
        let Some(ds) = ds else {
            diagnostics.push(AnnotationDiagnostic {
                line: ann.line,
                message: "@CheckRowNumberConsistency 无法自动推断输出数据集，请显式指定 ds=".into(),
            });
            return None;
        };
        needs.nobs = true;
        return Some(format!(
            "%_saside_chk_nobs(ds={ds}, with={with}, line={});",
            ann.line
        ));
    }
    if ann.name.eq_ignore_ascii_case("CheckIso8601Date") {
        let Some(vars) = parse_vars_arg(ann) else {
            diagnostics.push(AnnotationDiagnostic {
                line: ann.line,
                message: "@CheckIso8601Date 缺少必填参数 vars=".into(),
            });
            return None;
        };
        let ds = ann
            .arg("ds")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or(inferred_ds);
        let Some(ds) = ds else {
            diagnostics.push(AnnotationDiagnostic {
                line: ann.line,
                message: "@CheckIso8601Date 无法自动推断输出数据集，请显式指定 ds=".into(),
            });
            return None;
        };
        needs.iso8601 = true;
        return Some(format!(
            "%_saside_chk_iso8601(ds={ds}, vars={}, line={});",
            vars.join(" "),
            ann.line
        ));
    }
    if ann.name.eq_ignore_ascii_case("CheckRegex") {
        let Some(vars) = parse_vars_arg(ann) else {
            diagnostics.push(AnnotationDiagnostic {
                line: ann.line,
                message: "@CheckRegex 缺少必填参数 vars=".into(),
            });
            return None;
        };
        let Some(pattern) = ann
            .arg("pattern")
            .or_else(|| ann.arg("regex"))
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            diagnostics.push(AnnotationDiagnostic {
                line: ann.line,
                message: "@CheckRegex 缺少必填参数 pattern=".into(),
            });
            return None;
        };
        let allow_missing = match parse_bool_arg(ann.arg("allow_missing"), true) {
            Ok(v) => v,
            Err(msg) => {
                diagnostics.push(AnnotationDiagnostic {
                    line: ann.line,
                    message: format!("@CheckRegex {msg}"),
                });
                return None;
            }
        };
        let ds = ann
            .arg("ds")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or(inferred_ds);
        let Some(ds) = ds else {
            diagnostics.push(AnnotationDiagnostic {
                line: ann.line,
                message: "@CheckRegex 无法自动推断输出数据集，请显式指定 ds=".into(),
            });
            return None;
        };
        needs.regex = true;
        return Some(format!(
            "%let _saside_on = %sysfunc(getoption(notes));\n\
             options nonotes;\n\
             data _null_; call symputx('_saside_rx_pat', {}, 'G'); run;\n\
             options &_saside_on;\n\
             %_saside_chk_regex(ds={ds}, vars={}, allow_missing={}, line={});\n\
             %symdel _saside_rx_pat _saside_on / nowarn;",
            sas_single_quote(pattern),
            vars.join(" "),
            u8::from(allow_missing),
            ann.line
        ));
    }
    if ann.name.eq_ignore_ascii_case("CheckEnum") || ann.name.eq_ignore_ascii_case("CheckNotEnum") {
        let is_not = ann.name.eq_ignore_ascii_case("CheckNotEnum");
        let label = if is_not { "@CheckNotEnum" } else { "@CheckEnum" };
        let Some(vars) = parse_vars_arg(ann) else {
            diagnostics.push(AnnotationDiagnostic {
                line: ann.line,
                message: format!("{label} 缺少必填参数 vars="),
            });
            return None;
        };
        let raw_vals = ann
            .arg("values")
            .or_else(|| if is_not { ann.arg("exclude") } else { ann.arg("in") })
            .unwrap_or("");
        let values = parse_enum_values(raw_vals);
        if values.is_empty() {
            diagnostics.push(AnnotationDiagnostic {
                line: ann.line,
                message: format!("{label} 缺少必填参数 values="),
            });
            return None;
        }
        let allow_missing = match parse_bool_arg(ann.arg("allow_missing"), true) {
            Ok(v) => v,
            Err(msg) => {
                diagnostics.push(AnnotationDiagnostic {
                    line: ann.line,
                    message: format!("{label} {msg}"),
                });
                return None;
            }
        };
        let ds = ann
            .arg("ds")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or(inferred_ds);
        let Some(ds) = ds else {
            diagnostics.push(AnnotationDiagnostic {
                line: ann.line,
                message: format!("{label} 无法自动推断输出数据集，请显式指定 ds="),
            });
            return None;
        };
        needs.enum_chk = true;
        let mut puts = String::new();
        let mut dels = String::new();
        for (idx, val) in values.iter().enumerate() {
            let n = idx + 1;
            puts.push_str(&format!(
                "call symputx('_saside_ev{n}', {}, 'G'); ",
                sas_single_quote(val)
            ));
            dels.push_str(&format!(" _saside_ev{n}"));
        }
        let mode = if is_not { "NOTIN" } else { "IN" };
        return Some(format!(
            "%let _saside_on = %sysfunc(getoption(notes));\n\
             options nonotes;\n\
             data _null_; {puts}run;\n\
             options &_saside_on;\n\
             %_saside_chk_enum(ds={ds}, vars={}, mode={mode}, allow_missing={}, nvals={}, line={});\n\
             %symdel _saside_on{dels} / nowarn;",
            vars.join(" "),
            u8::from(allow_missing),
            values.len(),
            ann.line
        ));
    }
    if ann.name.eq_ignore_ascii_case("CheckMaxLength") {
        let raw_max = ann
            .arg("max")
            .or_else(|| ann.arg("length"))
            .or_else(|| ann.arg("len"))
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let max_len = match raw_max {
            None => 200usize,
            Some(s) => match s.parse::<usize>() {
                Ok(n) if n >= 1 => n,
                _ => {
                    diagnostics.push(AnnotationDiagnostic {
                        line: ann.line,
                        message: format!(
                            "@CheckMaxLength max 参数值无效: {s}（请使用大于 0 的整数）"
                        ),
                    });
                    return None;
                }
            },
        };
        let raw_vars = ann
            .arg("vars")
            .or_else(|| ann.arg("var"))
            .map(str::trim)
            .unwrap_or("");
        let vars_arg = if raw_vars.is_empty()
            || raw_vars.eq_ignore_ascii_case("_all_")
            || raw_vars.eq_ignore_ascii_case("_char_")
        {
            "_ALL_".to_string()
        } else {
            let Some(vars) = parse_vars_arg(ann) else {
                diagnostics.push(AnnotationDiagnostic {
                    line: ann.line,
                    message: format!("@CheckMaxLength vars 参数值无效: {raw_vars}"),
                });
                return None;
            };
            vars.join(" ")
        };
        let ds = ann
            .arg("ds")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or(inferred_ds);
        let Some(ds) = ds else {
            diagnostics.push(AnnotationDiagnostic {
                line: ann.line,
                message: "@CheckMaxLength 无法自动推断输出数据集，请显式指定 ds=".into(),
            });
            return None;
        };
        needs.maxlen = true;
        return Some(format!(
            "%_saside_chk_maxlen(ds={ds}, vars={vars_arg}, max={max_len}, line={});",
            ann.line
        ));
    }
    if ann.name.eq_ignore_ascii_case("CheckUniqueKey") {
        let raw_by = ann
            .arg("by")
            .or_else(|| ann.arg("keys"))
            .or_else(|| ann.arg("key"))
            .or_else(|| ann.arg("vars"))
            .or_else(|| ann.arg("var"))
            .map(str::trim)
            .unwrap_or("");
        let Some(keys) = parse_var_list(raw_by) else {
            diagnostics.push(AnnotationDiagnostic {
                line: ann.line,
                message: "@CheckUniqueKey 缺少必填参数 by=".into(),
            });
            return None;
        };
        let ds = ann
            .arg("ds")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or(inferred_ds);
        let Some(ds) = ds else {
            diagnostics.push(AnnotationDiagnostic {
                line: ann.line,
                message: "@CheckUniqueKey 无法自动推断输出数据集，请显式指定 ds=".into(),
            });
            return None;
        };
        needs.unique_key = true;
        return Some(format!(
            "%_saside_chk_unique(ds={ds}, by={}, line={});",
            keys.join(" "),
            ann.line
        ));
    }
    if ann.name.eq_ignore_ascii_case("CheckNotEmpty") {
        let ds = ann
            .arg("ds")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or(inferred_ds);
        let Some(ds) = ds else {
            diagnostics.push(AnnotationDiagnostic {
                line: ann.line,
                message: "@CheckNotEmpty 无法自动推断输出数据集，请显式指定 ds=".into(),
            });
            return None;
        };
        needs.not_empty = true;
        return Some(format!("%_saside_chk_notempty(ds={ds}, line={});", ann.line));
    }
    if ann.name.eq_ignore_ascii_case("CheckNoMissing") {
        let Some(vars) = parse_vars_arg(ann) else {
            diagnostics.push(AnnotationDiagnostic {
                line: ann.line,
                message: "@CheckNoMissing 缺少必填参数 vars=".into(),
            });
            return None;
        };
        let ds = ann
            .arg("ds")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or(inferred_ds);
        let Some(ds) = ds else {
            diagnostics.push(AnnotationDiagnostic {
                line: ann.line,
                message: "@CheckNoMissing 无法自动推断输出数据集，请显式指定 ds=".into(),
            });
            return None;
        };
        needs.no_missing = true;
        return Some(format!(
            "%_saside_chk_nomiss(ds={ds}, vars={}, line={});",
            vars.join(" "),
            ann.line
        ));
    }
    None
}

/// 扫描代码中的注释载体注解并在内存中展开为紧跟对应步骤后的校验宏调用。
pub fn expand_annotations(code: &str) -> ExpandedCode {
    let toks = tokenize_sas(code);
    let stmts = split_statements(&toks, code);

    let mut insertions: Vec<(usize, String)> = Vec::new();
    let mut diagnostics: Vec<AnnotationDiagnostic> = Vec::new();
    let mut annotation_count = 0usize;
    let mut pending: Vec<ParsedAnnotation> = Vec::new();
    let mut needs = MacroNeeds::default();

    let mut s_idx = 0usize;
    while s_idx < stmts.len() {
        let stmt = &stmts[s_idx];
        // 收集当前语句开头（实际代码前）的注解注释。
        let mut leading_anns = Vec::new();
        for tok in &stmt.toks {
            if tok.kind == TokKind::Comment {
                let raw = &code[tok.span.clone()];
                for (name, args, rel_span) in parse_comment_annotations(raw) {
                    leading_anns.push(ParsedAnnotation {
                        name,
                        args,
                        line: line_number_at(code, tok.span.start + rel_span.start),
                        span: (tok.span.start + rel_span.start)..(tok.span.start + rel_span.end),
                    });
                }
            } else {
                break;
            }
        }
        let nct = non_comment_toks(stmt);
        if nct.is_empty() {
            // 纯注释语句（如 `* @...;` 或 `/* @... */`）
            pending.extend(leading_anns);
            s_idx += 1;
            continue;
        }
        pending.extend(leading_anns);

        if let Some((is_data, proc_name)) = is_step_start(&nct, code) {
            if !pending.is_empty() {
                let attached = std::mem::take(&mut pending);
                // 扫描本步骤直到 run;/quit; 或下一个 data/proc 步或文件末尾。
                let mut step_ncts: Vec<Vec<&Tok>> = vec![nct];
                let mut end_idx = s_idx;
                let mut insert_pos = stmt.end_byte;
                let mut j = s_idx + 1;
                while j < stmts.len() {
                    let next_nct = non_comment_toks(&stmts[j]);
                    if next_nct.is_empty() {
                        j += 1;
                        continue;
                    }
                    if is_step_start(&next_nct, code).is_some() {
                        break;
                    }
                    let ends = is_step_end(&next_nct, code, &proc_name);
                    step_ncts.push(next_nct);
                    if ends {
                        end_idx = j;
                        insert_pos = stmts[j].end_byte;
                        break;
                    } else {
                        end_idx = j;
                        insert_pos = stmts[j].end_byte;
                    }
                    j += 1;
                }
                let refs: Vec<&[&Tok]> = step_ncts.iter().map(|v| v.as_slice()).collect();
                let inferred_ds = infer_step_output_ds(is_data, &proc_name, &refs, code);
                let mut calls = Vec::new();
                for ann in &attached {
                    if let Some(call) = validate_and_render_call(
                        ann,
                        inferred_ds.as_deref(),
                        &mut diagnostics,
                        &mut needs,
                    ) {
                        calls.push(call);
                        annotation_count += 1;
                    }
                }
                if !calls.is_empty() {
                    let mut snippet = String::from("\n/* __SASIDE_ANN_BEGIN__ */\n");
                    for c in calls {
                        snippet.push_str(&c);
                        snippet.push('\n');
                    }
                    snippet.push_str("/* __SASIDE_ANN_END__ */\n");
                    insertions.push((insert_pos, snippet));
                }
                // 继续从步骤结束后扫描（不跳过下一条可能的独立注解）。
                s_idx = end_idx + 1;
                continue;
            }
        } else if !pending.is_empty() {
            // 非 DATA/PROC 语句之前的注解：若显式提供了 ds= 仍可执行，否则提示诊断。
            let attached = std::mem::take(&mut pending);
            let mut calls = Vec::new();
            let pos = stmt.toks.first().map_or(0, |t| t.span.start);
            for ann in &attached {
                if let Some(call) =
                    validate_and_render_call(ann, None, &mut diagnostics, &mut needs)
                {
                    calls.push(call);
                    annotation_count += 1;
                }
            }
            if !calls.is_empty() {
                let mut snippet = String::from("/* __SASIDE_ANN_BEGIN__ */\n");
                for c in calls {
                    snippet.push_str(&c);
                    snippet.push('\n');
                }
                snippet.push_str("/* __SASIDE_ANN_END__ */\n");
                insertions.push((pos, snippet));
            }
        }
        s_idx += 1;
    }

    if !pending.is_empty() {
        let mut calls = Vec::new();
        for ann in &pending {
            if let Some(call) =
                validate_and_render_call(ann, None, &mut diagnostics, &mut needs)
            {
                calls.push(call);
                annotation_count += 1;
            }
        }
        if !calls.is_empty() {
            let mut snippet = String::from("\n/* __SASIDE_ANN_BEGIN__ */\n");
            for c in calls {
                snippet.push_str(&c);
                snippet.push('\n');
            }
            snippet.push_str("/* __SASIDE_ANN_END__ */\n");
            insertions.push((code.len(), snippet));
        }
    }

    if insertions.is_empty() {
        return ExpandedCode {
            code: code.to_string(),
            annotation_count: 0,
            diagnostics,
        };
    }

    insertions.sort_by_key(|(pos, _)| *pos);
    let mut out = String::with_capacity(code.len() + 2048 + insertions.len() * 120);
    if needs.nobs {
        out.push_str(check_macro_definition());
    }
    if needs.iso8601 {
        out.push_str(&iso8601_macro_definition());
    }
    if needs.regex {
        out.push_str(regex_macro_definition());
    }
    if needs.enum_chk {
        out.push_str(enum_macro_definition());
    }
    if needs.maxlen {
        out.push_str(maxlen_macro_definition());
    }
    if needs.unique_key {
        out.push_str(unique_key_macro_definition());
    }
    if needs.not_empty {
        out.push_str(not_empty_macro_definition());
    }
    if needs.no_missing {
        out.push_str(no_missing_macro_definition());
    }
    let mut cursor = if code.starts_with('\u{feff}') {
        '\u{feff}'.len_utf8()
    } else {
        0
    };
    for (pos, snippet) in insertions {
        let p = pos.clamp(cursor, code.len());
        out.push_str(&code[cursor..p]);
        out.push_str(&snippet);
        cursor = p;
    }
    out.push_str(&code[cursor..]);

    ExpandedCode {
        code: out,
        annotation_count,
        diagnostics,
    }
}

/// 从当前文档文本中提取已声明的数据集名，用于自动补全。
pub fn extract_declared_datasets(code: &str) -> Vec<String> {
    let toks = tokenize_sas(code);
    let stmts = split_statements(&toks, code);
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let mut push = |name: String| {
        if is_valid_ds_token(&name) && seen.insert(name.to_ascii_lowercase()) {
            out.push(name);
        }
    };

    for stmt in &stmts {
        let nct = non_comment_toks(stmt);
        if let Some((is_data, proc_name)) = is_step_start(&nct, code) {
            if is_data {
                if let Some(ds) = infer_data_step_ds(&nct, code) {
                    push(ds);
                }
            } else {
                if let Some(ds) = find_option_ds(&nct, code, "out") {
                    push(ds);
                }
                if let Some(ds) = find_option_ds(&nct, code, "data") {
                    push(ds);
                }
                let _ = proc_name;
            }
        } else if nct.len() >= 3
            && nct[0].kind == TokKind::Word
            && tok_text(nct[0], code).eq_ignore_ascii_case("create")
            && nct[1].kind == TokKind::Word
            && matches!(
                tok_text(nct[1], code).to_ascii_lowercase().as_str(),
                "table" | "view"
            )
            && nct[2].kind == TokKind::Word
        {
            push(tok_text(nct[2], code).to_string());
        } else if nct.len() >= 2
            && nct[0].kind == TokKind::Word
            && matches!(
                tok_text(nct[0], code).to_ascii_lowercase().as_str(),
                "set" | "merge" | "from"
            )
        {
            for tok in &nct[1..] {
                if tok.kind == TokKind::Word {
                    let w = tok_text(tok, code);
                    if matches!(w.to_ascii_lowercase().as_str(), "where" | "end" | "in" | "keep" | "drop" | "rename") {
                        break;
                    }
                    push(w.to_string());
                } else if tok_text(tok, code) == "(" || tok_text(tok, code) == ";" {
                    break;
                }
            }
        }
    }
    out
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ColumnMeta {
    pub name: String,
    pub is_char: bool,
    pub length: usize,
    pub format: String,
}

#[derive(Default, Clone, Debug)]
pub struct DatasetCatalog {
    pub libraries: Vec<String>,
    pub members: Arc<HashMap<String, Arc<[String]>>>,
    columns: Arc<HashMap<(String, String), Arc<[ColumnMeta]>>>,
    session: Arc<()>,
    pending_libraries: HashSet<String>,
    pending_columns: HashSet<(String, String)>,
}

impl DatasetCatalog {
    pub fn clear(&mut self) {
        self.libraries.clear();
        self.members = Default::default();
        self.columns = Default::default();
        self.clear_pending();
    }

    pub fn cached_columns_map(&self) -> HashMap<(String, String), Vec<ColumnMeta>> {
        self.columns
            .iter()
            .map(|(k, v)| (k.clone(), v.to_vec()))
            .collect()
    }

    pub(crate) fn clear_pending(&mut self) {
        self.session = Arc::new(());
        self.pending_libraries.clear();
        self.pending_columns.clear();
    }

    // 后台只读共享的成员和列。快照中的 pending 仅记下本次需要的加载请求。
    pub(crate) fn completion_snapshot(&self) -> Self {
        Self {
            libraries: self.libraries.clone(),
            members: self.members.clone(),
            columns: self.columns.clone(),
            session: self.session.clone(),
            ..Default::default()
        }
    }

    pub(crate) fn apply_completion_requests(
        &mut self,
        snapshot: Self,
        mut send: impl FnMut(&str, Option<&str>) -> bool,
    ) -> bool {
        if !Arc::ptr_eq(&self.session, &snapshot.session) { return false; }
        for lib in snapshot.pending_libraries {
            if self.claim_library_load(&lib) && !send(&lib, None) {
                self.pending_libraries.remove(&lib);
            }
        }
        for (lib, ds) in snapshot.pending_columns {
            if self.claim_columns_load(&lib, &ds) && !send(&lib, Some(&ds)) {
                self.pending_columns.remove(&(lib, ds));
            }
        }
        true
    }

    pub fn set_libraries(&mut self, libs: Vec<String>) {
        let valid: HashSet<String> = libs.iter().map(|l| l.to_ascii_uppercase()).collect();
        self.libraries = libs;
        Arc::make_mut(&mut self.members).retain(|k, _| valid.contains(k));
        Arc::make_mut(&mut self.columns).retain(|(lib, _), _| valid.contains(lib));
        self.pending_libraries.retain(|k| valid.contains(k));
        self.pending_columns.retain(|(lib, _)| valid.contains(lib));
    }

    pub fn set_members(&mut self, lib: &str, members: Vec<String>) {
        let key = lib.to_ascii_uppercase();
        if !self.libraries.iter().any(|l| l.eq_ignore_ascii_case(&key)) {
            self.libraries.push(key.clone());
        }
        Arc::make_mut(&mut self.members).insert(key.clone(), members.into());
        self.pending_libraries.remove(&key);
    }

    pub fn set_bulk_members(&mut self, groups: Vec<(String, Vec<String>)>) {
        for (lib, members) in groups {
            self.set_members(&lib, members);
        }
    }

    pub fn set_columns(&mut self, lib: &str, name: &str, cols: Vec<ColumnMeta>) {
        let key = (lib.to_ascii_uppercase(), name.to_ascii_uppercase());
        Arc::make_mut(&mut self.columns).insert(key.clone(), cols.into());
        self.pending_columns.remove(&key);
    }

    pub fn invalidate_dataset_columns(&mut self, lib: &str, name: &str) {
        let key = (lib.to_ascii_uppercase(), name.to_ascii_uppercase());
        Arc::make_mut(&mut self.columns).remove(&key);
        self.pending_columns.remove(&key);
    }

    pub fn columns_for(&self, lib: &str, name: &str) -> Option<&[ColumnMeta]> {
        let key = (lib.to_ascii_uppercase(), name.to_ascii_uppercase());
        self.columns.get(&key).map(AsRef::as_ref)
    }

    pub fn claim_library_load(&mut self, lib: &str) -> bool {
        let key = lib.to_ascii_uppercase();
        let known = self.libraries.iter().any(|l| l.eq_ignore_ascii_case(&key));
        if !known || self.members.contains_key(&key) || self.pending_libraries.contains(&key) {
            return false;
        }
        self.pending_libraries.insert(key)
    }

    pub fn claim_columns_load(&mut self, lib: &str, name: &str) -> bool {
        let lib_up = lib.to_ascii_uppercase();
        let known = lib_up == "WORK"
            || self.libraries.iter().any(|l| l.eq_ignore_ascii_case(&lib_up));
        if !known {
            return false;
        }
        let key = (lib_up, name.to_ascii_uppercase());
        if self.columns.contains_key(&key) || self.pending_columns.contains(&key) {
            return false;
        }
        self.pending_columns.insert(key)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CommentCarrier {
    Bare,
    DoubleStar,
    Block,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum CompletionCtx {
    AnnotationName {
        replace_start_byte: usize,
        prefix: String,
        carrier: CommentCarrier,
    },
    ParamName {
        spec_name: String,
        replace_start_byte: usize,
        prefix: String,
        used_params: HashSet<String>,
    },
    DatasetValue {
        replace_start_byte: usize,
        prefix: String,
    },
    BoolValue {
        replace_start_byte: usize,
        prefix: String,
    },
}

fn detect_comment_carrier(doc_before_at: &str) -> CommentCarrier {
    if let Some(open) = doc_before_at.rfind("/*") {
        let after = &doc_before_at[open + 2..];
        if !after.contains("*/") {
            return CommentCarrier::Block;
        }
    }
    let after_semi = doc_before_at
        .rsplit_once(';')
        .map_or(doc_before_at, |(_, rest)| rest);
    let mut s = after_semi;
    loop {
        s = s.trim_start();
        if let Some(rest) = s.strip_prefix("/*") {
            if let Some(close) = rest.find("*/") {
                s = &rest[close + 2..];
                continue;
            }
            return CommentCarrier::Block;
        }
        break;
    }
    if s.starts_with("**") {
        return CommentCarrier::DoubleStar;
    }
    CommentCarrier::Bare
}

fn has_closing_block_comment(after_cursor: &str) -> bool {
    let close = after_cursor.find("*/");
    let next_open = after_cursor.find("/*");
    match (close, next_open) {
        (Some(c), Some(o)) => c < o,
        (Some(_), None) => true,
        _ => false,
    }
}

fn has_closing_semicolon(after_cursor: &str) -> bool {
    for (idx, line) in after_cursor.split('\n').enumerate() {
        let trimmed = line.trim_start();
        if idx > 0 {
            let lower = trimmed.to_ascii_lowercase();
            if lower.starts_with("data ")
                || lower.starts_with("data;")
                || lower.starts_with("proc ")
                || trimmed.starts_with("**")
                || trimmed.starts_with("/*")
            {
                return false;
            }
        }
        if trimmed.contains(';') {
            return true;
        }
    }
    false
}

fn analyze_completion_context(
    doc_text: &str,
    line_before_cursor: &str,
    line_start_byte: usize,
) -> Option<CompletionCtx> {
    let at_pos = line_before_cursor.rfind('@')?;
    let after_at = &line_before_cursor[at_pos + 1..];

    // 若 `@` 之后尚未遇到 `(`：补全注解名称。
    if !after_at.contains('(') {
        if after_at
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            let at_abs = line_start_byte + at_pos;
            return Some(CompletionCtx::AnnotationName {
                replace_start_byte: at_abs,
                prefix: after_at.to_string(),
                carrier: detect_comment_carrier(&doc_text[..at_abs]),
            });
        }
        return None;
    }

    // 已经进入 `@Name(`
    let (name_part, args_part) = after_at.split_once('(')?;
    let spec_name = name_part.trim();
    if spec_name.is_empty() || args_part.contains(')') {
        return None;
    }

    // 找出已使用的参数名以及当前逗号分隔片段。
    let mut used_params = HashSet::new();
    let segments: Vec<&str> = args_part.split(',').collect();
    for seg in &segments[..segments.len().saturating_sub(1)] {
        if let Some((k, _)) = seg.split_once('=') {
            let key = k.trim().to_ascii_lowercase();
            if !key.is_empty() {
                match key.as_str() {
                    "keys" | "key" => used_params.insert("by".into()),
                    "vars" | "var" if spec_name.eq_ignore_ascii_case("CheckUniqueKey") => {
                        used_params.insert("by".into())
                    }
                    "var" => used_params.insert("vars".into()),
                    "regex" => used_params.insert("pattern".into()),
                    "in" | "exclude" => used_params.insert("values".into()),
                    "length" | "len" => used_params.insert("max".into()),
                    _ => used_params.insert(key),
                };
            }
        }
    }
    let current = segments.last().copied().unwrap_or("");
    if let Some((k, v)) = current.split_once('=') {
        let key = k.trim().to_ascii_lowercase();
        let leading_ws = v.len() - v.trim_start().len();
        let val_start_in_line = line_before_cursor.len() - v.len() + leading_ws;
        let prefix = v.trim_start().to_string();
        if matches!(key.as_str(), "ds" | "with") {
            return Some(CompletionCtx::DatasetValue {
                replace_start_byte: line_start_byte + val_start_in_line,
                prefix,
            });
        }
        if key == "allow_missing" {
            return Some(CompletionCtx::BoolValue {
                replace_start_byte: line_start_byte + val_start_in_line,
                prefix,
            });
        }
        return None;
    }

    let leading_ws = current.len() - current.trim_start().len();
    let param_start_in_line = line_before_cursor.len() - current.len() + leading_ws;
    Some(CompletionCtx::ParamName {
        spec_name: spec_name.to_string(),
        replace_start_byte: line_start_byte + param_start_in_line,
        prefix: current.trim_start().to_string(),
        used_params,
    })
}

pub(crate) fn byte_to_lsp_pos(text: &str, byte_offset: usize) -> Position {
    let clamped = floor_char_boundary(text, byte_offset);
    let before = &text[..clamped];
    let line = before.as_bytes().iter().filter(|&&b| b == b'\n').count() as u32;
    let line_start = before.rfind('\n').map_or(0, |i| i + 1);
    let character = text[line_start..clamped].encode_utf16().count() as u32;
    Position { line, character }
}

pub fn build_completion_items(
    doc_text: &str,
    cursor_offset: usize,
    catalog: &DatasetCatalog,
) -> Vec<CompletionItem> {
    let cursor = cursor_offset.min(doc_text.len());
    if !doc_text.is_char_boundary(cursor) {
        return Vec::new();
    }
    let line_start = doc_text[..cursor].rfind('\n').map_or(0, |i| i + 1);
    let line_before = &doc_text[line_start..cursor];
    let Some(ctx) = analyze_completion_context(doc_text, line_before, line_start) else {
        return Vec::new();
    };
    let end_pos = byte_to_lsp_pos(doc_text, cursor);

    match ctx {
        CompletionCtx::AnnotationName {
            replace_start_byte,
            prefix,
            carrier,
        } => {
            let start_pos = byte_to_lsp_pos(doc_text, replace_start_byte);
            let after_cursor = &doc_text[cursor..];
            let has_semi = has_closing_semicolon(after_cursor);
            let has_block_close = has_closing_block_comment(after_cursor);
            let p_lower = prefix.to_ascii_lowercase();
            ANNOTATION_SPECS
                .iter()
                .filter(|s| p_lower.is_empty() || s.name.to_ascii_lowercase().starts_with(&p_lower))
                .map(|spec| {
                    let dp = spec.default_param;
                    let new_text = match carrier {
                        CommentCarrier::Bare => format!("** @{}( {dp}= );", spec.name).replace("( ", "(").replace(" )", ")"),
                        CommentCarrier::DoubleStar => {
                            if has_semi {
                                format!("@{}({dp}=)", spec.name)
                            } else {
                                format!("@{}({dp}=);", spec.name)
                            }
                        }
                        CommentCarrier::Block => {
                            if has_block_close {
                                format!("@{}({dp}=)", spec.name)
                            } else {
                                format!("@{}({dp}=) */", spec.name)
                            }
                        }
                    };
                    CompletionItem {
                        label: format!("@{}", spec.name),
                        kind: Some(CompletionItemKind::FUNCTION),
                        detail: Some(spec.summary.to_string()),
                        documentation: Some(Documentation::String(spec.detail.to_string())),
                        filter_text: Some(format!("@{}", spec.name)),
                        text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                            range: lsp_types::Range::new(start_pos, end_pos),
                            new_text,
                        })),
                        ..Default::default()
                    }
                })
                .collect()
        }
        CompletionCtx::ParamName {
            spec_name,
            replace_start_byte,
            prefix,
            used_params,
        } => {
            let Some(spec) = find_spec(&spec_name) else {
                return Vec::new();
            };
            let start_pos = byte_to_lsp_pos(doc_text, replace_start_byte);
            let p_lower = prefix.to_ascii_lowercase();
            spec.params
                .iter()
                .filter(|p| !used_params.contains(&p.name.to_ascii_lowercase()))
                .filter(|p| p_lower.is_empty() || p.name.to_ascii_lowercase().starts_with(&p_lower))
                .map(|param| CompletionItem {
                    label: format!("{}=", param.name),
                    kind: Some(CompletionItemKind::PROPERTY),
                    detail: Some(if param.required { "必填参数" } else { "可选参数" }.to_string()),
                    documentation: Some(Documentation::String(param.description.to_string())),
                    filter_text: Some(param.name.to_string()),
                    text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                        range: lsp_types::Range::new(start_pos, end_pos),
                        new_text: format!("{}=", param.name),
                    })),
                    ..Default::default()
                })
                .collect()
        }
        CompletionCtx::DatasetValue {
            replace_start_byte,
            prefix,
        } => {
            let start_pos = byte_to_lsp_pos(doc_text, replace_start_byte);
            let p_lower = prefix.to_ascii_lowercase();
            let mut seen = HashSet::new();
            let mut candidates: Vec<(String, &'static str)> = Vec::new();

            for ds in extract_declared_datasets(doc_text) {
                if seen.insert(ds.to_ascii_lowercase()) {
                    candidates.push((ds, "当前文件数据集"));
                }
            }
            let mut lib_names: Vec<&String> = catalog.members.keys().collect();
            lib_names.sort();
            for lib in lib_names {
                if let Some(list) = catalog.members.get(lib) {
                    for ds in list.iter() {
                        let full = format!("{lib}.{ds}");
                        if seen.insert(full.to_ascii_lowercase()) {
                            candidates.push((full, "工作区数据集"));
                        }
                    }
                }
            }
            for lib in &catalog.libraries {
                let lib_dot = format!("{lib}.");
                if seen.insert(lib_dot.to_ascii_lowercase()) {
                    candidates.push((lib_dot, "逻辑库"));
                }
            }

            candidates
                .into_iter()
                .filter(|(name, _)| {
                    p_lower.is_empty() || name.to_ascii_lowercase().contains(&p_lower)
                })
                .take(80)
                .map(|(name, src)| CompletionItem {
                    label: name.clone(),
                    kind: Some(if name.ends_with('.') {
                        CompletionItemKind::MODULE
                    } else {
                        CompletionItemKind::STRUCT
                    }),
                    detail: Some(src.to_string()),
                    filter_text: Some(name.clone()),
                    text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                        range: lsp_types::Range::new(start_pos, end_pos),
                        new_text: name,
                    })),
                    ..Default::default()
                })
                .collect()
        }
        CompletionCtx::BoolValue {
            replace_start_byte,
            prefix,
        } => {
            let start_pos = byte_to_lsp_pos(doc_text, replace_start_byte);
            let p_lower = prefix.to_ascii_lowercase();
            [("true", "豁免空值（默认）"), ("false", "空值视为不合格")]
                .into_iter()
                .filter(|(val, _)| p_lower.is_empty() || val.starts_with(&p_lower))
                .map(|(val, desc)| CompletionItem {
                    label: val.to_string(),
                    kind: Some(CompletionItemKind::VALUE),
                    detail: Some(desc.to_string()),
                    filter_text: Some(val.to_string()),
                    text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                        range: lsp_types::Range::new(start_pos, end_pos),
                        new_text: val.to_string(),
                    })),
                    ..Default::default()
                })
                .collect()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_snapshot_shares_metadata_and_rechecks_pending_per_session() {
        let mut cat = DatasetCatalog::default();
        cat.set_libraries(vec!["WORK".into(), "RAW".into()]);
        cat.set_members("WORK", vec!["A".into()]);
        cat.set_columns("WORK", "A", vec![]);
        let mut snap = cat.completion_snapshot();
        assert!(Arc::ptr_eq(&cat.members, &snap.members));
        assert!(Arc::ptr_eq(&cat.columns, &snap.columns));
        cat.set_members("WORK", vec!["B".into()]);
        cat.invalidate_dataset_columns("WORK", "A");
        assert_eq!(snap.members["WORK"][0], "A");
        assert!(snap.columns_for("work", "a").is_some());
        assert!(snap.claim_library_load("raw"));
        assert!(snap.claim_columns_load("work", "b"));
        let mut attempts = Vec::new();
        for success in [false, true] {
            assert!(cat.apply_completion_requests(snap.clone(), |lib, name| {
                attempts.push((lib.to_string(), name.map(str::to_owned)));
                success
            }));
        }
        assert_eq!(attempts.len(), 4);
        assert_eq!(attempts[0], ("RAW".into(), None));
        assert_eq!(attempts[1], ("WORK".into(), Some("B".into())));
        assert!(cat.completion_snapshot().claim_library_load("RAW"));
        assert!(cat.apply_completion_requests(snap.clone(), |_, _| panic!("duplicate")));
        cat.set_members("raw", vec![]);
        cat.set_columns("work", "b", vec![]);
        assert!(cat.apply_completion_requests(snap.clone(), |_, _| panic!("already loaded")));
        cat.clear_pending();
        assert!(!cat.apply_completion_requests(snap, |_, _| panic!("stale")));
        assert!(cat.columns_for("work", "b").is_some());
        let snap = cat.completion_snapshot();
        cat.clear();
        assert!(!cat.apply_completion_requests(snap, |_, _| panic!("previous session")));
    }

    #[test]
    fn parses_double_star_and_block_annotations_only() {
        let r1 = parse_comment_annotations("** @CheckRowNumberConsistency(ds=work.a, with=raw.dm);");
        assert_eq!(r1.len(), 1);
        assert_eq!(r1[0].0, "CheckRowNumberConsistency");
        assert_eq!(r1[0].1, vec![("ds".into(), "work.a".into()), ("with".into(), "raw.dm".into())]);

        let r2 = parse_comment_annotations("**@CheckRowNumberConsistency(with='raw.dm',);");
        assert_eq!(r2.len(), 1);
        assert_eq!(r2[0].1, vec![("with".into(), "raw.dm".into())]);

        let r3 = parse_comment_annotations("/* @CheckRowNumberConsistency(with = &src.) */");
        assert_eq!(r3.len(), 1);
        assert_eq!(r3[0].1, vec![("with".into(), "&src.".into())]);

        // 同一注释内多条注解（单行及多行）
        let multi_ds = parse_comment_annotations(
            "** @CheckRowNumberConsistency(with=raw.dm)\n   @CheckEnum(vars=sex, values='F, M');",
        );
        assert_eq!(multi_ds.len(), 2);
        assert_eq!(multi_ds[0].0, "CheckRowNumberConsistency");
        assert_eq!(multi_ds[1].0, "CheckEnum");

        let multi_blk = parse_comment_annotations(
            "/*\n * @CheckRowNumberConsistency(with=raw.dm)\n * @CheckEnum(vars=sex, values='F, M')\n */",
        );
        assert_eq!(multi_blk.len(), 2);
        assert_eq!(multi_blk[0].0, "CheckRowNumberConsistency");
        assert_eq!(multi_blk[1].0, "CheckEnum");

        // 单星注释、宏注释及普通注释均不应解析为注解
        assert!(parse_comment_annotations("* @CheckRowNumberConsistency(with=raw.dm);").is_empty());
        assert!(parse_comment_annotations("%* @CheckRowNumberConsistency(with=raw.dm);").is_empty());
        assert!(parse_comment_annotations("/* 普通注释 @author 张三 */").is_empty());
        assert!(parse_comment_annotations("** 普通注释 @author 张三;").is_empty());
        assert!(parse_comment_annotations("** @CheckRowNumberConsistency(with=a) 其他文字;").is_empty());
    }

    #[test]
    fn infers_default_ds_for_data_proc_sort_proc_sql_and_proc_means() {
        let data_exp = expand_annotations(
            "** @CheckRowNumberConsistency(with=raw.dm);\ndata work.dm1(keep=usubjid);\n  set raw.dm;\nrun;\n",
        );
        assert_eq!(data_exp.annotation_count, 1);
        assert!(data_exp.diagnostics.is_empty());
        assert!(data_exp.code.contains("%_saside_chk_nobs(ds=work.dm1, with=raw.dm, line=1);"));

        let sort_exp = expand_annotations(
            "** @CheckRowNumberConsistency(with=raw.ae);\nproc sort data=raw.ae out=work.ae_s;\n  by usubjid;\nrun;\n",
        );
        assert!(sort_exp.code.contains("%_saside_chk_nobs(ds=work.ae_s, with=raw.ae, line=1);"));

        let sort_inplace = expand_annotations(
            "** @CheckRowNumberConsistency(with=raw.ae);\nproc sort data=work.ae;\n  by usubjid;\nrun;\n",
        );
        assert!(sort_inplace.code.contains("%_saside_chk_nobs(ds=work.ae, with=raw.ae, line=1);"));

        let sql_exp = expand_annotations(
            "** @CheckRowNumberConsistency(with=raw.dm);\nproc sql;\n  create table work.dm_sql as select * from raw.dm;\nquit;\n",
        );
        assert!(sql_exp.code.contains("%_saside_chk_nobs(ds=work.dm_sql, with=raw.dm, line=1);"));

        let means_exp = expand_annotations(
            "** @CheckRowNumberConsistency(with=raw.lb);\nproc means data=raw.lb noprint;\n  var aval;\n  output out=work.lb_stat mean=m;\nrun;\n",
        );
        assert!(means_exp.code.contains("%_saside_chk_nobs(ds=work.lb_stat, with=raw.lb, line=1);"));
    }

    #[test]
    fn expands_check_after_step_end_and_preserves_user_code() {
        let src = "** @CheckRowNumberConsistency(with=sashelp.class);\ndata work.c1;\n  set sashelp.class;\nrun;\ndata work.c2;\n  set work.c1;\nrun;\n";
        let exp = expand_annotations(src);
        assert_eq!(exp.annotation_count, 1);
        assert!(exp.diagnostics.is_empty());
        let call_pos = exp.code.find("%_saside_chk_nobs(ds=work.c1").unwrap();
        let c1_run = exp.code.find("set sashelp.class;\nrun;").unwrap();
        let c2_pos = exp.code.find("data work.c2;").unwrap();
        assert!(call_pos > c1_run && call_pos < c2_pos);
        assert!(exp.code.contains("data work.c1;\n  set sashelp.class;\nrun;"));
    }

    #[test]
    fn reports_diagnostics_for_missing_with_unknown_name_or_uninferrable_ds() {
        let e1 = expand_annotations("** @UnknownCheck(with=a);\ndata b; set a; run;");
        assert_eq!(e1.annotation_count, 0);
        assert_eq!(e1.diagnostics.len(), 1);
        assert!(e1.diagnostics[0].message.contains("未知注解"));

        let e2 = expand_annotations("** @CheckRowNumberConsistency(ds=work.b);\ndata work.b; set a; run;");
        assert_eq!(e2.annotation_count, 0);
        assert_eq!(e2.diagnostics.len(), 1);
        assert!(e2.diagnostics[0].message.contains("with="));

        let e3 = expand_annotations("** @CheckRowNumberConsistency(with=a);\ndata _null_; set a; run;");
        assert_eq!(e3.annotation_count, 0);
        assert_eq!(e3.diagnostics.len(), 1);
        assert!(e3.diagnostics[0].message.contains("ds="));
    }

    #[test]
    fn prepend_adjacent_annotations_captures_comments_above_selection() {
        let full = "/* 头部说明 */\n** @CheckRowNumberConsistency(with=raw.dm);\ndata work.dm1;\n  set raw.dm;\nrun;\n";
        let start = full.find("data work.dm1;").unwrap();
        let sel = "data work.dm1;\n  set raw.dm;\nrun;";
        let combined = prepend_adjacent_annotations(full, start, sel);
        assert!(combined.starts_with("** @CheckRowNumberConsistency(with=raw.dm);\ndata work.dm1;"));
    }

    #[test]
    fn completion_candidates_cover_annotation_params_and_datasets() {
        let mut catalog = DatasetCatalog::default();
        catalog.set_libraries(vec!["RAW".into(), "WORK".into()]);
        catalog.set_members("RAW", vec!["DM".into(), "AE".into()]);

        // 1. 裸输入 `@Check` -> 命中全部 9 个注解，默认插入 `** @...;` 模板
        let bare = "@Check";
        let items = build_completion_items(bare, bare.len(), &catalog);
        assert_eq!(items.len(), 9);
        let row_item = items
            .iter()
            .find(|i| i.label == "@CheckRowNumberConsistency")
            .unwrap();
        match row_item.text_edit.as_ref().unwrap() {
            CompletionTextEdit::Edit(e) => assert_eq!(e.new_text, "** @CheckRowNumberConsistency(with=);"),
            _ => panic!("expected Edit"),
        }

        // 2. `** ` 内输入 `@` -> 补全注解本体并带分号（若行尾已有 `;` 则不重复添加）
        let in_cmt = "** @";
        let items = build_completion_items(in_cmt, in_cmt.len(), &catalog);
        match items[0].text_edit.as_ref().unwrap() {
            CompletionTextEdit::Edit(e) => assert_eq!(e.new_text, "@CheckRowNumberConsistency(with=);"),
            _ => panic!("expected Edit"),
        }
        let in_cmt_semi = "** @;";
        let items = build_completion_items(in_cmt_semi, 4, &catalog);
        match items[0].text_edit.as_ref().unwrap() {
            CompletionTextEdit::Edit(e) => assert_eq!(e.new_text, "@CheckRowNumberConsistency(with=)"),
            _ => panic!("expected Edit"),
        }

        // 块注释 `/* @` 补全注解本体并闭合 `*/`（若行尾已有 `*/` 则不重复添加）
        let in_block = "/* @";
        let items = build_completion_items(in_block, in_block.len(), &catalog);
        match items[0].text_edit.as_ref().unwrap() {
            CompletionTextEdit::Edit(e) => assert_eq!(e.new_text, "@CheckRowNumberConsistency(with=) */"),
            _ => panic!("expected Edit"),
        }
        let in_block_closed = "/* @ */";
        let items = build_completion_items(in_block_closed, 4, &catalog);
        match items[0].text_edit.as_ref().unwrap() {
            CompletionTextEdit::Edit(e) => assert_eq!(e.new_text, "@CheckRowNumberConsistency(with=)"),
            _ => panic!("expected Edit"),
        }

        // 3. 参数名补全（排除已填参数）
        let param_line = "** @CheckRowNumberConsistency(with=raw.dm, ";
        let items = build_completion_items(param_line, param_line.len(), &catalog);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].label, "ds=");

        // 4. 数据集值补全（含当前文件与工作区）
        let doc = "data work.dm1;\n  set raw.dm;\nrun;\n** @CheckRowNumberConsistency(with=raw.";
        let items = build_completion_items(doc, doc.len(), &catalog);
        let labels: Vec<&str> = items.iter().map(|i| i.label.as_str()).collect();
        assert!(labels.contains(&"raw.dm"));
        assert!(labels.contains(&"RAW.AE"));
    }

    #[test]
    fn iso8601_date_validation_matches_all_rules() {
        let valid = [
            "",
            "   ",
            "2020",
            "2020   ",
            "2020-01",
            "2020-12",
            "2020-01-01",
            "2020-02-29",
            "2020-01-01T00",
            "2020-01-01T01",
            "2020-01-01T23",
            "2020-01-01T01:01",
            "2020-01-01T23:59",
            "2020---01",
            "--01",
            "----01",
            "--01-01",
            "--02-29",
            "2020-01--T01",
            "2020----T01",
            "-----T01",
            "2020-01-01T-:01",
            "2020-01--T-:01",
            "-----T-:01",
            "----01T-:01",
        ];
        for v in valid {
            assert!(is_valid_iso8601_date(v), "expected valid: {v:?}");
        }

        let invalid = [
            "-",
            "2020--",
            "2020-01--",
            "2020----",
            "---",
            "-----",
            "2020-1",
            "2020-01-1",
            "2020-01-01T1",
            "2020-01-01T01:1",
            "2020-01-01T-",
            "2020-01-01T01:-",
            "2020-01-01T-:-",
            "2020-01--T-",
            "-----T-",
            "-----T01:-",
            "2021-02-29",
            "2020-04-31",
            "--02-30",
            "---02-29",
            "2020-00",
            "2020-13",
            "2020-01-00",
            "2020-01-32",
            "2020-01-01T24",
            "2020-01-01T01:60",
            "2020-01-01T01:01:01",
            "2020/01/01",
            " 2020",
        ];
        for v in invalid {
            assert!(!is_valid_iso8601_date(v), "expected invalid: {v:?}");
        }
    }

    #[test]
    fn expands_iso8601_annotation_and_completes_params() {
        let e1 = expand_annotations(
            "** @CheckIso8601Date(vars=aestdtc aeendtc);\ndata work.ae;\n  set raw.ae;\nrun;\n",
        );
        assert_eq!(e1.annotation_count, 1);
        assert!(e1.diagnostics.is_empty());
        assert!(e1.code.contains("%macro _saside_chk_iso8601"));
        assert!(!e1.code.contains("%macro _saside_chk_nobs"));
        assert!(e1.code.contains("%_saside_chk_iso8601(ds=work.ae, vars=aestdtc aeendtc, line=1);"));

        let e2 = expand_annotations(
            "/* @CheckIso8601Date(ds=work.ae, var=aestdtc) */\ndata _null_; run;",
        );
        assert_eq!(e2.annotation_count, 1);
        assert!(e2.diagnostics.is_empty());
        assert!(e2.code.contains("%_saside_chk_iso8601(ds=work.ae, vars=aestdtc, line=1);"));

        let e3 = expand_annotations("** @CheckIso8601Date(ds=work.ae);\ndata work.ae; run;");
        assert_eq!(e3.annotation_count, 0);
        assert!(e3.diagnostics[0].message.contains("vars="));

        let catalog = DatasetCatalog::default();
        let items = build_completion_items("@CheckIso", 9, &catalog);
        assert_eq!(items.len(), 1);
        match items[0].text_edit.as_ref().unwrap() {
            CompletionTextEdit::Edit(e) => assert_eq!(e.new_text, "** @CheckIso8601Date(vars=);"),
            _ => panic!("expected Edit"),
        }

        let params = build_completion_items("** @CheckIso8601Date(var=aestdtc, ", 34, &catalog);
        assert_eq!(params.len(), 1);
        assert_eq!(params[0].label, "ds=");
    }

    #[test]
    fn parses_enum_values_with_pipe_comma_space_and_quotes() {
        assert_eq!(parse_enum_values("F, M"), vec!["F", "M"]);
        assert_eq!(parse_enum_values("男|女"), vec!["男", "女"]);
        assert_eq!(parse_enum_values("1 2 3"), vec!["1", "2", "3"]);
        assert_eq!(parse_enum_values("A, B"), vec!["A", "B"]);
        let (_, args, _) =
            parse_comment_annotations("** @CheckRegex(vars=x, pattern='^[A-Z]{2}-[0-9]{1,3}$');")
                .into_iter()
                .next()
                .unwrap();
        assert_eq!(args[1].1, "^[A-Z]{2}-[0-9]{1,3}$");
    }

    #[test]
    fn expands_regex_enum_and_not_enum_annotations_with_diagnostics_and_completion() {
        let rx = expand_annotations(
            "** @CheckRegex(vars=subjid, pattern='^[A-Z]{2}-[0-9]{1,3}$');\ndata work.dm; set raw.dm; run;\n",
        );
        assert_eq!(rx.annotation_count, 1);
        assert!(rx.diagnostics.is_empty());
        assert!(rx.code.contains("%macro _saside_chk_regex"));
        assert!(!rx.code.contains("%macro _saside_chk_enum"));
        assert!(rx.code.contains("call symputx('_saside_rx_pat', '^[A-Z]{2}-[0-9]{1,3}$', 'G');"));
        assert!(rx.code.contains("%_saside_chk_regex(ds=work.dm, vars=subjid, allow_missing=1, line=1);"));

        let en = expand_annotations(
            "/* @CheckEnum(vars=sex, values='F, M', allow_missing=false) */\ndata work.dm; set raw.dm; run;\n",
        );
        assert_eq!(en.annotation_count, 1);
        assert!(en.diagnostics.is_empty());
        assert!(en.code.contains("%macro _saside_chk_enum"));
        assert!(en.code.contains("call symputx('_saside_ev1', 'F', 'G');"));
        assert!(en.code.contains("call symputx('_saside_ev2', 'M', 'G');"));
        assert!(en.code.contains("mode=IN, allow_missing=0, nvals=2"));

        let ne = expand_annotations(
            "** @CheckNotEnum(vars=flag, values='U, UNKNOWN');\ndata work.dm; set raw.dm; run;\n",
        );
        assert_eq!(ne.annotation_count, 1);
        assert!(ne.diagnostics.is_empty());
        assert!(ne.code.contains("mode=NOTIN, allow_missing=1, nvals=2"));

        // 诊断检查
        let bad_rx = expand_annotations("** @CheckRegex(vars=x);\ndata work.a; run;");
        assert!(bad_rx.diagnostics[0].message.contains("pattern="));
        let bad_en = expand_annotations("** @CheckEnum(vars=x);\ndata work.a; run;");
        assert!(bad_en.diagnostics[0].message.contains("values="));
        let bad_bool = expand_annotations(
            "** @CheckEnum(vars=x, values='F, M', allow_missing=maybe);\ndata work.a; run;",
        );
        assert!(bad_bool.diagnostics[0].message.contains("allow_missing"));

        // 补全检查：布尔值与别名去重
        let catalog = DatasetCatalog::default();
        let bool_items = build_completion_items(
            "** @CheckEnum(vars=sex, values='F, M', allow_missing=",
            53,
            &catalog,
        );
        assert_eq!(bool_items.len(), 2);
        assert_eq!(bool_items[0].label, "true");
        assert_eq!(bool_items[1].label, "false");
        let after_alias = build_completion_items("** @CheckEnum(var=sex, in='F, M', ", 34, &catalog);
        let labels: Vec<&str> = after_alias.iter().map(|i| i.label.as_str()).collect();
        assert!(!labels.contains(&"vars="));
        assert!(!labels.contains(&"values="));
        assert!(labels.contains(&"allow_missing="));
        assert!(labels.contains(&"ds="));
    }

    #[test]
    fn supports_multiple_annotations_on_single_data_or_proc_step() {
        // 1. 同一多行 `/* ... */` 注释中挂多个注解到单个 data 步
        let blk_src = concat!(
            "/*\n",
            " * @CheckRowNumberConsistency(with=raw.dm)\n",
            " * @CheckEnum(vars=sex, values='F, M')\n",
            " * @CheckIso8601Date(vars=rfstdtc)\n",
            " */\n",
            "data work.dm1;\n",
            "  set raw.dm;\n",
            "run;\n",
        );
        let blk_exp = expand_annotations(blk_src);
        assert_eq!(blk_exp.annotation_count, 3);
        assert!(blk_exp.diagnostics.is_empty(), "{:?}", blk_exp.diagnostics);
        assert!(blk_exp.code.contains("%_saside_chk_nobs(ds=work.dm1, with=raw.dm, line=2);"));
        assert!(blk_exp.code.contains("mode=IN, allow_missing=1, nvals=2, line=3);"));
        assert!(blk_exp.code.contains("%_saside_chk_iso8601(ds=work.dm1, vars=rfstdtc, line=4);"));

        // 2. 同一多行 `** ... ;` 注释中挂多个注解到单个 proc sql 步
        let ds_src = concat!(
            "** @CheckRowNumberConsistency(with=raw.ae)\n",
            "   @CheckNotEnum(vars=flag, values='U, UNKNOWN');\n",
            "proc sql;\n",
            "  create table work.ae1 as select * from raw.ae;\n",
            "quit;\n",
        );
        let ds_exp = expand_annotations(ds_src);
        assert_eq!(ds_exp.annotation_count, 2);
        assert!(ds_exp.diagnostics.is_empty(), "{:?}", ds_exp.diagnostics);
        assert!(ds_exp.code.contains("%_saside_chk_nobs(ds=work.ae1, with=raw.ae, line=1);"));
        assert!(ds_exp.code.contains("mode=NOTIN, allow_missing=1, nvals=2, line=2);"));

        // 3. 混合堆叠 `**` + 普通注释 + `/* */` 挂到同一 data 步
        let stacked = concat!(
            "** @CheckRowNumberConsistency(with=raw.dm);\n",
            "/* 普通说明注释 */\n",
            "/* @CheckEnum(vars=sex, values='F, M') */\n",
            "data work.dm2;\n",
            "  set raw.dm;\n",
            "run;\n",
        );
        let st_exp = expand_annotations(stacked);
        assert_eq!(st_exp.annotation_count, 2);
        assert!(st_exp.diagnostics.is_empty());

        // 4. 多行注释内的自动补全不重复添加 `*/` 或 `;`
        let catalog = DatasetCatalog::default();
        let ml_block = "/*\n * @CheckEnum(vars=sex, values='F, M')\n * @CheckRow\n */";
        let cur = ml_block.find("@CheckRow").unwrap() + "@CheckRow".len();
        let items = build_completion_items(ml_block, cur, &catalog);
        assert_eq!(items.len(), 1);
        match items[0].text_edit.as_ref().unwrap() {
            CompletionTextEdit::Edit(e) => {
                assert_eq!(e.new_text, "@CheckRowNumberConsistency(with=)");
            }
            _ => panic!("expected Edit"),
        }

        let ml_ds = "** @CheckEnum(vars=sex, values='F, M')\n   @CheckRow\n;";
        let cur_ds = ml_ds.find("@CheckRow").unwrap() + "@CheckRow".len();
        let items_ds = build_completion_items(ml_ds, cur_ds, &catalog);
        assert_eq!(items_ds.len(), 1);
        match items_ds[0].text_edit.as_ref().unwrap() {
            CompletionTextEdit::Edit(e) => {
                assert_eq!(e.new_text, "@CheckRowNumberConsistency(with=)");
            }
            _ => panic!("expected Edit"),
        }

        // 5. F3 选区运行自动吸附多条紧邻注解
        let start = stacked.find("data work.dm2;").unwrap();
        let combined = prepend_adjacent_annotations(stacked, start, "data work.dm2;\n  set raw.dm;\nrun;");
        assert!(combined.contains("@CheckRowNumberConsistency"));
        assert!(combined.contains("@CheckEnum"));
    }

    #[test]
    fn expands_max_length_annotation_with_default_200_custom_max_and_all_vars() {
        // 1. 省略 vars 和 max -> 默认 _ALL_ 和 200
        let src_default = concat!(
            "** @CheckMaxLength();\n",
            "data work.dm_len;\n",
            "  set raw.dm;\n",
            "run;\n",
        );
        let exp = expand_annotations(src_default);
        assert_eq!(exp.annotation_count, 1);
        assert!(exp.diagnostics.is_empty(), "{:?}", exp.diagnostics);
        assert!(exp.code.contains("%macro _saside_chk_maxlen("));
        assert!(exp
            .code
            .contains("%_saside_chk_maxlen(ds=work.dm_len, vars=_ALL_, max=200, line=1);"));

        // 2. 自定义别名 var= 与 length= 以及显式 _char_
        let src_custom = concat!(
            "/* @CheckMaxLength(var=aeterm, length=40) */\n",
            "** @CheckMaxLength(vars=_char_, max=100);\n",
            "data work.ae_len;\n",
            "  set raw.ae;\n",
            "run;\n",
        );
        let exp2 = expand_annotations(src_custom);
        assert_eq!(exp2.annotation_count, 2);
        assert!(exp2.diagnostics.is_empty(), "{:?}", exp2.diagnostics);
        assert!(exp2
            .code
            .contains("%_saside_chk_maxlen(ds=work.ae_len, vars=aeterm, max=40, line=1);"));
        assert!(exp2
            .code
            .contains("%_saside_chk_maxlen(ds=work.ae_len, vars=_ALL_, max=100, line=2);"));

        // 3. 无效 max=0 / max=abc 产生诊断
        let src_bad = concat!(
            "** @CheckMaxLength(max=0);\n",
            "** @CheckMaxLength(max=abc);\n",
            "data work.bad_len;\n",
            "  set raw.ae;\n",
            "run;\n",
        );
        let exp_bad = expand_annotations(src_bad);
        assert_eq!(exp_bad.annotation_count, 0);
        assert_eq!(exp_bad.diagnostics.len(), 2);

        // 4. 补全 @CheckMax 以及 length= 别名去重
        let catalog = DatasetCatalog::default();
        let ml_items = build_completion_items("** @CheckMax", "** @CheckMax".len(), &catalog);
        assert_eq!(ml_items.len(), 1);
        assert_eq!(ml_items[0].label, "@CheckMaxLength");

        let param_src = "** @CheckMaxLength(length=50, ";
        let p_items = build_completion_items(param_src, param_src.len(), &catalog);
        let labels: Vec<&str> = p_items.iter().map(|i| i.label.as_str()).collect();
        assert!(!labels.contains(&"max="));
        assert!(labels.contains(&"vars="));
        assert!(labels.contains(&"ds="));
    }

    #[test]
    fn handles_utf8_bom_and_non_ascii_code_without_panicking() {
        // 1. UTF-8 BOM 开头的普通 SAS 代码
        let bom_plain = "\u{feff}data work.a;\n  set sashelp.class;\nrun;\n";
        let exp_plain = expand_annotations(bom_plain);
        assert_eq!(exp_plain.annotation_count, 0);
        assert!(exp_plain.diagnostics.is_empty());

        // 2. UTF-8 BOM 开头紧跟 ** @CheckMaxLength();
        let bom_ann = "\u{feff}** @CheckMaxLength();\ndata work.a;\n  set sashelp.class;\nrun;\n";
        let exp_bom = expand_annotations(bom_ann);
        assert_eq!(exp_bom.annotation_count, 1);
        assert!(exp_bom.diagnostics.is_empty(), "{:?}", exp_bom.diagnostics);
        assert!(exp_bom
            .code
            .contains("%_saside_chk_maxlen(ds=work.a, vars=_ALL_, max=200, line=1);"));
        assert!(!exp_bom.code.contains('\u{feff}'));

        // 3. 引号/注释外的中文、全角空格、全角标点与尾随含分号块注释
        let mixed = "\u{feff}%put 开始运行中文;\ntitle 人口统计学；;\n\u{3000}** @CheckEnum(vars=sex, values='男|女');\ndata work.dm;\n  set raw.dm;\nrun /* a;b */;\n";
        let exp_mixed = expand_annotations(mixed);
        assert_eq!(exp_mixed.annotation_count, 1);
        assert!(exp_mixed.diagnostics.is_empty(), "{:?}", exp_mixed.diagnostics);
        assert!(!exp_mixed.code.contains('\u{feff}'));
        let run_comment_end = exp_mixed.code.find("run /* a;b */;").unwrap() + "run /* a;b */;".len();
        let call_pos = exp_mixed.code.find("%_saside_chk_enum(").unwrap();
        assert!(
            call_pos > run_comment_end,
            "annotation call inserted before trailing comment end:\n{}",
            exp_mixed.code
        );

        let datasets = extract_declared_datasets(mixed);
        assert!(datasets.iter().any(|d| d.eq_ignore_ascii_case("work.dm")), "{datasets:?}");
        assert!(datasets.iter().any(|d| d.eq_ignore_ascii_case("raw.dm")), "{datasets:?}");

        // 4. 在含 BOM 与中文的文档中触发补全（with=）不崩溃
        let comp_doc = "\u{feff}%put 中文;\n** @CheckRowNumberConsistency(with=);\ndata work.dm;\n  set raw.dm;\nrun;\n";
        let cur = comp_doc.find("with=").unwrap() + "with=".len();
        let items = build_completion_items(comp_doc, cur, &DatasetCatalog::default());
        assert!(items.iter().any(|i| i.label.eq_ignore_ascii_case("raw.dm")));

        // 5. 传入落在多字节 UTF-8 字符内部的字节偏移也不 panic
        let prep = prepend_adjacent_annotations(bom_ann, 1, "data work.a;\nrun;");
        assert_eq!(prep, "data work.a;\nrun;");
    }

    #[test]
    fn expands_unique_key_not_empty_and_no_missing_annotations() {
        // 1. 单步堆叠三条注解（含空 ds= 自动推断及省略括号写法）
        let stacked = concat!(
            "** @CheckUniqueKey(ds=, by=usubjid visitnum);\n",
            "** @CheckNotEmpty(ds=);\n",
            "** @CheckNotEmpty;\n",
            "/* @CheckNoMissing(ds=, vars=usubjid trt01p) */\n",
            "data work.vs1;\n",
            "  set raw.vs;\n",
            "run;\n",
        );
        let exp = expand_annotations(stacked);
        assert_eq!(exp.annotation_count, 4);
        assert!(exp.diagnostics.is_empty(), "{:?}", exp.diagnostics);
        assert!(exp.code.contains("%macro _saside_chk_unique("));
        assert!(exp.code.contains("%macro _saside_chk_notempty("));
        assert!(exp.code.contains("%macro _saside_chk_nomiss("));
        assert!(exp
            .code
            .contains("%_saside_chk_unique(ds=work.vs1, by=usubjid visitnum, line=1);"));
        assert!(exp
            .code
            .contains("%_saside_chk_notempty(ds=work.vs1, line=2);"));
        assert!(exp
            .code
            .contains("%_saside_chk_notempty(ds=work.vs1, line=3);"));
        assert!(exp
            .code
            .contains("%_saside_chk_nomiss(ds=work.vs1, vars=usubjid trt01p, line=4);"));

        // 2. 显式 ds= 与别名（keys=、var=、逗号分隔的引号列表）
        let aliases = concat!(
            "** @CheckUniqueKey(ds=raw.vs, keys='usubjid, visitnum');\n",
            "** @CheckNoMissing(ds=raw.adsl, var=usubjid);\n",
            "options notes;\n",
        );
        let exp2 = expand_annotations(aliases);
        assert_eq!(exp2.annotation_count, 2);
        assert!(exp2.diagnostics.is_empty(), "{:?}", exp2.diagnostics);
        assert!(exp2
            .code
            .contains("%_saside_chk_unique(ds=raw.vs, by=usubjid visitnum, line=1);"));
        assert!(exp2
            .code
            .contains("%_saside_chk_nomiss(ds=raw.adsl, vars=usubjid, line=2);"));

        // 3. 缺少必填参数产生诊断
        let missing = concat!(
            "** @CheckUniqueKey(ds=work.vs);\n",
            "** @CheckNoMissing(ds=work.adsl);\n",
            "data work.x; set raw.x; run;\n",
        );
        let exp_miss = expand_annotations(missing);
        assert_eq!(exp_miss.annotation_count, 0);
        assert_eq!(exp_miss.diagnostics.len(), 2);

        // 4. 自动补全前缀、别名去重与数据集值补全
        let mut catalog = DatasetCatalog::default();
        catalog.set_libraries(vec!["RAW".into()]);
        catalog.set_members("RAW", vec!["DM".into()]);

        let u_items = build_completion_items("** @CheckU", "** @CheckU".len(), &catalog);
        assert_eq!(u_items.len(), 1);
        assert_eq!(u_items[0].label, "@CheckUniqueKey");

        let ne_items = build_completion_items("** @CheckNotE", "** @CheckNotE".len(), &catalog);
        assert!(ne_items.iter().any(|i| i.label == "@CheckNotEmpty"));

        let nm_items = build_completion_items("** @CheckNoM", "** @CheckNoM".len(), &catalog);
        assert_eq!(nm_items.len(), 1);
        assert_eq!(nm_items[0].label, "@CheckNoMissing");

        let key_param = "** @CheckUniqueKey(keys=usubjid, ";
        let kp_items = build_completion_items(key_param, key_param.len(), &catalog);
        let kp_labels: Vec<&str> = kp_items.iter().map(|i| i.label.as_str()).collect();
        assert!(!kp_labels.contains(&"by="));
        assert!(kp_labels.contains(&"ds="));

        let ds_src = "** @CheckNotEmpty(ds=RAW.";
        let ds_items = build_completion_items(ds_src, ds_src.len(), &catalog);
        assert!(ds_items.iter().any(|i| i.label == "RAW.DM"));
    }
}
