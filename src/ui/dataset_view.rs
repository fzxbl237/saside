//! 数据集表格委托、选区复制动画与数据集属性/变量结构面板。

use super::*;
use super::theme::hsla;

pub(super) struct DatasetPageCtx {
    pub(super) lib: String,
    pub(super) name: String,
    pub(super) filter: Option<String>,
    pub(super) request_seq: u64,
    pub(super) tx: crate::sas::engine::CommandSender,
}

pub(super) fn dataset_cell_selected_bg() -> Hsla {
    let alpha = if matches!(ACTIVE_PALETTE.get().mode(), ThemeMode::Dark) {
        0.22
    } else {
        0.10
    };
    hsla(EDITOR_BG).blend(hsla(ACCENT).opacity(alpha))
}

pub(super) fn dataset_copy_flash_overlay(intensity: f32) -> Hsla {
    let peak = if matches!(ACTIVE_PALETTE.get().mode(), ThemeMode::Dark) {
        0.44
    } else {
        0.32
    };
    hsla(ACCENT).opacity(peak * intensity.clamp(0.0, 1.0))
}

pub(super) struct DatasetTable {
    pub(super) columns: Vec<String>,
    pub(super) widths: Vec<f32>,
    pub(super) numeric: Vec<bool>,
    /// 第 0 页（或完整小数据集）的行数据；后续页存放在 `pages` LRU 缓存中。
    pub(super) rows: Vec<Vec<String>>,
    /// 未排序时保持 `None`，避免为百万行数据集分配索引数组。
    pub(super) order: Option<Vec<usize>>,
    pub(super) pages: crate::dataset_grid::VirtualPageCache,
    pub(super) selection: crate::dataset_grid::CellSelection,
    pub(super) copy_flash: Option<crate::dataset_grid::CopyFlash>,
    pub(super) copy_flash_scheduled: bool,
    pub(super) right_clicked_cell: Option<crate::dataset_grid::CellCoord>,
    pub(super) page_ctx: Option<DatasetPageCtx>,
    pub(super) page_fetch_task: Task<()>,
}

impl Default for DatasetTable {
    fn default() -> Self {
        Self {
            columns: Vec::new(),
            widths: Vec::new(),
            numeric: Vec::new(),
            rows: Vec::new(),
            order: None,
            pages: crate::dataset_grid::VirtualPageCache::default(),
            selection: crate::dataset_grid::CellSelection::default(),
            copy_flash: None,
            copy_flash_scheduled: false,
            right_clicked_cell: None,
            page_ctx: None,
            page_fetch_task: Task::ready(()),
        }
    }
}

impl DatasetTable {
    pub(super) fn from_rows(columns: Vec<String>, mut rows: Vec<Vec<String>>) -> Self {
        let col_count = columns.len();
        let mut widths: Vec<f32> = columns.iter().map(|c| cell_width(c)).collect();
        let mut numeric = vec![true; col_count];
        for row in rows.iter_mut() {
            row.resize(col_count, String::new());
        }
        // 仅采样前 200 行计算列宽与数值对齐，避免大数据集阻塞 UI 线程。
        for row in rows.iter().take((50_000 / col_count.max(1)).clamp(1, 200)) {
            for (i, cell) in row.iter().enumerate() {
                if widths[i] < 320. { widths[i] = widths[i].max(cell_width(cell)); }
                if numeric[i] && !cell.is_empty() && cell != "." && cell.parse::<f64>().is_err() {
                    numeric[i] = false;
                }
            }
        }
        let len = rows.len();
        Self {
            columns,
            widths,
            numeric,
            rows,
            order: None,
            pages: crate::dataset_grid::VirtualPageCache::new_complete(len),
            selection: crate::dataset_grid::CellSelection::default(),
            copy_flash: None,
            copy_flash_scheduled: false,
            right_clicked_cell: None,
            page_ctx: None,
            page_fetch_task: Task::ready(()),
        }
    }

    pub(super) fn from_virtual_page0(
        payload: DatasetPayload,
        total_rows: usize,
        has_more_unknown_end: bool,
        page_ctx: DatasetPageCtx,
    ) -> Self {
        let mut table = Self::from_rows(payload.columns, payload.rows);
        if payload.truncated {
            table.pages = crate::dataset_grid::VirtualPageCache::new_virtual(
                total_rows,
                has_more_unknown_end,
            );
            table.page_ctx = Some(page_ctx);
        }
        table
    }

    pub(super) fn is_fully_loaded(&self) -> bool {
        !self.pages.is_virtual(self.rows.len())
    }

    pub(super) fn collect_column_stats(
        &self,
        dataset_label: String,
        col_ix: usize,
    ) -> Option<crate::dataset_grid::ColumnQuickStats> {
        let col_name = self.columns.get(col_ix)?.clone();
        let total = self.total_rows();
        let values = self
            .pages
            .iter_cached_rows(&self.rows)
            .map(|row| row.get(col_ix).map(String::as_str).unwrap_or(""));
        Some(crate::dataset_grid::compute_column_quick_stats(
            dataset_label,
            col_name,
            total,
            values,
        ))
    }

