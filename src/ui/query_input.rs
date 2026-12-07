use std::ops::Range;

use gpui::prelude::*;
use gpui::{Context, Div, FocusHandle, UTF16Selection, canvas, div, px};

use crate::theme::Theme;
use crate::view::AtlasView;
use crate::view::input::{QueryInputHandler, QueryTarget};

#[derive(Default)]
pub(crate) struct QueryInput {
    text: String,
    composition: Option<Composition>,
}

struct Composition {
    text: String,
    replacement: Range<usize>,
    selection: Range<usize>,
}

impl QueryInput {
    pub(crate) fn text(&self) -> &str {
        &self.text
    }

    pub(crate) fn set(&mut self, text: String) {
        self.text = text;
        self.composition = None;
    }

    pub(crate) fn backspace(&mut self) -> bool {
        self.text.pop().is_some()
    }

    pub(crate) fn cancel_composition(&mut self) {
        self.composition = None;
    }

    fn replacement(&self, range: Option<Range<usize>>) -> Range<usize> {
        if let Some(composition) = &self.composition {
            return composition.replacement.clone();
        }
        range.map_or(self.text.len()..self.text.len(), |range| {
            let start = byte_offset(&self.text, range.start);
            start..byte_offset(&self.text, range.end).max(start)
        })
    }

    pub(crate) fn commit(&mut self, range: Option<Range<usize>>, text: &str) -> bool {
        let text = text
            .chars()
            .filter(|ch| !ch.is_control())
            .collect::<String>();
        let replacement = self.replacement(range);
        self.cancel_composition();
        if self.text[replacement.clone()] == text {
            return false;
        }
        self.text.replace_range(replacement, &text);
        true
    }

    pub(crate) fn mark(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selection: Option<Range<usize>>,
    ) {
        let end = text.encode_utf16().count();
        self.composition = (!text.is_empty()).then(|| {
            let selection = selection.unwrap_or(end..end);
            let start = selection.start.min(end);
            Composition {
                text: text.to_owned(),
                replacement: self.replacement(range),
                selection: start..selection.end.clamp(start, end),
            }
        });
    }

    pub(crate) fn marked_range(&self) -> Option<Range<usize>> {
        let composition = self.composition.as_ref()?;
        let start = self.text[..composition.replacement.start]
            .encode_utf16()
            .count();
        Some(start..start + composition.text.encode_utf16().count())
    }

    pub(crate) fn selection(&self) -> UTF16Selection {
        let range = if let Some(composition) = &self.composition {
            let start = self.text[..composition.replacement.start]
                .encode_utf16()
                .count();
            start + composition.selection.start..start + composition.selection.end
        } else {
            let end = self.text.encode_utf16().count();
            end..end
        };
        UTF16Selection {
            range,
            reversed: false,
        }
    }

    pub(crate) fn text_for_range(
        &self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
    ) -> String {
        let mut text = self.text.clone();
        if let Some(composition) = &self.composition {
            text.replace_range(composition.replacement.clone(), &composition.text);
        }
        let start = byte_offset(&text, range.start);
        let end = byte_offset(&text, range.end).max(start);
        *adjusted = Some(text[..start].encode_utf16().count()..text[..end].encode_utf16().count());
        text[start..end].to_owned()
    }

    pub(crate) fn render(
        &self,
        placeholder: &'static str,
        theme: &Theme,
        focus: &FocusHandle,
        target: QueryTarget,
        caret_visible: bool,
        cx: &Context<AtlasView>,
    ) -> Div {
        let focus = focus.clone();
        let entity = cx.entity();
        let caret = div()
            .w(px(1.0))
            .h(px(15.0))
            .flex_none()
            .when(caret_visible, |caret| caret.bg(theme.accent))
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, cx| {
                        window.handle_input(
                            &focus,
                            QueryInputHandler {
                                view: entity,
                                target,
                                caret: bounds,
                            },
                            cx,
                        );
                    },
                )
                .size_full(),
            );
        let text = |value: &str| {
            div()
                .flex_none()
                .whitespace_nowrap()
                .child(value.to_owned())
        };
        let row = div()
            .flex()
            .items_center()
            .min_w(px(0.0))
            .overflow_hidden()
            .text_color(theme.chrome_fg_active);
        if let Some(composition) = &self.composition {
            let caret_byte = byte_offset(&composition.text, composition.selection.end);
            row.justify_end()
                .child(text(&self.text[..composition.replacement.start]))
                .child(text(&composition.text[..caret_byte]).underline())
                .child(caret)
                .child(text(&composition.text[caret_byte..]).underline())
                .child(text(&self.text[composition.replacement.end..]))
        } else if self.text.is_empty() {
            row.child(caret).child(
                div()
                    .min_w(px(0.0))
                    .truncate()
                    .text_color(theme.chrome_fg)
                    .child(placeholder),
            )
        } else {
            row.justify_end().child(text(&self.text)).child(caret)
        }
    }
}

fn byte_offset(text: &str, offset: usize) -> usize {
    let mut units = 0;
    for (byte, ch) in text.char_indices() {
        units += ch.len_utf16();
        if units > offset {
            return byte;
        }
    }
    text.len()
}

#[cfg(test)]
mod tests {
    use super::QueryInput;

    #[test]
    fn chinese_composition_stays_out_of_the_query_until_committed() {
        let mut input = QueryInput::default();
        input.set("🙂".into());
        input.mark(None, "zhong", Some(2..2));
        assert_eq!(input.text(), "🙂");
        assert_eq!(input.marked_range(), Some(2..7));
        assert_eq!(input.selection().range, 4..4);
        assert!(input.commit(None, "中文"));
        assert_eq!(input.text(), "🙂中文");
        assert_eq!(input.marked_range(), None);
        assert!(input.commit(Some(0..2), ""));
        assert_eq!(input.text(), "中文");
    }
}
