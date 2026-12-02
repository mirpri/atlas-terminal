#![allow(unsafe_op_in_unsafe_fn)]
#![allow(dead_code)]
//! Windows 11 rounded corners, acrylic blur & full-bleed client area.
//! Subclasses the HWND to handle WM_NCCALCSIZE and WM_NCHITTEST with native DWM composition.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::{LazyLock, Mutex};
use windows_sys::Win32::UI::Shell::{
    NIM_DELETE, NIN_BALLOONHIDE, NIN_BALLOONTIMEOUT, NIN_BALLOONUSERCLICK,
    NOTIFYICONDATAW, Shell_NotifyIconW,
};

type Hwnd = *mut core::ffi::c_void;
type Lparam = isize;
type Lresult = isize;
type Wparam = usize;

const GWL_STYLE: i32 = -16;
const GWLP_WNDPROC: i32 = -4;
const WS_POPUP: i32 = 0x8000_0000_u32 as i32;
const WS_CAPTION: i32 = 0x00C0_0000;
const WS_THICKFRAME: i32 = 0x0004_0000;
const WS_MINIMIZEBOX: i32 = 0x0002_0000;
const WS_MAXIMIZEBOX: i32 = 0x0001_0000;
const WS_MAXIMIZE: i32 = 0x0100_0000;
const WS_SYSMENU: i32 = 0x0008_0000;
// SetWindowPos flags.
const SWP_NOSIZE: u32 = 0x0001;
const SWP_NOMOVE: u32 = 0x0002;
const SWP_NOZORDER: u32 = 0x0004;
const SWP_NOACTIVATE: u32 = 0x0010;
const SWP_FRAMECHANGED: u32 = 0x0020;
const SWP_NOOWNERZORDER: u32 = 0x0200;
// Window messages, hit-test codes and metrics.
const WM_SIZE: u32 = 0x0005;
const WM_SYSCOMMAND: u32 = 0x0112;
const SC_RESTORE: usize = 0xF120;
const SC_MINIMIZE: usize = 0xF020;
const SC_MAXIMIZE: usize = 0xF030;
const SC_CLOSE: usize = 0xF060;
const WM_GETMINMAXINFO: u32 = 0x0024;
const WM_SIZING: u32 = 0x0214;
const WM_ENTERSIZEMOVE: u32 = 0x0231;
const WM_EXITSIZEMOVE: u32 = 0x0232;
const WM_NCCALCSIZE: u32 = 0x0083;
const WM_NCHITTEST: u32 = 0x0084;
const WM_NCLBUTTONDOWN: u32 = 0x00A1;
const WM_NCLBUTTONDBLCLK: u32 = 0x00A3;
const WM_CLOSE: u32 = 0x0010;
/// Private message: apply the native backdrop on the window's UI thread.
const WM_APP_BACKDROP: u32 = 0x8000 + 1;
/// Private message: toggle borderless fullscreen on the window's UI thread
/// (outside GPUI's event-dispatch borrow).
const WM_APP_FULLSCREEN: u32 = 0x8000 + 2;
const WM_APP_INITIAL_GRID_SNAP: u32 = 0x8000 + 3;
const WM_APP_TRAY_NOTIFICATION: u32 = 0x8000 + 4;
const HTCLIENT: Lresult = 1;
const HTCAPTION: Lresult = 2;
// ShowWindow commands.
const SW_MAXIMIZE: i32 = 3;
const SW_MINIMIZE: i32 = 6;
const SW_RESTORE: i32 = 9;
const HTLEFT: Lresult = 10;
const HTRIGHT: Lresult = 11;
const HTTOP: Lresult = 12;
const HTTOPLEFT: Lresult = 13;
const HTTOPRIGHT: Lresult = 14;
const HTBOTTOM: Lresult = 15;
const HTBOTTOMLEFT: Lresult = 16;
const HTBOTTOMRIGHT: Lresult = 17;
const MONITOR_DEFAULTTONEAREST: u32 = 2;

const WM_SETICON: u32 = 0x0080;
const ICON_SMALL: usize = 0;
const ICON_BIG: usize = 1;
const IMAGE_ICON: u32 = 1;
const LR_SHARED: u32 = 0x8000;
const LR_DEFAULTSIZE: u32 = 0x0040;

// DWM window attributes and policies.
const DWMWA_NCRENDERING_POLICY: u32 = 2;
const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
/// Border colour attribute (Windows 11 22000+). DWMWA_COLOR_DEFAULT restores
/// the clean system hairline border so acrylic does not bleed or blur at the corners.
const DWMWA_BORDER_COLOR: u32 = 34;
const DWMWA_COLOR_DEFAULT: u32 = 0xFFFF_FFFF;
const DWMWA_COLOR_NONE: u32 = 0xFFFF_FFFE;
// Windows 11 22H2+ system backdrop (the supported replacement for the
// undocumented accent acrylic on build 22621 and newer).
const DWMWA_SYSTEMBACKDROP_TYPE: u32 = 38;
const DWMSBT_NONE: i32 = 1;
const DWMSBT_TRANSIENTWINDOW: i32 = 3;
const DWMNCRP_ENABLED: i32 = 2;
const DWMWCP_DEFAULT: i32 = 0;
const DWMWCP_DONOTROUND: i32 = 1;
const DWMWCP_ROUND: i32 = 2;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Point {
    x: i32,
    y: i32,
}

