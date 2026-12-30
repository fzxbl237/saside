//! SAS 宏函数导航：解析宏定义/宏调用、`%include`/`SASAUTOS` 目录，提供 LSP 跳转与悬停提示。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Arc, RwLock};
use std::time::{Instant, SystemTime};

use anyhow::Result;
use gpui_kit::{App, Task, Window};
use gpui_kit::base::input::{DefinitionProvider, HoverProvider, Rope};
use walkdir::WalkDir;

const MAX_MACRO_NAME_LEN: usize = 32;
const MAX_WORKSPACE_FILES: usize = 3_000;
const MAX_SASAUTOS_SCAN_FILES: usize = 300;
const MAX_SCAN_FILE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_SETUP_FILE_BYTES: u64 = 512 * 1024;
const WORKSPACE_SCAN_TTL_SECS: u64 = 3;
const SKIP_DIRS: &[&str] = &[".git", "target", "node_modules", ".svn", ".hg", "__pycache__"];

const BUILTIN_MACROS: &[&str] = &[
    "macro",
    "mend",
    "let",
    "put",
    "if",
    "then",
    "else",
    "do",
    "end",
    "while",
    "until",
    "to",
    "by",
    "global",
    "local",
    "include",
    "inc",
    "sysfunc",
    "qsysfunc",
    "eval",
    "sysevalf",
    "str",
    "nrstr",
    "bquote",
    "nrbquote",
    "superq",
    "unquote",
    "scan",
    "qscan",
    "substr",
    "qsubstr",
    "upcase",
    "qupcase",
    "lowcase",
    "qlowcase",
    "length",
    "index",
    "find",
    "countw",
    "cmpres",
    "qcmpres",
    "trim",
    "qtrim",
    "left",
    "qleft",
    "strip",
    "symdel",
    "symexist",
    "symglobl",
    "symlocal",
    "symput",
    "symputx",
    "symget",
    "sysget",
    "syslibname",
    "sysprod",
    "sysmacexist",
    "sysmstoreclear",
    "syslput",
    "sysrput",
    "syscall",
    "sysexec",
    "abort",
    "return",
    "goto",
    "label",
    "copy",
    "display",
    "input",
    "list",
    "window",
];

pub fn is_builtin_sas_macro(lower_name: &str) -> bool {
    BUILTIN_MACROS.contains(&lower_name)
}

/// 将 SAS 源码字节解码为 UTF-8 字符串；非 UTF-8 时在 Windows 上回退到 GB18030 / ACP。
pub fn decode_sas_bytes(bytes: &[u8]) -> String {
    match String::from_utf8(bytes.to_vec()) {
        Ok(s) => s,
        Err(err) => {
            let raw = err.into_bytes();
            #[cfg(windows)]
            {
                if let Some(decoded) = decode_with_codepage(&raw, 54936) {
                    return decoded;
                }
                let acp = unsafe { windows::Win32::Globalization::GetACP() };
                if acp != 54936 && acp != 65001 {
                    if let Some(decoded) = decode_with_codepage(&raw, acp) {
                        return decoded;
                    }
                }
            }
            String::from_utf8_lossy(&raw).into_owned()
        }
    }
}

#[cfg(windows)]
fn decode_with_codepage(bytes: &[u8], code_page: u32) -> Option<String> {
    use windows::Win32::Globalization::{MULTI_BYTE_TO_WIDE_CHAR_FLAGS, MultiByteToWideChar};
    if bytes.is_empty() {
        return Some(String::new());
    }
    let flags = MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0);
    let len = unsafe { MultiByteToWideChar(code_page, flags, bytes, None) };
    if len <= 0 {
        return None;
    }
    let mut wide = vec![0u16; len as usize];
    let written = unsafe { MultiByteToWideChar(code_page, flags, bytes, Some(&mut wide)) };
    if written <= 0 {
        return None;
    }
    wide.truncate(written as usize);
    Some(String::from_utf16_lossy(&wide))
}

/// 将 UTF-8 字节偏移转换为 gpui-base `RopeExt::position_to_offset` 所需的行列号（0 起始，字符列）。
pub fn byte_offset_to_lsp_position(text: &str, byte_offset: usize) -> lsp_types::Position {
    let mut clamped = byte_offset.min(text.len());
    while clamped > 0 && !text.is_char_boundary(clamped) {
        clamped -= 1;
    }
    let prefix = &text[..clamped];
    let line = prefix.bytes().filter(|&b| b == b'\n').count() as u32;
    let line_start = prefix.rfind('\n').map_or(0, |i| i + 1);
    let line_slice = text[line_start..clamped].trim_end_matches('\r');
    let character = line_slice.chars().count() as u32;
    lsp_types::Position::new(line, character)
}

pub fn byte_range_to_lsp_range(text: &str, range: &std::ops::Range<usize>) -> lsp_types::Range {
    lsp_types::Range::new(
        byte_offset_to_lsp_position(text, range.start),
        byte_offset_to_lsp_position(text, range.end),
    )
}

fn pct_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

