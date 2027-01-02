//! Minimizing into the dock's icons: KWin plays its own effect (Magic Lamp, Squash…) and is told where the icon is.

use lucent_win::Win32::Foundation::{HWND, RECT};
use lucent_win::desk::{self, Op};

pub use super::apps_enum::{minimize_window, restore_window};
use super::dock::DockEdge;

/// Live dock bar metadata (used on Windows for occlusion & Z-order; kept for cross-platform call-site parity).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DockBar {
    pub hwnd: isize,
    pub monitor: RECT,
    pub edge: DockEdge,
    pub blocked: bool,
    pub pill: RECT,
    pub card: Option<RECT>,
}

/// The effect is chosen in System Settings › Animations.
pub fn set_style(_style: &str, _speed: &str) {}

pub fn request_restore(_key: isize) -> bool {
    false
}

pub fn busy() -> bool {
    false
}

pub fn landing(_hwnd: HWND) -> bool {
    false
}

pub fn holds_dock() -> bool {
    false
}

/// A click on a window in the dock.
pub fn activate_window(hwnd_raw: i64, icon: Option<[i32; 4]>) -> Result<(), String> {
    if let Some([left, top, right, bottom]) = icon {
        set_icon_rects([(hwnd_raw as isize, RECT::default(), RECT { left, top, right, bottom })]);
    }
    super::apps_enum::toggle_window(hwnd_raw)
}

pub fn genie_prepare(_hwnd: i64) {}

pub fn begin_bulk_toggle() {}

pub fn set_dock_bars(_bars: impl IntoIterator<Item = DockBar>) {}

pub fn icon_rect_of(_hwnd: HWND) -> Option<[i32; 4]> {
    None
}

/// Where each window's icon is on the dock now, screen px.
pub fn set_icon_rects(rects: impl IntoIterator<Item = (isize, RECT, RECT)>) {
    static SENT: parking_lot::Mutex<Vec<(isize, RECT)>> = parking_lot::Mutex::new(Vec::new());
    let new: Vec<(isize, RECT)> = rects.into_iter().map(|(id, _, r)| (id, r)).collect();
    let mut sent = SENT.lock();
    for (id, r) in &new {
        if !sent.contains(&(*id, *r)) {
            if let Some(own) = desk::own_over(r) {
                desk::ask(Op::Icon(*id, own, *r));
            }
        }
    }
    sent.retain(|s| !new.iter().any(|n| n.0 == s.0) && desk::window(s.0).is_some());
    sent.extend(new);
}

pub fn set_title_bar_hook(_enabled: bool) {}
