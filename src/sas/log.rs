//! SAS 日志分类：为日志面板着色并统计错误/警告数量。

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogKind {
    Normal,
    Statement,
    Note,
    Warning,
    Error,
    Separator,
}

#[derive(Clone, Debug)]
pub struct LogLine {
    pub kind: LogKind,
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
    if trimmed.starts_with("错误:") || trimmed.starts_with("错误：") {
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

/// 支持流式分块解析 SAS 日志，逐行输出并维护跨块续行状态与统计信息。
#[derive(Clone, Debug)]
pub struct LogStreamParser {
    pending: String,
    prev_kind: LogKind,
    summary: LogSummary,
}

impl Default for LogStreamParser {
    fn default() -> Self {
        Self::new()
    }
}

impl LogStreamParser {
    pub fn new() -> Self {
        Self {
            pending: String::new(),
            prev_kind: LogKind::Normal,
            summary: LogSummary::default(),
        }
    }

    pub fn summary(&self) -> LogSummary {
        self.summary
    }

    fn parse_line(&mut self, raw: &str) -> LogLine {
        let cleaned = raw.trim_end_matches('\r').trim_end();
        let mut kind = classify_line(cleaned);
        if kind == LogKind::Normal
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
        LogLine {
            kind,
            text: cleaned.to_string(),
        }
    }

    /// 推入一块日志文本，返回所有已遇到 `\n` 结尾的完整行，剩余半行留待后续块或 `finish()` 处理。
    pub fn push_chunk(&mut self, chunk: &str) -> Vec<LogLine> {
        self.pending.push_str(chunk);
        let mut lines = Vec::new();
        let mut start = 0;
        while let Some(rel) = self.pending[start..].find('\n') {
            let end = start + rel;
            let raw = self.pending[start..end].to_string();
            lines.push(self.parse_line(&raw));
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
        vec![self.parse_line(&raw)]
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
    fn export_log_has_utf8_bom_and_crlf() {
        let lines = vec![
            LogLine {
                kind: LogKind::Note,
                text: "NOTE: 中文日志".to_string(),
            },
            LogLine {
                kind: LogKind::Normal,
                text: String::new(),
            },
            LogLine {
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
}
