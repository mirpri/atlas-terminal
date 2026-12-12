//! Tab and pane lifecycle, process spawning, split views, and window actions.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use alacritty_terminal::event::Event;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::TermMode;
use gpui::prelude::*;
use gpui::{
    AnyElement, ClickEvent, Context, ElementId, FontWeight, IntoElement, Keystroke,
    MouseButton, Rgba, Window, div, px, rgb, svg,
};

use crate::session::{Profile, Session, SessionMsg, SessionStartup, TerminalNotice};
use crate::theme::Theme;
use crate::ui::animation::OVERLAY_OUT_MS;
use crate::workspace::{home_dir, profile_title, CursorMotionState, Pane, SplitAxis, Tab, TabMotion};

use super::AtlasView;
use super::tabs::TabKey;

fn next_tab_id() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT_TAB_ID: AtomicU64 = AtomicU64::new(1);
    NEXT_TAB_ID.fetch_add(1, Ordering::Relaxed)
}

impl AtlasView {
    fn profile_arguments(&self, profile: &Profile) -> Option<&str> {
        match profile {
            Profile::Ssh(_) | Profile::Neovim(_) => None,
            _ => self.user_profile.launcher_arguments(&self.user_profile.launcher_id(profile)),
        }
    }

    /// Grid size to spawn a new PTY at: the active pane's current grid when
    /// one exists, so a fresh shell starts at (roughly) its final width
    /// instead of the classic 80x24 and reflowing under its first prompt.
    pub(crate) fn default_grid_size(&self) -> (usize, usize) {
        self.active_pane()
            .map(|pane| {
                let session = pane.session.borrow();
                (session.cols, session.rows)
            })
            .filter(|(cols, rows)| *cols > 0 && *rows > 0)
            .unwrap_or_else(|| {
                // Compute initial grid columns/rows from the window bounds
                // and font metrics so the child shell never spawns in an undersized 80x24 box.
                let cell_w = 7.8f32;
                let effective_font = self.tab_font_size(self.active);
                let cell_h = (effective_font * self.line_height).round().max(1.0);
                let top_chrome = if self.top_bar_visible() {
                    super::tab_bar::TOP_BAR_HEIGHT
                } else if self.app_settings.tab_bar_position == "sidebar" {
                    28.0
                } else {
                    0.0
                };
                let cols = (self.app_settings.window_width / cell_w).floor().max(80.0) as usize;
                let rows = ((self.app_settings.window_height - top_chrome) / cell_h).floor().max(24.0) as usize;
                (cols, rows)
            })
    }

    pub fn new_tab(&mut self, profile: Profile, cx: &mut Context<Self>) {
        let (verified, warning) = self.user_profile.verify_or_fallback(&profile);
        if let Some(msg) = warning {
            self.show_update_toast(msg, false, cx);
        }
        self.new_tab_with_cwd(verified, None, cx);
    }

    pub fn new_window(&mut self, cx: &mut Context<Self>) {
        cx.defer(|cx| {
            if let Err(error) = crate::open_terminal_window(crate::WindowLaunch::default(), false, cx) {
                crate::log_line(&format!("new window: {error:#}"));
            }
        });
    }

    pub fn new_tab_with_cwd(
        &mut self,
        profile: Profile,
        cwd_override: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        self.new_tab_with_file(profile, cwd_override, None, cx);
    }

    pub(super) fn new_tab_with_file(
        &mut self,
        profile: Profile,
        cwd_override: Option<PathBuf>,
        startup_file: Option<&std::path::Path>,
        cx: &mut Context<Self>,
    ) {
        let startup = startup_file.map_or(SessionStartup::Shell, SessionStartup::File);
        self.new_tab_with_startup(profile, cwd_override, startup, cx);
    }

    pub(crate) fn run_atlas_tool(&mut self, args: &str, cx: &mut Context<Self>) {
        self.new_tab_with_startup(Profile::Cmd, None, SessionStartup::AtlasTool(args), cx);
    }

    fn new_tab_with_startup(
        &mut self,
        profile: Profile,
        cwd_override: Option<PathBuf>,
        startup: SessionStartup<'_>,
        cx: &mut Context<Self>,
    ) {
        let id = next_tab_id();
        let epoch = self.next_epoch;
        self.next_epoch += 1;

        let spawn_cwd = cwd_override.or_else(|| {
            let start_current = self.app_settings.start_directory.eq_ignore_ascii_case("current");
            if start_current {
                let active_cwd = self.active_pane().and_then(|pane| {
                    let s = pane.session.borrow();
                    let live = s.reported_cwd.clone().or_else(|| s.pid.and_then(crate::cwd::process_cwd));
                    crate::workspace::sanitize_working_dir(live.or_else(|| pane.cwd.clone()))
                });
                active_cwd.or_else(|| crate::workspace::resolve_start_directory("current", None))
            } else {
                home_dir()
            }
        });
        if let Some(ref d) = spawn_cwd {
            self.user_profile.add_recent_directory(&d.to_string_lossy());
        }
        let (init_cols, init_rows) = self.default_grid_size();
        let arguments = if matches!(startup, SessionStartup::AtlasTool(_)) {
            None
        } else {
            self.profile_arguments(&profile)
        };
        match Session::spawn(
            init_cols,
            init_rows,
            spawn_cwd.clone(),
            profile.clone(),
            self.app_settings.scrollback_lines,
            self.app_settings.ssh_config_path.as_deref(),
            arguments,
            startup,
        ) {
            Ok((session, rx)) => {
                let session = Rc::new(RefCell::new(session));
                let watch_owner = Self::watch(epoch, &session, rx, cx);
                let cwd = session.borrow().pid.and_then(crate::cwd::process_cwd).or(spawn_cwd);
                self.tabs.push(Tab {
                    id,
                    custom_title: None,
                    panes: vec![Pane {
                        epoch,
                        watch_owner,
                        profile: profile.clone(),
                        title: profile_title(&profile),
                        session: session.clone(),
                        cwd,
                        branch: None,
                        exited: false,
                        cursor_motion: CursorMotionState::default(),
                        ascii_ink: crate::terminal::AsciiInkState::default(),
                        pane_expansion: 1.0,
                        focus_progress: 1.0,
                        scrollbar_highlight: 0.0,
                        closing: false,
                        running_cmd: None,
                        running_icon: None,
                    }],
                    active_pane: 0,
                    axis: SplitAxis::Columns,
                    tile_tree: crate::tiling::TileTree::new(0),
                    maximized: false,
                    motion: TabMotion::default(),
                    font_size: None,
                });
                self.activate_tab(TabKey::Terminal(id), cx);
                self.save_session(cx);
                crate::log_line(&format!("tab {id}: shell spawned"));
            }
            Err(err) => {
                eprintln!("atlas-native: failed to spawn shell: {err:#}");
                crate::log_line(&format!("tab {id}: spawn failed: {err:#}"));
                if matches!(startup, SessionStartup::AtlasTool(_)) {
                    self.show_update_toast(format!("Could not run Atlas command. {err}"), false, cx);
                } else if matches!(profile, Profile::Neovim(_)) {
                    self.show_update_toast(format!("Could not open Neovim. {err}"), false, cx);
                } else if self.profile_arguments(&profile).is_some() {
                    self.show_update_toast(format!("Could not launch {}. {err}", profile_title(&profile)), false, cx);
                }
            }
        }
        cx.notify();
    }

