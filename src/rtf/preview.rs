//! 交互式 RTF 排版预览与列宽实时调优视图（基于自研 Rust RTF 排版引擎）。

use std::cell::Cell;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::scroll::{Scrollbar, ScrollbarMode};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::components::{SegmentedItem, segmented_control};

use super::breaker::LayoutLine;
use super::count_scheduled_pages;
use super::font::FontSet;
use super::layout::{
    PaginationReport, PdfPageLayout, count_pages_parallel, layout_single_section,
    table_column_edges_pt,
};
use super::model::{RtfBlock, RtfDocument, RtfTable};
use super::parser::RtfParser;
use super::tuner::{
    ColumnWidthOverrides, CopyDelimiter, TableColumnGroup, TableSignature, WidthUnit,
    extract_table_column_groups, format_column_value, format_copy_absolute,
    format_copy_proc_report, format_copy_ratios, parse_column_input, resize_column_proportional,
};

const PT_TO_PX_AT_100: f32 = 96.0 / 72.0; // Word 100% 视图
const ZOOM_MIN: f32 = 0.4;
const ZOOM_MAX: f32 = 2.5;
const ZOOM_STEP: f32 = 0.1;
const PAGE_CACHE_LIMIT: usize = 16;
const RULER_HEIGHT: f32 = 24.0;
const DIVIDER_HIT_PX: f32 = 6.0;
const NUDGE_TWIPS: i32 = 72; // 0.05 in
const BG_CHECK_DEBOUNCE_MS: u64 = 60;
const DESK_PAD: f32 = 24.0;

#[derive(Clone, Debug, PartialEq, Eq)]
enum PreviewLoadStatus {
    Loading,
    Ready,
    Error(String),
}

struct LoadedDocument {
    doc: Arc<RtfDocument>,
    fonts: Arc<FontSet>,
    planned_pages: usize,
    groups: Vec<TableColumnGroup>,
    report: PaginationReport,
    first_section_pages: Vec<PdfPageLayout>,
}

#[derive(Clone, Debug)]
struct ColumnDragState {
    col_idx: usize,
    start_mouse_x: Pixels,
    start_widths: Vec<i32>,
}

/// 记录当前页激活表格在屏幕像素坐标系中的边界，供鼠标拖线与悬停命中测试使用。
#[derive(Clone, Debug, Default)]
struct TableOverlayGeom {
    /// 屏幕坐标中的表格外框 `(left, top, right, bottom)`。
    table_bounds: Option<Bounds<Pixels>>,
    /// 屏幕坐标中的各原子列边界 X（长度 = `col_count + 1`）。
    edges_x: Vec<Pixels>,
}

pub struct RtfPreviewView {
    pub source_path: PathBuf,
    pub display_key: String,
    pub title: String,

    status: PreviewLoadStatus,
    doc: Option<Arc<RtfDocument>>,
    fonts: Option<Arc<FontSet>>,
    planned_pages: usize,

    groups: Vec<TableColumnGroup>,
    active_group: usize,
    widths_twips: Vec<i32>,
    base_col: usize,
    unit: WidthUnit,
    delim: CopyDelimiter,

    report: Option<PaginationReport>,
    checking_all: bool,
    layout_gen: u64,
    cancel_gen: Arc<AtomicU64>,

    current_page: usize,
    page_cache: VecDeque<(usize, Vec<PdfPageLayout>)>,
    zoom: f32,
    scroll_handle: ScrollHandle,

    drag: Option<ColumnDragState>,
    hovered_divider: Option<usize>,
    editing_col: Option<usize>,
    col_input: Entity<InputState>,
    page_input: Entity<InputState>,
    col_error: Option<String>,
    copy_notice: Option<String>,

    overlay_geom: Rc<Cell<Option<(Bounds<Pixels>, Bounds<Pixels>)>>>,
    edge_xs_cell: Rc<std::cell::RefCell<Vec<f32>>>,
    paper_bounds_cell: Rc<Cell<Bounds<Pixels>>>,
    viewport_bounds_cell: Rc<Cell<Bounds<Pixels>>>,

    _load_task: Option<Task<()>>,
    _bg_check_task: Option<Task<()>>,
    _subs: Vec<Subscription>,
}

fn color_from_rgb_int(rgb_int: i32) -> Hsla {
    let u = rgb_int.max(0) as u32 & 0x00FF_FFFF;
    rgba((u << 8) | 0xFF).into()
}

fn run_color_from_int(color_index: i32, doc: &RtfDocument) -> Hsla {
    if color_index <= 0 {
        rgb(0x000000).into()
    } else {
        color_from_rgb_int(doc.color(color_index))
    }
}

fn compute_load(path: PathBuf) -> Result<LoadedDocument, String> {
    let bytes = std::fs::read(&path).map_err(|e| format!("读取 RTF 失败: {e}"))?;
    let planned_pages = count_scheduled_pages(&bytes);
    let doc = Arc::new(RtfParser::new(&bytes).parse());
    let fonts = Arc::new(FontSet::load(&doc)?);
    let groups = extract_table_column_groups(&doc);
    let cancel = AtomicU64::new(0);
    let report = count_pages_parallel(&doc, &fonts, planned_pages, None, &cancel, 0)
        .unwrap_or_else(|| PaginationReport {
            planned_pages: planned_pages.max(1),
            actual_pages: 1,
            section_pages: vec![1],
            overflow_sections: Vec::new(),
        });
    let first_section_pages = layout_single_section(&doc, &fonts, 0, None, 1);
    Ok(LoadedDocument {
        doc,
        fonts,
        planned_pages,
        groups,
        report,
        first_section_pages,
    })
}

fn find_active_table_in_section<'a>(
    doc: &'a RtfDocument,
    section_idx: usize,
    target_sig: &TableSignature,
) -> Option<&'a RtfTable> {
    let section = doc.sections.get(section_idx)?;
    for block in &section.body {
        let RtfBlock::Table(table) = block else {
            continue;
        };
        let (bounds, _) = super::layout::extract_bounds_and_mins(table);
        if bounds.len() >= 2 && bounds.len() - 1 == target_sig.col_count {
            let sig = TableSignature::from_bounds(&bounds);
            if sig == *target_sig {
                return Some(table);
            }
        }
    }
    // 回退：列数一致的首个表格
    for block in &section.body {
        let RtfBlock::Table(table) = block else {
            continue;
        };
        let (bounds, _) = super::layout::extract_bounds_and_mins(table);
        if bounds.len() >= 2 && bounds.len() - 1 == target_sig.col_count {
            return Some(table);
        }
    }
    None
}

#[derive(Clone, Debug, PartialEq)]
struct LinePaintRun {
    start_x: f64,
    text: String,
    family: String,
    draw_size: f64,
    raise: f64,
    bold: bool,
    italic: bool,
    underline: bool,
    color_index: i32,
}

fn collect_line_paint_runs(line: &LayoutLine) -> Vec<LinePaintRun> {
    let mut runs = Vec::new();
    let mut cursor_x = line.x;
    let mut i = 0usize;
    while i < line.glyphs.len() {
        let g0 = &line.glyphs[i];
        let cp0 = if g0.draw_code_point != 0 {
            g0.draw_code_point
        } else {
            g0.code_point
        };
        if g0.skip_draw || g0.is_terminator || cp0 == 0 || matches!(cp0, 0x09 | 0x0A | 0x0D) {
            cursor_x += g0.width;
            i += 1;
            continue;
        }
        let start_x = cursor_x;
        let draw_size = if g0.draw_size > 0.0 {
            g0.draw_size
        } else {
            g0.style.font_size
        };
        let size_key = (draw_size * 100.0).round() as i32;
        let raise_key = (g0.raise * 100.0).round() as i32;
        let color_index = g0.style.color_index;
        let bold = g0.style.bold;
        let italic = g0.style.italic;
        let underline = g0.style.underline;
        let family = if g0.font.family.is_empty() {
            "Times New Roman"
        } else {
            g0.font.family.as_str()
        };

        let mut text = String::new();
        while i < line.glyphs.len() {
            let g = &line.glyphs[i];
            let cp = if g.draw_code_point != 0 {
                g.draw_code_point
            } else {
                g.code_point
            };
            if g.skip_draw || g.is_terminator || cp == 0 || matches!(cp, 0x09 | 0x0A | 0x0D) {
                break;
            }
            let g_size = if g.draw_size > 0.0 {
                g.draw_size
            } else {
                g.style.font_size
            };
            let g_family = if g.font.family.is_empty() {
                "Times New Roman"
            } else {
                g.font.family.as_str()
            };
            if g_family != family
                || g.style.bold != bold
                || g.style.italic != italic
                || g.style.underline != underline
                || g.style.color_index != color_index
                || (g_size * 100.0).round() as i32 != size_key
                || (g.raise * 100.0).round() as i32 != raise_key
            {
                break;
            }
            if let Some(ch) = char::from_u32(cp) {
                text.push(ch);
            }
            cursor_x += g.width;
            i += 1;
        }
        if !text.is_empty() {
            runs.push(LinePaintRun {
                start_x,
                text,
                family: family.to_string(),
                draw_size,
                raise: g0.raise,
                bold,
                italic,
                underline,
                color_index,
            });
        }
    }
    runs
}

