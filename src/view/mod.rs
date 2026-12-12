//! AtlasView - core view coordinator, window lifecycle, and primary rendering orchestration.

pub mod actions;
pub mod input;
mod explorer;
pub mod scroll;
pub mod sidebar;
pub mod tab_bar;
mod tab_drag;
mod tabs;
pub mod tiling;
pub mod update;

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use alacritty_terminal::index::Point;
use alacritty_terminal::selection::SelectionType;
use alacritty_terminal::vte::ansi::CursorShape;
use gpui::prelude::*;
use gpui::{
    Animation, AnimationExt, AnyElement, ClickEvent, Context,
    ElementId, FocusHandle, Font, FontFallbacks, IntoElement, KeyDownEvent,
    ModifiersChangedEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Render, Rgba, ScrollHandle,
    SharedString, Window, div, px, relative, rgba,
};

use crate::config::{load_app_settings, AppSettingsFile, SettingsTab};
use crate::icons;
use crate::motion::Motion;
use crate::session::Session;
use crate::theme::{Theme, ThemeRegistry};
use crate::ui::animation::{ease_apple_snappy, BODY_IN_MS, EASE_OUT};
use crate::ui::overlay::{overlay_backdrop, profile_menu};
use crate::updater::{self, ReleaseInfo, UpdaterSettings};
use crate::workspace::{
    git_branch, git_cwd,
    Tab,
};

use self::tab_bar::BorderlessTopBar;
use self::tabs::{SettingsWorkspaceTab, TabKey};

const FLOATING_SIDEBAR_BUTTON_WIDTH: f32 = 26.0;
const FLOATING_SIDEBAR_BUTTON_GAP: f32 = 6.0;

fn in_floating_controls_area(visible: bool, sidebar_toggle: bool, right_inset: f32, y: f32) -> bool {
    let (width, height) = if visible {
        let sidebar_width = if sidebar_toggle {
            FLOATING_SIDEBAR_BUTTON_WIDTH + FLOATING_SIDEBAR_BUTTON_GAP
        } else {
            0.0
        };
        let hover_padding = 4.0;
        (
            tab_bar::WINDOW_CONTROLS_WIDTH + sidebar_width + hover_padding,
            tab_bar::TOP_BAR_HEIGHT + hover_padding,
        )
    } else {
        (42.0, 24.0)
    };
    (0.0..width).contains(&right_inset) && (0.0..height).contains(&y)
}

