//! Application configuration, settings persistence, shortcuts and key chords.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hasher};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

static LAST_SAVED_SETTINGS_HASH: AtomicU64 = AtomicU64::new(0);

pub fn hash_settings_str(s: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    std::hash::Hash::hash_slice(s.as_bytes(), &mut hasher);
    hasher.finish()
}

pub fn is_saved_settings_hash(content: &str) -> bool {
    let h = hash_settings_str(content);
    let last = LAST_SAVED_SETTINGS_HASH.load(Ordering::SeqCst);
    last != 0 && h == last
}

pub fn update_saved_settings_hash(content: &str) {
    LAST_SAVED_SETTINGS_HASH.store(hash_settings_str(content), Ordering::SeqCst);
}
use gpui::Keystroke;
use serde::{Deserialize, Serialize};

pub const ACTION_NEW_WINDOW: &str = "new_window";
pub const ACTION_NEW_TAB: &str = "new_tab";
pub const ACTION_CLOSE_TAB: &str = "close_tab";
pub const ACTION_SPLIT_HORIZONTAL: &str = "split_horizontal";
pub const ACTION_SPLIT_VERTICAL: &str = "split_vertical";
pub const ACTION_NEXT_TAB: &str = "next_tab";
pub const ACTION_PREV_TAB: &str = "prev_tab";
pub const ACTION_COPY: &str = "copy";
pub const ACTION_PASTE: &str = "paste";
pub const ACTION_OPEN_SETTINGS: &str = "open_settings";
pub const ACTION_ZOOM_IN: &str = "zoom_in";
pub const ACTION_ZOOM_OUT: &str = "zoom_out";
pub const ACTION_PALETTE: &str = "palette";
pub const ACTION_FULLSCREEN: &str = "fullscreen";
pub const ACTION_CLEAR_SCROLLBACK: &str = "clear_scrollback";
pub const ACTION_FOCUS_NEXT_PANE: &str = "focus_next_pane";
pub const ACTION_FOCUS_PREV_PANE: &str = "focus_prev_pane";
pub const ACTION_ZOOM_RESET: &str = "zoom_reset";
pub const ACTION_SELECT_ALL: &str = "select_all";
pub const ACTION_SCROLL_LINE_UP: &str = "scroll_line_up";
pub const ACTION_SCROLL_LINE_DOWN: &str = "scroll_line_down";
pub const ACTION_SCROLL_PAGE_UP: &str = "scroll_page_up";
pub const ACTION_SCROLL_PAGE_DOWN: &str = "scroll_page_down";
pub const ACTION_SCROLL_TO_TOP: &str = "scroll_to_top";
pub const ACTION_SCROLL_TO_BOTTOM: &str = "scroll_to_bottom";
pub const ACTION_OPEN_URL_PICKER: &str = "open_url_picker";
pub const ACTION_NEXT_THEME: &str = "next_theme";
pub const ACTION_PREV_THEME: &str = "prev_theme";
pub const ACTION_TOGGLE_DARK_LIGHT: &str = "toggle_dark_light";
pub const ACTION_TOGGLE_MAXIMIZE: &str = "toggle_maximize";
pub const ACTION_FIND: &str = "find";
pub const ACTION_TOGGLE_SIDEBAR: &str = "toggle_sidebar";
pub const ACTION_SHOW_TOP_BAR: &str = "show_top_bar";
pub const ACTION_PROFILE_MENU: &str = "profile_menu";
pub const ACTION_TOGGLE_SPLIT_LAYOUT: &str = "toggle_split_layout";
pub const ACTION_FOCUS_PANE_ABOVE: &str = "focus_pane_above";
pub const ACTION_FOCUS_PANE_BELOW: &str = "focus_pane_below";
pub const ACTION_SHRINK_PANE: &str = "shrink_pane";
pub const ACTION_GROW_PANE: &str = "grow_pane";
pub const ACTION_RESTART_EXITED_PANE: &str = "restart_exited_pane";
pub const NUMBERED_TAB_ACTIONS: [(&str, &str); 9] = [
    ("select_tab_1", "Select Tab 1"),
    ("select_tab_2", "Select Tab 2"),
    ("select_tab_3", "Select Tab 3"),
    ("select_tab_4", "Select Tab 4"),
    ("select_tab_5", "Select Tab 5"),
    ("select_tab_6", "Select Tab 6"),
    ("select_tab_7", "Select Tab 7"),
    ("select_tab_8", "Select Tab 8"),
    ("select_last_tab", "Select Last Tab"),
];

