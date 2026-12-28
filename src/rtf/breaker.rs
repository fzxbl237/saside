use std::sync::Arc;

use icu_properties::props::GeneralCategory;
use icu_properties::CodePointMapData;

use super::font::{FontSet, TrueTypeFont};
use super::model::{HAlign, RtfParagraph, RtfRun, PAGE_NUMBER_CHAR};

const UNIT_SCALE: i128 = 1000;
const DEVICE_PIXEL_MILLI: i32 = 120;
const DRAWN_GRID: f64 = 0.12;
const CAP_PER_MILLI: i32 = 500;
const MARK_FLOOR_PER_MILLE: i32 = 500;
const CLUSTER_MARK_FLOOR_PER_MILLE: i32 = 560;
const HANG_FLOOR_PER_MILLE: i32 = 500;
const HANG_ROOM_FLOOR_PER_MILLE: i32 = 500;
const STRICT_MARK_FLOOR_PER_MILLE: i32 = 660;
const OPENER_SLACK_PER_MILLE: i32 = 525;
const SPACE_FLOOR_MILLI_POINTS: i32 = 1200;
const WORD_RUN_MIN: usize = 2;
const CJK_ITEM_CAP_MILLI: i32 = 3000;

const NO_BREAK_AFTER: &str = "([{$．‘“（〔［｛〈《「『【〖￥＄￡·";
const NO_BREAK_BEFORE: &str =
    " !\"'),./:;?]}>@#%&*+=_|~`^\\、。，：；？！｀¨〃～｜…’””）〕］｝〉》」』】〗°′″℃￠％‧∙";
const ASCII_TERMINAL: &str = "%,)>.:;?!]}";
#[allow(dead_code)]
const UNRESTRICTED: &str =
    "・゛゜＾￣＿ヽヾゝゞ々〇ー—‐／＼∥‥＋－±×÷＝≠＜＞≦≧∞∴＃＆＊＠§☆★○●◎◇";
const UNSQUEEZABLE_SYMBOLS: &str = "％＆＋＝／＜＞";

#[derive(Clone, Copy, Debug)]
pub struct CellBreakContext {
    pub clip_milli: i32,
    pub scoped: bool,
}

impl CellBreakContext {
    pub const BODY: Self = Self {
        clip_milli: 560,
        scoped: false,
    };
}

#[derive(Clone, Debug)]
pub struct LayoutGlyph {
    pub font: Arc<TrueTypeFont>,
    pub glyph_id: i32,
    pub code_point: u32,
    pub draw_code_point: u32,
    pub width: f64,
    pub snap_extra: f64,
    pub trim: f64,
    #[allow(dead_code)]
    pub ink_width: f64,
    #[allow(dead_code)]
    pub ink_left: f64,
    pub style: RtfRun,
    pub cjk_space: bool,
    pub kept_whitespace: bool,
    pub is_terminator: bool,
    pub skip_draw: bool,
    pub draw_size: f64,
    pub raise: f64,
}

#[derive(Clone, Debug, Default)]
pub struct LayoutLine {
    pub glyphs: Vec<LayoutGlyph>,
    pub alignment: Option<HAlign>,
    pub ends_at_hard_break: bool,
    pub ends_with_soft_break: bool,
    pub empty_font_size: Option<f64>,
    pub empty_font_number: Option<i32>,
    pub empty_line_height: f64,

    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub descent: f64,
    pub baseline: f64,
    pub baseline_offset: f64,
    pub exact_height: f64,
}

impl LayoutLine {
    pub fn content_width(&self) -> f64 {
        let mut width = 0.0;
        for glyph in &self.glyphs {
            if glyph.is_terminator || glyph.kept_whitespace {
                break;
            }
            width += glyph.width;
        }
        width
    }
}

#[derive(Clone, Debug)]
struct Measured {
    glyph: LayoutGlyph,
    advance: i32,
    upem: i32,
    size_milli: i32,
    #[allow(dead_code)]
    em_milli: i32,
    cjk_widened: bool,
    cjk_space_extra_milli: i32,
    tab: bool,
}

impl Measured {
    fn size_points(&self) -> f64 {
        self.size_milli as f64 / 1000.0
    }
}

fn gc(cp: u32) -> GeneralCategory {
    match char::from_u32(cp) {
        Some(ch) => CodePointMapData::<GeneralCategory>::new().get(ch),
        None => GeneralCategory::Unassigned,
    }
}

fn is_opening(cp: u32) -> bool {
    char::from_u32(cp).is_some_and(|c| NO_BREAK_AFTER.contains(c))
}

fn is_closing(cp: u32) -> bool {
    char::from_u32(cp).is_some_and(|c| NO_BREAK_BEFORE.contains(c))
}

fn is_full_width_mark(cp: u32) -> bool {
    matches!(cp, 0xFF01 | 0xFF1F)
}

fn is_postfix_sign(cp: u32) -> bool {
    matches!(cp, 0xFF05 | 0x2103)
}

fn is_ascii_terminal(cp: u32) -> bool {
    cp > 0 && cp <= 0x7E && ASCII_TERMINAL.as_bytes().contains(&(cp as u8))
}

fn is_bracket(cp: u32) -> bool {
    matches!(
        gc(cp),
        GeneralCategory::OpenPunctuation | GeneralCategory::ClosePunctuation
    )
}

fn is_punctuation(cp: u32) -> bool {
    matches!(
        gc(cp),
        GeneralCategory::ConnectorPunctuation
            | GeneralCategory::DashPunctuation
            | GeneralCategory::OpenPunctuation
            | GeneralCategory::ClosePunctuation
            | GeneralCategory::InitialPunctuation
            | GeneralCategory::FinalPunctuation
            | GeneralCategory::OtherPunctuation
    )
}

fn is_word_glyph(cp: u32) -> bool {
    matches!(
        gc(cp),
        GeneralCategory::UppercaseLetter
            | GeneralCategory::LowercaseLetter
            | GeneralCategory::TitlecaseLetter
            | GeneralCategory::ModifierLetter
            | GeneralCategory::OtherLetter
            | GeneralCategory::DecimalNumber
            | GeneralCategory::LetterNumber
            | GeneralCategory::OtherNumber
    )
}

fn is_combining_mark(cp: u32) -> bool {
    matches!(
        gc(cp),
        GeneralCategory::NonspacingMark
            | GeneralCategory::SpacingMark
            | GeneralCategory::EnclosingMark
    )
}

fn is_ascii_closing_bracket(cp: u32) -> bool {
    cp < 0x80 && gc(cp) == GeneralCategory::ClosePunctuation
}

fn is_no_break_space(cp: u32) -> bool {
    matches!(cp, 0x00A0 | 0x202F | 0x2007)
}

fn is_break_space(cp: u32) -> bool {
    cp == 0x20 || cp == 0x09 || (!is_no_break_space(cp) && gc(cp) == GeneralCategory::SpaceSeparator)
}

fn is_space(cp: u32) -> bool {
    is_break_space(cp) || is_no_break_space(cp)
}

fn is_cjk(cp: u32) -> bool {
    matches!(cp, 0x2E80..=0x9FFF | 0xF900..=0xFAFF | 0xFF00..=0xFFEF)
}

fn is_cjk_text(cp: u32) -> bool {
    is_cjk(cp) && !is_closing(cp)
}

fn is_western(glyph: &Measured) -> bool {
    let cp = glyph.glyph.code_point;
    if (0x21..=0x7E).contains(&cp) {
        return true;
    }
    if cp < 0x21 || is_space(cp) || is_cjk(cp) || is_combining_mark(cp) {
        return false;
    }
    !glyph.glyph.font.contains(0x4E00)
}

fn is_east_asian_text(glyph: Option<&Measured>) -> bool {
    match glyph {
        Some(g) => !is_space(g.glyph.code_point) && !is_western(g),
        None => false,
    }
}