fn tick_scrollbar_highlight(progress: &mut f32, highlighted: bool, dt: f32) -> bool {
    let target = if highlighted { 1.0 } else { 0.0 };
    let diff = target - *progress;
    if diff == 0.0 {
        return false;
    }
    if diff.abs() > 0.005 {
        *progress += diff * (1.0 - (-20.0 * dt).exp());
    } else {
        *progress = target;
    }
    true
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub enum UpdateDownloadState {
    Idle,
    Downloading {
        version: String,
        received_bytes: u64,
        total_bytes: u64,
        percent: f32,
    },
    Applying {
        version: String,
    },
    ReadyToRestart {
        version: String,
        prepared: updater::PreparedUpdate,
    },
    Failed {
        version: String,
        error: String,
    },
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct ScrollbarDragState {
    pub pane_ix: usize,
    pub start_mouse_y: f32,
    pub start_scroll_ratio: f32,
    pub travel_space: f32,
    pub history: usize,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct SettingsScrollbarDragState {
    pub start_mouse_y: f32,
    pub start_scroll_top: f32,
    pub travel_space: f32,
    pub max_scroll: f32,
}

pub struct AtlasView {
    pub(crate) native: crate::platform::NativeWindow,
    window: gpui::AnyWindowHandle,
    pub(crate) tabs: Vec<Tab>,
    pub(crate) active: usize,
    pub(crate) next_epoch: u64,
    pub(crate) focus: FocusHandle,
    pub(crate) theme: Theme,
    /// Smooth crossfade interpolation (from_theme, to_theme, progress 0.0..1.0).
    pub(crate) theme_transition: Option<(Theme, Theme, f32)>,
    /// Terminal font for the cell grid.
    pub(crate) font: Font,
    /// Active preset index into `registry`.
    pub(crate) theme_id: usize,
    /// Active dark theme preset index into `registry`.
    pub(crate) theme_dark_id: usize,
    /// Active light theme preset index into `registry`.
    pub(crate) theme_light_id: usize,
    /// Color mode: "auto" (system sync), "dark", "light"
    pub(crate) theme_mode: String,
    pub(crate) last_theme_check: std::time::Instant,
    /// Named theme presets: neutral matte charcoal (default) and Warm Paper.
    pub(crate) registry: ThemeRegistry,
    /// Settings page visibility (replaces the terminal sheet).
    pub(crate) settings_open: bool,
    /// What's New release highlights visibility (replaces the terminal sheet).
    pub(crate) about_open: bool,
    settings_workspace_tab: Option<SettingsWorkspaceTab>,
    focus_selected_tab_on_render: bool,
    focused_terminal: Option<Weak<RefCell<Session>>>,
    pub(crate) reveal_selected_tab: bool,
    /// What's New tab mounted on top bar (stays until closed).
    pub(crate) about_tab_open: bool,
    /// Workspace (new-tab profile) menu visibility.
    pub(crate) profile_menu: bool,
    /// Command palette visibility.
    pub(crate) palette_open: bool,
    pub(crate) palette_category: crate::ui::palette::PaletteCategory,
    pub(crate) palette_category_menu_open: bool,
    pub(crate) palette_query: crate::ui::query_input::QueryInput,
    pub(crate) palette_history: Vec<crate::ui::palette::HistoryKey>,
    pub(crate) palette_index: usize,
    /// Smoothly gliding floating pill index in the command palette.
    pub(crate) palette_anim_index: f32,
    /// Rename-tab dialog (palette).
    pub(crate) rename_open: bool,
    pub(crate) rename_value: String,
    /// Pending "confirm before closing" state: the tab to close after the user
    /// confirms, or a whole-window close. Cleared by the dialog actions.
    pub(crate) pending_close_tab: Option<usize>,
    pub(crate) pending_close_window: bool,
    /// Terminal font size in px (settings page).
    pub(crate) font_size: f32,
    /// Cursor override; `None` follows the shell's DECSCUSR.
    pub(crate) cursor_style: Option<CursorShape>,
    /// Blink phase of the cursor (palette/rename carets share it).
    pub(crate) cursor_on: bool,
    /// Continuous breathing phase (0.0 .. 2Ï€) for organic cursor pulse.
    pub(crate) cursor_breath_phase: f32,
    /// Timestamp of last keystroke/output; keeps cursor 100% solid while typing.
    pub(crate) cursor_last_typing: std::time::Instant,
    /// Focus handles for the overlay surfaces.
    pub(crate) settings_focus: FocusHandle,
    pub(crate) palette_focus: FocusHandle,
    pub(crate) rename_focus: FocusHandle,
    pub(crate) search_focus: FocusHandle,
    /// Find in Terminal search state.
    pub(crate) search_open: bool,
    pub(crate) search_query: crate::ui::query_input::QueryInput,
    pub(crate) search_matches: Vec<(alacritty_terminal::index::Point, alacritty_terminal::index::Point)>,
    pub(crate) search_index: usize,
    /// Fade-out flags: an overlay stays mounted while it animates away and a
    /// timer task unmounts it (cleared whenever the open flag drops).
    pub(crate) palette_closing: bool,
    pub(crate) profile_closing: bool,
    /// Bound to a session so tab switches stay safe.
    scroll_anim: Option<(Rc<RefCell<Session>>, scroll::ScrollMotion)>,
    /// Floating auto-hiding scrollbar opacity and activity timer.
    pub(crate) scrollbar_opacity: f32,
    pub(crate) scrollbar_drag: Option<ScrollbarDragState>,
    scrollbar_hovered: Option<Weak<RefCell<Session>>>,
    pub(crate) last_scroll_time: std::time::Instant,
    pub(crate) settings_scrollbar_drag: Option<SettingsScrollbarDragState>,
    pub(crate) settings_scrollbar_hovered: bool,
    pub(crate) settings_scrollbar_highlight: f32,
    pub(crate) settings_scrollbar_opacity: f32,
    pub(crate) settings_last_scroll_time: std::time::Instant,
    borderless_top_bar: BorderlessTopBar,
    completed_window_moves: u32,
    pub(crate) last_background_appearance: Option<gpui::WindowBackgroundAppearance>,
    /// Tab pill currently under the pointer: its hover-only close mark.
    hover_tab: Option<TabKey>,
    /// Tab being dragged with the mouse to reorder slots.
    tab_drag_origin: Option<TabKey>,
    tab_drag_candidate: Option<tab_drag::DragCandidate>,
    /// Whether mouse has exceeded the drag threshold distance (8px).
    pub(crate) tab_is_dragging: bool,
    tab_drag_preview: Option<gpui::WindowHandle<tab_drag::DragPreview>>,
    tab_drop_target: Option<tab_drag::DropTarget>,
    tab_drop_marker: Option<gpui::Bounds<gpui::Pixels>>,
    /// Geometric chrome mark under the pointer (new-tab plus, pane actions).
    /// Painted quads can't inherit hover text colour, so the view tracks it.
    pub(crate) hover_mark: Option<u64>,
    /// Updater settings and runtime state.
    pub(crate) updater_settings: UpdaterSettings,
    pub(crate) is_checking_updates: bool,
    pub(crate) explorer_integration: explorer::Integration,
    pub(crate) manual_status_message: Option<String>,
    pub(crate) last_manual_check: Option<std::time::Instant>,
    pub(crate) available_update: Option<ReleaseInfo>,
    pub(crate) update_panel_open: bool,
    pub(crate) update_panel_closing: bool,
    pub(crate) update_toast: Option<(String, bool, std::time::Instant)>,
    pub(crate) update_download_state: UpdateDownloadState,
    pub(crate) update_cancel_token: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    pub(crate) app_settings: AppSettingsFile,
    pub(crate) settings_tab: SettingsTab,
    pub(crate) settings_search_query: String,
    pub(crate) settings_search_active: bool,
    pub(crate) editor_picker_open: bool,
    pub(crate) editor_choices: Option<Vec<&'static crate::editor::Editor>>,
    pub(crate) editor_arguments_focus: FocusHandle,
    pub(crate) editor_arguments_draft: Option<crate::ui::editor::ArgumentDraft>,
    pub(crate) profile_arguments_focus: FocusHandle,
    pub(crate) profile_arguments_draft: Option<crate::ui::settings::ProfileArgumentDraft>,
    pub(crate) recording_shortcut: Option<String>,
    pub(crate) font_family: String,
    pub(crate) available_fonts: Vec<String>,
    pub(crate) fonts_scanned: bool,
    pub(crate) font_picker_open: bool,
    pub(crate) line_height: f32,
    pub(crate) corner_radius: f32,
    pub(crate) opacity: f32,
    pub(crate) cursor_blink: bool,
    pub(crate) window_was_active: bool,
    pub(crate) mouse_down_pane: Option<usize>,
    pub(crate) mouse_down_point: Option<Point>,
    pub(crate) mouse_down_sel_type: SelectionType,
    pub(crate) last_mouse_btn: Option<u8>,
    pub(crate) last_mouse_cell: Option<(usize, usize)>,
    pub(crate) ime_marked_text: Option<String>,
    pub(crate) ime_marked_cursor: Option<std::ops::Range<usize>>,
    pub(crate) settings_scroll_handle: ScrollHandle,
    pub(crate) palette_scroll_handle: ScrollHandle,
    pub(crate) settings_scroll_pos: f32,
    pub(crate) settings_scroll_target: f32,
    pub(crate) settings_nav_scroll_handle: ScrollHandle,
    pub(crate) tab_bar_scroll_handle: ScrollHandle,
    pub(crate) sidebar_scroll_handle: ScrollHandle,
    pub(crate) hovered_link: Option<(u64, crate::url::DetectedUrl)>,
    pub(crate) sidebar_open: bool,
    pub(crate) sidebar_expansion: f32,
    pub(crate) sidebar_mode: sidebar::SidebarMode,
    pub(crate) sidebar_width: f32,
    pub(crate) sidebar_current_width: f32,
    pub(crate) sidebar_is_resizing: bool,
    floating_controls_visible: bool,
    pub(crate) active_split_resize: Option<(u64, crate::tiling::SplitAxis, f32, f32, f32)>,
    pub(crate) last_settings_mtime: Option<std::time::SystemTime>,
    pub(crate) user_profile: crate::discovery::UserProfile,
}

pub(crate) enum InitialWorkspace {
    Launch { request: crate::WindowLaunch, startup: bool },
    Detached(Tab),
}

pub(crate) fn watch_notifications(cx: &mut gpui::App) {
    let clicks = crate::platform::rounded_corners::notification_clicks();
    cx.spawn(async move |cx| {
        while let Ok(tab_id) = clicks.recv().await {
            if cx.update(|cx| {
                let target = cx.windows().into_iter().filter_map(|window| window.downcast::<AtlasView>())
                    .find(|window| window.read(cx).is_ok_and(|view| view.tabs.iter().any(|tab| tab.id == tab_id && !tab.motion.closing)));
                if let Some(window) = target {
                    let _ = window.update(cx, |view, window, cx| {
                        view.select_tab(TabKey::Terminal(tab_id), window, cx);
                        window.activate_window();
                    });
                }
            }).is_err() {
                break;
            }
        }
    }).detach();
}


pub(crate) fn resolve_terminal_font(family: &str) -> gpui::Font {
    let mut font = gpui::font(SharedString::from(family.to_string()));
    let mut fallbacks = vec![
        "Cascadia Code".to_string(),
        "Consolas".to_string(),
        "JetBrainsMono NF".to_string(),
        "Courier New".to_string(),
        "Segoe UI Emoji".to_string(),
        "Segoe UI Symbol".to_string(),
    ];
    fallbacks.retain(|f| !f.eq_ignore_ascii_case(family));
    font.fallbacks = Some(FontFallbacks::from_fonts(fallbacks));
    font.features = gpui::FontFeatures(std::sync::Arc::new(vec![
        ("calt".to_string(), 1),
        ("liga".to_string(), 1),
    ]));
    font
}

/// Normalize opacity from settings.json: supports percentage notation (e.g. 66 or 67 -> 0.67)
/// as well as standard 0.0..1.0 float values (e.g. 0.0, 0.67, 1.0).
pub(crate) fn normalize_opacity(saved: f32) -> f32 {
    if saved > 1.0 {
        (saved / 100.0).clamp(0.0, 1.0)
    } else {
        saved.clamp(0.0, 1.0)
    }
}

impl AtlasView {
    pub fn new(
        window: &mut Window,
        initial_workspace: InitialWorkspace,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus);
        let registry = ThemeRegistry::standard();
        let mut app_settings = load_app_settings();
        let is_startup = matches!(&initial_workspace, InitialWorkspace::Launch { startup: true, .. });
        let scan_on_startup = is_startup && app_settings.scan_profiles_on_startup;

        let current_pkg_version = env!("CARGO_PKG_VERSION");
        let about_open = false;
        if app_settings.last_version_run.as_deref() != Some(current_pkg_version) {
            app_settings.last_version_run = Some(current_pkg_version.to_string());
            crate::config::save_app_settings(&app_settings);
        }
        let mut user_profile = crate::discovery::UserProfile::load_or_init(
            scan_on_startup,
            app_settings.ssh_config_path.as_deref(),
        );
        user_profile.reload_tool_preferences();
        if !app_settings.default_shell.is_empty() && app_settings.default_shell != "PowerShell" {
            user_profile.default_shell = app_settings.default_shell.clone();
        }
        let theme_mode = app_settings.theme_mode.clone();
        let theme_dark_id = registry
            .find_by_name_or_id(&app_settings.theme_dark)
            .unwrap_or_else(|| registry.find_by_name_or_id(&app_settings.theme).unwrap_or(0));
        let theme_light_id = registry
            .find_by_name_or_id(&app_settings.theme_light)
            .unwrap_or_else(|| registry.find_by_name_or_id("solarized").unwrap_or(3));

        let is_light = match theme_mode.as_str() {
            "light" => true,
            "dark" => false,
            _ => crate::theme::is_system_light_mode(),
        };
        let theme_id = if is_light { theme_light_id } else { theme_dark_id };
        let (initial_theme, is_dark) = registry.resolve(theme_id, &theme_mode);
        let cursor_style = match app_settings.cursor_shape.as_str() {
            "block" => Some(CursorShape::Block),
            "bar" => Some(CursorShape::Beam),
            "underline" => Some(CursorShape::Underline),
            _ => None,
        };
        let font_family = app_settings.font_family.clone();
        let font_size = app_settings.font_size.clamp(10.0, 24.0);
        let line_height = app_settings.line_height.clamp(1.0, 1.8);
        let corner_radius = app_settings.corner_radius.clamp(0.0, 20.0);
        let opacity = if app_settings.blur_enabled {
            normalize_opacity(app_settings.opacity)
        } else {
            1.0
        };
        let cursor_blink = app_settings.cursor_blink;
        crate::log_line(&format!(
            "settings loaded: theme={} mode={} font={} size={:.1} line={:.2} opacity={:.2}",
            app_settings.theme,
            app_settings.theme_mode,
            font_family,
            font_size,
            line_height,
            opacity
        ));

        let font = resolve_terminal_font(&font_family);

        let sidebar_width = 210.0;
        let (sidebar_mode, sidebar_current_width) = if app_settings.tab_bar_position == "sidebar" {
            (sidebar::SidebarMode::Compact, sidebar::COMPACT_WIDTH)
        } else {
            (sidebar::SidebarMode::Expanded, sidebar_width)
        };

        let mut view = Self {
            native: crate::platform::NativeWindow::attach(window),
            window: window.window_handle(),
            tabs: Vec::new(),
            active: 0,
            next_epoch: 1,
            focus,
            theme: initial_theme,
            theme_transition: None,
            font,
            theme_id,
            theme_dark_id,
            theme_light_id,
            theme_mode,
            last_theme_check: std::time::Instant::now(),
            registry,
            settings_open: false,
            about_open,
            settings_workspace_tab: None,
            focus_selected_tab_on_render: false,
            focused_terminal: None,
            reveal_selected_tab: false,
            about_tab_open: about_open,
            profile_menu: false,
            palette_open: false,
            palette_category: crate::ui::palette::PaletteCategory::All,
            palette_category_menu_open: false,
            palette_query: Default::default(),
            palette_history: Vec::new(),
            palette_index: 0,
            palette_anim_index: 0.0,
            rename_open: false,
            rename_value: String::new(),
            pending_close_tab: None,
            pending_close_window: false,
            font_size,
            cursor_style,
            cursor_on: true,
            cursor_breath_phase: 0.0,
            cursor_last_typing: std::time::Instant::now(),
            settings_focus: cx.focus_handle(),
            palette_focus: cx.focus_handle(),
            rename_focus: cx.focus_handle(),
            search_focus: cx.focus_handle(),
            search_open: false,
            search_query: Default::default(),
            search_matches: Vec::new(),
            search_index: 0,
            palette_closing: false,
            profile_closing: false,
            scroll_anim: None,
            scrollbar_opacity: 0.0,
            scrollbar_drag: None,
            scrollbar_hovered: None,
            last_scroll_time: std::time::Instant::now(),
            settings_scrollbar_drag: None,
            settings_scrollbar_hovered: false,
            settings_scrollbar_highlight: 0.0,
            settings_scrollbar_opacity: 0.0,
            settings_last_scroll_time: std::time::Instant::now(),
            borderless_top_bar: BorderlessTopBar::Hidden,
            completed_window_moves: 0,
            last_background_appearance: None,
            hover_tab: None,
            tab_drag_origin: None,
            tab_drag_candidate: None,
            tab_is_dragging: false,
            tab_drag_preview: None,
            tab_drop_target: None,
            tab_drop_marker: None,
            hover_mark: None,
            updater_settings: UpdaterSettings {
                auto_check_updates: app_settings.auto_check_updates,
                update_check_interval_mins: app_settings.update_check_interval_mins,
                last_check_time: app_settings.last_check_time,
                up_to_date_cache: app_settings.update_check_cache.clone(),
                skipped_version: app_settings.skipped_version.clone(),
            },
            is_checking_updates: false,
            explorer_integration: explorer::Integration {
                profiles: crate::explorer_menu::path().and_then(|path| crate::explorer_menu::load(&path).ok()).unwrap_or_default(),
                ..Default::default()
            },
            manual_status_message: None,
            last_manual_check: None,
            available_update: None,
            update_panel_open: false,
            update_panel_closing: false,
            update_toast: None,
            update_download_state: UpdateDownloadState::Idle,
            update_cancel_token: None,
            app_settings: app_settings.clone(),
            settings_tab: SettingsTab::from_str_name(&app_settings.last_settings_tab),
            settings_search_query: String::new(),
            settings_search_active: false,
            editor_picker_open: false,
            editor_choices: None,
            editor_arguments_focus: cx.focus_handle(),
            editor_arguments_draft: None,
            profile_arguments_focus: cx.focus_handle(),
            profile_arguments_draft: None,
            recording_shortcut: None,
            font_family,
            available_fonts: vec!["Cascadia Code".into(), "Cascadia Mono".into(), "JetBrains Mono".into(), "Fira Code".into(), "Consolas".into()],
            fonts_scanned: false,
            font_picker_open: false,
            line_height,
            corner_radius,
            opacity,
            cursor_blink,
            window_was_active: true,
            mouse_down_pane: None,
            mouse_down_point: None,
            mouse_down_sel_type: SelectionType::Simple,
            last_mouse_btn: None,
            last_mouse_cell: None,
            ime_marked_text: None,
            ime_marked_cursor: None,
            settings_scroll_handle: ScrollHandle::new(),
            palette_scroll_handle: ScrollHandle::new(),
            settings_scroll_pos: 0.0,
            settings_scroll_target: 0.0,
            settings_nav_scroll_handle: ScrollHandle::new(),
            tab_bar_scroll_handle: ScrollHandle::new(),
            sidebar_scroll_handle: ScrollHandle::new(),
            hovered_link: None,
            sidebar_open: true,
            sidebar_expansion: sidebar_current_width / sidebar_width,
            sidebar_mode,
            sidebar_width,
            sidebar_current_width,
            sidebar_is_resizing: false,
            floating_controls_visible: false,
            active_split_resize: None,
            last_settings_mtime: std::fs::metadata(crate::user_data_dir().join("settings.json")).and_then(|m| m.modified()).ok(),
            user_profile,
        };
        view.native.set_dark_mode(is_dark);
        view.native.set_opacity(opacity);

        if scan_on_startup {
            let config_path = view.app_settings.ssh_config_path.clone();
            cx.spawn(async move |this, cx| {
                let (tx, rx) = smol::channel::bounded(1);
                crate::discovery::scan_background(config_path, move |env| {
                    let _ = tx.try_send(env);
                });
                if let Ok(fresh_env) = rx.recv().await {
                    let _ = this.update(cx, |view, cx| {
                        if view.app_settings.scan_profiles_on_startup && view.reconcile_discovered_environment(fresh_env) {
                            view.user_profile.save();
                            crate::log_line("user profile & environment discovery reconciled from background scan");
                            cx.notify();
                        }
                    });
                }
            }).detach();
        }
        match initial_workspace {
            InitialWorkspace::Launch { request, startup } => {
                view.load_initial_tabs(request.directory, request.profile, request.file, startup, cx);
            }
            InitialWorkspace::Detached(tab) => view.receive_tab(tab, None, cx),
        }
        window.focus(&view.focus);
        cx.on_blur(&view.search_focus, window, |view, _, cx| {
            view.search_query.cancel_composition();
            cx.notify();
        }).detach();
        cx.on_blur(&view.palette_focus, window, |view, _, cx| {
            view.palette_query.cancel_composition();
            cx.notify();
        }).detach();
        cx.observe_window_activation(window, |view, window, cx| {
            view.sync_terminal_focus(window);
            if !window.is_window_active() {
                view.clear_link_hover(cx);
                view.finish_pointer_drag(cx);
                view.dismiss_borderless_top_bar(cx);
            }
        }).detach();

        // Window close is interruptible while shells are still alive and the
        // user asked for confirmation. Confirming calls `remove_window()`,
        // which bypasses this callback; cancelling just clears the dialog.
        let view_handle = cx.entity().downgrade();
        window.on_window_should_close(cx, move |_window, cx| {
            let mut allow = true;
            if let Some(handle) = view_handle.upgrade() {
                let _ = handle.update(cx, |view, cx| {
                    if view.pending_close_window {
                        allow = false;
                    } else {
                        view.finish_pointer_drag(cx);
                        view.save_session(cx);
                    }
                });
            }
            allow
        });

        // Motion & breathing ticker: drives continuous kinetic cursor gliding,
        // organic sinusoidal breathing, theme crossfading, palette gliding,
        // auto-hiding scrollbar transitions, settings kinetic scroll, and tab/pane collapses.
        let motion_ticker = cx.spawn_in(window, async move |this, cx| {
            let mut last_tick = std::time::Instant::now();
            let mut next_sleep_ms = 4u64;
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(next_sleep_ms))
                    .await;
                let now = std::time::Instant::now();
                let dt = (now - last_tick).as_secs_f32().min(0.05);
                last_tick = now;

                let alive = this.update_in(cx, |view, window, cx| {
                    let mut needs_paint = false;
                    let mut active_motion = false;

                    // 1. Organic cursor breathing (soft sinusoidal alpha when idle)
                    // Pauses when settings or modal overlays are open to prevent wasted redraws
                    let typing_elapsed = view.cursor_last_typing.elapsed().as_millis();
                    let should_breathe = !view.settings_open
                        && !view.palette_open
                        && !view.profile_menu
                        && !view.rename_open
                        && !view.update_panel_open;
                    if should_breathe && typing_elapsed > 450 {
                        view.cursor_breath_phase =
                            (view.cursor_breath_phase + dt * 4.5) % (std::f32::consts::PI * 2.0);
                        needs_paint = true;
                    } else if view.cursor_breath_phase != 0.0 {
                        view.cursor_breath_phase = 0.0;
                    }

                    // 2. Theme crossfade interpolation (zero-flash smooth transition)
                    if let Some((ref from, ref to, ref mut t)) = view.theme_transition {
                        active_motion = true;
                        *t = (*t + dt * 7.0).min(1.0);
                        view.theme = Theme::interpolate(from, to, EASE_OUT.eval(*t));
                        needs_paint = true;
                        if *t >= 1.0 {
                            view.theme = to.clone();
                            view.theme_transition = None;
                        }
                    }

                    // Auto dark/light system sync check (checks Windows registry every 1.5 seconds)
                    if view.theme_mode == "auto" && view.last_theme_check.elapsed().as_millis() > 1500 {
                        view.last_theme_check = std::time::Instant::now();
                        let sys_light = crate::theme::is_system_light_mode();
                        let target_id = if sys_light { view.theme_light_id } else { view.theme_dark_id };
                        let (target, is_dark) = view.registry.resolve(target_id, &view.theme_mode);
                        if target_id != view.theme_id
                            || (view.theme.bg.r - target.bg.r).abs() > 0.05
                            || (view.theme.bg.g - target.bg.g).abs() > 0.05
                            || (view.theme.bg.b - target.bg.b).abs() > 0.05
                        {
                            view.theme_id = target_id;
                            view.theme_transition = Some((view.theme.clone(), target, 0.0));
                            view.native.set_dark_mode(is_dark);
                            view.sync_and_save_settings();
                            needs_paint = true;
                        }
                    }

                    // 3. Command palette floating sliding selection pill
                    if view.palette_open {
                        let target = view.palette_index as f32;
                        let diff = target - view.palette_anim_index;
                        if diff.abs() > 0.005 {
                            active_motion = true;
                            let factor = (1.0 - (-28.0 * dt).exp()).clamp(0.0, 1.0);
                            view.palette_anim_index += diff * factor;
                            needs_paint = true;
                        } else {
                            view.palette_anim_index = target;
                        }
                    }

                    // Native mouse leave can arrive without a final mouse move over the view.
                    let window_hovered = window.is_window_hovered();
                    if let Some(hovered) = &view.scrollbar_hovered {
                        let position = window.mouse_position();
                        let over_thumb = window_hovered
                            && !view.settings_open
                            && !view.about_open
                            && view.app_settings.scrollbar_mode != "hidden"
                            && view.active_tab().is_some_and(|tab| {
                                tab.panes.iter().enumerate().any(|(index, pane)| {
                                    Rc::as_ptr(&pane.session) == hovered.as_ptr()
                                        && (!tab.maximized || tab.active_pane == index)
                                        && !pane.closing
                                        && pane.session.borrow().scrollbar_geometry
                                            .and_then(|geom| geom.thumb_bounds)
                                            .is_some_and(|bounds| bounds.contains(&position))
                                })
                            });
                        if !over_thumb {
                            view.scrollbar_hovered = None;
                            view.last_scroll_time = now;
                            needs_paint = true;
                        }
                    }
                    if view.settings_scrollbar_hovered
                        && (!window_hovered || !view.settings_open
                            || view.app_settings.scrollbar_mode == "hidden"
                            || view.settings_scroll_handle.max_offset().height <= px(1.0)
                            || view.settings_scroll_handle.bounds().size.height <= px(50.0))
                    {
                        view.settings_scrollbar_hovered = false;
                        view.settings_last_scroll_time = now;
                        needs_paint = true;
                    }

                    // 4. Floating scrollbar fade / visibility
                    if view.app_settings.scrollbar_mode == "always"
                        || view.scrollbar_drag.is_some()
                        || view.scrollbar_hovered.is_some()
                    {
                        if view.scrollbar_opacity < 1.0 {
                            view.scrollbar_opacity = 1.0;
                            needs_paint = true;
                        }
                    } else if view.app_settings.scrollbar_mode == "hidden" {
                        if view.scrollbar_opacity > 0.0 {
                            view.scrollbar_opacity = 0.0;
                            needs_paint = true;
                        }
                    } else {
                        let scroll_idle = view.last_scroll_time.elapsed().as_millis();
                        if scroll_idle < 650 {
                            active_motion = true;
                            if view.scrollbar_opacity < 1.0 {
                                view.scrollbar_opacity = (view.scrollbar_opacity + dt * 10.0).min(1.0);
                                needs_paint = true;
                            }
                        } else if view.scrollbar_opacity > 0.0 {
                            active_motion = true;
                            view.scrollbar_opacity = (view.scrollbar_opacity - dt * 3.5).max(0.0);
                            needs_paint = true;
                        }
                    }

                    // 4a. Settings scrollbar fade / visibility
                    if view.settings_open {
                        if view.app_settings.scrollbar_mode == "always"
                            || view.settings_scrollbar_drag.is_some()
                            || view.settings_scrollbar_hovered
                        {
                            if view.settings_scrollbar_opacity < 1.0 {
                                view.settings_scrollbar_opacity = 1.0;
                                needs_paint = true;
                            }
                        } else if view.app_settings.scrollbar_mode == "hidden" {
                            if view.settings_scrollbar_opacity > 0.0 {
                                view.settings_scrollbar_opacity = 0.0;
                                needs_paint = true;
                            }
                        } else {
                            let scroll_idle = view.settings_last_scroll_time.elapsed().as_millis();
                            if scroll_idle < 650 {
                                active_motion = true;
                                if view.settings_scrollbar_opacity < 1.0 {
                                    view.settings_scrollbar_opacity = (view.settings_scrollbar_opacity + dt * 10.0).min(1.0);
                                    needs_paint = true;
                                }
                            } else if view.settings_scrollbar_opacity > 0.0 {
                                active_motion = true;
                                view.settings_scrollbar_opacity = (view.settings_scrollbar_opacity - dt * 3.5).max(0.0);
                                needs_paint = true;
                            }
                        }
                    }

                    let settings_highlighted = view.settings_open
                        && (view.settings_scrollbar_drag.is_some() || view.settings_scrollbar_hovered);
                    if tick_scrollbar_highlight(&mut view.settings_scrollbar_highlight, settings_highlighted, dt) {
                        active_motion = true;
                        needs_paint = true;
                    }

                    let bar = view.borderless_top_bar;
                    if bar != BorderlessTopBar::Hidden {
                        let window_motion = view.native.window_move_resize();
                        let window_drag = window_motion.active || window_motion.completed != view.completed_window_moves;
                        view.completed_window_moves = window_motion.completed;
                        let position = window.mouse_position();
                        let hovered = window.is_window_hovered()
                            && window.is_window_active()
                            && (px(0.0)..window.viewport_size().width).contains(&position.x)
                            && (px(0.0)..px(bar.height(now))).contains(&position.y);
                        let next = if view.app_settings.tab_bar_position == "borderless" {
                            bar.tick(now, hovered || view.profile_menu || view.tab_is_dragging, window_drag)
                        } else {
                            BorderlessTopBar::Hidden
                        };
                        view.borderless_top_bar = next;

                        let animating = matches!(
                            next,
                            BorderlessTopBar::SlidingIn { .. } | BorderlessTopBar::SlidingOut { .. }
                        );
                        if next == BorderlessTopBar::Hidden {
                            view.clear_link_hover(cx);
                        }
                        active_motion |= animating;
                        needs_paint |= next != bar || animating;
                    }


                    // 5. Tab close animations
                    let mut tabs_to_remove = Vec::new();
                    for (i, tab) in view.tabs.iter_mut().enumerate() {
                        let changed = tab.motion.tick(dt);
                        active_motion |= changed;
                        needs_paint |= changed;
                        if tab.motion.closed() {
                            tabs_to_remove.push(i);
                        }
                    }
                    if let Some(tab) = &mut view.settings_workspace_tab {
                        let changed = tab.motion.tick(dt);
                        active_motion |= changed;
                        needs_paint |= changed;
                        if tab.motion.closed() {
                            view.settings_workspace_tab = None;
                        }
                    }
                    for &i in tabs_to_remove.iter().rev() {
                        let removed = view.remove_terminal_tab(i);
                        for pane in removed.panes {
                            if !pane.exited {
                                pane.session.borrow_mut().kill();
                            }
                        }
                    }
                    if !tabs_to_remove.is_empty() {
                        crate::session::trim_working_set();
                    }

                    // 6. Spatial cursor warp smear, split pane expansion and pane collapse
                    let hovered_scrollbar = view.scrollbar_hovered.as_ref().map(Weak::as_ptr);
                    let dragged_scrollbar = view.scrollbar_drag.as_ref().map(|drag| drag.pane_ix);
                    for (tab_index, tab) in view.tabs.iter_mut().enumerate() {
                        let mut panes_to_remove = Vec::new();
                        for (p_ix, pane) in tab.panes.iter_mut().enumerate() {
                            let scrollbar_highlighted = tab_index == view.active
                                && (hovered_scrollbar == Some(Rc::as_ptr(&pane.session))
                                    || dragged_scrollbar == Some(p_ix));
                            if tick_scrollbar_highlight(&mut pane.scrollbar_highlight, scrollbar_highlighted, dt) {
                                active_motion = true;
                                needs_paint = true;
                            }
                            if !pane.cursor_motion.is_settled {
                                pane.cursor_motion.elapsed_secs += dt;
                                if pane.cursor_motion.elapsed_secs >= pane.cursor_motion.duration_secs {
                                    pane.cursor_motion.is_settled = true;
                                    pane.cursor_motion.elapsed_secs = pane.cursor_motion.duration_secs;
                                } else {
                                    active_motion = true;
                                }
                                needs_paint = true;
                            }
                            if (view.app_settings.ascii_ink || view.app_settings.letter_animations) && pane.ascii_ink.has_active_ink() {
                                let still_active = pane.ascii_ink.step(dt);
                                if still_active {
                                    active_motion = true;
                                }
                                needs_paint = true;
                            }
                            if pane.closing {
                                active_motion = true;
                                pane.pane_expansion = (pane.pane_expansion - dt * 10.0).max(0.0);
                                needs_paint = true;
                                if pane.pane_expansion <= 0.0 {
                                    panes_to_remove.push(p_ix);
                                }
                            } else if pane.pane_expansion < 1.0 {
                                active_motion = true;
                                pane.pane_expansion = (pane.pane_expansion + dt * 10.0).min(1.0);
                                needs_paint = true;
                            }

                            let target_focus = if p_ix == tab.active_pane { 1.0 } else { 0.0 };
                            if (pane.focus_progress - target_focus).abs() > 0.01 {
                                active_motion = true;
                                pane.focus_progress = (pane.focus_progress + (target_focus - pane.focus_progress) * (dt * 18.0).min(1.0)).clamp(0.0, 1.0);
                                needs_paint = true;
                            } else if pane.focus_progress != target_focus {
                                pane.focus_progress = target_focus;
                            }
                        }
                        for &p_ix in panes_to_remove.iter().rev() {
                            let removed = tab.panes.remove(p_ix);
                            if !removed.exited {
                                removed.session.borrow_mut().kill();
                            }
                            tab.tile_tree.remove_pane(p_ix);
                            if p_ix < tab.active_pane {
                                tab.active_pane = tab.active_pane.saturating_sub(1);
                            }
                            if tab.active_pane >= tab.panes.len() && !tab.panes.is_empty() {
                                tab.active_pane = tab.panes.len() - 1;
                            }
                            if tab.panes.len() == 1 {
                                tab.maximized = false;
                            }
                        }
                        if !panes_to_remove.is_empty() {
                            crate::session::trim_working_set();
                        }
                    }

                    // 7. Terminal smooth kinetic scrolling (unified into ticker)
                    if view.tick_scroll(now, dt) {
                        active_motion = true;
                        needs_paint = true;
                    }

                    // 8. Vertical sidebar kinetic expansion/collapse (3 modes: Expanded, Compact, Hidden)
                    let target_width = if view.sidebar_is_resizing {
                        view.sidebar_width
                    } else {
                        match view.sidebar_mode {
                            sidebar::SidebarMode::Expanded => view.sidebar_width,
                            sidebar::SidebarMode::Compact => sidebar::COMPACT_WIDTH,
                            sidebar::SidebarMode::Hidden => 0.0,
                        }
                    };
                    let prev_compact = view.sidebar_current_width.round().max(0.0) < 100.0;
                    let sidebar_diff = target_width - view.sidebar_current_width;
                    if sidebar_diff.abs() > 0.5 {
                        active_motion = true;
                        let factor = (1.0 - (-22.0 * dt).exp()).clamp(0.0, 1.0);
                        view.sidebar_current_width += sidebar_diff * factor;
                        view.sidebar_expansion = (view.sidebar_current_width / view.sidebar_width.max(1.0)).clamp(0.0, 1.0);
                        view.sidebar_open = view.sidebar_mode != sidebar::SidebarMode::Hidden;
                        needs_paint = true;
                    } else if view.sidebar_current_width != target_width {
                        view.sidebar_current_width = target_width;
                        view.sidebar_expansion = (view.sidebar_current_width / view.sidebar_width.max(1.0)).clamp(0.0, 1.0);
                        view.sidebar_open = view.sidebar_mode != sidebar::SidebarMode::Hidden;
                        needs_paint = true;
                    }
                    let next_compact = view.sidebar_current_width.round().max(0.0) < 100.0;
                    if prev_compact != next_compact {
                        view.reveal_selected_tab = true;
                    }

                    if needs_paint {
                        cx.notify();
                    }

                    (active_motion, should_breathe)
                });
                match alive {
                    Ok((active_motion, should_breathe)) => {
                        next_sleep_ms = if active_motion {
                            4
                        } else if should_breathe {
                            16
                        } else {
                            33
                        };
                    }
                    Err(_) => break,
                }
            }
        });
        motion_ticker.detach();

        // Background poll for working directory (PEB) and active foreground processes (Toolhelp32).
        // Polls every 400 ms so tab titles and brand icons update instantly when commands run or exit.
        let cwd_poll = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(400))
                    .await;
                if this
                    .update(cx, |view, cx| {
                        let mut pids = Vec::new();
                        for tab in &view.tabs {
                            for pane in &tab.panes {
                                if !pane.exited {
                                    if let Some(pid) = pane.session.borrow().pid {
                                        pids.push(pid);
                                    }
                                }
                            }
                        }

                        let fg_map = if !pids.is_empty() {
                            crate::process::get_foreground_processes(&pids)
                        } else {
                            std::collections::HashMap::new()
                        };

                        let mut changed = false;
                        for tab in &mut view.tabs {
                            for pane in &mut tab.panes {
                                if pane.exited {
                                    continue;
                                }

                                let pid_opt = pane.session.borrow().pid;
                                if let Some(pid) = pid_opt {
                                    let fg = fg_map.get(&pid);
                                    let new_cmd = fg.map(|f| f.display_name.clone());
                                    let new_icon = fg.map(|f| f.icon);

                                    if pane.running_cmd != new_cmd || pane.running_icon != new_icon {
                                        pane.running_cmd = new_cmd;
                                        pane.running_icon = new_icon;
                                        changed = true;
                                    }
                                }

                                let reported = pane.session.borrow().reported_cwd.clone();
                                let Some(cwd) = reported.or_else(|| pid_opt.and_then(crate::cwd::process_cwd)) else {
                                    continue;
                                };
                                if !crate::workspace::is_internal_app_dir(&cwd) && pane.cwd.as_deref() != Some(cwd.as_path()) {
                                    pane.cwd = Some(cwd);
                                    changed = true;
                                }
                                let branch = git_cwd(pane).as_deref().and_then(git_branch);
                                if branch != pane.branch {
                                    pane.branch = branch;
                                    changed = true;
                                }
                            }
                        }
                        if changed {
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        cwd_poll.detach();

        if is_startup {
            view.check_updates_on_startup(cx);
        }
        view.manage_explorer_integration(crate::explorer_integration::Action::Refresh, cx);

        view
    }

    pub(crate) fn close_about(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let was_active = self.about_open;
        self.about_open = false;
        self.about_tab_open = false;
        if was_active {
            if self.tabs.is_empty() && self.settings_workspace_tab.is_some() {
                self.activate_tab(TabKey::Settings, cx);
            } else {
                self.reveal_borderless_top_bar(cx);
            }
        }
        self.focus_main(window);
        cx.notify();
    }

    pub(crate) fn open_about(&mut self, cx: &mut Context<Self>) {
        self.about_tab_open = true;
        self.about_open = true;
        self.settings_open = false;
        self.palette_open = false;
        self.focus_selected_tab_on_render = true;
        self.reveal_selected_tab = true;
        self.reveal_borderless_top_bar(cx);
        cx.notify();
    }

    fn close_own_window(&self, cx: &mut Context<Self>) {
        let window = self.window.downcast::<Self>().expect("Atlas window has an Atlas view");
        cx.defer(move |cx| {
            let _ = window.update(cx, |view, window, cx| {
                view.finish_pointer_drag(cx);
                window.remove_window();
            });
        });
    }

    fn load_initial_tabs(
        &mut self,
        initial_dir: Option<PathBuf>,
        initial_profile: Option<String>,
        initial_file: Option<PathBuf>,
        allow_restore: bool,
        cx: &mut Context<Self>,
    ) {
        let selected_profile = initial_profile.as_deref()
            .filter(|id| *id != crate::explorer_menu::DEFAULT_PROFILE_ID);
        let launcher = selected_profile.and_then(|id| {
            self.user_profile.explorer_launchers().find(|launcher| launcher.id == id)
        });
        let profile_missing = selected_profile.is_some() && launcher.is_none();
        let startup_profile = launcher.map(|launcher| launcher.profile)
            .unwrap_or_else(|| self.get_default_profile());
        let mut restored = false;
        if allow_restore && initial_profile.is_none() && initial_dir.is_none()
            && self
                .app_settings
                .startup_mode
                .eq_ignore_ascii_case("restore_session")
        {
            restored = self.restore_session(cx);
        }
        if !restored {
            let startup_cwd = if initial_profile.is_some() {
                initial_dir
            } else {
                crate::workspace::resolve_start_directory(&self.app_settings.start_directory, initial_dir)
            };
            self.new_tab_with_file(startup_profile, startup_cwd, initial_file.as_deref(), cx);
            if profile_missing {
                self.show_update_toast("Explorer profile unavailable. Opened the default profile.".into(), false, cx);
            }
            self.borderless_top_bar = BorderlessTopBar::Hidden;
        }
    }

    pub(crate) fn active_font_size(&self) -> f32 {
        self.tab_font_size(self.active)
    }

    pub(crate) fn tab_font_size(&self, tab_ix: usize) -> f32 {
        self.tabs.get(tab_ix).and_then(|t| t.font_size).unwrap_or(self.font_size)
    }

    fn reveal_borderless_top_bar(&mut self, cx: &mut Context<Self>) {
        if self.app_settings.tab_bar_position == "borderless" {
            if self.borderless_top_bar == BorderlessTopBar::Hidden {
                self.completed_window_moves = self.native.window_move_resize().completed;
                self.reveal_selected_tab = true;
            }
            self.borderless_top_bar = self.borderless_top_bar.reveal(Instant::now());
            self.clear_link_hover(cx);
        }
    }

    fn dismiss_borderless_top_bar(&mut self, cx: &mut Context<Self>) {
        if self.borderless_top_bar_visible() {
            let window_motion = self.native.window_move_resize();
            if window_motion.active {
                return;
            }
            self.completed_window_moves = window_motion.completed;
            let next = self.borderless_top_bar.dismiss(Instant::now());
            if next != self.borderless_top_bar {
                self.borderless_top_bar = next;
                cx.notify();
            }
        }
    }

    pub(crate) fn top_bar_visible(&self) -> bool {
        self.app_settings.tab_bar_position == "top" || self.borderless_top_bar_visible()
    }

    fn borderless_top_bar_visible(&self) -> bool {
        self.app_settings.tab_bar_position == "borderless"
            && self.borderless_top_bar != BorderlessTopBar::Hidden
    }

    fn floating_controls_enabled(&self) -> bool {
        matches!(self.app_settings.tab_bar_position.as_str(), "sidebar" | "borderless")
            && !self.top_bar_visible()
    }

    fn sidebar_visible(&self) -> bool {
        self.app_settings.tab_bar_position == "sidebar"
            && self.sidebar_mode != sidebar::SidebarMode::Hidden
            && self.sidebar_current_width > 1.0
    }

    fn floating_sidebar_toggle_visible(&self) -> bool {
        self.app_settings.tab_bar_position == "sidebar" && !self.sidebar_visible()
    }

    fn begin_tab_drag(&mut self, key: TabKey, event: &MouseDownEvent) {
        self.tab_drag_candidate = Some(tab_drag::DragCandidate {
            key,
            start: event.position,
            preview_size: self.tab_drag_preview_size(key),
        });
        self.tab_drag_origin = None;
        self.tab_is_dragging = false;
    }

    fn update_tab_drag(&mut self, event: &MouseMoveEvent, window: &Window, cx: &mut Context<Self>) {
        let Some(tab_drag::DragCandidate { key: tab, start, .. }) = self.tab_drag_candidate else {
            return;
        };
        if event.pressed_button != Some(MouseButton::Left) {
            self.finish_pointer_drag(cx);
            return;
        }
        if !self.tab_is_dragging {
            let dx = f32::from(event.position.x - start.x);
            let dy = f32::from(event.position.y - start.y);
            if dx.hypot(dy) < 8.0 { return; }
            self.tab_is_dragging = true;
            self.tab_drag_origin = Some(tab);
            cx.notify();
        }
        if !matches!(tab, TabKey::Terminal(_)) { return; }
        let point = event.position;
        let desktop = self.native.desktop_point(point, window.scale_factor());
        let target = desktop.and_then(|position| self.tab_drop_target(position, cx));
        let show_preview = target.is_some() || self.tab_left_strip(start, point, window);
        if show_preview || self.tab_drag_preview.is_some() || self.tab_drop_target.is_some() {
            let owner = cx.entity().downgrade();
            cx.defer(move |cx| {
                let _ = owner.update(cx, |view, cx| {
                    if view.tab_drag_origin == Some(tab) {
                        view.update_tab_drag_feedback(desktop.filter(|_| show_preview), target, cx);
                    }
                });
            });
        }
    }

    fn tab_left_strip(&self, start: gpui::Point<gpui::Pixels>, point: gpui::Point<gpui::Pixels>, window: &Window) -> bool {
        let strip = if self.top_bar_visible() {
            gpui::size(window.viewport_size().width, px(tab_bar::TOP_BAR_HEIGHT))
        } else {
            gpui::size(px(self.sidebar_current_width), window.viewport_size().height)
        };
        tabs::drop_outside_tab_strip(start, point, strip)
    }

    fn finish_tab_drop(&mut self, event: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab_drag::DragCandidate { key: TabKey::Terminal(id), start, .. }) =
            self.tab_drag_candidate
        else {
            return;
        };
        let point = event.position;
        let target = self.native.desktop_point(point, window.scale_factor())
            .and_then(|position| self.tab_drop_target(position, cx));
        if target.is_none() && !self.tab_left_strip(start, point, window) {
            return;
        }
        self.finish_pointer_drag(cx);
        cx.stop_propagation();
        let owner = cx.entity().downgrade();
        window.defer(cx, move |window, cx| {
            let _ = owner.update(cx, |view, cx| {
                if let Some(target) = target {
                    if view.transfer_tab(id, target, window, cx) {
                        return;
                    }
                }
                view.detach_tab(id, point, window, cx);
            });
        });
    }

    fn finish_pointer_drag(&mut self, cx: &mut Context<Self>) {
        let had_drag = self.tab_drag_candidate.is_some()
            || self.tab_is_dragging
            || self.tab_drag_origin.is_some()
            || self.scrollbar_drag.is_some()
            || self.settings_scrollbar_drag.is_some();
        self.tab_drag_candidate = None;
        self.tab_is_dragging = false;
        self.tab_drag_origin = None;
        if self.scrollbar_drag.take().is_some() {
            self.last_scroll_time = Instant::now();
        }
        if self.settings_scrollbar_drag.take().is_some() {
            self.settings_last_scroll_time = Instant::now();
        }
        self.active_split_resize = None;
        self.clear_tab_drag_feedback(cx);
        if had_drag {
            cx.notify();
        }
    }

    fn sync_terminal_focus(&mut self, window: &Window) {
        let next = if window.is_window_active() && self.focus.is_focused(window)
            && !self.settings_open && !self.about_open
        {
            self.active_pane().map(|pane| Rc::downgrade(&pane.session))
        } else {
            None
        };
        if self.focused_terminal.as_ref().map(Weak::as_ptr) == next.as_ref().map(Weak::as_ptr) {
            return;
        }
        if let Some(previous) = self.focused_terminal.take().and_then(|session| session.upgrade()) {
            previous.borrow_mut().report_focus(false);
        }
        if let Some(session) = next.as_ref().and_then(Weak::upgrade) {
            session.borrow_mut().report_focus(true);
        }
        self.focused_terminal = next;
    }

    pub(crate) fn check_settings_reload(&mut self, cx: &mut Context<Self>) {
        if self.settings_open {
            return;
        }
        let path = crate::user_data_dir().join("settings.json");
        if let Ok(content) = std::fs::read_to_string(&path) {
            if crate::config::is_saved_settings_hash(&content) {
                return;
            }
            if let Ok(m) = std::fs::metadata(&path) {
                if let Ok(mtime) = m.modified() {
                    if self.last_settings_mtime.map_or(true, |last| mtime > last) {
                        self.last_settings_mtime = Some(mtime);
                        crate::config::update_saved_settings_hash(&content);
                        self.reload_settings_from_disk(cx);
                    }
                }
            }
        }
    }
}

impl Render for AtlasView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.focus_selected_tab_on_render) {
            self.focus_main(window);
        }
        self.sync_terminal_focus(window);
        if std::mem::take(&mut self.reveal_selected_tab) {
            self.reveal_selected_tab_in_chrome();
        }
        if !window.modifiers().control || !window.is_window_hovered() {
            self.hovered_link = None;
        }
        let is_active = self.native.is_active();
        if is_active && !self.window_was_active {
            self.check_settings_reload(cx);
            self.user_profile.reload_tool_preferences();
        } else if !is_active && self.window_was_active {
            crate::session::trim_working_set();
        }
        self.window_was_active = is_active;

        // Preview the same result list the palette will render.
        let palette_items = self.palette_open.then(|| self.palette_matches());
        let theme = palette_items
            .as_deref()
            .and_then(|items| self.palette_theme_preview(items))
            .unwrap_or_else(|| self.theme.clone());
        let is_light = theme.is_light();
        let should_blur = self.app_settings.blur_enabled && self.opacity < 0.999 && !is_light;
        let target_appearance = if should_blur {
            if self.opacity <= 0.005 {
                gpui::WindowBackgroundAppearance::Transparent
            } else {
                gpui::WindowBackgroundAppearance::Blurred
            }
        } else {
            gpui::WindowBackgroundAppearance::Opaque
        };
        if self.last_background_appearance != Some(target_appearance) {
            self.last_background_appearance = Some(target_appearance);
            window.set_background_appearance(target_appearance);
        }

        // Keep the native backdrop in sync with the opacity slider. GPUI stays
        // on a transparent swapchain; `rounded_corners` applies the native
        // acrylic accent (GPUI's `Blurred` background, with the DWM system
        // backdrop as a fallback) and is a no-op whenever the slider has not
        // moved.
        self.native.set_opacity(if should_blur { self.opacity } else { 1.0 });
        let is_translucent = should_blur;

        self.native.begin_window_frame(self.app_settings.tab_bar_position == "borderless");
        let title = match self.active_tab().map(Tab::title) {
            Some(title) if !title.is_empty() && title != "Terminal" => format!("{title} — Atlas+"),
            _ => "Atlas+".to_owned(),
        };
        self.native.set_window_title(&title);

        // A dismissal that raced another state change must not stay armed.
        if !self.palette_open {
            self.palette_closing = false;
        }
        if !self.profile_menu {
            self.profile_closing = false;
        }
        if !self.update_panel_open {
            self.update_panel_closing = false;
        }
        if !self.fonts_scanned {
            self.fonts_scanned = true;
            let all = window.text_system().all_font_names();
            let mut list: Vec<String> = all
                .into_iter()
                .filter(|n| {
                    let l = n.to_ascii_lowercase();
                    l.contains("mono")
                        || l.contains("code")
                        || l.contains("console")
                        || l.contains("consolas")
                        || l.contains("courier")
                        || l.contains("cascadia")
                        || l.contains("jetbrains")
                        || l.contains("fira")
                        || l.contains("hack")
                        || l.contains("iosevka")
                        || l.contains("maple")
                        || l.contains("sarasa")
                        || l.contains("meslo")
                        || l.contains(" nf")
                        || l.contains("nerd")
                })
                .collect();
            list.sort_by_key(|a| a.to_ascii_lowercase());
            list.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
            if !list.iter().any(|f| f.eq_ignore_ascii_case(&self.font_family)) {
                list.insert(0, self.font_family.clone());
            }
            if !list.is_empty() {
                self.available_fonts = list;
            }
        }
        let zoomed = self.native.is_zoomed();
        let is_fullscreen = self.native.is_fullscreen();

        // Track and persist resized window dimensions when floating (not zoomed/maximized/fullscreen)
        let cur_bounds = window.bounds();
        let cur_w = f32::from(cur_bounds.size.width);
        let cur_h = f32::from(cur_bounds.size.height);
        if !zoomed && !is_fullscreen && cur_w >= crate::MIN_WINDOW_WIDTH && cur_h >= crate::MIN_WINDOW_HEIGHT {
            if (self.app_settings.window_width - cur_w).abs() > 25.0
                || (self.app_settings.window_height - cur_h).abs() > 25.0
            {
                self.app_settings.window_width = cur_w.round();
                self.app_settings.window_height = cur_h.round();
                crate::config::save_app_settings(&self.app_settings);
            }
        }

        // Detect dominant background of the active terminal session via robust histogram sampling
        let active_bg = if let Some(tab) = self.tabs.get(self.active) {
            if let Some(pane) = tab.panes.get(tab.active_pane) {
                Self::detect_pane_bg(pane, &theme)
            } else {
                theme.bg
            }
        } else {
            theme.bg
        };

        // Window chrome and top tab bar use the cohesive application theme
        let tb = theme.clone();

        let term_base = if self.settings_open || self.about_open { theme.bg } else { active_bg };

        let _is_tui_active = if let Some(tab) = self.tabs.get(self.active) {
            if let Some(pane) = tab.panes.get(tab.active_pane) {
                Self::is_pane_tui(pane, &theme)
            } else {
                false
            }
        } else {
            false
        };

        let is_sidebar_visible = self.sidebar_visible();
        // Windows reports leave events when crossing between client and resize areas.
        if self.floating_controls_visible
            && (!self.floating_controls_enabled()
                || !window.is_window_active()
                || (!window.is_window_hovered() && !self.native.pointer_over_window()))
        {
            self.floating_controls_visible = false;
        }

        let (chrome_bg, sheet_bg, container_bg) = if is_translucent {
            let op = self.opacity.clamp(0.0, 1.0);
            if op <= 0.005 {
                let chrome = Rgba {
                    a: 0.0,
                    ..tb.panel_bg
                };
                let sheet = Rgba {
                    a: 0.0,
                    ..term_base
                };
                (chrome, sheet, rgba(0x00000000))
            } else {
                let sheet = Rgba {
                    a: op,
                    ..term_base
                };
                let chrome = Rgba {
                    a: (op * 0.95).clamp(0.0, 1.0),
                    ..tb.panel_bg
                };
                (chrome, sheet, rgba(0x00000000))
            }
        } else {
            (tb.panel_bg, term_base, tb.panel_bg)
        };

        self.native.set_grid_snap_enabled(
            !self.settings_open
                && !self.about_open
                && self.tabs.get(self.active).map(|t| t.panes.len() == 1).unwrap_or(false),
        );
        // Active terminal color overrides (OSC 11 etc.) define the sheet surface.
        let _over = self
            .active_pane()
            .map(|pane| *pane.session.borrow().term.colors())
            .unwrap_or_default();

        // ---- Terminal area -------------------------------------------
        let index = self.active.min(self.tabs.len().saturating_sub(1));
        let body: AnyElement = if self.settings_open {
            self.settings_page(&theme, cx)
        } else if self.about_open {
            self.render_about_tab_page(&theme, cx)
        } else if self.tabs.is_empty() {
            div().flex_1().into_any_element()
        } else {
            // Only the focused pane animates between cursor cells.
            let tab = &mut self.tabs[index];
            for (pane_ix, pane) in tab.panes.iter_mut().enumerate() {
                let (tgt_col, tgt_row) = {
                    let session = pane.session.borrow();
                    let content = session.term.renderable_content();
                    let offset = content.display_offset as i32;
                    (
                        content.cursor.point.column.0 as f32,
                        (content.cursor.point.line.0 + offset) as f32,
                    )
                };
                if pane_ix != tab.active_pane {
                    pane.cursor_motion.snap_to((tgt_col, tgt_row));
                } else if pane.cursor_motion.target_pos != (tgt_col, tgt_row) {
                    let d_col = tgt_col - pane.cursor_motion.target_pos.0;
                    let d_row = tgt_row - pane.cursor_motion.target_pos.1;
                    let is_line_wrap = d_row == 1.0 && d_col < -20.0;
                    let is_large_leap = d_row.abs() > 30.0 || d_col.abs() > 60.0;

                    let prev = if pane.cursor_motion.is_settled {
                        pane.cursor_motion.target_pos
                    } else {
                        pane.cursor_motion.current_pos()
                    };

                    pane.cursor_motion.prev_pos = if is_line_wrap || is_large_leap {
                        (tgt_col, tgt_row)
                    } else {
                        prev
                    };
                    pane.cursor_motion.target_pos = (tgt_col, tgt_row);
                    pane.cursor_motion.elapsed_secs = 0.0;
                    pane.cursor_motion.is_settled = is_line_wrap || is_large_leap || !self.app_settings.smooth_cursor;
                }
            }

            let tab = &self.tabs[index];
            let area = self.render_tiled_workspace(tab, &theme, is_translucent, active_bg, cx);
            let mut container = div().flex().flex_col().flex_1().relative().child(area);
            if tab.maximized && tab.panes.len() > 1 {
                let tb_z = theme.clone();
                let mut zoom_label = format!("Pane {} of {} (Zoomed)", tab.active_pane + 1, tab.panes.len());
                let shortcut = self.shortcut_label(crate::config::ACTION_TOGGLE_MAXIMIZE);
                if !shortcut.is_empty() {
                    zoom_label.push_str(&format!(" • {shortcut} to restore"));
                }
                let unzoom_banner = div()
                    .id("unzoom-banner")
                    .absolute()
                    .top(px(10.0))
                    .right(px(16.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .px(px(12.0))
                    .py(px(5.0))
                    .rounded(px(16.0))
                    .bg(Rgba { a: 0.88, ..tb_z.panel_bg })
                    .border_1()
                    .border_color(tb_z.hairline)
                    .shadow_md()
                    .cursor_pointer()
                    .hover(move |s| s.bg(tb_z.card_hover))
                    .child(
                        icons::icon(icons::WINDOW_RESTORE)
                            .size(px(12.0))
                            .text_color(theme.accent),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(theme.fg)
                            .child(zoom_label),
                    )
                    .on_click(cx.listener(|view, _: &ClickEvent, window, cx| {
                        view.toggle_maximize(cx);
                        window.focus(&view.focus);
                    }));
                container = container.child(unzoom_banner);
            }
            container.into_any_element()
        };

        // iPhone-style expand launch: when switching or creating tabs, expand outward
        // from the center of tab borders with smooth size-up and corner morphing,
        // rather than fading or rising from the bottom.
        let tab_body = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .overflow_hidden()
            .child(body)
            .ios_app_launch(ElementId::named_usize("tab-launch-expand", self.active));

        let body = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .overflow_hidden()
            .child(tab_body)
            .with_animation(
                ElementId::named_usize("body-anim", (self.settings_open as usize) + (self.about_open as usize) * 2),
                Animation::new(Duration::from_millis(BODY_IN_MS)).with_easing(ease_apple_snappy),
                |el, delta| if delta < 0.999 { el.opacity(delta) } else { el },
            );

        let sheet = div()
            .id(ElementId::named_usize("terminal-sheet", 0))
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .overflow_hidden()
            .bg(sheet_bg)
            .on_drop::<gpui::ExternalPaths>(cx.listener(
                |view, paths: &gpui::ExternalPaths, window, cx| {
                    window.focus(&view.focus);
                    view.handle_file_drop(paths.paths(), cx);
                },
            ))
            .child(body);

        let sheet_with_controls = if self.floating_controls_visible {
            let tb = theme.clone();
            let mut controls_bar = div()
                .id(ElementId::named_usize("floating-controls-bar", 0))
                .absolute()
                .top_0()
                .right_0()
                .h(px(tab_bar::TOP_BAR_HEIGHT))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(FLOATING_SIDEBAR_BUTTON_GAP))
                .rounded_bl(px(6.0))
                .bg(chrome_bg)
                .occlude();

            // If sidebar is hidden in sidebar mode: show subtle toggle pill [ | ] to restore it
            if self.floating_sidebar_toggle_visible() {
                controls_bar = controls_bar.child(
                    div()
                        .id(ElementId::named_usize("floating-sidebar-toggle-btn", 0))
                        .w(px(FLOATING_SIDEBAR_BUTTON_WIDTH))
                        .h(px(26.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(5.0))
                        .bg(Rgba { a: 0.14, ..tb.card_hover })
                        .border_1()
                        .border_color(Rgba { a: 0.08, ..tb.hairline })
                        .hover(move |s| s.bg(tb.card_hover))
                        .active(|s| s.opacity(0.75))
                        .cursor_pointer()
                        .child(
                            icons::icon(icons::SIDEBAR_LEFT)
                                .size(px(13.5))
                                .text_color(tb.chrome_fg_active),
                        )
                        .on_click(cx.listener(|view, _: &ClickEvent, _window, cx| {
                            view.cycle_sidebar_mode(cx);
                        })),
                );
            }

            sheet.child(controls_bar.child(self.render_window_controls(&theme, zoomed, cx)))
        } else {
            sheet
        };

        let container = div()
            .id(ElementId::named_usize("terminal-container", 0))
            .relative()
            .flex()
            .flex_1()
            .w(relative(1.0))
            .h(relative(1.0))
            .min_w(px(0.0))
            .min_h(px(0.0))
            .bg(container_bg)
            .overflow_hidden()
            .on_mouse_move(cx.listener(|view, event: &MouseMoveEvent, _window, cx| {
                if view.sidebar_is_resizing {
                    let mouse_x = f32::from(event.position.x);
                    let new_w = mouse_x.clamp(160.0, 420.0);
                    view.sidebar_width = new_w;
                    view.sidebar_current_width = new_w;
                    cx.notify();
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|view, _: &MouseUpEvent, _window, cx| {
                if view.sidebar_is_resizing {
                    view.sidebar_is_resizing = false;
                    cx.notify();
                }
            }));

        let container = if self.top_bar_visible() {
            let bar = self.render_top_bar(
                &theme,
                chrome_bg,
                sheet_bg,
                zoomed,
                f32::from(window.viewport_size().width),
                cx,
            );
            let bar = if self.borderless_top_bar_visible() {
                let window_motion = self.native.window_move_resize();
                let height = if window_motion.active || window_motion.completed != self.completed_window_moves {
                    tab_bar::TOP_BAR_HEIGHT
                } else {
                    self.borderless_top_bar.height(Instant::now())
                };
                div()
                    .id("borderless-top-bar")
                    .relative()
                    .flex_none()
                    .w_full()
                    .h(px(height))
                    .overflow_hidden()
                    .on_mouse_down_out(cx.listener(|view, _: &MouseDownEvent, _window, cx| {
                        if !view.profile_menu {
                            view.dismiss_borderless_top_bar(cx);
                        }
                    }))
                    .child(bar.absolute().left_0().bottom_0())
                    .into_any_element()
            } else {
                bar.into_any_element()
            };
            container
                .flex_col()
                .child(bar)
                .child(sheet_with_controls)
        } else if is_sidebar_visible {
            container
                .flex_row()
                .child(self.render_sidebar(&theme, is_translucent, chrome_bg, sheet_bg, cx))
                .child(sheet_with_controls)
        } else {
            container
                .flex_col()
                .child(sheet_with_controls)
        };

        let drag_move = cx.listener(|view, event: &MouseMoveEvent, window, cx| {
            view.update_tab_drag(event, window, cx);
        });
        let drag_listener = gpui::canvas(|_, _, _| (), move |_, _, window, _| {
            window.on_mouse_event(move |event, phase, window, cx| {
                if phase == gpui::DispatchPhase::Capture {
                    drag_move(event, window, cx);
                }
            });
        }).absolute().inset_0();
        let mut root = div()
            .id("root-window")
            .relative()
            .flex()
            .flex_col()
            .w(relative(1.0))
            .h(relative(1.0))
            .font_family("Segoe UI")
            .text_color(tb.chrome_fg_active)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" && view.tab_drag_candidate.is_some() {
                    view.finish_pointer_drag(cx);
                    cx.stop_propagation();
                    return;
                }
                let keystroke = event.keystroke.clone();
                view.handle_key(&keystroke, window, cx);
            }))
            .on_modifiers_changed(cx.listener(|view, event: &ModifiersChangedEvent, window, cx| {
                view.update_link_hover(
                    window.mouse_position(),
                    event.modifiers.control && window.is_window_active() && window.is_window_hovered(),
                    cx,
                );
            }))
            .on_hover(cx.listener(|view, hovered: &bool, _window, cx| {
                if !hovered {
                    view.clear_link_hover(cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, _: &MouseDownEvent, window, _cx| {
                    if !view.settings_open && !view.about_open && !view.palette_open && !view.profile_menu {
                        window.focus(&view.focus);
                    }
                }),
            )
            .on_mouse_move(cx.listener(|view, event: &MouseMoveEvent, window, cx| {
                if view.floating_controls_enabled() {
                    let visible = view.floating_controls_visible;
                    let show_controls = window.is_window_active()
                        && (visible || event.pressed_button.is_none())
                        && in_floating_controls_area(
                            visible,
                            view.floating_sidebar_toggle_visible(),
                            f32::from(window.viewport_size().width - event.position.x),
                            f32::from(event.position.y),
                        );
                    if visible != show_controls {
                        view.floating_controls_visible = show_controls;
                        cx.notify();
                    }
                }
                view.update_link_hover(event.position, event.modifiers.control && window.is_window_active(), cx);
                if let Some((split_id, axis, start_coord, start_ratio, container_scale)) = view.active_split_resize {
                    let current_coord = match axis {
                        crate::tiling::SplitAxis::Columns => f32::from(event.position.x),
                        crate::tiling::SplitAxis::Rows => f32::from(event.position.y),
                    };
                    let window_span = match axis {
                        crate::tiling::SplitAxis::Columns => f32::from(window.viewport_size().width),
                        crate::tiling::SplitAxis::Rows => f32::from(window.viewport_size().height),
                    };
                    let container_pixel_span = (window_span * container_scale.clamp(0.05, 1.0)).max(50.0);
                    let delta = (current_coord - start_coord) / container_pixel_span;
                    let new_ratio = (start_ratio + delta).clamp(0.15, 0.85);
                    if let Some(tab) = view.tabs.get_mut(view.active) {
                        tab.tile_tree.set_split_ratio(split_id, new_ratio);
                        cx.notify();
                    }
                }
                if let Some(ref drag) = view.scrollbar_drag {
                    let my = f32::from(event.position.y);
                    let delta_y = my - drag.start_mouse_y;
                    let delta_ratio = if drag.travel_space > 0.0 {
                        delta_y / drag.travel_space
                    } else {
                        0.0
                    };
                    let new_ratio = (drag.start_scroll_ratio + delta_ratio).clamp(0.0, 1.0);
                    let new_offset = (drag.history as f32 * (1.0 - new_ratio)).round() as usize;
                    let new_offset = new_offset.min(drag.history);

                    if let Some(tab) = view.tabs.get(view.active) {
                        if let Some(p) = tab.panes.get(drag.pane_ix) {
                            let current_offset = p.session.borrow().term.renderable_content().display_offset;
                            let diff = new_offset as i32 - current_offset as i32;
                            if diff != 0 {
                                p.session.borrow_mut().term.scroll_display(alacritty_terminal::grid::Scroll::Delta(diff));
                                view.scrollbar_opacity = 1.0;
                                view.last_scroll_time = std::time::Instant::now();
                                cx.notify();
                            }
                        }
                    }
                }
                if let Some(ref drag) = view.settings_scrollbar_drag {
                    if drag.travel_space > 0.0 && drag.max_scroll > 0.0 {
                        let my = f32::from(event.position.y);
                        let delta_y = my - drag.start_mouse_y;
                        let delta_ratio = delta_y / drag.travel_space;
                        let new_scroll_top = (drag.start_scroll_top + delta_ratio * drag.max_scroll).clamp(0.0, drag.max_scroll);
                        view.settings_scroll_handle.set_offset(gpui::point(gpui::px(0.0), gpui::px(-new_scroll_top)));
                        view.settings_scrollbar_opacity = 1.0;
                        view.settings_last_scroll_time = std::time::Instant::now();
                        cx.notify();
                    }
                }
            }))
            .capture_any_mouse_up(cx.listener(|view, event: &MouseUpEvent, window, cx| {
                if event.button == MouseButton::Left {
                    view.finish_mouse_selection(cx);
                    view.finish_tab_drop(event, window, cx);
                    if view.tab_drag_candidate.is_some() {
                        // Let tab click handlers see whether the pointer dragged
                        // before clearing the gesture at the end of this event.
                        let owner = cx.entity().downgrade();
                        cx.defer(move |cx| {
                            let _ = owner.update(cx, |view, cx| view.finish_pointer_drag(cx));
                        });
                    }
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|view, _: &MouseUpEvent, _window, cx| {
                    view.finish_pointer_drag(cx);
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|view, event: &MouseUpEvent, window, cx| {
                    view.finish_mouse_selection(cx);
                    view.finish_tab_drop(event, window, cx);
                    view.finish_pointer_drag(cx);
                }),
            )
            .child(container)
            .child(drag_listener)
            .when_some(self.tab_drop_marker, |root, marker| {
                root.child(div().absolute().left(marker.origin.x).top(marker.origin.y)
                    .w(marker.size.width).h(marker.size.height).rounded(px(1.0)).bg(theme.accent))
            });

        // Overlays paint last: each is a dim click-catcher plus its panel, in
        // stacking order (profile menu, palette, rename dialog). The
        // `*_closing` flags drive fade-outs; dismissal tasks unmount them.
        if self.profile_menu {
            let closing = self.profile_closing;
            root = root.child(overlay_backdrop(
                0,
                closing,
                |view, window, cx| {
                    window.focus(&view.focus);
                    view.dismiss_profile(cx);
                    if window.mouse_position().y >= px(view.borderless_top_bar.height(Instant::now())) {
                        view.dismiss_borderless_top_bar(cx);
                    }
                },
                cx,
            ));
            root = root.child(profile_menu(self, &theme, closing, window.viewport_size().height, cx));
        }
        if let Some(items) = palette_items {
            root = root.child(crate::ui::overlay::overlay_backdrop_with_scrim(
                2,
                self.palette_closing,
                rgba(0x00000073),
                |view, window, cx| {
                    view.close_palette(window, cx);
                },
                cx,
            ));
            root = root.child(self.palette(items, &theme, window, cx));
        }
        if self.rename_open {
            root = root.child(overlay_backdrop(
                3,
                false,
                |view, window, cx| {
                    view.close_rename(window, cx);
                },
                cx,
            ));
            root = root.child(self.rename_dialog(&theme, cx));
        }


        // Close confirmation is topmost: it must win over every other overlay.
        if self.pending_close_tab.is_some() || self.pending_close_window {
            root = root.child(overlay_backdrop(
                5,
                false,
                |view, window, cx| {
                    view.cancel_pending_close(window, cx);
                },
                cx,
            ));
            root = root.child(self.confirm_close_dialog(&theme, cx));
        }

        if let Some((ref msg, is_ok, inst)) = self.update_toast {
            if self.update_status_is_persistent() || inst.elapsed() < std::time::Duration::from_millis(4200) {
                root = root.child(self.render_update_toast(msg, is_ok, &theme, cx));
            }
        }

        if self.search_open && !self.palette_open {
            root = root.child(self.search_bar(&theme, window, cx));
        }

        root
    }
}

#[cfg(test)]
mod tests {
    use super::{in_floating_controls_area, normalize_opacity, tick_scrollbar_highlight};
    use crate::view::AtlasView;
    use alacritty_terminal::term::TermMode;

    #[test]
    fn floating_controls_hold_across_the_toolbar_and_resize_edges() {
        assert!(in_floating_controls_area(false, false, 6.0, 6.0));
        assert!(in_floating_controls_area(true, false, 6.0, 30.0));
        assert!(in_floating_controls_area(true, false, 48.0, 30.0));
        assert!(in_floating_controls_area(true, false, 131.0, 39.0));
        assert!(!in_floating_controls_area(false, false, 48.0, 30.0));
        assert!(!in_floating_controls_area(true, false, 137.0, 30.0));
        assert!(in_floating_controls_area(true, true, 163.0, 39.0));
        assert!(!in_floating_controls_area(true, true, 20.0, 45.0));
        assert!(!in_floating_controls_area(true, true, -1.0, 10.0));
    }

    #[test]
    fn scrollbar_highlight_reverses_from_its_current_width_and_color() {
        let mut progress = 0.0;
        assert!(tick_scrollbar_highlight(&mut progress, true, 0.016));
        let highlighted = progress;
        assert!((0.0..1.0).contains(&highlighted));

        assert!(tick_scrollbar_highlight(&mut progress, false, 0.016));
        assert!(progress > 0.0 && progress < highlighted);
        for _ in 0..30 {
            tick_scrollbar_highlight(&mut progress, false, 0.016);
        }
        assert_eq!(progress, 0.0);
        assert!(!tick_scrollbar_highlight(&mut progress, false, 0.016));
    }

    #[test]
    fn saved_full_opacity_survives_load() {
        assert_eq!(normalize_opacity(1.0), 1.0);
        assert_eq!(normalize_opacity(0.999), 0.999);
        assert_eq!(normalize_opacity(0.85), 0.85);
        assert_eq!(normalize_opacity(0.15), 0.15);
        assert_eq!(normalize_opacity(0.0), 0.0);
        assert!((normalize_opacity(67.0) - 0.67).abs() < 1e-4);
        assert!((normalize_opacity(66.0) - 0.66).abs() < 1e-4);
        assert_eq!(normalize_opacity(100.0), 1.0);
    }

    #[test]
    fn mouse_reporting_sgr_and_normal_modes() {
        let empty_mods = gpui::Modifiers::default();

        // SGR mode: Mouse down on Left button at (10, 5) -> \x1b[<0;10;5M
        let sgr_mode = TermMode::SGR_MOUSE | TermMode::MOUSE_REPORT_CLICK;
        let down_seq = AtlasView::format_mouse_sequence(sgr_mode, 0, 10, 5, false, empty_mods);
        assert_eq!(String::from_utf8(down_seq).unwrap(), "\x1b[<0;10;5M");

        // SGR mode: Mouse UP on Left button at (10, 5) -> \x1b[<0;10;5m (lowercase 'm')
        let up_seq = AtlasView::format_mouse_sequence(sgr_mode, 0, 10, 5, true, empty_mods);
        assert_eq!(String::from_utf8(up_seq).unwrap(), "\x1b[<0;10;5m");

        // SGR mode: Mouse drag / motion at (12, 6) -> \x1b[<32;12;6M
        let drag_seq = AtlasView::format_mouse_sequence(sgr_mode, 32, 12, 6, false, empty_mods);
        assert_eq!(String::from_utf8(drag_seq).unwrap(), "\x1b[<32;12;6M");

        // SGR mode: Scroll wheel up (btn 64) -> \x1b[<64;10;5M
        let scroll_seq = AtlasView::format_mouse_sequence(sgr_mode, 64, 10, 5, false, empty_mods);
        assert_eq!(String::from_utf8(scroll_seq).unwrap(), "\x1b[<64;10;5M");

        // Normal xterm mode: Press Left button at (1, 1) -> \x1b[M 32+0 32+1 32+1
        let normal_mode = TermMode::MOUSE_REPORT_CLICK;
        let norm_down = AtlasView::format_mouse_sequence(normal_mode, 0, 1, 1, false, empty_mods);
        assert_eq!(norm_down, vec![0x1b, b'[', b'M', 32, 33, 33]);

        // Normal xterm mode: Release at (1, 1) -> button 3 (32+3 = 35)
        let norm_up = AtlasView::format_mouse_sequence(normal_mode, 0, 1, 1, true, empty_mods);
        assert_eq!(norm_up, vec![0x1b, b'[', b'M', 35, 33, 33]);
    }

    #[test]
    fn test_tab_reordering_invariants() {
        let mut items = vec!["Tab 0", "Tab 1", "Tab 2", "Tab 3"];
        let mut active = 0;

        // Reorder slot 0 -> slot 2
        let from = 0;
        let to = 2;
        let item = items.remove(from);
        items.insert(to, item);
        if active == from {
            active = to;
        } else if from < active && to >= active {
            active = active.saturating_sub(1);
        } else if from > active && to <= active {
            active = (active + 1).min(items.len() - 1);
        }

        assert_eq!(items, vec!["Tab 1", "Tab 2", "Tab 0", "Tab 3"]);
        assert_eq!(active, 2);

        // Reorder slot 3 -> slot 1
        let from = 3;
        let to = 1;
        let item = items.remove(from);
        items.insert(to, item);
        if active == from {
            active = to;
        } else if from < active && to >= active {
            active = active.saturating_sub(1);
        } else if from > active && to <= active {
            active = (active + 1).min(items.len() - 1);
        }

        assert_eq!(items, vec!["Tab 1", "Tab 3", "Tab 2", "Tab 0"]);
        // Since active was 2 ("Tab 0" was at 2), and from=3 to=1, active was >= to and < from, so active increments: 2 -> 3 ("Tab 0" is now at index 3)
        assert_eq!(active, 3);
        assert_eq!(items[active], "Tab 0");
    }

    #[test]
    fn test_escape_key_passthrough_invariants() {
        // When no modals or overlays are open, escape resolves to 0x1b for PTY/TUI applications
        let ks_escape = gpui::Keystroke {
            modifiers: gpui::Modifiers::default(),
            key: "escape".to_string(),
            key_char: None,
        };
        let pty_bytes = crate::keymap::to_bytes(&ks_escape, TermMode::empty());
        assert_eq!(pty_bytes, Some(vec![0x1b]));

        // Alternative key representation
        let ks_esc = gpui::Keystroke {
            modifiers: gpui::Modifiers::default(),
            key: "esc".to_string(),
            key_char: None,
        };
        let pty_bytes_esc = crate::keymap::to_bytes(&ks_esc, TermMode::empty());
        assert_eq!(pty_bytes_esc, Some(vec![0x1b]));
    }
}
