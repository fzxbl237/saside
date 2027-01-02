use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;

use super::breaker::{break_paragraph, CellBreakContext, LayoutLine};
use super::emf::VectorFigure;
use super::font::{FontSet, TrueTypeFont};
use super::model::{
    CellBorder, HAlign, PageSetup, RtfBlock, RtfDocument, RtfParagraph, RtfSection,
    RtfTable, RtfTableCell, RtfTableRow, VAlign, PAGE_NUMBER_CHAR, WORD_DEFAULT_SIZE,
};
use super::tuner::ColumnWidthOverrides;

const DEVICE_PIXEL: f64 = 72.0 / 600.0;
const CELL_INSET_MILLI: i32 = 560;
const CELL_INSET: f64 = CELL_INSET_MILLI as f64 / 1000.0;
const PEN_INSET: f64 = 0.0;
const SECTION_START_SLACK: f64 = 9.0;

#[derive(Clone, Debug)]
pub struct LayoutTableCell {
    pub model: RtfTableCell,
    pub lines: Vec<LayoutLine>,
    pub left: f64,
    pub right: f64,
    pub width: f64,
    pub y: f64,
    pub height: f64,
    pub content_height: f64,
    pub top_border: f64,
    pub bottom_border: f64,
    pub top_border_merged: bool,
    pub pad_left: f64,
    pub pad_right: f64,
    pub pad_top: f64,
    pub pad_bottom: f64,
    pub v_align: VAlign,
    pub background: i32,
}

#[derive(Clone, Debug)]
pub struct LayoutTableRow {
    pub model: RtfTableRow,
    pub cells: Vec<LayoutTableCell>,
    pub y: f64,
    pub height: f64,
    pub header: bool,
}

#[derive(Clone, Debug, Default)]
pub struct LayoutTable {
    pub rows: Vec<LayoutTableRow>,
    pub x: f64,
    pub width: f64,
}

#[derive(Clone, Debug)]
pub struct LayoutRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub color: i32,
    pub is_border: bool,
}

#[derive(Clone, Debug)]
pub struct LayoutImage {
    pub data: Option<Vec<u8>>,
    pub figure: Option<VectorFigure>,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Clone, Debug)]
pub struct PdfPageLayout {
    pub width: f64,
    pub height: f64,
    pub lines: Vec<LayoutLine>,
    pub tables: Vec<LayoutTable>,
    pub rects: Vec<LayoutRect>,
    pub images: Vec<LayoutImage>,
}

impl PdfPageLayout {
    fn new(width: f64, height: f64) -> Self {
        Self {
            width,
            height,
            lines: Vec::new(),
            tables: Vec::new(),
            rects: Vec::new(),
            images: Vec::new(),
        }
    }
}

pub(crate) const BOUND_SNAP_TWIPS: i32 = 10;

pub(crate) fn snap_twips(v: i32) -> i32 {
    ((v + BOUND_SNAP_TWIPS / 2) / BOUND_SNAP_TWIPS) * BOUND_SNAP_TWIPS
}

pub(crate) fn match_bound_index(bounds: &[i32], twips: i32) -> Option<usize> {
    if let Ok(i) = bounds.binary_search(&twips) {
        return Some(i);
    }
    let mut best: Option<(usize, i32)> = None;
    for (i, &b) in bounds.iter().enumerate() {
        let diff = (b - twips).abs();
        if diff <= BOUND_SNAP_TWIPS && best.is_none_or(|(_, d)| diff < d) {
            best = Some((i, diff));
        }
    }
    best.map(|(i, _)| i)
}

/// 判断某一行是否属于主体表格行（或与主体列边界严格对齐的跨列合并表头行）。
pub(crate) fn is_body_aligned_row(row: &RtfTableRow, body_bounds: &[i32]) -> bool {
    if body_bounds.len() < 3 || row.cells.len() < 2 {
        return false;
    }
    let mut positive_cells = 0usize;
    for cell in &row.cells {
        if cell.right_twips <= 0 {
            continue;
        }
        positive_cells += 1;
        match match_bound_index(&body_bounds[1..], cell.right_twips) {
            Some(_) => {}
            None => return false,
        }
    }
    positive_cells >= 2
}

/// 从可能包含标题行、页码行、脚注行的单个 `RtfTable` 中识别主体表格的列边界与最小列宽。
pub(crate) fn extract_body_bounds_and_mins(table: &RtfTable) -> (Vec<i32>, Vec<i32>) {
    // 统计各多列行的量化列边界模式，按 (行数 × 列数, 列数) 选出主体列网格。
    let mut patterns: HashMap<Vec<i32>, (usize, Vec<i32>)> = HashMap::new();
    for row in &table.rows {
        let mut row_bounds = vec![0i32];
        let mut prev = 0i32;
        for cell in &row.cells {
            if cell.right_twips > prev {
                row_bounds.push(cell.right_twips);
                prev = cell.right_twips;
            }
        }
        let col_count = row_bounds.len().saturating_sub(1);
        if col_count < 2 {
            continue;
        }
        let snapped: Vec<i32> = row_bounds.iter().map(|&b| snap_twips(b)).collect();
        patterns
            .entry(snapped)
            .and_modify(|(cnt, _)| *cnt += 1)
            .or_insert((1, row_bounds));
    }

    let Some((_, body_bounds)) = patterns
        .into_values()
        .max_by_key(|(cnt, bounds)| {
            let cols = bounds.len().saturating_sub(1);
            (cnt.saturating_mul(cols), cols)
        })
    else {
        return extract_bounds_and_mins(table);
    };

    let mut min = vec![20i32; body_bounds.len().saturating_sub(1)];
    for row in &table.rows {
        if !is_body_aligned_row(row, &body_bounds) {
            continue;
        }
        let mut left = 0i32;
        for cell in &row.cells {
            let right = cell.right_twips;
            if right <= left {
                continue;
            }
            if let (Some(li), Some(ri)) = (
                match_bound_index(&body_bounds, left),
                match_bound_index(&body_bounds, right),
            ) {
                if ri == li + 1 && cell.pad_right_flag == 3 {
                    let pad = (cell.pad_right.max(0.0) * 20.0).round_ties_even() as i32;
                    if pad + 20 > min[li] {
                        min[li] = pad + 20;
                    }
                }
            }
            left = right;
        }
    }
    (body_bounds, min)
}

pub(crate) fn extract_bounds_and_mins(table: &RtfTable) -> (Vec<i32>, Vec<i32>) {
    let mut set = BTreeSet::new();
    set.insert(0);
    for row in &table.rows {
        for cell in &row.cells {
            if cell.right_twips > 0 {
                set.insert(cell.right_twips);
            }
        }
    }
    let bounds: Vec<i32> = set.into_iter().collect();
    let mut min = vec![20i32; bounds.len().saturating_sub(1)];
    for row in &table.rows {
        let mut left = 0i32;
        for cell in &row.cells {
            let right = cell.right_twips;
            if right <= left {
                continue;
            }
            if let (Ok(li), Ok(ri)) = (
                bounds.binary_search(&left),
                bounds.binary_search(&right),
            ) {
                if ri == li + 1 && cell.pad_right_flag == 3 {
                    let pad = (cell.pad_right.max(0.0) * 20.0).round_ties_even() as i32;
                    if pad + 20 > min[li] {
                        min[li] = pad + 20;
                    }
                }
            }
            left = right;
        }
    }
    (bounds, min)
}

struct TableGrid {
    bounds: Vec<i32>,
    x: Vec<f64>,
    body_override: Option<(Vec<i32>, Vec<f64>)>,
}

impl TableGrid {
    fn new(table: &RtfTable) -> Self {
        Self::new_with_overrides(table, None)
    }

