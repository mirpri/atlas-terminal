//! PTY session: portable-pty + alacritty_terminal.
//!
//! One `Session` per tab. The reader thread owns the PTY read side and pushes
//! bytes into an async channel; the UI task drains it and feeds the terminal
//! state machine. Terminal events (title, exit) travel the same channel.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::{Dimensions, Grid};
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::cell::Cell;
use alacritty_terminal::term::{Config, Term, TermMode};
use alacritty_terminal::vte::ansi::Processor;
use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtyPair, PtySize};
use smol::channel::{bounded, Receiver, Sender};

use std::collections::HashMap;
use crate::image_osc::{compute_image_grid_size, compute_kitty_grid_size, KittyAction, KittyImageData, Osc1337Scanner, OscScannerEvent, ShellMarker};

#[cfg(windows)]
mod right_prompt;
#[cfg(windows)]
use right_prompt::RightPrompt;

/// An inline graphic placed on the terminal grid.
#[derive(Clone)]
pub struct PlacedImage {
    #[allow(dead_code)]
    pub id: usize,
    pub image: Arc<gpui::RenderImage>,
    pub anchor_line: i32,
    pub col: usize,
    pub cols: usize,
    pub rows: usize,
    pub is_alt_screen: bool,
    pub kitty_id: Option<u32>,
    pub placement_id: Option<u32>,
}

fn inline_image_row_has_text(grid: &Grid<Cell>, line: Line, start: usize, end: usize) -> bool {
    let row = &grid[line];
    (start..end).any(|col| !matches!(row[Column(col)].c, ' ' | '\0'))
}

fn fit_preview_to_grid(
    grid: &Grid<Cell>,
    origin: Point,
    (cols, rows): (usize, usize),
    preserve_aspect_ratio: bool,
) -> Option<(usize, usize)> {
    let col = origin.column.0;
    let line = origin.line.0 as usize;
    let max_cols = grid.columns().saturating_sub(col).min(cols);
    let max_rows = grid.screen_lines().saturating_sub(line).min(rows);
    if max_cols == 0 || max_rows == 0 {
        return None;
    }

    // A fixed-cursor preview shares the alternate screen with text such as a status bar.
    let blank_rows = (line..line + max_rows)
        .take_while(|&line| {
            !inline_image_row_has_text(grid, Line(line as i32), col, col + max_cols)
        })
        .count();
    if blank_rows == 0 {
        return None;
    }
    if !preserve_aspect_ratio {
        return Some((max_cols, blank_rows));
    }
    let scale = (max_cols as f64 / cols as f64).min(blank_rows as f64 / rows as f64);
    let width = ((cols as f64 * scale).round() as usize).clamp(1, max_cols);
    let height = ((rows as f64 * scale).round() as usize).clamp(1, blank_rows);
    Some((width, height))
}

/// Screen layout metrics for the floating scrollbar indicator.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollbarGeometry {
    pub bounds_right: f32,
    pub bounds_top: f32,
    pub bounds_bottom: f32,
    pub thumb_bounds: Option<gpui::Bounds<gpui::Pixels>>,
    pub travel_space: f32,
    pub history: usize,
    pub offset: usize,
}


/// Minimal grid dimensions for `Term`.
pub struct TermSize {
    pub cols: usize,
    pub rows: usize,
}

impl Dimensions for TermSize {
    fn total_lines(&self) -> usize {
        self.rows
    }
    fn screen_lines(&self) -> usize {
        self.rows
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

/// Messages flowing from the PTY side into the UI.
pub enum SessionMsg {
    /// Raw bytes from the shell.
    Output(Vec<u8>),
    /// Terminal events (title, exit, bell, ...).
    Event(Event),
}

/// Bridges alacritty events into the session channel (called on the UI thread
/// while feeding, and by the terminal itself for title changes).
#[derive(Clone)]
pub struct EventProxy {
    tx: Sender<SessionMsg>,
}

impl EventListener for EventProxy {
    fn send_event(&self, event: Event) {
        let _ = self.tx.try_send(SessionMsg::Event(event));
    }
}

/// Which program a new session runs.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Profile {
    /// PowerShell 7 (`pwsh`), falling back to Windows PowerShell.
    PowerShell,
    /// Windows PowerShell 5.1 specifically.
    WindowsPowerShell,
    /// PowerShell 7 specifically.
    Pwsh,
    /// Command Prompt (`cmd.exe`).
    Cmd,
    /// `wsl.exe` — the default distro's login shell via Windows Subsystem for
    /// Linux. The ConPTY path is identical; wsl.exe maps the Windows cwd.
    Wsl,
    /// `wsl.exe -d <distro>` — a specific registered WSL distro.
    WslDistro(String),
    /// OpenSSH connection using a configured host alias.
    Ssh(String),
    /// Git for Windows bash.
    GitBash,
    /// Nushell (`nu.exe`).
    Nu,
    /// OpenCode CLI session.
    OpenCode,
    /// Claude Code CLI session.
    Claude,
    /// Antigravity CLI session.
    Antigravity,
    /// Custom tool session.
    CustomTool { name: String, path: String },
    /// User-selected shell executable.
    CustomShell { name: String, path: String },
    /// A file opened in Neovim in its own terminal session.
    Neovim(NeovimFile),
}

#[derive(Clone, PartialEq, Eq, Debug, serde::Deserialize, serde::Serialize)]
pub struct NeovimFile {
    #[serde(skip)]
    pub executable: Option<PathBuf>,
    pub path: PathBuf,
    pub line: Option<u32>,
    pub column: Option<u32>,
}

impl NeovimFile {
    fn arguments(&self) -> Vec<std::ffi::OsString> {
        let mut args = Vec::new();
        if let Some(line) = self.line {
            let column = self.column.unwrap_or(1).max(1);
            args.push("-c".into());
            args.push(format!("call cursor({}, {column})", line.max(1)).into());
        }
        args.push("--".into());
        args.push(self.path.as_os_str().to_owned());
        args
    }
}

impl Profile {
    pub fn as_str(&self) -> &'static str {
        match self {
            Profile::PowerShell => "powershell",
            Profile::WindowsPowerShell => "windows-powershell",
            Profile::Pwsh => "pwsh",
            Profile::Cmd => "cmd",
            Profile::Wsl | Profile::WslDistro(_) => "wsl",
            Profile::Ssh(_) => "ssh",
            Profile::GitBash => "gitbash",
            Profile::Nu => "nu",
            Profile::OpenCode => "opencode",
            Profile::Claude => "claude",
            Profile::Antigravity => "antigravity",
            Profile::CustomTool { .. } => "tool",
            Profile::CustomShell { .. } => "custom-shell",
            Profile::Neovim(_) => "nvim",
        }
    }

    pub fn to_serialized_id(&self) -> String {
        match self {
            Profile::PowerShell => "powershell".to_string(),
            Profile::WindowsPowerShell => "windows-powershell".to_string(),
            Profile::Pwsh => "pwsh".to_string(),
            Profile::Cmd => "cmd".to_string(),
            Profile::Wsl => "wsl".to_string(),
            Profile::WslDistro(distro) => format!("wsl:{distro}"),
            Profile::Ssh(host) => format!("ssh:{host}"),
            Profile::GitBash => "gitbash".to_string(),
            Profile::Nu => "nu".to_string(),
            Profile::OpenCode => "opencode".to_string(),
            Profile::Claude => "claude".to_string(),
            Profile::Antigravity => "antigravity".to_string(),
            Profile::CustomTool { name, .. } => format!("tool:{name}"),
            Profile::CustomShell { path, .. } => format!("custom-shell:{path}"),
            Profile::Neovim(file) => serde_json::to_string(file)
                .map_or_else(|_| "powershell".into(), |json| format!("nvim:{json}")),
        }
    }