    pub(super) fn is_virtual(&self) -> bool {
        self.pages.is_virtual(self.rows.len())
    }

    pub(super) fn total_rows(&self) -> usize {
        self.order
            .as_ref()
            .map_or_else(|| self.pages.total_rows(), Vec::len)
    }

    pub(super) fn cached_rows(&self) -> usize {
        self.pages.cached_row_count(self.rows.len())
    }

    pub(super) fn cell_value(&self, display_row_ix: usize, col_ix: usize) -> Option<&str> {
        let source_row = match &self.order {
            Some(ord) => *ord.get(display_row_ix)?,
            None => display_row_ix,
        };
        let row = self.pages.row_slice(&self.rows, source_row)?;
        row.get(col_ix).map(String::as_str)
    }

    pub(super) fn insert_virtual_page(
        &mut self,
        offset: usize,
        rows: Vec<Vec<String>>,
        has_more: bool,
        total_rows: Option<u64>,
    ) {
        let col_count = self.columns.len();
        self.pages
            .insert_page(self.rows.len(), offset, rows, col_count, has_more, total_rows);
    }

    pub(super) fn clear_loading_page(&mut self, offset: usize) {
        let page_idx = offset / self.pages.page_size;
        self.pages.clear_loading(page_idx);
    }

    pub(super) fn dispatch_needed_pages(&mut self, prefetch: bool) {
        let Some(ctx) = self.page_ctx.as_ref() else {
            return;
        };
        let missing = self.pages.missing_pages_for_visible(self.rows.len());
        if missing.is_empty() {
            return;
        }
        let limit = self.pages.page_size as u64;
        for page_idx in missing {
            if !prefetch && !self.pages.visible_page(page_idx) { continue; }
            let offset = (page_idx * self.pages.page_size) as u64;
            if ctx.tx.load_dataset_page(
                &ctx.lib,
                &ctx.name,
                ctx.filter.clone(),
                offset,
                limit,
                ctx.request_seq,
            ) {
                self.pages.mark_loading(page_idx);
            }
        }
    }

    pub(super) fn trigger_copy_flash(&mut self, target: crate::dataset_grid::CellSelection, cx: &App) {
        self.copy_flash = Some(crate::dataset_grid::CopyFlash::new(
            target,
            cx.background_executor().now(),
        ));
    }

    pub(super) fn copy_flash_intensity(&self, row_ix: usize, col_ix: usize, now: std::time::Instant) -> f32 {
        self.copy_flash
            .as_ref()
            .map_or(0.0, |flash| flash.cell_intensity(row_ix, col_ix, now))
    }

    pub(super) fn copy_selection(&self, target: &crate::dataset_grid::CellSelection, include_headers: bool)
        -> Option<crate::dataset_grid::CopyResult>
    {
        target.format_tsv(
            self.total_rows(), self.columns.len(), include_headers,
            |c| self.columns.get(c).map_or("", String::as_str),
            |r, c| self.cell_value(r, c),
        )
    }
}

impl TableDelegate for DatasetTable {
    fn columns_count(&self, _: &App) -> usize {
        self.columns.len()
    }

    fn rows_count(&self, _: &App) -> usize {
        self.total_rows()
    }

    fn column(&self, col_ix: usize, _: &App) -> Column {
        let name = self.columns.get(col_ix).cloned().unwrap_or_default();
        let width = self.widths.get(col_ix).copied().unwrap_or(120.);
        let mut col = Column::new(format!("ds-col-{col_ix}"), name)
            .width(px(width))
            .paddings(Edges::all(px(0.)));
        if self.is_fully_loaded() {
            col = col.sortable();
        }
        if self.numeric.get(col_ix).copied().unwrap_or(false) {
            col.text_right()
        } else {
            col
        }
    }

    fn render_th(
        &mut self,
        col_ix: usize,
        _window: &mut Window,
        _cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let name = self.columns.get(col_ix).cloned().unwrap_or_default();
        let is_num = self.numeric.get(col_ix).copied().unwrap_or(false);
        div()
            .w_full()
            .px_2()
            .truncate()
            .when(is_num, |el| el.text_right())
            .child(name)
    }

    fn perform_sort(
        &mut self,
        col_ix: usize,
        sort: ColumnSort,
        _window: &mut Window,
        _cx: &mut Context<TableState<Self>>,
    ) {
        if !self.is_fully_loaded() {
            return;
        }
        self.selection.clear();
        self.copy_flash = None;
        if matches!(sort, ColumnSort::Default) {
            self.order = None;
            return;
        }
        let mut order: Vec<usize> = (0..self.rows.len()).collect();
        let numeric = self.numeric.get(col_ix).copied().unwrap_or(false);
        let desc = matches!(sort, ColumnSort::Descending);
        let rows = &self.rows;
        let value = |row_ix: usize| -> &str {
            rows.get(row_ix)
                .and_then(|r| r.get(col_ix))
                .map(String::as_str)
                .unwrap_or("")
        };
        order.sort_by(|&a, &b| {
            let va = value(a);
            let vb = value(b);
            let ma = va.is_empty() || va == ".";
            let mb = vb.is_empty() || vb == ".";
            let ord = match (ma, mb) {
                (true, true) => std::cmp::Ordering::Equal,
                (true, false) => std::cmp::Ordering::Greater,
                (false, true) => std::cmp::Ordering::Less,
                (false, false) => {
                    if numeric {
                        match (va.parse::<f64>(), vb.parse::<f64>()) {
                            (Ok(x), Ok(y)) => {
                                x.partial_cmp(&y).unwrap_or(std::cmp::Ordering::Equal)
                            }
                            _ => va.cmp(vb),
                        }
                    } else {
                        va.cmp(vb)
                    }
                }
            };
            if desc {
                ord.reverse()
            } else {
                ord
            }
        });
        self.order = Some(order);
    }

