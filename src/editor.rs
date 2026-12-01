//! Detection and launch arguments for the default code editor.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result};

use crate::config::AppSettingsFile;
use crate::session::Profile;

pub(crate) const SYSTEM: &str = "system";
pub(crate) const NOTEPAD: &str = "notepad";
pub(crate) const CUSTOM: &str = "custom";
const NEOVIM: &str = "nvim";

/// A terminal editor is returned to the view for launching in a PTY.
pub(crate) type OpenResult = Result<Option<Profile>>;

#[derive(Clone, Copy)]
enum Arguments {
    Goto,
    Location,
    NotepadPlusPlus,
    Neovim,
}

pub(crate) struct Editor {
    pub id: &'static str,
    pub title: &'static str,
    commands: &'static [&'static str],
    #[cfg(windows)]
    windows_paths: &'static [&'static str],
    arguments: Arguments,
}

const EDITORS: &[Editor] = &[
    Editor {
        id: "code",
        title: "VS Code",
        commands: &["code"],
        #[cfg(windows)]
        windows_paths: &[
            "Microsoft VS Code/Code.exe",
            "Microsoft VS Code/bin/code.cmd",
        ],
        arguments: Arguments::Goto,
    },
    Editor {
        id: "code-insiders",
        title: "VS Code Insiders",
        commands: &["code-insiders"],
        #[cfg(windows)]
        windows_paths: &[
            "Microsoft VS Code Insiders/Code - Insiders.exe",
            "Microsoft VS Code Insiders/bin/code-insiders.cmd",
        ],
        arguments: Arguments::Goto,
    },
    Editor {
        id: "cursor",
        title: "Cursor",
        commands: &["cursor"],
        #[cfg(windows)]
        windows_paths: &[
            "Cursor/Cursor.exe",
            "Cursor/resources/app/bin/cursor.cmd",
            "Cursor/bin/cursor.cmd",
        ],
        arguments: Arguments::Goto,
    },
    Editor {
        id: "codium",
        title: "VSCodium",
        commands: &["codium"],
        #[cfg(windows)]
        windows_paths: &["VSCodium/VSCodium.exe", "VSCodium/bin/codium.cmd"],
        arguments: Arguments::Goto,
    },
    Editor {
        id: "zed",
        title: "Zed",
        commands: &["zed", "zeditor"],
        #[cfg(windows)]
        windows_paths: &["Zed/zed.exe", "Zed/bin/zed.exe"],
        arguments: Arguments::Location,
    },
    Editor {
        id: "subl",
        title: "Sublime Text",
        commands: &["subl", "sublime_text"],
        #[cfg(windows)]
        windows_paths: &["Sublime Text/subl.exe", "Sublime Text 3/subl.exe"],
        arguments: Arguments::Location,
    },
    Editor {
        id: "notepad++",
        title: "Notepad++",
        commands: &["notepad++"],
        #[cfg(windows)]
        windows_paths: &["Notepad++/notepad++.exe"],
        arguments: Arguments::NotepadPlusPlus,
    },
    Editor {
        id: NEOVIM,
        title: "Neovim",
        commands: &["nvim"],
        #[cfg(windows)]
        windows_paths: &["Neovim/bin/nvim.exe", "nvim/bin/nvim.exe"],
        arguments: Arguments::Neovim,
    },
];

fn preset(id: &str) -> Option<&'static Editor> {
    EDITORS
        .iter()
        .find(|editor| editor.id.eq_ignore_ascii_case(id))
}

pub(crate) fn preference_id(value: &str) -> &'static str {
    let value = value.trim();
    if value.eq_ignore_ascii_case("vscode") {
        "code"
    } else if value.eq_ignore_ascii_case(CUSTOM) {
        CUSTOM
    } else if cfg!(windows) && value.eq_ignore_ascii_case(NOTEPAD) {
        NOTEPAD
    } else {
        preset(value).map_or(SYSTEM, |editor| editor.id)
    }
}

