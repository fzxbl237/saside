use std::collections::BTreeSet;
use std::sync::Arc;

use super::breaker::{break_paragraph, CellBreakContext, LayoutLine};
use super::font::{FontSet, TrueTypeFont};
use super::model::{
    CellBorder, HAlign, PageSetup, RtfBlock, RtfDocument, RtfParagraph, RtfSection, RtfTable,
    RtfTableCell, RtfTableRow, VAlign, PAGE_NUMBER_CHAR, WORD_DEFAULT_SIZE,
};

const DEVICE_PIXEL: f64 = 72.0 / 600.0;
const CELL_INSET_MILLI: i32 = 560;
const CELL_INSET: f64 = CELL_INSET_MILLI as f64 / 1000.0;
const PEN_INSET: f64 = 0.0;
const SECTION_START_SLACK: f64 = 9.0;

#[derive(Clone, Debug)]
struct LayoutTableCell {
    model: RtfTableCell,
    lines: Vec<LayoutLine>,
    #[allow(dead_code)]
    left: f64,
    #[allow(dead_code)]
    right: f64,
    #[allow(dead_code)]
    width: f64,
    y: f64,
    height: f64,
    content_height: f64,
    top_border: f64,
    bottom_border: f64,
    pad_top: f64,
    pad_bottom: f64,
    v_align: VAlign,
}

#[derive(Clone, Debug)]
struct LayoutTableRow {
    cells: Vec<LayoutTableCell>,
    y: f64,
    height: f64,
}

struct TableGrid {
    bounds: Vec<i32>,
    x: Vec<f64>,
}

impl TableGrid {
    fn new(table: &RtfTable) -> Self {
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
        let mut x = vec![0.0f64; bounds.len()];
        for i in 1..bounds.len() {
            x[i] = x[i - 1] + (bounds[i] - bounds[i - 1]).max(min[i - 1]) as f64 / 20.0;
        }
        Self { bounds, x }
    }

    fn x(&self, twips: i32) -> f64 {
        if twips <= 0 {
            return 0.0;
        }
        match self.bounds.binary_search(&twips) {
            Ok(i) => self.x[i],
            Err(_) => twips as f64 / 20.0,
        }
    }

    fn width(&self, row: &RtfTableRow) -> f64 {
        row.cells
            .last()
            .map_or(0.0, |c| self.x(c.right_twips))
    }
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
        .any(|r| !r.has_image && !r.text.is_empty())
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
}

fn layout_band_height(
    blocks: &[RtfBlock],
    fonts: &FontSet,
    setup: &PageSetup,
    current_page_number: i32,
) -> f64 {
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
                for mut line in lines {
                    let h = measure_line(&mut line, fonts, paragraph);
                    y += h;
                }
                for run in &paragraph.runs {
                    if run.has_image {
                        y += run.image_height.max(1.0);
                    }
                }
                y += paragraph.space_after;
            }
            RtfBlock::Table(table) => {
                let grid = TableGrid::new(table);
                let table_x = setup.left() + table.left_offset;
                for row in &table.rows {
                    let row_w = grid.width(row);
                    let row_x = if table.alignment == HAlign::Center && row_w < setup.text_width() {
                        table_x + (setup.text_width() - row_w) / 2.0
                    } else {
                        table_x
                    };
                    let row_layout =
                        build_row(row, row_x, fonts, Some(&grid), current_page_number);
                    y += row_layout.height;
                }
            }
        }
    }
    y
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
                Some(g) => g.x(model.right_twips),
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
            pad_top,
            pad_bottom,
            v_align: model.v_align,
        });
        left = right;
    }

    if height <= 0.0 {
        height = fonts.default.line_height_for(10.0);
    }
    LayoutTableRow {
        cells,
        y: 0.0,
        height,
    }
}

fn border_reserve(border: CellBorder) -> f64 {
    if border.set && border.advance() > 0.0 {
        (border.advance() / DEVICE_PIXEL).round_ties_even() * DEVICE_PIXEL
    } else {
        0.0
    }
}

