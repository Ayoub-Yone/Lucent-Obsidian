//! The desktop as the compositor describes it: screens, windows, pointer. Screen coordinates are physical px, in one
//! plane for all the screens.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, AtomicU64, Ordering::Relaxed};

use parking_lot::{Mutex, RwLock};

use crate::Win32::Foundation::{POINT, RECT};

#[derive(Clone, Debug, PartialEq)]
pub struct Monitor {
    pub id: isize,
    /// Connector (`DP-2`).
    pub name: String,
    pub model: String,
    pub rect: RECT,
    /// `rect` minus the desktop's own panels.
    pub work: RECT,
    pub scale: f64,
    /// Compositor (logical) position.
    pub logical: (i32, i32),
    pub primary: bool,
    pub refresh_mhz: i32,
}

/// Another program's window.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Window {
    /// The compositor's own id.
    pub uuid: String,
    pub title: String,
    pub app_id: String,
    pub pid: u32,
    /// Physical px.
    pub rect: RECT,
    pub active: bool,
    pub minimized: bool,
    pub maximized: bool,
    pub fullscreen: bool,
    pub attention: bool,
    pub skip_taskbar: bool,
    pub icon_name: String,
    pub desktops: Vec<String>,
    /// Stacking order, 0 at the bottom.
    pub order: usize,
}

/// One of ours.
#[derive(Clone, Debug, Default)]
pub struct Own {
    pub class: String,
    pub rect: RECT,
    pub visible: bool,
}

/// Another program's windows have ids from here on; ours are below.
pub const FOREIGN: isize = 1 << 32;

static MONITORS: RwLock<Vec<Monitor>> = RwLock::new(Vec::new());
static OWN: RwLock<Option<HashMap<isize, Own>>> = RwLock::new(None);
static OTHERS: RwLock<Option<HashMap<isize, Window>>> = RwLock::new(None);
/// Our window with the keyboard (0 = none).
static OWN_FOCUS: AtomicIsize = AtomicIsize::new(0);
static ACTIVE: AtomicIsize = AtomicIsize::new(0);
/// The last window of another program that was in front.
static LAST: AtomicIsize = AtomicIsize::new(0);
static CURSOR: Mutex<(f64, f64)> = Mutex::new(NOWHERE);
/// The window of ours under the pointer.
static OVER: AtomicIsize = AtomicIsize::new(0);
/// Bit n: mouse button n + 1 (as VK_LBUTTON..) is down; `TAPPED`: pressed since it was last read.
static HELD: AtomicU32 = AtomicU32::new(0);
static TAPPED: AtomicU32 = AtomicU32::new(0);
/// Shift, Ctrl, Alt, Super.
static MODS: AtomicU32 = AtomicU32::new(0);
/// Escape: down now, and pressed since the last look.
static ESCAPE: AtomicBool = AtomicBool::new(false);
static ESCAPE_TAP: AtomicBool = AtomicBool::new(false);
static CHANGES: AtomicU64 = AtomicU64::new(0);
static ON_CHANGE: Mutex<Vec<Box<dyn Fn(Change) + Send + Sync>>> = Mutex::new(Vec::new());

/// Where the pointer is said to be while no window of ours holds it: Wayland does not tell.
pub const NOWHERE: (f64, f64) = (-30_000.0, -30_000.0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    /// Another window is active (its id, 0 = none).
    Active(isize),
    /// A window opened, closed, moved or changed state.
    Windows,
    Monitors,
}

/// Called on the thread that saw the change; it must not block.
pub fn on_change(f: impl Fn(Change) + Send + Sync + 'static) {
    ON_CHANGE.lock().push(Box::new(f));
}

fn tell(c: Change) {
    CHANGES.fetch_add(1, Relaxed);
    ON_CHANGE.lock().iter().for_each(|f| f(c));
}

pub fn monitors() -> Vec<Monitor> {
    MONITORS.read().clone()
}

pub fn monitor(id: isize) -> Option<Monitor> {
    MONITORS.read().iter().find(|m| m.id == id).cloned()
}

pub fn set_monitors(list: Vec<Monitor>) {
    if *MONITORS.read() != list {
        *MONITORS.write() = list;
        tell(Change::Monitors);
    }
}

/// The work area of the screen `name` changed (a panel of the desktop).
pub fn set_work(name: &str, work: RECT) {
    let changed = MONITORS.write().iter_mut().find(|m| m.name == name).is_some_and(|m| std::mem::replace(&mut m.work, work) != work);
    if changed {
        tell(Change::Monitors);
    }
}