pub(crate) fn label(settings: &AppSettingsFile) -> String {
    match preference_id(&settings.default_editor) {
        SYSTEM => "System Default".into(),
        NOTEPAD => "Windows Notepad".into(),
        CUSTOM => settings
            .custom_editor_path
            .as_deref()
            .and_then(Path::file_stem)
            .map_or_else(
                || "Custom Editor".into(),
                |name| name.to_string_lossy().into_owned(),
            ),
        id => preset(id)
            .map_or("System Default", |editor| editor.title)
            .into(),
    }
}

pub(crate) fn detected_editors() -> Vec<&'static Editor> {
    EDITORS
        .iter()
        .filter(|editor| editor.resolve().is_some())
        .collect()
}

pub(crate) fn resolve_neovim() -> Option<PathBuf> {
    preset(NEOVIM).and_then(Editor::resolve)
}

impl Editor {
    fn resolve(&self) -> Option<PathBuf> {
        #[cfg(windows)]
        {
            // Prefer the installed executable where possible, instead of a shell wrapper.
            let local =
                std::env::var_os("LOCALAPPDATA").map(|path| PathBuf::from(path).join("Programs"));
            let program_files = ["ProgramW6432", "ProgramFiles", "ProgramFiles(x86)"]
                .into_iter()
                .filter_map(std::env::var_os)
                .map(PathBuf::from);
            for root in local.into_iter().chain(program_files) {
                if let Some(path) = self
                    .windows_paths
                    .iter()
                    .map(|relative| root.join(relative))
                    .find(|path| path.is_file())
                {
                    return Some(path);
                }
            }
            if self.id == NEOVIM {
                let path = std::env::var_os("PATH")?;
                return std::env::split_paths(&path)
                    .map(|dir| dir.join("nvim.exe"))
                    .find(|file| file.is_file());
            }
        }
        self.commands
            .iter()
            .find_map(|name| crate::discovery::find_executable_on_path(name).map(PathBuf::from))
    }
}

pub(crate) fn is_custom_executable(path: &Path) -> bool {
    path.is_absolute()
        && path.is_file()
        && (!cfg!(windows)
            || path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("exe")))
}

pub(crate) fn parse_custom_arguments(
    template: &str,
) -> Result<Vec<String>, shell_words::ParseError> {
    shell_words::split(template)
}

fn custom_arguments(
    template: &str,
    path: &str,
    line: Option<u32>,
    column: Option<u32>,
) -> Result<Vec<String>> {
    let mut args = parse_custom_arguments(template)
        .context("Close the quotes in the custom editor arguments")?;
    let uses_file = args.iter().any(|arg| arg.contains("{file}"));
    let line = line.unwrap_or(1).to_string();
    let column = column.unwrap_or(1).to_string();
    for arg in &mut args {
        *arg = arg
            .replace("{line}", &line)
            .replace("{column}", &column)
            .replace("{file}", path);
    }
    if !uses_file {
        args.push(path.to_owned());
    }
    Ok(args)
}

fn preset_arguments(
    style: Arguments,
    path: &str,
    line: Option<u32>,
    column: Option<u32>,
) -> Vec<String> {
    if matches!(style, Arguments::NotepadPlusPlus) {
        let mut args = Vec::new();
        if let Some(line) = line {
            args.push(format!("-n{line}"));
        }
        if let Some(column) = column {
            args.push(format!("-c{column}"));
        }
        args.push(path.to_owned());
        return args;
    }
    let location = match (line, column) {
        (Some(line), Some(column)) => format!("{path}:{line}:{column}"),
        (Some(line), None) => format!("{path}:{line}"),
        _ => path.to_owned(),
    };
    if matches!(style, Arguments::Goto) && line.is_some() {
        vec!["--goto".into(), location]
    } else {
        vec![location]
    }
}

