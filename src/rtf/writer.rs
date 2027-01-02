//! 通用 ODS TAGSETS.RTF 风格（横向三线表）生成器。
//!
//! 直接复用自研 RTF 排版引擎（`parser` / `font` / `layout`）精确测量表头、脚注与每一行
//! （含真实 TrueType 自动折行）的实际高度，在保证 `actual_pages == planned_pages` 且零超页的前提下，
//! 尽可能在每一页排入最多的内容行。

use std::sync::atomic::AtomicU64;

use super::font::FontSet;
use super::layout::{count_pages_parallel, measure_band_height, measure_table_row_heights};
use super::model::{HAlign, RtfBlock};
use super::parser::RtfParser;

/// 横向纸张预设。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PaperSize {
    #[default]
    A4Landscape,
    LetterLandscape,
}

impl PaperSize {
    pub const ALL: [Self; 2] = [Self::A4Landscape, Self::LetterLandscape];

    pub fn index(self) -> usize {
        match self {
            Self::A4Landscape => 0,
            Self::LetterLandscape => 1,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::A4Landscape => "A4 横向",
            Self::LetterLandscape => "Letter 横向",
        }
    }

    /// 返回 `(paper_w, paper_h)`（单位：twips，1 inch = 1440 twips）。
    pub fn paper_wh_twips(self) -> (i32, i32) {
        match self {
            Self::A4Landscape => (16838, 11906),     // 297mm × 210mm
            Self::LetterLandscape => (15840, 12240), // 11in × 8.5in
        }
    }
}

/// 页边距与单元格内边距预设。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MarginPreset {
    #[default]
    Compact,
    Standard,
    Wide,
}

impl MarginPreset {
    pub const ALL: [Self; 3] = [Self::Compact, Self::Standard, Self::Wide];

    pub fn index(self) -> usize {
        match self {
            Self::Compact => 0,
            Self::Standard => 1,
            Self::Wide => 2,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Compact => "紧凑",
            Self::Standard => "标准",
            Self::Wide => "宽松",
        }
    }

    /// 返回 `(marg_l, marg_r, min_marg_t, min_marg_b, header_y, footer_y, cell_pad_v, cell_pad_h)`（twips）。
    pub fn metrics_twips(self) -> (i32, i32, i32, i32, i32, i32, i32, i32) {
        match self {
            Self::Compact => (576, 576, 504, 504, 288, 288, 20, 48),
            Self::Standard => (720, 720, 720, 720, 360, 360, 30, 60),
            Self::Wide => (1080, 1080, 900, 900, 432, 432, 40, 72),
        }
    }
}

/// 中西文字体搭配预设。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FontPair {
    #[default]
    TimesSimSun,
    ArialYaHei,
    CourierSimSun,
}

impl FontPair {
    pub const ALL: [Self; 3] = [Self::TimesSimSun, Self::ArialYaHei, Self::CourierSimSun];

    pub fn index(self) -> usize {
        match self {
            Self::TimesSimSun => 0,
            Self::ArialYaHei => 1,
            Self::CourierSimSun => 2,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::TimesSimSun => "Times+宋体",
            Self::ArialYaHei => "Arial+雅黑",
            Self::CourierSimSun => "Courier+宋体",
        }
    }

    pub fn latin_cjk_names(self) -> (&'static str, &'static str) {
        match self {
            Self::TimesSimSun => ("Times New Roman", "SimSun"),
            Self::ArialYaHei => ("Arial", "Microsoft YaHei"),
            Self::CourierSimSun => ("Courier New", "SimSun"),
        }
    }
}

/// RTF 三线表排版样式。
#[derive(Clone, Debug)]
pub struct RtfTableStyle {
    pub paper: PaperSize,
    pub margins: MarginPreset,
    pub font_pair: FontPair,
    pub body_font_pt: f64,
    pub title_font_pt: f64,
    pub footnote_font_pt: f64,
    pub prevent_orphan_group: bool,
    pub repeat_continued_group: bool,
    pub continued_suffix: String,
}

impl Default for RtfTableStyle {
    fn default() -> Self {
        Self {
            paper: PaperSize::A4Landscape,
            margins: MarginPreset::Compact,
            font_pair: FontPair::TimesSimSun,
            body_font_pt: 8.5,
            title_font_pt: 9.5,
            footnote_font_pt: 7.5,
            prevent_orphan_group: true,
            repeat_continued_group: true,
            continued_suffix: " (续)".to_string(),
        }
    }
}

/// 表头列定义。
#[derive(Clone, Debug)]
pub struct RtfTableColumn {
    pub header_lines: Vec<String>,
    pub width_twips: i32,
    pub align: HAlign,
}

/// 正文数据行定义。
#[derive(Clone, Debug)]
pub struct RtfTableRowSpec {
    pub cells: Vec<String>,
    pub bold: bool,
    pub col0_indent_twips: i32,
    pub space_before_twips: i32,
    pub is_group_header: bool,
    pub group_label: Option<String>,
}

/// 跨列合并的二级表头单元格（用于 Shift Table 等上层分组表头）。
#[derive(Clone, Debug)]
pub struct RtfSuperHeaderCell {
    pub span: usize,
    pub text: String,
    pub align: HAlign,
    pub bottom_rule: bool,
}

