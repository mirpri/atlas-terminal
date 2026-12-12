#![allow(unsafe_op_in_unsafe_fn)]
#![allow(dead_code)]
//! Windows rounded corners, acrylic blur and native resize borders.
//! Subclasses the HWND to handle WM_NCCALCSIZE and WM_NCHITTEST with native DWM composition.

use std::{cell::{Cell, RefCell}, collections::BTreeMap, rc::Rc};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::sync::atomic::{AtomicU32, Ordering};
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
const DWMWA_EXTENDED_FRAME_BOUNDS: u32 = 9;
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

const CAPTION_SLOTS: usize = 6;
const APP_USER_MODEL_ID: &str = "Atlas.Terminal";
const WM_APP_INIT_FRAME: u32 = 0x8000 + 5;
const WM_APP_PREVIEW_MOVE: u32 = 0x8000 + 6;
const WM_APP_PREVIEW_HIDE: u32 = 0x8000 + 7;
const WM_NCDESTROY: u32 = 0x0082;

#[derive(Default)]
struct WindowState {
    original_proc: isize,
    fullscreen: Cell<Option<FullscreenSavedState>>,
    opacity: Cell<f32>,
    dark: Cell<bool>,
    last_zoomed: Cell<bool>,
    last_monitor: Cell<isize>,
    title: RefCell<Option<String>>,
    caption_rects: Cell<[[f32; 4]; CAPTION_SLOTS]>,
    borderless: Cell<bool>,
    move_resize_active: Cell<bool>,
    move_resize_completed: Cell<u32>,
    snap_enabled: Cell<bool>,
    frame_ready: Cell<bool>,
    initial_snap_requested: Cell<bool>,
    snap_metrics: Cell<[f32; 4]>,
}

thread_local! {
    static WINDOWS: RefCell<BTreeMap<isize, Rc<WindowState>>> = const { RefCell::new(BTreeMap::new()) };
}

pub(crate) struct NativeWindow {
    hwnd: Hwnd,
    state: Rc<WindowState>,
}

static NOTIFICATION_TABS: Mutex<BTreeMap<u32, u64>> = Mutex::new(BTreeMap::new());
static NOTIFICATION_CLICKS: LazyLock<(smol::channel::Sender<u64>, smol::channel::Receiver<u64>)> =
    LazyLock::new(smol::channel::unbounded);

#[link(name = "user32")]
unsafe extern "system" {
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
    fn GetAsyncKeyState(v_key: i32) -> i16;
}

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
    fn DwmGetWindowAttribute(hwnd: Hwnd, attr: u32, value: *mut core::ffi::c_void, size: u32) -> i32;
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

unsafe fn apply_composition_accent(hwnd: Hwnd, opacity: f32) -> i32 {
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

        let enabled = opacity < 0.999;
        let mut policy = if enabled {
            if opacity <= 0.005 {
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
fn apply_backdrop(hwnd: Hwnd, opacity: f32) {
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

        if opacity >= 0.999 {
            let _ = apply_composition_accent(hwnd, opacity);
            return;
        }

        let accent_res = apply_composition_accent(hwnd, opacity);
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

fn restored_frame_insets(dpi: u32) -> Rect {
    use ::windows::Win32::UI::HiDpi::GetSystemMetricsForDpi;
    use ::windows::Win32::UI::WindowsAndMessaging::{SM_CXFRAME, SM_CYFRAME, SM_CXPADDEDBORDER};

    let dpi = if dpi == 0 { 96 } else { dpi };
    let padding = unsafe { GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi) };
    let side = unsafe { GetSystemMetricsForDpi(SM_CXFRAME, dpi) } + padding;
    let bottom = unsafe { GetSystemMetricsForDpi(SM_CYFRAME, dpi) } + padding;
    // Keep the custom title bar at the top of the window.
    Rect {
        left: side,
        top: 0,
        right: side,
        bottom,
    }
}

fn visible_resize_frame(hwnd: Hwnd, window: Rect) -> Rect {
    let mut frame = Rect::default();
    let result = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&mut frame as *mut Rect).cast(),
            core::mem::size_of::<Rect>() as u32,
        )
    };
    // DWM uses physical coordinates. Fall back if the bounds are unavailable
    // or don't fit inside the window rectangle, as with DPI virtualization.
    if result >= 0
        && window.left <= frame.left && frame.left < frame.right && frame.right <= window.right
        && window.top <= frame.top && frame.top < frame.bottom && frame.bottom <= window.bottom
    {
        frame
    } else {
        window
    }
}

