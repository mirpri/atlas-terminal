//! Platform integration module.
//!
//! Exposes native window management, DWM corner rounding, acrylic blur composition,
//! and hit-testing controls across operating systems.

#[cfg(windows)]
pub mod windows;
#[cfg(windows)]
pub(crate) mod window_launch;
#[cfg(windows)]
pub use windows as rounded_corners;

#[cfg(not(windows))]
pub mod fallback;
#[cfg(not(windows))]
pub use fallback as rounded_corners;

pub(crate) use rounded_corners::NativeWindow;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DesktopPoint {
    pub x: i32,
    pub y: i32,
}

#[derive(Default)]
pub(crate) struct WindowMoveResize {
    pub active: bool,
    pub completed: u32,
}
