#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
fn main() {
    worker::run();
}

#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
mod worker {
    use std::ffi::OsString;
    use std::fs::{File, OpenOptions};
    use std::io::{self, Write};
    use std::os::windows::ffi::OsStringExt;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::path::{Path, PathBuf};
    use std::process::{Command, ExitStatus};
    use std::ptr::null_mut;

    use sha2::{Digest, Sha256};
    use windows_sys::Win32::Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT};
    use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, SYNCHRONIZE};
    use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
    use windows_sys::Win32::System::Threading::{OpenProcess, WaitForSingleObject};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        MB_ICONERROR, MB_ICONINFORMATION, MB_OK, MessageBoxW,
    };

    struct Install {
        parent: OwnedHandle,
        app: PathBuf,
        msi: PathBuf,
        log: PathBuf,
        _lock: File,
        _verified_msi: File,
    }

    pub(super) fn run() {
        let install = match preflight() {
            Ok(install) => install,
            Err(error) => {
                let _ = writeln!(io::stdout(), "{error}");
                return;
            }
        };
        let ready = writeln!(io::stdout(), "READY").and_then(|()| io::stdout().flush());
        if ready.is_err() {
            return;
        }
        if let Err(error) = apply(&install) {
            show_message(
                &format!(
                    "{error}\n\nWindows Installer log: {}",
                    install.log.display()
                ),
                MB_ICONERROR,
            );
        }
    }

    fn preflight() -> io::Result<Install> {
        let args: Vec<_> = std::env::args_os().skip(1).collect();
        let [pid, app, msi, sha256] = args.as_slice() else {
            return Err(io::Error::other("Invalid update helper arguments."));
        };
        let pid: u32 = pid
            .to_str()
            .and_then(|arg| arg.parse().ok())
            .ok_or_else(|| io::Error::other("Invalid Atlas+ process ID."))?;
        let app = PathBuf::from(app);
        let msi = PathBuf::from(msi);
        if !app.is_absolute()
            || !msi.is_absolute()
            || msi
                .extension()
                .is_none_or(|ext| !ext.eq_ignore_ascii_case("msi"))
        {
            return Err(io::Error::other(
                "Invalid Atlas+ executable or update package path.",
            ));
        }
        let directory = msi
            .parent()
            .ok_or_else(|| io::Error::other("MSI has no directory."))?;

        // The parent is still waiting for READY, so we can acquire its real process
        // handle here. The handle remains valid even after the PID can be reused.
        let handle = unsafe { OpenProcess(SYNCHRONIZE, 0, pid) };
        if handle.is_null() {
            return Err(io::Error::other(format!(
                "Could not open Atlas+ process: {}",
                io::Error::last_os_error()
            )));
        }
        let parent = unsafe { OwnedHandle::from_raw_handle(handle) };

        let lock = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(directory.join("install.lock"))?;
        lock.try_lock()
            .map_err(|error| io::Error::other(format!("Could not lock the updater: {error}")))?;

        // Deny writes and deletes while Windows Installer reads the verified package.
        let mut verified = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(&msi)?;
        let mut hasher = Sha256::new();
        io::copy(&mut verified, &mut hasher)?;
        if sha256 != format!("{:x}", hasher.finalize()).as_str() {
            return Err(io::Error::other("Staged MSI failed SHA-256 verification."));
        }

        let log = directory.join("msi-install.log");
        Ok(Install {
            parent,
            app,
            msi,
            log,
            _lock: lock,
            _verified_msi: verified,
        })
    }

    fn apply(install: &Install) -> io::Result<()> {
        // Wait on the process object, which is signalled only once the process exits.
        match unsafe { WaitForSingleObject(install.parent.as_raw_handle(), 30_000) } {
            WAIT_OBJECT_0 => {}
            WAIT_TIMEOUT => {
                return Err(io::Error::other(
                    "Atlas+ did not exit. Close it and try updating again.",
                ));
            }
            _ => return Err(io::Error::last_os_error()),
        }

        let msiexec = system_directory()?.join("msiexec.exe");
        match install_msi(&msiexec, &install.msi, &install.log)?.code() {
            Some(0) => {
                Command::new(&install.app).spawn().map_err(|error| {
                    io::Error::other(format!(
                        "Atlas+ was updated but could not be reopened: {error}"
                    ))
                })?;
            }
            Some(1641) => {}
            Some(3010) => show_message(
                "Restart Windows to complete the Atlas+ update.",
                MB_ICONINFORMATION,
            ),
            code => {
                return Err(io::Error::other(format!(
                    "Windows Installer failed (exit code {}).",
                    code.unwrap_or(-1)
                )));
            }
        }
        Ok(())
    }

    fn install_msi(program: &Path, msi: &Path, log: &Path) -> io::Result<ExitStatus> {
        Command::new(program)
            .arg("/i")
            .arg(msi)
            .args(["/qn", "/norestart", "/L*v"])
            .arg(log)
            .status()
    }

    fn system_directory() -> io::Result<PathBuf> {
        let mut buffer = vec![0u16; 32_768];
        // GetSystemDirectoryW returns the UTF-16 length excluding the terminator on success.
        let length =
            unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
        if length == 0 {
            return Err(io::Error::last_os_error());
        }
        if length >= buffer.len() {
            return Err(io::Error::other(
                "Windows system directory exceeds the supported path length.",
            ));
        }
        Ok(PathBuf::from(OsString::from_wide(&buffer[..length])))
    }

    fn show_message(message: &str, icon: u32) {
        let title: Vec<_> = "Atlas+ Update".encode_utf16().chain([0]).collect();
        let message: Vec<_> = message
            .encode_utf16()
            .map(|unit| if unit == 0 { 32 } else { unit })
            .chain([0])
            .collect();
        // The strings remain alive through this synchronous, ownerless dialog.
        unsafe { MessageBoxW(null_mut(), message.as_ptr(), title.as_ptr(), MB_OK | icon) };
    }
}
