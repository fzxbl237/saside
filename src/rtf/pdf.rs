use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{Read, Write};
use std::sync::Arc;

use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use flate2::Compression;

use super::breaker::LayoutLine;
use super::emf::{
    VectorFigure, VectorOp, VectorPaintOp, VectorPath, VectorTextOp,
};
use super::font::TrueTypeFont;
use super::layout::{LayoutRect, PdfPageLayout};

struct FontResource {
    font: Arc<TrueTypeFont>,
    name: String,
    type0: usize,
    glyph_to_code_point: BTreeMap<i32, u32>,
}

struct PdfBuilder {
    objects: Vec<Vec<u8>>,
}

impl PdfBuilder {
    fn new() -> Self {
        Self {
            objects: Vec::new(),
        }
    }

    fn reserve(&mut self) -> usize {
        self.objects.push(Vec::new());
        self.objects.len()
    }

    fn set(&mut self, id: usize, body: &str) {
        self.objects[id - 1] = latin1(body);
    }

    fn set_bytes(&mut self, id: usize, body: Vec<u8>) {
        self.objects[id - 1] = body;
    }

    fn finish(&self, root_id: usize) -> Vec<u8> {
        let mut output = Vec::new();
        output.extend_from_slice(b"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n");
        let mut offsets = vec![0usize; self.objects.len() + 1];
        for (i, object) in self.objects.iter().enumerate() {
            offsets[i + 1] = output.len();
            output.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
            output.extend_from_slice(object);
            output.extend_from_slice(b"\nendobj\n");
        }
        let xref = output.len();
        output.extend_from_slice(format!("xref\n0 {}\n", self.objects.len() + 1).as_bytes());
        output.extend_from_slice(b"0000000000 65535 f \n");
        for i in 1..=self.objects.len() {
            output.extend_from_slice(format!("{:010} 00000 n \n", offsets[i]).as_bytes());
        }
        output.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root {} 0 R >>\n",
                self.objects.len() + 1,
                root_id
            )
            .as_bytes(),
        );
        output.extend_from_slice(format!("startxref\n{xref}\n%%EOF\n").as_bytes());
        output
    }
}

fn latin1(text: &str) -> Vec<u8> {
    text.chars()
        .map(|c| if (c as u32) <= 0xFF { c as u8 } else { b'?' })
        .collect()
}

fn all_lines(page: &PdfPageLayout) -> Vec<&LayoutLine> {
    let mut lines: Vec<&LayoutLine> = Vec::new();
    for line in &page.lines {
        lines.push(line);
    }
    for table in &page.tables {
        for row in &table.rows {
            for cell in &row.cells {
                for line in &cell.lines {
                    lines.push(line);
                }
            }
        }
    }
    lines
}

fn figure_texts(page: &PdfPageLayout) -> Vec<&VectorTextOp> {
    let mut texts = Vec::new();
    for image in &page.images {
        let Some(figure) = &image.figure else {
            continue;
        };
        for op in &figure.ops {
            if let VectorOp::Text(text) = op {
                texts.push(text);
            }
        }
    }
    texts
}

fn font_key(font: &Arc<TrueTypeFont>) -> usize {
    Arc::as_ptr(font) as usize
}

fn append_rect(content: &mut String, page: &PdfPageLayout, rect: &LayoutRect) {
    content.push_str(&format!(
        "{} {} {} rg\n",
        number(((rect.color >> 16) & 0xFF) as f64 / 255.0),
        number(((rect.color >> 8) & 0xFF) as f64 / 255.0),
        number((rect.color & 0xFF) as f64 / 255.0)
    ));
    content.push_str(&format!(
        "{} {} {} {} re f\n",
        number(rect.x),
        number(page.height - rect.y - rect.height),
        number(rect.width),
        number(rect.height)
    ));
}

fn number(value: f64) -> String {
    let rounded = (value * 10000.0).round_ties_even() / 10000.0;
    let mut s = format!("{:.4}", rounded);
    while s.ends_with('0') {
        s.pop();
    }
    if s.ends_with('.') {
        s.pop();
    }
    if s == "-0" {
        s = "0".to_string();
    }
    s
}

