use gpui::prelude::*;
use gpui::{
    App, Bounds, Context, Pixels, Point, Render, ScrollHandle, Size, Window,
    WindowBackgroundAppearance, WindowBounds, WindowHandle, WindowKind, WindowOptions, div, point,
    px, size,
};

use crate::icons;
use crate::platform::DesktopPoint;
use crate::platform::rounded_corners::{configure_tab_drag_preview, move_tab_drag_preview};
use crate::theme::Theme;

use super::AtlasView;
use super::tabs::{TabEntry, TabKey, tab_scroll_child_index};

#[derive(Clone, Copy)]
pub(super) struct DragCandidate {
    pub key: TabKey,
    pub start: Point<Pixels>,
    pub preview_size: Size<Pixels>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct DropPosition {
    pub before: Option<TabKey>,
    pub marker: Bounds<Pixels>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct DropTarget {
    pub window: WindowHandle<AtlasView>,
    pub position: DropPosition,
}

pub(super) struct DragPreview {
    label: String,
    icon: &'static str,
    theme: Theme,
    size: Size<Pixels>,
}

impl Render for DragPreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let compact = self.size.width < px(80.0);
        div()
            .size_full()
            .max_w(self.size.width)
            .max_h(self.size.height)
            .flex()
            .items_center()
            .when(compact, |preview| preview.justify_center())
            .gap(px(8.0))
            .px(px(10.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(self.theme.accent)
            .bg(self.theme.elevated_bg)
            .font_family("Segoe UI")
            .text_size(px(13.0))
            .text_color(self.theme.fg)
            .opacity(0.92)
            .child(
                icons::icon(self.icon)
                    .size(px(16.0))
                    .text_color(self.theme.accent),
            )
            .when(!compact, |preview| {
                preview.child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .truncate()
                        .child(self.label.clone()),
                )
            })
    }
}

fn insertion_position(
    strip: Bounds<Pixels>,
    horizontal: bool,
    pointer: Point<Pixels>,
    items: impl IntoIterator<Item = (TabKey, Bounds<Pixels>)>,
) -> DropPosition {
    let mut before = None;
    let mut edge = if horizontal {
        strip.left()
    } else {
        strip.top()
    };
    for (key, bounds) in items {
        let (coordinate, start, end) = if horizontal {
            (pointer.x, bounds.left(), bounds.right())
        } else {
            (pointer.y, bounds.top(), bounds.bottom())
        };
        if coordinate < start + (end - start) / 2.0 {
            before = Some(key);
            edge = start;
            break;
        }
        edge = end;
    }
    let gap = px(2.0);
    let inset = px(5.0);
    let marker = if horizontal {
        Bounds::new(
            point(
                edge.clamp(strip.left(), strip.right() - gap),
                strip.top() + inset,
            ),
            size(gap, (strip.size.height - inset * 2.0).max(gap)),
        )
    } else {
        Bounds::new(
            point(
                strip.left() + inset,
                edge.clamp(strip.top(), strip.bottom() - gap),
            ),
            size((strip.size.width - inset * 2.0).max(gap), gap),
        )
    };
    DropPosition { before, marker }
}

impl AtlasView {
    fn tab_strip(&self) -> Option<(&ScrollHandle, bool, bool)> {
        if self.top_bar_visible() {
            Some((&self.tab_bar_scroll_handle, true, true))
        } else if self.sidebar_visible() {
            Some((
                &self.sidebar_scroll_handle,
                false,
                self.sidebar_current_width.round() >= 100.0,
            ))
        } else {
            None
        }
    }

    pub(super) fn tab_drag_preview_size(&self, key: TabKey) -> Size<Pixels> {
        let measured = self.tab_strip().and_then(|(scroll, _, separators)| {
            let index = self.tab_entries().iter().position(|entry| entry.key() == key)?;
            let bounds = scroll.bounds_for_item(tab_scroll_child_index(index, separators))?;
            (bounds.size.width > px(0.0) && bounds.size.height > px(0.0)).then_some(bounds.size)
        });
        measured.unwrap_or_else(|| {
            if self.sidebar_visible() {
                size(px(self.sidebar_current_width), px(super::tab_bar::TAB_HEIGHT))
            } else {
                size(px(128.0), px(super::tab_bar::TAB_HEIGHT))
            }
        })
    }