    fn new_with_overrides(table: &RtfTable, overrides: Option<&ColumnWidthOverrides>) -> Self {
        let (bounds, min) = extract_bounds_and_mins(table);
        let mut x = vec![0.0f64; bounds.len()];
        for i in 1..bounds.len() {
            x[i] = x[i - 1] + (bounds[i] - bounds[i - 1]).max(min[i - 1]) as f64 / 20.0;
        }

        let body_override = overrides.and_then(|ov| {
            let (body_bounds, body_mins) = extract_body_bounds_and_mins(table);
            let ow = ov.lookup(&body_bounds)?;
            let mut bx = vec![0.0f64; body_bounds.len()];
            for i in 1..body_bounds.len() {
                bx[i] = bx[i - 1] + ow[i - 1].max(body_mins[i - 1]) as f64 / 20.0;
            }
            Some((body_bounds, bx))
        });

        Self {
            bounds,
            x,
            body_override,
        }
    }

    fn orig_x(&self, twips: i32) -> f64 {
        if twips <= 0 {
            return 0.0;
        }
        match self.bounds.binary_search(&twips) {
            Ok(i) => self.x[i],
            Err(_) => twips as f64 / 20.0,
        }
    }

    fn x_for_row(&self, row: &RtfTableRow, twips: i32) -> f64 {
        if twips <= 0 {
            return 0.0;
        }
        if let Some((ref body_bounds, ref bx)) = self.body_override {
            if is_body_aligned_row(row, body_bounds) {
                if let Some(idx) = match_bound_index(body_bounds, twips) {
                    return bx[idx];
                }
            }
        }
        self.orig_x(twips)
    }

    fn width(&self, row: &RtfTableRow) -> f64 {
        row.cells
            .last()
            .map_or(0.0, |c| self.x_for_row(row, c.right_twips))
    }
}

/// 返回表格主体列在页面坐标系中的起始 X、各主体原子列边界 X（单位：pt）以及主体列边界签名（twips）。
pub fn table_column_edges_pt(
    table: &RtfTable,
    setup: &PageSetup,
    overrides: Option<&ColumnWidthOverrides>,
) -> (f64, Vec<f64>, Vec<i32>) {
    let (body_bounds, body_mins) = extract_body_bounds_and_mins(table);
    let override_widths = overrides.and_then(|ov| ov.lookup(&body_bounds));
    let mut rel_x = vec![0.0f64; body_bounds.len()];
    for i in 1..body_bounds.len() {
        let col_twips = match override_widths {
            Some(ow) => ow[i - 1].max(body_mins[i - 1]),
            None => (body_bounds[i] - body_bounds[i - 1]).max(body_mins[i - 1]),
        };
        rel_x[i] = rel_x[i - 1] + col_twips as f64 / 20.0;
    }
    let table_x = setup.left() + table.left_offset;
    let body_width = setup.text_width();
    let row_width = rel_x.last().copied().unwrap_or(0.0);
    let x0 = if table.alignment == HAlign::Center && row_width < body_width {
        table_x + (body_width - row_width) / 2.0
    } else {
        table_x
    };
    let edges = rel_x.iter().map(|dx| x0 + dx).collect();
    (x0, edges, body_bounds)
}

pub fn empty_face(
    line: Option<&LayoutLine>,
    paragraph: &RtfParagraph,
    fonts: &FontSet,
) -> Arc<TrueTypeFont> {
    let num = line
        .and_then(|l| l.empty_font_number)
        .or(paragraph.empty_font_number)
        .unwrap_or(0);
    fonts.for_font(num, false, false)
}

pub fn empty_height(face: &TrueTypeFont, size: f64) -> f64 {
    let h = if face.is_east_asian {
        face.east_asian_line_height_for(size)
    } else {
        face.line_height_for(size)
    };
    if h > 0.0 {
        h
    } else {
        DEVICE_PIXEL
    }
}

fn exact_baseline(height: f64) -> f64 {
    (height * 0.8 / DEVICE_PIXEL - 1e-9).ceil() * DEVICE_PIXEL
}

fn device_ceil(points: f64) -> f64 {
    (points / DEVICE_PIXEL - 1e-9).ceil() * DEVICE_PIXEL
}

fn device_round(points: f64) -> f64 {
    (points / DEVICE_PIXEL).round() * DEVICE_PIXEL
}

fn quantize_row(value: f64) -> f64 {
    (value / DEVICE_PIXEL).round_ties_even() * DEVICE_PIXEL
}

fn drawn_size(size_points: f64) -> f64 {
    (size_points * 600.0 / 72.0).round_ties_even() * 72.0 / 600.0
}

fn auto_line_height(ascent: f64, descent: f64) -> f64 {
    device_ceil(ascent) + device_ceil(descent)
}

fn empty_line_height(paragraph: &RtfParagraph, fonts: &FontSet) -> f64 {
    if let Some(spacing) = paragraph.line_spacing_points {
        if spacing > 0.0 {
            return spacing;
        }
    }
    let size = paragraph.empty_font_size.unwrap_or(WORD_DEFAULT_SIZE);
    let face = empty_face(None, paragraph, fonts);
    empty_height(&face, size)
}

fn has_text(paragraph: &RtfParagraph) -> bool {
    paragraph
        .runs
        .iter()
        .any(|r| r.image.is_none() && r.figure.is_none() && !r.text.is_empty())
}

fn band_has_page_number(blocks: &[RtfBlock]) -> bool {
    let in_para = |p: &RtfParagraph| p.runs.iter().any(|r| r.text.contains(PAGE_NUMBER_CHAR));
    for block in blocks {
        match block {
            RtfBlock::Paragraph(p) if in_para(p) => return true,
            RtfBlock::Table(t) => {
                for row in &t.rows {
                    for cell in &row.cells {
                        if cell.paragraphs.iter().any(in_para) {
                            return true;
                        }
                    }
                }
            }
            _ => {}
        }
    }
    false
}

fn table_pad(explicit_points: f64, flag: i32, row_spacing_points: f64) -> f64 {
    let value = match flag {
        0 => 0.0,
        1 | 3 => row_spacing_points,
        _ => explicit_points,
    };
    value.max(0.0)
}

fn measure_line(line: &mut LayoutLine, fonts: &FontSet, paragraph: &RtfParagraph) -> f64 {
    if line.empty_line_height > 0.0 {
        line.height = line.empty_line_height;
        line.descent = 0.0;
        line.baseline_offset = line.height;
        return line.height;
    }
    if line.glyphs.is_empty() {
        let face = empty_face(Some(line), paragraph, fonts);
        let size = line
            .empty_font_size
            .or(paragraph.empty_font_size)
            .unwrap_or(WORD_DEFAULT_SIZE);
        let empty_spacing = paragraph.line_spacing_points.filter(|&s| s > 0.0);
        line.height = empty_spacing.unwrap_or_else(|| empty_height(&face, size));
        line.baseline_offset = match empty_spacing {
            Some(s) => exact_baseline(s),
            None => {
                line.height
                    - if face.is_east_asian {
                        face.east_asian_descent_for(size)
                    } else {
                        face.descent_for(size)
                    }
            }
        };
        line.descent = line.height - line.baseline_offset;
        return line.height;
    }

    let mut descent = 0.0f64;
    let mut ascent = 0.0f64;
    let mut exact_ascent = 0.0f64;
    let mut exact_descent = 0.0f64;

    for glyph in &line.glyphs {
        let size = drawn_size(glyph.style.font_size);
        let font_height = glyph.font.line_height_for(size);
        let mut font_descent = glyph.font.descent_for(size);
        let mut font_ascent = font_height - font_descent;
        let asked = glyph.style.font_size;
        let asked_ascent = if glyph.font.is_east_asian {
            device_ceil(glyph.font.east_asian_ascent_for(size))
        } else {
            glyph.font.line_height_for(asked) - glyph.font.descent_for(asked)
        };
        let asked_descent = if glyph.font.is_east_asian {
            device_ceil(glyph.font.east_asian_descent_for(size))
        } else {
            glyph.font.descent_for(asked)
        };
        exact_ascent = exact_ascent.max(asked_ascent);
        exact_descent = exact_descent.max(asked_descent);
        if glyph.font.is_east_asian {
            font_ascent = glyph.font.east_asian_ascent_for(size);
            font_descent = glyph.font.east_asian_descent_for(size);
        }
        ascent = ascent.max(font_ascent);
        descent = descent.max(font_descent);
    }

    let exact_spacing = paragraph.line_spacing_points.filter(|&s| s > 0.0);
    let height = exact_spacing.unwrap_or_else(|| auto_line_height(ascent, descent));
    if exact_spacing.is_none() {
        line.exact_height = exact_ascent + exact_descent;
    }
    line.height = height;
    if exact_spacing.is_some() {
        line.baseline_offset = exact_baseline(height);
        line.descent = height - line.baseline_offset;
    } else {
        line.baseline_offset = device_ceil(ascent);
        line.descent = device_round(descent);
    }
    line.width = line.content_width();
    if line.exact_height > 0.0 {
        line.exact_height
    } else {
        height
    }
}

