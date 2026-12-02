//! Platform fallback implementation for non-Windows environments.
#![allow(dead_code)]

pub fn apply() {}
pub fn is_zoomed() -> bool {
    false
}
pub fn is_fullscreen() -> bool {
    false
}
pub fn toggle_fullscreen() {}
pub fn is_active() -> bool {
    true
}
pub fn set_dark_mode(_dark: bool) {}
pub fn set_opacity(_opacity: f32) {}
pub fn window_button(_index: usize) {}
pub fn set_caption_rect(_slot: usize, _x: f32, _y: f32, _w: f32, _h: f32) {}
pub fn begin_window_frame(_borderless: bool) {}
pub(crate) fn window_move_resize() -> super::WindowMoveResize {
    super::WindowMoveResize::default()
}
pub(crate) fn pointer_over_window() -> bool {
    false
}
pub fn set_window_title(_title: &str) {}
pub(crate) fn notification_clicks() -> smol::channel::Receiver<u64> {
    smol::channel::unbounded().1
}
pub(crate) fn send_desktop_notification(_title: &str, _message: &str, _tab_id: u64) {}
pub fn set_grid_snap_enabled(_enabled: bool) {}
pub fn set_grid_snap(_cw: f32, _ch: f32, _fw: f32, _fh: f32) {}