const SHORTCUT_SCHEMA: u32 = 3;

pub(crate) fn shortcut_scopes_overlap(first: &str, second: &str) -> bool {
    !matches!(
        (first, second),
        (ACTION_TOGGLE_SIDEBAR, ACTION_SHOW_TOP_BAR) | (ACTION_SHOW_TOP_BAR, ACTION_TOGGLE_SIDEBAR)
    )
}

pub fn action_display_name(action: &str) -> &'static str {
    match action {
        ACTION_NEW_WINDOW => "New Window",
        ACTION_NEW_TAB => "New Tab (Default)",
        ACTION_CLOSE_TAB => "Close Tab / Pane",
        ACTION_SPLIT_HORIZONTAL => "Split Horizontal (Rows)",
        ACTION_SPLIT_VERTICAL => "Split Vertical (Columns)",
        ACTION_NEXT_TAB => "Next Tab",
        ACTION_PREV_TAB => "Previous Tab",
        ACTION_COPY => "Copy Selection",
        ACTION_PASTE => "Paste Clipboard",
        ACTION_FIND => "Find in Terminal / Settings",
        ACTION_OPEN_SETTINGS => "Open Settings",
        ACTION_ZOOM_IN => "Zoom In (Font Size)",
        ACTION_ZOOM_OUT => "Zoom Out (Font Size)",
        ACTION_ZOOM_RESET => "Reset Zoom (Font Size)",
        ACTION_SELECT_ALL => "Select All in Viewport",
        ACTION_SCROLL_LINE_UP => "Scroll Line Up",
        ACTION_SCROLL_LINE_DOWN => "Scroll Line Down",
        ACTION_SCROLL_PAGE_UP => "Scroll Page Up",
        ACTION_SCROLL_PAGE_DOWN => "Scroll Page Down",
        ACTION_SCROLL_TO_TOP => "Scroll to Top of Buffer",
        ACTION_SCROLL_TO_BOTTOM => "Scroll to Bottom of Buffer",
        ACTION_OPEN_URL_PICKER => "Open URL from Buffer",
        ACTION_PALETTE => "Command Palette",
        ACTION_FULLSCREEN => "Toggle Fullscreen",
        ACTION_CLEAR_SCROLLBACK => "Clear Scrollback Buffer",
        ACTION_FOCUS_NEXT_PANE => "Focus Next Split Pane",
        ACTION_FOCUS_PREV_PANE => "Focus Previous Split Pane",
        ACTION_NEXT_THEME => "Next Theme Preset",
        ACTION_PREV_THEME => "Previous Theme Preset",
        ACTION_TOGGLE_DARK_LIGHT => "Toggle Dark / Light Mode",
        ACTION_TOGGLE_MAXIMIZE => "Toggle Pane Zoom / Maximize",
        ACTION_TOGGLE_SIDEBAR => "Toggle Sidebar",
        ACTION_SHOW_TOP_BAR => "Show Top Bar (Borderless)",
        ACTION_PROFILE_MENU => "Open Shell / Profile Menu",
        ACTION_TOGGLE_SPLIT_LAYOUT => "Toggle Split Layout",
        ACTION_FOCUS_PANE_ABOVE => "Focus Pane Above",
        ACTION_FOCUS_PANE_BELOW => "Focus Pane Below",
        ACTION_SHRINK_PANE => "Shrink Active Pane (5%)",
        ACTION_GROW_PANE => "Grow Active Pane (5%)",
        ACTION_RESTART_EXITED_PANE => "Restart Exited Pane",
        _ => NUMBERED_TAB_ACTIONS.iter()
            .find_map(|&(id, label)| (action == id).then_some(label))
            .unwrap_or("Custom Action"),
    }
}