    pub fn from_name(s: &str) -> Self {
        if let Some(distro) = s.strip_prefix("wsl:") {
            return Profile::WslDistro(distro.to_string());
        }
        if let Some(host) = s.strip_prefix("ssh:") {
            return Profile::Ssh(host.to_owned());
        }
        if let Some(path) = s.strip_prefix("custom-shell:") {
            return Profile::CustomShell { name: crate::discovery::executable_title(path).to_string(), path: path.to_string() };
        }
        if let Some(file) = s.strip_prefix("nvim:") {
            return serde_json::from_str(file).map_or(Profile::PowerShell, Profile::Neovim);
        }
        match s.to_ascii_lowercase().as_str() {
            "powershell" => Profile::PowerShell,
            "windows-powershell" | "windows powershell" => Profile::WindowsPowerShell,
            "pwsh" | "powershell 7" => Profile::Pwsh,
            "cmd" | "command prompt" => Profile::Cmd,
            "wsl" => Profile::Wsl,
            "gitbash" | "git bash" | "bash" => Profile::GitBash,
            "nu" | "nushell" => Profile::Nu,
            "opencode" => Profile::OpenCode,
            "claude" | "claude code" => Profile::Claude,
            "agy" | "antigravity" => Profile::Antigravity,
            other => {
                if crate::wsl::is_known_distro(other) {
                    Profile::WslDistro(other.to_string())
                } else {
                    Profile::PowerShell
                }
            }
        }
    }
}

#[cfg(windows)]
pub struct JobObject {
    handle: *mut core::ffi::c_void,
}

#[cfg(windows)]
impl JobObject {
    pub fn new() -> Option<Self> {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn CreateJobObjectW(lpJobAttributes: *mut core::ffi::c_void, lpName: *const u16) -> *mut core::ffi::c_void;
            fn SetInformationJobObject(
                hJob: *mut core::ffi::c_void,
                JobObjectInformationClass: u32,
                lpJobObjectInformation: *const core::ffi::c_void,
                cbJobObjectInformationLength: u32,
            ) -> i32;
        }

        #[repr(C)]
        struct JOBOBJECT_BASIC_LIMIT_INFORMATION {
            per_process_user_time_limit: i64,
            per_job_user_time_limit: i64,
            limit_flags: u32,
            minimum_working_set_size: usize,
            maximum_working_set_size: usize,
            active_process_limit: u32,
            affinity: usize,
            priority_class: u32,
            scheduling_class: u32,
        }

        #[repr(C)]
        struct IO_COUNTERS {
            read_operation_count: u64,
            write_operation_count: u64,
            other_operation_count: u64,
            read_transfer_count: u64,
            write_transfer_count: u64,
            other_transfer_count: u64,
        }

        #[repr(C)]
        struct JOBOBJECT_EXTENDED_LIMIT_INFORMATION {
            basic_limit_information: JOBOBJECT_BASIC_LIMIT_INFORMATION,
            io_info: IO_COUNTERS,
            process_memory_limit: usize,
            job_memory_limit: usize,
            peak_process_memory_limit: usize,
            peak_job_memory_limit: usize,
        }

        const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x2000;
        const JOB_OBJECT_LIMIT_BREAKAWAY_OK: u32 = 0x0800;
        const JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK: u32 = 0x1000;
        const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION: u32 = 9;

        unsafe {
            let handle = CreateJobObjectW(std::ptr::null_mut(), std::ptr::null());
            if handle.is_null() {
                return None;
            }

            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.basic_limit_information.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
                | JOB_OBJECT_LIMIT_BREAKAWAY_OK
                | JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK;

            let ok = SetInformationJobObject(
                handle,
                JOB_OBJECT_EXTENDED_LIMIT_INFORMATION,
                &info as *const _ as *const _,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );

            if ok == 0 {
                #[link(name = "kernel32")]
                unsafe extern "system" {
                    fn CloseHandle(hObject: *mut core::ffi::c_void) -> i32;
                }
                CloseHandle(handle);
                return None;
            }

            Some(Self { handle })
        }
    }

    pub fn assign_process(&self, pid: u32) -> bool {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn OpenProcess(dwDesiredAccess: u32, bInheritHandle: i32, dwProcessId: u32) -> *mut core::ffi::c_void;
            fn AssignProcessToJobObject(hJob: *mut core::ffi::c_void, hProcess: *mut core::ffi::c_void) -> i32;
            fn CloseHandle(hObject: *mut core::ffi::c_void) -> i32;
        }

        const PROCESS_SET_QUOTA: u32 = 0x0100;
        const PROCESS_TERMINATE: u32 = 0x0001;

        unsafe {
            let h_proc = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid);
            if h_proc.is_null() {
                return false;
            }
            let res = AssignProcessToJobObject(self.handle, h_proc);
            CloseHandle(h_proc);
            res != 0
        }
    }
}

#[cfg(windows)]
impl Drop for JobObject {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            #[link(name = "kernel32")]
            unsafe extern "system" {
                fn CloseHandle(hObject: *mut core::ffi::c_void) -> i32;
            }
            unsafe {
                CloseHandle(self.handle);
            }
        }
    }
}

#[cfg(windows)]
pub fn init_process_job_object() {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut core::ffi::c_void;
        fn AssignProcessToJobObject(hJob: *mut core::ffi::c_void, hProcess: *mut core::ffi::c_void) -> i32;
    }
    if let Some(job) = JobObject::new() {
        unsafe {
            // Assign our process to this job. All children spawned by Atlas will inherit it.
            let _ = AssignProcessToJobObject(job.handle, GetCurrentProcess());
        }
        // Leak the job handle deliberately so it stays alive until Atlas exits, at which point
        // the Windows kernel closes the job and terminates all child processes automatically.
        std::mem::forget(job);
    }
}

#[allow(dead_code)]
#[cfg(not(windows))]
pub fn init_process_job_object() {}

#[cfg(windows)]
pub fn terminate_process_tree(pid: u32) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x08000000;
    // Fire-and-forget so closing a tab/pane/window never blocks the UI thread.
    let _ = std::process::Command::new("taskkill")
        .args(["/F", "/T", "/PID", &pid.to_string()])
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();
}

#[cfg(not(windows))]
pub fn terminate_process_tree(_pid: u32) {}

#[cfg(windows)]
pub fn trim_working_set() {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut core::ffi::c_void;
        fn SetProcessWorkingSetSize(hProcess: *mut core::ffi::c_void, dwMinimumWorkingSetSize: usize, dwMaximumWorkingSetSize: usize) -> i32;
    }
    unsafe {
        SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }
}

#[cfg(not(windows))]
pub fn trim_working_set() {}

pub(crate) enum TerminalNotice {
    Desktop(String),
    CommandFinished { elapsed: Duration, exit_code: Option<i32> },
}

#[derive(Default)]
struct ShellCommandTimer(Option<Instant>);

impl ShellCommandTimer {
    fn observe(&mut self, marker: ShellMarker, now: Instant) -> Option<TerminalNotice> {
        match marker {
            ShellMarker::Prompt => self.0 = None,
            ShellMarker::RightPrompt | ShellMarker::PromptEnd => {}
            ShellMarker::CommandStarted => {
                self.0.get_or_insert(now);
            }
            ShellMarker::CommandFinished(exit_code) => {
                return self.0.take().map(|start| TerminalNotice::CommandFinished {
                    elapsed: now.saturating_duration_since(start),
                    exit_code,
                });
            }
        }
        None
    }
}

