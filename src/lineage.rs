//! 数据集血缘与变更影响分析（纯静态解析 + 运行时观察输出叠加，不提交任何 SAS 代码）。
//!
//! 回答两个核心问题：
//! 1. 这张表由哪些程序生成？（上游生产者，含直接与间接）
//! 2. 改动它后，哪些下游程序值得复查？（显式区分直接下游与间接下游）
//!
//! 证据来源显式区分三类：
//! - `EvidenceSource::StaticSource`：源码推断（DATA/SET/MERGE/UPDATE/MODIFY/PROC/SQL/%include）
//! - `EvidenceSource::RuntimeObserved`：运行时观察到输出（仅标记输出，不反推输入）
//! - `EvidenceSource::DynamicUnresolved`：动态宏变量/宏函数名称未解析（不静默丢弃、不强行猜测）

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::Rc;

pub const MAX_LINEAGE_FILES: usize = 500;
pub const MAX_LINEAGE_FILE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_INCLUDE_DEPTH: usize = 16;
const MAX_TRAVERSAL_DEPTH: usize = 32;
const MAX_CYCLES_REPORTED: usize = 20;

// ---------------------------------------------------------------------------
// Core data types
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DatasetId {
    pub lib: String,
    pub name: String,
}

impl DatasetId {
    pub fn new(lib: impl AsRef<str>, name: impl AsRef<str>) -> Self {
        Self {
            lib: lib.as_ref().trim().to_ascii_uppercase(),
            name: name.as_ref().trim().to_ascii_uppercase(),
        }
    }

    pub fn key(&self) -> String {
        format!("{}.{}", self.lib, self.name)
    }

    pub fn is_work(&self) -> bool {
        self.lib.eq_ignore_ascii_case("WORK")
    }

