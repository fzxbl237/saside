use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, RwLock};

use super::model::{RtfBlock, RtfDocument, RtfFontDef, RtfParagraph, RtfRun};

#[derive(Clone, Debug)]
struct FontFaceRef {
    path: String,
    face_index: usize,
    #[allow(dead_code)]
    family: String,
    subfamily: String,
    bold: bool,
    italic: bool,
}

#[derive(Clone, Copy, Debug)]
struct CmapSubtable {
    format: u16,
    offset: usize,
}

#[derive(Debug)]
#[allow(dead_code)]
pub struct TrueTypeFont {
    pub path: String,
    pub face_index: usize,
    pub key: String,
    pub family: String,
    pub subfamily: String,
    pub postscript_name: String,
    pub bold: bool,
    pub italic: bool,
    pub units_per_em: i32,
    pub num_glyphs: i32,
    pub cap_height_units: i32,
    pub bbox_x_min: i32,
    pub bbox_y_min: i32,
    pub bbox_x_max: i32,
    pub bbox_y_max: i32,
    pub italic_angle: f64,
    pub ascent_units: i32,
    pub descent_units: i32,
    pub line_gap_units: i32,
    pub win_ascent_units: i32,
    pub win_descent_units: i32,
    pub is_east_asian: bool,
    pub superscript_scale: f64,
    pub superscript_rise: f64,
    pub subscript_scale: f64,
    pub subscript_offset: f64,

    data: Vec<u8>,
    tables: HashMap<[u8; 4], (usize, usize)>,
    hmtx_offset: usize,
    number_of_h_metrics: usize,
    loca_offset: Option<usize>,
    loca_length: usize,
    glyf_offset: Option<usize>,
    glyf_length: usize,
    long_loca: bool,
    cmap_sub: Option<CmapSubtable>,
}