/// 待排版的 ODS TAGSETS.RTF 文档描述。
#[derive(Clone, Debug)]
pub struct OdsRtfTableDoc {
    pub header_left: String,
    pub page_prefix: String,
    pub page_sep: String,
    pub page_suffix: String,
    pub titles: Vec<String>,
    pub footnotes: Vec<String>,
    pub footer_left: String,
    pub footer_right: String,
    pub super_headers: Vec<RtfSuperHeaderCell>,
    pub columns: Vec<RtfTableColumn>,
    pub rows: Vec<RtfTableRowSpec>,
    pub style: RtfTableStyle,
}

/// 排版并验证完成后的 RTF 输出结果。
#[derive(Clone, Debug)]
pub struct GeneratedRtfTable {
    pub bytes: Vec<u8>,
    pub planned_pages: usize,
    pub actual_pages: usize,
    pub rows_per_page: Vec<usize>,
}

/// 返回给定纸张与边距预设下的可用正文宽度（twips）。
pub fn content_width_twips(paper: PaperSize, margins: MarginPreset) -> i32 {
    let (paper_w, _) = paper.paper_wh_twips();
    let (marg_l, marg_r, ..) = margins.metrics_twips();
    (paper_w - marg_l - marg_r).max(2400)
}

#[inline]
fn pt_to_half_pt(pt: f64) -> i32 {
    (pt.clamp(4.0, 72.0) * 2.0).round() as i32
}

#[inline]
fn ceil_twips(pt: f64) -> i32 {
    (pt.max(0.0) * 20.0).ceil() as i32
}

fn align_ctrl(align: HAlign) -> &'static str {
    match align {
        HAlign::Left => r"\ql",
        HAlign::Center => r"\qc",
        HAlign::Right => r"\qr",
        HAlign::Justify => r"\qj",
    }
}

/// 将任意 Unicode 字符串编码为中西文双字体 RTF 片段：
/// - `<= 0xFF`（ASCII / Latin）走 `\f0`
/// - 非 Latin（CJK 等）走 `\f1`
/// - 非 ASCII 字符使用 UTF-16 `\uN?`（配合 RTF 头 `\uc1`）
/// - `\n` 转为 `\line `
fn push_bilingual_text(out: &mut String, text: &str, font_size_hp: i32, bold: bool) {
    let mut cur_font: Option<u8> = None;
    let b_on = if bold { r"\b" } else { r"\b0" };
    for ch in text.chars() {
        if ch == '\r' {
            continue;
        }
        if ch == '\n' {
            out.push_str(r"\line ");
            continue;
        }
        let target_font = if (ch as u32) <= 0xFF { 0u8 } else { 1u8 };
        if cur_font != Some(target_font) {
            out.push_str(&format!(r"\f{target_font}\fs{font_size_hp}{b_on} "));
            cur_font = Some(target_font);
        }
        match ch {
            '\\' => out.push_str(r"\\"),
            '{' => out.push_str(r"\{"),
            '}' => out.push_str(r"\}"),
            c if c.is_ascii() => out.push(c),
            c => {
                let mut utf16 = [0u16; 2];
                for unit in c.encode_utf16(&mut utf16) {
                    let signed = *unit as i16;
                    out.push_str(&format!(r"\u{signed}?"));
                }
            }
        }
    }
    if cur_font.is_none() {
        out.push_str(&format!(r"\f0\fs{font_size_hp}{b_on} "));
    }
}

fn push_header_prefix(out: &mut String, style: &RtfTableStyle) {
    let (latin, cjk) = style.font_pair.latin_cjk_names();
    let def_hp = pt_to_half_pt(style.body_font_pt);
    out.push_str(&format!(
        r"{{\rtf1\ansi\ansicpg936\uc1\deff0{{\fonttbl{{\f0\froman\fcharset0 {latin};}}{{\f1\fnil\fcharset134 {cjk};}}}}{{\colortbl;\red0\green0\blue0;}}\fs{def_hp}"
    ));
}

fn push_page_setup(
    out: &mut String,
    paper_w: i32,
    paper_h: i32,
    marg_l: i32,
    marg_r: i32,
    marg_t: i32,
    marg_b: i32,
    header_y: i32,
    footer_y: i32,
    is_continuation_section: bool,
) {
    if is_continuation_section {
        out.push_str(&format!(
            r"\pard\sect\sectd\lndscpsxn\pgwsxn{paper_w}\pghsxn{paper_h}\marglsxn{marg_l}\margrsxn{marg_r}\margtsxn{marg_t}\margbsxn{marg_b}\headery{header_y}\footery{footer_y}"
        ));
    } else {
        out.push_str(&format!(
            r"\landscape\paperw{paper_w}\paperh{paper_h}\margl{marg_l}\margr{marg_r}\margt{marg_t}\margb{marg_b}\headery{header_y}\footery{footer_y}\lndscpsxn\pgwsxn{paper_w}\pghsxn{paper_h}\marglsxn{marg_l}\margrsxn{marg_r}\margtsxn{marg_t}\margbsxn{marg_b}"
        ));
    }
}

