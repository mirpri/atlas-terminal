//! Atlas Terminal — native shell (GPUI + alacritty_terminal). No webview, no CSS.

#![windows_subsystem = "windows"]

mod config;
mod cwd;
pub mod discovery;
mod editor;
mod explorer_integration;
mod explorer_menu;
mod icons;
pub mod image_osc;
mod keymap;
pub mod motion;
pub mod process;
mod session;
mod ssh_config;
mod terminal;
mod theme;
pub mod tiling;
pub mod tools;
mod ui;
pub mod updater;
pub mod url;
mod view;
mod workspace;
mod wsl;

use gpui::{
    App, AppContext as _, Application, Bounds, WindowBackgroundAppearance, WindowBounds,
    WindowDecorations, WindowOptions, px, size,
};

pub(crate) const MIN_WINDOW_WIDTH: f32 = 200.0;
pub(crate) const MIN_WINDOW_HEIGHT: f32 = 200.0;

pub(crate) fn user_data_dir() -> std::path::PathBuf {
    // 1. Portable mode: if portable.txt or settings.json exists right next to the executable,
    //    use the executable directory as the self-contained portable data root.
    if let Ok(exe_path) = std::env::current_exe() {
        if let Some(exe_dir) = exe_path.parent() {
            if exe_dir.join("portable.txt").exists() || exe_dir.join("settings.json").exists() {
                return exe_dir.to_path_buf();
            }
        }
    }

    // 2. Custom override via environment variable (e.g. ATLAS_CONFIG_DIR)
    if let Some(custom) = std::env::var_os("ATLAS_CONFIG_DIR") {
        return std::path::PathBuf::from(custom);
    }

    // 3. Modern standard: ~/.config/atlas (cross-platform, dotfiles friendly)
    let modern_dir = if let Some(home) = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
    {
        std::path::PathBuf::from(home).join(".config").join("atlas")
    } else {
        std::env::temp_dir().join(".config").join("atlas")
    };

    // 4. Backwards compatibility & automatic seamless migration from legacy %APPDATA%\atlas-terminal
    let legacy_dir = std::env::var_os("APPDATA")
        .map(|appdata| std::path::PathBuf::from(appdata).join("atlas-terminal"));

    if !modern_dir.exists() {
        if let Some(ref legacy) = legacy_dir {
            if legacy.join("settings.json").exists() {
                // Perform one-time migration to modern ~/.config/atlas
                let _ = std::fs::create_dir_all(&modern_dir);
                let _ = std::fs::copy(legacy.join("settings.json"), modern_dir.join("settings.json"));
                let _ = std::fs::create_dir_all(modern_dir.join("sessions"));
                if let Ok(entries) = std::fs::read_dir(legacy.join("sessions")) {
                    for entry in entries.flatten() {
                        let _ = std::fs::copy(entry.path(), modern_dir.join("sessions").join(entry.file_name()));
                    }
                }
            }
        }
    }

    modern_dir
}

fn cleanup_legacy_debris() {
    // 1. Remove obsolete Tauri bundle cache/state directories
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let tauri_local = std::path::PathBuf::from(&local).join("com.atlas.terminal");
        if tauri_local.exists() {
            let _ = std::fs::remove_dir_all(&tauri_local);
        }
        let legacy_updater_dir = std::path::PathBuf::from(&local).join("atlas-terminal");
        if legacy_updater_dir.exists() {
            let _ = std::fs::remove_dir_all(&legacy_updater_dir);
        }
        // Remove older installation directory if running from new "Atlas Terminal"
        let old_prog = std::path::PathBuf::from(&local).join("Programs").join("AtlasTerminal");
        let new_prog = std::path::PathBuf::from(&local).join("Programs").join("Atlas Terminal");
        if old_prog.exists() && new_prog.exists() {
            let _ = std::fs::remove_dir_all(&old_prog);
        }
    }
    if let Some(appdata) = std::env::var_os("APPDATA") {
        let tauri_roaming = std::path::PathBuf::from(&appdata).join("com.atlas.terminal");
        if tauri_roaming.exists() {
            let _ = std::fs::remove_dir_all(&tauri_roaming);
        }
        let legacy_roaming = std::path::PathBuf::from(&appdata).join("atlas-terminal");
        if legacy_roaming.exists() {
            let _ = std::fs::remove_dir_all(&legacy_roaming);
        }
    }

    // 2. Remove stale executable backups and temporary update debris
    if let Ok(exe) = std::env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            let _ = std::fs::remove_file(exe_dir.join("atlas-terminal.old.exe"));
            let _ = std::fs::remove_file(exe_dir.join("atlas-terminal.update.exe"));
        }
    }

    // 3. Purge completed/stale update installers in user updates directory
    let updates_dir = user_data_dir().join("updates");
    if let Ok(entries) = std::fs::read_dir(&updates_dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if let Some(ext) = p.extension().and_then(|e| e.to_str()) {
                if matches!(ext, "exe" | "part" | "tmp" | "zstpatch") {
                    let _ = std::fs::remove_file(p);
                }
            }
        }
    }
}