    fn render_tr(
        &mut self,
        row_ix: usize,
        window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> Stateful<Div> {
        if let Some(flash) = &self.copy_flash {
            let now = cx.background_executor().now();
            if flash.is_finished(now) {
                self.copy_flash = None;
            } else if !self.copy_flash_scheduled {
                self.copy_flash_scheduled = true;
                let table = cx.entity().downgrade();
                window.on_next_frame(move |_, cx| {
                    if let Some(table) = table.upgrade() {
                        table.update(cx, |state, cx| {
                            state.delegate_mut().copy_flash_scheduled = false;
                            cx.notify();
                        });
                    }
                });
            }
        }
        div()
            .id(("row", row_ix))
            .relative()
            .border_b_0()
            .when(row_ix % 2 != 0, |el| el.bg(hsla(ROW_ALT)))
            .child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .h(px(1.))
                    .bg(hsla(BORDER)),
            )
    }

    fn render_td(
        &mut self,
        row_ix: usize,
        col_ix: usize,
        _window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let cell_opt = self.cell_value(row_ix, col_ix);
        let is_unloaded = cell_opt.is_none();
        // 仅限制单元格绘制，提示、选择与复制仍使用完整正文。
        let value = cell_opt.unwrap_or("…");
        let text = if value.len() > 1024 {
            format!("{}…", &value[..value.floor_char_boundary(1024)])
        } else { value.to_owned() };
        let is_num = self.numeric.get(col_ix).copied().unwrap_or(false);
        let edges = self
            .selection
            .cell_edges(row_ix, col_ix, self.total_rows(), self.columns.len());
        let flash_intensity =
            self.copy_flash_intensity(row_ix, col_ix, cx.background_executor().now());
        let cell_bg: Option<Hsla> = if edges.selected {
            let base = dataset_cell_selected_bg();
            Some(if flash_intensity > 0.0 {
                base.blend(dataset_copy_flash_overlay(flash_intensity))
            } else {
                base
            })
        } else if flash_intensity > 0.0 {
            Some(dataset_copy_flash_overlay(flash_intensity))
        } else {
            None
        };
        let mono = cx.theme().mono_font_family.clone();

        div()
            .id(("ds-cell", (row_ix as u64) << 20 | (col_ix as u64)))
            .test_support()
            .relative()
            .size_full()
            .px_2()
            .flex()
            .items_center()
            .when(is_num, |el| el.justify_end())
            .font_family(mono)
            .text_size(px(13.))
            .text_color(hsla(if is_unloaded { MUTED_DIM } else { FG }))
            .when_some(cell_bg, |el, bg| el.bg(bg))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |table, e: &MouseDownEvent, window, cx| {
                    table.focus_handle(cx).focus(window, cx);
                    let mods = e.modifiers;
                    table.delegate_mut().selection.mouse_down(
                        row_ix,
                        col_ix,
                        mods.shift,
                        mods.control || mods.platform,
                    );
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(move |table, e: &MouseMoveEvent, _window, cx| {
                if e.pressed_button == Some(MouseButton::Left)
                    && table.delegate_mut().selection.drag_to(row_ix, col_ix)
                {
                    cx.notify();
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |table, _e: &MouseDownEvent, window, cx| {
                    table.focus_handle(cx).focus(window, cx);
                    let d = table.delegate_mut();
                    d.right_clicked_cell = Some(crate::dataset_grid::CellCoord {
                        row: row_ix,
                        col: col_ix,
                    });
                    d.selection.right_click(row_ix, col_ix);
                    cx.notify();
                }),
            )
            .child(div().truncate().child(text))
            .when(!edges.selected, |el| {
                el.child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .right_0()
                        .w(px(1.))
                        .bg(hsla(BORDER)),
                )
            })
            .when(edges.top, |el| {
                el.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .h(px(2.))
                        .bg(hsla(ACCENT)),
                )
            })
            .when(edges.bottom, |el| {
                el.child(
                    div()
                        .absolute()
                        .bottom_0()
                        .left_0()
                        .right_0()
                        .h(px(2.))
                        .bg(hsla(ACCENT)),
                )
            })
            .when(edges.left, |el| {
                el.child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left_0()
                        .w(px(2.))
                        .bg(hsla(ACCENT)),
                )
            })
            .when(edges.right, |el| {
                el.child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .right_0()
                        .w(px(2.))
                        .bg(hsla(ACCENT)),
                )
            })
            .when(edges.corner_tl, |el| {
                el.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .w(px(2.))
                        .h(px(2.))
                        .bg(hsla(ACCENT)),
                )
            })
            .when(edges.corner_tr, |el| {
                el.child(
                    div()
                        .absolute()
                        .top_0()
                        .right_0()
                        .w(px(2.))
                        .h(px(2.))
                        .bg(hsla(ACCENT)),
                )
            })
            .when(edges.corner_bl, |el| {
                el.child(
                    div()
                        .absolute()
                        .bottom_0()
                        .left_0()
                        .w(px(2.))
                        .h(px(2.))
                        .bg(hsla(ACCENT)),
                )
            })
            .when(edges.corner_br, |el| {
                el.child(
                    div()
                        .absolute()
                        .bottom_0()
                        .right_0()
                        .w(px(2.))
                        .h(px(2.))
                        .bg(hsla(ACCENT)),
                )
            })
    }

    fn visible_rows_changed(
        &mut self,
        visible_range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) {
        self.pages.set_visible_range(visible_range);
        if self.page_ctx.is_none() || self.pages.missing_pages_for_visible(self.rows.len()).is_empty()
        {
            return;
        }
        let executor = cx.background_executor().clone();
        self.page_fetch_task = cx.spawn_in(window, async move |table, cx| {
            executor.timer(std::time::Duration::from_millis(50)).await;
            let _ = table.update(cx, |state, cx| {
                state.delegate_mut().dispatch_needed_pages(true);
                cx.notify();
            });
        });
    }

    fn context_menu(
        &mut self,
        row_ix: usize,
        menu: PopupMenu,
        _window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> PopupMenu {
        let col_ix = self
            .right_clicked_cell
            .map(|c| c.col)
            .or_else(|| self.selection.lead().map(|c| c.col))
            .unwrap_or(0);
        let has_sel = !self.selection.is_empty();
        let table = cx.entity().downgrade();
        self.right_clicked_cell = Some(crate::dataset_grid::CellCoord { row: row_ix, col: col_ix });
        let table_sel_row = table.clone();
        let table_sel_col = table;
        menu.menu_with_disabled("复制", Box::new(DatasetCopy), !has_sel)
            .menu_with_disabled("复制（含列名）", Box::new(DatasetCopyWithHeaders), !has_sel)
            .menu("复制整行", Box::new(DatasetCopyRow))
            .menu("复制整列", Box::new(DatasetCopyCol))
            .separator()
            .item(PopupMenuItem::new("选中整行").on_click(move |_, _, cx| {
                if let Some(table) = table_sel_row.upgrade() {
                    table.update(cx, |state, cx| {
                        let cols = state.delegate().columns.len();
                        state.delegate_mut().selection.select_row(row_ix, cols);
                        cx.notify();
                    });
                }
            }))
            .item(PopupMenuItem::new("选中整列").on_click(move |_, _, cx| {
                if let Some(table) = table_sel_col.upgrade() {
                    table.update(cx, |state, cx| {
                        let rows = state.delegate().total_rows();
                        state.delegate_mut().selection.select_col(col_ix, rows);
                        cx.notify();
                    });
                }
            }))
            .menu("全选", Box::new(input::SelectAll))
            .menu_with_disabled("清除选择", Box::new(gpui_kit::base::actions::Cancel), !has_sel)
            .separator()
            .menu("单列快速统计…", Box::new(DatasetColumnStats))
    }

    fn cell_label(&self, row_ix: usize, col_ix: usize, _cx: &App) -> Option<SharedString> {
        self.cell_value(row_ix, col_ix)
            .map(|s| SharedString::from(s.to_string()))
    }

    fn cell_text(&self, row_ix: usize, col_ix: usize, _cx: &App) -> String {
        self.cell_value(row_ix, col_ix).unwrap_or("").to_string()
    }
}