    fn tab_insertion_at(&self, pointer: Point<Pixels>) -> Option<DropPosition> {
        if !self.can_drag_window() {
            return None;
        }
        let (scroll, horizontal, separators) = self.tab_strip()?;
        let strip = scroll.bounds();
        if !strip.contains(&pointer) || strip.size.width < px(2.0) || strip.size.height < px(2.0) {
            return None;
        }
        let offset = scroll.offset();
        let items = self
            .tab_entries()
            .into_iter()
            .enumerate()
            .filter_map(|(index, entry)| {
                if entry.motion().closing {
                    return None;
                }
                let bounds = scroll.bounds_for_item(tab_scroll_child_index(index, separators))?;
                Some((
                    entry.key(),
                    Bounds::new(bounds.origin + offset, bounds.size),
                ))
            });
        Some(insertion_position(strip, horizontal, pointer, items))
    }

    pub(super) fn tab_drop_target(&self, point: DesktopPoint, cx: &App) -> Option<DropTarget> {
        cx.windows()
            .into_iter()
            .filter(|window| *window != self.window)
            .filter_map(|window| window.downcast::<Self>())
            .find_map(|window| {
                let view = window.read(cx).ok()?;
                let point = view.native.position_under_pointer(point)?;
                Some(DropTarget {
                    window,
                    position: view.tab_insertion_at(point)?,
                })
            })
    }

    pub(super) fn update_tab_drag_feedback(
        &mut self,
        position: Option<DesktopPoint>,
        target: Option<DropTarget>,
        cx: &mut Context<Self>,
    ) {
        if self.tab_drop_target != target {
            if let Some(previous) = self.tab_drop_target.take() {
                if target.is_none_or(|target| target.window != previous.window) {
                    let _ = previous.window.update(cx, |view, _, cx| {
                        view.tab_drop_marker = None;
                        cx.notify();
                    });
                }
            }
            if let Some(target) = target {
                let _ = target.window.update(cx, |view, _, cx| {
                    view.tab_drop_marker = Some(target.position.marker);
                    cx.notify();
                });
            }
            self.tab_drop_target = target;
        }
        if let Some(preview) = self.tab_drag_preview {
            let _ = preview.update(cx, |_, window, _| move_tab_drag_preview(window, position));
            return;
        }
        let (Some(position), Some(DragCandidate { key: TabKey::Terminal(id), preview_size, .. })) =
            (position, self.tab_drag_candidate)
        else {
            return;
        };
        let Some(tab) = self.tabs.iter().find(|tab| tab.id == id) else {
            return;
        };
        let entry = TabEntry::Terminal(tab);
        let preview = DragPreview {
            label: entry.label(),
            icon: entry.icon(),
            theme: self.theme.clone(),
            size: preview_size,
        };
        let bounds = Bounds::centered(None, preview_size, cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: None,
            kind: WindowKind::PopUp,
            focus: false,
            show: false,
            is_resizable: false,
            is_movable: false,
            is_minimizable: false,
            window_background: WindowBackgroundAppearance::Transparent,
            ..Default::default()
        };
        if let Ok(handle) = cx.open_window(options, |_, cx| cx.new(|_| preview)) {
            let shown = handle.update(cx, |_, window, _| {
                if configure_tab_drag_preview(window, preview_size) {
                    move_tab_drag_preview(window, Some(position));
                    true
                } else {
                    window.remove_window();
                    false
                }
            });
            if shown.unwrap_or(false) {
                self.tab_drag_preview = Some(handle);
            }
        }
    }

    pub(super) fn clear_tab_drag_feedback(&mut self, cx: &mut Context<Self>) {
        let preview = self.tab_drag_preview.take();
        let target = self.tab_drop_target.take();
        if preview.is_some() || target.is_some() {
            cx.defer(move |cx| {
                if let Some(preview) = preview {
                    let _ = preview.update(cx, |_, window, _| window.remove_window());
                }
                if let Some(target) = target {
                    let _ = target.window.update(cx, |view, _, cx| {
                        view.tab_drop_marker = None;
                        cx.notify();
                    });
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn insertion_follows_the_midpoints_of_tabs_and_respects_sidebar_direction() {
        let tab = TabKey::Terminal(7);
        let strip = Bounds::new(point(px(80.0), px(0.0)), size(px(320.0), px(40.0)));
        let item = Bounds::new(strip.origin, size(px(100.0), px(40.0)));
        assert_eq!(
            insertion_position(strip, true, point(px(119.0), px(20.0)), [(tab, item)]).before,
            Some(tab)
        );
        assert_eq!(
            insertion_position(strip, true, point(px(151.0), px(20.0)), [(tab, item)]).before,
            None
        );

        let strip = Bounds::new(point(px(0.0), px(38.0)), size(px(52.0), px(600.0)));
        let item = Bounds::new(strip.origin, size(px(52.0), px(32.0)));
        assert_eq!(
            insertion_position(strip, false, point(px(25.0), px(69.0)), [(tab, item)])
                .marker
                .top(),
            px(70.0)
        );
    }
}
