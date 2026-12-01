use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

use super::PreparedUpdate;

pub(super) fn launch_helper(prepared: &PreparedUpdate) -> io::Result<()> {
    let app = std::env::current_exe()?;
    let source = app.with_file_name("atlas-update.exe");
    let helper_bytes = fs::read(&source).map_err(|error| {
        io::Error::other(format!("Could not open the Atlas+ update helper: {error}"))
    })?;
    let directory = prepared.path.parent().expect("cached MSI has a parent");
    // Run outside the installation directory so MSI can replace all installed binaries.
    let helper = directory.join("atlas-update-runner.exe");
    // A quick retry can arrive while Windows still has the existing image mapped.
    if !fs::read(&helper).is_ok_and(|bytes| bytes == helper_bytes) {
        let mut temporary = tempfile::NamedTempFile::new_in(directory)?;
        temporary.write_all(&helper_bytes)?;
        if let Err(error) = temporary.persist(&helper) {
            // A simultaneous attempt may already have staged the same binary.
            if !fs::read(&helper).is_ok_and(|bytes| bytes == helper_bytes) {
                return Err(io::Error::other(format!(
                    "Could not stage the Atlas+ update helper: {}",
                    error.error
                )));
            }
        }
    }

    let mut child = Command::new(helper)
        .arg(std::process::id().to_string())
        .arg(&app)
        .arg(&prepared.path)
        .arg(&prepared.sha256)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|error| {
            io::Error::other(format!("Could not start the Atlas+ update helper: {error}"))
        })?;

    let stdout = child.stdout.take().expect("helper stdout is piped");
    let (sender, receiver) = mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let mut line = String::new();
        let result = BufReader::new(stdout).read_line(&mut line).map(|_| line);
        let _ = sender.send(result);
    });

    // Never quit at the click alone. The worker confirms it can wait on this
    // process and that it holds both the updater lock and the verified package.
    let error = match receiver.recv_timeout(Duration::from_secs(10)) {
        Ok(Ok(line)) if line.trim_end() == "READY" => return Ok(()),
        Ok(Ok(line)) if !line.trim().is_empty() => io::Error::other(line.trim().to_owned()),
        Ok(Err(error)) => error,
        Ok(Ok(_)) => io::Error::other("Atlas+ update helper exited before it was ready."),
        Err(_) => io::Error::other("Atlas+ update helper did not respond."),
    };
    let _ = child.kill();
    let _ = child.wait();
    Err(error)
}
