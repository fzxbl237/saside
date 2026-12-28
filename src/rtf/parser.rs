use regex::Regex;
use std::sync::LazyLock;
use windows::Win32::Globalization::{GetACP, MultiByteToWideChar, MULTI_BYTE_TO_WIDE_CHAR_FLAGS};

use super::model::{
    CellBorder, HAlign, PageSetup, RowBorder, RtfBlock, RtfDocument, RtfFontDef, RtfParagraph,
    RtfRun, RtfSection, RtfTable, RtfTableCell, RtfTableRow, VAlign, PAGE_NUMBER_CHAR,
    WORD_DEFAULT_SIZE,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Dest {
    Body,
    Header,
    Footer,
    FontTable,
    ColorTable,
    Picture,
    Skip,
}

#[derive(Clone, Copy, Debug, Default)]
struct Fmt {
    font: i32,
    size: f64,
    bold: bool,
    italic: bool,
    underline: bool,
    super_script: bool,
    sub_script: bool,
    color: i32,
    highlight: i32,
    background: i32,
    align: HAlign,
    li: i32,
    ri: i32,
    fi: i32,
    sb: i32,
    sa: i32,
    sl: Option<f64>,
    keep_next: bool,
}

#[derive(Clone, Debug)]
struct CellDef {
    right_twips: i32,
    v_align: VAlign,
    background: i32,
    pad_left: f64,
    pad_right: f64,
    pad_top: f64,
    pad_bottom: f64,
    pad_top_flag: i32,
    pad_bottom_flag: i32,
    pad_right_flag: i32,
    top: CellBorder,
    bottom: CellBorder,
    left: CellBorder,
    right: CellBorder,
}

impl Default for CellDef {
    fn default() -> Self {
        Self {
            right_twips: 0,
            v_align: VAlign::Top,
            background: 0,
            pad_left: 0.0,
            pad_right: 0.0,
            pad_top: 0.0,
            pad_bottom: 0.0,
            pad_top_flag: -1,
            pad_bottom_flag: -1,
            pad_right_flag: 0,
            top: CellBorder::default(),
            bottom: CellBorder::default(),
            left: CellBorder::default(),
            right: CellBorder::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum BorderTarget {
    #[default]
    None,
    CellTop,
    CellBottom,
    CellLeft,
    CellRight,
    CurrentTop,
    CurrentBottom,
    #[allow(dead_code)]
    RowTop,
    #[allow(dead_code)]
    RowBottom,
}

fn decode_codepage_bytes(code_page: u32, bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return String::new();
    }
    if code_page == 28591 || code_page == 0 {
        return bytes.iter().map(|&b| b as char).collect();
    }
    let needed = unsafe {
        MultiByteToWideChar(code_page, MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0), bytes, None)
    };
    if needed <= 0 {
        return bytes.iter().map(|&b| b as char).collect();
    }
    let mut wide = vec![0u16; needed as usize];
    let written = unsafe {
        MultiByteToWideChar(
            code_page,
            MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0),
            bytes,
            Some(&mut wide),
        )
    };
    if written <= 0 {
        return bytes.iter().map(|&b| b as char).collect();
    }
    String::from_utf16_lossy(&wide[..written as usize])
}

fn decode_single_byte(code_page: u32, b: u8) -> String {
    if b < 0x80 {
        return String::from(b as char);
    }
    decode_codepage_bytes(code_page, &[b])
}

fn font_entries(text: &[u8]) -> Vec<&[u8]> {
    let mut out = Vec::new();
    for part in text.split(|&b| b == b';') {
        let mut start = 0usize;
        let mut i = 0usize;
        while i + 2 < part.len() {
            if part[i] == b'\\' && part[i + 1] == b'f' {
                let next = part[i + 2];
                if next.is_ascii_digit() || next == b'-' {
                    if i > start {
                        out.push(&part[start..i]);
                    }
                    start = i;
                }
            }
            i += 1;
        }
        if start < part.len() {
            out.push(&part[start..]);
        }
    }
    out
}

pub struct RtfParser<'a> {
    data: &'a [u8],
    ansi_cp: u32,
    font_ansi_cp: u32,
    doc: RtfDocument,
    table_bytes: Vec<u8>,
    pic_has_bytes: bool,
    pic_nibble: Option<u8>,
    picture: Vec<u8>,

    pos: usize,
    depth: i32,
    skip_depth: i32,
    star_pending: bool,
    uc_skip: i32,
    skip_chars: i32,

    fmt: Fmt,
    fmt_stack: Vec<Fmt>,
    dest_stack: Vec<Dest>,
    uc_stack: Vec<i32>,

    dest: Dest,
    dest_group_depth: i32,

    section: RtfSection,
    para: Option<RtfParagraph>,
    table: Option<RtfTable>,
    row: Option<RtfTableRow>,
    cell_defs: Vec<CellDef>,
    pending_cell: Option<CellDef>,
    cell_paras: Vec<RtfParagraph>,
    cell_index: usize,
    cell_awaiting_def: bool,
    in_table: bool,
    in_cell: bool,

    row_left_offset: f64,
    row_keep: bool,
    row_header: bool,
    row_gap: bool,
    row_gap_points: f64,
    row_border: RowBorder,
    border_width: i32,
    border_color: i32,
    border_target: BorderTarget,
    border_styled: bool,
    border_off: bool,
    border_double: bool,

    pic_goal_w: i32,
    pic_goal_h: i32,
    pic_w: i32,
    pic_h: i32,
    pic_scale_x: i32,
    pic_scale_y: i32,
}