impl TrueTypeFont {
    fn from_file(path: String, face_index: usize, data: Vec<u8>) -> Self {
        let face_offset = Self::face_offset(&data, face_index);
        let tables = Self::read_table_directory(&data, face_offset);
        let table = |tag: &[u8; 4]| tables.get(tag).copied();

        let head = table(b"head");
        let hhea = table(b"hhea");
        let hmtx = table(b"hmtx");
        let os2 = table(b"OS/2");
        let maxp = table(b"maxp");
        let post = table(b"post");
        let loca = table(b"loca");
        let glyf = table(b"glyf");
        let name = table(b"name");
        let cmap = table(b"cmap");

        let u16_at = |off: usize| -> u16 {
            if off + 2 <= data.len() {
                u16::from_be_bytes([data[off], data[off + 1]])
            } else {
                0
            }
        };
        let s16_at = |off: usize| -> i32 { u16_at(off) as i16 as i32 };
        let u32_at = |off: usize| -> u32 {
            if off + 4 <= data.len() {
                u32::from_be_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]])
            } else {
                0
            }
        };

        let mut units_per_em = head.map_or(1000, |(o, _)| u16_at(o + 18) as i32);
        if units_per_em <= 0 {
            units_per_em = 1000;
        }
        let mut ascent_units = hhea.map_or(0, |(o, _)| s16_at(o + 4));
        let mut descent_units = hhea.map_or(0, |(o, _)| s16_at(o + 6));
        let line_gap_units = hhea.map_or(0, |(o, _)| s16_at(o + 8));
        if ascent_units <= 0 {
            if let Some((o, _)) = head {
                ascent_units = s16_at(o + 38);
                descent_units = s16_at(o + 40);
            }
        }
        let num_glyphs = maxp.map_or(0, |(o, _)| u16_at(o + 4) as i32);
        let long_loca = head.is_some_and(|(o, _)| u16_at(o + 50) == 1);
        let loca_offset = loca.map(|(o, _)| o);
        let loca_length = loca.map_or(0, |(_, l)| l);
        let glyf_offset = glyf.map(|(o, _)| o);
        let glyf_length = glyf.map_or(0, |(_, l)| l);
        let bbox_x_min = head.map_or(0, |(o, _)| s16_at(o + 36));
        let bbox_y_min = head.map_or(0, |(o, _)| s16_at(o + 38));
        let bbox_x_max = head.map_or(0, |(o, _)| s16_at(o + 40));
        let bbox_y_max = head.map_or(0, |(o, _)| s16_at(o + 42));
        let number_of_h_metrics = hhea.map_or(0, |(o, _)| u16_at(o + 34) as usize);
        let hmtx_offset = hmtx.map_or(usize::MAX, |(o, _)| o);

        let mut cap_height_units = 0i32;
        let mut win_ascent_units = 0i32;
        let mut win_descent_units = 0i32;
        if let Some((o, _)) = os2 {
            let version = u16_at(o);
            if version >= 2 && o + 90 <= data.len() {
                cap_height_units = s16_at(o + 88);
            }
            if o + 78 <= data.len() {
                win_ascent_units = u16_at(o + 74) as i32;
                win_descent_units = u16_at(o + 76) as i32;
            }
            if ascent_units <= 0 {
                ascent_units = s16_at(o + 68);
                descent_units = s16_at(o + 70);
            }
        }
        if cap_height_units <= 0 {
            cap_height_units = (ascent_units as f64 * 0.72) as i32;
        }
        let italic_angle = post.map_or(0.0, |(o, _)| u32_at(o + 4) as i32 as f64 / 65536.0);
        if win_ascent_units <= 0 {
            win_ascent_units = ascent_units;
        }
        if win_descent_units <= 0 {
            win_descent_units = -descent_units;
        }

        let cmap_sub = cmap.and_then(|(o, _)| Self::pick_cmap_subtable(&data, o));
        let (family, subfamily, postscript_name) =
            name.map_or_else(|| (String::new(), String::new(), String::new()), |(o, _)| {
                Self::read_names(&data, o)
            });

        let bold = contains_ignore_ascii_case(&subfamily, "Bold")
            || contains_ignore_ascii_case(&postscript_name, "Bold");
        let italic = contains_ignore_ascii_case(&subfamily, "Italic")
            || contains_ignore_ascii_case(&subfamily, "Oblique")
            || contains_ignore_ascii_case(&postscript_name, "Italic")
            || contains_ignore_ascii_case(&postscript_name, "Oblique");

        let is_east_asian = cmap_sub.is_some_and(|sub| Self::cmap_lookup(&data, sub, 0x4E00) > 0);

        let mut superscript_scale = 0.65;
        let mut superscript_rise = 0.35;
        if is_east_asian {
            if let Some((o, len)) = os2 {
                let y_size = s16_at(o + 20);
                let y_offset = s16_at(o + 24);
                if y_size > 0 {
                    let code_pages = if len >= 82 { u32_at(o + 78) } else { 0 };
                    let japanese =
                        (code_pages & (1u32 << 17)) != 0 && (code_pages & (1u32 << 18)) == 0;
                    superscript_scale = if japanese {
                        0.6
                    } else {
                        (y_size as f64 / units_per_em as f64).clamp(0.5, 0.65)
                    };
                    superscript_rise = if y_offset > 0 {
                        (y_offset as f64 / units_per_em as f64).min(1.0 - superscript_scale)
                    } else {
                        1.0 - superscript_scale
                    };
                }
            }
        }

        let mut subscript_scale = 0.65;
        let mut subscript_offset = 0.139;
        if let Some((o, _)) = os2 {
            let y_size = s16_at(o + 18);
            let y_offset = s16_at(o + 22);
            if y_size > 0 {
                subscript_scale = (y_size as f64 / units_per_em as f64).clamp(0.4, 0.65);
            }
            if y_offset > 0 {
                subscript_offset = y_offset as f64 / units_per_em as f64;
            }
        }

        let key = format!("{}#{face_index}", path.to_ascii_lowercase());
        Self {
            path,
            face_index,
            key,
            family,
            subfamily,
            postscript_name,
            bold,
            italic,
            units_per_em,
            num_glyphs,
            cap_height_units,
            bbox_x_min,
            bbox_y_min,
            bbox_x_max,
            bbox_y_max,
            italic_angle,
            ascent_units,
            descent_units,
            line_gap_units,
            win_ascent_units,
            win_descent_units,
            is_east_asian,
            superscript_scale,
            superscript_rise,
            subscript_scale,
            subscript_offset,
            data,
            tables,
            hmtx_offset,
            number_of_h_metrics,
            loca_offset,
            loca_length,
            glyf_offset,
            glyf_length,
            long_loca,
            cmap_sub,
        }
    }

    fn face_offset(data: &[u8], face_index: usize) -> usize {
        if data.len() < 12 || u32::from_be_bytes([data[0], data[1], data[2], data[3]]) != 0x74746366
        {
            return 0;
        }
        let count = u32::from_be_bytes([data[8], data[9], data[10], data[11]]) as usize;
        if count == 0 {
            return 0;
        }
        let idx = face_index.min(count - 1);
        let off = 12 + idx * 4;
        if off + 4 > data.len() {
            return 0;
        }
        u32::from_be_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]]) as usize
    }

    fn read_table_directory(data: &[u8], face_offset: usize) -> HashMap<[u8; 4], (usize, usize)> {
        let mut map = HashMap::new();
        if face_offset + 6 > data.len() {
            return map;
        }
        let count = u16::from_be_bytes([data[face_offset + 4], data[face_offset + 5]]) as usize;
        for i in 0..count {
            let rec = face_offset + 12 + i * 16;
            if rec + 16 > data.len() {
                break;
            }
            let tag = [data[rec], data[rec + 1], data[rec + 2], data[rec + 3]];
            let offset =
                u32::from_be_bytes([data[rec + 8], data[rec + 9], data[rec + 10], data[rec + 11]])
                    as usize;
            let length = u32::from_be_bytes([
                data[rec + 12],
                data[rec + 13],
                data[rec + 14],
                data[rec + 15],
            ]) as usize;
            map.insert(tag, (offset, length));
        }
        map
    }

    fn read_names(data: &[u8], name: usize) -> (String, String, String) {
        let u16_at = |off: usize| -> u16 {
            if off + 2 <= data.len() {
                u16::from_be_bytes([data[off], data[off + 1]])
            } else {
                0
            }
        };
        let count = u16_at(name + 2) as usize;
        let strings = name + u16_at(name + 4) as usize;
        let mut best_family = String::new();
        let mut best_sub = String::new();
        let mut best_ps = String::new();
        let mut best_rank = -1i32;

        for i in 0..count {
            let rec = name + 6 + i * 12;
            if rec + 12 > data.len() {
                break;
            }
            let platform = u16_at(rec);
            let encoding = u16_at(rec + 2);
            let language = u16_at(rec + 4);
            let name_id = u16_at(rec + 6);
            let length = u16_at(rec + 8) as usize;
            let offset = u16_at(rec + 10) as usize;
            if !(1..=6).contains(&name_id) && !(16..=17).contains(&name_id) {
                continue;
            }
            let rank = if platform == 3 && language == 0x409 {
                3
            } else if platform == 3 {
                2
            } else if platform == 1 {
                1
            } else {
                0
            };
            if rank < best_rank && name_id != 6 {
                continue;
            }
            let text = decode_ttf_name(data, strings + offset, length, platform, encoding);
            if text.is_empty() {
                continue;
            }
            match name_id {
                1 => {
                    if rank >= best_rank || best_family.is_empty() {
                        best_family = text;
                    }
                    best_rank = best_rank.max(rank);
                }
                2 => {
                    if rank >= best_rank || best_sub.is_empty() {
                        best_sub = text;
                    }
                    best_rank = best_rank.max(rank);
                }
                16 => best_family = text,
                17 => best_sub = text,
                6 => {
                    if best_ps.is_empty() {
                        best_ps = text;
                    }
                }
                _ => {}
            }
        }
        if best_ps.is_empty() {
            best_ps = best_family.replace(' ', "");
        }
        (best_family, best_sub, best_ps)
    }

    fn pick_cmap_subtable(data: &[u8], cmap_offset: usize) -> Option<CmapSubtable> {
        let u16_at = |off: usize| -> u16 {
            if off + 2 <= data.len() {
                u16::from_be_bytes([data[off], data[off + 1]])
            } else {
                0
            }
        };
        let u32_at = |off: usize| -> u32 {
            if off + 4 <= data.len() {
                u32::from_be_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]])
            } else {
                0
            }
        };
        let count = u16_at(cmap_offset + 2) as usize;
        let mut best: Option<CmapSubtable> = None;
        let mut best_score = -1i32;
        for i in 0..count {
            let rec = cmap_offset + 4 + i * 8;
            if rec + 8 > data.len() {
                break;
            }
            let platform = u16_at(rec);
            let encoding = u16_at(rec + 2);
            let sub = cmap_offset + u32_at(rec + 4) as usize;
            let format = u16_at(sub);
            let score = match format {
                12 => {
                    if platform == 3 && encoding == 10 {
                        6
                    } else {
                        5
                    }
                }
                4 => {
                    if platform == 3 && encoding == 1 {
                        4
                    } else if platform == 0 {
                        3
                    } else {
                        2
                    }
                }
                6 => 1,
                _ => 0,
            };
            if score > best_score {
                best_score = score;
                best = Some(CmapSubtable {
                    format,
                    offset: sub,
                });
            }
        }
        best
    }

    fn cmap_lookup(data: &[u8], sub: CmapSubtable, cp: u32) -> i32 {
        match sub.format {
            4 => Self::cmap_format4(data, sub.offset, cp),
            12 => Self::cmap_format12(data, sub.offset, cp),
            6 => Self::cmap_format6(data, sub.offset, cp),
            _ => 0,
        }
    }

    fn cmap_format4(data: &[u8], sub: usize, cp: u32) -> i32 {
        if cp > 0xFFFF {
            return 0;
        }
        let u16_at = |off: usize| -> u16 {
            if off + 2 <= data.len() {
                u16::from_be_bytes([data[off], data[off + 1]])
            } else {
                0
            }
        };
        let s16_at = |off: usize| -> i32 { u16_at(off) as i16 as i32 };
        let seg_count = u16_at(sub + 6) as usize / 2;
        let end_codes = sub + 14;
        let start_codes = end_codes + seg_count * 2 + 2;
        let id_deltas = start_codes + seg_count * 2;
        let id_range_offsets = id_deltas + seg_count * 2;
        for i in 0..seg_count {
            let end = u16_at(end_codes + i * 2) as u32;
            if cp > end {
                continue;
            }
            let start = u16_at(start_codes + i * 2) as u32;
            if cp < start {
                return 0;
            }
            let delta = s16_at(id_deltas + i * 2);
            let range_offset = u16_at(id_range_offsets + i * 2) as usize;
            if range_offset == 0 {
                return ((cp as i32 + delta) & 0xFFFF) as i32;
            }
            let addr = id_range_offsets + i * 2 + range_offset + (cp - start) as usize * 2;
            let glyph = u16_at(addr) as i32;
            if glyph == 0 {
                return 0;
            }
            return (glyph + delta) & 0xFFFF;
        }
        0
    }

    fn cmap_format12(data: &[u8], sub: usize, cp: u32) -> i32 {
        let u32_at = |off: usize| -> u32 {
            if off + 4 <= data.len() {
                u32::from_be_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]])
            } else {
                0
            }
        };
        let groups = u32_at(sub + 12) as i32;
        let mut low = 0i32;
        let mut high = groups - 1;
        let record = sub + 16;
        while low <= high {
            let mid = (low + high) / 2;
            let group = record + mid as usize * 12;
            let start = u32_at(group);
            let end = u32_at(group + 4);
            if cp < start {
                high = mid - 1;
            } else if cp > end {
                low = mid + 1;
            } else {
                return (u32_at(group + 8) + (cp - start)) as i32;
            }
        }
        0
    }

    fn cmap_format6(data: &[u8], sub: usize, cp: u32) -> i32 {
        let u16_at = |off: usize| -> u16 {
            if off + 2 <= data.len() {
                u16::from_be_bytes([data[off], data[off + 1]])
            } else {
                0
            }
        };
        let first = u16_at(sub + 6) as u32;
        let count = u16_at(sub + 8) as u32;
        if cp < first || cp >= first + count {
            return 0;
        }
        u16_at(sub + 10 + (cp - first) as usize * 2) as i32
    }

    pub fn glyph_for(&self, code_point: u32) -> i32 {
        self.cmap_sub
            .map_or(0, |sub| Self::cmap_lookup(&self.data, sub, code_point))
    }

    pub fn contains(&self, code_point: u32) -> bool {
        self.glyph_for(code_point) > 0
    }

    pub fn advance_width(&self, gid: i32) -> i32 {
        if self.number_of_h_metrics == 0 || self.hmtx_offset == usize::MAX {
            return self.units_per_em;
        }
        let idx = if gid < 0 {
            0
        } else if (gid as usize) >= self.number_of_h_metrics {
            self.number_of_h_metrics - 1
        } else {
            gid as usize
        };
        let off = self.hmtx_offset + idx * 4;
        if off + 2 <= self.data.len() {
            u16::from_be_bytes([self.data[off], self.data[off + 1]]) as i32
        } else {
            self.units_per_em
        }
    }

    pub fn width_for(&self, gid: i32, size_points: f64) -> f64 {
        self.advance_width(gid) as f64 * size_points / self.units_per_em as f64
    }

    pub fn line_height_for(&self, size_points: f64) -> f64 {
        (self.ascent_units - self.descent_units + self.line_gap_units) as f64 * size_points
            / self.units_per_em as f64
    }

    #[allow(dead_code)]
    pub fn ascent_for(&self, size_points: f64) -> f64 {
        self.ascent_units as f64 * size_points / self.units_per_em as f64
    }

    pub fn descent_for(&self, size_points: f64) -> f64 {
        (-self.descent_units) as f64 * size_points / self.units_per_em as f64
    }

    pub fn east_asian_line_height_for(&self, size_points: f64) -> f64 {
        (self.win_ascent_units + self.win_descent_units) as f64 * size_points
            / self.units_per_em as f64
            + 0.3 * size_points
    }

    pub fn east_asian_ascent_for(&self, size_points: f64) -> f64 {
        self.win_ascent_units as f64 * size_points / self.units_per_em as f64 + 0.15 * size_points
    }

    pub fn east_asian_descent_for(&self, size_points: f64) -> f64 {
        self.win_descent_units as f64 * size_points / self.units_per_em as f64 + 0.15 * size_points
    }

    pub fn subset(&self, used_glyphs: &HashSet<i32>) -> Vec<u8> {
        let mut used: HashSet<i32> = used_glyphs.clone();
        used.insert(0);
        let existing: Vec<i32> = used.iter().copied().collect();
        for gid in existing {
            self.add_components(gid, &mut used);
        }
        used.insert(0);

        let num = self.num_glyphs.max(0) as usize;
        let mut glyf_stream: Vec<u8> = Vec::new();
        let mut loca: Vec<u32> = vec![0; num + 1];
        for gid in 0..num {
            loca[gid] = glyf_stream.len() as u32;
            if used.contains(&(gid as i32)) {
                let (start, end) = self.glyph_range(gid as i32);
                if end > start {
                    glyf_stream.extend_from_slice(&self.data[start..end]);
                    while glyf_stream.len() % 4 != 0 {
                        glyf_stream.push(0);
                    }
                }
            }
        }
        loca[num] = glyf_stream.len() as u32;

        let mut loca_bytes = vec![0u8; (num + 1) * 4];
        for (i, v) in loca.iter().enumerate() {
            let b = v.to_be_bytes();
            loca_bytes[i * 4..i * 4 + 4].copy_from_slice(&b);
        }

        let mut head = self.table_bytes(b"head");
        if head.len() >= 52 {
            head[50] = 0;
            head[51] = 1;
            head[8] = 0;
            head[9] = 0;
            head[10] = 0;
            head[11] = 0;
        }
        let maxp = self.table_bytes(b"maxp");
        let hmtx = self.table_bytes(b"hmtx");
        let hhea = self.table_bytes(b"hhea");
        let os2 = self.table_bytes(b"OS/2");
        let post = self.table_bytes(b"post");
        let name = self.table_bytes(b"name");
        let cvt = self.table_bytes(b"cvt ");
        let fpgm = self.table_bytes(b"fpgm");
        let prep = self.table_bytes(b"prep");
        let gasp = self.table_bytes(b"gasp");

        use std::collections::BTreeMap;
        let mut tables: BTreeMap<[u8; 4], Vec<u8>> = BTreeMap::new();
        tables.insert(*b"head", head);
        tables.insert(*b"hhea", hhea);
        tables.insert(*b"maxp", maxp);
        tables.insert(*b"hmtx", hmtx);
        tables.insert(*b"loca", loca_bytes);
        tables.insert(*b"glyf", glyf_stream);
        for (tag, bytes) in [
            (*b"OS/2", os2),
            (*b"post", post),
            (*b"name", name),
            (*b"cvt ", cvt),
            (*b"fpgm", fpgm),
            (*b"prep", prep),
            (*b"gasp", gasp),
        ] {
            if !bytes.is_empty() {
                tables.insert(tag, bytes);
            }
        }
        Self::write_font(&tables)
    }

    fn table_bytes(&self, tag: &[u8; 4]) -> Vec<u8> {
        match self.tables.get(tag) {
            Some((o, l)) if *o <= self.data.len() && *l <= self.data.len() - *o => {
                self.data[*o..*o + *l].to_vec()
            }
            _ => Vec::new(),
        }
    }

    fn u16_at(&self, offset: usize) -> u16 {
        if offset + 2 <= self.data.len() {
            u16::from_be_bytes([self.data[offset], self.data[offset + 1]])
        } else {
            0
        }
    }

    fn s16_at(&self, offset: usize) -> i32 {
        self.u16_at(offset) as i16 as i32
    }

    fn u32_at(&self, offset: usize) -> u32 {
        if offset + 4 <= self.data.len() {
            u32::from_be_bytes([
                self.data[offset],
                self.data[offset + 1],
                self.data[offset + 2],
                self.data[offset + 3],
            ])
        } else {
            0
        }
    }

    fn glyph_range(&self, gid: i32) -> (usize, usize) {
        if gid < 0 || gid >= self.num_glyphs {
            return (0, 0);
        }
        let Some(loca) = self.loca_offset else {
            return (0, 0);
        };
        let Some(glyf) = self.glyf_offset else {
            return (0, 0);
        };
        let g = gid as usize;
        let (start, end) = if self.long_loca {
            (
                self.u32_at(loca + g * 4) as usize,
                self.u32_at(loca + g * 4 + 4) as usize,
            )
        } else {
            (
                self.u16_at(loca + g * 2) as usize * 2,
                self.u16_at(loca + g * 2 + 2) as usize * 2,
            )
        };
        if end > self.glyf_length || end < start {
            return (0, 0);
        }
        (glyf + start, glyf + end)
    }

    fn add_components(&self, gid: i32, used: &mut HashSet<i32>) {
        let (start, end) = self.glyph_range(gid);
        if end < start + 10 {
            return;
        }
        if self.s16_at(start) >= 0 {
            return;
        }
        let mut p = start + 10;
        while p + 4 <= end {
            let flags = ((self.data[p] as u16) << 8) | self.data[p + 1] as u16;
            let component = ((self.data[p + 2] as u16) << 8) | self.data[p + 3] as u16;
            let component = component as i32;
            if used.insert(component) {
                self.add_components(component, used);
            }
            p += 4;
            p += if flags & 0x0001 != 0 { 4 } else { 2 };
            if flags & 0x0008 != 0 {
                p += 2;
            } else if flags & 0x0040 != 0 {
                p += 4;
            } else if flags & 0x0080 != 0 {
                p += 8;
            }
            if flags & 0x0020 == 0 {
                break;
            }
        }
    }

    fn write_font(tables: &std::collections::BTreeMap<[u8; 4], Vec<u8>>) -> Vec<u8> {
        let count = tables.len();
        let mut search_range = 1usize;
        let mut entry_selector = 0usize;
        while search_range * 2 <= count {
            search_range *= 2;
            entry_selector += 1;
        }
        search_range *= 16;
        let range_shift = count * 16 - search_range;
        let header_length = 12 + count * 16;
        let offset = (header_length + 3) / 4 * 4;
        let mut table_offsets = Vec::with_capacity(count);
        let mut total = offset;
        for data in tables.values() {
            table_offsets.push(total);
            total += (data.len() + 3) / 4 * 4;
        }
        let mut output = vec![0u8; total];
        output[0] = 0x00;
        output[1] = 0x01;
        output[2] = 0x00;
        output[3] = 0x00;
        let write_u16 = |buf: &mut [u8], off: usize, value: usize| {
            buf[off] = (value >> 8) as u8;
            buf[off + 1] = value as u8;
        };
        let write_u32 = |buf: &mut [u8], off: usize, value: u64| {
            buf[off] = (value >> 24) as u8;
            buf[off + 1] = (value >> 16) as u8;
            buf[off + 2] = (value >> 8) as u8;
            buf[off + 3] = value as u8;
        };
        write_u16(&mut output, 4, count);
        write_u16(&mut output, 6, search_range);
        write_u16(&mut output, 8, entry_selector);
        write_u16(&mut output, 10, range_shift);
        for (i, (tag, data)) in tables.iter().enumerate() {
            let record = 12 + i * 16;
            output[record..record + 4].copy_from_slice(tag);
            write_u32(&mut output, record + 4, Self::checksum(data));
            write_u32(&mut output, record + 8, table_offsets[i] as u64);
            write_u32(&mut output, record + 12, data.len() as u64);
            output[table_offsets[i]..table_offsets[i] + data.len()].copy_from_slice(data);
        }
        output
    }

    fn checksum(data: &[u8]) -> u64 {
        let mut sum: u64 = 0;
        let mut i = 0;
        while i < data.len() {
            let mut value: u64 = 0;
            for j in 0..4 {
                value = (value << 8) | if i + j < data.len() { data[i + j] as u64 } else { 0 };
            }
            sum = sum.wrapping_add(value);
            i += 4;
        }
        sum & 0xFFFF_FFFF
    }

    pub fn find(family: &str, bold: bool, italic: bool) -> Option<Arc<TrueTypeFont>> {
        let face = find_font_face(family, bold, italic)?;
        Self::load(&face.path, face.face_index)
    }

    pub fn load(path: &str, face_index: usize) -> Option<Arc<TrueTypeFont>> {
        static CACHE: LazyLock<Mutex<HashMap<String, Arc<TrueTypeFont>>>> =
            LazyLock::new(|| Mutex::new(HashMap::new()));
        let key = format!("{}#{face_index}", path.to_ascii_lowercase());
        if let Ok(cache) = CACHE.lock() {
            if let Some(cached) = cache.get(&key) {
                return Some(cached.clone());
            }
        }
        let data = fs::read(path).ok()?;
        let font = Arc::new(Self::from_file(path.to_string(), face_index, data));
        if let Ok(mut cache) = CACHE.lock() {
            cache.insert(key, font.clone());
        }
        Some(font)
    }
}