fn aligned_width(line: &LayoutLine) -> f64 {
    let mut end = 0usize;
    while end < line.glyphs.len()
        && !line.glyphs[end].is_terminator
        && !line.glyphs[end].kept_whitespace
    {
        end += 1;
    }
    while end > 0 && matches!(line.glyphs[end - 1].code_point, 0x20 | 0x09 | 0x3000) {
        end -= 1;
    }
    line.glyphs[..end].iter().map(|g| g.width).sum()
}

fn place_line(line: &mut LayoutLine, start: f64, available: f64, y: f64, height: f64) {
    line.y = y;
    line.height = height;
    line.baseline = y + line.baseline_offset;
    line.width = line.content_width();
    let aligned = aligned_width(line);
    line.x = match line.alignment.unwrap_or(HAlign::Left) {
        HAlign::Center => start + ((available - aligned) / 2.0).max(0.0),
        HAlign::Right => start + (available - aligned).max(0.0),
        _ => start,
    };
    for glyph in &mut line.glyphs {
        glyph.raise = if glyph.style.superscript {
            (glyph.style.font_size * glyph.font.superscript_rise * 2.0).round() / 2.0
        } else if glyph.style.subscript {
            let inner = ((glyph.style.font_size * 2.0).round() / 2.0
                * glyph.font.subscript_scale
                * 2.0)
                .round()
                / 2.0;
            -(inner * glyph.font.subscript_offset * 2.0).round() / 2.0
        } else {
            0.0
        };
    }
}

fn layout_band(
    blocks: &[RtfBlock],
    fonts: &FontSet,
    setup: &PageSetup,
    document: &RtfDocument,
    current_page_number: i32,
) -> Band {
    let mut band = Band::default();
    let mut y = 0.0f64;
    for block in blocks {
        match block {
            RtfBlock::Paragraph(paragraph) => {
                let mut lines = Vec::new();
                if paragraph.runs.is_empty() {
                    lines.push(LayoutLine {
                        empty_font_size: paragraph.empty_font_size,
                        empty_font_number: paragraph.empty_font_number,
                        height: empty_line_height(paragraph, fonts),
                        ..LayoutLine::default()
                    });
                } else {
                    let inner =
                        (setup.text_width() - paragraph.left_indent - paragraph.right_indent)
                            .max(1.0);
                    if has_text(paragraph) {
                        lines.extend(break_paragraph(
                            paragraph,
                            fonts,
                            inner,
                            CellBreakContext::BODY,
                            current_page_number,
                        ));
                    }
                }
                y += paragraph.space_before;
                let mut first = true;
                for mut line in lines {
                    let height = measure_line(&mut line, fonts, paragraph);
                    let start = setup.left()
                        + paragraph.left_indent
                        + if first {
                            paragraph.first_line_indent
                        } else {
                            0.0
                        };
                    let available = setup.text_width()
                        - paragraph.left_indent
                        - paragraph.right_indent
                        - if first {
                            paragraph.first_line_indent
                        } else {
                            0.0
                        };
                    place_line(&mut line, start, available, y, height);
                    band.lines.push(line);
                    y += height;
                    first = false;
                }
                place_images_into(
                    paragraph,
                    &mut band.images,
                    setup.left() + paragraph.left_indent,
                    setup.text_width() - paragraph.left_indent - paragraph.right_indent,
                    &mut y,
                    document,
                );
                y += paragraph.space_after;
            }
            RtfBlock::Table(table) => {
                let grid = TableGrid::new(table);
                let table_width = table.rows.first().map_or(0.0, |r| grid.width(r));
                let table_x = setup.left() + table.left_offset;
                let mut laid = LayoutTable {
                    rows: Vec::new(),
                    x: table_x,
                    width: table_width,
                };
                for row in &table.rows {
                    let row_width = grid.width(row);
                    let row_x = if table.alignment == HAlign::Center
                        && row_width < setup.text_width()
                    {
                        table_x + (setup.text_width() - row_width) / 2.0
                    } else {
                        table_x
                    };
                    let mut row_layout = build_row(
                        row,
                        row_x,
                        fonts,
                        Some(&grid),
                        current_page_number,
                    );
                    place_row(&mut row_layout, y);
                    emit_row(
                        &mut band.rects,
                        &mut band.images,
                        &row_layout,
                        document,
                    );
                    y += row_layout.height;
                    laid.rows.push(row_layout);
                }
                band.tables.push(laid);
            }
        }
    }
    band.height = y;
    band
}

fn place_images_into(
    paragraph: &RtfParagraph,
    target: &mut Vec<LayoutImage>,
    left: f64,
    available: f64,
    y: &mut f64,
    _document: &RtfDocument,
) {
    for run in &paragraph.runs {
        if run.image.is_none() && run.figure.is_none() {
            continue;
        }
        let height = run.image_height.max(1.0);
        let width = run.image_width;
        let x = match paragraph.alignment {
            HAlign::Center => left + ((available - width) / 2.0).max(0.0),
            HAlign::Right => left + (available - width).max(0.0),
            _ => left,
        };
        target.push(LayoutImage {
            data: run.image.clone(),
            figure: run.figure.clone(),
            x,
            y: *y,
            width,
            height,
        });
        *y += height;
    }
}