pub(crate) fn init_user_data() {
    cleanup_legacy_debris();
    let base = user_data_dir();
    let logs_dir = base.join("logs");
    let sessions_dir = base.join("sessions");
    let settings_file = base.join("settings.json");

    let _ = std::fs::create_dir_all(&logs_dir);
    let _ = std::fs::create_dir_all(&sessions_dir);

    if !settings_file.exists() {
        let defaults = crate::config::AppSettingsFile::default();
        if let Ok(json) = serde_json::to_string_pretty(&defaults) {
            let _ = std::fs::write(&settings_file, json);
        }
    }
}

fn debug_log_path() -> std::path::PathBuf {
    std::env::temp_dir().join("atlas-native-debug.log")
}

pub(crate) fn log_line(msg: &str) {
    use std::io::Write as _;
    // Always mirror to TEMP debug log for CI smoke test
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(debug_log_path())
    {
        let _ = writeln!(f, "{msg}");
    }

    // Also persist into <user_data_dir>/logs/app.log
    let app_log = user_data_dir().join("logs").join("app.log");
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(app_log)
    {
        let _ = writeln!(f, "{msg}");
    }
}


// ---------------------------------------------------------------------------
// Platform integration: Windows 11 DWM subclassing, acrylic blur & hit-testing
// ---------------------------------------------------------------------------
pub(crate) mod platform;

#[derive(Default)]
pub(crate) struct WindowLaunch {
    directory: Option<std::path::PathBuf>,
    profile: Option<String>,
    file: Option<std::path::PathBuf>,
}

impl WindowLaunch {
    fn from_args(args: impl IntoIterator<Item = std::ffi::OsString>) -> Self {
        use std::{ffi::OsStr, path::PathBuf};

        let mut args = args.into_iter();
        let first = args.next();
        let (profile, directory, file) =
            if first.as_deref() == Some(OsStr::new(explorer_menu::PROFILE_ARGUMENT)) {
                (args.next().and_then(|profile| profile.into_string().ok()), args.next(), args.next())
            } else {
                (None, first, None)
            };
        Self {
            directory: directory.map(PathBuf::from).filter(|path| path.is_dir())
                .and_then(|path| std::path::absolute(path).ok()),
            profile,
            file: file.and_then(|path| std::path::absolute(path).ok()),
        }
    }
}

pub(crate) fn terminal_window_options(
    settings: &config::AppSettingsFile,
    bounds: Bounds<gpui::Pixels>,
    display_id: Option<gpui::DisplayId>,
) -> WindowOptions {
    let opacity = view::normalize_opacity(settings.opacity);
    let window_background = match (settings.blur_enabled, opacity) {
        (true, opacity) if opacity <= 0.005 => WindowBackgroundAppearance::Transparent,
        (true, opacity) if opacity < 0.999 => WindowBackgroundAppearance::Blurred,
        _ => WindowBackgroundAppearance::Opaque,
    };
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        display_id,
        titlebar: None,
        window_background,
        window_decorations: Some(WindowDecorations::Client),
        window_min_size: Some(size(px(MIN_WINDOW_WIDTH), px(MIN_WINDOW_HEIGHT))),
        is_resizable: true,
        is_movable: true,
        is_minimizable: true,
        ..Default::default()
    }
}