fn pct_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = (bytes[i + 1] as char).to_digit(16)?;
            let lo = (bytes[i + 2] as char).to_digit(16)?;
            out.push(((hi << 4) | lo) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NavUriTarget {
    Current,
    OpenTab(u64),
    LocalFile(PathBuf),
    RemoteFile {
        macro_name: String,
        remote_path: String,
    },
}

pub fn make_nav_uri(target: &ResolvedMacroTarget) -> Option<lsp_types::Uri> {
    let raw = match target {
        ResolvedMacroTarget::Current => "saside://current".to_string(),
        ResolvedMacroTarget::OpenTab { nav_id, .. } => format!("saside://tab/{nav_id}"),
        ResolvedMacroTarget::LocalFile(path) => {
            format!("saside://file?path={}", pct_encode(&path.to_string_lossy()))
        }
        ResolvedMacroTarget::RemoteFile {
            macro_name,
            remote_path,
        } => format!(
            "saside://remote?macro={}&path={}",
            pct_encode(macro_name),
            pct_encode(remote_path)
        ),
    };
    lsp_types::Uri::from_str(&raw).ok()
}

pub fn parse_nav_uri(uri: &lsp_types::Uri) -> Option<NavUriTarget> {
    if uri.scheme().map(|s| s.as_str()) != Some("saside") {
        return None;
    }
    let host = uri.authority().map(|a| a.host().as_str()).unwrap_or("");
    match host {
        "current" => Some(NavUriTarget::Current),
        "tab" => {
            let seg = uri.path().as_str().trim_start_matches('/');
            seg.parse::<u64>().ok().map(NavUriTarget::OpenTab)
        }
        "file" => {
            let q = uri.query()?.as_str();
            let path = query_param(q, "path")?;
            Some(NavUriTarget::LocalFile(PathBuf::from(path)))
        }
        "remote" => {
            let q = uri.query()?.as_str();
            let macro_name = query_param(q, "macro")?;
            let remote_path = query_param(q, "path")?;
            Some(NavUriTarget::RemoteFile {
                macro_name,
                remote_path,
            })
        }
        _ => None,
    }
}

fn query_param(query: &str, key: &str) -> Option<String> {
    for part in query.split('&') {
        if let Some((k, v)) = part.split_once('=') {
            if k == key {
                return pct_decode(v);
            }
        }
    }
    None
}

// ---------- SAS 词法辅助（跳过注释、单引号字符串、datalines） ----------

#[inline]
fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

#[inline]
fn is_ident_cont(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn skip_block_comment(bytes: &[u8], start: usize) -> usize {
    let mut i = start + 2;
    while i + 1 < bytes.len() {
        if bytes[i] == b'*' && bytes[i + 1] == b'/' {
            return i + 2;
        }
        i += 1;
    }
    bytes.len()
}

fn skip_until_semicolon(bytes: &[u8], start: usize) -> usize {
    let mut i = start;
    while i < bytes.len() {
        if bytes[i] == b';' {
            return i + 1;
        }
        i += 1;
    }
    bytes.len()
}

fn skip_single_quoted(bytes: &[u8], start: usize) -> usize {
    let mut i = start + 1;
    while i < bytes.len() {
        if bytes[i] == b'\'' {
            if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                i += 2;
            } else {
                return i + 1;
            }
        } else {
            i += 1;
        }
    }
    bytes.len()
}

fn skip_datalines(text: &str, after_semi: usize, terminator: &str) -> usize {
    let mut pos = after_semi;
    while pos < text.len() {
        let next_nl = text[pos..].find('\n').map_or(text.len(), |d| pos + d + 1);
        let line = &text[pos..next_nl];
        pos = next_nl;
        if line.trim_start().starts_with(terminator) {
            return pos;
        }
    }
    text.len()
}

fn datalines_terminator(lower_word: &str) -> Option<&'static str> {
    match lower_word {
        "datalines" | "cards" | "lines" | "parmcards" => Some(";"),
        "datalines4" | "cards4" | "lines4" | "parmcards4" => Some(";;;;"),
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MacroRef {
    pub name: String,
    pub name_lower: String,
    pub range: std::ops::Range<usize>,
}

/// 查找位于 `offset`（UTF-8 字节偏移）处的用户自定义 SAS 宏调用 `%name`。
/// `inclusive_end` 为 `true` 时允许光标紧贴宏名末尾（适合 F12 快捷键）。
pub fn extract_macro_ref_at(text: &str, offset: usize, inclusive_end: bool) -> Option<MacroRef> {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let offset = offset.min(len);
    let mut i = 0;
    let mut stmt_start = true;
    let mut pending_data_end: Option<&'static str> = None;
    let mut in_dquote = false;

    while i < len {
        if in_dquote {
            match bytes[i] {
                b'"' => {
                    if i + 1 < len && bytes[i + 1] == b'"' {
                        i += 2;
                    } else {
                        in_dquote = false;
                        i += 1;
                    }
                }
                b'%' => {
                    if i + 1 < len && is_ident_start(bytes[i + 1]) {
                        let pct = i;
                        let mut j = i + 2;
                        while j < len && is_ident_cont(bytes[j]) {
                            j += 1;
                        }
                        if hit_range(pct, j, offset, inclusive_end) {
                            let name = &text[pct + 1..j];
                            if name.len() <= MAX_MACRO_NAME_LEN {
                                let name_lower = name.to_ascii_lowercase();
                                if !is_builtin_sas_macro(&name_lower) {
                                    return Some(MacroRef {
                                        name: name.to_string(),
                                        name_lower,
                                        range: pct..j,
                                    });
                                }
                            }
                            return None;
                        }
                        i = j;
                    } else {
                        i += 1;
                    }
                }
                _ => i += 1,
            }
            continue;
        }

        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b == b'\xef' && bytes.get(i..i + 3) == Some(&[0xef, 0xbb, 0xbf]) {
            i += 3;
            continue;
        }
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            i = skip_block_comment(bytes, i);
            continue;
        }
        if b == b'%' && i + 1 < len && bytes[i + 1] == b'*' {
            i = skip_until_semicolon(bytes, i + 2);
            stmt_start = true;
            pending_data_end = None;
            continue;
        }
        if stmt_start && b == b'*' {
            i = skip_until_semicolon(bytes, i + 1);
            stmt_start = true;
            pending_data_end = None;
            continue;
        }
        if b == b'\'' {
            i = skip_single_quoted(bytes, i);
            stmt_start = false;
            pending_data_end = None;
            continue;
        }
        if b == b'"' {
            in_dquote = true;
            i += 1;
            stmt_start = false;
            pending_data_end = None;
            continue;
        }
        if b == b';' {
            i += 1;
            if let Some(term) = pending_data_end.take() {
                i = skip_datalines(text, i, term);
            }
            stmt_start = true;
            continue;
        }
        if b == b'%' && i + 1 < len && is_ident_start(bytes[i + 1]) {
            let pct = i;
            let mut j = i + 2;
            while j < len && is_ident_cont(bytes[j]) {
                j += 1;
            }
            let name = &text[pct + 1..j];
            let name_lower = name.to_ascii_lowercase();
            if hit_range(pct, j, offset, inclusive_end) {
                if name.len() <= MAX_MACRO_NAME_LEN && !is_builtin_sas_macro(&name_lower) {
                    return Some(MacroRef {
                        name: name.to_string(),
                        name_lower,
                        range: pct..j,
                    });
                }
                return None;
            }
            stmt_start = matches!(name_lower.as_str(), "then" | "else");
            pending_data_end = None;
            i = j;
            continue;
        }
        if is_ident_start(b) {
            let start = i;
            let mut j = i + 1;
            while j < len && is_ident_cont(bytes[j]) {
                j += 1;
            }
            let word = text[start..j].to_ascii_lowercase();
            if stmt_start {
                pending_data_end = datalines_terminator(&word);
            } else {
                pending_data_end = None;
            }
            stmt_start = matches!(word.as_str(), "then" | "else");
            i = j;
            continue;
        }
        stmt_start = false;
        pending_data_end = None;
        i += 1;
    }
    None
}

#[inline]
fn hit_range(start: usize, end: usize, offset: usize, inclusive_end: bool) -> bool {
    if inclusive_end {
        offset >= start && offset <= end
    } else {
        offset >= start && offset < end
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MacroDef {
    pub name: String,
    pub name_lower: String,
    pub name_range: std::ops::Range<usize>,
    pub stmt_start: usize,
    pub line_0: u32,
    pub col_0: u32,
    pub end_line_0: u32,
    pub end_col_0: u32,
    pub signature: String,
    pub doc_comment: Option<String>,
}

impl MacroDef {
    pub fn selection_range(&self) -> lsp_types::Range {
        lsp_types::Range::new(
            lsp_types::Position::new(self.line_0, self.col_0),
            lsp_types::Position::new(self.end_line_0, self.end_col_0),
        )
    }
}

/// 扫描 SAS 文本中的全部 `%macro <name>(...);` 定义。
pub fn find_macro_definitions(text: &str) -> Vec<MacroDef> {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut defs = Vec::new();
    let mut i = 0;
    let mut stmt_start = true;
    let mut pending_data_end: Option<&'static str> = None;

    while i < len {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b == b'\xef' && bytes.get(i..i + 3) == Some(&[0xef, 0xbb, 0xbf]) {
            i += 3;
            continue;
        }
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            i = skip_block_comment(bytes, i);
            continue;
        }
        if b == b'%' && i + 1 < len && bytes[i + 1] == b'*' {
            i = skip_until_semicolon(bytes, i + 2);
            stmt_start = true;
            pending_data_end = None;
            continue;
        }
        if stmt_start && b == b'*' {
            i = skip_until_semicolon(bytes, i + 1);
            stmt_start = true;
            pending_data_end = None;
            continue;
        }
        if b == b'\'' {
            i = skip_single_quoted(bytes, i);
            stmt_start = false;
            pending_data_end = None;
            continue;
        }
        if b == b'"' {
            let mut j = i + 1;
            while j < len {
                if bytes[j] == b'"' {
                    if j + 1 < len && bytes[j + 1] == b'"' {
                        j += 2;
                    } else {
                        j += 1;
                        break;
                    }
                } else {
                    j += 1;
                }
            }
            i = j;
            stmt_start = false;
            pending_data_end = None;
            continue;
        }
        if b == b';' {
            i += 1;
            if let Some(term) = pending_data_end.take() {
                i = skip_datalines(text, i, term);
            }
            stmt_start = true;
            continue;
        }
        if b == b'%' && i + 1 < len && is_ident_start(bytes[i + 1]) {
            let pct = i;
            let mut j = i + 2;
            while j < len && is_ident_cont(bytes[j]) {
                j += 1;
            }
            let kw = &text[pct + 1..j];
            if kw.eq_ignore_ascii_case("macro") {
                let mut k = j;
                loop {
                    while k < len && bytes[k].is_ascii_whitespace() {
                        k += 1;
                    }
                    if k + 1 < len && bytes[k] == b'/' && bytes[k + 1] == b'*' {
                        k = skip_block_comment(bytes, k);
                        continue;
                    }
                    break;
                }
                if k < len && is_ident_start(bytes[k]) {
                    let name_start = k;
                    let mut name_end = k + 1;
                    while name_end < len && is_ident_cont(bytes[name_end]) {
                        name_end += 1;
                    }
                    let name = text[name_start..name_end].to_string();
                    let name_lower = name.to_ascii_lowercase();
                    let header_end = find_macro_header_end(bytes, name_end);
                    let signature = normalize_signature(&text[pct..header_end]);
                    let start_pos = byte_offset_to_lsp_position(text, name_start);
                    let end_pos = byte_offset_to_lsp_position(text, name_end);
                    let doc_comment = extract_leading_doc_comment(text, pct);
                    defs.push(MacroDef {
                        name,
                        name_lower,
                        name_range: name_start..name_end,
                        stmt_start: pct,
                        line_0: start_pos.line,
                        col_0: start_pos.character,
                        end_line_0: end_pos.line,
                        end_col_0: end_pos.character,
                        signature,
                        doc_comment,
                    });
                    i = name_end;
                    stmt_start = false;
                    pending_data_end = None;
                    continue;
                }
            }
            let kw_lower = kw.to_ascii_lowercase();
            stmt_start = matches!(kw_lower.as_str(), "then" | "else");
            pending_data_end = None;
            i = j;
            continue;
        }
        if is_ident_start(b) {
            let start = i;
            let mut j = i + 1;
            while j < len && is_ident_cont(bytes[j]) {
                j += 1;
            }
            let word = text[start..j].to_ascii_lowercase();
            pending_data_end = if stmt_start {
                datalines_terminator(&word)
            } else {
                None
            };
            stmt_start = matches!(word.as_str(), "then" | "else");
            i = j;
            continue;
        }
        stmt_start = false;
        pending_data_end = None;
        i += 1;
    }

    defs
}

fn find_macro_header_end(bytes: &[u8], start: usize) -> usize {
    let mut i = start;
    let mut depth = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'/' if i + 1 < bytes.len() && bytes[i + 1] == b'*' => {
                i = skip_block_comment(bytes, i);
                continue;
            }
            b'\'' => {
                i = skip_single_quoted(bytes, i);
                continue;
            }
            b'"' => {
                let mut j = i + 1;
                while j < bytes.len() {
                    if bytes[j] == b'"' {
                        if j + 1 < bytes.len() && bytes[j + 1] == b'"' {
                            j += 2;
                        } else {
                            j += 1;
                            break;
                        }
                    } else {
                        j += 1;
                    }
                }
                i = j;
                continue;
            }
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            b';' if depth == 0 => return i + 1,
            _ => {}
        }
        i += 1;
    }
    bytes.len()
}