fn is_hanging_mark(glyph: &Measured) -> bool {
    let cp = glyph.glyph.code_point;
    if !is_closing(cp) || is_postfix_sign(cp) {
        return false;
    }
    if matches!(cp, 0x3000..=0x303F | 0xFF00..=0xFFEF) {
        return true;
    }
    if cp < 0x80 {
        return false;
    }
    glyph.upem > 0 && glyph.advance as i64 * 4 >= glyph.upem as i64 * 3
}

fn is_compression_mark(glyph: &Measured) -> bool {
    let cp = glyph.glyph.code_point;
    if !is_punctuation(cp) {
        return false;
    }
    if char::from_u32(cp).is_some_and(|c| UNSQUEEZABLE_SYMBOLS.contains(c)) {
        return false;
    }
    if gc(cp) == GeneralCategory::DashPunctuation {
        return false;
    }
    glyph.glyph.width >= glyph.size_points() * 0.9
}

fn is_space_glyph(glyph: &Measured) -> bool {
    !glyph.tab && (glyph.glyph.code_point == 0x20 || is_no_break_space(glyph.glyph.code_point))
}

fn is_wide_space(glyph: &Measured) -> bool {
    is_space_glyph(glyph) && glyph.glyph.width >= glyph.size_points() / 2.0 - 0.005
}

fn is_monospace_space(glyph: &Measured) -> bool {
    glyph.cjk_widened && glyph.cjk_space_extra_milli < 0
}

fn is_plain_space(glyph: &Measured) -> bool {
    is_wide_space(glyph) && (!glyph.cjk_widened || is_monospace_space(glyph))
}

fn is_space_billable(glyphs: &[Measured], i: usize, widened: bool) -> bool {
    let glyph = &glyphs[i];
    if !is_wide_space(glyph) {
        return false;
    }
    if is_monospace_space(glyph) {
        return i > 0
            && i + 1 < glyphs.len()
            && is_western(&glyphs[i - 1])
            && is_east_asian_text(Some(&glyphs[i + 1]));
    }
    if glyph.cjk_widened && glyph.cjk_space_extra_milli > 9 {
        widened
    } else {
        true
    }
}

fn space_give(glyph: &Measured) -> f64 {
    let extra = glyph.cjk_space_extra_milli as f64 / 1000.0;
    let base_width = glyph.glyph.width - extra;
    let mut give = extra;
    let floor_width = SPACE_FLOOR_MILLI_POINTS as f64 / 1000.0;
    let mut plain = if base_width > floor_width {
        base_width - floor_width
    } else {
        0.0
    };
    if plain > 0.0 && base_width <= glyph.size_points() / 2.0 + 0.005 {
        plain = plain.min(base_width / 2.0);
    }
    give += plain;
    give
}

fn is_mark_repair(glyphs: &[Measured], end: usize) -> bool {
    if end < 2 {
        return false;
    }
    let cp = glyphs[end - 1].glyph.code_point;
    if !(0x21..=0x7E).contains(&cp) || !is_closing(cp) {
        return false;
    }
    is_closing(glyphs[end - 2].glyph.code_point) && !is_western(&glyphs[end - 2])
}

fn is_opened_by_cjk_bracket(glyphs: &[Measured], start: usize, end: usize) -> bool {
    let mut depth = 1i32;
    let mut i = end;
    while i > start {
        i -= 1;
        let cp = glyphs[i].glyph.code_point;
        if matches!(cp, 0x29 | 0x5D | 0x7D | 0xFF09 | 0xFF3D | 0xFF5D) {
            depth += 1;
        } else if matches!(cp, 0x28 | 0x5B | 0x7B | 0xFF08 | 0xFF3B | 0xFF5B) {
            depth -= 1;
            if depth == 0 {
                return cp >= 0x80;
            }
        }
    }
    false
}

fn all_space(glyphs: &[Measured], start: usize, to: usize) -> bool {
    if start >= to {
        return false;
    }
    glyphs[start..to]
        .iter()
        .all(|g| is_space(g.glyph.code_point))
}

fn to_milli(points: f64) -> i32 {
    (points * 1000.0).round() as i32
}

pub fn asked_size(snapped: f64) -> f64 {
    (snapped * 2.0).round_ties_even() / 2.0
}

fn half_point(points: f64) -> f64 {
    (points * 2.0).round() / 2.0
}

fn script_size(run: &RtfRun, font: &TrueTypeFont) -> f64 {
    if run.superscript {
        half_point(asked_size(run.font_size) * font.superscript_scale)
    } else {
        half_point(asked_size(run.font_size) * font.subscript_scale)
    }
}

fn advance_size(run: &RtfRun) -> f64 {
    let source = asked_size(run.font_size);
    if run.superscript || run.subscript {
        source * 0.625
    } else {
        source
    }
}

fn gcd(mut a: i128, mut b: i128) -> i128 {
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a
}

fn lcm(a: i128, b: i128) -> i128 {
    if a == 0 || b == 0 {
        return 0;
    }
    a / gcd(a, b) * b
}

fn units(glyph: &Measured, den: i128) -> i128 {
    glyph.advance as i128 * glyph.size_milli as i128 * (den / glyph.upem as i128) * UNIT_SCALE
        + glyph.cjk_space_extra_milli as i128 * den * UNIT_SCALE
}

fn em_units(glyph: &Measured, den: i128) -> i128 {
    glyph.size_milli as i128 * den * UNIT_SCALE
}

fn available_units(points: f64, den: i128) -> i128 {
    to_milli(points) as i128 * den * UNIT_SCALE
}

fn points(u: i128, den: i128) -> f64 {
    (u / UNIT_SCALE) as f64 / (den as f64 * 1000.0)
}

pub fn break_paragraph(
    paragraph: &RtfParagraph,
    fonts: &FontSet,
    max_width: f64,
    ctx: CellBreakContext,
    current_page_number: i32,
) -> Vec<LayoutLine> {
    let empty_size = paragraph.empty_font_size.or_else(|| {
        if paragraph.runs.is_empty() {
            None
        } else {
            paragraph
                .runs
                .iter()
                .map(|r| r.font_size)
                .reduce(f64::max)
        }
    });
    let empty_line_height = match paragraph.line_spacing_points {
        Some(s) if s > 0.0 => s,
        _ => match empty_size {
            Some(sz) if sz > 0.0 => {
                let face = super::layout::empty_face(None, paragraph, fonts);
                super::layout::empty_height(&face, asked_size(sz))
            }
            _ => 0.0,
        },
    };

    let (mut glyphs, hard_breaks) = build_glyphs(paragraph, fonts, current_page_number);
    if glyphs.is_empty() {
        if paragraph.runs.is_empty()
            && paragraph.line_spacing_points.is_none()
            && empty_size.is_none_or(|s| s <= 0.0)
        {
            return Vec::new();
        }
        return vec![LayoutLine {
            empty_font_size: empty_size,
            empty_font_number: paragraph.empty_font_number,
            empty_line_height,
            ..LayoutLine::default()
        }];
    }

    let mut den = 1i128;
    for g in &glyphs {
        den = lcm(den, g.upem as i128);
    }

    let mut lines: Vec<LayoutLine> = Vec::new();
    for seg in 0..hard_breaks.len().saturating_sub(1) {
        let from = hard_breaks[seg].0;
        let to = hard_breaks[seg + 1].0;
        if from == to {
            if !(seg + 2 == hard_breaks.len() && hard_breaks[seg].1 == '\n') {
                lines.push(LayoutLine {
                    empty_font_size: empty_size,
                    empty_font_number: paragraph.empty_font_number,
                    empty_line_height,
                    ends_at_hard_break: true,
                    ..LayoutLine::default()
                });
            }
            continue;
        }

        let mut index = from;
        while index < to {
            if all_space(&glyphs, index, to) {
                let mut space_line = LayoutLine::default();
                for m in &glyphs[index..to] {
                    space_line.glyphs.push(m.glyph.clone());
                }
                space_line.alignment = Some(space_line.glyphs[0].style.alignment);
                space_line.ends_at_hard_break = true;
                lines.push(space_line);
                break;
            }
            let mut avail = if lines.is_empty() {
                max_width - paragraph.first_line_indent
            } else {
                max_width
            };
            if avail < 1.0 {
                avail = 1.0;
            }
            avail = (avail * 20.0 + 1e-6).floor() / 20.0;
            let mut cut = choose_break(&glyphs, index, to, avail, den, ctx);
            if cut <= index {
                cut = index + 1;
            }
            let mut end = cut;
            while end < to && end > index + 1 && is_break_space(glyphs[end - 1].glyph.code_point) {
                end -= 1;
            }
            let mut resume = end;
            while resume < to && is_break_space(glyphs[resume].glyph.code_point) {
                resume += 1;
            }

            let mut line_glyphs = glyphs[index..end].to_vec();
            compress(&mut line_glyphs, avail, den);
            let mut line = LayoutLine::default();
            for g in line_glyphs {
                line.glyphs.push(g.glyph);
            }
            let keep_end = cut.max(resume);
            for g in &mut glyphs[end..keep_end] {
                g.glyph.kept_whitespace = true;
                line.glyphs.push(g.glyph.clone());
            }
            line.alignment = line.glyphs.first().map(|g| g.style.alignment);
            line.ends_with_soft_break = resume == to && hard_breaks[seg + 1].1 == '\x0B';
            line.ends_at_hard_break = resume == to;
            lines.push(line);

            index = resume;
            while index < to && is_space(glyphs[index].glyph.code_point) {
                index += 1;
            }
        }
    }

    if lines.is_empty() {
        lines.push(LayoutLine {
            empty_font_size: empty_size,
            empty_font_number: paragraph.empty_font_number,
            ..LayoutLine::default()
        });
    }
    lines
}