pub fn default_shortcuts() -> HashMap<String, String> {
    let mut m = HashMap::new();
    m.insert(ACTION_NEW_WINDOW.to_string(), "ctrl+shift+n".to_string());
    m.insert(ACTION_NEW_TAB.to_string(), "ctrl+t".to_string());
    m.insert(ACTION_CLOSE_TAB.to_string(), "alt+w".to_string());
    m.insert(ACTION_SPLIT_VERTICAL.to_string(), "alt+enter".to_string());
    m.insert(ACTION_SPLIT_HORIZONTAL.to_string(), "alt+d".to_string());
    m.insert(ACTION_NEXT_TAB.to_string(), "ctrl+tab".to_string());
    m.insert(ACTION_PREV_TAB.to_string(), "ctrl+shift+tab".to_string());
    m.insert(ACTION_COPY.to_string(), "ctrl+shift+c".to_string());
    m.insert(ACTION_PASTE.to_string(), "ctrl+shift+v".to_string());
    m.insert(ACTION_OPEN_SETTINGS.to_string(), "ctrl+,".to_string());
    m.insert(ACTION_ZOOM_IN.to_string(), "ctrl+=".to_string());
    m.insert(ACTION_ZOOM_OUT.to_string(), "ctrl+-".to_string());
    m.insert(ACTION_ZOOM_RESET.to_string(), "ctrl+0".to_string());
    m.insert(ACTION_SELECT_ALL.to_string(), "ctrl+shift+a".to_string());
    m.insert(ACTION_SCROLL_LINE_UP.to_string(), "ctrl+shift+up".to_string());
    m.insert(ACTION_SCROLL_LINE_DOWN.to_string(), "ctrl+shift+down".to_string());
    m.insert(ACTION_SCROLL_PAGE_UP.to_string(), "shift+pageup".to_string());
    m.insert(ACTION_SCROLL_PAGE_DOWN.to_string(), "shift+pagedown".to_string());
    m.insert(ACTION_SCROLL_TO_TOP.to_string(), "shift+home".to_string());
    m.insert(ACTION_SCROLL_TO_BOTTOM.to_string(), "shift+end".to_string());
    m.insert(ACTION_OPEN_URL_PICKER.to_string(), "ctrl+shift+u".to_string());
    m.insert(ACTION_PALETTE.to_string(), "ctrl+k".to_string());
    m.insert(ACTION_FULLSCREEN.to_string(), "f11".to_string());
    m.insert(ACTION_CLEAR_SCROLLBACK.to_string(), "ctrl+shift+k".to_string());
    m.insert(ACTION_FOCUS_NEXT_PANE.to_string(), "alt+right".to_string());
    m.insert(ACTION_FOCUS_PREV_PANE.to_string(), "alt+left".to_string());
    m.insert(ACTION_NEXT_THEME.to_string(), "alt+t".to_string());
    m.insert(ACTION_PREV_THEME.to_string(), "alt+shift+t".to_string());
    m.insert(ACTION_TOGGLE_DARK_LIGHT.to_string(), "ctrl+shift+l".to_string());
    m.insert(ACTION_TOGGLE_MAXIMIZE.to_string(), "alt+z".to_string());
    m.insert(ACTION_FIND.to_string(), "ctrl+f".to_string());
    m.insert(ACTION_TOGGLE_SIDEBAR.to_string(), "ctrl+b".to_string());
    m.insert(ACTION_SHOW_TOP_BAR.to_string(), "ctrl+b".to_string());
    m.insert(ACTION_PROFILE_MENU.to_string(), "ctrl+shift+p".to_string());
    m.insert(ACTION_TOGGLE_SPLIT_LAYOUT.to_string(), "alt+space".to_string());
    m.insert(ACTION_FOCUS_PANE_ABOVE.to_string(), "alt+up".to_string());
    m.insert(ACTION_FOCUS_PANE_BELOW.to_string(), "alt+down".to_string());
    m.insert(ACTION_SHRINK_PANE.to_string(), "alt+shift+left".to_string());
    m.insert(ACTION_GROW_PANE.to_string(), "alt+shift+right".to_string());
    m.insert(ACTION_RESTART_EXITED_PANE.to_string(), "r".to_string());
    for (index, &(action, _)) in NUMBERED_TAB_ACTIONS.iter().enumerate() {
        m.insert(action.to_string(), format!("ctrl+{}", index + 1));
    }
    m
}

fn normalize_shortcuts(shortcuts: &mut HashMap<String, String>, schema: u32) {
    let defaults = default_shortcuts();
    if schema == 2
        && let Some(chord) = shortcuts.get_mut(ACTION_SHOW_TOP_BAR)
        && chord == "ctrl+shift+b"
    {
        chord.clone_from(&defaults[ACTION_SHOW_TOP_BAR]);
    }
    if let Some(legacy_chord) = shortcuts.remove("toggle_theme") {
        shortcuts.entry(ACTION_TOGGLE_DARK_LIGHT.to_string()).or_insert(legacy_chord);
    }
    for retired in [
        "new_tab_powershell",
        "new_tab_wsl",
        "new_tab_cmd",
        "new_tab_gitbash",
        "new_tab_opencode",
        "new_tab_antigravity",
    ] {
        shortcuts.remove(retired);
    }
    for (action, chord) in defaults {
        shortcuts.entry(action).or_insert(chord);
    }
}

