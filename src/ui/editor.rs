//! Default editor selector and custom argument controls.

use gpui::prelude::*;
use gpui::{AnyElement, ClickEvent, ClipboardItem, Context, KeyDownEvent, Window, div, px};

use crate::editor::{self, CUSTOM, NOTEPAD, SYSTEM};
use crate::theme::Theme;
use crate::view::AtlasView;

use super::controls::{picker_button, picker_choice, picker_grid};

pub(crate) struct ArgumentDraft {
    text: String,
    cursor: usize,
    all_selected: bool,
    invalid: bool,
}

impl ArgumentDraft {
    fn insert(&mut self, text: &str) {
        if self.all_selected {
            self.text.clear();
            self.cursor = 0;
            self.all_selected = false;
        }
        self.text.insert_str(self.cursor, text);
        self.cursor += text.len();
        self.invalid = false;
    }

    fn previous(&self) -> usize {
        self.text[..self.cursor]
            .char_indices()
            .next_back()
            .map_or(0, |(i, _)| i)
    }

    fn next(&self) -> usize {
        self.text[self.cursor..]
            .chars()
            .next()
            .map_or(self.cursor, |ch| self.cursor + ch.len_utf8())
    }
}

impl AtlasView {
    fn select_editor(&mut self, id: &str, cx: &mut Context<Self>) {
        self.app_settings.default_editor = id.to_owned();
        self.editor_picker_open = false;
        self.editor_arguments_draft = None;
        self.sync_and_save_settings();
        cx.notify();
    }

