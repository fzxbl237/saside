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

/// 将整段 SAS 日志切分为带类型标注的行，并汇总统计。
pub fn parse_log(text: &str) -> (Vec<LogLine>, LogSummary) {
    let mut lines = Vec::new();
    let mut summary = LogSummary::default();
    let mut prev_kind = LogKind::Normal;

    for raw in text.lines() {
        let cleaned = raw.trim_end_matches('\r').trim_end();
        let mut kind = classify_line(cleaned);
        if kind == LogKind::Normal
            && cleaned.starts_with(char::is_whitespace)
            && matches!(prev_kind, LogKind::Note | LogKind::Warning | LogKind::Error)
        {
            // NOTE/WARNING/ERROR 的续行沿用上一行的类型，便于整段着色。
            kind = prev_kind;
        }
        match kind {
            LogKind::Error => summary.errors += 1,
            LogKind::Warning => summary.warnings += 1,
            LogKind::Note => summary.notes += 1,
            _ => {}
        }
        prev_kind = kind;
        lines.push(LogLine {
            kind,
            text: cleaned.to_string(),
        });
    }
    (lines, summary)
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
}
