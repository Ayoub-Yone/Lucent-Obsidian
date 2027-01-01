//! The Lucent menu and the window switcher from the keyboard. Meta and Alt+Tab belong to KDE: Lucent offers both as
//! shortcuts in System Settings and takes nothing by itself.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

use windows::Win32::Foundation::HWND;

use super::sentinel::{self, Hotkey};

pub const WINKEY_FLAG: &str = "--lucent-winkey";

/// What the Alt+Tab switcher is told to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AltKey {
    /// Open, or the next window (`back`: the previous one).
    Tab { back: bool },
    /// An arrow key (columns, rows).
    Move(i8, i8),
    Cancel,
    /// Alt released, Enter or Space: switch.
    Commit,
}

/// A volume key (keyboard, knob, headset).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VolumeKey {
    Mute,
    Down,
    Up,
}

static START: OnceLock<Box<dyn Fn(u64) + Send + Sync>> = OnceLock::new();
static SWITCH: OnceLock<Box<dyn Fn(AltKey) + Send + Sync>> = OnceLock::new();
static PRESSES: AtomicU64 = AtomicU64::new(0);

/// The desktop keeps the volume keys.
pub fn set_volume_handler(_handler: impl Fn(VolumeKey) + Send + Sync + 'static) {}

pub fn set_handler(handler: impl Fn(u64) + Send + Sync + 'static) {
    let _ = START.set(Box::new(handler));
}

/// Meta+1… starts what is pinned on Plasma's taskbar.
pub fn set_number_handler(_handler: impl Fn(usize) + Send + Sync + 'static) {}

pub fn set_alt_handler(handler: impl Fn(AltKey) + Send + Sync + 'static) {
    let _ = SWITCH.set(Box::new(handler));
}

pub(super) fn pressed() {
    if let Some(f) = START.get() {
        f(PRESSES.fetch_add(1, Ordering::SeqCst) + 1);
    }
}

pub(super) fn alt_tab() {
    if let Some(f) = SWITCH.get() {
        f(AltKey::Tab { back: false });
    }
}

pub fn alt_ack() {}

pub fn set_enabled(dock: Option<HWND>, win: bool, _numbers: bool, alt_tab: bool, _volume: bool, _screenshots: bool, _admin: bool) {
    static NOW: parking_lot::Mutex<(bool, bool)> = parking_lot::Mutex::new((false, false));
    let want = (dock.is_some() && win, dock.is_some() && alt_tab);
    let old = std::mem::replace(&mut *NOW.lock(), want);
    if old != want {
        // The shortcut service may be slow to answer.
        std::thread::spawn(move || {
            if old.0 != want.0 {
                sentinel::offer(Hotkey::Start, want.0);
            }
            if old.1 != want.1 {
                sentinel::offer(Hotkey::Switcher, want.1);
            }
        });
    }
}

pub fn run_helper(_args: &[String]) {}

/// Plasma's own launcher.
pub fn open_native_start() {
    let _ = super::bus::call(super::bus::session(), ("org.kde.plasmashell", "/PlasmaShell", "org.kde.PlasmaShell"), "activateLauncherMenu", &());
}

pub fn take_foreground(hwnd: HWND) {
    lucent_win::desk::ask(lucent_win::desk::Op::Focus(hwnd.0 as isize));
}

pub fn may_take_foreground() {}

pub fn diagnostics() -> serde_json::Value {
    serde_json::json!({ "presses": PRESSES.load(Ordering::SeqCst) })
}

pub fn answered(_press: u64) -> bool {
    true
}