fn build_row(
    row: &RtfTableRow,
    table_x: f64,
    fonts: &FontSet,
    grid: Option<&TableGrid>,
    current_page_number: i32,
) -> LayoutTableRow {
    let mut cells: Vec<LayoutTableCell> = Vec::with_capacity(row.cells.len());
    let mut left = table_x;
    let mut height = 0.0f64;

    for model in &row.cells {
        let right = table_x
            + match grid {
                Some(g) => g.x_for_row(row, model.right_twips),
                None => model.right_twips as f64 / 20.0,
            };
        let width = (right - left).max(0.0);
        let pad_left = model.pad_left.max(0.0);
        let pad_right = model.pad_right.max(0.0);
        let pad_top = table_pad(model.pad_top, model.pad_top_flag, row.cell_spacing_points);
        let pad_bottom = table_pad(
            model.pad_bottom,
            model.pad_bottom_flag,
            row.cell_spacing_points,
        );
        let first_cell = cells.is_empty();
        let psi = if row.cell_gap { CELL_INSET } else { 0.0 };
        let margin = if row.cell_gap && row.cell_spacing_points > 0.0 {
            row.cell_spacing_points
        } else {
            0.0
        };
        let fit_width = if margin > 0.0 {
            (width - 2.0 * margin).max(0.0)
        } else if grid.is_none() && first_cell {
            width + psi
        } else {
            width
        };
        let clip_milli = if margin > 0.0 || !row.cell_gap || first_cell {
            0
        } else {
            CELL_INSET_MILLI
        };
        let inner = (fit_width - pad_left - pad_right).max(1.0);
        let ctx = CellBreakContext {
            clip_milli,
            scoped: true,
        };
        let start_x = left
            + if margin > 0.0 {
                margin
            } else if first_cell {
                0.0
            } else {
                PEN_INSET
            }
            + pad_left;

        let mut lines_out = Vec::new();
        let mut content = 0.0f64;
        for paragraph in &model.paragraphs {
            let inner_width = (inner - paragraph.left_indent - paragraph.right_indent).max(1.0);
            let lines = if paragraph.runs.is_empty() {
                vec![LayoutLine {
                    empty_font_size: paragraph.empty_font_size,
                    empty_font_number: paragraph.empty_font_number,
                    height: empty_line_height(paragraph, fonts),
                    ..LayoutLine::default()
                }]
            } else {
                break_paragraph(paragraph, fonts, inner_width, ctx, current_page_number)
            };
            content += paragraph.space_before;
            let mut first = true;
            let mut anchor = content;
            for mut line in lines {
                let exact = measure_line(&mut line, fonts, paragraph);
                let line_start = start_x
                    + paragraph.left_indent
                    + if first {
                        paragraph.first_line_indent
                    } else {
                        0.0
                    };
                let available = inner
                    - paragraph.left_indent
                    - paragraph.right_indent
                    - if first {
                        paragraph.first_line_indent
                    } else {
                        0.0
                    };
                let (top, drawn) = if line.exact_height > 0.0 {
                    let offset = quantize_row(content - anchor);
                    (
                        anchor + offset,
                        quantize_row(content + exact - anchor) - offset,
                    )
                } else {
                    anchor = content;
                    (content, exact)
                };
                let mut place = line_start;
                if margin <= 0.0
                    && !first_cell
                    && row.cell_gap
                    && matches!(line.alignment, Some(HAlign::Center | HAlign::Right))
                {
                    place -= PEN_INSET;
                }
                place_line(&mut line, place, available, top, drawn);
                lines_out.push(line);
                content += exact;
                first = false;
            }
            content += paragraph.space_after;
        }

        let rule = if model.border_bottom.set {
            model.border_bottom.advance()
        } else if row.border.set {
            row.border.advance()
        } else {
            0.0
        };
        let reserve = if rule > 0.0 {
            (rule / DEVICE_PIXEL).round_ties_even() * DEVICE_PIXEL
        } else {
            0.0
        };
        let top_rule = if model.border_top.set {
            model.border_top.advance()
        } else {
            0.0
        };
        let top_reserve = if top_rule > 0.0 {
            (top_rule / DEVICE_PIXEL).round_ties_even() * DEVICE_PIXEL
        } else {
            0.0
        };
        let cell_height = pad_top + content + top_reserve + reserve + pad_bottom;
        height = height.max(cell_height);
        cells.push(LayoutTableCell {
            model: model.clone(),
            lines: lines_out,
            left,
            right,
            width,
            y: 0.0,
            height: 0.0,
            content_height: content,
            top_border: top_reserve,
            bottom_border: reserve,
            top_border_merged: false,
            pad_left,
            pad_right,
            pad_top,
            pad_bottom,
            v_align: model.v_align,
            background: model.background_index,
        });
        left = right;
    }

    if height <= 0.0 {
        height = fonts.default.line_height_for(10.0);
    }
    LayoutTableRow {
        model: row.clone(),
        cells,
        y: 0.0,
        height,
        header: row.header,
    }
}

fn border_reserve(border: CellBorder) -> f64 {
    if border.set && border.advance() > 0.0 {
        (border.advance() / DEVICE_PIXEL).round_ties_even() * DEVICE_PIXEL
    } else {
        0.0
    }
}

struct AboveRow {
    cell_bottoms: Vec<bool>,
}

impl AboveRow {
    fn from_row(row: &LayoutTableRow) -> Self {
        Self {
            cell_bottoms: row
                .cells
                .iter()
                .map(|c| c.model.border_bottom.set && c.model.border_bottom.advance() > 0.0)
                .collect(),
        }
    }
}

fn merge_top_border(above: Option<&AboveRow>, row: &mut LayoutTableRow) {
    for cell in &mut row.cells {
        cell.top_border = border_reserve(cell.model.border_top);
        cell.top_border_merged = false;
    }
    let Some(prev) = above else {
        return;
    };
    if prev.cell_bottoms.len() != row.cells.len() {
        return;
    }
    for (i, cell) in row.cells.iter_mut().enumerate() {
        if !prev.cell_bottoms[i] {
            continue;
        }
        if !cell.model.border_top.set {
            continue;
        }
        cell.top_border = 0.0;
        cell.top_border_merged = true;
    }
    let mut height = 0.0f64;
    for cell in &row.cells {
        height = height.max(
            cell.pad_top
                + cell.content_height
                + cell.top_border
                + cell.bottom_border
                + cell.pad_bottom,
        );
    }
    if height > 0.0 {
        row.height = height;
    }
}

fn snap_row(row: &mut LayoutTableRow, y: f64) {
    let top = quantize_row(y);
    let bottom = quantize_row(y + row.height);
    let height = (bottom - top).max(DEVICE_PIXEL);
    row.y = top;
    row.height = height;
}

fn place_row(row: &mut LayoutTableRow, y: f64) {
    row.y = y;
    for cell in &mut row.cells {
        cell.y = y;
        cell.height = row.height;
        let content = cell.content_height;
        let mut cursor = y + cell.top_border + cell.pad_top;
        if cell.v_align == VAlign::Bottom {
            cursor = y + row.height - cell.pad_bottom - cell.bottom_border - content;
            if let Some(last) = cell.lines.last() {
                cursor += last.y + last.height - last.baseline - last.descent;
            }
        } else if cell.v_align == VAlign::Center {
            cursor = y + cell.top_border
                + (row.height - cell.top_border - cell.bottom_border - content) / 2.0;
        }
        let offset = cursor;
        for line in &mut cell.lines {
            line.y += offset;
            line.baseline += offset;
        }
    }
}

fn emit_row(
    rects: &mut Vec<LayoutRect>,
    _images: &mut Vec<LayoutImage>,
    row: &LayoutTableRow,
    document: &RtfDocument,
) {
    for cell in &row.cells {
        if cell.background > 0 && cell.width > 0.0 {
            rects.push(LayoutRect {
                x: cell.left,
                y: row.y + cell.top_border,
                width: cell.width,
                height: row.height - cell.top_border - cell.bottom_border,
                color: document.color(cell.background),
                is_border: false,
            });
        }
        let model = &cell.model;
        if model.border_top.set && model.border_top.width > 0.0 && !cell.top_border_merged {
            add_border(rects, cell.left, row.y, cell.width, model.border_top, document, false);
        }
        if model.border_bottom.set && model.border_bottom.width > 0.0 {
            add_border(
                rects,
                cell.left,
                row.y + row.height,
                cell.width,
                model.border_bottom,
                document,
                true,
            );
        }
        if model.border_left.set && model.border_left.width > 0.0 {
            add_border_vertical(
                rects,
                cell.left,
                row.y,
                row.height,
                model.border_left,
                document,
            );
        }
        if model.border_right.set && model.border_right.width > 0.0 {
            add_border_vertical(
                rects,
                cell.right,
                row.y,
                row.height,
                model.border_right,
                document,
            );
        }
    }
    if row.model.border.set && row.model.border.width > 0.0 {
        let width: f64 = row.cells.iter().map(|c| c.width).sum();
        let x = row.cells.first().map_or(0.0, |c| c.left);
        let border = CellBorder {
            set: true,
            width: row.model.border.width,
            color_index: row.model.border.color_index,
            double: row.model.border.double,
        };
        add_border(rects, x, row.y + row.height, width, border, document, true);
    }
}

