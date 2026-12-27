//! Mouse and keyboard while screens are dark, on their own thread (DDC/CI traffic must never stall the pointer):
//! the cursor skips dark screens, and with every screen dark nothing but the wake click or shortcut gets through.

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering::SeqCst};

use once_cell::sync::Lazy;
use parking_lot::Mutex;
use windows::Win32::Foundation::{LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_CONTROL, VK_MENU, VK_SHIFT};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetCursorPos, GetMessageW, MSG, MSLLHOOKSTRUCT, PM_NOREMOVE, PeekMessageW, PostThreadMessageW, SetCursorPos,
    SetWindowsHookExW, UnhookWindowsHookEx, KBDLLHOOKSTRUCT, WH_KEYBOARD_LL, WH_MOUSE_LL, WM_APP, WM_KEYDOWN, WM_SYSKEYDOWN, WM_XBUTTONDOWN, WM_XBUTTONUP, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP,
    WM_MOUSEMOVE, WM_QUIT, WM_RBUTTONDOWN, WM_RBUTTONUP,
};

/// Posted to the worker on a waking click.
pub(super) const WM_WAKE_CLICK: u32 = WM_APP + 2;

/// Where the monitors are: (rect, dark).
static LAYOUT: Lazy<Mutex<Vec<(RECT, bool)>>> = Lazy::new(|| Mutex::new(Vec::new()));
static ALL_DARK: AtomicBool = AtomicBool::new(false);
/// The wake click: 0 none, 1 any button, 2 left, 3 right, 4 middle (5, the side buttons, only counts as « any »).
static CLICK: AtomicU8 = AtomicU8::new(0);
/// The wake shortcut's modifiers (`MOD_*` bits) and key.
static MODS: AtomicU32 = AtomicU32::new(0);
static KEY: AtomicU32 = AtomicU32::new(0);
static PRESSED: AtomicBool = AtomicBool::new(false);
static WORKER: AtomicU32 = AtomicU32::new(0);

pub(super) fn set_click(button: Option<&str>) {
    let code = match button {
        Some("any") => 1,
        Some("left") => 2,
        Some("right") => 3,
        Some("middle") => 4,
        _ => 0,
    };
    CLICK.store(code, SeqCst);
}

pub(super) fn set_key(modifiers: u32, key: u16) {
    MODS.store(modifiers, SeqCst);
    KEY.store(u32::from(key), SeqCst);
}

pub(super) fn contains(r: &RECT, p: POINT) -> bool {
    p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom
}

/// The new arrangement; a cursor left on a dark screen jumps to a lit one.
pub(super) fn set_layout(layout: Vec<(RECT, bool)>) {
    ALL_DARK.store(!layout.is_empty() && layout.iter().all(|m| m.1), SeqCst);
    let mut cursor = POINT::default();
    if unsafe { GetCursorPos(&mut cursor) }.is_ok() && layout.iter().any(|(r, dark)| *dark && contains(r, cursor)) {
        if let Some((r, _)) = layout.iter().find(|m| !m.1) {
            unsafe {
                let _ = SetCursorPos((r.left + r.right) / 2, (r.top + r.bottom) / 2);
            }
        }
    }
    *LAYOUT.lock() = layout;
}

/// The hook thread, gone when dropped.
pub(super) struct Hook {
    thread: u32,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Hook {
    fn drop(&mut self) {
        unsafe {
            let _ = PostThreadMessageW(self.thread, WM_QUIT, WPARAM(0), LPARAM(0));
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
        LAYOUT.lock().clear();
        ALL_DARK.store(false, SeqCst);
    }
}

pub(super) fn start(worker: u32) -> Result<Hook, String> {
    WORKER.store(worker, SeqCst);
    PRESSED.store(false, SeqCst);
    let (ready, started) = std::sync::mpsc::channel();
    let handle = std::thread::Builder::new()
        .name("lucent-screens-mouse".into())
        .spawn(move || unsafe {
            let mut msg = MSG::default();
            let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
            let mouse = match SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), None, 0) {
                Ok(hook) => hook,
                Err(error) => {
                    let _ = ready.send(Err(format!("could not install the mouse input hook: {error}")));
                    return;
                }
            };
            let keys = match SetWindowsHookExW(WH_KEYBOARD_LL, Some(key_proc), None, 0) {
                Ok(hook) => hook,
                Err(error) => {
                    let _ = UnhookWindowsHookEx(mouse);
                    let _ = ready.send(Err(format!("could not install the keyboard input hook: {error}")));
                    return;
                }
            };
            let _ = ready.send(Ok(GetCurrentThreadId()));
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {}
            let _ = UnhookWindowsHookEx(mouse);
            let _ = UnhookWindowsHookEx(keys);
        })
        .map_err(|error| format!("could not start the input-hook thread: {error}"))?;
    match started.recv() {
        Ok(Ok(thread)) => Ok(Hook { thread, handle: Some(handle) }),
        Ok(Err(error)) => {
            let _ = handle.join();
            Err(error)
        }
        Err(_) => {
            let _ = handle.join();
            Err("the input-hook thread stopped before it was ready".into())
        }
    }
}

