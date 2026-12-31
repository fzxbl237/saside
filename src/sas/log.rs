//! SAS 日志分类：为日志面板着色并统计错误/警告数量。

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogKind {
    Normal,
    Statement,
    Note,
    Warning,
    Error,
    // IDE 诊断保留警告/错误颜色，但不属于 SAS 运行结果。
    IdeWarning,
    IdeError,
    Separator,
}

#[derive(Clone, Debug)]
pub struct LogLine {
    pub kind: LogKind,
    pub chklog: bool,
    pub text: String,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct LogSummary {
    pub errors: usize,
    pub warnings: usize,
    pub notes: usize,
}

/// 判断单行日志的语义类型。
pub fn classify_line(line: &str) -> LogKind {
    let trimmed = line.trim_start();
    if trimmed.is_empty() {
        return LogKind::Normal;
    }
    let upper = trimmed.to_ascii_uppercase();
    if let Some(rest) = upper.strip_prefix("ERROR") {
        if rest.starts_with(':') || rest.starts_with(' ') {
            return LogKind::Error;
        }
    }
    if upper.starts_with("WARNING:") {
        return LogKind::Warning;
    }
    if upper.starts_with("NOTE:") {
        return LogKind::Note;
    }
    if trimmed.starts_with("错误:") || trimmed.starts_with("错误：")
        || trimmed.strip_prefix("错误 ").is_some_and(|s| s.starts_with(|c: char| c.is_ascii_digit()))
    {
        return LogKind::Error;
    }
    if trimmed.starts_with("警告:") || trimmed.starts_with("警告：") {
        return LogKind::Warning;
    }
    if trimmed.starts_with("注意:") || trimmed.starts_with("注意：") {
        return LogKind::Note;
    }
    // SAS 日志中的语句回显行：行首为行号，随后是空白（如 "1          data a;"）。
    let digits = trimmed.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits > 0 && digits < trimmed.len() && trimmed.as_bytes()[digits].is_ascii_whitespace() {
        return LogKind::Statement;
    }
    LogKind::Normal
}

/// 只索引原始行号。一个步骤第一次命中时补回源码，之后继续接收回显（例如报错后的 RUN）。
#[derive(Default)]
pub struct IssueRows {
    pub rows: Vec<usize>,
    dividers: Vec<usize>,
    matched: bool,
}

impl IssueRows {
    pub fn divider_before(&self, row: usize) -> bool {
        self.dividers.binary_search(&row).is_ok()
    }

    fn message(&mut self, row: usize, source: &[usize], continuation: bool) {
        if !self.matched {
            if !self.rows.is_empty() {
                self.dividers.push(source.first().copied().unwrap_or(row));
            }
            self.rows.extend_from_slice(source);
            self.matched = true;
        } else if !continuation {
            self.dividers.push(row);
        }
        self.rows.push(row);
    }
}

#[derive(Default)]
pub struct LogContext {
    pub errors: IssueRows,
    pub warnings: IssueRows,
    source: Vec<usize>,
    in_step: bool,
    closed: bool,
}

// 常规行号、%INCLUDE 的 +、折行的 ! 和宏展开 MPRINT 都可能携带程序回显。
fn echoed_code(line: &LogLine) -> Option<&str> {
    let text = line.text.trim_start();
    let code = if text.starts_with("MPRINT(") {
        text.split_once("):")?.1
    } else if line.kind == LogKind::Statement && !line.text.contains('\x0c') {
        text.trim_start_matches(|c: char| c.is_ascii_digit()).trim_start()
            .trim_start_matches(['+', '!'])
    } else {
        return None;
    };
    let code = code.trim_start();
    (!code.is_empty()).then_some(code)
}

impl LogContext {
    pub fn end_step(&mut self) {
        self.source.clear();
        self.in_step = false;
        self.closed = false;
        self.errors.matched = false;
        self.warnings.matched = false;
    }