pub(crate) fn open_terminal_window(request: WindowLaunch, startup: bool, cx: &mut App) -> anyhow::Result<()> {
    let settings = config::load_app_settings();
    let width = settings.window_width.clamp(MIN_WINDOW_WIDTH, 3840.0);
    let height = settings.window_height.clamp(MIN_WINDOW_HEIGHT, 2160.0);
    let bounds = Bounds::centered(None, size(px(width), px(height)), cx);
    let mut options = terminal_window_options(&settings, bounds, None);
    if !startup {
        options.window_bounds = None;
    }
    cx.open_window(options, |window, cx| {
        cx.new(|cx| view::AtlasView::new(window, view::InitialWorkspace::Launch { request, startup }, cx))
    })?;
    Ok(())
}

fn main() {
    #[cfg(windows)]
    if std::env::args_os().nth(1).is_some_and(|arg| arg == "--remove-explorer-extension-for-msi") {
        let result = explorer_integration::run(explorer_integration::Action::RemoveForMsi);
        std::process::exit(i32::from(result.is_err()));
    }

    // Atlas Satellites: subterminal tools dispatcher (atlas -v, atlas port, atlas img, etc.)
    let from_explorer = std::env::args_os().nth(1).is_some_and(|arg| arg == explorer_menu::PROFILE_ARGUMENT);
    if !from_explorer && tools::maybe_handle_cli() {
        std::process::exit(0);
    }
    let request = WindowLaunch::from_args(std::env::args_os().skip(1));
    #[cfg(windows)]
    let startup_lock = platform::window_launch::lock_startup();
    #[cfg(windows)]
    if platform::window_launch::forward_launch(&request) {
        return;
    }

    session::init_process_job_object();

    #[cfg(windows)]
    unsafe {
        #[link(name = "winmm")]
        unsafe extern "system" {
            fn timeBeginPeriod(uPeriod: u32) -> u32;
        }
        let _ = timeBeginPeriod(1);
    }

    init_user_data();
    // Fresh log per launch. Release builds have no console
    // (windows_subsystem), so this file is how startup and panics stay visible.
    let _ = std::fs::write(debug_log_path(), "atlas-terminal starting\n");
    let app_log = user_data_dir().join("logs").join("app.log");
    let _ = std::fs::write(&app_log, "atlas-terminal starting\n");
    #[cfg(windows)]
    platform::windows::register_app_identity();
    match wsl::default_distro() {
        Some(distro) => log_line(&format!(
            "wsl: default distro {} -> {} ({})",
            distro.name, distro.title, distro.icon
        )),
        None => log_line("wsl: default distro not detected"),
    }
    std::panic::set_hook(Box::new(|info| {
        let mut msg = format!("PANIC: {info}\n");
        if let Some(loc) = info.location() {
            msg.push_str(&format!("  at {loc}\n"));
        }
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(debug_log_path())
        {
            let _ = std::io::Write::write_all(&mut f, msg.as_bytes());
        }
        let panic_log = user_data_dir().join("logs").join("panic.log");
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(panic_log)
        {
            let _ = std::io::Write::write_all(&mut f, msg.as_bytes());
        }
    }));
    log_line("opening window");
    Application::new()
        .with_assets(icons::IconsAssets)
        .run(move |cx: &mut App| {
        // Nerd Font symbol glyphs (fastfetch icons, starship, powerlevel10k…)
        // ship inside the exe and are registered with the text system; icon
        // cells are shaped with this family (see `view::icon_font`). No user
        // install required.
        let symbols: std::borrow::Cow<'static, [u8]> = std::borrow::Cow::Borrowed(include_bytes!(
            "../assets/SymbolsNerdFontMono-Regular.ttf"
        ));
        match cx.text_system().add_fonts(vec![symbols]) {
            Ok(()) => log_line("nerd symbols font registered"),
            Err(err) => log_line(&format!("nerd symbols font failed: {err:#}")),
        }

        if let Ok(content) = std::fs::read_to_string(user_data_dir().join("settings.json")) {
            config::update_saved_settings_hash(&content);
        }
        open_terminal_window(request, true, cx).expect("failed to open Atlas window");
        #[cfg(windows)]
        {
            platform::window_launch::listen(cx);
            drop(startup_lock);
        }
        log_line("window opened");
        view::watch_notifications(cx);
        session::trim_working_set();
        cx.activate(true);
    });
    log_line("event loop exited");
}
