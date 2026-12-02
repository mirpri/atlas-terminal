use gpui::{AppContext as _, Bounds, Context, Pixels, Point, Size, Window, point, px};

use crate::icons;
use crate::workspace::{Tab, TabMotion, session_icon_for_pane};

use super::AtlasView;
use super::tab_drag::DropTarget;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TabKey {
    Terminal(u64),
    Settings,
}

pub(super) fn drop_outside_tab_strip(start: Point<Pixels>, drop: Point<Pixels>, strip: Size<Pixels>) -> bool {
    let margin = px(16.0);
    let outside = drop.x < -margin || drop.y < -margin
        || drop.x > strip.width + margin || drop.y > strip.height + margin;
    outside && f32::from(drop.x - start.x).hypot(f32::from(drop.y - start.y)) >= 8.0
}

impl TabKey {
    pub(super) fn element_index(self) -> usize {
        match self {
            Self::Terminal(id) => id as usize,
            Self::Settings => 0, // Terminal IDs start at 1.
        }
    }
}

pub(super) struct SettingsWorkspaceTab {
    pub slot: usize,
    pub motion: TabMotion,
}

#[derive(Clone, Copy)]
pub(super) enum TabEntry<'a> {
    Terminal(&'a Tab),
    Settings(&'a SettingsWorkspaceTab),
}

impl<'a> TabEntry<'a> {
    pub(super) fn key(self) -> TabKey {
        match self {
            Self::Terminal(tab) => TabKey::Terminal(tab.id),
            Self::Settings(_) => TabKey::Settings,
        }
    }

    pub(super) fn motion(self) -> &'a TabMotion {
        match self {
            Self::Terminal(tab) => &tab.motion,
            Self::Settings(tab) => &tab.motion,
        }
    }

    pub(super) fn label(self) -> String {
        match self {
            Self::Settings(_) => "Settings".to_owned(),
            Self::Terminal(tab) => tab.title().to_owned(),
        }
    }

    pub(super) fn icon(self) -> &'static str {
        match self {
            Self::Settings(_) => icons::SETTINGS,
            Self::Terminal(tab) => tab
                .panes
                .get(tab.active_pane)
                .map_or(icons::TERMINAL, session_icon_for_pane),
        }
    }
}

pub(super) fn tab_scroll_child_index(slot: usize, has_separators: bool) -> usize {
    if has_separators { slot * 2 } else { slot }
}

fn following_tab(tabs: &[TabKey], closing: TabKey) -> Option<TabKey> {
    let index = tabs.iter().position(|key| *key == closing)?;
    tabs.get(index + 1)
        .or_else(|| index.checked_sub(1).and_then(|i| tabs.get(i)))
        .copied()
}

fn move_tab(order: &mut Vec<TabKey>, from: TabKey, to: TabKey) -> Option<usize> {
    if from == to {
        return None;
    }
    let source = order.iter().position(|key| *key == from)?;
    let target = order.iter().position(|key| *key == to)?;
    order.remove(source);
    order.insert(target, from);
    Some(target)
}

