//! Route Windows GUI launches to the workspace that owns the live sessions.

use std::ffi::OsString;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::ptr::null;
use std::sync::LazyLock;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, HWND, WAIT_ABANDONED, WAIT_OBJECT_0};
use ::windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows_sys::Win32::System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, EnumWindows, GetPropW, GetWindowThreadProcessId, RemovePropW,
    SMTO_ABORTIFHUNG, SMTO_BLOCK, SendMessageTimeoutW, SetPropW, WM_COPYDATA,
};

use crate::WindowLaunch;

const LAUNCH_MESSAGE: usize = 0x41544c31;
const MAX_LAUNCH_BYTES: usize = 512 * 1024;
type LaunchChannel = (
    smol::channel::Sender<WindowLaunch>,
    smol::channel::Receiver<WindowLaunch>,
);
static LAUNCHES: LazyLock<LaunchChannel> = LazyLock::new(|| smol::channel::bounded(32));

#[derive(Serialize, Deserialize)]
struct LaunchMessage {
    directory: Option<Vec<u16>>,
    profile: Option<String>,
    file: Option<Vec<u16>>,
}

fn encode_path(path: Option<&Path>) -> Option<Vec<u16>> {
    path.map(|path| path.as_os_str().encode_wide().collect())
}

fn decode_path(path: Option<Vec<u16>>) -> Option<PathBuf> {
    path.map(|path| PathBuf::from(OsString::from_wide(&path)))
        .filter(|path| path.is_absolute())
}

fn launch_scope() -> Option<&'static str> {
    static SCOPE: LazyLock<Option<String>> = LazyLock::new(|| {
        let exe = std::env::current_exe().ok()?;
        let data = crate::user_data_dir();
        let mut hash = Sha256::new();
        // The data directory may not exist until after the first launch.
        for path in [
            exe.canonicalize().unwrap_or(exe),
            std::path::absolute(data).ok()?,
        ] {
            hash.update(path.to_string_lossy().to_lowercase().as_bytes());
            hash.update([0]);
        }
        Some(format!("Atlas.Terminal.Workspace.{:x}", hash.finalize()))
    });
    SCOPE.as_deref()
}

pub(crate) struct StartupLock(HANDLE);

impl Drop for StartupLock {
    fn drop(&mut self) {
        unsafe {
            ReleaseMutex(self.0);
            CloseHandle(self.0);
        }
    }
}

pub(crate) fn lock_startup() -> Option<StartupLock> {
    let name: Vec<_> = format!("Local\\{}", launch_scope()?)
        .encode_utf16()
        .chain([0])
        .collect();
    let handle = unsafe { CreateMutexW(null(), 0, name.as_ptr()) };
    if handle.is_null() {
        return None;
    }
    match unsafe { WaitForSingleObject(handle, 10_000) } {
        WAIT_OBJECT_0 | WAIT_ABANDONED => Some(StartupLock(handle)),
        _ => {
            unsafe {
                CloseHandle(handle);
            }
            None
        }
    }
}

fn launch_property() -> Option<&'static [u16]> {
    static PROPERTY: LazyLock<Option<Vec<u16>>> =
        LazyLock::new(|| Some(launch_scope()?.encode_utf16().chain([0]).collect()));
    PROPERTY.as_deref()
}

pub(super) fn set_window_receiver(hwnd: HWND, enabled: bool) {
    if let Some(property) = launch_property() {
        unsafe {
            if enabled {
                SetPropW(hwnd, property.as_ptr(), 1_usize as HANDLE);
            } else {
                RemovePropW(hwnd, property.as_ptr());
            }
        }
    }
}

pub(crate) fn forward_launch(request: &WindowLaunch) -> bool {
    let Some(property) = launch_property() else {
        return false;
    };
    let working_directory = if request.directory.is_none()
        && request.profile.is_none()
        && crate::config::load_app_settings()
            .start_directory
            .eq_ignore_ascii_case("current")
    {
        std::env::current_dir().ok()
    } else {
        None
    };
    let message = LaunchMessage {
        directory: encode_path(
            request
                .directory
                .as_deref()
                .or(working_directory.as_deref()),
        ),
        profile: request.profile.clone(),
        file: encode_path(request.file.as_deref()),
    };
    let Ok(payload) = serde_json::to_vec(&message) else {
        return false;
    };
    if payload.len() > MAX_LAUNCH_BYTES {
        return false;
    }

    struct SendLaunch<'a> {
        property: &'a [u16],
        data: COPYDATASTRUCT,
        accepted: bool,
    }
    unsafe extern "system" fn send(hwnd: HWND, context: isize) -> i32 {
        let request = unsafe { &mut *(context as *mut SendLaunch<'_>) };
        if unsafe { GetPropW(hwnd, request.property.as_ptr()) }.is_null() {
            return 1;
        }
        let mut pid = 0;
        unsafe {
            GetWindowThreadProcessId(hwnd, &mut pid);
        }
        if pid == 0 || pid == std::process::id() {
            return 1;
        }
        unsafe {
            AllowSetForegroundWindow(pid);
        }
        let mut acknowledged = 0;
        request.accepted = unsafe {
            SendMessageTimeoutW(
                hwnd,
                WM_COPYDATA,
                0,
                &request.data as *const _ as isize,
                SMTO_ABORTIFHUNG | SMTO_BLOCK,
                1_500,
                &mut acknowledged,
            )
        } != 0
            && acknowledged == LAUNCH_MESSAGE;
        i32::from(!request.accepted)
    }

    let mut launch = SendLaunch {
        property,
        data: COPYDATASTRUCT {
            dwData: LAUNCH_MESSAGE,
            cbData: payload.len() as u32,
            lpData: payload.as_ptr().cast_mut().cast(),
        },
        accepted: false,
    };
    unsafe {
        EnumWindows(Some(send), &mut launch as *mut _ as isize);
    }
    launch.accepted
}

/// The sender's memory remains valid only while the window handles WM_COPYDATA.
pub(super) unsafe fn accept_launch(data: isize) -> isize {
    let Some(data) = (unsafe { (data as *const COPYDATASTRUCT).as_ref() }) else {
        return 0;
    };
    let length = data.cbData as usize;
    if data.dwData != LAUNCH_MESSAGE
        || data.lpData.is_null()
        || length == 0
        || length > MAX_LAUNCH_BYTES
    {
        return 0;
    }
    let bytes = unsafe { std::slice::from_raw_parts(data.lpData.cast::<u8>(), length) };
    let Ok(message) = serde_json::from_slice::<LaunchMessage>(bytes) else {
        return 0;
    };
    let request = WindowLaunch {
        directory: decode_path(message.directory),
        profile: message.profile,
        file: decode_path(message.file),
    };
    if LAUNCHES.0.try_send(request).is_ok() {
        LAUNCH_MESSAGE as isize
    } else {
        0
    }
}

pub(crate) fn listen(cx: &mut gpui::App) {
    cx.spawn(async move |cx| {
        while let Ok(request) = LAUNCHES.1.recv().await {
            if cx
                .update(|cx| {
                    if let Err(error) = crate::open_terminal_window(request, false, cx) {
                        crate::log_line(&format!("forwarded window: {error:#}"));
                    } else {
                        cx.activate(true);
                    }
                })
                .is_err()
            {
                break;
            }
        }
    })
    .detach();
}