pub struct Session {
    pub term: Term<EventProxy>,
    pub parser: Processor,
    pub cols: usize,
    pub rows: usize,
    pub cell_width: f32,
    pub cell_height: f32,
    /// Shell executable that was actually spawned ("pwsh" or
    /// "powershell.exe"), for the sidebar/status-bar labels.
    #[allow(dead_code)]
    pub shell: String,
    /// PID of the shell process; lets the UI poll its working directory
    /// (see `crate::cwd`).
    pub pid: Option<u32>,
    /// Scrollback limit the terminal was created with; used to prune inline
    /// images whose anchor has scrolled out of the buffer.
    scrollback_limit: usize,
    /// Last painted grid layout: (left, top, cell_width, cell_height).
    pub grid_bounds: Option<(f32, f32, f32, f32)>,
    /// Last painted scrollbar geometry for hover and thumb dragging.
    pub scrollbar_geometry: Option<ScrollbarGeometry>,
    /// Highest row on the visible screen containing active text or the prompt cursor.
    pub max_active_row: usize,
    /// Active inline images anchored to the terminal scrollback grid.
    pub placed_images: Vec<PlacedImage>,
    /// Pending HUD notifications parsed from OSC 1338 stream sequences.
    pub hud_notifications: Vec<String>,
    /// Working directory reported by the shell via OSC 7 or OSC 9;9.
    pub reported_cwd: Option<PathBuf>,
    next_image_id: usize,
    kitty_images: HashMap<u32, KittyImageData>,
    next_kitty_id: u32,
    osc_scanner: Osc1337Scanner,
    shell_command_timer: ShellCommandTimer,
    #[cfg(windows)]
    right_prompt: RightPrompt,
    reported_focus: Option<bool>,
    writer: Option<Box<dyn Write + Send>>,
    master: Option<Box<dyn MasterPty>>,
    child: Option<Box<dyn Child + Send + Sync>>,
    #[cfg(windows)]
    _job: Option<JobObject>,
}

fn cmd_tool(cmd: &mut CommandBuilder, program: &str, file: Option<&Path>) {
    // Expand the quoted values once and keep delayed expansion disabled.
    cmd.args(["/d", "/v:off", "/k", "%ATLAS_TOOL_COMMAND%"]);
    cmd.env("ATLAS_TOOL_COMMAND", format!("\"{program}\""));
    if let Some(file) = file {
        let mut quoted = std::ffi::OsString::from("\"");
        quoted.push(file.as_os_str());
        quoted.push("\"");
        cmd.env("ATLAS_TOOL_FILE_ARG", quoted);
        cmd.arg("%ATLAS_TOOL_FILE_ARG%");
    }
}

