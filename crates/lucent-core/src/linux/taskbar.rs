//! Plasma's own panels. While Lucent runs they hide by themselves (Plasma's own « auto hide »: nothing is removed or
//! moved), then get back what they had. What they had is written down first: a crash or a power cut loses nothing.
//! It also reads where the visible ones are, to place itself beside them.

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

const PLASMA: bus::At = ("org.kde.plasmashell", "/PlasmaShell", "org.kde.PlasmaShell");

fn script(js: &str) -> Result<String, String> {
    bus::ask(bus::session(), PLASMA, "evaluateScript", &(js,))
}

/// Panel number -> how it hid before Lucent.
type Before = std::collections::BTreeMap<i64, String>;
/// One at a time: hiding is off the bars' thread, giving back is not.
static BUSY: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

fn note() -> std::path::PathBuf {
    crate::storage::db::data_dir().join("plasma-panels.json")
}

fn noted() -> Option<Before> {
    serde_json::from_str(&std::fs::read_to_string(note()).ok()?).ok()
}

fn hide() -> Result<(), String> {
    let _one = BUSY.lock();
    let now = script("print(JSON.stringify(panels().map(p => [p.id, String(p.hiding)])))")?;
    let now: Vec<(i64, String)> = serde_json::from_str(now.trim()).map_err(|e| e.to_string())?;
    // A note still there (Lucent was cut short) knows better than the panels.
    let mut before = noted().unwrap_or_default();
    for (id, was) in now.into_iter().filter(|(_, h)| h != "autohide") {
        before.entry(id).or_insert(was);
    }
    if before.is_empty() {
        return Ok(());
    }
    std::fs::write(note(), serde_json::to_string(&before).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    let ids: Vec<_> = before.keys().collect();
    script(&format!("const ids = {ids:?}; panels().filter(p => ids.includes(p.id)).forEach(p => p.hiding = 'autohide')")).map(drop)
}

/// The panels as they were. One the user changed meanwhile stays as it is.
pub fn give_back() {
    let _one = BUSY.lock();
    let Some(before) = noted() else { return };
    let Ok(before) = serde_json::to_string(&before) else { return };
    match script(&format!("const was = {before}; panels().filter(p => was[p.id] && p.hiding == 'autohide').forEach(p => p.hiding = was[p.id])")) {
        Ok(_) => drop(std::fs::remove_file(note())),
        Err(e) => super::exit_log(&format!("plasma panels not given back: {e}")),
    }
}

/// (screen's place, edge, thickness) of each panel that keeps windows off, logical px.
fn panels() -> Vec<((i32, i32), String, i32)> {
    let js = "print(JSON.stringify(panels().filter(p => p.screen >= 0 && p.hiding != 'autohide' && p.hiding != 'dodgewindows' && p.hiding != 'windowsgobelow').map(p => { const g = screenGeometry(p.screen); return [g.x, g.y, p.location, p.height + (p.floating ? 8 : 0)]; })))";
    let text: String = script(js).unwrap_or_default();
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

pub fn apply(mode: TaskbarMode) {
    if mode == TaskbarMode::Native {
        return give_back();
    }
    super::guardian::spawn();
    std::thread::spawn(|| {
        if let Err(e) = hide() {
            super::exit_log(&format!("plasma panels not hidden: {e}"));
        }
        // Their room is free once they have slid away.
        std::thread::sleep(std::time::Duration::from_millis(600));
        read_panels();
    });
}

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
