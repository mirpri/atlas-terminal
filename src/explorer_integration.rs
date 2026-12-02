//! Per-user registration of the optional Windows 11 Explorer extension.

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Status {
    Unavailable,
    Available,
    Installed,
    CleanupPending,
}

#[derive(Clone, Copy)]
pub(crate) enum Action {
    Status,
    Install,
    Remove,
    Refresh,
    RemoveForMsi,
}

#[cfg(windows)]
pub(crate) fn run(action: Action) -> Result<Status, String> {
    use std::os::windows::ffi::OsStrExt;

    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;

    let certificate = option_env!("ATLAS_EXPLORER_CERTIFICATE").unwrap_or_default();
    let (name, publisher) = if option_env!("ATLAS_EXPLORER_LOCAL") == Some("1") {
        ("AtlasPlus.Explorer.Local", "CN=Atlas Plus Explorer Local")
    } else {
        ("AtlasPlus.Explorer", "CN=Atlas Plus Explorer Extension")
    };
    let executable = std::env::current_exe().map_err(|e| e.to_string())?;
    let directory = executable
        .parent()
        .ok_or("Atlas+ has no installation directory.")?;
    let action = match action {
        Action::Status => "status",
        Action::Install => "install",
        Action::Remove => "remove",
        Action::Refresh => "refresh",
        Action::RemoveForMsi => "remove-for-msi",
    };
    let directory = STANDARD.encode(
        directory
            .as_os_str()
            .encode_wide()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>(),
    );
    let trust_script = if matches!(action, "install" | "remove") {
        include_str!("../installer/explorer/trust.ps1")
    } else {
        ""
    };
    // Keep the revision in sync with the distribution manifest in preview.ps1.
    let version = concat!(env!("CARGO_PKG_VERSION"), ".2");
    let script = format!(
        "$certificateData = '{certificate}'\n$name = '{name}'\n$publisher = '{publisher}'\n$action = '{action}'\n$version = '{version}'\n$directoryData = '{directory}'\n$trustScript = @'\n{trust_script}\n'@\n{}\n{}",
        include_str!("../installer/explorer/classic-menu.ps1"),
        include_str!("../installer/explorer/manage.ps1")
    );

    let output = run_powershell(&script)?;
    if matches!(action, "install" | "remove" | "remove-for-msi") {
        // Cleanup can still report an error after the extension was unregistered.
        notify_shell_menu();
    }
    if !output.status.success() {
        let error = String::from_utf8_lossy(&output.stderr);
        let error = error.trim();
        return Err(if error.is_empty() {
            "Windows could not manage the Atlas+ Explorer extension.".into()
        } else {
            error.into()
        });
    }
    Ok(match String::from_utf8_lossy(&output.stdout).trim() {
        "installed" => Status::Installed,
        "available" => Status::Available,
        "cleanup" => Status::CleanupPending,
        _ => Status::Unavailable,
    })
}

#[cfg(windows)]
pub(crate) fn notify_shell_menu() {
    use windows_sys::Win32::UI::Shell::{SHCNE_ASSOCCHANGED, SHCNF_FLUSHNOWAIT, SHChangeNotify};

    unsafe {
        SHChangeNotify(
            SHCNE_ASSOCCHANGED as i32,
            SHCNF_FLUSHNOWAIT,
            std::ptr::null(),
            std::ptr::null(),
        );
    }
}

#[cfg(not(windows))]
pub(crate) fn notify_shell_menu() {}

#[cfg(windows)]
fn run_powershell(script: &str) -> Result<std::process::Output, String> {
    use std::io::Write;
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};

    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

    let shell = system_directory()
        .map_err(|error| format!("Could not locate Windows PowerShell: {error}"))?
        .join(r"WindowsPowerShell\v1.0\powershell.exe");
    // Keep the script off the command line. An install includes the management and trust scripts.
    let mut child = Command::new(shell)
        .env_remove("PSModulePath")
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "& ([ScriptBlock]::Create([Text.Encoding]::UTF8.GetString([Convert]::FromBase64String([Console]::In.ReadToEnd()))))",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|error| format!("Could not start Windows PowerShell: {error}"))?;
    let sent = child
        .stdin
        .take()
        .expect("PowerShell stdin was configured as a pipe")
        .write_all(STANDARD.encode(script).as_bytes());
    let output = child
        .wait_with_output()
        .map_err(|error| format!("Could not read the Windows PowerShell result: {error}"))?;
    if output.status.success() {
        sent.map_err(|error| format!("Could not send the script to Windows PowerShell: {error}"))?;
    }
    Ok(output)
}