fn resize_hit_test(window: Rect, frame: Rect, dpi: u32, x: i32, y: i32) -> Option<Lresult> {
    if !(window.left..window.right).contains(&x) || !(window.top..window.bottom).contains(&y) {
        return None;
    }
    let scale = (dpi as f32 / 96.0).max(1.0);
    let inner = (3.0 * scale).round() as i32;
    let corner = (16.0 * scale).round() as i32;
    let left = x - frame.left;
    let right = frame.right - 1 - x;
    let top = y - frame.top;
    let bottom = frame.bottom - 1 - y;
    if left.min(right).min(top).min(bottom) >= inner {
        return None;
    }

    let horizontal = if left < corner { -1 } else if right < corner { 1 } else { 0 };
    let vertical = if top < corner { -1 } else if bottom < corner { 1 } else { 0 };
    match (horizontal, vertical) {
        (-1, -1) => Some(HTTOPLEFT),
        (1, -1) => Some(HTTOPRIGHT),
        (-1, 1) => Some(HTBOTTOMLEFT),
        (1, 1) => Some(HTBOTTOMRIGHT),
        (-1, 0) => Some(HTLEFT),
        (1, 0) => Some(HTRIGHT),
        (0, -1) => Some(HTTOP),
        (0, 1) => Some(HTBOTTOM),
        _ => None,
    }
}

#[cfg(test)]
mod resize_hit_tests {
    use super::*;

    const WINDOW: Rect = Rect { left: -110, top: 190, right: 730, bottom: 710 };
    const FRAME: Rect = Rect { left: -100, top: 200, right: 720, bottom: 700 };

    #[test]
    fn resize_band_uses_the_native_border_and_stops_three_pixels_inside() {
        assert_eq!(resize_hit_test(WINDOW, FRAME, 96, -108, 450), Some(HTLEFT));
        assert_eq!(resize_hit_test(WINDOW, FRAME, 96, -98, 450), Some(HTLEFT));
        assert_eq!(resize_hit_test(WINDOW, FRAME, 96, -97, 450), None);
        assert_eq!(resize_hit_test(WINDOW, FRAME, 96, 728, 450), Some(HTRIGHT));
        assert_eq!(resize_hit_test(WINDOW, FRAME, 96, 730, 450), None);
        assert_eq!(resize_hit_test(WINDOW, FRAME, 96, 300, 705), Some(HTBOTTOM));
        assert_eq!(resize_hit_test(WINDOW, FRAME, 96, 300, 710), None);
    }

    #[test]
    fn resize_corners_are_reachable_from_both_adjacent_edges() {
        assert_eq!(resize_hit_test(WINDOW, FRAME, 96, -99, 212), Some(HTTOPLEFT));
        assert_eq!(resize_hit_test(WINDOW, FRAME, 96, -88, 201), Some(HTTOPLEFT));
        assert_eq!(resize_hit_test(WINDOW, FRAME, 96, 719, 688), Some(HTBOTTOMRIGHT));
        assert_eq!(resize_hit_test(WINDOW, FRAME, 96, 708, 699), Some(HTBOTTOMRIGHT));
    }

    #[test]
    fn visible_border_stays_thin_when_there_is_no_invisible_frame() {
        assert_eq!(resize_hit_test(FRAME, FRAME, 144, 300, 204), Some(HTTOP));
        assert_eq!(resize_hit_test(FRAME, FRAME, 144, 300, 205), None);
        assert_eq!(resize_hit_test(FRAME, FRAME, 144, 300, 199), None);
    }
}