fn normalize_signature(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_ws = false;
    for ch in raw.chars() {
        if ch.is_whitespace() {
            if !prev_ws && !out.is_empty() {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            out.push(ch);
            prev_ws = false;
        }
        if out.chars().count() >= 260 {
            out.push('…');
            break;
        }
    }
    out.trim().to_string()
}

fn extract_leading_doc_comment(text: &str, macro_stmt_start: usize) -> Option<String> {
    let before = text[..macro_stmt_start].trim_end();
    if before.ends_with("*/") {
        let start = before.rfind("/*")?;
        let inner = before[start + 2..before.len() - 2].trim();
        let cleaned = clean_doc_comment(inner);
        if !cleaned.is_empty() {
            return Some(cleaned);
        }
    } else if before.ends_with(';') {
        // 检查前面紧邻的单行/多行 `* ... ;` 注释语句
        let line_start = before.rfind('\n').map_or(0, |i| i + 1);
        let line = before[line_start..].trim();
        if let Some(rest) = line.strip_prefix('*') {
            if !rest.starts_with('/') {
                let inner = rest.trim_end_matches(';').trim();
                let cleaned = clean_doc_comment(inner);
                if !cleaned.is_empty() {
                    return Some(cleaned);
                }
            }
        }
    }
    None
}

fn clean_doc_comment(raw: &str) -> String {
    let mut lines = Vec::new();
    for line in raw.lines() {
        let trimmed = line
            .trim()
            .trim_start_matches('*')
            .trim_end_matches('*')
            .trim();
        if !trimmed.is_empty() {
            lines.push(trimmed);
            if lines.len() >= 6 {
                break;
            }
        }
    }
    let joined = lines.join("\n");
    if joined.chars().count() > 400 {
        let mut s: String = joined.chars().take(400).collect();
        s.push('…');
        s
    } else {
        joined
    }
}

// ---------- %let / filename / options sasautos / %include 解析 ----------

#[derive(Clone, Debug, Default)]
pub struct FileIncludeInfo {
    pub macro_vars: HashMap<String, String>,
    pub filerefs: HashMap<String, Vec<String>>,
    pub include_paths: Vec<PathBuf>,
    pub sasautos_dirs: Vec<String>,
}

pub fn extract_file_include_info(
    text: &str,
    file_dir: Option<&Path>,
    workspace_dir: Option<&Path>,
) -> FileIncludeInfo {
    let mut info = FileIncludeInfo::default();
    let statements = split_sas_statements(text);

    for stmt in statements {
        let trimmed = stmt.trim();
        if trimmed.is_empty() {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        if let Some(rest) = strip_kw_prefix(trimmed, &lower, "%let") {
            if let Some((k, v)) = rest.split_once('=') {
                let key = k.trim().to_ascii_lowercase();
                if !key.is_empty() {
                    let expanded = expand_macro_vars(v.trim(), &info.macro_vars);
                    info.macro_vars.insert(key, expanded);
                }
            }
        } else if let Some(rest) = strip_kw_prefix(trimmed, &lower, "filename") {
            parse_filename_stmt(rest, &mut info);
        } else if let Some(rest) = strip_kw_prefix(trimmed, &lower, "options") {
            parse_options_sasautos(rest, &mut info);
        } else if let Some(rest) = strip_kw_prefix(trimmed, &lower, "%include")
            .or_else(|| strip_kw_prefix(trimmed, &lower, "%inc"))
        {
            parse_include_stmt(rest, file_dir, workspace_dir, &mut info);
        }
    }

    info
}

fn split_sas_statements(text: &str) -> Vec<String> {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut out = Vec::new();
    let mut buf = String::new();
    let mut i = 0;
    let mut stmt_start = true;
    let mut pending_data_end: Option<&'static str> = None;

    while i < len {
        let b = bytes[i];
        if b == b'\xef' && bytes.get(i..i + 3) == Some(&[0xef, 0xbb, 0xbf]) {
            i += 3;
            continue;
        }
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            i = skip_block_comment(bytes, i);
            buf.push(' ');
            continue;
        }
        if b == b'%' && i + 1 < len && bytes[i + 1] == b'*' {
            i = skip_until_semicolon(bytes, i + 2);
            stmt_start = true;
            pending_data_end = None;
            continue;
        }
        if stmt_start && b == b'*' {
            i = skip_until_semicolon(bytes, i + 1);
            stmt_start = true;
            pending_data_end = None;
            continue;
        }
        if b == b'\'' {
            let end = skip_single_quoted(bytes, i);
            buf.push_str(&text[i..end]);
            i = end;
            stmt_start = false;
            pending_data_end = None;
            continue;
        }
        if b == b'"' {
            let mut j = i + 1;
            while j < len {
                if bytes[j] == b'"' {
                    if j + 1 < len && bytes[j + 1] == b'"' {
                        j += 2;
                    } else {
                        j += 1;
                        break;
                    }
                } else {
                    j += 1;
                }
            }
            buf.push_str(&text[i..j]);
            i = j;
            stmt_start = false;
            pending_data_end = None;
            continue;
        }
        if b == b';' {
            if !buf.trim().is_empty() {
                out.push(std::mem::take(&mut buf));
            } else {
                buf.clear();
            }
            i += 1;
            if let Some(term) = pending_data_end.take() {
                i = skip_datalines(text, i, term);
            }
            stmt_start = true;
            continue;
        }
        if is_ident_start(b) {
            let start = i;
            let mut j = i + 1;
            while j < len && is_ident_cont(bytes[j]) {
                j += 1;
            }
            let word = &text[start..j];
            if stmt_start {
                pending_data_end = datalines_terminator(&word.to_ascii_lowercase());
            } else {
                pending_data_end = None;
            }
            buf.push_str(word);
            stmt_start = word.eq_ignore_ascii_case("then") || word.eq_ignore_ascii_case("else");
            i = j;
            continue;
        }
        if b.is_ascii_whitespace() {
            if !buf.is_empty() && !buf.ends_with(' ') {
                buf.push(' ');
            }
            i += 1;
            continue;
        }
        let ch = text[i..].chars().next().unwrap();
        buf.push(ch);
        i += ch.len_utf8();
        stmt_start = false;
        pending_data_end = None;
    }
    if !buf.trim().is_empty() {
        out.push(buf);
    }
    out
}

fn strip_kw_prefix<'a>(orig: &'a str, lower: &str, kw: &str) -> Option<&'a str> {
    if !lower.starts_with(kw) {
        return None;
    }
    let rest = &orig[kw.len()..];
    match rest.as_bytes().first() {
        Some(b) if b.is_ascii_whitespace() => Some(rest.trim_start()),
        _ => None,
    }
}

