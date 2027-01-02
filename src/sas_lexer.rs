//! 共享的无状态 SAS 底层词法辅助函数（注释、字符串、标识符与内联数据跳过）。

/// 判断字节是否可作为 SAS 标识符首字符（ASCII 字母或下划线）。
#[inline]
pub fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

/// 判断字节是否可作为 SAS 标识符后续字符（ASCII 字母、数字或下划线）。
#[inline]
pub fn is_ident_cont(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// 校验字符串是否为合法 SAS 标识符。
pub fn is_valid_ident(s: &str) -> bool {
    let bytes = s.as_bytes();
    !bytes.is_empty()
        && is_ident_start(bytes[0])
        && bytes[1..].iter().copied().all(is_ident_cont)
}

/// 统计字节切片中的换行符（`\n`）数量。
#[inline]
pub fn count_newlines(bytes: &[u8]) -> usize {
    bytes.iter().filter(|&&b| b == b'\n').count()
}

/// 从 `/*` 起点跳过块注释，返回 `*/` 之后的位置（未闭合时返回 `bytes.len()`）。
pub fn skip_block_comment(bytes: &[u8], start: usize) -> usize {
    let mut i = start.saturating_add(2);
    while i + 1 < bytes.len() {
        if bytes[i] == b'*' && bytes[i + 1] == b'/' {
            return i + 2;
        }
        i += 1;
    }
    bytes.len()
}

/// 从 `start` 起跳过至首个分号（含分号）；未找到时返回 `bytes.len()`。
pub fn skip_until_semicolon(bytes: &[u8], start: usize) -> usize {
    let mut i = start;
    while i < bytes.len() {
        if bytes[i] == b';' {
            return i + 1;
        }
        i += 1;
    }
    bytes.len()
}

/// 从单引号或双引号起点跳过 SAS 字符串字面量（支持双写转义 `''` / `""`）。
pub fn skip_quoted_string(bytes: &[u8], start: usize) -> usize {
    let Some(&quote) = bytes.get(start) else {
        return bytes.len();
    };
    let mut i = start + 1;
    while i < bytes.len() {
        if bytes[i] == quote {
            if i + 1 < bytes.len() && bytes[i + 1] == quote {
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

/// 判断小写关键词是否为内联数据语句，并返回对应的行首结束符。
pub fn datalines_terminator(lower_word: &str) -> Option<&'static str> {
    match lower_word {
        "datalines" | "cards" | "lines" | "parmcards" => Some(";"),
        "datalines4" | "cards4" | "lines4" | "parmcards4" => Some(";;;;"),
        _ => None,
    }
}

/// 从 `datalines;` 分号后跳过内联数据块，返回结束行之后的位置。
pub fn skip_datalines(text: &str, after_semi: usize, terminator: &str) -> usize {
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

/// 与 `skip_datalines` 相同，但同步维护 1-based 行号（并在结束行仍有后续语句时停在结束符后）。
pub fn skip_datalines_with_lines(
    text: &str,
    mut i: usize,
    term: &str,
    line: &mut usize,
) -> usize {
    let bytes = text.as_bytes();
    let len = bytes.len();
    // 跳过 `datalines;` 所在行剩余内容
    while i < len {
        if bytes[i] == b'\n' {
            *line += 1;
            i += 1;
            break;
        }
        i += 1;
    }
    while i < len {
        let line_start = i;
        while i < len && bytes[i] != b'\n' {
            i += 1;
        }
        let raw_line = &text[line_start..i];
        let trimmed = raw_line.trim_start();
        if trimmed.starts_with(term) {
            let lead = raw_line.len() - trimmed.len();
            let after_term = line_start + lead + term.len();
            if i < len && bytes[i] == b'\n' {
                *line += 1;
                return i + 1;
            }
            return after_term.min(len);
        }
        if i < len && bytes[i] == b'\n' {
            *line += 1;
            i += 1;
        }
    }
    len
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skips_comments_and_escaped_quotes_safely() {
        let bc = b"/* a * b */ next";
        assert_eq!(&bc[skip_block_comment(bc, 0)..], b" next");
        assert_eq!(skip_block_comment(b"/* unclosed", 0), 11);

        let sq = b"'it''s ok' rest";
        assert_eq!(&sq[skip_quoted_string(sq, 0)..], b" rest");
        let dq = b"\"say \"\"hi\"\"\" rest";
        assert_eq!(&dq[skip_quoted_string(dq, 0)..], b" rest");
        assert_eq!(skip_quoted_string(b"'unclosed", 0), 9);

        assert_eq!(&b"comment;after"[skip_until_semicolon(b"comment;after", 0)..], b"after");
        assert_eq!(skip_until_semicolon(b"no semi", 0), 7);
    }

    #[test]
    fn skips_datalines_and_tracks_line_numbers() {
        let src = "datalines;\nrow1\nrow2\n;\ndata a; run;\n";
        let after_semi = src.find(';').unwrap() + 1;
        let end = skip_datalines(src, after_semi, datalines_terminator("datalines").unwrap());
        assert_eq!(&src[end..], "data a; run;\n");

        let mut line = 1usize;
        let end2 = skip_datalines_with_lines(src, after_semi, ";", &mut line);
        assert_eq!(&src[end2..], "data a; run;\n");
        assert_eq!(line, 5);

        let src4 = "cards4;\nfoo;\n;;;;\nafter\n";
        let after4 = src4.find(';').unwrap() + 1;
        let mut line4 = 1usize;
        let end4 = skip_datalines_with_lines(
            src4,
            after4,
            datalines_terminator("cards4").unwrap(),
            &mut line4,
        );
        assert_eq!(&src4[end4..], "after\n");
        assert_eq!(line4, 4);
    }

    #[test]
    fn validates_sas_identifiers() {
        assert!(is_valid_ident("DM"));
        assert!(is_valid_ident("_tmp_1"));
        assert!(!is_valid_ident(""));
        assert!(!is_valid_ident("1abc"));
        assert!(!is_valid_ident("a.b"));
    }
}