fn build_content(
    page: &PdfPageLayout,
    resources: &[FontResource],
    resource_indices: &HashMap<usize, usize>,
    images: &HashMap<Vec<u8>, (usize, String)>,
    document: &super::model::RtfDocument,
) -> String {
    let mut content = String::new();
    for rect in &page.rects {
        if rect.is_border {
            continue;
        }
        append_rect(&mut content, page, rect);
    }
    for rect in &page.rects {
        if !rect.is_border {
            continue;
        }
        append_rect(&mut content, page, rect);
    }
    for image in &page.images {
        if let Some(figure) = &image.figure {
            let kx = image.width / figure.width;
            let ky = image.height / figure.height;
            content.push_str(&format!(
                "q {} 0 0 {} {} {} cm\n",
                number(kx),
                number(-ky),
                number(image.x - kx * figure.left),
                number(page.height - image.y + ky * figure.top)
            ));
            emit_figure(&mut content, figure, resources, resource_indices);
            content.push_str("Q\n");
            continue;
        }
        let Some(data) = &image.data else {
            continue;
        };
        let Some((_, name)) = images.get(data.as_slice()) else {
            continue;
        };
        content.push_str(&format!(
            "q {} 0 0 {} {} {} cm /{} Do Q\n",
            number(image.width),
            number(image.height),
            number(image.x),
            number(page.height - image.y - image.height),
            name
        ));
    }
    let mut text_color = -1i32;
    let mut fake_bold = 0.0f64;
    for line in all_lines(page) {
        if line.glyphs.is_empty() {
            continue;
        }
        content.push_str("BT\n");
        let mut x = line.x;
        for glyph in &line.glyphs {
            let color = if glyph.style.color_index <= 0 {
                0
            } else {
                document.color(glyph.style.color_index)
            };
            if glyph.skip_draw {
                continue;
            }
            let Some(&resource_index) = resource_indices.get(&font_key(&glyph.font)) else {
                continue;
            };
            let resource = &resources[resource_index];
            let draw_size = if glyph.draw_size > 0.0 {
                glyph.draw_size
            } else {
                glyph.style.font_size
            };
            let stroke = if glyph.style.bold && !glyph.font.bold {
                draw_size / 35.0
            } else {
                0.0
            };
            if (stroke - fake_bold).abs() > 1e-9 {
                if stroke > 0.0 {
                    content.push_str(&format!("2 Tr {} w\n", number(stroke)));
                } else {
                    content.push_str("0 Tr\n");
                }
                fake_bold = stroke;
            }
            if color != text_color {
                let red = number(((color >> 16) & 0xFF) as f64 / 255.0);
                let green = number(((color >> 8) & 0xFF) as f64 / 255.0);
                let blue = number((color & 0xFF) as f64 / 255.0);
                content.push_str(&format!("{red} {green} {blue} rg\n"));
                content.push_str(&format!("{red} {green} {blue} RG\n"));
                text_color = color;
            }
            content.push_str(&format!(
                "/{} {} Tf\n",
                resource.name,
                number(draw_size)
            ));
            content.push_str(&format!(
                "1 0 0 1 {} {} Tm\n",
                number(x),
                number(page.height - (line.baseline - glyph.raise))
            ));
            content.push_str(&format!("<{:04X}> Tj\n", glyph.glyph_id));
            x += glyph.width;
        }
        content.push_str("ET\n");
    }
    content
}

fn emit_figure(
    content: &mut String,
    figure: &VectorFigure,
    resources: &[FontResource],
    resource_indices: &HashMap<usize, usize>,
) {
    let mut open_clips = 0i32;
    for op in &figure.ops {
        match op {
            VectorOp::Paint(paint) => emit_paint(content, paint),
            VectorOp::Clip(clip) => {
                if clip.combine == 0 {
                    while open_clips > 0 {
                        content.push_str("Q\n");
                        open_clips -= 1;
                    }
                }
                content.push_str("q\n");
                open_clips += 1;
                append_vector_path(content, &clip.path);
                content.push_str("W n\n");
            }
            VectorOp::ResetClip => {
                if open_clips > 0 {
                    content.push_str("Q\n");
                    open_clips -= 1;
                }
            }
            VectorOp::Text(text) => {
                emit_figure_text(content, text, resources, resource_indices);
            }
        }
    }
    while open_clips > 0 {
        content.push_str("Q\n");
        open_clips -= 1;
    }
}