fn expand_macro_vars(input: &str, vars: &HashMap<String, String>) -> String {
    if vars.is_empty() || !input.contains('&') {
        return input.to_string();
    }
    let mut current = input.to_string();
    for _ in 0..3 {
        let mut next = String::with_capacity(current.len());
        let bytes = current.as_bytes();
        let mut i = 0;
        let mut changed = false;
        while i < bytes.len() {
            if bytes[i] == b'&' && i + 1 < bytes.len() && is_ident_start(bytes[i + 1]) {
                let mut j = i + 2;
                while j < bytes.len() && is_ident_cont(bytes[j]) {
                    j += 1;
                }
                let key = current[i + 1..j].to_ascii_lowercase();
                if let Some(val) = vars.get(&key) {
                    next.push_str(val);
                    if j < bytes.len() && bytes[j] == b'.' {
                        j += 1;
                    }
                    i = j;
                    changed = true;
                    continue;
                }
            }
            let ch = current[i..].chars().next().unwrap();
            next.push(ch);
            i += ch.len_utf8();
        }
        current = next;
        if !changed {
            break;
        }
    }
    current
}

fn unquote_token(raw: &str, macro_vars: &HashMap<String, String>) -> (String, bool) {
    let t = raw.trim();
    if t.len() >= 2 && t.starts_with('"') && t.ends_with('"') {
        let inner = t[1..t.len() - 1].replace("\"\"", "\"");
        (expand_macro_vars(&inner, macro_vars), true)
    } else if t.len() >= 2 && t.starts_with('\'') && t.ends_with('\'') {
        let inner = t[1..t.len() - 1].replace("''", "'");
        (inner, true)
    } else {
        (t.to_string(), false)
    }
}

fn parse_filename_stmt(rest: &str, info: &mut FileIncludeInfo) {
    let bytes = rest.as_bytes();
    let mut i = 0;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    let start = i;
    while i < bytes.len() && is_ident_cont(bytes[i]) {
        i += 1;
    }
    if i == start {
        return;
    }
    let fileref = rest[start..i].to_ascii_uppercase();
    let tail = rest[i..].trim_start();
    if tail.is_empty() {
        return;
    }
    let mut paths = Vec::new();
    if let Some(inner) = extract_paren_group(tail) {
        for tok in tokenize_list(inner) {
            let (val, quoted) = unquote_token(&tok, &info.macro_vars);
            if quoted && !val.is_empty() {
                paths.push(val);
            }
        }
    } else {
        let first = tokenize_list(tail).into_iter().next();
        if let Some(tok) = first {
            let (val, quoted) = unquote_token(&tok, &info.macro_vars);
            if quoted && !val.is_empty() {
                paths.push(val);
            }
        }
    }
    if !paths.is_empty() {
        info.filerefs.insert(fileref, paths);
    }
}

fn parse_options_sasautos(rest: &str, info: &mut FileIncludeInfo) {
    let lower = rest.to_ascii_lowercase();
    let mut search_from = 0;
    while let Some(rel) = lower[search_from..].find("sasautos") {
        let pos = search_from + rel;
        let before_ok = pos == 0 || !is_ident_cont(rest.as_bytes()[pos - 1]);
        let after = pos + "sasautos".len();
        search_from = after;
        if !before_ok {
            continue;
        }
        let tail = rest[after..].trim_start();
        let Some(val_part) = tail.strip_prefix('=') else {
            continue;
        };
        let val_part = val_part.trim_start();
        let tokens = if let Some(inner) = extract_paren_group(val_part) {
            tokenize_list(inner)
        } else {
            tokenize_list(val_part).into_iter().take(1).collect()
        };
        for tok in tokens {
            let (val, quoted) = unquote_token(&tok, &info.macro_vars);
            if val.is_empty() {
                continue;
            }
            if quoted {
                push_unique_dir(&mut info.sasautos_dirs, val);
            } else if let Some(paths) = info.filerefs.get(&val.to_ascii_uppercase()) {
                for p in paths.clone() {
                    push_unique_dir(&mut info.sasautos_dirs, p);
                }
            }
        }
    }
}

fn parse_include_stmt(
    rest: &str,
    file_dir: Option<&Path>,
    workspace_dir: Option<&Path>,
    info: &mut FileIncludeInfo,
) {
    let bytes = rest.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    while i < len {
        while i < len && (bytes[i].is_ascii_whitespace() || bytes[i] == b',') {
            i += 1;
        }
        if i >= len || bytes[i] == b'/' {
            // `/ source2` 等选项位于路径之后
            break;
        }
        if bytes[i] == b'"' || bytes[i] == b'\'' {
            let quote = bytes[i];
            let mut j = i + 1;
            while j < len {
                if bytes[j] == quote {
                    if j + 1 < len && bytes[j + 1] == quote {
                        j += 2;
                    } else {
                        j += 1;
                        break;
                    }
                } else {
                    j += 1;
                }
            }
            let (path_str, _) = unquote_token(&rest[i..j], &info.macro_vars);
            if !path_str.is_empty() {
                if let Some(resolved) = resolve_local_path(&path_str, file_dir, workspace_dir) {
                    push_unique_path(&mut info.include_paths, resolved);
                }
            }
            i = j;
            continue;
        }
        if is_ident_start(bytes[i]) {
            let start = i;
            let mut j = i + 1;
            while j < len && is_ident_cont(bytes[j]) {
                j += 1;
            }
            let fileref = rest[start..j].to_ascii_uppercase();
            let mut k = j;
            while k < len && bytes[k].is_ascii_whitespace() {
                k += 1;
            }
            if k < len && bytes[k] == b'(' {
                if let Some(inner) = extract_paren_group(&rest[k..]) {
                    let close = rest[k..].find(')').map_or(len, |d| k + d + 1);
                    if let Some(dirs) = info.filerefs.get(&fileref) {
                        for member in inner.split(|c: char| c.is_ascii_whitespace() || c == ',') {
                            let member = member.trim();
                            if member.is_empty() {
                                continue;
                            }
                            let filename = if member.contains('.') {
                                member.to_string()
                            } else {
                                format!("{member}.sas")
                            };
                            for dir in dirs {
                                let candidate = Path::new(dir).join(&filename);
                                if candidate.is_file() {
                                    push_unique_path(&mut info.include_paths, candidate);
                                }
                            }
                        }
                    }
                    i = close;
                    continue;
                }
            }
            i = j;
            continue;
        }
        i += 1;
    }
}

fn extract_paren_group(input: &str) -> Option<&str> {
    let inner = input.strip_prefix('(')?;
    let mut depth = 1usize;
    let bytes = inner.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'"' | b'\'' => {
                let q = bytes[i];
                i += 1;
                while i < bytes.len() {
                    if bytes[i] == q {
                        if i + 1 < bytes.len() && bytes[i + 1] == q {
                            i += 2;
                        } else {
                            i += 1;
                            break;
                        }
                    } else {
                        i += 1;
                    }
                }
                continue;
            }
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&inner[..i]);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

fn tokenize_list(input: &str) -> Vec<String> {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut out = Vec::new();
    let mut i = 0;
    while i < len {
        while i < len && (bytes[i].is_ascii_whitespace() || bytes[i] == b',') {
            i += 1;
        }
        if i >= len {
            break;
        }
        if bytes[i] == b'"' || bytes[i] == b'\'' {
            let q = bytes[i];
            let start = i;
            i += 1;
            while i < len {
                if bytes[i] == q {
                    if i + 1 < len && bytes[i + 1] == q {
                        i += 2;
                    } else {
                        i += 1;
                        break;
                    }
                } else {
                    i += 1;
                }
            }
            out.push(input[start..i].to_string());
        } else {
            let start = i;
            while i < len && !bytes[i].is_ascii_whitespace() && bytes[i] != b',' && bytes[i] != b')' {
                i += 1;
            }
            if i > start {
                out.push(input[start..i].to_string());
            }
        }
    }
    out
}