    pub fn append(&mut self, row: usize, line: &LogLine) {
        if matches!(line.kind, LogKind::IdeError | LogKind::IdeWarning) {
            return;
        }
        if line.kind == LogKind::Separator {
            self.end_step();
        }
        if matches!(line.kind, LogKind::Error | LogKind::Warning) {
            let continuation = line.text.starts_with(char::is_whitespace)
                && classify_line(&line.text) == LogKind::Normal;
            let issue = if line.kind == LogKind::Error { &mut self.errors } else { &mut self.warnings };
            issue.message(row, &self.source, continuation);
            return;
        }
        let text = line.text.trim();
        // SAS 语法错误常在 ERROR 之前单独给出下划线和编号。
        let marker = !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit() || matches!(b, b' ' | b'-' | b'_' | b'^'));
        if marker {
            if self.source.is_empty() { return; }
        } else if let Some(code) = echoed_code(line) {
            static START: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
                regex::Regex::new(r"(?i)^(?:data|proc)(?:\s+[^=\s]|\s*;|$)").unwrap()
            });
            static END: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
                regex::Regex::new(r"(?i)(?:^|;)\s*(?:run|quit)\s*(?:cancel\s*)?;\s*$").unwrap()
            });
            let starts = START.is_match(code);
            let ends = END.is_match(code);
            if starts || self.closed || (self.source.is_empty() && (self.errors.matched || self.warnings.matched)) {
                self.end_step();
                self.in_step = starts;
            }
            if ends && !self.in_step && self.source.is_empty() && code.matches(';').count() == 1 {
                return; // 无需给独立的 RUN/QUIT 关联后续的工作区消息。
            }
            // RUN/QUIT 后的执行期错误仍属于本步，等下一条源码出现再切换。
            self.closed = ends || (!self.in_step && code.ends_with(';'));
        } else {
            return;
        }
        self.source.push(row);
        if self.errors.matched { self.errors.rows.push(row); }
        if self.warnings.matched { self.warnings.rows.push(row); }
    }
}

pub struct Diagnostic {
    pub category: &'static str,
    pub hint: &'static str,
    pub count: usize,
    pub echo_row: Option<usize>,
}

// 只保存首条消息和回显的原始行号。分组表仅在当前来源内有效。
#[derive(Default)]
pub struct Diagnostics {
    pub rows: Vec<usize>,
    items: Vec<Diagnostic>,
    groups: std::collections::HashMap<String, usize>,
    echo_row: Option<usize>,
}

fn diagnostic_kind(kind: LogKind, text: &str) -> Option<(&'static str, &'static str)> {
    let upper = text.to_ascii_uppercase();
    let has = |patterns: &[&str]| patterns.iter().any(|s| upper.contains(s));
    Some(if has(&["UNINITIALIZED", "未初始化"]) {
        ("变量未初始化", "检查变量拼写、输入表的 KEEP/DROP 和赋值条件。")
    } else if has(&["REPEATS OF BY VALUES", "BY VARIABLES ARE NOT PROPERLY SORTED", "BY 值重复", "未正确排序"]) {
        ("BY 键异常", "检查输入表的 BY 键排序、重复键及多对多合并。")
    } else if has(&["DIVISION BY ZERO", "MATHEMATICAL OPERATIONS COULD NOT", "除以零", "除数为零"]) {
        ("数值运算", "检查分母是否为零、缺失值及函数的有效取值范围。")
    } else if has(&["INVALID DATA", "INVALID ARGUMENT", "VALUES HAVE BEEN CONVERTED", "无效数据", "无效的参数", "已转换为数值", "已转换为字符"]) {
        ("类型转换", "核对原始值和变量类型，检查 INPUT/PUT 使用的格式。")
    } else if has(&["TRUNCATED", "MULTIPLE LENGTHS", "FORMAT WAS TOO SMALL", "截断", "长度不一致"]) {
        ("长度或格式", "检查 LENGTH 声明顺序、来源字段长度和输出格式宽度。")
    } else if has(&["MISSING VALUES WERE GENERATED", "生成了缺失值"]) {
        ("缺失值", "检查参与运算的变量及缺失值处理条件。")
    } else if kind == LogKind::Note {
        return None;
    } else if has(&["22-322", "76-322", "180-322", "SYNTAX ERROR", "语法错误"]) {
        ("语法错误", "检查标记位置及上一语句的分号、引号和括号。")
    } else if has(&["APPARENT SYMBOLIC REFERENCE", "APPARENT INVOCATION OF MACRO", "宏变量", "宏调用"]) {
        ("宏解析", "检查宏变量作用域、宏定义及 SASAUTOS 搜索路径。")
    } else if has(&["DOES NOT EXIST", "IS NOT ASSIGNED", "NOT FOUND", "不存在", "未分配", "找不到"]) {
        ("找不到对象", "核对逻辑库分配、数据集和变量名称，确认前序步骤成功。")
    } else if kind == LogKind::Error {
        ("运行错误", "展开错误上下文，优先处理本步骤的首条错误。")
    } else {
        ("运行警告", "检查本步骤的输入、输出和相邻日志。")
    })
}

