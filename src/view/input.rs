//! Keyboard chords, mouse drag selection, coordinate hit-testing, and clipboard bridging.

use std::ops::Range;

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::TermMode;
use gpui::{
    App, Bounds, ClipboardItem, Context, Entity, EntityInputHandler, InputHandler, Keystroke,
    Pixels, Rgba, UTF16Selection, Window, px,
};

use crate::config::{
    AppSettingsFile, format_keystroke_chord, pretty_shortcut, ACTION_CLEAR_SCROLLBACK,
    ACTION_CLOSE_TAB, ACTION_COPY, ACTION_FIND, ACTION_FOCUS_NEXT_PANE, ACTION_FOCUS_PREV_PANE,
    ACTION_FULLSCREEN, ACTION_NEW_TAB, ACTION_NEW_WINDOW, ACTION_NEXT_TAB, ACTION_OPEN_SETTINGS, ACTION_OPEN_URL_PICKER,
    ACTION_PALETTE, ACTION_PASTE, ACTION_PREV_TAB, ACTION_SHOW_TOP_BAR, ACTION_SCROLL_LINE_DOWN, ACTION_SCROLL_LINE_UP,
    ACTION_SCROLL_PAGE_DOWN, ACTION_SCROLL_PAGE_UP,
    ACTION_SCROLL_TO_BOTTOM, ACTION_SCROLL_TO_TOP, ACTION_SELECT_ALL, ACTION_SPLIT_HORIZONTAL,
    ACTION_SPLIT_VERTICAL, ACTION_TOGGLE_MAXIMIZE, ACTION_TOGGLE_SIDEBAR,
    ACTION_NEXT_THEME, ACTION_PREV_THEME, ACTION_TOGGLE_DARK_LIGHT, ACTION_ZOOM_IN,
    ACTION_ZOOM_OUT, ACTION_ZOOM_RESET, ACTION_PROFILE_MENU, ACTION_TOGGLE_SPLIT_LAYOUT,
    ACTION_FOCUS_PANE_ABOVE, ACTION_FOCUS_PANE_BELOW, ACTION_SHRINK_PANE,
    ACTION_GROW_PANE, ACTION_RESTART_EXITED_PANE, NUMBERED_TAB_ACTIONS,
};
use crate::keymap;
use crate::session::Profile;
use crate::theme::Theme;
use crate::tiling::Direction;
use crate::ui::query_input::QueryInput;
use crate::url::DetectedUrl;
use crate::workspace::{Pane, SplitAxis};

use super::AtlasView;

fn shortcut_action(
    settings: &AppSettingsFile,
    chord: &str,
    settings_open: bool,
    pane_exited: bool,
) -> Option<&'static str> {
    if chord.is_empty() {
        return None;
    }

    let window_actions = [
        ACTION_OPEN_SETTINGS, ACTION_PALETTE, ACTION_NEXT_TAB, ACTION_PREV_TAB,
        ACTION_NEW_TAB, ACTION_CLOSE_TAB, ACTION_FIND,
    ];
    let layout_action = match settings.tab_bar_position.as_str() {
        "sidebar" => Some(ACTION_TOGGLE_SIDEBAR),
        "borderless" => Some(ACTION_SHOW_TOP_BAR),
        _ => None,
    };
    let terminal_actions = [
        ACTION_NEW_WINDOW, ACTION_NEXT_THEME, ACTION_PREV_THEME, ACTION_TOGGLE_DARK_LIGHT,
        ACTION_SPLIT_VERTICAL, ACTION_SPLIT_HORIZONTAL, ACTION_TOGGLE_SPLIT_LAYOUT,
        ACTION_FOCUS_NEXT_PANE, ACTION_FOCUS_PREV_PANE, ACTION_FOCUS_PANE_ABOVE,
        ACTION_FOCUS_PANE_BELOW, ACTION_SHRINK_PANE, ACTION_GROW_PANE,
        ACTION_TOGGLE_MAXIMIZE, ACTION_PROFILE_MENU, ACTION_FULLSCREEN,
        ACTION_CLEAR_SCROLLBACK, ACTION_COPY, ACTION_PASTE, ACTION_ZOOM_IN,
        ACTION_ZOOM_OUT, ACTION_ZOOM_RESET, ACTION_SELECT_ALL, ACTION_SCROLL_LINE_UP,
        ACTION_SCROLL_LINE_DOWN, ACTION_SCROLL_PAGE_UP, ACTION_SCROLL_PAGE_DOWN,
        ACTION_SCROLL_TO_TOP, ACTION_SCROLL_TO_BOTTOM, ACTION_OPEN_URL_PICKER,
    ];

    window_actions
        .into_iter()
        .chain(layout_action)
        .chain(terminal_actions.into_iter().filter(|_| !settings_open))
        .chain(NUMBERED_TAB_ACTIONS.iter().map(|&(action, _)| action))
        .chain((!settings_open && pane_exited).then_some(ACTION_RESTART_EXITED_PANE))
        .find(|action| settings.shortcuts.get(*action).is_some_and(|binding| binding == chord))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_default_shortcuts_can_be_replaced_and_cleared() {
        let mut settings = AppSettingsFile::default();
        for (action, default) in crate::config::default_shortcuts() {
            settings.tab_bar_position = if action == ACTION_SHOW_TOP_BAR {
                "borderless".to_owned()
            } else {
                "sidebar".to_owned()
            };
            let exited = action == ACTION_RESTART_EXITED_PANE;
            assert_eq!(shortcut_action(&settings, &default, false, exited), Some(action.as_str()));

            settings.shortcuts.insert(action.clone(), "ctrl+n".to_owned());
            assert_eq!(shortcut_action(&settings, "ctrl+n", false, exited), Some(action.as_str()));
            assert_eq!(shortcut_action(&settings, &default, false, exited), None);

            settings.shortcuts.insert(action.clone(), String::new());
            assert_eq!(shortcut_action(&settings, "ctrl+n", false, exited), None);
            assert_eq!(shortcut_action(&settings, &default, false, exited), None);
            settings.shortcuts.insert(action, default);
        }
    }

    #[test]
    fn former_aliases_follow_the_current_action_and_context() {
        let settings = AppSettingsFile::default();
        assert_eq!(shortcut_action(&settings, "ctrl+shift+p", false, false), Some(ACTION_PROFILE_MENU));
        assert_eq!(shortcut_action(&settings, "ctrl+f", true, false), Some(ACTION_FIND));
        for old_alias in ["ctrl+w", "ctrl+v", "alt+h", "shift+up", "ctrl+shift+t"] {
            assert_eq!(shortcut_action(&settings, old_alias, false, false), None);
        }
        assert_eq!(shortcut_action(&settings, "r", false, false), None);
    }
}

