//! What the window needs from other crates, without egui types.
use std::ffi::c_void;

/// Points, origin at the top left of the window's content area.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct HostRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// The native video view and the music player. Main thread only (it is not Send).
/// alfred-media implements it; it subscribes to VideoRequested/VideoCommand/MusicCommand itself.
pub trait MediaSurface {
    /// Once, with the window's NSView (macOS) or null (elsewhere).
    fn attach(&mut self, native_view: *mut c_void);
    /// Handles queued commands and player changes, publishes VideoState / MusicState. Returns
    /// seconds until it wants to be called again, None while idle.
    fn tick(&mut self) -> Option<f64>;
    /// (title, state, position_s, duration_s) while a video is loaded.
    fn video(&self) -> Option<(String, crate::bus::Playback, f64, f64)>;
    /// Where the video picture goes; the egui transport bar is drawn by the window below it.
    fn place(&mut self, rect: HostRect);
    fn shutdown(&mut self);
}
/// Used where there is no player (and in UI tests).
pub struct NoMedia;
impl MediaSurface for NoMedia {
    fn attach(&mut self, _v: *mut c_void) {}
    fn tick(&mut self) -> Option<f64> {
        None
    }
    fn video(&self) -> Option<(String, crate::bus::Playback, f64, f64)> {
        None
    }
    fn place(&mut self, _r: HostRect) {}
    fn shutdown(&mut self) {}
}
