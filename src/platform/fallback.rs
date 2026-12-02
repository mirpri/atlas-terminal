//! Platform fallback implementation for non-Windows environments.
#![allow(dead_code)]

pub(crate) struct NativeWindow;

impl NativeWindow {
    pub(crate) fn attach(_window: &gpui::Window) -> Self { Self }
    pub(crate) fn for_window(_window: &gpui::Window) -> Option<Self> { None }
    pub fn is_zoomed(&self) -> bool {
        false
    }
    pub fn is_fullscreen(&self) -> bool {
        false
    }
    pub fn toggle_fullscreen(&self) {}
    pub fn is_active(&self) -> bool {
        true
    }
    pub fn set_dark_mode(&self, _dark: bool) {}
    pub fn set_opacity(&self, _opacity: f32) {}
    pub fn window_button(&self, _index: usize) {}
    pub fn set_caption_rect(&self, _slot: usize, _x: f32, _y: f32, _w: f32, _h: f32) {}
    pub fn begin_window_frame(&self, _borderless: bool) {}
    pub(crate) fn window_move_resize(&self) -> super::WindowMoveResize {
        super::WindowMoveResize::default()
    }
    pub(crate) fn pointer_over_window(&self) -> bool {
        false
    }
    pub(crate) fn desktop_point(&self, _: gpui::Point<gpui::Pixels>, _: f32) -> Option<super::DesktopPoint> { None }
    pub(crate) fn position_under_pointer(&self, _: super::DesktopPoint) -> Option<gpui::Point<gpui::Pixels>> { None }
    pub fn set_window_title(&self, _title: &str) {}
    pub(crate) fn send_desktop_notification(&self, _title: &str, _message: &str, _tab_id: u64) {}
    pub(crate) fn set_grid_snap_enabled(&self, _enabled: bool) {}
    pub(crate) fn set_grid_snap(&self, _cw: f32, _ch: f32, _fw: f32, _fh: f32) {}
}

pub(crate) fn configure_tab_drag_preview(_: &gpui::Window, _: gpui::Size<gpui::Pixels>) -> bool {
    false
}

pub(crate) fn move_tab_drag_preview(_: &gpui::Window, _: Option<super::DesktopPoint>) {}

pub(crate) fn notification_clicks() -> smol::channel::Receiver<u64> {
    smol::channel::unbounded().1
}