impl AtlasView {
    pub(crate) fn paste_text(&mut self, text: &str, cx: &mut Context<Self>) {
        let Some(pane) = self.active_pane() else {
            return;
        };
        let bracketed = pane
            .session
            .borrow()
            .term
            .mode()
            .contains(TermMode::BRACKETED_PASTE);
        let text = text.replace("\r\n", "\r").replace('\n', "\r");
        let mut bytes = Vec::with_capacity(text.len() + 12);
        if bracketed {
            bytes.extend_from_slice(b"\x1b[200~");
        }
        bytes.extend_from_slice(text.as_bytes());
        if bracketed {
            bytes.extend_from_slice(b"\x1b[201~");
        }
        pane.session.borrow_mut().write_bytes(&bytes);
        if !text.is_empty() {
            self.dismiss_borderless_top_bar(cx);
        }
        cx.notify();
    }

    pub(crate) fn paste(&mut self, cx: &mut Context<Self>) {
        if let Some(item) = cx.read_from_clipboard() {
            if let Some(text) = item.text() {
                self.paste_text(&text, cx);
            }
        }
    }

    /// Toggle between Dark and Light mode.
    pub(crate) fn toggle_theme(&mut self, cx: &mut Context<Self>) {
        let is_currently_light = self.theme.is_light();
        let new_mode = if is_currently_light { "dark" } else { "light" };
        self.set_theme_mode(new_mode, cx);
        let preset_name = self.registry.preset(self.theme_id).name.clone();
        let mode_label = if new_mode == "light" { "Light Mode" } else { "Dark Mode" };
        self.show_update_toast(format!("{} ({})", mode_label, preset_name), true, cx);
    }

    /// Cycle to the next theme preset (filtered by current mode support).
    pub fn next_theme(&mut self, cx: &mut Context<Self>) {
        let is_light = match self.theme_mode.as_str() {
            "light" => true,
            "dark" => false,
            _ => crate::theme::is_system_light_mode(),
        };
        let valid_indices: Vec<usize> = (0..self.registry.len())
            .filter(|&i| {
                let p = self.registry.preset(i);
                if is_light { p.supports_light() } else { p.supports_dark() }
            })
            .collect();

        if valid_indices.is_empty() {
            return;
        }

        let current_idx = if is_light { self.theme_light_id } else { self.theme_dark_id };
        let current_pos = valid_indices.iter().position(|&i| i == current_idx).unwrap_or(0);
        let next_idx = valid_indices[(current_pos + 1) % valid_indices.len()];

        if is_light {
            self.set_light_theme(next_idx, cx);
        } else {
            self.set_dark_theme(next_idx, cx);
        }
        let preset = self.registry.preset(next_idx);
        let name = if is_light { preset.light_name() } else { preset.dark_name() };
        let mode_label = if is_light { "Light" } else { "Dark" };
        self.show_update_toast(format!("Theme: {} ({})", name, mode_label), true, cx);
    }

    /// Cycle to the previous theme preset (filtered by current mode support).
    pub fn prev_theme(&mut self, cx: &mut Context<Self>) {
        let is_light = match self.theme_mode.as_str() {
            "light" => true,
            "dark" => false,
            _ => crate::theme::is_system_light_mode(),
        };
        let valid_indices: Vec<usize> = (0..self.registry.len())
            .filter(|&i| {
                let p = self.registry.preset(i);
                if is_light { p.supports_light() } else { p.supports_dark() }
            })
            .collect();

        if valid_indices.is_empty() {
            return;
        }

        let current_idx = if is_light { self.theme_light_id } else { self.theme_dark_id };
        let current_pos = valid_indices.iter().position(|&i| i == current_idx).unwrap_or(0);
        let prev_idx = if current_pos == 0 {
            valid_indices[valid_indices.len() - 1]
        } else {
            valid_indices[current_pos - 1]
        };

        if is_light {
            self.set_light_theme(prev_idx, cx);
        } else {
            self.set_dark_theme(prev_idx, cx);
        }
        let preset = self.registry.preset(prev_idx);
        let name = if is_light { preset.light_name() } else { preset.dark_name() };
        let mode_label = if is_light { "Light" } else { "Dark" };
        self.show_update_toast(format!("Theme: {} ({})", name, mode_label), true, cx);
    }

    /// Set dark theme preset.
    pub(crate) fn set_dark_theme(&mut self, index: usize, cx: &mut Context<Self>) {
        self.theme_dark_id = index.min(self.registry.len() - 1);
        self.app_settings.theme_dark = self.registry.preset(self.theme_dark_id).id.to_string();
        let is_light = match self.theme_mode.as_str() {
            "light" => true,
            "dark" => false,
            _ => crate::theme::is_system_light_mode(),
        };
        if !is_light {
            self.theme_id = self.theme_dark_id;
            let (target, is_dark) = self.registry.resolve(self.theme_id, &self.theme_mode);
            self.theme_transition = Some((self.theme.clone(), target, 0.0));
            self.native.set_dark_mode(is_dark);
        }
        self.sync_and_save_settings();
        cx.notify();
    }

