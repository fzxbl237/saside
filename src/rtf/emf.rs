use std::sync::Arc;

use super::font::TrueTypeFont;

#[derive(Clone, Debug, Default)]
pub struct VectorPath {
    pub points: Vec<(f64, f64)>,
    pub types: Vec<u8>,
}

#[derive(Clone, Debug)]
pub struct VectorPaintOp {
    pub path: VectorPath,
    pub color: i32,
    pub stroke: bool,
    pub width: f64,
    pub cap: i32,
    pub join: i32,
}

#[derive(Clone, Debug)]
pub struct VectorClipOp {
    pub path: VectorPath,
    pub combine: i32,
}

#[derive(Clone, Debug)]
pub struct VectorGlyph {
    pub font: Arc<TrueTypeFont>,
    pub glyph_id: i32,
    pub code_point: u32,
    pub x: f64,
    pub y: f64,
}

#[derive(Clone, Debug)]
pub struct VectorTextOp {
    pub m11: f64,
    pub m12: f64,
    pub m21: f64,
    pub m22: f64,
    pub size: f64,
    pub color: i32,
    pub glyphs: Vec<VectorGlyph>,
}

#[derive(Clone, Debug)]
pub enum VectorOp {
    Paint(VectorPaintOp),
    Clip(VectorClipOp),
    ResetClip,
    Text(VectorTextOp),
}

#[derive(Clone, Debug)]
pub struct VectorFigure {
    pub left: f64,
    pub top: f64,
    pub width: f64,
    pub height: f64,
    pub ops: Vec<VectorOp>,
}

pub struct EmfFigure;