fn min_window_track_size(scale: f32) -> (i32, i32) {
    let scale = scale.max(1.0);
    (
        (crate::MIN_WINDOW_WIDTH * scale).round() as i32,
        (crate::MIN_WINDOW_HEIGHT * scale).round() as i32,
    )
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

fn snapped_window_size(hwnd: Hwnd, state: &WindowState, width: i32, height: i32) -> Option<(i32, i32)> {
    if !state.snap_enabled.get() || state.fullscreen.get().is_some() || unsafe { IsZoomed(hwnd) } != 0 {
        return None;
    }
    let [cw, ch, fw, fh] = state.snap_metrics.get().map(f64::from);
    if cw < 1.0 || ch < 1.0 || ![cw, ch, fw, fh].iter().all(|value| value.is_finite()) {
        return None;
    }
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    let scale = if dpi == 0 { 1.0 } else { f64::from(dpi) / 96.0 };
    let (min_w, min_h) = min_window_track_size(scale as f32);
    let frame = restored_frame_insets(dpi);
    let frame_width = frame.left + frame.right;
    let frame_height = frame.top + frame.bottom;
    Some((
        snap_extent(width - frame_width, cw * scale, fw * scale, min_w) + frame_width,
        snap_extent(height - frame_height, ch * scale, fh * scale, min_h) + frame_height,
    ))
}

fn snap_initial_window(hwnd: Hwnd, state: &WindowState) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::IsIconic;

    if state.move_resize_active.get() || unsafe { IsIconic(hwnd) } != 0 {
        return true;
    }
    let mut rect = Rect::default();
    if unsafe { GetWindowRect(hwnd, &mut rect) } == 0 {
        return false;
    }
    let (width, height) = (rect.right - rect.left, rect.bottom - rect.top);
    let Some((new_w, new_h)) = snapped_window_size(hwnd, state, width, height) else {
        return state.fullscreen.get().is_some() || unsafe { IsZoomed(hwnd) } != 0;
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
fn snap_sizing_rect(hwnd: Hwnd, state: &WindowState, edge: usize, rect: &mut Rect) {
    let Some((new_w, new_h)) =
        snapped_window_size(hwnd, state, rect.right - rect.left, rect.bottom - rect.top)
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

impl NativeWindow {
    pub(crate) fn attach(window: &gpui::Window) -> Self {
        let hwnd = Self::hwnd(window).unwrap_or_default();
        if !hwnd.is_null() {
            if let Err(error) = set_window_app_identity(hwnd) {
                crate::log_line(&format!("taskbar: setting the window application ID failed ({error})"));
            }
        }
        let original_proc = if hwnd.is_null() {
            0
        } else {
            unsafe { GetWindowLongPtrW(hwnd, GWLP_WNDPROC) }
        };
        let state = Rc::new(WindowState {
            original_proc,
            opacity: Cell::new(1.0),
            dark: Cell::new(true),
            ..WindowState::default()
        });
        if original_proc != 0 {
            WINDOWS.with_borrow_mut(|windows| windows.insert(hwnd as isize, state.clone()));
            if unsafe { SetWindowLongPtrW(hwnd, GWLP_WNDPROC, window_proc as *const () as isize) } != 0 {
                super::window_launch::set_window_receiver(hwnd, true);
                unsafe { PostMessageW(hwnd, WM_APP_INIT_FRAME, 0, 0); }
            } else {
                WINDOWS.with_borrow_mut(|windows| windows.remove(&(hwnd as isize)));
                crate::log_line("dwm corners: could not subclass window");
            }
        }
        Self { hwnd, state }
    }

    fn hwnd(window: &gpui::Window) -> Option<Hwnd> {
        let handle = HasWindowHandle::window_handle(window).ok()?;
        match handle.as_raw() {
            RawWindowHandle::Win32(handle) => Some(handle.hwnd.get() as Hwnd),
            _ => None,
        }
    }

    pub(crate) fn for_window(window: &gpui::Window) -> Option<Self> {
        let hwnd = Self::hwnd(window)?;
        Some(Self { hwnd, state: chrome_state(hwnd)? })
    }

    pub(crate) fn begin_window_frame(&self, borderless: bool) {
        self.state.borderless.set(borderless);
        self.state.caption_rects.set(Default::default());
    }

    pub(crate) fn set_caption_rect(&self, slot: usize, x: f32, y: f32, w: f32, h: f32) {
        let mut rects = self.state.caption_rects.get();
        if let Some(rect) = rects.get_mut(slot) {
            *rect = [x, y, x + w, y + h];
            self.state.caption_rects.set(rects);
        }
    }

    pub(crate) fn set_grid_snap_enabled(&self, enabled: bool) {
        self.state.snap_enabled.set(enabled);
    }

    pub(crate) fn set_grid_snap(&self, cell_w: f32, cell_h: f32, fixed_w: f32, fixed_h: f32) {
        self.state.snap_metrics.set([cell_w, cell_h, fixed_w, fixed_h]);
        if self.state.snap_enabled.get() {
            request_initial_grid_snap(self.hwnd, &self.state);
        }
    }

    pub(crate) fn window_move_resize(&self) -> super::WindowMoveResize {
        super::WindowMoveResize {
            active: self.state.move_resize_active.get(),
            completed: self.state.move_resize_completed.get(),
        }
    }

    pub(crate) fn pointer_over_window(&self) -> bool {
        use windows_sys::Win32::UI::WindowsAndMessaging::{GetCursorPos, WindowFromPoint};
        let mut position = Default::default();
        !self.hwnd.is_null()
            && unsafe { GetCursorPos(&mut position) != 0 && WindowFromPoint(position) == self.hwnd }
    }

    pub(crate) fn desktop_point(&self, position: gpui::Point<gpui::Pixels>, scale: f32) -> Option<super::DesktopPoint> {
        use ::windows::Win32::Foundation::{HWND, POINT};
        use ::windows::Win32::Graphics::Gdi::ClientToScreen;

        let mut point = POINT {
            x: (f32::from(position.x) * scale).round() as i32,
            y: (f32::from(position.y) * scale).round() as i32,
        };
        (!self.hwnd.is_null() && unsafe { ClientToScreen(HWND(self.hwnd), &mut point).as_bool() })
            .then_some(super::DesktopPoint { x: point.x, y: point.y })
    }

    pub(crate) fn position_under_pointer(&self, position: super::DesktopPoint) -> Option<gpui::Point<gpui::Pixels>> {
        use ::windows::Win32::Foundation::{HWND, POINT};
        use ::windows::Win32::Graphics::Gdi::ScreenToClient;
        use ::windows::Win32::UI::WindowsAndMessaging::{GA_ROOT, GetAncestor, WindowFromPoint};

        let mut point = POINT { x: position.x, y: position.y };
        let hwnd = HWND(self.hwnd);
        if self.hwnd.is_null() || unsafe { GetAncestor(WindowFromPoint(point), GA_ROOT) } != hwnd
            || !unsafe { ScreenToClient(hwnd, &mut point).as_bool() }
        {
            return None;
        }
        let scale = (unsafe { GetDpiForWindow(self.hwnd) } as f32 / 96.0).max(1.0);
        Some(gpui::point(gpui::px(point.x as f32 / scale), gpui::px(point.y as f32 / scale)))
    }

    pub(crate) fn window_button(&self, index: usize) {
        let command = match index {
            0 => SC_MINIMIZE,
            1 if self.is_zoomed() => SC_RESTORE,
            1 => SC_MAXIMIZE,
            _ => SC_CLOSE,
        };
        if !self.hwnd.is_null() {
            unsafe { PostMessageW(self.hwnd, WM_SYSCOMMAND, command, 0); }
        }
    }

    pub(crate) fn set_window_title(&self, title: &str) {
        if self.hwnd.is_null() || self.state.title.borrow().as_deref() == Some(title) {
            return;
        }
        self.state.title.replace(Some(title.to_owned()));
        let wide: Vec<_> = title.encode_utf16().chain([0]).collect();
        unsafe { SetWindowTextW(self.hwnd, wide.as_ptr()); }
    }

    pub(crate) fn is_zoomed(&self) -> bool {
        !self.hwnd.is_null() && unsafe { IsZoomed(self.hwnd) != 0 }
    }

    pub(crate) fn is_fullscreen(&self) -> bool {
        self.state.fullscreen.get().is_some()
    }

    pub(crate) fn toggle_fullscreen(&self) {
        if !self.hwnd.is_null() {
            unsafe { PostMessageW(self.hwnd, WM_APP_FULLSCREEN, 0, 0); }
        }
    }

    pub(crate) fn is_active(&self) -> bool {
        !self.hwnd.is_null() && unsafe { GetForegroundWindow() == self.hwnd }
    }

    pub(crate) fn set_dark_mode(&self, dark: bool) {
        let changed = self.state.dark.replace(dark) != dark;
        if changed && self.state.frame_ready.get() {
            apply_dark_mode(self.hwnd, dark);
            unsafe { PostMessageW(self.hwnd, WM_APP_BACKDROP, 0, 0); }
        }
    }

    pub(crate) fn set_opacity(&self, opacity: f32) {
        if self.state.opacity.replace(opacity) != opacity && self.state.frame_ready.get() {
            apply_backdrop(self.hwnd, opacity);
        }
    }
}

pub(crate) fn configure_tab_drag_preview(
    window: &gpui::Window,
    size: gpui::Size<gpui::Pixels>,
) -> bool {
    NativeWindow::hwnd(window).is_some_and(|hwnd| prepare_tab_preview_window(hwnd, size))
}

fn prepare_tab_preview_window(hwnd: Hwnd, size: gpui::Size<gpui::Pixels>) -> bool {
    use ::windows::Win32::Foundation::HWND;
    use ::windows::Win32::UI::Shell::SetWindowSubclass;
    use windows_sys::Win32::UI::WindowsAndMessaging::{GWL_EXSTYLE, WS_EX_NOACTIVATE, WS_EX_TRANSPARENT};

    // Keep the logical width and height in the subclass reference data.
    let extent = |value: gpui::Pixels| {
        f32::from(value).round().clamp(1.0, f32::from(u16::MAX)) as usize
    };
    let logical_size = extent(size.width) | (extent(size.height) << 16);
    unsafe {
        if !SetWindowSubclass(HWND(hwnd), Some(tab_preview_proc), 1, logical_size).as_bool() {
            return false;
        }
        // A captioned overlapped window can impose a minimum height on the preview.
        let style = GetWindowLongW(hwnd, GWL_STYLE);
        SetWindowLongW(hwnd, GWL_STYLE, (style | WS_POPUP) & !(WS_CAPTION | WS_THICKFRAME));
        let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE);
        SetWindowLongW(hwnd, GWL_EXSTYLE, ex_style | (WS_EX_NOACTIVATE | WS_EX_TRANSPARENT) as i32);
    }
    true
}

pub(crate) fn move_tab_drag_preview(window: &gpui::Window, position: Option<super::DesktopPoint>) {
    let Some(hwnd) = NativeWindow::hwnd(window) else { return };
    unsafe {
        if let Some(position) = position {
            // Moving the popup can synchronously notify GPUI about its bounds.
            PostMessageW(hwnd, WM_APP_PREVIEW_MOVE, position.x as usize, position.y as isize);
        } else {
            PostMessageW(hwnd, WM_APP_PREVIEW_HIDE, 0, 0);
        }
    }
}

unsafe extern "system" fn tab_preview_proc(
    hwnd: ::windows::Win32::Foundation::HWND,
    msg: u32,
    wparam: ::windows::Win32::Foundation::WPARAM,
    lparam: ::windows::Win32::Foundation::LPARAM,
    subclass: usize,
    logical_size: usize,
) -> ::windows::Win32::Foundation::LRESULT {
    use ::windows::Win32::Foundation::LRESULT;
    use ::windows::Win32::Graphics::Gdi::HMONITOR;
    use ::windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    use ::windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        HTTRANSPARENT, HWND_TOPMOST, IsWindowVisible, SW_HIDE, SWP_SHOWWINDOW, ShowWindow,
    };

    match msg {
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_APP_PREVIEW_MOVE => {
            let x = wparam.0 as i32;
            let y = lparam.0 as i32;
            let pointer_gap = 8;
            let mut left = x.saturating_add(pointer_gap);
            let mut top = y.saturating_add(pointer_gap);
            let pointer = Rect {
                left: x,
                top: y,
                right: x.saturating_add(1),
                bottom: y.saturating_add(1),
            };
            let monitor = unsafe { MonitorFromRect(&pointer, MONITOR_DEFAULTTONEAREST) };
            let (mut dpi_x, mut dpi_y) = (0, 0);
            if unsafe {
                GetDpiForMonitor(HMONITOR(monitor), MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y)
            }
            .is_err()
            {
                dpi_x = unsafe { GetDpiForWindow(hwnd.0) }.max(96);
                dpi_y = dpi_x;
            }
            let device_extent = |extent: u16, dpi: u32| {
                (f64::from(extent) * f64::from(dpi) / 96.0).round().max(1.0) as i32
            };
            let width = device_extent(logical_size as u16, dpi_x);
            let height = device_extent((logical_size >> 16) as u16, dpi_y);
            let mut info = MonitorInfo {
                cb_size: size_of::<MonitorInfo>() as u32,
                rc_monitor: Rect::default(),
                rc_work: Rect::default(),
                dw_flags: 0,
            };
            if !monitor.is_null() && unsafe { GetMonitorInfoW(monitor, &mut info) != 0 } {
                if left.saturating_add(width) > info.rc_work.right {
                    left = x.saturating_sub(pointer_gap + width);
                }
                if top.saturating_add(height) > info.rc_work.bottom {
                    top = y.saturating_sub(pointer_gap + height);
                }
                left = left.clamp(
                    info.rc_work.left,
                    (info.rc_work.right - width).max(info.rc_work.left),
                );
                top = top.clamp(
                    info.rc_work.top,
                    (info.rc_work.bottom - height).max(info.rc_work.top),
                );
            }
            // GPUI defers placement for hidden windows. Set the size before showing.
            unsafe {
                let mut flags = SWP_NOACTIVATE | SWP_SHOWWINDOW;
                if IsWindowVisible(hwnd.0) == 0 {
                    flags |= SWP_FRAMECHANGED;
                }
                SetWindowPos(hwnd.0, HWND_TOPMOST, left, top, width, height, flags);
            }
            LRESULT(0)
        }
        WM_APP_PREVIEW_HIDE => {
            unsafe { ShowWindow(hwnd.0, SW_HIDE) };
            LRESULT(0)
        }
        WM_NCDESTROY => {
            let _ = unsafe { RemoveWindowSubclass(hwnd, Some(tab_preview_proc), subclass) };
            unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
        }
        _ => unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) },
    }
}