fn build_glyphs(
    paragraph: &RtfParagraph,
    fonts: &FontSet,
    current_page_number: i32,
) -> (Vec<Measured>, Vec<(usize, char)>) {
    let mut glyphs: Vec<Measured> = Vec::new();
    let mut tab_spaces: Vec<bool> = Vec::new();
    let mut pen_milli = 0.0f64;
    let mut hard_breaks: Vec<(usize, char)> = vec![(0, '\0')];
    let page_num_str = current_page_number.to_string();

    for run in &paragraph.runs {
        let preferred = fonts.for_run(run);
        let text_owned;
        let text = if run.text.contains(PAGE_NUMBER_CHAR) {
            text_owned = run.text.replace(PAGE_NUMBER_CHAR, &page_num_str);
            text_owned.as_str()
        } else {
            run.text.as_str()
        };

        for ch in text.chars() {
            if ch == '\n' || ch == '\x0B' {
                hard_breaks.push((glyphs.len(), ch));
                pen_milli = 0.0;
                continue;
            }
            let is_tab = ch == '\t';
            let spaces = if is_tab { 4 } else { 1 };
            let cp = if is_tab { ' ' as u32 } else { ch as u32 };
            if cp == 0x00AD {
                let size_milli = to_milli(if run.superscript || run.subscript {
                    script_size(run, &preferred)
                } else {
                    advance_size(run)
                });
                let em_milli = to_milli(if run.superscript || run.subscript {
                    script_size(run, &preferred)
                } else {
                    run.font_size
                });
                glyphs.push(Measured {
                    glyph: LayoutGlyph {
                        font: preferred.clone(),
                        glyph_id: 0,
                        code_point: 0x00AD,
                        draw_code_point: 0,
                        width: 0.0,
                        snap_extra: 0.0,
                        trim: 0.0,
                        ink_width: 0.0,
                        ink_left: 0.0,
                        style: run.clone(),
                        cjk_space: false,
                        kept_whitespace: false,
                        is_terminator: false,
                        skip_draw: true,
                        draw_size: 0.0,
                        raise: 0.0,
                    },
                    advance: 0,
                    upem: 1000,
                    size_milli,
                    em_milli,
                    cjk_widened: false,
                    cjk_space_extra_milli: 0,
                    tab: false,
                });
                tab_spaces.push(false);
                continue;
            }

            let font = if is_no_break_space(cp) && preferred.is_east_asian {
                fonts.default.clone()
            } else {
                fonts.resolve(&preferred, cp)
            };
            let mut gid = font.glyph_for(cp);
            let advance = font.advance_width(gid);
            let glyph_size = if run.superscript || run.subscript {
                script_size(run, &font)
            } else {
                run.font_size
            };
            let layout_size = if run.superscript || run.subscript {
                glyph_size
            } else {
                advance_size(run)
            };
            let size_milli = to_milli(layout_size);
            let mut width = font.width_for(gid, layout_size);
            let mut trim = font.width_for(gid, glyph_size) - width;
            let mut snap_extra = trim;
            let mut ink_width = font.width_for(gid, glyph_size);
            let mut ink_left = 0.0;
            let mut draw_code_point = 0u32;
            let mut tab_advance_milli = 0.0f64;
            let mut advance_pm =
                ((advance as i64 * 1000 + font.units_per_em as i64 / 2) / font.units_per_em as i64)
                    as i32;
            if is_tab {
                let stop = ((pen_milli / 36000.0).floor() + 1.0) * 36000.0;
                tab_advance_milli = stop - pen_milli;
                advance_pm = if size_milli != 0 {
                    (tab_advance_milli * 250.0 / size_milli as f64).round_ties_even() as i32
                } else {
                    0
                };
                width = tab_advance_milli / 4000.0;
                trim = 0.0;
                snap_extra = 0.0;
            }
            if gid == 0 {
                let blank = font.glyph_for(0x20);
                if blank > 0 {
                    trim = font.width_for(blank, glyph_size) - width;
                    gid = blank;
                    draw_code_point = 0x20;
                    ink_width = 0.0;
                    ink_left = 0.0;
                }
            }
            for _ in 0..spaces {
                glyphs.push(Measured {
                    glyph: LayoutGlyph {
                        font: font.clone(),
                        glyph_id: gid,
                        code_point: cp,
                        draw_code_point,
                        width,
                        snap_extra,
                        trim,
                        ink_width,
                        ink_left,
                        style: run.clone(),
                        cjk_space: false,
                        kept_whitespace: false,
                        is_terminator: false,
                        skip_draw: false,
                        draw_size: glyph_size,
                        raise: 0.0,
                    },
                    advance: advance_pm,
                    upem: 1000,
                    size_milli,
                    em_milli: to_milli(glyph_size),
                    cjk_widened: false,
                    cjk_space_extra_milli: 0,
                    tab: is_tab,
                });
                tab_spaces.push(is_tab);
            }
            pen_milli += if is_tab {
                tab_advance_milli
            } else {
                advance_pm as f64 * size_milli as f64 / 1000.0
            };
        }
    }

    let mut i = 0usize;
    while i < glyphs.len() {
        let cp = glyphs[i].glyph.code_point;
        if !(cp == 0x20 || is_no_break_space(cp)) || tab_spaces[i] {
            i += 1;
            continue;
        }
        let mut end = i;
        while end + 1 < glyphs.len()
            && (glyphs[end + 1].glyph.code_point == 0x20
                || is_no_break_space(glyphs[end + 1].glyph.code_point))
            && !tab_spaces[end + 1]
        {
            end += 1;
        }
        let (break_idx, break_kind) = hard_breaks
            .iter()
            .rev()
            .find(|&&(idx, _)| idx <= i)
            .copied()
            .unwrap_or((0, '\0'));
        let is_leading = break_idx == i;
        let segment_end = hard_breaks
            .iter()
            .find(|&&(idx, _)| idx > end)
            .map_or(glyphs.len(), |&(idx, _)| idx);
        let first_after = (end + 1..segment_end)
            .find(|&k| !is_space(glyphs[k].glyph.code_point))
            .map(|k| &glyphs[k]);
        let is_paragraph_start = is_leading
            && break_kind != '\x0B'
            && first_after.is_some_and(|g| !is_east_asian_text(Some(g)));
        let before = if i > 0 && !is_leading {
            Some(&glyphs[i - 1])
        } else {
            None
        };
        let after = if end + 1 < glyphs.len() {
            Some(&glyphs[end + 1])
        } else {
            None
        };
        if !is_paragraph_start && (is_east_asian_text(before) || is_east_asian_text(after) || end > i) {
            for g in &mut glyphs[i..=end] {
                if is_no_break_space(g.glyph.code_point) {
                    continue;
                }
                let extra = g.size_points() / 2.0 - g.glyph.width;
                g.glyph.width += extra;
                g.glyph.trim -= extra;
                g.glyph.cjk_space = true;
                g.cjk_widened = true;
                g.cjk_space_extra_milli = to_milli(extra);
            }
        }
        i = end + 1;
    }

    hard_breaks.push((glyphs.len(), '\0'));
    (glyphs, hard_breaks)
}