impl<'a> RtfParser<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        static RE_ANSICPG: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"\\ansicpg(\d+)").unwrap());
        let head_len = data.len().min(1024);
        let head = String::from_utf8_lossy(&data[..head_len]);
        let ansi_cp = RE_ANSICPG
            .captures(&head)
            .and_then(|c| c[1].parse::<u32>().ok())
            .unwrap_or(1252);
        let font_ansi_cp = unsafe { GetACP() };
        Self {
            data,
            ansi_cp,
            font_ansi_cp,
            doc: RtfDocument::default(),
            table_bytes: Vec::new(),
            pic_has_bytes: false,
            pic_nibble: None,
            picture: Vec::new(),
            pos: 0,
            depth: 0,
            skip_depth: -1,
            star_pending: false,
            uc_skip: 1,
            skip_chars: 0,
            fmt: Fmt {
                font: 0,
                size: WORD_DEFAULT_SIZE,
                align: HAlign::Left,
                ..Fmt::default()
            },
            fmt_stack: Vec::new(),
            dest_stack: Vec::new(),
            uc_stack: Vec::new(),
            dest: Dest::Body,
            dest_group_depth: -1,
            section: RtfSection::default(),
            para: None,
            table: None,
            row: None,
            cell_defs: Vec::new(),
            pending_cell: None,
            cell_paras: Vec::new(),
            cell_index: 0,
            cell_awaiting_def: false,
            in_table: false,
            in_cell: false,
            row_left_offset: 0.0,
            row_keep: false,
            row_header: false,
            row_gap: false,
            row_gap_points: 0.0,
            row_border: RowBorder::default(),
            border_width: 0,
            border_color: 0,
            border_target: BorderTarget::None,
            border_styled: false,
            border_off: false,
            border_double: false,
            pic_goal_w: 0,
            pic_goal_h: 0,
            pic_w: 0,
            pic_h: 0,
            pic_scale_x: 100,
            pic_scale_y: 100,
        }
    }

    fn skipping(&self) -> bool {
        self.skip_depth >= 0 || self.dest == Dest::Skip
    }

    fn current_blocks_mut(&mut self) -> &mut Vec<RtfBlock> {
        match self.dest {
            Dest::Header => &mut self.section.header,
            Dest::Footer => &mut self.section.footer,
            _ => &mut self.section.body,
        }
    }

    pub fn parse(mut self) -> RtfDocument {
        self.doc.default_font_size = WORD_DEFAULT_SIZE;
        self.fmt = Fmt {
            font: 0,
            size: WORD_DEFAULT_SIZE,
            align: HAlign::Left,
            ..Fmt::default()
        };
        self.start_section(PageSetup::default());

        while self.pos < self.data.len() {
            let b = self.data[self.pos];
            if b == b'{' {
                self.fmt_stack.push(self.fmt);
                self.dest_stack.push(self.dest);
                self.uc_stack.push(self.uc_skip);
                self.depth += 1;
                self.pos += 1;
                self.star_pending = false;
            } else if b == b'}' {
                let previous_dest = self.dest;
                if self.dest == Dest::Picture {
                    self.end_picture();
                }
                self.pos += 1;
                self.depth -= 1;
                if self.skip_depth == self.depth + 1 {
                    self.skip_depth = -1;
                }
                if self.dest == Dest::FontTable && self.depth < self.dest_group_depth {
                    self.parse_font_table();
                } else if self.dest == Dest::ColorTable && self.depth < self.dest_group_depth {
                    self.parse_color_table();
                }
                if let Some(f) = self.fmt_stack.pop() {
                    self.fmt = f;
                }
                if let Some(uc) = self.uc_stack.pop() {
                    self.uc_skip = uc;
                }
                if let Some(d) = self.dest_stack.pop() {
                    self.dest = d;
                }
                if previous_dest != self.dest
                    && previous_dest != Dest::Picture
                    && self.dest != Dest::Picture
                {
                    self.close_paragraph(false);
                    self.end_table();
                }
            } else if b == b'\\' {
                self.pos += 1;
                self.read_control();
            } else if b == b'\r' || b == b'\n' {
                self.pos += 1;
            } else {
                self.pos += 1;
                self.append_byte(b);
            }
        }
        self.close_paragraph(false);
        self.end_table();

        if !self.section.body.is_empty()
            || !self.section.header.is_empty()
            || !self.section.footer.is_empty()
            || self.doc.sections.is_empty()
        {
            let finished = std::mem::take(&mut self.section);
            self.doc.sections.push(finished);
        }

        // Inherit header/footer across sections unless explicitly restated.
        for i in 1..self.doc.sections.len() {
            if !self.doc.sections[i].header_defined {
                let prev_header = self.doc.sections[i - 1].header.clone();
                let prev_defined = self.doc.sections[i - 1].header_defined;
                self.doc.sections[i].header.extend(prev_header);
                self.doc.sections[i].header_defined = prev_defined;
            }
            if !self.doc.sections[i].footer_defined {
                let prev_footer = self.doc.sections[i - 1].footer.clone();
                let prev_defined = self.doc.sections[i - 1].footer_defined;
                self.doc.sections[i].footer.extend(prev_footer);
                self.doc.sections[i].footer_defined = prev_defined;
            }
        }

        self.doc
    }

    fn append_byte(&mut self, b: u8) {
        if self.dest == Dest::Picture {
            self.append_hex(b);
            return;
        }
        if self.skipping() {
            return;
        }
        if self.dest == Dest::FontTable || self.dest == Dest::ColorTable {
            self.table_bytes.push(b);
            return;
        }
        let s = decode_single_byte(self.ansi_cp, b);
        self.append_text(&s);
    }

    fn append_text(&mut self, s: &str) {
        if s.is_empty() || self.skipping() {
            return;
        }
        let owned;
        let mut slice = s;
        if self.skip_chars > 0 {
            let mut skipped = 0i32;
            let mut byte_idx = slice.len();
            for (i, ch) in slice.char_indices() {
                if skipped >= self.skip_chars {
                    byte_idx = i;
                    break;
                }
                skipped += ch.len_utf16() as i32;
            }
            self.skip_chars -= skipped;
            slice = &slice[byte_idx..];
            if slice.is_empty() {
                return;
            }
        }
        if self.dest == Dest::FontTable || self.dest == Dest::ColorTable {
            self.table_bytes.extend_from_slice(slice.as_bytes());
            return;
        }
        if slice
            .chars()
            .any(|c| matches!(c, '\u{200B}' | '\u{200C}' | '\u{200D}' | '\u{2060}' | '\u{FEFF}'))
        {
            owned = slice
                .chars()
                .filter(|&c| {
                    !matches!(c, '\u{200B}' | '\u{200C}' | '\u{200D}' | '\u{2060}' | '\u{FEFF}')
                })
                .collect::<String>();
            slice = &owned;
            if slice.is_empty() {
                return;
            }
        }
        if let Some(run) = self.current_run_mut() {
            run.text.push_str(slice);
        }
    }

    fn current_run_mut(&mut self) -> Option<&mut RtfRun> {
        if self.skipping() || self.dest == Dest::Picture {
            return None;
        }
        self.ensure_paragraph();
        let fmt = self.fmt;
        let p = self.para.as_mut().unwrap();
        let matches_last = p.runs.last().is_some_and(|run| {
            !run.has_image
                && run.font_number == fmt.font
                && (run.font_size - fmt.size).abs() < 1e-9
                && run.bold == fmt.bold
                && run.italic == fmt.italic
                && run.underline == fmt.underline
                && run.superscript == fmt.super_script
                && run.subscript == fmt.sub_script
                && run.color_index == fmt.color
                && run.highlight_index == fmt.highlight
                && run.background_index == fmt.background
                && run.alignment == fmt.align
        });
        if !matches_last {
            p.runs.push(RtfRun {
                font_number: fmt.font,
                font_size: fmt.size,
                bold: fmt.bold,
                italic: fmt.italic,
                underline: fmt.underline,
                superscript: fmt.super_script,
                subscript: fmt.sub_script,
                color_index: fmt.color,
                highlight_index: fmt.highlight,
                background_index: fmt.background,
                alignment: fmt.align,
                ..RtfRun::default()
            });
        }
        p.runs.last_mut()
    }

    fn ensure_paragraph(&mut self) {
        if self.para.is_some() {
            return;
        }
        if !self.in_table && !self.in_cell && self.table.is_some() {
            self.end_table();
        }
        self.para = Some(RtfParagraph {
            alignment: self.fmt.align,
            left_indent: self.fmt.li as f64 / 20.0,
            right_indent: self.fmt.ri as f64 / 20.0,
            first_line_indent: self.fmt.fi as f64 / 20.0,
            space_before: self.fmt.sb as f64 / 20.0,
            space_after: self.fmt.sa as f64 / 20.0,
            line_spacing_points: self.fmt.sl,
            keep_next: self.fmt.keep_next,
            in_table: self.in_table || self.in_cell,
            empty_font_size: Some(self.fmt.size),
            empty_font_number: Some(self.fmt.font),
            ..RtfParagraph::default()
        });
    }

    fn close_paragraph(&mut self, keep_empty: bool) {
        if self.para.is_none() {
            if !keep_empty {
                return;
            }
            self.ensure_paragraph();
        }
        let p = self.para.take().unwrap();
        if (self.in_table || self.in_cell) && self.table.is_some() {
            self.cell_paras.push(p);
        } else {
            self.current_blocks_mut().push(RtfBlock::Paragraph(p));
        }
    }

    fn read_control(&mut self) {
        if self.pos >= self.data.len() {
            return;
        }
        let c = self.data[self.pos];
        if c == b'*' {
            self.pos += 1;
            self.star_pending = true;
            return;
        }
        if !c.is_ascii_alphabetic() {
            self.pos += 1;
            self.control_symbol(c);
            return;
        }
        let start = self.pos;
        while self.pos < self.data.len() && self.data[self.pos].is_ascii_alphabetic() {
            self.pos += 1;
        }
        let word = &self.data[start..self.pos];
        let mut has_param = false;
        let mut param = 0i32;
        if self.pos < self.data.len()
            && (self.data[self.pos] == b'-' || self.data[self.pos].is_ascii_digit())
        {
            let mut sign = 1i32;
            if self.data[self.pos] == b'-' {
                sign = -1;
                self.pos += 1;
            }
            let num_start = self.pos;
            while self.pos < self.data.len() && self.data[self.pos].is_ascii_digit() {
                self.pos += 1;
            }
            if num_start != self.pos {
                has_param = true;
                let s = std::str::from_utf8(&self.data[num_start..self.pos]).unwrap_or("0");
                param = sign.saturating_mul(s.parse::<i64>().unwrap_or(0).clamp(i32::MIN as i64, i32::MAX as i64) as i32);
            }
        }
        if self.pos < self.data.len() && self.data[self.pos] == b' ' {
            self.pos += 1;
        }
        self.control_word(word, has_param, param);
    }

    fn control_symbol(&mut self, c: u8) {
        match c {
            b'\\' | b'{' | b'}' => {
                let s = [c];
                self.append_text(std::str::from_utf8(&s).unwrap());
            }
            b'~' => self.append_text("\u{00A0}"),
            b'_' => self.append_text("\u{2011}"),
            b'-' => self.append_text("\u{00AD}"),
            b'\'' => {
                if self.pos + 2 > self.data.len() {
                    self.pos = self.data.len();
                    return;
                }
                let hex = std::str::from_utf8(&self.data[self.pos..self.pos + 2]).unwrap_or("");
                self.pos += 2;
                let Ok(v) = u8::from_str_radix(hex, 16) else {
                    return;
                };
                if self.skipping() {
                    return;
                }
                if self.skip_chars > 0 {
                    self.skip_chars -= 1;
                    return;
                }
                if self.dest == Dest::FontTable || self.dest == Dest::ColorTable {
                    self.table_bytes.push(v);
                } else {
                    let s = decode_single_byte(self.ansi_cp, v);
                    self.append_text(&s);
                }
            }
            b'\n' | b'\r' => self.append_text("\x0B"),
            _ => {}
        }
    }

    fn control_word(&mut self, word_bytes: &[u8], has_param: bool, p: i32) {
        let word = std::str::from_utf8(word_bytes).unwrap_or("");

        if self.dest == Dest::FontTable || self.dest == Dest::ColorTable {
            if word == "fonttbl" || word == "colortbl" {
                return;
            }
            if self.star_pending {
                self.star_pending = false;
                self.skip_depth = self.depth;
                return;
            }
            self.table_bytes.push(b'\\');
            self.table_bytes.extend_from_slice(word.as_bytes());
            if has_param {
                let s = p.to_string();
                self.table_bytes.extend_from_slice(s.as_bytes());
            }
            return;
        }
        if self.dest == Dest::Picture {
            match word {
                "picw" => self.pic_w = p,
                "pich" => self.pic_h = p,
                "picwgoal" => self.pic_goal_w = p,
                "pichgoal" => self.pic_goal_h = p,
                "picscalex" => self.pic_scale_x = p,
                "picscaley" => self.pic_scale_y = p,
                _ => {}
            }
            return;
        }

        if self.star_pending {
            self.star_pending = false;
            if !matches!(word, "shppict" | "nonshppict") {
                self.skip_depth = self.depth;
                return;
            }
        }

        match word {
            "fonttbl" => {
                self.dest = Dest::FontTable;
                self.dest_group_depth = self.depth;
                self.table_bytes.clear();
                return;
            }
            "colortbl" => {
                self.dest = Dest::ColorTable;
                self.dest_group_depth = self.depth;
                self.table_bytes.clear();
                return;
            }
            "stylesheet" | "info" | "fldinst" | "fldrslt" | "shp" | "shpinst" | "object"
            | "nonshppict" | "themedata" | "datastore" | "xmlnstbl" | "generator"
            | "listtable" | "listoverridetable" | "rsidtbl" | "filetbl" | "pgptbl"
            | "revtbl" | "mmathPr" | "wgrffmtfilter" | "upr" | "ud" | "bkmkstart"
            | "bkmkend" | "xe" | "headerf" | "headerl" | "headerr" | "footerf" | "footerl"
            | "footerr" | "annotation" | "atnid" => {
                self.skip_depth = self.depth;
                return;
            }
            "header" => {
                self.set_dest(Dest::Header);
                return;
            }
            "footer" => {
                self.set_dest(Dest::Footer);
                return;
            }
            "pict" => {
                self.begin_picture();
                return;
            }
            _ => {}
        }

        if self.skipping() {
            return;
        }

        match word {
            "trgaph" => {
                self.row_gap = true;
                self.row_gap_points = p as f64 / 20.0;
                if let Some(row) = self.row.as_mut() {
                    row.cell_gap = true;
                    row.cell_spacing_points = self.row_gap_points;
                }
            }
            "deff" => self.doc.default_font_number = p,
            "plain" => {
                self.fmt.font = self.doc.default_font_number;
                self.fmt.size = self.doc.default_font_size;
                self.fmt.bold = false;
                self.fmt.italic = false;
                self.fmt.underline = false;
                self.fmt.super_script = false;
                self.fmt.sub_script = false;
                self.fmt.color = 0;
                self.fmt.highlight = 0;
                self.fmt.background = 0;
                if let Some(para) = self.para.as_mut() {
                    para.empty_font_number = Some(self.fmt.font);
                    para.empty_font_size = Some(self.fmt.size);
                }
            }
            "f" => {
                self.fmt.font = p;
                if let Some(para) = self.para.as_mut() {
                    para.empty_font_number = Some(p);
                }
            }
            "fs" => {
                self.fmt.size = p as f64 / 2.0;
                if let Some(para) = self.para.as_mut() {
                    para.empty_font_size = Some(self.fmt.size);
                }
            }
            "b" => self.fmt.bold = !has_param || p != 0,
            "i" => self.fmt.italic = !has_param || p != 0,
            "ul" => self.fmt.underline = !has_param || p != 0,
            "ulnone" => self.fmt.underline = false,
            "super" => {
                self.fmt.super_script = !has_param || p != 0;
                self.fmt.sub_script = false;
            }
            "sub" => {
                self.fmt.sub_script = !has_param || p != 0;
                self.fmt.super_script = false;
            }
            "nosupersub" => {
                self.fmt.super_script = false;
                self.fmt.sub_script = false;
            }
            "cf" => self.fmt.color = p,
            "cb" | "chcbpat" => self.fmt.background = p,
            "highlight" => self.fmt.highlight = p,
            "uc" => self.uc_skip = p,
            "u" => {
                let code = if p < 0 { p.wrapping_add(65536) } else { p };
                if let Some(ch) = char::from_u32(code as u32) {
                    let mut buf = [0u8; 4];
                    self.append_text(ch.encode_utf8(&mut buf));
                }
                self.skip_chars = self.uc_skip;
            }
            "pard" => {
                if self.para.as_ref().is_some_and(|pa| !pa.runs.is_empty()) {
                    self.close_paragraph(false);
                }
                self.in_table = false;
                self.fmt.align = HAlign::Left;
                self.fmt.li = 0;
                self.fmt.ri = 0;
                self.fmt.fi = 0;
                self.fmt.sb = 0;
                self.fmt.sa = 0;
                self.fmt.sl = None;
                self.fmt.keep_next = false;
            }
            "ql" => self.fmt.align = HAlign::Left,
            "qc" => self.fmt.align = HAlign::Center,
            "qr" => self.fmt.align = HAlign::Right,
            "qj" => self.fmt.align = HAlign::Justify,
            "li" => self.fmt.li = p,
            "ri" => self.fmt.ri = p,
            "fi" => self.fmt.fi = p,
            "sb" => self.fmt.sb = p,
            "sa" => self.fmt.sa = p,
            "sl" => {
                self.fmt.sl = if p == 0 {
                    None
                } else {
                    Some((p.unsigned_abs() as f64) / 20.0)
                };
                if let Some(para) = self.para.as_mut() {
                    para.line_spacing_points = self.fmt.sl;
                }
            }
            "keepn" => self.fmt.keep_next = !has_param || p != 0,
            "intbl" => self.in_table = true,
            "par" => self.close_paragraph(true),
            "line" => self.append_text("\x0B"),
            "tab" => self.append_text("\t"),
            "chpgn" => {
                let mut buf = [0u8; 4];
                self.append_text(PAGE_NUMBER_CHAR.encode_utf8(&mut buf));
            }
            "pgnrestart" => self.section.setup.restart_page_numbering = !has_param || p != 0,
            "pgnstart" | "pgnstarts" => self.section.setup.page_number_start = p,
            "page" => {
                self.close_paragraph(false);
                self.ensure_paragraph();
                if let Some(para) = self.para.as_mut() {
                    para.page_break_after = true;
                }
            }
            "sect" => self.finish_section(),
            "sectd" => {
                self.return_to_body();
                self.section.setup.reset();
            }
            "paperw" | "pgwsxn" => self.section.setup.paper_w = p,
            "paperh" | "pghsxn" => self.section.setup.paper_h = p,
            "margl" | "marglsxn" => self.section.setup.marg_l = p,
            "margr" | "margrsxn" => self.section.setup.marg_r = p,
            "margt" | "margtsxn" => self.section.setup.marg_t = p,
            "margb" | "margbsxn" => self.section.setup.marg_b = p,
            "headery" => self.section.setup.header_y = p,
            "footery" => self.section.setup.footer_y = p,
            "lndscpsxn" => self.section.setup.landscape = p != 0,
            "landscape" => self.section.setup.landscape = true,

            "trowd" => self.begin_row_definition(),
            "cellx" => self.push_cell_def(p),
            "trleft" => self.row_left_offset = p as f64 / 20.0,
            "trql" => {
                if let Some(t) = self.table.as_mut() {
                    t.alignment = HAlign::Left;
                }
            }
            "trqc" => {
                if let Some(t) = self.table.as_mut() {
                    t.alignment = HAlign::Center;
                }
            }
            "trqr" => {
                if let Some(t) = self.table.as_mut() {
                    t.alignment = HAlign::Right;
                }
            }
            "trkeep" => self.row_keep = true,
            "trhdr" => self.row_header = true,
            "clvertalt" => self.current_cell_def_mut().v_align = VAlign::Top,
            "clvertalc" => self.current_cell_def_mut().v_align = VAlign::Center,
            "clvertalb" => self.current_cell_def_mut().v_align = VAlign::Bottom,
            "clcbpat" => self.current_cell_def_mut().background = p,
            "clpadt" => self.current_cell_def_mut().pad_top = p as f64,
            "clpadb" => self.current_cell_def_mut().pad_bottom = p as f64,
            "clpadl" => self.current_cell_def_mut().pad_left = p as f64,
            "clpadr" => self.current_cell_def_mut().pad_right = p as f64,
            "clpadft" => self.current_cell_def_mut().pad_top_flag = p,
            "clpadfb" => self.current_cell_def_mut().pad_bottom_flag = p,
            "clpadfr" => self.current_cell_def_mut().pad_right_flag = p,
            "clbrdrt" => self.begin_border(BorderTarget::CellTop),
            "clbrdrb" => self.begin_border(BorderTarget::CellBottom),
            "clbrdrl" => self.begin_border(BorderTarget::CellLeft),
            "clbrdrr" => self.begin_border(BorderTarget::CellRight),
            "brdrs" | "brdrsng" | "brdrdb" | "brdrtriple" | "brdrth" | "brdrsh" | "brdrdash"
            | "brdrdashsm" | "brdrdot" | "brdrdashd" | "brdrdashdd" | "brdrinset"
            | "brdroutset" | "brdrhair" => self.set_border_style(word),
            "brdrw" => {
                self.border_width = p;
                self.apply_border();
            }
            "brdrcf" => {
                self.border_color = p;
                self.apply_border();
            }
            "brdrnone" | "brdrnil" => {
                self.border_off = true;
                self.apply_border();
            }
            "brdrt" => self.begin_border(BorderTarget::CurrentTop),
            "brdrb" => self.begin_border(BorderTarget::CurrentBottom),

            "cell" | "nestcell" => self.end_cell(),
            "row" | "nestrow" => self.end_row(),
            _ => {}
        }
    }

    fn current_cell_def_mut(&mut self) -> &mut CellDef {
        self.pending_cell.get_or_insert_with(CellDef::default)
    }

    fn current_fill_cell_def_mut(&mut self) -> &mut CellDef {
        if self.cell_index < self.cell_defs.len() {
            &mut self.cell_defs[self.cell_index]
        } else {
            self.pending_cell.get_or_insert_with(CellDef::default)
        }
    }

    fn begin_border(&mut self, target: BorderTarget) {
        self.border_target = target;
        self.border_width = 0;
        self.border_color = 0;
        self.border_styled = false;
        self.border_off = false;
        self.border_double = false;
    }

    fn set_border_style(&mut self, word: &str) {
        self.border_styled = true;
        self.border_off = false;
        self.border_double = word == "brdrdb";
        if self.border_width <= 0 {
            self.border_width = 15;
        }
        self.apply_border();
    }

    fn apply_border(&mut self) {
        if !self.border_styled {
            return;
        }
        let raw_width = (if self.border_width > 0 {
            self.border_width
        } else {
            15
        }) as f64
            / 20.0;
        const GRID_PIXEL: f64 = 72.0 / 600.0;
        let mut width = (raw_width / GRID_PIXEL).round_ties_even() * GRID_PIXEL;
        if self.border_off {
            width = 0.0;
        }
        let color = self.border_color;
        let double_line = self.border_double && !self.border_off;
        let cb = CellBorder {
            set: width > 0.0,
            width,
            color_index: color,
            double: double_line,
        };
        let rb = RowBorder {
            set: width > 0.0,
            width,
            color_index: color,
            double: double_line,
        };
        match self.border_target {
            BorderTarget::CellTop => self.current_cell_def_mut().top = cb,
            BorderTarget::CellBottom => self.current_cell_def_mut().bottom = cb,
            BorderTarget::CellLeft => self.current_cell_def_mut().left = cb,
            BorderTarget::CellRight => self.current_cell_def_mut().right = cb,
            BorderTarget::CurrentTop => {
                if self.row.is_some() {
                    self.current_fill_cell_def_mut().top = cb;
                } else {
                    self.row_border = rb;
                }
            }
            BorderTarget::CurrentBottom => {
                if self.row.is_some() {
                    self.current_fill_cell_def_mut().bottom = cb;
                } else {
                    self.row_border = rb;
                }
            }
            BorderTarget::RowTop | BorderTarget::RowBottom => {
                self.row_border = rb;
            }
            BorderTarget::None => {}
        }
    }

    fn parse_font_table(&mut self) {
        let bytes = std::mem::take(&mut self.table_bytes);
        for entry in font_entries(&bytes) {
            if entry.is_empty() {
                continue;
            }
            let mut def = RtfFontDef::default();
            let mut name_bytes = Vec::new();
            let mut saw_number = false;
            let mut i = 0usize;
            while i < entry.len() {
                if entry[i] == b'\\' {
                    let mut j = i + 1;
                    while j < entry.len() && entry[j].is_ascii_alphabetic() {
                        j += 1;
                    }
                    let word = std::str::from_utf8(&entry[i + 1..j]).unwrap_or("");
                    let mut k = j;
                    while k < entry.len() && (entry[k] == b'-' || entry[k].is_ascii_digit()) {
                        k += 1;
                    }
                    let num = if k > j {
                        std::str::from_utf8(&entry[j..k])
                            .ok()
                            .and_then(|s| s.parse::<i32>().ok())
                            .unwrap_or(0)
                    } else {
                        0
                    };
                    match word {
                        "f" => {
                            def.number = num;
                            saw_number = true;
                        }
                        "fcharset" => def.charset = num,
                        "fprq" => def.pitch = num,
                        "froman" => def.roman = true,
                        "fswiss" => def.swiss = true,
                        "fmodern" => def.modern = true,
                        "fscript" => def.script = true,
                        _ => {}
                    }
                    i = k;
                    if i < entry.len() && entry[i] == b' ' {
                        i += 1;
                    }
                } else {
                    name_bytes.push(entry[i]);
                    i += 1;
                }
            }
            def.name = decode_codepage_bytes(self.font_ansi_cp, &name_bytes)
                .trim()
                .to_string();
            if saw_number && !def.name.is_empty() {
                self.doc.fonts.insert(def.number, def);
            }
        }
    }

    fn parse_color_table(&mut self) {
        static RE_RGB: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"\\(red|green|blue)(\d+)").unwrap());
        let bytes = std::mem::take(&mut self.table_bytes);
        let text = String::from_utf8_lossy(&bytes);
        self.doc.colors.clear();
        self.doc.colors.push(0);
        for entry in text.split(';').skip(1) {
            if entry.is_empty() {
                continue;
            }
            let (mut r, mut g, mut b) = (0i32, 0i32, 0i32);
            for caps in RE_RGB.captures_iter(entry) {
                let v = caps[2].parse::<i32>().unwrap_or(0);
                match &caps[1] {
                    "red" => r = v,
                    "green" => g = v,
                    "blue" => b = v,
                    _ => {}
                }
            }
            self.doc
                .colors
                .push(((r & 0xFF) << 16) | ((g & 0xFF) << 8) | (b & 0xFF));
        }
    }

    fn set_dest(&mut self, dest: Dest) {
        self.close_paragraph(false);
        if dest == Dest::Header && self.dest != Dest::Header {
            self.section.header.clear();
            self.section.header_defined = true;
        }
        if dest == Dest::Footer && self.dest != Dest::Footer {
            self.section.footer.clear();
            self.section.footer_defined = true;
        }
        self.dest = dest;
    }

    fn start_section(&mut self, setup: PageSetup) {
        self.section = RtfSection {
            setup,
            ..RtfSection::default()
        };
        self.dest = Dest::Body;
        self.table = None;
        self.row = None;
        self.cell_paras.clear();
        self.cell_defs.clear();
        self.cell_index = 0;
        self.in_table = false;
        self.in_cell = false;
    }

    fn finish_section(&mut self) {
        self.close_paragraph(false);
        self.end_table();
        let next_setup = self.section.setup.clone();
        let finished = std::mem::replace(&mut self.section, RtfSection::default());
        self.doc.sections.push(finished);
        self.start_section(next_setup);
    }

    fn return_to_body(&mut self) {
        if self.dest == Dest::Body {
            return;
        }
        self.close_paragraph(false);
        self.dest = Dest::Body;
    }

    fn begin_picture(&mut self) {
        self.dest = Dest::Picture;
        self.pic_has_bytes = false;
        self.pic_nibble = None;
        self.picture.clear();
        self.pic_goal_w = 0;
        self.pic_goal_h = 0;
        self.pic_w = 0;
        self.pic_h = 0;
        self.pic_scale_x = 100;
        self.pic_scale_y = 100;
    }

    fn append_hex(&mut self, c: u8) {
        let v = match c {
            b'0'..=b'9' => c - b'0',
            b'a'..=b'f' => c - b'a' + 10,
            b'A'..=b'F' => c - b'A' + 10,
            _ => return,
        };
        let Some(hi) = self.pic_nibble else {
            self.pic_nibble = Some(v);
            return;
        };
        self.picture.push((hi << 4) | v);
        self.pic_nibble = None;
    }

    fn end_picture(&mut self) {
        self.pic_nibble = None;
        if !self.picture.is_empty() {
            let width = (if self.pic_goal_w > 0 {
                self.pic_goal_w as f64 / 20.0
            } else {
                self.pic_w as f64 * 0.75
            }) * self.pic_scale_x as f64
                / 100.0;
            let height = (if self.pic_goal_h > 0 {
                self.pic_goal_h as f64 / 20.0
            } else {
                self.pic_h as f64 * 0.75
            }) * self.pic_scale_y as f64
                / 100.0;
            let bytes = std::mem::take(&mut self.picture);
            let figure = super::emf::EmfFigure::try_parse(&bytes);
            self.ensure_paragraph();
            let fmt = self.fmt;
            self.para.as_mut().unwrap().runs.push(RtfRun {
                font_number: fmt.font,
                font_size: fmt.size,
                alignment: fmt.align,
                has_image: true,
                image: if figure.is_none() {
                    Some(bytes)
                } else {
                    None
                },
                figure,
                image_width: width,
                image_height: height,
                ..RtfRun::default()
            });
        }
        self.picture.clear();
        self.pic_has_bytes = false;
        self.dest = Dest::Body;
    }

    fn begin_row_definition(&mut self) {
        if self.row.is_some() {
            return;
        }
        self.close_paragraph(false);
        self.in_cell = true;
        if self.table.is_none() {
            let table = RtfTable {
                left_offset: self.row_left_offset,
                ..RtfTable::default()
            };
            self.table = Some(table);
        }
        self.pending_cell = None;
        self.cell_defs.clear();
        self.cell_index = 0;
        self.cell_awaiting_def = false;
        self.row_keep = false;
        self.row_header = false;
        self.row_gap = false;
        self.row_gap_points = 0.0;
        self.row_border = RowBorder::default();
        self.border_width = 0;
        self.border_target = BorderTarget::None;
    }

    fn push_cell_def(&mut self, right_twips: i32) {
        let mut def = self.pending_cell.take().unwrap_or_default();
        def.right_twips = right_twips;
        self.cell_defs.push(def.clone());
        self.border_target = BorderTarget::None;
        if self.cell_awaiting_def {
            self.cell_awaiting_def = false;
            self.add_cell(def);
        }
    }

    fn add_cell(&mut self, def: CellDef) {
        let mut cell = RtfTableCell {
            right_twips: def.right_twips,
            v_align: def.v_align,
            background_index: def.background,
            pad_left: def.pad_left / 20.0,
            pad_right: def.pad_right / 20.0,
            pad_top: def.pad_top / 20.0,
            pad_bottom: def.pad_bottom / 20.0,
            pad_top_flag: def.pad_top_flag,
            pad_bottom_flag: def.pad_bottom_flag,
            pad_right_flag: def.pad_right_flag,
            border_top: def.top,
            border_bottom: def.bottom,
            border_left: def.left,
            border_right: def.right,
            ..RtfTableCell::default()
        };
        cell.paragraphs.append(&mut self.cell_paras);
        if let Some(row) = self.row.as_mut() {
            row.cells.push(cell);
        }
        self.cell_index += 1;
    }

    fn ensure_row_open(&mut self) {
        if self.table.is_none() {
            self.table = Some(RtfTable {
                left_offset: self.row_left_offset,
                ..RtfTable::default()
            });
        }
        if self.row.is_none() {
            self.row = Some(RtfTableRow {
                keep_together: self.row_keep,
                header: self.row_header,
                cell_gap: self.row_gap,
                cell_spacing_points: self.row_gap_points,
                border: self.row_border,
                ..RtfTableRow::default()
            });
        }
    }

    fn end_cell(&mut self) {
        self.close_paragraph(true);
        self.ensure_row_open();
        if !self.cell_defs.is_empty() && self.cell_index < self.cell_defs.len() {
            let def = self.cell_defs[self.cell_index].clone();
            self.add_cell(def);
            return;
        }
        self.cell_awaiting_def = true;
    }

    fn end_row(&mut self) {
        self.close_paragraph(false);
        if let Some(row) = self.row.as_mut() {
            if self.row_border.set {
                row.border = self.row_border;
            }
        }
        if self.cell_awaiting_def {
            self.cell_awaiting_def = false;
            if self.row.as_ref().is_some_and(|r| r.cells.is_empty()) {
                self.add_cell(CellDef::default());
            } else if let Some(row) = self.row.as_mut() {
                if !self.cell_paras.is_empty() {
                    if let Some(last) = row.cells.last_mut() {
                        last.paragraphs.append(&mut self.cell_paras);
                    } else {
                        self.cell_paras.clear();
                    }
                }
            }
        }
        if let Some(row) = self.row.take() {
            if let Some(table) = self.table.as_mut() {
                table.rows.push(row);
            }
        }
        self.in_table = false;
        self.in_cell = false;
        self.cell_paras.clear();
        self.cell_defs.clear();
        self.cell_index = 0;
        self.row_keep = false;
        self.row_header = false;
        self.row_border = RowBorder::default();
    }

    fn end_table(&mut self) {
        if let Some(row) = self.row.take() {
            if let Some(table) = self.table.as_mut() {
                table.rows.push(row);
            }
        }
        if let Some(table) = self.table.take() {
            self.current_blocks_mut().push(RtfBlock::Table(table));
        }
        self.cell_paras.clear();
        self.cell_defs.clear();
        self.cell_index = 0;
        self.cell_awaiting_def = false;
        self.in_table = false;
        self.in_cell = false;
    }
}