    /// 解析用户输入的查询字符串（支持 `SDTM.DM` 或单层 `DM` -> `WORK.DM`）。
    pub fn parse_user_query(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        if let Some((lib, name)) = trimmed.split_once('.') {
            let lib = lib.trim();
            let name = name.trim();
            if is_valid_sas_ident(lib) && is_valid_sas_ident(name) {
                return Some(Self::new(lib, name));
            }
            return None;
        }
        if is_valid_sas_ident(trimmed) {
            return Some(Self::new("WORK", trimmed));
        }
        None
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EvidenceSource {
    StaticSource,
    SameFileMacroLet,
    RuntimeObserved,
    DynamicUnresolved,
}

impl EvidenceSource {
    pub fn label(self) -> &'static str {
        match self {
            Self::StaticSource => "源码推断",
            Self::SameFileMacroLet => "同文件 %let 推断",
            Self::RuntimeObserved => "运行时观察到输出",
            Self::DynamicUnresolved => "动态未解析",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EdgeRole {
    Read,
    Write,
}

impl EdgeRole {
    pub fn label(self) -> &'static str {
        match self {
            Self::Read => "读取",
            Self::Write => "写入",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AccessKind {
    DataOutput,
    SetInput,
    MergeInput,
    UpdateInput,
    ModifyInput,
    ProcDataInput,
    ProcClassDataInput,
    ProcSortInPlace,
    ProcSortExtraOutput,
    ProcContentsOut2,
    ProcOutOutput,
    ProcAppendBaseOutput,
    ProcAppendDataInput,
    ProcCompareInput,
    ProcOutputOut,
    ProcTablesOut,
    SqlCreateTable,
    SqlCreateView,
    SqlWrite,
    SqlFromInput,
    SqlJoinInput,
    RuntimeOutput,
}

impl AccessKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::DataOutput => "DATA 输出",
            Self::SetInput => "SET 输入",
            Self::MergeInput => "MERGE 输入",
            Self::UpdateInput => "UPDATE 输入",
            Self::ModifyInput => "MODIFY 输入",
            Self::ProcDataInput => "PROC DATA=",
            Self::ProcClassDataInput => "PROC CLASSDATA=",
            Self::ProcSortInPlace => "PROC SORT 原地排序",
            Self::ProcSortExtraOutput => "PROC SORT 重复或唯一记录输出",
            Self::ProcContentsOut2 => "PROC CONTENTS OUT2=",
            Self::ProcOutOutput => "PROC OUT=",
            Self::ProcAppendBaseOutput => "PROC APPEND BASE=",
            Self::ProcAppendDataInput => "PROC APPEND DATA=",
            Self::ProcCompareInput => "PROC COMPARE",
            Self::ProcOutputOut => "OUTPUT OUT=",
            Self::ProcTablesOut => "TABLES OUT=",
            Self::SqlCreateTable => "SQL CREATE TABLE",
            Self::SqlCreateView => "SQL CREATE VIEW",
            Self::SqlWrite => "SQL 写入",
            Self::SqlFromInput => "SQL FROM",
            Self::SqlJoinInput => "SQL JOIN",
            Self::RuntimeOutput => "运行输出观察",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceLocation {
    pub file_path: Option<PathBuf>,
    pub tab_nav_id: Option<u64>,
    pub display_name: String,
    /// 1-based line number; 0 means file-level runtime observation (jump opens line 1).
    pub line: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DatasetEvidence {
    pub dataset: DatasetId,
    pub role: EdgeRole,
    pub kind: AccessKind,
    pub source: EvidenceSource,
    pub location: SourceLocation,
    pub via_include: Option<String>,
    pub snippet: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DynamicRef {
    pub raw_expr: String,
    pub role: EdgeRole,
    pub kind: AccessKind,
    pub location: SourceLocation,
    pub via_include: Option<String>,
}

impl DynamicRef {
    pub fn source(&self) -> EvidenceSource {
        EvidenceSource::DynamicUnresolved
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IncludeEdge {
    pub target: PathBuf,
    pub line: usize,
}

#[derive(Clone, Debug)]
pub struct FileLineage {
    pub file_path: Option<PathBuf>,
    pub tab_nav_id: Option<u64>,
    pub display_name: String,
    pub reads: Vec<DatasetEvidence>,
    pub writes: Vec<DatasetEvidence>,
    pub unresolved_dynamic: Vec<DynamicRef>,
    pub includes: Vec<IncludeEdge>,
    pub from_unsaved_tab: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimeOutputRecord {
    pub workspace_epoch: u64,
    pub session_epoch: u64,
    pub file_path: PathBuf,
    pub display_name: String,
    pub dataset: DatasetId,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScanCoverage {
    pub scanned_files: usize,
    pub total_sas_files: usize,
    pub truncated_by_file_limit: bool,
    pub skipped_large_files: usize,
    pub max_files: usize,
    pub max_file_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProgramImpact {
    pub file_path: Option<PathBuf>,
    pub tab_nav_id: Option<u64>,
    pub display_name: String,
    pub depth: usize,
    pub via_chain: Vec<String>,
    pub evidence: Vec<DatasetEvidence>,
    pub from_unsaved_tab: bool,
}

#[derive(Clone, Debug)]
pub struct LineageQueryResult {
    pub target: DatasetId,
    pub upstream_producers: Vec<ProgramImpact>,
    pub downstream_direct: Vec<ProgramImpact>,
    pub downstream_indirect: Vec<ProgramImpact>,
    pub cycles: Vec<Vec<String>>,
    pub unresolved_dynamic: Vec<DynamicRef>,
    pub work_table_note: Option<String>,
}

#[derive(Clone, Debug)]
pub struct ProgramLineageResult {
    pub display_name: String,
    pub from_unsaved_tab: bool,
    pub reads: Vec<DatasetEvidence>,
    pub writes: Vec<DatasetEvidence>,
    pub downstream_direct: Vec<ProgramImpact>,
    pub downstream_indirect: Vec<ProgramImpact>,
    pub cycles: Vec<Vec<String>>,
    pub unresolved_dynamic: Vec<DynamicRef>,
}

// ---------------------------------------------------------------------------
// Path helpers
// ---------------------------------------------------------------------------

pub fn norm_path_key(path: &Path) -> String {
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let s = abs.to_string_lossy().replace('\\', "/");
    if cfg!(windows) {
        s.to_ascii_lowercase()
    } else {
        s
    }
}

fn display_relative(path: &Path, workspace_dir: Option<&Path>) -> String {
    if let Some(ws) = workspace_dir {
        if let Ok(rel) = path.strip_prefix(ws) {
            return rel.to_string_lossy().replace('\\', "/");
        }
        // Windows 大小写不敏感前缀匹配
        if cfg!(windows) {
            let p_str = path.to_string_lossy().replace('\\', "/");
            let ws_str = ws.to_string_lossy().replace('\\', "/");
            let ws_trim = ws_str.trim_end_matches('/');
            if p_str.len() > ws_trim.len()
                && p_str[..ws_trim.len()].eq_ignore_ascii_case(ws_trim)
                && p_str.as_bytes().get(ws_trim.len()) == Some(&b'/')
            {
                return p_str[ws_trim.len() + 1..].to_string();
            }
        }
    }
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().replace('\\', "/"))
}

// ---------------------------------------------------------------------------
// SAS Tokenizer (strict comment / string / datalines skipping)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
enum TokenKind {
    Semi,
    LParen,
    RParen,
    Comma,
    Eq,
    Slash,
    Range,
    String,
    Word,
}

#[derive(Clone, Debug)]
struct Token {
    line: usize,
    text: String,
    kind: TokenKind,
    /// True if this token immediately follows the previous token with no whitespace.
    adjacent_prev: bool,
}

use crate::sas_lexer::{
    count_newlines, datalines_terminator, is_ident_cont, is_ident_start,
    is_valid_ident as is_valid_sas_ident, skip_datalines_with_lines,
};

fn is_word_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'&' | b'%' | b'$')
}

#[derive(Default)]
struct SasTokens {
    items: Vec<Token>,
    // 血缘可尽力提取证据；执行协调不能把被跳过的语法当作已识别。
    incomplete: bool,
    session_lock: bool,
}

// 超预算时仍检查显式常驻语句，但不保存 token 或复制正文。
fn tokenize_sas(text: &str, collect: bool) -> SasTokens {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut scan = SasTokens::default();
    let mut lock_pending = false;
    let mut i = 0usize;
    let mut line = 1usize;
    let mut stmt_start = true;
    let mut pending_data_end: Option<&'static str> = None;
    let mut saw_space = true;

    while i < len {
        let b = bytes[i];
        // UTF-8 BOM
        if i == 0 && bytes.get(0..3) == Some(&[0xef, 0xbb, 0xbf]) {
            i += 3;
            continue;
        }
        if b.is_ascii_whitespace() {
            if b == b'\n' {
                line += 1;
            }
            saw_space = true;
            i += 1;
            continue;
        }
        // Block comment /* ... */
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            let start = i;
            i += 2;
            while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            scan.incomplete |= i + 1 >= len;
            let end = (i + 2).min(len);
            line += count_newlines(&bytes[start..end]);
            i = end;
            saw_space = true;
            continue;
        }
        // Macro comment %* ... ;
        if b == b'%' && i + 1 < len && bytes[i + 1] == b'*' {
            scan.incomplete = true;
            let start = i;
            i += 2;
            while i < len && bytes[i] != b';' {
                i += 1;
            }
            if i < len && bytes[i] == b';' {
                i += 1;
            }
            line += count_newlines(&bytes[start..i]);
            stmt_start = true;
            pending_data_end = None;
            saw_space = true;
            continue;
        }
        // 允许 lock /* ... */ = 1 这样的同名变量赋值。
        if std::mem::take(&mut lock_pending) && b != b'=' {
            scan.session_lock = true;
            if !collect { return scan; }
        }
        // Statement comment * ... ; 可触发宏展开，不用它证明表级访问范围。
        if stmt_start && b == b'*' {
            let start = i;
            i += 1;
            while i < len && bytes[i] != b';' {
                scan.incomplete |= matches!(bytes[i], b'%' | b'&');
                i += 1;
            }
            scan.incomplete |= i == len;
            if i < len && bytes[i] == b';' {
                i += 1;
            }
            line += count_newlines(&bytes[start..i]);
            stmt_start = true;
            pending_data_end = None;
            saw_space = true;
            continue;
        }
        // Single or double quoted string
        if b == b'\'' || b == b'"' {
            let quote = b;
            let mut closed = false;
            let start = i;
            let tok_line = line;
            i += 1;
            while i < len {
                if bytes[i] == quote {
                    if i + 1 < len && bytes[i + 1] == quote {
                        i += 2;
                    } else {
                        i += 1;
                        closed = true;
                        break;
                    }
                } else {
                    if bytes[i] == b'\n' {
                        line += 1;
                    }
                    i += 1;
                }
            }
            scan.incomplete |= !closed;
            if collect {
                scan.items.push(Token {
                    line: tok_line,
                    text: text[start..i].to_string(),
                    kind: TokenKind::String,
                    adjacent_prev: !saw_space,
                });
            }
            stmt_start = false;
            pending_data_end = None;
            saw_space = false;
            continue;
        }
        let punctuation = match b {
            b';' => Some(TokenKind::Semi),
            b'(' => Some(TokenKind::LParen),
            b')' => Some(TokenKind::RParen),
            b',' => Some(TokenKind::Comma),
            b'=' => Some(TokenKind::Eq),
            b'/' => Some(TokenKind::Slash),
            b':' | b'-' => Some(TokenKind::Range),
            _ => None,
        };
        if let Some(kind) = punctuation {
            if collect {
                scan.items.push(Token { line, text: (b as char).to_string(), kind, adjacent_prev: !saw_space });
            }
            i += 1;
            stmt_start = b == b';';
            if stmt_start && let Some(term) = pending_data_end {
                i = skip_datalines_with_lines(text, i, term, &mut line);
            }
            pending_data_end = None;
            saw_space = stmt_start;
            continue;
        }
        if is_word_char(b) {
            let start = i;
            let tok_line = line;
            i += 1;
            while i < len && is_word_char(bytes[i]) {
                i += 1;
            }
            let word = &text[start..i];
            lock_pending = stmt_start && (word.eq_ignore_ascii_case("lock") || word.eq_ignore_ascii_case("sasfile"));
            pending_data_end = if stmt_start && word.len() <= 10 {
                datalines_terminator(&word.to_ascii_lowercase())
            } else { None };
            if collect {
                scan.items.push(Token {
                    line: tok_line,
                    text: word.to_string(),
                    kind: TokenKind::Word,
                    adjacent_prev: !saw_space,
                });
            }
            stmt_start = word.eq_ignore_ascii_case("then") || word.eq_ignore_ascii_case("else")
                || word.eq_ignore_ascii_case("%then") || word.eq_ignore_ascii_case("%else");
            saw_space = false;
            continue;
        }
        // Any other punctuation / UTF-8 character
        scan.incomplete = true;
        let ch = text[i..].chars().next().unwrap();
        i += ch.len_utf8();
        stmt_start = false;
        pending_data_end = None;
        saw_space = false;
    }

    scan.session_lock |= lock_pending;
    scan
}

fn split_statements(tokens: &[Token]) -> Vec<&[Token]> {
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut paren_depth = 0usize;
    for (idx, tok) in tokens.iter().enumerate() {
        match tok.kind {
            TokenKind::LParen => paren_depth += 1,
            TokenKind::RParen => paren_depth = paren_depth.saturating_sub(1),
            TokenKind::Semi if paren_depth == 0 => {
                if idx > start {
                    out.push(&tokens[start..idx]);
                }
                start = idx + 1;
            }
            _ => {}
        }
    }
    if start < tokens.len() {
        out.push(&tokens[start..]);
    }
    out
}

// ---------------------------------------------------------------------------
// Statement extraction
// ---------------------------------------------------------------------------

enum StepMode {
    None,
    Data,
    Proc,
    ProcSql,
}

enum ParsedRef {
    Static(DatasetId),
    Dynamic(String),
    Skipped,
}

fn is_special_dataset(name: &str) -> bool {
    name.eq_ignore_ascii_case("_NULL_")
        || name.eq_ignore_ascii_case("_LAST_")
        || name.eq_ignore_ascii_case("_DATA_")
}

fn find_matching_rparen(tokens: &[Token], open_idx: usize) -> Option<usize> {
    if tokens.get(open_idx)?.kind != TokenKind::LParen {
        return None;
    }
    let mut depth = 0usize;
    for (idx, tok) in tokens.iter().enumerate().skip(open_idx) {
        match tok.kind {
            TokenKind::LParen => depth += 1,
            TokenKind::RParen => {
                depth -= 1;
                if depth == 0 {
                    return Some(idx);
                }
            }
            _ => {}
        }
    }
    None
}

fn format_tokens_compact(tokens: &[Token]) -> String {
    let mut s = String::new();
    for (i, tok) in tokens.iter().enumerate() {
        if i > 0 && !tok.adjacent_prev {
            s.push(' ');
        }
        s.push_str(&tok.text);
    }
    s
}

fn snippet_of(stmt: &[Token]) -> String {
    let raw = format_tokens_compact(stmt);
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let max_chars = 140;
    if collapsed.chars().count() > max_chars {
        let mut s: String = collapsed.chars().take(max_chars).collect();
        s.push('…');
        s
    } else {
        collapsed
    }
}

/// 解析 `tokens[idx]` 处的静态或动态数据集引用，返回 `(ParsedRef, next_idx)`。
/// 会跳过紧随其后的数据集选项括号 `(where=... keep=...)`。
fn parse_dataset_at(tokens: &[Token], idx: usize) -> Option<(ParsedRef, usize)> {
    let tok = tokens.get(idx)?;
    if tok.kind != TokenKind::Word {
        return None;
    }
    let raw = tok.text.trim();
    if raw.is_empty() {
        return None;
    }

    // Dynamic reference containing macro var (`&`) or macro call (`%`)
    if raw.contains('&') || raw.contains('%') {
        let mut end = idx + 1;
        let mut expr = raw.to_string();
        // Capture contiguous macro call `lib.%scan(&list, 1)` or `&lib..%sysfunc(...)`
        while end < tokens.len() {
            let next = &tokens[end];
            if next.kind == TokenKind::LParen && next.adjacent_prev && expr.contains('%') {
                if let Some(close) = find_matching_rparen(tokens, end) {
                    let inner = format_tokens_compact(&tokens[end..=close]);
                    expr.push_str(&inner);
                    end = close + 1;
                    // Also attach immediate `.suffix` after macro call
                    if let Some(after) = tokens.get(end)
                        && after.kind == TokenKind::Word
                        && after.adjacent_prev
                    {
                        expr.push_str(&after.text);
                        end += 1;
                        continue;
                    }
                    continue;
                }
            }
            break;
        }
        // Skip dataset options `(...)`
        if tokens.get(end).is_some_and(|t| t.kind == TokenKind::LParen) {
            if let Some(close) = find_matching_rparen(tokens, end) {
                end = close + 1;
            }
        }
        return Some((ParsedRef::Dynamic(expr), end));
    }

    // Static dataset name: `name` or `lib.name`
    let mut end = idx + 1;
    let parsed = if let Some((lib, name)) = raw.split_once('.') {
        if name.contains('.') {
            return None;
        }
        if is_special_dataset(name) {
            ParsedRef::Skipped
        } else if is_valid_sas_ident(lib) && is_valid_sas_ident(name) {
            ParsedRef::Static(DatasetId::new(lib, name))
        } else {
            return None;
        }
    } else if is_special_dataset(raw) {
        ParsedRef::Skipped
    } else if is_valid_sas_ident(raw) {
        ParsedRef::Static(DatasetId::new("WORK", raw))
    } else {
        return None;
    };

    // Skip dataset options `(...)`
    if tokens.get(end).is_some_and(|t| t.kind == TokenKind::LParen) {
        if let Some(close) = find_matching_rparen(tokens, end) {
            end = close + 1;
        }
    }
    Some((parsed, end))
}

struct ExtractCtx<'a> {
    file_path: Option<&'a Path>,
    tab_nav_id: Option<u64>,
    display_name: &'a str,
    file_lets: &'a HashMap<String, String>,
    reads: Vec<DatasetEvidence>,
    writes: Vec<DatasetEvidence>,
    dynamic: Vec<DynamicRef>,
}

impl<'a> ExtractCtx<'a> {
    fn loc(&self, line: usize) -> SourceLocation {
        SourceLocation {
            file_path: self.file_path.map(Path::to_path_buf),
            tab_nav_id: self.tab_nav_id,
            display_name: self.display_name.to_string(),
            line,
        }
    }

    fn record(&mut self, parsed: ParsedRef, role: EdgeRole, kind: AccessKind, line: usize, snippet: &str) {
        match parsed {
            ParsedRef::Static(dataset) => {
                let ev = DatasetEvidence {
                    dataset,
                    role,
                    kind,
                    source: EvidenceSource::StaticSource,
                    location: self.loc(line),
                    via_include: None,
                    snippet: snippet.to_string(),
                };
                match role {
                    EdgeRole::Read => self.reads.push(ev),
                    EdgeRole::Write => self.writes.push(ev),
                }
            }
            ParsedRef::Dynamic(raw_expr) => {
                if !self.file_lets.is_empty()
                    && let Some(expanded) = expand_macro_dataset_expr(&raw_expr, self.file_lets)
                {
                    if let Some(dataset) = expanded {
                        let ev = DatasetEvidence {
                            dataset,
                            role,
                            kind,
                            source: EvidenceSource::SameFileMacroLet,
                            location: self.loc(line),
                            via_include: None,
                            snippet: snippet.to_string(),
                        };
                        match role {
                            EdgeRole::Read => self.reads.push(ev),
                            EdgeRole::Write => self.writes.push(ev),
                        }
                    }
                    return;
                }
                self.dynamic.push(DynamicRef {
                    raw_expr,
                    role,
                    kind,
                    location: self.loc(line),
                    via_include: None,
                });
            }
            ParsedRef::Skipped => {}
        }
    }
}

enum LetBinding {
    Unique(String),
    Ambiguous,
}

fn expand_macro_vars_strict(input: &str, vars: &HashMap<String, String>) -> Option<String> {
    if input.contains('%') {
        return None;
    }
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'&' && i + 1 < bytes.len() && is_ident_start(bytes[i + 1]) {
            let start = i + 1;
            let mut j = start + 1;
            while j < bytes.len() && is_ident_cont(bytes[j]) {
                j += 1;
            }
            let key = input[start..j].to_ascii_lowercase();
            let val = vars.get(&key)?;
            out.push_str(val);
            i = if bytes.get(j) == Some(&b'.') { j + 1 } else { j };
            continue;
        }
        if bytes[i] == b'&' {
            return None;
        }
        let ch = input[i..].chars().next()?;
        out.push(ch);
        i += ch.len_utf8();
    }
    Some(out)
}

/// 仅提取同文件内值唯一确定的 `%let name = value;`；出现重复不同赋值时标记为歧义，绝不猜测。
fn extract_deterministic_file_lets(statements: &[&[Token]]) -> HashMap<String, String> {
    let mut bindings: HashMap<String, LetBinding> = HashMap::new();
    for stmt in statements {
        let Some(first) = stmt.first() else { continue };
        if first.kind != TokenKind::Word || !first.text.eq_ignore_ascii_case("%LET") {
            continue;
        }
        let Some(name_tok) = stmt.get(1) else { continue };
        if name_tok.kind != TokenKind::Word || !is_valid_sas_ident(&name_tok.text) {
            continue;
        }
        if !stmt.get(2).is_some_and(|t| t.kind == TokenKind::Eq) {
            continue;
        }
        let key = name_tok.text.to_ascii_lowercase();
        let raw_val = format_tokens_compact(&stmt[3..]).trim().to_string();
        if raw_val.is_empty() || raw_val.contains('%') {
            bindings.insert(key, LetBinding::Ambiguous);
            continue;
        }
        match bindings.get_mut(&key) {
            None => {
                bindings.insert(key, LetBinding::Unique(raw_val));
            }
            Some(LetBinding::Unique(existing)) if existing.eq_ignore_ascii_case(&raw_val) => {}
            Some(slot) => *slot = LetBinding::Ambiguous,
        }
    }

    let mut raw_unique: HashMap<String, String> = bindings
        .into_iter()
        .filter_map(|(k, v)| match v {
            LetBinding::Unique(s) => Some((k, s)),
            LetBinding::Ambiguous => None,
        })
        .collect();

    for _ in 0..3 {
        let snapshot = raw_unique.clone();
        let mut changed = false;
        let mut to_remove = Vec::new();
        for (k, v) in &mut raw_unique {
            if !v.contains('&') {
                continue;
            }
            match expand_macro_vars_strict(v, &snapshot) {
                Some(expanded) if expanded != *v => {
                    *v = expanded;
                    changed = true;
                }
                Some(_) => {}
                None => to_remove.push(k.clone()),
            }
        }
        for k in to_remove {
            raw_unique.remove(&k);
        }
        if !changed {
            break;
        }
    }
    raw_unique.retain(|_, v| !v.contains('&') && !v.contains('%'));
    raw_unique
}

/// 返回 `Some(Some(ds))` 表示确定展开为有效表、`Some(None)` 表示 `_null_` 等特殊表、`None` 表示仍动态未解析。
fn expand_macro_dataset_expr(raw: &str, lets: &HashMap<String, String>) -> Option<Option<DatasetId>> {
    let expanded = expand_macro_vars_strict(raw, lets)?;
    let trimmed = expanded.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some((lib, name)) = trimmed.split_once('.') {
        if name.contains('.') {
            return None;
        }
        if is_special_dataset(name) {
            Some(None)
        } else if is_valid_sas_ident(lib) && is_valid_sas_ident(name) {
            Some(Some(DatasetId::new(lib, name)))
        } else {
            None
        }
    } else if is_special_dataset(trimmed) {
        Some(None)
    } else if is_valid_sas_ident(trimmed) {
        Some(Some(DatasetId::new("WORK", trimmed)))
    } else {
        None
    }
}

/// 提取光标字节偏移处的数据集名（跳过注释、字符串、内联数据及常见 SAS 关键字）。
/// 返回 `(DatasetId, 是否为显式两段式 LIB.NAME)`。
pub fn extract_dataset_ref_at(text: &str, offset: usize) -> Option<(DatasetId, bool)> {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let cursor = offset.min(len);
    let mut i = 0usize;
    let mut stmt_start = true;
    let mut pending_data_end: Option<&'static str> = None;

    while i < len {
        let b = bytes[i];
        if i == 0 && bytes.get(0..3) == Some(&[0xef, 0xbb, 0xbf]) {
            i += 3;
            continue;
        }
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            let end = crate::sas_lexer::skip_block_comment(bytes, i);
            if cursor >= i && cursor < end {
                return None;
            }
            i = end;
            continue;
        }
        if b == b'%' && i + 1 < len && bytes[i + 1] == b'*' {
            let end = crate::sas_lexer::skip_until_semicolon(bytes, i + 2);
            if cursor >= i && cursor < end {
                return None;
            }
            i = end;
            stmt_start = true;
            pending_data_end = None;
            continue;
        }
        if stmt_start && b == b'*' {
            let end = crate::sas_lexer::skip_until_semicolon(bytes, i + 1);
            if cursor >= i && cursor < end {
                return None;
            }
            i = end;
            stmt_start = true;
            pending_data_end = None;
            continue;
        }
        if b == b'\'' || b == b'"' {
            let end = crate::sas_lexer::skip_quoted_string(bytes, i);
            if cursor >= i && cursor < end {
                return None;
            }
            i = end;
            stmt_start = false;
            pending_data_end = None;
            continue;
        }
        if b == b';' {
            i += 1;
            if let Some(term) = pending_data_end.take() {
                let end = crate::sas_lexer::skip_datalines(text, i, term);
                if cursor >= i && cursor < end {
                    return None;
                }
                i = end;
            }
            stmt_start = true;
            continue;
        }
        if is_word_char(b) {
            let start = i;
            i += 1;
            while i < len && is_word_char(bytes[i]) {
                i += 1;
            }
            let word = &text[start..i];
            if stmt_start {
                pending_data_end = datalines_terminator(&word.to_ascii_lowercase());
            } else {
                pending_data_end = None;
            }
            if cursor >= start && cursor <= i {
                if word.contains('&') || word.contains('%') {
                    return None;
                }
                if let Some((lib, name)) = word.split_once('.') {
                    if !name.contains('.')
                        && !is_special_dataset(name)
                        && is_valid_sas_ident(lib)
                        && is_valid_sas_ident(name)
                    {
                        return Some((DatasetId::new(lib, name), true));
                    }
                    return None;
                }
                if is_special_dataset(word) || !is_valid_sas_ident(word) {
                    return None;
                }
                let upper = word.to_ascii_uppercase();
                if matches!(
                    upper.as_str(),
                    "DATA" | "SET" | "MERGE" | "UPDATE" | "MODIFY" | "PROC" | "SQL" | "RUN"
                        | "QUIT" | "SELECT" | "FROM" | "JOIN" | "LEFT" | "RIGHT" | "INNER"
                        | "FULL" | "OUTER" | "CROSS" | "ON" | "WHERE" | "GROUP" | "ORDER"
                        | "BY" | "HAVING" | "CREATE" | "TABLE" | "VIEW" | "AS" | "INSERT"
                        | "INTO" | "DELETE" | "IF" | "THEN" | "ELSE" | "DO" | "END" | "OUTPUT"
                        | "OUT" | "IN" | "KEEP" | "DROP" | "RENAME" | "LENGTH" | "FORMAT"
                        | "INFORMAT" | "LABEL" | "VAR" | "CLASS" | "TABLES" | "INPUT" | "PUT"
                        | "LIBNAME" | "FILENAME" | "OPTIONS" | "TITLE" | "FOOTNOTE" | "ODS"
                        | "NULL" | "AND" | "OR" | "NOT" | "SORT" | "MEANS" | "FREQ"
                        | "SUMMARY" | "TRANSPOSE" | "COMPARE" | "BASE" | "APPEND" | "PRINT"
                        | "RETAIN" | "ARRAY" | "CALL" | "STOP" | "RETURN" | "NOPRINT"
                ) {
                    return None;
                }
                return Some((DatasetId::new("WORK", word), false));
            }
            stmt_start = word.eq_ignore_ascii_case("then") || word.eq_ignore_ascii_case("else");
            continue;
        }
        let ch = text[i..].chars().next().unwrap();
        i += ch.len_utf8();
        stmt_start = false;
        pending_data_end = None;
    }
    None
}

fn is_sql_clause_keyword(upper: &str) -> bool {
    matches!(
        upper,
        "WHERE"
            | "ON"
            | "GROUP"
            | "ORDER"
            | "HAVING"
            | "UNION"
            | "EXCEPT"
            | "INTERSECT"
            | "OUTER"
            | "LEFT"
            | "RIGHT"
            | "FULL"
            | "INNER"
            | "CROSS"
            | "NATURAL"
            | "JOIN"
            | "SET"
            | "VALUES"
            | "INTO"
            | "USING"
            | "CALCULATED"
            | "CONNECT"
            | "DISCONNECT"
            | "EXECUTE"
            | "QUIT"
            | "SELECT"
            | "FROM"
            | "AS"
            | "CASE"
            | "WHEN"
            | "THEN"
            | "ELSE"
            | "END"
    )
}

fn skip_sql_alias(tokens: &[Token], mut idx: usize) -> usize {
    let Some(tok) = tokens.get(idx) else {
        return idx;
    };
    if tok.kind == TokenKind::Word && tok.text.eq_ignore_ascii_case("AS") {
        idx += 1;
        if tokens.get(idx).is_some_and(|t| t.kind == TokenKind::Word) {
            idx += 1;
        }
        return idx;
    }
    if tok.kind == TokenKind::Word {
        let up = tok.text.to_ascii_uppercase();
        if !is_sql_clause_keyword(&up) && is_valid_sas_ident(&tok.text) {
            idx += 1;
        }
    }
    idx
}

fn scan_sql_reads(tokens: &[Token], ctx: &mut ExtractCtx<'_>, snippet: &str) {
    let mut i = 0usize;
    while i < tokens.len() {
        let tok = &tokens[i];
        if tok.kind == TokenKind::LParen {
            if let Some(close) = find_matching_rparen(tokens, i) {
                scan_sql_reads(&tokens[i + 1..close], ctx, snippet);
                i = close + 1;
                continue;
            }
            i += 1;
            continue;
        }
        if tok.kind != TokenKind::Word {
            i += 1;
            continue;
        }
        let upper = tok.text.to_ascii_uppercase();
        if upper == "FROM" {
            i += 1;
            while i < tokens.len() {
                match tokens[i].kind {
                    TokenKind::LParen => {
                        if let Some(close) = find_matching_rparen(tokens, i) {
                            scan_sql_reads(&tokens[i + 1..close], ctx, snippet);
                            i = close + 1;
                            i = skip_sql_alias(tokens, i);
                        } else {
                            i += 1;
                            break;
                        }
                    }
                    TokenKind::Word => {
                        let w_up = tokens[i].text.to_ascii_uppercase();
                        if is_sql_clause_keyword(&w_up) {
                            break;
                        }
                        let ref_line = tokens[i].line;
                        if let Some((parsed, next)) = parse_dataset_at(tokens, i) {
                            ctx.record(parsed, EdgeRole::Read, AccessKind::SqlFromInput, ref_line, snippet);
                            i = skip_sql_alias(tokens, next);
                        } else {
                            i += 1;
                            break;
                        }
                    }
                    _ => break,
                }
                if tokens.get(i).is_some_and(|t| t.kind == TokenKind::Comma) {
                    i += 1;
                    continue;
                }
                break;
            }
            continue;
        }
        if upper == "JOIN" {
            i += 1;
            if let Some(next_tok) = tokens.get(i) {
                if next_tok.kind == TokenKind::LParen {
                    if let Some(close) = find_matching_rparen(tokens, i) {
                        scan_sql_reads(&tokens[i + 1..close], ctx, snippet);
                        i = close + 1;
                        i = skip_sql_alias(tokens, i);
                        continue;
                    }
                } else if next_tok.kind == TokenKind::Word {
                    let ref_line = next_tok.line;
                    if let Some((parsed, next)) = parse_dataset_at(tokens, i) {
                        ctx.record(parsed, EdgeRole::Read, AccessKind::SqlJoinInput, ref_line, snippet);
                        i = skip_sql_alias(tokens, next);
                        continue;
                    }
                }
            }
            continue;
        }
        i += 1;
    }
}

fn scan_proc_options(proc_name: &str, args: &[Token], ctx: &mut ExtractCtx<'_>, snippet: &str) {
    let mut sort_input = None;
    let mut has_out = false;
    let mut i = 0usize;
    while i < args.len() {
        if args[i].kind == TokenKind::LParen {
            if let Some(close) = find_matching_rparen(args, i) {
                i = close + 1;
                continue;
            }
        }
        if args[i].kind == TokenKind::Word
            && args.get(i + 1).is_some_and(|t| t.kind == TokenKind::Eq)
            && i + 2 < args.len()
        {
            let opt = args[i].text.to_ascii_uppercase();
            if proc_name == "SORT" {
                if opt == "DATA" { sort_input = Some(i + 2); }
                if opt == "OUT" { has_out = true; }
            }
            let val_line = args[i + 2].line;
            let role_and_kind = match (proc_name, opt.as_str()) {
                ("APPEND", "BASE") => Some((EdgeRole::Write, AccessKind::ProcAppendBaseOutput)),
                ("APPEND", "DATA") | ("APPEND", "NEW") => {
                    Some((EdgeRole::Read, AccessKind::ProcAppendDataInput))
                }
                ("COMPARE", "BASE" | "COMPARE" | "COMP") => {
                    Some((EdgeRole::Read, AccessKind::ProcCompareInput))
                }
                ("MEANS" | "SUMMARY", "CLASSDATA") => Some((EdgeRole::Read, AccessKind::ProcClassDataInput)),
                // 附加输出不代替 OUT=，无 OUT= 时 DATA= 仍然是原地排序。
                ("SORT", "DUPOUT" | "DUPSOUT" | "UNIQUEOUT") => Some((EdgeRole::Write, AccessKind::ProcSortExtraOutput)),
                ("CONTENTS", "OUT2") => Some((EdgeRole::Write, AccessKind::ProcContentsOut2)),
                (_, "DATA") => Some((EdgeRole::Read, AccessKind::ProcDataInput)),
                (_, "BASE") | (_, "COMPARE") => Some((EdgeRole::Read, AccessKind::ProcCompareInput)),
                (_, "OUT")
                | (_, "OUTEST")
                | (_, "OUTSTATS")
                | (_, "OUTDATA")
                | (_, "OUTALL")
                | (_, "OUTNOEQUAL")
                | (_, "OUTDIFF") => Some((EdgeRole::Write, AccessKind::ProcOutOutput)),
                _ => None,
            };
            if let Some((role, kind)) = role_and_kind {
                if let Some((parsed, next)) = parse_dataset_at(args, i + 2) {
                    ctx.record(parsed, role, kind, val_line, snippet);
                    i = next;
                    continue;
                }
            }
            i += 3;
            continue;
        }
        i += 1;
    }
    if !has_out && let Some(idx) = sort_input
        && let Some((parsed, _)) = parse_dataset_at(args, idx)
    {
        ctx.record(parsed, EdgeRole::Write, AccessKind::ProcSortInPlace, args[idx].line, snippet);
    }
}

fn scan_data_step_inputs(
    args: &[Token],
    kind: AccessKind,
    ctx: &mut ExtractCtx<'_>,
    snippet: &str,
) {
    let mut i = 0usize;
    while i < args.len() {
        let tok = &args[i];
        if tok.kind == TokenKind::LParen {
            if let Some(close) = find_matching_rparen(args, i) {
                i = close + 1;
                continue;
            }
            i += 1;
            continue;
        }
        if tok.kind == TokenKind::Slash {
            // Options after `/` in SET/MERGE/UPDATE/MODIFY
            break;
        }
        // Skip option pairs like `end=eof`, `nobs=n`, `key=idx`, `open=defer`, `indsname=ds`
        if tok.kind == TokenKind::Word && args.get(i + 1).is_some_and(|t| t.kind == TokenKind::Eq) {
            i += 2;
            if i < args.len() {
                if args[i].kind == TokenKind::LParen {
                    if let Some(close) = find_matching_rparen(args, i) {
                        i = close + 1;
                        continue;
                    }
                }
                i += 1;
            }
            continue;
        }
        if tok.kind == TokenKind::Word {
            // BY 语句的选项在 SET/MERGE 表列表中可以是合法的单层表名。
            let ref_line = tok.line;
            if let Some((parsed, next)) = parse_dataset_at(args, i) {
                ctx.record(parsed, EdgeRole::Read, kind, ref_line, snippet);
                i = next;
                continue;
            }
        }
        i += 1;
    }
}

fn match_include_line(inc_stmts: &[(usize, String)], target: &Path) -> usize {
    let file_name = target
        .file_name()
        .map(|s| s.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let stem = target
        .file_stem()
        .map(|s| s.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if !file_name.is_empty() {
        for (line, text) in inc_stmts {
            let lower = text.to_ascii_lowercase();
            if lower.contains(&file_name) {
                return *line;
            }
        }
    }
    if !stem.is_empty() {
        for (line, text) in inc_stmts {
            let lower = text.to_ascii_lowercase();
            if lower.contains(&stem) {
                return *line;
            }
        }
    }
    inc_stmts.first().map(|(l, _)| *l).unwrap_or(1)
}

pub fn extract_file_lineage(
    text: &str,
    file_path: Option<&Path>,
    tab_nav_id: Option<u64>,
    display_name: &str,
    workspace_dir: Option<&Path>,
    from_unsaved_tab: bool,
) -> FileLineage {
    let tokens = tokenize_sas(text, true).items;
    extract_statements(split_statements(&tokens), Some(text), file_path, tab_nav_id,
        display_name, workspace_dir, from_unsaved_tab)
}

fn extract_statements(
    statements: Vec<&[Token]>,
    include_source: Option<&str>,
    file_path: Option<&Path>,
    tab_nav_id: Option<u64>,
    display_name: &str,
    workspace_dir: Option<&Path>,
    from_unsaved_tab: bool,
) -> FileLineage {
    let file_lets = if include_source.is_some() {
        extract_deterministic_file_lets(&statements)
    } else {
        HashMap::new()
    };
    let mut ctx = ExtractCtx {
        file_path,
        tab_nav_id,
        display_name,
        file_lets: &file_lets,
        reads: Vec::new(),
        writes: Vec::new(),
        dynamic: Vec::new(),
    };
    let mut mode = StepMode::None;
    let mut inc_stmts: Vec<(usize, String)> = Vec::new();

    for stmt in statements {
        let Some(first) = stmt.first() else {
            continue;
        };
        if first.kind != TokenKind::Word {
            continue;
        }
        // DATA 步允许以语句关键字命名变量。不能把 data=dm; 当作覆盖写 DM。
        if matches!(mode, StepMode::Data) && stmt.get(1).is_some_and(|t| t.kind == TokenKind::Eq) {
            continue;
        }
        let head = first.text.to_ascii_uppercase();
        if head == "%INCLUDE" || head == "%INC" {
            inc_stmts.push((first.line, format_tokens_compact(stmt)));
            continue;
        }
        if head == "RUN" {
            mode = StepMode::None;
            continue;
        }
        if head == "QUIT" {
            mode = StepMode::None;
            continue;
        }
        if head == "DATA" {
            mode = StepMode::Data;
            let snippet = snippet_of(stmt);
            let mut i = 1usize;
            while i < stmt.len() {
                let tok = &stmt[i];
                if tok.kind == TokenKind::Slash {
                    break;
                }
                if tok.kind == TokenKind::LParen {
                    if let Some(close) = find_matching_rparen(stmt, i) {
                        i = close + 1;
                        continue;
                    }
                    break;
                }
                if tok.kind == TokenKind::Word
                    && stmt.get(i + 1).is_some_and(|t| t.kind == TokenKind::Eq)
                {
                    let opt = tok.text.to_ascii_uppercase();
                    if opt == "VIEW" && i + 2 < stmt.len() {
                        let ref_line = stmt[i + 2].line;
                        if let Some((parsed, next)) = parse_dataset_at(stmt, i + 2) {
                            ctx.record(parsed, EdgeRole::Write, AccessKind::DataOutput, ref_line, &snippet);
                            i = next;
                            continue;
                        }
                    }
                    i += 2;
                    if i < stmt.len() {
                        if stmt[i].kind == TokenKind::LParen {
                            if let Some(close) = find_matching_rparen(stmt, i) {
                                i = close + 1;
                                continue;
                            }
                        }
                        i += 1;
                    }
                    continue;
                }
                if tok.kind == TokenKind::Word {
                    // DATA 语句选项在 / 后面，前面的 SOURCE 等单层表名仍是输出。
                    let ref_line = tok.line;
                    if let Some((parsed, next)) = parse_dataset_at(stmt, i) {
                        ctx.record(parsed, EdgeRole::Write, AccessKind::DataOutput, ref_line, &snippet);
                        i = next;
                        continue;
                    }
                }
                i += 1;
            }
            continue;
        }
        if head == "PROC" {
            let Some(name_tok) = stmt.get(1) else {
                mode = StepMode::None;
                continue;
            };
            let proc_name = name_tok.text.to_ascii_uppercase();
            if proc_name == "SQL" {
                mode = StepMode::ProcSql;
                continue;
            }
            mode = StepMode::Proc;
            let snippet = snippet_of(stmt);
            scan_proc_options(&proc_name, &stmt[2..], &mut ctx, &snippet);
            continue;
        }

        match &mode {
            StepMode::Data => {
                let kind = match head.as_str() {
                    "SET" => Some(AccessKind::SetInput),
                    "MERGE" => Some(AccessKind::MergeInput),
                    "UPDATE" => Some(AccessKind::UpdateInput),
                    "MODIFY" => Some(AccessKind::ModifyInput),
                    _ => None,
                };
                if let Some(kind) = kind {
                    let snippet = snippet_of(stmt);
                    scan_data_step_inputs(&stmt[1..], kind, &mut ctx, &snippet);
                }
            }
            StepMode::Proc => {
                if head == "OUTPUT" {
                    let snippet = snippet_of(stmt);
                    for i in 1..stmt.len() {
                        if stmt[i].kind == TokenKind::Word
                            && stmt[i].text.eq_ignore_ascii_case("OUT")
                            && stmt.get(i + 1).is_some_and(|t| t.kind == TokenKind::Eq)
                            && i + 2 < stmt.len()
                        {
                            let ref_line = stmt[i + 2].line;
                            if let Some((parsed, _)) = parse_dataset_at(stmt, i + 2) {
                                ctx.record(
                                    parsed,
                                    EdgeRole::Write,
                                    AccessKind::ProcOutputOut,
                                    ref_line,
                                    &snippet,
                                );
                            }
                        }
                    }
                } else if head == "TABLES" || head == "TABLE" {
                    if let Some(slash_idx) = stmt.iter().position(|t| t.kind == TokenKind::Slash) {
                        let snippet = snippet_of(stmt);
                        for i in slash_idx + 1..stmt.len() {
                            if stmt[i].kind == TokenKind::Word
                                && stmt[i].text.eq_ignore_ascii_case("OUT")
                                && stmt.get(i + 1).is_some_and(|t| t.kind == TokenKind::Eq)
                                && i + 2 < stmt.len()
                            {
                                let ref_line = stmt[i + 2].line;
                                if let Some((parsed, _)) = parse_dataset_at(stmt, i + 2) {
                                    ctx.record(
                                        parsed,
                                        EdgeRole::Write,
                                        AccessKind::ProcTablesOut,
                                        ref_line,
                                        &snippet,
                                    );
                                }
                            }
                        }
                    }
                }
            }
            StepMode::ProcSql => {
                let snippet = snippet_of(stmt);
                if head == "CREATE" {
                    if let Some(obj) = stmt.get(1) {
                        let obj_up = obj.text.to_ascii_uppercase();
                        if (obj_up == "TABLE" || obj_up == "VIEW") && stmt.len() > 2 {
                            let kind = if obj_up == "TABLE" {
                                AccessKind::SqlCreateTable
                            } else {
                                AccessKind::SqlCreateView
                            };
                            let ref_line = stmt[2].line;
                            if let Some((parsed, _)) = parse_dataset_at(stmt, 2) {
                                ctx.record(parsed, EdgeRole::Write, kind, ref_line, &snippet);
                            }
                        }
                    }
                    scan_sql_reads(&stmt[1..], &mut ctx, &snippet);
                } else if head == "INSERT"
                    && stmt.get(1).is_some_and(|t| t.text.eq_ignore_ascii_case("INTO"))
                    && stmt.len() > 2
                {
                    let ref_line = stmt[2].line;
                    if let Some((parsed, _)) = parse_dataset_at(stmt, 2) {
                        ctx.record(parsed, EdgeRole::Write, AccessKind::SqlWrite, ref_line, &snippet);
                    }
                    scan_sql_reads(&stmt[2..], &mut ctx, &snippet);
                } else if head == "UPDATE" && stmt.len() > 1 {
                    let ref_line = stmt[1].line;
                    if let Some((parsed, _)) = parse_dataset_at(stmt, 1) {
                        ctx.record(parsed, EdgeRole::Write, AccessKind::SqlWrite, ref_line, &snippet);
                    }
                    scan_sql_reads(&stmt[1..], &mut ctx, &snippet);
                } else if head == "SELECT" || head == "DELETE" {
                    if head == "DELETE" && stmt.get(1).is_some_and(|t| t.text.eq_ignore_ascii_case("FROM"))
                        && stmt.len() > 2 && let Some((parsed, _)) = parse_dataset_at(stmt, 2)
                    {
                        ctx.record(parsed, EdgeRole::Write, AccessKind::SqlWrite, stmt[2].line, &snippet);
                    }
                    scan_sql_reads(&stmt[1..], &mut ctx, &snippet);
                }
            }
            StepMode::None => {}
        }
    }

    // Resolvable %include / %inc edges via existing macro_nav helper
    let mut includes = Vec::new();
    if let Some(text) = include_source && !inc_stmts.is_empty() {
        let file_dir = file_path.and_then(Path::parent);
        let info = crate::macro_nav::extract_file_include_info(text, file_dir, workspace_dir);
        let mut seen = HashSet::new();
        for target in info.include_paths {
            let key = norm_path_key(&target);
            if seen.insert(key) {
                let line = match_include_line(&inc_stmts, &target);
                includes.push(IncludeEdge { target, line });
            }
        }
    }

    FileLineage {
        file_path: file_path.map(Path::to_path_buf),
        tab_nav_id,
        display_name: display_name.to_string(),
        reads: ctx.reads,
        writes: ctx.writes,
        unresolved_dynamic: ctx.dynamic,
        includes,
        from_unsaved_tab,
    }
}

#[derive(Default)]
struct TableUse {
    read: bool,
    write: bool,
}

#[derive(Default)]
pub struct BatchAccess {
    pub hint: String,
    pub dependencies: BatchDependencies,
}

/// 所有序号都是同批的原始序号，不是过滤空文件后的数组下标。仅在排队时需要。
#[derive(Default)]
pub struct BatchDependencies {
    pub uncertain: bool,
    // 每个直接生产者保留一个代表表；纯覆盖写只有顺序约束，不依赖旧内容。
    pub inputs: BTreeMap<usize, DatasetId>,
    shared: BTreeMap<DatasetId, bool>,
}

impl BatchDependencies {
    pub fn conflicts_with(&self, other: &Self) -> bool {
        self.uncertain || other.uncertain || self.shared.iter().any(|(table, write)| {
            other.shared.get(table).is_some_and(|other_write| *write || *other_write)
        })
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct DependencyBlock {
    pub ordinal: usize,
    pub table: Option<DatasetId>,
}

/// 仅用于一次按队列顺序的传播。未解析项可能读取任一前项、也可能写入任一后项所需表。
#[derive(Default)]
pub struct BatchFailures {
    unavailable: HashSet<usize>,
    first: Option<usize>,
    barrier: Option<usize>,
}

impl BatchFailures {
    pub fn mark(&mut self, ordinal: usize, uncertain: bool) {
        self.first.get_or_insert(ordinal);
        if uncertain { self.barrier.get_or_insert(ordinal); }
        self.unavailable.insert(ordinal);
    }

    pub fn blocker(&self, deps: &BatchDependencies) -> Option<DependencyBlock> {
        if let Some(ordinal) = if deps.uncertain { self.first } else { self.barrier } {
            return Some(DependencyBlock { ordinal, table: None });
        }
        deps.inputs.iter().find_map(|(&ordinal, table)| {
            self.unavailable.contains(&ordinal).then(|| DependencyBlock { ordinal, table: Some(table.clone()) })
        })
    }
}

// 只识别有证据的逻辑表。遇到隐式输入、动态代码、会话配置或未支持的写法时保留原序。
fn batch_uncertainty(tokens: &[Token], statements: &[&[Token]]) -> Option<&'static str> {
    if tokens.iter().any(|t| (t.kind == TokenKind::Word && t.text.contains(['%', '&']))
        || (t.text.starts_with('"') && t.text.as_bytes().windows(2)
            .any(|w| matches!(w[0], b'%' | b'&') && is_ident_start(w[1]))))
    {
        return Some("宏或包含文件未展开");
    }
    for (idx, t) in tokens.iter().enumerate() {
        if t.kind != TokenKind::Word { continue; }
        if t.text.eq_ignore_ascii_case("_last_") || t.text.eq_ignore_ascii_case("_data_")
            || (t.adjacent_prev && t.text.eq_ignore_ascii_case("n") && idx > 0 && tokens[idx - 1].kind == TokenKind::String)
            || (tokens.get(idx + 1).is_some_and(|n| n.kind == TokenKind::LParen)
                && matches!(t.text.to_ascii_uppercase().as_str(), "EXECUTE" | "RESOLVE" | "OPEN" | "HASH" | "DOSUBL"))
        {
            return Some("隐式或动态表访问");
        }
    }
    for stmt in statements {
        if stmt.get(1).is_some_and(|t| t.kind == TokenKind::Eq) { continue; }
        let head = stmt[0].text.to_ascii_uppercase();
        match head.as_str() {
            "DCL" | "DECLARE" if stmt.get(1).is_some_and(|t| t.text.eq_ignore_ascii_case("hash")) => return Some("哈希表来源未解析"),
            "IF" | "ELSE" | "WHEN" if stmt.iter().any(|t| t.text.eq_ignore_ascii_case("set") || t.text.eq_ignore_ascii_case("modify")) => return Some("条件表访问未解析"),
            "CREATE" if stmt.iter().any(|t| t.text.eq_ignore_ascii_case("like")) => return Some("SQL 模板表未解析"),
            "LIBNAME" | "FILENAME" | "OPTIONS" | "ODS" | "LOCK" | "SASFILE" | "CASLIB" | "X" => return Some("库映射或会话状态变化"),
            "PROC" => {
                let name = stmt.get(1).map(|t| t.text.to_ascii_uppercase()).unwrap_or_default();
                let arg = |key: &str| stmt.windows(3).any(|w| w[0].text.eq_ignore_ascii_case(key)
                    && w[1].kind == TokenKind::Eq && w[2].kind == TokenKind::Word);
                let explicit = match name.as_str() {
                    "SQL" => true,
                    "APPEND" => arg("BASE") && (arg("DATA") || arg("NEW")),
                    "COMPARE" => (arg("BASE") || arg("DATA")) && (arg("COMPARE") || arg("COMP")),
                    "CONTENTS" if stmt.windows(3).any(|w| w[0].text.eq_ignore_ascii_case("DATA")
                        && w[1].kind == TokenKind::Eq && w[2].text.rsplit('.').next().is_some_and(|s| s.eq_ignore_ascii_case("_all_"))) => {
                        return Some("整库表访问未展开");
                    }
                    "SORT" | "PRINT" | "MEANS" | "SUMMARY" | "FREQ" | "TRANSPOSE" | "CONTENTS" | "REPORT" => arg("DATA"),
                    _ => false,
                };
                if !explicit { return Some("过程或隐式输入未解析"); }
            }
            "DATA" | "SET" | "MERGE" | "MODIFY" | "UPDATE" => {
                if stmt.len() == 1 { return Some("隐式表名未解析"); }
                let mut depth = 0usize;
                for t in &stmt[1..] {
                    match t.kind {
                        TokenKind::LParen => depth += 1,
                        TokenKind::RParen => depth = depth.saturating_sub(1),
                        TokenKind::Eq | TokenKind::Slash if depth == 0 => break,
                        TokenKind::Range | TokenKind::String if depth == 0 => return Some("表名或表名范围未解析"),
                        _ => {}
                    }
                }
            }
            "DROP" if stmt.get(1).is_some_and(|t| t.text.eq_ignore_ascii_case("TABLE") || t.text.eq_ignore_ascii_case("VIEW")) => return Some("SQL 对象操作未解析"),
            "ALTER" | "CONNECT" | "EXECUTE" | "DISCONNECT" | "TRUNCATE" => return Some("SQL 对象操作未解析"),
            _ => {}
        }
    }
    None
}

const ACCESS_SOURCE_LIMIT: usize = 256 * 1024;
const ACCESS_REFERENCE_LIMIT: usize = 32_768;

// 批次分析与引擎都从完整证据开始，不能从截断的提示或只含多人冲突的 shared 集合反推。
fn scan_access(
    code: &str,
    references: &mut usize,
    statements_check: impl FnOnce(&SasTokens, &[&[Token]]),
    mut record: impl FnMut(DatasetEvidence),
) -> Option<&'static str> {
    let scan = tokenize_sas(code, true);
    let tokens = &scan.items;
    let stmts = split_statements(tokens);
    statements_check(&scan, &stmts);
    let depth = tokens.iter().try_fold(0usize, |depth, t| match t.kind {
        TokenKind::LParen => (depth < 64).then_some(depth + 1),
        TokenKind::RParen => depth.checked_sub(1),
        _ => Some(depth),
    });
    if depth != Some(0) { return Some("括号不匹配或嵌套过深，未分析"); }
    let mut reason = batch_uncertainty(tokens, &stmts);
    if reason.is_none() && code.contains('@') && crate::annotations::expand_annotations(code).code != code {
        reason = Some("注解将生成额外代码");
    }
    let file = extract_statements(stmts, None, None, None, "", None, false);
    if !file.unresolved_dynamic.is_empty() {
        reason = Some("宏或包含文件未展开");
    } else if file.reads.is_empty() && file.writes.is_empty() {
        reason.get_or_insert("未识别表访问");
    }
    for ev in file.reads.into_iter().chain(file.writes) {
        if *references == 0 { return Some("超出表访问预算，未完整分析"); }
        *references -= 1;
        if ev.dataset.lib.len() > 32 || ev.dataset.name.len() > 32 {
            reason = Some("表名超出检查范围");
        } else {
            record(ev);
        }
    }
    reason
}

// 执行时只细分完整、显式双层名的常见步骤。单层名可能受 USER= 影响，
// 片段、SQL、隐式输出、任意函数和不能确认的语句用整次独占，不以血缘推断开放程序并行。
fn explicit_steps(tokens: &[Token], statements: &[&[Token]]) -> bool {
    if !tokens.last().is_some_and(|t| t.kind == TokenKind::Semi) { return false; }
    let table = |t: &Token| t.text.split_once('.').is_some_and(|(lib, name)| {
        lib.len() <= 8 && is_valid_sas_ident(lib) && is_valid_sas_ident(name)
            && !is_special_dataset(name) && !name.eq_ignore_ascii_case("_all_")
    });
    let mut step = StepMode::None;
    for stmt in statements {
        let head = stmt[0].text.to_ascii_uppercase();
        let args = &stmt[1..];
        match head.as_str() {
            "RUN" | "QUIT" if args.is_empty() => step = StepMode::None,
            "DATA" if !args.is_empty() && args.iter().all(|t| table(t) || t.text.eq_ignore_ascii_case("_null_")) => step = StepMode::Data,
            "SET" | "MERGE" | "UPDATE" | "MODIFY" if matches!(step, StepMode::Data)
                && !args.is_empty() && args.iter().all(table) => {}
            "PROC" if !args.is_empty() => {
                let proc_name = args[0].text.to_ascii_uppercase();
                if !matches!(proc_name.as_str(), "PRINT" | "SORT" | "APPEND" | "COMPARE") { return false; }
                let mut opts = &args[1..];
                let mut seen = HashSet::new();
                while let Some(key) = opts.first() {
                    let key = key.text.to_ascii_uppercase();
                    let canonical = match (proc_name.as_str(), key.as_str()) {
                        ("COMPARE", "COMP") => "COMPARE",
                        ("COMPARE", "DATA") => "BASE",
                        ("APPEND", "NEW") => "DATA",
                        ("SORT", "DUPSOUT") => "DUPOUT",
                        _ => key.as_str(),
                    };
                    if !seen.insert(canonical.to_string()) { return false; }
                    if matches!(key.as_str(), "NODUPKEY" | "NODUPRECS" | "NOUNIQUEKEY" | "NOOBS" | "NOPRINT" | "FORCE") {
                        opts = &opts[1..];
                        continue;
                    }
                    let valid = match proc_name.as_str() {
                        "PRINT" => key == "DATA",
                        "SORT" => matches!(key.as_str(), "DATA" | "OUT" | "DUPOUT" | "DUPSOUT" | "UNIQUEOUT"),
                        "APPEND" => matches!(key.as_str(), "BASE" | "DATA" | "NEW"),
                        _ => matches!(key.as_str(), "BASE" | "DATA" | "COMPARE" | "COMP" | "OUT"),
                    };
                    if !valid || opts.len() < 3 || opts[1].kind != TokenKind::Eq || !table(&opts[2]) { return false; }
                    opts = &opts[3..];
                }
                step = StepMode::Proc;
            }
            "BY" | "ID" | "VAR" | "KEEP" | "DROP" if !matches!(step, StepMode::None)
                && args.iter().all(|t| is_valid_sas_ident(&t.text)) => {}
            _ if matches!(step, StepMode::Data) && args.first().is_some_and(|t| t.kind == TokenKind::Eq)
                && args.iter().all(|t| matches!(t.kind, TokenKind::Eq | TokenKind::Word | TokenKind::String)) => {}
            _ => return false,
        }
    }
    matches!(step, StepMode::None)
}

#[derive(Default)]
pub(crate) struct ExecutionAccess {
    // None = 整次独占；同一张表只要出现一次写入就升级为写。
    pub tables: Option<BTreeMap<DatasetId, bool>>,
    pub session_lock: bool,
}

pub(crate) fn execution_access(code: &str) -> ExecutionAccess {
    let mut result = ExecutionAccess::default();
    if code.len() > ACCESS_SOURCE_LIMIT {
        result.session_lock = tokenize_sas(code, false).session_lock;
        return result;
    }
    let mut explicit = false;
    let mut tables = BTreeMap::<DatasetId, bool>::new();
    let mut remaining = ACCESS_REFERENCE_LIMIT;
    let reason = scan_access(code, &mut remaining, |scan, statements| {
        result.session_lock = scan.session_lock;
        explicit = !scan.incomplete && !scan.session_lock && explicit_steps(&scan.items, statements);
    }, |ev| {
        *tables.entry(ev.dataset).or_default() |= ev.role == EdgeRole::Write || ev.kind == AccessKind::ModifyInput;
    });
    if explicit && reason.is_none() { result.tables = Some(tables); }
    result
}

/// 一次扫描固定快照，按表归并读写角色。只沿原序关联最近写入者。
#[cfg(test)]
fn analyze_batch_access<'a>(sources: impl Iterator<Item = (usize, &'a str)>) -> Vec<BatchAccess> {
    analyze_batch_with_aliases(sources, None)
}

pub fn analyze_batch_with_aliases<'a>(
    sources: impl Iterator<Item = (usize, &'a str)>,
    // None 仅用于没有工作区快照的纯逻辑分析；查询已失败时传 Some(空映射)。
    aliases: Option<&HashMap<String, String>>,
) -> Vec<BatchAccess> {
    let mut tables = BTreeMap::<DatasetId, BTreeMap<usize, TableUse>>::new();
    let mut plans = Vec::new();
    let mut ordinals = Vec::new();
    let mut budget = 8 * 1024 * 1024usize;
    let mut references = ACCESS_REFERENCE_LIMIT;
    for (idx, (ordinal, code)) in sources.enumerate() {
        ordinals.push(ordinal);
        let mut plan = BatchAccess::default();
        let mut reason = Some("超出检查预算，未分析");
        if idx < MAX_LINEAGE_FILES && code.len() <= ACCESS_SOURCE_LIMIT && code.len() <= budget && references > 0 {
            budget -= code.len();
            let mut unknown_library = false;
            reason = scan_access(code, &mut references, |_, _| {}, |ev| {
                let mut table = ev.dataset;
                if let Some(groups) = aliases {
                    if let Some(group) = groups.get(&table.lib) { table.lib.clone_from(group); }
                    else { unknown_library = true; }
                }
                let usage = tables.entry(table).or_default().entry(idx).or_default();
                usage.write |= ev.role == EdgeRole::Write || ev.kind == AccessKind::ModifyInput;
                // APPEND 和 SQL 原地变更需要旧内容；血缘界面仍按原写入证据展示。
                usage.read |= ev.role == EdgeRole::Read || matches!(ev.kind,
                    AccessKind::ProcAppendBaseOutput | AccessKind::SqlWrite | AccessKind::ProcSortInPlace);
            });
            // 保留可见的逻辑表证据，但缺库、串联库和远程引擎都不能证明两项独立。
            if unknown_library { reason.get_or_insert("未确认单一库目录"); }
        }
        if let Some(reason) = reason {
            plan.hint.push_str(reason);
            plan.dependencies.uncertain = true;
        }
        plans.push(plan);
    }
    for (table, users) in tables {
        if users.len() < 2 { continue; }
        let writers = users.values().filter(|u| u.write).count();
        if writers == 0 { continue; }
        let mut producer = None;
        for (idx, usage) in users {
            let plan = &mut plans[idx];
            plan.dependencies.shared.insert(table.clone(), usage.write);
            if usage.read && let Some(ordinal) = producer {
                plan.dependencies.inputs.entry(ordinal).or_insert_with(|| table.clone());
            }
            if usage.write { producer = Some(ordinals[idx]); }
            let hint = &mut plan.hint;
            if hint.len() >= 256 { continue; }
            if !hint.is_empty() { hint.push_str("；"); }
            let risk = if usage.write && writers > 1 { "写写" } else { "读写" };
            let role = if usage.write { "写" } else { "读" };
            hint.push_str(&format!("{risk}：{}（本程序{role}）", table.key()));
            if hint.len() >= 256 { hint.push('…'); }
        }
    }
    plans
}

#[cfg(test)]
fn batch_access_hints<'a>(sources: impl Iterator<Item = &'a str>) -> Vec<String> {
    analyze_batch_access(sources.enumerate()).into_iter().map(|plan| plan.hint).collect()
}

// ---------------------------------------------------------------------------
// Workspace disk scanner (bounded)
// ---------------------------------------------------------------------------

fn should_skip_dir(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        ".git" | "target" | "node_modules" | ".saside"
    )
}

fn collect_sas_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut children: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|e| e.path())).collect();
    children.sort_by(|a, b| a.to_string_lossy().to_ascii_lowercase().cmp(&b.to_string_lossy().to_ascii_lowercase()));
    for path in children {
        if path.is_dir() {
            if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                if !should_skip_dir(name) {
                    collect_sas_files(&path, out);
                }
            }
        } else if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("sas"))
        {
            out.push(path);
        }
    }
}