fn choose_break(
    glyphs: &[Measured],
    start: usize,
    to: usize,
    available: f64,
    den: i128,
    ctx: CellBreakContext,
) -> usize {
    let avail_u = available_units(available, den);
    let mut fit = start;
    let mut natural = 0i128;
    while fit < to {
        let w = units(&glyphs[fit], den);
        if fit > start && natural + w > avail_u {
            break;
        }
        natural += w;
        fit += 1;
    }
    if fit >= to {
        return to;
    }

    while fit > start + 1 && is_break_space(glyphs[fit - 1].glyph.code_point) {
        fit -= 1;
        natural -= units(&glyphs[fit], den);
    }

    if fit > start + 2
        && fit < to
        && is_east_asian_text(Some(&glyphs[fit]))
        && is_opening(glyphs[fit - 1].glyph.code_point)
        && is_break_space(glyphs[fit - 2].glyph.code_point)
    {
        let pair_over = natural - avail_u + units(&glyphs[fit], den);
        if pair_over > ctx.clip_milli as i128 * den * UNIT_SCALE {
            let mut cut = fit - 1;
            while cut > start && is_break_space(glyphs[cut - 1].glyph.code_point) {
                cut -= 1;
            }
            if cut > start {
                return cut;
            }
        }
    }

    let grid = 0i128;
    let mut fill_end = fit;
    let mut fill_added = 0i128;
    while fill_end < to {
        let next_end = fill_end + 1;
        let over = natural + fill_added + units(&glyphs[fill_end], den) - avail_u;
        let mut fill_budget = budget(glyphs, start, next_end, den, ctx);
        let fill_room = mark_room(glyphs, start, next_end, den, -1, true, true, false, false);
        if fill_room < fill_budget {
            fill_budget = fill_room;
        }
        if over > grid + fill_budget {
            break;
        }
        fill_added += units(&glyphs[fill_end], den);
        fill_end = next_end;
    }

    while fill_end > fit
        && fill_end < to
        && is_western(&glyphs[fill_end - 1])
        && is_western(&glyphs[fill_end])
    {
        fill_end -= 1;
        fill_added -= units(&glyphs[fill_end], den);
    }

    while fill_end > fit && is_break_space(glyphs[fill_end - 1].glyph.code_point) {
        fill_end -= 1;
        let _ = fill_added;
        fill_added -= units(&glyphs[fill_end], den);
    }

    let mut best: Option<usize> = None;
    let mut added = 0i128;
    let mut forced_end: Option<usize> = None;
    let mut opener_forced = false;
    let mut fit_forced = false;

    if fit < to {
        let mut repair_from = fill_end;
        let mut repair = !can_break(glyphs, start, fill_end, to, false);
        if is_opening(glyphs[fit].glyph.code_point) || !can_break(glyphs, start, fit, to, false) {
            repair_from = fit;
            repair = true;
            fit_forced = true;
        }
        if repair && repair_from < to {
            let mut fe = repair_from;
            if fe < to && is_opening(glyphs[fe].glyph.code_point) {
                opener_forced = true;
                fe += 1;
            } else if fe > start && is_opening(glyphs[fe - 1].glyph.code_point) {
                opener_forced = true;
            }
            while fe < to && !can_break(glyphs, start, fe, to, false) {
                fe += 1;
            }
            forced_end = Some(fe);
        }
    }

    for end in fit..=to {
        if end > fit {
            added += units(&glyphs[end - 1], den);
        }
        let forced_kind = if forced_end == Some(end)
            && end > start
            && (opener_forced || !is_western(&glyphs[end - 1]) || is_mark_repair(glyphs, end))
        {
            if opener_forced {
                2
            } else {
                1
            }
        } else {
            0
        };
        let mut b = budget(glyphs, start, end, den, ctx);
        let mut cut_end = end;
        while cut_end > start && is_hanging_mark(&glyphs[cut_end - 1]) {
            cut_end -= 1;
        }
        let cut_western = cut_end > start && is_western(&glyphs[cut_end - 1]);
        let room = mark_room(
            glyphs,
            start,
            end,
            den,
            -1,
            true,
            forced_kind != 0 || !cut_western,
            false,
            false,
        );
        if room < b {
            b = room;
        }
        let mut lift = fetch_lift(
            glyphs,
            start,
            fit,
            fill_end,
            end,
            to,
            den,
            ctx,
            forced_kind,
            avail_u - natural,
        );
        if fit_forced
            && forced_end == Some(end)
            && forced_kind == 0
            && end > start
            && is_western(&glyphs[end - 1])
        {
            let plain_fit = plain_space_give(glyphs, start, end, den);
            let plain_in_budget = plain_fit.min(b);
            let plain_lift = plain_fit - plain_in_budget;
            if plain_lift > lift {
                lift = plain_lift;
            }
        }
        let mut allowance = grid + b + lift;

        let mut lift_end = end;
        while lift_end > start && is_hanging_mark(&glyphs[lift_end - 1]) {
            lift_end -= 1;
        }
        let lift_cp = if lift_end > start {
            glyphs[lift_end - 1].glyph.code_point
        } else {
            u32::MAX
        };
        let lift_abuts_cjk = lift_end > start + 1 && is_cjk(glyphs[lift_end - 2].glyph.code_point);
        let mut lift_room = if lift_end > start {
            mark_room(glyphs, start, end, den, -1, false, true, false, false)
        } else {
            0
        };
        if lift_room > 0 && is_punctuation(lift_cp) {
            lift_room = mark_room(glyphs, start, end, den, -1, false, true, true, false);
        }
        let lift_glue = lift_end == fit + 2 && is_break_space(glyphs[fit].glyph.code_point);
        let lift_span_ok = lift_end == fit + 1 || lift_glue;
        let mut space_room = 0i128;
        if lift_room == 0 && lift_span_ok && is_east_asian_text(Some(&glyphs[lift_end - 1])) {
            let mut gap = end.saturating_sub(2);
            while gap > start && !is_space_billable(glyphs, gap, true) {
                gap -= 1;
            }
            if gap > start
                && gap < lift_end - 1
                && glyphs[gap].cjk_space_extra_milli <= 9
                && is_western(&glyphs[gap - 1])
                && is_east_asian_text(Some(&glyphs[gap + 1]))
            {
                let mut give = space_give(&glyphs[gap]);
                let base_w =
                    glyphs[gap].glyph.width - glyphs[gap].cjk_space_extra_milli as f64 / 1000.0;
                if give > base_w / 2.0 {
                    give = base_w / 2.0;
                }
                if give > 0.0 {
                    let gap_room = to_milli(give) as i128 * den * UNIT_SCALE;
                    let cap = CJK_ITEM_CAP_MILLI as i128 * den * UNIT_SCALE;
                    space_room = gap_room.min(cap);
                }
            }
        }
        if lift <= 0
            && lift_span_ok
            && (lift_room > 0 || space_room > 0)
            && !is_opening(lift_cp)
            && (is_cjk_text(lift_cp)
                || (lift_glue && is_east_asian_text(Some(&glyphs[lift_end - 1])))
                || (lift_end > start && is_western(&glyphs[lift_end - 1]) && lift_abuts_cjk))
        {
            let cap = glyphs[start].size_milli as i128 * CAP_PER_MILLI as i128 / 1000
                * den
                * UNIT_SCALE;
            let target = (lift_room + space_room).min(cap);
            if target > b {
                allowance = grid + target;
            }
        }

        let mut counted = natural + added;
        let hangs_now = hangs(glyphs, start, end);
        if hangs_now {
            counted -= em_units(&glyphs[end - 1], den);
        }
        let overflow = counted - avail_u;
        let mut waive = false;
        if hangs_now {
            let slack = avail_u - counted;
            let floor =
                em_units(&glyphs[end - 1], den) * HANG_FLOOR_PER_MILLE as i128 / 1000;
            let fit_inside_word = fit > start
                && fit < to
                && is_western(&glyphs[fit - 1])
                && is_western(&glyphs[fit]);
            let hang_room = if fit_inside_word {
                mark_room(
                    glyphs,
                    start,
                    end,
                    den,
                    HANG_ROOM_FLOOR_PER_MILLE,
                    true,
                    false,
                    false,
                    false,
                )
            } else {
                mark_room(
                    glyphs,
                    start,
                    end,
                    den,
                    HANG_ROOM_FLOOR_PER_MILLE,
                    false,
                    true,
                    false,
                    false,
                ) + western_gap_give(glyphs, start, end, den)
                    + latin_cjk_gap(glyphs, start, end, den)
            };
            if slack + hang_room < floor {
                continue;
            }
            if overflow > 0 && overflow > allowance && forced_kind != 2 {
                let mut waive_end = end;
                while waive_end > start && is_hanging_mark(&glyphs[waive_end - 1]) {
                    waive_end -= 1;
                }
                if waive_end == fit + 1 {
                    let mut text_units = natural;
                    for g in &glyphs[fit..waive_end] {
                        text_units += units(g, den);
                    }
                    let strict_room = mark_room(
                        glyphs,
                        start,
                        end,
                        den,
                        STRICT_MARK_FLOOR_PER_MILLE,
                        false,
                        true,
                        false,
                        false,
                    ) + western_gap_give(glyphs, start, end, den)
                        + latin_cjk_gap(glyphs, start, end, den);
                    waive = text_units - avail_u <= allowance && slack + strict_room >= floor;
                }
            }
        }

        let mut cjk_end = end;
        if end > fit {
            while cjk_end > fit
                && (is_hanging_mark(&glyphs[cjk_end - 1])
                    || is_closing(glyphs[cjk_end - 1].glyph.code_point))
            {
                cjk_end -= 1;
            }
        }
        if cjk_end > start + 1
            && is_cjk(glyphs[cjk_end - 1].glyph.code_point)
            && !is_opening(glyphs[cjk_end - 1].glyph.code_point)
            && !is_closing(glyphs[cjk_end - 1].glyph.code_point)
            && (is_western(&glyphs[cjk_end - 2])
                || is_cjk_text(glyphs[cjk_end - 2].glyph.code_point))
            && !is_opening(glyphs[cjk_end - 2].glyph.code_point)
        {
            let mut over_cjk = natural;
            for g in &glyphs[fit..cjk_end] {
                over_cjk += units(g, den);
            }
            over_cjk -= avail_u;
            if over_cjk > 0 {
                let cap = points(units(&glyphs[cjk_end - 2], den), den) / 2.0;
                if points(over_cjk, den) > cap {
                    continue;
                }
            }
        }

        if overflow > 0 && overflow > allowance && !waive {
            continue;
        }
        if can_break(glyphs, start, end, to, false) {
            best = Some(end);
        }
    }

    if let Some(b) = best {
        if b > start {
            return b;
        }
    }

    if fit > start
        && fit < to
        && can_break(glyphs, start, fit, to, true)
        && !can_break(glyphs, start, fit, to, false)
    {
        return fit;
    }

    let mut end = fit;
    while end > start {
        if !(end == start + 1 && is_opening(glyphs[start].glyph.code_point))
            && can_break(glyphs, start, end, to, false)
        {
            return end;
        }
        end -= 1;
    }
    (start + 1).max(fit)
}