fn contains_ignore_ascii_case(haystack: &str, needle: &str) -> bool {
    haystack
        .to_ascii_lowercase()
        .contains(&needle.to_ascii_lowercase())
}

fn decode_ttf_name(data: &[u8], offset: usize, length: usize, platform: u16, encoding: u16) -> String {
    if length == 0 || offset + length > data.len() {
        return String::new();
    }
    let slice = &data[offset..offset + length];
    if platform == 3 || (platform == 0 && matches!(encoding, 3..=6)) {
        let units: Vec<u16> = slice
            .chunks_exact(2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        slice.iter().map(|&b| b as char).collect()
    }
}

fn scan_directories() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(win) = std::env::var_os("WINDIR").or_else(|| std::env::var_os("SystemRoot")) {
        dirs.push(Path::new(&win).join("Fonts"));
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        dirs.push(
            Path::new(&local)
                .join("Microsoft")
                .join("Windows")
                .join("Fonts"),
        );
    }
    dirs
}

fn read_name_from_stream(
    file: &mut File,
    face_offset: u64,
    name_id_target: u16,
    all: Option<&mut Vec<String>>,
) -> String {
    if file.seek(SeekFrom::Start(face_offset + 4)).is_err() {
        return String::new();
    }
    let mut count_bytes = [0u8; 2];
    if file.read_exact(&mut count_bytes).is_err() {
        return String::new();
    }
    let table_count = u16::from_be_bytes(count_bytes) as usize;
    if table_count == 0 || table_count > 1000 {
        return String::new();
    }
    if file.seek(SeekFrom::Start(face_offset + 12)).is_err() {
        return String::new();
    }
    let mut directory = vec![0u8; table_count * 16];
    if file.read_exact(&mut directory).is_err() {
        return String::new();
    }
    let mut name_offset: Option<u64> = None;
    let mut name_length: usize = 0;
    for i in 0..table_count {
        let rec = i * 16;
        if &directory[rec..rec + 4] != b"name" {
            continue;
        }
        name_offset = Some(u32::from_be_bytes([
            directory[rec + 8],
            directory[rec + 9],
            directory[rec + 10],
            directory[rec + 11],
        ]) as u64);
        name_length = u32::from_be_bytes([
            directory[rec + 12],
            directory[rec + 13],
            directory[rec + 14],
            directory[rec + 15],
        ]) as usize;
    }
    let Some(name_off) = name_offset else {
        return String::new();
    };
    if name_length == 0 || name_length > (1 << 20) {
        return String::new();
    }
    if file.seek(SeekFrom::Start(name_off)).is_err() {
        return String::new();
    }
    let mut name = vec![0u8; name_length];
    if file.read_exact(&mut name).is_err() {
        return String::new();
    }
    let count = u16::from_be_bytes([name[2], name[3]]) as usize;
    let strings = u16::from_be_bytes([name[4], name[5]]) as usize;
    let mut best_rank = -1i32;
    let mut best = String::new();
    let mut all = all;
    for i in 0..count {
        let rec = 6 + i * 12;
        if rec + 12 > name.len() {
            break;
        }
        let platform = u16::from_be_bytes([name[rec], name[rec + 1]]);
        let encoding = u16::from_be_bytes([name[rec + 2], name[rec + 3]]);
        let language = u16::from_be_bytes([name[rec + 4], name[rec + 5]]);
        let id = u16::from_be_bytes([name[rec + 6], name[rec + 7]]);
        if id != name_id_target {
            continue;
        }
        let length = u16::from_be_bytes([name[rec + 8], name[rec + 9]]) as usize;
        let offset = u16::from_be_bytes([name[rec + 10], name[rec + 11]]) as usize;
        let rank = if platform == 3 && language == 0x409 {
            3
        } else if platform == 3 {
            2
        } else if platform == 1 {
            1
        } else {
            0
        };
        let text = decode_ttf_name(&name, strings + offset, length, platform, encoding);
        if text.is_empty() {
            continue;
        }
        if let Some(list) = all.as_deref_mut() {
            if !list.contains(&text) {
                list.push(text.clone());
            }
        }
        if rank <= best_rank {
            continue;
        }
        best = text;
        best_rank = rank;
    }
    best
}

