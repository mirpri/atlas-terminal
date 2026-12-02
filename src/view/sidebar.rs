use gpui::prelude::*;
use gpui::{
    div, px, relative, rgba, ClickEvent, Context, ElementId, FontWeight,
    IntoElement, MouseButton, MouseDownEvent, MouseUpEvent, Rgba,
};
use crate::icons;
use crate::motion::Motion;
use crate::theme::Theme;
use crate::ui::overlay::caption_spacer;
use super::AtlasView;

pub(super) const COMPACT_WIDTH: f32 = 52.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SidebarMode {
    #[default]
    Expanded,
    Compact,
    Hidden,
}

impl AtlasView {
    pub(crate) fn render_sidebar(
        &self,
        theme: &Theme,
        is_translucent: bool,
        chrome_bg: Rgba,
        sheet_bg: Rgba,
        zoomed: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tb = theme.clone();
        let current_w = self.sidebar_current_width;
        let sb_width = current_w.round().max(0.0);

        let _ = is_translucent;
        let sidebar_bg = chrome_bg;

        let chrome_ink = if is_translucent {
            crate::theme::lerp_color(tb.chrome_fg, tb.chrome_fg_active, 0.40)
        } else {
            tb.chrome_fg
        };

        let is_compact = sb_width < 100.0;
        let tab_height = px(32.0);
        let tab_gap = px(3.0);
        let tab_list_padding = px(6.0);
        let resize_handle_width = px(5.0);
        let can_drag_window = !self.profile_menu
            && !self.palette_open
            && !self.rename_open
            && self.pending_close_tab.is_none()
            && !self.pending_close_window;

        let header_button = |id: &'static str, glyph, size| {
            div()
                .id(id)
                .flex_none()
                .w(px(24.0))
                .h(px(26.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(5.0))
                .hover(move |style| style.bg(tb.card_hover))
                .active(|style| style.opacity(0.75))
                .cursor_pointer()
                .child(icons::icon(glyph).size(px(size)).text_color(chrome_ink))
        };
        let cycle = header_button("sidebar-cycle", icons::SIDEBAR_LEFT, 15.0)
            .on_click(cx.listener(|view, _: &ClickEvent, _window, cx| {
                view.cycle_sidebar_mode(cx);
            }));
        let new_tab = header_button("sidebar-new-tab", icons::PLUS, 14.0)
            .on_click(cx.listener(|view, _: &ClickEvent, window, cx| {
                let profile = view.get_default_profile();
                view.new_tab(profile, cx);
                window.focus(&view.focus);
            }));
        let menu_bg = if self.profile_menu { tb.card_hover } else { rgba(0x00000000) };
        let new_tab = new_tab.when(is_compact, |button| {
            button.bg(menu_bg).on_mouse_down(
                MouseButton::Right,
                cx.listener(|view, _: &MouseDownEvent, _window, cx| {
                    view.toggle_profile_menu(cx);
                }),
            )
        });
        let header = div()
            .flex_none()
            .h(px(if zoomed { 36.0 } else { 32.0 }))
            .pt(px(if zoomed { 4.0 } else { 0.0 }))
            .pl(px(2.0))
            .pr(px(if is_compact { 2.0 } else { 6.0 }))
            .flex()
            .items_center()
            .gap(px(if is_compact { 0.0 } else { 2.0 }))
            .child(cycle)
            .when(!is_compact, |row| {
                row.child(div().flex_1().h_full().flex().when(can_drag_window, |spacer| {
                    spacer.child(caption_spacer(2))
                }))
            })
            .child(new_tab)
            .when(!is_compact, |row| {
                row.child(
                    header_button("sidebar-profile-menu", icons::CHEVRON_DOWN, 12.0)
                        .bg(menu_bg)
                        .on_click(cx.listener(|view, _: &ClickEvent, window, cx| {
                            view.toggle_profile_menu(cx);
                            window.focus(&view.focus);
                        })),
                )
            });

        // =========================================================================
        // 1. COMPACT MODE (Icon Rail — 52px slim dock)
        // =========================================================================
        if is_compact {
            // Icon tiles stack
            let mut tab_list = div()
                .id(ElementId::named_usize("sidebar-compact-tab-list", 0))
                .flex_1()
                .min_h(px(0.0))
                .w(relative(1.0))
                .flex()
                .flex_col()
                .gap(tab_gap)
                .pl(px(8.0))
                .pb(tab_list_padding)
                .overflow_y_scroll()
                .track_scroll(&self.sidebar_scroll_handle);

            let selected_tab = self.selected_tab();
            for tab in self.tab_entries() {
                let key = tab.key();
                let active = selected_tab == Some(key);
                let icon = tab.icon();
                let motion = tab.motion();

                let (card_bg, icon_color) = if active {
                    (sheet_bg, tb.accent)
                } else {
                    (rgba(0x00000000), chrome_ink)
                };
                let tile_hover = if active { sheet_bg } else { tb.card_hover };

                let is_hovered = self.hover_tab == Some(key);

                let mut tile = div()
                    .id(ElementId::named_usize("sidebar-compact-tab", key.element_index()))
                    .relative()
                    .w(relative(1.0))
                    .h(tab_height)
                    .flex_none()
                    .pr(px(8.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_l(px(8.0))
                    .bg(card_bg)
                    .cursor_pointer()
                    .on_hover(cx.listener(move |view, hovered: &bool, _window, cx| {
                        view.set_tab_hover(key, *hovered, cx);
                    }));

                if !motion.closing {
                    if !active {
                        tile = tile.hover(move |s| s.bg(tile_hover).text_color(tb.chrome_fg_active));
                    }
                    tile = tile
                        .active(|s| s.opacity(0.82))
                        .on_mouse_down(
                            MouseButton::Middle,
                            cx.listener(move |view, _: &MouseDownEvent, window, cx| {
                                view.close_workspace_tab(key, cx);
                                view.focus_main(window);
                            }),
                        )
                        .on_click(cx.listener(move |view, _: &ClickEvent, window, cx| {
                            view.select_tab(key, window, cx);
                        }));
                }

                tile = tile.child(
                    icons::icon(icon).size(px(16.0)).text_color(icon_color),
                );

                // Quick close button badge on hover
                if is_hovered && !motion.closing {
                    tile = tile.child(
                        div()
                            .id(ElementId::named_usize("sidebar-compact-close-btn", key.element_index()))
                            .absolute()
                            .top(px(2.0))
                            .right(px(4.0))
                            .w(px(16.0))
                            .h(px(16.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_full()
                            .bg(tb.elevated_bg)
                            .border_1()
                            .border_color(tb.elevated_border)
                            .shadow_sm()
                            .hover(move |s| s.bg(tb.card_hover))
                            .active(|s| s.opacity(0.75))
                            .cursor_pointer()
                            .child(
                                icons::icon(icons::CLOSE)
                                    .size(px(9.0))
                                    .text_color(tb.chrome_fg_active),
                            )
                            .on_click(cx.listener(move |view, _: &ClickEvent, window, cx| {
                                cx.stop_propagation();
                                view.close_workspace_tab(key, cx);
                                view.focus_main(window);
                            })),
                    );
                }

                tab_list = tab_list.child(tile);
            }

            return div()
                .id(ElementId::named_usize("vertical-sidebar-panel", 0))
                .flex()
                .flex_col()
                .w(px(sb_width))
                .min_w(px(sb_width))
                .max_w(px(sb_width))
                .h(relative(1.0))
                .min_h(px(0.0))
                .overflow_hidden()
                .bg(sidebar_bg)
                .child(header)
                .child(
                    div().h(tab_list_padding).flex_none().flex().when(can_drag_window, |spacer| {
                        spacer.child(caption_spacer(2))
                    }),
                )
                .child(tab_list.when(can_drag_window, |list| list.child(caption_spacer(3))));
        }

        // =========================================================================
        // 2. EXPANDED MODE (Full Workspace Sidebar with Titles and Resize Handle)
        // =========================================================================
        let mut tab_list = div()
            .id(ElementId::named_usize("sidebar-tab-list", 0))
            .flex_1()
            .min_h(px(0.0))
            .flex()
            .flex_col()
            .gap(px(0.0))
            .pl(px(6.0))
            .py(tab_list_padding)
            .overflow_y_scroll()
            .track_scroll(&self.sidebar_scroll_handle);
        let mut prev_active = true;

        let selected_tab = self.selected_tab();
        for (ix, tab) in self.tab_entries().into_iter().enumerate() {
            let key = tab.key();
            let active = selected_tab == Some(key);
            let label = tab.label();
            let icon = tab.icon();
            let motion = tab.motion();

            if ix > 0 {
                let hide_sep = prev_active || active;
                tab_list = tab_list.child(
                    div()
                        .w(relative(1.0))
                        .h(tab_gap)
                        .flex_none()
                        .px(px(8.0))
                        .flex()
                        .items_center()
                        .child(
                            div()
                                .w(relative(1.0))
                                .h(px(1.0))
                                .bg(if hide_sep { rgba(0x00000000) } else { tb.hairline }),
                        ),
                );
            }
            prev_active = active;

            let (pill_bg, pill_fg, pill_icon) = if active {
                (sheet_bg, tb.chrome_fg_active, tb.accent)
            } else {
                (rgba(0x00000000), chrome_ink, chrome_ink)
            };

            let pill_hover = if active { sheet_bg } else { tb.card_hover };

            let mut tab_row = div()
                .id(ElementId::named_usize("sidebar-tab-row", key.element_index()))
                .h(tab_height)
                .w(relative(1.0))
                .flex_none()
                .pl(px(10.0))
                .pr(px(8.0))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .rounded_l(px(8.0))
                .bg(pill_bg)
                .text_color(pill_fg)
                .cursor_pointer();

            let is_dragged = self.tab_is_dragging && self.tab_drag_origin == Some(key);
            if is_dragged {
                tab_row = tab_row
                    .bg(tb.card_hover)
                    .border_color(tb.accent)
                    .border_2()
                    .shadow_xl()
                    .cursor_grabbing();
            } else {
                tab_row = tab_row.cursor_pointer();
            }

            if !motion.closing {
                if !active {
                    tab_row = tab_row.hover(move |s| s.bg(pill_hover).text_color(tb.chrome_fg_active));
                }
                tab_row = tab_row
                    .active(|s| s.opacity(0.82))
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

            tab_row = tab_row
                .child(
                    div()
                        .text_color(pill_icon)
                        .child(icons::icon(icon).size(px(15.0)).text_color(pill_icon)),
                )
                .child(
                    div()
                        .flex_1()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::NORMAL)
                        .truncate()
                        .child(label),
                );

            if !motion.closing {
                let close_alpha = if active { motion.close_hover_progress.clamp(0.6, 1.0) } else { motion.close_hover_progress.clamp(0.0, 1.0) };
                tab_row = tab_row.child(
                    div()
                        .id(ElementId::named_usize("sidebar-tab-close", key.element_index()))
                        .w(px(18.0))
                        .h(px(18.0))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(4.0))
                        .opacity(close_alpha)
                        .hover(move |s| s.bg(tb.card_hover))
                        .active(|s| s.opacity(0.75))
                        .child(icons::icon(icons::CLOSE).size(px(11.0)).text_color(tb.faint_fg))
                        .on_click(cx.listener(move |view, _: &ClickEvent, window, cx| {
                            cx.stop_propagation();
                            view.close_workspace_tab(key, cx);
                            view.focus_main(window);
                        })),
                );
            }

            let row_element = tab_row.uno_card_drag_vertical(
                ElementId::named_usize(
                    if is_dragged { "sidebar-uno-drag" } else { "sidebar-uno-settle" },
                    key.element_index(),
                ),
                is_dragged,
            ).into_any_element();
            tab_list = tab_list.child(row_element);
        }

        // Interactive right-edge resize handle
        let resize_handle = div()
            .id(ElementId::named_usize("sidebar-resize-handle", 0))
            .absolute()
            .top_0()
            .bottom_0()
            .right_0()
            .w(resize_handle_width)
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, _: &MouseDownEvent, _window, cx| {
                    view.sidebar_is_resizing = true;
                    cx.notify();
                }),
            );

        div()
            .id(ElementId::named_usize("vertical-sidebar-panel", 0))
            .relative()
            .flex()
            .flex_col()
            .w(px(sb_width))
            .min_w(px(sb_width))
            .max_w(px(sb_width))
            .h(relative(1.0))
            .min_h(px(0.0))
            .overflow_hidden()
            .bg(sidebar_bg)
            .child(header)
            .child(tab_list.when(can_drag_window, |list| {
                list.child(
                    div().flex_1().min_h(px(0.0)).pr(resize_handle_width).flex()
                        .child(caption_spacer(3)),
                )
            }))
            .child(resize_handle)
    }
}