pub(crate) fn open_file(
    path: &Path,
    line: Option<u32>,
    column: Option<u32>,
    settings: &AppSettingsFile,
) -> OpenResult {
    let file = path.to_string_lossy();
    let name = label(settings);
    let (program, args) = match preference_id(&settings.default_editor) {
        SYSTEM => {
            return open_system_association(path)
                .context("Could not open the file using the system association")
                .map(|()| None);
        }
        NOTEPAD => {
            let notepad = std::env::var_os("SystemRoot").map_or_else(
                || PathBuf::from("notepad.exe"),
                |root| PathBuf::from(root).join("System32/notepad.exe"),
            );
            (notepad, vec![file.into_owned()])
        }
        CUSTOM => {
            let program = settings
                .custom_editor_path
                .as_deref()
                .filter(|path| is_custom_executable(path))
                .context("The custom editor executable is unavailable")?;
            let args = custom_arguments(&settings.custom_editor_arguments, &file, line, column)?;
            (program.to_owned(), args)
        }
        id => {
            let editor = preset(id).context("Editor is unavailable")?;
            let program = editor
                .resolve()
                .with_context(|| format!("Could not find {name}"))?;
            if matches!(editor.arguments, Arguments::Neovim) {
                return Ok(Some(Profile::Neovim(crate::session::NeovimFile {
                    executable: Some(program),
                    path: path.to_owned(),
                    line,
                    column,
                })));
            }
            (
                program,
                preset_arguments(editor.arguments, &file, line, column),
            )
        }
    };
    let mut command = Command::new(program);
    command.args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    command
        .spawn()
        .with_context(|| format!("Could not open the file in {name}"))?;
    Ok(None)
}

#[cfg(windows)]
fn open_system_association(path: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::Com::{
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
    };
    use windows_sys::Win32::UI::Shell::{
        SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, ShellExecuteExW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let path: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    // Association handlers may dispatch messages. This runs on a fresh worker,
    // and NOASYNC lets the shell finish because the worker has no message loop.
    let status = unsafe {
        CoInitializeEx(
            std::ptr::null(),
            (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
        )
    };
    if status < 0 {
        return Err(std::io::Error::from_raw_os_error(status));
    }
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        lpFile: path.as_ptr(),
        nShow: SW_SHOWNORMAL,
        ..Default::default()
    };
    let result = if unsafe { ShellExecuteExW(&mut info) } == 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    };
    unsafe { CoUninitialize() };
    result
}

#[cfg(not(windows))]
fn open_system_association(path: &Path) -> std::io::Result<()> {
    open::that_detached(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn windows_association_handles_a_missing_path_on_a_worker() {
        let path = std::env::temp_dir()
            .join(format!(
                "atlas-no-such-editor-directory-{}",
                std::process::id()
            ))
            .join("source.txt");
        assert!(!path.exists());
        let result = std::thread::spawn(move || open_system_association(&path))
            .join()
            .unwrap();
        assert!(result.is_err());
    }

    #[test]
    fn editor_formats_preserve_a_path_with_spaces_as_one_argument() {
        let path = r"C:\My Project\src.rs";
        assert_eq!(
            preset_arguments(Arguments::Goto, path, Some(10), Some(2)),
            ["--goto", r"C:\My Project\src.rs:10:2"]
        );
        assert_eq!(
            preset_arguments(Arguments::Location, path, Some(10), None),
            [r"C:\My Project\src.rs:10"]
        );
        assert_eq!(
            preset_arguments(Arguments::NotepadPlusPlus, path, Some(10), Some(2)),
            ["-n10", "-c2", path]
        );
        assert_eq!(
            custom_arguments(r#"--goto "{file}:{line}:{column}""#, path, Some(10), None).unwrap(),
            ["--goto", r"C:\My Project\src.rs:10:1"]
        );
        assert_eq!(
            custom_arguments("--reuse", path, None, None).unwrap(),
            ["--reuse", path]
        );
        assert!(custom_arguments("\"", path, None, None).is_err());
    }
}