fn index_font_file(path: &Path, families: &mut HashMap<String, Vec<FontFaceRef>>) {
    let Ok(mut file) = File::open(path) else {
        return;
    };
    let mut header = [0u8; 12];
    if file.read_exact(&mut header).is_err() {
        return;
    }
    let mut offsets: Vec<u64> = vec![0];
    if &header[0..4] == b"ttcf" {
        let faces = u32::from_be_bytes([header[8], header[9], header[10], header[11]]) as usize;
        if faces == 0 {
            return;
        }
        let mut table = vec![0u8; faces * 4];
        if file.seek(SeekFrom::Start(12)).is_err() || file.read_exact(&mut table).is_err() {
            return;
        }
        offsets.clear();
        for i in 0..faces {
            offsets.push(u32::from_be_bytes([
                table[i * 4],
                table[i * 4 + 1],
                table[i * 4 + 2],
                table[i * 4 + 3],
            ]) as u64);
        }
    }
    let path_str = path.to_string_lossy().to_string();
    for (face_idx, &offset) in offsets.iter().enumerate() {
        let mut family_names = Vec::new();
        let family = read_name_from_stream(&mut file, offset, 1, Some(&mut family_names));
        if family.is_empty() {
            continue;
        }
        let subfamily = read_name_from_stream(&mut file, offset, 2, None);
        let bold = contains_ignore_ascii_case(&subfamily, "Bold");
        let italic = contains_ignore_ascii_case(&subfamily, "Italic")
            || contains_ignore_ascii_case(&subfamily, "Oblique");
        let face_ref = FontFaceRef {
            path: path_str.clone(),
            face_index: face_idx,
            family: family.clone(),
            subfamily,
            bold,
            italic,
        };
        family_names.push(family);
        for alias in family_names {
            families
                .entry(alias.to_lowercase())
                .or_default()
                .push(face_ref.clone());
        }
    }
}

