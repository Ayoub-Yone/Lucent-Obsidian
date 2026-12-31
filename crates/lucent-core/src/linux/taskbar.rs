//! Plasma's own panels. Lucent never hides or moves them: it only reads where they are, to place itself beside them.

use lucent_win::Win32::Foundation::{HWND, RECT};
use serde::{Deserialize, Serialize};

use super::bus;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskbarMode {
    /// Leave the Windows taskbar untouched.
    Native,
    /// Force ABS_AUTOHIDE so the native taskbar collapses off-screen.
    AutoHide,
    /// ABS_AUTOHIDE (reclaims the work area) + SW_HIDE on every tray window.
    CompletelyHidden,
}

impl TaskbarMode {
    pub fn parse(value: &str) -> TaskbarMode {
        match value {
            "native" => TaskbarMode::Native,
            "completely_hidden" => TaskbarMode::CompletelyHidden,
            _ => TaskbarMode::AutoHide,
        }
    }
}

pub fn primary() -> Option<HWND> {
    // The desktop is there.
    Some(HWND(1 as *mut core::ffi::c_void))
}

pub fn replaced() -> bool {
    false
}

/// (screen's place, edge, thickness) of each panel that keeps windows off, logical px.
fn panels() -> Vec<((i32, i32), String, i32)> {
    let js = "print(JSON.stringify(panels().filter(p => p.screen >= 0 && p.hiding != 'autohide' && p.hiding != 'dodgewindows' && p.hiding != 'windowsgobelow').map(p => { const g = screenGeometry(p.screen); return [g.x, g.y, p.location, p.height + (p.floating ? 8 : 0)]; })))";
    let text: String = bus::ask(bus::session(), ("org.kde.plasmashell", "/PlasmaShell", "org.kde.PlasmaShell"), "evaluateScript", &(js,)).unwrap_or_default();
    serde_json::from_str::<Vec<(f64, f64, String, f64)>>(text.trim()).unwrap_or_default().into_iter().map(|(x, y, l, h)| ((x as i32, y as i32), l, h as i32)).collect()
}

/// Tells the rest of Lucent what room the panels leave, off this thread.
pub(super) fn read_panels() {
    std::thread::spawn(|| {
        let panels = panels();
        for m in lucent_win::desk::monitors() {
            let mut w = m.rect;
            for (_, edge, t) in panels.iter().filter(|p| p.0 == m.logical) {
                let t = (f64::from(*t) * m.scale).round() as i32;
                match edge.as_str() {
                    "left" => w.left += t,
                    "right" => w.right -= t,
                    "top" => w.top += t,
                    _ => w.bottom -= t,
                }
            }
            if w.right > w.left && w.bottom > w.top && (RECT { ..w }) != m.work {
                lucent_win::desk::set_work(&m.name, w);
            }
        }
    });
}

pub fn repair_from_persisted() -> bool {
    false
}

pub fn init() {}

pub fn apply(_mode: TaskbarMode) {}

pub fn reapply() {}

pub fn enforce_hidden() {}

pub fn auto_hide_dropped() -> bool {
    false
}

pub fn close_auto_hide_box() -> bool {
    false
}

pub fn restore_for_exit() {}

pub fn cancel_quit() {}

pub fn restore() {}