fn add_border(
    rects: &mut Vec<LayoutRect>,
    x: f64,
    y: f64,
    width: f64,
    border: CellBorder,
    document: &RtfDocument,
    above: bool,
) {
    let outer = if above { y - border.advance() } else { y };
    rects.push(LayoutRect {
        x,
        y: outer,
        width,
        height: border.width,
        color: document.color(border.color_index),
        is_border: true,
    });
    if !border.double {
        return;
    }
    rects.push(LayoutRect {
        x,
        y: outer + 2.0 * border.width,
        width,
        height: border.width,
        color: document.color(border.color_index),
        is_border: true,
    });
}

fn add_border_vertical(
    rects: &mut Vec<LayoutRect>,
    x: f64,
    y: f64,
    height: f64,
    border: CellBorder,
    document: &RtfDocument,
) {
    rects.push(LayoutRect {
        x: x - border.width / 2.0,
        y,
        width: border.width,
        height,
        color: document.color(border.color_index),
        is_border: true,
    });
    if !border.double {
        return;
    }
    rects.push(LayoutRect {
        x: x - border.width / 2.0 + 2.0 * border.width,
        y,
        width: border.width,
        height,
        color: document.color(border.color_index),
        is_border: true,
    });
}

#[derive(Clone, Debug, Default)]
struct Band {
    lines: Vec<LayoutLine>,
    tables: Vec<LayoutTable>,
    rects: Vec<LayoutRect>,
    images: Vec<LayoutImage>,
    height: f64,
}

fn append_band(page: &mut PdfPageLayout, band: &Band, top: f64) {
    for line in &band.lines {
        page.lines.push(shift_line(line, top));
    }
    for table in &band.tables {
        let mut copy = LayoutTable {
            rows: Vec::new(),
            x: table.x,
            width: table.width,
        };
        for row in &table.rows {
            let mut row_copy = LayoutTableRow {
                model: row.model.clone(),
                cells: Vec::new(),
                y: row.y + top,
                height: row.height,
                header: row.header,
            };
            for cell in &row.cells {
                let mut cell_copy = LayoutTableCell {
                    model: cell.model.clone(),
                    lines: Vec::new(),
                    left: cell.left,
                    right: cell.right,
                    width: cell.width,
                    y: cell.y + top,
                    height: cell.height,
                    content_height: cell.content_height,
                    top_border: 0.0,
                    bottom_border: 0.0,
                    top_border_merged: cell.top_border_merged,
                    pad_left: cell.pad_left,
                    pad_right: cell.pad_right,
                    pad_top: cell.pad_top,
                    pad_bottom: cell.pad_bottom,
                    v_align: cell.v_align,
                    background: cell.background,
                };
                for line in &cell.lines {
                    cell_copy.lines.push(shift_line(line, top));
                }
                row_copy.cells.push(cell_copy);
            }
            copy.rows.push(row_copy);
        }
        page.tables.push(copy);
    }
    for rect in &band.rects {
        page.rects.push(LayoutRect {
            x: rect.x,
            y: rect.y + top,
            width: rect.width,
            height: rect.height,
            color: rect.color,
            is_border: false,
        });
    }
    for image in &band.images {
        page.images.push(LayoutImage {
            data: image.data.clone(),
            figure: image.figure.clone(),
            x: image.x,
            y: image.y + top,
            width: image.width,
            height: image.height,
        });
    }
}

fn shift_line(line: &LayoutLine, dy: f64) -> LayoutLine {
    LayoutLine {
        glyphs: line.glyphs.clone(),
        alignment: line.alignment,
        ends_at_hard_break: line.ends_at_hard_break,
        ends_with_soft_break: line.ends_with_soft_break,
        empty_font_size: line.empty_font_size,
        empty_font_number: line.empty_font_number,
        empty_line_height: line.empty_line_height,
        x: line.x,
        y: line.y + dy,
        width: line.width,
        height: line.height,
        descent: line.descent,
        baseline: line.baseline + dy,
        baseline_offset: line.baseline_offset,
        exact_height: 0.0,
    }
}

struct SectionLayout<'a> {
    section: &'a RtfSection,
    fonts: &'a FontSet,
    document: &'a RtfDocument,
    overrides: Option<&'a ColumnWidthOverrides>,
    header_field: bool,
    footer_field: bool,
    header: Band,
    footer: Band,
    first_number: i32,
    pages: Vec<PdfPageLayout>,
    current_page_number: i32,
    body_top: f64,
    body_bottom: f64,
    body_left: f64,
    body_width: f64,
}

impl<'a> SectionLayout<'a> {
    fn new_page(&mut self) {
        let setup = &self.section.setup;
        let mut page = PdfPageLayout::new(setup.width(), setup.height());
        self.current_page_number = self.first_number + self.pages.len() as i32;
        let header = if self.header_field {
            layout_band(
                &self.section.header,
                self.fonts,
                setup,
                self.document,
                self.current_page_number,
            )
        } else {
            self.header.clone()
        };
        append_band(&mut page, &header, setup.header_top());
        let footer = if self.footer_field {
            layout_band(
                &self.section.footer,
                self.fonts,
                setup,
                self.document,
                self.current_page_number,
            )
        } else {
            self.footer.clone()
        };
        append_band(&mut page, &footer, setup.footer_bottom() - footer.height);
        self.pages.push(page);
    }

    fn page_has_content(&self) -> bool {
        self.pages
            .last()
            .is_some_and(|p| !p.lines.is_empty() || !p.tables.is_empty())
    }

    fn place_images_page(
        &mut self,
        paragraph: &RtfParagraph,
        left: f64,
        available: f64,
        y: &mut f64,
    ) {
        for run in &paragraph.runs {
            if run.image.is_none() && run.figure.is_none() {
                continue;
            }
            let height = run.image_height.max(1.0);
            if self.body_bottom > 0.0 && *y + height > self.body_bottom + 1e-6 {
                self.new_page();
                *y = self.body_top;
            }
            let width = run.image_width;
            let x = match paragraph.alignment {
                HAlign::Center => left + ((available - width) / 2.0).max(0.0),
                HAlign::Right => left + (available - width).max(0.0),
                _ => left,
            };
            self.pages.last_mut().unwrap().images.push(LayoutImage {
                data: run.image.clone(),
                figure: run.figure.clone(),
                x,
                y: *y,
                width,
                height,
            });
            *y += height;
        }
    }

    fn layout_paragraph(&mut self, paragraph: &RtfParagraph, y: &mut f64) {
        let inner = (self.body_width - paragraph.left_indent - paragraph.right_indent).max(1.0);
        if paragraph.runs.is_empty() {
            let height = empty_line_height(paragraph, self.fonts);
            if *y + height > self.body_bottom + 1e-6 && self.page_has_content() {
                self.new_page();
                *y = self.body_top;
            }
            *y += height;
            return;
        }
        let lines = if has_text(paragraph) {
            break_paragraph(
                paragraph,
                self.fonts,
                inner,
                CellBreakContext::BODY,
                self.current_page_number,
            )
        } else {
            Vec::new()
        };
        *y += paragraph.space_before;
        let mut first = true;
        for mut line in lines {
            let height = measure_line(&mut line, self.fonts, paragraph);
            if *y + height > self.body_bottom + 1e-6 && !first {
                self.new_page();
                *y = self.body_top;
            }
            if *y + height > self.body_bottom + 1e-6 && first && self.page_has_content() {
                self.new_page();
                *y = self.body_top;
            }
            let start = self.body_left
                + paragraph.left_indent
                + if first {
                    paragraph.first_line_indent
                } else {
                    0.0
                };
            let available = inner - if first { paragraph.first_line_indent } else { 0.0 };
            place_line(&mut line, start, available, *y, height);
            self.pages.last_mut().unwrap().lines.push(line);
            *y += height;
            first = false;
        }
        self.place_images_page(
            paragraph,
            self.body_left + paragraph.left_indent,
            inner,
            y,
        );
        *y += paragraph.space_after;
    }