/// Filled by the system for `WM_GETMINMAXINFO`; `ptMaxPosition` is relative
/// to the monitor origin and `ptMaxSize` is the maximized window size.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct MinMaxInfo {
    pt_reserved: Point,
    pt_max_size: Point,
    pt_max_position: Point,
    pt_min_track_size: Point,
    pt_max_track_size: Point,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct MonitorInfo {
    cb_size: u32,
    rc_monitor: Rect,
    rc_work: Rect,
    dw_flags: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct WindowPlacement {
    length: u32,
    flags: u32,
    show_cmd: u32,
    pt_min_position: Point,
    pt_max_position: Point,
    rc_normal_position: Rect,
}

#[derive(Clone, Copy)]
struct FullscreenSavedState {
    style: i32,
    placement: WindowPlacement,
}

static IS_FULLSCREEN: AtomicBool = AtomicBool::new(false);
static FULLSCREEN_STATE: std::sync::Mutex<Option<FullscreenSavedState>> =
    std::sync::Mutex::new(None);

/// gpui's original window procedure, called for every message we do not
/// replace ourselves.
static ORIGINAL_WNDPROC: AtomicIsize = AtomicIsize::new(0);

/// Top-level window handle, published once `apply` finds it.
static MAIN_HWND: AtomicIsize = AtomicIsize::new(0);
static NOTIFICATION_TABS: Mutex<BTreeMap<u32, u64>> = Mutex::new(BTreeMap::new());
static NOTIFICATION_CLICKS: LazyLock<(smol::channel::Sender<u64>, smol::channel::Receiver<u64>)> =
    LazyLock::new(smol::channel::unbounded);
static INITIAL_OPACITY: AtomicU32 = AtomicU32::new(f32::to_bits(1.0));
/// Whether the app theme is dark; picks the acrylic frost tint colour.
static DARK_MODE: AtomicBool = AtomicBool::new(true);
/// Last observed maximize state, so the backdrop is reasserted only on
/// restore <-> maximize transitions rather than on every WM_SIZE.
static LAST_ZOOMED: AtomicBool = AtomicBool::new(false);
/// Last observed monitor handle to reassert backdrop across multi-monitor shifts.
static LAST_MONITOR: AtomicIsize = AtomicIsize::new(0);

/// Titlebar drag bands reported by the view on every paint, in logical
/// client pixels: 4 slots of two f32 bit patterns (top-left, bottom-right).
/// The bands are disjoint — the titlebar is split by its centred search
/// pill, so each side reports its own rect.
const CAPTION_SLOTS: usize = 4;
static CAPTION_RECTS: [AtomicU32; CAPTION_SLOTS * 4] =
    [const { AtomicU32::new(0) }; CAPTION_SLOTS * 4];

#[link(name = "user32")]
unsafe extern "system" {
    fn EnumWindows(cb: unsafe extern "system" fn(Hwnd, Lparam) -> i32, lparam: Lparam) -> i32;
    fn GetWindowThreadProcessId(hwnd: Hwnd, pid: *mut u32) -> u32;
    fn IsWindowVisible(hwnd: Hwnd) -> i32;
    fn GetWindow(hwnd: Hwnd, cmd: u32) -> Hwnd;
    fn GetWindowLongW(hwnd: Hwnd, index: i32) -> i32;
    fn SetWindowLongW(hwnd: Hwnd, index: i32, value: i32) -> i32;
    fn GetWindowLongPtrW(hwnd: Hwnd, index: i32) -> isize;
    fn SetWindowLongPtrW(hwnd: Hwnd, index: i32, value: isize) -> isize;
    fn CallWindowProcW(
        prev: isize,
        hwnd: Hwnd,
        msg: u32,
        wparam: Wparam,
        lparam: Lparam,
    ) -> Lresult;
    fn DefWindowProcW(hwnd: Hwnd, msg: u32, wparam: Wparam, lparam: Lparam) -> Lresult;
    fn SendMessageW(hwnd: Hwnd, msg: u32, wparam: Wparam, lparam: Lparam) -> Lresult;
    fn LoadImageW(
        hinst: Hwnd,
        name: *const u16,
        type_: u32,
        cx: i32,
        cy: i32,
        fu_load: u32,
    ) -> Hwnd;
    fn SetWindowPos(
        hwnd: Hwnd,
        insert_after: Hwnd,
        x: i32,
        y: i32,
        cx: i32,
        cy: i32,
        flags: u32,
    ) -> i32;
    fn GetWindowRect(hwnd: Hwnd, rect: *mut Rect) -> i32;
    fn GetClientRect(hwnd: Hwnd, rect: *mut Rect) -> i32;
    fn GetWindowPlacement(hwnd: Hwnd, lpwndpl: *mut WindowPlacement) -> i32;
    fn SetWindowPlacement(hwnd: Hwnd, lpwndpl: *const WindowPlacement) -> i32;
    fn IsZoomed(hwnd: Hwnd) -> i32;
    fn GetDpiForWindow(hwnd: Hwnd) -> u32;
    fn MonitorFromWindow(hwnd: Hwnd, flags: u32) -> Hwnd;
    fn MonitorFromRect(rect: *const Rect, flags: u32) -> Hwnd;
    fn GetMonitorInfoW(hwnd: Hwnd, info: *mut MonitorInfo) -> i32;
    fn ShowWindowAsync(hwnd: Hwnd, cmd: i32) -> i32;
    fn PostMessageW(hwnd: Hwnd, msg: u32, wparam: Wparam, lparam: Lparam) -> i32;
    fn SetWindowTextW(hwnd: Hwnd, lp_string: *const u16) -> i32;
    fn GetForegroundWindow() -> Hwnd;
    fn GetSystemMetrics(n_index: i32) -> i32;
    fn GetAsyncKeyState(v_key: i32) -> i16;
}

const SM_CXFRAME: i32 = 32;
const SM_CYFRAME: i32 = 33;
const SM_CXPADDEDBORDER: i32 = 92;

#[repr(C)]
struct NcCalcSizeParams {
    rgrc: [Rect; 3],
    lppos: *mut core::ffi::c_void,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetModuleHandleW(lp_module_name: *const u16) -> Hwnd;
    fn GetProcAddress(hmodule: Hwnd, proc_name: *const u8) -> *const ();
}

#[link(name = "dwmapi")]
unsafe extern "system" {
    fn DwmSetWindowAttribute(
        hwnd: Hwnd,
        attr: u32,
        value: *const core::ffi::c_void,
        size: u32,
    ) -> i32;
}

#[repr(C)]
struct AccentPolicy {
    accent_state: u32,
    accent_flags: u32,
    gradient_color: u32,
    animation_id: u32,
}

#[repr(C)]
struct WindowCompositionAttributeData {
    attribute: u32,
    data: *mut core::ffi::c_void,
    size_of_data: usize,
}

const WCA_ACCENT_POLICY: u32 = 19;
const ACCENT_DISABLED: u32 = 0;
const ACCENT_ENABLE_TRANSPARENTGRADIENT: u32 = 2;
const ACCENT_ENABLE_BLURBEHIND: u32 = 3;
const ACCENT_ENABLE_ACRYLICBLURBEHIND: u32 = 4;

unsafe fn apply_composition_accent(hwnd: Hwnd, enabled: bool) -> i32 {
    unsafe {
        let name: Vec<u16> = "user32.dll\0".encode_utf16().collect();
        let user32 = GetModuleHandleW(name.as_ptr());
        if user32.is_null() {
            return 0;
        }
        let p_fn = GetProcAddress(user32, b"SetWindowCompositionAttribute\0".as_ptr());
        if p_fn.is_null() {
            return 0;
        }
        type SetWindowCompositionAttributeFn =
            unsafe extern "system" fn(Hwnd, *mut WindowCompositionAttributeData) -> i32;
        let set_composition: SetWindowCompositionAttributeFn = core::mem::transmute(p_fn);

        let mut policy = if enabled {
            let op = f32::from_bits(INITIAL_OPACITY.load(Ordering::Relaxed));
            if op <= 0.005 {
                // 0% Opacity: Pure transparent glass without acrylic blur or noise
                AccentPolicy {
                    accent_state: ACCENT_ENABLE_TRANSPARENTGRADIENT,
                    accent_flags: 2,
                    gradient_color: 0,
                    animation_id: 0,
                }
            } else {
                // Neutral Fluent Acrylic blur behind (blended with GPUI theme surface).
                // Applies identically across windowed, maximized, and fullscreen states,
                // strictly adhering to the user's opacity and blur settings.
                AccentPolicy {
                    accent_state: ACCENT_ENABLE_ACRYLICBLURBEHIND,
                    accent_flags: 0,
                    gradient_color: 0x01000000,
                    animation_id: 0,
                }
            }
        } else {
            AccentPolicy {
                accent_state: ACCENT_DISABLED,
                accent_flags: 0,
                gradient_color: 0,
                animation_id: 0,
            }
        };

        let mut data = WindowCompositionAttributeData {
            attribute: WCA_ACCENT_POLICY,
            data: &mut policy as *mut AccentPolicy as *mut core::ffi::c_void,
            size_of_data: core::mem::size_of::<AccentPolicy>(),
        };

        let tint = policy.gradient_color;
        let res = set_composition(hwnd, &mut data);
        crate::log_line(&format!(
            "composition accent: enabled={enabled}, res={res}, tint={tint:#010x}"
        ));
        res
    }
}

/// Switch the native desktop backdrop on or off.
///
/// Prefer GPUI's native acrylic accent. On Windows,
/// `WindowBackgroundAppearance::Blurred` is exactly
/// `SetWindowCompositionAttribute` with `ACCENT_ENABLE_ACRYLICBLURBEHIND`
/// and a nearly transparent black tint. That thin tint keeps the wallpaper
/// and the windows behind visible, whereas the DWM system backdrop's fixed
/// gray acrylic tint washes them out into a flat gray sheet. While
/// maximized the tint is raised to a theme-matched veil: DWM's blur radius
/// is fixed, so a full-screen window otherwise reads as less frosted than a
/// small one.
///
/// The Windows 11 `DWMSBT_TRANSIENTWINDOW` system backdrop is only the
/// fallback if the accent API is unavailable. `DwmExtendFrameIntoClientArea`
/// is deliberately never called: with DirectComposition it turns the client
/// area into an opaque surface.
fn apply_backdrop(hwnd: Hwnd, translucent: bool) {
    unsafe {
        // Clear any previous system backdrop before changing the accent;
        // otherwise DWM paints its own tint on top of the acrylic.
        let none = DWMSBT_NONE;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            &none as *const i32 as *const core::ffi::c_void,
            core::mem::size_of::<i32>() as u32,
        );

        if !translucent {
            let _ = apply_composition_accent(hwnd, false);
            return;
        }

        let accent_res = apply_composition_accent(hwnd, true);
        if accent_res != 0 {
            crate::log_line("backdrop: acrylic accent active (GPUI native)");
            return;
        }

        // The accent API is missing (or refused the policy): fall back to
        // the supported Win11 system backdrop. It has a stronger tint, but
        // it still blurs the desktop.
        let acrylic = DWMSBT_TRANSIENTWINDOW;
        let hr = DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            &acrylic as *const i32 as *const core::ffi::c_void,
            core::mem::size_of::<i32>() as u32,
        );
        if hr == 0 {
            crate::log_line("backdrop: DWMSBT_TRANSIENTWINDOW fallback active");
        } else {
            crate::log_line(&format!(
                "backdrop: accent unavailable (res={accent_res}), system backdrop failed (hr={hr:#010x})"
            ));
        }
    }
}