/// Where a cursor heading onto a dark screen goes instead: the next lit screen further that way, else nowhere.
fn skip(layout: &[(RECT, bool)], from: POINT, to: POINT) -> Option<POINT> {
    let (dx, dy) = (to.x - from.x, to.y - from.y);
    let horizontal = dx.abs() >= dy.abs();
    layout
        .iter()
        .filter(|(r, dark)| {
            !dark
                && if horizontal {
                    if dx > 0 { r.left > from.x } else { r.right <= from.x }
                } else if dy > 0 {
                    r.top > from.y
                } else {
                    r.bottom <= from.y
                }
        })
        .map(|(r, _)| POINT { x: to.x.clamp(r.left, r.right - 1), y: to.y.clamp(r.top, r.bottom - 1) })
        .min_by_key(|p| (p.x - from.x).abs() + (p.y - from.y).abs())
}

unsafe extern "system" fn mouse_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        let message = wparam.0 as u32;
        if ALL_DARK.load(SeqCst) {
            let (button, down) = match message {
                WM_LBUTTONDOWN => (2, true),
                WM_LBUTTONUP => (2, false),
                WM_RBUTTONDOWN => (3, true),
                WM_RBUTTONUP => (3, false),
                WM_MBUTTONDOWN => (4, true),
                WM_MBUTTONUP => (4, false),
                WM_XBUTTONDOWN => (5, true),
                WM_XBUTTONUP => (5, false),
                _ => (0, false),
            };
            let wanted = CLICK.load(SeqCst);
            if button != 0 && wanted != 0 {
                if (wanted == 1 || wanted == button) && down {
                    PRESSED.store(true, SeqCst);
                } else if !down && PRESSED.swap(false, SeqCst) {
                    unsafe {
                        let _ = PostThreadMessageW(WORKER.load(SeqCst), WM_WAKE_CLICK, WPARAM(0), LPARAM(0));
                    }
                }
            }
            // No click, wheel or movement reaches what nobody can see.
            return LRESULT(1);
        } else if message == WM_MOUSEMOVE {
            let to = unsafe { (*(lparam.0 as *const MSLLHOOKSTRUCT)).pt };
            let mut from = POINT::default();
            let layout = LAYOUT.lock().clone();
            if layout.iter().any(|(r, dark)| *dark && contains(r, to)) && unsafe { GetCursorPos(&mut from) }.is_ok() {
                if let Some(p) = skip(&layout, from, to) {
                    unsafe {
                        let _ = SetCursorPos(p.x, p.y);
                    }
                }
                return LRESULT(1);
            }
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// With every screen dark, swallows key presses. Modifiers and the wake shortcut pass, so that Windows still sees
/// the shortcut; releases pass, so that no key stays stuck.
unsafe extern "system" fn key_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 && ALL_DARK.load(SeqCst) && matches!(wparam.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN) {
        let key = unsafe { (*(lparam.0 as *const KBDLLHOOKSTRUCT)).vkCode };
        // Shift, Ctrl, Alt and their left and right forms.
        let modifier = matches!(key, 0x10..=0x12 | 0xA0..=0xA5);
        let down = |vk: u16, bit: u32| if unsafe { GetAsyncKeyState(i32::from(vk)) } < 0 { bit } else { 0 };
        let held = down(VK_MENU.0, 1) | down(VK_CONTROL.0, 2) | down(VK_SHIFT.0, 4);
        if !modifier && !(key == KEY.load(SeqCst) && held == MODS.load(SeqCst)) {
            return LRESULT(1);
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cursor_jumps_over_a_dark_screen() {
        let screen = |left: i32, dark: bool| (RECT { left, top: 0, right: left + 100, bottom: 100 }, dark);
        let layout = [screen(0, false), screen(100, true), screen(200, false)];
        let to = skip(&layout, POINT { x: 99, y: 50 }, POINT { x: 105, y: 50 }).map(|p| (p.x, p.y));
        assert_eq!(to, Some((200, 50)));
        // Nothing lit further that way: it stays where it is.
        assert!(skip(&layout[..2], POINT { x: 99, y: 50 }, POINT { x: 105, y: 50 }).is_none());
    }
}