#[cfg(test)]
#[test]
fn tab_preview_resizes_the_hidden_native_window_before_showing() {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, IsWindowVisible, LWA_ALPHA, SendMessageW,
        SetLayeredWindowAttributes, WS_EX_LAYERED, WS_EX_TOOLWINDOW,
    };

    let preview_size = gpui::size(gpui::px(108.0), gpui::px(34.0));
    // Start with a hidden window much larger than the requested tab preview.
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_LAYERED,
            windows_sys::w!("STATIC"),
            null(),
            0,
            0,
            0,
            1200,
            800,
            null_mut(),
            null_mut(),
            null_mut(),
            null(),
        )
    };
    assert!(!hwnd.is_null());
    let mut bounds = Rect::default();
    let (configured, visible, dpi, read_bounds) = unsafe {
        // Keep the fixture invisible to the user while exercising the show path.
        SetLayeredWindowAttributes(hwnd, 0, 0, LWA_ALPHA);
        let configured = prepare_tab_preview_window(hwnd, preview_size);
        SendMessageW(hwnd, WM_APP_PREVIEW_MOVE, 40, 40);
        let result = (
            configured,
            IsWindowVisible(hwnd) != 0,
            GetDpiForWindow(hwnd),
            GetWindowRect(hwnd, &mut bounds) != 0,
        );
        DestroyWindow(hwnd);
        result
    };
    assert!(configured && visible && read_bounds);
    let scale = dpi as f32 / 96.0;
    assert_eq!(bounds.right - bounds.left, (108.0 * scale).round() as i32);
    assert_eq!(bounds.bottom - bounds.top, (34.0 * scale).round() as i32);
}