fn budget(
    glyphs: &[Measured],
    start: usize,
    end: usize,
    den: i128,
    ctx: CellBreakContext,
) -> i128 {
    let mut budget_clip = ctx.clip_milli as i128 * den * UNIT_SCALE;
    let mut give_added = 0i128;

    if end > start && !is_space_glyph(&glyphs[end - 1]) {
        let plain = plain_space_give(glyphs, start, end, den);
        let mut give = plain;
        if !(is_western(&glyphs[end - 1]) && trailing_word_run(glyphs, start, end)) {
            let cap = CJK_ITEM_CAP_MILLI as i128 * den * UNIT_SCALE;
            let mut cut_space = 0i128;
            let cut_idx = end.saturating_sub(2);
            if end >= start + 2
                && is_plain_space(&glyphs[cut_idx])
                && (!is_monospace_space(&glyphs[cut_idx])
                    || (cut_idx > start
                        && is_western(&glyphs[cut_idx - 1])
                        && is_east_asian_text(Some(&glyphs[end - 1]))))
            {
                let cut_give = space_give(&glyphs[cut_idx]);
                if cut_give > 0.0 {
                    cut_space = to_milli(cut_give) as i128 * den * UNIT_SCALE;
                }
            }
            let mono = monospace_gap_give(glyphs, start, end, den);
            let mono_cut = cut_space != 0 && end >= 2 && is_monospace_space(&glyphs[cut_idx]);
            let mono_at_cut = if mono_cut { cut_space } else { 0 };
            let mut interior = (give - cut_space).max(0);
            let exempt = if mono_cut {
                (mono - mono_at_cut).max(0).min(interior)
            } else {
                0
            };
            if interior - exempt > cap {
                interior = exempt + cap;
            }
            give = interior + cut_space;
        } else {
            let mut run_start = end - 1;
            while run_start > start && is_western(&glyphs[run_start - 1]) {
                run_start -= 1;
            }
            let mut word = 0i128;
            for g in &glyphs[run_start..end] {
                word += units(g, den);
            }
            if give > word {
                give = word;
            }
            if !(run_start > start && is_opening(glyphs[run_start - 1].glyph.code_point)) {
                let lc_give = latin_cjk_plain_gap_give(glyphs, start, run_start, den);
                let run_give = trailing_run_gap_give(glyphs, start, run_start, den) + lc_give;
                give += lc_give;
                if give > run_give {
                    give = run_give;
                }
                if give > word {
                    give = word;
                }
            }
        }
        budget_clip += give;
        give_added = give;
        if give_added > 0 && is_western(&glyphs[end - 1]) {
            budget_clip += mark_room(glyphs, start, end, den, -1, false, true, false, true);
        }
    }

    let mut result = budget_clip;
    let clip_marks = glyphs[start..end]
        .iter()
        .filter(|g| is_compression_mark(g))
        .count();
    if ctx.scoped && clip_marks == 0 && give_added == 0 {
        result = 0;
    }
    if clip_marks > 0 && pixel_purse_buys(glyphs, start, end) {
        let mut cap_budget =
            DEVICE_PIXEL_MILLI as i128 * (end - start) as i128 * den * UNIT_SCALE;
        let cap_limit = glyphs[start].size_milli as i128 * CAP_PER_MILLI as i128 / 1000
            * den
            * UNIT_SCALE;
        if cap_limit > 0 && cap_budget > cap_limit {
            cap_budget = cap_limit;
        }
        if cap_budget > budget_clip {
            result = cap_budget;
        }
    }
    result
}