fn emit_paint(content: &mut String, paint: &VectorPaintOp) {
    append_color(content, paint.color, paint.stroke);
    if paint.stroke {
        content.push_str(&format!(
            "{} w {} J {} j\n",
            number(paint.width),
            paint.cap,
            paint.join
        ));
    }
    append_vector_path(content, &paint.path);
    content.push_str(if paint.stroke { "S\n" } else { "f\n" });
}

fn append_vector_path(content: &mut String, path: &VectorPath) {
    let mut i = 0usize;
    while i < path.points.len() {
        let kind = path.types.get(i).copied().unwrap_or(1);
        match kind & 0x7 {
            0 => {
                let (x, y) = path.points[i];
                content.push_str(&format!("{} {} m\n", number(x), number(y)));
            }
            1 => {
                let (x, y) = path.points[i];
                content.push_str(&format!("{} {} l\n", number(x), number(y)));
            }
            3 => {
                if i + 3 < path.points.len() {
                    let (x1, y1) = path.points[i + 1];
                    let (x2, y2) = path.points[i + 2];
                    let (x3, y3) = path.points[i + 3];
                    content.push_str(&format!(
                        "{} {} {} {} {} {} c\n",
                        number(x1),
                        number(y1),
                        number(x2),
                        number(y2),
                        number(x3),
                        number(y3)
                    ));
                    i += 2;
                }
            }
            _ => {}
        }
        if kind & 0x80 != 0 {
            content.push_str("h\n");
        }
        i += 1;
    }
}

fn emit_figure_text(
    content: &mut String,
    text: &VectorTextOp,
    resources: &[FontResource],
    resource_indices: &HashMap<usize, usize>,
) {
    if text.glyphs.is_empty() {
        return;
    }
    content.push_str("BT\n");
    append_color(content, text.color, false);
    let mut current: Option<usize> = None;
    for glyph in &text.glyphs {
        let key = font_key(&glyph.font);
        if current != Some(key) {
            let Some(&resource_index) = resource_indices.get(&key) else {
                continue;
            };
            current = Some(key);
            content.push_str(&format!(
                "/{} {} Tf\n",
                resources[resource_index].name,
                number(text.size)
            ));
        }
        content.push_str(&format!(
            "{} {} {} {} {} {} Tm\n<{}> Tj\n",
            number(text.m11),
            number(text.m12),
            number(-text.m21),
            number(-text.m22),
            number(glyph.x),
            number(glyph.y),
            format_glyph_id(glyph.glyph_id)
        ));
    }
    content.push_str("ET\n");
}

fn format_glyph_id(gid: i32) -> String {
    format!("{:04X}", gid)
}

fn append_color(content: &mut String, argb: i32, stroke: bool) {
    content.push_str(&format!(
        "{} {} {} {}\n",
        number(((argb >> 16) & 0xFF) as f64 / 255.0),
        number(((argb >> 8) & 0xFF) as f64 / 255.0),
        number((argb & 0xFF) as f64 / 255.0),
        if stroke { "RG" } else { "rg" }
    ));
}