fn find_font_face(family: &str, bold: bool, italic: bool) -> Option<FontFaceRef> {
    static FAMILIES: LazyLock<HashMap<String, Vec<FontFaceRef>>> = LazyLock::new(|| {
        let mut map = HashMap::new();
        for dir in scan_directories() {
            let Ok(entries) = fs::read_dir(dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let ext = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.to_ascii_lowercase());
                if !matches!(ext.as_deref(), Some("ttf" | "otf" | "ttc" | "otc")) {
                    continue;
                }
                index_font_file(&path, &mut map);
            }
        }
        map
    });

    let key = family.to_lowercase();
    let mut faces = FAMILIES.get(&key);
    if faces.is_none_or(|v| v.is_empty()) {
        let mut aliases = vec![format!("{family} New"), format!("{family} MT")];
        if family.len() > 4 && family[family.len() - 4..].eq_ignore_ascii_case(" New") {
            aliases.push(family[..family.len() - 4].to_string());
        }
        for alias in aliases {
            if let Some(found) = FAMILIES.get(&alias.to_lowercase()) {
                if !found.is_empty() {
                    faces = Some(found);
                    break;
                }
            }
        }
    }
    let list = faces?;
    let mut best: Option<&FontFaceRef> = None;
    let mut best_score = i32::MIN;
    for face in list {
        let mut score = 0;
        if face.bold == bold {
            score += 2;
        }
        if face.italic == italic {
            score += 1;
        }
        if face.subfamily.eq_ignore_ascii_case("Regular") {
            score += 1;
        }
        if score > best_score {
            best_score = score;
            best = Some(face);
        }
    }
    best.cloned()
}