    pub(crate) fn close_tab(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.tabs.len() {
            return;
        }
        // "Confirm before closing active process": hold the close until the
        // dialog is answered. `close_tab_now` is the unconditional path used by
        // the dialog and by non-interactive callers.
        self.close_tab_now(index, cx);
    }

    /// Whether the tab still owns a shell that has not exited.
    #[allow(dead_code)]
    pub(crate) fn tab_is_live(&self, index: usize) -> bool {
        self.tabs
            .get(index)
            .map(|tab| tab.panes.iter().any(|pane| !pane.exited))
            .unwrap_or(false)
    }

    /// Whether any tab in the window still owns a live shell.
    #[allow(dead_code)]
    pub(crate) fn has_live_processes(&self) -> bool {
        self.tabs
            .iter()
            .any(|tab| tab.panes.iter().any(|pane| !pane.exited))
    }

    pub(crate) fn close_tab_now(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(index) else { return };
        if tab.motion.closing {
            return;
        }
        let key = TabKey::Terminal(tab.id);
        self.hover_tab = None;
        let Some(next) = self.neighbor_after_close(key) else {
            let removed = self.remove_terminal_tab(index);
            for pane in removed.panes {
                pane.session.borrow_mut().kill();
            }
            crate::session::trim_working_set();
            self.save_session(cx);
            self.close_own_window(cx);
            return;
        };
        self.tabs[index].motion.closing = true;
        if self.selected_tab() == Some(key) {
            self.activate_tab(next, cx);
        }
        self.save_session(cx);
        cx.notify();
    }