/// Resize-border hit test for the frameless window (physical screen
/// coords). `None` means the point is not on a resize edge.
/// Scaled by window DPI so fractional scaling (1.15x, 1.25x, 1.5x) preserves
/// comfortable mouse grab targets.
fn resize_hit_test(hwnd: Hwnd, x: i32, y: i32) -> Option<Lresult> {
    let mut rect = Rect::default();
    // Safety: `hwnd` is alive for the duration of the call.
    if unsafe { GetWindowRect(hwnd, &mut rect) } == 0 {
        return None;
    }
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    let scale = if dpi == 0 { 1.0 } else { (dpi as f32 / 96.0).max(1.0) };
    let border = (8.0 * scale).round() as i32;
    let corner = (16.0 * scale).round() as i32;

    let left = x - rect.left;
    let right = rect.right - x;
    let top = y - rect.top;
    let bottom = rect.bottom - y;
    if left < 0 || top < 0 || right < 0 || bottom < 0 {
        return None;
    }
    Some(if top < border {
        if left < corner {
            HTTOPLEFT
        } else if right < corner {
            HTTOPRIGHT
        } else {
            HTTOP
        }
    } else if bottom < border {
        if left < corner {
            HTBOTTOMLEFT
        } else if right < corner {
            HTBOTTOMRIGHT
        } else {
            HTBOTTOM
        }
    } else if left < border {
        HTLEFT
    } else if right < border {
        HTRIGHT
    } else {
        return None;
    })
}

/// The view reports its titlebar drag bands here on every paint (logical
/// client pixels); `slot` selects one of `CAPTION_SLOTS` disjoint rects.
/// A degenerate rect (zero size) marks the slot as unused.
pub fn set_caption_rect(slot: usize, x: f32, y: f32, w: f32, h: f32) {
    if slot >= CAPTION_SLOTS {
        return;
    }
    let base = slot * 4;
    CAPTION_RECTS[base].store(x.to_bits(), Ordering::Relaxed);
    CAPTION_RECTS[base + 1].store(y.to_bits(), Ordering::Relaxed);
    CAPTION_RECTS[base + 2].store((x + w).to_bits(), Ordering::Relaxed);
    CAPTION_RECTS[base + 3].store((y + h).to_bits(), Ordering::Relaxed);
}

// Terminal paint supplies logical cell sizes and the space taken up by chrome.
static SNAP_ENABLED: AtomicBool = AtomicBool::new(false);
static FRAME_READY: AtomicBool = AtomicBool::new(false);
static INITIAL_SNAP_REQUESTED: AtomicBool = AtomicBool::new(false);
static SNAP_METRICS: [AtomicU32; 4] = [const { AtomicU32::new(0) }; 4];

fn min_window_track_size(scale: f32) -> (i32, i32) {
    let scale = scale.max(1.0);
    (
        (crate::MIN_WINDOW_WIDTH * scale).round() as i32,
        (crate::MIN_WINDOW_HEIGHT * scale).round() as i32,
    )
}

/// Enable snapping only while a single terminal pane fills the window.
pub fn set_grid_snap_enabled(enabled: bool) {
    SNAP_ENABLED.store(enabled, Ordering::Relaxed);
}

/// `fixed_w`/`fixed_h`: window size minus the character grid, in logical px.
pub fn set_grid_snap(cell_w: f32, cell_h: f32, fixed_w: f32, fixed_h: f32) {
    for (metric, value) in SNAP_METRICS.iter().zip([cell_w, cell_h, fixed_w, fixed_h]) {
        metric.store(value.to_bits(), Ordering::Relaxed);
    }
    if SNAP_ENABLED.load(Ordering::Relaxed) {
        request_initial_grid_snap();
    }
}

fn request_initial_grid_snap() {
    if !FRAME_READY.load(Ordering::Acquire) {
        return;
    }
    let hwnd = MAIN_HWND.load(Ordering::SeqCst) as Hwnd;
    if hwnd.is_null() || INITIAL_SNAP_REQUESTED.swap(true, Ordering::AcqRel) {
        return;
    }
    // Resize after the current paint, once the native frame covers the client area.
    if unsafe { PostMessageW(hwnd, WM_APP_INITIAL_GRID_SNAP, 0, 0) } == 0 {
        INITIAL_SNAP_REQUESTED.store(false, Ordering::Release);
    }
}

fn snap_extent(size: i32, cell: f64, fixed: f64, minimum: i32) -> i32 {
    let cells = (f64::from(size) - fixed) / cell;
    // An extent rounded up to a physical pixel must still satisfy the minimum.
    let min_cells = (((f64::from(minimum) - 1.0 - fixed) / cell).floor() + 1.0).max(1.0);
    let extent = |count: f64| (fixed + count.max(min_cells) * cell).ceil() as i32;
    let lower = extent(cells.floor());
    let upper = extent(cells.ceil());
    if size.abs_diff(lower) < size.abs_diff(upper) { lower } else { upper }
}

#[cfg(test)]
mod grid_snap_tests {
    use super::snap_extent;

    #[test]
    fn snaps_to_nearest_grid_with_window_chrome() {
        assert_eq!(snap_extent(801, 8.0, 52.0, 200), 804);
        assert_eq!(snap_extent(798, 8.0, 52.0, 200), 796);
        assert_eq!(snap_extent(653, 20.0, 40.0, 200), 660);
    }

    #[test]
    fn minimum_window_size_stays_on_grid() {
        assert_eq!(snap_extent(200, 12.0, 38.0, 200), 206);
        assert_eq!(snap_extent(200, 8.7, 0.0, 200), 201);
    }

    #[test]
    fn fractional_physical_pixels_fit_full_cells() {
        let snapped = snap_extent(206, 16.7, 13.7, 190);
        assert_eq!(snapped, 198);
        assert_eq!(snap_extent(snapped, 16.7, 13.7, 190), snapped);
        assert_eq!(((f64::from(snapped) - 13.7) / 16.7).floor(), 11.0);
    }
}