pub struct FontSet {
    fonts: HashMap<i32, RtfFontDef>,
    default_font_number: i32,
    pub default: Arc<TrueTypeFont>,
    preloaded: HashMap<(i32, bool, bool), Arc<TrueTypeFont>>,
    extra: RwLock<HashMap<(i32, bool, bool), Arc<TrueTypeFont>>>,
    fallbacks: Vec<Arc<TrueTypeFont>>,
    symbol_face: Option<Arc<TrueTypeFont>>,
}

const _: fn() = || {
    fn assert_sync<T: Send + Sync>() {}
    assert_sync::<FontSet>();
    assert_sync::<RtfDocument>();
};

fn collect_paragraph_font_keys(paragraph: &RtfParagraph, keys: &mut HashSet<(i32, bool, bool)>) {
    if let Some(num) = paragraph.empty_font_number {
        keys.insert((num, false, false));
    }
    for run in &paragraph.runs {
        keys.insert((run.font_number, run.bold, run.italic));
    }
}

fn collect_blocks_font_keys(blocks: &[RtfBlock], keys: &mut HashSet<(i32, bool, bool)>) {
    for block in blocks {
        match block {
            RtfBlock::Paragraph(p) => collect_paragraph_font_keys(p, keys),
            RtfBlock::Table(t) => {
                for row in &t.rows {
                    for cell in &row.cells {
                        for p in &cell.paragraphs {
                            collect_paragraph_font_keys(p, keys);
                        }
                    }
                }
            }
        }
    }
}