fn merge_top_border(above: Option<&LayoutTableRow>, row: &mut LayoutTableRow) {
    for cell in &mut row.cells {
        cell.top_border = border_reserve(cell.model.border_top);
    }
    if let Some(prev) = above {
        if prev.cells.len() == row.cells.len() {
            for (i, cell) in row.cells.iter_mut().enumerate() {
                if prev.cells[i].model.border_bottom.set
                    && prev.cells[i].model.border_bottom.advance() > 0.0
                    && cell.model.border_top.set
                {
                    cell.top_border = 0.0;
                }
            }
        }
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
        for line in &mut cell.lines {
            line.y += cursor;
            line.baseline += cursor;
        }
    }
}

pub fn layout_page_count(document: &RtfDocument, fonts: &FontSet) -> usize {
    let mut total_pages = 0usize;
    for i in 0..document.sections.len() {
        let setup = &document.sections[i].setup;
        let first_number = if setup.restart_page_numbering {
            setup.page_number_start.max(0)
        } else {
            total_pages as i32 + 1
        };
        let prev_empty_mark = i > 0
            && document.sections[i - 1].body.last().is_some_and(|b| {
                matches!(b, RtfBlock::Paragraph(p) if p.runs.is_empty())
            });
        total_pages += layout_section_pages(
            &document.sections[i],
            fonts,
            document,
            i > 0,
            prev_empty_mark,
            first_number,
        );
    }
    total_pages.max(1)
}