#[allow(clippy::too_many_arguments)]
fn fetch_lift(
    glyphs: &[Measured],
    start: usize,
    fit: usize,
    fill_end: usize,
    end: usize,
    to: usize,
    den: i128,
    ctx: CellBreakContext,
    forced_kind: i32,
    slack: i128,
) -> i128 {
    if end <= start {
        return 0;
    }
    if forced_kind != 0 {
        let room_forced = if forced_kind == 2 {
            let mut opener = fit;
            let mut pending = true;
            if fit > start
                && !is_opening(glyphs[fit].glyph.code_point)
                && is_opening(glyphs[fit - 1].glyph.code_point)
            {
                opener = fit - 1;
                pending = false;
            }
            if pending
                && slack
                    < em_units(&glyphs[opener], den) * OPENER_SLACK_PER_MILLE as i128 / 1000
            {
                return 0;
            }
            let mut rf = mark_room(glyphs, start, end, den, -1, false, true, false, false);
            let mut spaced = false;
            let mut sr = 0i128;
            for i in start..end {
                if is_space_billable(glyphs, i, true) {
                    sr += to_milli(space_give(&glyphs[i])) as i128 * den * UNIT_SCALE;
                }
            }
            if sr > rf {
                rf = sr;
                spaced = true;
            }
            if pending && opener > start && is_western(&glyphs[opener - 1]) {
                rf = sr;
                spaced = sr > 0;
            }
            let pair_budget = budget(glyphs, start, end, den, ctx);
            if spaced {
                let plain_in_budget = plain_space_give(glyphs, start, end, den).min(pair_budget);
                return (rf - plain_in_budget).max(0);
            }
            return (rf - pair_budget).max(0);
        } else {
            let mut rf = mark_room(glyphs, start, end, den, -1, false, true, false, false);
            let mut run_from = end;
            while run_from > start && is_hanging_mark(&glyphs[run_from - 1]) {
                run_from -= 1;
            }
            rf += trailing_run_gap_give(glyphs, start, run_from, den);
            rf
        };
        let budget_forced = budget(glyphs, start, end, den, ctx);
        return (room_forced - budget_forced).max(0);
    }

    let bracket_pair =
        end >= start + 2 && end > fit && is_opening(glyphs[end - 2].glyph.code_point);
    if bracket_pair {
        let mut sr = 0i128;
        for i in start..end {
            if is_space_billable(glyphs, i, true) {
                sr += to_milli(space_give(&glyphs[i])) as i128 * den * UNIT_SCALE;
            }
        }
        return sr;
    }

    let mut last = end;
    let cluster = hangs(glyphs, start, end);
    if cluster {
        while last > start && is_hanging_mark(&glyphs[last - 1]) {
            last -= 1;
        }
        if last > start + 1 && is_break_space(glyphs[last - 1].glyph.code_point) {
            last -= 1;
        }
    }
    if last <= start {
        return 0;
    }

    if !is_western(&glyphs[last - 1]) {
        if !is_cjk(glyphs[last - 1].glyph.code_point) {
            return 0;
        }
        let spaced =
            last >= start + 2 && last - 2 <= fit && glyphs[last - 2].glyph.code_point == 0x20;
        if !spaced {
            return 0;
        }
        let mut room_spaced = mark_room(glyphs, start, end, den, -1, false, true, false, false);
        let mut i = start + 1;
        while i + 2 <= end {
            if !is_space_glyph(&glyphs[i]) || !is_western(&glyphs[i - 1]) {
                i += 1;
                continue;
            }
            if !is_cjk(glyphs[i + 1].glyph.code_point) && !is_western(&glyphs[i + 1]) {
                i += 1;
                continue;
            }
            if glyphs[i].cjk_space_extra_milli > 9 {
                i += 1;
                continue;
            }
            let give = space_give(&glyphs[i]);
            if give > 0.0 {
                room_spaced += to_milli(give) as i128 * den * UNIT_SCALE;
            }
            i += 1;
        }
        let budget_spaced = budget(glyphs, start, end, den, ctx);
        return (room_spaced - budget_spaced).max(0);
    }

    let mut word_start = last - 1;
    while word_start > start && is_western(&glyphs[word_start - 1]) {
        word_start -= 1;
    }
    if word_start >= fit {
        let spaced = word_start > start
            && word_start - 1 <= fit
            && glyphs[word_start - 1].glyph.code_point == 0x20;
        if !spaced {
            let lead = glyphs[word_start].glyph.code_point;
            if word_start <= fill_end
                && word_start > start
                && is_cjk(glyphs[word_start - 1].glyph.code_point)
                && !is_opening(glyphs[word_start - 1].glyph.code_point)
                && is_ascii_terminal(lead)
                && can_break(glyphs, start, word_start - 1, to, false)
            {
                if word_start > start + 1
                    && is_western(&glyphs[word_start - 2])
                    && units(&glyphs[word_start], den) - slack
                        > units(&glyphs[word_start - 2], den) / 2
                {
                    return 0;
                }
                let room_cjk = mark_room(glyphs, start, end, den, -1, false, true, false, false);
                let budget_cjk = budget(glyphs, start, end, den, ctx);
                return (room_cjk - budget_cjk).max(0);
            }
            if !(word_start >= start + 2
                && word_start - 2 <= fit
                && is_opening(glyphs[word_start - 1].glyph.code_point)
                && glyphs[word_start - 2].glyph.code_point == 0x20)
            {
                return 0;
            }
        }
    }

    let floor = if cluster {
        CLUSTER_MARK_FLOOR_PER_MILLE
    } else {
        -1
    };
    let room = mark_room(glyphs, start, end, den, floor, false, true, false, false)
        + western_gap_give(glyphs, start, end, den)
        + latin_cjk_gap(glyphs, start, end, den);
    let b = budget(glyphs, start, end, den, ctx);
    (room - b).max(0)
}

#[allow(clippy::too_many_arguments)]
fn mark_room(
    glyphs: &[Measured],
    start: usize,
    end: usize,
    den: i128,
    floor_per_mille: i32,
    spaces: bool,
    widened: bool,
    skip_latin_brackets: bool,
    openers_only: bool,
) -> i128 {
    if end <= start {
        return 0;
    }
    let count = end - start;
    let floor = if floor_per_mille < 0 {
        MARK_FLOOR_PER_MILLE
    } else {
        floor_per_mille
    };
    let last = count - 1;
    let mut slots: Vec<Vec<usize>> = vec![Vec::new(); count];

    for i in 0..last {
        if spaces && is_space_billable(glyphs, start + i, widened) {
            slots[i].push(i);
            continue;
        }
        if !is_compression_mark(&glyphs[start + i]) {
            continue;
        }
        let cp = glyphs[start + i].glyph.code_point;
        if openers_only {
            if !is_opening(cp) || start + i + 1 >= end || !is_western(&glyphs[start + i + 1]) {
                continue;
            }
            let closed = glyphs[start + i + 1..end].iter().any(|g| {
                matches!(
                    gc(g.glyph.code_point),
                    GeneralCategory::ClosePunctuation | GeneralCategory::FinalPunctuation
                )
            });
            if closed {
                continue;
            }
        }
        if i == 0 && is_opening(cp) {
            continue;
        }
        if is_full_width_mark(cp) {
            continue;
        }
        if skip_latin_brackets && is_bracket(cp) {
            let opens = gc(cp) == GeneralCategory::OpenPunctuation;
            let abuts_western = if opens {
                start + i + 1 < end && is_western(&glyphs[start + i + 1])
            } else {
                i > 0 && is_western(&glyphs[start + i - 1])
            };
            if abuts_western {
                continue;
            }
        }
        let slot = if is_opening(cp) && i > 0 { i - 1 } else { i };
        slots[slot].push(i);
    }

    let mut room = 0i128;
    for bills in slots {
        for bill in bills {
            let g = &glyphs[start + bill];
            let give = if is_space_glyph(g) {
                space_give(g)
            } else {
                let sz = g.size_points();
                (g.glyph.width - sz * floor as f64 / 1000.0)
                    .min(sz * (1000 - floor) as f64 / 1000.0)
            };
            if give > 0.0 {
                room += to_milli(give) as i128 * den * UNIT_SCALE;
            }
        }
    }
    room
}