impl RtfPreviewView {
    pub fn new(
        source_path: PathBuf,
        display_key: String,
        title: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let page_input = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("页码");
            s.set_value("1", window, cx);
            s
        });
        let col_input = cx.new(|cx| InputState::new(window, cx).placeholder("宽度/比例"));

        let mut subs = Vec::new();
        subs.push(cx.subscribe_in(&page_input, window, |this, state, ev, window, cx| {
            if matches!(ev, InputEvent::PressEnter { .. }) {
                let raw = state.read(cx).value().to_string();
                if let Ok(p) = raw.trim().parse::<usize>() {
                    this.jump_to_page(p, window, cx);
                } else {
                    this.sync_page_input(window, cx);
                }
            }
        }));
        subs.push(cx.subscribe_in(&col_input, window, |this, state, ev, window, cx| {
            match ev {
                InputEvent::PressEnter { .. } => {
                    let raw = state.read(cx).value().to_string();
                    this.commit_col_edit(&raw, window, cx);
                }
                InputEvent::Blur => {
                    if this.editing_col.is_some() {
                        let raw = state.read(cx).value().to_string();
                        this.commit_col_edit(&raw, window, cx);
                    }
                }
                _ => {}
            }
        }));

        let mut view = Self {
            source_path: source_path.clone(),
            display_key,
            title,
            status: PreviewLoadStatus::Loading,
            doc: None,
            fonts: None,
            planned_pages: 1,
            groups: Vec::new(),
            active_group: 0,
            widths_twips: Vec::new(),
            base_col: 0,
            unit: WidthUnit::Ratio,
            delim: CopyDelimiter::Space,
            report: None,
            checking_all: false,
            layout_gen: 0,
            cancel_gen: Arc::new(AtomicU64::new(0)),
            current_page: 1,
            page_cache: VecDeque::new(),
            zoom: 1.0,
            scroll_handle: ScrollHandle::new(),
            drag: None,
            hovered_divider: None,
            editing_col: None,
            col_input,
            page_input,
            col_error: None,
            copy_notice: None,
            overlay_geom: Rc::new(Cell::new(None)),
            edge_xs_cell: Rc::new(std::cell::RefCell::new(Vec::new())),
            paper_bounds_cell: Rc::new(Cell::new(Bounds::default())),
            viewport_bounds_cell: Rc::new(Cell::new(Bounds::default())),
            _load_task: None,
            _bg_check_task: None,
            _subs: subs,
        };
        view.start_load(source_path, window, cx);
        view
    }

    pub fn reload(&mut self, source_path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.source_path = source_path.clone();
        self.status = PreviewLoadStatus::Loading;
        self.doc = None;
        self.fonts = None;
        self.groups.clear();
        self.widths_twips.clear();
        self.page_cache.clear();
        self.report = None;
        self.checking_all = false;
        self.drag = None;
        self.editing_col = None;
        self.col_error = None;
        self.copy_notice = None;
        self.layout_gen = self.layout_gen.wrapping_add(1);
        self.cancel_gen.store(self.layout_gen, Ordering::Relaxed);
        self._bg_check_task = None;
        self.start_load(source_path, window, cx);
        cx.notify();
    }

    fn start_load(&mut self, source_path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let executor = cx.background_executor().clone();
        let expected_gen = self.layout_gen;
        let task = cx.spawn_in(window, async move |this, cx| {
            let loaded = executor.spawn(async move { compute_load(source_path) }).await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.layout_gen != expected_gen {
                    return;
                }
                match loaded {
                    Ok(data) => {
                        this.planned_pages = data.planned_pages;
                        this.doc = Some(data.doc);
                        this.fonts = Some(data.fonts);
                        this.groups = data.groups;
                        this.active_group = 0;
                        this.base_col = this
                            .groups
                            .first()
                            .map(TableColumnGroup::default_base_col)
                            .unwrap_or(0);
                        this.widths_twips = this
                            .groups
                            .first()
                            .map(|g| g.default_widths_twips.clone())
                            .unwrap_or_default();
                        this.report = Some(data.report);
                        this.page_cache.clear();
                        this.page_cache.push_back((0, data.first_section_pages));
                        this.current_page = 1;
                        this.status = PreviewLoadStatus::Ready;
                        this.sync_page_input(window, cx);
                    }
                    Err(err) => {
                        this.status = PreviewLoadStatus::Error(err);
                    }
                }
                cx.notify();
            });
        });
        self._load_task = Some(task);
    }

    // ---------- 公开/测试辅助接口 ----------

    #[cfg(test)]
    pub fn is_ready(&self) -> bool {
        self.status == PreviewLoadStatus::Ready
    }

    #[cfg(test)]
    pub fn is_checking(&self) -> bool {
        self.checking_all
    }

    #[cfg(test)]
    pub fn current_widths_twips(&self) -> &[i32] {
        &self.widths_twips
    }

    #[cfg(test)]
    pub fn current_report(&self) -> Option<&PaginationReport> {
        self.report.as_ref()
    }

    pub fn set_unit(&mut self, unit: WidthUnit, cx: &mut Context<Self>) {
        self.unit = unit;
        cx.notify();
    }

    pub fn copy_ratio_text(&self) -> String {
        format_copy_ratios(&self.widths_twips, self.base_col, self.delim)
    }

    pub fn copy_width_text(&self) -> String {
        format_copy_absolute(&self.widths_twips, self.unit, self.delim)
    }

    pub fn copy_sas_text(&self) -> String {
        let labels = self
            .groups
            .get(self.active_group)
            .map(|g| g.column_labels.as_slice())
            .unwrap_or(&[]);
        format_copy_proc_report(&self.widths_twips, labels, self.unit)
    }

    pub fn resize_col_by_twips(&mut self, col_idx: usize, delta_twips: i32, cx: &mut Context<Self>) {
        let Some(group) = self.groups.get(self.active_group) else {
            return;
        };
        if col_idx >= self.widths_twips.len() {
            return;
        }
        let desired = self.widths_twips[col_idx].saturating_add(delta_twips);
        let next = resize_column_proportional(&self.widths_twips, &group.min_widths_twips, col_idx, desired);
        self.apply_widths(next, true, cx);
    }

    // ---------- 内部核心逻辑 ----------

    fn active_group_ref(&self) -> Option<&TableColumnGroup> {
        self.groups.get(self.active_group)
    }

    fn current_overrides(&self) -> Option<ColumnWidthOverrides> {
        let group = self.active_group_ref()?;
        if self.widths_twips.len() != group.col_count() || self.widths_twips == group.default_widths_twips {
            return None;
        }
        Some(ColumnWidthOverrides::single(
            group.signature.clone(),
            self.widths_twips.clone(),
        ))
    }

    fn is_modified(&self) -> bool {
        self.active_group_ref()
            .is_some_and(|g| self.widths_twips != g.default_widths_twips)
    }

    fn sync_page_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.current_page.to_string();
        self.page_input.update(cx, |s, cx| {
            if s.value() != text {
                s.set_value(text, window, cx);
            }
        });
    }

    fn ensure_section_cached(&mut self, section_idx: usize, first_page_number: i32) -> Option<Vec<PdfPageLayout>> {
        if let Some(pos) = self.page_cache.iter().position(|(idx, _)| *idx == section_idx) {
            let entry = self.page_cache.remove(pos).unwrap();
            let pages = entry.1.clone();
            self.page_cache.push_back(entry);
            return Some(pages);
        }
        let doc = self.doc.as_ref()?;
        let fonts = self.fonts.as_ref()?;
        let overrides = self.current_overrides();
        let pages = layout_single_section(doc, fonts, section_idx, overrides.as_ref(), first_page_number);
        if self.page_cache.len() >= PAGE_CACHE_LIMIT {
            self.page_cache.pop_front();
        }
        self.page_cache.push_back((section_idx, pages.clone()));
        Some(pages)
    }

    fn apply_widths(&mut self, new_widths: Vec<i32>, schedule_full_check: bool, cx: &mut Context<Self>) {
        if new_widths.is_empty() {
            return;
        }
        self.widths_twips = new_widths;
        self.col_error = None;
        self.layout_gen = self.layout_gen.wrapping_add(1);
        self.cancel_gen.store(self.layout_gen, Ordering::Relaxed);
        self.page_cache.clear();

        // 实时重排当前视口所在分节，并即时更新该分节局部页数提示。
        let (sec_idx, _, first_num) = self
            .report
            .as_ref()
            .map(|r| r.locate_page(self.current_page))
            .unwrap_or((0, 0, 1));
        if let Some(sec_pages) = self.ensure_section_cached(sec_idx, first_num) {
            let local_cnt = sec_pages.len().max(1);
            if let Some(rep) = self.report.as_mut() {
                if let Some(slot) = rep.section_pages.get_mut(sec_idx) {
                    if *slot != local_cnt {
                        *slot = local_cnt;
                        rep.actual_pages = rep.section_pages.iter().sum::<usize>().max(1);
                        rep.overflow_sections = rep
                            .section_pages
                            .iter()
                            .enumerate()
                            .filter_map(|(i, &c)| (c > 1).then_some((i, c)))
                            .collect();
                    }
                }
            }
        }

        if schedule_full_check {
            self.schedule_background_pagination(BG_CHECK_DEBOUNCE_MS, cx);
        }
        cx.notify();
    }

    fn schedule_background_pagination(&mut self, debounce_ms: u64, cx: &mut Context<Self>) {
        let (Some(doc), Some(fonts)) = (self.doc.clone(), self.fonts.clone()) else {
            return;
        };
        let overrides = self.current_overrides();
        let planned_pages = self.planned_pages;
        let cancel = self.cancel_gen.clone();
        let expected_gen = self.layout_gen;
        self.checking_all = true;

        let executor = cx.background_executor().clone();
        let task = cx.spawn(async move |this, cx| {
            if debounce_ms > 0 {
                executor.timer(Duration::from_millis(debounce_ms)).await;
            }
            if cancel.load(Ordering::Relaxed) != expected_gen {
                return;
            }
            let result = executor
                .spawn(async move {
                    count_pages_parallel(
                        &doc,
                        &fonts,
                        planned_pages,
                        overrides.as_ref(),
                        &cancel,
                        expected_gen,
                    )
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.layout_gen != expected_gen {
                    return;
                }
                this.checking_all = false;
                if let Some(rep) = result {
                    this.current_page = this.current_page.clamp(1, rep.actual_pages.max(1));
                    this.report = Some(rep);
                }
                cx.notify();
            });
        });
        self._bg_check_task = Some(task);
    }

    fn reset_widths(&mut self, cx: &mut Context<Self>) {
        let Some(defaults) = self.active_group_ref().map(|g| g.default_widths_twips.clone()) else {
            return;
        };
        self.editing_col = None;
        self.col_error = None;
        self.apply_widths(defaults, true, cx);
    }

    fn switch_group(&mut self, next_idx: usize, cx: &mut Context<Self>) {
        if next_idx >= self.groups.len() || next_idx == self.active_group {
            return;
        }
        self.active_group = next_idx;
        self.base_col = self.groups[next_idx].default_base_col();
        self.editing_col = None;
        self.col_error = None;
        let defaults = self.groups[next_idx].default_widths_twips.clone();
        self.apply_widths(defaults, true, cx);
    }

    fn jump_to_page(&mut self, page: usize, window: &mut Window, cx: &mut Context<Self>) {
        let max_page = self.report.as_ref().map_or(1, |r| r.actual_pages.max(1));
        self.current_page = page.clamp(1, max_page);
        let (sec_idx, _, first_num) = self
            .report
            .as_ref()
            .map(|r| r.locate_page(self.current_page))
            .unwrap_or((0, 0, 1));
        self.ensure_section_cached(sec_idx, first_num);
        self.sync_page_input(window, cx);
        cx.notify();
    }

    pub fn jump_overflow(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(rep) = self.report.as_ref() else {
            return;
        };
        if rep.overflow_sections.is_empty() {
            return;
        }
        let targets: Vec<usize> = rep
            .overflow_sections
            .iter()
            .map(|&(sec_idx, _)| rep.section_start_page(sec_idx))
            .collect();
        let next_page = if forward {
            targets
                .iter()
                .copied()
                .find(|&p| p > self.current_page)
                .unwrap_or(targets[0])
        } else {
            targets
                .iter()
                .copied()
                .rev()
                .find(|&p| p < self.current_page)
                .unwrap_or(*targets.last().unwrap())
        };
        self.jump_to_page(next_page, window, cx);
    }

    fn start_col_edit(&mut self, col_idx: usize, window: &mut Window, cx: &mut Context<Self>) {
        if col_idx >= self.widths_twips.len() {
            return;
        }
        if self.unit == WidthUnit::Ratio && col_idx == self.base_col {
            self.col_error = Some("基准列比例固定为 1".into());
            cx.notify();
            return;
        }
        let initial = format_column_value(&self.widths_twips, col_idx, self.base_col, self.unit);
        self.editing_col = Some(col_idx);
        self.col_error = None;
        self.col_input.update(cx, |s, cx| {
            s.set_value(initial, window, cx);
            s.focus(window, cx);
        });
        cx.notify();
    }

    fn commit_col_edit(&mut self, raw: &str, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(col_idx) = self.editing_col.take() else {
            return;
        };
        let Some(group) = self.groups.get(self.active_group) else {
            return;
        };
        match parse_column_input(
            raw,
            &self.widths_twips,
            &group.min_widths_twips,
            self.base_col,
            col_idx,
            self.unit,
        ) {
            Ok(next) => self.apply_widths(next, true, cx),
            Err(err) => {
                self.col_error = Some(err);
                cx.notify();
            }
        }
    }

    fn copy_with_notice(&mut self, text: String, label: &str, cx: &mut Context<Self>) {
        if text.is_empty() {
            return;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.copy_notice = Some(format!("已复制{label}"));
        cx.notify();
    }

    fn fit_width(&mut self, cx: &mut Context<Self>) {
        let vw = f32::from(self.viewport_bounds_cell.get().size.width);
        let page_pt = self
            .doc
            .as_ref()
            .and_then(|d| d.sections.first())
            .map(|s| s.setup.width() as f32)
            .unwrap_or(612.0);
        if vw > 100.0 && page_pt > 10.0 {
            let avail = (vw - 2.0 * DESK_PAD - 20.0).max(100.0);
            let target_zoom = (avail / (page_pt * PT_TO_PX_AT_100)).clamp(ZOOM_MIN, ZOOM_MAX);
            self.zoom = (target_zoom * 20.0).round() / 20.0;
            cx.notify();
        }
    }

    fn hit_test_divider(&self, pos: Point<Pixels>) -> Option<usize> {
        let geom = self.overlay_geom.get()?;
        let (table_bounds, ruler_bounds) = geom;
        let in_y = (pos.y >= ruler_bounds.top() - px(2.) && pos.y <= ruler_bounds.bottom() + px(2.))
            || (pos.y >= table_bounds.top() - px(2.) && pos.y <= table_bounds.bottom() + px(2.));
        if !in_y {
            return None;
        }
        let edges = self.edge_xs_cell.borrow();
        if edges.len() < 3 {
            return None;
        }
        let mx = f32::from(pos.x);
        let mut best: Option<(usize, f32)> = None;
        for (i, &ex) in edges[1..edges.len() - 1].iter().enumerate() {
            let dist = (mx - ex).abs();
            if dist <= DIVIDER_HIT_PX && best.is_none_or(|(_, d)| dist < d) {
                best = Some((i, dist));
            }
        }
        best.map(|(i, _)| i)
    }

    fn paint_rtf_page(
        page: &PdfPageLayout,
        doc: &RtfDocument,
        paper_bounds: Bounds<Pixels>,
        scale: f32,
        overlay: Option<&TableOverlayGeom>,
        hovered_divider: Option<usize>,
        active_drag: Option<usize>,
        widths_twips: &[i32],
        base_col: usize,
        window: &mut Window,
        cx: &mut App,
    ) {
        let px0 = paper_bounds.origin.x;
        let py0 = paper_bounds.origin.y;

        // 1. 纸张白底
        window.paint_quad(fill(paper_bounds, rgb(0xFFFFFF)));

        window.with_content_mask(Some(ContentMask { bounds: paper_bounds }), |window| {
            // 2. 背景矩形
            for rect in &page.rects {
                if rect.is_border {
                    continue;
                }
                let b = Bounds::new(
                    point(px0 + px(rect.x as f32 * scale), py0 + px(rect.y as f32 * scale)),
                    size(
                        px((rect.width as f32 * scale).max(0.5)),
                        px((rect.height as f32 * scale).max(0.5)),
                    ),
                );
                window.paint_quad(fill(b, color_from_rgb_int(rect.color)));
            }

            // 3. 边框矩形（确保缩放时细线不消失）
            for rect in &page.rects {
                if !rect.is_border {
                    continue;
                }
                let b = Bounds::new(
                    point(px0 + px(rect.x as f32 * scale), py0 + px(rect.y as f32 * scale)),
                    size(
                        px((rect.width as f32 * scale).max(1.0)),
                        px((rect.height as f32 * scale).max(1.0)),
                    ),
                );
                window.paint_quad(fill(b, color_from_rgb_int(rect.color)));
            }

            // 4. 图像/矢量图占位框
            for img in &page.images {
                let b = Bounds::new(
                    point(px0 + px(img.x as f32 * scale), py0 + px(img.y as f32 * scale)),
                    size(
                        px((img.width as f32 * scale).max(2.0)),
                        px((img.height as f32 * scale).max(2.0)),
                    ),
                );
                window.paint_quad(fill(b, rgba(0xF1F5F9FF)));
                window.paint_quad(outline(b, rgba(0x94A3B8FF), BorderStyle::Solid));
            }

            // 5. 文本行（严格按自研排版引擎给出的坐标与基线绘制，禁止二次折行）
            let paint_line_exact = |line: &LayoutLine, window: &mut Window, cx: &mut App| {
                if line.glyphs.is_empty() {
                    return;
                }
                for paint_run in collect_line_paint_runs(line) {
                    let color = run_color_from_int(paint_run.color_index, doc);
                    let font_size_px = px((paint_run.draw_size as f32 * scale).max(4.0));
                    let run = TextRun {
                        len: paint_run.text.len(),
                        font: Font {
                            family: paint_run.family.into(),
                            features: FontFeatures::default(),
                            fallbacks: None,
                            weight: if paint_run.bold { FontWeight::BOLD } else { FontWeight::NORMAL },
                            style: if paint_run.italic { FontStyle::Italic } else { FontStyle::Normal },
                        },
                        color,
                        background_color: None,
                        underline: paint_run.underline.then_some(UnderlineStyle {
                            thickness: px((0.6 * scale).max(1.0)),
                            color: Some(color),
                            wavy: false,
                        }),
                        strikethrough: None,
                    };
                    let shaped = window
                        .text_system()
                        .shape_line(paint_run.text.into(), font_size_px, &[run], None);
                    let lh = (shaped.ascent + shaped.descent).max(px(1.0));
                    let origin = point(
                        px0 + px(paint_run.start_x as f32 * scale),
                        py0 + px((line.baseline - paint_run.raise) as f32 * scale) - shaped.ascent,
                    );
                    let _ = shaped.paint(origin, lh, TextAlign::Left, None, window, cx);
                }
            };

            for line in &page.lines {
                paint_line_exact(line, window, cx);
            }
            for table in &page.tables {
                for row in &table.rows {
                    for cell in &row.cells {
                        for line in &cell.lines {
                            paint_line_exact(line, window, cx);
                        }
                    }
                }
            }

            // 6. 交互式列边界参考线与拖动提示徽标
            if let Some(geom) = overlay {
                if let Some(tb) = geom.table_bounds {
                    let highlight = active_drag.or(hovered_divider);
                    for (idx, &ex) in geom.edges_x.iter().enumerate() {
                        if idx == 0 || idx + 1 == geom.edges_x.len() {
                            continue;
                        }
                        let div_idx = idx - 1;
                        let is_hl = highlight == Some(div_idx);
                        let line_w = if is_hl { px(2.0) } else { px(1.0) };
                        let line_color = if active_drag == Some(div_idx) {
                            hsla(0.58, 0.85, 0.52, 0.95)
                        } else if is_hl {
                            hsla(0.58, 0.80, 0.55, 0.72)
                        } else {
                            hsla(0.58, 0.45, 0.50, 0.16)
                        };
                        let guide = Bounds::new(
                            point(ex - line_w * 0.5, tb.top()),
                            size(line_w, tb.size.height),
                        );
                        window.paint_quad(fill(guide, line_color));
                    }
                    if let Some(d) = active_drag {
                        if let Some(&ex) = geom.edges_x.get(d + 1) {
                            let in_val = format_column_value(widths_twips, d, base_col, WidthUnit::Inches);
                            let ratio_val = format_column_value(widths_twips, d, base_col, WidthUnit::Ratio);
                            let badge = format!("列 {}: {} ({}x)", d + 1, in_val, ratio_val);
                            let run = TextRun {
                                len: badge.len(),
                                font: Font {
                                    family: ".SystemUIFont".into(),
                                    features: FontFeatures::default(),
                                    fallbacks: None,
                                    weight: FontWeight::MEDIUM,
                                    style: FontStyle::Normal,
                                },
                                color: rgb(0xFFFFFF).into(),
                                background_color: None,
                                underline: None,
                                strikethrough: None,
                            };
                            let shaped = window.text_system().shape_line(
                                badge.into(),
                                px(11.0),
                                &[run],
                                None,
                            );
                            let bw = shaped.width + px(12.0);
                            let bh = px(20.0);
                            let bx = (ex - bw * 0.5).clamp(paper_bounds.left() + px(4.0), (paper_bounds.right() - bw - px(4.0)).max(paper_bounds.left()));
                            let by = (tb.top() - bh - px(4.0)).max(paper_bounds.top() + px(2.0));
                            let bb = Bounds::new(point(bx, by), size(bw, bh));
                            window.paint_quad(fill(bb, hsla(0.58, 0.80, 0.40, 0.96)).corner_radii(px(4.)));
                            let _ = shaped.paint(point(bx + px(6.0), by + px(3.0)), px(14.0), TextAlign::Left, None, window, cx);
                        }
                    }
                }
            }
        });
    }

    fn render_toolbar(&self, entity: &Entity<Self>, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let colors = &theme.colors;
        let report = self.report.as_ref();
        let planned = report.map_or(self.planned_pages.max(1), |r| r.planned_pages.max(1));
        let actual = report.map_or(planned, |r| r.actual_pages.max(1));
        let overflow_count = report.map_or(0, |r| r.overflow_sections.len());
        let is_consistent = report.is_some_and(PaginationReport::is_consistent);

        let badge: AnyElement = if self.checking_all {
            let local_warn = report.is_some_and(|r| !r.is_consistent());
            h_flex()
                .gap_1p5()
                .items_center()
                .px(px(8.))
                .py(px(3.))
                .rounded(px(4.))
                .bg(if local_warn {
                    rgba(0x7F1D1DCC).into()
                } else {
                    colors.info.opacity(0.16)
                })
                .child(Spinner::new().xsmall())
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(if local_warn {
                            rgb(0xFCA5A5).into()
                        } else {
                            colors.info
                        })
                        .child(if local_warn {
                            format!("全书校验中…（当前已检出 {overflow_count} 节超页）")
                        } else {
                            "全书并发校验中…".to_string()
                        }),
                )
                .into_any_element()
        } else if is_consistent {
            h_flex()
                .id("rtf-page-status-ok")
                .test_support()
                .gap_1()
                .items_center()
                .px(px(8.))
                .py(px(3.))
                .rounded(px(4.))
                .bg(hsla(0.38, 0.55, 0.40, 0.16))
                .text_size(px(12.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(hsla(0.38, 0.65, 0.52, 1.0))
                .child(format!("页码一致 · {actual}/{planned} 页"))
                .into_any_element()
        } else {
            let prev_app = entity.clone();
            let next_app = entity.clone();
            h_flex()
                .gap_1p5()
                .items_center()
                .child(
                    div()
                        .id("rtf-page-status-overflow")
                        .test_support()
                        .px(px(8.))
                        .py(px(3.))
                        .rounded(px(4.))
                        .bg(hsla(0.0, 0.72, 0.45, 0.20))
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(hsla(0.0, 0.85, 0.68, 1.0))
                        .child(format!(
                            "页码不一致 · 实际 {actual} / 计划 {planned} 页（{overflow_count} 节超页）"
                        )),
                )
                .when(overflow_count > 0, |row| {
                    row.child(
                        Button::new("rtf-prev-overflow")
                            .outline()
                            .xsmall()
                            .label("上一超页")
                            .on_click(move |_, w, cx| {
                                prev_app.update(cx, |this, cx| this.jump_overflow(false, w, cx));
                            }),
                    )
                    .child(
                        Button::new("rtf-next-overflow")
                            .outline()
                            .xsmall()
                            .label("下一超页")
                            .on_click(move |_, w, cx| {
                                next_app.update(cx, |this, cx| this.jump_overflow(true, w, cx));
                            }),
                    )
                })
                .into_any_element()
        };

        let group_switcher: Option<AnyElement> = if self.groups.len() > 1 {
            let next_app = entity.clone();
            let cur = self.active_group;
            let total_g = self.groups.len();
            let sec_cnt = self.groups[cur].section_count;
            Some(
                Button::new("rtf-switch-group")
                    .outline()
                    .xsmall()
                    .label(format!("表格 {}/{total_g} ({sec_cnt}节)", cur + 1))
                    .on_click(move |_, _, cx| {
                        next_app.update(cx, |this, cx| {
                            let next = (this.active_group + 1) % this.groups.len();
                            this.switch_group(next, cx);
                        });
                    })
                    .into_any_element(),
            )
        } else {
            None
        };

        let prev_page_app = entity.clone();
        let next_page_app = entity.clone();
        let zoom_out_app = entity.clone();
        let zoom_in_app = entity.clone();
        let fit_app = entity.clone();
        let zoom_pct = (self.zoom * 100.0).round() as i32;
        let cur_page = self.current_page;

        h_flex()
            .w_full()
            .h(px(38.))
            .flex_none()
            .px(px(10.))
            .gap_2()
            .items_center()
            .justify_between()
            .border_b_1()
            .border_color(colors.border)
            .bg(colors.background)
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .min_w_0()
                    .child(badge)
                    .when_some(group_switcher, |el, s| el.child(s)),
            )
            .child(
                h_flex()
                    .flex_none()
                    .gap_1p5()
                    .items_center()
                    .child(
                        Button::new("rtf-prev-page")
                            .ghost()
                            .xsmall()
                            .label("‹")
                            .disabled(cur_page <= 1)
                            .on_click(move |_, w, cx| {
                                prev_page_app.update(cx, |this, cx| {
                                    this.jump_to_page(this.current_page.saturating_sub(1), w, cx)
                                });
                            }),
                    )
                    .child(div().w(px(52.)).child(Input::new(&self.page_input).xsmall()))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(colors.muted_foreground)
                            .child(format!("/ {actual}")),
                    )
                    .child(
                        Button::new("rtf-next-page")
                            .ghost()
                            .xsmall()
                            .label("›")
                            .disabled(cur_page >= actual)
                            .on_click(move |_, w, cx| {
                                next_page_app.update(cx, |this, cx| {
                                    this.jump_to_page(this.current_page + 1, w, cx)
                                });
                            }),
                    )
                    .child(div().w(px(1.)).h(px(16.)).bg(colors.border).mx(px(4.)))
                    .child(
                        Button::new("rtf-zoom-out")
                            .ghost()
                            .xsmall()
                            .label("−")
                            .disabled(self.zoom <= ZOOM_MIN + 0.001)
                            .on_click(move |_, _, cx| {
                                zoom_out_app.update(cx, |this, cx| {
                                    this.zoom = (this.zoom - ZOOM_STEP).clamp(ZOOM_MIN, ZOOM_MAX);
                                    cx.notify();
                                });
                            }),
                    )
                    .child(
                        div()
                            .min_w(px(42.))
                            .text_center()
                            .text_size(px(12.))
                            .text_color(colors.foreground)
                            .child(format!("{zoom_pct}%")),
                    )
                    .child(
                        Button::new("rtf-zoom-in")
                            .ghost()
                            .xsmall()
                            .label("+")
                            .disabled(self.zoom >= ZOOM_MAX - 0.001)
                            .on_click(move |_, _, cx| {
                                zoom_in_app.update(cx, |this, cx| {
                                    this.zoom = (this.zoom + ZOOM_STEP).clamp(ZOOM_MIN, ZOOM_MAX);
                                    cx.notify();
                                });
                            }),
                    )
                    .child(
                        Button::new("rtf-zoom-fit")
                            .outline()
                            .xsmall()
                            .label("适应宽度")
                            .on_click(move |_, _, cx| {
                                fit_app.update(cx, |this, cx| this.fit_width(cx));
                            }),
                    ),
            )
            .into_any_element()
    }

    fn render_copy_bar(&self, entity: &Entity<Self>, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let colors = &theme.colors;

        let unit_items: Vec<SegmentedItem> = WidthUnit::ALL
            .iter()
            .map(|&u| {
                let app = entity.clone();
                let id = match u {
                    WidthUnit::Ratio => "rtf-unit-ratio",
                    WidthUnit::Inches => "rtf-unit-in",
                    WidthUnit::Percent => "rtf-unit-pct",
                    WidthUnit::Cm => "rtf-unit-cm",
                };
                let width = match u {
                    WidthUnit::Ratio => 48.0,
                    WidthUnit::Inches => 66.0,
                    WidthUnit::Percent => 72.0,
                    WidthUnit::Cm => 68.0,
                };
                SegmentedItem {
                    id,
                    label: u.label().into(),
                    icon: None,
                    width,
                    on_click: Box::new(move |_, _, cx| {
                        app.update(cx, |this, cx| this.set_unit(u, cx));
                    }),
                }
            })
            .collect();

        let seg = segmented_control("rtf-unit-seg", unit_items, self.unit.index(), theme);

        let delim_btns = h_flex().gap_0p5().items_center().children(
            [CopyDelimiter::Space, CopyDelimiter::Pipe, CopyDelimiter::Comma]
                .into_iter()
                .enumerate()
                .map(|(i, d)| {
                    let active = self.delim == d;
                    let app = entity.clone();
                    div()
                        .id(("rtf-delim", i))
                        .px(px(6.))
                        .py(px(2.))
                        .rounded(px(3.))
                        .cursor_pointer()
                        .text_size(px(11.))
                        .bg(if active { colors.accent } else { transparent_black() })
                        .text_color(if active {
                            colors.foreground
                        } else {
                            colors.muted_foreground
                        })
                        .hover(|s| s.bg(colors.accent.opacity(0.6)))
                        .on_click(move |_, _, cx| {
                            app.update(cx, |this, cx| {
                                this.delim = d;
                                cx.notify();
                            });
                        })
                        .child(d.label())
                }),
        );

        let has_cols = !self.widths_twips.is_empty();
        let copy_ratio_app = entity.clone();
        let copy_width_app = entity.clone();
        let copy_sas_app = entity.clone();
        let reset_app = entity.clone();
        let is_modified = self.is_modified();
        let base_col_label = format!("基准: 第 {} 列 = 1", self.base_col + 1);
        let notice = self.copy_notice.clone();

        h_flex()
            .w_full()
            .h(px(34.))
            .flex_none()
            .px(px(10.))
            .gap_2()
            .items_center()
            .justify_between()
            .border_b_1()
            .border_color(colors.border)
            .bg(colors.background)
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(seg)
                    .when(self.unit == WidthUnit::Ratio && has_cols, |el| {
                        el.child(
                            div()
                                .text_size(px(11.5))
                                .text_color(colors.muted_foreground)
                                .child(base_col_label),
                        )
                    })
                    .child(div().w(px(1.)).h(px(14.)).bg(colors.border))
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(colors.muted_foreground)
                            .child("分隔:"),
                    )
                    .child(delim_btns),
            )
            .child(
                h_flex()
                    .flex_none()
                    .gap_1p5()
                    .items_center()
                    .when_some(notice, |el, msg| {
                        el.child(
                            div()
                                .px(px(6.))
                                .py(px(2.))
                                .rounded(px(3.))
                                .bg(hsla(0.38, 0.55, 0.40, 0.16))
                                .text_size(px(11.))
                                .text_color(hsla(0.38, 0.65, 0.52, 1.0))
                                .child(msg),
                        )
                    })
                    .child(
                        Button::new("rtf-copy-ratio")
                            .outline()
                            .xsmall()
                            .label("复制比例")
                            .disabled(!has_cols)
                            .on_click(move |_, _, cx| {
                                copy_ratio_app.update(cx, |this, cx| {
                                    let text = this.copy_ratio_text();
                                    this.copy_with_notice(text, "比例", cx);
                                });
                            }),
                    )
                    .child(
                        Button::new("rtf-copy-width")
                            .outline()
                            .xsmall()
                            .label(match self.unit {
                                WidthUnit::Ratio | WidthUnit::Inches => "复制英寸",
                                WidthUnit::Percent => "复制百分比",
                                WidthUnit::Cm => "复制厘米",
                            })
                            .disabled(!has_cols)
                            .on_click(move |_, _, cx| {
                                copy_width_app.update(cx, |this, cx| {
                                    let label = match this.unit {
                                        WidthUnit::Ratio | WidthUnit::Inches => "英寸宽度",
                                        WidthUnit::Percent => "百分比宽度",
                                        WidthUnit::Cm => "厘米宽度",
                                    };
                                    let text = this.copy_width_text();
                                    this.copy_with_notice(text, label, cx);
                                });
                            }),
                    )
                    .child(
                        Button::new("rtf-copy-sas")
                            .primary()
                            .xsmall()
                            .label("复制 SAS 代码")
                            .disabled(!has_cols)
                            .on_click(move |_, _, cx| {
                                copy_sas_app.update(cx, |this, cx| {
                                    let text = this.copy_sas_text();
                                    this.copy_with_notice(text, " SAS DEFINE", cx);
                                });
                            }),
                    )
                    .child(
                        Button::new("rtf-reset-widths")
                            .ghost()
                            .xsmall()
                            .label("重置")
                            .disabled(!is_modified)
                            .on_click(move |_, _, cx| {
                                reset_app.update(cx, |this, cx| this.reset_widths(cx));
                            }),
                    ),
            )
            .into_any_element()
    }

    fn render_column_strip(&self, entity: &Entity<Self>, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let colors = &theme.colors;
        let Some(group) = self.active_group_ref() else {
            return h_flex()
                .w_full()
                .h(px(30.))
                .flex_none()
                .px(px(12.))
                .items_center()
                .border_b_1()
                .border_color(colors.border)
                .text_size(px(12.))
                .text_color(colors.muted_foreground)
                .child("未检测到正文表格，仅提供页面排版与页码预览。")
                .into_any_element();
        };

        let total_twips: i32 = self.widths_twips.iter().sum();
        let total_in = total_twips as f64 / 1440.0;
        let preview_text = match self.unit {
            WidthUnit::Ratio => format!("比例: {}", self.copy_ratio_text()),
            _ => format!("宽度: {}", self.copy_width_text()),
        };

        let mut chips = h_flex().gap_1p5().items_center().flex_none();
        for col in 0..self.widths_twips.len() {
            let label = group
                .column_labels
                .get(col)
                .cloned()
                .unwrap_or_else(|| format!("列 {}", col + 1));
            let val = format_column_value(&self.widths_twips, col, self.base_col, self.unit);
            let is_base = col == self.base_col;
            let is_editing = self.editing_col == Some(col);
            let base_app = entity.clone();
            let edit_app = entity.clone();
            let dec_app = entity.clone();
            let inc_app = entity.clone();

            chips = chips.child(
                v_flex()
                    .flex_none()
                    .px(px(7.))
                    .py(px(3.))
                    .rounded(px(4.))
                    .border_1()
                    .border_color(if is_editing {
                        colors.info
                    } else if is_base && self.unit == WidthUnit::Ratio {
                        colors.info.opacity(0.6)
                    } else {
                        colors.border
                    })
                    .bg(colors.background)
                    .gap_0p5()
                    .child(
                        h_flex()
                            .gap_1()
                            .items_center()
                            .child(
                                div()
                                    .max_w(px(108.))
                                    .truncate()
                                    .text_size(px(10.5))
                                    .text_color(colors.muted_foreground)
                                    .child(format!("{}. {label}", col + 1)),
                            )
                            .child(
                                div()
                                    .id(("rtf-col-base", col))
                                    .px(px(3.))
                                    .rounded(px(2.))
                                    .cursor_pointer()
                                    .text_size(px(10.))
                                    .bg(if is_base {
                                        colors.info.opacity(0.22)
                                    } else {
                                        transparent_black()
                                    })
                                    .text_color(if is_base {
                                        colors.info
                                    } else {
                                        colors.muted_foreground.opacity(0.6)
                                    })
                                    .hover(|s| s.bg(colors.info.opacity(0.18)))
                                    .on_click(move |_, _, cx| {
                                        base_app.update(cx, |this, cx| {
                                            this.base_col = col;
                                            cx.notify();
                                        });
                                    })
                                    .child("基"),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap_1()
                            .items_center()
                            .child(
                                div()
                                    .id(("rtf-col-dec", col))
                                    .px(px(3.))
                                    .rounded(px(2.))
                                    .cursor_pointer()
                                    .text_size(px(11.))
                                    .text_color(colors.muted_foreground)
                                    .hover(|s| s.bg(colors.accent))
                                    .on_click(move |_, _, cx| {
                                        dec_app.update(cx, |this, cx| {
                                            this.resize_col_by_twips(col, -NUDGE_TWIPS, cx);
                                        });
                                    })
                                    .child("−"),
                            )
                            .child(if is_editing {
                                div()
                                    .w(px(64.))
                                    .child(Input::new(&self.col_input).xsmall())
                                    .into_any_element()
                            } else {
                                div()
                                    .id(("rtf-col-val", col))
                                    .min_w(px(46.))
                                    .px(px(3.))
                                    .text_center()
                                    .cursor_pointer()
                                    .rounded(px(2.))
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(colors.foreground)
                                    .hover(|s| s.bg(colors.accent))
                                    .on_click(move |_, w, cx| {
                                        edit_app.update(cx, |this, cx| {
                                            this.start_col_edit(col, w, cx);
                                        });
                                    })
                                    .child(val)
                                    .into_any_element()
                            })
                            .child(
                                div()
                                    .id(("rtf-col-inc", col))
                                    .px(px(3.))
                                    .rounded(px(2.))
                                    .cursor_pointer()
                                    .text_size(px(11.))
                                    .text_color(colors.muted_foreground)
                                    .hover(|s| s.bg(colors.accent))
                                    .on_click(move |_, _, cx| {
                                        inc_app.update(cx, |this, cx| {
                                            this.resize_col_by_twips(col, NUDGE_TWIPS, cx);
                                        });
                                    })
                                    .child("+"),
                            ),
                    ),
            );
        }

        v_flex()
            .w_full()
            .flex_none()
            .border_b_1()
            .border_color(colors.border)
            .bg(colors.background.opacity(0.95))
            .px(px(10.))
            .py(px(4.))
            .gap_1()
            .child(
                div()
                    .id("rtf-col-chips-scroll")
                    .w_full()
                    .overflow_x_scroll()
                    .child(chips),
            )
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .text_size(px(11.))
                    .text_color(colors.muted_foreground)
                    .child(format!("总宽锁定: {total_in:.2}in（拖动任意列时其余列按原比例缩放）"))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(theme.mono_font_family.clone())
                            .text_color(colors.foreground.opacity(0.8))
                            .child(preview_text),
                    )
                    .when_some(self.col_error.clone(), |el, err| {
                        el.child(div().text_color(hsla(0.0, 0.85, 0.65, 1.0)).child(err))
                    }),
            )
            .into_any_element()
    }

    fn interaction_overlay(&self, entity: &Entity<Self>) -> impl IntoElement {
        let view = entity.clone();
        let vp_cell = self.viewport_bounds_cell.clone();
        canvas(
            move |bounds, _, _| {
                vp_cell.set(bounds);
            },
            move |bounds, _, window, _| {
                let down_app = view.clone();
                let move_app = view.clone();
                let up_app = view.clone();
                let wheel_app = view.clone();
                let line_height = window.line_height();

                window.on_mouse_event(move |event: &MouseDownEvent, phase, _, cx| {
                    if phase != DispatchPhase::Capture || event.button != MouseButton::Left {
                        return;
                    }
                    if !bounds.contains(&event.position) {
                        return;
                    }
                    down_app.update(cx, |this, cx| {
                        if let Some(col_idx) = this.hit_test_divider(event.position) {
                            this.drag = Some(ColumnDragState {
                                col_idx,
                                start_mouse_x: event.position.x,
                                start_widths: this.widths_twips.clone(),
                            });
                            this.hovered_divider = Some(col_idx);
                            cx.stop_propagation();
                            cx.notify();
                        }
                    });
                });

                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase != DispatchPhase::Capture {
                        return;
                    }
                    move_app.update(cx, |this, cx| {
                        if let Some(drag) = this.drag.clone() {
                            let scale = this.zoom * PT_TO_PX_AT_100;
                            let dx_px = f32::from(event.position.x - drag.start_mouse_x);
                            let delta_twips = (dx_px / scale * 20.0).round() as i32;
                            if let Some(group) = this.groups.get(this.active_group) {
                                let desired = drag.start_widths[drag.col_idx]
                                    .saturating_add(delta_twips);
                                let next = resize_column_proportional(
                                    &drag.start_widths,
                                    &group.min_widths_twips,
                                    drag.col_idx,
                                    desired,
                                );
                                if next != this.widths_twips {
                                    this.apply_widths(next, false, cx);
                                }
                            }
                            cx.stop_propagation();
                        } else if bounds.contains(&event.position) {
                            let hit = this.hit_test_divider(event.position);
                            if hit != this.hovered_divider {
                                this.hovered_divider = hit;
                                cx.notify();
                            }
                        } else if this.hovered_divider.is_some() {
                            this.hovered_divider = None;
                            cx.notify();
                        }
                    });
                });

                window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                    if phase != DispatchPhase::Capture {
                        return;
                    }
                    up_app.update(cx, |this, cx| {
                        if this.drag.take().is_some() {
                            this.schedule_background_pagination(0, cx);
                            cx.stop_propagation();
                            cx.notify();
                        }
                    });
                });

                window.on_mouse_event(move |event: &ScrollEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture
                        && event.modifiers.control
                        && bounds.contains(&event.position)
                    {
                        let dy = f32::from(event.delta.pixel_delta(line_height).y);
                        if dy.abs() > 0.1 {
                            wheel_app.update(cx, |this, cx| {
                                let delta = if dy > 0.0 { ZOOM_STEP } else { -ZOOM_STEP };
                                this.zoom = (this.zoom + delta).clamp(ZOOM_MIN, ZOOM_MAX);
                                cx.notify();
                            });
                            cx.stop_propagation();
                        }
                    }
                });
            },
        )
        .absolute()
        .inset_0()
    }
}