impl EmfFigure {
    pub fn try_parse(data: &[u8]) -> Option<VectorFigure> {
        if data.len() < 88 || read_u32(data, 0) != 1 {
            return None;
        }
        if read_u32(data, 40) != 0x464D_4520 {
            return None;
        }
        let mut left = read_i32(data, 8) as f64;
        let mut top = read_i32(data, 12) as f64;
        let mut width = read_i32(data, 16) as f64 - left;
        let mut height = read_i32(data, 20) as f64 - top;
        if width <= 0.0 || height <= 0.0 {
            left = 0.0;
            top = 0.0;
            width = (read_i32(data, 32) - read_i32(data, 24)) as f64 * 72.0 / 2540.0;
            height = (read_i32(data, 36) - read_i32(data, 28)) as f64 * 72.0 / 2540.0;
        }
        if width <= 0.0 || height <= 0.0 {
            return None;
        }

        let mut figure = VectorFigure {
            left,
            top,
            width,
            height,
            ops: Vec::new(),
        };
        let Some(stream) = Self::emf_plus_stream(data) else {
            return Some(figure);
        };

        let mut objects: std::collections::HashMap<i32, Object> =
            std::collections::HashMap::new();
        let mut world = Matrix::identity();
        let mut page_scale = 1.0f64;

        let mut position = 0usize;
        while position + 12 <= stream.len() {
            let kind = read_u16(&stream, position);
            let flags = read_u16(&stream, position + 2);
            let size = read_u32(&stream, position + 4) as usize;
            if size < 12 || position + size > stream.len() {
                break;
            }
            let body_offset = position + 12;
            let body_end = position + size;

            match kind {
                0x4008 => {
                    let object_type = flags >> 8;
                    let id = (flags & 0xFF) as i32;
                    match object_type {
                        1 => {
                            objects.insert(
                                1 << 8 | id,
                                Object::Brush(Self::parse_brush(&stream, body_offset, body_end)),
                            );
                        }
                        2 => {
                            objects.insert(
                                2 << 8 | id,
                                Object::Pen(Self::parse_pen(&stream, body_offset, body_end)),
                            );
                        }
                        3 => {
                            objects.insert(
                                3 << 8 | id,
                                Object::Path(Self::parse_path(&stream, body_offset, body_end)),
                            );
                        }
                        6 => {
                            objects.insert(
                                6 << 8 | id,
                                Object::Font(Self::parse_font(&stream, body_offset, body_end)),
                            );
                        }
                        _ => {}
                    }
                }
                0x402A => {
                    if body_end - body_offset >= 24 {
                        world = read_matrix(&stream, body_offset);
                    }
                }
                0x402B => world = Matrix::identity(),
                0x402C => {
                    if body_end - body_offset >= 24 {
                        world = world.then(read_matrix(&stream, body_offset));
                    }
                }
                0x402D => {
                    if body_end - body_offset >= 8 {
                        let dx = read_f32(&stream, body_offset) as f64;
                        let dy = read_f32(&stream, body_offset + 4) as f64;
                        world = world.then(Matrix {
                            m11: 1.0,
                            m12: 0.0,
                            m21: 0.0,
                            m22: 1.0,
                            dx,
                            dy,
                        });
                    }
                }
                0x402E => {
                    if body_end - body_offset >= 8 {
                        let sx = read_f32(&stream, body_offset) as f64;
                        let sy = read_f32(&stream, body_offset + 4) as f64;
                        world = world.then(Matrix {
                            m11: sx,
                            m12: 0.0,
                            m21: 0.0,
                            m22: sy,
                            dx: 0.0,
                            dy: 0.0,
                        });
                    }
                }
                0x402F => {
                    if body_end - body_offset >= 4 {
                        let angle = read_f32(&stream, body_offset) as f64 * std::f64::consts::PI
                            / 180.0;
                        let cos = angle.cos();
                        let sin = angle.sin();
                        world = world.then(Matrix {
                            m11: cos,
                            m12: sin,
                            m21: -sin,
                            m22: cos,
                            dx: 0.0,
                            dy: 0.0,
                        });
                    }
                }
                0x4030 => {
                    if body_end - body_offset >= 4 {
                        page_scale = read_f32(&stream, body_offset) as f64;
                    }
                }
                0x4031 => figure.ops.push(VectorOp::ResetClip),
                0x4033 => {
                    let id = (flags & 0xFF) as i32;
                    if let Some(Object::Path(path)) = objects.get(&(3 << 8 | id)) {
                        figure.ops.push(VectorOp::Clip(VectorClipOp {
                            path: to_device(path, world, page_scale),
                            combine: ((flags >> 8) & 0xF) as i32,
                        }));
                    }
                }
                0x4014 => {
                    let id = (flags & 0xFF) as i32;
                    if let Some(Object::Path(path)) = objects.get(&(3 << 8 | id)) {
                        let color = if flags & 0x8000 != 0 {
                            read_u32(&stream, body_offset) as i32
                        } else if let Some(Object::Brush(brush)) = objects.get(&(1 << 8 | id)) {
                            brush.color
                        } else {
                            0xFF00_0000u32 as i32
                        };
                        figure.ops.push(VectorOp::Paint(VectorPaintOp {
                            path: to_device(path, world, page_scale),
                            color,
                            stroke: false,
                            width: 1.0,
                            cap: 0,
                            join: 0,
                        }));
                    }
                }
                0x4015 => {
                    let id = (flags & 0xFF) as i32;
                    if let Some(Object::Path(path)) = objects.get(&(3 << 8 | id)) {
                        let pen = if body_end - body_offset >= 4 {
                            let pen_id = read_u32(&stream, body_offset) as i32;
                            match objects.get(&(2 << 8 | pen_id)) {
                                Some(Object::Pen(pen)) => Some(pen.clone()),
                                _ => None,
                            }
                        } else {
                            None
                        };
                        figure.ops.push(VectorOp::Paint(VectorPaintOp {
                            path: to_device(path, world, page_scale),
                            color: pen.as_ref().map_or(0xFF00_0000u32 as i32, |p| p.color),
                            stroke: true,
                            width: pen.as_ref().map_or(1.0, |p| p.width) * page_scale,
                            cap: pen.as_ref().map_or(0, |p| p.cap),
                            join: pen.as_ref().map_or(0, |p| p.join),
                        }));
                    }
                }
                0x4036 => {
                    let font_id = (flags & 0xFF) as i32;
                    if let Some(Object::Font(font)) = objects.get(&(6 << 8 | font_id)) {
                        if let Some(text) = parse_driver_string(
                            &stream,
                            body_offset,
                            body_end,
                            flags,
                            font,
                            world,
                            page_scale,
                        ) {
                            if !text.glyphs.is_empty() {
                                figure.ops.push(VectorOp::Text(text));
                            }
                        }
                    }
                }
                _ => {}
            }
            position += size;
        }
        Some(figure)
    }

    fn emf_plus_stream(data: &[u8]) -> Option<Vec<u8>> {
        let mut chunks: Vec<u8> = Vec::with_capacity(data.len());
        let mut position = 0usize;
        while position + 8 <= data.len() {
            let kind = read_u32(data, position);
            let size = read_u32(data, position + 4) as usize;
            if size < 8 || position + size > data.len() {
                break;
            }
            if kind == 70 && size >= 16 {
                let comment = position + 8;
                let cb = read_u32(data, comment) as usize;
                if cb >= 4
                    && comment + 4 + cb <= data.len()
                    && data.get(comment + 4..comment + 8) == Some(b"EMF+")
                {
                    chunks.extend_from_slice(&data[comment + 8..comment + 4 + cb]);
                }
            }
            position += size;
        }
        if chunks.is_empty() {
            None
        } else {
            Some(chunks)
        }
    }

