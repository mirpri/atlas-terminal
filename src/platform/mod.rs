//! Platform integration module.
//!
//! Exposes native window management, DWM corner rounding, acrylic blur composition,
//! and hit-testing controls across operating systems.

#[cfg(windows)]
pub mod windows;
#[cfg(windows)]
pub use windows as rounded_corners;

#[cfg(not(windows))]
pub mod fallback;
#[cfg(not(windows))]
pub use fallback as rounded_corners;

pub(crate) use rounded_corners::{notification_clicks, send_desktop_notification};

#[derive(Default)]
pub(crate) struct WindowMoveResize {
    pub active: bool,
    pub completed: u32,
}
