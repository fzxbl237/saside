//! 复刻自 SasDataDiff 的控件：分段器（Segmented Control）与 Combobox。

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::input::{self, Input, InputState};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::base::ElementExt as _;
use gpui_kit::component::{Icon, Sizable as _, Theme, ThemeMode, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

pub const ICON_CHEVRON_DOWN: &[u8] = include_bytes!("../assets/icons/chevron-down.svg");
pub const ICON_CLOSE: &[u8] = include_bytes!("../assets/icons/close.svg");
pub const ICON_DATABASE: &[u8] = include_bytes!("../assets/icons/database.svg");
pub const ICON_TABLE: &[u8] = include_bytes!("../assets/icons/table.svg");
pub const ICON_LIBRARY: &[u8] = include_bytes!("../assets/icons/library.svg");

const ICON_CHECK: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><path d="M20 6 9 17l-5-5"/></svg>"#;
pub const ICON_COLUMNS: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><rect width="18" height="18" x="3" y="3" rx="2"/><path d="M9 3v18"/></svg>"#;
pub const ICON_KEY: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><circle cx="7.5" cy="15.5" r="5.5"/><path d="m21 2-9.6 9.6"/><path d="m15.5 7.5 3 3L22 7l-3-3"/></svg>"#;
pub const ICON_SWAP: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><path d="M8 3 4 7l4 4"/><path d="M4 7h16"/><path d="m16 21 4-4-4-4"/><path d="M20 17H4"/></svg>"#;
pub const ICON_CHEVRON_UP: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m18 15-6-6-6 6"/></svg>"#;
pub const ICON_CHEVRON_DOWN_SMALL: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m6 9 6 6 6-6"/></svg>"#;
pub const ICON_DIFF: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><circle cx="5" cy="6" r="3"/><path d="M12 6h5a2 2 0 0 1 2 2v7"/><path d="m15 9-3-3 3-3"/><circle cx="19" cy="18" r="3"/><path d="M12 18H7a2 2 0 0 1-2-2V9"/><path d="m9 15 3 3-3 3"/></svg>"#;

pub fn svg_icon(data: &'static [u8], size: f32, color: Hsla) -> Icon {
    Icon::default().data(data).with_size(px(size)).text_color(color)
}

// ---------- 分段器（复刻 SasDataDiff segmented_control） ----------

pub const SEGMENTED_SPRING: SpringConfig = SpringConfig::new(400.0, 36.0, 1.0);
pub const SEGMENTED_PAD: f32 = 2.0;
pub const SEGMENTED_GAP: f32 = 2.0;
pub const SEGMENTED_ITEM_H: f32 = 22.0;

type ClickCb = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

pub struct SegmentedItem {
    pub id: &'static str,
    pub label: SharedString,
    pub icon: Option<&'static [u8]>,
    pub width: f32,
    pub on_click: ClickCb,
}

pub fn segmented_thumb_rect(widths: &[f32], pad: f32, gap: f32, pos: f32) -> (f32, f32) {
    if widths.is_empty() {
        return (pad, 0.0);
    }
    let last = widths.len() - 1;
    let clamped = pos.clamp(0.0, last as f32);
    let lo = (clamped.floor() as usize).min(last);
    let hi = (lo + 1).min(last);
    let t = clamped - lo as f32;
    let x_lo = pad + widths[..lo].iter().map(|w| w + gap).sum::<f32>();
    let x_hi = if hi == lo { x_lo } else { x_lo + widths[lo] + gap };
    (
        x_lo + (x_hi - x_lo) * t,
        widths[lo] + (widths[hi] - widths[lo]) * t,
    )
}

pub fn segmented_control(
    thumb_id: &'static str,
    items: Vec<SegmentedItem>,
    active_index: usize,
    theme: &Theme,
) -> Div {
    let colors = &theme.colors;
    let is_dark = theme.mode == ThemeMode::Dark;
    let widths: Vec<f32> = items.iter().map(|item| item.width).collect();
    let clamped_active = active_index.min(items.len().saturating_sub(1));
    let (track_bg, track_border, thumb_bg, thumb_border) = if is_dark {
        (
            colors.background,
            colors.border.opacity(0.9),
            colors.accent,
            colors.foreground.opacity(0.14),
        )
    } else {
        (
            colors.muted,
            colors.border.opacity(0.65),
            colors.background,
            colors.border.opacity(0.6),
        )
    };
    let thumb = div()
        .absolute()
        .top(px(SEGMENTED_PAD))
        .h(px(SEGMENTED_ITEM_H))
        .rounded(px(6.))
        .bg(thumb_bg)
        .border_1()
        .border_color(thumb_border)
        .shadow_sm()
        .with_spring(
            thumb_id,
            SpringAnimation::new(SEGMENTED_SPRING)
                .to(clamped_active as f32)
                .with_epsilon(0.0005),
            move |el, pos| {
                let (x, w) = segmented_thumb_rect(&widths, SEGMENTED_PAD, SEGMENTED_GAP, pos);
                el.left(px(x)).w(px(w))
            },
        );
    div()
        .relative()
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(SEGMENTED_GAP))
        .p(px(SEGMENTED_PAD))
        .rounded(px(8.))
        .bg(track_bg)
        .border_1()
        .border_color(track_border)
        .child(thumb)
        .children(items.into_iter().enumerate().map(|(ix, item)| {
            let active = ix == clamped_active;
            let text_color = if active {
                colors.foreground
            } else {
                colors.muted_foreground
            };
            let hover_fg = colors.foreground;
            div()
                .id(item.id)
                .test_support()
                .relative()
                .flex()
                .items_center()
                .justify_center()
                .gap(px(4.))
                .w(px(item.width))
                .h(px(SEGMENTED_ITEM_H))
                .rounded(px(6.))
                .cursor_pointer()
                .text_size(px(12.))
                .text_color(text_color)
                .when(active, |el| el.font_weight(FontWeight::MEDIUM))
                .when(!active, |el| el.hover(move |s| s.text_color(hover_fg)))
                .when_some(item.icon, |el, icon| {
                    el.child(svg_icon(icon, 12., text_color))
                })
                .child(div().whitespace_nowrap().child(item.label))
                .on_click(move |ev, window, cx| (item.on_click)(ev, window, cx))
        }))
}

