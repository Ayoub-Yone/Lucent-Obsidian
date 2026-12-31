//! Lucent's shared code speaks of windows, screens and the pointer with Win32's names. On Linux this crate answers to
//! them (`extern crate lucent_win as windows`), from what the compositor told us:
//!
//! * `lucent-winit` (our own windows, on Wayland layer surfaces) keeps the screens, the pointer and our windows' places;
//! * lucent-core's `kwin` module keeps every other program's window.
//!
//! Nothing here talks to the system: it is the state both sides share (`desk`), and functions that read it.
#![allow(non_snake_case, non_camel_case_types, clippy::upper_case_acronyms, clippy::missing_safety_doc)]

pub mod desk;
pub mod dnd;

pub mod core {
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct BOOL(pub i32);

    impl BOOL {
        pub fn as_bool(self) -> bool {
            self.0 != 0
        }
    }

    impl From<bool> for BOOL {
        fn from(b: bool) -> BOOL {
            BOOL(b as i32)
        }
    }

    /// What a call that cannot answer returns.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct Error(pub String);

    impl std::fmt::Display for Error {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str(&self.0)
        }
    }

    impl std::error::Error for Error {}

    pub type Result<T> = std::result::Result<T, Error>;

    pub(crate) fn no<T>(why: &str) -> Result<T> {
        Err(Error(why.into()))
    }
}

pub mod Win32 {
    pub mod Foundation {
        macro_rules! handle {
            ($($name:ident),*) => {$(
                #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
                #[repr(transparent)]
                pub struct $name(pub *mut ::core::ffi::c_void);
                // SAFETY: a number, never dereferenced.
                unsafe impl Send for $name {}
                unsafe impl Sync for $name {}
                impl Default for $name {
                    fn default() -> Self {
                        $name(::std::ptr::null_mut())
                    }
                }
                impl $name {
                    pub fn is_invalid(&self) -> bool {
                        self.0.is_null()
                    }
                }
            )*};
        }
        pub(crate) use handle;
        handle!(HWND);

        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
        #[repr(C)]
        pub struct RECT {
            pub left: i32,
            pub top: i32,
            pub right: i32,
            pub bottom: i32,
        }

        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
        #[repr(C)]
        pub struct POINT {
            pub x: i32,
            pub y: i32,
        }

        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
        pub struct LPARAM(pub isize);
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
        pub struct WPARAM(pub usize);
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
        pub struct LRESULT(pub isize);
    }

    pub mod Graphics {
        pub mod Gdi {
            use super::super::Foundation::{POINT, RECT};
            use crate::desk;
            super::super::Foundation::handle!(HMONITOR);

            #[derive(Clone, Copy, Debug, PartialEq, Eq)]
            pub struct MONITOR_FROM_FLAGS(pub u32);
            pub const MONITOR_DEFAULTTONULL: MONITOR_FROM_FLAGS = MONITOR_FROM_FLAGS(0);
            pub const MONITOR_DEFAULTTOPRIMARY: MONITOR_FROM_FLAGS = MONITOR_FROM_FLAGS(1);
            pub const MONITOR_DEFAULTTONEAREST: MONITOR_FROM_FLAGS = MONITOR_FROM_FLAGS(2);

            fn pick(hit: impl Fn(&RECT) -> i64, flags: MONITOR_FROM_FLAGS) -> HMONITOR {
                let all = desk::monitors();
                // `hit`: how far the screen is (0 = holds it).
                let best = all.iter().min_by_key(|m| hit(&m.rect));
                let id = match (best, flags) {
                    (Some(m), _) if hit(&m.rect) == 0 => m.id,
                    (Some(m), MONITOR_DEFAULTTONEAREST) => m.id,
                    (Some(_), MONITOR_DEFAULTTOPRIMARY) => all.iter().find(|m| m.primary).or(all.first()).map_or(0, |m| m.id),
                    _ => 0,
                };
                HMONITOR(id as *mut _)
            }

            pub unsafe fn MonitorFromPoint(p: POINT, flags: MONITOR_FROM_FLAGS) -> HMONITOR {
                pick(|r| desk::distance(r, p), flags)
            }

            pub unsafe fn MonitorFromRect(r: *const RECT, flags: MONITOR_FROM_FLAGS) -> HMONITOR {
                let r = unsafe { *r };
                if let Some(m) = desk::monitors().iter().filter(|m| desk::overlap(&m.rect, &r) > 0).max_by_key(|m| desk::overlap(&m.rect, &r)) {
                    return HMONITOR(m.id as *mut _);
                }
                unsafe { MonitorFromPoint(POINT { x: (r.left + r.right) / 2, y: (r.top + r.bottom) / 2 }, flags) }
            }

            pub unsafe fn MonitorFromWindow(hwnd: super::super::Foundation::HWND, flags: MONITOR_FROM_FLAGS) -> HMONITOR {
                match desk::rect_of(hwnd.0 as isize) {
                    Some(r) => unsafe { MonitorFromRect(&r, flags) },
                    None if flags == MONITOR_DEFAULTTONULL => HMONITOR::default(),
                    None => HMONITOR(desk::monitors().iter().find(|m| m.primary).map_or(0, |m| m.id) as *mut _),
                }
            }
        }
    }