    fn layout_table(
        &mut self,
        table: &RtfTable,
        y: &mut f64,
        open_table: &mut Option<(usize, usize)>,
        table_header_rows: &mut Vec<RtfTableRow>,
        is_first: bool,
        continuation: bool,
        prev_empty_mark: bool,
    ) {
        let grid = TableGrid::new_with_overrides(table, self.overrides);
        let table_width = table.rows.first().map_or(0.0, |r| grid.width(r));
        let table_x = self.body_left + table.left_offset;
        let body_width = self.body_width;
        let row_x = |r: &RtfTableRow| -> f64 {
            let row_width = grid.width(r);
            if table.alignment == HAlign::Center && row_width < body_width {
                table_x + (body_width - row_width) / 2.0
            } else {
                table_x
            }
        };
        if table_header_rows.is_empty() {
            for row in &table.rows {
                if !row.header {
                    break;
                }
                table_header_rows.push(row.clone());
            }
        }
        if continuation
            && prev_empty_mark
            && is_first
            && !table.rows.is_empty()
            && table_width >= self.body_width - SECTION_START_SLACK
        {
            *y += empty_height(
                &self
                    .fonts
                    .for_font(self.document.default_font_number, false, false),
                self.document.default_font_size,
            );
        }

        let mut repeat_headers = false;
        let mut row_cursor = *y;
        let mut above_row: Option<AboveRow> = None;

        for row in &table.rows {
            let rx = row_x(row);
            let mut laid = build_row(
                row,
                rx,
                self.fonts,
                Some(&grid),
                self.current_page_number,
            );
            merge_top_border(above_row.as_ref(), &mut laid);
            if open_table.is_some()
                && row_cursor + laid.height > self.body_bottom + 1e-6
            {
                self.new_page();
                *open_table = None;
                repeat_headers = true;
                row_cursor = self.body_top;
                above_row = None;
                *y = self.body_top;
            }
            if open_table.is_none() {
                let page_index = self.pages.len() - 1;
                let table_index = {
                    let page = self.pages.last_mut().unwrap();
                    page.tables.push(LayoutTable {
                        rows: Vec::new(),
                        x: table_x,
                        width: table_width,
                    });
                    page.tables.len() - 1
                };
                *open_table = Some((page_index, table_index));
                if repeat_headers && !row.header {
                    for header_row in table_header_rows.iter() {
                        let mut repeated = build_row(
                            header_row,
                            row_x(header_row),
                            self.fonts,
                            Some(&grid),
                            self.current_page_number,
                        );
                        merge_top_border(above_row.as_ref(), &mut repeated);
                        let exact = repeated.height;
                        snap_row(&mut repeated, row_cursor);
                        let placed_y = repeated.y;
                        place_row(&mut repeated, placed_y);
                        {
                            let page = self.pages.last_mut().unwrap();
                            emit_row(&mut page.rects, &mut page.images, &repeated, self.document);
                        }
                        above_row = Some(AboveRow::from_row(&repeated));
                        if let Some((pi, ti)) = *open_table {
                            self.pages[pi].tables[ti].rows.push(repeated);
                        }
                        row_cursor += exact;
                    }
                }
                repeat_headers = false;
                merge_top_border(above_row.as_ref(), &mut laid);
            }
            let exact_height = laid.height;
            snap_row(&mut laid, row_cursor);
            let placed_y = laid.y;
            place_row(&mut laid, placed_y);
            {
                let page = self.pages.last_mut().unwrap();
                emit_row(&mut page.rects, &mut page.images, &laid, self.document);
            }
            above_row = Some(AboveRow::from_row(&laid));
            if let Some((pi, ti)) = *open_table {
                self.pages[pi].tables[ti].rows.push(laid);
            }
            row_cursor += exact_height;
            *y = row_cursor;
        }
        table_header_rows.clear();
    }
}

pub fn layout_pages(document: &RtfDocument, fonts: &FontSet) -> Vec<PdfPageLayout> {
    layout_pages_with_overrides(document, fonts, None)
}

pub fn layout_pages_with_overrides(
    document: &RtfDocument,
    fonts: &FontSet,
    overrides: Option<&ColumnWidthOverrides>,
) -> Vec<PdfPageLayout> {
    let mut pages: Vec<PdfPageLayout> = Vec::new();
    for i in 0..document.sections.len() {
        let setup = &document.sections[i].setup;
        let first_number = if setup.restart_page_numbering {
            setup.page_number_start.max(0)
        } else {
            pages.len() as i32 + 1
        };
        let prev_empty_mark = i > 0
            && document.sections[i - 1].body.last().is_some_and(|b| {
                matches!(b, RtfBlock::Paragraph(p) if p.runs.is_empty())
            });
        let mut section_pages = layout_section(
            &document.sections[i],
            fonts,
            document,
            i > 0,
            prev_empty_mark,
            first_number,
            overrides,
        );
        pages.append(&mut section_pages);
    }
    if pages.is_empty() {
        let setup = document
            .sections
            .first()
            .map_or_else(PageSetup::default, |s| s.setup.clone());
        pages.push(PdfPageLayout::new(setup.width(), setup.height()));
    }
    pages
}

/// 仅排版单个分节（供列宽拖动时 60fps 实时预览当前视口页）。
pub fn layout_single_section(
    document: &RtfDocument,
    fonts: &FontSet,
    section_idx: usize,
    overrides: Option<&ColumnWidthOverrides>,
    first_page_number: i32,
) -> Vec<PdfPageLayout> {
    let Some(section) = document.sections.get(section_idx) else {
        let setup = document
            .sections
            .first()
            .map_or_else(PageSetup::default, |s| s.setup.clone());
        return vec![PdfPageLayout::new(setup.width(), setup.height())];
    };
    let prev_empty_mark = section_idx > 0
        && document.sections[section_idx - 1].body.last().is_some_and(|b| {
            matches!(b, RtfBlock::Paragraph(p) if p.runs.is_empty())
        });
    layout_section(
        section,
        fonts,
        document,
        section_idx > 0,
        prev_empty_mark,
        first_page_number,
        overrides,
    )
}

fn layout_section(
    section: &RtfSection,
    fonts: &FontSet,
    document: &RtfDocument,
    continuation: bool,
    prev_empty_mark: bool,
    first_number: i32,
    overrides: Option<&ColumnWidthOverrides>,
) -> Vec<PdfPageLayout> {
    let setup = &section.setup;
    let header_field = band_has_page_number(&section.header);
    let footer_field = band_has_page_number(&section.footer);
    let header = layout_band(&section.header, fonts, setup, document, first_number);
    let footer = layout_band(&section.footer, fonts, setup, document, first_number);
    let body_top = setup.top().max(setup.header_top() + header.height);
    let mut state = SectionLayout {
        section,
        fonts,
        document,
        overrides,
        header_field,
        footer_field,
        header,
        footer,
        first_number,
        pages: Vec::new(),
        current_page_number: first_number,
        body_top,
        body_bottom: setup.bottom(),
        body_left: setup.left(),
        body_width: setup.text_width(),
    };
    state.new_page();
    let mut y = state.body_top;
    let mut open_table: Option<(usize, usize)> = None;
    let mut table_header_rows: Vec<RtfTableRow> = Vec::new();
    let mut first_block = true;

    for block in &section.body {
        let is_first = first_block;
        first_block = false;
        match block {
            RtfBlock::Paragraph(paragraph) => {
                if open_table.is_some() {
                    open_table = None;
                }
                state.layout_paragraph(paragraph, &mut y);
                if paragraph.page_break_after && state.page_has_content() {
                    state.new_page();
                    y = state.body_top;
                }
            }
            RtfBlock::Table(table) => {
                state.layout_table(
                    table,
                    &mut y,
                    &mut open_table,
                    &mut table_header_rows,
                    is_first,
                    continuation,
                    prev_empty_mark,
                );
            }
        }
    }
    state.pages
}