impl Diagnostics {
    pub fn get(&self, row: usize) -> Option<&Diagnostic> {
        self.rows.binary_search(&row).ok().map(|i| &self.items[i])
    }

    pub fn end_step(&mut self) {
        self.echo_row = None;
        self.groups.clear();
    }

    pub fn append(&mut self, row: usize, line: &LogLine) {
        let text = line.text.trim();
        match line.kind {
            LogKind::Separator => return self.end_step(),
            LogKind::IdeError | LogKind::IdeWarning => return,
            LogKind::Normal | LogKind::Statement => {
                // 保留语法标记前的回显，但不跨宏展开、折行、步骤边界或其他输出猜测来源。
                if text.is_empty() || text.bytes().all(|b| b.is_ascii_digit() || b" -_^".contains(&b)) {
                    return;
                }
                self.end_step();
                if direct_echo(line).is_some() { self.echo_row = Some(row); }
                return;
            }
            _ => {}
        }
        if classify_line(text) != line.kind { return; } // 续行仅继承颜色
        if text.contains("[SASIDE") { return self.end_step(); }
        let Some((category, hint)) = diagnostic_kind(line.kind, text) else {
            return self.end_step();
        };
        if let Some(&index) = self.groups.get(text) {
            self.items[index].count += 1;
        } else {
            self.groups.insert(text.to_owned(), self.items.len());
            self.rows.push(row);
            self.items.push(Diagnostic { category, hint, count: 1, echo_row: self.echo_row });
        }
    }
}

// 日志行号不是编辑器行号；只允许未展开、未折行的直接语句回显。
pub fn direct_echo(line: &LogLine) -> Option<&str> {
    if line.kind != LogKind::Statement || line.text.contains('\x0c') { return None; }
    let text = line.text.trim_start();
    let code = text.trim_start_matches(|c: char| c.is_ascii_digit()).trim();
    if code.is_empty() || code.starts_with(['+', '!', '*', '/']) || code.contains(['%', '&']) {
        return None;
    }
    let first = code.split([' ', '\t', ';']).next()?;
    if first.eq_ignore_ascii_case("run") || first.eq_ignore_ascii_case("quit") { return None; }
    Some(code)
}

// m_chklog.sas 对 _INFILE_ 逐行判断。FIND 区分大小写；排除项只影响所在分支。
fn matches_chklog(line: &str) -> bool {
    if line.contains("USER WARNING") || (line.contains("ERROR")
        && !line.contains("set the ERROR detection macro variable")
        && !line.contains("if _ERROR_ then call symputx('_EFIERR_',1)"))
    {
        return true;
    }
    let warning = line.contains("WARNING:");
    let note_or_info = line.contains("NOTE:") || line.contains("INFO:");
    if !warning && !note_or_info {
        return false;
    }
    let upper = line.to_ascii_uppercase();
    if warning && ![
        "WILL BE EXPIRING SOON",
        "THE BASE PRODUCT PRODUCT WITH WHICH",
        "COMPRESSION WAS DISABLED FOR DATA SET",
        "SCHEDULED TO EXPIRE",
    ].iter().any(|s| upper.contains(s)) {
        return true;
    }
    if !note_or_info {
        return false;
    }
    // INDEXW 未指定分隔符时只按空格分词，不能用正则的单词边界或任意空白。
    upper.split(' ').any(|word| matches!(word,
        "WARNING:" | "MERGE" | "INVALID" | "OVERWRITTEN" | "TRUNCATED"
    )) || [
        "ERROR",
        "UNINITIALIZED",
        "CATALOG IS OPENED FOR READ ONLY",
        "FORMAT WAS TOO SMALL",
        "VALUES HAVE BEEN CONVERTED TO",
        "MISSING VALUES WERE",
        "IS ALREADY USED OR NOT A VALID SAS NAME",
        "IS ALREADY ON THE LIBRARY",
        "DIVISION BY ZERO",
        "MATHEMATICAL OPERATIONS COULD NOT",
        "AT LEAST ONE W.D FORMAT",
        "OUTSIDE THE AXIS",
        "OBSERVATIONS WERE DELETED",
        "REPEATS OF BY VALUES",
    ].iter().any(|s| upper.contains(s))
}