pub fn format_keystroke_chord(ks: &Keystroke) -> Option<String> {
    let key = ks.key.to_lowercase();
    if key.is_empty() || matches!(
        key.as_str(),
        "control" | "shift" | "alt" | "super" | "meta" | "windows" | "menu"
    ) {
        return None;
    }
    let mut parts = Vec::new();
    if ks.modifiers.platform {
        parts.push("super");
    }
    if ks.modifiers.control {
        parts.push("ctrl");
    }
    if ks.modifiers.alt {
        parts.push("alt");
    }
    let is_shifted_num = matches!(key.as_str(), "!" | "@" | "#" | "$" | "%" | "^" | "&" | "*" | "(" | ")");
    if ks.modifiers.shift || is_shifted_num {
        parts.push("shift");
    }
    let key_clean = match key.as_str() {
        "+" => "=",
        "arrowleft" => "left",
        "arrowright" => "right",
        "arrowup" => "up",
        "arrowdown" => "down",
        "return" | "\r" | "\n" | "numpadenter" => "enter",
        "esc" => "escape",
        // Normalize shifted punctuation characters so "ctrl+shift+1" matches when GPUI reports "!"
        "!" => "1",
        "@" => "2",
        "#" => "3",
        "$" => "4",
        "%" => "5",
        "^" => "6",
        "&" => "7",
        "*" => "8",
        "(" => "9",
        ")" => "0",
        other => other,
    };
    parts.push(key_clean);
    Some(parts.join("+"))
}

