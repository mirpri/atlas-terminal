//! Top tab bar rendering: launch capsule, horizontal tab pills, settings pill, update badge, and window controls.

#![allow(unused_variables, unused_mut)]

use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::{
    ClickEvent, Context, ElementId, FontWeight,
    MouseButton, MouseDownEvent, MouseUpEvent, Rgba,
    div, px, relative, rgb, rgba,
};

use crate::icons;
use crate::motion::Motion;
use crate::theme::Theme;
use crate::ui::animation::{EASE_IN, EASE_OUT};
use crate::ui::overlay::{
    caption_spacer, set_hover_mark,
    HOVER_MARK_CAPSULE_CHEVRON, HOVER_MARK_CAPSULE_PLUS, HOVER_MARK_WINDOW,
};
use crate::workspace::format_tab_title;
use super::AtlasView;

pub(super) const TOP_BAR_HEIGHT: f32 = 40.0;
const WINDOW_CONTROL_WIDTH: f32 = 44.0;
pub(super) const WINDOW_CONTROLS_WIDTH: f32 = 3.0 * WINDOW_CONTROL_WIDTH;
const BORDERLESS_TOP_BAR_TIMEOUT: Duration = Duration::from_millis(1000);
const BORDERLESS_TOP_BAR_SLIDE: Duration = Duration::from_millis(50);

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
    pub(crate) fn render_top_bar(
        &self,
        theme: &Theme,
        chrome_bg: Rgba,
        sheet_bg: Rgba,
        zoomed: bool,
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
        let bar_pl = px(10.0);

        let mut bar = div()
            .flex()
            .flex_none()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .w(relative(1.0))
            .h(bar_h)
            .pt(bar_pt)
            .pl(bar_pl)
            .relative()
            .bg(chrome_bg);

        // Left Anchor: Unified Split Capsule ( + │ ▾ )
        let is_menu_open = self.profile_menu;
        let capsule_bg = tb.elevated_bg;
        let capsule_border = if is_menu_open { tb.accent } else { tb.elevated_border };

        let plus_hovered = self.hover_mark == Some(HOVER_MARK_CAPSULE_PLUS);
        let chevron_hovered = self.hover_mark == Some(HOVER_MARK_CAPSULE_CHEVRON);

        let plus_ink = if plus_hovered {
            tb.fg
        } else {
            tb.chrome_fg_active
        };

        let chevron_ink = if is_menu_open || chevron_hovered {
            tb.fg
        } else {
            tb.chrome_fg_active
        };

        let plus_btn = div()
            .id(ElementId::named_usize("capsule-plus", 0))
            .w(px(28.0))
            .h(px(28.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.0))
            .hover(move |s| s.bg(tb.card_hover))
            .active(move |s| s.opacity(0.75))
            .cursor_pointer()
            .on_hover(cx.listener(move |view, hovered: &bool, _window, cx| {
                set_hover_mark(view, HOVER_MARK_CAPSULE_PLUS, *hovered, cx);
            }))
            .child(
                icons::icon(icons::PLUS)
                    .size(px(15.5))
                    .text_color(plus_ink),
            )
            .on_click(cx.listener(|view, _: &ClickEvent, window, cx| {
                let prof = view.get_default_profile();
                view.new_tab(prof, cx);
                window.focus(&view.focus);
            }));

        let chevron_btn = div()
            .id(ElementId::named_usize("capsule-chevron", 0))
            .w(px(22.0))
            .h(px(28.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.0))
            .bg(if is_menu_open { tb.card_hover } else { rgba(0x00000000) })
            .hover(move |s| s.bg(tb.card_hover))
            .active(move |s| s.opacity(0.75))
            .cursor_pointer()
            .on_hover(cx.listener(move |view, hovered: &bool, _window, cx| {
                set_hover_mark(view, HOVER_MARK_CAPSULE_CHEVRON, *hovered, cx);
            }))
            .child(
                icons::icon(icons::CHEVRON_DOWN)
                    .size(px(13.5))
                    .text_color(chevron_ink),
            )
            .on_click(cx.listener(|view, _: &ClickEvent, window, cx| {
                view.toggle_profile_menu(cx);
                window.focus(&view.focus);
            }));

        let capsule = div()
            .id(ElementId::named_usize("topbar-launch-capsule", 0))
            .h(px(28.0))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(2.0))
            .child(plus_btn)
            .child(chevron_btn);

        if let Some(tab) = self.tabs.get(self.active) {
            let pane = tab.panes.get(tab.active_pane);
            let label = match pane {
                Some(pane) => tab.custom_title.clone().unwrap_or_else(|| format_tab_title(pane)),
                None => "Terminal".to_string(),
            };
            let win_title = if label == "Terminal" || label.is_empty() {
                "Atlas+".to_string()
            } else {
                format!("{label} — Atlas+")
            };
            crate::rounded_corners::set_window_title(&win_title);
        }

        bar = bar.child(capsule);
        bar = bar.child(div().w(px(6.0)).flex_none());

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

        let tab_h = bar_h - bar_pt - px(6.0);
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

        // Horizontal tabs: active tab is a clean rounded rect (elevated bg + subtle border)
        // carrying the running process's own mark; inactive tabs are quiet with folder icon.
        // Tab close is visible on active and hover.
        let selected_tab = self.selected_tab();
        for tab in self.tab_entries() {
            let key = tab.key();
            let active = selected_tab == Some(key);
            let label = tab.label();
            if active {
                let win_title = if label == "Terminal" || label.is_empty() {
                    "Atlas Terminal".to_string()
                } else {
                    format!("{label} — Atlas Terminal")
                };
                crate::rounded_corners::set_window_title(&win_title);
            }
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
            let (max_w, min_w, px_pad, opacity) = if motion.closing {
                let scale = (1.0 - EASE_OUT.eval(motion.close_progress)).max(0.0);
                (180.0 * scale, 0.0, 8.0 * scale, scale)
            } else if is_dragged {
                // Squeezed Uno Card in-hand state: visibly contracts
                (130.0, 72.0, 6.0, 0.95)
            } else if active {
                (180.0, 108.0, 10.0, 1.0)
            } else {
                (160.0, 92.0, 6.0, 1.0)
            };

            let mut pill = div()
                .id(ElementId::named_usize("tab-pill", key.element_index()))
                .h(tab_h)
                .relative()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .px(px(px_pad))
                .max_w(px(max_w))
                .min_w(px(min_w))
                .opacity(opacity)
                .overflow_hidden()
                .flex_shrink()
                .rounded_t(px(8.0))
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
                            view.tab_drag_candidate = Some((key, f32::from(event.position.x), f32::from(event.position.y)));
                            view.tab_is_dragging = false;
                        }),
                    )
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|view, _: &MouseUpEvent, _window, cx| {
                            let had_drag = view.tab_drag_candidate.is_some() || view.tab_is_dragging || view.tab_drag_origin.is_some();
                            view.tab_drag_candidate = None;
                            view.tab_is_dragging = false;
                            view.tab_drag_origin = None;
                            if had_drag {
                                cx.notify();
                            }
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
                .child(
                    div()
                        .flex_none()
                        .text_color(pill_icon)
                        .child(icons::icon(icon).size(px(16.0)).text_color(pill_icon)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .text_size(px(12.5))
                        .font_weight(FontWeight::NORMAL)
                        .truncate()
                        .child(label),
                );

            let close_alpha = if active {
                motion.close_hover_progress.clamp(0.6, 1.0)
            } else {
                motion.close_hover_progress.clamp(0.0, 1.0)
            };
            if !motion.closing {
                pill = pill.child(
                    div()
                        .id(ElementId::named_usize("tab-close", key.element_index()))
                        .w(px(18.0))
                        .h(px(18.0))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(4.0))
                        .opacity(close_alpha)
                        .hover(move |style| style.bg(tb.card_hover))
                        .active(move |style| style.opacity(0.75))
                        .child(
                            icons::icon(icons::CLOSE)
                                .size(px(11.0))
                                .text_color(tb.faint_fg),
                        )
                        .on_click(cx.listener(move |view, _: &ClickEvent, window, cx| {
                            view.close_workspace_tab(key, cx);
                            view.focus_main(window);
                        })),
                );
            }

            let tab_element = pill.uno_card_drag(
                ElementId::named_usize(
                    if is_dragged { "tab-uno-drag" } else { "tab-uno-settle" },
                    key.element_index(),
                ),
                is_dragged,
            ).into_any_element();
            tab_items.push((tab_element, active));
        }

        // What's New tab pill: stays mounted on the tab bar until explicitly closed.
        if self.about_tab_open {
            let active = self.about_open;
            let (max_w, min_w) = if active {
                (180.0, 108.0)
            } else {
                (160.0, 92.0)
            };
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
                .gap(px(6.0))
                .px(px(8.0))
                .max_w(px(max_w))
                .min_w(px(min_w))
                .overflow_hidden()
                .flex_shrink()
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
                .on_mouse_down(
                    MouseButton::Middle,
                    cx.listener(|view, _: &MouseDownEvent, window, cx| {
                        view.close_about(window, cx);
                    }),
                )
                .child(
                    div()
                        .flex_none()
                        .text_color(pill_icon)
                        .child(icons::icon(icons::SPARKLE).size(px(15.0)).text_color(pill_icon)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .text_size(px(12.5))
                        .font_weight(FontWeight::NORMAL)
                        .truncate()
                        .child("About"),
                )
                .child(
                    div()
                        .id(ElementId::named_usize("tab-close-about", 0))
                        .w(px(18.0))
                        .h(px(18.0))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(4.0))
                        .hover(move |style| style.bg(tb.card_hover))
                        .active(move |style| style.opacity(0.75))
                        .child(
                            icons::icon(icons::CLOSE)
                                .size(px(11.0))
                                .text_color(tb.faint_fg),
                        )
                        .on_click(cx.listener(|view, _: &ClickEvent, window, cx| {
                            cx.stop_propagation();
                            view.close_about(window, cx);
                        })),
                );


            tab_items.push((wn_pill.tab_pill_expand("about-tab-pill-motion").into_any_element(), self.about_open));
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
                        .mx(px(1.0))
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
        tabs_tray = tabs_tray.child(caption_spacer(0));
        bar = bar.child(tabs_tray);

        // Dedicated guaranteed drag spacer: ensures the window remains draggable even
        // when many tabs are open.
        bar = bar.child(
            div()
                .w(px(24.0))
                .h(bar_h)
                .flex_none()
                .child(caption_spacer(1)),
        );

        let resting_btn_bg = if is_dark_theme { tb.card_hover } else { tb.elevated_bg };
        let resting_btn_border = if is_dark_theme { tb.hairline } else { tb.elevated_border };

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
                    .child("Search (Ctrl+K)"),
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

        let mut right_cluster = div()
            .id(ElementId::named_usize("topbar-right-cluster", 0))
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.0));

        if false && self.pixel_art.enabled {
            let companion_canvas = crate::ui::pixel_art::render_pixel_canvas(
                self.pixel_art.active_preset.clone(),
                self.pixel_art_frame,
                self.pixel_art.color_mode.clone(),
                theme.clone(),
                is_dark_theme,
                26.0,
                26.0,
            );

            let companion_capsule = div()
                .id(ElementId::named_usize("topbar-pixel-companion", 0))
                .w(px(48.0))
                .h(px(28.0))
                .px(px(4.0))
                .flex()
                .flex_row()
                .items_center()
                .justify_center()
                .rounded(px(6.0))
                .bg(resting_btn_bg)
                .border_1()
                .border_color(resting_btn_border)
                .hover(move |s| s.bg(tb.card_hover).border_color(tb.accent))
                .cursor_pointer()
                .child(companion_canvas)
                .on_click(cx.listener(|view, _: &ClickEvent, window, cx| {
                    crate::ui::pixel_art::sync_sprites_cache(true);
                    view.settings_tab = crate::config::SettingsTab::PixelArt;
                    view.open_settings_tab(window, cx);
                    view.sync_and_save_settings();
                    cx.notify();
                }));

            right_cluster = right_cluster.child(companion_capsule);
        }

        let _ = (search_capsule, theme_btn);

        bar.child(right_cluster.child(self.render_window_controls(theme, zoomed, cx)))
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
                .on_click(cx.listener(move |_view, _: &ClickEvent, _window, cx| {
                    crate::rounded_corners::window_button(index);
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
