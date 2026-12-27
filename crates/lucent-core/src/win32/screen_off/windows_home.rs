//! Other programs' windows: moved off dark screens, and sent home when their screen comes back.

use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromWindow};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GWL_EXSTYLE, GetClassNameW, GetWindowLongPtrW, GetWindowPlacement, GetWindowThreadProcessId, IsHungAppWindow,
    IsIconic, IsWindow, IsWindowVisible, SW_SHOWMAXIMIZED, SW_SHOWNOACTIVATE, SetWindowPlacement, WINDOWPLACEMENT,
    WPF_ASYNCWINDOWPLACEMENT, WS_EX_TOOLWINDOW,
};
use windows::core::BOOL;

use super::display::{self, Monitor};
use crate::win32::from_wide;

struct Moved {
    window: HWND,
    from: String,
    placement: WINDOWPLACEMENT,
}

/// Where each moved window was.
#[derive(Default)]
pub(super) struct Homes(Vec<Moved>);

impl Homes {
    /// Notes the windows on the screens about to leave the desktop: Windows moves them itself.
    pub(super) fn remember(&mut self, leaving: &[String]) {
        let all = display::active();
        for window in app_windows() {
            let Some(on) = monitor_of(window, &all).filter(|m| leaving.contains(&m.id)) else { continue };
            let Some(placement) = placement(window) else { continue };
            self.keep(window, &on.id, placement);
        }
    }

    /// Moves the windows found on a dark screen to the first lit one, if any.
    pub(super) fn evacuate(&mut self, all: &[Monitor], is_dark: impl Fn(&str) -> bool) {
        let Some(lit) = all.iter().find(|m| !is_dark(&m.id)) else { return };
        for window in app_windows() {
            let Some(on) = monitor_of(window, all).filter(|m| is_dark(&m.id)) else { continue };
            let Some(home) = placement(window) else { continue };
            self.keep(window, &on.id, home);
            move_to(window, home, lit.work);
        }
    }

    /// Sends home the windows of the screens in `ids`.
    pub(super) fn restore(&mut self, ids: &[String]) {
        self.0.retain(|m| {
            if !ids.contains(&m.from) {
                return true;
            }
            unsafe {
                if IsWindow(Some(m.window)).as_bool() {
                    let _ = SetWindowPlacement(m.window, &m.placement);
                }
            }
            false
        });
    }

    /// The first home noted for a window is the one it returns to.
    fn keep(&mut self, window: HWND, from: &str, placement: WINDOWPLACEMENT) {
        if !self.0.iter().any(|m| m.window == window) {
            self.0.push(Moved { window, from: from.to_string(), placement });
        }
    }
}

fn monitor_of(window: HWND, all: &[Monitor]) -> Option<&Monitor> {
    let (device, ..) = display::monitor_info(unsafe { MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST) })?;
    all.iter().find(|m| m.device == device)
}

fn placement(window: HWND) -> Option<WINDOWPLACEMENT> {
    let mut placement = WINDOWPLACEMENT { length: std::mem::size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
    unsafe { GetWindowPlacement(window, &mut placement) }.ok()?;
    // Async: a busy app must not stall the worker thread.
    placement.flags |= WPF_ASYNCWINDOWPLACEMENT;
    Some(placement)
}

/// Centres the window in `work`, keeping it maximized if it was.
fn move_to(window: HWND, from: WINDOWPLACEMENT, work: RECT) {
    let normal = from.rcNormalPosition;
    let width = (normal.right - normal.left).min(work.right - work.left);
    let height = (normal.bottom - normal.top).min(work.bottom - work.top);
    let left = work.left + (work.right - work.left - width) / 2;
    let top = work.top + (work.bottom - work.top - height) / 2;
    let mut there = from;
    there.rcNormalPosition = RECT { left, top, right: left + width, bottom: top + height };
    there.showCmd = SW_SHOWNOACTIVATE.0 as u32;
    unsafe {
        let _ = SetWindowPlacement(window, &there);
        if from.showCmd == SW_SHOWMAXIMIZED.0 as u32 {
            there.showCmd = SW_SHOWMAXIMIZED.0 as u32;
            let _ = SetWindowPlacement(window, &there);
        }
    }
}

/// Visible, restored or maximized windows of other programs (not the desktop, not tool windows).
fn app_windows() -> Vec<HWND> {
    unsafe extern "system" fn cb(window: HWND, lparam: LPARAM) -> BOOL {
        unsafe {
            let mut pid = 0u32;
            GetWindowThreadProcessId(window, Some(&mut pid));
            let mut cloaked = 0u32;
            let _ = DwmGetWindowAttribute(window, DWMWA_CLOAKED, &mut cloaked as *mut _ as *mut _, 4);
            let mut class = [0u16; 64];
            GetClassNameW(window, &mut class);
            let shell = matches!(from_wide(&class).as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd");
            if pid != GetCurrentProcessId()
                && IsWindowVisible(window).as_bool()
                && !IsIconic(window).as_bool()
                && !IsHungAppWindow(window).as_bool()
                && cloaked == 0
                && !shell
                && GetWindowLongPtrW(window, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 == 0
            {
                (*(lparam.0 as *mut Vec<HWND>)).push(window);
            }
        }
        BOOL(1)
    }
    let mut out: Vec<HWND> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut out as *mut _ as isize));
    }
    out
}