impl Session {
    /// Spawn a shell in a new PTY for the given profile.
    ///
    /// Returns the session plus the receiver for its output/event stream. The
    /// receiver must be drained (see `AtlasView::watch`), otherwise the UI
    /// never repaints.
    pub fn spawn(
        cols: usize,
        rows: usize,
        cwd: Option<PathBuf>,
        profile: Profile,
        scrollback_lines: usize,
        ssh_config_path: Option<&Path>,
        startup_file: Option<&Path>,
    ) -> anyhow::Result<(Session, Receiver<SessionMsg>)> {
        if let Profile::Ssh(host) = &profile {
            anyhow::ensure!(crate::ssh_config::is_host_alias(host), "Invalid SSH host alias");
        }
        let pty_system = native_pty_system();
        let pixel_width = (cols as f32 * 8.0).round() as u16;
        let pixel_height = (rows as f32 * 16.0).round() as u16;
        let pair = pty_system.openpty(PtySize {
            rows: rows as u16,
            cols: cols as u16,
            pixel_width,
            pixel_height,
        })?;

        let PtyPair { master, slave } = pair;

        let mut opencode_path = None;
        if matches!(profile, Profile::OpenCode) {
            opencode_path = crate::discovery::find_tool_in_system("opencode");
        }
        let mut claude_path = None;
        if matches!(profile, Profile::Claude) {
            claude_path = crate::discovery::find_tool_in_system("claude");
        }
        let mut agy_path = None;
        if matches!(profile, Profile::Antigravity) {
            agy_path = crate::discovery::find_tool_in_system("agy")
                .or_else(|| crate::discovery::find_tool_in_system("antigravity"));
        }

        let candidates_vec: Vec<String> = match &profile {
            Profile::PowerShell | Profile::Pwsh | Profile::WindowsPowerShell => {
                let pwsh = || crate::discovery::find_pwsh_path().unwrap_or_else(|| "pwsh.exe".into());
                let windows_ps = || crate::discovery::find_windows_powershell_path()
                    .unwrap_or_else(|| "powershell.exe".into());
                match profile {
                    Profile::Pwsh => vec![pwsh()],
                    Profile::WindowsPowerShell => vec![windows_ps()],
                    _ => vec![pwsh(), windows_ps()],
                }
            }
            Profile::Cmd => vec!["cmd.exe".into()],
            Profile::Wsl | Profile::WslDistro(_) => vec!["wsl.exe".into()],
            Profile::Ssh(_) => {
                #[cfg(windows)]
                let binary = "ssh.exe";
                #[cfg(not(windows))]
                let binary = "ssh";
                vec![crate::discovery::find_executable_on_path(binary).unwrap_or_else(|| binary.into())]
            }
            // Never fall back to a bare `bash.exe`: on Windows that name is
            // usually the Microsoft Store WSL launcher (WindowsApps), not Git
            // for Windows. Resolve Git's own bash explicitly so the Git Bash
            // profile cannot silently open a WSL distro.
            Profile::GitBash => crate::discovery::git_bash_candidates(),
            Profile::Nu => {
                let mut v = Vec::new();
                if let Some(path) = crate::discovery::find_tool_in_system("nu") {
                    v.push(path);
                }
                v.push("nu.exe".into());
                v
            }
            Profile::OpenCode => {
                let mut v = Vec::new();
                if let Some(ref path) = opencode_path {
                    if path.ends_with(".cmd") || path.ends_with(".bat") {
                        let p = std::path::Path::new(path);
                        let exe_candidate = p.with_extension("exe");
                        if exe_candidate.is_file() {
                            v.push(exe_candidate.to_string_lossy().to_string());
                        } else {
                            v.push("cmd.exe".into());
                        }
                    } else {
                        v.push(path.clone());
                    }
                }
                v.push("opencode.exe".into());
                v.push("cmd.exe".into());
                v
            }
            Profile::Claude => {
                let mut v = Vec::new();
                if let Some(ref path) = claude_path {
                    if path.ends_with(".cmd") || path.ends_with(".bat") {
                        v.push("cmd.exe".into());
                    } else {
                        v.push(path.clone());
                    }
                }
                v.push("claude.exe".into());
                v.push("cmd.exe".into());
                v
            }
            Profile::Antigravity => {
                let mut v = Vec::new();
                if let Some(ref path) = agy_path {
                    if path.ends_with(".cmd") || path.ends_with(".bat") {
                        v.push("cmd.exe".into());
                    } else {
                        v.push(path.clone());
                    }
                }
                v.push("agy.exe".into());
                v.push("antigravity.exe".into());
                v.push("cmd.exe".into());
                v
            }
            Profile::CustomTool { path, .. } | Profile::CustomShell { path, .. } => {
                let is_batch = Path::new(path).extension().and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("bat"));
                if cfg!(windows) && is_batch {
                    vec!["cmd.exe".into()]
                } else {
                    vec![path.clone()]
                }
            }
            Profile::Neovim(file) => {
                let program = file.executable.clone()
                    .or_else(crate::editor::resolve_neovim)
                    .ok_or_else(|| anyhow::anyhow!("Could not find Neovim"))?;
                vec![program.to_string_lossy().into_owned()]
            }
        };
        let mut child: Option<Box<dyn Child + Send + Sync>> = None;
        let mut shell_used = candidates_vec.last().cloned().unwrap_or_else(|| "powershell.exe".into());
        for shell in &candidates_vec {
            let mut cmd = CommandBuilder::new(shell);
            let mut file_argument = startup_file;
            if let Some(file) = startup_file {
                cmd.env("ATLAS_EXPLORER_FILE", file.as_os_str());
            }
            match &profile {
                Profile::PowerShell | Profile::Pwsh | Profile::WindowsPowerShell => {
                    cmd.arg("-NoLogo");
                    cmd.arg("-NoExit");
                    cmd.arg("-Command");
                    let initialize = "[Console]::OutputEncoding=[System.Text.Encoding]::UTF8; \
                         $OutputEncoding=[System.Text.Encoding]::UTF8; \
                         [Console]::InputEncoding=[System.Text.Encoding]::UTF8; \
                         try { if ($PSStyle.Progress) { $PSStyle.Progress.View = 'Classic' } } catch {}; \
                         function global:atlas { \
                             if (Test-Path \"$env:ATLAS_DIR\\atlas.exe\") { \
                                 & \"$env:ATLAS_DIR\\atlas.exe\" @args \
                             } else { \
                                 $p = Start-Process -FilePath \"$env:ATLAS_EXE\" -ArgumentList $args -NoNewWindow -Wait -PassThru; \
                                 $global:LASTEXITCODE = $p.ExitCode; \
                                 $null = $p \
                             } \
                         }; \
                         function global:atlas-terminal { \
                             if (Test-Path \"$env:ATLAS_DIR\\atlas.exe\") { \
                                 & \"$env:ATLAS_DIR\\atlas.exe\" @args \
                             } else { \
                                 $p = Start-Process -FilePath \"$env:ATLAS_EXE\" -ArgumentList $args -NoNewWindow -Wait -PassThru; \
                                 $global:LASTEXITCODE = $p.ExitCode; \
                                 $null = $p \
                             } \
                         }; \
                         function global:z { \
                             if ($args.Count -eq 0) { atlas jump --list; return }; \
                             $t = (atlas jump @args).Trim(); \
                             if ($t -and (Test-Path $t)) { Set-Location $t } else { Write-Host \"Directory not found: $args\" -ForegroundColor Yellow } \
                         }; \
                         function global:jump { global:z @args }; \
                         $atlas_old = (Get-Command prompt -ErrorAction SilentlyContinue).ScriptBlock; \
                         function prompt { \
                             $atlas_succeeded = $?; \
                             if ($global:__AtlasCommandPending -and $nestedPromptLevel -eq 0) { \
                                 $global:__AtlasCommandPending = $false; \
                                 $atlas_status = [int](-not $atlas_succeeded); \
                                 [Console]::Write(\"$([char]27)]133;D;$atlas_status$([char]7)\"); \
                             }; \
                             try { \
                                 $loc = $ExecutionContext.SessionState.Path.CurrentLocation.Path; \
                                 [System.Environment]::CurrentDirectory = $loc; \
                                 if ($loc -and ($loc -ne $global:LAST_ATLAS_DIR)) { \
                                     $global:LAST_ATLAS_DIR = $loc; \
                                     atlas jump --add \"$loc\"; \
                                 } \
                             } catch {}; \
                             if ($atlas_old) { \
                                 if (-not $atlas_succeeded) { Write-Error 'Command failed' -ErrorAction Ignore }; \
                                 & $atlas_old \
                             } else { 'PS ' + (Get-Location) + '> ' } \
                         }; \
                         try { \
                             if (Get-Command Register-ArgumentCompleter -ErrorAction SilentlyContinue) { \
                                 Register-ArgumentCompleter -CommandName @('z', 'jump', 'cd', 'Set-Location') -ScriptBlock { \
                                     param($c, $p, $w, $a, $f) \
                                     $preds = atlas jump --predict \"$w\"; \
                                     $preds | ForEach-Object { if ($_) { [System.Management.Automation.CompletionResult]::new($_, $_, 'ProviderContainer', $_) } } \
                                 } \
                             }; \
                             if (Get-Command Set-PSReadLineOption -ErrorAction SilentlyContinue) { \
                                 Set-PSReadLineOption -PredictionViewStyle InlineView -ErrorAction SilentlyContinue; \
                             } \
                         } catch {}; \
                         $global:__AtlasReadLine = $function:PSConsoleHostReadLine; \
                         if ($global:__AtlasReadLine -and $ExecutionContext.SessionState.LanguageMode -eq 'FullLanguage') { \
                             function global:PSConsoleHostReadLine { \
                                 $atlas_line = & $global:__AtlasReadLine; \
                                 if ($nestedPromptLevel -eq 0 -and -not [string]::IsNullOrWhiteSpace($atlas_line)) { \
                                     $global:__AtlasCommandPending = $true; \
                                     [Console]::Write(\"$([char]27)]133;C$([char]7)\"); \
                                 }; \
                                 $atlas_line \
                             }; \
                         }; \
                         function global:update-opencode { \
                             Write-Host 'Checking for OpenCode updates...' -ForegroundColor Cyan; \
                             if (Get-Command pnpm -ErrorAction SilentlyContinue) { \
                                 pnpm update -g @opencode/cli \
                             } elseif (Get-Command npm -ErrorAction SilentlyContinue) { \
                                 npm update -g @opencode/cli \
                             } elseif (Get-Command bun -ErrorAction SilentlyContinue) { \
                                 bun update -g @opencode/cli \
                             } elseif (Get-Command scoop -ErrorAction SilentlyContinue) { \
                                 scoop update opencode \
                             } elseif (Get-Command winget -ErrorAction SilentlyContinue) { \
                                 winget upgrade opencode \
                             } else { \
                                 opencode upgrade \
                             } \
                         };";
                    if file_argument.take().is_some() {
                        // PowerShell interprets text after -Command as code.
                        cmd.arg(format!("$global:args = @($env:ATLAS_EXPLORER_FILE); {initialize}"));
                    } else {
                        cmd.arg(initialize);
                    }
                }
                Profile::Cmd => {}
                Profile::Nu => {}
                Profile::Wsl | Profile::WslDistro(_) => {
                    if let Profile::WslDistro(distro) = &profile {
                        cmd.args(["-d", distro]);
                    }
                    if file_argument.take().is_some() {
                        // WSL translates the file path via WSLENV before passing it to the distro's shell.
                        cmd.args([
                            "--exec", "sh", "-c",
                            "exec \"${SHELL:-/bin/sh}\" -- \"$ATLAS_EXPLORER_FILE\"",
                        ]);
                    }
                }
                Profile::Ssh(host) => {
                    if let Some(path) = ssh_config_path {
                        cmd.arg("-F");
                        cmd.arg(path.as_os_str());
                    }
                    cmd.args(["--", host]);
                    file_argument = None;
                }
                Profile::GitBash => {
                    cmd.arg("--login");
                    cmd.arg("-i");
                    if file_argument.is_some() {
                        cmd.env("CHERE_INVOKING", "1");
                        cmd.args(["-s", "--"]);
                    }
                }
                Profile::OpenCode | Profile::Claude | Profile::Antigravity => {
                    if shell == "cmd.exe" {
                        let program = match &profile {
                            Profile::OpenCode => opencode_path.as_deref().unwrap_or("opencode"),
                            Profile::Claude => claude_path.as_deref().unwrap_or("claude"),
                            _ => agy_path.as_deref().unwrap_or("agy"),
                        };
                        if let Some(file) = file_argument.take() {
                            cmd_tool(&mut cmd, program, Some(file));
                        } else {
                            cmd.args(["/k", program]);
                        }
                    }
                }
                Profile::CustomTool { path, .. } | Profile::CustomShell { path, .. } => {
                    if shell != path {
                        cmd_tool(&mut cmd, path, file_argument.take());
                    }
                }
                Profile::Neovim(file) => {
                    cmd.args(file.arguments());
                }
            }
            if let Some(file) = file_argument {
                cmd.arg(file.as_os_str());
            }
            // Ensure package manager bins and developer tools are discoverable
            if let Ok(exe) = std::env::current_exe() {
                cmd.env("ATLAS_EXE", &exe);
                if let Some(exe_dir) = exe.parent() {
                    cmd.env("ATLAS_DIR", exe_dir);
                    let shim_cmd = exe_dir.join("atlas.cmd");
                    let cmd_content = "@echo off\r\nif exist \"%~dp0atlas.exe\" (\r\n  \"%~dp0atlas.exe\" %*\r\n) else (\r\n  start /b /wait \"\" \"%~dp0atlas-terminal.exe\" %*\r\n)\r\n";
                    let _ = std::fs::write(&shim_cmd, cmd_content);

                    let shim_sh = exe_dir.join("atlas");
                    let sh_content = "#!/usr/bin/env sh\nif [ -f \"$(dirname \"$0\")/atlas.exe\" ]; then\n  exec \"$(dirname \"$0\")/atlas.exe\" \"$@\"\nelse\n  exec \"$(dirname \"$0\")/atlas-terminal.exe\" \"$@\"\nfi\n";
                    let _ = std::fs::write(&shim_sh, sh_content);
                }
            }
            // Real-time Windows Registry refresh & well-known CLI/prompt engines enrichment
            let enriched_path = crate::discovery::build_enriched_path();
            cmd.env("PATH", enriched_path);
            if let Some(comspec) = std::env::var_os("COMSPEC") {
                cmd.env("COMSPEC", comspec);
            }
            // Terminal identity every CLI tool reads for colour, locale and
            // capability detection. Without these, native tools fall back to
            // the Windows console defaults.
            cmd.env("TERM", "xterm-256color");
            cmd.env("COLORTERM", "truecolor");
            cmd.env("LANG", "en_US.UTF-8");
            cmd.env("LC_ALL", "en_US.UTF-8");
            cmd.env_remove("WT_SESSION");
            cmd.env_remove("KITTY_WINDOW_ID");
            cmd.env("ITERM_SESSION_ID", "1");
            cmd.env("TERM_PROGRAM", "Atlas");
            cmd.env("TERM_PROGRAM_VERSION", env!("CARGO_PKG_VERSION"));
            if matches!(profile, Profile::Wsl | Profile::WslDistro(_)) {
                // wsl.exe starts a Linux process from a Windows one; only
                // variables listed in WSLENV are copied into the distro. Without
                // this, fastfetch and other CLIs inside WSL see no terminal
                // identity at all (TERM_PROGRAM is what they report).
                let mut wsl_env = std::env::var("WSLENV").unwrap_or_default();
                let forwarded = ["TERM_PROGRAM", "TERM_PROGRAM_VERSION", "COLORTERM", "TERM", "ATLAS_EXE", "ATLAS_DIR"]
                    .into_iter().map(|var| (var, "/u"))
                    .chain(startup_file.map(|_| ("ATLAS_EXPLORER_FILE", "/up")));
                for (var, flags) in forwarded {
                    // Already listed, with or without a WSLENV flag (`/p`, `/u`…).
                    let listed = wsl_env
                        .split(':')
                        .any(|entry| entry.split('/').next() == Some(var));
                    if listed {
                        continue;
                    }
                    if !wsl_env.is_empty() {
                        wsl_env.push(':');
                    }
                    wsl_env.push_str(var);
                    wsl_env.push_str(flags);
                }
                cmd.env("WSLENV", wsl_env);
            }
            if let Some(dir) = cwd.as_ref() {
                if dir.is_dir() {
                    cmd.cwd(dir.clone());
                }
            }
            match slave.spawn_command(cmd) {
                Ok(spawned) => {
                    child = Some(spawned);
                    shell_used = shell.clone();
                    break;
                }
                Err(_) => continue,
            }
        }
        let child =
            child.ok_or_else(|| anyhow::anyhow!("no shell found (tried {candidates_vec:?})"))?;
        if matches!(profile, Profile::GitBash) {
            // The whole point of the explicit resolver: prove which bash won.
            crate::log_line(&format!("git bash: using {shell_used}"));
        }
        let pid = child.process_id();
        drop(slave);

