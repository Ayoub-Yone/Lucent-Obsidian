use std::sync::Arc;

pub use cursor_icon::CursorIcon;
use dpi::{PhysicalPosition, PhysicalSize};
use raw_window_handle::{DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, WindowHandle};

use crate::wl::Inner;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct WindowId(pub(crate) isize);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WindowLevel {
    AlwaysOnBottom,
    #[default]
    Normal,
    AlwaysOnTop,
}

/// Only what Lucent sets; what a layer surface has anyway (no frame, not in the taskbar) is accepted and ignored.
#[derive(Debug, Clone, Default)]
pub struct WindowAttributes {
    pub(crate) class: String,
    pub(crate) position: Option<PhysicalPosition<i32>>,
    pub(crate) size: Option<PhysicalSize<u32>>,
    pub(crate) level: WindowLevel,
}

macro_rules! ignored {
    ($($name:ident: $t:ty),*) => {$(
        pub fn $name(self, _: $t) -> Self {
            self
        }
    )*};
}

impl WindowAttributes {
    ignored!(with_transparent: bool, with_decorations: bool, with_resizable: bool, with_visible: bool, with_active: bool, with_no_redirection_bitmap: bool, with_skip_taskbar: bool, with_undecorated_shadow: bool, with_drag_and_drop: bool);

    pub fn with_title(self, _: impl Into<String>) -> Self {
        self
    }
    pub fn with_class_name(mut self, c: impl Into<String>) -> Self {
        self.class = c.into();
        self
    }
    pub fn with_window_level(mut self, l: WindowLevel) -> Self {
        self.level = l;
        self
    }
    pub fn with_position(mut self, p: PhysicalPosition<i32>) -> Self {
        self.position = Some(p);
        self
    }
    pub fn with_inner_size(mut self, s: PhysicalSize<u32>) -> Self {
        self.size = Some(s);
        self
    }
}

pub struct Window(pub(crate) Arc<Inner>);

impl Window {
    pub fn default_attributes() -> WindowAttributes {
        WindowAttributes::default()
    }
    pub fn id(&self) -> WindowId {
        WindowId(self.0.id)
    }
    /// The number `lucent_win::desk` and `sys` know this window by.
    pub fn hwnd(&self) -> isize {
        self.0.id
    }
    pub fn request_redraw(&self) {
        self.0.request_redraw();
    }
    pub fn pre_present_notify(&self) {
        self.0.pre_present();
    }
    pub fn inner_size(&self) -> PhysicalSize<u32> {
        let r = self.0.rect();
        PhysicalSize::new((r.right - r.left).max(0) as u32, (r.bottom - r.top).max(0) as u32)
    }
    pub fn scale_factor(&self) -> f64 {
        self.0.scale()
    }
    pub fn set_ime_allowed(&self, _: bool) {}
    pub fn set_cursor(&self, icon: CursorIcon) {
        crate::wl::set_cursor_icon(self.0.id, icon);
    }
    pub fn set_window_level(&self, l: WindowLevel) {
        crate::sys::set_level(self.0.id, l);
    }
    /// The window follows the pointer until the button comes up.
    pub fn drag_window(&self) -> Result<(), crate::error::OsError> {
        crate::wl::start_drag(self.0.id);
        Ok(())
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        self.0.close();
    }
}

impl HasWindowHandle for Window {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        self.0.window_handle()
    }
}

impl HasDisplayHandle for Window {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        crate::wl::display_handle()
    }
}