    fn pick_custom_editor(cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let picked = smol::unblock(|| {
                let dialog = rfd::FileDialog::new().set_title("Choose a code editor");
                #[cfg(windows)]
                let dialog = dialog.add_filter("Executable", &["exe"]);
                dialog.pick_file()
            })
            .await;
            if let Some(path) = picked {
                let _ = this.update(cx, |view, cx| {
                    if !editor::is_custom_executable(&path) {
                        view.show_update_toast(
                            "Choose an existing editor executable.".into(),
                            false,
                            cx,
                        );
                        return;
                    }
                    if view.app_settings.custom_editor_path.as_ref() != Some(&path) {
                        view.app_settings.custom_editor_arguments.clear();
                    }
                    view.app_settings.custom_editor_path = Some(path);
                    view.select_editor(CUSTOM, cx);
                });
            }
        })
        .detach();
    }

    pub(crate) fn render_editor_selector(
        &self,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        picker_button(
            "default-editor-select",
            editor::label(&self.app_settings),
            self.editor_picker_open,
            theme,
        )
        .max_w(px(185.0))
        .on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
            view.editor_picker_open = !view.editor_picker_open;
            if view.editor_picker_open {
                view.editor_choices = None;
                cx.spawn(async move |this, cx| {
                    let choices = smol::unblock(editor::detected_editors).await;
                    let _ = this.update(cx, |view, cx| {
                        view.editor_choices = Some(choices);
                        cx.notify();
                    });
                })
                .detach();
            }
            cx.notify();
        }))
        .into_any_element()
    }

    pub(crate) fn render_editor_options(
        &self,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.editor_picker_open {
            return None;
        }
        let selected = editor::preference_id(&self.app_settings.default_editor);
        let option = |id: &'static str, label: String| {
            picker_choice(id, label, id == selected, theme).on_click(cx.listener(
                move |view, _: &ClickEvent, _, cx| {
                    if id == "choose-editor" {
                        view.editor_picker_open = false;
                        Self::pick_custom_editor(cx);
                        cx.notify();
                    } else {
                        view.select_editor(id, cx);
                    }
                },
            ))
        };
        let mut list = picker_grid(theme).child(option(SYSTEM, "System Default".into()));
        if cfg!(windows) {
            list = list.child(option(NOTEPAD, "Windows Notepad".into()));
        }
        if let Some(choices) = &self.editor_choices {
            for editor in choices {
                list = list.child(option(editor.id, editor.title.into()));
            }
            if !matches!(selected, SYSTEM | NOTEPAD | CUSTOM)
                && !choices.iter().any(|editor| editor.id == selected)
            {
                list = list.child(
                    div()
                        .flex_none()
                        .px(px(8.0))
                        .py(px(4.0))
                        .text_size(px(12.0))
                        .text_color(theme.faint_fg)
                        .child(format!(
                            "{} is unavailable",
                            editor::label(&self.app_settings)
                        )),
                );
            }
        } else {
            list = list.child(
                div()
                    .flex_none()
                    .px(px(8.0))
                    .py(px(4.0))
                    .text_size(px(12.0))
                    .text_color(theme.faint_fg)
                    .child("Detecting editors…"),
            );
        }
        if let Some(path) = &self.app_settings.custom_editor_path {
            let name = path.file_stem().map_or_else(
                || "Custom Editor".into(),
                |name| name.to_string_lossy().into_owned(),
            );
            list = list.child(option(CUSTOM, name));
        }
        list = list.child(option("choose-editor", "Choose Other Editor…".into()));
        Some(list.into_any_element())
    }

    fn finish_editor_arguments(&mut self, save: bool, window: &mut Window, cx: &mut Context<Self>) {
        if save && let Some(draft) = &mut self.editor_arguments_draft {
            if editor::parse_custom_arguments(&draft.text).is_err() {
                draft.invalid = true;
                window.focus(&self.editor_arguments_focus);
                cx.notify();
                return;
            }
            self.app_settings.custom_editor_arguments = draft.text.trim().to_owned();
            self.sync_and_save_settings();
        }
        self.editor_arguments_draft = None;
        window.focus(&self.settings_focus);
        cx.notify();
    }

    pub(crate) fn render_editor_arguments(
        &self,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if editor::preference_id(&self.app_settings.default_editor) != CUSTOM {
            return None;
        }
        let (path, arguments) = (
            &self.app_settings.custom_editor_path,
            &self.app_settings.custom_editor_arguments,
        );
        let display_path = path.as_deref().map_or_else(
            || "Choose an editor executable".into(),
            |path| path.display().to_string(),
        );
        let row = div()
            .flex()
            .items_center()
            .gap(px(12.0))
            .child(
                div()
                    .min_w(px(0.0))
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap(px(3.0))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(13.0))
                            .text_color(theme.chrome_fg_active)
                            .child(display_path),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(12.0))
                            .text_color(theme.faint_fg)
                            .child(if arguments.is_empty() {
                                "Pass the file path".into()
                            } else {
                                arguments.clone()
                            }),
                    ),
            )
            .child(
                div()
                    .id("edit-editor-arguments")
                    .h(px(28.0))
                    .px(px(8.0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .rounded(px(5.0))
                    .bg(theme.soft_bg)
                    .text_size(px(12.0))
                    .text_color(theme.chrome_fg_active)
                    .cursor_pointer()
                    .child("Edit Arguments…")
                    .on_click(cx.listener(|view, _: &ClickEvent, window, cx| {
                        let text = view.app_settings.custom_editor_arguments.clone();
                        view.editor_arguments_draft = Some(ArgumentDraft {
                            cursor: text.len(),
                            text,
                            all_selected: false,
                            invalid: false,
                        });
                        window.focus(&view.editor_arguments_focus);
                        cx.notify();
                    })),
            );
        let mut details = div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .px(px(20.0))
            .pb(px(14.0))
            .child(row);
        if let Some(draft) = &self.editor_arguments_draft {
            let (before, after) = draft.text.split_at(draft.cursor);
            let field = div()
                .id("editor-argument-field")
                .h(px(30.0))
                .px(px(8.0))
                .flex()
                .items_center()
                .overflow_hidden()
                .rounded(px(5.0))
                .border_1()
                .border_color(theme.accent)
                .bg(theme.soft_bg)
                .text_size(px(13.0))
                .text_color(theme.chrome_fg_active)
                .track_focus(&self.editor_arguments_focus)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .flex_none()
                        .when(draft.all_selected, |text| text.bg(theme.card_active))
                        .child(before.to_owned())
                        .when(!draft.all_selected, |text| {
                            text.child(div().w(px(1.0)).h(px(16.0)).bg(theme.accent))
                        })
                        .child(after.to_owned()),
                )
                .on_click(cx.listener(|view, _: &ClickEvent, window, _| {
                    window.focus(&view.editor_arguments_focus)
                }))
                .on_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                    cx.stop_propagation();
                    let key = &event.keystroke;
                    if matches!(key.key.as_str(), "enter" | "escape" | "esc") {
                        view.finish_editor_arguments(key.key == "enter", window, cx);
                        return;
                    }
                    let Some(draft) = view.editor_arguments_draft.as_mut() else {
                        return;
                    };
                    if key.modifiers.control || key.modifiers.platform {
                        match key.key.to_ascii_lowercase().as_str() {
                            "a" => draft.all_selected = true,
                            "c" | "x" if draft.all_selected => {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    draft.text.clone(),
                                ));
                                if key.key.eq_ignore_ascii_case("x") {
                                    draft.insert("");
                                }
                            }
                            "v" => {
                                if let Some(text) =
                                    cx.read_from_clipboard().and_then(|clip| clip.text())
                                {
                                    draft.insert(&text.replace(['\r', '\n'], " "));
                                }
                            }
                            _ => {}
                        }
                    } else if !key.modifiers.alt {
                        match key.key.as_str() {
                            "home" => {
                                draft.cursor = 0;
                                draft.all_selected = false;
                            }
                            "end" => {
                                draft.cursor = draft.text.len();
                                draft.all_selected = false;
                            }
                            "left" => {
                                draft.cursor = if draft.all_selected {
                                    0
                                } else {
                                    draft.previous()
                                };
                                draft.all_selected = false;
                            }
                            "right" => {
                                draft.cursor = if draft.all_selected {
                                    draft.text.len()
                                } else {
                                    draft.next()
                                };
                                draft.all_selected = false;
                            }
                            "backspace" | "delete" if draft.all_selected => draft.insert(""),
                            "backspace" => {
                                let start = draft.previous();
                                draft.text.replace_range(start..draft.cursor, "");
                                draft.cursor = start;
                                draft.invalid = false;
                            }
                            "delete" => {
                                draft.text.replace_range(draft.cursor..draft.next(), "");
                                draft.invalid = false;
                            }
                            _ => {
                                if let Some(text) = key
                                    .key_char
                                    .as_deref()
                                    .filter(|s| !s.chars().any(char::is_control))
                                {
                                    draft.insert(text);
                                } else if key.key == "space" {
                                    draft.insert(" ");
                                } else if key.key.chars().count() == 1 {
                                    draft.insert(&key.key);
                                }
                            }
                        }
                    }
                    cx.notify();
                }));
            let buttons = [("Save", true), ("Cancel", false)].map(|(label, save)| {
                let hover = theme.card_hover;
                div()
                    .id(label)
                    .h(px(28.0))
                    .px(px(8.0))
                    .flex()
                    .items_center()
                    .rounded(px(5.0))
                    .bg(theme.soft_bg)
                    .text_size(px(12.0))
                    .text_color(theme.chrome_fg_active)
                    .hover(move |style| style.bg(hover))
                    .cursor_pointer()
                    .child(label)
                    .on_click(cx.listener(move |view, _: &ClickEvent, window, cx| {
                        view.finish_editor_arguments(save, window, cx);
                    }))
            });
            details = details
                .child(field)
                .child(div().text_size(px(12.0)).text_color(theme.faint_fg).child(
                    if draft.invalid {
                        "Close the quotes in the arguments before saving."
                    } else {
                        "Use {file}, {line}, or {column} as needed. Unspecified positions use 1."
                    },
                ))
                .child(div().flex().gap(px(6.0)).children(buttons));
        }
        Some(details.into_any_element())
    }

    pub(crate) fn open_with_editor(
        &mut self,
        request: impl FnOnce(&crate::config::AppSettingsFile) -> editor::OpenResult + Send + 'static,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let settings = self.app_settings.clone();
        let (tx, rx) = smol::channel::bounded(1);
        if let Err(error) = std::thread::Builder::new()
            .name("atlas-editor-open".into())
            .spawn(move || {
                let _ = tx.try_send(request(&settings));
            })
        {
            self.show_update_toast(
                format!("Could not start editor launcher. {error}"),
                false,
                cx,
            );
            return;
        }
        cx.spawn_in(window, async move |this, cx| {
            let message = match rx.recv().await {
                Ok(Ok(None)) => return,
                Ok(Ok(Some(profile))) => {
                    let cwd = match &profile {
                        crate::session::Profile::Neovim(file) => {
                            file.path.parent().map(std::path::Path::to_owned)
                        }
                        _ => None,
                    };
                    let _ = cx.update(|window, cx| {
                        this.update(cx, |view, cx| {
                            view.new_tab_with_cwd(profile, cwd, cx);
                            view.focus_main(window);
                        })
                    });
                    return;
                }
                Ok(Err(error)) => error.to_string(),
                Err(_) => "The editor launcher stopped before finishing.".into(),
            };
            let _ = this.update(cx, |view, cx| {
                view.show_update_toast(message, false, cx);
            });
        })
        .detach();
    }
}