fn western_gap_give(glyphs: &[Measured], start: usize, end: usize, den: i128) -> i128 {
    let mut room = 0i128;
    if end <= start + 2 {
        return 0;
    }
    for i in (start + 1)..(end - 1) {
        if !is_wide_space(&glyphs[i]) {
            continue;
        }
        if !is_western(&glyphs[i - 1]) || !is_western(&glyphs[i + 1]) {
            continue;
        }
        let give = space_give(&glyphs[i]);
        if give > 0.0 {
            room += to_milli(give) as i128 * den * UNIT_SCALE;
        }
    }
    room
}

fn trailing_run_gap_give(glyphs: &[Measured], start: usize, from: usize, den: i128) -> i128 {
    let mut room = 0i128;
    let mut i = from;
    while i > start + 1 {
        i -= 1;
        if is_plain_space(&glyphs[i]) {
            if !is_western(&glyphs[i - 1]) && !is_plain_space(&glyphs[i - 1]) {
                break;
            }
            let give = space_give(&glyphs[i]);
            if give > 0.0 {
                room += to_milli(give) as i128 * den * UNIT_SCALE;
            }
            continue;
        }
        if !is_western(&glyphs[i]) {
            break;
        }
    }
    room
}

fn latin_cjk_plain_gap_give(glyphs: &[Measured], start: usize, end: usize, den: i128) -> i128 {
    let mut room = 0i128;
    for i in (start + 1)..end {
        let g = &glyphs[i];
        if !is_wide_space(g) || is_monospace_space(g) || g.cjk_space_extra_milli > 9 {
            continue;
        }
        if i + 1 >= glyphs.len()
            || !is_western(&glyphs[i - 1])
            || !is_east_asian_text(Some(&glyphs[i + 1]))
        {
            continue;
        }
        let give = space_give(g);
        if give > 0.0 {
            room += to_milli(give) as i128 * den * UNIT_SCALE;
        }
    }
    room
}

fn latin_cjk_gap(glyphs: &[Measured], start: usize, end: usize, den: i128) -> i128 {
    let mut room = 0i128;
    if end <= start + 2 {
        return 0;
    }
    for i in (start + 1)..(end - 1) {
        if !is_monospace_space(&glyphs[i]) || !is_western(&glyphs[i - 1]) {
            continue;
        }
        if !is_east_asian_text(Some(&glyphs[i + 1])) {
            continue;
        }
        let give = space_give(&glyphs[i]);
        if give > 0.0 {
            room += to_milli(give) as i128 * den * UNIT_SCALE;
        }
    }
    room
}

fn monospace_gap_give(glyphs: &[Measured], start: usize, end: usize, den: i128) -> i128 {
    let mut room = 0i128;
    if end <= start + 1 {
        return 0;
    }
    for i in start..(end - 1) {
        let g = &glyphs[i];
        if !is_monospace_space(g) || !is_plain_space(g) {
            continue;
        }
        if !(i > start
            && is_western(&glyphs[i - 1])
            && is_east_asian_text(Some(&glyphs[i + 1])))
        {
            continue;
        }
        let give = space_give(g);
        if give > 0.0 {
            room += to_milli(give) as i128 * den * UNIT_SCALE;
        }
    }
    room
}

fn plain_space_give(glyphs: &[Measured], start: usize, end: usize, den: i128) -> i128 {
    let mut room = 0i128;
    if end <= start + 1 {
        return 0;
    }
    for i in start..(end - 1) {
        let g = &glyphs[i];
        if !is_plain_space(g) {
            continue;
        }
        if is_monospace_space(g)
            && !(i > start
                && is_western(&glyphs[i - 1])
                && is_east_asian_text(Some(&glyphs[i + 1])))
        {
            continue;
        }
        let give = space_give(g);
        if give > 0.0 {
            room += to_milli(give) as i128 * den * UNIT_SCALE;
        }
    }
    room
}

fn trailing_word_run(glyphs: &[Measured], start: usize, end: usize) -> bool {
    if end <= start {
        return false;
    }
    let mut i = end - 1;
    while i > start && is_western(&glyphs[i - 1]) {
        i -= 1;
    }
    let word = glyphs[i..end]
        .iter()
        .filter(|g| is_word_glyph(g.glyph.code_point))
        .count();
    word >= WORD_RUN_MIN
}

fn pixel_purse_buys(glyphs: &[Measured], start: usize, end: usize) -> bool {
    if end <= start {
        return false;
    }
    let mut last = end - 1;
    while last > start && is_hanging_mark(&glyphs[last]) {
        last -= 1;
    }
    if last == start && is_hanging_mark(&glyphs[start]) {
        return false;
    }
    is_cjk_text(glyphs[last].glyph.code_point) || is_western(&glyphs[last])
}

fn hangs(glyphs: &[Measured], start: usize, end: usize) -> bool {
    if end <= start || !is_hanging_mark(&glyphs[end - 1]) {
        return false;
    }
    matches!(cluster_length(glyphs, start, end), 1..=3)
}

fn cluster_length(glyphs: &[Measured], start: usize, end: usize) -> usize {
    let mut count = 0usize;
    let mut i = end;
    while i > start && is_hanging_mark(&glyphs[i - 1]) {
        count += 1;
        i -= 1;
    }
    count
}

fn can_break(
    glyphs: &[Measured],
    start: usize,
    end: usize,
    to: usize,
    relax_ascii_closing: bool,
) -> bool {
    if end <= start {
        return false;
    }
    if end >= to {
        return true;
    }
    let previous = glyphs[end - 1].glyph.code_point;
    let next = glyphs[end].glyph.code_point;
    if next == 0x00AD {
        return true;
    }
    if is_western(&glyphs[end - 1])
        && is_western(&glyphs[end])
        && !(relax_ascii_closing
            && end + 1 >= to
            && is_ascii_closing_bracket(next)
            && is_opened_by_cjk_bracket(glyphs, start, end))
    {
        return false;
    }
    if is_combining_mark(next) {
        return false;
    }
    if matches!(next, 0x2014 | 0x2015) {
        return false;
    }
    if is_opening(previous) && end > start + 1 {
        return false;
    }
    if is_closing(next)
        && !is_space(next)
        && !((0x21..=0x7E).contains(&next) && is_cjk(previous) && !is_ascii_terminal(next))
        && !(relax_ascii_closing
            && end + 1 >= to
            && is_ascii_closing_bracket(next)
            && is_western(&glyphs[end - 1])
            && is_opened_by_cjk_bracket(glyphs, start, end))
    {
        return false;
    }
    if is_space(next) {
        let mut after = end;
        while after < to && is_space(glyphs[after].glyph.code_point) {
            if is_no_break_space(glyphs[after].glyph.code_point) {
                return false;
            }
            after += 1;
        }
        if after < to {
            let head = glyphs[after].glyph.code_point;
            if is_closing(head)
                && (head >= 0x80 || is_ascii_terminal(head))
                && !(relax_ascii_closing
                    && after + 1 >= to
                    && is_opened_by_cjk_bracket(glyphs, start, end))
            {
                return false;
            }
        }
    }
    if is_closing(previous)
        && !is_western(&glyphs[end - 1])
        && !is_hanging_mark(&glyphs[end - 1])
        && !is_postfix_sign(previous)
    {
        return false;
    }
    if is_closing(previous) && cluster_length(glyphs, start, end) >= 4 {
        return false;
    }
    if is_no_break_space(previous) || is_no_break_space(next) {
        return false;
    }
    true
}

fn layout_total(glyphs: &[Measured], den: i128) -> i128 {
    glyphs.iter().map(|g| units(g, den)).sum()
}