    /// Set light theme preset.
    pub(crate) fn set_light_theme(&mut self, index: usize, cx: &mut Context<Self>) {
        self.theme_light_id = index.min(self.registry.len() - 1);
        self.app_settings.theme_light = self.registry.preset(self.theme_light_id).id.to_string();
        let is_light = match self.theme_mode.as_str() {
            "light" => true,
            "dark" => false,
            _ => crate::theme::is_system_light_mode(),
        };
        if is_light {
            self.theme_id = self.theme_light_id;
            let (target, is_dark) = self.registry.resolve(self.theme_id, &self.theme_mode);
            self.theme_transition = Some((self.theme.clone(), target, 0.0));
            self.native.set_dark_mode(is_dark);
        }
        self.sync_and_save_settings();
        cx.notify();
    }

    /// Apply a registry preset to the active mode.
    #[allow(dead_code)]
    pub(crate) fn set_theme(&mut self, index: usize, cx: &mut Context<Self>) {
        let is_light = match self.theme_mode.as_str() {
            "light" => true,
            "dark" => false,
            _ => crate::theme::is_system_light_mode(),
        };
        if is_light {
            self.set_light_theme(index, cx);
        } else {
            self.set_dark_theme(index, cx);
        }
    }

    pub(crate) fn set_theme_mode(&mut self, mode: &str, cx: &mut Context<Self>) {
        self.theme_mode = mode.to_string();
        let is_light = match self.theme_mode.as_str() {
            "light" => true,
            "dark" => false,
            _ => crate::theme::is_system_light_mode(),
        };
        self.theme_id = if is_light { self.theme_light_id } else { self.theme_dark_id };
        let (target, is_dark) = self.registry.resolve(self.theme_id, &self.theme_mode);
        self.theme_transition = Some((self.theme.clone(), target, 0.0));
        self.native.set_dark_mode(is_dark);
        self.sync_and_save_settings();
        cx.notify();
    }

    pub(crate) fn get_shortcut(&self, action: &str) -> &str {
        self.app_settings
            .shortcuts
            .get(action)
            .map_or("", String::as_str)
    }

    pub(crate) fn shortcut_label(&self, action: &str) -> String {
        pretty_shortcut(self.get_shortcut(action))
    }

    pub fn get_default_profile(&self) -> Profile {
        self.user_profile.default_profile()
    }

    pub fn adjust_font_size(&mut self, new_size: f32, cx: &mut Context<Self>) {
        let clamped = new_size.clamp(8.0, 36.0);
        self.scroll_anim = None;
        self.font_size = clamped;
        self.app_settings.font_size = clamped;
        crate::config::save_app_settings(&self.app_settings);
        if let Some(tab) = self.tabs.get_mut(self.active) {
            tab.font_size = Some(clamped);
            for pane in &mut tab.panes {
                pane.cursor_motion.snap_to(pane.cursor_motion.target_pos);
            }
        }
        self.show_update_toast(format!("Font size: {:.0}px", clamped), true, cx);
        cx.notify();
    }

    pub fn reset_font_size(&mut self, cx: &mut Context<Self>) {
        self.scroll_anim = None;
        let default_sz = crate::config::AppSettingsFile::default().font_size;
        self.font_size = default_sz;
        self.app_settings.font_size = default_sz;
        crate::config::save_app_settings(&self.app_settings);
        if let Some(tab) = self.tabs.get_mut(self.active) {
            tab.font_size = None;
            for pane in &mut tab.panes {
                pane.cursor_motion.snap_to(pane.cursor_motion.target_pos);
            }
        }
        self.show_update_toast(format!("Font size reset: {:.0}px", default_sz), true, cx);
        cx.notify();
    }

    pub fn copy_selection(&self, cx: &mut Context<Self>) {
        if let Some(pane) = self.active_pane() {
            Self::copy_pane_selection(pane, cx);
        }
    }