impl Render for RtfPreviewView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = &theme.colors;
        let entity = cx.entity().clone();

        if self.status == PreviewLoadStatus::Loading {
            return v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .gap_2()
                .bg(colors.background)
                .child(Spinner::new().small())
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(colors.muted_foreground)
                        .child(format!("正在解析与排版 {} …", self.title)),
                )
                .into_any_element();
        }
        if let PreviewLoadStatus::Error(err) = &self.status {
            return v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .gap_2()
                .bg(colors.background)
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(hsla(0.0, 0.85, 0.65, 1.0))
                        .child(format!("预览失败：{err}")),
                )
                .into_any_element();
        }

        let (sec_idx, sub_page, first_num) = self
            .report
            .as_ref()
            .map(|r| r.locate_page(self.current_page))
            .unwrap_or((0, 0, 1));
        let sec_pages = self
            .ensure_section_cached(sec_idx, first_num)
            .unwrap_or_default();
        let sec_page_count = sec_pages.len().max(1);
        let page = sec_pages
            .get(sub_page.min(sec_pages.len().saturating_sub(1)))
            .cloned();

        let scale = self.zoom * PT_TO_PX_AT_100;
        let (page_w_pt, page_h_pt) = page
            .as_ref()
            .map(|p| (p.width as f32, p.height as f32))
            .unwrap_or((612.0, 792.0));
        let paper_w_px = (page_w_pt * scale).max(100.0);
        let paper_h_px = (page_h_pt * scale).max(100.0);

        let overrides = self.current_overrides();
        let table_edges_pt: Option<(f64, Vec<f64>)> = self.doc.as_ref().and_then(|doc| {
            let group = self.groups.get(self.active_group)?;
            let table = find_active_table_in_section(doc, sec_idx, &group.signature)?;
            let setup = &doc.sections.get(sec_idx)?.setup;
            Some(table_column_edges_pt(table, setup, overrides.as_ref()))
        });

        let table_vspan_pt: Option<(f64, f64)> = page.as_ref().and_then(|p| {
            let mut top = f64::INFINITY;
            let mut bottom = f64::NEG_INFINITY;
            for t in &p.tables {
                for r in &t.rows {
                    if r.y < top {
                        top = r.y;
                    }
                    if r.y + r.height > bottom {
                        bottom = r.y + r.height;
                    }
                }
            }
            (top.is_finite() && bottom > top).then_some((top, bottom))
        });

        let is_overflow_sec = sec_page_count > 1;
        let sec_start_page = self
            .report
            .as_ref()
            .map_or(1, |r| r.section_start_page(sec_idx));

        let overflow_banner: Option<AnyElement> = if is_overflow_sec {
            let mut sub_btns = h_flex().gap_1().items_center();
            for s in 0..sec_page_count.min(8) {
                let target_p = sec_start_page + s;
                let active = s == sub_page;
                let app = entity.clone();
                sub_btns = sub_btns.child(
                    div()
                        .id(("rtf-subpage", s))
                        .px(px(6.))
                        .py(px(1.))
                        .rounded(px(3.))
                        .cursor_pointer()
                        .text_size(px(11.))
                        .bg(if active {
                            hsla(0.0, 0.72, 0.45, 0.9)
                        } else {
                            hsla(0.0, 0.72, 0.45, 0.25)
                        })
                        .text_color(rgb(0xFFFFFF))
                        .on_click(move |_, w, cx| {
                            app.update(cx, |this, cx| this.jump_to_page(target_p, w, cx));
                        })
                        .child(format!("第 {} 页", s + 1)),
                );
            }
            Some(
                h_flex()
                    .w_full()
                    .flex_none()
                    .px(px(12.))
                    .py(px(5.))
                    .gap_2()
                    .items_center()
                    .bg(hsla(0.0, 0.72, 0.35, 0.22))
                    .border_b_1()
                    .border_color(hsla(0.0, 0.72, 0.48, 0.45))
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(hsla(0.0, 0.85, 0.72, 1.0))
                            .child(format!(
                                "超页告警：本节（计划第 {} 页）已扩展为 {sec_page_count} 页，请调宽列或精简内容以保持页码一致。",
                                sec_idx + 1
                            )),
                    )
                    .child(sub_btns)
                    .into_any_element(),
            )
        } else {
            None
        };

        let doc_arc = self.doc.clone();
        let page_for_paint = page.clone();
        let overlay_cell = self.overlay_geom.clone();
        let edge_xs_cell = self.edge_xs_cell.clone();
        let paper_bounds_cell = self.paper_bounds_cell.clone();
        let hovered_divider = self.hovered_divider;
        let active_drag = self.drag.as_ref().map(|d| d.col_idx);
        let widths_snapshot = self.widths_twips.clone();
        let base_col = self.base_col;
        let ruler_edges = table_edges_pt.clone();
        let labels = self
            .active_group_ref()
            .map(|g| g.column_labels.clone())
            .unwrap_or_default();

        let page_canvas = canvas(
            move |bounds, _, _| bounds,
            move |bounds, _, window, cx| {
                paper_bounds_cell.set(bounds);
                let mut geom = TableOverlayGeom::default();
                if let Some((_, ref edges_pt)) = table_edges_pt {
                    let edges_x_f32: Vec<f32> = edges_pt
                        .iter()
                        .map(|&pt| f32::from(bounds.origin.x) + pt as f32 * scale)
                        .collect();
                    let edges_x: Vec<Pixels> = edges_x_f32.iter().copied().map(px).collect();
                    *edge_xs_cell.borrow_mut() = edges_x_f32;
                    let (top_pt, bot_pt) = table_vspan_pt.unwrap_or((36.0, page_h_pt as f64 - 36.0));
                    let left = edges_x.first().copied().unwrap_or(bounds.left());
                    let right = edges_x.last().copied().unwrap_or(bounds.right());
                    let tb = Bounds::new(
                        point(left, bounds.origin.y + px(top_pt as f32 * scale)),
                        size(
                            (right - left).max(px(1.0)),
                            px(((bot_pt - top_pt) as f32 * scale).max(16.0)),
                        ),
                    );
                    let rb = Bounds::new(
                        point(left, bounds.origin.y - px(RULER_HEIGHT + 4.0)),
                        size((right - left).max(px(1.0)), px(RULER_HEIGHT)),
                    );
                    geom = TableOverlayGeom {
                        table_bounds: Some(tb),
                        edges_x,
                    };
                    overlay_cell.set(Some((tb, rb)));
                } else {
                    edge_xs_cell.borrow_mut().clear();
                    overlay_cell.set(None);
                }

                if let (Some(p), Some(d)) = (&page_for_paint, &doc_arc) {
                    Self::paint_rtf_page(
                        p,
                        d,
                        bounds,
                        scale,
                        Some(&geom),
                        hovered_divider,
                        active_drag,
                        &widths_snapshot,
                        base_col,
                        window,
                        cx,
                    );
                }
            },
        )
        .w(px(paper_w_px))
        .h(px(paper_h_px));

        let ruler_strip: AnyElement = if let Some((_, edges_pt)) = ruler_edges {
            let mut ruler = div()
                .relative()
                .w(px(paper_w_px))
                .h(px(RULER_HEIGHT))
                .mb(px(4.))
                .rounded(px(3.))
                .bg(colors.background)
                .border_1()
                .border_color(colors.border);
            for i in 0..edges_pt.len().saturating_sub(1) {
                let x0 = edges_pt[i] as f32 * scale;
                let x1 = edges_pt[i + 1] as f32 * scale;
                let w = (x1 - x0).max(4.0);
                let title = labels
                    .get(i)
                    .cloned()
                    .unwrap_or_else(|| format!("列{}", i + 1));
                ruler = ruler.child(
                    div()
                        .absolute()
                        .left(px(x0))
                        .top_0()
                        .w(px(w))
                        .h(px(RULER_HEIGHT))
                        .flex()
                        .items_center()
                        .justify_center()
                        .overflow_hidden()
                        .px(px(2.))
                        .text_size(px(10.5))
                        .text_color(colors.muted_foreground)
                        .child(title),
                );
                if i + 2 < edges_pt.len() {
                    let is_hl = active_drag == Some(i) || hovered_divider == Some(i);
                    ruler = ruler.child(
                        div()
                            .absolute()
                            .left(px(x1 - 3.0))
                            .top_0()
                            .w(px(6.0))
                            .h(px(RULER_HEIGHT))
                            .cursor_col_resize()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                div()
                                    .w(px(if is_hl { 2.0 } else { 1.0 }))
                                    .h(px(16.0))
                                    .rounded(px(1.))
                                    .bg(if is_hl {
                                        colors.info
                                    } else {
                                        colors.border
                                    }),
                            ),
                    );
                }
            }
            ruler.into_any_element()
        } else {
            div().h(px(0.)).into_any_element()
        };

        let desk_bg = hsla(0.61, 0.10, 0.14, 1.0);
        let resize_cursor = active_drag.is_some() || hovered_divider.is_some();

        v_flex()
            .id("rtf-preview-root")
            .test_support()
            .size_full()
            .min_h_0()
            .min_w_0()
            .bg(colors.background)
            .child(self.render_toolbar(&entity, cx))
            .child(self.render_copy_bar(&entity, cx))
            .child(self.render_column_strip(&entity, cx))
            .when_some(overflow_banner, |el, b| el.child(b))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .bg(desk_bg)
                    .when(resize_cursor, |el| el.cursor_col_resize())
                    .child(
                        div()
                            .id("rtf-preview-viewport")
                            .size_full()
                            .overflow_scroll()
                            .track_scroll(&self.scroll_handle)
                            .child(
                                v_flex()
                                    .p(px(DESK_PAD))
                                    .min_w_full()
                                    .items_center()
                                    .child(ruler_strip)
                                    .child(
                                        div()
                                            .flex_none()
                                            .shadow_lg()
                                            .border_2()
                                            .border_color(if is_overflow_sec {
                                                hsla(0.0, 0.80, 0.55, 0.90)
                                            } else {
                                                hsla(0.0, 0.0, 0.0, 0.18)
                                            })
                                            .child(page_canvas),
                                    ),
                            ),
                    )
                    .child(self.interaction_overlay(&entity))
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .right_0()
                            .child(
                                Scrollbar::vertical(&self.scroll_handle)
                                    .id("rtf-preview-vscroll")
                                    .mode(ScrollbarMode::Always),
                            ),
                    )
                    .child(
                        div()
                            .absolute()
                            .left_0()
                            .right_0()
                            .bottom_0()
                            .child(
                                Scrollbar::horizontal(&self.scroll_handle)
                                    .id("rtf-preview-hscroll")
                                    .mode(ScrollbarMode::Always),
                            ),
                    ),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{FontSet, RtfParser, collect_line_paint_runs, layout_single_section};

    #[test]
    fn collect_line_paint_runs_extracts_real_ascii_cjk_and_tab_positions() {
        let rtf = concat!(
            r"{\rtf1\ansi\deff0{\fonttbl{\f0 Times New Roman;}{\f1 SimSun;}}",
            r"\paperw12240\paperh15840\margl720\margr720\margt720\margb720",
            r"\pard\tx2880\f0\fs20 Subject ID\tab\f1\u19981?\u33391?\u20107?\u20214?\par",
            r"}"
        );
        let doc = RtfParser::new(rtf.as_bytes()).parse();
        let fonts = FontSet::load(&doc).unwrap();
        let pages = layout_single_section(&doc, &fonts, 0, None, 1);
        assert!(!pages[0].lines.is_empty());
        let runs = collect_line_paint_runs(&pages[0].lines[0]);
        assert!(runs.len() >= 2, "expected separate runs across tab, got {runs:?}");
        for r in &runs {
            assert!(!r.text.contains('\0'), "run contains NUL char: {r:?}");
        }
        let combined: String = runs.iter().map(|r| r.text.as_str()).collect();
        assert!(combined.contains("Subject ID"), "combined={combined:?}");
        assert!(combined.contains("不良事件"), "combined={combined:?}");
        let en_idx = runs.iter().position(|r| r.text.contains("Subject")).unwrap();
        let zh_idx = runs.iter().position(|r| r.text.contains("不良事件")).unwrap();
        assert!(
            runs[zh_idx].start_x > runs[en_idx].start_x + 40.0,
            "expected tab advance between runs: {runs:?}"
        );
    }
}