pub fn pretty_shortcut(chord: &str) -> String {
    chord
        .split('+')
        .map(|part| match part {
            "ctrl" => "Ctrl".to_string(),
            "shift" => "Shift".to_string(),
            "alt" => "Alt".to_string(),
            "super" if cfg!(windows) => "Win".to_string(),
            "super" if cfg!(target_os = "macos") => "Cmd".to_string(),
            "tab" => "Tab".to_string(),
            "enter" => "Enter".to_string(),
            "backspace" => "Backspace".to_string(),
            "pageup" => "PageUp".to_string(),
            "pagedown" => "PageDown".to_string(),
            "escape" => "Esc".to_string(),
            "," => ",".to_string(),
            "=" => "=".to_string(),
            "-" => "-".to_string(),
            other => {
                let mut c = other.chars();
                match c.next() {
                    None => String::new(),
                    Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
                }
            }
        })
        .collect::<Vec<_>>()
        .join(" + ")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SettingsTab {
    About,
    General,
    Profiles,
    Appearance,
    Typography,
    Scrolling,
    Window,
    Tools,
    Shortcuts,
    Updates,
}

impl SettingsTab {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::About => "about",
            Self::General => "general",
            Self::Profiles => "profiles",
            Self::Appearance => "appearance",
            Self::Typography => "typography",
            Self::Scrolling => "scrolling",
            Self::Window => "window",
            Self::Tools => "tools",
            Self::Shortcuts => "shortcuts",
            Self::Updates => "updates",
        }
    }

    pub fn from_str_name(s: &str) -> Self {
        match s.to_lowercase().as_str() {
            "about" => Self::About,
            "profiles" | "launchers" | "environment" => Self::Profiles,
            "appearance" | "themes" => Self::Appearance,
            "typography" | "font" | "caret" => Self::Typography,
            "scrolling" | "scroll" | "mouse" => Self::Scrolling,
            "window" | "layout" | "splits" => Self::Window,
            "tools" | "satellites" => Self::Tools,
            "shortcuts" | "keyboard" => Self::Shortcuts,
            "updates" | "config" => Self::Updates,
            _ => Self::General,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettingsFile {
    #[serde(default = "default_theme_mode")]
    pub theme_mode: String,
    #[serde(default = "default_theme_dark")]
    pub theme_dark: String,
    #[serde(default = "default_theme_light")]
    pub theme_light: String,
    #[serde(default = "default_theme_name")]
    pub theme: String,
    #[serde(default = "default_font_family")]
    pub font_family: String,
    #[serde(default = "default_font_size")]
    pub font_size: f32,
    #[serde(default = "default_line_height")]
    pub line_height: f32,
    #[serde(default = "default_corner_radius")]
    pub corner_radius: f32,
    #[serde(default = "default_opacity")]
    pub opacity: f32,
    #[serde(default = "default_blur")]
    pub blur_enabled: bool,
    #[serde(default = "default_cursor_shape")]
    pub cursor_shape: String,
    #[serde(default = "default_cursor_blink")]
    pub cursor_blink: bool,
    #[serde(default = "default_true")]
    pub smooth_cursor: bool,
    #[serde(default = "default_true")]
    pub ascii_ink: bool,
    #[serde(default = "default_ascii_ink_size")]
    pub ascii_ink_size: String,
    #[serde(default = "default_true")]
    pub letter_animations: bool,
    #[serde(default = "default_tab_bar_position")]
    pub tab_bar_position: String,
    #[serde(default = "default_tiling_gap")]
    pub tiling_gap: f32,

    #[serde(default)]
    pub shortcut_schema: u32,

    #[serde(default = "default_shortcuts")]
    pub shortcuts: HashMap<String, String>,

    #[serde(default = "default_shell")]
    pub default_shell: String,
    #[serde(default = "default_true")]
    pub scan_profiles_on_startup: bool,
    #[serde(default)]
    pub ssh_config_path: Option<PathBuf>,
    #[serde(default = "default_start_dir")]
    pub start_directory: String,
    #[serde(default = "default_scrollback")]
    pub scrollback_lines: usize,
    #[serde(default = "default_confirm_close")]
    pub confirm_close_process: bool,
    #[serde(default = "default_copy_on_select")]
    pub copy_on_select: bool,
    #[serde(default = "default_startup_mode")]
    pub startup_mode: String,
    #[serde(default = "default_editor")]
    pub default_editor: String,
    #[serde(default)]
    pub custom_editor_path: Option<PathBuf>,
    #[serde(default)]
    pub custom_editor_arguments: String,
    #[serde(default = "default_notify_on_complete")]
    pub notify_on_complete: bool,
    #[serde(default = "default_notify_threshold_secs")]
    pub notify_threshold_secs: u64,

    #[serde(default = "default_auto_check")]
    pub auto_check_updates: bool,
    #[serde(
        default = "crate::updater::default_interval_mins",
        deserialize_with = "crate::updater::deserialize_interval_mins"
    )]
    pub update_check_interval_mins: u32,
    #[serde(default = "default_window_width")]
    pub window_width: f32,
    #[serde(default = "default_window_height")]
    pub window_height: f32,
    #[serde(default = "default_scroll_speed")]
    pub scroll_speed: f32,
    #[serde(default = "default_scroll_to_bottom_on_input")]
    pub scroll_to_bottom_on_input: bool,
    #[serde(default = "default_scrollbar_mode")]
    pub scrollbar_mode: String,
    #[serde(default = "default_show_startup_banner")]
    pub show_startup_banner: bool,
    #[serde(default = "default_last_settings_tab")]
    pub last_settings_tab: String,
    #[serde(default)]
    pub last_check_time: Option<u64>,
    #[serde(default)]
    pub update_check_cache: Option<crate::updater::UpToDateCache>,
    #[serde(default)]
    pub skipped_version: Option<String>,
    #[serde(default)]
    pub last_version_run: Option<String>,
}

fn default_theme_mode() -> String {
    "dark".to_string()
}
fn default_theme_dark() -> String {
    "tokyo_night".to_string()
}
fn default_theme_light() -> String {
    "solarized".to_string()
}
fn default_theme_name() -> String {
    "tokyo_night".to_string()
}
fn default_font_family() -> String {
    "Cascadia Code".to_string()
}
fn default_font_size() -> f32 {
    13.0
}
fn default_line_height() -> f32 {
    1.20
}
fn default_corner_radius() -> f32 {
    14.0
}
fn default_opacity() -> f32 {
    0.15
}
fn default_blur() -> bool {
    false
}
fn default_cursor_shape() -> String {
    "block".to_string()
}
fn default_cursor_blink() -> bool {
    true
}
fn default_true() -> bool {
    true
}
fn default_ascii_ink_size() -> String {
    "medium".to_string()
}
fn default_tab_bar_position() -> String {
    "top".to_string()
}
fn default_tiling_gap() -> f32 {
    6.0
}
fn default_shell() -> String {
    "PowerShell".to_string()
}
fn default_start_dir() -> String {
    "home".to_string()
}
fn default_scrollback() -> usize {
    10000
}
fn default_confirm_close() -> bool {
    true
}
fn default_copy_on_select() -> bool {
    true
}
fn default_startup_mode() -> String {
    "restore_session".to_string()
}
fn default_auto_check() -> bool {
    true
}
fn default_editor() -> String {
    crate::editor::SYSTEM.into()
}
fn default_notify_on_complete() -> bool {
    true
}
fn default_notify_threshold_secs() -> u64 {
    10
}
fn default_window_width() -> f32 {
    880.0
}
fn default_window_height() -> f32 {
    540.0
}
fn default_scroll_speed() -> f32 {
    1.0
}
fn default_scroll_to_bottom_on_input() -> bool {
    true
}
fn default_scrollbar_mode() -> String {
    "always".to_string()
}
fn default_show_startup_banner() -> bool {
    true
}
fn default_last_settings_tab() -> String {
    "general".to_string()
}