pub(super) enum DatasetCopyTarget { Selection, WithHeaders, Row, Column }

pub(super) fn copy_dataset_table_selection(
    table: &Entity<TableState<DatasetTable>>,
    app: &WeakEntity<IdeApp>,
    mode: DatasetCopyTarget,
    cx: &mut App,
) {
    let d = table.read(cx).delegate();
    let include_headers = matches!(mode, DatasetCopyTarget::WithHeaders);
    let target = match mode {
        DatasetCopyTarget::Row => d.right_clicked_cell.and_then(|cell| {
            crate::dataset_grid::CellSelection::from_row(cell.row, d.columns.len())
        }),
        DatasetCopyTarget::Column => d.right_clicked_cell.and_then(|cell| {
            crate::dataset_grid::CellSelection::from_col(cell.col, d.total_rows())
        }),
        _ => Some(d.selection.clone()),
    };
    let Some(target) = target else { return };
    let copied = d.copy_selection(&target, include_headers);
    let Some(res) = copied else {
        return;
    };
    if !res.truncated && res.skipped_unloaded == 0 && res.copied_cells > 0 {
        cx.write_to_clipboard(ClipboardItem::new_string(res.text));
        table.update(cx, |state, cx| {
            state.delegate_mut().trigger_copy_flash(target, cx);
            cx.notify();
        });
    }
    let msg = if res.truncated {
        "未复制：选区超过 500,000 个单元格或 32 MiB，请缩小范围".into()
    } else if res.skipped_unloaded > 0 {
        format!("未复制：{} 个单元格尚未加载，请滚动加载或缩小范围", res.skipped_unloaded)
    } else if res.copied_cells == 1 && res.skipped_unloaded == 0 && !include_headers {
        "已复制 1 个单元格".to_string()
    } else {
        let mut s = format!(
            "已复制 {} 个单元格（{} 行 × {} 列）",
            res.copied_cells, res.copied_rows, res.copied_cols
        );
        if include_headers {
            s.push_str("，含列名");
        }
        s
    };
    let _ = app.update(cx, |this, cx| {
        this.status_detail = msg;
        cx.notify();
    });
}