/// Logical (compositor) rectangle to physical px, by the screen that holds most of it.
pub fn to_physical(x: i32, y: i32, w: i32, h: i32) -> RECT {
    let ms = MONITORS.read();
    let logical = |m: &Monitor| {
        let (mw, mh) = ((m.rect.right - m.rect.left) as f64 / m.scale, (m.rect.bottom - m.rect.top) as f64 / m.scale);
        RECT { left: m.logical.0, top: m.logical.1, right: m.logical.0 + mw.round() as i32, bottom: m.logical.1 + mh.round() as i32 }
    };
    let r = RECT { left: x, top: y, right: x + w, bottom: y + h };
    let Some(m) = ms.iter().max_by_key(|m| overlap(&logical(m), &r)) else { return r };
    let px = |v: i32, from: i32, to: i32| to + ((v - from) as f64 * m.scale).round() as i32;
    RECT { left: px(x, m.logical.0, m.rect.left), top: px(y, m.logical.1, m.rect.top), right: px(x + w, m.logical.0, m.rect.left), bottom: px(y + h, m.logical.1, m.rect.top) }
}

/// Physical px to the compositor's logical ones.
pub fn to_logical(r: RECT) -> (i32, i32, u32, u32) {
    let ms = MONITORS.read();
    let Some(m) = ms.iter().max_by_key(|m| overlap(&m.rect, &r)) else { return (r.left, r.top, (r.right - r.left) as u32, (r.bottom - r.top) as u32) };
    let at = |v: i32, from: i32, to: i32| to + ((v - from) as f64 / m.scale).round() as i32;
    let (x, y) = (at(r.left, m.rect.left, m.logical.0), at(r.top, m.rect.top, m.logical.1));
    (x, y, ((r.right - r.left) as f64 / m.scale).round().max(1.0) as u32, ((r.bottom - r.top) as f64 / m.scale).round().max(1.0) as u32)
}

pub fn overlap(a: &RECT, b: &RECT) -> i64 {
    let (w, h) = (a.right.min(b.right) - a.left.max(b.left), a.bottom.min(b.bottom) - a.top.max(b.top));
    if w > 0 && h > 0 { w as i64 * h as i64 } else { 0 }
}

/// Squared distance from `p` to the rect, 0 inside.
pub fn distance(r: &RECT, p: POINT) -> i64 {
    let off = |v: i32, lo: i32, hi: i32| if v < lo { (lo - v) as i64 } else if v >= hi { (v - hi + 1) as i64 } else { 0 };
    let (dx, dy) = (off(p.x, r.left, r.right), off(p.y, r.top, r.bottom));
    dx * dx + dy * dy
}

// Our windows.

pub fn set_own(id: isize, f: impl FnOnce(&mut Own)) {
    f(OWN.write().get_or_insert_default().entry(id).or_default());
}

pub fn drop_own(id: isize) {
    if let Some(m) = OWN.write().as_mut() {
        m.remove(&id);
    }
    let _ = OWN_FOCUS.compare_exchange(id, 0, Relaxed, Relaxed);
    let _ = OVER.compare_exchange(id, 0, Relaxed, Relaxed);
}

pub fn own(id: isize) -> Option<Own> {
    OWN.read().as_ref()?.get(&id).cloned()
}

/// All of ours.
pub fn owns() -> Vec<(isize, Own)> {
    OWN.read().iter().flatten().map(|(&id, o)| (id, o.clone())).collect()
}

/// Our visible window that holds the middle of `r`.
pub fn own_over(r: &RECT) -> Option<isize> {
    let (x, y) = ((r.left + r.right) / 2, (r.top + r.bottom) / 2);
    let all = OWN.read();
    let mut over: Vec<_> = all.iter().flatten().filter(|(_, o)| o.visible && x >= o.rect.left && x < o.rect.right && y >= o.rect.top && y < o.rect.bottom).map(|(&id, _)| id).collect();
    over.sort_unstable();
    over.first().copied()
}

pub fn set_own_focus(id: isize) {
    if OWN_FOCUS.swap(id, Relaxed) != id {
        tell(Change::Active(foreground()));
    }
}

pub fn own_focus() -> isize {
    OWN_FOCUS.load(Relaxed)
}

// Other programs' windows.

/// Replaces the whole list; tells what changed.
pub fn set_windows(list: HashMap<isize, Window>) {
    let active = list.iter().find(|(_, w)| w.active).map_or(0, |(&id, _)| id);
    if OTHERS.read().as_ref() == Some(&list) {
        return;
    }
    *OTHERS.write() = Some(list);
    tell(Change::Windows);
    if active != 0 {
        LAST.store(active, Relaxed);
    }
    if ACTIVE.swap(active, Relaxed) != active {
        tell(Change::Active(foreground()));
    }
}

