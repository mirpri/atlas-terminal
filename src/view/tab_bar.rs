//! Top tab bar rendering: launch capsule, horizontal tab pills, settings pill, update badge, and window controls.

#![allow(unused_variables, unused_mut)]

use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::{
    ClickEvent, Context, Div, ElementId, FontWeight,
    MouseButton, MouseDownEvent, Rgba, Stateful, TextOverflow,
    div, px, relative, rgb, rgba,
};

use crate::config::ACTION_PALETTE;
use crate::icons;
use crate::motion::Motion;
use crate::theme::Theme;
use crate::ui::animation::{EASE_IN, EASE_OUT};
use crate::ui::overlay::{
    caption_spacer, set_hover_mark,
    HOVER_MARK_ABOUT_TAB, HOVER_MARK_CAPSULE_CHEVRON, HOVER_MARK_CAPSULE_PLUS, HOVER_MARK_WINDOW,
};
use super::AtlasView;

pub(crate) const TOP_BAR_HEIGHT: f32 = 40.0;
pub(super) const TAB_HEIGHT: f32 = TOP_BAR_HEIGHT - 6.0;
pub(super) const TAB_RADIUS: f32 = 8.0;
pub(super) const TAB_ICON_SIZE: f32 = 16.0;
pub(super) const TAB_CLOSE_SIZE: f32 = 18.0;
pub(super) const CHROME_BUTTON_SIZE: f32 = 28.0;
pub(super) const CHROME_BUTTON_GAP: f32 = 2.0;
const WINDOW_CONTROL_WIDTH: f32 = 44.0;
pub(super) const WINDOW_CONTROLS_WIDTH: f32 = 3.0 * WINDOW_CONTROL_WIDTH;
const LAUNCH_LEADING_SPACE: f32 = 10.0;
const LAUNCH_TRAILING_SPACE: f32 = 18.0;
const TITLE_BAR_DRAG_SPACE: f32 = 36.0;
const PROFILE_BUTTON_WIDTH: f32 = 22.0;
const TAB_SEPARATOR_WIDTH: f32 = 3.0;
const TAB_PADDING: f32 = 8.0;
const COMPACT_TAB_PADDING: f32 = 4.0;
const TAB_GAP: f32 = 6.0;
const TAB_MIN_WIDTH: f32 = TAB_ICON_SIZE + TAB_CLOSE_SIZE + 2.0 * COMPACT_TAB_PADDING + 2.0;
const ROOMY_TAB_WIDTH: f32 = 80.0;
const TAB_MAX_WIDTH: f32 = 180.0;
const BORDERLESS_TOP_BAR_TIMEOUT: Duration = Duration::from_millis(1000);
const BORDERLESS_TOP_BAR_SLIDE: Duration = Duration::from_millis(50);

fn top_bar_tab_width(window_width: f32, tab_count: usize) -> f32 {
    let chrome_width = LAUNCH_LEADING_SPACE + LAUNCH_TRAILING_SPACE + TITLE_BAR_DRAG_SPACE
        + CHROME_BUTTON_SIZE + CHROME_BUTTON_GAP + PROFILE_BUTTON_WIDTH + WINDOW_CONTROLS_WIDTH;
    let separator_width = tab_count.saturating_sub(1) as f32 * TAB_SEPARATOR_WIDTH;
    ((window_width - chrome_width - separator_width) / tab_count.max(1) as f32)
        .clamp(TAB_MIN_WIDTH, TAB_MAX_WIDTH)
}

struct TopBarTabContents {
    show_close: bool,
    padding: f32,
    title_gap: f32,
}

impl TopBarTabContents {
    fn new(width: f32, active: bool, hovered: bool, closing: bool) -> Self {
        let padding = if width >= ROOMY_TAB_WIDTH {
            TAB_PADDING
        } else {
            COMPACT_TAB_PADDING
        };
        let title_gap = (width - 2.0 * padding - TAB_ICON_SIZE - TAB_CLOSE_SIZE).clamp(0.0, TAB_GAP);
        Self {
            show_close: !closing && (active || hovered),
            padding,
            title_gap,
        }
    }
}

