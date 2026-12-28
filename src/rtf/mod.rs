//! 自研 RTF 排版引擎（移植自 `KT_Tools` 的 `Rtf2Pdf.V2`），用于计算 RTF 的真实页码
//! 以及按分节符 `\sect` 计算计划页码。

mod breaker;
mod font;
mod layout;
mod model;
mod parser;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RtfPageCount {
    pub actual: usize,
    pub planned: usize,
}

/// 按分节符统计 RTF 计划页码（参考 `KT_Tools.Services.RtfPageCounter`）：
/// 起始为第 1 页，每遇到一个非连续分节符 `\sect` 加 1；显式 `\page` 属于超页，不计入计划页码。
/// 兼容 `\pard\sect\sectd`、`\pard\r\n\sect\sectd` 与 `\pard\sect\linex0\endnhere`。
pub fn count_scheduled_pages(rtf: &[u8]) -> usize {
    let mut pages = 1usize;
    let mut depth = 0i32;
    let mut skip_depth = -1i32;
    let mut continuous_section = false;
    let mut i = 0usize;

    while i < rtf.len() {
        let b = rtf[i];
        if b == b'{' {
            depth += 1;
            i += 1;
            continue;
        }
        if b == b'}' {
            if skip_depth == depth {
                skip_depth = -1;
            }
            depth -= 1;
            i += 1;
            continue;
        }
        if skip_depth >= 0 {
            i += 1;
            continue;
        }
        if b != b'\\' {
            i += 1;
            continue;
        }
        if i + 1 >= rtf.len() {
            break;
        }
        let c = rtf[i + 1];
        if matches!(c, b'\\' | b'{' | b'}') {
            i += 2;
            continue;
        }
        if c == b'\'' {
            i += 4;
            continue;
        }
        if c == b'*' {
            skip_depth = depth;
            i += 2;
            continue;
        }
        if !c.is_ascii_alphabetic() {
            i += 2;
            continue;
        }

        let mut word_end = i + 1;
        while word_end < rtf.len() && rtf[word_end].is_ascii_alphabetic() {
            word_end += 1;
        }
        let word = &rtf[i + 1..word_end];
        let mut k = word_end;
        let mut negative = false;
        if k < rtf.len() && rtf[k] == b'-' {
            negative = true;
            k += 1;
        }
        let mut number = 0usize;
        let mut has_number = false;
        while k < rtf.len() && rtf[k].is_ascii_digit() {
            number = number
                .saturating_mul(10)
                .saturating_add((rtf[k] - b'0') as usize);
            has_number = true;
            k += 1;
        }
        if k < rtf.len() && rtf[k] == b' ' {
            k += 1;
        }
        i = k;

        match word {
            b"sect" => {
                if !continuous_section {
                    pages += 1;
                }
                continuous_section = false;
            }
            b"sbknone" | b"sbkcol" => {
                continuous_section = true;
            }
            b"sbkpage" | b"sbkeven" | b"sbkodd" => {
                continuous_section = false;
            }
            b"bin" => {
                if has_number && !negative && i <= rtf.len() {
                    i += number.min(rtf.len() - i);
                }
            }
            _ => {}
        }
    }

    pages
}

/// 使用移植的自研排版引擎计算 RTF 的真实页码。
pub fn count_actual_pages(rtf: &[u8]) -> Result<usize, String> {
    let doc = parser::RtfParser::new(rtf).parse();
    let fonts = font::FontSet::load(&doc)?;
    Ok(layout::layout_page_count(&doc, &fonts))
}

/// 同时计算 RTF 的真实页码与计划页码。
pub fn analyze_rtf_pages(rtf: &[u8]) -> Result<RtfPageCount, String> {
    let planned = count_scheduled_pages(rtf);
    let actual = count_actual_pages(rtf)?;
    Ok(RtfPageCount { actual, planned })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scheduled_pages_counts_non_continuous_sections_only() {
        let single = br"{\rtf1\ansi {\pard hello\par}}";
        assert_eq!(count_scheduled_pages(single), 1);

        let two_tfl = br"{\rtf1\ansi {\pard p1\par}\pard\sect\sectd{\pard p2\par}}";
        assert_eq!(count_scheduled_pages(two_tfl), 2);

        let two_sas = br"{\rtf1\ansi {\pard p1\par}\pard\r\n\sect\sectd\linex0{\pard p2\par}}";
        assert_eq!(count_scheduled_pages(two_sas), 2);

        // \page is overflow, not a planned page.
        let with_page_overflow = br"{\rtf1\ansi {\pard p1\page p2\par}}";
        assert_eq!(count_scheduled_pages(with_page_overflow), 1);

        // \sbknone makes the following \sect continuous (no page break).
        let continuous = br"{\rtf1\ansi {\pard a\par}\sbknone\sect\sbkpage{\pard b\par}\sect{\pard c\par}}";
        assert_eq!(count_scheduled_pages(continuous), 2);

        // Ignorable destination \* should not count.
        let ignored = br"{\rtf1\ansi {\*\foo \sect}{\pard only one\par}}";
        assert_eq!(count_scheduled_pages(ignored), 1);
    }

    #[test]
    fn actual_pages_matches_single_and_overflow_documents() {
        let two_sect = br"{\rtf1\ansi\deff0{\fonttbl{\f0 Times New Roman;}}\paperw12240\paperh15840\margl1440\margr1440\margt1440\margb1440\pard\fs24 Page 1\par\pard\sect\sectd\paperw12240\paperh15840\margl1440\margr1440\margt1440\margb1440\pard\fs24 Page 2\par}";
        let res = analyze_rtf_pages(two_sect).unwrap();
        assert_eq!(res, RtfPageCount { actual: 2, planned: 2 });

        let mut overflow = String::from(
            r"{\rtf1\ansi\deff0{\fonttbl{\f0 Times New Roman;}}\paperw12240\paperh15840\margl1440\margr1440\margt1440\margb1440",
        );
        for i in 0..100 {
            overflow.push_str(&format!(r"\pard\fs24 Line {i}\par"));
        }
        overflow.push('}');
        let res_over = analyze_rtf_pages(overflow.as_bytes()).unwrap();
        assert_eq!(res_over.planned, 1);
        assert!(res_over.actual >= 2, "expected overflow >= 2 pages, got {res_over:?}");
    }
}
