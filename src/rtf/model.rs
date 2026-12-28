use super::emf::VectorFigure;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HAlign {
    #[default]
    Left,
    Center,
    Right,
    Justify,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum VAlign {
    #[default]
    Top,
    Center,
    Bottom,
}

#[derive(Clone, Debug, Default)]
pub struct RtfFontDef {
    pub number: i32,
    pub name: String,
    pub charset: i32,
    pub pitch: i32,
    pub roman: bool,
    pub swiss: bool,
    pub modern: bool,
    pub script: bool,
}

#[derive(Clone, Debug)]
pub struct PageSetup {
    pub paper_w: i32,
    pub paper_h: i32,
    pub marg_l: i32,
    pub marg_r: i32,
    pub marg_t: i32,
    pub marg_b: i32,
    pub header_y: i32,
    pub footer_y: i32,
    pub landscape: bool,
    pub restart_page_numbering: bool,
    pub page_number_start: i32,
}

impl Default for PageSetup {
    fn default() -> Self {
        Self {
            paper_w: 12240,
            paper_h: 15840,
            marg_l: 1800,
            marg_r: 1800,
            marg_t: 1440,
            marg_b: 1440,
            header_y: 720,
            footer_y: 720,
            landscape: false,
            restart_page_numbering: false,
            page_number_start: 1,
        }
    }
}

#[allow(dead_code)]
impl PageSetup {
    pub fn width(&self) -> f64 {
        self.paper_w as f64 / 20.0
    }
    pub fn height(&self) -> f64 {
        self.paper_h as f64 / 20.0
    }
    pub fn left(&self) -> f64 {
        self.marg_l as f64 / 20.0
    }
    #[allow(dead_code)]
    pub fn right(&self) -> f64 {
        (self.paper_w - self.marg_r) as f64 / 20.0
    }
    pub fn top(&self) -> f64 {
        self.marg_t as f64 / 20.0
    }
    pub fn bottom(&self) -> f64 {
        (self.paper_h - self.marg_b) as f64 / 20.0
    }
    pub fn header_top(&self) -> f64 {
        self.header_y as f64 / 20.0
    }
    pub fn footer_bottom(&self) -> f64 {
        (self.paper_h - self.footer_y) as f64 / 20.0
    }
    pub fn text_width(&self) -> f64 {
        (self.paper_w - self.marg_l - self.marg_r) as f64 / 20.0
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

/// `\chpgn` placeholder replaced during layout with the active page number.
pub const PAGE_NUMBER_CHAR: char = '\u{E000}';

pub const WORD_DEFAULT_SIZE: f64 = 12.0;

#[derive(Clone, Debug)]
pub struct RtfRun {
    pub text: String,
    pub font_number: i32,
    pub font_size: f64,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub superscript: bool,
    pub subscript: bool,
    pub color_index: i32,
    pub highlight_index: i32,
    #[allow(dead_code)]
    pub background_index: i32,
    #[allow(dead_code)]
    pub alignment: HAlign,
    pub has_image: bool,
    pub image: Option<Vec<u8>>,
    pub figure: Option<VectorFigure>,
    pub image_width: f64,
    pub image_height: f64,
}

impl Default for RtfRun {
    fn default() -> Self {
        Self {
            text: String::new(),
            font_number: 0,
            font_size: WORD_DEFAULT_SIZE,
            bold: false,
            italic: false,
            underline: false,
            superscript: false,
            subscript: false,
            color_index: 0,
            highlight_index: 0,
            background_index: 0,
            alignment: HAlign::Left,
            has_image: false,
            image: None,
            figure: None,
            image_width: 0.0,
            image_height: 0.0,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct RtfParagraph {
    pub runs: Vec<RtfRun>,
    #[allow(dead_code)]
    pub alignment: HAlign,
    pub left_indent: f64,
    pub right_indent: f64,
    pub first_line_indent: f64,
    pub space_before: f64,
    pub space_after: f64,
    pub line_spacing_points: Option<f64>,
    #[allow(dead_code)]
    pub keep_next: bool,
    pub page_break_after: bool,
    #[allow(dead_code)]
    pub in_table: bool,
    pub empty_font_size: Option<f64>,
    pub empty_font_number: Option<i32>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct RowBorder {
    pub set: bool,
    pub width: f64,
    #[allow(dead_code)]
    pub color_index: i32,
    pub double: bool,
}

impl RowBorder {
    pub fn advance(&self) -> f64 {
        self.width * if self.double { 3.0 } else { 1.0 }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct CellBorder {
    pub set: bool,
    pub width: f64,
    #[allow(dead_code)]
    pub color_index: i32,
    pub double: bool,
}

impl CellBorder {
    pub fn advance(&self) -> f64 {
        self.width * if self.double { 3.0 } else { 1.0 }
    }
}

#[derive(Clone, Debug)]
pub struct RtfTableCell {
    pub paragraphs: Vec<RtfParagraph>,
    pub right_twips: i32,
    pub v_align: VAlign,
    #[allow(dead_code)]
    pub background_index: i32,
    pub pad_left: f64,
    pub pad_right: f64,
    pub pad_top: f64,
    pub pad_bottom: f64,
    pub pad_top_flag: i32,
    pub pad_bottom_flag: i32,
    pub pad_right_flag: i32,
    pub border_top: CellBorder,
    pub border_bottom: CellBorder,
    #[allow(dead_code)]
    pub border_left: CellBorder,
    #[allow(dead_code)]
    pub border_right: CellBorder,
}

impl Default for RtfTableCell {
    fn default() -> Self {
        Self {
            paragraphs: Vec::new(),
            right_twips: 0,
            v_align: VAlign::Top,
            background_index: 0,
            pad_left: 0.0,
            pad_right: 0.0,
            pad_top: 0.0,
            pad_bottom: 0.0,
            pad_top_flag: -1,
            pad_bottom_flag: -1,
            pad_right_flag: 0,
            border_top: CellBorder::default(),
            border_bottom: CellBorder::default(),
            border_left: CellBorder::default(),
            border_right: CellBorder::default(),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct RtfTableRow {
    pub cells: Vec<RtfTableCell>,
    #[allow(dead_code)]
    pub keep_together: bool,
    pub header: bool,
    pub border: RowBorder,
    pub cell_gap: bool,
    pub cell_spacing_points: f64,
}

#[derive(Clone, Debug, Default)]
pub struct RtfTable {
    pub rows: Vec<RtfTableRow>,
    pub left_offset: f64,
    #[allow(dead_code)]
    pub alignment: HAlign,
}

#[derive(Clone, Debug)]
pub enum RtfBlock {
    Paragraph(RtfParagraph),
    Table(RtfTable),
}

#[derive(Clone, Debug, Default)]
pub struct RtfSection {
    pub setup: PageSetup,
    pub header: Vec<RtfBlock>,
    pub footer: Vec<RtfBlock>,
    pub body: Vec<RtfBlock>,
    pub header_defined: bool,
    pub footer_defined: bool,
}

#[derive(Clone, Debug)]
pub struct RtfDocument {
    pub fonts: std::collections::HashMap<i32, RtfFontDef>,
    pub colors: Vec<i32>,
    pub sections: Vec<RtfSection>,
    pub default_font_number: i32,
    pub default_font_size: f64,
}

impl RtfDocument {
    pub fn color(&self, index: i32) -> i32 {
        if index <= 0 {
            return 0;
        }
        let idx = index as usize;
        if idx < self.colors.len() {
            self.colors[idx]
        } else {
            0
        }
    }
}

impl Default for RtfDocument {
    fn default() -> Self {
        Self {
            fonts: std::collections::HashMap::new(),
            colors: Vec::new(),
            sections: Vec::new(),
            default_font_number: 0,
            default_font_size: WORD_DEFAULT_SIZE,
        }
    }
}
