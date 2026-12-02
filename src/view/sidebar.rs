use gpui::prelude::*;
use gpui::{
    ClickEvent, Context, ElementId, IntoElement, MouseButton, MouseDownEvent, Rgba, div, px,
    relative, rgba,
};
use crate::icons;
use crate::motion::Motion;
use crate::theme::Theme;
use crate::ui::overlay::caption_spacer;
use super::AtlasView;
use super::tab_bar::{
    CHROME_BUTTON_GAP, CHROME_BUTTON_SIZE, TAB_CLOSE_SIZE, TAB_HEIGHT, TAB_ICON_SIZE, TAB_RADIUS,
    TOP_BAR_HEIGHT, chrome_button, tab_close_button, tab_label,
};

const COMPACT_BUTTON_WIDTH: f32 = 26.0;
const COMPACT_HEADER_PADDING: f32 = 2.0;
pub(super) const COMPACT_WIDTH: f32 = (COMPACT_BUTTON_WIDTH + COMPACT_HEADER_PADDING) * 2.0;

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
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tb = theme.clone();
        let current_w = self.sidebar_current_width;
        let sb_width = current_w.round().max(0.0);

        let sidebar_bg = chrome_bg;

        let chrome_ink = if is_translucent {
            crate::theme::lerp_color(tb.chrome_fg, tb.chrome_fg_active, 0.40)
        } else {
            tb.chrome_fg
        };

        let is_compact = sb_width < 100.0;
        let tab_height = px(TAB_HEIGHT);
        let tab_gap = px(3.0);
        let tab_list_padding = px(6.0);
        let resize_handle_width = px(5.0);
        let can_drag_window = self.can_drag_window();

        let (button_width, header_left, header_right, header_gap) = if is_compact {
            (COMPACT_BUTTON_WIDTH, COMPACT_HEADER_PADDING, COMPACT_HEADER_PADDING, 0.0)
        } else {
            (CHROME_BUTTON_SIZE, 3.0, 8.0, CHROME_BUTTON_GAP)
        };
        let cycle = chrome_button("sidebar-cycle".into(), button_width, theme)
            .child(
                icons::icon(icons::SIDEBAR_LEFT)
                    .size(px(TAB_ICON_SIZE))
                    .text_color(tb.chrome_fg_active),
            )
            .on_click(cx.listener(|view, _: &ClickEvent, _window, cx| {
                view.cycle_sidebar_mode(cx);
            }));
        let new_tab = self.new_tab_button("sidebar-new-tab".into(), theme, cx)
            .when(is_compact, |button| {
                button
                    .w(px(button_width))
                    .when(self.profile_menu, |button| button.bg(tb.card_hover))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|view, _: &MouseDownEvent, _window, cx| {
                            view.toggle_profile_menu(cx);
                        }),
                    )
            });
        let header = div()
            .flex_none()
            .h(px(TOP_BAR_HEIGHT))
            .pl(px(header_left))
            .pr(px(header_right))
            .flex()
            .items_center()
            .gap(px(header_gap))
            .child(cycle)
            .when(!is_compact, |row| {
                row.child(div().flex_1().h_full().flex().when(can_drag_window, |spacer| {
                    spacer.child(caption_spacer(2))
                }))
            })
            .child(new_tab)
            .when(!is_compact, |row| {
                row.child(self.profile_menu_button("sidebar-profile-menu".into(), theme, cx))
            });

        if is_compact {
            let mut tab_list = div()
                .id(ElementId::named_usize("sidebar-compact-tab-list", 0))
                .flex_1()
                .min_h(px(0.0))
                .w(relative(1.0))
                .flex()
                .flex_col()
                .gap(tab_gap)
                .pl(px(6.0))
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
                    .pr(px(6.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_l(px(TAB_RADIUS))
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
                        .when(self.tab_is_dragging && self.tab_drag_origin == Some(key), |tile| tile.cursor_grabbing())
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

                tile = tile.child(
                    icons::icon(icon).size(px(TAB_ICON_SIZE)).text_color(icon_color),
                );

                if is_hovered && !motion.closing {
                    tile = tile.child(
                        tab_close_button(
                            ElementId::named_usize("sidebar-compact-close-btn", key.element_index()),
                            theme,
                        )
                        .absolute()
                        .top(px((TAB_HEIGHT - TAB_CLOSE_SIZE) / 2.0))
                        .right(px(2.0))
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
                .pr(px(10.0))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .rounded_l(px(TAB_RADIUS))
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

            tab_row = tab_row
                .child(
                    div()
                        .flex_none()
                        .child(icons::icon(icon).size(px(TAB_ICON_SIZE)).text_color(pill_icon)),
                )
                .child(tab_label(label));

            if !motion.closing {
                let close_alpha = if active {
                    motion.close_hover_progress.clamp(0.6, 1.0)
                } else {
                    motion.close_hover_progress.clamp(0.0, 1.0)
                };
                tab_row = tab_row.child(
                    tab_close_button(
                        ElementId::named_usize("sidebar-tab-close", key.element_index()),
                        theme,
                    )
                    .opacity(close_alpha)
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