fn resolve_font_face(
    fonts: &HashMap<i32, RtfFontDef>,
    default_font_number: i32,
    default: &Arc<TrueTypeFont>,
    number: i32,
    bold: bool,
    italic: bool,
) -> Arc<TrueTypeFont> {
    let mut face: Option<Arc<TrueTypeFont>> = None;
    if let Some(def) = fonts.get(&number) {
        face = TrueTypeFont::find(&def.name, bold, italic);
    } else if let Some(def) = fonts.get(&default_font_number) {
        face = TrueTypeFont::find(&def.name, bold, italic);
    }
    face.unwrap_or_else(|| default.clone())
}

impl FontSet {
    pub fn load(doc: &RtfDocument) -> Result<Self, String> {
        let default = TrueTypeFont::find("Times New Roman", false, false)
            .or_else(|| TrueTypeFont::find("Arial", false, false))
            .ok_or_else(|| "系统未安装可用的西文字体 (Times New Roman / Arial)".to_string())?;
        let mut fallbacks: Vec<Arc<TrueTypeFont>> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();

        if let Some(def_font) = doc.fonts.get(&doc.default_font_number) {
            if let Some(ea) = TrueTypeFont::find(&def_font.name, false, false) {
                if ea.is_east_asian && seen.insert(ea.key.clone()) {
                    fallbacks.push(ea);
                }
            }
        }
        for name in [
            "DengXian",
            "SimSun",
            "Microsoft YaHei",
            "Arial",
            "MS Mincho",
            "MS Gothic",
        ] {
            if let Some(face) = TrueTypeFont::find(name, false, false) {
                if seen.insert(face.key.clone()) {
                    fallbacks.push(face);
                }
            }
        }
        if fallbacks.is_empty() {
            fallbacks.push(default.clone());
        }
        let symbol_face = TrueTypeFont::find("SimSun", false, false);

        let fonts = doc.fonts.clone();
        let default_font_number = doc.default_font_number;
        let mut used_keys: HashSet<(i32, bool, bool)> = HashSet::new();
        used_keys.insert((default_font_number, false, false));
        used_keys.insert((0, false, false));
        for section in &doc.sections {
            collect_blocks_font_keys(&section.header, &mut used_keys);
            collect_blocks_font_keys(&section.footer, &mut used_keys);
            collect_blocks_font_keys(&section.body, &mut used_keys);
        }
        let mut preloaded = HashMap::with_capacity(used_keys.len());
        for key in used_keys {
            let resolved = resolve_font_face(
                &fonts,
                default_font_number,
                &default,
                key.0,
                key.1,
                key.2,
            );
            preloaded.insert(key, resolved);
        }

        Ok(Self {
            fonts,
            default_font_number,
            default,
            preloaded,
            extra: RwLock::new(HashMap::new()),
            fallbacks,
            symbol_face,
        })
    }