pub(super) fn move_dataset_cell(
    table: &Entity<TableState<DatasetTable>>,
    d_row: isize,
    d_col: isize,
    extend: bool,
    cx: &mut App,
) {
    table.update(cx, |state, cx| {
        let (rows, cols) = {
            let d = state.delegate();
            (d.total_rows(), d.columns.len())
        };
        if let Some(target) = state
            .delegate_mut()
            .selection
            .move_lead(d_row, d_col, extend, rows, cols)
        {
            state.scroll_to_row(target.row, cx);
            state.scroll_to_col(target.col, cx);
            cx.notify();
        }
    });
}

pub(super) fn move_dataset_cell_to(
    table: &Entity<TableState<DatasetTable>>,
    row: usize,
    col: usize,
    extend: bool,
    cx: &mut App,
) {
    table.update(cx, |state, cx| {
        let (rows, cols) = {
            let d = state.delegate();
            (d.total_rows(), d.columns.len())
        };
        if let Some(target) = state
            .delegate_mut()
            .selection
            .move_to(row, col, extend, rows, cols)
        {
            state.scroll_to_row(target.row, cx);
            state.scroll_to_col(target.col, cx);
            cx.notify();
        }
    });
}

pub(super) fn wrap_dataset_table_element(
    el: Stateful<Div>,
    table: Entity<TableState<DatasetTable>>,
    app: WeakEntity<IdeApp>,
    child: impl IntoElement,
) -> Stateful<Div> {
    use gpui_kit::base::actions::{
        Cancel, ExtendSelectionDown, ExtendSelectionPageDown, ExtendSelectionPageUp,
        ExtendSelectionToFirst, ExtendSelectionToLast, ExtendSelectionUp, SelectDown, SelectFirst,
        SelectLast, SelectNextColumn, SelectPageDown, SelectPageUp, SelectPrevColumn, SelectUp,
    };

    let t_up = table.clone();
    let t_up_out = table.clone();
    let t_copy = table.clone();
    let a_copy = app.clone();
    let t_copy_hdr = table.clone();
    let a_copy_hdr = app.clone();
    let t_row = table.clone();
    let a_row = app.clone();
    let t_col = table.clone();
    let t_stats = table.clone();
    let a_stats = app.clone();
    let t_all = table.clone();
    let t_cancel = table.clone();
    let t_nav_up = table.clone();
    let t_nav_dn = table.clone();
    let t_nav_lt = table.clone();
    let t_nav_rt = table.clone();
    let t_nav_pgup = table.clone();
    let t_nav_pgdn = table.clone();
    let t_nav_home = table.clone();
    let t_nav_end = table.clone();
    let t_ext_up = table.clone();
    let t_ext_dn = table.clone();
    let t_ext_lt = table.clone();
    let t_ext_rt = table.clone();
    let t_ext_pgup = table.clone();
    let t_ext_pgdn = table.clone();
    let t_ext_home = table.clone();
    let t_ext_end = table;

    el.on_mouse_up(MouseButton::Left, move |_, _, cx| {
        t_up.update(cx, |state, _| state.delegate_mut().selection.stop_drag());
    })
    .on_mouse_up_out(MouseButton::Left, move |_, _, cx| {
        t_up_out.update(cx, |state, _| state.delegate_mut().selection.stop_drag());
    })
    .capture_action(move |_: &DatasetCopy, _, cx| {
        copy_dataset_table_selection(&t_copy, &a_copy, DatasetCopyTarget::Selection, cx);
        cx.stop_propagation();
    })
    .capture_action(move |_: &DatasetCopyWithHeaders, _, cx| {
        copy_dataset_table_selection(&t_copy_hdr, &a_copy_hdr, DatasetCopyTarget::WithHeaders, cx);
        cx.stop_propagation();
    })
    .capture_action(move |_: &DatasetCopyRow, _, cx| {
        copy_dataset_table_selection(&t_row, &a_row, DatasetCopyTarget::Row, cx);
        cx.stop_propagation();
    })
    .capture_action(move |_: &DatasetCopyCol, _, cx| {
        copy_dataset_table_selection(&t_col, &app, DatasetCopyTarget::Column, cx);
        cx.stop_propagation();
    })
    .capture_action(move |_: &DatasetColumnStats, _, cx| {
        let target_id = t_stats.entity_id();
        let ds_label = a_stats
            .upgrade()
            .and_then(|app| {
                app.read(cx)
                    .groups
                    .iter()
                    .flat_map(|g| &g.tabs)
                    .find_map(|t| match &t.content {
                        TabContent::Dataset { info, table, .. } if table.entity_id() == target_id => {
                            Some(format!("{}.{}", info.lib, info.name))
                        }
                        _ => None,
                    })
            })
            .unwrap_or_else(|| "数据集".to_string());
        let stats = {
            let state = t_stats.read(cx);
            let d = state.delegate();
            let col_ix = d
                .right_clicked_cell
                .map(|c| c.col)
                .or_else(|| d.selection.lead().map(|c| c.col))
                .unwrap_or(0);
            d.collect_column_stats(ds_label, col_ix)
        };
        if let Some(stats) = stats
            && let Some(app) = a_stats.upgrade()
        {
            app.update(cx, |this, cx| this.open_column_stats_modal(stats, cx));
        }
        cx.stop_propagation();
    })
    .capture_action(move |_: &input::SelectAll, _, cx| {
        t_all.update(cx, |state, cx| {
            let (rows, cols) = {
                let d = state.delegate();
                (d.total_rows(), d.columns.len())
            };
            state.delegate_mut().selection.select_all(rows, cols);
            cx.notify();
        });
        cx.stop_propagation();
    })
    .capture_action(move |_: &Cancel, _, cx| {
        let had_selection = t_cancel.update(cx, |state, cx| {
            if state.delegate().selection.is_empty() {
                false
            } else {
                state.delegate_mut().selection.clear();
                cx.notify();
                true
            }
        });
        if had_selection {
            cx.stop_propagation();
        }
    })
    .capture_action(move |_: &SelectUp, _, cx| {
        move_dataset_cell(&t_nav_up, -1, 0, false, cx);
        cx.stop_propagation();
    })
    .capture_action(move |_: &SelectDown, _, cx| {
        move_dataset_cell(&t_nav_dn, 1, 0, false, cx);
        cx.stop_propagation();
    })
    .capture_action(move |_: &SelectPrevColumn, _, cx| {
        move_dataset_cell(&t_nav_lt, 0, -1, false, cx);
        cx.stop_propagation();
    })
    .capture_action(move |_: &SelectNextColumn, _, cx| {
        move_dataset_cell(&t_nav_rt, 0, 1, false, cx);
        cx.stop_propagation();
    })
    .capture_action(move |_: &SelectPageUp, _, cx| {
        move_dataset_cell(&t_nav_pgup, -20, 0, false, cx);
        cx.stop_propagation();
    })
    .capture_action(move |_: &SelectPageDown, _, cx| {
        move_dataset_cell(&t_nav_pgdn, 20, 0, false, cx);
        cx.stop_propagation();
    })
    .capture_action(move |_: &SelectFirst, _, cx| {
        let col = t_nav_home
            .read(cx)
            .delegate()
            .selection
            .lead()
            .map_or(0, |c| c.col);
        move_dataset_cell_to(&t_nav_home, 0, col, false, cx);
        cx.stop_propagation();
    })
    .capture_action(move |_: &SelectLast, _, cx| {
        let (last_row, col) = {
            let d = t_nav_end.read(cx).delegate();
            (
                d.total_rows().saturating_sub(1),
                d.selection.lead().map_or(0, |c| c.col),
            )
        };
        move_dataset_cell_to(&t_nav_end, last_row, col, false, cx);
        cx.stop_propagation();
    })
    .capture_action(move |_: &ExtendSelectionUp, _, cx| {
        move_dataset_cell(&t_ext_up, -1, 0, true, cx);
        cx.stop_propagation();
    })
    .capture_action(move |_: &ExtendSelectionDown, _, cx| {
        move_dataset_cell(&t_ext_dn, 1, 0, true, cx);
        cx.stop_propagation();
    })
    .capture_action(move |_: &DatasetExtendLeft, _, cx| {
        move_dataset_cell(&t_ext_lt, 0, -1, true, cx);
        cx.stop_propagation();
    })
    .capture_action(move |_: &DatasetExtendRight, _, cx| {
        move_dataset_cell(&t_ext_rt, 0, 1, true, cx);
        cx.stop_propagation();
    })
    .capture_action(move |_: &ExtendSelectionPageUp, _, cx| {
        move_dataset_cell(&t_ext_pgup, -20, 0, true, cx);
        cx.stop_propagation();
    })
    .capture_action(move |_: &ExtendSelectionPageDown, _, cx| {
        move_dataset_cell(&t_ext_pgdn, 20, 0, true, cx);
        cx.stop_propagation();
    })
    .capture_action(move |_: &ExtendSelectionToFirst, _, cx| {
        let col = t_ext_home
            .read(cx)
            .delegate()
            .selection
            .lead()
            .map_or(0, |c| c.col);
        move_dataset_cell_to(&t_ext_home, 0, col, true, cx);
        cx.stop_propagation();
    })
    .capture_action(move |_: &ExtendSelectionToLast, _, cx| {
        let (last_row, col) = {
            let d = t_ext_end.read(cx).delegate();
            (
                d.total_rows().saturating_sub(1),
                d.selection.lead().map_or(0, |c| c.col),
            )
        };
        move_dataset_cell_to(&t_ext_end, last_row, col, true, cx);
        cx.stop_propagation();
    })
    .child(child)
}