    /// Answer "yes" to the close-confirmation dialog.
    pub(crate) fn confirm_pending_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending_close_window {
            self.finish_pointer_drag(cx);
            self.save_session(cx);
            self.pending_close_window = false;
            self.pending_close_tab = None;
            window.remove_window();
        } else if let Some(index) = self.pending_close_tab.take() {
            self.close_tab_now(index, cx);
            self.focus_main(window);
        }
    }

    /// Dismiss the close-confirmation dialog without closing anything.
    pub(crate) fn cancel_pending_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pending_close_tab = None;
        self.pending_close_window = false;
        self.focus_main(window);
        cx.notify();
    }

    /// Restart the active pane of a tab with a fresh session.
    pub(crate) fn restart_tab(&mut self, index: usize, cx: &mut Context<Self>) {
        let (id, profile, pane_ix) = match self.tabs.get(index) {
            Some(tab) => match tab.panes.get(tab.active_pane) {
                Some(pane) => (tab.id, pane.profile.clone(), tab.active_pane),
                None => return,
            },
            None => return,
        };
        let epoch = self.next_epoch;
        self.next_epoch += 1;

        let (init_cols, init_rows) = self.default_grid_size();
        match Session::spawn(
            init_cols,
            init_rows,
            home_dir(),
            profile.clone(),
            self.app_settings.scrollback_lines,
            self.app_settings.ssh_config_path.as_deref(),
            self.profile_arguments(&profile),
            SessionStartup::Shell,
        ) {
            Ok((session, rx)) => {
                let session = Rc::new(RefCell::new(session));
                let watch_owner = Self::watch(epoch, &session, rx, cx);
                let cwd = session.borrow().pid.and_then(crate::cwd::process_cwd);
                if let Some(tab) = self.tabs.get_mut(index) {
                    if let Some(pane) = tab.panes.get_mut(pane_ix) {
                        pane.epoch = epoch;
                        pane.watch_owner = watch_owner;
                        pane.session = session.clone();
                        pane.scrollbar_highlight = 0.0;
                        pane.cwd = cwd;
                        pane.branch = None;
                        pane.title = profile_title(&profile);
                        pane.exited = false;
                    }
                }
                crate::log_line(&format!("tab {id}: shell restarted"));
            }
            Err(err) => {
                eprintln!("atlas-native: failed to restart shell: {err:#}");
                crate::log_line(&format!("tab {id}: restart failed: {err:#}"));
            }
        }
        cx.notify();
    }

    /// Split the active tab with a specific profile in `axis`.
    pub(crate) fn split_active_profile(&mut self, axis: SplitAxis, profile: Profile, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        let inherit_cwd = match tab.panes.get(tab.active_pane) {
            Some(pane) => {
                let s = pane.session.borrow();
                let live_cwd = s.reported_cwd.clone().or_else(|| s.pid.and_then(crate::cwd::process_cwd));
                crate::workspace::sanitize_working_dir(live_cwd.or_else(|| pane.cwd.clone()))
            }
            None => None,
        };
        let epoch = self.next_epoch;
        self.next_epoch += 1;

        let spawn_cwd = inherit_cwd.or_else(home_dir);
        if let Some(ref d) = spawn_cwd {
            self.user_profile.add_recent_directory(&d.to_string_lossy());
        }
        let (init_cols, init_rows) = self.default_grid_size();
        match Session::spawn(
            init_cols,
            init_rows,
            spawn_cwd.clone(),
            profile.clone(),
            self.app_settings.scrollback_lines,
            self.app_settings.ssh_config_path.as_deref(),
            self.profile_arguments(&profile),
            SessionStartup::Shell,
        ) {
            Ok((session, rx)) => {
                let session = Rc::new(RefCell::new(session));
                let watch_owner = Self::watch(epoch, &session, rx, cx);
                let cwd = session.borrow().pid.and_then(crate::cwd::process_cwd).or(spawn_cwd);
                if let Some(tab) = self.tabs.get_mut(self.active) {
                    let target_pane = tab.active_pane;
                    let new_pane_ix = tab.panes.len();
                    tab.panes.push(Pane {
                        epoch,
                        watch_owner,
                        profile: profile.clone(),
                        title: profile_title(&profile),
                        session: session.clone(),
                        cwd,
                        branch: None,
                        exited: false,
                        cursor_motion: CursorMotionState::default(),
                        ascii_ink: crate::terminal::AsciiInkState::default(),
                        pane_expansion: 0.05,
                        focus_progress: 1.0,
                        scrollbar_highlight: 0.0,
                        closing: false,
                        running_cmd: None,
                        running_icon: None,
                    });
                    tab.tile_tree.split(target_pane, new_pane_ix, axis);
                    tab.active_pane = new_pane_ix;
                    tab.axis = axis;
                    tab.maximized = false;
                }
                self.save_session(cx);
                crate::log_line(&format!("pane split: shell spawned (epoch {epoch})"));
            }
            Err(err) => {
                eprintln!("atlas-native: failed to split pane: {err:#}");
                crate::log_line(&format!("pane split failed: {err:#}"));
            }
        }
        cx.notify();
    }

    /// Split the active tab: a new pane running the active pane's profile is
    /// spawned in `axis` and takes focus. The whole tab re-tiles to that axis.
    pub(crate) fn split_active(&mut self, axis: SplitAxis, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        let profile = match tab.panes.get(tab.active_pane) {
            Some(pane) => pane.profile.clone(),
            None => self.get_default_profile(),
        };
        self.split_active_profile(axis, profile, cx);
    }

    /// Close the active pane; the tab itself goes when its last pane does.
    pub(crate) fn close_pane(&mut self, cx: &mut Context<Self>) {
        if self.settings_open {
            self.close_workspace_tab(TabKey::Settings, cx);
            return;
        }
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        let open_panes = tab.panes.iter().filter(|p| !p.closing).count();
        if open_panes <= 1 {
            let index = self.active;
            self.close_tab(index, cx);
            return;
        }
        let pane_to_close = tab.active_pane;
        self.close_pane_at(self.active, pane_to_close, cx);
    }

    /// A shell process exited on its own (e.g. `exit`): close its pane, then
    /// its tab, then the window once nothing is left.
    pub(crate) fn close_exited_pane(&mut self, tab_ix: usize, pane_ix: usize, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(tab_ix) else {
            return;
        };
        // Both the PTY reader and the process waiter report the exit.
        if tab.motion.closing || tab.panes.get(pane_ix).map(|p| p.closing).unwrap_or(true) {
            return;
        }
        let open_panes = tab.panes.iter().filter(|p| !p.closing).count();
        if open_panes > 1 {
            self.close_pane_at(tab_ix, pane_ix, cx);
        } else {
            self.close_tab_now(tab_ix, cx);
        }
    }

    /// Close a specific pane in a tab.
    pub(crate) fn close_pane_at(&mut self, tab_ix: usize, pane_ix: usize, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(tab_ix) else {
            return;
        };
        let open_panes = tab.panes.iter().filter(|p| !p.closing).count();
        if open_panes <= 1 {
            self.close_tab(tab_ix, cx);
            return;
        }
        if let Some(pane) = tab.panes.get_mut(pane_ix) {
            pane.closing = true;
        }
        if tab.active_pane == pane_ix {
            // Prefer the adjacent pane to the right; if closing the rightmost pane, choose the adjacent pane to the left.
            let next_to_right = tab
                .panes
                .iter()
                .enumerate()
                .skip(pane_ix + 1)
                .find(|(_, p)| !p.closing)
                .map(|(i, _)| i);
            let prev_to_left = tab
                .panes
                .iter()
                .enumerate()
                .take(pane_ix)
                .rfind(|(_, p)| !p.closing)
                .map(|(i, _)| i);

            if let Some(next_active) = next_to_right.or(prev_to_left) {
                tab.active_pane = next_active;
            }
        }
        self.save_session(cx);
        cx.notify();
    }

    /// Toggle tiling layout axis between Columns and Rows.
    pub(crate) fn toggle_split_axis(&mut self, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.get_mut(self.active) {
            if tab.panes.len() > 1 {
                tab.tile_tree.toggle_active_axis(tab.active_pane);
                tab.axis = match tab.axis {
                    SplitAxis::Columns => SplitAxis::Rows,
                    SplitAxis::Rows => SplitAxis::Columns,
                };
                cx.notify();
            }
        }
    }

    /// Toggle zoom on the active pane: the sheet shows only it while the
    /// hidden panes keep running (the header's maximize action).
    pub(crate) fn toggle_maximize(&mut self, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.get_mut(self.active) {
            if tab.panes.len() > 1 {
                tab.maximized = !tab.maximized;
            }
        }
        cx.notify();
    }

    /// Drain one session's output/event stream into the UI.
    ///
    /// The task exits when the pane is gone or the session's channel closes.
    /// Stale messages from a previous session are ignored (epoch guard).
    pub(crate) fn watch(
        epoch: u64,
        session: &Rc<RefCell<Session>>,
        rx: smol::channel::Receiver<SessionMsg>,
        cx: &mut Context<Self>,
    ) -> Rc<RefCell<gpui::WeakEntity<Self>>> {
        let owner = Rc::new(RefCell::new(cx.entity().downgrade()));
        let current_owner = owner.clone();
        let session = Rc::downgrade(session);
        cx.spawn(async move |_, cx| {
            while let Ok(msg) = rx.recv().await {
                let Some(session) = session.upgrade() else { break };
                let owner = current_owner.borrow().clone();
                let keep = owner.update(cx, |view, cx| {
                    let Some((tab_ix, pane_ix)) = view.tabs.iter().enumerate().find_map(|(ti, tab)| {
                        tab.panes
                            .iter()
                            .position(|pane| pane.epoch == epoch && Rc::ptr_eq(&pane.session, &session))
                            .map(|pi| (ti, pi))
                    }) else {
                        return false;
                    };
                    let focused = view.focused_terminal.as_ref()
                        .is_some_and(|terminal| terminal.as_ptr() == Rc::as_ptr(&session));
                    let tab = &mut view.tabs[tab_ix];
                    let tab_id = tab.id;
                    let pane = &mut tab.panes[pane_ix];
                    match msg {
                        SessionMsg::Output(bytes) => {
                            view.cursor_last_typing = std::time::Instant::now();
                            let (notices, huds) = {
                                let mut sess = pane.session.borrow_mut();
                                let notices = sess.feed(&bytes);
                                sess.report_focus(focused);
                                (notices, std::mem::take(&mut sess.hud_notifications))
                            };
                            if view.app_settings.notify_on_complete {
                                for notice in notices {
                                    let message = match notice {
                                        TerminalNotice::Desktop(message) if !focused => message,
                                        TerminalNotice::CommandFinished { elapsed, exit_code }
                                            if elapsed.as_secs() >= view.app_settings.notify_threshold_secs
                                                && !view.native.is_active() =>
                                        {
                                            let duration = elapsed.as_secs();
                                            if exit_code.is_some_and(|code| code != 0) {
                                                format!("Command failed after {duration}s")
                                            } else {
                                                format!("Command finished in {duration}s")
                                            }
                                        }
                                        _ => continue,
                                    };
                                    view.native.send_desktop_notification(
                                        tab.title(),
                                        &message,
                                        tab_id,
                                    );
                                }
                            }
                            for hud_json in huds {
                                if let Ok(val) = serde_json::from_str::<serde_json::Value>(&hud_json) {
                                    let title = val["title"].as_str().unwrap_or("Atlas+");
                                    let msg = val["message"].as_str().unwrap_or("");
                                    let status = val["status"].as_str().unwrap_or("info");
                                    let action = val["action"].as_str().unwrap_or("notify");
                                    let is_ok = status != "error";
                                    if action == "progress" {
                                        let percent = val["percent"].as_i64().unwrap_or(100);
                                        let label = val["label"].as_str().unwrap_or("");
                                        let display = if label.is_empty() {
                                            format!("Progress: {percent}%")
                                        } else {
                                            format!("{label}: {percent}%")
                                        };
                                        view.show_update_toast(display, is_ok, cx);
                                    } else {
                                        let display = if msg.is_empty() {
                                            title.to_string()
                                        } else {
                                            format!("{title}: {msg}")
                                        };
                                        view.show_update_toast(display, is_ok, cx);
                                    }
                                }
                            }
                        }
                        SessionMsg::Event(Event::Title(title)) if !title.trim().is_empty() => {
                            pane.title = title;
                        }
                        SessionMsg::Event(Event::Title(_) | Event::ResetTitle) => {
                            pane.title = profile_title(&pane.profile);
                        }
                        SessionMsg::Event(Event::Bell) => {
                            if view.app_settings.notify_on_complete && !focused {
                                let source = pane.running_cmd.clone().unwrap_or_else(|| profile_title(&pane.profile));
                                view.native.send_desktop_notification(
                                    tab.title(),
                                    &format!("{source} needs your attention"),
                                    tab_id,
                                );
                            }
                        }
                        SessionMsg::Event(Event::Exit) => {
                            pane.exited = true;
                            view.close_exited_pane(tab_ix, pane_ix, cx);
                        }
                        SessionMsg::Event(Event::TextAreaSizeRequest(formatter)) => {
                            let (cols, rows, cell_w, cell_h) = {
                                let s = pane.session.borrow();
                                (
                                    s.cols as u16,
                                    s.rows as u16,
                                    s.cell_width.round().max(1.0) as u16,
                                    s.cell_height.round().max(1.0) as u16,
                                )
                            };
                            let reply = formatter(alacritty_terminal::event::WindowSize {
                                num_lines: rows,
                                num_cols: cols,
                                cell_width: cell_w,
                                cell_height: cell_h,
                            });
                            pane.session.borrow_mut().write_bytes(reply.as_bytes());
                        }
                        SessionMsg::Event(Event::PtyWrite(s)) => {
                            pane.session.borrow_mut().write_bytes(s.as_bytes());
                        }
                        SessionMsg::Event(Event::ColorRequest(index, formatter)) => {
                            // OSC 4/10/11/12 colour query (`\e]11;?`): answe
                            // with what is actually on screen — the current
                            // theme, or a program's own earlier override — so
                            // CLI agents can adapt to the live palette.
                            let over = *pane.session.borrow().term.colors();
                            let color = view.theme.color_at(index, &over);
                            let reply = formatter(alacritty_terminal::vte::ansi::Rgb {
                                r: (color.r * 255.0).round() as u8,
                                g: (color.g * 255.0).round() as u8,
                                b: (color.b * 255.0).round() as u8,
                            });
                            pane.session.borrow_mut().write_bytes(reply.as_bytes());
                        }
                        SessionMsg::Event(_) => {}
                    }
                    cx.notify();
                    true
                });
                if !matches!(keep, Ok(true)) {
                    break;
                }
            }
            crate::log_line("watch: session channel closed");
        })
        .detach();
        owner
    }

    #[allow(dead_code)]
    pub(crate) fn active_tab(&self) -> Option<&Tab> {
        self.tabs.get(self.active)
    }

    /// Pane that owns the keyboard and the status bar.
    pub(crate) fn active_pane(&self) -> Option<&Pane> {
        self.tabs
            .get(self.active)
            .and_then(|tab| tab.panes.get(tab.active_pane))
    }

    pub(crate) fn active_pane_mut(&mut self) -> Option<&mut Pane> {
        let active = self.active;
        self.tabs
            .get_mut(active)
            .and_then(|tab| {
                let p = tab.active_pane;
                tab.panes.get_mut(p)
            })
    }

    pub(crate) fn active_mode(&self) -> TermMode {
        self.active_pane()
            .map(|pane| *pane.session.borrow().term.mode())
            .unwrap_or_else(TermMode::empty)
    }

    pub(crate) fn write_to_shell(&self, bytes: &[u8]) {
        if let Some(pane) = self.active_pane() {
            pane.session.borrow_mut().write_bytes(bytes);
        }
    }

    pub(crate) fn focus_main(&self, window: &mut Window) {
        if self.settings_open {
            window.focus(&self.settings_focus);
        } else {
            window.focus(&self.focus);
        }
    }

    pub(crate) fn toggle_profile_menu(&mut self, cx: &mut Context<Self>) {
        if self.profile_closing {
            // Clicking the caret again while the menu fades keeps it open.
            self.profile_closing = false;
        } else {
            if !self.profile_menu {
                self.refresh_launch_menu();
            }
            self.profile_menu = !self.profile_menu;
        }
        cx.notify();
    }

    pub(crate) fn refresh_launch_menu(&mut self) {
        if self.app_settings.scan_profiles_on_startup {
            self.user_profile.verify_installed();
        } else {
            self.user_profile.reload_tool_preferences();
        }
    }

    pub fn rescan_environment(&mut self, cx: &mut Context<Self>) {
        self.show_update_toast("Rescanning environment & shells...".to_string(), true, cx);
        let config_path = self.app_settings.ssh_config_path.clone();
        cx.spawn(async move |this, cx| {
            let (tx, rx) = smol::channel::bounded(1);
            crate::discovery::scan_background(config_path, move |env| {
                let _ = tx.try_send(env);
            });
            if let Ok(fresh_env) = rx.recv().await {
                let _ = this.update(cx, |view, cx| {
                    view.reconcile_discovered_environment(fresh_env);
                    view.user_profile.save();
                    view.show_update_toast("Environment discovery up to date".to_string(), true, cx);
                });
            }
        }).detach();
    }

    pub(crate) fn reconcile_discovered_environment(&mut self, mut env: crate::discovery::DiscoveredEnv) -> bool {
        if env.ssh_config_path != self.app_settings.ssh_config_path {
            env.ssh_config_path.clone_from(&self.app_settings.ssh_config_path);
            env.ssh_hosts.clone_from(&self.user_profile.ssh_hosts);
        }
        self.user_profile.reconcile(env)
    }

    pub(crate) fn refresh_ssh_hosts(&mut self, cx: &mut Context<Self>) {
        let config_path = self.app_settings.ssh_config_path.clone();
        self.user_profile.select_ssh_config(config_path.as_deref());
        cx.spawn(async move |this, cx| {
            let (path, hosts) = smol::unblock(move || {
                let hosts = crate::ssh_config::discover_hosts(config_path.as_deref());
                (config_path, hosts)
            }).await;
            let _ = this.update(cx, |view, cx| {
                if view.app_settings.ssh_config_path == path {
                    view.user_profile.ssh_hosts = hosts;
                    view.user_profile.save();
                    cx.notify();
                }
            });
        }).detach();
    }

    pub(crate) fn set_tab_layout(&mut self, position: &str, cx: &mut Context<Self>) {
        self.app_settings.tab_bar_position = position.to_owned();
        self.borderless_top_bar = super::tab_bar::BorderlessTopBar::Hidden;
        match position {
            "sidebar" => {
                self.sidebar_mode = super::sidebar::SidebarMode::Expanded;
                self.sidebar_open = true;
            }
            "borderless" => {
                self.sidebar_mode = super::sidebar::SidebarMode::Hidden;
                self.sidebar_open = false;
            }
            _ => {}
        }
        self.reveal_selected_tab = true;
        self.sync_and_save_settings();
        cx.notify();
    }

    pub(crate) fn cycle_sidebar_mode(&mut self, cx: &mut Context<Self>) {
        if self.app_settings.tab_bar_position != "sidebar" {
            self.app_settings.tab_bar_position = "sidebar".to_string();
            self.sidebar_mode = crate::view::sidebar::SidebarMode::Expanded;
            self.sidebar_open = true;
            self.reveal_selected_tab = true;
            cx.notify();
            return;
        }
        self.sidebar_mode = match self.sidebar_mode {
            crate::view::sidebar::SidebarMode::Expanded => crate::view::sidebar::SidebarMode::Compact,
            _ => crate::view::sidebar::SidebarMode::Expanded,
        };
        self.sidebar_open = true;
        self.reveal_selected_tab = true;
        cx.notify();
    }

    pub(crate) fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.cycle_sidebar_mode(cx);
    }

    /// Fade the profile (new-tab) menu out, then unmount it.
    pub(crate) fn dismiss_profile(&mut self, cx: &mut Context<Self>) {
        if self.profile_closing {
            return;
        }
        self.profile_closing = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(OVERLAY_OUT_MS))
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.profile_closing {
                    view.profile_closing = false;
                    view.profile_menu = false;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Modal confirmation shown when `confirm_close_process` is on and the
    /// target tab (or the window) still has a live shell.
    pub(crate) fn confirm_close_dialog(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let window_close = self.pending_close_window;
        let title = if window_close {
            "Close Atlas Terminal?"
        } else {
            "Close running tab?"
        };
        let body = if window_close {
            "One or more shells are still running. Close the window anyway?"
        } else {
            "This tab is still running. Close it anyway?"
        };
        let confirm_label = if window_close { "Close window" } else { "Close tab" };

        let cancel = div()
            .id(ElementId::named_usize("confirm-close-cancel", 0))
            .h(px(28.0))
            .px(px(12.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.0))
            .border_1()
            .border_color(theme.elevated_border)
            .bg(theme.card_hover)
            .text_size(px(12.0))
            .text_color(theme.chrome_fg_active)
            .hover({
                let hover = theme.card_hover;
                move |style| style.bg(hover)
            })
            .on_click(cx.listener(|view, _: &ClickEvent, window, cx| {
                view.cancel_pending_close(window, cx);
            }))
            .child("Cancel");

        let confirm = div()
            .id(ElementId::named_usize("confirm-close-ok", 0))
            .h(px(28.0))
            .px(px(12.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.0))
            .border_1()
            .border_color(theme.accent)
            .bg(Rgba {
                a: 0.22,
                ..theme.accent
            })
            .text_size(px(12.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme.accent)
            .hover({
                let hover = Rgba {
                    a: 0.32,
                    ..theme.accent
                };
                move |style| style.bg(hover)
            })
            .on_click(cx.listener(|view, _: &ClickEvent, window, cx| {
                view.confirm_pending_close(window, cx);
            }))
            .child(confirm_label);

        div()
            .absolute()
            .top(px(140.0))
            .left(px(0.0))
            .right(px(0.0))
            .flex()
            .flex_row()
            .justify_center()
            .child(
                div()
                    .id(ElementId::named_usize("confirm-close-panel", 0))
                    .w(px(400.0))
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .p(px(16.0))
                    .rounded(px(12.0))
                    .bg(theme.elevated_bg)
                    .border_1()
                    .border_color(theme.elevated_border)
                    .shadow_lg()
                    .child(
                        div()
                            .text_size(px(13.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.chrome_fg_active)
                            .child(title),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(theme.chrome_fg)
                            .child(body),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .justify_end()
                            .gap(px(8.0))
                            .child(cancel)
                            .child(confirm),
                    ),
            )
            .into_any_element()
    }

    pub(crate) fn handle_file_drop(&mut self, paths: &[PathBuf], cx: &mut Context<Self>) {
        if paths.is_empty() {
            return;
        }
        let is_wsl = self
            .active_pane()
            .map(|p| matches!(p.profile, Profile::Wsl))
            .unwrap_or(false);
        let formatted = crate::workspace::format_dropped_paths(paths, is_wsl);
        if !formatted.is_empty() {
            self.paste_text(&formatted, cx);
        }
    }

    fn saved_tabs(&self) -> Vec<crate::workspace::SavedTab> {
        self
            .tabs
            .iter()
            .filter(|t| !t.motion.closing)
            .map(|t| {
                let panes = t
                    .panes
                    .iter()
                    .filter(|p| !p.closing)
                    .map(|p| {
                        let live = p
                            .session
                            .borrow()
                            .pid
                            .and_then(crate::cwd::process_cwd);
                        let cwd = crate::workspace::sanitize_working_dir(live.or_else(|| p.cwd.clone()))
                            .or_else(home_dir);
                        crate::workspace::SavedPane {
                            profile: self.user_profile.launcher_id(&p.profile),
                            cwd,
                        }
                    })
                    .collect();
                let axis = if t.axis == SplitAxis::Rows {
                    "rows".to_string()
                } else {
                    "columns".to_string()
                };
                crate::workspace::SavedTab {
                    custom_title: t.custom_title.clone(),
                    active_pane: t.active_pane,
                    axis,
                    tile_tree: Some(t.tile_tree.clone()),
                    panes,
                }
            })
            .collect()
    }

    pub(crate) fn save_session(&self, cx: &gpui::App) {
        let mut tabs = self.saved_tabs();
        let active_tab = self.tabs.iter().take(self.active).filter(|tab| !tab.motion.closing).count();
        for window in cx.windows().into_iter().filter(|window| *window != self.window) {
            if let Some(window) = window.downcast::<Self>() {
                if let Ok(view) = window.read(cx) {
                    tabs.extend(view.saved_tabs());
                }
            }
        }
        if tabs.is_empty() {
            return;
        }

        let saved = crate::workspace::SavedSession {
            active_tab: active_tab.min(tabs.len() - 1),
            tabs,
        };

        if let Ok(json) = serde_json::to_string_pretty(&saved) {
            let session_path = crate::user_data_dir().join("sessions").join("last_session.json");
            let _ = std::fs::write(session_path, json);
        }
    }

    pub(crate) fn restore_session(&mut self, cx: &mut Context<Self>) -> bool {
        let session_path = crate::user_data_dir().join("sessions").join("last_session.json");
        let Ok(data) = std::fs::read_to_string(&session_path) else {
            return false;
        };
        let Ok(saved) = serde_json::from_str::<crate::workspace::SavedSession>(&data) else {
            return false;
        };
        if saved.tabs.is_empty() {
            return false;
        }

        let (init_cols, init_rows) = self.default_grid_size();
        let mut restored_tabs = Vec::new();

        for saved_tab in saved.tabs {
            let tab_id = next_tab_id();
            let mut restored_panes = Vec::new();

            for saved_pane in saved_tab.panes {
                let epoch = self.next_epoch;
                self.next_epoch += 1;
                let profile = self.user_profile.restore_profile(&saved_pane.profile);
                let cwd = crate::workspace::sanitize_working_dir(saved_pane.cwd)
                    .or_else(|| crate::workspace::resolve_start_directory("current", None));

                match Session::spawn(
                    init_cols,
                    init_rows,
                    cwd.clone(),
                    profile.clone(),
                    self.app_settings.scrollback_lines,
                    self.app_settings.ssh_config_path.as_deref(),
                    self.profile_arguments(&profile),
                    SessionStartup::Shell,
                ) {
                    Ok((session, rx)) => {
                        let session = Rc::new(RefCell::new(session));
                        let watch_owner = Self::watch(epoch, &session, rx, cx);
                        let live_cwd = session.borrow().pid.and_then(crate::cwd::process_cwd).or(cwd);
                        restored_panes.push(Pane {
                            epoch,
                            watch_owner,
                            profile: profile.clone(),
                            title: profile_title(&profile),
                            session: session.clone(),
                            cwd: live_cwd,
                            branch: None,
                            exited: false,
                            cursor_motion: CursorMotionState::default(),
                            ascii_ink: crate::terminal::AsciiInkState::default(),
                            pane_expansion: 1.0,
                            focus_progress: 1.0,
                            scrollbar_highlight: 0.0,
                            closing: false,
                            running_cmd: None,
                            running_icon: None,
                        });
                    }
                    Err(err) => {
                        eprintln!("failed to restore pane {}: {err:#}", saved_pane.profile);
                    }
                }
            }

            if !restored_panes.is_empty() {
                let axis = if saved_tab.axis.eq_ignore_ascii_case("rows") {
                    SplitAxis::Rows
                } else {
                    SplitAxis::Columns
                };
                let active_pane = saved_tab.active_pane.min(restored_panes.len().saturating_sub(1));
                let tile_tree = match saved_tab.tile_tree {
                    Some(tree) if tree.root.pane_count() == restored_panes.len() => tree,
                    _ => {
                        let mut tree = crate::tiling::TileTree::new(0);
                        for idx in 1..restored_panes.len() {
                            tree.split(idx - 1, idx, axis);
                        }
                        tree
                    }
                };
                restored_tabs.push(Tab {
                    id: tab_id,
                    custom_title: saved_tab.custom_title,
                    panes: restored_panes,
                    active_pane,
                    axis,
                    tile_tree,
                    maximized: false,
                    motion: TabMotion::default(),
                    font_size: None,
                });
            }
        }

        if restored_tabs.is_empty() {
            return false;
        }

        self.tabs = restored_tabs;
        self.active = saved.active_tab.min(self.tabs.len().saturating_sub(1));
        cx.notify();
        true
    }

    pub fn open_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search_open = true;
        if self.palette_open {
            self.close_palette(window, cx);
        }
        if self.rename_open {
            self.close_rename(window, cx);
        }
        window.focus(&self.search_focus);
        if !self.search_query.text().is_empty() {
            self.perform_search(cx);
        }
        cx.notify();
    }

    pub fn close_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search_open = false;
        self.search_query.cancel_composition();
        self.search_matches.clear();
        self.focus_main(window);
        cx.notify();
    }

    pub fn perform_search(&mut self, cx: &mut Context<Self>) {
        let query = self.search_query.text().trim().to_lowercase();
        self.search_matches.clear();
        self.search_index = 0;

        if query.is_empty() {
            cx.notify();
            return;
        }

        let session = match self.active_pane() {
            Some(pane) => pane.session.clone(),
            None => return,
        };

        let s_borrow = session.borrow();
        let term = &s_borrow.term;
        let history_size = term.history_size();
        let screen_lines = term.screen_lines();
        let total_cols = term.columns();

        let mut lines: Vec<(Line, Vec<(Point, char)>, bool)> = Vec::new();
        let start_line = -(history_size as i32);
        let end_line = (screen_lines as i32) - 1;

        for l in start_line..=end_line {
            let line = Line(l);
            let row = &term.grid()[line];
            let mut cells = Vec::new();
            let mut wraps = false;

            for c in 0..total_cols {
                let col = Column(c);
                let cell = &row[col];
                if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                    continue;
                }
                if cell.flags.contains(Flags::WRAPLINE) {
                    wraps = true;
                }
                let ch = if (cell.c as u32) < 32 && cell.c != '\t' {
                    ' '
                } else {
                    cell.c
                };
                cells.push((Point::new(line, col), ch));
            }
            lines.push((line, cells, wraps));
        }

        struct LogLine {
            text: String,
            points: Vec<Point>,
        }
        let mut logical_lines: Vec<LogLine> = Vec::new();
        let mut cur_log = LogLine {
            text: String::new(),
            points: Vec::new(),
        };

        for (_, cells, wraps_next) in lines {
            for (pt, ch) in cells {
                cur_log.text.push(ch);
                cur_log.points.push(pt);
            }
            if !wraps_next {
                logical_lines.push(cur_log);
                cur_log = LogLine {
                    text: String::new(),
                    points: Vec::new(),
                };
            }
        }
        if !cur_log.text.is_empty() {
            logical_lines.push(cur_log);
        }
        drop(s_borrow);

        let mut matches = Vec::new();
        let query_chars_len = query.chars().count();
        for log in logical_lines {
            let lower_text = log.text.to_lowercase();
            let mut search_from = 0;
            while let Some(byte_idx) = lower_text[search_from..].find(&query) {
                let actual_byte_idx = search_from + byte_idx;
                let char_start = lower_text[..actual_byte_idx].chars().count();
                let char_end = char_start + query_chars_len - 1;

                if char_end < log.points.len() {
                    let start_pt = log.points[char_start];
                    let end_pt = log.points[char_end];
                    matches.push((start_pt, end_pt));
                }
                search_from = actual_byte_idx + query.len().max(1);
            }
        }

        self.search_matches = matches;
        if !self.search_matches.is_empty() {
            self.search_index = 0;
            self.scroll_to_search_match(0, cx);
        }

        cx.notify();
    }

    pub fn scroll_to_search_match(&mut self, match_ix: usize, cx: &mut Context<Self>) {
        let target_line = match self.search_matches.get(match_ix) {
            Some((start, _)) => start.line.0,
            None => return,
        };
        let session = match self.active_pane() {
            Some(pane) => pane.session.clone(),
            None => return,
        };
        self.scroll_anim = None;
        let (screen_lines, history_size, current_offset) = {
            let s = session.borrow();
            (s.term.screen_lines(), s.term.history_size(), s.term.renderable_content().display_offset as i32)
        };
        let desired_offset = (-target_line - (screen_lines as i32 / 2)).clamp(0, history_size as i32);
        let delta = desired_offset - current_offset;
        if delta != 0 {
            session.borrow_mut().term.scroll_display(alacritty_terminal::grid::Scroll::Delta(delta));
        }
        cx.notify();
    }

    pub fn next_search_match(&mut self, cx: &mut Context<Self>) {
        if self.search_matches.is_empty() {
            return;
        }
        self.search_index = (self.search_index + 1) % self.search_matches.len();
        self.scroll_to_search_match(self.search_index, cx);
        cx.notify();
    }

    pub fn prev_search_match(&mut self, cx: &mut Context<Self>) {
        if self.search_matches.is_empty() {
            return;
        }
        self.search_index = if self.search_index == 0 {
            self.search_matches.len() - 1
        } else {
            self.search_index - 1
        };
        self.scroll_to_search_match(self.search_index, cx);
        cx.notify();
    }

    pub fn handle_search_key(&mut self, ks: &Keystroke, window: &mut Window, cx: &mut Context<Self>) {
        match ks.key.as_str() {
            "escape" | "esc" => self.close_search(window, cx),
            "enter" | "return" => {
                if ks.modifiers.shift {
                    self.prev_search_match(cx);
                } else {
                    self.next_search_match(cx);
                }
            }
            "up" => self.prev_search_match(cx),
            "down" => self.next_search_match(cx),
            "backspace" => {
                if self.search_query.backspace() {
                    self.perform_search(cx);
                }
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    pub(crate) fn search_bar(&self, theme: &Theme, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let width = px(358.0).min((window.viewport_size().width - px(24.0)).max(px(0.0)));
        let show_count = width >= px(260.0);
        let has_query = !self.search_query.text().is_empty();
        let match_count = self.search_matches.len();
        let count_text = if !has_query {
            String::new()
        } else if match_count == 0 {
            "No results".to_string()
        } else {
            format!("{} of {}", self.search_index + 1, match_count)
        };

        let is_no_results = match_count == 0 && has_query;
        let focused = self.search_focus.is_focused(window);
        let input = self.search_query.render(
            "Find in terminal...",
            theme,
            &self.search_focus,
            super::input::QueryTarget::Search,
            focused && window.is_window_active() && self.cursor_on,
            cx,
        );

        let prev_btn = div()
            .id(ElementId::named_usize("search-prev", 0))
            .flex_none()
            .w(px(22.0))
            .h(px(22.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.0))
            .hover(|s| s.bg(theme.card_hover))
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, cx.listener(|view, _, _, cx| {
                view.prev_search_match(cx);
            }))
            .child(svg().path(crate::icons::CHEVRON_UP).size(px(13.0)).text_color(theme.chrome_fg_active));

        let next_btn = div()
            .id(ElementId::named_usize("search-next", 0))
            .flex_none()
            .w(px(22.0))
            .h(px(22.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.0))
            .hover(|s| s.bg(theme.card_hover))
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, cx.listener(|view, _, _, cx| {
                view.next_search_match(cx);
            }))
            .child(svg().path(crate::icons::CHEVRON_DOWN).size(px(13.0)).text_color(theme.chrome_fg_active));

        let close_btn = div()
            .id(ElementId::named_usize("search-close", 0))
            .flex_none()
            .w(px(22.0))
            .h(px(22.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.0))
            .hover(|s| s.bg(theme.card_hover))
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, cx.listener(|view, _, window, cx| {
                view.close_search(window, cx);
            }))
            .child(svg().path(crate::icons::CLOSE).size(px(11.0)).text_color(theme.chrome_fg));

        div()
            .id(ElementId::named_usize("search-bar-pill", 0))
            .absolute()
            .top(px(44.0))
            .right(px(12.0))
            .w(width)
            .h(px(34.0))
            .flex()
            .flex_row()
            .items_center()
            .bg(theme.elevated_bg)
            .border_1()
            .border_color(theme.elevated_border)
            .rounded(px(8.0))
            .shadow_md()
            .px(px(8.0))
            .gap(px(6.0))
            .track_focus(&self.search_focus)
            .on_mouse_down(MouseButton::Left, cx.listener(|view, _, window, cx| {
                if view.search_open {
                    window.focus(&view.search_focus);
                }
                cx.stop_propagation();
            }))
            .on_mouse_down_out(cx.listener(|view, _, window, cx| {
                if view.search_focus.is_focused(window) {
                    view.search_query.cancel_composition();
                    view.focus_main(window);
                    cx.notify();
                }
            }))
            .child(
                svg()
                    .path(crate::icons::SEARCH)
                    .size(px(14.0))
                    .text_color(theme.chrome_fg),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .items_center()
                    .text_size(px(12.0))
                    .child(input),
            )
            .when(show_count, |row| {
                row.child(
                    div()
                        .flex_none()
                        .w(px(72.0))
                        .text_right()
                        .truncate()
                        .text_size(px(11.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if is_no_results { rgb(0xE06C75) } else { theme.chrome_fg })
                        .child(count_text),
                )
            })
            .child(div().flex_none().w(px(1.0)).h(px(16.0)).bg(theme.elevated_border))
            .child(prev_btn)
            .child(next_btn)
            .child(close_btn)
            .into_any_element()
    }
}