    pub fn for_run(&self, run: &RtfRun) -> Arc<TrueTypeFont> {
        self.for_font(run.font_number, run.bold, run.italic)
    }

    pub fn for_font(&self, number: i32, bold: bool, italic: bool) -> Arc<TrueTypeFont> {
        let key = (number, bold, italic);
        if let Some(cached) = self.preloaded.get(&key) {
            return cached.clone();
        }
        if let Ok(cache) = self.extra.read() {
            if let Some(cached) = cache.get(&key) {
                return cached.clone();
            }
        }
        let resolved = resolve_font_face(
            &self.fonts,
            self.default_font_number,
            &self.default,
            number,
            bold,
            italic,
        );
        if let Ok(mut cache) = self.extra.write() {
            cache.insert(key, resolved.clone());
        }
        resolved
    }

    pub fn resolve(&self, preferred: &Arc<TrueTypeFont>, code_point: u32) -> Arc<TrueTypeFont> {
        if preferred.contains(code_point) {
            return preferred.clone();
        }
        if !is_cjk_text_block(code_point) {
            if let Some(sym) = &self.symbol_face {
                if sym.contains(code_point) {
                    return sym.clone();
                }
            }
        }
        for fallback in &self.fallbacks {
            if fallback.contains(code_point) {
                return fallback.clone();
            }
        }
        preferred.clone()
    }
}

fn is_cjk_text_block(cp: u32) -> bool {
    matches!(
        cp,
        0x2E80..=0x33FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xA960..=0xA97F
            | 0xAC00..=0xD7A3
            | 0xF900..=0xFAFF
            | 0xFE10..=0xFE1F
            | 0xFE30..=0xFE4F
            | 0xFF00..=0xFFEF
            | 0x20000..=0x2FA1F
    )
}
