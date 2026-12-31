//! The part of winit's API Lucent uses, on Wayland layer surfaces.
//!
//! Lucent places every window itself, to the pixel, above or under other programs' windows. Wayland gives an ordinary
//! window (winit's) no such right; a layer surface has it: it hangs from the corner of a screen by its margins. So a
//! window here is a layer surface that is always mapped, invisible (alpha 0, no pointer) while it is « hidden ».
#![cfg(target_os = "linux")]

pub use dpi;
pub use raw_window_handle;

pub mod application;
pub mod event;
pub mod event_loop;
pub mod keyboard;
mod extra;
mod kwin;
pub mod monitor;
/// What Windows offers through window handles, for the same callers.
pub mod sys;
pub mod window;
mod wl;

pub mod error {
    #[derive(Debug, Clone)]
    pub struct OsError(pub String);
    impl std::fmt::Display for OsError {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str(&self.0)
        }
    }
    impl std::error::Error for OsError {}
    pub type EventLoopError = OsError;
}