fn push_borderless_two_col_row(
    out: &mut String,
    content_w: i32,
    left_text: &str,
    right_parts: impl FnOnce(&mut String),
    font_size_hp: i32,
    space_after_twips: i32,
) {
    let left_w = (content_w * 72 / 100).max(1200).min(content_w - 600);
    let right_x = content_w;
    out.push_str(&format!(
        r"\trowd\trgaph0\trleft0\clpadt0\clpadft3\clpadb0\clpadfb3\clpadl0\clpadfl3\clpadr0\clpadfr3\cellx{left_w}\clpadt0\clpadft3\clpadb0\clpadfb3\clpadl0\clpadfl3\clpadr0\clpadfr3\cellx{right_x}"
    ));
    out.push_str(&format!(r"\pard\intbl\ql\sb0\sa{space_after_twips}"));
    push_bilingual_text(out, left_text, font_size_hp, false);
    out.push_str(r"\cell");
    out.push_str(&format!(r"\pard\intbl\qr\sb0\sa{space_after_twips}"));
    right_parts(out);
    out.push_str(r"\cell\row");
}

fn push_header_group(
    out: &mut String,
    doc: &OdsRtfTableDoc,
    content_w: i32,
    total_pages_label: &str,
) {
    let meta_hp = pt_to_half_pt(doc.style.footnote_font_pt);
    let title_hp = pt_to_half_pt(doc.style.title_font_pt);
    out.push_str(r"{\header");
    let prefix = &doc.page_prefix;
    let sep = &doc.page_sep;
    let suffix = &doc.page_suffix;
    let show_page_bar = !doc.header_left.trim().is_empty()
        || !prefix.is_empty()
        || !total_pages_label.is_empty();
    if show_page_bar {
        push_borderless_two_col_row(
            out,
            content_w,
            doc.header_left.trim(),
            |o| {
                push_bilingual_text(o, prefix, meta_hp, false);
                o.push_str(&format!(r"\f0\fs{meta_hp}\b0 \chpgn "));
                push_bilingual_text(o, sep, meta_hp, false);
                push_bilingual_text(o, total_pages_label, meta_hp, false);
                push_bilingual_text(o, suffix, meta_hp, false);
            },
            meta_hp,
            40,
        );
    }
    let non_empty_titles: Vec<&str> = doc
        .titles
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    for (idx, title) in non_empty_titles.iter().enumerate() {
        let sa = if idx + 1 == non_empty_titles.len() { 80 } else { 24 };
        out.push_str(&format!(r"\pard\plain\qc\sb0\sa{sa}"));
        push_bilingual_text(out, title, title_hp, idx == 0);
        out.push_str(r"\par");
    }
    out.push('}');
}

fn push_footer_group(out: &mut String, doc: &OdsRtfTableDoc, content_w: i32) {
    let fn_hp = pt_to_half_pt(doc.style.footnote_font_pt);
    out.push_str(r"{\footer");
    let non_empty_fns: Vec<&str> = doc
        .footnotes
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    for (idx, note) in non_empty_fns.iter().enumerate() {
        let sa = if idx + 1 == non_empty_fns.len() { 36 } else { 18 };
        out.push_str(&format!(r"\pard\plain\ql\sb0\sa{sa}"));
        push_bilingual_text(out, note, fn_hp, false);
        out.push_str(r"\par");
    }
    if !doc.footer_left.trim().is_empty() || !doc.footer_right.trim().is_empty() {
        push_borderless_two_col_row(
            out,
            content_w,
            doc.footer_left.trim(),
            |o| {
                push_bilingual_text(o, doc.footer_right.trim(), fn_hp, false);
            },
            fn_hp,
            0,
        );
    }
    out.push('}');
}

fn push_cell_defs(
    out: &mut String,
    columns: &[RtfTableColumn],
    pad_v: i32,
    pad_h: i32,
    top_rule: bool,
    bottom_rule: bool,
    is_header: bool,
) {
    out.push_str(&format!(r"\trowd\trgaph{pad_v}\trleft0\trkeep"));
    if is_header {
        out.push_str(r"\trhdr");
    }
    let mut right = 0i32;
    for col in columns {
        right = right.saturating_add(col.width_twips.max(240));
        out.push_str(r"\clvertalb");
        if top_rule {
            out.push_str(r"\clbrdrt\brdrs\brdrw15\brdrcf1");
        }
        if bottom_rule {
            out.push_str(r"\clbrdrb\brdrs\brdrw15\brdrcf1");
        }
        out.push_str(&format!(
            r"\clpadt{pad_v}\clpadft3\clpadb{pad_v}\clpadfb3\clpadl{pad_h}\clpadfl3\clpadr{pad_h}\clpadfr3\cellx{right}"
        ));
    }
}

fn push_col_header_row(
    out: &mut String,
    columns: &[RtfTableColumn],
    body_hp: i32,
    pad_v: i32,
    pad_h: i32,
    top_rule: bool,
) {
    push_cell_defs(out, columns, pad_v, pad_h, top_rule, true, true);
    for col in columns {
        let align = align_ctrl(col.align);
        out.push_str(&format!(r"\pard\intbl{align}\sb0\sa0"));
        let joined = col.header_lines.join("\n");
        push_bilingual_text(out, &joined, body_hp, true);
        out.push_str(r"\cell");
    }
    out.push_str(r"\row");
}