        let mut reader = master.try_clone_reader()?;
        let writer = master.take_writer()?;

        let (tx, rx) = bounded::<SessionMsg>(512);
        let proxy = EventProxy { tx: tx.clone() };
        let tx_exit = tx.clone();
        let term = Term::new(
            Config {
                scrolling_history: scrollback_lines,
                ..Config::default()
            },
            &TermSize { cols, rows },
            proxy,
        );
        let parser = Processor::new();

        // Reader thread: PTY -> channel. Ends when the PTY closes (child exit
        // or session drop), emitting a final Exit event so the UI can show the
        // restart affordance.
        std::thread::Builder::new()
            .name("atlas-pty-reader".into())
            .spawn(move || {
                let mut buffer = [0u8; 8192];
                loop {
                    match reader.read(&mut buffer) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if tx
                                .send_blocking(SessionMsg::Output(buffer[..n].to_vec()))
                                .is_err()
                            {
                                return;
                            }
                        }
                    }
                }
                let _ = tx.send_blocking(SessionMsg::Event(Event::Exit));
            })?;

        // ConPTY often keeps the output pipe open after the shell exits (the
        // reader above never sees EOF), so also wait on the shell process
        // itself and report its exit.
        #[cfg(windows)]
        if let Some(p) = pid {
            #[link(name = "kernel32")]
            unsafe extern "system" {
                fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut core::ffi::c_void;
                fn WaitForSingleObject(handle: *mut core::ffi::c_void, ms: u32) -> u32;
                fn CloseHandle(handle: *mut core::ffi::c_void) -> i32;
            }
            let _ = std::thread::Builder::new()
                .name("atlas-pty-wait".into())
                .spawn(move || {
                    const SYNCHRONIZE: u32 = 0x0010_0000;
                    const INFINITE: u32 = 0xFFFF_FFFF;
                    unsafe {
                        let handle = OpenProcess(SYNCHRONIZE, 0, p);
                        if handle.is_null() {
                            return;
                        }
                        WaitForSingleObject(handle, INFINITE);
                        CloseHandle(handle);
                    }
                    let _ = tx_exit.send_blocking(SessionMsg::Event(Event::Exit));
                });
        }

        #[cfg(windows)]
        let _job = JobObject::new().map(|job| {
            if let Some(p) = pid {
                job.assign_process(p);
            }
            job
        });

        Ok((
            Session {
                term,
                parser,
                cols,
                rows,
                cell_width: 8.0,
                cell_height: 16.0,
                shell: shell_used.to_string(),
                pid,
                scrollback_limit: scrollback_lines,
                grid_bounds: None,
                scrollbar_geometry: None,
                max_active_row: 0,
                placed_images: Vec::new(),
                hud_notifications: Vec::new(),
                reported_cwd: None,
                next_image_id: 1,
                kitty_images: HashMap::new(),
                next_kitty_id: 1,
                osc_scanner: Osc1337Scanner::new(),
                shell_command_timer: ShellCommandTimer::default(),
                #[cfg(windows)]
                right_prompt: RightPrompt::default(),
                reported_focus: None,
                writer: Some(writer),
                master: Some(master),
                child: Some(child),
                #[cfg(windows)]
                _job,
            },
            rx,
        ))
    }

    /// Feed PTY bytes into the terminal state machine, intercepting inline images.
    pub(crate) fn feed(&mut self, bytes: &[u8]) -> Vec<TerminalNotice> {
        let events = self.osc_scanner.process(bytes);
        let mut notices = Vec::new();

        for event in events {
            match event {
                OscScannerEvent::Bytes(clean_bytes) => {
                    let was_alt_screen = self.term.mode().contains(TermMode::ALT_SCREEN);

                    // Clear placed images on full screen/scrollback reset (ED 3: \x1b[3J or RIS: \x1bc)
                    if clean_bytes.windows(4).any(|w| w == b"\x1b[3J")
                        || clean_bytes.windows(2).any(|w| w == b"\x1bc")
                    {
                        self.placed_images.clear();
                        #[cfg(windows)]
                        { self.right_prompt = RightPrompt::default(); }
                    }

                    if !clean_bytes.is_empty() {
                        self.parser.advance(&mut self.term, &clean_bytes);
                    }

                    let is_alt_screen = self.term.mode().contains(TermMode::ALT_SCREEN);
                    #[cfg(windows)]
                    if was_alt_screen != is_alt_screen {
                        self.right_prompt = RightPrompt::default();
                    }
                    if was_alt_screen && !is_alt_screen {
                        // Exited alternate screen: purge images placed in alternate screen
                        self.placed_images.retain(|img| !img.is_alt_screen);
                    } else if is_alt_screen && !self.placed_images.is_empty() {
                        // Drop alt-screen images whose cells were overwritten with text (e.g. yazi switching to folder/text preview).
                        let grid = self.term.grid();
                        self.placed_images.retain(|img| {
                            if !img.is_alt_screen {
                                return true;
                            }
                            for r in 0..img.rows {
                                let line_idx = img.anchor_line + r as i32;
                                if line_idx < 0 || line_idx >= self.rows as i32 {
                                    continue;
                                }
                                if inline_image_row_has_text(
                                    grid,
                                    Line(line_idx),
                                    img.col,
                                    (img.col + img.cols).min(self.cols),
                                ) {
                                    return false;
                                }
                            }
                            true
                        });
                    }
                }
                OscScannerEvent::SideBySideCompensation => {
                    // Fastfetch side-by-side compensation sequence detected and absorbed.
                }
                OscScannerEvent::HudNotification(payload) => {
                    self.hud_notifications.push(payload);
                }
                OscScannerEvent::CwdChanged(path) => {
                    self.reported_cwd = Some(path);
                }
                OscScannerEvent::DesktopNotification(message) => {
                    notices.push(TerminalNotice::Desktop(message));
                }
                OscScannerEvent::ShellMarker(marker) => {
                    #[cfg(windows)]
                    if !self.term.mode().contains(TermMode::ALT_SCREEN) {
                        match marker {
                            ShellMarker::RightPrompt => self.right_prompt.begin(self.term.grid()),
                            ShellMarker::PromptEnd => self.right_prompt.finish(self.term.grid()),
                            ShellMarker::Prompt => self.right_prompt.start_prompt(),
                            _ => self.right_prompt = RightPrompt::default(),
                        }
                    }
                    notices.extend(self.shell_command_timer.observe(marker, Instant::now()));
                }
                OscScannerEvent::CellSizeRequest => {
                    // Report whole logical pixels, rounded down to fit the requested cell area.
                    let width = (self.cell_width as u32).max(1);
                    let height = (self.cell_height as u32).max(1);
                    self.write_bytes(format!("\x1b[6;{height};{width}t").as_bytes());
                }
                OscScannerEvent::Image(decoded) => {
                    let is_alt_screen = self.term.mode().contains(TermMode::ALT_SCREEN);
                    let mut image_size = compute_image_grid_size(
                        decoded.pixel_width,
                        decoded.pixel_height,
                        &decoded.params,
                        self.cell_width,
                        self.cell_height,
                        self.cols,
                        self.rows,
                    );

                    let cursor = self.term.renderable_content().cursor.point;
                    let cursor_col = cursor.column.0;
                    let cursor_line = cursor.line.0;
                    if is_alt_screen && decoded.params.do_not_move_cursor {
                        let Some(fitted) = fit_preview_to_grid(
                            self.term.grid(),
                            cursor,
                            image_size,
                            decoded.params.preserve_aspect_ratio,
                        ) else {
                            continue;
                        };
                        image_size = fitted;
                    }
                    let (img_cols, img_rows) = image_size;

                    let (col, anchor_line) = if is_alt_screen {
                        let col = cursor_col;
                        // Replace any previous alt-screen image overlapping this region.
                        self.placed_images.retain(|img| {
                            !(img.is_alt_screen
                                && img.col < col + img_cols
                                && img.col + img.cols > col)
                        });
                        (col, cursor_line)
                    } else {
                        let col = if cursor_col + img_cols > self.cols || cursor_col > self.cols / 2 {
                            0
                        } else {
                            cursor_col
                        };
                        let history = self.term.history_size() as i32;
                        let is_side_by_side = col <= 2 && img_cols * 2 <= self.cols;
                        let v_pad = if is_side_by_side { 2 } else { 0 };
                        (col, history + cursor_line + v_pad)
                    };

                    let id = self.next_image_id;
                    self.next_image_id += 1;

                    self.placed_images.push(PlacedImage {
                        id,
                        image: decoded.render_image,
                        anchor_line,
                        col,
                        cols: img_cols,
                        rows: img_rows,
                        is_alt_screen,
                        kitty_id: None,
                        placement_id: None,
                    });
                }
                OscScannerEvent::Kitty(kitty_action) => {
                    self.handle_kitty_action(kitty_action);
                }
            }
        }

        // Prune images whose anchor line has scrolled past the configured
        // scrollback limit.
        let cur_history = self.term.history_size() as i32;
        let limit = self.scrollback_limit as i32;
        self.placed_images
            .retain(|img| img.is_alt_screen || img.anchor_line >= cur_history - limit);
        // Memory optimization: cap retained scrollback images to the 5 newest
        // to avoid uncompressed image texture memory accumulation.
        let scrollback_imgs = self.placed_images.iter().filter(|i| !i.is_alt_screen).count();
        if scrollback_imgs > 5 {
            let mut to_drop = scrollback_imgs - 5;
            self.placed_images.retain(|i| {
                if !i.is_alt_screen && to_drop > 0 {
                    to_drop -= 1;
                    false
                } else {
                    true
                }
            });
        }
        if self.placed_images.len() > 32 {
            let overflow = self.placed_images.len() - 32;
            self.placed_images.drain(0..overflow);
        }
        notices
    }

    fn send_kitty_ok(&mut self, id: u32, number: u32, quiet: u8) {
        if quiet != 0 {
            return;
        }
        let reply = if id > 0 {
            format!("\x1b_Gi={id};OK\x1b\\")
        } else if number > 0 {
            format!("\x1b_GI={number};OK\x1b\\")
        } else {
            return;
        };
        self.write_bytes(reply.as_bytes());
    }

    fn place_kitty_image(&mut self, params: &crate::image_osc::KittyParams, data: &KittyImageData) {
        let is_alt_screen = self.term.mode().contains(TermMode::ALT_SCREEN);
        let (img_cols, img_rows) = compute_kitty_grid_size(
            data.pixel_width,
            data.pixel_height,
            params.cols,
            params.rows,
            self.cell_width,
            self.cell_height,
            self.cols,
            self.rows,
        );
        let (cursor_col, cursor_line) = {
            let cursor = self.term.renderable_content().cursor;
            (cursor.point.column.0, cursor.point.line.0)
        };
        let history = if is_alt_screen { 0 } else { self.term.history_size() as i32 };
        let anchor_line = history + cursor_line;
        if params.image_id > 0 && params.placement_id > 0 {
            self.placed_images.retain(|img| {
                !(img.kitty_id == Some(params.image_id)
                    && img.placement_id == Some(params.placement_id))
            });
        }
        let id = self.next_image_id;
        self.next_image_id += 1;
        self.placed_images.push(PlacedImage {
            id,
            image: data.render_image.clone(),
            anchor_line,
            col: cursor_col,
            cols: img_cols,
            rows: img_rows,
            is_alt_screen,
            kitty_id: (params.image_id > 0).then_some(params.image_id),
            placement_id: (params.placement_id > 0).then_some(params.placement_id),
        });
    }

    fn handle_kitty_action(&mut self, action: KittyAction) {
        match action {
            KittyAction::Query { id, number, quiet } => {
                if quiet == 0 {
                    let reply = if id > 0 {
                        format!("\x1b_Gi={id};OK\x1b\\")
                    } else if number > 0 {
                        format!("\x1b_GI={number};OK\x1b\\")
                    } else {
                        "\x1b_G;OK\x1b\\".to_string()
                    };
                    self.write_bytes(reply.as_bytes());
                }
            }
            KittyAction::Transmit { params, image } => {
                let id = if params.image_id > 0 {
                    params.image_id
                } else {
                    let id = self.next_kitty_id;
                    self.next_kitty_id = self.next_kitty_id.wrapping_add(1).max(1);
                    id
                };
                self.kitty_images.insert(id, image);
                if self.kitty_images.len() > 32 {
                    if let Some(&old_id) = self.kitty_images.keys().find(|&&k| k != id) {
                        self.kitty_images.remove(&old_id);
                    }
                }
                self.send_kitty_ok(params.image_id, params.image_number, params.quiet);
            }
            KittyAction::TransmitAndDisplay { params, image } => {
                if params.image_id > 0 {
                    self.kitty_images.insert(params.image_id, image.clone());
                }
                self.place_kitty_image(&params, &image);
                self.send_kitty_ok(params.image_id, params.image_number, params.quiet);
            }
            KittyAction::Put { params } => {
                if let Some(data) = self.kitty_images.get(&params.image_id).cloned() {
                    self.place_kitty_image(&params, &data);
                    self.send_kitty_ok(params.image_id, params.image_number, params.quiet);
                }
            }
            KittyAction::Delete { params } => {
                let is_alt_screen = self.term.mode().contains(TermMode::ALT_SCREEN);
                let history = if is_alt_screen { 0 } else { self.term.history_size() as i32 };
                let (cursor_col, cursor_line) = {
                    let cursor = self.term.renderable_content().cursor;
                    (cursor.point.column.0, cursor.point.line.0)
                };
                let d = params.delete;
                let free_data = d.is_ascii_uppercase();
                match d.to_ascii_lowercase() {
                    'a' => {
                        self.placed_images.retain(|img| img.is_alt_screen != is_alt_screen);
                        if free_data {
                            self.kitty_images.clear();
                        }
                    }
                    'i' => {
                        self.placed_images.retain(|img| {
                            if img.kitty_id != Some(params.image_id) {
                                return true;
                            }
                            if params.placement_id > 0 {
                                img.placement_id != Some(params.placement_id)
                            } else {
                                false
                            }
                        });
                        if free_data && params.placement_id == 0 {
                            self.kitty_images.remove(&params.image_id);
                        }
                    }
                    'c' => {
                        let line = history + cursor_line;
                        self.placed_images.retain(|img| {
                            !(img.is_alt_screen == is_alt_screen
                                && cursor_col >= img.col
                                && cursor_col < img.col + img.cols
                                && line >= img.anchor_line
                                && line < img.anchor_line + img.rows as i32)
                        });
                    }
                    'x' => {
                        let col = params.x.saturating_sub(1) as usize;
                        self.placed_images.retain(|img| {
                            !(img.is_alt_screen == is_alt_screen
                                && col >= img.col
                                && col < img.col + img.cols)
                        });
                    }
                    'y' => {
                        let line = history + params.y.saturating_sub(1) as i32;
                        self.placed_images.retain(|img| {
                            !(img.is_alt_screen == is_alt_screen
                                && line >= img.anchor_line
                                && line < img.anchor_line + img.rows as i32)
                        });
                    }
                    'r' => {
                        let (lo, hi) = (params.x, params.y);
                        self.placed_images.retain(|img| {
                            !img.kitty_id.map(|id| id >= lo && id <= hi).unwrap_or(false)
                        });
                        if free_data {
                            self.kitty_images.retain(|&id, _| id < lo || id > hi);
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    pub(crate) fn report_focus(&mut self, focused: bool) {
        if !self.term.mode().contains(TermMode::FOCUS_IN_OUT) {
            self.reported_focus = None;
        } else if self.reported_focus != Some(focused) {
            self.reported_focus = Some(focused);
            self.write_bytes(if focused { b"\x1b[I" } else { b"\x1b[O" });
        }
    }

    /// Send bytes to the shell.
    pub fn write_bytes(&mut self, bytes: &[u8]) {
        if let Some(writer) = self.writer.as_mut() {
            let _ = writer.write_all(bytes);
            let _ = writer.flush();
        }
    }

    /// Resize PTY + terminal grid. No-op when unchanged or degenerate.
    ///
    /// Commit the terminal grid after its PTY accepts the new dimensions.
    /// Return a deadline when the caller needs to schedule a retry.
    pub fn resize(
        &mut self,
        cols: usize,
        rows: usize,
        cell_width: f32,
        cell_height: f32,
    ) -> Option<Instant> {
        if cols == 0 || rows == 0 {
            return None;
        }
        self.cell_width = cell_width;
        self.cell_height = cell_height;
        if self.cols != cols || self.rows != rows {
            let old_cols = self.cols;
            let old_rows = self.rows;
            let is_alt = self.term.mode().contains(TermMode::ALT_SCREEN);
            if let Some(master) = &self.master {
                #[cfg(windows)]
                let now = Instant::now();
                #[cfg(windows)]
                if let Some(deadline) = self.right_prompt.resize_ready_at().filter(|deadline| now < *deadline) {
                    return self.right_prompt.schedule_retry(deadline);
                }
                let size = PtySize {
                    rows: rows as u16,
                    cols: cols as u16,
                    pixel_width: (cols as f32 * cell_width).round() as u16,
                    pixel_height: (rows as f32 * cell_height).round() as u16,
                };
                if master.resize(size).is_err() {
                    return None;
                }
                #[cfg(windows)]
                if cols != old_cols && !is_alt {
                    self.right_prompt.prepare_reflow(self.term.grid_mut(), now);
                }
            }

            // Critical scrollback and viewport preservation on expand/zoom-out:
            // Alacritty's default grow_lines moves visible lines off the screen
            // into history (via scroll_up) if history < lines_added, and immediately
            // calls decrease_scroll_limit which discards lines from history permanently.
            // On Windows ConPTY, this wipes the visible prompt/top lines and causes
            // irreversible scrollback data loss. We snapshot and restore the exact
            // screen and history grids when the visible viewport expands.
            if !is_alt && rows > old_rows && old_rows > 0 && old_cols > 0 {
                let lines_added = rows - old_rows;
                let old_history = self.term.history_size();
                let saved_screen: Vec<alacritty_terminal::grid::Row<alacritty_terminal::term::cell::Cell>> =
                    (0..old_rows).map(|r| self.term.grid()[alacritty_terminal::index::Line(r as i32)].clone()).collect();
                let saved_history: Vec<alacritty_terminal::grid::Row<alacritty_terminal::term::cell::Cell>> =
                    (1..=old_history).map(|h| self.term.grid()[alacritty_terminal::index::Line(-(h as i32))].clone()).collect();
                let saved_cursor = self.term.grid().cursor.clone();
                let saved_display_offset = self.term.renderable_content().display_offset;
                let template = self.term.grid().cursor.template.clone();

                self.cols = cols;
                self.rows = rows;
                self.term.resize(TermSize { cols, rows });

                let dropped = lines_added.min(old_history);
                if dropped > 0 {
                    self.term.grid_mut().scroll_up(
                        &(alacritty_terminal::index::Line(0)..alacritty_terminal::index::Line(rows as i32)),
                        dropped,
                    );
                }

                // Restore all preserved scrollback history lines (clamped to the
                // post-resize history_size, which can shrink if widening unwrapped lines).
                let restore_hist = old_history.min(self.term.history_size());
                for h in 1..=restore_hist {
                    let target = &mut self.term.grid_mut()[alacritty_terminal::index::Line(-(h as i32))];
                    let src = &saved_history[h - 1];
                    let copy_cols = src.len().min(cols);
                    for c in 0..copy_cols {
                        target[alacritty_terminal::index::Column(c)] = src[alacritty_terminal::index::Column(c)].clone();
                    }
                    for c in copy_cols..cols {
                        target[alacritty_terminal::index::Column(c)] = template.clone();
                    }
                }

                // Restore visible rows at 0..old_rows
                for r in 0..old_rows.min(rows) {
                    let target = &mut self.term.grid_mut()[alacritty_terminal::index::Line(r as i32)];
                    let src = &saved_screen[r];
                    let copy_cols = src.len().min(cols);
                    for c in 0..copy_cols {
                        target[alacritty_terminal::index::Column(c)] = src[alacritty_terminal::index::Column(c)].clone();
                    }
                    for c in copy_cols..cols {
                        target[alacritty_terminal::index::Column(c)] = template.clone();
                    }
                }

                // Reset newly expanded bottom rows to clean blank template
                for r in old_rows..rows {
                    let target = &mut self.term.grid_mut()[alacritty_terminal::index::Line(r as i32)];
                    for c in 0..cols {
                        target[alacritty_terminal::index::Column(c)] = template.clone();
                    }
                }

                // Restore cursor and display offset
                self.term.grid_mut().cursor = saved_cursor;
                if saved_display_offset > 0 {
                    let cur_offset = self.term.renderable_content().display_offset;
                    self.term.scroll_display(alacritty_terminal::grid::Scroll::Delta(
                        saved_display_offset as i32 - cur_offset as i32,
                    ));
                }
            } else {
                self.cols = cols;
                self.rows = rows;
                self.term.resize(TermSize { cols, rows });
            }
            // If scrollback contains only blank lines (e.g. ConPTY / initial resize), clear it.
            let hist = self.term.history_size();
            if hist > 0 && hist <= 32 {
                let grid = self.term.grid();
                let all_blank = (1..=hist).all(|h| {
                    let row = &grid[alacritty_terminal::index::Line(-(h as i32))];
                    (0..row.len()).all(|c| {
                        let ch = row[alacritty_terminal::index::Column(c)].c;
                        ch == ' ' || ch == '\0'
                    })
                });
                if all_blank {
                    self.term.grid_mut().clear_history();
                }
            }
        }
        None
    }

    pub fn clear_selection(&mut self) {
        self.term.selection = None;
    }

    #[allow(dead_code)]
    pub fn kill(&mut self) {
        if let Some(child) = self.child.as_mut() {
            let _ = child.kill();
        }
        if let Some(pid) = self.pid.take() {
            terminate_process_tree(pid);
        }
        trim_working_set();
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // Offload child/writer teardown so Drop never stalls the UI thread.
        let writer = self.writer.take();
        let mut child = self.child.take();
        let pid = self.pid.take();
        let _ = std::thread::Builder::new()
            .name("atlas-pty-drop".into())
            .spawn(move || {
                if let Some(c) = child.as_mut() {
                    let _ = c.kill();
                }
                if let Some(p) = pid {
                    terminate_process_tree(p);
                }
                drop(writer);
                drop(child);
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_standalone_bel_raises_the_terminal_bell_event() {
        let (tx, rx) = bounded(8);
        let mut term = Term::new(Config::default(), &TermSize { cols: 80, rows: 24 }, EventProxy { tx });
        let mut parser: Processor = Processor::new();
        let mut scanner = Osc1337Scanner::new();
        for event in scanner.process(b"\x1b]0;title\x07\x1b]9;notification\x07\x07") {
            if let OscScannerEvent::Bytes(bytes) = event {
                parser.advance(&mut term, &bytes);
            }
        }
        let bells = std::iter::from_fn(|| rx.try_recv().ok())
            .filter(|event| matches!(event, SessionMsg::Event(Event::Bell)))
            .count();
        assert_eq!(bells, 1);
    }

    #[test]
    fn shell_timer_pairs_start_and_end_once() {
        let mut timer = ShellCommandTimer::default();
        let start = Instant::now();
        assert!(timer.observe(ShellMarker::CommandFinished(None), start).is_none());
        assert!(timer.observe(ShellMarker::CommandStarted, start).is_none());
        assert!(timer.observe(ShellMarker::CommandStarted, start + Duration::from_secs(1)).is_none());
        let end = start + Duration::from_secs(12);
        assert!(matches!(
            timer.observe(ShellMarker::CommandFinished(Some(7)), end),
            Some(TerminalNotice::CommandFinished { elapsed, exit_code: Some(7) })
                if elapsed == Duration::from_secs(12)
        ));
        assert!(timer.observe(ShellMarker::CommandFinished(None), end).is_none());
        timer.observe(ShellMarker::CommandStarted, end);
        timer.observe(ShellMarker::Prompt, end);
        assert!(timer.observe(ShellMarker::CommandFinished(None), end).is_none());
    }

    #[test]
    fn cmd_wrapper_passes_the_file_as_one_quoted_argument() {
        let file = Path::new(r"C:\A & B\echo %PATH%! 文件.txt");
        let mut command = CommandBuilder::new("cmd.exe");
        cmd_tool(&mut command, r"C:\Tools\editor.cmd", Some(file));
        assert_eq!(command.get_argv().last().unwrap(), "%ATLAS_TOOL_FILE_ARG%");
        assert_eq!(
            command.get_env("ATLAS_TOOL_FILE_ARG"),
            Some(std::ffi::OsStr::new(r#""C:\A & B\echo %PATH%! 文件.txt""#)),
        );
    }

    #[test]
    fn neovim_file_session_round_trips_the_path_and_position() {
        let file = NeovimFile {
            executable: Some(PathBuf::from("nvim")),
            path: PathBuf::from("project with spaces/source.rs"),
            line: Some(12),
            column: Some(5),
        };
        let args: Vec<_> = file.arguments().into_iter().map(|arg| arg.into_string().unwrap()).collect();
        assert_eq!(args, ["-c", "call cursor(12, 5)", "--", "project with spaces/source.rs"]);
        let profile = Profile::Neovim(file.clone());
        assert_eq!(Profile::from_name(&profile.to_serialized_id()), Profile::Neovim(NeovimFile {
            executable: None,
            ..file
        }));
    }

    #[test]
    fn oversized_preview_fits_above_alt_screen_status_bar() {
        let mut term = Term::new(
            Config::default(),
            &TermSize { cols: 100, rows: 30 },
            alacritty_terminal::event::VoidListener,
        );
        let mut parser: Processor = Processor::new();
        parser.advance(&mut term, b"\x1b[?1049h\x1b[30;65Hstatus\x1b[2;65H");
        let cursor = term.renderable_content().cursor.point;
        assert_eq!(fit_preview_to_grid(term.grid(), cursor, (6, 5), true), Some((6, 5)));
        assert_eq!(fit_preview_to_grid(term.grid(), cursor, (50, 50), true), Some((28, 28)));
        assert_eq!(fit_preview_to_grid(term.grid(), cursor, (50, 50), false), Some((36, 28)));
    }

    #[test]
    fn test_resize_data_loss_prevention_logic() {
        let (tx, _rx) = bounded::<SessionMsg>(512);
        let proxy = EventProxy { tx };
        let mut term = Term::new(
            Config {
                scrolling_history: 1000,
                ..Config::default()
            },
            &TermSize { cols: 80, rows: 10 },
            proxy,
        );

        let mut parser: Processor = Processor::new();
        // Write 15 lines of output so 5 lines scroll into history
        for i in 0..15 {
            let line = format!("Line {:02}\r\n", i);
            parser.advance(&mut term, line.as_bytes());
        }

        let old_history = term.history_size();
        assert!(old_history > 0, "Expected lines in scrollback history");

        let old_rows = 10;
        let _old_cols = 80;
        let new_rows = 16;
        let new_cols = 80;
        let lines_added = new_rows - old_rows;

        // Snapshot
        let saved_screen: Vec<alacritty_terminal::grid::Row<alacritty_terminal::term::cell::Cell>> =
            (0..old_rows).map(|r| term.grid()[Line(r as i32)].clone()).collect();
        let saved_history: Vec<alacritty_terminal::grid::Row<alacritty_terminal::term::cell::Cell>> =
            (1..=old_history).map(|h| term.grid()[Line(-(h as i32))].clone()).collect();
        let saved_cursor = term.grid().cursor.clone();
        let template = term.grid().cursor.template.clone();

        term.resize(TermSize { cols: new_cols, rows: new_rows });

        // Apply our data loss prevention
        let dropped = lines_added.min(old_history);
        if dropped > 0 {
            term.grid_mut().scroll_up(&(Line(0)..Line(new_rows as i32)), dropped);
        }

        for h in 1..=old_history {
            let target = &mut term.grid_mut()[Line(-(h as i32))];
            let src = &saved_history[h - 1];
            let copy_cols = src.len().min(new_cols);
            for c in 0..copy_cols {
                target[Column(c)] = src[Column(c)].clone();
            }
        }

        for r in 0..old_rows {
            let target = &mut term.grid_mut()[Line(r as i32)];
            let src = &saved_screen[r];
            let copy_cols = src.len().min(new_cols);
            for c in 0..copy_cols {
                target[Column(c)] = src[Column(c)].clone();
            }
        }

        for r in old_rows..new_rows {
            let target = &mut term.grid_mut()[Line(r as i32)];
            for c in 0..new_cols {
                target[Column(c)] = template.clone();
            }
        }
        term.grid_mut().cursor = saved_cursor;

        // Verify that history size is completely preserved
        assert_eq!(term.history_size(), old_history, "History size must not shrink on resize");

        // Verify that visible lines are intact
        let cell_0 = term.grid()[Line(0)][Column(0)].c;
        let orig_0 = saved_screen[0][Column(0)].c;
        assert_eq!(cell_0, orig_0, "Top line content must be preserved");
    }
}