/// 支持流式分块解析 SAS 日志，逐行输出并维护跨块续行状态与统计信息。
#[derive(Clone, Debug)]
pub struct LogStreamParser {
    debug: bool,
    pending: String,
    prev_kind: LogKind,
    summary: LogSummary,
    suppress_ann_internal: bool,
    keep_ann_continuation: bool,
}

impl Default for LogStreamParser {
    fn default() -> Self {
        Self::new()
    }
}

impl LogStreamParser {
    pub fn new() -> Self {
        Self::for_run(false)
    }

    pub fn for_run(debug: bool) -> Self {
        Self {
            debug,
            pending: String::new(),
            prev_kind: LogKind::Normal,
            summary: LogSummary::default(),
            suppress_ann_internal: false,
            keep_ann_continuation: false,
        }
    }

    pub fn summary(&self) -> LogSummary {
        self.summary
    }

    fn parse_line(&mut self, raw: &str) -> Option<LogLine> {
        let raw = raw.trim_end_matches('\r');
        let cleaned = raw.trim_end();
        if cleaned.contains(crate::annotations::LOG_FILTER_BEGIN)
            || cleaned.contains(crate::sas::fast_io::FAST_LOG_BEGIN)
        {
            self.suppress_ann_internal = true;
            self.keep_ann_continuation = false;
            return None;
        }
        if cleaned.contains(crate::annotations::LOG_FILTER_END)
            || cleaned.contains(crate::sas::fast_io::FAST_LOG_END)
        {
            self.suppress_ann_internal = false;
            self.keep_ann_continuation = false;
            return None;
        }
        let mut ann_continuation = false;
        if self.suppress_ann_internal {
            let trimmed = cleaned.trim_start();
            let upper = trimmed.to_ascii_uppercase();
            let is_important = upper.starts_with("WARNING:")
                || upper.starts_with("ERROR:")
                || upper.starts_with("ERROR ")
                || upper.starts_with("NOTE: [SASIDE @")
                || upper.starts_with("NOTE: [SASIDE 高速输出]")
                || trimmed.starts_with("警告:")
                || trimmed.starts_with("警告：")
                || trimmed.starts_with("错误:")
                || trimmed.starts_with("错误：");
            let is_source_echo = classify_line(cleaned) == LogKind::Statement;
            if is_important {
                self.keep_ann_continuation = true;
            } else if self.keep_ann_continuation && !trimmed.is_empty() && !is_source_echo {
                ann_continuation = true;
            } else {
                self.keep_ann_continuation = false;
                return None;
            }
        }
        let mut kind = classify_line(cleaned);
        if ann_continuation && kind == LogKind::Normal {
            kind = self.prev_kind;
        } else if kind == LogKind::Normal
            && cleaned.starts_with(char::is_whitespace)
            && matches!(self.prev_kind, LogKind::Note | LogKind::Warning | LogKind::Error)
        {
            // NOTE/WARNING/ERROR 的续行沿用上一行的类型，便于整段着色。
            kind = self.prev_kind;
        }
        match kind {
            LogKind::Error => self.summary.errors += 1,
            LogKind::Warning => self.summary.warnings += 1,
            LogKind::Note => self.summary.notes += 1,
            _ => {}
        }
        self.prev_kind = kind;
        Some(LogLine {
            kind,
            chklog: self.debug && matches_chklog(raw),
            text: cleaned.to_string(),
        })
    }

    /// 推入一块日志文本，返回所有已遇到 `\n` 结尾的完整行，剩余半行留待后续块或 `finish()` 处理。
    pub fn push_chunk(&mut self, chunk: &str) -> Vec<LogLine> {
        self.pending.push_str(chunk);
        let mut lines = Vec::new();
        let mut start = 0;
        while let Some(rel) = self.pending[start..].find('\n') {
            let end = start + rel;
            let raw = self.pending[start..end].to_string();
            if let Some(line) = self.parse_line(&raw) {
                lines.push(line);
            }
            start = end + 1;
        }
        if start > 0 {
            self.pending.drain(..start);
        }
        lines
    }