// ---------- 零拷贝快速分页统计（仅计算页高与超页分节，供 2000 页并发校验） ----------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PaginationReport {
    pub planned_pages: usize,
    pub actual_pages: usize,
    pub section_pages: Vec<usize>,
    /// 超页分节列表：`(section_idx, actual_pages_in_section)`，其中 `actual > 1`。
    pub overflow_sections: Vec<(usize, usize)>,
}

impl PaginationReport {
    pub fn is_consistent(&self) -> bool {
        self.actual_pages == self.planned_pages && self.overflow_sections.is_empty()
    }

    /// 将 1-based 全局页码映射为 `(section_idx, page_in_section_0based, section_first_page_number)`。
    pub fn locate_page(&self, global_page_1based: usize) -> (usize, usize, i32) {
        if self.section_pages.is_empty() {
            return (0, 0, 1);
        }
        let target = global_page_1based.max(1);
        let mut cursor = 0usize;
        for (sec_idx, &count) in self.section_pages.iter().enumerate() {
            let count = count.max(1);
            if target <= cursor + count {
                return (sec_idx, target - cursor - 1, cursor as i32 + 1);
            }
            cursor += count;
        }
        let last_idx = self.section_pages.len() - 1;
        let last_count = self.section_pages[last_idx].max(1);
        let first_num = cursor.saturating_sub(last_count) as i32 + 1;
        (last_idx, last_count - 1, first_num)
    }

    pub fn section_start_page(&self, section_idx: usize) -> usize {
        self.section_pages
            .iter()
            .take(section_idx)
            .map(|&c| c.max(1))
            .sum::<usize>()
            + 1
    }
}

struct CellMetrics {
    pad_top: f64,
    pad_bottom: f64,
    content_height: f64,
    top_border_set: bool,
    top_border_base: f64,
    top_border: f64,
    bottom_border: f64,
    bottom_has_rule: bool,
}

struct RowMetrics {
    cells: Vec<CellMetrics>,
    height: f64,
}

fn measure_row_metrics(
    row: &RtfTableRow,
    fonts: &FontSet,
    grid: &TableGrid,
    current_page_number: i32,
) -> RowMetrics {
    let mut cells = Vec::with_capacity(row.cells.len());
    let mut left = 0.0f64;
    let mut height = 0.0f64;

    for (idx, model) in row.cells.iter().enumerate() {
        let right = grid.x_for_row(row, model.right_twips);
        let width = (right - left).max(0.0);
        let pad_left = model.pad_left.max(0.0);
        let pad_right = model.pad_right.max(0.0);
        let pad_top = table_pad(model.pad_top, model.pad_top_flag, row.cell_spacing_points);
        let pad_bottom = table_pad(
            model.pad_bottom,
            model.pad_bottom_flag,
            row.cell_spacing_points,
        );
        let first_cell = idx == 0;
        let margin = if row.cell_gap && row.cell_spacing_points > 0.0 {
            row.cell_spacing_points
        } else {
            0.0
        };
        let fit_width = if margin > 0.0 {
            (width - 2.0 * margin).max(0.0)
        } else {
            width
        };
        let clip_milli = if margin > 0.0 || !row.cell_gap || first_cell {
            0
        } else {
            CELL_INSET_MILLI
        };
        let inner = (fit_width - pad_left - pad_right).max(1.0);
        let ctx = CellBreakContext {
            clip_milli,
            scoped: true,
        };

        let mut content = 0.0f64;
        for paragraph in &model.paragraphs {
            let inner_width = (inner - paragraph.left_indent - paragraph.right_indent).max(1.0);
            content += paragraph.space_before;
            if paragraph.runs.is_empty() {
                content += empty_line_height(paragraph, fonts);
            } else {
                let lines =
                    break_paragraph(paragraph, fonts, inner_width, ctx, current_page_number);
                for mut line in lines {
                    content += measure_line(&mut line, fonts, paragraph);
                }
            }
            content += paragraph.space_after;
        }

        let rule = if model.border_bottom.set {
            model.border_bottom.advance()
        } else if row.border.set {
            row.border.advance()
        } else {
            0.0
        };
        let bottom_border = if rule > 0.0 {
            (rule / DEVICE_PIXEL).round_ties_even() * DEVICE_PIXEL
        } else {
            0.0
        };
        let top_border_base = border_reserve(model.border_top);
        let cell_height = pad_top + content + top_border_base + bottom_border + pad_bottom;
        height = height.max(cell_height);
        cells.push(CellMetrics {
            pad_top,
            pad_bottom,
            content_height: content,
            top_border_set: model.border_top.set,
            top_border_base,
            top_border: top_border_base,
            bottom_border,
            bottom_has_rule: model.border_bottom.set && model.border_bottom.advance() > 0.0,
        });
        left = right;
    }

    if height <= 0.0 {
        height = fonts.default.line_height_for(10.0);
    }
    RowMetrics { cells, height }
}

fn merge_top_border_metrics(above: Option<&[bool]>, row: &mut RowMetrics) {
    for cell in &mut row.cells {
        cell.top_border = cell.top_border_base;
    }
    let Some(prev) = above else {
        return;
    };
    if prev.len() != row.cells.len() {
        return;
    }
    for (i, cell) in row.cells.iter_mut().enumerate() {
        if !prev[i] || !cell.top_border_set {
            continue;
        }
        cell.top_border = 0.0;
    }
    let mut height = 0.0f64;
    for cell in &row.cells {
        height = height.max(
            cell.pad_top
                + cell.content_height
                + cell.top_border
                + cell.bottom_border
                + cell.pad_bottom,
        );
    }
    if height > 0.0 {
        row.height = height;
    }
}

pub(crate) fn measure_band_height(
    blocks: &[RtfBlock],
    fonts: &FontSet,
    setup: &PageSetup,
    current_page_number: i32,
) -> f64 {
    let mut y = 0.0f64;
    for block in blocks {
        match block {
            RtfBlock::Paragraph(paragraph) => {
                y += paragraph.space_before;
                if paragraph.runs.is_empty() {
                    y += empty_line_height(paragraph, fonts);
                } else if has_text(paragraph) {
                    let inner =
                        (setup.text_width() - paragraph.left_indent - paragraph.right_indent)
                            .max(1.0);
                    let lines = break_paragraph(
                        paragraph,
                        fonts,
                        inner,
                        CellBreakContext::BODY,
                        current_page_number,
                    );
                    for mut line in lines {
                        y += measure_line(&mut line, fonts, paragraph);
                    }
                }
                for run in &paragraph.runs {
                    if run.image.is_some() || run.figure.is_some() {
                        y += run.image_height.max(1.0);
                    }
                }
                y += paragraph.space_after;
            }
            RtfBlock::Table(table) => {
                let grid = TableGrid::new(table);
                for row in &table.rows {
                    y += measure_row_metrics(row, fonts, &grid, current_page_number).height;
                }
            }
        }
    }
    y
}