    fn parse_brush(data: &[u8], off: usize, end: usize) -> BrushData {
        let mut brush = BrushData::default();
        if end - off >= 12 && read_u32(data, off + 4) == 0 {
            brush.color = read_u32(data, off + 8) as i32;
        }
        brush
    }

    fn parse_pen(data: &[u8], off: usize, end: usize) -> PenData {
        let mut pen = PenData::default();
        let len = end - off;
        if len < 20 {
            return pen;
        }
        let flags = read_u32(data, off + 8);
        pen.width = read_f32(data, off + 16) as f64;
        let mut optional = 20usize;
        let mut start_cap = 0i32;
        if flags & 0x2 != 0 {
            start_cap = read_u32(data, off + optional) as i32;
            optional += 4;
        }
        if flags & 0x4 != 0 {
            optional += 4;
        }
        if flags & 0x8 != 0 {
            pen.join = read_u32(data, off + optional) as i32;
        }
        pen.cap = match start_cap {
            1 => 2,
            2 => 1,
            _ => 0,
        };
        pen.join = match pen.join {
            1 => 2,
            2 => 1,
            _ => 0,
        };
        let brush = off + len - 12;
        if len >= 32
            && read_u32(data, brush) == 0xDBC0_1002
            && read_u32(data, brush + 4) == 0
        {
            pen.color = read_u32(data, brush + 8) as i32;
        }
        pen
    }

    fn parse_path(data: &[u8], off: usize, end: usize) -> PathData {
        let len = end - off;
        let mut path = PathData::default();
        if len < 12 {
            return path;
        }
        let count = read_u32(data, off + 4) as usize;
        if count == 0 || 12usize.saturating_add(count * 8).saturating_add(count) > len {
            return path;
        }
        path.x = vec![0.0; count];
        path.y = vec![0.0; count];
        for i in 0..count {
            path.x[i] = read_f32(data, off + 12 + i * 8) as f64;
            path.y[i] = read_f32(data, off + 16 + i * 8) as f64;
        }
        path.types = data[off + 12 + count * 8..off + 12 + count * 8 + count].to_vec();
        path
    }

    fn parse_font(data: &[u8], off: usize, end: usize) -> FontData {
        let len = end - off;
        let mut font = FontData::default();
        if len < 24 {
            return font;
        }
        font.size = read_f32(data, off + 4) as f64;
        font.style = read_u32(data, off + 12) as i32;
        let length = read_u32(data, off + 20) as usize;
        if length > 0 && 24usize.saturating_add(length * 2) <= len {
            let bytes = &data[off + 24..off + 24 + length * 2];
            let units: Vec<u16> = bytes
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            font.name = String::from_utf16_lossy(&units);
        }
        font
    }
}

impl Default for BrushData {
    fn default() -> Self {
        Self {
            color: 0xFF00_0000u32 as i32,
        }
    }
}

struct BrushData {
    color: i32,
}

#[derive(Clone)]
struct PenData {
    color: i32,
    width: f64,
    cap: i32,
    join: i32,
}

#[derive(Default)]
struct PathData {
    x: Vec<f64>,
    y: Vec<f64>,
    types: Vec<u8>,
}

struct FontData {
    name: String,
    size: f64,
    style: i32,
}

impl Default for FontData {
    fn default() -> Self {
        Self {
            name: String::new(),
            size: 11.0,
            style: 0,
        }
    }
}

enum Object {
    Brush(BrushData),
    Pen(PenData),
    Path(PathData),
    Font(FontData),
}

impl Default for PenData {
    fn default() -> Self {
        Self {
            color: 0xFF00_0000u32 as i32,
            width: 1.0,
            cap: 0,
            join: 0,
        }
    }
}

#[derive(Clone, Copy)]
struct Matrix {
    m11: f64,
    m12: f64,
    m21: f64,
    m22: f64,
    dx: f64,
    dy: f64,
}

impl Matrix {
    fn identity() -> Self {
        Self {
            m11: 1.0,
            m12: 0.0,
            m21: 0.0,
            m22: 1.0,
            dx: 0.0,
            dy: 0.0,
        }
    }

    fn apply(&self, x: f64, y: f64) -> (f64, f64) {
        (
            self.m11 * x + self.m21 * y + self.dx,
            self.m12 * x + self.m22 * y + self.dy,
        )
    }

    fn then(&self, next: Matrix) -> Matrix {
        Matrix {
            m11: next.m11 * self.m11 + next.m21 * self.m12,
            m12: next.m12 * self.m11 + next.m22 * self.m12,
            m21: next.m11 * self.m21 + next.m21 * self.m22,
            m22: next.m12 * self.m21 + next.m22 * self.m22,
            dx: next.m11 * self.dx + next.m21 * self.dy + next.dx,
            dy: next.m12 * self.dx + next.m22 * self.dy + next.dy,
        }
    }
}