fn write_font(builder: &mut PdfBuilder, resource: &mut FontResource) {
    let font = resource.font.clone();
    let mut used: HashSet<i32> = resource.glyph_to_code_point.keys().copied().collect();
    used.insert(0);
    let data = font.subset(&used);
    let font_file_id = builder.reserve();
    write_stream_raw(builder, font_file_id, data);

    let descriptor_id = builder.reserve();
    let mut flags = 32;
    if font.italic {
        flags |= 64;
    }
    if font.bold {
        flags |= 262144;
    }
    let scale = 1000.0 / font.units_per_em as f64;
    let base_name = format!("{}+{}", tag(&font), sanitize(&font.postscript_name));
    builder.set(
        descriptor_id,
        &format!(
            "<< /Type /FontDescriptor /FontName /{} /Flags {} /FontBBox [{} {} {} {}] /ItalicAngle {} /Ascent {} /Descent {} /CapHeight {} /StemV 80 /FontFile2 {} 0 R >>",
            base_name,
            flags,
            number(font.bbox_x_min as f64 * scale),
            number(font.bbox_y_min as f64 * scale),
            number(font.bbox_x_max as f64 * scale),
            number(font.bbox_y_max as f64 * scale),
            number(font.italic_angle),
            number(font.ascent_units as f64 * scale),
            number(font.descent_units as f64 * scale),
            number(font.cap_height_units as f64 * scale),
            font_file_id
        ),
    );

    let mut widths = String::new();
    let mut used_sorted: Vec<i32> = used.iter().copied().collect();
    used_sorted.sort_unstable();
    for gid in used_sorted {
        widths.push_str(&format!(
            "{} [{}] ",
            gid,
            number(font.advance_width(gid) as f64 * scale)
        ));
    }
    let cid_id = builder.reserve();
    builder.set(
        cid_id,
        &format!(
            "<< /Type /Font /Subtype /CIDFontType2 /BaseFont /{} /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> /FontDescriptor {} 0 R /DW 1000 /W [{}] /CIDToGIDMap /Identity >>",
            base_name, descriptor_id, widths
        ),
    );

    let to_unicode_id = builder.reserve();
    let mut cmap = String::new();
    cmap.push_str("/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n");
    cmap.push_str("/CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n");
    cmap.push_str("/CMapName /Adobe-Identity-UCS def\n/CMapType 2 def\n");
    cmap.push_str("1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n");
    let pairs: Vec<(i32, u32)> = resource
        .glyph_to_code_point
        .iter()
        .map(|(&gid, &code_point)| (gid, code_point))
        .collect();
    for chunk in pairs.chunks(100) {
        cmap.push_str(&format!("{} beginbfchar\n", chunk.len()));
        for &(gid, code_point) in chunk {
            cmap.push_str(&format!("<{:04X}> <{:04X}>\n", gid, code_point));
        }
        cmap.push_str("endbfchar\n");
    }
    cmap.push_str("endcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n");
    write_stream_text(builder, to_unicode_id, &cmap);

    let type0_id = builder.reserve();
    builder.set(
        type0_id,
        &format!(
            "<< /Type /Font /Subtype /Type0 /BaseFont /{} /Encoding /Identity-H /DescendantFonts [{} 0 R] /ToUnicode {} 0 R >>",
            base_name, cid_id, to_unicode_id
        ),
    );
    resource.type0 = type0_id;
}

fn tag(font: &TrueTypeFont) -> String {
    let mut hash: u32 = 2166136261;
    for c in font.postscript_name.encode_utf16() {
        hash = (hash ^ c as u32).wrapping_mul(16777619);
    }
    let mut letters = String::new();
    for _ in 0..6 {
        letters.push((b'A' + (hash % 26) as u8) as char);
        hash /= 26;
    }
    letters
}

fn sanitize(name: &str) -> String {
    let result: String = name
        .chars()
        .map(|c| {
            if matches!(c, ' ' | '(' | ')' | '/' | '<' | '>' | '[' | ']' | '{' | '}' | '%') {
                '_'
            } else {
                c
            }
        })
        .collect();
    if result.is_empty() {
        "Font".to_string()
    } else {
        result
    }
}

fn zlib_compress(data: &[u8]) -> Vec<u8> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    let _ = encoder.write_all(data);
    encoder.finish().unwrap_or_default()
}

fn write_stream_text(builder: &mut PdfBuilder, id: usize, text: &str) {
    write_stream_raw(builder, id, latin1(text));
}

fn write_stream_raw(builder: &mut PdfBuilder, id: usize, data: Vec<u8>) {
    let body = zlib_compress(&data);
    let mut stream = Vec::new();
    stream.extend_from_slice(
        format!(
            "<< /Length {} /Filter /FlateDecode >>\nstream\n",
            body.len()
        )
        .as_bytes(),
    );
    stream.extend_from_slice(&body);
    stream.extend_from_slice(b"\nendstream");
    builder.set_bytes(id, stream);
}