fn snapped_window_size(hwnd: Hwnd, width: i32, height: i32) -> Option<(i32, i32)> {
    if !SNAP_ENABLED.load(Ordering::Relaxed) || is_fullscreen() || unsafe { IsZoomed(hwnd) } != 0 {
        return None;
    }
    let [cw, ch, fw, fh] = SNAP_METRICS.each_ref().map(|metric| {
        f64::from(f32::from_bits(metric.load(Ordering::Relaxed)))
    });
    if cw < 1.0 || ch < 1.0 || ![cw, ch, fw, fh].iter().all(|value| value.is_finite()) {
        return None;
    }
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    let scale = if dpi == 0 { 1.0 } else { f64::from(dpi) / 96.0 };
    let (min_w, min_h) = min_window_track_size(scale as f32);
    Some((
        snap_extent(width, cw * scale, fw * scale, min_w),
        snap_extent(height, ch * scale, fh * scale, min_h),
    ))
}

fn snap_initial_window(hwnd: Hwnd) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::IsIconic;

    if MOVE_RESIZE_ACTIVE.load(Ordering::Relaxed) || unsafe { IsIconic(hwnd) } != 0 {
        return true;
    }
    let mut rect = Rect::default();
    if unsafe { GetWindowRect(hwnd, &mut rect) } == 0 {
        return false;
    }
    let (width, height) = (rect.right - rect.left, rect.bottom - rect.top);
    let Some((new_w, new_h)) = snapped_window_size(hwnd, width, height) else {
        return is_fullscreen() || unsafe { IsZoomed(hwnd) } != 0;
    };
    if (new_w, new_h) == (width, height) {
        return true;
    }
    let resized = unsafe {
        SetWindowPos(
            hwnd,
            core::ptr::null_mut(),
            0, 0, new_w, new_h,
            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
        )
    } != 0;
    if resized {
        crate::log_line(&format!("grid snap: startup {width}x{height} -> {new_w}x{new_h}"));
    }
    resized
}

/// Adjust a proposed WM_SIZING rect so the terminal grid fits whole cells.
fn snap_sizing_rect(hwnd: Hwnd, edge: usize, rect: &mut Rect) {
    let Some((new_w, new_h)) =
        snapped_window_size(hwnd, rect.right - rect.left, rect.bottom - rect.top)
    else {
        return;
    };
    // Edges: 1 left, 2 right, 3 top, 4 top-left, 5 top-right, 6 bottom,
    // 7 bottom-left, 8 bottom-right. Keep the opposite edge fixed.
    if matches!(edge, 1 | 4 | 7) {
        rect.left = rect.right - new_w;
    } else if matches!(edge, 2 | 5 | 8) {
        rect.right = rect.left + new_w;
    }
    if matches!(edge, 3 | 4 | 5) {
        rect.top = rect.bottom - new_h;
    } else if matches!(edge, 6 | 7 | 8) {
        rect.bottom = rect.top + new_h;
    }
}

static IS_BORDERLESS: AtomicBool = AtomicBool::new(false);
static MOVE_RESIZE_ACTIVE: AtomicBool = AtomicBool::new(false);
static MOVE_RESIZE_COMPLETED: AtomicU32 = AtomicU32::new(0);

pub(crate) fn window_move_resize() -> super::WindowMoveResize {
    super::WindowMoveResize {
        active: MOVE_RESIZE_ACTIVE.load(Ordering::Relaxed),
        completed: MOVE_RESIZE_COMPLETED.load(Ordering::Relaxed),
    }
}

pub(crate) fn pointer_over_window() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetCursorPos, WindowFromPoint};

    let hwnd = MAIN_HWND.load(Ordering::Relaxed) as Hwnd;
    if hwnd.is_null() {
        return false;
    }
    let mut position = Default::default();
    // Safety: `position` is writable and WindowFromPoint uses screen coordinates.
    unsafe { GetCursorPos(&mut position) != 0 && WindowFromPoint(position) == hwnd }
}

/// Clear drag bands before the current frame reports its visible caption spacers.
pub fn begin_window_frame(borderless: bool) {
    IS_BORDERLESS.store(borderless, Ordering::Relaxed);
    for rect in &CAPTION_RECTS {
        rect.store(0, Ordering::Relaxed);
    }
}

/// True when a physical client point lies inside one of the reported drag
/// bands.
fn caption_hit(hwnd: Hwnd, client_x: f32, client_y: f32) -> bool {
    // Safety: `hwnd` is a live top-level window.
    let scale = unsafe { GetDpiForWindow(hwnd) } as f32 / 96.0;
    for slot in 0..CAPTION_SLOTS {
        let base = slot * 4;
        let x0 = f32::from_bits(CAPTION_RECTS[base].load(Ordering::Relaxed));
        let y0 = f32::from_bits(CAPTION_RECTS[base + 1].load(Ordering::Relaxed));
        let x1 = f32::from_bits(CAPTION_RECTS[base + 2].load(Ordering::Relaxed));
        let y1 = f32::from_bits(CAPTION_RECTS[base + 3].load(Ordering::Relaxed));
        if x1 <= x0 || y1 <= y0 {
            continue;
        }
        if client_x >= x0 * scale
            && client_x < x1 * scale
            && client_y >= y0 * scale
            && client_y < y1 * scale
        {
            return true;
        }
    }
    false
}

/// Window controls from the titlebar buttons: 0 minimize, 1 toggle
/// maximize, 2 close. Dispatches native WM_SYSCOMMAND messages so Windows
/// DWM executes fluid window zoom animations and Explorer registers the
/// state for Win+M and Win+Shift+M.
pub fn window_button(index: usize) {
    let raw = MAIN_HWND.load(Ordering::SeqCst);
    if raw == 0 {
        return;
    }
    let hwnd = raw as Hwnd;
    // Safety: `hwnd` is the process's main window, checked non-null above.
    unsafe {
        match index {
            0 => {
                PostMessageW(hwnd, WM_SYSCOMMAND, SC_MINIMIZE, 0);
            }
            1 => {
                let cmd = if IsZoomed(hwnd) != 0 {
                    SC_RESTORE
                } else {
                    SC_MAXIMIZE
                };
                PostMessageW(hwnd, WM_SYSCOMMAND, cmd, 0);
            }
            _ => {
                PostMessageW(hwnd, WM_SYSCOMMAND, SC_CLOSE, 0);
            }
        }
    }
}

static LAST_WINDOW_TITLE: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// Set the native OS window title (shown in Taskbar thumbnail preview, Alt+Tab, and Task Manager).
pub fn set_window_title(title: &str) {
    let mut last = LAST_WINDOW_TITLE.lock().unwrap_or_else(|e| e.into_inner());
    let raw = MAIN_HWND.load(Ordering::Relaxed);
    if raw == 0 {
        *last = Some(title.to_string());
        return;
    }
    if last.as_deref() == Some(title) {
        return;
    }
    *last = Some(title.to_string());
    let mut wide: Vec<u16> = title.encode_utf16().collect();
    wide.push(0);
    unsafe {
        SetWindowTextW(raw as Hwnd, wide.as_ptr());
    }
}

/// Maximized state of the main window: the maximize caption button shows
/// the restore glyph while this is true.
pub fn is_zoomed() -> bool {
    let raw = MAIN_HWND.load(Ordering::SeqCst);
    if raw == 0 {
        return false;
    }
    // Safety: `hwnd` is the process's main window, stored once found.
    unsafe { IsZoomed(raw as Hwnd) != 0 }
}

/// Whether the main window is currently in borderless fullscreen mode.
pub fn is_fullscreen() -> bool {
    IS_FULLSCREEN.load(Ordering::Relaxed)
}