fn chrome_state(hwnd: Hwnd) -> Option<Rc<WindowState>> {
    WINDOWS.with_borrow(|windows| windows.get(&(hwnd as isize)).cloned())
}

fn apply_dark_mode(hwnd: Hwnd, dark: bool) {
    let value = i32::from(dark);
    unsafe {
        DwmSetWindowAttribute(
            hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE,
            &value as *const i32 as *const core::ffi::c_void,
            core::mem::size_of::<i32>() as u32,
        );
    }
}

fn request_initial_grid_snap(hwnd: Hwnd, state: &WindowState) {
    if !state.frame_ready.get() || state.initial_snap_requested.replace(true) {
        return;
    }
    if unsafe { PostMessageW(hwnd, WM_APP_INITIAL_GRID_SNAP, 0, 0) } == 0 {
        state.initial_snap_requested.set(false);
    }
}

fn caption_hit(hwnd: Hwnd, state: &WindowState, client_x: f32, client_y: f32) -> bool {
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    let scale = if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 };
    let x = client_x / scale;
    let y = client_y / scale;
    state.caption_rects.get().into_iter().any(|[left, top, right, bottom]| {
        x >= left && x < right && y >= top && y < bottom
    })
}

fn apply_toggle_fullscreen(hwnd: Hwnd, state: &WindowState) {
    if let Some(saved) = state.fullscreen.take() {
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
        let opacity = state.opacity.get();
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

        state.fullscreen.set(Some(FullscreenSavedState { style, placement }));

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
        let opacity = state.opacity.get();
        if opacity < 0.999 {
            PostMessageW(hwnd, WM_APP_BACKDROP, 0, 0);
        }
    }
}