fn to_device(path: &PathData, world: Matrix, page_scale: f64) -> VectorPath {
    let mut result = VectorPath::default();
    for i in 0..path.x.len() {
        let (x, y) = world.apply(path.x[i], path.y[i]);
        result.points.push((x * page_scale, y * page_scale));
        result
            .types
            .push(if i < path.types.len() { path.types[i] } else { 1 });
    }
    result
}

fn parse_driver_string(
    stream: &[u8],
    off: usize,
    end: usize,
    flags: u16,
    font: &FontData,
    world: Matrix,
    page_scale: f64,
) -> Option<VectorTextOp> {
    let len = end - off;
    if len < 16 {
        return None;
    }
    let brush = read_u32(stream, off) as i32;
    let options = read_u32(stream, off + 4);
    let matrix_present = read_u32(stream, off + 8) != 0;
    let count = read_u32(stream, off + 12) as usize;
    if count == 0 || 16usize.saturating_add(count * 2).saturating_add(count * 8) > len {
        return None;
    }
    let mut linear = world;
    if matrix_present {
        let at = off + 16 + count * 2 + count * 8;
        if at + 24 > end {
            return None;
        }
        linear = read_matrix(stream, at).then(world);
    }
    let face = find_face(&font.name, font.style)?;
    let mut text = VectorTextOp {
        m11: linear.m11 * page_scale,
        m12: linear.m12 * page_scale,
        m21: linear.m21 * page_scale,
        m22: linear.m22 * page_scale,
        size: font.size,
        color: if flags & 0x8000 != 0 {
            brush
        } else {
            0xFF11_1111u32 as i32
        },
        glyphs: Vec::new(),
    };
    for i in 0..count {
        let value = read_u16(stream, off + 16 + i * 2) as u32;
        let px = read_f32(stream, off + 16 + count * 2 + i * 8) as f64;
        let py = read_f32(stream, off + 16 + count * 2 + i * 8 + 4) as f64;
        let (glyph_face, glyph_id, code_point) = if options & 1 != 0 {
            let cp = value;
            let gf = glyph_face(&face, cp).unwrap_or_else(|| face.clone());
            let gid = gf.glyph_for(cp);
            (gf, gid, cp)
        } else {
            (face.clone(), value as i32, 0)
        };
        if glyph_id <= 0 {
            continue;
        }
        let (x, y) = world.apply(px, py);
        text.glyphs.push(VectorGlyph {
            font: glyph_face,
            glyph_id,
            code_point,
            x: x * page_scale,
            y: y * page_scale,
        });
    }
    Some(text)
}

fn find_face(name: &str, style: i32) -> Option<Arc<TrueTypeFont>> {
    let bold = style & 1 != 0;
    let italic = style & 2 != 0;
    if let Some(face) = TrueTypeFont::find(name, bold, italic) {
        return Some(face);
    }
    let lower = name.to_ascii_lowercase();
    if lower.contains("albany") {
        return TrueTypeFont::find("Arial", bold, italic);
    }
    if lower.contains("cumberland") {
        return TrueTypeFont::find("Times New Roman", bold, italic);
    }
    None
}

fn glyph_face(face: &Arc<TrueTypeFont>, code_point: u32) -> Option<Arc<TrueTypeFont>> {
    if face.contains(code_point) {
        return Some(face.clone());
    }
    for name in ["Arial Unicode MS", "Arial", "SimSun"] {
        if let Some(candidate) = TrueTypeFont::find(name, false, false) {
            if candidate.contains(code_point) {
                return Some(candidate);
            }
        }
    }
    None
}

fn read_matrix(data: &[u8], off: usize) -> Matrix {
    Matrix {
        m11: read_f32(data, off) as f64,
        m12: read_f32(data, off + 4) as f64,
        m21: read_f32(data, off + 8) as f64,
        m22: read_f32(data, off + 12) as f64,
        dx: read_f32(data, off + 16) as f64,
        dy: read_f32(data, off + 20) as f64,
    }
}

fn read_u16(data: &[u8], off: usize) -> u16 {
    if off + 2 <= data.len() {
        u16::from_le_bytes([data[off], data[off + 1]])
    } else {
        0
    }
}

fn read_u32(data: &[u8], off: usize) -> u32 {
    if off + 4 <= data.len() {
        u32::from_le_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]])
    } else {
        0
    }
}

fn read_i32(data: &[u8], off: usize) -> i32 {
    read_u32(data, off) as i32
}

fn read_f32(data: &[u8], off: usize) -> f32 {
    f32::from_bits(read_u32(data, off))
}