fn top_bar_tab_icon(icon: &'static str, color: Rgba) -> Div {
    div()
        .flex_none()
        .child(icons::icon(icon).size(px(TAB_ICON_SIZE)).text_color(color))
}

pub(super) fn chrome_button(id: ElementId, width: f32, theme: &Theme) -> Stateful<Div> {
    let hover = theme.card_hover;
    div()
        .id(id)
        .w(px(width))
        .h(px(CHROME_BUTTON_SIZE))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.0))
        .hover(move |style| style.bg(hover))
        .active(|style| style.opacity(0.75))
        .cursor_pointer()
}

pub(super) fn tab_label(label: impl IntoElement) -> Div {
    div()
        .flex_1()
        .min_w(px(0.0))
        .text_size(px(12.5))
        .font_weight(FontWeight::NORMAL)
        .overflow_hidden()
        .whitespace_nowrap()
        .text_overflow(TextOverflow::Truncate("".into()))
        .child(label)
}

pub(super) fn tab_close_button(id: ElementId, theme: &Theme) -> Stateful<Div> {
    let hover = theme.card_hover;
    div()
        .id(id)
        .size(px(TAB_CLOSE_SIZE))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.0))
        .hover(move |style| style.bg(hover))
        .active(|style| style.opacity(0.75))
        .child(
            icons::icon(icons::CLOSE)
                .size(px(11.0))
                .text_color(theme.faint_fg),
        )
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum BorderlessTopBar {
    Hidden,
    SlidingIn { start: Instant, from_height: f32 },
    Held,
    WaitingUntil(Instant),
    SlidingOut { start: Instant, from_height: f32, dismissed: bool },
}

impl BorderlessTopBar {
    pub(super) fn reveal(self, now: Instant) -> Self {
        match self {
            Self::Hidden | Self::SlidingOut { .. } => Self::SlidingIn {
                start: now,
                from_height: self.height(now),
            },
            Self::WaitingUntil(_) => Self::WaitingUntil(now + BORDERLESS_TOP_BAR_TIMEOUT),
            Self::SlidingIn { .. } | Self::Held => self,
        }
    }

    pub(super) fn dismiss(self, now: Instant) -> Self {
        let (start, from_height) = match self {
            Self::Hidden => return self,
            Self::SlidingOut { start, from_height, .. } => (start, from_height),
            _ => (now, self.height(now)),
        };
        Self::SlidingOut { start, from_height, dismissed: true }
    }

    pub(super) fn tick(self, now: Instant, keep_open: bool, window_drag: bool) -> Self {
        match self {
            Self::Hidden => Self::Hidden,
            _ if window_drag => Self::Held,
            Self::SlidingIn { start, .. } if now - start < BORDERLESS_TOP_BAR_SLIDE => self,
            Self::SlidingOut { start, .. } if now - start >= BORDERLESS_TOP_BAR_SLIDE => Self::Hidden,
            Self::SlidingOut { dismissed: false, .. } if keep_open => self.reveal(now),
            Self::SlidingOut { .. } => self,
            _ if keep_open => Self::Held,
            Self::Held | Self::SlidingIn { .. } => Self::WaitingUntil(now + BORDERLESS_TOP_BAR_TIMEOUT),
            Self::WaitingUntil(deadline) if now >= deadline => Self::SlidingOut {
                start: now,
                from_height: TOP_BAR_HEIGHT,
                dismissed: false,
            },
            _ => self,
        }
    }

    pub(super) fn height(self, now: Instant) -> f32 {
        let (start, from_height, to_height, easing) = match self {
            Self::Hidden => return 0.0,
            Self::SlidingIn { start, from_height } => (start, from_height, TOP_BAR_HEIGHT, EASE_OUT),
            Self::SlidingOut { start, from_height, .. } => (start, from_height, 0.0, EASE_IN),
            _ => return TOP_BAR_HEIGHT,
        };
        let progress = (now - start).as_secs_f32() / BORDERLESS_TOP_BAR_SLIDE.as_secs_f32();
        from_height + (to_height - from_height) * easing.eval(progress)
    }
}