/// Replacement window procedure: WM_NCCALCSIZE preserves the invisible frame
/// around our custom chrome; WM_NCHITTEST serves the resize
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
    let Some(state) = chrome_state(hwnd) else {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    };
    if msg == WM_ENTERSIZEMOVE {
        state.move_resize_active.set(true);
    } else if msg == WM_EXITSIZEMOVE {
        state.move_resize_active.set(false);
        state.move_resize_completed.set(state.move_resize_completed.get().wrapping_add(1));
    }

    match msg {
        WM_GETMINMAXINFO => {
            let prev = state.original_proc;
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
                let frame = if state.fullscreen.get().is_none() {
                    restored_frame_insets(dpi)
                } else {
                    Rect::default()
                };
                let track = &mut (*info).pt_min_track_size;
                track.x = track.x.max(min_w + frame.left + frame.right);
                track.y = track.y.max(min_h + frame.top + frame.bottom);
            }
            result
        }
        WM_SIZING => {
            let rect = lparam as *mut Rect;
            if !rect.is_null() {
                snap_sizing_rect(hwnd, &state, wparam as usize, unsafe { &mut *rect });
                return 1;
            }
            let prev = state.original_proc;
            if prev == 0 {
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            } else {
                unsafe { CallWindowProcW(prev, hwnd, msg, wparam, lparam) }
            }
        }
        WM_NCCALCSIZE => {
            if lparam == 0 || state.fullscreen.get().is_some() {
                return 0;
            }
            let rect = if wparam != 0 {
                &mut (*(lparam as *mut NcCalcSizeParams)).rgrc[0]
            } else {
                &mut *(lparam as *mut Rect)
            };
            if IsZoomed(hwnd) == 0 {
                // Reserve the native invisible border outside the rendered client area.
                let frame = restored_frame_insets(GetDpiForWindow(hwnd));
                rect.left += frame.left;
                rect.top += frame.top;
                rect.right -= frame.right;
                rect.bottom -= frame.bottom;
            } else {
                // The proposed rect identifies the destination during a maximized monitor hop.
                let monitor = MonitorFromRect(rect, MONITOR_DEFAULTTONEAREST);
                let mut mi = MonitorInfo {
                    cb_size: core::mem::size_of::<MonitorInfo>() as u32,
                    rc_monitor: Rect::default(),
                    rc_work: Rect::default(),
                    dw_flags: 0,
                };
                if !monitor.is_null() && GetMonitorInfoW(monitor, &mut mi) != 0 {
                    *rect = mi.rc_work;
                }
            }
            0
        }
        WM_NCHITTEST => {
            use ::windows::Win32::Foundation::{HWND, POINT};
            use ::windows::Win32::Graphics::Gdi::ScreenToClient;

            if state.fullscreen.get().is_some() {
                return HTCLIENT;
            }
            let x = (lparam as usize & 0xFFFF) as u16 as i16 as i32;
            let y = ((lparam as usize >> 16) & 0xFFFF) as u16 as i16 as i32;
            let mut rect = Rect::default();
            // Safety: `hwnd` is live for the duration of the call.
            if unsafe { GetWindowRect(hwnd, &mut rect) } != 0 {
                let zoomed = IsZoomed(hwnd) != 0;
                if !zoomed {
                    let frame = visible_resize_frame(hwnd, rect);
                    let dpi = GetDpiForWindow(hwnd);
                    if let Some(hit) = resize_hit_test(rect, frame, dpi, x, y) {
                        return hit;
                    }
                }
                // Alt+drag keeps a way to move the window while its top bar is hidden.
                if state.borderless.get() && !zoomed {
                    const VK_MENU: i32 = 0x12;
                    if unsafe { GetAsyncKeyState(VK_MENU) } < 0 {
                        return HTCAPTION;
                    }
                }

                let mut position = POINT { x, y };
                if ScreenToClient(HWND(hwnd), &mut position).as_bool()
                    && caption_hit(hwnd, &state, position.x as f32, position.y as f32)
                {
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
                let prev = state.original_proc;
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
            let zoomed_changed = state.last_zoomed.replace(zoomed) != zoomed;
            let cur_monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) } as isize;
            let monitor_changed = cur_monitor != 0 && state.last_monitor.replace(cur_monitor) != cur_monitor;

            if zoomed_changed || monitor_changed {
                let opacity = state.opacity.get();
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
            let prev = state.original_proc;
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
        WM_NCDESTROY => {
            super::window_launch::set_window_receiver(hwnd, false);
            let result = unsafe { CallWindowProcW(state.original_proc, hwnd, msg, wparam, lparam) };
            WINDOWS.with_borrow_mut(|windows| windows.remove(&(hwnd as isize)));
            result
        }
        windows_sys::Win32::UI::WindowsAndMessaging::WM_COPYDATA => {
            unsafe { super::window_launch::accept_launch(lparam) }
        }
        WM_APP_INIT_FRAME => {
            initialize_frame(hwnd, &state);
            0
        }
        WM_APP_BACKDROP => {
            // USER32/DWM composition calls run here, on the window's UI
            // thread, rather than on the helper thread that subclasses it.
            let opacity = state.opacity.get();
            apply_backdrop(hwnd, opacity);
            0
        }
        WM_APP_FULLSCREEN => {
            apply_toggle_fullscreen(hwnd, &state);
            0
        }
        WM_APP_INITIAL_GRID_SNAP => {
            if !snap_initial_window(hwnd, &state) {
                state.initial_snap_requested.set(false);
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
            let prev = state.original_proc;
            if prev == 0 {
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            } else {
                unsafe { CallWindowProcW(prev, hwnd, msg, wparam, lparam) }
            }
        }
    }
}

fn initialize_frame(hwnd: Hwnd, state: &WindowState) {
    unsafe {
        // 2. Windows 11 DWM rounded corners, animations, and compositor shadows require
        //    standard desktop styles (WS_THICKFRAME, WS_CAPTION, WS_SYSMENU, WS_MINIMIZEBOX, WS_MAXIMIZEBOX).
        //    WM_NCCALCSIZE keeps the native resize frame and gives the caption area to our
        //    client chrome. DWM still handles native animations and Win+Shift+M restore.
        let style = GetWindowLongW(hwnd, GWL_STYLE);
        let styled = (style | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_MAXIMIZEBOX | WS_THICKFRAME) & !WS_POPUP;
        SetWindowLongW(hwnd, GWL_STYLE, styled);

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

        // 3b. Nudge the window size by one pixel so GPUI receives WM_SIZE for the new frame.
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

        state.last_zoomed.set(IsZoomed(hwnd) != 0);
        apply_dark_mode(hwnd, state.dark.get());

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

        // 6. Log the final client and outer window dimensions.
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
    state.frame_ready.set(true);
    if state.snap_enabled.get() {
        request_initial_grid_snap(hwnd, state);
    }
}

fn set_window_app_identity(hwnd: Hwnd) -> ::windows::core::Result<()> {
    use ::windows::Win32::Foundation::{HWND, PROPERTYKEY};
    use ::windows::Win32::System::Com::StructuredStorage::{PROPVARIANT, PropVariantClear};
    use ::windows::Win32::System::Variant::VT_LPWSTR;
    use ::windows::Win32::UI::Shell::PropertiesSystem::{
        IPropertyStore, PSGetPropertyKeyFromName, SHGetPropertyStoreForWindow,
    };
    use ::windows::Win32::UI::Shell::SHStrDupW;
    use ::windows::core::PCWSTR;

    let app_id: Vec<u16> = APP_USER_MODEL_ID.encode_utf16().chain([0]).collect();
    // The Explorer command runs in a packaged surrogate. An explicit window ID
    // keeps its terminal windows in the same taskbar group as normal launches.
    // GPUI initializes OLE on this thread before creating the window.
    unsafe {
        let store: IPropertyStore = SHGetPropertyStoreForWindow(HWND(hwnd))?;
        let mut key = PROPERTYKEY::default();
        PSGetPropertyKeyFromName(::windows::core::w!("System.AppUserModel.ID"), &mut key)?;
        let mut value = PROPVARIANT::default();
        let fields = &mut value.Anonymous.Anonymous;
        fields.vt = VT_LPWSTR;
        fields.Anonymous.pwszVal = SHStrDupW(PCWSTR(app_id.as_ptr()))?;
        let result = store.SetValue(&key, &value);
        let cleared = PropVariantClear(&mut value);
        result.and(cleared)
    }
}

#[cfg(test)]
#[test]
fn taskbar_group_is_set_on_the_native_window() {
    use ::windows::Win32::Foundation::{HWND, PROPERTYKEY};
    use ::windows::Win32::System::Com::StructuredStorage::{PropVariantClear, PropVariantToString};
    use ::windows::Win32::UI::Shell::PropertiesSystem::{
        IPropertyStore, PSGetPropertyKeyFromName, SHGetPropertyStoreForWindow,
    };
    use windows_sys::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
    use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow};

    let result = unsafe {
        assert!(CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32) >= 0);
        let hwnd = CreateWindowExW(
            0, windows_sys::w!("STATIC"), std::ptr::null(), WS_POPUP as u32,
            0, 0, 1, 1, std::ptr::null_mut(), std::ptr::null_mut(),
            std::ptr::null_mut(), std::ptr::null(),
        );
        let read_identity = || -> ::windows::core::Result<String> {
            set_window_app_identity(hwnd)?;
            let store: IPropertyStore = SHGetPropertyStoreForWindow(HWND(hwnd))?;
            let mut key = PROPERTYKEY::default();
            PSGetPropertyKeyFromName(::windows::core::w!("System.AppUserModel.ID"), &mut key)?;
            let mut value = store.GetValue(&key)?;
            let mut text = [0; 128];
            let read = PropVariantToString(&value, &mut text);
            let cleared = PropVariantClear(&mut value);
            read.and(cleared)?;
            let end = text.iter().position(|unit| *unit == 0).unwrap_or(text.len());
            Ok(String::from_utf16_lossy(&text[..end]))
        };
        let result = read_identity();
        DestroyWindow(hwnd);
        CoUninitialize();
        result
    };
    assert_eq!(result.unwrap(), APP_USER_MODEL_ID);
}

