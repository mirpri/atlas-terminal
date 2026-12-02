//! "About Atlas+" tab and Settings view.

use gpui::prelude::*;
use gpui::{
    div, px, relative, rgba, AnyElement, ClickEvent, Context, ElementId, FontWeight,
    IntoElement, Rgba,
};

use crate::icons;
use crate::theme::Theme;
use crate::view::AtlasView;

impl AtlasView {
    pub fn render_about_tab_page(
        &self,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let lum = 0.2126 * theme.elevated_bg.r
            + 0.7152 * theme.elevated_bg.g
            + 0.0722 * theme.elevated_bg.b;
        let is_dark = lum < 0.45;
        let sc_back_bg = if is_dark { rgba(0xFFFFFF0F) } else { rgba(0x0000000C) };
        let sc_back_border = if is_dark { rgba(0xFFFFFF20) } else { rgba(0x00000018) };

        div()
            .id(ElementId::named_usize("about-tab-root", 0))
            .flex_1()
            .w(relative(1.0))
            .h(relative(1.0))
            .min_h(px(0.0))
            .flex()
            .flex_col()
            .items_center()
            .overflow_hidden()
            .child(
                div()
                    .w(relative(1.0))
                    .max_w(px(720.0))
                    .px(px(28.0))
                    .pt(px(28.0))
                    .pb(px(14.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(18.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.chrome_fg_active)
                            .child("About"),
                    )
                    .child(
                        div()
                            .id(ElementId::named_usize("about-tab-back", 0))
                            .h(px(28.0))
                            .px(px(10.0))
                            .rounded(px(6.0))
                            .bg(sc_back_bg)
                            .border_1()
                            .border_color(sc_back_border)
                            .hover(move |s| s.bg(theme.card_hover))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                icons::icon(icons::CHEVRON_LEFT)
                                    .size(px(12.0))
                                    .text_color(theme.chrome_fg_active),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(theme.chrome_fg_active)
                                    .child("Back"),
                            )
                            .on_click(cx.listener(|view, _: &ClickEvent, window, cx| {
                                view.close_about(window, cx);
                            })),
                    ),
            )
            .child(
                div()
                    .w(relative(1.0))
                    .max_w(px(720.0))
                    .px(px(28.0))
                    .child(self.render_about_settings_page(theme, is_dark, cx)),
            )
            .into_any_element()
    }

    pub fn render_about_settings_page(
        &self,
        theme: &Theme,
        _is_dark: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let version = env!("CARGO_PKG_VERSION");
        let arch = if cfg!(target_arch = "aarch64") {
            "Windows ARM64 (aarch64)"
        } else {
            "Windows x64 (x86_64)"
        };

        let info_row = |label: &'static str, value: &'static str, is_last: bool| -> AnyElement {
            let mut row = div()
                .px(px(14.0))
                .py(px(8.0))
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_x(px(12.0))
                .gap_y(px(2.0));
            if !is_last {
                row = row.border_b_1().border_color(theme.hairline);
            }
            row.child(
                div()
                    .text_size(px(13.0))
                    .text_color(theme.chrome_fg)
                    .child(label),
            )
            .child(
                div()
                    .text_size(px(13.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.chrome_fg_active)
                    .child(value),
            )
            .into_any_element()
        };

        div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .w(relative(1.0))
            .child(
                div()
                    .p(px(14.0))
                    .rounded(px(8.0))
                    .bg(theme.elevated_bg)
                    .border_1()
                    .border_color(theme.elevated_border)
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .size(px(36.0))
                                    .flex_none()
                                    .rounded(px(8.0))
                                    .bg(Rgba { a: 0.14, ..theme.accent })
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        icons::icon(icons::ATLAS_MARK)
                                            .size(px(22.0))
                                            .text_color(theme.accent),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(3.0))
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap(px(8.0))
                                            .child(
                                                div()
                                                    .text_size(px(16.0))
                                                    .font_weight(FontWeight::BOLD)
                                                    .text_color(theme.chrome_fg_active)
                                                    .child("Atlas+"),
                                            )
                                            .child(
                                                div()
                                                    .px(px(7.0))
                                                    .py(px(2.0))
                                                    .rounded(px(4.0))
                                                    .bg(Rgba { a: 0.15, ..theme.accent })
                                                    .text_size(px(11.5))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(theme.accent)
                                                    .child(format!("v{version}")),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.5))
                                            .text_color(theme.chrome_fg)
                                            .child("Fast, GPU-accelerated native terminal for Windows"),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .id(ElementId::named_usize("about-gh-link", 0))
                            .h(px(28.0))
                            .px(px(10.0))
                            .rounded(px(6.0))
                            .border_1()
                            .border_color(theme.elevated_border)
                            .hover(move |s| s.bg(theme.card_hover))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .child(
                                icons::icon(icons::LINK)
                                    .size(px(12.0))
                                    .text_color(theme.chrome_fg_active),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(theme.chrome_fg_active)
                                    .child("GitHub"),
                            )
                            .on_click(cx.listener(|_, _: &ClickEvent, _window, cx| {
                                crate::url::open_url("https://github.com/mirpri/atlas-terminal");
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .rounded(px(8.0))
                    .bg(theme.elevated_bg)
                    .border_1()
                    .border_color(theme.elevated_border)
                    .flex()
                    .flex_col()
                    .child(info_row("Version", version, false))
                    .child(info_row("Architecture", arch, false))
                    .child(info_row("Renderer", "GPUI (DirectX) · alacritty_terminal", false))
                    .child(info_row("Upstream", "akrram0/atlas-terminal", false))
                    .child(info_row("License", "MIT", true)),
            )
            .into_any_element()
    }
}