impl AtlasView {
    pub(super) fn new_tab_button(
        &self,
        id: ElementId,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let ink = if self.hover_mark == Some(HOVER_MARK_CAPSULE_PLUS) {
            theme.fg
        } else {
            theme.chrome_fg_active
        };
        chrome_button(id, CHROME_BUTTON_SIZE, theme)
            .on_hover(cx.listener(move |view, hovered: &bool, _window, cx| {
                set_hover_mark(view, HOVER_MARK_CAPSULE_PLUS, *hovered, cx);
            }))
            .child(icons::icon(icons::PLUS).size(px(15.5)).text_color(ink))
            .on_click(cx.listener(|view, _: &ClickEvent, window, cx| {
                let profile = view.get_default_profile();
                view.new_tab(profile, cx);
                window.focus(&view.focus);
            }))
    }

    pub(super) fn profile_menu_button(
        &self,
        id: ElementId,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let open = self.profile_menu;
        let ink = if open || self.hover_mark == Some(HOVER_MARK_CAPSULE_CHEVRON) {
            theme.fg
        } else {
            theme.chrome_fg_active
        };
        chrome_button(id, PROFILE_BUTTON_WIDTH, theme)
            .when(open, |button| button.bg(theme.card_hover))
            .on_hover(cx.listener(move |view, hovered: &bool, _window, cx| {
                set_hover_mark(view, HOVER_MARK_CAPSULE_CHEVRON, *hovered, cx);
            }))
            .child(icons::icon(icons::CHEVRON_DOWN).size(px(13.5)).text_color(ink))
            .on_click(cx.listener(|view, _: &ClickEvent, window, cx| {
                view.toggle_profile_menu(cx);
                window.focus(&view.focus);
            }))
    }

    pub(super) fn can_drag_window(&self) -> bool {
        !self.profile_menu
            && !self.palette_open
            && !self.rename_open
            && self.pending_close_tab.is_none()
            && !self.pending_close_window
    }

    pub(crate) fn render_top_bar(
        &self,
        theme: &Theme,
        chrome_bg: Rgba,
        sheet_bg: Rgba,
        zoomed: bool,
        window_width: f32,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let tb = theme.clone();
        let chrome_ink = tb.chrome_fg;
        let is_dark_theme = (0.2126 * tb.elevated_bg.r + 0.7152 * tb.elevated_bg.g + 0.0722 * tb.elevated_bg.b) < 0.45;

        // Ghostty-style minimalist top bar:
        // Keep height/padding identical across normal and maximized states
        // since WM_NCCALCSIZE already pins the maximized client rect to rc_work.
        let bar_h = px(TOP_BAR_HEIGHT);
        let bar_pt = px(0.0);
        let can_drag_window = self.can_drag_window();
        let drag_spacer = |width, slot| {
            div()
                .w(width)
                .h(bar_h)
                .flex_none()
                .when(can_drag_window, |spacer| spacer.child(caption_spacer(slot)))
        };

        let mut bar = div()
            .flex()
            .flex_none()
            .flex_row()
            .items_center()
            .w(relative(1.0))
            .h(bar_h)
            .pt(bar_pt)
            .relative()
            .bg(chrome_bg);

        let capsule = div()
            .id(ElementId::named_usize("topbar-launch-capsule", 0))
            .h(px(CHROME_BUTTON_SIZE))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(CHROME_BUTTON_GAP))
            .child(self.new_tab_button(ElementId::named_usize("capsule-plus", 0), theme, cx))
            .child(self.profile_menu_button(ElementId::named_usize("capsule-chevron", 0), theme, cx));

