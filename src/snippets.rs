//! 用户自定义代码片段（Code Snippets）：持久化、唯一性校验、Tab 展开与缩进规范化。

use std::collections::HashSet;
use std::ops::Range;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::projects::data_dir;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CodeSnippet {
    pub trigger: String,
    #[serde(default)]
    pub description: String,
    pub body: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnippetExpansion {
    pub replace_range: Range<usize>,
    pub replacement: String,
    pub caret_offset: usize,
}

pub fn snippets_file() -> PathBuf {
    data_dir().join("snippets.json")
}

pub fn default_snippets() -> Vec<CodeSnippet> {
    vec![
        CodeSnippet {
            trigger: "sql".into(),
            description: "PROC SQL 查询模板".into(),
            body: "proc sql;\n    create table $0 as\n    select *\n    from ;\nquit;".into(),
        },
        CodeSnippet {
            trigger: "sort".into(),
            description: "PROC SORT 排序模板".into(),
            body: "proc sort data=$0 out=;\n    by ;\nrun;".into(),
        },
        CodeSnippet {
            trigger: "data".into(),
            description: "DATA 步模板".into(),
            body: "data $0;\n    set ;\nrun;".into(),
        },
        CodeSnippet {
            trigger: "freq".into(),
            description: "PROC FREQ 频数分析模板".into(),
            body: "proc freq data=$0;\n    tables  / missing;\nrun;".into(),
        },
        CodeSnippet {
            trigger: "means".into(),
            description: "PROC MEANS 描述统计模板".into(),
            body: "proc means data=$0 n mean std min median max;\n    var ;\nrun;".into(),
        },
    ]
}

fn normalize_newlines(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

pub fn load_from(path: &Path) -> Result<Vec<CodeSnippet>, String> {
    if !path.exists() {
        return Ok(default_snippets());
    }
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("无法读取 {}: {e}", path.display()))?;
    if text.trim().is_empty() {
        return Ok(Vec::new());
    }
    let raw: Vec<CodeSnippet> =
        serde_json::from_str(&text).map_err(|e| format!("snippets.json 格式错误: {e}"))?;
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(raw.len());
    for mut item in raw {
        let trigger = item.trigger.trim().to_string();
        let body = normalize_newlines(&item.body);
        if trigger.is_empty()
            || trigger.len() > 64
            || trigger.chars().any(char::is_whitespace)
            || !trigger.chars().all(is_trigger_char)
            || body.trim().is_empty()
        {
            continue;
        }
        if !seen.insert(trigger.to_ascii_lowercase()) {
            continue;
        }
        item.trigger = trigger;
        item.description = item.description.trim().to_string();
        item.body = body;
        out.push(item);
    }
    Ok(out)
}

pub fn save_to(path: &Path, snippets: &[CodeSnippet]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("无法创建目录: {e}"))?;
    }
    let text = serde_json::to_string_pretty(snippets).map_err(|e| format!("序列化失败: {e}"))?;
    std::fs::write(path, format!("{text}\n")).map_err(|e| format!("写入 snippets.json 失败: {e}"))
}

#[allow(dead_code)]
pub fn load() -> Result<Vec<CodeSnippet>, String> {
    load_from(&snippets_file())
}

#[allow(dead_code)]
pub fn save(snippets: &[CodeSnippet]) -> Result<(), String> {
    save_to(&snippets_file(), snippets)
}

pub fn is_trigger_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '%' | '@')
}

pub fn validate_snippet(
    snippets: &[CodeSnippet],
    editing_index: Option<usize>,
    trigger: &str,
    body: &str,
) -> Result<String, String> {
    let trigger = trigger.trim();
    if trigger.is_empty() {
        return Err("快捷指令不能为空".into());
    }
    if trigger.chars().any(char::is_whitespace) {
        return Err("快捷指令不能包含空格或换行".into());
    }
    if !trigger.chars().all(is_trigger_char) {
        return Err("快捷指令仅支持字母、数字、下划线(_)、连字符(-)、% 或 @".into());
    }
    if trigger.len() > 64 {
        return Err("快捷指令长度不能超过 64 个字符".into());
    }
    if body.trim().is_empty() {
        return Err("代码片段内容不能为空".into());
    }
    if snippets
        .iter()
        .enumerate()
        .any(|(idx, s)| Some(idx) != editing_index && s.trigger.eq_ignore_ascii_case(trigger))
    {
        return Err(format!("快捷指令 \"{trigger}\" 已存在，请使用唯一指令"));
    }
    Ok(trigger.to_string())
}