impl Default for AppSettingsFile {
    fn default() -> Self {
        Self {
            theme_mode: default_theme_mode(),
            theme_dark: default_theme_dark(),
            theme_light: default_theme_light(),
            theme: default_theme_name(),
            font_family: default_font_family(),
            font_size: default_font_size(),
            line_height: default_line_height(),
            corner_radius: default_corner_radius(),
            opacity: default_opacity(),
            blur_enabled: default_blur(),
            cursor_shape: default_cursor_shape(),
            cursor_blink: default_cursor_blink(),
            smooth_cursor: default_true(),
            ascii_ink: default_true(),
            ascii_ink_size: default_ascii_ink_size(),
            letter_animations: default_true(),
            tab_bar_position: default_tab_bar_position(),
            tiling_gap: default_tiling_gap(),
            shortcut_schema: SHORTCUT_SCHEMA,
            shortcuts: default_shortcuts(),
            default_shell: default_shell(),
            scan_profiles_on_startup: true,
            ssh_config_path: None,
            start_directory: default_start_dir(),
            scrollback_lines: default_scrollback(),
            confirm_close_process: default_confirm_close(),
            copy_on_select: default_copy_on_select(),
            startup_mode: default_startup_mode(),
            default_editor: default_editor(),
            custom_editor_path: None,
            custom_editor_arguments: String::new(),
            notify_on_complete: default_notify_on_complete(),
            notify_threshold_secs: default_notify_threshold_secs(),
            auto_check_updates: default_auto_check(),
            update_check_interval_mins: crate::updater::default_interval_mins(),
            window_width: default_window_width(),
            window_height: default_window_height(),
            scroll_speed: default_scroll_speed(),
            scroll_to_bottom_on_input: default_scroll_to_bottom_on_input(),
            scrollbar_mode: default_scrollbar_mode(),
            show_startup_banner: default_show_startup_banner(),
            last_settings_tab: default_last_settings_tab(),
            last_check_time: None,
            update_check_cache: None,
            skipped_version: None,
            last_version_run: None,
        }
    }
}

pub fn load_app_settings() -> AppSettingsFile {
    let base = crate::user_data_dir();
    let settings_path = base.join("settings.json");
    let bak_path = base.join("settings.json.bak");

    let content = std::fs::read_to_string(&settings_path)
        .or_else(|_| std::fs::read_to_string(&bak_path));

    if let Ok(content) = content {
        if let Ok(mut s) = serde_json::from_str::<AppSettingsFile>(&content) {
            s.default_editor = crate::editor::preference_id(&s.default_editor).to_owned();
            if s.theme_dark.is_empty() {
                s.theme_dark = default_theme_dark();
            }
            if s.theme_light.is_empty() {
                s.theme_light = default_theme_light();
            }
            normalize_shortcuts(&mut s.shortcuts, s.shortcut_schema);
            s.shortcut_schema = s.shortcut_schema.max(SHORTCUT_SCHEMA);
            return s;
        }
    }
    AppSettingsFile::default()
}