fn write_image(builder: &mut PdfBuilder, id: usize, data: &[u8]) {
    let Some((pixels, width, height)) = png_try_decode(data) else {
        return;
    };
    let compressed = zlib_compress(&pixels);
    let mut stream = Vec::new();
    stream.extend_from_slice(
        format!(
            "<< /Type /XObject /Subtype /Image /Width {} /Height {} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /FlateDecode /Length {} >>\nstream\n",
            width,
            height,
            compressed.len()
        )
        .as_bytes(),
    );
    stream.extend_from_slice(&compressed);
    stream.extend_from_slice(b"\nendstream");
    builder.set_bytes(id, stream);
}

fn add_font(
    resources: &mut Vec<FontResource>,
    resource_indices: &mut HashMap<usize, usize>,
    next_font: &mut usize,
    font: &Arc<TrueTypeFont>,
) -> usize {
    let key = font_key(font);
    if let Some(&index) = resource_indices.get(&key) {
        return index;
    }
    let index = resources.len();
    resources.push(FontResource {
        font: font.clone(),
        name: format!("F{}", *next_font),
        type0: 0,
        glyph_to_code_point: BTreeMap::new(),
    });
    *next_font += 1;
    resource_indices.insert(key, index);
    index
}

pub fn write_pdf(
    pages: &[PdfPageLayout],
    _fonts: &super::font::FontSet,
    document: &super::model::RtfDocument,
) -> Vec<u8> {
    let mut builder = PdfBuilder::new();
    let catalog_id = builder.reserve();
    let pages_id = builder.reserve();

    let mut resources: Vec<FontResource> = Vec::new();
    let mut resource_indices: HashMap<usize, usize> = HashMap::new();
    let mut next_font = 1usize;

    for page in pages {
        for line in all_lines(page) {
            for glyph in &line.glyphs {
                let index = add_font(
                    &mut resources,
                    &mut resource_indices,
                    &mut next_font,
                    &glyph.font,
                );
                let code_point = if glyph.draw_code_point != 0 {
                    glyph.draw_code_point
                } else {
                    glyph.code_point
                };
                if glyph.glyph_id > 0 && !glyph.skip_draw {
                    resources[index]
                        .glyph_to_code_point
                        .entry(glyph.glyph_id)
                        .or_insert(code_point);
                }
            }
        }
        for text in figure_texts(page) {
            for glyph in &text.glyphs {
                let index = add_font(
                    &mut resources,
                    &mut resource_indices,
                    &mut next_font,
                    &glyph.font,
                );
                if glyph.glyph_id > 0 {
                    resources[index]
                        .glyph_to_code_point
                        .entry(glyph.glyph_id)
                        .or_insert(glyph.code_point);
                }
            }
        }
    }
    for resource in &mut resources {
        write_font(&mut builder, resource);
    }

    let mut image_objects: HashMap<Vec<u8>, (usize, String)> = HashMap::new();
    for page in pages {
        for image in &page.images {
            let Some(data) = &image.data else {
                continue;
            };
            if image_objects.contains_key(data.as_slice()) {
                continue;
            }
            let id = builder.reserve();
            let name = format!("Im{}", image_objects.len() + 1);
            image_objects.insert(data.clone(), (id, name));
            write_image(&mut builder, id, data);
        }
    }

    let mut page_ids = Vec::new();
    for page in pages {
        let content_id = builder.reserve();
        let page_id = builder.reserve();
        page_ids.push(page_id);

        let mut used_fonts: HashSet<usize> = HashSet::new();
        for line in all_lines(page) {
            for glyph in &line.glyphs {
                used_fonts.insert(font_key(&glyph.font));
            }
        }
        for text in figure_texts(page) {
            for glyph in &text.glyphs {
                used_fonts.insert(font_key(&glyph.font));
            }
        }
        let mut used_images: Vec<(&[u8], String)> = Vec::new();
        for image in &page.images {
            if let Some(data) = &image.data {
                if let Some((_, name)) = image_objects.get(data.as_slice()) {
                    if !used_images.iter().any(|(d, _)| *d == data.as_slice()) {
                        used_images.push((data.as_slice(), name.clone()));
                    }
                }
            }
        }

        let content = build_content(
            page,
            &resources,
            &resource_indices,
            &image_objects,
            document,
        );
        write_stream_text(&mut builder, content_id, &content);

        let font_dictionary = resources
            .iter()
            .filter(|r| used_fonts.contains(&font_key(&r.font)))
            .map(|r| format!("/{} {} 0 R", r.name, r.type0))
            .collect::<Vec<_>>()
            .join(" ");
        let image_dictionary = used_images
            .iter()
            .filter_map(|(data, name)| {
                image_objects
                    .get(*data)
                    .map(|(id, _)| format!("/{} {} 0 R", name, id))
            })
            .collect::<Vec<_>>()
            .join(" ");
        builder.set(
            page_id,
            &format!(
                "<< /Type /Page /Parent {} 0 R /MediaBox [0 0 {} {}] /Resources << /Font << {} >> /XObject << {} >> >> /Contents {} 0 R >>",
                pages_id,
                number(page.width),
                number(page.height),
                font_dictionary,
                image_dictionary,
                content_id
            ),
        );
    }
    builder.set(
        catalog_id,
        &format!("<< /Type /Catalog /Pages {} 0 R >>", pages_id),
    );
    builder.set(
        pages_id,
        &format!(
            "<< /Type /Pages /Kids [{}] /Count {} >>",
            page_ids
                .iter()
                .map(|id| format!("{} 0 R", id))
                .collect::<Vec<_>>()
                .join(" "),
            page_ids.len()
        ),
    );
    builder.finish(catalog_id)
}