pub(crate) fn register_app_identity() {
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::System::Registry::{
        HKEY_CURRENT_USER, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey,
        RegCreateKeyExW, RegSetValueExW,
    };
    use windows_sys::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;

    // Keep the AUMID stable so Windows retains notification preferences and grouping.
    let app_id: Vec<u16> = APP_USER_MODEL_ID.encode_utf16().chain([0]).collect();
    let status = unsafe { SetCurrentProcessExplicitAppUserModelID(app_id.as_ptr()) };
    if status < 0 {
        crate::log_line(&format!(
            "notification: setting the application ID failed ({status:#x})"
        ));
    }

    let subkey: Vec<u16> = format!(r"Software\Classes\AppUserModelId\{APP_USER_MODEL_ID}")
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

impl NativeWindow {
    /// Send a native Windows notification through the notification area.
    pub(crate) fn send_desktop_notification(&self, title: &str, message: &str, tab_id: u64) {
        use windows_sys::Win32::UI::Shell::{
            NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_LARGE_ICON, NIIF_USER, NIM_ADD,
        };
        use windows_sys::Win32::UI::WindowsAndMessaging::{IDI_APPLICATION, LoadIconW};

        static NEXT_NOTIFICATION_ID: AtomicU32 = AtomicU32::new(1);

        let raw = self.hwnd as isize;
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
}