        bar = bar
            .child(drag_spacer(px(LAUNCH_LEADING_SPACE), 4))
            .child(capsule)
            .child(drag_spacer(px(LAUNCH_TRAILING_SPACE), 5));

        let mut tabs_tray = div()
            .id(ElementId::named_usize("topbar-tabs-tray", 0))
            .flex_1()
            .min_w(px(0.0))
            .h(bar_h - bar_pt)
            .flex()
            .flex_row()
            .items_end()
            .gap(px(0.0))
            .overflow_x_scroll()
            .track_scroll(&self.tab_bar_scroll_handle);

        let tab_h = px(TAB_HEIGHT);
        let active_tab_bg = if sheet_bg.a < 0.999 {
            let sheet_lum = 0.2126 * sheet_bg.r + 0.7152 * sheet_bg.g + 0.0722 * sheet_bg.b;
            let chrome_lum = 0.2126 * chrome_bg.r + 0.7152 * chrome_bg.g + 0.0722 * chrome_bg.b;
            Rgba {
                a: sheet_bg.a.clamp(0.0, 1.0),
                ..sheet_bg
            }
        } else {
            sheet_bg
        };
        let pill_colors = move |active: bool| -> (Rgba, Rgba, Rgba, Rgba) {
            if active {
                (active_tab_bg, rgba(0x00000000), tb.chrome_fg_active, tb.accent)
            } else {
                (rgba(0x00000000), rgba(0x00000000), tb.chrome_fg, tb.chrome_fg)
            }
        };
        let mut tab_items: Vec<(gpui::AnyElement, bool)> = Vec::new();