fn png_try_decode(data: &[u8]) -> Option<(Vec<u8>, u32, u32)> {
    if data.len() < 8 || data[0] != 0x89 || data[1] != 0x50 {
        return None;
    }
    let mut position = 8usize;
    let mut width = 0i64;
    let mut height = 0i64;
    let mut bit_depth = 8u8;
    let mut color_type = 2u8;
    let mut interlace = 0u8;
    let mut palette: Option<Vec<u8>> = None;
    let mut idat: Vec<u8> = Vec::new();
    while position + 8 <= data.len() {
        let length = u32::from_be_bytes([
            data[position],
            data[position + 1],
            data[position + 2],
            data[position + 3],
        ]) as usize;
        let kind = &data[position + 4..position + 8];
        let payload = position + 8;
        let Some(end) = payload.checked_add(length).and_then(|v| v.checked_add(4)) else {
            break;
        };
        if end > data.len() {
            break;
        }
        match kind {
            b"IHDR" => {
                if length < 13 {
                    break;
                }
                width = i32::from_be_bytes([
                    data[payload],
                    data[payload + 1],
                    data[payload + 2],
                    data[payload + 3],
                ]) as i64;
                height = i32::from_be_bytes([
                    data[payload + 4],
                    data[payload + 5],
                    data[payload + 6],
                    data[payload + 7],
                ]) as i64;
                bit_depth = data[payload + 8];
                color_type = data[payload + 9];
                interlace = data[payload + 12];
            }
            b"PLTE" => {
                palette = Some(data[payload..payload + length].to_vec());
            }
            b"IDAT" => {
                idat.extend_from_slice(&data[payload..payload + length]);
            }
            _ => {}
        }
        position = end;
        if kind == b"IEND" {
            break;
        }
    }
    if width <= 0 || height <= 0 || interlace != 0 {
        return None;
    }
    let channels = match color_type {
        0 => 1usize,
        2 => 3,
        3 => 1,
        4 => 2,
        6 => 4,
        _ => return None,
    };
    if !matches!(bit_depth, 1 | 2 | 4 | 8 | 16) {
        return None;
    }
    let bits_per_pixel = channels * bit_depth as usize;
    let width_usize = usize::try_from(width).ok()?;
    let height_usize = usize::try_from(height).ok()?;
    let stride = width_usize
        .checked_mul(bits_per_pixel)?
        .checked_add(7)?
        / 8;
    let mut decoded = Vec::new();
    {
        let mut decoder = ZlibDecoder::new(idat.as_slice());
        decoder.read_to_end(&mut decoded).ok()?;
    }
    let filter_bytes = ((bits_per_pixel + 7) / 8).max(1);
    let expected = stride.checked_add(1)?;
    if decoded.len() < expected {
        return None;
    }
    let mut lines: Vec<Vec<u8>> = Vec::with_capacity(height_usize);
    let mut previous = vec![0u8; stride];
    for row in 0..height_usize {
        let offset = row.checked_mul(expected)?;
        if offset + expected > decoded.len() {
            return None;
        }
        let filter = decoded[offset];
        let mut line = decoded[offset + 1..offset + 1 + stride].to_vec();
        unfilter_png(filter, &mut line, &previous, filter_bytes);
        lines.push(line.clone());
        previous = line;
    }
    let pixel_count = width_usize.checked_mul(height_usize)?.checked_mul(3)?;
    let mut pixels = vec![0u8; pixel_count];
    let mut output_index = 0usize;
    for row in 0..height_usize {
        let line = &lines[row];
        for column in 0..width_usize {
            let (r, g, b): (i32, i32, i32);
            if color_type == 3 {
                let index = png_sample(line, column, bit_depth);
                if let Some(palette) = &palette {
                    let at = index * 3;
                    if at + 2 >= palette.len() {
                        r = 0;
                        g = 0;
                        b = 0;
                    } else {
                        r = palette[at] as i32;
                        g = palette[at + 1] as i32;
                        b = palette[at + 2] as i32;
                    }
                } else {
                    r = 0;
                    g = 0;
                    b = 0;
                }
            } else if color_type == 0 || color_type == 4 {
                let value = png_sample(line, column, bit_depth) as i32;
                let scaled = match bit_depth {
                    8 | 16 => value,
                    _ => value * 255 / ((1 << bit_depth) - 1),
                };
                r = scaled;
                g = scaled;
                b = scaled;
            } else {
                let at = column * channels * bit_depth as usize / 8;
                if at + 2 >= line.len() {
                    r = 0;
                    g = 0;
                    b = 0;
                } else {
                    r = line[at] as i32;
                    g = line[at + 1] as i32;
                    b = line[at + 2] as i32;
                }
            }
            pixels[output_index] = r as u8;
            pixels[output_index + 1] = g as u8;
            pixels[output_index + 2] = b as u8;
            output_index += 3;
        }
    }
    Some((pixels, width as u32, height as u32))
}