fn push_header_rows(
    out: &mut String,
    doc: &OdsRtfTableDoc,
    body_hp: i32,
    pad_v: i32,
    pad_h: i32,
) {
    if doc.super_headers.is_empty() {
        push_col_header_row(out, &doc.columns, body_hp, pad_v, pad_h, true);
        return;
    }

    let total_cols = doc.columns.len();
    let mut resolved: Vec<(&RtfSuperHeaderCell, i32)> = Vec::with_capacity(doc.super_headers.len());
    let mut col_cursor = 0usize;
    let mut right = 0i32;
    let super_len = doc.super_headers.len();
    for (idx, sh) in doc.super_headers.iter().enumerate() {
        if col_cursor >= total_cols {
            break;
        }
        let span = if idx + 1 == super_len {
            total_cols - col_cursor
        } else {
            sh.span.max(1).min(total_cols - col_cursor)
        };
        let mut span_w = 0i32;
        for c in &doc.columns[col_cursor..col_cursor + span] {
            span_w = span_w.saturating_add(c.width_twips.max(240));
        }
        right = right.saturating_add(span_w);
        resolved.push((sh, right));
        col_cursor += span;
    }

    out.push_str(&format!(r"\trowd\trgaph{pad_v}\trleft0\trkeep\trhdr"));
    for &(sh, cell_right) in &resolved {
        out.push_str(r"\clvertalb\clbrdrt\brdrs\brdrw15\brdrcf1");
        if sh.bottom_rule {
            out.push_str(r"\clbrdrb\brdrs\brdrw15\brdrcf1");
        }
        out.push_str(&format!(
            r"\clpadt{pad_v}\clpadft3\clpadb{pad_v}\clpadfb3\clpadl{pad_h}\clpadfl3\clpadr{pad_h}\clpadfr3\cellx{cell_right}"
        ));
    }
    for &(sh, _) in &resolved {
        let align = align_ctrl(sh.align);
        out.push_str(&format!(r"\pard\intbl{align}\sb0\sa0"));
        push_bilingual_text(out, &sh.text, body_hp, true);
        out.push_str(r"\cell");
    }
    out.push_str(r"\row");

    push_col_header_row(out, &doc.columns, body_hp, pad_v, pad_h, false);
}

fn push_body_row(
    out: &mut String,
    columns: &[RtfTableColumn],
    row: &RtfTableRowSpec,
    body_hp: i32,
    pad_v: i32,
    pad_h: i32,
    bottom_rule: bool,
) {
    push_cell_defs(out, columns, pad_v, pad_h, false, bottom_rule, false);
    for (ci, col) in columns.iter().enumerate() {
        let align = align_ctrl(col.align);
        let li = if ci == 0 { row.col0_indent_twips.max(0) } else { 0 };
        let sb = row.space_before_twips.max(0);
        out.push_str(&format!(r"\pard\intbl{align}\li{li}\sb{sb}\sa0"));
        let text = row.cells.get(ci).map(String::as_str).unwrap_or("");
        push_bilingual_text(out, text, body_hp, row.bold);
        out.push_str(r"\cell");
    }
    out.push_str(r"\row");
}

fn make_continuation_row(col_count: usize, group_label: &str, suffix: &str) -> RtfTableRowSpec {
    let mut cells = vec![String::new(); col_count];
    if !cells.is_empty() {
        cells[0] = format!("{group_label}{suffix}");
    }
    RtfTableRowSpec {
        cells,
        bold: true,
        col0_indent_twips: 0,
        space_before_twips: 10,
        is_group_header: true,
        group_label: Some(group_label.to_string()),
    }
}

#[derive(Clone, Debug)]
enum PageEntry {
    Row(usize),
    Continuation(String),
}

fn pack_pages(
    doc: &OdsRtfTableDoc,
    col_header_h: f64,
    normal_h: &[f64],
    bottom_h: &[f64],
    cont_normal_h: &[Option<f64>],
    cont_bottom_h: &[Option<f64>],
    budget_pt: f64,
) -> Vec<Vec<PageEntry>> {
    let n = doc.rows.len();
    if n == 0 {
        return vec![Vec::new()];
    }

    let mut pages: Vec<Vec<PageEntry>> = Vec::new();
    let mut cur_page: Vec<PageEntry> = Vec::new();
    let mut used_h = col_header_h;
    let mut active_group: Option<(usize, String)> = None;

    let flush_page = |pages: &mut Vec<Vec<PageEntry>>,
                      cur_page: &mut Vec<PageEntry>,
                      used_h: &mut f64,
                      active_group: &Option<(usize, String)>| {
        pages.push(std::mem::take(cur_page));
        *used_h = col_header_h;
        if doc.style.repeat_continued_group
            && let Some((g_idx, label)) = active_group
        {
            cur_page.push(PageEntry::Continuation(label.clone()));
            *used_h += cont_normal_h[*g_idx].unwrap_or(0.0);
        }
    };

    for i in 0..n {
        let row = &doc.rows[i];
        let has_real_row = cur_page.iter().any(|e| matches!(e, PageEntry::Row(_)));

        // 防孤行：分组标题行必须至少和下一条明细行留在同一页。
        if has_real_row
            && doc.style.prevent_orphan_group
            && row.is_group_header
            && i + 1 < n
            && !doc.rows[i + 1].is_group_header
        {
            let pair_h = normal_h[i] + bottom_h[i + 1];
            if used_h + pair_h > budget_pt {
                flush_page(&mut pages, &mut cur_page, &mut used_h, &active_group);
            }
        } else if has_real_row && used_h + bottom_h[i] > budget_pt {
            flush_page(&mut pages, &mut cur_page, &mut used_h, &active_group);
        }

        // 若续写页刚插入了分组续写标题，检查当前行是否仍能放得下；若极端超长则确保该页至少有该行。
        if cur_page.len() == 1
            && matches!(cur_page[0], PageEntry::Continuation(_))
            && used_h + bottom_h[i] > budget_pt
        {
            // 续写行高度本身超过剩余空间时仍与首行绑定（由后续校验预算兜底）。
            if let Some((g_idx, _)) = &active_group {
                let _ = cont_bottom_h[*g_idx];
            }
        }

        cur_page.push(PageEntry::Row(i));
        used_h += normal_h[i];

        if row.is_group_header {
            active_group = row
                .group_label
                .as_ref()
                .filter(|s| !s.is_empty())
                .map(|s| (i, s.clone()));
        }

        let next_starts_new_group = i + 1 >= n || doc.rows[i + 1].is_group_header;
        if next_starts_new_group {
            active_group = None;
        }
    }

    if !cur_page.is_empty() {
        pages.push(cur_page);
    }
    pages
}