pub fn window(id: isize) -> Option<Window> {
    OTHERS.read().as_ref()?.get(&id).cloned()
}

/// Every window of other programs, top of the stack first.
pub fn windows() -> Vec<(isize, Window)> {
    let mut v: Vec<_> = OTHERS.read().iter().flatten().map(|(&id, w)| (id, w.clone())).collect();
    v.sort_by_key(|(_, w)| std::cmp::Reverse(w.order));
    v
}

/// The window `own` let the keyboard go: the program that had it gets it back (KWin leaves it to nobody).
pub fn hand_back(own: isize) {
    std::thread::spawn(move || {
        // What the click opened comes to the front meanwhile.
        std::thread::sleep(std::time::Duration::from_millis(120));
        let last = LAST.load(Relaxed);
        if [0, last].contains(&active()) && [0, own].contains(&own_focus()) && window(last).is_some_and(|w| !w.minimized) {
            ask(Op::Activate(last));
        }
    });
}

/// The window in front: ours when it has the keyboard, else the active one.
pub fn foreground() -> isize {
    match OWN_FOCUS.load(Relaxed) {
        0 => ACTIVE.load(Relaxed),
        id => id,
    }
}

/// The active window of another program, whatever ours do.
pub fn active() -> isize {
    ACTIVE.load(Relaxed)
}

pub fn rect_of(id: isize) -> Option<RECT> {
    if id >= FOREIGN { window(id).map(|w| w.rect) } else { own(id).map(|w| w.rect) }
}

pub fn is_visible(id: isize) -> bool {
    if id >= FOREIGN { window(id).is_some_and(|w| !w.minimized) } else { own(id).is_some_and(|w| w.visible) }
}

pub fn pid_of(id: isize) -> u32 {
    if id >= FOREIGN { window(id).map_or(0, |w| w.pid) } else { own(id).map_or(0, |_| std::process::id()) }
}

pub fn class_of(id: isize) -> String {
    if id >= FOREIGN { window(id).map(|w| w.app_id).unwrap_or_default() } else { own(id).map(|w| w.class).unwrap_or_default() }
}

// What the compositor is asked to do to other programs' windows; `lucent-winit` carries it out.

#[derive(Clone, Debug, PartialEq)]
pub enum Op {
    Activate(isize),
    Minimize(isize, bool),
    Maximize(isize, bool),
    Close(isize),
    /// The window goes to a screen (`Monitor::id`).
    Screen(isize, isize),
    /// Where the window's icon is (screen px), and in which of our windows: minimizing pours into it.
    Icon(isize, isize, RECT),
    ShowDesktop(bool),
    /// Keys to press together, in the kernel's numbers, in the window in front.
    Keys(Vec<u32>),
    /// One of ours takes the keyboard.
    Focus(isize),
    /// Room kept free at the edges of screens: (screen, edge as ABE_*, thickness), px.
    Bands(Vec<(RECT, u32, i32)>),
    /// Strips (screen px) that only tell when the pointer is on them.
    Edges(Vec<RECT>),
    /// A picture on top of one of ours: (ours, its number, place in it, its size, premultiplied BGRA).
    Picture(isize, isize, RECT, (u32, u32), Vec<u8>),
    /// The only pictures one of ours keeps.
    Pictures(isize, Vec<isize>),
}

pub fn set_bands(bands: Vec<(RECT, u32, i32)>) {
    static NOW: Mutex<Vec<(RECT, u32, i32)>> = Mutex::new(Vec::new());
    let mut now = NOW.lock();
    if *now != bands {
        *now = bands.clone();
        ask(Op::Bands(bands));
    }
}

pub fn set_edges(edges: Vec<RECT>) {
    static NOW: Mutex<Vec<RECT>> = Mutex::new(Vec::new());
    let mut now = NOW.lock();
    if *now != edges {
        *now = edges.clone();
        ask(Op::Edges(edges));
    }
}

pub fn set_picture(dest: isize, id: isize, at: RECT, w: u32, h: u32, bgra: Vec<u8>) {
    ask(Op::Picture(dest, id, at, (w, h), bgra));
}

pub fn keep_pictures(dest: isize, ids: &[isize]) {
    ask(Op::Pictures(dest, ids.to_vec()));
}

pub fn set_pictures(dest: isize, ids: Vec<isize>) {
    ask(Op::Pictures(dest, ids));
}

static OPS: Mutex<Vec<Op>> = Mutex::new(Vec::new());
static WAKER: Mutex<Option<fn()>> = Mutex::new(None);
static DESKTOP_SHOWN: AtomicBool = AtomicBool::new(false);
static MANAGED: AtomicBool = AtomicBool::new(false);