        // Keep tab widths stable when hovering or changing the active tab.
        let entries = self.tab_entries();
        let tab_count = entries.len() + usize::from(self.about_tab_open);
        let tab_width = top_bar_tab_width(window_width, tab_count);
        let selected_tab = self.selected_tab();
        for tab in entries {
            let key = tab.key();
            let active = selected_tab == Some(key);
            let icon = tab.icon();
            let motion = tab.motion();
            let (pill_bg, pill_border, pill_fg, pill_icon) = pill_colors(active);
            // The active pill must stay an opaque fill on hover: card_hover is
            // a translucent wash that would drop the title over a bright
            // blurred wallpaper in translucent mode.
            let pill_hover = if active {
                sheet_bg
            } else {
                tb.card_hover
            };
            let pill_hot = if active { tb.chrome_fg_active } else { tb.chrome_fg_active };

            let is_dragged = self.tab_is_dragging && self.tab_drag_origin == Some(key);
            let scale = if motion.closing {
                (1.0 - EASE_OUT.eval(motion.close_progress)).max(0.0)
            } else {
                1.0
            };
            let width = tab_width * scale;
            let hovered = self.hover_tab == Some(key);
            let TopBarTabContents { show_close, padding, title_gap } =
                TopBarTabContents::new(width, active, hovered, motion.closing);

            let mut pill = div()
                .id(ElementId::named_usize("tab-pill", key.element_index()))
                .h(tab_h)
                .relative()
                .flex()
                .flex_row()
                .items_center()
                .px(px(padding * scale))
                .w(px(width))
                .opacity(scale * if is_dragged { 0.95 } else { 1.0 })
                .overflow_hidden()
                .flex_none()
                .rounded_t(px(TAB_RADIUS))
                .bg(if is_dragged { tb.elevated_bg } else { pill_bg })
                .text_color(pill_fg);

            if is_dragged {
                pill = pill
                    .border_color(tb.accent)
                    .border_2()
                    .shadow_xl()
                    .cursor_grabbing();
            } else if active {
                pill = pill.cursor_pointer();
            } else {
                pill = pill.cursor_pointer();
            }

            if !motion.closing {
                if !active {
                    pill = pill.hover(move |style| style.bg(pill_hover).text_color(pill_hot));
                }
                pill = pill
                    .active(move |style| style.opacity(0.82))
                    .on_hover(cx.listener(move |view, hovered: &bool, _window, cx| {
                        view.set_tab_hover(key, *hovered, cx);
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, event: &MouseDownEvent, _window, _cx| {
                            view.begin_tab_drag(key, event);
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Middle,
                        cx.listener(move |view, _: &MouseDownEvent, window, cx| {
                            view.close_workspace_tab(key, cx);
                            view.focus_main(window);
                        }),
                    )
                    .on_click(cx.listener(move |view, _: &ClickEvent, window, cx| {
                        if !view.tab_is_dragging {
                            view.select_tab(key, window, cx);
                        }
                    }));
            }

            pill = pill
                .child(top_bar_tab_icon(icon, pill_icon))
                .child(tab_label(tab.label()).ml(px(title_gap)));

            if show_close {
                pill = pill.child(
                    tab_close_button(
                        ElementId::named_usize("tab-close", key.element_index()),
                        theme,
                    )
                    .ml_auto()
                    .opacity(if hovered { 1.0 } else { 0.65 })
                    .on_click(cx.listener(move |view, _: &ClickEvent, window, cx| {
                        cx.stop_propagation();
                        view.close_workspace_tab(key, cx);
                        view.focus_main(window);
                    })),
                );
            }

            let tab_element = if width >= ROOMY_TAB_WIDTH && !motion.closing {
                pill.uno_card_drag(
                    ElementId::named_usize(
                        if is_dragged { "tab-uno-drag" } else { "tab-uno-settle" },
                        key.element_index(),
                    ),
                    is_dragged,
                ).into_any_element()
            } else {
                pill.into_any_element()
            };
            tab_items.push((tab_element, active));
        }

        // What's New tab pill: stays mounted on the tab bar until explicitly closed.
        if self.about_tab_open {
            let active = self.about_open;
            let width = tab_width;
            let hovered = self.hover_mark == Some(HOVER_MARK_ABOUT_TAB);
            let TopBarTabContents { show_close, padding, title_gap } =
                TopBarTabContents::new(width, active, hovered, false);
            let (pill_bg, pill_border, pill_fg, pill_icon) = pill_colors(active);
            let pill_hover = if active {
                sheet_bg
            } else {
                tb.card_hover
            };
            let pill_hot = if active { tb.chrome_fg_active } else { tb.chrome_fg_active };

            let mut wn_pill = div()
                .id(ElementId::named_usize("tab-pill-about", 0))
                .h(tab_h)
                .relative()
                .flex()
                .flex_row()
                .items_center()
                .px(px(padding))
                .w(px(width))
                .overflow_hidden()
                .flex_none()
                .rounded_t(px(8.0))
                .bg(pill_bg)
                .text_color(pill_fg);

            if !active {
                wn_pill = wn_pill
                    .cursor_pointer()
                    .hover(move |style| style.bg(pill_hover).text_color(pill_hot))
                    .active(move |style| style.opacity(0.82))
                    .on_click(cx.listener(|view, _: &ClickEvent, _window, cx| {
                        view.open_about(cx);
                    }));
            } else {
                wn_pill = wn_pill.cursor_pointer();
            }

            wn_pill = wn_pill
                .on_hover(cx.listener(|view, hovered: &bool, _, cx| {
                    set_hover_mark(view, HOVER_MARK_ABOUT_TAB, *hovered, cx);
                }))
                .on_mouse_down(
                    MouseButton::Middle,
                    cx.listener(|view, _: &MouseDownEvent, window, cx| {
                        view.close_about(window, cx);
                    }),
                )
                .child(top_bar_tab_icon(icons::SPARKLE, pill_icon))
                .child(tab_label("About").ml(px(title_gap)))
                .when(show_close, |pill| {
                    pill.child(
                        tab_close_button("tab-close-about".into(), theme)
                            .ml_auto()
                            .opacity(if hovered { 1.0 } else { 0.65 })
                            .on_click(cx.listener(|view, _: &ClickEvent, window, cx| {
                                cx.stop_propagation();
                                view.close_about(window, cx);
                            })),
                    )
                });

            let tab_element = if width >= ROOMY_TAB_WIDTH {
                wn_pill.tab_pill_expand("about-tab-pill-motion").into_any_element()
            } else {
                wn_pill.into_any_element()
            };
            tab_items.push((tab_element, self.about_open));
        }

        // Thin separators between neighbouring tabs; hidden next to the active tab.
        let mut prev_active = true;
        for (ix, (element, is_active)) in tab_items.into_iter().enumerate() {
            if ix > 0 {
                let hidden = prev_active || is_active;
                tabs_tray = tabs_tray.child(
                    div()
                        .h(tab_h)
                        .flex_none()
                        .flex()
                        .items_center()
                        .w(px(TAB_SEPARATOR_WIDTH))
                        .justify_center()
                        .child(
                            div()
                                .w(px(1.0))
                                .h(px(14.0))
                                .bg(if hidden { rgba(0x00000000) } else { tb.hairline }),
                        ),
                );
            }
            prev_active = is_active;
            tabs_tray = tabs_tray.child(element);
        }
        tabs_tray = tabs_tray.when(can_drag_window, |tray| tray.child(caption_spacer(0)));
        bar = bar.child(tabs_tray);

        // Dedicated guaranteed drag spacer: ensures the window remains draggable even
        // when many tabs are open.
        bar = bar.child(drag_spacer(px(TITLE_BAR_DRAG_SPACE), 1));

        let resting_btn_bg = if is_dark_theme { tb.card_hover } else { tb.elevated_bg };
        let resting_btn_border = if is_dark_theme { tb.hairline } else { tb.elevated_border };
        let shortcut = self.shortcut_label(ACTION_PALETTE);
        let search_label = if shortcut.is_empty() {
            "Search".to_owned()
        } else {
            format!("Search ({shortcut})")
        };

        let search_capsule = div()
            .id(ElementId::named_usize("topbar-search-capsule", 0))
            .h(px(26.0))
            .px(px(9.0))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(5.0))
            .rounded(px(6.0))
            .bg(resting_btn_bg)
            .border_1()
            .border_color(resting_btn_border)
            .text_color(tb.chrome_fg)
            .hover(move |s| s.bg(tb.card_hover).border_color(tb.accent).text_color(tb.chrome_fg_active))
            .cursor_pointer()
            .child(icons::icon(icons::SEARCH).size(px(12.5)).text_color(tb.chrome_fg))
            .child(
                div()
                    .text_size(px(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .child(search_label),
            )
            .on_click(cx.listener(|view, _: &ClickEvent, window, cx| {
                view.open_palette(window, cx);
            }));

        let is_dark_mode = (0.2126 * tb.elevated_bg.r + 0.7152 * tb.elevated_bg.g + 0.0722 * tb.elevated_bg.b) < 0.45;
        let theme_icon = if is_dark_mode { icons::SUN } else { icons::MOON };
        let theme_btn = div()
            .id(ElementId::named_usize("topbar-theme-toggle", 0))
            .w(px(26.0))
            .h(px(26.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.0))
            .bg(resting_btn_bg)
            .border_1()
            .border_color(resting_btn_border)
            .text_color(tb.chrome_fg)
            .hover(move |s| s.bg(tb.card_hover).border_color(tb.accent).text_color(tb.chrome_fg_active))
            .cursor_pointer()
            .child(icons::icon(theme_icon).size(px(13.5)).text_color(tb.chrome_fg))
            .on_click(cx.listener(|view, _: &ClickEvent, _window, cx| {
                view.toggle_theme(cx);
            }));

        let _ = (search_capsule, theme_btn);

        bar.child(self.render_window_controls(theme, zoomed, cx))
    }

    pub(super) fn render_window_controls(
        &self,
        theme: &Theme,
        zoomed: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let mut row = div()
            .id("window-controls")
            .flex_none()
            .flex()
            .flex_row()
            .items_center();

        let maximize = if zoomed { icons::WINDOW_RESTORE } else { icons::WINDOW_MAXIMIZE };
        let controls = [icons::WINDOW_MINIMIZE, maximize, icons::WINDOW_CLOSE];
        for (index, icon_path) in controls.into_iter().enumerate() {
            let is_close = icon_path == icons::WINDOW_CLOSE;
            let hover_id = HOVER_MARK_WINDOW + index as u64;
            let is_hovered = self.hover_mark == Some(hover_id);
            let hover_bg = if is_close {
                rgb(0xC42B1C)
            } else {
                theme.card_hover
            };
            let hover_fg = if is_close {
                rgb(0xFFFFFF)
            } else {
                theme.chrome_fg_active
            };
            let btn_fg = if is_hovered { hover_fg } else { theme.chrome_fg };
            let btn_bg = if is_hovered { hover_bg } else { rgba(0x00000000) };

            let ctrl = div()
                .id(ElementId::named_usize("window-control", index))
                .w(px(WINDOW_CONTROL_WIDTH))
                .h(px(TOP_BAR_HEIGHT))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .bg(btn_bg)
                .cursor_pointer()
                .on_hover(cx.listener(move |view, hovered: &bool, _window, cx| {
                    set_hover_mark(view, hover_id, *hovered, cx);
                }))
                .child(icons::window_control(icon_path, btn_fg))
                .on_click(cx.listener(move |view, _: &ClickEvent, _window, cx| {
                    view.native.window_button(index);
                    cx.notify();
                }));
            row = row.child(ctrl);
        }

        row
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crowded_tab_trays_stop_at_the_width_for_both_icons() {
        assert_eq!(top_bar_tab_width(900.0, 1), TAB_MAX_WIDTH);
        assert_eq!(top_bar_tab_width(900.0, 24), TAB_MIN_WIDTH);
        let compact = TopBarTabContents::new(TAB_MIN_WIDTH, true, false, false);
        assert_eq!(
            TAB_MIN_WIDTH,
            TAB_ICON_SIZE + TAB_CLOSE_SIZE + 2.0 * compact.padding + compact.title_gap,
        );
    }

    #[test]
    fn active_and_hovered_tabs_show_close_at_minimum_width() {
        let inactive = TopBarTabContents::new(TAB_MIN_WIDTH, false, false, false);
        assert!(!inactive.show_close);

        for (active, hovered) in [(true, false), (false, true)] {
            let tab = TopBarTabContents::new(TAB_MIN_WIDTH, active, hovered, false);
            assert!(tab.show_close);
            assert_eq!(tab.padding, inactive.padding);
            assert_eq!(tab.title_gap, inactive.title_gap);
        }
    }

    #[test]
    fn close_button_keeps_the_title_start_fixed() {
        for width in [TAB_MIN_WIDTH + 10.0, ROOMY_TAB_WIDTH] {
            let resting = TopBarTabContents::new(width, false, false, false);
            assert!(!resting.show_close);
            let hovered = TopBarTabContents::new(width, false, true, false);
            assert!(hovered.show_close);
            assert_eq!(hovered.padding, resting.padding);
            assert_eq!(hovered.title_gap, resting.title_gap);
            assert!(width > 2.0 * hovered.padding + TAB_ICON_SIZE + TAB_CLOSE_SIZE + hovered.title_gap);
        }
    }

    #[test]
    fn borderless_top_bar_slides_in_before_starting_countdown() {
        let start = Instant::now();
        let entering = BorderlessTopBar::Hidden.reveal(start);
        let halfway = start + BORDERLESS_TOP_BAR_SLIDE / 2;
        let end = start + BORDERLESS_TOP_BAR_SLIDE;

        assert_eq!(entering.height(start), 0.0);
        assert!((TOP_BAR_HEIGHT / 2.0..TOP_BAR_HEIGHT).contains(&entering.height(halfway)));
        assert_eq!(entering.reveal(halfway), entering);
        assert_eq!(entering.tick(halfway, true, false), entering);
        assert_eq!(entering.tick(end, true, false), BorderlessTopBar::Held);
        assert_eq!(
            entering.tick(end, false, false),
            BorderlessTopBar::WaitingUntil(end + BORDERLESS_TOP_BAR_TIMEOUT)
        );
    }

    #[test]
    fn borderless_top_bar_restarts_countdown_after_interaction() {
        let start = Instant::now();
        let leave = start + Duration::from_secs(10);
        let held = BorderlessTopBar::Hidden
            .reveal(start)
            .tick(start + BORDERLESS_TOP_BAR_SLIDE, true, false);
        assert_eq!(held.tick(leave, true, false), BorderlessTopBar::Held);

        let waiting = held.tick(leave, false, false);
        let deadline = leave + BORDERLESS_TOP_BAR_TIMEOUT;
        assert_eq!(waiting.tick(deadline - Duration::from_millis(1), false, false), waiting);
        assert_eq!(
            waiting.tick(deadline, false, false),
            BorderlessTopBar::SlidingOut { start: deadline, from_height: TOP_BAR_HEIGHT, dismissed: false }
        );
    }

    #[test]
    fn borderless_top_bar_slides_away_unless_interaction_resumes() {
        let start = Instant::now();
        let sliding = BorderlessTopBar::WaitingUntil(start).tick(start, false, false);
        let halfway = start + BORDERLESS_TOP_BAR_SLIDE / 2;
        let end = start + BORDERLESS_TOP_BAR_SLIDE;

        assert_eq!(sliding.height(start), TOP_BAR_HEIGHT);
        assert!((TOP_BAR_HEIGHT / 2.0..TOP_BAR_HEIGHT).contains(&sliding.height(halfway)));
        let reopening = sliding.tick(halfway, true, false);
        assert_eq!(reopening.height(halfway), sliding.height(halfway));
        assert_eq!(reopening.height(halfway + BORDERLESS_TOP_BAR_SLIDE), TOP_BAR_HEIGHT);
        assert_eq!(sliding.tick(end, false, false), BorderlessTopBar::Hidden);
        assert_eq!(BorderlessTopBar::Hidden.tick(end, true, false), BorderlessTopBar::Hidden);
    }

    #[test]
    fn borderless_top_bar_dismissal_continues_despite_hover_or_more_input() {
        let start = Instant::now();
        let entering = BorderlessTopBar::Hidden.reveal(start);
        let dismiss_at = start + BORDERLESS_TOP_BAR_SLIDE / 2;
        let dismissed = entering.dismiss(dismiss_at);
        let midway = dismiss_at + BORDERLESS_TOP_BAR_SLIDE / 2;

        assert_eq!(dismissed.height(dismiss_at), entering.height(dismiss_at));
        assert_eq!(dismissed.tick(midway, true, false), dismissed);
        assert_eq!(dismissed.dismiss(midway), dismissed);
        assert_eq!(dismissed.reveal(midway).height(midway), dismissed.height(midway));
        assert_eq!(dismissed.tick(dismiss_at + BORDERLESS_TOP_BAR_SLIDE, true, false), BorderlessTopBar::Hidden);
    }

    #[test]
    fn native_drag_restarts_the_idle_timeout_after_release() {
        let deadline = Instant::now();
        let release = deadline + Duration::from_secs(10);
        let waiting = BorderlessTopBar::WaitingUntil(deadline);

        let held = waiting.tick(release, false, true);
        assert_eq!(held, BorderlessTopBar::Held);
        assert_eq!(held.height(release), TOP_BAR_HEIGHT);
        assert_eq!(
            held.tick(release, false, false),
            BorderlessTopBar::WaitingUntil(release + BORDERLESS_TOP_BAR_TIMEOUT)
        );
        assert_eq!(BorderlessTopBar::Hidden.tick(release, false, true), BorderlessTopBar::Hidden);
    }
}