fn emit_final_rtf(
    doc: &OdsRtfTableDoc,
    pages: &[Vec<PageEntry>],
    paper_w: i32,
    paper_h: i32,
    marg_l: i32,
    marg_r: i32,
    marg_t: i32,
    marg_b: i32,
    header_y: i32,
    footer_y: i32,
    pad_v: i32,
    pad_h: i32,
) -> Vec<u8> {
    let content_w = (paper_w - marg_l - marg_r).max(2400);
    let body_hp = pt_to_half_pt(doc.style.body_font_pt);
    let total_pages_str = pages.len().max(1).to_string();

    let mut out = String::with_capacity(pages.len().saturating_mul(4096).max(4096));
    push_header_prefix(&mut out, &doc.style);
    push_page_setup(
        &mut out, paper_w, paper_h, marg_l, marg_r, marg_t, marg_b, header_y, footer_y, false,
    );
    push_header_group(&mut out, doc, content_w, &total_pages_str);
    push_footer_group(&mut out, doc, content_w);

    for (p_idx, entries) in pages.iter().enumerate() {
        if p_idx > 0 {
            // 不在 \row 后插入多余空 \pard，避免排版引擎在续页顶部注入额外空行。
            push_page_setup(
                &mut out, paper_w, paper_h, marg_l, marg_r, marg_t, marg_b, header_y, footer_y,
                true,
            );
        }
        push_header_rows(&mut out, doc, body_hp, pad_v, pad_h);
        if entries.is_empty() {
            let empty_row = RtfTableRowSpec {
                cells: vec![String::new(); doc.columns.len()],
                bold: false,
                col0_indent_twips: 0,
                space_before_twips: 0,
                is_group_header: false,
                group_label: None,
            };
            push_body_row(&mut out, &doc.columns, &empty_row, body_hp, pad_v, pad_h, true);
        } else {
            for (ei, entry) in entries.iter().enumerate() {
                let is_last = ei + 1 == entries.len();
                match entry {
                    PageEntry::Row(row_idx) => {
                        push_body_row(
                            &mut out,
                            &doc.columns,
                            &doc.rows[*row_idx],
                            body_hp,
                            pad_v,
                            pad_h,
                            is_last,
                        );
                    }
                    PageEntry::Continuation(label) => {
                        let cont = make_continuation_row(
                            doc.columns.len(),
                            label,
                            &doc.style.continued_suffix,
                        );
                        push_body_row(&mut out, &doc.columns, &cont, body_hp, pad_v, pad_h, is_last);
                    }
                }
            }
        }
    }

    out.push('}');
    out.into_bytes()
}