    /// 冲刷末尾尚未以 `\n` 结束的最后一行（与 `str::lines()` 行为一致）。
    pub fn finish(&mut self) -> Vec<LogLine> {
        if self.pending.is_empty() {
            return Vec::new();
        }
        let raw = std::mem::take(&mut self.pending);
        self.parse_line(&raw).into_iter().collect()
    }
}

/// 将整段 SAS 日志切分为带类型标注的行，并汇总统计。
#[cfg(test)]
pub fn parse_log(text: &str) -> (Vec<LogLine>, LogSummary) {
    let mut parser = LogStreamParser::new();
    let mut lines = parser.push_chunk(text);
    lines.extend(parser.finish());
    (lines, parser.summary())
}

/// 将日志行编码为带 UTF-8 BOM 的 Windows 文本（CRLF 换行）。
pub fn export_log_bytes(lines: &[LogLine]) -> Vec<u8> {
    let mut text = String::new();
    for line in lines {
        text.push_str(&line.text);
        text.push_str("\r\n");
    }
    let mut bytes = Vec::with_capacity(3 + text.len());
    bytes.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
    bytes.extend_from_slice(text.as_bytes());
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagnostics_group_incrementally_without_changing_raw_counts() {
        for debug in [false, true] {
            let mut parser = LogStreamParser::for_run(debug);
            let mut diagnostics = Diagnostics::default();
            let mut lines = parser.push_chunk("92   set 数据;\n    ___\n     22\nERROR 22-322: Syntax er");
            lines.extend(parser.push_chunk("ror\n    detail\nERROR 22-322: Syntax error\n警告：数据被截断\n注意：变量未初始化\nNOTE: ok\nNOTE: Division by zero"));
            lines.extend(parser.finish());
            for (i, l) in lines.iter().enumerate() { diagnostics.append(i, l); }
            assert_eq!(diagnostics.rows, [3, 6, 7, 9]);
            let d = diagnostics.get(3).unwrap();
            assert_eq!((d.category, d.count, d.echo_row), ("语法错误", 2, Some(0)));
            assert_eq!(direct_echo(&lines[0]), Some("set 数据;"));
            assert!(d.hint.contains("分号"));
            assert_eq!(diagnostics.get(6).unwrap().category, "长度或格式");
            assert_eq!(diagnostics.get(7).unwrap().category, "变量未初始化");
            assert_eq!(diagnostics.get(9).unwrap().echo_row, None);
            assert_eq!(parser.summary().errors, 3);
            assert_eq!(lines[3].chklog, debug);
        }
    }

    #[test]
    fn diagnostics_never_attribute_generated_or_cross_step_messages() {
        for boundary in ["12 +set other;", "12 !set other;", "12 %include 'x';", "MPRINT(M): set old;",
                         "12 run;", "12 QUIT;", "12 run cancel;", "13 x=&macro;", "NOTE: completed"] {
            let (lines, _) = parse_log(&format!("1 set x;\n错误 22-322: 语法错误\n{boundary}\n错误 22-322: 语法错误"));
            let mut index = Diagnostics::default();
            for (i, l) in lines.iter().enumerate() { index.append(i, l); }
            assert_eq!(index.rows, [1, 3], "{boundary}");
            assert_eq!(index.get(3).unwrap().echo_row, None, "{boundary}");
            for kind in [LogKind::IdeError, LogKind::IdeWarning, LogKind::Separator] {
                index.append(4, &LogLine { kind, chklog: false, text: "ERROR: IDE".into() });
            }
            index.append(5, &lines[1]);
            index.end_step();
            index.append(6, &lines[1]);
            assert_eq!(index.rows, [1, 3, 5, 6]);
        }
    }

    #[test]
    fn chklog_matches_macro_branches_and_exclusions() {
        for line in [
            "ERROR 22-322: syntax", "1 put 'ERROR';", "USER WARNING", "WARNING: issue",
            "USER WARNING: scheduled to expire", "WARNING: ERROR will be expiring soon",
            "NOTE: set the ERROR detection macro variable", "NOTE: WARNING: scheduled to expire",
            "INFO: warning: check", "NOTE: error", "NOTE: Merge", "NOTE: x is uninitialized.",
            "INFO: Catalog is opened for read only", "NOTE: Format was too small",
            "NOTE: Character values have been converted to numeric", "NOTE: Missing values were generated",
            "NOTE: x is already used or not a valid SAS name", "NOTE: x is already on the library",
            "NOTE: Division by zero", "NOTE: Mathematical operations could not be performed",
            "INFO: Invalid data", "NOTE: table overwritten by code", "NOTE: At least one W.D format",
            "NOTE: truncated text", "INFO: Outside the axis", "NOTE: 10 observations were deleted",
            "NOTE: Repeats of BY values", "NOTE: [SASIDE] MERGE test",
        ] {
            assert!(matches_chklog(line), "{line}");
        }
        for line in [
            "set the ERROR detection macro variable", "if _ERROR_ then call symputx('_EFIERR_',1);",
            "WARNING: will be expiring soon", "WARNING: the base product product with which",
            "WARNING: Compression was disabled for data set work.x", "WARNING: scheduled to expire",
            "error: lowercase", "Warning: not uppercase", "note: merge", "info: invalid",
            "NOTE: No observations", "NOTE: There were 0 observations", "NOTE: merged (invalid)",
            "NOTE: MERGE.", "NOTE: MERGE\t", "NOTE: truncated.", "NOTE: warning:foo",
            "uninitialized", "  division by zero", "注意：MERGE", "1 data test; run;",
        ] {
            assert!(!matches_chklog(line), "{line}");
        }
    }

    #[test]
    fn chklog_checks_raw_lines_before_display_trimming_without_inheriting_hits() {
        let log = "NOTE: merge\t\r\nNOTE: merge\r\n  detail\nINFO: invalid";
        let mut parser = LogStreamParser::for_run(true);
        let mut lines = Vec::new();
        for byte in log.as_bytes().chunks(1) {
            lines.extend(parser.push_chunk(std::str::from_utf8(byte).unwrap()));
        }
        lines.extend(parser.finish());
        assert_eq!(lines.iter().map(|l| l.chklog).collect::<Vec<_>>(), [false, true, false, true]);
        assert_eq!(parser.summary().notes, 3);
        assert!(parse_log(log).0.iter().all(|l| !l.chklog));
    }

    #[test]
    fn context_keeps_macro_echo_and_excludes_unrelated_statements() {
        let (lines, _) = parse_log(concat!(
            "ERROR: standalone\n1 options source;\n2 +proc print\n3 +  data  = work.missing;\n",
            "ERROR: missing\n4 +run;\n5 %make;\nMPRINT(MAKE): data test;\n",
            "MPRINT(MAKE): set old;\nMPRINT(MAKE): run;\nWARNING: incomplete\n6 title 'ok';\n",
        ));
        let mut context = LogContext::default();
        for (row, line) in lines.iter().enumerate() {
            context.append(row, line);
        }
        assert_eq!(context.errors.rows, [0, 2, 3, 4, 5]);
        assert!(context.errors.divider_before(2));
        assert_eq!(context.warnings.rows, [7, 8, 9, 10]);
    }

    #[test]
    fn export_log_has_utf8_bom_and_crlf() {
        let lines = vec![
            LogLine {
                chklog: false,
                kind: LogKind::Note,
                text: "NOTE: 中文日志".to_string(),
            },
            LogLine {
                chklog: false,
                kind: LogKind::Normal,
                text: String::new(),
            },
            LogLine {
                chklog: false,
                kind: LogKind::Error,
                text: "ERROR: boom".to_string(),
            },
        ];
        let bytes = export_log_bytes(&lines);
        assert_eq!(&bytes[..3], &[0xEF, 0xBB, 0xBF]);
        assert_eq!(
            std::str::from_utf8(&bytes[3..]).unwrap(),
            "NOTE: 中文日志\r\n\r\nERROR: boom\r\n"
        );
    }

    #[test]
    fn empty_export_is_bom_only() {
        assert_eq!(export_log_bytes(&[]), vec![0xEF, 0xBB, 0xBF]);
    }

    #[test]
    fn stream_parser_matches_batch_parse_across_arbitrary_chunks() {
        let sample = concat!(
            "1          data _null_;\r\n",
            "2            putlog '中文日志';\r\n",
            "NOTE: 第一行\r\n",
            "      第二行续行\r\n",
            "WARNING: 警告信息\n",
            "  警告续行\n",
            "ERROR 22-322: Syntax error.\r\n",
            "              ---\r\n",
            "末尾无换行"
        );
        let (expected_lines, expected_summary) = parse_log(sample);
        let assert_eq_result = |lines: Vec<LogLine>, summary: LogSummary| {
            assert_eq!(lines.len(), expected_lines.len());
            for (got, exp) in lines.iter().zip(expected_lines.iter()) {
                assert_eq!(got.kind, exp.kind);
                assert_eq!(got.text, exp.text);
            }
            assert_eq!(summary.errors, expected_summary.errors);
            assert_eq!(summary.warnings, expected_summary.warnings);
            assert_eq!(summary.notes, expected_summary.notes);
        };

        // 单字符拆分（含在 \r 与 \n 之间切开）
        let mut p1 = LogStreamParser::new();
        let mut out1 = Vec::new();
        for ch in sample.chars() {
            let mut buf = [0u8; 4];
            out1.extend(p1.push_chunk(ch.encode_utf8(&mut buf)));
        }
        out1.extend(p1.finish());
        assert_eq_result(out1, p1.summary());

        // 末尾有换行时不应多出空行
        let with_nl = "NOTE: ok\r\n";
        let (exp_nl, _) = parse_log(with_nl);
        let mut p2 = LogStreamParser::new();
        let mut out2 = p2.push_chunk("NOTE: ok\r");
        assert!(out2.is_empty());
        out2.extend(p2.push_chunk("\n"));
        out2.extend(p2.finish());
        assert_eq!(out2.len(), exp_nl.len());
        assert_eq!(out2[0].kind, LogKind::Note);
        assert_eq!(out2[0].text, "NOTE: ok");
    }

    #[test]
    fn filters_annotation_internal_lines_but_preserves_warnings_and_notes() {
        let log = concat!(
            "1    data work.a; set sashelp.class; run;\n",
            "2    /* __SASIDE_ANN_BEGIN__ */\n",
            "3    %macro _saside_chk_nobs(ds=, with=, line=);\n",
            "WARNING: [SASIDE @CheckRowNumberConsistency] 第 1 行: 数据集 work.a (19 条观测) 与 work.b (10 条观测) 观测数不一致！\n",
            "4    %mend _saside_chk_nobs;\n",
            "5    /* __SASIDE_ANN_END__ */\n",
            "NOTE: [SASIDE @CheckRowNumberConsistency] 第 2 行: 数据集 work.c 与 work.d 观测数一致 (5 条观测)。\n",
        );
        let (lines, summary) = parse_log(log);
        assert_eq!(lines.len(), 3);
        assert!(lines[0].text.contains("data work.a"));
        assert_eq!(lines[1].kind, LogKind::Warning);
        assert!(lines[1].text.contains("@CheckRowNumberConsistency"));
        assert_eq!(lines[2].kind, LogKind::Note);
        assert_eq!(summary.warnings, 1);
        assert_eq!(summary.notes, 1);

        // SAS 在 80 列处硬折行的续行也应保留并继承 WARNING 类型。
        let wrapped = concat!(
            "1 /* __SASIDE_ANN_BEGIN__ */\n",
            "WARNING: [SASIDE @CheckEnum] 第 10 行: 变量 work.en_ds.sex_req 有 1 条记录不在允许的枚举值中（如第 3 行: \n",
            "\"<空值>\"）！\n",
            "2 %symdel _saside_on / nowarn;\n",
            "3 /* __SASIDE_ANN_END__ */\n",
        );
        let (w_lines, w_summary) = parse_log(wrapped);
        assert_eq!(w_lines.len(), 2);
        assert_eq!(w_lines[0].kind, LogKind::Warning);
        assert_eq!(w_lines[1].kind, LogKind::Warning);
        assert!(w_lines[1].text.contains("<空值>"));
        assert_eq!(w_summary.warnings, 2);

        // 高速输出内部宏应被隐藏，回传 NOTE 应保留。
        let fast_log = concat!(
            "1 /* __SASIDE_FAST_BEGIN__ */\n",
            "2 %macro _saside_fast_flush(id=);\n",
            "3 %mend _saside_fast_flush;\n",
            "NOTE: [SASIDE 高速输出] 已回传: C:\\work\\_saside_out_1.rtf -> \\\\nas\\r1.rtf\n",
            "4 /* __SASIDE_FAST_END__ */\n",
        );
        let (f_lines, f_summary) = parse_log(fast_log);
        assert_eq!(f_lines.len(), 1);
        assert_eq!(f_lines[0].kind, LogKind::Note);
        assert!(f_lines[0].text.contains("已回传"));
        assert_eq!(f_summary.notes, 1);
    }
}