// ---------- Combobox（复刻 gpuicn Select 的 Combobox 触发器与下拉列表） ----------

pub struct Combobox {
    id: &'static str,
    value: Option<SharedString>,
    placeholder: SharedString,
    open: bool,
    disabled: bool,
    loading: bool,
    width: Option<f32>,
    leading_icon: Option<&'static [u8]>,
    bounds: Rc<Cell<Bounds<Pixels>>>,
    search: Option<Entity<InputState>>,
    on_open: Option<ClickCb>,
    on_close: Option<ClickCb>,
    on_clear: Option<ClickCb>,
    on_nav_up: Option<Box<dyn Fn(&mut Window, &mut App) + 'static>>,
    on_nav_down: Option<Box<dyn Fn(&mut Window, &mut App) + 'static>>,
    on_escape: Option<Box<dyn Fn(&mut Window, &mut App) + 'static>>,
}

impl Combobox {
    pub fn new(id: &'static str, bounds: Rc<Cell<Bounds<Pixels>>>) -> Self {
        Self {
            id,
            value: None,
            placeholder: "请选择".into(),
            open: false,
            disabled: false,
            loading: false,
            width: None,
            leading_icon: None,
            bounds,
            search: None,
            on_open: None,
            on_close: None,
            on_clear: None,
            on_nav_up: None,
            on_nav_down: None,
            on_escape: None,
        }
    }

    pub fn value(mut self, value: impl Into<SharedString>) -> Self {
        self.value = Some(value.into());
        self
    }

    pub fn placeholder(mut self, placeholder: impl Into<SharedString>) -> Self {
        self.placeholder = placeholder.into();
        self
    }