pub fn normalize_selected_code(raw: &str) -> String {
    let text = normalize_newlines(raw);
    let mut lines: Vec<&str> = text.split('\n').collect();
    while lines.first().is_some_and(|l| l.trim().is_empty()) {
        lines.remove(0);
    }
    while lines.last().is_some_and(|l| l.trim().is_empty()) {
        lines.pop();
    }
    if lines.is_empty() {
        return String::new();
    }

    fn leading_ws(line: &str) -> &str {
        let len = line
            .char_indices()
            .take_while(|(_, c)| *c == ' ' || *c == '\t')
            .map(|(i, c)| i + c.len_utf8())
            .last()
            .unwrap_or(0);
        &line[..len]
    }

    let mut common_prefix: Option<&str> = None;
    for line in &lines {
        if line.trim().is_empty() {
            continue;
        }
        let ws = leading_ws(line);
        common_prefix = Some(match common_prefix {
            None => ws,
            Some(prev) => {
                let shared = prev
                    .bytes()
                    .zip(ws.bytes())
                    .take_while(|(a, b)| a == b)
                    .count();
                &prev[..shared]
            }
        });
    }
    let prefix_len = common_prefix.map_or(0, str::len);

    lines
        .into_iter()
        .map(|line| {
            if line.trim().is_empty() {
                ""
            } else if line.len() >= prefix_len && line.is_char_boundary(prefix_len) {
                &line[prefix_len..]
            } else {
                line
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn line_indent_at(text: &str, offset: usize) -> &str {
    let safe_offset = text.floor_char_boundary(offset.min(text.len()));
    let before = &text[..safe_offset];
    let mut line_start = before.rfind('\n').map_or(0, |p| p + 1);
    if text[line_start..].starts_with('\u{feff}') {
        line_start += '\u{feff}'.len_utf8();
    }
    let slice = &text[line_start..safe_offset];
    let indent_len = slice
        .char_indices()
        .take_while(|(_, c)| *c == ' ' || *c == '\t')
        .map(|(i, c)| i + c.len_utf8())
        .last()
        .unwrap_or(0);
    &text[line_start..line_start + indent_len]
}

pub fn expand_body(body: &str, line_indent: &str) -> (String, usize) {
    let normalized = normalize_newlines(body);
    let mut indented = String::with_capacity(normalized.len() + line_indent.len() * 4);
    for (i, line) in normalized.split('\n').enumerate() {
        if i > 0 {
            indented.push('\n');
            if !line.is_empty() {
                indented.push_str(line_indent);
            }
        }
        indented.push_str(line);
    }
    if let Some(pos) = indented.find("$0") {
        let mut out = String::with_capacity(indented.len() - 2);
        out.push_str(&indented[..pos]);
        out.push_str(&indented[pos + 2..]);
        (out, pos)
    } else {
        let len = indented.len();
        (indented, len)
    }
}

pub fn expand_body_for_completion(doc_text: &str, replace_start: usize, body: &str) -> String {
    let indent = line_indent_at(doc_text, replace_start);
    expand_body(body, indent).0
}

pub fn match_snippet_at_cursor(
    text: &str,
    cursor: usize,
    snippets: &[CodeSnippet],
) -> Option<SnippetExpansion> {
    if cursor > text.len() || !text.is_char_boundary(cursor) || snippets.is_empty() {
        return None;
    }
    // 右边界保护：光标右侧紧邻指令字符时不触发（避免单词中间误展开）
    if text[cursor..].chars().next().is_some_and(is_trigger_char) {
        return None;
    }
    let before = &text[..cursor];
    let trigger_len: usize = before
        .chars()
        .rev()
        .take_while(|&c| is_trigger_char(c))
        .map(char::len_utf8)
        .sum();
    if trigger_len == 0 {
        return None;
    }
    let trigger_start = cursor - trigger_len;
    // 左边界保护：只允许在文档开头、空白、分号或 BOM 之后触发
    if trigger_start > 0 {
        let prev = text[..trigger_start].chars().next_back()?;
        if !(prev.is_whitespace() || prev == ';' || prev == '\u{feff}') {
            return None;
        }
    }
    let token = &text[trigger_start..cursor];
    let snippet = snippets
        .iter()
        .find(|s| s.trigger.eq_ignore_ascii_case(token))?;
    let indent = line_indent_at(text, trigger_start);
    let (replacement, rel_caret) = expand_body(&snippet.body, indent);
    Some(SnippetExpansion {
        replace_range: trigger_start..cursor,
        replacement,
        caret_offset: trigger_start + rel_caret,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_snippet_checks_format_and_uniqueness() {
        let list = default_snippets();
        assert!(validate_snippet(&list, None, "", "x").is_err());
        assert!(validate_snippet(&list, None, "a b", "x").is_err());
        assert!(validate_snippet(&list, None, "a.b", "x").is_err());
        assert!(validate_snippet(&list, None, &"a".repeat(65), "x").is_err());
        assert!(validate_snippet(&list, None, "new_cmd", "   ").is_err());
        // 大小写不敏感判重
        let dup = validate_snippet(&list, None, "SQL", "proc sql; quit;");
        assert!(dup.unwrap_err().contains("已存在"));
        // 编辑自身允许保留原指令
        assert_eq!(
            validate_snippet(&list, Some(0), "SQL", "proc sql; quit;").unwrap(),
            "SQL"
        );
        // 合法新指令
        assert_eq!(
            validate_snippet(&list, None, " %my-rpt_1 ", "proc report; run;").unwrap(),
            "%my-rpt_1"
        );
    }

    #[test]
    fn normalize_selected_code_strips_common_indent_and_crlf() {
        let raw = "\r\n    proc sql;\r\n        select * /* 中文 */\r\n        from sashelp.class;\r\n    quit;\r\n\r\n";
        let got = normalize_selected_code(raw);
        assert_eq!(
            got,
            "proc sql;\n    select * /* 中文 */\n    from sashelp.class;\nquit;"
        );

        let bom = "\u{feff}  data a;\n    set b;\n  run;";
        let got_bom = normalize_selected_code(bom);
        assert_eq!(got_bom, "\u{feff}  data a;\n    set b;\n  run;");
    }

    #[test]
    fn match_snippet_at_cursor_expands_with_indent_and_caret_boundaries() {
        let list = default_snippets();

        // 行首 sql 展开 + $0 光标落点
        let exp = match_snippet_at_cursor("sql", 3, &list).unwrap();
        assert_eq!(exp.replace_range, 0..3);
        let expected = "proc sql;\n    create table  as\n    select *\n    from ;\nquit;";
        assert_eq!(exp.replacement, expected);
        assert_eq!(exp.caret_offset, "proc sql;\n    create table ".len());

        // 带 4 空格缩进时多行对齐缩进
        let text = "data _null_;\n    SQL";
        let exp2 = match_snippet_at_cursor(text, text.len(), &list).unwrap();
        assert_eq!(
            exp2.replacement,
            "proc sql;\n        create table  as\n        select *\n        from ;\n    quit;"
        );
        assert_eq!(
            exp2.caret_offset,
            "data _null_;\n    proc sql;\n        create table ".len()
        );

        // 分号与 BOM 之后可触发
        let after_semi = "run;sql";
        assert!(match_snippet_at_cursor(after_semi, after_semi.len(), &list).is_some());
        let after_bom = "\u{feff}sql";
        assert!(match_snippet_at_cursor(after_bom, after_bom.len(), &list).is_some());

        // 左/右边界保护
        assert!(match_snippet_at_cursor("foo.sql", 7, &list).is_none());
        assert!(match_snippet_at_cursor("'sql", 4, &list).is_none());
        assert!(match_snippet_at_cursor("sql_x", 3, &list).is_none());
        assert!(match_snippet_at_cursor("/* 中文 */ sql", "/* 中文 */ sql".len(), &list).is_some());

        // 无 $0 时光标落在末尾
        let custom = vec![CodeSnippet {
            trigger: "hi-1".into(),
            description: "测试".into(),
            body: "%put hello;".into(),
        }];
        let exp3 = match_snippet_at_cursor("hi-1", 4, &custom).unwrap();
        assert_eq!(exp3.replacement, "%put hello;");
        assert_eq!(exp3.caret_offset, "%put hello;".len());
    }

    #[test]
    fn load_and_save_roundtrip_and_empty_list_does_not_refill_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("snippets.json");
        // 文件不存在时返回默认项
        let defaults = load_from(&path).unwrap();
        assert!(defaults.iter().any(|s| s.trigger == "sql"));

        // 保存空列表后再加载仍为空
        save_to(&path, &[]).unwrap();
        assert!(load_from(&path).unwrap().is_empty());

        // 损坏 JSON 报错
        std::fs::write(&path, "{not json").unwrap();
        assert!(load_from(&path).is_err());

        // 重复项清洗（忽略大小写仅保留第一条）
        std::fs::write(
            &path,
            r#"[
                {"trigger":"dup","description":"first","body":"data a;\r\nrun;"},
                {"trigger":"DUP","description":"second","body":"data b; run;"},
                {"trigger":"bad space","description":"x","body":"data c; run;"}
            ]"#,
        )
        .unwrap();
        let loaded = load_from(&path).unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].trigger, "dup");
        assert_eq!(loaded[0].description, "first");
        assert_eq!(loaded[0].body, "data a;\nrun;");
    }
}