impl AtlasView {
    pub(super) fn tab_entries(&self) -> Vec<TabEntry<'_>> {
        let mut entries: Vec<_> = self.tabs.iter().map(TabEntry::Terminal).collect();
        if let Some(settings) = &self.settings_workspace_tab {
            entries.insert(
                settings.slot.min(entries.len()),
                TabEntry::Settings(settings),
            );
        }
        entries
    }

    fn selectable_tabs(&self) -> Vec<TabKey> {
        self.tab_entries()
            .into_iter()
            .filter(|entry| !entry.motion().closing)
            .map(TabEntry::key)
            .collect()
    }

    pub(crate) fn selected_tab(&self) -> Option<TabKey> {
        if self.settings_open {
            Some(TabKey::Settings)
        } else if self.about_open {
            None
        } else {
            self.tabs
                .get(self.active)
                .map(|tab| TabKey::Terminal(tab.id))
        }
    }

    fn terminal_index(&self, id: u64) -> Option<usize> {
        self.tabs.iter().position(|tab| tab.id == id)
    }

    pub(super) fn activate_tab(&mut self, key: TabKey, cx: &mut Context<Self>) -> bool {
        let previous_tab = self.selected_tab();
        match key {
            TabKey::Terminal(id) => {
                let Some(index) = self.terminal_index(id) else {
                    return false;
                };
                if self.tabs[index].motion.closing {
                    return false;
                }
                self.active = index;
                self.settings_open = false;
            }
            TabKey::Settings => {
                if !self
                    .settings_workspace_tab
                    .as_ref()
                    .is_some_and(|tab| !tab.motion.closing)
                {
                    return false;
                }
                if !self.settings_open {
                    self.manage_explorer_integration(crate::explorer_integration::Action::Status, cx);
                }
                self.settings_open = true;
            }
        }
        if previous_tab != Some(key) {
            self.mouse_down_pane = None;
            self.mouse_down_point = None;
        }
        self.about_open = false;
        self.focus_selected_tab_on_render = true;
        self.reveal_selected_tab = true;
        self.reveal_borderless_top_bar(cx);
        true
    }

    pub(super) fn select_tab(&mut self, key: TabKey, window: &mut Window, cx: &mut Context<Self>) {
        if self.activate_tab(key, cx) {
            self.focus_main(window);
            self.focus_selected_tab_on_render = false;
            cx.notify();
        }
    }

    pub(crate) fn show_active_terminal(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(tab) = self.tabs.get(self.active) else {
            return false;
        };
        if self.settings_open || self.about_open {
            self.activate_tab(TabKey::Terminal(tab.id), cx)
        } else {
            !tab.motion.closing
        }
    }

    pub(crate) fn open_settings_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reveal_settings_category();
        let tab = self
            .settings_workspace_tab
            .get_or_insert_with(|| SettingsWorkspaceTab {
                slot: self.tabs.len(),
                motion: TabMotion::default(),
            });
        if tab.motion.closing {
            tab.motion = TabMotion::default();
        }
        self.select_tab(TabKey::Settings, window, cx);
    }

    pub(crate) fn cycle(&mut self, delta: i32, window: &mut Window, cx: &mut Context<Self>) {
        let tabs = self.selectable_tabs();
        if tabs.is_empty() {
            return;
        }
        let selected = self
            .selected_tab()
            .and_then(|key| tabs.iter().position(|tab| *tab == key));
        let index = selected.map_or(0, |index| {
            (index as i32 + delta).rem_euclid(tabs.len() as i32) as usize
        });
        self.select_tab(tabs[index], window, cx);
    }

    pub(super) fn select_numbered_tab(
        &mut self,
        number: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let tabs = self.selectable_tabs();
        let key = if number == 9 {
            tabs.last()
        } else {
            tabs.get(number - 1)
        };
        if let Some(&key) = key {
            self.select_tab(key, window, cx);
            return true;
        }
        false
    }

    pub(super) fn neighbor_after_close(&self, key: TabKey) -> Option<TabKey> {
        following_tab(&self.selectable_tabs(), key)
    }

    pub(crate) fn close_workspace_tab(&mut self, key: TabKey, cx: &mut Context<Self>) {
        match key {
            TabKey::Terminal(id) => {
                if let Some(index) = self.terminal_index(id) {
                    self.close_tab(index, cx);
                }
            }
            TabKey::Settings => {
                let Some(next) = self.neighbor_after_close(key) else {
                    if self
                        .settings_workspace_tab
                        .as_ref()
                        .is_some_and(|tab| !tab.motion.closing)
                    {
                        self.save_session(cx);
                        self.close_own_window(cx);
                    }
                    return;
                };
                if let Some(tab) = &mut self.settings_workspace_tab {
                    tab.motion.closing = true;
                }
                self.hover_tab = None;
                if self.settings_open {
                    self.activate_tab(next, cx);
                }
                cx.notify();
            }
        }
    }

    pub(super) fn remove_terminal_tab(&mut self, index: usize) -> Tab {
        if let Some(settings) = &mut self.settings_workspace_tab {
            if index < settings.slot {
                settings.slot -= 1;
            }
        }
        let removed = self.tabs.remove(index);
        if index < self.active {
            self.active -= 1;
        }
        self.active = self.active.min(self.tabs.len().saturating_sub(1));
        removed
    }

    pub(super) fn receive_tab(&mut self, mut tab: Tab, before: Option<TabKey>, cx: &mut Context<Self>) {
        let entries = self.tab_entries();
        let slot = before.and_then(|key| entries.iter().position(|entry| entry.key() == key))
            .unwrap_or(entries.len());
        let index = entries[..slot].iter().filter(|entry| matches!(entry, TabEntry::Terminal(_))).count();
        if let Some(settings) = &mut self.settings_workspace_tab {
            if slot <= settings.slot { settings.slot += 1; }
        }
        let owner = cx.entity().downgrade();
        for pane in &mut tab.panes {
            pane.watch_owner.replace(owner.clone());
        }
        tab.motion = Default::default();
        let key = TabKey::Terminal(tab.id);
        self.tabs.insert(index, tab);
        self.activate_tab(key, cx);
        cx.notify();
    }

    fn take_tab_for_transfer(&mut self, index: usize, selected: bool) -> Tab {
        if selected {
            if let Some(session) = self.focused_terminal.take().and_then(|session| session.upgrade()) {
                session.borrow_mut().report_focus(false);
            }
        }
        self.remove_terminal_tab(index)
    }

    fn finish_tab_transfer(&mut self, selected: bool, neighbor: Option<TabKey>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(neighbor) = neighbor {
            if selected { self.activate_tab(neighbor, cx); }
            self.reveal_selected_tab = true;
            cx.notify();
        } else {
            window.remove_window();
        }
        self.save_session(cx);
    }

    pub(super) fn transfer_tab(&mut self, id: u64, target: DropTarget, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(index) = self.terminal_index(id) else { return false };
        if self.tabs[index].motion.closing { return false; }
        let key = TabKey::Terminal(id);
        let selected = self.selected_tab() == Some(key);
        let neighbor = self.neighbor_after_close(key);
        let transferred = target.window.update(cx, |view, window, cx| {
            if !view.can_drag_window() || (!view.top_bar_visible() && !view.sidebar_visible()) {
                return false;
            }
            let tab = self.take_tab_for_transfer(index, selected);
            view.receive_tab(tab, target.position.before, cx);
            view.focus_main(window);
            window.activate_window();
            true
        }).unwrap_or(false);
        if transferred {
            self.finish_tab_transfer(selected, neighbor, window, cx);
        }
        transferred
    }

    pub(super) fn detach_tab(
        &mut self,
        id: u64,
        drop: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.terminal_index(id) else { return };
        if self.tabs[index].motion.closing {
            return;
        }

        let key = TabKey::Terminal(id);
        let was_selected = self.selected_tab() == Some(key);
        let neighbor = self.neighbor_after_close(key);
        let mut bounds = window.bounds();
        let drop = bounds.origin + drop;
        bounds.origin = drop - point(px(80.0), px(20.0));
        let display = cx.displays().into_iter().find(|display| display.bounds().contains(&drop))
            .or_else(|| window.display(cx));
        if let Some(display) = &display {
            let screen = display.bounds();
            let size = bounds.size.min(&screen.size);
            let origin = point(
                bounds.origin.x.clamp(screen.left(), screen.right() - size.width),
                bounds.origin.y.clamp(screen.top(), screen.bottom() - size.height),
            );
            bounds = Bounds::new(origin, size);
        }
        let options = crate::terminal_window_options(&self.app_settings, bounds, display.map(|display| display.id()));
        let result = cx.open_window(options, |window, cx| {
            // GPUI calls the root builder only after the platform window is ready.
            // A creation failure leaves the tab in the source window.
            let tab = self.take_tab_for_transfer(index, was_selected);
            cx.new(|cx| Self::new(window, super::InitialWorkspace::Detached(tab), cx))
        });
        match result {
            Ok(new_window) => {
                let _ = new_window.update(cx, |_, window, _| window.activate_window());
                self.finish_tab_transfer(was_selected, neighbor, window, cx);
            }
            Err(error) => {
                crate::log_line(&format!("detach tab {id}: {error:#}"));
                self.show_update_toast("Could not move the tab to a new window.".into(), false, cx);
            }
        }
    }

    pub(super) fn reorder_tab(&mut self, from: TabKey, to: TabKey, cx: &mut Context<Self>) {
        if from == to {
            return;
        }
        let mut order: Vec<_> = self.tab_entries().into_iter().map(TabEntry::key).collect();
        let Some(target) = move_tab(&mut order, from, to) else {
            return;
        };

        if let TabKey::Terminal(id) = from {
            let current = self.tabs.get(self.active).map(|tab| tab.id);
            let Some(index) = self.terminal_index(id) else {
                return;
            };
            let terminal_target = order[..target]
                .iter()
                .filter(|key| matches!(key, TabKey::Terminal(_)))
                .count();
            let tab = self.tabs.remove(index);
            self.tabs.insert(terminal_target, tab);
            if let Some(index) = current.and_then(|id| self.terminal_index(id)) {
                self.active = index;
            }
            self.save_session(cx);
        }
        if let Some(settings) = &mut self.settings_workspace_tab {
            if let Some(index) = order.iter().position(|key| *key == TabKey::Settings) {
                settings.slot = index;
            }
        }
        self.reveal_selected_tab = true;
        cx.notify();
    }

    pub(super) fn reveal_selected_tab_in_chrome(&self) {
        let entries = self.tab_entries();
        let entry_slot = self
            .selected_tab()
            .and_then(|selected| entries.iter().position(|entry| entry.key() == selected));
        let top_bar_slot = if self.about_open && self.about_tab_open {
            Some(entries.len())
        } else {
            entry_slot
        };
        if self.top_bar_visible() {
            if let Some(slot) = top_bar_slot {
                self.tab_bar_scroll_handle.scroll_to_item(tab_scroll_child_index(slot, true));
            }
        }
        if self.sidebar_visible() {
            if let Some(slot) = entry_slot {
                let is_compact = self.sidebar_current_width.round().max(0.0) < 100.0;
                self.sidebar_scroll_handle.scroll_to_item(tab_scroll_child_index(slot, !is_compact));
            }
        }
    }

    pub(super) fn set_tab_hover(&mut self, key: TabKey, hovered: bool, cx: &mut Context<Self>) {
        if hovered {
            if self.tab_is_dragging {
                if let Some(from) = self.tab_drag_origin {
                    self.reorder_tab(from, key, cx);
                }
            }
            if self.hover_tab != Some(key) {
                self.hover_tab = Some(key);
                cx.notify();
            }
        } else if self.hover_tab == Some(key) {
            self.hover_tab = None;
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui::{point, px, size};

    use super::{TabKey, drop_outside_tab_strip, following_tab, move_tab, tab_scroll_child_index};
    use TabKey::{Settings, Terminal};

    #[test]
    fn settings_can_be_moved_between_terminal_tabs() {
        let mut tabs = vec![Terminal(1), Terminal(2), Settings];
        assert_eq!(move_tab(&mut tabs, Settings, Terminal(2)), Some(1));
        assert_eq!(tabs, [Terminal(1), Settings, Terminal(2)]);

        assert_eq!(move_tab(&mut tabs, Terminal(2), Settings), Some(1));
        assert_eq!(tabs, [Terminal(1), Terminal(2), Settings]);
    }

    #[test]
    fn tab_drop_detaches_only_past_the_strip_margin() {
        let start = point(px(100.0), px(20.0));
        let top = size(px(800.0), px(40.0));
        assert!(!drop_outside_tab_strip(start, point(px(640.0), px(20.0)), top));
        assert!(!drop_outside_tab_strip(start, point(px(100.0), px(49.0)), top));
        assert!(drop_outside_tab_strip(start, point(px(100.0), px(80.0)), top));
        assert!(drop_outside_tab_strip(start, point(px(-40.0), px(20.0)), top));

        let start = point(px(20.0), px(60.0));
        let sidebar = size(px(52.0), px(600.0));
        assert!(!drop_outside_tab_strip(start, point(px(20.0), px(400.0)), sidebar));
        assert!(drop_outside_tab_strip(start, point(px(100.0), px(60.0)), sidebar));
    }

    #[test]
    fn closing_prefers_the_tab_on_the_right_and_falls_back_to_the_left() {
        let tabs = [Terminal(1), Settings, Terminal(2)];
        assert_eq!(following_tab(&tabs, Terminal(1)), Some(Settings));
        assert_eq!(following_tab(&tabs, Settings), Some(Terminal(2)));
        assert_eq!(following_tab(&tabs, Terminal(2)), Some(Settings));
        assert_eq!(following_tab(&[Settings], Settings), None);
    }

    #[test]
    fn tab_scroll_child_index_accounts_for_separators() {
        assert_eq!(tab_scroll_child_index(0, false), 0);
        assert_eq!(tab_scroll_child_index(3, false), 3);
        assert_eq!(tab_scroll_child_index(0, true), 0);
        assert_eq!(tab_scroll_child_index(3, true), 6);
    }
}