    pub fn open(mut self, open: bool) -> Self {
        self.open = open;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn loading(mut self, loading: bool) -> Self {
        self.loading = loading;
        self
    }

    pub fn width(mut self, width: f32) -> Self {
        self.width = Some(width);
        self
    }

    pub fn leading_icon(mut self, icon: &'static [u8]) -> Self {
        self.leading_icon = Some(icon);
        self
    }

    pub fn search(mut self, input: Entity<InputState>) -> Self {
        self.search = Some(input);
        self
    }

    pub fn on_open(mut self, cb: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_open = Some(Box::new(cb));
        self
    }

    pub fn on_close(mut self, cb: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_close = Some(Box::new(cb));
        self
    }

    pub fn on_clear(mut self, cb: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_clear = Some(Box::new(cb));
        self
    }

    pub fn on_nav_up(mut self, cb: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_nav_up = Some(Box::new(cb));
        self
    }

    pub fn on_nav_down(mut self, cb: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_nav_down = Some(Box::new(cb));
        self
    }

    pub fn on_escape(mut self, cb: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_escape = Some(Box::new(cb));
        self
    }

    pub fn render(self, theme: &Theme) -> impl IntoElement + use<> {
        let colors = &theme.colors;
        let id = self.id;
        let open = self.open;
        let disabled = self.disabled;
        let loading = self.loading;
        let leading_icon = self.leading_icon;
        let bounds = self.bounds;
        let search = self.search;
        let on_open = self.on_open;
        let on_close = self.on_close;
        let on_clear = self.on_clear;
        let on_nav_up = self.on_nav_up;
        let on_nav_down = self.on_nav_down;
        let on_escape = self.on_escape;
        let has_value = self.value.is_some();
        let display = self.value.unwrap_or(self.placeholder);

        let mut trigger = div()
            .id(id)
            .test_support()
            .relative()
            .flex()
            .items_center()
            .h(px(28.))
            .rounded(px(6.))
            .border_1()
            .border_color(if open { colors.ring } else { colors.input })
            .bg(colors.background)
            .when_some(self.width, |el, w| el.w(px(w)))
            .when(disabled, |el| el.opacity(0.5))
            .when(!disabled, |el| el.cursor_pointer())
            .on_prepaint(move |b, _, _| bounds.set(b));

        if !open {
            let on_open = on_open.map(Rc::<dyn Fn(&ClickEvent, &mut Window, &mut App)>::from);
            trigger = trigger.px(px(8.));
            if !disabled {
                trigger = trigger.on_click(move |ev, window, cx| {
                    cx.stop_propagation();
                    if let Some(cb) = &on_open {
                        cb(ev, window, cx);
                    }
                });
            }
            trigger = trigger
                .child(
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .items_center()
                        .gap(px(6.))
                        .when_some(leading_icon, |el, icon| {
                            el.child(svg_icon(icon, 13., colors.muted_foreground))
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(12.))
                                .truncate()
                                .text_color(if has_value {
                                    colors.foreground
                                } else {
                                    colors.muted_foreground
                                })
                                .child(display),
                        )
                        .when(loading, |el| el.child(Spinner::new().small()))
                        .child(svg_icon(ICON_CHEVRON_DOWN, 12., colors.muted_foreground)),
                );
        } else {
            let has_input = search.is_some();
            let input_el = search.map(|entity| {
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Input::new(&entity).xsmall().appearance(false).w_full().h_full())
            });
            let clear_el = on_clear.map(|cb| {
                let cb = Rc::<dyn Fn(&ClickEvent, &mut Window, &mut App)>::from(cb);
                div()
                    .id((id, usize::MAX))
                    .test_support()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(18.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .hover(|s| s.bg(colors.accent))
                    .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                    .on_click(move |ev, window, cx| {
                        cx.stop_propagation();
                        cb(ev, window, cx);
                    })
                    .child(svg_icon(ICON_CLOSE, 11., colors.muted_foreground))
            });
            let close_cb = on_close.map(Rc::<dyn Fn(&ClickEvent, &mut Window, &mut App)>::from);
            let chevron_el = div()
                .id((id, usize::MAX - 1))
                .test_support()
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .size(px(20.))
                .rounded(px(4.))
                .cursor_pointer()
                .hover(|s| s.bg(colors.accent))
                .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                .on_click(move |ev, window, cx| {
                    cx.stop_propagation();
                    if let Some(cb) = &close_cb {
                        cb(ev, window, cx);
                    }
                })
                .child(svg_icon(ICON_CHEVRON_DOWN, 12., colors.muted_foreground));
            let display_el = div()
                .flex_1()
                .min_w_0()
                .text_size(px(12.))
                .truncate()
                .text_color(if has_value {
                    colors.foreground
                } else {
                    colors.muted_foreground
                })
                .child(display);
            trigger = trigger
                .pl(px(8.))
                .pr(px(4.))
                .gap(px(4.))
                .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                .child(
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .items_center()
                        .gap(px(4.))
                        .when_some(leading_icon, |el, icon| {
                            el.child(svg_icon(icon, 13., colors.muted_foreground))
                        })
                        .when(!has_input, |el| el.child(display_el))
                        .when_some(input_el, |el, input| el.child(input))
                        .when(loading, |el| el.child(Spinner::new().small()))
                        .children(clear_el)
                        .child(chevron_el),
                );
        }
        if let Some(cb) = on_nav_up {
            trigger = trigger.capture_action(move |_: &input::MoveUp, window, cx| cb(window, cx));
        }
        if let Some(cb) = on_nav_down {
            trigger = trigger.capture_action(move |_: &input::MoveDown, window, cx| cb(window, cx));
        }
        if let Some(cb) = on_escape {
            trigger = trigger.capture_action(move |_: &input::Escape, window, cx| cb(window, cx));
        }
        trigger
    }
}

pub struct ComboboxOption {
    pub label: SharedString,
    pub selected: bool,
    pub disabled: bool,
}

pub type ComboboxPick = Rc<dyn Fn(usize, &ClickEvent, &mut Window, &mut App)>;
pub type ComboboxHover = Rc<dyn Fn(usize, &mut Window, &mut App)>;
pub type ComboboxDismiss = Rc<dyn Fn(&MouseDownEvent, &mut Window, &mut App)>;

#[allow(clippy::too_many_arguments)]
pub fn combobox_popup(
    id: &'static str,
    trigger_bounds: Bounds<Pixels>,
    trigger_bounds_cell: Rc<Cell<Bounds<Pixels>>>,
    options: Vec<ComboboxOption>,
    highlighted: Option<usize>,
    loading: bool,
    empty_text: SharedString,
    loading_text: SharedString,
    multi: bool,
    on_hover: Option<ComboboxHover>,
    on_pick: ComboboxPick,
    on_dismiss: ComboboxDismiss,
    theme: &Theme,
) -> AnyElement {
    let colors = &theme.colors;
    let mut list = v_flex()
        .id((id, usize::MAX - 2))
        .w_full()
        .max_h(px(272.))
        .overflow_y_scroll()
        .gap(px(2.));
    if loading {
        list = list.child(
            h_flex()
                .flex_none()
                .p(px(10.))
                .gap(px(8.))
                .items_center()
                .child(Spinner::new().small())
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(colors.muted_foreground)
                        .child(loading_text),
                ),
        );
    } else if options.is_empty() {
        list = list.child(
            div()
                .flex_none()
                .p(px(10.))
                .text_size(px(12.))
                .text_color(colors.muted_foreground)
                .child(empty_text),
        );
    } else {
        for (ix, opt) in options.into_iter().enumerate() {
            let selected = opt.selected;
            let disabled = opt.disabled;
            let is_highlighted = highlighted == Some(ix);
            let mut row = h_flex()
                .id((id, ix))
                .test_support()
                .flex_none()
                .w_full()
                .h(px(28.))
                .px(px(8.))
                .gap(px(8.))
                .items_center()
                .rounded(px(5.))
                .cursor_pointer()
                .text_size(px(12.))
                .text_color(colors.foreground)
                .when(disabled, |s| s.opacity(0.5))
                .when(is_highlighted, |s| s.bg(colors.accent))
                .when(!is_highlighted && selected, |s| s.bg(colors.primary.opacity(0.12)))
                .when(!is_highlighted && !selected, |s| s.hover(|h| h.bg(colors.accent)))
                .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default());
            if let Some(hover) = &on_hover {
                let hover = hover.clone();
                row = row.on_hover(move |hovered, window, cx| {
                    if *hovered && !disabled {
                        hover(ix, window, cx);
                    }
                });
            }
            let pick = on_pick.clone();
            row = row.on_click(move |ev, window, cx| pick(ix, ev, window, cx));
            if multi {
                row = row.child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(14.))
                        .rounded(px(3.))
                        .border_1()
                        .border_color(if selected { colors.primary } else { colors.border })
                        .when(selected, |d| {
                            d.bg(colors.primary)
                                .child(svg_icon(ICON_CHECK, 10., colors.primary_foreground))
                        }),
                );
            }
            row = row.child(div().flex_1().min_w_0().truncate().child(opt.label));
            if !multi && selected {
                row = row.child(svg_icon(ICON_CHECK, 13., colors.primary));
            }
            list = list.child(row);
        }
    }

    let popup_w = trigger_bounds.size.width.max(px(220.));
    deferred(
        anchored()
            .position(point(
                trigger_bounds.left(),
                trigger_bounds.bottom() + px(4.),
            ))
            .snap_to_window_with_margin(px(8.))
            .child(
                v_flex()
                    .id((id, usize::MAX - 3))
                    .test_support()
                    .occlude()
                    .w(popup_w)
                    .p(px(4.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(colors.border)
                    .bg(colors.popover)
                    .text_color(colors.popover_foreground)
                    .shadow_lg()
                    .on_mouse_down_out(move |ev, window, cx| {
                        if trigger_bounds_cell.get().contains(&ev.position) {
                            return;
                        }
                        on_dismiss(ev, window, cx);
                    })
                    .child(list),
            ),
    )
    .with_priority(gpui_kit::base::layer_priority(gpui_kit::base::POPUP_PRIORITY))
    .into_any_element()
}