pub fn save_app_settings(s: &AppSettingsFile) {
    let base = crate::user_data_dir();
    let _ = std::fs::create_dir_all(&base);
    let settings_path = base.join("settings.json");
    let bak_path = base.join("settings.json.bak");

    if let Ok(json) = serde_json::to_string_pretty(s) {
        update_saved_settings_hash(&json);
        if settings_path.exists() {
            let _ = std::fs::copy(&settings_path, &bak_path);
        }
        let _ = std::fs::write(&settings_path, json);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_app_settings_theme_fields_roundtrip() {
        let mut settings = AppSettingsFile::default();
        settings.theme_mode = "auto".to_string();
        settings.theme_dark = "tokyo_night".to_string();
        settings.theme_light = "solarized".to_string();

        let json = serde_json::to_string(&settings).unwrap();
        let loaded: AppSettingsFile = serde_json::from_str(&json).unwrap();
        assert_eq!(loaded.theme_mode, "auto");
        assert_eq!(loaded.theme_dark, "tokyo_night");
        assert_eq!(loaded.theme_light, "solarized");
    }

    #[test]
    fn test_theme_and_mode_shortcuts_configured() {
        let defaults = default_shortcuts();
        assert_eq!(defaults.get(ACTION_NEXT_THEME).map(|s| s.as_str()), Some("alt+t"));
        assert_eq!(defaults.get(ACTION_PREV_THEME).map(|s| s.as_str()), Some("alt+shift+t"));
        assert_eq!(defaults.get(ACTION_TOGGLE_DARK_LIGHT).map(|s| s.as_str()), Some("ctrl+shift+l"));
        assert_eq!(defaults.get(ACTION_SCROLL_LINE_UP).map(|s| s.as_str()), Some("ctrl+shift+up"));
        assert_eq!(defaults.get(ACTION_SCROLL_LINE_DOWN).map(|s| s.as_str()), Some("ctrl+shift+down"));
        assert!(!action_display_name(ACTION_SCROLL_LINE_UP).is_empty());
        assert!(!action_display_name(ACTION_SCROLL_LINE_DOWN).is_empty());
        assert!(!action_display_name(ACTION_NEXT_THEME).is_empty());
        assert!(!action_display_name(ACTION_PREV_THEME).is_empty());
        assert!(!action_display_name(ACTION_TOGGLE_DARK_LIGHT).is_empty());
    }

    #[test]
    fn retired_shortcuts_are_removed_and_the_current_theme_binding_is_kept() {
        let mut shortcuts = HashMap::from([
            (ACTION_TOGGLE_DARK_LIGHT.to_string(), "alt+shift+l".to_string()),
            ("toggle_theme".to_string(), "ctrl+shift+l".to_string()),
            ("new_tab_opencode".to_string(), "ctrl+k".to_string()),
        ]);

        normalize_shortcuts(&mut shortcuts, 2);

        assert_eq!(shortcuts[ACTION_TOGGLE_DARK_LIGHT], "alt+shift+l");
        assert_eq!(shortcuts[ACTION_PALETTE], "ctrl+k");
        assert!(!shortcuts.contains_key("toggle_theme"));
        assert!(!shortcuts.contains_key("new_tab_opencode"));
    }

    #[test]
    fn shortcut_defaults_fill_missing_actions_without_restoring_cleared_actions() {
        let mut shortcuts = HashMap::from([
            (ACTION_NEW_TAB.to_owned(), "ctrl+n".to_owned()),
            (ACTION_CLOSE_TAB.to_owned(), String::new()),
        ]);

        normalize_shortcuts(&mut shortcuts, 0);

        assert_eq!(shortcuts[ACTION_NEW_TAB], "ctrl+n");
        assert!(shortcuts[ACTION_CLOSE_TAB].is_empty());
        assert_eq!(shortcuts[ACTION_TOGGLE_SPLIT_LAYOUT], "alt+space");
        assert_eq!(shortcuts[NUMBERED_TAB_ACTIONS[8].0], "ctrl+9");
    }

    #[test]
    fn legacy_theme_shortcut_is_used_when_the_current_binding_is_missing() {
        let mut shortcuts = HashMap::from([("toggle_theme".to_string(), "alt+shift+l".to_string())]);

        normalize_shortcuts(&mut shortcuts, 2);

        assert_eq!(shortcuts[ACTION_TOGGLE_DARK_LIGHT], "alt+shift+l");
        assert!(!shortcuts.contains_key("toggle_theme"));
    }

    #[test]
    fn sidebar_and_borderless_share_the_default_chord_in_separate_layouts() {
        let shortcuts = default_shortcuts();
        assert_eq!(shortcuts[ACTION_SHOW_TOP_BAR], "ctrl+b");
        assert_eq!(shortcuts[ACTION_TOGGLE_SIDEBAR], "ctrl+b");
        assert!(!shortcut_scopes_overlap(ACTION_SHOW_TOP_BAR, ACTION_TOGGLE_SIDEBAR));
        assert!(!shortcut_scopes_overlap(ACTION_TOGGLE_SIDEBAR, ACTION_SHOW_TOP_BAR));
        assert!(shortcut_scopes_overlap(ACTION_SHOW_TOP_BAR, ACTION_NEW_TAB));
    }

    #[test]
    fn previous_top_bar_default_upgrades_without_overwriting_custom_chords() {
        for (schema, before, expected) in [
            (2, "ctrl+shift+b", "ctrl+b"),
            (2, "alt+b", "alt+b"),
            (2, "", ""),
            (SHORTCUT_SCHEMA, "ctrl+shift+b", "ctrl+shift+b"),
        ] {
            let mut shortcuts = HashMap::from([(ACTION_SHOW_TOP_BAR.to_string(), before.to_string())]);
            normalize_shortcuts(&mut shortcuts, schema);
            assert_eq!(shortcuts[ACTION_SHOW_TOP_BAR], expected);
        }
    }

    #[test]
    fn test_app_settings_backward_compatible_defaults() {
        let legacy_json = r#"{"theme": "atlas", "font_size": 14.0}"#;
        let loaded: AppSettingsFile = serde_json::from_str(legacy_json).unwrap();
        assert_eq!(loaded.theme_mode, "dark");
        assert_eq!(loaded.theme_dark, "tokyo_night");
        assert_eq!(loaded.theme_light, "solarized");
        assert_eq!(loaded.theme, "atlas");
        assert_eq!(loaded.scrollbar_mode, "always");
        assert!(loaded.scan_profiles_on_startup);
        assert_eq!(loaded.update_check_interval_mins, 720);
    }

    #[test]
    fn update_intervals_migrate_to_supported_settings() {
        for (stored, expected) in [(0, 0), (720, 720), (1440, 1440), (10080, 10080), (60, 720), (240, 720)] {
            let json = format!(r#"{{"update_check_interval_mins":{stored}}}"#);
            let settings: AppSettingsFile = serde_json::from_str(&json).unwrap();
            assert_eq!(settings.update_check_interval_mins, expected);
        }
    }

    #[test]
    fn test_settings_tab_string_conversion() {
        let tabs = [
            SettingsTab::About,
            SettingsTab::General,
            SettingsTab::Profiles,
            SettingsTab::Appearance,
            SettingsTab::Typography,
            SettingsTab::Scrolling,
            SettingsTab::Window,
            SettingsTab::Tools,
            SettingsTab::Shortcuts,
            SettingsTab::Updates,
        ];
        for tab in tabs {
            assert_eq!(SettingsTab::from_str_name(tab.as_str()), tab);
        }
        assert_eq!(SettingsTab::from_str_name("unknown"), SettingsTab::General);
        assert_eq!(SettingsTab::from_str_name("pixel"), SettingsTab::General);
    }

    #[test]
    fn test_app_settings_new_fields_roundtrip() {
        let mut settings = AppSettingsFile::default();
        settings.last_settings_tab = "scrolling".to_string();
        settings.scan_profiles_on_startup = false;
        settings.ssh_config_path = Some(PathBuf::from("custom ssh config"));
        settings.scroll_speed = 0.6;
        settings.scroll_to_bottom_on_input = false;
        settings.scrollbar_mode = "auto".to_string();
        settings.show_startup_banner = false;
        settings.blur_enabled = false;
        settings.opacity = 0.45;
        settings.last_version_run = Some("0.2.39".to_string());
        settings.smooth_cursor = false;
        settings.ascii_ink = false;
        settings.ascii_ink_size = "compact".to_string();
        settings.letter_animations = false;

        let json = serde_json::to_string(&settings).unwrap();
        let loaded: AppSettingsFile = serde_json::from_str(&json).unwrap();
        assert_eq!(loaded.last_settings_tab, "scrolling");
        assert!(!loaded.scan_profiles_on_startup);
        assert_eq!(loaded.ssh_config_path, settings.ssh_config_path);
        assert_eq!(loaded.scroll_speed, 0.6);
        assert_eq!(loaded.scroll_to_bottom_on_input, false);
        assert_eq!(loaded.scrollbar_mode, "auto");
        assert_eq!(loaded.show_startup_banner, false);
        assert_eq!(loaded.blur_enabled, false);
        assert_eq!(loaded.opacity, 0.45);
        assert_eq!(loaded.last_version_run.as_deref(), Some("0.2.39"));
        assert_eq!(loaded.smooth_cursor, false);
        assert_eq!(loaded.ascii_ink, false);
        assert_eq!(loaded.ascii_ink_size, "compact");
        assert_eq!(loaded.letter_animations, false);
    }
}