/// Toggle true borderless fullscreen covering the entire monitor (including taskbar),
/// saving and restoring the prior window style and placement (normal or maximized).
pub fn toggle_fullscreen() {
    let raw = MAIN_HWND.load(Ordering::SeqCst);
    if raw == 0 {
        return;
    }
    unsafe {
        PostMessageW(raw as Hwnd, WM_APP_FULLSCREEN, 0, 0);
    }
}

fn apply_toggle_fullscreen(hwnd: Hwnd) {
    let mut guard = FULLSCREEN_STATE
        .lock()
        .unwrap_or_else(|e| e.into_inner());

    if let Some(saved) = guard.take() {
        IS_FULLSCREEN.store(false, Ordering::SeqCst);
        unsafe {
            let corner_pref: i32 = DWMWCP_ROUND;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                &corner_pref as *const i32 as *const core::ffi::c_void,
                core::mem::size_of::<i32>() as u32,
            );
            let border: u32 = DWMWA_COLOR_DEFAULT;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_BORDER_COLOR,
                &border as *const u32 as *const core::ffi::c_void,
                core::mem::size_of::<u32>() as u32,
            );
            SetWindowLongW(hwnd, GWL_STYLE, saved.style);
            SetWindowPlacement(hwnd, &saved.placement);
            SetWindowPos(
                hwnd,
                core::ptr::null_mut(),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_FRAMECHANGED,
            );
        }
        let opacity = f32::from_bits(INITIAL_OPACITY.load(Ordering::SeqCst));
        if opacity < 0.999 {
            unsafe { PostMessageW(hwnd, WM_APP_BACKDROP, 0, 0) };
        }
        return;
    }

    unsafe {
        let style = GetWindowLongW(hwnd, GWL_STYLE);
        let mut placement = WindowPlacement {
            length: core::mem::size_of::<WindowPlacement>() as u32,
            ..Default::default()
        };
        if GetWindowPlacement(hwnd, &mut placement) == 0 {
            return;
        }
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        if monitor.is_null() {
            return;
        }
        let mut mi = MonitorInfo {
            cb_size: core::mem::size_of::<MonitorInfo>() as u32,
            rc_monitor: Rect::default(),
            rc_work: Rect::default(),
            dw_flags: 0,
        };
        if GetMonitorInfoW(monitor, &mut mi) == 0 {
            return;
        }

        *guard = Some(FullscreenSavedState { style, placement });
        IS_FULLSCREEN.store(true, Ordering::SeqCst);

        let fs_style = style
            & !(WS_CAPTION
                | WS_THICKFRAME
                | WS_MINIMIZEBOX
                | WS_MAXIMIZEBOX
                | WS_SYSMENU
                | WS_MAXIMIZE);
        SetWindowLongW(hwnd, GWL_STYLE, fs_style);
        let corner_pref: i32 = DWMWCP_DONOTROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corner_pref as *const i32 as *const core::ffi::c_void,
            core::mem::size_of::<i32>() as u32,
        );
        let border: u32 = DWMWA_COLOR_NONE;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            &border as *const u32 as *const core::ffi::c_void,
            core::mem::size_of::<u32>() as u32,
        );
        SetWindowPos(
            hwnd,
            core::ptr::null_mut(),
            mi.rc_monitor.left,
            mi.rc_monitor.top,
            mi.rc_monitor.right - mi.rc_monitor.left,
            mi.rc_monitor.bottom - mi.rc_monitor.top,
            SWP_NOOWNERZORDER | SWP_FRAMECHANGED,
        );
        let opacity = f32::from_bits(INITIAL_OPACITY.load(Ordering::SeqCst));
        if opacity < 0.999 {
            PostMessageW(hwnd, WM_APP_BACKDROP, 0, 0);
        }
    }
}

/// Whether the Atlas main window is currently the active foreground window.
pub fn is_active() -> bool {
    let raw = MAIN_HWND.load(Ordering::SeqCst);
    if raw == 0 {
        return false;
    }
    unsafe { GetForegroundWindow() == (raw as Hwnd) }
}

/// Update Windows 11 DWM immersive dark mode to match theme luminance.
pub fn set_dark_mode(dark: bool) {
    let previous = DARK_MODE.swap(dark, Ordering::SeqCst);
    let raw = MAIN_HWND.load(Ordering::SeqCst);
    if raw == 0 {
        return;
    }
    if previous != dark {
        // Repaint the accent so a light/dark switch does not leave the old tint behind.
        unsafe {
            PostMessageW(raw as Hwnd, WM_APP_BACKDROP, 0, 0);
        }
    }
    let hwnd = raw as Hwnd;
    let value: i32 = if dark { 1 } else { 0 };
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &value as *const i32 as *const core::ffi::c_void,
            core::mem::size_of::<i32>() as u32,
        );
    }
}

/// Update the native window backdrop to match the opacity slider.
///
/// Called from the view every frame; the atomic compare makes this a no-op
/// until the slider actually moves. The initial backdrop is queued by
/// `apply()` as `WM_APP_BACKDROP` and applied by `window_proc` on the UI
/// thread.
pub fn set_opacity(opacity: f32) {
    let bits = opacity.to_bits();
    if INITIAL_OPACITY.swap(bits, Ordering::SeqCst) == bits {
        return;
    }
    let raw = MAIN_HWND.load(Ordering::SeqCst);
    if raw != 0 {
        let hwnd = raw as Hwnd;
        apply_backdrop(hwnd, opacity < 0.999);
    }
}