pub(super) struct DatasetPropertiesView {
    pub(super) app: WeakEntity<IdeApp>,
    pub(super) datasets: Vec<DatasetInfo>,
    pub(super) selected_index: usize,
    pub(super) summary_table: Entity<TableState<DatasetTable>>,
    pub(super) search_input: Entity<InputState>,
    pub(super) catalog: Arc<std::sync::RwLock<crate::annotations::DatasetCatalog>>,
    pub(super) loading_requested: HashSet<(String, String)>,
    pub(super) column_errors: HashMap<(String, String), String>,
    pub(super) copy_hint: Option<String>,
    pub(super) _search_sub: Subscription,
}

impl DatasetPropertiesView {
    pub(super) fn new(
        app: WeakEntity<IdeApp>,
        datasets: Vec<DatasetInfo>,
        summary_table: Entity<TableState<DatasetTable>>,
        catalog: Arc<std::sync::RwLock<crate::annotations::DatasetCatalog>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search_input = cx.new(|cx| InputState::new(window, cx).placeholder("搜索列名、类型或格式…"));
        let _search_sub = cx.subscribe_in(&search_input, window, |this, _, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change) {
                this.copy_hint = None;
                cx.notify();
            }
        });
        Self {
            app,
            datasets,
            selected_index: 0,
            summary_table,
            search_input,
            catalog,
            loading_requested: HashSet::new(),
            column_errors: HashMap::new(),
            copy_hint: None,
            _search_sub,
        }
    }

    pub(super) fn on_columns_loaded(
        &mut self,
        lib: &str,
        name: &str,
        error: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let key = (lib.to_ascii_uppercase(), name.to_ascii_uppercase());
        self.loading_requested.remove(&key);
        if let Some(err) = error {
            self.column_errors.insert(key, err);
        } else {
            self.column_errors.remove(&key);
        }
        cx.notify();
    }

    pub(super) fn request_columns(&mut self, lib: String, name: String, cx: &mut Context<Self>) {
        let key = (lib.to_ascii_uppercase(), name.to_ascii_uppercase());
        self.column_errors.remove(&key);
        let Some(app) = self.app.upgrade() else { return };
        let sent = app.update(cx, |app, cx| app.request_dataset_columns(&lib, &name, cx));
        if sent {
            self.loading_requested.insert(key);
        } else {
            self.column_errors.insert(key, "无法向 SAS 引擎发送加载列结构请求".into());
        }
        cx.notify();
    }
}