fn compress(glyphs: &mut [Measured], available: f64, den: i128) {
    let n = glyphs.len();
    if n == 0 {
        return;
    }
    let cluster = if is_hanging_mark(&glyphs[n - 1]) {
        1
    } else {
        0
    };
    let hang = if cluster > 0 {
        glyphs[n - 1].size_points() / 2.0
    } else {
        0.0
    };
    let drawn_before = points(layout_total(glyphs, den), den);
    let overflow_points = drawn_before - available - hang;
    if overflow_points <= 0.0 {
        return;
    }

    let last = if cluster > 0 { n - cluster } else { n - 1 };
    let mut slots: Vec<usize> = Vec::new();
    let mut bills: Vec<Vec<usize>> = Vec::new();
    let mut shares: Vec<Vec<usize>> = Vec::new();
    let mut share_count = 0usize;

    let mark_bills = glyphs[..last].iter().any(is_compression_mark);
    let mut lead_end = 0usize;
    while lead_end < last && is_space_glyph(&glyphs[lead_end]) {
        lead_end += 1;
    }

    for i in 0..last {
        if !mark_bills && is_plain_space(&glyphs[i]) && i >= lead_end {
            slots.push(i);
            bills.push(vec![i]);
            shares.push(vec![share_count]);
            share_count += 1;
            continue;
        }
        if !is_compression_mark(&glyphs[i]) {
            continue;
        }
        let cp = glyphs[i].glyph.code_point;
        if i == 0 && is_opening(cp) {
            continue;
        }
        if is_full_width_mark(cp) {
            continue;
        }
        let slot = if is_opening(cp) && i > 0 { i - 1 } else { i };
        if let Some(at) = slots.iter().position(|&s| s == slot) {
            bills[at].push(i);
            shares[at].push(share_count);
            share_count += 1;
        } else {
            slots.push(slot);
            bills.push(vec![i]);
            shares.push(vec![share_count]);
            share_count += 1;
        }
    }
    if slots.is_empty() || share_count == 0 {
        return;
    }

    let mut base_width = vec![0.0f64; slots.len()];
    let mut base_trim = vec![0.0f64; slots.len()];
    let mut room = vec![0.0f64; slots.len()];
    let mut max_share = 0.0f64;

    for k in 0..slots.len() {
        base_width[k] = glyphs[slots[k]].glyph.width;
        base_trim[k] = glyphs[slots[k]].glyph.trim;
        let mut slot_room = 0.0f64;
        for &b in &bills[k] {
            let src = &glyphs[b];
            slot_room += if is_space_glyph(src) {
                space_give(src)
            } else {
                src.glyph.width - src.size_points() / 2.0
            };
        }
        room[k] = slot_room;
        let per_share = slot_room / shares[k].len() as f64;
        if per_share > max_share {
            max_share = per_share;
        }
    }
    if max_share <= 0.0 {
        return;
    }

    let total_steps = (overflow_points / DRAWN_GRID + 1e-9).floor() as i32;
    if total_steps <= 0 {
        return;
    }
    let sc = share_count as i32;
    let base_steps = total_steps / sc;
    let rem_steps = total_steps % sc;

    for k in 0..slots.len() {
        let mut steps = 0i32;
        for &j in &shares[k] {
            let jj = j as i32;
            steps += base_steps + (((jj + 1) * rem_steps) / sc - (jj * rem_steps) / sc);
        }
        let cap = (room[k] / DRAWN_GRID + 1e-9).floor() as i32;
        steps = steps.clamp(0, cap);
        let give = steps as f64 * DRAWN_GRID;
        glyphs[slots[k]].glyph.width = base_width[k] - give;
        glyphs[slots[k]].glyph.trim = base_trim[k] + give;
    }
}

pub fn append_soft_break_spaces(pages: &mut [super::layout::PdfPageLayout], fonts: &FontSet) {
    for page in pages.iter_mut() {
        for line in &mut page.lines {
            append_soft_break_space(line, fonts);
        }
        for table in &mut page.tables {
            for row in &mut table.rows {
                for cell in &mut row.cells {
                    clip_cell_terminators(cell);
                    clip_cell_kept_whitespace(cell);
                    clip_cell_overrun_spaces(cell);
                }
            }
        }
    }
}

fn append_soft_break_space(line: &mut LayoutLine, fonts: &FontSet) {
    if !line.ends_with_soft_break || line.glyphs.is_empty() {
        return;
    }
    let last = line.glyphs.last().unwrap();
    let mut style = last.style.clone();
    let preferred = fonts.for_run(&style);
    let font = fonts.resolve(&preferred, 0x20);
    let blank = font.glyph_for(0x20);
    if blank <= 0 {
        return;
    }
    if style.superscript || style.subscript {
        style.text = String::new();
        style.superscript = false;
        style.subscript = false;
    }
    let width = font.width_for(blank, asked_size(style.font_size));
    let trim = font.width_for(blank, style.font_size) - width;
    line.glyphs.push(LayoutGlyph {
        font,
        glyph_id: blank,
        code_point: 0x20,
        draw_code_point: 0,
        width,
        snap_extra: trim,
        trim,
        ink_width: 0.0,
        ink_left: 0.0,
        style,
        cjk_space: false,
        kept_whitespace: false,
        is_terminator: true,
        skip_draw: false,
        draw_size: 0.0,
        raise: 0.0,
    });
}

fn drawn_pen(line: &LayoutLine, count: usize) -> f64 {
    let mut origin = 0.0f64;
    let mut prev_target = 0.0f64;
    for glyph in line.glyphs.iter().take(count) {
        origin += glyph.width;
        let target = if !(is_cjk(glyph.code_point) || glyph.cjk_space) {
            prev_target + glyph.width
        } else {
            (origin * 1.0001 / DRAWN_GRID - 1e-9).ceil() * DRAWN_GRID
        };
        prev_target = target;
    }
    prev_target
}

fn is_hanging_code_point(cp: u32) -> bool {
    is_closing(cp)
        && !is_postfix_sign(cp)
        && matches!(cp, 0x3000..=0x303F | 0xFF00..=0xFFEF)
}

fn clip_cell_terminators(cell: &mut super::layout::LayoutTableCell) {
    for line in &mut cell.lines {
        let Some(last) = line.glyphs.last() else {
            continue;
        };
        if !last.is_terminator {
            continue;
        }
        let n = line.glyphs.len() - 1;
        let pen = line.x + line.width - last.width;
        if pen < cell.right - 0.05 {
            continue;
        }
        if n > 0 && is_hanging_code_point(line.glyphs[n - 1].code_point) {
            let squeezed = line.glyphs[..n]
                .iter()
                .any(|g| g.trim > g.snap_extra + 1e-6);
            if squeezed {
                let mark = &mut line.glyphs[n - 1];
                let half = mark.style.font_size / 2.0;
                let give = half.min(mark.width - half);
                if give > 0.0 {
                    mark.width -= give;
                    mark.trim += give;
                }
            }
        }
        line.glyphs.remove(n);
    }
}

fn clip_cell_kept_whitespace(cell: &mut super::layout::LayoutTableCell) {
    for line in &mut cell.lines {
        let Some(first) = line.glyphs.iter().position(|g| g.kept_whitespace) else {
            continue;
        };
        let squeezed = line.glyphs[..first]
            .iter()
            .any(|g| g.trim > g.snap_extra + 1e-6);
        let slack = if squeezed { DRAWN_GRID } else { 0.02 };
        let pen = line.x + drawn_pen(line, first);
        if pen < cell.right - slack {
            continue;
        }
        line.glyphs.truncate(first);
    }
}

fn clip_cell_overrun_spaces(cell: &mut super::layout::LayoutTableCell) {
    for line in &mut cell.lines {
        let mut cut: Option<usize> = None;
        for i in 0..line.glyphs.len() {
            if !is_space(line.glyphs[i].code_point) {
                cut = None;
                continue;
            }
            if cut.is_none() && line.x + drawn_pen(line, i) >= cell.right {
                cut = Some(i);
            }
        }
        if let Some(cut) = cut {
            line.glyphs.truncate(cut);
        }
    }
}