/// 仅统计单个分节生成的实际页数，不分配 `PdfPageLayout`/`LayoutRect` 或克隆行/单元格。
pub fn count_section_pages(
    section: &RtfSection,
    fonts: &FontSet,
    document: &RtfDocument,
    continuation: bool,
    prev_empty_mark: bool,
    first_number: i32,
    overrides: Option<&ColumnWidthOverrides>,
) -> usize {
    let setup = &section.setup;
    let header_h = measure_band_height(&section.header, fonts, setup, first_number);
    let body_top = setup.top().max(setup.header_top() + header_h);
    let body_bottom = setup.bottom();
    let body_width = setup.text_width();

    let mut page_count = 1usize;
    let mut current_page_number = first_number;
    let mut page_has_content = false;
    let mut y = body_top;
    let mut open_table = false;
    let mut table_header_rows: Vec<&RtfTableRow> = Vec::new();
    let mut first_block = true;

    for block in &section.body {
        let is_first = first_block;
        first_block = false;
        match block {
            RtfBlock::Paragraph(paragraph) => {
                open_table = false;
                let inner = (body_width - paragraph.left_indent - paragraph.right_indent).max(1.0);
                if paragraph.runs.is_empty() {
                    let height = empty_line_height(paragraph, fonts);
                    if y + height > body_bottom + 1e-6 && page_has_content {
                        page_count += 1;
                        current_page_number = first_number + (page_count as i32 - 1);
                        page_has_content = false;
                        y = body_top;
                    }
                    y += height;
                } else {
                    y += paragraph.space_before;
                    let mut first = true;
                    if has_text(paragraph) {
                        let lines = break_paragraph(
                            paragraph,
                            fonts,
                            inner,
                            CellBreakContext::BODY,
                            current_page_number,
                        );
                        for mut line in lines {
                            let height = measure_line(&mut line, fonts, paragraph);
                            if y + height > body_bottom + 1e-6 && !first {
                                page_count += 1;
                                current_page_number = first_number + (page_count as i32 - 1);
                                y = body_top;
                            }
                            if y + height > body_bottom + 1e-6 && first && page_has_content {
                                page_count += 1;
                                current_page_number = first_number + (page_count as i32 - 1);
                                y = body_top;
                            }
                            page_has_content = true;
                            y += height;
                            first = false;
                        }
                    }
                    for run in &paragraph.runs {
                        if run.image.is_none() && run.figure.is_none() {
                            continue;
                        }
                        let height = run.image_height.max(1.0);
                        if body_bottom > 0.0 && y + height > body_bottom + 1e-6 {
                            page_count += 1;
                            current_page_number = first_number + (page_count as i32 - 1);
                            page_has_content = false;
                            y = body_top;
                        }
                        y += height;
                    }
                    y += paragraph.space_after;
                }
                if paragraph.page_break_after && page_has_content {
                    page_count += 1;
                    current_page_number = first_number + (page_count as i32 - 1);
                    page_has_content = false;
                    y = body_top;
                }
            }
            RtfBlock::Table(table) => {
                let grid = TableGrid::new_with_overrides(table, overrides);
                let table_width = table.rows.first().map_or(0.0, |r| grid.width(r));
                if table_header_rows.is_empty() {
                    for row in &table.rows {
                        if !row.header {
                            break;
                        }
                        table_header_rows.push(row);
                    }
                }
                if continuation
                    && prev_empty_mark
                    && is_first
                    && !table.rows.is_empty()
                    && table_width >= body_width - SECTION_START_SLACK
                {
                    y += empty_height(
                        &fonts.for_font(document.default_font_number, false, false),
                        document.default_font_size,
                    );
                }

                let mut repeat_headers = false;
                let mut row_cursor = y;
                let mut above_bottoms: Option<Vec<bool>> = None;

                for row in &table.rows {
                    let mut laid = measure_row_metrics(row, fonts, &grid, current_page_number);
                    merge_top_border_metrics(above_bottoms.as_deref(), &mut laid);
                    if open_table && row_cursor + laid.height > body_bottom + 1e-6 {
                        page_count += 1;
                        current_page_number = first_number + (page_count as i32 - 1);
                        open_table = false;
                        repeat_headers = true;
                        row_cursor = body_top;
                        above_bottoms = None;
                    }
                    if !open_table {
                        open_table = true;
                        page_has_content = true;
                        if repeat_headers && !row.header {
                            for header_row in &table_header_rows {
                                let mut rep = measure_row_metrics(
                                    header_row,
                                    fonts,
                                    &grid,
                                    current_page_number,
                                );
                                merge_top_border_metrics(above_bottoms.as_deref(), &mut rep);
                                let exact = rep.height;
                                above_bottoms =
                                    Some(rep.cells.iter().map(|c| c.bottom_has_rule).collect());
                                row_cursor += exact;
                            }
                        }
                        repeat_headers = false;
                        merge_top_border_metrics(above_bottoms.as_deref(), &mut laid);
                    }
                    let exact = laid.height;
                    above_bottoms = Some(laid.cells.iter().map(|c| c.bottom_has_rule).collect());
                    row_cursor += exact;
                    y = row_cursor;
                }
                table_header_rows.clear();
            }
        }
    }

    page_count
}

/// 多线程并发计算全书分页结果；若 `cancel` 代次已变化则立即中止并返回 `None`。
pub fn count_pages_parallel(
    document: &RtfDocument,
    fonts: &FontSet,
    planned_pages: usize,
    overrides: Option<&ColumnWidthOverrides>,
    cancel: &AtomicU64,
    expected_gen: u64,
) -> Option<PaginationReport> {
    let total_sections = document.sections.len();
    if total_sections == 0 {
        return Some(PaginationReport {
            planned_pages: planned_pages.max(1),
            actual_pages: 1,
            section_pages: vec![1],
            overflow_sections: Vec::new(),
        });
    }

    let threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .min(total_sections)
        .clamp(1, 16);

    const CHUNK_SIZE: usize = 8;
    let next_idx = AtomicUsize::new(0);
    let results: Vec<AtomicUsize> = (0..total_sections).map(|_| AtomicUsize::new(0)).collect();

    std::thread::scope(|scope| {
        for _ in 0..threads {
            let next_idx = &next_idx;
            let results = &results;
            scope.spawn(move || {
                loop {
                    if cancel.load(Ordering::Relaxed) != expected_gen {
                        return;
                    }
                    let start = next_idx.fetch_add(CHUNK_SIZE, Ordering::Relaxed);
                    if start >= total_sections {
                        return;
                    }
                    let end = (start + CHUNK_SIZE).min(total_sections);
                    for i in start..end {
                        if cancel.load(Ordering::Relaxed) != expected_gen {
                            return;
                        }
                        let prev_empty_mark = i > 0
                            && document.sections[i - 1].body.last().is_some_and(|b| {
                                matches!(b, RtfBlock::Paragraph(p) if p.runs.is_empty())
                            });
                        let setup = &document.sections[i].setup;
                        let first_num = if setup.restart_page_numbering {
                            setup.page_number_start.max(0)
                        } else {
                            i as i32 + 1
                        };
                        let pages = count_section_pages(
                            &document.sections[i],
                            fonts,
                            document,
                            i > 0,
                            prev_empty_mark,
                            first_num,
                            overrides,
                        );
                        results[i].store(pages.max(1), Ordering::Relaxed);
                    }
                }
            });
        }
    });

    if cancel.load(Ordering::Relaxed) != expected_gen {
        return None;
    }

    let section_pages: Vec<usize> = results
        .iter()
        .map(|a| a.load(Ordering::Relaxed).max(1))
        .collect();
    let actual_pages = section_pages.iter().sum::<usize>().max(1);
    let overflow_sections: Vec<(usize, usize)> = section_pages
        .iter()
        .enumerate()
        .filter_map(|(i, &c)| (c > 1).then_some((i, c)))
        .collect();

    Some(PaginationReport {
        planned_pages: planned_pages.max(1),
        actual_pages,
        section_pages,
        overflow_sections,
    })
}

#[allow(dead_code)]
pub fn layout_page_count(document: &RtfDocument, fonts: &FontSet) -> usize {
    layout_pages(document, fonts).len()
}

pub(crate) fn measure_table_row_heights(table: &RtfTable, fonts: &FontSet) -> Vec<f64> {
    let grid = TableGrid::new(table);
    table
        .rows
        .iter()
        .map(|row| measure_row_metrics(row, fonts, &grid, 1).height)
        .collect()
}