#[cfg(windows)]
fn system_directory() -> std::io::Result<std::path::PathBuf> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;

    let mut system = vec![0; 32_768];
    let length = unsafe { GetSystemDirectoryW(system.as_mut_ptr(), system.len() as u32) } as usize;
    if length == 0 {
        return Err(std::io::Error::last_os_error());
    }
    if length >= system.len() {
        return Err(std::io::Error::other(
            "Windows system directory is too long.",
        ));
    }
    Ok(OsString::from_wide(&system[..length]).into())
}

#[cfg(not(windows))]
pub(crate) fn run(_: Action) -> Result<Status, String> {
    Ok(Status::Unavailable)
}

#[cfg(windows)]
pub(crate) fn open_windows_personalization() -> std::io::Result<()> {
    // Delegate URI activation to Explorer so Shell extensions stay outside Atlas.
    let explorer = system_directory()?.with_file_name("explorer.exe");
    std::process::Command::new(explorer)
        .arg("ms-settings:personalization")
        .spawn()?;
    Ok(())
}

#[cfg(not(windows))]
pub(crate) fn open_windows_personalization() -> std::io::Result<()> {
    Err(std::io::ErrorKind::Unsupported.into())
}

#[cfg(all(test, windows))]
mod tests {
    use std::os::windows::ffi::OsStrExt;

    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;

    use super::run_powershell;

    #[test]
    fn powershell_accepts_a_script_larger_than_the_windows_command_line_limit() {
        let script = format!(
            "#{}\n[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)\n[Console]::Write('安装')",
            "x".repeat(40_000)
        );
        let output = run_powershell(&script).unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.stdout, "安装".as_bytes());
    }

    #[test]
    fn standard_build_recognizes_and_preserves_an_inherited_explorer_registration() {
        let directory = tempfile::tempdir().unwrap();
        let library = directory
            .path()
            .join("Explorer/0.2.54.1/atlas_explorer_command.dll");
        std::fs::create_dir_all(library.parent().unwrap()).unwrap();
        std::fs::write(&library, b"older Explorer library").unwrap();
        let directory = STANDARD.encode(
            directory
                .path()
                .as_os_str()
                .encode_wide()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>(),
        );
        let local = ("AtlasPlus.Explorer.Local", "CN=Atlas Plus Explorer Local");
        let release = ("AtlasPlus.Explorer", "CN=Atlas Plus Explorer Extension");
        let other_publisher = (local.0, "CN=Other Publisher");
        let preview = (
            "AtlasPlus.Explorer.Dev",
            "CN=Atlas Plus Explorer Development",
        );
        for (action, (identity, publisher), expected) in [
            ("status", local, "installed"),
            ("refresh", local, "installed"),
            ("refresh", release, "installed"),
            ("status", other_publisher, ""),
            ("status", preview, ""),
            ("remove", local, ""),
        ] {
            let script = format!(
                r#"
$certificateData = ''
$name = 'AtlasPlus.Explorer'
$publisher = 'CN=Atlas Plus Explorer Extension'
$action = '{action}'
$version = '0.2.55.2'
$directoryData = '{directory}'
$script:registered = [pscustomobject]@{{ Name = '{identity}'; Publisher = '{publisher}'; Version = [version]'0.2.54.1' }}
function Get-AppxPackage([string] $Name) {{ $script:registered }}
function Get-ItemPropertyValue {{ 26100 }}
function Get-ItemProperty {{}}
function Add-AppxPackage {{ throw 'A standard build must preserve the registered package.' }}
function Remove-AppxPackage {{ $script:registered = $null }}
function Sync-ClassicExplorerMenu([bool] $ModernRegistered) {{
    if ($ModernRegistered -ne [bool]$script:registered) {{ throw 'Incorrect classic menu state.' }}
}}
{}"#,
                include_str!("../installer/explorer/manage.ps1").replace(
                    "Global\\AtlasPlus.ExplorerOperations",
                    "Local\\AtlasPlus.ExplorerOperations.Test"
                ),
            );
            let output = run_powershell(&script).unwrap();
            assert!(
                output.status.success(),
                "{action} for {identity}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), expected);
            assert_eq!(library.exists(), action != "remove");
        }
    }
}