    fn copy_pane_selection(pane: &Pane, cx: &mut Context<Self>) {
        let text = pane.session.borrow().term.selection_to_string();
        if let Some(text) = text.filter(|text| !text.is_empty()) {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    pub(super) fn finish_mouse_selection(&mut self, cx: &mut Context<Self>) {
        if self.mouse_down_point.take().is_none() {
            return;
        }
        let pane_index = self.mouse_down_pane.take();
        if self.app_settings.copy_on_select
            && let Some(index) = pane_index
            && let Some(pane) = self.active_tab().and_then(|tab| tab.panes.get(index))
        {
            Self::copy_pane_selection(pane, cx);
        }
    }

    pub fn select_all_viewport(&mut self, cx: &mut Context<Self>) {
        if let Some(pane) = self.active_pane() {
            let mut session = pane.session.borrow_mut();
            let offset = session.term.renderable_content().display_offset as i32;
            let screen_lines = session.term.screen_lines() as i32;
            let cols = session.cols.saturating_sub(1);
            let is_alt = session.term.mode().contains(TermMode::ALT_SCREEN);
            let active_lines = if is_alt || offset > 0 || session.max_active_row == 0 {
                screen_lines
            } else {
                (session.max_active_row as i32).min(screen_lines)
            };
            let start = Point::new(Line(0 - offset), Column(0));
            let end = Point::new(Line(active_lines.saturating_sub(1) - offset), Column(cols));
            let mut sel = Selection::new(SelectionType::Simple, start, Side::Left);
            sel.update(end, Side::Right);
            session.term.selection = Some(sel);
            drop(session);
            if self.app_settings.copy_on_select {
                Self::copy_pane_selection(pane, cx);
            }
            cx.notify();
        }
    }

    pub fn open_buffer_urls(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let urls = if let Some(pane) = self.active_pane() {
            crate::url::find_all_urls_in_viewport(&pane.session.borrow().term)
        } else {
            Vec::new()
        };

        if urls.is_empty() {
            self.show_update_toast("No URLs found in visible terminal buffer".to_string(), false, cx);
            return;
        }

        if urls.len() == 1 {
            let u = urls[0].clone();
            self.show_update_toast(format!("Opening {u}"), true, cx);
            crate::url::open_url(&u);
            self.focus_main(window);
        } else {
            self.open_palette(window, cx);
            self.palette_query.set("open link".into());
        }
    }

    pub fn grid_coords_from_mouse(&self, mouse_pos: gpui::Point<Pixels>, pane_ix: usize) -> Option<(usize, usize)> {
        let tab = self.tabs.get(self.active)?;
        let pane = tab.panes.get(pane_ix)?;
        let session = pane.session.borrow();
        let (left, top, cell_width, cell_height) = session.grid_bounds?;
        let mx = f32::from(mouse_pos.x);
        let my = f32::from(mouse_pos.y);
        let cols = session.cols.max(1);
        let rows = session.rows.max(1);
        let col = (((mx - left) / cell_width).floor() as isize + 1).clamp(1, cols as isize) as usize;
        let row = (((my - top) / cell_height).floor() as isize + 1).clamp(1, rows as isize) as usize;
        Some((col, row))
    }

    pub fn point_from_mouse(&self, mouse_pos: gpui::Point<Pixels>, pane_ix: usize) -> Option<(Point, Side)> {
        let tab = self.tabs.get(self.active)?;
        let pane = tab.panes.get(pane_ix)?;
        let session = pane.session.borrow();
        let (left, top, cell_width, cell_height) = session.grid_bounds?;
        let mx = f32::from(mouse_pos.x);
        let my = f32::from(mouse_pos.y);
        let cols = session.cols.max(1);
        let rows = session.rows.max(1);

        let rel_y = my - top;
        let raw_row = (rel_y / cell_height).floor() as isize;
        let screen_row = raw_row.clamp(0, (rows.saturating_sub(1)) as isize) as i32;

        let rel_x = mx - left;
        let raw_col = (rel_x / cell_width).floor() as isize;
        let (col, side) = if raw_col < 0 {
            (0, Side::Left)
        } else if raw_col >= cols as isize {
            (cols.saturating_sub(1), Side::Right)
        } else {
            let c = raw_col as usize;
            let in_cell_x = rel_x - (c as f32 * cell_width);
            let side = if in_cell_x < (cell_width * 0.5) {
                Side::Left
            } else {
                Side::Right
            };
            (c, side)
        };

        let offset = session.term.renderable_content().display_offset as i32;
        let line = Line(screen_row - offset);
        Some((Point::new(line, Column(col)), side))
    }

    pub(super) fn link_at_mouse(pane: &Pane, position: gpui::Point<Pixels>) -> Option<DetectedUrl> {
        let session = pane.session.borrow();
        let (left, top, cell_width, cell_height) = session.grid_bounds?;
        let x = f32::from(position.x) - left;
        let y = f32::from(position.y) - top;
        // Selection can clamp to the nearest cell. Link hit-testing must stay inside the grid.
        if !(0.0..cell_width * session.cols as f32).contains(&x)
            || !(0.0..cell_height * session.rows as f32).contains(&y)
        {
            return None;
        }

        let col = (x / cell_width).floor() as usize;
        let row = (y / cell_height).floor() as i32;
        let offset = session.term.grid().display_offset() as i32;
        crate::url::find_url_at_point(&session.term, Point::new(Line(row - offset), Column(col)))
    }

    pub(super) fn update_link_hover(
        &mut self,
        position: gpui::Point<Pixels>,
        control: bool,
        cx: &mut Context<Self>,
    ) {
        if !control || self.settings_open || self.about_open || self.palette_open
            || self.profile_menu || self.rename_open || self.pending_close_window
            || self.pending_close_tab.is_some()
        {
            self.clear_link_hover(cx);
            return;
        }

        let target = self.active_tab().and_then(|tab| {
            tab.panes.iter().enumerate().find_map(|(index, pane)| {
                if pane.closing || (tab.maximized && index != tab.active_pane) {
                    return None;
                }
                Self::link_at_mouse(pane, position).map(|link| (pane.epoch, link))
            })
        });
        if self.hovered_link != target {
            self.hovered_link = target;
            cx.notify();
        }
    }

    pub(super) fn clear_link_hover(&mut self, cx: &mut Context<Self>) {
        if self.hovered_link.take().is_some() {
            cx.notify();
        }
    }

    #[allow(dead_code)]
    pub fn handle_terminal_right_click(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let copy_text = if let Some(pane) = self.active_pane() {
            let session = pane.session.borrow();
            session.term.selection_to_string()
        } else {
            None
        };

        if let Some(text) = copy_text.filter(|t| !t.is_empty()) {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            if let Some(pane) = self.active_pane() {
                pane.session.borrow_mut().clear_selection();
            }
            cx.notify();
        } else {
            // Paste from clipboard
            self.paste(cx);
            cx.notify();
        }
    }

    pub(crate) fn is_mouse_reporting(pane: &Pane) -> bool {
        let mode = *pane.session.borrow().term.mode();
        mode.intersects(
            TermMode::MOUSE_REPORT_CLICK
                | TermMode::MOUSE_DRAG
                | TermMode::MOUSE_MOTION,
        )
    }

    /// Format mouse escape sequences according to current terminal mode.
    /// Supports SGR mouse reporting mode (\x1b[<btn;col;rowM / \x1b[<btn;col;rowm)
    /// and standard xterm mouse mode fallback (\x1b[M{cb}{cx}{cy}).
    pub(crate) fn format_mouse_sequence(
        mode: TermMode,
        btn: u8,
        col: usize,
        row: usize,
        is_release: bool,
        modifiers: gpui::Modifiers,
    ) -> Vec<u8> {
        let is_sgr = mode.contains(TermMode::SGR_MOUSE);

        let mut mod_flags = 0;
        if modifiers.alt {
            mod_flags += 8;
        }
        if modifiers.control {
            mod_flags += 16;
        }

        if is_sgr {
            let final_btn = btn.saturating_add(mod_flags);
            let suffix = if is_release { 'm' } else { 'M' };
            format!("\x1b[<{final_btn};{col};{row}{suffix}").into_bytes()
        } else {
            let cb = if is_release {
                3 + mod_flags
            } else {
                btn + mod_flags
            };
            let b = 32u8.saturating_add(cb);
            let cx = 32u8.saturating_add((col as u8).min(223));
            let cy = 32u8.saturating_add((row as u8).min(223));
            vec![b'\x1b', b'[', b'M', b, cx, cy]
        }
    }

    /// Format and transmit mouse events to the PTY session.
    pub(crate) fn report_mouse_event(
        pane: &Pane,
        btn: u8,
        col: usize,
        row: usize,
        is_release: bool,
        modifiers: gpui::Modifiers,
    ) {
        let mode = *pane.session.borrow().term.mode();
        let bytes = Self::format_mouse_sequence(mode, btn, col, row, is_release, modifiers);
        pane.session.borrow_mut().write_bytes(&bytes);
    }

    pub(crate) fn detect_pane_bg(pane: &Pane, theme: &Theme) -> Rgba {
        let sess = pane.session.borrow();
        let over = *sess.term.colors();
        let (default_bg, _, _) = theme.defaults(&over);
        let rows = sess.rows;
        let cols = sess.cols;
        if rows < 3 || cols < 3 {
            return default_bg;
        }

        // Only detect custom background if the pane is an active full-screen TUI (alternate screen or OpenCode)
        let is_alt = sess.term.mode().contains(TermMode::ALT_SCREEN);
        let is_opencode = pane.profile == Profile::OpenCode
            || pane.title.starts_with("OC")
            || pane.title.to_lowercase().contains("opencode");
        if !is_alt && !is_opencode {
            return default_bg;
        }

        let content = sess.term.renderable_content();
        let mut counts: Vec<(alacritty_terminal::vte::ansi::Color, usize)> = Vec::new();
        let mut total_sampled = 0usize;

        // Sample the visible viewport, focusing on the middle 70% of rows and columns
        // to avoid top headers, tabs, and bottom status bars/command lines.
        let min_line = (rows as f32 * 0.15) as i32;
        let max_line = (rows as f32 * 0.85) as i32;
        let min_col = (cols as f32 * 0.15) as usize;
        let max_col = (cols as f32 * 0.85) as usize;

        for indexed in content.display_iter {
            let line = indexed.point.line.0;
            let col = indexed.point.column.0;
            if line >= min_line && line <= max_line && col >= min_col && col <= max_col {
                total_sampled += 1;
                let color = indexed.cell.bg;
                if let Some(entry) = counts.iter_mut().find(|(c, _)| *c == color) {
                    entry.1 += 1;
                } else {
                    counts.push((color, 1));
                }
            }
        }

        // Must cover at least 30% of the sampled viewport and at least 30 cells
        let min_threshold = (total_sampled * 30 / 100).max(30);
        if let Some((most_frequent_color, count)) = counts.into_iter().max_by_key(|(_, count)| *count) {
            if count >= min_threshold && most_frequent_color != alacritty_terminal::vte::ansi::Color::Named(alacritty_terminal::vte::ansi::NamedColor::Background) {
                return theme.resolve(most_frequent_color, false, &over);
            }
        }

        default_bg
    }

    pub(crate) fn is_pane_tui(pane: &Pane, _theme: &Theme) -> bool {
        let is_alt = pane.session.borrow().term.mode().contains(TermMode::ALT_SCREEN);
        if is_alt
            || pane.profile == Profile::OpenCode
            || pane.title.starts_with("OC")
            || pane.title.to_lowercase().contains("opencode")
        {
            return true;
        }
        false
    }

    pub(crate) fn handle_key(&mut self, ks: &Keystroke, window: &mut Window, cx: &mut Context<Self>) {
        let modifiers = &ks.modifiers;
        let key = ks.key.as_str();

        // Solid cursor while typing; the motion ticker flips it back to breathing on its own.
        self.cursor_on = true;
        self.cursor_last_typing = std::time::Instant::now();

        // The close-confirmation dialog is modal: Enter confirms, Esc cancels,
        // and every other keystroke is swallowed instead of reaching the shell.
        if self.pending_close_tab.is_some() || self.pending_close_window {
            match key {
                "escape" | "esc" => self.cancel_pending_close(window, cx),
                "enter" | "return" => self.confirm_pending_close(window, cx),
                _ => {}
            }
            return;
        }

        let chord = format_keystroke_chord(ks);
        let chord = chord.as_deref();

        // What's New handles dismissal while it has focus.
        if self.about_open {
            if matches!(key, "escape" | "esc") || chord == Some(self.get_shortcut(ACTION_CLOSE_TAB)) {
                self.close_about(window, cx);
                cx.stop_propagation();
            }
            return;
        }

        if let Some(target) = self.focused_query(window) {
            if chord == Some(self.get_shortcut(ACTION_PASTE)) {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    self.commit_query(target, None, &text, cx);
                }
                cx.stop_propagation();
            } else {
                match target {
                    QueryTarget::Search if chord == Some(self.get_shortcut(ACTION_FIND)) => {
                        self.close_search(window, cx);
                        cx.stop_propagation();
                    }
                    QueryTarget::Palette if chord == Some(self.get_shortcut(ACTION_PALETTE)) => {
                        self.close_palette(window, cx);
                        cx.stop_propagation();
                    }
                    QueryTarget::Search => self.handle_search_key(ks, window, cx),
                    QueryTarget::Palette => self.handle_palette_key(ks, window, cx),
                }
            }
            return;
        }

        if key == "escape" || key == "esc" {
            if self.search_open {
                self.close_search(window, cx);
                return;
            }
            if self.recording_shortcut.is_some() {
                self.recording_shortcut = None;
                cx.notify();
                return;
            }
            if self.settings_open {
                if !self.settings_search_query.is_empty() || self.settings_search_active {
                    self.settings_search_query.clear();
                    self.settings_search_active = false;
                    cx.notify();
                }
                return;
            }
            if self.profile_menu {
                self.dismiss_profile(cx);
                cx.notify();
                return;
            }
            if self.update_panel_open {
                self.dismiss_update_panel(cx);
                cx.notify();
                return;
            }
            // Overlays checked: if none were active, fall through to terminal/shell!
        }

        // Handle text entry while the settings search is active.
        if self.settings_open && self.settings_search_active && chord != Some(self.get_shortcut(ACTION_FIND)) {
            if key == "backspace" {
                self.settings_search_query.pop();
                cx.notify();
                return;
            }
            if !modifiers.control && !modifiers.alt && !modifiers.platform {
                if let Some(c) = &ks.key_char {
                    self.settings_search_query.push_str(c);
                    cx.notify();
                    return;
                } else if key.chars().count() == 1 {
                    self.settings_search_query.push_str(key);
                    cx.notify();
                    return;
                }
            }
        }

        if let Some(chord) = chord
            && self.handle_shortcut(chord, window, cx)
        {
            cx.stop_propagation();
            return;
        }
        if self.settings_open {
            return;
        }

        // Escape: deselect text if active
        if (key == "escape" || key == "esc") && !modifiers.control && !modifiers.alt && !modifiers.shift {
            if let Some(pane) = self.active_pane() {
                if pane.session.borrow().term.selection.is_some() {
                    pane.session.borrow_mut().clear_selection();
                    cx.notify();
                    return;
                }
            }
        }

        if self.active_pane().is_some_and(|pane| pane.exited) {
            return;
        }

        let mode = self.active_mode();
        let is_plain_text_key = !modifiers.control
            && !modifiers.alt
            && !modifiers.platform
            && (key == "space" || ks.key_char.is_some())
            && !matches!(
                key,
                "enter"
                    | "return"
                    | "tab"
                    | "backspace"
                    | "escape"
                    | "esc"
                    | "up"
                    | "down"
                    | "left"
                    | "right"
                    | "home"
                    | "end"
                    | "pageup"
                    | "pagedown"
                    | "insert"
                    | "delete"
                    | "f1"
                    | "f2"
                    | "f3"
                    | "f4"
                    | "f5"
                    | "f6"
                    | "f7"
                    | "f8"
                    | "f9"
                    | "f10"
                    | "f11"
                    | "f12"
            );

        // Let plain character keys and IME-intercepted keys (VK_PROCESSKEY) flow through
        // TranslateMessage -> WM_CHAR / WM_IME_COMPOSITION -> EntityInputHandler.
        if is_plain_text_key {
            return;
        }

        if let Some(bytes) = keymap::to_bytes(ks, mode) {
            let is_backspace = key == "backspace" || bytes == [0x08] || bytes == [0x7f];
            let is_enter = key == "enter" || key == "return" || bytes == [b'\r'] || bytes == [b'\n'];
            let is_printable = !modifiers.control
                && !modifiers.alt
                && (key.chars().count() == 1
                    || (bytes.len() <= 4 && bytes.iter().all(|&b| b >= 32)));
            self.trigger_typing_effects(is_backspace, is_enter, is_printable);

            self.dismiss_borderless_top_bar(cx);
            self.write_to_shell(&bytes);
            cx.stop_propagation();
            cx.notify();
        }
    }

    fn handle_shortcut(&mut self, chord: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let pane_exited = self.active_pane().is_some_and(|pane| pane.exited);
        let Some(action) = shortcut_action(&self.app_settings, chord, self.settings_open, pane_exited) else {
            return false;
        };
        match action {
            ACTION_OPEN_SETTINGS => self.open_settings_tab(window, cx),
            ACTION_PALETTE => self.open_palette(window, cx),
            ACTION_NEXT_TAB => self.cycle(1, window, cx),
            ACTION_PREV_TAB => self.cycle(-1, window, cx),
            ACTION_NEW_TAB => {
                self.new_tab(self.get_default_profile(), cx);
                self.focus_main(window);
            }
            ACTION_CLOSE_TAB => {
                self.close_pane(cx);
                self.focus_main(window);
            }
            ACTION_FIND if self.settings_open => {
                self.settings_search_active = true;
                cx.notify();
            }
            ACTION_FIND => self.open_search(window, cx),
            ACTION_TOGGLE_SIDEBAR => self.cycle_sidebar_mode(cx),
            ACTION_SHOW_TOP_BAR => {
                self.reveal_borderless_top_bar(cx);
                cx.notify();
            }
            ACTION_NEW_WINDOW => self.new_window(cx),
            ACTION_NEXT_THEME => self.next_theme(cx),
            ACTION_PREV_THEME => self.prev_theme(cx),
            ACTION_TOGGLE_DARK_LIGHT => self.toggle_theme(cx),
            ACTION_SPLIT_VERTICAL | ACTION_SPLIT_HORIZONTAL => {
                let axis = if action == ACTION_SPLIT_VERTICAL {
                    SplitAxis::Columns
                } else {
                    SplitAxis::Rows
                };
                self.split_active(axis, cx);
                self.focus_main(window);
            }
            ACTION_TOGGLE_SPLIT_LAYOUT => {
                self.toggle_split_axis(cx);
                self.focus_main(window);
            }
            ACTION_FOCUS_NEXT_PANE | ACTION_FOCUS_PREV_PANE
            | ACTION_FOCUS_PANE_ABOVE | ACTION_FOCUS_PANE_BELOW => {
                let direction = match action {
                    ACTION_FOCUS_NEXT_PANE => Direction::Right,
                    ACTION_FOCUS_PREV_PANE => Direction::Left,
                    ACTION_FOCUS_PANE_ABOVE => Direction::Up,
                    _ => Direction::Down,
                };
                let Some(tab) = self.tabs.get_mut(self.active).filter(|tab| tab.panes.len() > 1) else {
                    return false;
                };
                let next = tab.tile_tree.find_neighbor(tab.active_pane, direction)
                    .or_else(|| match direction {
                        Direction::Right => Some((tab.active_pane + 1) % tab.panes.len()),
                        Direction::Left => Some((tab.active_pane + tab.panes.len() - 1) % tab.panes.len()),
                        _ => None,
                    });
                let Some(next) = next else {
                    return false;
                };
                tab.active_pane = next;
                cx.notify();
            }
            ACTION_SHRINK_PANE | ACTION_GROW_PANE => {
                let delta = if action == ACTION_SHRINK_PANE { -0.05 } else { 0.05 };
                let Some(tab) = self.tabs.get_mut(self.active) else {
                    return false;
                };
                if !tab.tile_tree.adjust_active_ratio(tab.active_pane, delta) {
                    return false;
                }
                cx.notify();
            }
            ACTION_TOGGLE_MAXIMIZE => {
                self.toggle_maximize(cx);
                self.focus_main(window);
            }
            ACTION_PROFILE_MENU => self.toggle_profile_menu(cx),
            ACTION_FULLSCREEN => {
                self.native.toggle_fullscreen();
                cx.notify();
            }
            ACTION_CLEAR_SCROLLBACK => {
                self.write_to_shell(b"\x1b[3J\x1b[H\x1b[2J");
                cx.notify();
            }
            ACTION_COPY => self.copy_selection(cx),
            ACTION_PASTE => {
                self.paste(cx);
                self.focus_main(window);
            }
            ACTION_ZOOM_IN => self.adjust_font_size(self.active_font_size() + 1.0, cx),
            ACTION_ZOOM_OUT => self.adjust_font_size(self.active_font_size() - 1.0, cx),
            ACTION_ZOOM_RESET => self.reset_font_size(cx),
            ACTION_SELECT_ALL => self.select_all_viewport(cx),
            ACTION_SCROLL_LINE_UP | ACTION_SCROLL_LINE_DOWN | ACTION_SCROLL_PAGE_UP
            | ACTION_SCROLL_PAGE_DOWN | ACTION_SCROLL_TO_TOP | ACTION_SCROLL_TO_BOTTOM => {
                let lines = match action {
                    ACTION_SCROLL_LINE_UP => 1,
                    ACTION_SCROLL_LINE_DOWN => -1,
                    ACTION_SCROLL_PAGE_UP => 15,
                    ACTION_SCROLL_PAGE_DOWN => -15,
                    ACTION_SCROLL_TO_TOP => 100_000,
                    _ => -100_000,
                };
                self.scroll(lines);
                cx.notify();
            }
            ACTION_OPEN_URL_PICKER => self.open_buffer_urls(window, cx),
            ACTION_RESTART_EXITED_PANE => self.restart_tab(self.active, cx),
            _ => {
                let Some(index) = NUMBERED_TAB_ACTIONS.iter().position(|&(id, _)| id == action) else {
                    return false;
                };
                return self.select_numbered_tab(index + 1, window, cx);
            }
        }
        true
    }

    fn trigger_typing_effects(&mut self, is_backspace: bool, is_enter: bool, is_printable: bool) {
        let ink_enabled = self.app_settings.ascii_ink;
        let letter_anim = self.app_settings.letter_animations;
        let ink_size = self.app_settings.ascii_ink_size.clone();
        if !ink_enabled && !letter_anim {
            return;
        }
        let Some(pane) = self.active_pane_mut() else {
            return;
        };
        let (cur_col, cur_row, cols, rows, can_animate) = {
            let sess = pane.session.borrow();
            let content = sess.term.renderable_content();
            let offset = content.display_offset as i32;
            let r = (content.cursor.point.line.0 + offset).max(0) as usize;
            let c = content.cursor.point.column.0;
            let is_alt = sess.term.mode().contains(TermMode::ALT_SCREEN);
            let show = sess.term.mode().contains(TermMode::SHOW_CURSOR);
            let ok = !is_alt && show && offset == 0 && r < sess.rows && c < sess.cols;
            (c, r, sess.cols, sess.rows, ok)
        };
        pane.ascii_ink.resize(cols, rows);
        pane.ascii_ink.set_scale_from_name(&ink_size);

        if !can_animate {
            return;
        }
        if is_backspace {
            if ink_enabled {
                let target_col = cur_col.saturating_sub(1) as f32;
                pane.ascii_ink.dissolve(target_col, cur_row as f32);
            }
        } else if is_enter {
            if ink_enabled {
                pane.ascii_ink
                    .streak(cur_col as f32, cur_row as f32, 0.0, (cur_row + 1) as f32, 1);
            }
        } else if is_printable {
            if ink_enabled {
                pane.ascii_ink.splash(cur_col as f32, cur_row as f32, 1.0, 2);
            }
            if letter_anim {
                pane.ascii_ink.pop_letter(cur_col, cur_row);
                pane.ascii_ink.jostle_line(cur_col, cur_row);
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum QueryTarget {
    Search,
    Palette,
}

pub(crate) struct QueryInputHandler {
    pub view: Entity<AtlasView>,
    pub target: QueryTarget,
    pub caret: Bounds<Pixels>,
}

impl QueryInputHandler {
    fn query<'a>(&self, window: &Window, cx: &'a App) -> Option<&'a QueryInput> {
        let view = self.view.read(cx);
        (view.focused_query(window) == Some(self.target)).then(|| view.query(self.target))
    }
}

impl InputHandler for QueryInputHandler {
    fn selected_text_range(&mut self, _: bool, window: &mut Window, cx: &mut App) -> Option<UTF16Selection> {
        Some(self.query(window, cx)?.selection())
    }

    fn marked_text_range(&mut self, window: &mut Window, cx: &mut App) -> Option<Range<usize>> {
        self.query(window, cx)?.marked_range()
    }

    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<String> {
        Some(self.query(window, cx)?.text_for_range(range, adjusted))
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.view.update(cx, |view, cx| {
            if view.focused_query(window) == Some(self.target) {
                view.commit_query(self.target, range, text, cx);
            }
        });
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selection: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.view.update(cx, |view, cx| {
            if view.focused_query(window) == Some(self.target) {
                view.query_mut(self.target).mark(range, text, selection);
                cx.notify();
            }
        });
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut App) {
        self.replace_and_mark_text_in_range(None, "", None, window, cx);
    }

    fn bounds_for_range(&mut self, _: Range<usize>, window: &mut Window, cx: &mut App) -> Option<Bounds<Pixels>> {
        self.query(window, cx).map(|_| self.caret)
    }

    fn character_index_for_point(&mut self, _: gpui::Point<Pixels>, _: &mut Window, _: &mut App) -> Option<usize> {
        None
    }
}

impl AtlasView {
    fn focused_query(&self, window: &Window) -> Option<QueryTarget> {
        if self.search_open && self.search_focus.is_focused(window) {
            Some(QueryTarget::Search)
        } else if self.palette_open && !self.palette_closing && self.palette_focus.is_focused(window) {
            Some(QueryTarget::Palette)
        } else {
            None
        }
    }

    fn query(&self, target: QueryTarget) -> &QueryInput {
        match target {
            QueryTarget::Search => &self.search_query,
            QueryTarget::Palette => &self.palette_query,
        }
    }

    fn query_mut(&mut self, target: QueryTarget) -> &mut QueryInput {
        match target {
            QueryTarget::Search => &mut self.search_query,
            QueryTarget::Palette => &mut self.palette_query,
        }
    }

    fn commit_query(
        &mut self,
        target: QueryTarget,
        range: Option<std::ops::Range<usize>>,
        text: &str,
        cx: &mut Context<Self>,
    ) {
        if self.query_mut(target).commit(range, text) {
            self.cursor_on = true;
            self.cursor_last_typing = std::time::Instant::now();
            match target {
                QueryTarget::Search => self.perform_search(cx),
                QueryTarget::Palette => self.reset_palette_selection(),
            }
        }
        cx.notify();
    }
}

impl EntityInputHandler for AtlasView {
    fn text_for_range(
        &mut self,
        _range: std::ops::Range<usize>,
        adjusted_range: &mut Option<std::ops::Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let text = self.ime_marked_text.clone()?;
        *adjusted_range = Some(0..text.encode_utf16().count());
        Some(text)
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.ime_marked_cursor.clone().unwrap_or(0..0),
            reversed: false,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<std::ops::Range<usize>> {
        self.ime_marked_text
            .as_ref()
            .map(|t| 0..t.encode_utf16().count())
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.ime_marked_text = None;
        self.ime_marked_cursor = None;
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        _range: Option<std::ops::Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ime_marked_text = None;
        self.ime_marked_cursor = None;
        if self.focus.is_focused(window) && !text.is_empty() {
            self.dismiss_borderless_top_bar(cx);
            self.cursor_on = true;
            self.cursor_last_typing = std::time::Instant::now();
            self.trigger_typing_effects(false, false, true);
            self.write_to_shell(text.as_bytes());
        }
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _range: Option<std::ops::Range<usize>>,
        new_text: &str,
        new_selected_range: Option<std::ops::Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if new_text.is_empty() || !self.focus.is_focused(window) {
            self.ime_marked_text = None;
            self.ime_marked_cursor = None;
        } else {
            self.dismiss_borderless_top_bar(cx);
            self.ime_marked_text = Some(new_text.to_string());
            self.ime_marked_cursor = new_selected_range;
        }
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _range_utf16: std::ops::Range<usize>,
        element_bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let pane = self
            .tabs
            .get(self.active)
            .and_then(|t| t.panes.get(t.active_pane))?;
        let sess = pane.session.borrow();
        let content = sess.term.renderable_content();
        let offset = content.display_offset as i32;
        let row = (content.cursor.point.line.0 + offset).max(0) as f32;
        let col = content.cursor.point.column.0 as f32;
        let cell_w = sess.cell_width.max(1.0);
        let cell_h = sess.cell_height.max(1.0);
        let x = f32::from(element_bounds.origin.x) + col * cell_w;
        let y = f32::from(element_bounds.origin.y) + row * cell_h;
        Some(Bounds::new(
            gpui::point(px(x), px(y)),
            gpui::size(px(cell_w), px(cell_h)),
        ))
    }

    fn character_index_for_point(
        &mut self,
        _point: gpui::Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}