/// 利用自研 RTF 排版引擎精确测量并生成横向 ODS TAGSETS.RTF 三线表。
pub fn generate_ods_rtf_table(doc: &OdsRtfTableDoc) -> Result<GeneratedRtfTable, String> {
    if doc.columns.is_empty() {
        return Err("表格至少需要 1 列".into());
    }

    let (paper_w, paper_h) = doc.style.paper.paper_wh_twips();
    let (marg_l, marg_r, min_marg_t, min_marg_b, header_y, footer_y, pad_v, pad_h) =
        doc.style.margins.metrics_twips();
    let content_w = (paper_w - marg_l - marg_r).max(2400);
    let body_hp = pt_to_half_pt(doc.style.body_font_pt);

    // 1. 探测页眉与页脚实际高度（页码总页数用保守的 "999" 预估）。
    let mut band_probe = String::with_capacity(2048);
    push_header_prefix(&mut band_probe, &doc.style);
    push_page_setup(
        &mut band_probe,
        paper_w,
        paper_h,
        marg_l,
        marg_r,
        min_marg_t,
        min_marg_b,
        header_y,
        footer_y,
        false,
    );
    push_header_group(&mut band_probe, doc, content_w, "999");
    push_footer_group(&mut band_probe, doc, content_w);
    band_probe.push_str(r"\pard\par}");

    let probe_band_doc = RtfParser::new(band_probe.as_bytes()).parse();
    let fonts = FontSet::load(&probe_band_doc)?;
    let probe_sec = probe_band_doc
        .sections
        .first()
        .ok_or("RTF 探测文档缺少分节")?;
    let header_h_pt = measure_band_height(
        &probe_sec.header,
        &fonts,
        &probe_sec.setup,
        1,
    );
    let footer_h_pt = measure_band_height(
        &probe_sec.footer,
        &fonts,
        &probe_sec.setup,
        1,
    );

    let marg_t = min_marg_t.max(header_y + ceil_twips(header_h_pt) + 80);
    let marg_b = min_marg_b.max(footer_y + ceil_twips(footer_h_pt) + 80);
    let base_body_budget_pt = (paper_h - marg_t - marg_b) as f64 / 20.0 - 1.5;
    if base_body_budget_pt <= 24.0 {
        return Err("标题或脚注过高，导致正文可用高度不足，请精简标题/脚注或调整边距".into());
    }

    // 2. 构建行高探测表，精确测量表头行、每行普通/底线版本以及分组续写行高度。
    let mut row_probe = String::with_capacity(doc.rows.len().saturating_mul(256).max(1024));
    push_header_prefix(&mut row_probe, &doc.style);
    push_page_setup(
        &mut row_probe,
        paper_w,
        paper_h,
        marg_l,
        marg_r,
        marg_t,
        marg_b,
        header_y,
        footer_y,
        false,
    );
    let header_row_count = if doc.super_headers.is_empty() { 1 } else { 2 };
    push_header_rows(&mut row_probe, doc, body_hp, pad_v, pad_h);

    let mut cont_indices: Vec<Option<(usize, usize)>> = Vec::with_capacity(doc.rows.len());
    let mut next_probe_row = header_row_count;
    let mut row_normal_idx = Vec::with_capacity(doc.rows.len());
    let mut row_bottom_idx = Vec::with_capacity(doc.rows.len());

    for row in &doc.rows {
        push_body_row(&mut row_probe, &doc.columns, row, body_hp, pad_v, pad_h, false);
        row_normal_idx.push(next_probe_row);
        next_probe_row += 1;

        push_body_row(&mut row_probe, &doc.columns, row, body_hp, pad_v, pad_h, true);
        row_bottom_idx.push(next_probe_row);
        next_probe_row += 1;

        if row.is_group_header
            && let Some(label) = row.group_label.as_ref().filter(|s| !s.is_empty())
        {
            let cont = make_continuation_row(
                doc.columns.len(),
                label,
                &doc.style.continued_suffix,
            );
            push_body_row(&mut row_probe, &doc.columns, &cont, body_hp, pad_v, pad_h, false);
            let ci_n = next_probe_row;
            next_probe_row += 1;
            push_body_row(&mut row_probe, &doc.columns, &cont, body_hp, pad_v, pad_h, true);
            let ci_b = next_probe_row;
            next_probe_row += 1;
            cont_indices.push(Some((ci_n, ci_b)));
        } else {
            cont_indices.push(None);
        }
    }
    row_probe.push('}');

    let probe_rows_doc = RtfParser::new(row_probe.as_bytes()).parse();
    let probe_table = probe_rows_doc
        .sections
        .first()
        .and_then(|s| s.body.iter().find_map(|b| match b {
            RtfBlock::Table(t) => Some(t),
            _ => None,
        }))
        .ok_or("RTF 行高探测表解析失败")?;

    let measured = measure_table_row_heights(probe_table, &fonts);
    if measured.len() < next_probe_row {
        return Err(format!(
            "RTF 行高测量数量异常：期望 {next_probe_row}，实际 {}",
            measured.len()
        ));
    }

    let col_header_h: f64 = measured[..header_row_count].iter().sum();
    let normal_h: Vec<f64> = row_normal_idx.iter().map(|&i| measured[i]).collect();
    let bottom_h: Vec<f64> = row_bottom_idx.iter().map(|&i| measured[i]).collect();
    let cont_normal_h: Vec<Option<f64>> = cont_indices
        .iter()
        .map(|opt| opt.map(|(ni, _)| measured[ni]))
        .collect();
    let cont_bottom_h: Vec<Option<f64>> = cont_indices
        .iter()
        .map(|opt| opt.map(|(_, bi)| measured[bi]))
        .collect();

    // 3. 贪心高密度分页 + 自研引擎后置零超页校验（最多收缩 3 次）。
    let mut budget = base_body_budget_pt;
    let cancel = AtomicU64::new(0);

    for attempt in 0..4 {
        let pages = pack_pages(
            doc,
            col_header_h,
            &normal_h,
            &bottom_h,
            &cont_normal_h,
            &cont_bottom_h,
            budget,
        );
        let planned_pages = pages.len().max(1);
        let bytes = emit_final_rtf(
            doc, &pages, paper_w, paper_h, marg_l, marg_r, marg_t, marg_b, header_y, footer_y,
            pad_v, pad_h,
        );
        let parsed = RtfParser::new(&bytes).parse();
        let report = count_pages_parallel(&parsed, &fonts, planned_pages, None, &cancel, 0)
            .ok_or("RTF 分页校验被取消")?;

        if (report.overflow_sections.is_empty() && report.actual_pages == planned_pages)
            || attempt == 3
        {
            let rows_per_page: Vec<usize> = pages
                .iter()
                .map(|p| p.iter().filter(|e| matches!(e, PageEntry::Row(_))).count())
                .collect();
            return Ok(GeneratedRtfTable {
                bytes,
                planned_pages,
                actual_pages: report.actual_pages,
                rows_per_page,
            });
        }

        budget = (budget - 6.0).max(col_header_h + 12.0);
    }

    unreachable!()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rtf::{analyze_rtf_pages, convert_to_pdf};

    fn sample_columns(total_w: i32) -> Vec<RtfTableColumn> {
        let col0 = total_w * 42 / 100;
        let rem = total_w - col0;
        let w1 = rem / 3;
        let w2 = rem / 3;
        let w3 = rem - w1 - w2;
        vec![
            RtfTableColumn {
                header_lines: vec!["系统器官分类 (SOC)".into(), "  首选术语 (PT)".into()],
                width_twips: col0,
                align: HAlign::Left,
            },
            RtfTableColumn {
                header_lines: vec!["试验组".into(), "(N=120)".into()],
                width_twips: w1,
                align: HAlign::Center,
            },
            RtfTableColumn {
                header_lines: vec!["对照组".into(), "(N=118)".into()],
                width_twips: w2,
                align: HAlign::Center,
            },
            RtfTableColumn {
                header_lines: vec!["合计".into(), "(N=238)".into()],
                width_twips: w3,
                align: HAlign::Center,
            },
        ]
    }

    #[test]
    fn bilingual_escaping_and_landscape_geometry_are_emitted() {
        let style = RtfTableStyle::default();
        let total_w = content_width_twips(style.paper, style.margins);
        let doc = OdsRtfTableDoc {
            header_left: "Study {ABC\\001}".into(),
            page_prefix: "第 ".into(),
            page_sep: " 页，共 ".into(),
            page_suffix: " 页".into(),
            titles: vec!["表 14.3.1 不良事件汇总".into(), "安全性分析集".into()],
            footnotes: vec!["注：数据来源于 ADAM.ADAE。".into()],
            footer_left: "saside".into(),
            footer_right: "2027-01-02".into(),
            super_headers: Vec::new(),
            columns: sample_columns(total_w),
            rows: vec![RtfTableRowSpec {
                cells: vec!["胃肠系统疾病 {测试\\1}".into(), "10 (8.3%)".into(), "5 (4.2%)".into(), "15 (6.3%)".into()],
                bold: true,
                col0_indent_twips: 0,
                space_before_twips: 20,
                is_group_header: true,
                group_label: Some("胃肠系统疾病".into()),
            }],
            style,
        };
        let generated = generate_ods_rtf_table(&doc).unwrap();
        let s = String::from_utf8_lossy(&generated.bytes);
        assert!(s.contains(r"\landscape"));
        assert!(s.contains(r"\lndscpsxn"));
        assert!(s.contains(r"\paperw16838\paperh11906"));
        assert!(s.contains(r"\chpgn"));
        assert!(s.contains(r"\{ABC\\001\}"));
        assert_eq!(generated.planned_pages, 1);
        assert_eq!(generated.actual_pages, 1);
        let page_count = analyze_rtf_pages(&generated.bytes).unwrap();
        assert_eq!(page_count.planned, 1);
        assert_eq!(page_count.actual, 1);
    }

    #[test]
    fn dense_packing_80_rows_has_zero_overflow_and_continuation_header() {
        let style = RtfTableStyle::default();
        let total_w = content_width_twips(style.paper, style.margins);
        let mut rows = Vec::new();
        for g in 0..4 {
            let soc = format!("系统器官分类 {g} (System Organ Class {g})");
            rows.push(RtfTableRowSpec {
                cells: vec![soc.clone(), "20 (16.7%)".into(), "18 (15.3%)".into(), "38 (16.0%)".into()],
                bold: true,
                col0_indent_twips: 0,
                space_before_twips: 25,
                is_group_header: true,
                group_label: Some(soc),
            });
            for p in 0..19 {
                rows.push(RtfTableRowSpec {
                    cells: vec![
                        format!("首选术语 {g}-{p} (Preferred Term description for line wrapping check)"),
                        format!("{p} ({:.1}%)", p as f64 / 120.0 * 100.0),
                        format!("{} ({:.1}%)", p / 2, (p / 2) as f64 / 118.0 * 100.0),
                        format!("{} ({:.1}%)", p + p / 2, (p + p / 2) as f64 / 238.0 * 100.0),
                    ],
                    bold: false,
                    col0_indent_twips: 220,
                    space_before_twips: 0,
                    is_group_header: false,
                    group_label: None,
                });
            }
        }
        assert_eq!(rows.len(), 80);

        let doc = OdsRtfTableDoc {
            header_left: "PROTO-001".into(),
            page_prefix: "Page ".into(),
            page_sep: " of ".into(),
            page_suffix: String::new(),
            titles: vec!["Table 14.3.1 Summary of Adverse Events by SOC and PT".into(), "Safety Population".into()],
            footnotes: vec!["Note: Subjects are counted once per SOC and PT.".into()],
            footer_left: "Source: ADAM.ADAE".into(),
            footer_right: "Generated by saside".into(),
            super_headers: Vec::new(),
            columns: sample_columns(total_w),
            rows,
            style,
        };

        let generated = generate_ods_rtf_table(&doc).unwrap();
        assert!(generated.planned_pages >= 2, "expected multi-page table, got {}", generated.planned_pages);
        assert_eq!(
            generated.actual_pages, generated.planned_pages,
            "actual pages must match planned pages with zero overflow"
        );
        let counts = analyze_rtf_pages(&generated.bytes).unwrap();
        assert_eq!(counts.planned, generated.planned_pages);
        assert_eq!(counts.actual, generated.planned_pages);
        assert_eq!(generated.rows_per_page.iter().sum::<usize>(), 80);
        assert!(
            generated.rows_per_page[0] >= 25,
            "expected dense packing on landscape page 1, got rows_per_page={:?}",
            generated.rows_per_page
        );

        let text = String::from_utf8_lossy(&generated.bytes);
        assert!(
            text.contains(r"\u32493?"),
            "expected (续) continuation row when SOC splits across pages"
        );

        let pdf = convert_to_pdf(&generated.bytes).unwrap();
        let pdf_text = String::from_utf8_lossy(&pdf);
        assert!(
            pdf_text.contains(&format!("/Count {}", generated.planned_pages)),
            "expected PDF /Count {}, pdf len={}",
            generated.planned_pages,
            pdf.len()
        );
    }

    #[test]
    fn super_header_spanning_table_packs_with_zero_overflow_and_tuner_alignment() {
        let style = RtfTableStyle::default();
        let total_w = content_width_twips(style.paper, style.margins);
        let col0 = total_w * 28 / 100;
        let col1 = total_w * 14 / 100;
        let rem = total_w - col0 - col1;
        let stat_w = rem / 4;
        let col0 = total_w - col1 - stat_w * 4;
        let columns = vec![
            RtfTableColumn { header_lines: vec!["参数 / 治疗组".into()], width_twips: col0, align: HAlign::Left },
            RtfTableColumn { header_lines: vec!["基线状态".into()], width_twips: col1, align: HAlign::Left },
            RtfTableColumn { header_lines: vec!["低".into()], width_twips: stat_w, align: HAlign::Center },
            RtfTableColumn { header_lines: vec!["正常".into()], width_twips: stat_w, align: HAlign::Center },
            RtfTableColumn { header_lines: vec!["高".into()], width_twips: stat_w, align: HAlign::Center },
            RtfTableColumn { header_lines: vec!["合计".into()], width_twips: stat_w, align: HAlign::Center },
        ];
        let super_headers = vec![
            RtfSuperHeaderCell { span: 2, text: String::new(), align: HAlign::Left, bottom_rule: false },
            RtfSuperHeaderCell { span: 4, text: "基线后最差结果 n (%)".into(), align: HAlign::Center, bottom_rule: true },
        ];
        let mut rows = Vec::new();
        for p in 0..12 {
            let label = format!("实验室指标 {p} (Lab Parameter {p})");
            rows.push(RtfTableRowSpec {
                cells: vec![label.clone(), String::new(), String::new(), String::new(), String::new(), String::new()],
                bold: true,
                col0_indent_twips: 0,
                space_before_twips: 30,
                is_group_header: true,
                group_label: Some(label),
            });
            for b in 0..5 {
                rows.push(RtfTableRowSpec {
                    cells: vec![
                        if b == 0 { "试验组 (N=50)".into() } else { String::new() },
                        ["低", "正常", "高", "缺失", "合计"][b].into(),
                        "1 (2.0%)".into(),
                        "10 (20.0%)".into(),
                        "2 (4.0%)".into(),
                        "13 (26.0%)".into(),
                    ],
                    bold: b == 4,
                    col0_indent_twips: 140,
                    space_before_twips: 0,
                    is_group_header: false,
                    group_label: None,
                });
            }
        }
        let doc = OdsRtfTableDoc {
            header_left: "SHIFT-001".into(),
            page_prefix: "第 ".into(),
            page_sep: " 页，共 ".into(),
            page_suffix: " 页".into(),
            titles: vec!["表 14.3.4 实验室检查偏移表".into()],
            footnotes: vec!["注：使用二层跨列表头测试。".into()],
            footer_left: "saside".into(),
            footer_right: String::new(),
            super_headers,
            columns,
            rows,
            style,
        };
        let generated = generate_ods_rtf_table(&doc).unwrap();
        assert!(generated.planned_pages >= 2);
        assert_eq!(generated.actual_pages, generated.planned_pages);
        let check = analyze_rtf_pages(&generated.bytes).unwrap();
        assert_eq!(check.planned, generated.planned_pages);
        assert_eq!(check.actual, generated.planned_pages);
        let parsed = RtfParser::new(&generated.bytes).parse();
        let groups = crate::rtf::tuner::extract_table_column_groups(&parsed);
        assert!(!groups.is_empty());
        assert_eq!(groups[0].col_count(), 6);
        let pdf = convert_to_pdf(&generated.bytes).unwrap();
        assert!(pdf.starts_with(b"%PDF-1.7"));
    }
}