pub fn ask(op: Op) {
    OPS.lock().push(op);
    if let Some(f) = *WAKER.lock() {
        f();
    }
}

pub fn take_ops() -> Vec<Op> {
    std::mem::take(&mut *OPS.lock())
}

pub fn set_waker(f: fn()) {
    *WAKER.lock() = Some(f);
}

pub fn set_desktop_shown(on: bool) {
    DESKTOP_SHOWN.store(on, Relaxed);
}

pub fn desktop_shown() -> bool {
    DESKTOP_SHOWN.load(Relaxed)
}

/// The compositor lets us see and manage the other windows (KWin, once the menu entry is installed).
pub fn set_managed(on: bool) {
    MANAGED.store(on, Relaxed);
}

pub fn managed() -> bool {
    MANAGED.load(Relaxed)
}

// The pointer.

pub fn cursor() -> (i32, i32) {
    let (x, y) = *CURSOR.lock();
    (x.floor() as i32, y.floor() as i32)
}

pub fn cursor_exact() -> (f64, f64) {
    *CURSOR.lock()
}

pub fn set_cursor(p: (f64, f64), over: isize) {
    *CURSOR.lock() = p;
    OVER.store(over, Relaxed);
}

pub fn under_cursor() -> isize {
    OVER.load(Relaxed)
}

/// `button`: 0 left, 1 right, 2 middle.
pub fn set_button(button: u32, down: bool) {
    let vk = [1u32, 2, 4][button.min(2) as usize];
    if down {
        HELD.fetch_or(vk, Relaxed);
        TAPPED.fetch_or(vk, Relaxed);
    } else {
        HELD.fetch_and(!vk, Relaxed);
    }
}

pub fn any_button() -> bool {
    HELD.load(Relaxed) != 0
}

/// `(shift, ctrl, alt, super)`.
pub fn set_modifiers(shift: bool, ctrl: bool, alt: bool, sup: bool) {
    MODS.store(shift as u32 | (ctrl as u32) << 1 | (alt as u32) << 2 | (sup as u32) << 3, Relaxed);
}

pub fn set_escape(down: bool) {
    if down && !ESCAPE.load(Relaxed) {
        ESCAPE_TAP.store(true, Relaxed);
    }
    ESCAPE.store(down, Relaxed);
}

/// As GetAsyncKeyState: the top bit while it is down, the low one when it was pressed since the last look.
pub fn key_state(vk: u16) -> i16 {
    const DOWN: i16 = i16::MIN;
    let modifier = |bit: u32| if MODS.load(Relaxed) & (1 << bit) != 0 { DOWN } else { 0 };
    match vk {
        1 | 2 | 4 => {
            let bit = vk as u32;
            let tapped = TAPPED.fetch_and(!bit, Relaxed) & bit != 0;
            (if HELD.load(Relaxed) & bit != 0 { DOWN } else { 0 }) | tapped as i16
        }
        0x10 => modifier(0),
        0x11 => modifier(1),
        0x12 => modifier(2),
        // A tap can be shorter than the time between two looks.
        0x1B => if ESCAPE_TAP.swap(false, Relaxed) | ESCAPE.load(Relaxed) { DOWN } else { 0 },
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn monitor(id: isize, rect: RECT, scale: f64, logical: (i32, i32)) -> Monitor {
        Monitor { id, name: format!("S-{id}"), model: String::new(), rect, work: rect, scale, logical, primary: id == 1, refresh_mhz: 60_000 }
    }

    #[test]
    fn logical_and_physical_px_agree_on_every_screen() {
        // A 100 % screen, and a 150 % one on its right (2560x1440 = 1707x960 logical).
        set_monitors(vec![
            monitor(1, RECT { left: 0, top: 0, right: 1920, bottom: 1080 }, 1.0, (0, 0)),
            monitor(2, RECT { left: 2880, top: 0, right: 5440, bottom: 1440 }, 1.5, (1920, 0)),
        ]);
        assert_eq!(to_physical(100, 50, 200, 100), RECT { left: 100, top: 50, right: 300, bottom: 150 });
        assert_eq!(to_physical(2020, 100, 400, 200), RECT { left: 3030, top: 150, right: 3630, bottom: 450 });
        assert_eq!(to_logical(RECT { left: 3030, top: 150, right: 3630, bottom: 450 }), (2020, 100, 400, 200));
        assert_eq!(distance(&RECT { left: 0, top: 0, right: 10, bottom: 10 }, POINT { x: 12, y: 5 }), 9);
    }
}