/// Replacement window procedure: the client area covers the entire window
/// (so DWM can round the real content); WM_NCHITTEST serves the resize
/// borders and the view-reported drag band; presses on those non-client
/// codes bypass gpui and run DefWindowProc's native move/size loops (snap,
/// double-click maximize). Every other message goes to gpui's procedure.
///
/// # Safety
/// Installed with `SetWindowLongPtrW`; called by USER32 on the window
/// thread.
unsafe extern "system" fn window_proc(
    hwnd: Hwnd,
    msg: u32,
    wparam: Wparam,
    lparam: Lparam,
) -> Lresult {
    if msg == WM_ENTERSIZEMOVE {
        MOVE_RESIZE_ACTIVE.store(true, Ordering::Relaxed);
    } else if msg == WM_EXITSIZEMOVE {
        MOVE_RESIZE_ACTIVE.store(false, Ordering::Relaxed);
        MOVE_RESIZE_COMPLETED.fetch_add(1, Ordering::Relaxed);
    }

    match msg {
        WM_GETMINMAXINFO => {
            let prev = ORIGINAL_WNDPROC.load(Ordering::SeqCst);
            let result = if prev == 0 {
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            } else {
                unsafe { CallWindowProcW(prev, hwnd, msg, wparam, lparam) }
            };
            let info = lparam as *mut MinMaxInfo;
            if !info.is_null() {
                // Enforce minimum window tracking dimensions: prevents the window from being resized
                // so small that the top bar, tab drag zone, or caption controls get clipped/inaccessible.
                let dpi = unsafe { GetDpiForWindow(hwnd) };
                let (min_w, min_h) = min_window_track_size(dpi as f32 / 96.0);
                unsafe {
                    (*info).pt_min_track_size.x = (*info).pt_min_track_size.x.max(min_w);
                    (*info).pt_min_track_size.y = (*info).pt_min_track_size.y.max(min_h);
                }
            }
            result
        }
        WM_SIZING => {
            let rect = lparam as *mut Rect;
            if !rect.is_null() {
                snap_sizing_rect(hwnd, wparam as usize, unsafe { &mut *rect });
                return 1;
            }
            let prev = ORIGINAL_WNDPROC.load(Ordering::SeqCst);
            if prev == 0 {
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            } else {
                unsafe { CallWindowProcW(prev, hwnd, msg, wparam, lparam) }
            }
        }
        WM_NCCALCSIZE => {
            // Full client area coverage: 100% of window rect is client area so
            // DWM DirectComposition acrylic blur extends smoothly to every screen edge.
            // When maximized, pin client rect strictly to the monitor work area to eliminate
            // the 8px thickframe overhang that causes DWM sampling edge noise and clipped bands.
            // We resolve the monitor from the proposed window rect rather than MonitorFromWindow(hwnd):
            // during multi-monitor movement (Win+Shift+Left/Right), hwnd is still on the source display
            // while the proposed rect holds the target monitor coordinates.
            if !IS_FULLSCREEN.load(Ordering::Relaxed) && unsafe { IsZoomed(hwnd) } != 0 {
                let rect_ptr = if wparam != 0 {
                    let params = unsafe { &mut *(lparam as *mut NcCalcSizeParams) };
                    &mut params.rgrc[0] as *mut Rect
                } else {
                    lparam as *mut Rect
                };
                if !rect_ptr.is_null() {
                    let proposed = unsafe { *rect_ptr };
                    let monitor = unsafe { MonitorFromRect(&proposed, MONITOR_DEFAULTTONEAREST) };
                    if !monitor.is_null() {
                        let mut mi = MonitorInfo {
                            cb_size: core::mem::size_of::<MonitorInfo>() as u32,
                            rc_monitor: Rect::default(),
                            rc_work: Rect::default(),
                            dw_flags: 0,
                        };
                        if unsafe { GetMonitorInfoW(monitor, &mut mi) } != 0 {
                            unsafe {
                                *rect_ptr = mi.rc_work;
                            }
                        }
                    }
                }
            }
            0
        }
        WM_NCHITTEST => {
            if IS_FULLSCREEN.load(Ordering::Relaxed) {
                return HTCLIENT;
            }
            let x = (lparam as usize & 0xFFFF) as u16 as i16 as i32;
            let y = ((lparam as usize >> 16) & 0xFFFF) as u16 as i16 as i32;
            let mut rect = Rect::default();
            // Safety: `hwnd` is live for the duration of the call.
            if unsafe { GetWindowRect(hwnd, &mut rect) } != 0 {
                let zoomed = IsZoomed(hwnd) != 0;
                if !zoomed {
                    if let Some(hit) = resize_hit_test(hwnd, x, y) {
                        return hit;
                    }
                }
                let client_x = (x - rect.left) as f32;
                let client_y = (y - rect.top) as f32;

                // Alt+drag keeps a way to move the window while its top bar is hidden.
                if IS_BORDERLESS.load(Ordering::Relaxed) && !zoomed {
                    const VK_MENU: i32 = 0x12;
                    if unsafe { GetAsyncKeyState(VK_MENU) } < 0 {
                        return HTCAPTION;
                    }
                }

                if caption_hit(hwnd, client_x, client_y) {
                    return HTCAPTION;
                }
            }
            HTCLIENT
        }
        // Presses on the drag band or a resize border run USER32's native
        // move/size loop. Sending them straight to DefWindowProc (never
        // through gpui) keeps the two event paths from fighting and gets
        // Win11 snap and double-click-to-maximize for free.
        WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK => {
            let code = wparam as Lresult;
            if matches!(
                code,
                HTCAPTION
                    | HTLEFT
                    | HTRIGHT
                    | HTTOP
                    | HTTOPLEFT
                    | HTTOPRIGHT
                    | HTBOTTOM
                    | HTBOTTOMLEFT
                    | HTBOTTOMRIGHT
            ) {
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            } else {
                let prev = ORIGINAL_WNDPROC.load(Ordering::SeqCst);
                if prev == 0 {
                    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
                } else {
                    unsafe { CallWindowProcW(prev, hwnd, msg, wparam, lparam) }
                }
            }
        }
        WM_SIZE => {
            // A maximize/restore transition or multi-monitor hop can leave DWM with
            // a stale or dropped accent. Reassert it once per state or display change.
            let zoomed = IsZoomed(hwnd) != 0;
            let zoomed_changed = LAST_ZOOMED.swap(zoomed, Ordering::SeqCst) != zoomed;
            let cur_monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) } as isize;
            let monitor_changed = cur_monitor != 0 && LAST_MONITOR.swap(cur_monitor, Ordering::SeqCst) != cur_monitor;

            if zoomed_changed || monitor_changed {
                let opacity = f32::from_bits(INITIAL_OPACITY.load(Ordering::SeqCst));
                if opacity < 0.999 {
                    crate::log_line(&format!(
                        "backdrop: zoomed={zoomed} (changed={zoomed_changed}), monitor_changed={monitor_changed}, reasserting acrylic"
                    ));
                    if zoomed {
                        let mut wr = Rect::default();
                        let mut cr = Rect::default();
                        unsafe {
                            GetWindowRect(hwnd, &mut wr);
                            GetClientRect(hwnd, &mut cr);
                        }
                        crate::log_line(&format!(
                            "backdrop: maximized window {}x{} client {}x{}",
                            wr.right - wr.left,
                            wr.bottom - wr.top,
                            cr.right,
                            cr.bottom
                        ));
                    }
                    unsafe { PostMessageW(hwnd, WM_APP_BACKDROP, 0, 0) };
                }
            }
            let prev = ORIGINAL_WNDPROC.load(Ordering::SeqCst);
            if prev == 0 {
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            } else {
                unsafe { CallWindowProcW(prev, hwnd, msg, wparam, lparam) }
            }
        }
        WM_SYSCOMMAND => {
            // Forward minimize, maximize, and restore directly to DefWindowProc so
            // Windows DWM executes the full native fly-in/zoom animation and
            // Explorer tracks the minimized window for Win+Shift+M.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_APP_BACKDROP => {
            // USER32/DWM composition calls run here, on the window's UI
            // thread, rather than on the helper thread that subclasses it.
            let opacity = f32::from_bits(INITIAL_OPACITY.load(Ordering::SeqCst));
            apply_backdrop(hwnd, opacity < 0.999);
            0
        }
        WM_APP_FULLSCREEN => {
            apply_toggle_fullscreen(hwnd);
            0
        }
        WM_APP_INITIAL_GRID_SNAP => {
            if !snap_initial_window(hwnd) {
                INITIAL_SNAP_REQUESTED.store(false, Ordering::Release);
            }
            0
        }
        WM_APP_TRAY_NOTIFICATION => {
            let id = wparam as u32;
            if handle_tray_notification_event(id, lparam as u32) {
                let raw = hwnd as isize;
                smol::spawn(smol::unblock(move || remove_tray_notification(raw as Hwnd, id)))
                    .detach();
            }
            0
        }
        _ => {
            let prev = ORIGINAL_WNDPROC.load(Ordering::SeqCst);
            if prev == 0 {
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            } else {
                unsafe { CallWindowProcW(prev, hwnd, msg, wparam, lparam) }
            }
        }
    }
}

/// First visible, unowned top-level window belonging to this process.
fn find_main_window() -> Option<Hwnd> {
    struct Search {
        pid: u32,
        found: Hwnd,
    }

    unsafe extern "system" fn visit(hwnd: Hwnd, lparam: Lparam) -> i32 {
        // Safety: `lparam` is the `&mut Search` handed to `EnumWindows`.
        let search = unsafe { &mut *(lparam as *mut Search) };
        let mut pid = 0u32;
        // Safety: `hwnd` comes from the OS enumeration callback.
        unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        // GW_OWNER (4): skip owned popups such as tooltips and menus.
        if pid == search.pid
            && unsafe { GetWindow(hwnd, 4) }.is_null()
            && unsafe { IsWindowVisible(hwnd) } != 0
        {
            search.found = hwnd;
            return 0; // stop enumerating
        }
        1
    }

    let mut search = Search {
        pid: std::process::id(),
        found: std::ptr::null_mut(),
    };
    // Safety: `visit` reads exactly the `Search` we pass in.
    unsafe { EnumWindows(visit, &mut search as *mut Search as Lparam) };
    (!search.found.is_null()).then_some(search.found)
}