fn png_sample(line: &[u8], column: usize, bit_depth: u8) -> usize {
    match bit_depth {
        8 => line.get(column).copied().unwrap_or(0) as usize,
        16 => line.get(column * 2).copied().unwrap_or(0) as usize,
        _ => {
            let bit = column * bit_depth as usize;
            let byte = line.get(bit / 8).copied().unwrap_or(0) as usize;
            (byte >> (8 - bit_depth as usize - bit % 8)) & ((1 << bit_depth) - 1)
        }
    }
}

fn unfilter_png(filter: u8, line: &mut [u8], previous: &[u8], bytes_per_pixel: usize) {
    match filter {
        0 => {}
        1 => {
            for i in bytes_per_pixel..line.len() {
                let left = line[i - bytes_per_pixel];
                line[i] = line[i].wrapping_add(left);
            }
        }
        2 => {
            for i in 0..line.len() {
                line[i] = line[i].wrapping_add(previous[i]);
            }
        }
        3 => {
            for i in 0..line.len() {
                let left = if i >= bytes_per_pixel {
                    line[i - bytes_per_pixel] as i32
                } else {
                    0
                };
                let predictor = ((left + previous[i] as i32) / 2) as u8;
                line[i] = line[i].wrapping_add(predictor);
            }
        }
        4 => {
            for i in 0..line.len() {
                let a = if i >= bytes_per_pixel {
                    line[i - bytes_per_pixel] as i32
                } else {
                    0
                };
                let b = previous[i] as i32;
                let c = if i >= bytes_per_pixel {
                    previous[i - bytes_per_pixel] as i32
                } else {
                    0
                };
                let p = a + b - c;
                let pa = (p - a).abs();
                let pb = (p - b).abs();
                let pc = (p - c).abs();
                let predictor = if pa <= pb && pa <= pc {
                    a
                } else if pb <= pc {
                    b
                } else {
                    c
                };
                line[i] = line[i].wrapping_add(predictor as u8);
            }
        }
        _ => {}
    }
}