fn resolve_local_path(
    raw: &str,
    file_dir: Option<&Path>,
    workspace_dir: Option<&Path>,
) -> Option<PathBuf> {
    let cleaned = raw.trim();
    if cleaned.is_empty() {
        return None;
    }
    let p = Path::new(cleaned);
    if p.is_absolute() {
        return Some(p.to_path_buf());
    }
    if let Some(dir) = file_dir {
        let candidate = dir.join(p);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    if let Some(ws) = workspace_dir {
        let candidate = ws.join(p);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    file_dir.or(workspace_dir).map(|base| base.join(p))
}

fn push_unique_dir(dirs: &mut Vec<String>, candidate: String) {
    let key = normalize_dir_key(&candidate);
    if !dirs.iter().any(|d| normalize_dir_key(d) == key) {
        dirs.push(candidate);
    }
}

fn normalize_dir_key(dir: &str) -> String {
    let t = dir.trim().trim_end_matches(['\\', '/']);
    if t.contains('\\') || t.as_bytes().get(1) == Some(&b':') {
        t.replace('/', "\\").to_ascii_lowercase()
    } else {
        t.to_string()
    }
}

fn push_unique_path(paths: &mut Vec<PathBuf>, candidate: PathBuf) {
    let key = path_cmp_key(&candidate);
    if !paths.iter().any(|p| path_cmp_key(p) == key) {
        paths.push(candidate);
    }
}

fn path_cmp_key(path: &Path) -> String {
    let s = path.to_string_lossy();
    #[cfg(windows)]
    {
        s.replace('/', "\\").to_ascii_lowercase()
    }
    #[cfg(not(windows))]
    {
        s.into_owned()
    }
}

// ---------- 共享索引与多源解析 ----------

#[derive(Clone, Debug)]
pub struct OpenTabEntry {
    pub nav_id: u64,
    pub path: Option<PathBuf>,
    pub remote_source: Option<String>,
    pub title: String,
    pub defs: Vec<MacroDef>,
    pub include_info: FileIncludeInfo,
}

struct CachedFileEntry {
    modified: Option<SystemTime>,
    len: u64,
    defs: Vec<MacroDef>,
}

pub struct MacroNavState {
    workspace_dir: PathBuf,
    sasautos_dirs: Vec<String>,
    remote_sasautos_files: HashMap<String, Vec<String>>,
    open_tabs: HashMap<u64, OpenTabEntry>,
    file_cache: HashMap<PathBuf, CachedFileEntry>,
    workspace_files: Vec<PathBuf>,
    workspace_scanned_at: Option<Instant>,
    workspace_scanned_dir: Option<PathBuf>,
}

impl MacroNavState {
    pub fn new(workspace_dir: PathBuf) -> Self {
        Self {
            workspace_dir,
            sasautos_dirs: Vec::new(),
            remote_sasautos_files: HashMap::new(),
            open_tabs: HashMap::new(),
            file_cache: HashMap::new(),
            workspace_files: Vec::new(),
            workspace_scanned_at: None,
            workspace_scanned_dir: None,
        }
    }

    pub fn set_workspace_dir(&mut self, workspace_dir: PathBuf) {
        self.workspace_dir = workspace_dir;
        self.workspace_files.clear();
        self.workspace_scanned_at = None;
        self.workspace_scanned_dir = None;
        self.file_cache.clear();
    }

    pub fn upsert_open_tab(
        &mut self,
        nav_id: u64,
        path: Option<PathBuf>,
        remote_source: Option<String>,
        title: String,
        text: &str,
    ) {
        let defs = find_macro_definitions(text);
        let file_dir = path.as_deref().and_then(Path::parent);
        let include_info =
            extract_file_include_info(text, file_dir, Some(self.workspace_dir.as_path()));
        self.open_tabs.insert(
            nav_id,
            OpenTabEntry {
                nav_id,
                path,
                remote_source,
                title,
                defs,
                include_info,
            },
        );
    }

    pub fn remove_open_tab(&mut self, nav_id: u64) {
        self.open_tabs.remove(&nav_id);
    }

    pub fn clear_open_tabs(&mut self) {
        self.open_tabs.clear();
    }

    pub fn invalidate_file(&mut self, path: &Path) {
        self.file_cache.remove(path);
        self.workspace_scanned_at = None;
    }

    pub fn set_iom_sasautos(
        &mut self,
        dirs: Vec<String>,
        remote_files: HashMap<String, Vec<String>>,
    ) {
        self.sasautos_dirs = dirs;
        self.remote_sasautos_files = remote_files;
    }

    pub fn clear_iom_sasautos(&mut self) {
        self.sasautos_dirs.clear();
        self.remote_sasautos_files.clear();
    }

    fn refresh_workspace_files(&mut self) {
        let stale = self.workspace_scanned_dir.as_ref() != Some(&self.workspace_dir)
            || self
                .workspace_scanned_at
                .is_none_or(|at| at.elapsed().as_secs() >= WORKSPACE_SCAN_TTL_SECS);
        if !stale {
            return;
        }
        let mut files = Vec::new();
        if self.workspace_dir.is_dir() {
            let walker = WalkDir::new(&self.workspace_dir)
                .follow_links(false)
                .into_iter()
                .filter_entry(|entry| {
                    if entry.depth() == 0 {
                        return true;
                    }
                    if entry.file_type().is_dir() {
                        let name = entry.file_name().to_string_lossy();
                        return !SKIP_DIRS.iter().any(|skip| name.eq_ignore_ascii_case(skip));
                    }
                    true
                });
            for entry in walker.flatten() {
                if !entry.file_type().is_file() {
                    continue;
                }
                let p = entry.path();
                if p.extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("sas"))
                {
                    files.push(p.to_path_buf());
                    if files.len() >= MAX_WORKSPACE_FILES {
                        break;
                    }
                }
            }
        }
        self.workspace_files = files;
        self.workspace_scanned_dir = Some(self.workspace_dir.clone());
        self.workspace_scanned_at = Some(Instant::now());
    }

    fn cached_defs_for_file(&mut self, path: &Path) -> Vec<MacroDef> {
        let Ok(meta) = std::fs::metadata(path) else {
            self.file_cache.remove(path);
            return Vec::new();
        };
        if !meta.is_file() || meta.len() > MAX_SCAN_FILE_BYTES {
            return Vec::new();
        }
        let modified = meta.modified().ok();
        let len = meta.len();
        if let Some(entry) = self.file_cache.get(path) {
            if entry.modified == modified && entry.len == len {
                return entry.defs.clone();
            }
        }
        let Ok(bytes) = std::fs::read(path) else {
            return Vec::new();
        };
        if bytes.contains(&0) {
            return Vec::new();
        }
        let text = decode_sas_bytes(&bytes);
        let defs = find_macro_definitions(&text);
        self.file_cache.insert(
            path.to_path_buf(),
            CachedFileEntry {
                modified,
                len,
                defs: defs.clone(),
            },
        );
        defs
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResolvedMacroTarget {
    Current,
    OpenTab {
        nav_id: u64,
        path: Option<PathBuf>,
    },
    LocalFile(PathBuf),
    RemoteFile {
        macro_name: String,
        remote_path: String,
    },
}

#[derive(Clone, Debug)]
pub struct ResolvedMacro {
    pub target: ResolvedMacroTarget,
    pub def: Option<MacroDef>,
    pub source_label: String,
}

impl ResolvedMacro {
    pub fn target_selection_range(&self) -> lsp_types::Range {
        self.def.as_ref().map_or_else(
            || lsp_types::Range::new(lsp_types::Position::new(0, 0), lsp_types::Position::new(0, 0)),
            MacroDef::selection_range,
        )
    }

    pub fn to_location_link(&self, origin_range: lsp_types::Range) -> Option<lsp_types::LocationLink> {
        let target_uri = make_nav_uri(&self.target)?;
        let sel = self.target_selection_range();
        Some(lsp_types::LocationLink {
            origin_selection_range: Some(origin_range),
            target_uri,
            target_range: sel,
            target_selection_range: sel,
        })
    }

    pub fn to_hover(&self, origin_range: lsp_types::Range, macro_display: &str) -> lsp_types::Hover {
        let mut md = String::new();
        if let Some(def) = &self.def {
            md.push_str("```sas\n");
            md.push_str(&def.signature);
            md.push_str("\n```\n");
            if let Some(doc) = &def.doc_comment {
                md.push('\n');
                md.push_str(doc);
                md.push('\n');
            }
        } else {
            md.push_str(&format!("**%{macro_display}**（自动调用宏）\n"));
        }
        md.push_str(&format!("\n来源：`{}`\n\n*Ctrl+点击 或 F12 跳转到定义*", self.source_label));
        lsp_types::Hover {
            contents: lsp_types::HoverContents::Markup(lsp_types::MarkupContent {
                kind: lsp_types::MarkupKind::Markdown,
                value: md,
            }),
            range: Some(origin_range),
        }
    }
}

fn format_source_label(path: &Path, workspace_dir: &Path) -> String {
    if let Ok(rel) = path.strip_prefix(workspace_dir) {
        return rel.display().to_string();
    }
    path.display().to_string()
}

fn path_has_macro_dir_hint(path: &Path) -> bool {
    path.parent().is_some_and(|p| {
        p.components().any(|c| {
            let s = c.as_os_str().to_string_lossy();
            matches!(
                s.to_ascii_lowercase().as_str(),
                "macro" | "macros" | "mac" | "autocall" | "sasmacro"
            )
        })
    })
}

fn file_stem_matches(path: &Path, macro_name_lower: &str) -> bool {
    path.file_stem()
        .is_some_and(|s| s.to_string_lossy().eq_ignore_ascii_case(macro_name_lower))
}

fn find_autocall_file_in_dir(dir: &Path, macro_name_lower: &str) -> Option<PathBuf> {
    let direct = dir.join(format!("{macro_name_lower}.sas"));
    if direct.is_file() {
        return Some(direct);
    }
    let rd = std::fs::read_dir(dir).ok()?;
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_file()
            && p.extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("sas"))
            && file_stem_matches(&p, macro_name_lower)
        {
            return Some(p);
        }
    }
    None
}

fn collect_setup_sasautos(workspace_dir: &Path) -> Vec<String> {
    let mut dirs = Vec::new();
    for name in ["autoexec.sas", "setup.sas", "init.sas"] {
        let path = workspace_dir.join(name);
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        if !meta.is_file() || meta.len() > MAX_SETUP_FILE_BYTES {
            continue;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        if bytes.contains(&0) {
            continue;
        }
        let text = decode_sas_bytes(&bytes);
        let info = extract_file_include_info(&text, Some(workspace_dir), Some(workspace_dir));
        for d in info.sasautos_dirs {
            push_unique_dir(&mut dirs, d);
        }
    }
    dirs
}

/// 按优先级解析 SAS 宏定义：
/// 1. 当前文档（含未保存编辑）
/// 2. 其他已打开标签页（含未保存编辑）
/// 3. 当前文档显式 `%include` / `%inc` 引入的本地文件
/// 4. 工作区 `.sas` 文件（优先同名 `<name>.sas` 与 macros 目录）
/// 5. 外部本地/UNC `SASAUTOS` 目录（代码设置 + 项目 setup 文件 + 实时 IOM 会话）
/// 6. 远程 SAS IOM 服务器 `SASAUTOS` 目录中的源文件
pub fn resolve_macro_definition(
    state: &Arc<RwLock<MacroNavState>>,
    current_nav_id: u64,
    current_path: Option<&Path>,
    current_text: &str,
    macro_name_lower: &str,
) -> Vec<ResolvedMacro> {
    let mut out = Vec::new();
    let mut seen_keys: HashSet<String> = HashSet::new();

    // 1. 当前文件
    for def in find_macro_definitions(current_text) {
        if def.name_lower == macro_name_lower {
            out.push(ResolvedMacro {
                target: ResolvedMacroTarget::Current,
                def: Some(def),
                source_label: "当前文件".to_string(),
            });
            return out;
        }
    }

    let (workspace_dir, open_tabs_snapshot, iom_dirs, remote_paths) = {
        let Ok(guard) = state.read() else {
            return out;
        };
        let tabs: Vec<OpenTabEntry> = guard
            .open_tabs
            .values()
            .filter(|t| t.nav_id != current_nav_id)
            .cloned()
            .collect();
        let remotes = guard
            .remote_sasautos_files
            .get(macro_name_lower)
            .cloned()
            .unwrap_or_default();
        (
            guard.workspace_dir.clone(),
            tabs,
            guard.sasautos_dirs.clone(),
            remotes,
        )
    };

    let current_file_dir = current_path.and_then(Path::parent);
    let current_include_info =
        extract_file_include_info(current_text, current_file_dir, Some(workspace_dir.as_path()));
    let current_key = current_path.map(path_cmp_key);

    // 2. 其他已打开标签页（优先文件名匹配的标签页）
    let mut ordered_tabs = open_tabs_snapshot.clone();
    ordered_tabs.sort_by_key(|t| {
        let stem_hit = t
            .path
            .as_deref()
            .is_some_and(|p| file_stem_matches(p, macro_name_lower));
        (!stem_hit, t.nav_id)
    });
    for tab in &ordered_tabs {
        if let Some(def) = tab.defs.iter().find(|d| d.name_lower == macro_name_lower) {
            if let Some(p) = &tab.path {
                seen_keys.insert(path_cmp_key(p));
            }
            if let Some(r) = &tab.remote_source {
                seen_keys.insert(r.clone());
            }
            let label = tab
                .path
                .as_deref()
                .map(|p| format_source_label(p, &workspace_dir))
                .or_else(|| tab.remote_source.as_ref().map(|r| format!("远程 SAS: {r}")))
                .unwrap_or_else(|| tab.title.clone());
            out.push(ResolvedMacro {
                target: ResolvedMacroTarget::OpenTab {
                    nav_id: tab.nav_id,
                    path: tab.path.clone(),
                },
                def: Some(def.clone()),
                source_label: label,
            });
        }
    }
    if !out.is_empty() {
        return out;
    }

    // 3. 当前文件显式 %include 的文件（后引入者优先）
    {
        let Ok(mut guard) = state.write() else {
            return out;
        };
        for inc_path in current_include_info.include_paths.iter().rev() {
            let key = path_cmp_key(inc_path);
            if current_key.as_deref() == Some(key.as_str()) || !seen_keys.insert(key) {
                continue;
            }
            let defs = guard.cached_defs_for_file(inc_path);
            if let Some(def) = defs.into_iter().find(|d| d.name_lower == macro_name_lower) {
                out.push(ResolvedMacro {
                    target: ResolvedMacroTarget::LocalFile(inc_path.clone()),
                    def: Some(def),
                    source_label: format_source_label(inc_path, &workspace_dir),
                });
            }
        }
        if !out.is_empty() {
            return out;
        }

        // 4. 工作区 .sas 文件（优先 <name>.sas 与 macro 目录）
        guard.refresh_workspace_files();
        let mut ws_files = guard.workspace_files.clone();
        ws_files.sort_by_key(|p| {
            let stem_hit = file_stem_matches(p, macro_name_lower);
            let macro_hint = path_has_macro_dir_hint(p);
            (!stem_hit, !macro_hint, p.as_os_str().len(), p.clone())
        });
        for file in ws_files {
            let key = path_cmp_key(&file);
            if current_key.as_deref() == Some(key.as_str()) || seen_keys.contains(&key) {
                continue;
            }
            let defs = guard.cached_defs_for_file(&file);
            if let Some(def) = defs.into_iter().find(|d| d.name_lower == macro_name_lower) {
                seen_keys.insert(key);
                out.push(ResolvedMacro {
                    target: ResolvedMacroTarget::LocalFile(file.clone()),
                    def: Some(def),
                    source_label: format_source_label(&file, &workspace_dir),
                });
                return out;
            }
        }

        // 5. 外部本地/UNC SASAUTOS 目录
        let mut sasautos_dirs = Vec::new();
        for d in current_include_info.sasautos_dirs {
            push_unique_dir(&mut sasautos_dirs, d);
        }
        for d in collect_setup_sasautos(&workspace_dir) {
            push_unique_dir(&mut sasautos_dirs, d);
        }
        for tab in &open_tabs_snapshot {
            for d in &tab.include_info.sasautos_dirs {
                push_unique_dir(&mut sasautos_dirs, d.clone());
            }
        }
        for d in iom_dirs {
            push_unique_dir(&mut sasautos_dirs, d);
        }

        let mut local_dirs = Vec::new();
        for dir_str in sasautos_dirs {
            let dir_path = PathBuf::from(&dir_str);
            if !dir_path.is_dir() {
                continue;
            }
            if let Some(candidate) = find_autocall_file_in_dir(&dir_path, macro_name_lower) {
                let key = path_cmp_key(&candidate);
                if seen_keys.insert(key) {
                    let def = guard
                        .cached_defs_for_file(&candidate)
                        .into_iter()
                        .find(|d| d.name_lower == macro_name_lower);
                    let label = format_source_label(&candidate, &workspace_dir);
                    out.push(ResolvedMacro {
                        target: ResolvedMacroTarget::LocalFile(candidate),
                        def,
                        source_label: label,
                    });
                    return out;
                }
            }
            local_dirs.push(dir_path);
        }

        for dir_path in local_dirs {
            let Ok(rd) = std::fs::read_dir(&dir_path) else {
                continue;
            };
            let mut count = 0usize;
            for entry in rd.flatten() {
                let p = entry.path();
                if !p.is_file()
                    || !p
                        .extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("sas"))
                {
                    continue;
                }
                count += 1;
                if count > MAX_SASAUTOS_SCAN_FILES {
                    break;
                }
                let key = path_cmp_key(&p);
                if current_key.as_deref() == Some(key.as_str()) || seen_keys.contains(&key) {
                    continue;
                }
                let defs = guard.cached_defs_for_file(&p);
                if let Some(def) = defs.into_iter().find(|d| d.name_lower == macro_name_lower) {
                    seen_keys.insert(key);
                    out.push(ResolvedMacro {
                        target: ResolvedMacroTarget::LocalFile(p.clone()),
                        def: Some(def),
                        source_label: format_source_label(&p, &workspace_dir),
                    });
                    return out;
                }
            }
        }
    }

    // 6. 远程 SAS IOM 服务器 SASAUTOS 文件
    for remote_path in remote_paths {
        let local_candidate = PathBuf::from(&remote_path);
        if local_candidate.is_file() {
            let def = state
                .write()
                .ok()
                .and_then(|mut g| {
                    g.cached_defs_for_file(&local_candidate)
                        .into_iter()
                        .find(|d| d.name_lower == macro_name_lower)
                });
            out.push(ResolvedMacro {
                target: ResolvedMacroTarget::LocalFile(local_candidate.clone()),
                def,
                source_label: format_source_label(&local_candidate, &workspace_dir),
            });
            return out;
        }
        out.push(ResolvedMacro {
            target: ResolvedMacroTarget::RemoteFile {
                macro_name: macro_name_lower.to_string(),
                remote_path: remote_path.clone(),
            },
            def: None,
            source_label: format!("远程 SAS: {remote_path}"),
        });
        return out;
    }

    out
}

// ---------- GPUI LSP Providers ----------

pub struct SasDefinitionProvider {
    nav_state: Arc<RwLock<MacroNavState>>,
    nav_id: u64,
    doc_path: Arc<RwLock<Option<PathBuf>>>,
}

impl SasDefinitionProvider {
    pub fn new(
        nav_state: Arc<RwLock<MacroNavState>>,
        nav_id: u64,
        doc_path: Arc<RwLock<Option<PathBuf>>>,
    ) -> Self {
        Self {
            nav_state,
            nav_id,
            doc_path,
        }
    }
}

impl DefinitionProvider for SasDefinitionProvider {
    fn definitions(
        &self,
        text: &Rope,
        offset: usize,
        _window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Vec<lsp_types::LocationLink>>> {
        let source = text.to_string();
        let Some(mref) = extract_macro_ref_at(&source, offset, false) else {
            return Task::ready(Ok(Vec::new()));
        };
        let origin_range = byte_range_to_lsp_range(&source, &mref.range);
        if let Some(def) = find_macro_definitions(&source)
            .into_iter()
            .find(|d| d.name_lower == mref.name_lower)
        {
            let resolved = ResolvedMacro {
                target: ResolvedMacroTarget::Current,
                def: Some(def),
                source_label: "当前文件".to_string(),
            };
            return Task::ready(Ok(resolved.to_location_link(origin_range).into_iter().collect()));
        }

        let nav_state = self.nav_state.clone();
        let nav_id = self.nav_id;
        let current_path = self.doc_path.read().ok().and_then(|g| g.clone());
        cx.background_executor().spawn(async move {
            let results = resolve_macro_definition(
                &nav_state,
                nav_id,
                current_path.as_deref(),
                &source,
                &mref.name_lower,
            );
            Ok(results
                .into_iter()
                .filter_map(|r| r.to_location_link(origin_range))
                .collect())
        })
    }
}

pub struct SasHoverProvider {
    nav_state: Arc<RwLock<MacroNavState>>,
    nav_id: u64,
    doc_path: Arc<RwLock<Option<PathBuf>>>,
}

impl SasHoverProvider {
    pub fn new(
        nav_state: Arc<RwLock<MacroNavState>>,
        nav_id: u64,
        doc_path: Arc<RwLock<Option<PathBuf>>>,
    ) -> Self {
        Self {
            nav_state,
            nav_id,
            doc_path,
        }
    }
}

impl HoverProvider for SasHoverProvider {
    fn hover(
        &self,
        text: &Rope,
        offset: usize,
        _window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Option<lsp_types::Hover>>> {
        let source = text.to_string();
        let Some(mref) = extract_macro_ref_at(&source, offset, false) else {
            return Task::ready(Ok(None));
        };
        let origin_range = byte_range_to_lsp_range(&source, &mref.range);
        if let Some(def) = find_macro_definitions(&source)
            .into_iter()
            .find(|d| d.name_lower == mref.name_lower)
        {
            let resolved = ResolvedMacro {
                target: ResolvedMacroTarget::Current,
                def: Some(def),
                source_label: "当前文件".to_string(),
            };
            return Task::ready(Ok(Some(resolved.to_hover(origin_range, &mref.name))));
        }

        let nav_state = self.nav_state.clone();
        let nav_id = self.nav_id;
        let current_path = self.doc_path.read().ok().and_then(|g| g.clone());
        cx.background_executor().spawn(async move {
            let results = resolve_macro_definition(
                &nav_state,
                nav_id,
                current_path.as_deref(),
                &source,
                &mref.name_lower,
            );
            Ok(results
                .first()
                .map(|r| r.to_hover(origin_range, &mref.name)))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_macro_ref_respects_comments_strings_datalines_and_builtins() {
        let code = r#"
/* %ignored_block(x=1); */
%* %ignored_macro_cmt;
* %ignored_star_cmt;
%if &x=1 %then %do;
    %put %sysfunc(today());
    %m_chklog(pgm_type=Tables, pgm_name=T1);
    title "%m_title.";
    footnote '%not_expanded';
%end;
data a;
    datalines;
%not_in_datalines
;
run;
"#;
        let at_ignored_block = code.find("%ignored_block").unwrap() + 2;
        assert!(extract_macro_ref_at(code, at_ignored_block, false).is_none());

        let at_ignored_mc = code.find("%ignored_macro_cmt").unwrap() + 2;
        assert!(extract_macro_ref_at(code, at_ignored_mc, false).is_none());

        let at_ignored_star = code.find("%ignored_star_cmt").unwrap() + 2;
        assert!(extract_macro_ref_at(code, at_ignored_star, false).is_none());

        let at_if = code.find("%if").unwrap() + 1;
        assert!(extract_macro_ref_at(code, at_if, false).is_none());

        let at_sysfunc = code.find("%sysfunc").unwrap() + 2;
        assert!(extract_macro_ref_at(code, at_sysfunc, false).is_none());

        let chk_start = code.find("%m_chklog").unwrap();
        let chk_end = chk_start + "%m_chklog".len();
        let r = extract_macro_ref_at(code, chk_start + 3, false).unwrap();
        assert_eq!(r.name, "m_chklog");
        assert_eq!(r.range, chk_start..chk_end);
        assert!(extract_macro_ref_at(code, chk_end, false).is_none());
        assert_eq!(
            extract_macro_ref_at(code, chk_end, true).unwrap().name,
            "m_chklog"
        );

        let title_pos = code.find("%m_title").unwrap() + 1;
        assert_eq!(
            extract_macro_ref_at(code, title_pos, false).unwrap().name,
            "m_title"
        );

        let sq_pos = code.find("%not_expanded").unwrap() + 1;
        assert!(extract_macro_ref_at(code, sq_pos, false).is_none());

        let dl_pos = code.find("%not_in_datalines").unwrap() + 1;
        assert!(extract_macro_ref_at(code, dl_pos, false).is_none());
    }

    #[test]
    fn find_macro_defs_handles_multiline_doc_comment_and_unicode_col() {
        let code = "/* 中文说明：检查日志\r\n * 返回警告计数 */\r\n/* 前缀中文 */ %macro m_chklog(\r\n    pgm_type=,\r\n    pgm_name=\r\n);\r\n%mend;\r\n\"%macro fake;\"\r\n";
        let defs = find_macro_definitions(code);
        assert_eq!(defs.len(), 1);
        let d = &defs[0];
        assert_eq!(d.name, "m_chklog");
        assert_eq!(d.line_0, 2);
        // "/* 前缀中文 */ %macro " -> 18 Unicode characters
        assert_eq!(d.col_0, 18);
        assert_eq!(d.end_col_0, 26);
        assert_eq!(
            d.signature,
            "%macro m_chklog( pgm_type=, pgm_name= );"
        );
        assert_eq!(d.doc_comment.as_deref(), Some("前缀中文"));

        let code2 = "/* 文档说明\n * 第二行 */\n%macro my_mac(a=1);\n%mend;\n";
        let defs2 = find_macro_definitions(code2);
        assert_eq!(defs2.len(), 1);
        assert_eq!(
            defs2[0].doc_comment.as_deref(),
            Some("文档说明\n第二行")
        );
    }

    #[test]
    fn include_let_filename_and_sasautos_parsing() {
        let dir = tempfile::tempdir().unwrap();
        let mac_dir = dir.path().join("macros");
        std::fs::create_dir_all(&mac_dir).unwrap();
        let inc_file = mac_dir.join("m_inc.sas");
        let mem_file = mac_dir.join("m_mem.sas");
        std::fs::write(&inc_file, "%macro m_inc; %mend;").unwrap();
        std::fs::write(&mem_file, "%macro m_mem; %mend;").unwrap();
        let auto_dir = dir.path().join("auto");
        std::fs::create_dir_all(&auto_dir).unwrap();

        let code = format!(
            "%let mdir = {};\nfilename maclib \"&mdir.\";\noptions sasautos=(\"{}\" maclib);\n%include \"&mdir./m_inc.sas\";\n%inc maclib(m_mem);\n",
            mac_dir.display(),
            auto_dir.display()
        );
        let info = extract_file_include_info(&code, Some(dir.path()), Some(dir.path()));
        assert!(info.include_paths.iter().any(|p| p == &inc_file));
        assert!(info.include_paths.iter().any(|p| p == &mem_file));
        assert_eq!(info.sasautos_dirs.len(), 2);
    }

    #[test]
    fn resolver_respects_priority_order() {
        let ws = tempfile::tempdir().unwrap();
        let ext = tempfile::tempdir().unwrap();
        let ws_macros = ws.path().join("macros");
        std::fs::create_dir_all(&ws_macros).unwrap();
        let main_path = ws.path().join("main.sas");
        let inc_path = ws.path().join("inc_override.sas");
        let ws_macro_path = ws_macros.join("m_shared.sas");
        let ws_other_path = ws.path().join("utils.sas");
        let ext_macro_path = ext.path().join("m_global.sas");
        std::fs::write(&inc_path, "%macro m_shared(from=inc); %mend;").unwrap();
        std::fs::write(&ws_macro_path, "%macro m_shared(from=ws_stem); %mend;").unwrap();
        std::fs::write(&ws_other_path, "%macro m_util; %mend;").unwrap();
        std::fs::write(&ext_macro_path, "%macro m_global(x=1); %mend;").unwrap();

        let state = Arc::new(RwLock::new(MacroNavState::new(ws.path().to_path_buf())));
        {
            let mut g = state.write().unwrap();
            let mut remote = HashMap::new();
            remote.insert(
                "m_remote".to_string(),
                vec!["/opt/sas/macros/m_remote.sas".to_string()],
            );
            g.set_iom_sasautos(vec![ext.path().display().to_string()], remote);
            g.upsert_open_tab(
                2,
                Some(ws.path().join("draft.sas")),
                None,
                "draft.sas".to_string(),
                "%macro m_shared(from=tab); %mend;",
            );
        }

        // 1. 当前文件优先
        let cur = resolve_macro_definition(
            &state,
            1,
            Some(&main_path),
            "%macro m_shared(from=cur); %mend;\n%m_shared;",
            "m_shared",
        );
        assert!(matches!(cur[0].target, ResolvedMacroTarget::Current));

        // 2. 已打开标签页优先于磁盘
        let from_tab = resolve_macro_definition(
            &state,
            1,
            Some(&main_path),
            "%include \"inc_override.sas\";\n%m_shared;",
            "m_shared",
        );
        assert!(matches!(
            from_tab[0].target,
            ResolvedMacroTarget::OpenTab { nav_id: 2, .. }
        ));

        // 3. 关闭标签页后，%include 优先于工作区其他文件
        state.write().unwrap().remove_open_tab(2);
        let from_inc = resolve_macro_definition(
            &state,
            1,
            Some(&main_path),
            "%include \"inc_override.sas\";\n%m_shared;",
            "m_shared",
        );
        assert_eq!(
            from_inc[0].target,
            ResolvedMacroTarget::LocalFile(inc_path.clone())
        );

        // 4. 工作区同名文件与非同名文件
        let from_ws =
            resolve_macro_definition(&state, 1, Some(&main_path), "%m_shared;", "m_shared");
        assert_eq!(
            from_ws[0].target,
            ResolvedMacroTarget::LocalFile(ws_macro_path)
        );
        let from_util =
            resolve_macro_definition(&state, 1, Some(&main_path), "%m_util;", "m_util");
        assert_eq!(
            from_util[0].target,
            ResolvedMacroTarget::LocalFile(ws_other_path)
        );

        // 5. 外部 SASAUTOS 目录
        let from_ext =
            resolve_macro_definition(&state, 1, Some(&main_path), "%m_global;", "m_global");
        assert_eq!(
            from_ext[0].target,
            ResolvedMacroTarget::LocalFile(ext_macro_path)
        );

        // 6. 远程 SASAUTOS 文件
        let from_remote =
            resolve_macro_definition(&state, 1, Some(&main_path), "%m_remote;", "m_remote");
        assert_eq!(
            from_remote[0].target,
            ResolvedMacroTarget::RemoteFile {
                macro_name: "m_remote".to_string(),
                remote_path: "/opt/sas/macros/m_remote.sas".to_string(),
            }
        );
    }

    #[test]
    fn nav_uri_roundtrip_handles_windows_unc_chinese_and_unix() {
        let targets = vec![
            ResolvedMacroTarget::Current,
            ResolvedMacroTarget::OpenTab {
                nav_id: 42,
                path: None,
            },
            ResolvedMacroTarget::LocalFile(PathBuf::from(r"D:\测试 目录\macros\m_chklog.sas")),
            ResolvedMacroTarget::LocalFile(PathBuf::from(r"\\server\share\宏 库\m_chklog.sas")),
            ResolvedMacroTarget::RemoteFile {
                macro_name: "m_chklog".to_string(),
                remote_path: "/opt/sas/中文 macros/m_chklog.sas".to_string(),
            },
        ];
        for t in targets {
            let uri = make_nav_uri(&t).expect("uri encode");
            let parsed = parse_nav_uri(&uri).expect("uri decode");
            match (t, parsed) {
                (ResolvedMacroTarget::Current, NavUriTarget::Current) => {}
                (ResolvedMacroTarget::OpenTab { nav_id, .. }, NavUriTarget::OpenTab(id)) => {
                    assert_eq!(nav_id, id);
                }
                (ResolvedMacroTarget::LocalFile(a), NavUriTarget::LocalFile(b)) => {
                    assert_eq!(a, b);
                }
                (
                    ResolvedMacroTarget::RemoteFile {
                        macro_name: m1,
                        remote_path: p1,
                    },
                    NavUriTarget::RemoteFile {
                        macro_name: m2,
                        remote_path: p2,
                    },
                ) => {
                    assert_eq!(m1, m2);
                    assert_eq!(p1, p2);
                }
                other => panic!("mismatch: {other:?}"),
            }
        }
    }
}