    pub mod System {
        pub mod Threading {
            pub unsafe fn GetCurrentProcessId() -> u32 {
                std::process::id()
            }
            pub unsafe fn GetCurrentThreadId() -> u32 {
                0
            }
        }
    }

    pub mod UI {
        pub mod HiDpi {
            #[derive(Clone, Copy)]
            pub struct MONITOR_DPI_TYPE(pub i32);
            pub const MDT_EFFECTIVE_DPI: MONITOR_DPI_TYPE = MONITOR_DPI_TYPE(0);

            pub unsafe fn GetDpiForMonitor(m: super::super::Graphics::Gdi::HMONITOR, _: MONITOR_DPI_TYPE, x: *mut u32, y: *mut u32) -> crate::core::Result<()> {
                let Some(m) = crate::desk::monitor(m.0 as isize) else { return crate::core::no("no such screen") };
                let dpi = (96.0 * m.scale).round() as u32;
                unsafe { (*x, *y) = (dpi, dpi) };
                Ok(())
            }
        }

        pub mod Input {
            pub mod KeyboardAndMouse {
                #[derive(Clone, Copy, Debug, PartialEq, Eq)]
                pub struct VIRTUAL_KEY(pub u16);
                pub const VK_LBUTTON: VIRTUAL_KEY = VIRTUAL_KEY(0x01);
                pub const VK_RBUTTON: VIRTUAL_KEY = VIRTUAL_KEY(0x02);
                pub const VK_MBUTTON: VIRTUAL_KEY = VIRTUAL_KEY(0x04);
                pub const VK_SHIFT: VIRTUAL_KEY = VIRTUAL_KEY(0x10);
                pub const VK_CONTROL: VIRTUAL_KEY = VIRTUAL_KEY(0x11);
                pub const VK_MENU: VIRTUAL_KEY = VIRTUAL_KEY(0x12);
                pub const VK_ESCAPE: VIRTUAL_KEY = VIRTUAL_KEY(0x1B);

                /// Only what our own windows saw: Wayland tells no program about the keys and clicks others get.
                pub unsafe fn GetAsyncKeyState(vk: i32) -> i16 {
                    crate::desk::key_state(vk as u16)
                }

                pub unsafe fn GetDoubleClickTime() -> u32 {
                    400
                }
            }
        }

        pub mod WindowsAndMessaging {
            use super::super::Foundation::{HWND, POINT, RECT};
            use crate::core::BOOL;
            use crate::desk;

            #[derive(Clone, Copy, Debug, PartialEq, Eq)]
            pub struct SHOW_WINDOW_CMD(pub i32);
            pub const SW_SHOWNORMAL: SHOW_WINDOW_CMD = SHOW_WINDOW_CMD(1);

            #[derive(Clone, Copy, Debug, PartialEq, Eq)]
            pub struct SYSTEM_METRICS_INDEX(pub i32);
            pub const SM_SWAPBUTTON: SYSTEM_METRICS_INDEX = SYSTEM_METRICS_INDEX(23);
            pub const SM_CXDOUBLECLK: SYSTEM_METRICS_INDEX = SYSTEM_METRICS_INDEX(36);
            pub const SM_CYDOUBLECLK: SYSTEM_METRICS_INDEX = SYSTEM_METRICS_INDEX(37);

            pub unsafe fn GetSystemMetrics(i: SYSTEM_METRICS_INDEX) -> i32 {
                // The compositor swaps the buttons itself.
                if i == SM_SWAPBUTTON { 0 } else { 8 }
            }

            pub unsafe fn GetForegroundWindow() -> HWND {
                HWND(desk::foreground() as *mut _)
            }

            pub unsafe fn IsWindowVisible(h: HWND) -> BOOL {
                desk::is_visible(h.0 as isize).into()
            }

            pub unsafe fn IsIconic(h: HWND) -> BOOL {
                desk::window(h.0 as isize).is_some_and(|w| w.minimized).into()
            }

            pub unsafe fn IsZoomed(h: HWND) -> BOOL {
                desk::window(h.0 as isize).is_some_and(|w| w.maximized).into()
            }

            pub unsafe fn GetWindowRect(h: HWND, r: *mut RECT) -> crate::core::Result<()> {
                match desk::rect_of(h.0 as isize) {
                    Some(at) => {
                        unsafe { *r = at };
                        Ok(())
                    }
                    None => crate::core::no("no such window"),
                }
            }

            pub unsafe fn GetCursorPos(p: *mut POINT) -> crate::core::Result<()> {
                let (x, y) = desk::cursor();
                unsafe { *p = POINT { x, y } };
                Ok(())
            }

            pub unsafe fn GetWindowThreadProcessId(h: HWND, pid: Option<*mut u32>) -> u32 {
                let id = desk::pid_of(h.0 as isize);
                if let Some(p) = pid {
                    unsafe { *p = id };
                }
                id
            }

            /// The class of one of our windows, the desktop id of another program's.
            pub unsafe fn GetClassNameW(h: HWND, buf: &mut [u16]) -> i32 {
                let name = desk::class_of(h.0 as isize);
                let mut n = 0;
                for (slot, c) in buf.iter_mut().zip(name.encode_utf16()) {
                    *slot = c;
                    n += 1;
                }
                n
            }
        }
    }
}