pub fn scan_workspace_disk(
    workspace_dir: &Path,
    max_files: usize,
    max_file_bytes: u64,
) -> (HashMap<String, FileLineage>, ScanCoverage) {
    let mut sas_files = Vec::new();
    collect_sas_files(workspace_dir, &mut sas_files);
    let total_sas_files = sas_files.len();
    let mut files = HashMap::new();
    let mut skipped_large_files = 0usize;
    let mut truncated_by_file_limit = false;

    for path in sas_files {
        if files.len() >= max_files {
            truncated_by_file_limit = true;
            break;
        }
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        if meta.len() > max_file_bytes {
            skipped_large_files += 1;
            continue;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        let Ok((text, _enc)) = crate::macro_nav::decode_editor_bytes(&bytes, true) else {
            continue;
        };
        let display = display_relative(&path, Some(workspace_dir));
        let key = norm_path_key(&path);
        let parsed = extract_file_lineage(
            &text,
            Some(&path),
            None,
            &display,
            Some(workspace_dir),
            false,
        );
        files.insert(key, parsed);
    }

    let coverage = ScanCoverage {
        scanned_files: files.len(),
        total_sas_files,
        truncated_by_file_limit,
        skipped_large_files,
        max_files,
        max_file_bytes,
    };
    (files, coverage)
}

// ---------------------------------------------------------------------------
// LineageIndex + %include expansion + impact queries
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct EffectiveProgram {
    id: String,
    file_path: Option<PathBuf>,
    tab_nav_id: Option<u64>,
    display_name: String,
    from_unsaved_tab: bool,
    reads: Vec<DatasetEvidence>,
    writes: Vec<DatasetEvidence>,
    unresolved_dynamic: Vec<DynamicRef>,
}

struct CachedEffectiveGraph {
    programs: Vec<EffectiveProgram>,
    include_cycles: Vec<Vec<String>>,
    writers_by_ds: HashMap<String, Vec<usize>>,
    readers_by_ds: HashMap<String, Vec<usize>>,
    known_datasets: Vec<DatasetId>,
    all_unresolved_dynamic: Vec<DynamicRef>,
}

#[derive(Default)]
struct LineageCache {
    effective_gen: u64,
    effective: Option<Rc<CachedEffectiveGraph>>,
    last_query: Option<(u64, DatasetId, Rc<LineageQueryResult>)>,
    #[cfg(test)]
    rebuild_count: usize,
}

/// 在后台线程解析单个打开的编辑器标签页，避免持有 `LineageIndex` 借用。
pub fn parse_open_tab_lineage(
    nav_id: u64,
    path: Option<&Path>,
    title: &str,
    text: &str,
    workspace_dir: &Path,
) -> FileLineage {
    let display = path
        .map(|p| display_relative(p, Some(workspace_dir)))
        .unwrap_or_else(|| title.to_string());
    extract_file_lineage(
        text,
        path,
        Some(nav_id),
        &display,
        Some(workspace_dir),
        true,
    )
}

pub struct LineageIndex {
    workspace_dir: PathBuf,
    disk_files: HashMap<String, FileLineage>,
    open_path_overlays: HashMap<String, FileLineage>,
    untitled_overlays: HashMap<u64, FileLineage>,
    runtime_outputs: Vec<RuntimeOutputRecord>,
    pub coverage: ScanCoverage,
    generation: u64,
    cache: RefCell<LineageCache>,
}

impl LineageIndex {
    pub fn new(workspace_dir: PathBuf) -> Self {
        Self {
            workspace_dir,
            disk_files: HashMap::new(),
            open_path_overlays: HashMap::new(),
            untitled_overlays: HashMap::new(),
            runtime_outputs: Vec::new(),
            coverage: ScanCoverage {
                max_files: MAX_LINEAGE_FILES,
                max_file_bytes: MAX_LINEAGE_FILE_BYTES,
                ..Default::default()
            },
            generation: 0,
            cache: RefCell::new(LineageCache::default()),
        }
    }

    fn bump_generation(&mut self) {
        self.generation = self.generation.wrapping_add(1);
    }

    pub fn clear_for_workspace(&mut self, workspace_dir: PathBuf) {
        self.workspace_dir = workspace_dir;
        self.disk_files.clear();
        self.open_path_overlays.clear();
        self.untitled_overlays.clear();
        self.runtime_outputs.clear();
        self.coverage = ScanCoverage {
            max_files: MAX_LINEAGE_FILES,
            max_file_bytes: MAX_LINEAGE_FILE_BYTES,
            ..Default::default()
        };
        self.bump_generation();
    }

    pub fn apply_disk_scan(&mut self, files: HashMap<String, FileLineage>, coverage: ScanCoverage) {
        self.disk_files = files;
        self.coverage = coverage;
        self.bump_generation();
    }

    pub fn upsert_parsed_open_tab(&mut self, nav_id: u64, parsed: FileLineage) {
        if let Some(p) = parsed.file_path.clone() {
            self.untitled_overlays.remove(&nav_id);
            let key = norm_path_key(&p);
            // Remove any stale overlay belonging to the same nav_id at an old path
            self.open_path_overlays
                .retain(|k, v| v.tab_nav_id != Some(nav_id) || k == &key);
            self.open_path_overlays.insert(key, parsed);
        } else {
            self.open_path_overlays
                .retain(|_, v| v.tab_nav_id != Some(nav_id));
            self.untitled_overlays.insert(nav_id, parsed);
        }
        self.bump_generation();
    }

    #[cfg(test)]
    pub fn upsert_open_tab(&mut self, nav_id: u64, path: Option<&Path>, title: &str, text: &str) {
        let parsed = parse_open_tab_lineage(nav_id, path, title, text, &self.workspace_dir);
        self.upsert_parsed_open_tab(nav_id, parsed);
    }

    pub fn remove_open_tab(&mut self, nav_id: u64, path: Option<&Path>) {
        let mut changed = self.untitled_overlays.remove(&nav_id).is_some();
        if let Some(p) = path {
            let key = norm_path_key(p);
            if self
                .open_path_overlays
                .get(&key)
                .is_some_and(|v| v.tab_nav_id == Some(nav_id))
            {
                changed |= self.open_path_overlays.remove(&key).is_some();
            }
        }
        let before = self.open_path_overlays.len();
        self.open_path_overlays.retain(|_, v| v.tab_nav_id != Some(nav_id));
        changed |= self.open_path_overlays.len() != before;
        if changed {
            self.bump_generation();
        }
    }

    pub fn update_disk_file(&mut self, path: &Path, text: &str) {
        let key = norm_path_key(path);
        let display = display_relative(path, Some(&self.workspace_dir));
        let parsed = extract_file_lineage(
            text,
            Some(path),
            None,
            &display,
            Some(&self.workspace_dir),
            false,
        );
        self.disk_files.insert(key, parsed);
        self.bump_generation();
    }

    pub fn remove_disk_path(&mut self, path: &Path) {
        let key = norm_path_key(path);
        let mut changed = self.disk_files.remove(&key).is_some();
        changed |= self.open_path_overlays.remove(&key).is_some();
        let before = self.runtime_outputs.len();
        self.runtime_outputs.retain(|r| norm_path_key(&r.file_path) != key);
        changed |= self.runtime_outputs.len() != before;
        if changed {
            self.bump_generation();
        }
    }

    pub fn record_runtime_outputs(
        &mut self,
        workspace_epoch: u64,
        session_epoch: u64,
        file_path: &Path,
        datasets: &[(String, String)],
    ) {
        let path_key = norm_path_key(file_path);
        let display = display_relative(file_path, Some(&self.workspace_dir));
        let mut changed = false;
        for (lib, name) in datasets {
            let ds = DatasetId::new(lib, name);
            let exists = self.runtime_outputs.iter().any(|r| {
                r.workspace_epoch == workspace_epoch
                    && r.session_epoch == session_epoch
                    && norm_path_key(&r.file_path) == path_key
                    && r.dataset == ds
            });
            if !exists {
                self.runtime_outputs.push(RuntimeOutputRecord {
                    workspace_epoch,
                    session_epoch,
                    file_path: file_path.to_path_buf(),
                    display_name: display.clone(),
                    dataset: ds,
                });
                changed = true;
            }
        }
        if changed {
            self.bump_generation();
        }
    }

    pub fn clear_runtime_outputs(&mut self) {
        if !self.runtime_outputs.is_empty() {
            self.runtime_outputs.clear();
            self.bump_generation();
        }
    }

    #[cfg(test)]
    pub fn cache_rebuild_count(&self) -> usize {
        self.cache.borrow().rebuild_count
    }

    #[cfg(test)]
    pub fn runtime_output_count(&self) -> usize {
        self.runtime_outputs.len()
    }

    fn effective_file_by_key<'a>(&'a self, key: &str) -> Option<&'a FileLineage> {
        self.open_path_overlays
            .get(key)
            .or_else(|| self.disk_files.get(key))
    }

    fn expand_includes(
        &self,
        root: &FileLineage,
        include_cycles: &mut Vec<Vec<String>>,
    ) -> EffectiveProgram {
        let mut reads = root.reads.clone();
        let mut writes = root.writes.clone();
        let mut unresolved_dynamic = root.unresolved_dynamic.clone();

        let id = root
            .file_path
            .as_deref()
            .map(norm_path_key)
            .unwrap_or_else(|| format!("untitled:{}", root.tab_nav_id.unwrap_or(0)));

        let mut stack: Vec<String> = vec![id.clone()];
        let mut stack_names: Vec<String> = vec![root.display_name.clone()];
        self.walk_includes(
            root,
            &mut stack,
            &mut stack_names,
            &mut reads,
            &mut writes,
            &mut unresolved_dynamic,
            include_cycles,
        );

        EffectiveProgram {
            id,
            file_path: root.file_path.clone(),
            tab_nav_id: root.tab_nav_id,
            display_name: root.display_name.clone(),
            from_unsaved_tab: root.from_unsaved_tab,
            reads,
            writes,
            unresolved_dynamic,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn walk_includes(
        &self,
        current: &FileLineage,
        stack: &mut Vec<String>,
        stack_names: &mut Vec<String>,
        reads: &mut Vec<DatasetEvidence>,
        writes: &mut Vec<DatasetEvidence>,
        unresolved_dynamic: &mut Vec<DynamicRef>,
        include_cycles: &mut Vec<Vec<String>>,
    ) {
        if stack.len() >= MAX_INCLUDE_DEPTH {
            return;
        }
        for inc in &current.includes {
            let target_key = norm_path_key(&inc.target);
            if let Some(pos) = stack.iter().position(|k| k == &target_key) {
                if include_cycles.len() < MAX_CYCLES_REPORTED {
                    let mut cycle = stack_names[pos..].to_vec();
                    cycle.push(display_relative(&inc.target, Some(&self.workspace_dir)));
                    if !include_cycles.contains(&cycle) {
                        include_cycles.push(cycle);
                    }
                }
                continue;
            }
            let Some(child) = self.effective_file_by_key(&target_key) else {
                continue;
            };
            let chain_label = if stack_names.len() == 1 {
                format!("{} (L{})", child.display_name, inc.line)
            } else {
                format!("{} → {} (L{})", stack_names[1..].join(" → "), child.display_name, inc.line)
            };
            for r in &child.reads {
                let mut ev = r.clone();
                ev.via_include = Some(chain_label.clone());
                reads.push(ev);
            }
            for w in &child.writes {
                let mut ev = w.clone();
                ev.via_include = Some(chain_label.clone());
                writes.push(ev);
            }
            for d in &child.unresolved_dynamic {
                let mut dyn_ref = d.clone();
                dyn_ref.via_include = Some(chain_label.clone());
                unresolved_dynamic.push(dyn_ref);
            }
            stack.push(target_key);
            stack_names.push(child.display_name.clone());
            self.walk_includes(
                child,
                stack,
                stack_names,
                reads,
                writes,
                unresolved_dynamic,
                include_cycles,
            );
            stack_names.pop();
            stack.pop();
        }
    }

    fn build_effective_programs(&self) -> (Vec<EffectiveProgram>, Vec<Vec<String>>) {
        let mut all_keys: BTreeSet<String> = BTreeSet::new();
        for k in self.disk_files.keys() {
            all_keys.insert(k.clone());
        }
        for k in self.open_path_overlays.keys() {
            all_keys.insert(k.clone());
        }
        let mut programs: Vec<EffectiveProgram> = Vec::new();
        let mut program_map: HashMap<String, usize> = HashMap::new();
        let mut include_cycles: Vec<Vec<String>> = Vec::new();

        for key in all_keys {
            if let Some(root) = self.effective_file_by_key(&key) {
                let prog = self.expand_includes(root, &mut include_cycles);
                let idx = programs.len();
                program_map.insert(prog.id.clone(), idx);
                programs.push(prog);
            }
        }
        let mut untitled_ids: Vec<u64> = self.untitled_overlays.keys().copied().collect();
        untitled_ids.sort_unstable();
        for nav_id in untitled_ids {
            if let Some(root) = self.untitled_overlays.get(&nav_id) {
                let prog = self.expand_includes(root, &mut include_cycles);
                let idx = programs.len();
                program_map.insert(prog.id.clone(), idx);
                programs.push(prog);
            }
        }

        // Overlay runtime-observed outputs (never invents inputs!)
        for rec in &self.runtime_outputs {
            let key = norm_path_key(&rec.file_path);
            let ev = DatasetEvidence {
                dataset: rec.dataset.clone(),
                role: EdgeRole::Write,
                kind: AccessKind::RuntimeOutput,
                source: EvidenceSource::RuntimeObserved,
                location: SourceLocation {
                    file_path: Some(rec.file_path.clone()),
                    tab_nav_id: None,
                    display_name: rec.display_name.clone(),
                    line: 0,
                },
                via_include: None,
                snippet: format!("运行结束观察到输出 {}", rec.dataset.key()),
            };
            if let Some(&idx) = program_map.get(&key) {
                programs[idx].writes.push(ev);
            } else {
                let idx = programs.len();
                program_map.insert(key.clone(), idx);
                programs.push(EffectiveProgram {
                    id: key,
                    file_path: Some(rec.file_path.clone()),
                    tab_nav_id: None,
                    display_name: rec.display_name.clone(),
                    from_unsaved_tab: false,
                    reads: Vec::new(),
                    writes: vec![ev],
                    unresolved_dynamic: Vec::new(),
                });
            }
        }

        (programs, include_cycles)
    }

    fn ensure_effective_graph(&self) -> Rc<CachedEffectiveGraph> {
        {
            let cache = self.cache.borrow();
            if cache.effective_gen == self.generation
                && let Some(graph) = &cache.effective
            {
                return Rc::clone(graph);
            }
        }

        let (programs, include_cycles) = self.build_effective_programs();
        let mut writers_by_ds: HashMap<String, Vec<usize>> = HashMap::new();
        let mut readers_by_ds: HashMap<String, Vec<usize>> = HashMap::new();
        let mut dataset_set: BTreeSet<DatasetId> = BTreeSet::new();
        let mut all_unresolved_dynamic: Vec<DynamicRef> = Vec::new();

        for (pi, prog) in programs.iter().enumerate() {
            let mut seen_w = HashSet::new();
            for w in &prog.writes {
                dataset_set.insert(w.dataset.clone());
                let k = w.dataset.key();
                if seen_w.insert(k.clone()) {
                    writers_by_ds.entry(k).or_default().push(pi);
                }
            }
            let mut seen_r = HashSet::new();
            for r in &prog.reads {
                dataset_set.insert(r.dataset.clone());
                let k = r.dataset.key();
                if seen_r.insert(k.clone()) {
                    readers_by_ds.entry(k).or_default().push(pi);
                }
            }
            all_unresolved_dynamic.extend(prog.unresolved_dynamic.clone());
        }

        let graph = Rc::new(CachedEffectiveGraph {
            programs,
            include_cycles,
            writers_by_ds,
            readers_by_ds,
            known_datasets: dataset_set.into_iter().collect(),
            all_unresolved_dynamic,
        });

        let mut cache = self.cache.borrow_mut();
        cache.effective_gen = self.generation;
        cache.effective = Some(Rc::clone(&graph));
        cache.last_query = None;
        #[cfg(test)]
        {
            cache.rebuild_count += 1;
        }
        graph
    }

    pub fn known_datasets(&self) -> Vec<DatasetId> {
        self.ensure_effective_graph().known_datasets.clone()
    }

    pub fn unresolved_dynamic_count(&self) -> usize {
        self.ensure_effective_graph().all_unresolved_dynamic.len()
    }

    #[cfg(test)]
    pub fn query_dataset(&self, query: &DatasetId) -> LineageQueryResult {
        (*self.query_dataset_cached(query)).clone()
    }

    pub fn query_dataset_cached(&self, query: &DatasetId) -> Rc<LineageQueryResult> {
        {
            let cache = self.cache.borrow();
            if let Some((cached_gen, cached_ds, result)) = &cache.last_query
                && *cached_gen == self.generation
                && cached_ds == query
            {
                return Rc::clone(result);
            }
        }

        let graph = self.ensure_effective_graph();
        let target_key = query.key();
        let programs = &graph.programs;
        let mut cycles = graph.include_cycles.clone();
        let writers_by_ds = &graph.writers_by_ds;
        let readers_by_ds = &graph.readers_by_ds;

        let work_table_note = if query.is_work() {
            Some("WORK 临时表按程序/会话隔离，不自动跨程序串联；以下仅列出直接读写该 WORK 名称的程序证据。".to_string())
        } else {
            None
        };

        // --- Upstream producers (BFS through permanent non-WORK tables) ---
        let mut upstream_producers: Vec<ProgramImpact> = Vec::new();
        let mut seen_up_progs: HashSet<usize> = HashSet::new();
        let mut seen_up_ds: HashSet<String> = HashSet::new();
        seen_up_ds.insert(target_key.clone());

        let mut up_queue: VecDeque<(String, usize, Vec<String>, HashSet<String>)> = VecDeque::new();
        let mut init_up_path = HashSet::new();
        init_up_path.insert(target_key.clone());
        up_queue.push_back((target_key.clone(), 1, vec![target_key.clone()], init_up_path));

        while let Some((ds_key, depth, chain, path_ds)) = up_queue.pop_front() {
            if depth > MAX_TRAVERSAL_DEPTH {
                continue;
            }
            let Some(writer_indices) = writers_by_ds.get(&ds_key) else {
                continue;
            };
            for &pi in writer_indices {
                let prog = &programs[pi];
                let evidence: Vec<DatasetEvidence> = prog
                    .writes
                    .iter()
                    .filter(|e| e.dataset.key() == ds_key)
                    .cloned()
                    .collect();
                if seen_up_progs.insert(pi) {
                    let mut p_chain = chain.clone();
                    p_chain.insert(0, prog.display_name.clone());
                    upstream_producers.push(ProgramImpact {
                        file_path: prog.file_path.clone(),
                        tab_nav_id: prog.tab_nav_id,
                        display_name: prog.display_name.clone(),
                        depth,
                        via_chain: p_chain,
                        evidence,
                        from_unsaved_tab: prog.from_unsaved_tab,
                    });
                }
                // Do NOT traverse across WORK.* tables!
                if query.is_work() {
                    continue;
                }
                let mut seen_prog_reads = HashSet::new();
                for r in &prog.reads {
                    if r.dataset.is_work() {
                        continue;
                    }
                    let rk = r.dataset.key();
                    if !seen_prog_reads.insert(rk.clone()) {
                        continue;
                    }
                    if path_ds.contains(&rk) {
                        continue;
                    }
                    if seen_up_ds.insert(rk.clone()) {
                        let mut next_chain = chain.clone();
                        next_chain.insert(0, prog.display_name.clone());
                        next_chain.insert(0, rk.clone());
                        let mut next_path = path_ds.clone();
                        next_path.insert(rk.clone());
                        up_queue.push_back((rk, depth + 1, next_chain, next_path));
                    }
                }
            }
        }

        // --- Downstream consumers (direct vs indirect, cycle-safe, WORK-isolated) ---
        let mut downstream_direct: Vec<ProgramImpact> = Vec::new();
        let mut downstream_indirect: Vec<ProgramImpact> = Vec::new();
        let mut direct_prog_set: HashSet<usize> = HashSet::new();
        let mut indirect_prog_set: HashSet<usize> = HashSet::new();
        let mut expanded_ds: HashSet<String> = HashSet::new();
        expanded_ds.insert(target_key.clone());

        let mut down_queue: VecDeque<(String, usize, Vec<String>, HashSet<String>)> = VecDeque::new();
        let mut init_down_path = HashSet::new();
        init_down_path.insert(target_key.clone());
        down_queue.push_back((target_key.clone(), 1, vec![target_key.clone()], init_down_path));

        while let Some((ds_key, depth, chain, path_ds)) = down_queue.pop_front() {
            if depth > MAX_TRAVERSAL_DEPTH {
                continue;
            }
            let Some(reader_indices) = readers_by_ds.get(&ds_key) else {
                continue;
            };
            for &pi in reader_indices {
                let prog = &programs[pi];
                let evidence: Vec<DatasetEvidence> = prog
                    .reads
                    .iter()
                    .filter(|e| e.dataset.key() == ds_key)
                    .cloned()
                    .collect();
                let mut p_chain = chain.clone();
                p_chain.push(prog.display_name.clone());

                if depth == 1 {
                    if direct_prog_set.insert(pi) {
                        downstream_direct.push(ProgramImpact {
                            file_path: prog.file_path.clone(),
                            tab_nav_id: prog.tab_nav_id,
                            display_name: prog.display_name.clone(),
                            depth: 1,
                            via_chain: p_chain.clone(),
                            evidence,
                            from_unsaved_tab: prog.from_unsaved_tab,
                        });
                    }
                } else if !direct_prog_set.contains(&pi) && indirect_prog_set.insert(pi) {
                    downstream_indirect.push(ProgramImpact {
                        file_path: prog.file_path.clone(),
                        tab_nav_id: prog.tab_nav_id,
                        display_name: prog.display_name.clone(),
                        depth,
                        via_chain: p_chain.clone(),
                        evidence,
                        from_unsaved_tab: prog.from_unsaved_tab,
                    });
                }

                // Do NOT traverse across WORK.* tables!
                if query.is_work() {
                    continue;
                }

                let mut seen_prog_writes = HashSet::new();
                for w in &prog.writes {
                    if w.dataset.is_work() {
                        continue;
                    }
                    let wk = w.dataset.key();
                    if !seen_prog_writes.insert(wk.clone()) {
                        continue;
                    }
                    // Cycle detection!
                    if path_ds.contains(&wk) {
                        if cycles.len() < MAX_CYCLES_REPORTED {
                            let mut cyc = p_chain.clone();
                            cyc.push(wk.clone());
                            if let Some(start_idx) = cyc.iter().position(|x| x == &wk) {
                                let trimmed = cyc[start_idx..].to_vec();
                                if !cycles.contains(&trimmed) {
                                    cycles.push(trimmed);
                                }
                            } else if !cycles.contains(&cyc) {
                                cycles.push(cyc);
                            }
                        }
                        continue;
                    }
                    if expanded_ds.insert(wk.clone()) {
                        let mut next_chain = p_chain.clone();
                        next_chain.push(wk.clone());
                        let mut next_path = path_ds.clone();
                        next_path.insert(wk.clone());
                        down_queue.push_back((wk, depth + 1, next_chain, next_path));
                    }
                }
            }
        }

        // Sort deterministically by depth then display_name
        upstream_producers.sort_by(|a, b| a.depth.cmp(&b.depth).then_with(|| a.display_name.cmp(&b.display_name)));
        downstream_direct.sort_by(|a, b| a.display_name.cmp(&b.display_name));
        downstream_indirect.sort_by(|a, b| a.depth.cmp(&b.depth).then_with(|| a.display_name.cmp(&b.display_name)));

        // Collect all dynamic unresolved references from programs in this workspace
        // (putting involved programs first so nothing is silently hidden).
        let involved: HashSet<usize> = seen_up_progs
            .union(&direct_prog_set)
            .chain(indirect_prog_set.iter())
            .copied()
            .collect();
        let mut unresolved_dynamic = Vec::new();
        for (pi, prog) in programs.iter().enumerate() {
            if involved.contains(&pi) {
                unresolved_dynamic.extend(prog.unresolved_dynamic.clone());
            }
        }
        for (pi, prog) in programs.iter().enumerate() {
            if !involved.contains(&pi) {
                unresolved_dynamic.extend(prog.unresolved_dynamic.clone());
            }
        }

        let result = Rc::new(LineageQueryResult {
            target: query.clone(),
            upstream_producers,
            downstream_direct,
            downstream_indirect,
            cycles,
            unresolved_dynamic,
            work_table_note,
        });
        let mut cache = self.cache.borrow_mut();
        cache.last_query = Some((self.generation, query.clone(), Rc::clone(&result)));
        result
    }

    /// 以单个 SAS 程序文件为视角汇总其读写表与全部直接/间接下游影响。
    pub fn query_program(&self, file_path: &Path) -> Option<ProgramLineageResult> {
        let key = norm_path_key(file_path);
        let graph = self.ensure_effective_graph();
        let prog = graph.programs.iter().find(|p| p.id == key)?;

        let mut direct_map: HashMap<String, ProgramImpact> = HashMap::new();
        let mut indirect_map: HashMap<String, ProgramImpact> = HashMap::new();
        let mut cycles: Vec<Vec<String>> = graph.include_cycles.clone();
        let mut seen_writes: HashSet<String> = HashSet::new();

        for w in &prog.writes {
            if w.dataset.is_work() || !seen_writes.insert(w.dataset.key()) {
                continue;
            }
            let ds_res = self.query_dataset_cached(&w.dataset);
            for cyc in &ds_res.cycles {
                if cycles.len() < MAX_CYCLES_REPORTED && !cycles.contains(cyc) {
                    cycles.push(cyc.clone());
                }
            }
            for imp in &ds_res.downstream_direct {
                let imp_key = imp
                    .file_path
                    .as_deref()
                    .map(norm_path_key)
                    .unwrap_or_else(|| format!("untitled:{}", imp.tab_nav_id.unwrap_or(0)));
                if imp_key == key {
                    continue;
                }
                direct_map
                    .entry(imp_key)
                    .or_insert_with(|| imp.clone());
            }
            for imp in &ds_res.downstream_indirect {
                let imp_key = imp
                    .file_path
                    .as_deref()
                    .map(norm_path_key)
                    .unwrap_or_else(|| format!("untitled:{}", imp.tab_nav_id.unwrap_or(0)));
                if imp_key == key || direct_map.contains_key(&imp_key) {
                    continue;
                }
                indirect_map
                    .entry(imp_key)
                    .and_modify(|existing| {
                        if imp.depth < existing.depth {
                            *existing = imp.clone();
                        }
                    })
                    .or_insert_with(|| imp.clone());
            }
        }

        let mut downstream_direct: Vec<ProgramImpact> = direct_map.into_values().collect();
        downstream_direct.sort_by(|a, b| a.display_name.cmp(&b.display_name));
        let mut downstream_indirect: Vec<ProgramImpact> = indirect_map.into_values().collect();
        downstream_indirect.sort_by(|a, b| a.depth.cmp(&b.depth).then_with(|| a.display_name.cmp(&b.display_name)));

        Some(ProgramLineageResult {
            display_name: prog.display_name.clone(),
            from_unsaved_tab: prog.from_unsaved_tab,
            reads: prog.reads.clone(),
            writes: prog.writes.clone(),
            downstream_direct,
            downstream_indirect,
            cycles,
            unresolved_dynamic: prog.unresolved_dynamic.clone(),
        })
    }
}

// ---------------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_test_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "saside_lineage_test_{}_{}_{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn parses_data_step_multi_in_out_and_skips_null_and_options() {
        let src = r#"
data sdtm.dm sdtm.dm_extra(keep=usubjid) _null_;
    merge raw.dm(where=(age > 18)) raw.ex(in=b) end=eof;
    by usubjid;
run;
data out_work;
    set sdtm.dm(rename=(x=y)) raw.vs nobs=n;
run;
"#;
        let parsed = extract_file_lineage(src, Some(Path::new("d_dm.sas")), None, "d_dm.sas", None, false);
        let writes: Vec<String> = parsed.writes.iter().map(|e| e.dataset.key()).collect();
        let reads: Vec<String> = parsed.reads.iter().map(|e| e.dataset.key()).collect();
        assert_eq!(writes, vec!["SDTM.DM", "SDTM.DM_EXTRA", "WORK.OUT_WORK"]);
        assert_eq!(reads, vec!["RAW.DM", "RAW.EX", "SDTM.DM", "RAW.VS"]);
        assert!(parsed.unresolved_dynamic.is_empty());
        assert_eq!(parsed.writes[0].location.line, 2);
        assert_eq!(parsed.reads[0].location.line, 3);
    }

    #[test]
    fn batch_access_hints_distinguish_shared_reads_and_in_place_writes() {
        let hints = batch_access_hints([
            "proc print data=raw.dm;run; proc sort data=work.x out=work.y;run;",
            "proc print data=RAW.DM;run; data _null_; set x;run;",
            "proc sort data=sdtm.dm(keep=id);by id;run;",
            "proc sql; delete from SDTM.DM where id=1;quit;",
            "data z;set sdtm.dm;run;",
            "data &lib..d; set work.y;run; %include 'a.sas';",
        ].into_iter());
        assert_eq!(hints[0], "读写：WORK.Y（本程序写）");
        assert!(hints[1].is_empty());
        assert_eq!(hints[2], "写写：SDTM.DM（本程序写）");
        assert_eq!(hints[2], hints[3]);
        assert_eq!(hints[4], "读写：SDTM.DM（本程序读）");
        assert!(hints[5].contains("未展开") && hints[5].contains("WORK.Y"));
    }

    #[test]
    fn batch_access_hints_are_bounded_and_ignore_non_code() {
        let large = "x".repeat(256 * 1024 + 1);
        let hints = batch_access_hints(["data a; set a;run;", "/* data a; */ data b;cards;\nset a;\n;\nrun;", &large].into_iter());
        assert!(hints[0].is_empty() && hints[1].is_empty());
        assert!(hints[2].contains("未分析"));
    }

    #[test]
    fn execution_access_collects_complete_inputs_and_upgrades_repeated_writes() {
        for (src, reads, writes) in [
            ("data sdtm.dm sdtm.extra; merge raw.dm raw.ex;by id;run;", "RAW.DM RAW.EX", "SDTM.DM SDTM.EXTRA"),
            ("data _null_;set raw.DM raw.dm;run;", "RAW.DM", ""),
            ("data work.x;update raw.a raw.b;by id;run;", "RAW.A RAW.B", "WORK.X"),
            ("data work.x;modify raw.dm;run;", "", "WORK.X RAW.DM"),
            ("data sdtm.dm;set SDTM.dm;data=source;set=other;run;", "", "SDTM.DM"),
            ("proc print data=raw.dm noobs;var id;run;", "RAW.DM", ""),
            ("proc sort data=raw.dm nodupkey dupout=qc.bad;by id;run;", "", "RAW.DM QC.BAD"),
            ("proc sort data=raw.dm out=work.dm uniqueout=qc.ok;by id;run;", "RAW.DM", "WORK.DM QC.OK"),
            ("proc append base=raw.dm new=work.dm force;run;", "WORK.DM", "RAW.DM"),
            ("proc compare base=sdtm.dm comp=qc.dm out=qc.diff;id id;run;", "SDTM.DM QC.DM", "QC.DIFF"),
            ("proc print data=RAW.dm;run;data raw.dm;set raw.vs;run;", "RAW.VS", "RAW.DM"),
        ] {
            let mut expected = BTreeMap::new();
            for (keys, write) in [(reads, false), (writes, true)] {
                for key in keys.split_whitespace() { expected.insert(DatasetId::parse_user_query(key).unwrap(), write); }
            }
            assert_eq!(execution_access(src).tables, Some(expected), "{src}");
        }
    }

    #[test]
    fn execution_access_does_not_treat_unknown_code_as_table_scoped() {
        for src in ["", "data dm; set raw.dm;run;", "data work.dm;set raw.dm;", "data work.dm;run",
            "data work.dm;set raw.dm(keep=id);run;", "proc sql;create table work.x as select * from raw.x;quit;",
            "data work.dm;set raw.&domain.;run;", "data work.dm;set raw.dm:;run;", "%include 'a.sas';",
            "proc sort out=work.dm;run;", "proc datasets lib=raw;delete dm;quit;", "data work.dm;x=f(y);run;",
            "** @CheckNotEmpty(); data work.dm;run;", "data work.dm;set raw.dm中文;run;",
            "data work.dm;set raw.dm;run;/* unfinished", "proc sort data=raw.a data=raw.b;run;",
            "data work.dm;set raw._ALL_;run;", "data work.dm;run;* %change;",
        ] {
            assert!(execution_access(src).tables.is_none(), "{src}");
        }
        assert!(execution_access(&format!("data raw.x;run;{}", " ".repeat(ACCESS_SOURCE_LIMIT))).tables.is_none());
    }

    #[test]
    fn execution_access_retains_explicit_session_locks_even_on_scan_fallback() {
        for src in ["lock raw.dm;", "SASFILE raw.dm load;", "lock raw.dm;data work.a; x=(;run;",
            &format!("{}sasfile raw.dm open;", " ".repeat(ACCESS_SOURCE_LIMIT)),
            "%if &flag %then lock raw.dm;"] {
            let access = execution_access(src);
            assert!(access.session_lock && access.tables.is_none());
        }
        for src in ["/* lock raw.dm; */ data raw.dm;lock=1;sasfile=1;run;", "data work.x;s='sasfile raw.dm load;';run;",
            "data work.x;cards;\nlock raw.dm;\n;\nrun;", "proc print data=raw.lock;var lock;run;"] {
            assert!(!execution_access(src).session_lock, "{src}");
        }
    }

    #[test]
    fn batch_aliases_merge_reads_and_modify_uses_the_previous_producer() {
        let aliases = HashMap::from([("RAW".into(), "COPY".into()), ("COPY".into(), "COPY".into()),
            ("WORK".into(), "WORK".into()), ("OTHER".into(), "OTHER".into())]);
        let plans = analyze_batch_with_aliases([
            (1, "data raw.dm;run;"), (3, "data work.a;modify copy.dm;run;"),
            (5, "data raw.dm;set copy.dm;run;"), (7, "proc print data=copy.dm;run;"),
            (8, "proc print data=other.dm;run;"), (9, "data copy.dm;run;"),
        ].into_iter(), Some(&aliases));
        for (i, upstream) in [(1, 1), (2, 3), (3, 5)] {
            assert_eq!(plans[i].dependencies.inputs, BTreeMap::from([(upstream, DatasetId::new("COPY", "DM"))]));
        }
        assert!(plans[0].hint.contains("写写：COPY.DM"));
        assert!(plans[1].dependencies.conflicts_with(&plans[3].dependencies));
        assert!(!plans[4].dependencies.conflicts_with(&plans[0].dependencies));
        assert!(plans[4].dependencies.inputs.is_empty() && plans[5].dependencies.inputs.is_empty());
    }

    #[test]
    fn batch_aliases_unknown_mapping_is_not_an_independence_proof() {
        let sources = [(0, "data raw.dm;run;"), (2, "proc print data=multi.dm;run;"), (4, "data work.a;run;")];
        let aliases = HashMap::from([("RAW".into(), "RAW".into()), ("WORK".into(), "WORK".into())]);
        let plans = analyze_batch_with_aliases(sources.into_iter(), Some(&aliases));
        assert_eq!(plans[1].hint, "未确认单一库目录");
        let deps = |i: usize| &plans[i].dependencies;
        assert!(deps(1).conflicts_with(deps(0)) && deps(2).conflicts_with(deps(1)));
        assert!(!deps(0).conflicts_with(deps(2)));
        let mut failed = BatchFailures::default();
        failed.mark(0, deps(0).uncertain);
        assert_eq!(failed.blocker(deps(1)).unwrap().ordinal, 0);
        failed.mark(2, deps(1).uncertain);
        assert_eq!(failed.blocker(deps(2)).unwrap().ordinal, 2);
        let failed_refresh = analyze_batch_with_aliases(sources.into_iter(), Some(&HashMap::new()));
        assert!(failed_refresh.iter().all(|p| p.dependencies.uncertain));
    }

    #[test]
    fn batch_dependencies_keep_original_ordinals_and_distinguish_order_from_inputs() {
        let plans = analyze_batch_access([
            (0, "proc print data=RAW.dm;run;"),
            (2, "data dm; set raw.dm(keep=a1-a3);x=1;label x=\"100%\";run;"),
            (3, "proc print data=work.dm;run;"),
            (5, "data sdtm.dm; set RAW.DM;run;"),
            (6, "data dm;set raw.other;run;"),
            (7, "data out;merge DM(in=a) sdtm.dm(in=b);run;"),
            (8, "data out;set out;run;"),
        ].into_iter());
        let d = |i: usize| &plans[i].dependencies;
        assert!(plans.iter().all(|p| !p.dependencies.uncertain));
        assert!(!d(0).conflicts_with(d(1)) && !d(1).conflicts_with(d(3)));
        assert!(d(2).conflicts_with(d(1)) && d(1).conflicts_with(d(2)));
        assert!(d(4).conflicts_with(d(1)) && d(4).conflicts_with(d(2)));
        assert!(d(4).inputs.is_empty());
        assert_eq!(d(2).inputs[&2].key(), "WORK.DM");
        assert_eq!(d(5).inputs.keys().copied().collect::<Vec<_>>(), [5, 6]);
        assert_eq!(d(6).inputs.keys().copied().collect::<Vec<_>>(), [7]);
        let mut failures = BatchFailures::default();
        failures.mark(2, false);
        assert_eq!(failures.blocker(d(2)).unwrap().ordinal, 2);
        assert!(failures.blocker(d(4)).is_none() && failures.blocker(d(5)).is_none());
        failures.mark(5, false);
        assert_eq!(failures.blocker(d(5)).unwrap().table.unwrap().key(), "SDTM.DM");
        failures.mark(7, false);
        assert_eq!(failures.blocker(d(6)).unwrap().ordinal, 7);
    }

    #[test]
    fn batch_dependencies_require_previous_version_for_in_place_operations() {
        let plans = analyze_batch_access([
            "data x; set raw.x;run;",
            "proc sort data=x out=y;by id;run;",
            "proc sort data=x;by id;run;",
            "proc append base=x data=y;run;",
            "proc sql; update x set id=2;quit;",
            "proc sql; delete from WORK.x where id=2;quit;",
            "proc sql; insert into x select * from raw.x;quit;",
            "proc sql; create table t as select * from x a left join y b on a.id=b.id;quit;",
            "proc compare base=t compare=qc.t;run;",
        ].into_iter().enumerate());
        let inputs: Vec<Vec<_>> = plans.iter().map(|p| {
            assert!(!p.dependencies.uncertain, "{}", p.hint);
            p.dependencies.inputs.keys().copied().collect()
        }).collect();
        assert_eq!(inputs, [vec![], vec![0], vec![0], vec![1, 2], vec![3], vec![4], vec![5], vec![1, 6], vec![7]]);
    }

    #[test]
    fn batch_sort_side_outputs_are_producers_without_replacing_the_main_output() {
        for (mode, option) in [("nodupkey", "dupout"), ("nodupkey", "dupsout"), ("nouniquekey", "uniqueout")] {
            let sort = format!("proc sort data=raw.dm {mode} {option}=qc.checks(keep=id) out=dm;by id;run;");
            let plans = analyze_batch_access([
                sort.as_str(), "data report;set qc.checks;run;", "proc print data=dm;run;", "data other;set raw.dm;run;",
            ].into_iter().enumerate());
            let deps = |i: usize| &plans[i].dependencies;
            assert!(plans.iter().all(|p| !p.dependencies.uncertain));
            let mut failures = BatchFailures::default();
            failures.mark(0, false);
            for (i, table) in [(1, "QC.CHECKS"), (2, "WORK.DM")] {
                assert!(deps(0).conflicts_with(deps(i)), "{option} -> {table}");
                assert_eq!(failures.blocker(deps(i)).unwrap().table.unwrap().key(), table);
            }
            assert!(!deps(0).conflicts_with(deps(3)) && failures.blocker(deps(3)).is_none());
        }
        let plans = analyze_batch_access([
            "proc sort data=x nodupkey dupout=dups;by id;run;", "data y;set x dups;run;",
        ].into_iter().enumerate());
        assert!(plans[0].hint.contains("WORK.X") && plans[0].hint.contains("WORK.DUPS"));
    }

    #[test]
    fn batch_keyword_names_and_assignments_preserve_the_actual_producer() {
        let plans = analyze_batch_access([
            "data source;set raw.dm;run;",
            "data scratch;data=source;set=other;run;",
            "proc sort data=source out=repeated nouniquekey uniqueout=unique;by id;run;",
            "data report;set unique;run;",
        ].into_iter().enumerate());
        assert!(plans.iter().all(|p| !p.dependencies.uncertain));
        assert!(!plans[1].dependencies.conflicts_with(&plans[0].dependencies));
        assert_eq!(plans[2].dependencies.inputs[&0].key(), "WORK.SOURCE");
        assert_eq!(plans[3].dependencies.inputs[&2].key(), "WORK.UNIQUE");
    }

    #[test]
    fn batch_proc_auxiliary_inputs_and_library_wide_access_are_not_independent() {
        let plans = analyze_batch_access([
            "data levels;run;", "proc means data=raw.dm classdata=levels;class id;run;",
            "proc summary classdata=levels data=raw.dm;class id;output out=counts;run;",
            "proc compare base=raw.dm comp=levels;run;", "proc contents data=raw._all_;run;",
            "proc contents data=raw.dm out2=keys;run;", "proc print data=keys;run;",
        ].into_iter().enumerate());
        for p in &plans[1..=3] {
            assert!(!p.dependencies.uncertain && p.dependencies.conflicts_with(&plans[0].dependencies));
            assert_eq!(p.dependencies.inputs[&0].key(), "WORK.LEVELS");
        }
        assert!(plans[4].dependencies.uncertain);
        assert_eq!(plans[6].dependencies.inputs[&5].key(), "WORK.KEYS");
    }

    #[test]
    fn batch_uncertain_access_is_a_two_way_failure_barrier_not_an_empty_read_set() {
        let nested = format!("proc sql; select {}x{} from a;quit;", "(".repeat(100), ")".repeat(100));
        let large = "x".repeat(256 * 1024 + 1);
        for src in [
            "data work.x;set &lib..ae;run;", "%include 'setup.sas';", "%run_macro;",
            "libname foo 'D:\\raw';data work.x;set foo.x;run;", "options user=mydata;data x;run;",
            "data x;set _last_;run;", "data x;set a1-a10;run;", "data x;set prod.a:;run;",
            "data x;set foo.'odd name'n;run;", "data x;call execute('data b;run;');run;",
            "proc datasets library=work;delete x;quit;data y;run;", "data _null_;run;",
            "data x;run;proc sort;by id;run;", "data x;set 'D:/data/a.sas7bdat';run;",
            "data x; if 0 then set raw.dm; run;", "data x;declare hash h(dataset:'raw.dm');run;",
            "** @CheckNotEmpty();\ndata x;run;", &nested, &large,
        ] {
            let plans = analyze_batch_access([(1, "data a;run;"), (4, src), (7, "data b;run;")].into_iter());
            let unknown = &plans[1].dependencies;
            assert!(unknown.uncertain && !plans[1].hint.is_empty(), "{}", src.len());
            assert!(unknown.conflicts_with(&plans[0].dependencies));
            let mut failures = BatchFailures::default();
            assert!(failures.blocker(unknown).is_none());
            failures.mark(1, false);
            assert_eq!(failures.blocker(unknown), Some(DependencyBlock { ordinal: 1, table: None }));
            failures.mark(4, true);
            assert_eq!(failures.blocker(&plans[2].dependencies), Some(DependencyBlock { ordinal: 4, table: None }));
        }
    }

    #[test]
    fn batch_access_does_not_use_truncated_hints_or_non_code_as_dependencies() {
        let tables = (0..40).map(|i| format!("tbl{i:02}")).collect::<Vec<_>>().join(" ");
        let source = format!("data {tables};run;");
        let plans = analyze_batch_access([
            "/* %include 'a'; */ * set tbl39; data other; s='proc sort data=tbl39;';cards4;\nset tbl39;\n;;;;\nrun;",
            &source, "data tmp;set tbl39;run;", &format!("data copy; set {tables};run;"),
        ].into_iter().enumerate());
        assert!(!plans[0].dependencies.uncertain && plans[0].hint.is_empty());
        assert!(!plans[1].hint.contains("TBL39") && plans[1].hint.ends_with('…'));
        assert_eq!(plans[2].dependencies.inputs[&1].key(), "WORK.TBL39");
        assert_eq!(plans[3].dependencies.inputs.len(), 1);
        assert!(!plans[2].dependencies.conflicts_with(&plans[3].dependencies));
        let capped = analyze_batch_access((0..=MAX_LINEAGE_FILES).map(|i| (i, "data t;run;")));
        assert!(capped[MAX_LINEAGE_FILES].dependencies.uncertain);
    }

    #[test]
    fn parses_common_procs_and_append_compare_semantics() {
        let src = r#"
proc sort data=raw.ae out=work.ae_s;
    by usubjid;
run;
proc means data=work.ae_s noprint;
    output out=adam.ae_sum mean=aval;
run;
proc freq data=sdtm.dm noprint;
    tables arm / out=work.arm_cnt;
run;
proc append base=sdtm.all_ae data=work.ae_s force;
run;
proc compare base=adam.adsl compare=qc.adsl out=work.diff outnoequal;
run;
"#;
        let parsed = extract_file_lineage(src, None, None, "p.sas", None, false);
        let writes: BTreeSet<String> = parsed.writes.iter().map(|e| e.dataset.key()).collect();
        let reads: BTreeSet<String> = parsed.reads.iter().map(|e| e.dataset.key()).collect();
        assert!(writes.contains("WORK.AE_S"));
        assert!(writes.contains("ADAM.AE_SUM"));
        assert!(writes.contains("WORK.ARM_CNT"));
        assert!(writes.contains("SDTM.ALL_AE"));
        assert!(writes.contains("WORK.DIFF"));
        assert!(reads.contains("RAW.AE"));
        assert!(reads.contains("WORK.AE_S"));
        assert!(reads.contains("SDTM.DM"));
        assert!(reads.contains("ADAM.ADSL"));
        assert!(reads.contains("QC.ADSL"));
        // PROC APPEND BASE= is write, NOT read
        assert!(!reads.contains("SDTM.ALL_AE"));
    }

    #[test]
    fn parses_proc_sql_joins_and_nested_subqueries() {
        let src = r#"
proc sql;
    create table adam.adsl as
    select a.usubjid
    from sdtm.dm as a, raw.ex b
    left join (
        select usubjid from sdtm.ae
        where usubjid in (select usubjid from raw.sub_filter)
    ) c on a.usubjid = c.usubjid;
    create view adam.v_adsl as
    select * from adam.adsl;
quit;
"#;
        let parsed = extract_file_lineage(src, None, None, "sql.sas", None, false);
        let writes: BTreeSet<String> = parsed.writes.iter().map(|e| e.dataset.key()).collect();
        let reads: BTreeSet<String> = parsed.reads.iter().map(|e| e.dataset.key()).collect();
        assert_eq!(writes, ["ADAM.ADSL", "ADAM.V_ADSL"].into_iter().map(String::from).collect());
        assert_eq!(
            reads,
            ["ADAM.ADSL", "RAW.EX", "RAW.SUB_FILTER", "SDTM.AE", "SDTM.DM"]
                .into_iter()
                .map(String::from)
                .collect()
        );
    }

    #[test]
    fn ignores_comments_strings_and_datalines() {
        let src = r#"
/* data sdtm.fake_block; set raw.fake_block; run; */
* data sdtm.fake_stmt; set raw.fake_stmt;
%* data sdtm.fake_macro;
data sdtm.real;
    set raw.real;
    note = "data sdtm.fake_str; set raw.fake_str;";
    note2 = 'proc sql; create table sdtm.fake_s as select * from raw.fake_s; quit;';
run;
data work.inline_d;
    input x $;
datalines;
data sdtm.fake_dl;
set raw.fake_dl;
;
data work.inline_d4;
    input x $;
cards4;
data sdtm.fake_c4;
;;;;
data sdtm.after_dl;
    set raw.after_dl;
run;
"#;
        let parsed = extract_file_lineage(src, None, None, "noise.sas", None, false);
        let writes: BTreeSet<String> = parsed.writes.iter().map(|e| e.dataset.key()).collect();
        let reads: BTreeSet<String> = parsed.reads.iter().map(|e| e.dataset.key()).collect();
        assert_eq!(
            writes,
            ["SDTM.AFTER_DL", "SDTM.REAL", "WORK.INLINE_D", "WORK.INLINE_D4"]
                .into_iter()
                .map(String::from)
                .collect()
        );
        assert_eq!(
            reads,
            ["RAW.AFTER_DL", "RAW.REAL"].into_iter().map(String::from).collect()
        );
    }

    #[test]
    fn direct_vs_indirect_downstream_and_upstream() {
        let mut idx = LineageIndex::new(PathBuf::from("proj"));
        idx.disk_files.insert(
            "d_dm".into(),
            extract_file_lineage("data sdtm.dm; set raw.dm; run;", Some(Path::new("proj/d_dm.sas")), None, "d_dm.sas", None, false),
        );
        idx.disk_files.insert(
            "adsl".into(),
            extract_file_lineage("data adam.adsl; set sdtm.dm; run;", Some(Path::new("proj/adsl.sas")), None, "adsl.sas", None, false),
        );
        idx.disk_files.insert(
            "t_01".into(),
            extract_file_lineage("proc means data=adam.adsl; output out=tfl.t01; run;", Some(Path::new("proj/t_01.sas")), None, "t_01.sas", None, false),
        );
        let res = idx.query_dataset(&DatasetId::new("SDTM", "DM"));
        assert_eq!(res.upstream_producers.iter().map(|p| p.display_name.as_str()).collect::<Vec<_>>(), vec!["d_dm.sas"]);
        assert_eq!(res.downstream_direct.iter().map(|p| p.display_name.as_str()).collect::<Vec<_>>(), vec!["adsl.sas"]);
        assert_eq!(res.downstream_indirect.iter().map(|p| p.display_name.as_str()).collect::<Vec<_>>(), vec!["t_01.sas"]);
        assert_eq!(res.downstream_indirect[0].depth, 2);
        assert!(res.cycles.is_empty());
        assert!(res.work_table_note.is_none());
    }

    #[test]
    fn detects_cycles_and_terminates() {
        let mut idx = LineageIndex::new(PathBuf::from("proj"));
        idx.disk_files.insert(
            "p1".into(),
            extract_file_lineage("data sdtm.b; set sdtm.a; run;", Some(Path::new("proj/p1.sas")), None, "p1.sas", None, false),
        );
        idx.disk_files.insert(
            "p2".into(),
            extract_file_lineage("data sdtm.a; set sdtm.b; run;", Some(Path::new("proj/p2.sas")), None, "p2.sas", None, false),
        );
        let res = idx.query_dataset(&DatasetId::new("SDTM", "A"));
        assert!(!res.cycles.is_empty(), "expected cycle to be detected");
        assert_eq!(res.downstream_direct.len(), 1);
        assert_eq!(res.downstream_direct[0].display_name, "p1.sas");
        assert_eq!(res.downstream_indirect.len(), 1);
        assert_eq!(res.downstream_indirect[0].display_name, "p2.sas");
    }

    #[test]
    fn records_dynamic_macro_refs_without_guessing() {
        let src = r#"
data &outlib..&ds;
    set work.tmp_&i lib.%scan(&list, 1);
run;
"#;
        let parsed = extract_file_lineage(src, None, None, "dyn.sas", None, false);
        assert!(parsed.writes.is_empty());
        assert!(parsed.reads.is_empty());
        let exprs: Vec<String> = parsed.unresolved_dynamic.iter().map(|d| d.raw_expr.clone()).collect();
        assert!(exprs.iter().any(|e| e.contains("&outlib")));
        assert!(exprs.iter().any(|e| e.contains("tmp_&i")));
        assert!(exprs.iter().any(|e| e.contains("%scan")));
    }

    #[test]
    fn work_tables_are_not_chained_across_programs() {
        let mut idx = LineageIndex::new(PathBuf::from("proj"));
        idx.disk_files.insert(
            "a".into(),
            extract_file_lineage("data work.tmp; set raw.dm; run;", Some(Path::new("proj/a.sas")), None, "a.sas", None, false),
        );
        idx.disk_files.insert(
            "b".into(),
            extract_file_lineage("data adam.x; set work.tmp; run;", Some(Path::new("proj/b.sas")), None, "b.sas", None, false),
        );
        let raw_res = idx.query_dataset(&DatasetId::new("RAW", "DM"));
        assert_eq!(raw_res.downstream_direct.iter().map(|p| p.display_name.as_str()).collect::<Vec<_>>(), vec!["a.sas"]);
        assert!(raw_res.downstream_indirect.is_empty(), "WORK.TMP must not chain a.sas -> b.sas");

        let work_res = idx.query_dataset(&DatasetId::new("WORK", "TMP"));
        assert!(work_res.work_table_note.is_some());
        assert_eq!(work_res.upstream_producers.iter().map(|p| p.display_name.as_str()).collect::<Vec<_>>(), vec!["a.sas"]);
        assert_eq!(work_res.downstream_direct.iter().map(|p| p.display_name.as_str()).collect::<Vec<_>>(), vec!["b.sas"]);
        assert!(work_res.downstream_indirect.is_empty());
    }

    #[test]
    fn expands_includes_and_stops_on_include_cycle() {
        let dir = temp_test_dir("inc");
        let main_p = dir.join("main.sas");
        let inc_a = dir.join("inc_a.sas");
        let inc_b = dir.join("inc_b.sas");
        std::fs::write(&main_p, "%include 'inc_a.sas';\ndata adam.final; set work.local; run;").unwrap();
        std::fs::write(&inc_a, "%include 'inc_b.sas';\ndata sdtm.from_inc; set raw.inc_in; run;").unwrap();
        std::fs::write(&inc_b, "%include 'inc_a.sas';\ndata sdtm.from_b; set raw.b_in; run;").unwrap();

        let (files, cov) = scan_workspace_disk(&dir, MAX_LINEAGE_FILES, MAX_LINEAGE_FILE_BYTES);
        assert_eq!(cov.scanned_files, 3);
        let mut idx = LineageIndex::new(dir.clone());
        idx.apply_disk_scan(files, cov);
        let res = idx.query_dataset(&DatasetId::new("SDTM", "FROM_B"));
        assert!(res.upstream_producers.iter().any(|p| p.display_name == "main.sas"));
        assert!(res.upstream_producers.iter().any(|p| p.evidence.iter().any(|e| e.via_include.is_some() && e.location.display_name == "inc_b.sas")));
        assert!(!res.cycles.is_empty(), "include cycle should be reported and stopped");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unsaved_open_tab_overrides_disk_and_runtime_output_distinct() {
        let dir = temp_test_dir("overlay");
        let p = dir.join("prog.sas");
        std::fs::write(&p, "data sdtm.disk_out; set raw.dm; run;").unwrap();
        let (files, cov) = scan_workspace_disk(&dir, MAX_LINEAGE_FILES, MAX_LINEAGE_FILE_BYTES);
        let mut idx = LineageIndex::new(dir.clone());
        idx.apply_disk_scan(files, cov);

        // Open unsaved edit replacing disk_out with mem_out
        idx.upsert_open_tab(7, Some(&p), "prog.sas", "data sdtm.mem_out; set raw.dm; run;");
        assert!(idx.query_dataset(&DatasetId::new("SDTM", "DISK_OUT")).upstream_producers.is_empty());
        assert_eq!(idx.query_dataset(&DatasetId::new("SDTM", "MEM_OUT")).upstream_producers.len(), 1);
        assert!(idx.query_dataset(&DatasetId::new("SDTM", "MEM_OUT")).upstream_producers[0].from_unsaved_tab);

        // Runtime output adds Observed evidence without inventing inputs
        idx.record_runtime_outputs(1, 1, &p, &[("SDTM".into(), "RT_OUT".into())]);
        let rt_res = idx.query_dataset(&DatasetId::new("SDTM", "RT_OUT"));
        assert_eq!(rt_res.upstream_producers.len(), 1);
        assert_eq!(rt_res.upstream_producers[0].evidence[0].source, EvidenceSource::RuntimeObserved);
        assert_eq!(rt_res.upstream_producers[0].evidence[0].location.line, 0);

        // Closing unsaved tab restores disk view
        idx.remove_open_tab(7, Some(&p));
        assert_eq!(idx.query_dataset(&DatasetId::new("SDTM", "DISK_OUT")).upstream_producers.len(), 1);
        assert!(idx.query_dataset(&DatasetId::new("SDTM", "MEM_OUT")).upstream_producers.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scan_respects_max_file_limit() {
        let dir = temp_test_dir("limit");
        for i in 0..4 {
            std::fs::write(dir.join(format!("p{i}.sas")), "data work.a; run;").unwrap();
        }
        let (files, cov) = scan_workspace_disk(&dir, 2, MAX_LINEAGE_FILE_BYTES);
        assert_eq!(files.len(), 2);
        assert_eq!(cov.scanned_files, 2);
        assert_eq!(cov.total_sas_files, 4);
        assert!(cov.truncated_by_file_limit);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lineage_index_caches_graph_and_invalidates_on_mutation() {
        let dir = temp_test_dir("cache");
        let p = dir.join("prog.sas");
        std::fs::write(&p, "data sdtm.dm; set raw.dm; run;\n").unwrap();
        let (files, cov) = scan_workspace_disk(&dir, MAX_LINEAGE_FILES, MAX_LINEAGE_FILE_BYTES);
        let mut idx = LineageIndex::new(dir.clone());
        idx.apply_disk_scan(files, cov);
        assert_eq!(idx.cache_rebuild_count(), 0);

        // 反复查询不应触发多次重建
        let dm = DatasetId::new("SDTM", "DM");
        let _ = idx.known_datasets();
        let _ = idx.unresolved_dynamic_count();
        let r1 = idx.query_dataset_cached(&dm);
        let r2 = idx.query_dataset_cached(&dm);
        assert!(Rc::ptr_eq(&r1, &r2));
        assert_eq!(idx.cache_rebuild_count(), 1);

        // 切换查询目标复用同一份 effective graph
        let _ = idx.query_dataset_cached(&DatasetId::new("RAW", "DM"));
        assert_eq!(idx.cache_rebuild_count(), 1);

        // 未保存覆盖变更后应失效并重新构建
        idx.upsert_open_tab(1, Some(&p), "prog.sas", "data sdtm.ae; set raw.ae; run;\n");
        let _ = idx.query_dataset_cached(&DatasetId::new("SDTM", "AE"));
        assert_eq!(idx.cache_rebuild_count(), 2);

        // 运行时观察输出新增后失效
        idx.record_runtime_outputs(1, 1, &p, &[("SDTM".into(), "RT".into())]);
        let _ = idx.known_datasets();
        assert_eq!(idx.cache_rebuild_count(), 3);

        // 重复记录同一运行输出不应额外失效
        idx.record_runtime_outputs(1, 1, &p, &[("SDTM".into(), "RT".into())]);
        let _ = idx.known_datasets();
        assert_eq!(idx.cache_rebuild_count(), 3);

        // 切换工作区清空后失效
        idx.clear_for_workspace(dir.clone());
        assert!(idx.known_datasets().is_empty());
        assert_eq!(idx.cache_rebuild_count(), 4);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn expands_unique_same_file_let_and_keeps_ambiguous_let_unresolved() {
        let src = r#"
%let outlib = sdtm;
%let ds = dm;
%let ambig = raw;
%let ambig = qc;
data &outlib..&ds;
    set &ambig..src;
run;
"#;
        let parsed = extract_file_lineage(src, None, None, "let.sas", None, false);
        assert_eq!(parsed.writes.len(), 1);
        assert_eq!(parsed.writes[0].dataset.key(), "SDTM.DM");
        assert_eq!(parsed.writes[0].source, EvidenceSource::SameFileMacroLet);
        // 歧义 %let 不得猜测展开，必须留在 unresolved_dynamic
        assert!(parsed.reads.is_empty());
        assert_eq!(parsed.unresolved_dynamic.len(), 1);
        assert!(parsed.unresolved_dynamic[0].raw_expr.contains("&ambig"));

        // execution_access 保持保守：不展开 %let 证明访问范围
        let acc = execution_access(src);
        assert!(acc.tables.is_none());
    }

    #[test]
    fn extract_dataset_ref_at_recognizes_two_level_and_skips_comments_and_keywords() {
        let src = "/* sdtm.comment */\ndata sdtm.dm;\n    set raw.dm;\n    x = 'sdtm.str';\nrun;\n";
        let comment_pos = src.find("sdtm.comment").unwrap() + 2;
        assert_eq!(extract_dataset_ref_at(src, comment_pos), None);

        let str_pos = src.find("sdtm.str").unwrap() + 2;
        assert_eq!(extract_dataset_ref_at(src, str_pos), None);

        let kw_pos = src.find("data ").unwrap() + 1;
        assert_eq!(extract_dataset_ref_at(src, kw_pos), None);

        let dm_pos = src.find("sdtm.dm").unwrap() + 5;
        assert_eq!(extract_dataset_ref_at(src, dm_pos), Some((DatasetId::new("SDTM", "DM"), true)));

        let raw_pos = src.find("raw.dm").unwrap() + 1;
        assert_eq!(extract_dataset_ref_at(src, raw_pos), Some((DatasetId::new("RAW", "DM"), true)));
    }

    #[test]
    fn query_program_lists_reads_writes_and_transitive_downstream() {
        let dir = temp_test_dir("prog_query");
        let p_dm = dir.join("d_dm.sas");
        let p_adsl = dir.join("adsl.sas");
        let p_t01 = dir.join("t_01.sas");
        std::fs::write(&p_dm, "data sdtm.dm; set raw.dm; run;\n").unwrap();
        std::fs::write(&p_adsl, "data adam.adsl; set sdtm.dm; run;\n").unwrap();
        std::fs::write(&p_t01, "proc means data=adam.adsl; output out=tfl.t01; run;\n").unwrap();

        let (files, cov) = scan_workspace_disk(&dir, MAX_LINEAGE_FILES, MAX_LINEAGE_FILE_BYTES);
        let mut idx = LineageIndex::new(dir.clone());
        idx.apply_disk_scan(files, cov);

        let res = idx.query_program(&p_dm).unwrap();
        assert_eq!(res.display_name, "d_dm.sas");
        assert_eq!(res.reads.iter().map(|e| e.dataset.key()).collect::<Vec<_>>(), vec!["RAW.DM"]);
        assert_eq!(res.writes.iter().map(|e| e.dataset.key()).collect::<Vec<_>>(), vec!["SDTM.DM"]);
        assert_eq!(res.downstream_direct.iter().map(|p| p.display_name.as_str()).collect::<Vec<_>>(), vec!["adsl.sas"]);
        assert_eq!(res.downstream_indirect.iter().map(|p| p.display_name.as_str()).collect::<Vec<_>>(), vec!["t_01.sas"]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