pub fn apply() {
    std::thread::spawn(|| {
        for _ in 0..40 {
            if let Some(hwnd) = find_main_window() {
                MAIN_HWND.store(hwnd as isize, Ordering::SeqCst);
                // Safety: `hwnd` is a live top-level window of this process.
                unsafe {
                    // 1. Subclass first so the frame change below runs
                    //    through our WM_NCCALCSIZE.
                    let original = GetWindowLongPtrW(hwnd, GWLP_WNDPROC);
                    ORIGINAL_WNDPROC.store(original, Ordering::SeqCst);
                    SetWindowLongPtrW(hwnd, GWLP_WNDPROC, window_proc as *const () as isize);

                    // 2. Windows 11 DWM rounded corners, animations, and compositor shadows require
                    //    standard desktop styles (WS_THICKFRAME, WS_CAPTION, WS_SYSMENU, WS_MINIMIZEBOX, WS_MAXIMIZEBOX).
                    //    Because our WM_NCCALCSIZE returns 0, the custom client chrome covers 100%
                    //    of the window so no native caption/border is drawn, while DWM preserves full
                    //    native minimize/maximize animations and Win+Shift+M restore capability.
                    let style = GetWindowLongW(hwnd, GWL_STYLE);
                    let styled = (style | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_MAXIMIZEBOX | WS_THICKFRAME) & !WS_POPUP;
                    SetWindowLongW(hwnd, GWL_STYLE, styled);

                    // 2b. Set initial native window title for taskbar preview, Alt+Tab, and Task Manager.
                    let initial_title = {
                        let last = LAST_WINDOW_TITLE.lock().unwrap_or_else(|e| e.into_inner());
                        last.clone().unwrap_or_else(|| "Atlas+".to_string())
                    };
                    let mut wide: Vec<u16> = initial_title.encode_utf16().collect();
                    wide.push(0);
                    SetWindowTextW(hwnd, wide.as_ptr());

                    // 3. Force the frame change: reruns WM_NCCALCSIZE
                    //    through the subclass and makes DWM re-evaluate the
                    //    window frame (rounding + shadow) for the new style.
                    //
                    //    Do NOT call DwmExtendFrameIntoClientArea here.
                    //    With DirectComposition + WS_EX_NOREDIRECTIONBITMAP
                    //    it turns the client area into an opaque DWM
                    //    "sheet of glass" surface, which is exactly the
                    //    solid black background we are fixing.
                    SetWindowPos(
                        hwnd,
                        std::ptr::null_mut(),
                        0,
                        0,
                        0,
                        0,
                        SWP_FRAMECHANGED
                            | SWP_NOMOVE
                            | SWP_NOSIZE
                            | SWP_NOZORDER
                            | SWP_NOACTIVATE,
                    );

                    // 3b. The client area just grew by the old non-client
                    //     ring; nudge the window size by one pixel so gpui
                    //     is guaranteed to see a WM_SIZE for it.
                    let mut window_rect = Rect::default();
                    if GetWindowRect(hwnd, &mut window_rect) != 0 {
                        let width = window_rect.right - window_rect.left;
                        let height = window_rect.bottom - window_rect.top;
                        SetWindowPos(
                            hwnd,
                            std::ptr::null_mut(),
                            0,
                            0,
                            width + 1,
                            height,
                            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                        SetWindowPos(
                            hwnd,
                            std::ptr::null_mut(),
                            0,
                            0,
                            width,
                            height,
                            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                    }

                    // 4. Ask DWM for enabled non-client rendering policy and rounded corners.
                    //    CRITICAL: DWMNCRP_ENABLED is 2 (1 is DWMNCRP_DISABLED!).
                    let nc_policy: i32 = DWMNCRP_ENABLED;
                    let _ = DwmSetWindowAttribute(
                        hwnd,
                        DWMWA_NCRENDERING_POLICY,
                        &nc_policy as *const i32 as *const core::ffi::c_void,
                        core::mem::size_of::<i32>() as u32,
                    );
                    let preference: i32 = DWMWCP_ROUND;
                    let hr = DwmSetWindowAttribute(
                        hwnd,
                        DWMWA_WINDOW_CORNER_PREFERENCE,
                        &preference as *const i32 as *const core::ffi::c_void,
                        core::mem::size_of::<i32>() as u32,
                    );
                    // Restore native Windows 11 border so Windows 11 Snap Layouts / tiling manager
                    // draws the native hairline/accent border around the window.
                    let border: u32 = DWMWA_COLOR_DEFAULT;
                    let _ = DwmSetWindowAttribute(
                        hwnd,
                        DWMWA_BORDER_COLOR,
                        &border as *const u32 as *const core::ffi::c_void,
                        core::mem::size_of::<u32>() as u32,
                    );

                    // 5. Set initial immersive dark mode (1 for dark default theme).
                    LAST_ZOOMED.store(IsZoomed(hwnd) != 0, Ordering::SeqCst);
                    let dark_mode: i32 = 1;
                    let _ = DwmSetWindowAttribute(
                        hwnd,
                        DWMWA_USE_IMMERSIVE_DARK_MODE,
                        &dark_mode as *const i32 as *const core::ffi::c_void,
                        core::mem::size_of::<i32>() as u32,
                    );

                    // 5b. Explicitly set window icon (big and small) from embedded resource #1
                    let hmodule = GetModuleHandleW(std::ptr::null());
                    let icon_res = 1usize as *const u16;
                    let hicon_big = LoadImageW(hmodule, icon_res, IMAGE_ICON, 0, 0, LR_DEFAULTSIZE | LR_SHARED);
                    let hicon_small = LoadImageW(hmodule, icon_res, IMAGE_ICON, 16, 16, LR_SHARED);
                    if !hicon_big.is_null() {
                        let _ = SendMessageW(hwnd, WM_SETICON, ICON_BIG, hicon_big as isize);
                    }
                    if !hicon_small.is_null() {
                        let _ = SendMessageW(hwnd, WM_SETICON, ICON_SMALL, hicon_small as isize);
                    }

                    // 5c. Apply the initial native backdrop on the window's
                    //     UI thread. `apply_backdrop` touches USER32
                    //     composition state, so posting lets the GPUI
                    //     message loop dispatch it with the correct thread
                    //     affinity.
                    if PostMessageW(hwnd, WM_APP_BACKDROP, 0, 0) == 0 {
                        crate::log_line("backdrop: PostMessageW(WM_APP_BACKDROP) failed");
                    }

                    // 6. Diagnostics: with the ring gone the client should
                    //    match the window size.
                    let mut client_rect = Rect::default();
                    GetClientRect(hwnd, &mut client_rect);
                    crate::log_line(&format!(
                        "dwm corners: style {style:#010x}->{styled:#010x}, \
                         client {}x{} / window {}x{}, round hr={hr:#010x}",
                        client_rect.right - client_rect.left,
                        client_rect.bottom - client_rect.top,
                        window_rect.right - window_rect.left,
                        window_rect.bottom - window_rect.top,
                    ));
                }
                FRAME_READY.store(true, Ordering::Release);
                request_initial_grid_snap();
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        crate::log_line("dwm corners: own window never appeared");
    });
}

/// Publish the shell's notification branding for installed and portable builds.
pub(crate) fn register_app_identity() {
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::System::Registry::{
        HKEY_CURRENT_USER, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey,
        RegCreateKeyExW, RegSetValueExW,
    };
    use windows_sys::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;

    // Keep the AUMID stable so Windows retains notification preferences and grouping.
    const APP_ID: &str = "Atlas.Terminal";
    let app_id: Vec<u16> = APP_ID.encode_utf16().chain([0]).collect();
    let status = unsafe { SetCurrentProcessExplicitAppUserModelID(app_id.as_ptr()) };
    if status < 0 {
        crate::log_line(&format!(
            "notification: setting the application ID failed ({status:#x})"
        ));
    }

    let subkey: Vec<u16> = format!(r"Software\Classes\AppUserModelId\{APP_ID}")
        .encode_utf16()
        .chain([0])
        .collect();
    let mut key = null_mut();
    let status = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            null(),
            &mut key,
            null_mut(),
        )
    };
    if status != 0 {
        crate::log_line(&format!(
            "notification: opening the application identity key failed ({status})"
        ));
        return;
    }

    let set_string = |name: &str, value: &std::ffi::OsStr| {
        let name_wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
        let value: Vec<u16> = value.encode_wide().chain([0]).collect();
        let status = unsafe {
            RegSetValueExW(
                key,
                name_wide.as_ptr(),
                0,
                REG_SZ,
                value.as_ptr().cast(),
                std::mem::size_of_val(value.as_slice()) as u32,
            )
        };
        if status != 0 {
            crate::log_line(&format!("notification: registering {name} failed ({status})"));
        }
    };
    set_string("DisplayName", std::ffi::OsStr::new("Atlas+"));
    match notification_icon_path() {
        Ok(icon) => set_string("IconUri", icon.as_os_str()),
        Err(error) => crate::log_line(&format!(
            "notification: saving the application icon failed ({error})"
        )),
    }
    unsafe { RegCloseKey(key) };
}

fn notification_icon_path() -> std::io::Result<std::path::PathBuf> {
    use std::io::Write;

    const ICON: &[u8] = include_bytes!("../../assets/app-icon.png");
    let data_dir = std::env::var_os("LOCALAPPDATA")
        .map(|path| std::path::PathBuf::from(path).join("Atlas+"))
        .unwrap_or_else(crate::user_data_dir);
    let directory = std::path::absolute(data_dir.join("notifications"))?;
    let icon = directory.join("app-icon.png");
    if std::fs::read(&icon).is_ok_and(|bytes| bytes == ICON) {
        return Ok(icon);
    }

    std::fs::create_dir_all(&directory)?;
    let mut temporary = tempfile::NamedTempFile::new_in(directory)?;
    temporary.write_all(ICON)?;
    temporary.persist(&icon)?;
    Ok(icon)
}

pub(crate) fn notification_clicks() -> smol::channel::Receiver<u64> {
    NOTIFICATION_CLICKS.1.clone()
}

fn handle_tray_notification_event(id: u32, event: u32) -> bool {
    if !matches!(event, NIN_BALLOONHIDE | NIN_BALLOONTIMEOUT | NIN_BALLOONUSERCLICK) {
        return false;
    }
    let Some(tab_id) = NOTIFICATION_TABS.lock().unwrap().remove(&id) else {
        return false;
    };
    if event == NIN_BALLOONUSERCLICK {
        let _ = NOTIFICATION_CLICKS.0.try_send(tab_id);
    }
    true
}

#[cfg(test)]
#[test]
fn notification_clicks_route_to_their_own_tabs() {
    NOTIFICATION_TABS.lock().unwrap().extend([(1, 42), (2, 17), (3, 42), (4, 99)]);
    let clicks = notification_clicks();

    assert!(handle_tray_notification_event(1, NIN_BALLOONTIMEOUT));
    assert!(handle_tray_notification_event(4, NIN_BALLOONHIDE));
    assert!(clicks.try_recv().is_err());

    assert!(handle_tray_notification_event(3, NIN_BALLOONUSERCLICK));
    assert!(handle_tray_notification_event(2, NIN_BALLOONUSERCLICK));
    assert_eq!(clicks.try_recv(), Ok(42));
    assert_eq!(clicks.try_recv(), Ok(17));

    assert!(!handle_tray_notification_event(2, NIN_BALLOONUSERCLICK));
    assert!(clicks.try_recv().is_err());
}

fn remove_tray_notification(hwnd: Hwnd, id: u32) {
    let notification = NOTIFYICONDATAW {
        cbSize: core::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: id,
        ..Default::default()
    };
    unsafe { Shell_NotifyIconW(NIM_DELETE, &notification); }
}

fn write_notification_text(buffer: &mut [u16], text: &str) {
    let capacity = buffer.len().saturating_sub(1);
    let mut remaining = &mut buffer[..capacity];
    for character in text.chars() {
        let len = character.len_utf16();
        if remaining.len() < len {
            break;
        }
        character.encode_utf16(&mut remaining[..len]);
        remaining = &mut remaining[len..];
    }
}

/// Send a native Windows notification through the notification area.
pub(crate) fn send_desktop_notification(title: &str, message: &str, tab_id: u64) {
    use windows_sys::Win32::UI::Shell::{
        NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_LARGE_ICON, NIIF_USER, NIM_ADD,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{IDI_APPLICATION, LoadIconW};

    static NEXT_NOTIFICATION_ID: AtomicU32 = AtomicU32::new(1);

    let raw = MAIN_HWND.load(Ordering::Relaxed);
    if raw == 0 {
        return;
    }
    let title = title.to_owned();
    let message = message.to_owned();

    std::thread::spawn(move || {
        let hwnd = raw as Hwnd;
        let id = NEXT_NOTIFICATION_ID.fetch_add(1, Ordering::Relaxed);
        let (tray_icon, balloon_icon) = unsafe {
            let module = GetModuleHandleW(core::ptr::null());
            let icon_resource = 1usize as *const u16;
            let small = LoadImageW(module, icon_resource, IMAGE_ICON, 16, 16, LR_SHARED);
            let large = LoadImageW(
                module, icon_resource, IMAGE_ICON, 0, 0, LR_DEFAULTSIZE | LR_SHARED,
            );
            let tray_icon = if small.is_null() {
                LoadIconW(core::ptr::null_mut(), IDI_APPLICATION)
            } else {
                small
            };
            let balloon_icon = if large.is_null() { tray_icon } else { large };
            (tray_icon, balloon_icon)
        };
        let mut notification = NOTIFYICONDATAW {
            cbSize: core::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: id,
            uFlags: NIF_ICON | NIF_TIP | NIF_MESSAGE | NIF_INFO,
            uCallbackMessage: WM_APP_TRAY_NOTIFICATION,
            hIcon: tray_icon,
            dwInfoFlags: NIIF_USER | NIIF_LARGE_ICON,
            hBalloonIcon: balloon_icon,
            ..Default::default()
        };
        write_notification_text(&mut notification.szTip, "Atlas+");
        write_notification_text(&mut notification.szInfoTitle, &title);
        write_notification_text(&mut notification.szInfo, &message);

        NOTIFICATION_TABS.lock().unwrap().insert(id, tab_id);
        if unsafe { Shell_NotifyIconW(NIM_ADD, &notification) } == 0 {
            NOTIFICATION_TABS.lock().unwrap().remove(&id);
            crate::log_line("notification: Shell_NotifyIconW rejected NIM_ADD");
            return;
        }
        crate::log_line("notification: Windows accepted the desktop notification");

        // The dismissal callback removes the icon normally. Clean up if Explorer
        // suppresses or queues the notification without sending a callback.
        smol::spawn(async move {
            smol::Timer::after(std::time::Duration::from_secs(60)).await;
            if NOTIFICATION_TABS.lock().unwrap().remove(&id).is_some() {
                smol::unblock(move || remove_tray_notification(raw as Hwnd, id)).await;
            }
        }).detach();
    });
}
