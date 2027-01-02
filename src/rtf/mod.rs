//! 自研 RTF 排版引擎（移植自 `KT_Tools` 的 `Rtf2Pdf.V2`），用于计算 RTF 的真实页码
//! 以及按分节符 `\sect` 计算计划页码。

mod breaker;
mod emf;
mod font;
mod layout;
pub mod model;
mod parser;
mod pdf;
pub mod preview;
pub mod tuner;
pub mod writer;

pub use preview::RtfPreviewView;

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
    Ok(layout::layout_pages(&doc, &fonts).len())
}

/// 使用自研 RTF 解析、排版与 PDF 写出引擎将 RTF 转为 PDF 字节。
pub fn convert_to_pdf(rtf: &[u8]) -> Result<Vec<u8>, String> {
    let doc = parser::RtfParser::new(rtf).parse();
    let fonts = font::FontSet::load(&doc)?;
    let mut pages = layout::layout_pages(&doc, &fonts);
    breaker::append_soft_break_spaces(&mut pages, &fonts);
    Ok(pdf::write_pdf(&pages, &fonts, &doc))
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
    fn convert_to_pdf_writes_valid_pdf() {
        let rtf = br"{\rtf1\ansi\deff0{\fonttbl{\f0 Times New Roman;}}\paperw12240\paperh15840\margl1440\margr1440\margt1440\margb1440\pard\fs24 Hello RTF to PDF\par}";
        let pdf = convert_to_pdf(rtf).unwrap();
        assert!(pdf.starts_with(b"%PDF-1.7"), "missing PDF header");
        assert!(pdf.ends_with(b"%%EOF\n") || pdf.ends_with(b"%%EOF"), "missing EOF");
        let text = String::from_utf8_lossy(&pdf);
        assert!(text.contains("/Type /Catalog"));
        assert!(text.contains("/Type /Pages"));
        assert!(text.contains("/Type /Page"));
        assert!(text.contains("/Count 1"));
        assert!(text.contains("/Type /Font"));
        assert!(text.contains("/Contents"));
        assert!(text.contains("/Filter /FlateDecode"));
    }

    #[test]
    fn convert_to_pdf_handles_table_and_unicode() {
        let rtf = br"{\rtf1\ansi\deff0{\fonttbl{\f0 Times New Roman;}{\f1 SimSun;}}\paperw12240\paperh15840\margl1440\margr1440\margt1440\margb1440\trowd\cellx3000\cellx6000\pard\intbl\f1\fs24 \u20320?\u22909?\cell\pard\intbl A2\cell\row\pard After table\par}";
        let pdf = convert_to_pdf(rtf).unwrap();
        assert!(pdf.starts_with(b"%PDF-1.7"));
        let text = String::from_utf8_lossy(&pdf);
        assert!(text.contains("/Subtype /CIDFontType2") || text.contains("/Type /Font"));
        assert!(text.contains("/Count 1"));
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

    fn build_table_section_rtf(rows: usize, long_text: &str) -> String {
        let mut s = String::from(
            r"\paperw12240\paperh15840\margl720\margr720\margt720\margb720\trowd\trhdr\cellx3600\cellx7200\cellx10800\pard\intbl\fs20 Col1\cell\pard\intbl Col2\cell\pard\intbl Col3\cell\row",
        );
        for r in 0..rows {
            s.push_str(&format!(
                r"\trowd\cellx3600\cellx7200\cellx10800\pard\intbl\fs20 R{r} {long_text}\cell\pard\intbl Val{r}\cell\pard\intbl Note{r}\cell\row"
            ));
        }
        s
    }

    #[test]
    fn table_grid_override_keeps_spanning_headers_aligned() {
        let rtf = concat!(
            r"{\rtf1\ansi\deff0{\fonttbl{\f0 Times New Roman;}}",
            r"\paperw12240\paperh15840\margl720\margr720\margt720\margb720",
            // Super-header spanning col 2..3 (2880..8640)
            r"\trowd\trhdr\cellx2880\cellx8640\pard\intbl\fs20 ID\cell\pard\intbl Group\cell\row",
            r"\trowd\cellx2880\cellx5760\cellx8640\pard\intbl\fs20 001\cell\pard\intbl A\cell\pard\intbl B\cell\row",
            r"}"
        );
        let doc = parser::RtfParser::new(rtf.as_bytes()).parse();
        let fonts = font::FontSet::load(&doc).unwrap();
        let groups = tuner::extract_table_column_groups(&doc);
        assert_eq!(groups.len(), 1);
        let g = &groups[0];
        assert_eq!(g.default_widths_twips, vec![2880, 2880, 2880]);
        let ov = tuner::ColumnWidthOverrides::single(g.signature.clone(), vec![1440, 3600, 3600]);
        let pages = layout::layout_single_section(&doc, &fonts, 0, Some(&ov), 1);
        let rows = &pages[0].tables[0].rows;
        assert_eq!(rows.len(), 2);
        // Super-header cell 1 spans atomic cols 1..2 -> left matches row 1 cell 1 left, right matches row 1 cell 2 right
        assert!((rows[0].cells[1].left - rows[1].cells[1].left).abs() < 1e-6);
        assert!((rows[0].cells[1].right - rows[1].cells[2].right).abs() < 1e-6);
        assert!((rows[0].cells[0].width - 72.0).abs() < 1e-6);
        assert!((rows[0].cells[1].width - 360.0).abs() < 1e-6);
    }

    #[test]
    fn count_section_pages_matches_layout_section_exactly() {
        let mut rtf = String::from(r"{\rtf1\ansi\deff0{\fonttbl{\f0 Times New Roman;}{\f1 SimSun;}}");
        // Section 0: fits cleanly in 1 page
        rtf.push_str(&build_table_section_rtf(4, "Short text"));
        rtf.push_str(r"\pard\sect\sectd");
        // Section 1: multi-page table with repeating header and CJK text
        rtf.push_str(&build_table_section_rtf(
            85,
            "临床试验不良事件描述文本 Alpha Beta Gamma Delta",
        ));
        rtf.push('}');

        let doc = parser::RtfParser::new(rtf.as_bytes()).parse();
        let fonts = font::FontSet::load(&doc).unwrap();
        let groups = tuner::extract_table_column_groups(&doc);
        assert_eq!(groups.len(), 1);
        let narrow = tuner::resize_column_proportional(
            &groups[0].default_widths_twips,
            &groups[0].min_widths_twips,
            0,
            720,
        );
        let ov = tuner::ColumnWidthOverrides::single(groups[0].signature.clone(), narrow);

        for sec_idx in 0..doc.sections.len() {
            for opt_ov in [None, Some(&ov)] {
                let laid = layout::layout_single_section(&doc, &fonts, sec_idx, opt_ov, 1).len();
                let counted = layout::count_section_pages(
                    &doc.sections[sec_idx],
                    &fonts,
                    &doc,
                    sec_idx > 0,
                    false,
                    1,
                    opt_ov,
                );
                assert_eq!(
                    counted, laid,
                    "sec={sec_idx} override={} counted={counted} laid={laid}",
                    opt_ov.is_some()
                );
            }
        }
    }

    #[test]
    fn count_pages_parallel_detects_overflow_and_supports_cancellation() {
        let mut rtf = String::from(r"{\rtf1\ansi\deff0{\fonttbl{\f0 Times New Roman;}}");
        rtf.push_str(&build_table_section_rtf(4, "Short"));
        rtf.push_str(r"\pard\sect\sectd");
        // Section 1 fits in 1 page at 3600 twips col 0, overflows when col 0 narrows to 600 twips
        rtf.push_str(&build_table_section_rtf(
            24,
            "WordWord WordWord WordWord WordWord WordWord WordWord",
        ));
        rtf.push('}');

        let planned = count_scheduled_pages(rtf.as_bytes());
        assert_eq!(planned, 2);
        let doc = parser::RtfParser::new(rtf.as_bytes()).parse();
        let fonts = font::FontSet::load(&doc).unwrap();
        let cancel = std::sync::atomic::AtomicU64::new(1);

        let base_report = layout::count_pages_parallel(&doc, &fonts, planned, None, &cancel, 1)
            .expect("not cancelled");
        assert!(base_report.is_consistent(), "base_report={base_report:?}");

        let groups = tuner::extract_table_column_groups(&doc);
        let narrow = tuner::resize_column_proportional(
            &groups[0].default_widths_twips,
            &groups[0].min_widths_twips,
            0,
            600,
        );
        let ov = tuner::ColumnWidthOverrides::single(groups[0].signature.clone(), narrow);
        let over_report =
            layout::count_pages_parallel(&doc, &fonts, planned, Some(&ov), &cancel, 1)
                .expect("not cancelled");
        assert!(!over_report.is_consistent(), "over_report={over_report:?}");
        assert!(over_report.actual_pages > planned);
        assert!(over_report.overflow_sections.iter().any(|&(s, c)| s == 1 && c >= 2));

        // Stale generation must abort and return None.
        let cancelled =
            layout::count_pages_parallel(&doc, &fonts, planned, Some(&ov), &cancel, 999);
        assert!(cancelled.is_none());
    }

    #[test]
    fn large_2000_section_parallel_pagination_and_single_section_speed() {
        let sec_body = build_table_section_rtf(10, "Subject AE Mild Resolved");
        let mut rtf = String::with_capacity(sec_body.len() * 2000 + 256);
        rtf.push_str(r"{\rtf1\ansi\deff0{\fonttbl{\f0 Times New Roman;}}");
        for i in 0..2000 {
            if i > 0 {
                rtf.push_str(r"\pard\sect\sectd");
            }
            rtf.push_str(&sec_body);
        }
        rtf.push('}');

        let planned = count_scheduled_pages(rtf.as_bytes());
        assert_eq!(planned, 2000);
        let doc = parser::RtfParser::new(rtf.as_bytes()).parse();
        assert_eq!(doc.sections.len(), 2000);
        let fonts = font::FontSet::load(&doc).unwrap();
        let cancel = std::sync::atomic::AtomicU64::new(0);

        let t0 = std::time::Instant::now();
        let report = layout::count_pages_parallel(&doc, &fonts, planned, None, &cancel, 0)
            .expect("not cancelled");
        let elapsed = t0.elapsed();
        assert_eq!(report.planned_pages, 2000);
        assert_eq!(report.actual_pages, 2000);
        assert!(report.is_consistent());
        let t1 = std::time::Instant::now();
        let one = layout::layout_single_section(&doc, &fonts, 1000, None, 1001);
        let one_ms = t1.elapsed().as_millis();
        assert_eq!(one.len(), 1);
        assert!(
            one_ms < 500,
            "single section layout took {one_ms}ms (parallel 2000p took {elapsed:?})"
        );
    }
}