impl Render for DatasetPropertiesView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let count = self.datasets.len();
        let summary_h = px(54. + 30. * count as f32).min(window.viewport_size().height * 0.30);
        let selected = self.datasets.get(self.selected_index).or_else(|| self.datasets.first());
        let mono = cx.theme().mono_font_family.clone();

        let vars_section: AnyElement = if let Some(ds) = selected {
            let key = (ds.lib.to_ascii_uppercase(), ds.name.to_ascii_uppercase());
            let is_loading = self.loading_requested.contains(&key);
            let error = self.column_errors.get(&key).cloned();
            let cached_cols: Option<Vec<crate::annotations::ColumnMeta>> = self
                .catalog
                .read()
                .ok()
                .and_then(|cat| cat.columns_for(&ds.lib, &ds.name).map(|s| s.to_vec()));
            let query = self.search_input.read(cx).value().to_string();

            let selector = (self.datasets.len() > 1).then(|| {
                h_flex()
                    .flex_wrap()
                    .gap_1()
                    .children(self.datasets.iter().enumerate().map(|(idx, item)| {
                        let active = idx == self.selected_index;
                        Button::new(("dataset-vars-tab", idx))
                            .xsmall()
                            .compact()
                            .ghost()
                            .selected(active)
                            .label(format!("{}.{}", item.lib, item.name))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.selected_index = idx;
                                this.copy_hint = None;
                                cx.notify();
                            }))
                    }))
            });

            let body: AnyElement = if let Some(cols) = cached_cols {
                let total = cols.len();
                let filtered = crate::batch_overview::filter_column_metas(&cols, &query);
                let matched = filtered.len();
                let copy_names = crate::batch_overview::format_column_names(&filtered);
                let copy_tsv = crate::batch_overview::format_column_structure_tsv(&filtered);
                let rows: Vec<AnyElement> = filtered
                    .into_iter()
                    .enumerate()
                    .map(|(ix, col)| {
                        h_flex()
                            .id(("dataset-var-row", ix))
                            .w_full()
                            .h(px(26.))
                            .px(px(8.))
                            .gap_2()
                            .items_center()
                            .text_size(px(12.))
                            .border_b_1()
                            .border_color(hsla(BORDER).opacity(0.45))
                            .when(ix % 2 == 1, |r| r.bg(hsla(ROW_ALT)))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .font_family(mono.clone())
                                    .text_color(hsla(FG_BRIGHT))
                                    .child(col.name.clone()),
                            )
                            .child(
                                div()
                                    .w(px(64.))
                                    .flex_none()
                                    .text_color(hsla(if col.is_char { INFO_FG } else { SUCCESS_FG }))
                                    .child(if col.is_char { "字符" } else { "数值" }),
                            )
                            .child(
                                div()
                                    .w(px(64.))
                                    .flex_none()
                                    .text_right()
                                    .font_family(mono.clone())
                                    .text_color(hsla(FG))
                                    .child(col.length.to_string()),
                            )
                            .child(
                                div()
                                    .w(px(120.))
                                    .flex_none()
                                    .truncate()
                                    .font_family(mono.clone())
                                    .text_color(hsla(MUTED))
                                    .child(col.format.clone()),
                            )
                            .into_any_element()
                    })
                    .collect();
                let copy_hint = self.copy_hint.clone();
                v_flex()
                    .w_full()
                    .gap_2()
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .id("dataset-vars-search")
                                    .test_support()
                                    .flex_1()
                                    .min_w_0()
                                    .child(Input::new(&self.search_input).small().w_full()),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(px(11.5))
                                    .text_color(hsla(MUTED))
                                    .child(format!("已显示 {matched} / 共 {total} 列")),
                            )
                            .child(
                                Button::new("dataset-vars-copy")
                                    .xsmall()
                                    .compact()
                                    .ghost()
                                    .label("复制变量名")
                                    .disabled(matched == 0)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(copy_names.clone()));
                                        this.copy_hint = Some(format!("已复制 {matched} 个变量名"));
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("dataset-vars-copy-tsv")
                                    .xsmall()
                                    .compact()
                                    .ghost()
                                    .label("复制结构")
                                    .disabled(matched == 0)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(copy_tsv.clone()));
                                        this.copy_hint = Some(format!("已复制 {matched} 列结构"));
                                        cx.notify();
                                    })),
                            ),
                    )
                    .when_some(copy_hint, |el, hint| {
                        el.child(
                            div()
                                .text_size(px(11.5))
                                .text_color(hsla(SUCCESS_FG))
                                .child(hint),
                        )
                    })
                    .child(
                        v_flex()
                            .w_full()
                            .border_1()
                            .border_color(hsla(BORDER))
                            .rounded(px(4.))
                            .overflow_hidden()
                            .child(
                                h_flex()
                                    .w_full()
                                    .h(px(26.))
                                    .px(px(8.))
                                    .gap_2()
                                    .items_center()
                                    .bg(hsla(SURFACE))
                                    .border_b_1()
                                    .border_color(hsla(BORDER))
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(hsla(MUTED))
                                    .child(div().flex_1().min_w_0().child("列名"))
                                    .child(div().w(px(64.)).flex_none().child("类型"))
                                    .child(div().w(px(64.)).flex_none().text_right().child("长度"))
                                    .child(div().w(px(120.)).flex_none().child("格式")),
                            )
                            .child(
                                div()
                                    .id("dataset-vars-list")
                                    .test_support()
                                    .w_full()
                                    .max_h(px(220.))
                                    .overflow_y_scroll()
                                    .children(if rows.is_empty() {
                                        vec![
                                            div()
                                                .px(px(10.))
                                                .py(px(14.))
                                                .text_size(px(12.))
                                                .text_color(hsla(MUTED))
                                                .child("无匹配变量")
                                                .into_any_element(),
                                        ]
                                    } else {
                                        rows
                                    }),
                            ),
                    )
                    .into_any_element()
            } else {
                let lib = ds.lib.clone();
                let name = ds.name.clone();
                v_flex()
                    .w_full()
                    .p_3()
                    .gap_2()
                    .border_1()
                    .border_color(hsla(BORDER))
                    .rounded(px(4.))
                    .bg(hsla(ROW_ALT))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(hsla(MUTED))
                            .child("当前会话尚未缓存该表变量结构（无需加载数据行）。"),
                    )
                    .when_some(error, |el, err| {
                        el.child(
                            div()
                                .text_size(px(12.))
                                .text_color(hsla(ERROR_FG))
                                .child(err),
                        )
                    })
                    .child(
                        h_flex().child(
                            Button::new("dataset-vars-load")
                                .xsmall()
                                .compact()
                                .primary()
                                .label(if is_loading { "加载中…" } else { "加载变量结构" })
                                .disabled(is_loading)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.request_columns(lib.clone(), name.clone(), cx);
                                })),
                        ),
                    )
                    .into_any_element()
            };

            v_flex()
                .w_full()
                .gap_2()
                .pt_2()
                .border_t_1()
                .border_color(hsla(BORDER))
                .child(
                    h_flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(hsla(FG_BRIGHT))
                                .child(format!("变量结构 · {}.{}", ds.lib, ds.name)),
                        ),
                )
                .children(selector)
                .child(body)
                .into_any_element()
        } else {
            div().into_any_element()
        };

        v_flex()
            .w_full()
            .gap_2()
            .child(
                wrap_dataset_table_element(
                    div().id("dataset-properties").w_full().h(summary_h),
                    self.summary_table.clone(),
                    self.app.clone(),
                    DataTable::new(&self.summary_table)
                        .small()
                        .stripe(false)
                        .scroll_bounce(false)
                        .scrollbar_visible(true, true),
                )
                .test_support(),
            )
            .child(vars_section)
    }
}