fn layout_section_pages(
    section: &RtfSection,
    fonts: &FontSet,
    document: &RtfDocument,
    continuation: bool,
    prev_empty_mark: bool,
    first_number: i32,
) -> usize {
    let setup = &section.setup;
    let header_field = band_has_page_number(&section.header);
    let mut current_page_number = first_number;
    let header_h = layout_band_height(&section.header, fonts, setup, current_page_number);
    let _footer_h = layout_band_height(&section.footer, fonts, setup, current_page_number);

    let body_top = if section.header_defined {
        setup.top().max(setup.header_top() + header_h)
    } else {
        setup.top()
    };
    let default_face = fonts.for_font(document.default_font_number, false, false);
    let default_line_height = empty_height(&default_face, document.default_font_size);
    let wide_table_floor = if section.header_defined {
        body_top.max(setup.top() + default_line_height)
    } else {
        body_top
    };
    let body_bottom = setup.bottom();
    let body_left = setup.left();
    let body_width = setup.text_width();

    let mut page_count = 0usize;
    let mut page_has_content = false;
    let mut y = 0.0f64;

    let new_page = |page_count: &mut usize,
                    page_has_content: &mut bool,
                    y: &mut f64,
                    cur_num: &mut i32| {
        *cur_num = first_number + *page_count as i32;
        if header_field {
            let _ = layout_band_height(&section.header, fonts, setup, *cur_num);
        }
        *page_count += 1;
        *page_has_content = false;
        *y = body_top;
    };

    new_page(&mut page_count, &mut page_has_content, &mut y, &mut current_page_number);

    let mut table_open = false;
    let mut table_header_rows: Vec<&RtfTableRow> = Vec::new();
    let mut first_block = true;
    let mark_floor = if continuation && prev_empty_mark {
        setup.top() + default_line_height
    } else {
        0.0
    };
    let mut leading_empty = false;

    for block in &section.body {
        let is_first = first_block;
        first_block = false;
        match block {
            RtfBlock::Paragraph(paragraph) => {
                table_open = false;
                if is_first && paragraph.runs.is_empty() && mark_floor > 0.0 {
                    leading_empty = true;
                }
                if paragraph.page_break_after && page_has_content {
                    new_page(
                        &mut page_count,
                        &mut page_has_content,
                        &mut y,
                        &mut current_page_number,
                    );
                }
                let inner = (body_width - paragraph.left_indent - paragraph.right_indent).max(1.0);
                if paragraph.runs.is_empty() {
                    let h = empty_line_height(paragraph, fonts);
                    if y + h > body_bottom + 1e-6 && page_has_content {
                        new_page(
                            &mut page_count,
                            &mut page_has_content,
                            &mut y,
                            &mut current_page_number,
                        );
                    }
                    y += h;
                } else {
                    let lines = if has_text(paragraph) {
                        break_paragraph(
                            paragraph,
                            fonts,
                            inner,
                            CellBreakContext::BODY,
                            current_page_number,
                        )
                    } else {
                        Vec::new()
                    };
                    y += paragraph.space_before;
                    let mut first = true;
                    for mut line in lines {
                        let h = measure_line(&mut line, fonts, paragraph);
                        if y + h > body_bottom + 1e-6 && (!first || page_has_content) {
                            new_page(
                                &mut page_count,
                                &mut page_has_content,
                                &mut y,
                                &mut current_page_number,
                            );
                        }
                        page_has_content = true;
                        y += h;
                        first = false;
                    }
                    for run in &paragraph.runs {
                        if !run.has_image {
                            continue;
                        }
                        let h = run.image_height.max(1.0);
                        if body_bottom > 0.0 && y + h > body_bottom + 1e-6 {
                            new_page(
                                &mut page_count,
                                &mut page_has_content,
                                &mut y,
                                &mut current_page_number,
                            );
                        }
                        y += h;
                    }
                    y += paragraph.space_after;
                }
            }
            RtfBlock::Table(table) => {
                let grid = TableGrid::new(table);
                let table_width = table.rows.first().map_or(0.0, |r| grid.width(r));
                let table_x = body_left + table.left_offset;
                let row_x = |r: &RtfTableRow| -> f64 {
                    let rw = grid.width(r);
                    if table.alignment == HAlign::Center && rw < body_width {
                        table_x + (body_width - rw) / 2.0
                    } else {
                        table_x
                    }
                };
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
                    y += default_line_height;
                }
                if leading_empty {
                    if y < mark_floor {
                        y = mark_floor;
                    }
                    leading_empty = false;
                }

                let mut repeat_headers = false;
                let mut row_cursor = y;
                let mut above_row: Option<LayoutTableRow> = None;

                for row in &table.rows {
                    let rx = row_x(row);
                    let mut laid = build_row(row, rx, fonts, Some(&grid), current_page_number);
                    merge_top_border(above_row.as_ref(), &mut laid);
                    if table_open && row_cursor + laid.height > body_bottom + 1e-6 {
                        new_page(
                            &mut page_count,
                            &mut page_has_content,
                            &mut y,
                            &mut current_page_number,
                        );
                        table_open = false;
                        repeat_headers = true;
                        row_cursor = y;
                        above_row = None;
                    }
                    if !table_open && row_cursor < wide_table_floor {
                        let row_wide = grid.width(row) >= body_width - SECTION_START_SLACK;
                        let header_wide = repeat_headers
                            && table_header_rows
                                .iter()
                                .any(|hr| grid.width(hr) >= body_width - SECTION_START_SLACK);
                        if row_wide || header_wide {
                            row_cursor = wide_table_floor;
                        }
                    }
                    if !table_open {
                        table_open = true;
                        page_has_content = true;
                        if repeat_headers && !row.header {
                            for &hr in &table_header_rows {
                                let mut repeated = build_row(
                                    hr,
                                    row_x(hr),
                                    fonts,
                                    Some(&grid),
                                    current_page_number,
                                );
                                merge_top_border(above_row.as_ref(), &mut repeated);
                                let exact = repeated.height;
                                snap_row(&mut repeated, row_cursor);
                                let ry = repeated.y;
                                place_row(&mut repeated, ry);
                                row_cursor += exact;
                                above_row = Some(repeated);
                            }
                        }
                        repeat_headers = false;
                        merge_top_border(above_row.as_ref(), &mut laid);
                    }
                    let exact_height = laid.height;
                    snap_row(&mut laid, row_cursor);
                    let ly = laid.y;
                    place_row(&mut laid, ly);
                    row_cursor += exact_height;
                    above_row = Some(laid);
                    y = row_cursor;
                }
                table_header_rows.clear();
            }
        }
    }

    page_count
}
