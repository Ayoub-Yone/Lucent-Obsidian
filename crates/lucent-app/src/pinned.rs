//! Pinned widgets: a dock widget pulled off the bar and dropped anywhere on screen keeps living there, in a glass card
//! of its tile size, above every window. Dragged anywhere on the card (past 5 px, so its own clicks still work), a
//! right-click puts it back on the dock (not a desktop widget or the notch itself, which have their switches). Kept in `kv.pinned_widgets`. The media widget floats as the LiveIsland instead.
//!
//! Dynamic notch (« Encoche dynamique »): a card let go in the top-centre of a screen (or the setting) becomes a
//! notch hanging from the top edge, centred; it grows under the cursor (the media widget opens its large player).
//! Its top corners sit above the screen so only the bottom ones show. Dragged away it is a normal card again.
//!
//! Desktop widgets (`desk`, the « Widgets du bureau » menu): a large card showing the widget's flyout view (the photo
//! frame: its picture), kept at the bottom of the window stack, so it shows on the desktop and under every app.

use lucent_core::win32::sfx::{self, Sfx};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU8, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use lucent_core::i18n::Lang;
use lucent_core::providers::lyrics::{Line, current, progress, sung};
use lucent_render::Gpu;
use serde_json::{Value, json};
#[cfg(windows)]
use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::Foundation::{POINT, RECT};
#[cfg(windows)]
use windows::Win32::UI::WindowsAndMessaging::HHOOK;
use winit::event::{ElementState, MouseButton, WindowEvent};
use winit::event_loop::ActiveEventLoop;

use crate::panel::{Frame, Panel, Style};
use crate::ui::theme::Size;
use crate::widgets::{self, DockWidget, Item, Need};
use crate::widgets::data::Data;
use crate::widgets::ui::Ui;
use crate::widgets::Act;
use lucent_core::win32::media_smtc::MediaCommand;
use lucent_render::Quad;

pub const KV: &str = "pinned_widgets";
/// Pointer travel (CSS px) before a press on the card becomes a move.
const MOVE_PX: f32 = 5.0;

#[derive(Clone, Debug, PartialEq)]
pub struct Saved {
    pub item: Item,
    /// Card top-left, screen px.
    pub pos: (i32, i32),
    /// Hangs as the dynamic notch from the top of the screen holding `pos`.
    pub notch: bool,
    /// A desktop widget: the large view, under every app.
    pub desk: bool,
    /// The notch's other pages (widgets dropped onto it), after `item` in arrow order.
    pub pages: Vec<Item>,
    /// The notch's lock: it stays closed under the cursor.
    pub locked: bool,
}

/// The widgets the desktop menu offers, in its order.
pub const DESK: &[&str] = &["weather", "calendar", "clock", "media", "media-frame", "prayer", "todos", "notes", "ai-chat"];
/// Inner margin of a desktop card around the flyout view, CSS px.
const DESK_PAD: f32 = 14.0;
/// The photo card (the Image widget's picture), CSS px.
const DESK_PHOTO: (f32, f32) = (240.0, 240.0);

pub fn parse(raw: &str) -> Vec<Saved> {
    let Ok(Value::Array(list)) = serde_json::from_str::<Value>(raw) else { return Vec::new() };
    list.iter()
        .filter_map(|v| {
            let pos = (v.get("x")?.as_i64()? as i32, v.get("y")?.as_i64()? as i32);
            // The item goes through the layout sanitizer (unknown widgets, bad spans dropped).
            let item = widgets::layout(Some(&v.get("item")?.to_string()), &[]).into_iter().next()?;
            // No "pages" must not reach `layout`, which reads a missing list as the default dock.
            let pages = v.get("pages").filter(|p| p.is_array()).map_or_else(Vec::new, |p| widgets::layout(Some(&p.to_string()), &[]));
            let pages = pages.into_iter().filter(|p| p.instance != item.instance).collect();
            Some(Saved { item, pos, notch: v.get("notch").and_then(Value::as_bool).unwrap_or(false), desk: v.get("desk").and_then(Value::as_bool).unwrap_or(false), pages, locked: v.get("locked").and_then(Value::as_bool).unwrap_or(false) })
        })
        .collect()
}

pub fn to_json(list: &[Saved]) -> String {
    let v: Vec<Value> = list
        .iter()
        .map(|s| {
            let item: Value = serde_json::from_str(&widgets::layout_json(std::slice::from_ref(&s.item))).unwrap_or(Value::Null);
            let pages: Value = serde_json::from_str(&widgets::layout_json(&s.pages)).unwrap_or(Value::Null);
            json!({ "x": s.pos.0, "y": s.pos.1, "item": item, "notch": s.notch, "desk": s.desk, "pages": pages, "locked": s.locked })
        })
        .collect();
    Value::Array(v).to_string()
}

/// Card size for `item` at the dock's `size`, CSS px.
pub fn card(item: &Item, size: &Size) -> (f32, f32) {
    (widgets::span_width(size, item.span), widgets::tile_height(size))
}

/// The instance of the media card the setting puts in the notch (not from the dock: closing it drops it).
pub const NOTCH_MEDIA: &str = "notch-media";
/// The notification hub every new notch gets as a page (not from the dock: removing it drops it).
pub const NOTCH_NOTES: &str = "notch-notifications";

/// A page the notch brings itself, never sent to the dock.
pub fn built_in(instance: &str) -> bool {
    instance == NOTCH_MEDIA || instance == NOTCH_NOTES
}

/// The notification hub page.
pub fn hub() -> Item {
    Item { instance: NOTCH_NOTES.into(), widget: "notifications".into(), span: widgets::Span::Two }
}
/// How far above the screen the notch card starts, CSS px: its top corners stay off screen.
const TUCK: f32 = 20.0;

/// A card centred at `c` (screen px) on monitor `mon` lies in the notch zone: the middle third, top 140 px.
pub fn in_notch_zone(c: (i32, i32), mon: RECT, scale: f64) -> bool {
    let w = mon.right - mon.left;
    (c.0 - (mon.left + w / 2)).abs() <= w / 6 && c.1 - mon.top <= (140.0 * scale) as i32
}

/// The whole monitor holding `p` (nearest one).
pub fn monitor_at(p: (i32, i32)) -> RECT {
    use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromPoint};
    let m = unsafe { MonitorFromPoint(POINT { x: p.0, y: p.1 }, MONITOR_DEFAULTTONEAREST) };
    crate::overlay::areas(m).map(|(_, full)| full).unwrap_or(RECT { left: 0, top: 0, right: 1920, bottom: 1080 })
}

/// The notch card's top-left (screen px) for a card `w` CSS px wide on `mon`; `sx` = `scale` across (`Panel::sx`).
fn notch_pos(mon: RECT, w: f32, scale: f64, sx: f64) -> (i32, i32) {
    let w = (w as f64 * sx).round() as i32;
    ((mon.left + mon.right - w) / 2, mon.top - (TUCK as f64 * scale).round() as i32)
}

pub enum Out {
    None,
    /// Moved: save soon.
    Moved,
    /// Back to the dock.
    Close,
}

/// The media player's large card, CSS px.
const BIG: (f32, f32) = (340.0, 150.0);
/// The closed notch: a small pill under the top edge, CSS px (without the tuck).
const PILL: (f32, f32) = (230.0, 32.0);
/// The closed pill while a lyrics line is sung: room for the line between the track buttons and the end.
const LYRIC_PILL_W: f32 = 380.0;
/// The open notch: its header row, the page row under it, the inner margin and the gap between pages, CSS px.
const HEAD_H: f32 = 40.0;
const SLOT_H: f32 = 150.0;
const PAD: f32 = 14.0;
const GAP: f32 = 14.0;
/// The open notch is never narrower (the shelf tab needs the room).
const OPEN_MIN_W: f32 = 560.0;

/// The tallest a page's flyout view may make the open notch, CSS px.
const SLOT_MAX_H: f32 = 340.0;

/// One page's width in the open notch: its large view (`DockWidget::expanded`), else its flyout view, else room for
/// its tile.
fn slot_w(name: &str, w: &dyn DockWidget, cx: &crate::widgets::Cx) -> f32 {
    match name {
        "media" => 320.0,
        "calendar" => 320.0,
        "notifications" => 300.0,
        _ => w.flyout_width(cx).map_or(200.0, |f| f.clamp(220.0, 360.0)),
    }
}

/// The widgets whose large view (`expanded`) fills a page.
fn has_large_view(name: &str) -> bool {
    matches!(name, "media" | "calendar" | "notifications")
}

/// The page slot a drag over `x` (window CSS px) lands on: the one whose centre is nearest.
fn slot_at(slots: &[[f32; 4]], x: f32) -> Option<usize> {
    slots.iter().enumerate().min_by(|a, b| (a.1[0] + a.1[2] / 2.0 - x).abs().total_cmp(&(b.1[0] + b.1[2] / 2.0 - x).abs())).map(|(i, _)| i)
}

/// What is left of a hidden notch under the top edge, for the cursor to bring it back, CSS px (the window's region is that
/// much larger than its shape, `Panel::sync_region`).
const PEEK: f32 = 6.0;

/// Side of the locked notch's padlock button, CSS px.
const PADLOCK: f32 = 24.0;

/// Where the cursor is, for a locked notch.
const AWAY: u8 = 0;
const ON_NOTCH: u8 = 1;
const ON_BUTTON: u8 = 2;

/// A window the mouse goes through hears nothing of it: a thread watches the cursor while the notch is locked, and
/// takes the clicks back over the padlock and the music buttons only. On the rest of the pill a mouse hook, there only
/// while the cursor is, takes the wheel (the music's volume). It ends with the last `Arc` (unlocked, or the notch gone).
struct Padlock {
    /// The closed notch, then its padlock, its back / play-pause (the cover) / forward buttons and the call chip, physical
    /// px from the window's corner.
    rects: parking_lot::Mutex<[[f32; 4]; 7]>,
    over: AtomicU8,
}

/// A track is there for the wheel to turn: without one the wheel keeps going to the window behind.
static WHEEL_ON: AtomicBool = AtomicBool::new(false);
/// Wheel units (120 a notch) taken over the locked pill and not drawn yet.
static WHEEL: AtomicI32 = AtomicI32::new(0);

#[cfg(windows)]
unsafe extern "system" fn wheel_hook(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    use windows::Win32::UI::WindowsAndMessaging::{CallNextHookEx, HC_ACTION, MSLLHOOKSTRUCT, WM_MOUSEWHEEL};
    if code == HC_ACTION as i32 && wp.0 as u32 == WM_MOUSEWHEEL && WHEEL_ON.load(Ordering::Relaxed) {
        let info = unsafe { &*(lp.0 as *const MSLLHOOKSTRUCT) };
        WHEEL.fetch_add((info.mouseData >> 16) as i16 as i32, Ordering::Relaxed);
        return LRESULT(1);
    }
    unsafe { CallNextHookEx(None, code, wp, lp) }
}

#[cfg(windows)]
/// The mouse hook of the thread that made it; gone when dropped.
struct WheelHook(HHOOK);

#[cfg(windows)]
impl WheelHook {
    fn new() -> Option<WheelHook> {
        use windows::Win32::UI::WindowsAndMessaging::{SetWindowsHookExW, WH_MOUSE_LL};
        unsafe {
            lucent_core::win32::working_set::prioritize_input_hook_thread();
            let module = windows::Win32::System::LibraryLoader::GetModuleHandleW(None).ok()?;
            SetWindowsHookExW(WH_MOUSE_LL, Some(wheel_hook), Some(module.into()), 0).ok().map(WheelHook)
        }
    }
}

#[cfg(windows)]
impl Drop for WheelHook {
    fn drop(&mut self) {
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::UnhookWindowsHookEx(self.0) };
    }
}

#[cfg(windows)]
/// Waits `ms`, answering the hook at once: Windows holds the mouse until it does.
fn wait_hooked(ms: u32) {
    use windows::Win32::UI::WindowsAndMessaging::{MSG, MsgWaitForMultipleObjects, PM_REMOVE, PeekMessageW, QS_ALLINPUT};
    let until = Instant::now() + Duration::from_millis(ms as u64);
    loop {
        let left = until.saturating_duration_since(Instant::now()).as_millis() as u32;
        unsafe {
            MsgWaitForMultipleObjects(None, false, left, QS_ALLINPUT);
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {}
        }
        if left == 0 {
            return;
        }
    }
}

impl Padlock {
    #[cfg(windows)]
    fn watch(panel: &Panel) -> Arc<Padlock> {
        let lock = Arc::new(Padlock { rects: parking_lot::Mutex::new([[0.0; 4]; 7]), over: AtomicU8::new(AWAY) });
        let (weak, window, hwnd): (Weak<Padlock>, _, _) = (Arc::downgrade(&lock), Arc::downgrade(&panel.window), panel.hwnd.0 as isize);
        let _ = std::thread::Builder::new().name("lucent-padlock".into()).spawn(move || {
            let hwnd = windows::Win32::Foundation::HWND(hwnd as *mut core::ffi::c_void);
            let mut hook = None;
            while let Some(lock) = weak.upgrade() {
                let mut r = RECT::default();
                let shown = crate::overlay::is_visible(hwnd) && unsafe { windows::Win32::UI::WindowsAndMessaging::GetWindowRect(hwnd, &mut r) }.is_ok();
                let at = crate::overlay::cursor().filter(|_| shown).map(|p| ((p.0 - r.left) as f32, (p.1 - r.top) as f32));
                let over = at.map_or(AWAY, |p| zone(&lock.rects.lock(), p));
                if lock.over.swap(over, Ordering::Relaxed) != over {
                    crate::overlay::set_click_through(hwnd, over != ON_BUTTON);
                    let Some(w) = window.upgrade() else { return };
                    w.request_redraw();
                }
                drop(lock);
                if over != ON_NOTCH {
                    hook = None;
                } else if hook.is_none() {
                    WHEEL.store(0, Ordering::Relaxed);
                    hook = WheelHook::new();
                }
                if hook.is_some() {
                    wait_hooked(8);
                    if WHEEL.load(Ordering::Relaxed) != 0 {
                        let Some(w) = window.upgrade() else { return };
                        w.request_redraw();
                    }
                } else {
                    std::thread::sleep(Duration::from_millis(if over == AWAY { 40 } else { 8 }));
                }
            }
        });
        lock
    }

    /// Clicks cannot go through a window that must know when the pointer is over it: the closed notch takes them.
    #[cfg(not(windows))]
    fn watch(panel: &Panel) -> Arc<Padlock> {
        let lock = Arc::new(Padlock { rects: parking_lot::Mutex::new([[0.0; 4]; 7]), over: AtomicU8::new(AWAY) });
        let (weak, window, hwnd): (Weak<Padlock>, _, _) = (Arc::downgrade(&lock), Arc::downgrade(&panel.window), panel.hwnd);
        crate::overlay::set_click_through(hwnd, false);
        let _ = std::thread::Builder::new().name("lucent-padlock".into()).spawn(move || {
            let mut shapes = None;
            while let Some(lock) = weak.upgrade() {
                let rects = *lock.rects.lock();
                if shapes != Some(rects) {
                    shapes = Some(rects);
                    let px = |r: &[f32; 4]| RECT { left: r[0] as i32, top: r[1] as i32, right: (r[0] + r[2]).ceil() as i32, bottom: (r[1] + r[3]).ceil() as i32 };
                    crate::overlay::set_shapes(hwnd, rects.iter().filter(|r| r[2] > 0.0).map(px).collect());
                }
                let own = crate::overlay::actual_rect(hwnd).unwrap_or_default();
                let at = crate::overlay::cursor().filter(|_| crate::overlay::under_cursor() == hwnd.0 as isize).map(|p| ((p.0 - own.left) as f32, (p.1 - own.top) as f32));
                let over = at.map_or(AWAY, |p| zone(&rects, p));
                if lock.over.swap(over, Ordering::Relaxed) != over {
                    let Some(w) = window.upgrade() else { return };
                    w.request_redraw();
                }
                drop(lock);
                std::thread::sleep(Duration::from_millis(if over == AWAY { 40 } else { 8 }));
            }
            crate::overlay::all_shapes(hwnd);
        });
        lock
    }
}

fn zone(rects: &[[f32; 4]; 7], p: (f32, f32)) -> u8 {
    let on = |r: &[f32; 4]| crate::widgets::ui::inside(*r, p);
    if rects[1..].iter().any(on) { ON_BUTTON } else if on(&rects[0]) { ON_NOTCH } else { AWAY }
}

pub struct Pinned {
    pub panel: Panel,
    pub item: Item,
    widget: Box<dyn DockWidget>,
    press: Option<(f32, f32)>,
    pub save_at: Option<Instant>,
    /// Its content changes then with no event (a clock), redraw.
    pub wake: Option<Instant>,
    /// The playing cover painted behind the card (solid themes under « Ambiance Musique »).
    pub cover: Option<String>,
    /// The media player's large card (a click switches).
    big: bool,
    pub notch: bool,
    pub desk: bool,
    /// Notch: under the cursor, and how far it grew toward that (0..1), last step time.
    hover: bool,
    /// Over a game a click opens it (`notch_opens`), until the cursor leaves.
    clicked: bool,
    grow: f32,
    step_at: Instant,
    /// The notch's resting card, CSS px (without the tuck).
    rest: (f32, f32),
    /// The other pages (widgets dropped onto the notch); the arrows rotate them through `item` / `widget`.
    pages: Vec<(Item, Box<dyn DockWidget>)>,
    /// This PC has a battery (else the notch shows the first Bluetooth device's charge).
    pc_battery: bool,
    /// The notch's lock (`Settings::notch_locked`): it stays closed and the mouse goes through it, but for the padlock and the music buttons.
    pub locked: bool,
    padlock: Option<Arc<Padlock>>,
    /// The notch's eye (`Settings::notch_auto_hide`): it slides off the screen while the cursor is not on it. `away`: how far
    /// it is (0 shown, 1 gone).
    pub auto_hide: bool,
    away: f32,
    /// The open notch's tab: 0 the pages, 1 the file shelf, 2 every app's own volume.
    tab: usize,
    /// App volumes asked and not reported yet (the mixer tab).
    levels: std::collections::HashMap<u32, crate::widgets::audio::Pending>,
    shelf: Box<dyn DockWidget>,
    /// The open notch's page slots (CSS px), in page order: a right-click there takes that page off.
    slots: Vec<[f32; 4]>,
    /// The current page's card size (the notch carried away becomes that card).
    tile: (f32, f32),
    /// The open notch's page widths and page row height, as the last frame measured them (CSS px).
    slot_ws: Vec<f32>,
    slot_h: f32,
    /// The page being dragged to another place in the open notch (its slot index now).
    drag_page: Option<usize>,
    /// Carried by hand: where the cursor holds the card (cursor minus top-left), until the button comes up.
    pub carry: Option<(i32, i32)>,
    /// The page clicked last (0 on a desktop card): while it has a text field, the keys are its. `typing`: the window has
    /// the keyboard for it.
    keys_page: Option<usize>,
    typing: bool,
    /// The closed pill's track buttons (window CSS px): the cursor there keeps it closed, so they can be clicked.
    keys: [f32; 4],
    /// The track lyrics were last asked for (`lyrics_key`), and whether the closed pill shows a line (wider).
    lyrics_asked: String,
    sings: bool,
    /// The line on screen, the one before it and when it changed: the new one comes down from the top.
    lyric_on: String,
    lyric_prev: String,
    lyric_at: Option<Instant>,
    /// The wheel on the pill or the open notch's header: the playing app's own volume (the media tile's wheel). `quiet`:
    /// it turned, so the notch stays a pill until the cursor leaves or clicks.
    vol: widgets::media::Media,
    quiet: bool,
    /// An app took the microphone (a call): since when, and the closed pill's chip that mutes it (window CSS px).
    call: Option<Instant>,
    call_key: [f32; 4],
    /// Room the time (beside a track) and the dictation take in the closed pill, as the last frame measured them.
    extra_w: f32,
}

/// The closed notch's call chip (mic glyph + elapsed time), CSS px wide.
const CALL_W: f32 = 64.0;

/// The notch's battery chip (glyph + percent), CSS px wide.
const BATT_W: f32 = 52.0;

/// Keep a valid drop exactly as placed. Otherwise try the edges of the work area
/// and of each occupied card, including a flush fit when the gutter won't fit.
fn desk_position(work: RECT, card: RECT, occupied: &[RECT], gap: i32) -> (i32, i32) {
    let (w, h) = (card.right - card.left, card.bottom - card.top);
    let xmax = (work.right - w).max(work.left);
    let ymax = (work.bottom - h).max(work.top);
    let x = card.left.clamp(work.left, xmax);
    let y = card.top.clamp(work.top, ymax);
    let overlap = |x: i32, y: i32, pad: i32| -> i64 {
        occupied.iter().map(|r| {
            let dx = (x + w).min(r.right + pad) - x.max(r.left - pad);
            let dy = (y + h).min(r.bottom + pad) - y.max(r.top - pad);
            i64::from(dx.max(0)) * i64::from(dy.max(0))
        }).sum()
    };
    if overlap(x, y, 0) == 0 {
        return (x, y);
    }
    let mut xs = vec![x, work.left, xmax];
    let mut ys = vec![y, work.top, ymax];
    for r in occupied {
        for pad in [gap, 0] {
            xs.extend([r.left - w - pad, r.right + pad]);
            ys.extend([r.top - h - pad, r.bottom + pad]);
        }
    }
    // If the screen is full, minimize the covered area before travel distance.
    xs.into_iter().filter(|&a| (work.left..=xmax).contains(&a))
        .flat_map(|a| ys.iter().copied().map(move |b| (a, b)))
        .filter(|&(_, b)| (work.top..=ymax).contains(&b))
        .min_by_key(|&(a, b)| {
            let distance = i64::from(a - x).pow(2) + i64::from(b - y).pow(2);
            (overlap(a, b, 0), overlap(a, b, gap), distance)
        })
        .unwrap_or((x, y))
}

/// Run once after movement has settled, never during the native drag loop.
pub fn settle_desktop(pins: &mut [Pinned]) {
    use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONULL, MonitorFromRect};
    let mut occupied: Vec<_> = pins.iter().filter(|p| p.desk && p.save_at.is_none())
        .map(|p| p.panel.card_screen()).collect();
    for pin in pins.iter_mut().filter(|p| p.desk && p.save_at.is_some()) {
        let panel = &mut pin.panel;
        let card = panel.card_screen();
        // On a screen that is off or unplugged: its place is kept for when it comes back.
        let monitor = unsafe { MonitorFromRect(&card, MONITOR_DEFAULTTONULL) };
        if monitor.is_invalid() {
            continue;
        }
        if let Some((work, _)) = crate::overlay::areas(monitor) {
            let pos = desk_position(work, card, &occupied, (12.0 * panel.scale).round() as i32);
            if pos != panel.pos {
                panel.place(pos);
            }
        }
        occupied.push(panel.card_screen());
    }
}

impl Pinned {
    pub fn new(event_loop: &ActiveEventLoop, gpus: &mut Vec<Gpu>, saved: &Saved, size: &Size, lang: Lang, exclude: bool) -> Result<Pinned, String> {
        let widget = widgets::make(&saved.item.widget).ok_or_else(|| format!("unknown widget {}", saved.item.widget))?;
        let c = if !saved.desk {
            card(&saved.item, size)
        } else if saved.item.widget == "media-frame" {
            DESK_PHOTO
        } else {
            // Measured on the first frame (the flyout says its height).
            (320.0, 200.0)
        };
        let mut panel = Panel::new(event_loop, gpus, saved.pos, c, (c.1 * 0.36).round(), lang, "LucentObsidianPinned", exclude)?;
        panel.instance = saved.item.instance.clone();
        // The music widget pulled off the bar stays over every other app.
        crate::overlay::keep_on_top(panel.hwnd, !saved.desk && (saved.item.widget == "media" || saved.notch));
        crate::overlay::mark_notch(panel.hwnd, !saved.desk && saved.notch);
        if saved.desk {
            panel.radius = 22.0;
        }
        let pages = saved.pages.iter().filter_map(|it| Some((it.clone(), widgets::make(&it.widget)?))).collect();
        let pc_battery = lucent_core::win32::power::has_battery();
        let mut p = Pinned { panel, item: saved.item.clone(), widget, press: None, save_at: None, wake: None, cover: None, big: false, notch: false, desk: saved.desk, hover: false, clicked: false, grow: 0.0, step_at: Instant::now(), rest: (0.0, 0.0), pages, pc_battery, locked: saved.locked, padlock: None, auto_hide: false, away: 0.0, tab: 0, shelf: widgets::make("shelf").expect("the shelf widget exists"), slots: Vec::new(), tile: (0.0, 0.0), slot_ws: Vec::new(), slot_h: SLOT_H, drag_page: None, carry: None, keys_page: None, typing: false, keys: [0.0; 4], lyrics_asked: String::new(), sings: false, lyric_on: String::new(), lyric_prev: String::new(), lyric_at: None, vol: Default::default(), quiet: false, levels: Default::default(), call: None, call_key: [0.0; 4], extra_w: 0.0 };
        if saved.desk {
            p.save_at = Some(Instant::now() + Duration::from_millis(80));
        }
        if saved.notch {
            p.set_notch(true, size);
        }
        // The desktop widgets menu, dragged out of the bar, lives on the desktop with its cards.
        let on_desk = p.desk || p.item.widget == "desk-widgets";
        if on_desk {
            // Before show: winit rewrites the styles from its own flags (no WS_VISIBLE, it never showed the window), and
            // AlwaysOnTop, how a panel is made, would come back with any later rewrite.
            p.panel.window.set_window_level(winit::window::WindowLevel::Normal);
        }
        p.panel.show();
        if on_desk {
            crate::overlay::keep_on_desktop(p.panel.hwnd, true);
        }
        Ok(p)
    }

    pub fn saved(&self) -> Saved {
        Saved { item: self.item.clone(), pos: self.panel.pos, notch: self.notch, desk: self.desk, pages: self.pages.iter().map(|p| p.0.clone()).collect(), locked: self.locked }
    }

    /// The notch went over a game or left it: it closes if the cursor had opened it.
    pub fn close_notch(&mut self) {
        self.hover = false;
        self.clicked = false;
        self.press = None;
        self.drag_page = None;
        self.panel.redraw();
    }

    /// The notch's lock. Locked, its window gets the mouse over its padlock and music buttons only.
    pub fn set_locked(&mut self, on: bool) {
        self.locked = on;
        self.save_at = Some(Instant::now());
        self.padlock = None;
        crate::overlay::set_click_through(self.panel.hwnd, self.notch && on);
        // No event will tell that the cursor left or let go.
        self.panel.input = Default::default();
        self.keys_page = None;
        self.close_notch();
    }

    fn over_game(&self) -> bool {
        self.notch && crate::overlay::notch_over_game()
    }

    /// Every widget it holds: the page on screen first.
    pub fn items(&self) -> Vec<Item> {
        std::iter::once(self.item.clone()).chain(self.pages.iter().map(|p| p.0.clone())).collect()
    }

    /// A widget dropped onto the notch: a new page, shown at once (`show`) or last in line.
    pub fn add_page(&mut self, item: Item, show: bool) {
        if self.items().iter().any(|it| it.instance == item.instance) {
            return;
        }
        let Some(w) = widgets::make(&item.widget) else { return };
        if !show {
            self.pages.push((item, w));
            self.save_at = Some(Instant::now());
            return self.panel.redraw();
        }
        let old = (std::mem::replace(&mut self.item, item), std::mem::replace(&mut self.widget, w));
        self.pages.push(old);
        self.page_changed();
    }

    /// The page on screen leaves (right-click with other pages left): it is returned, the next one shows.
    pub fn take_page(&mut self) -> Option<Item> {
        if self.pages.is_empty() {
            return None;
        }
        let (item, w) = self.pages.remove(0);
        self.widget = w;
        let old = std::mem::replace(&mut self.item, item);
        self.page_changed();
        Some(old)
    }

    /// The arrows: +1 the next page, -1 the previous one.
    fn turn(&mut self, dir: i32) {
        if self.pages.is_empty() {
            return;
        }
        let (mut item, mut w) = if dir > 0 { self.pages.remove(0) } else { self.pages.pop().expect("pages is not empty") };
        std::mem::swap(&mut item, &mut self.item);
        std::mem::swap(&mut w, &mut self.widget);
        if dir > 0 {
            self.pages.push((item, w));
        } else {
            self.pages.insert(0, (item, w));
        }
        self.page_changed();
    }

    fn page_changed(&mut self) {
        self.panel.instance = self.item.instance.clone();
        self.big = false;
        self.save_at = Some(Instant::now());
        self.panel.redraw();
    }

    /// Hang it as the notch (snapped to the top centre of its screen) or make it a normal card again.
    pub fn set_notch(&mut self, on: bool, size: &Size) {
        if on == self.notch {
            return;
        }
        self.notch = on;
        self.hover = false;
        self.grow = 0.0;
        self.big = false;
        crate::overlay::keep_on_top(self.panel.hwnd, on || self.item.widget == "media");
        crate::overlay::mark_notch(self.panel.hwnd, on);
        let c = card(&self.item, size);
        if on {
            self.layout_notch(size);
        } else {
            self.release_notch(c);
        }
    }

    /// Back to a normal card `c` CSS px, under where the notch showed.
    fn release_notch(&mut self, c: (f32, f32)) {
        self.padlock = None;
        self.away = 0.0;
        self.panel.opacity = 1.0;
        crate::overlay::set_click_through(self.panel.hwnd, false);
        let s = self.panel.scale;
        let x = self.panel.card_rect()[0] - crate::dock::PAD;
        let pos = (self.panel.pos.0 + (x as f64 * self.panel.sx()).round() as i32, self.panel.pos.1 + (TUCK as f64 * s).round() as i32);
        self.panel.set_view(None);
        self.panel.radius = (c.1 * 0.36).round();
        self.panel.card = c;
        self.panel.place(pos);
    }

    /// The notch: a window of its open size hung at the top centre of its screen (placed only when that changes), and
    /// inside it the shape for the current growth, centred.
    fn layout_notch(&mut self, size: &Size) {
        self.tile = card(&self.item, size);
        let rest = if self.sings { (LYRIC_PILL_W, PILL.1) } else { PILL };
        // A call widens the pill by its chip.
        let rest = (rest.0 + if self.call.is_some() { CALL_W } else { 0.0 } + self.extra_w, rest.1);
        self.rest = rest;
        let open = self.open_size();
        let win = (open.0, open.1 + TUCK);
        let radius = TUCK;
        let s = self.panel.scale;
        let centre = (self.panel.pos.0 + (self.panel.card.0 as f64 * self.panel.sx() / 2.0) as i32, self.panel.pos.1 + (TUCK as f64 * s) as i32 + 1);
        // A screen switched to a stretched resolution (or back) under the notch.
        let squeeze = lucent_core::win32::stretch::at(centre.0, centre.1);
        let pos = notch_pos(monitor_at(centre), win.0, s, s * squeeze);
        if squeeze != self.panel.squeeze || win != self.panel.card || pos != self.panel.pos || radius != self.panel.radius {
            self.panel.card = win;
            self.panel.radius = radius;
            self.panel.place(pos);
        }
        let g = self.grow;
        // Hidden, only the part above the screen is left.
        let (w, h) = ((rest.0 + (open.0 - rest.0) * g).round(), (rest.1 + (open.1 - rest.1) * g - rest.1 * self.away).round() + TUCK);
        self.panel.set_view(Some([((win.0 - w) / 2.0).round(), 0.0, w, h]));
    }

    /// The open panel: the header, then the pages side by side (at least `OPEN_MIN_W` wide for the shelf tab).
    fn open_size(&self) -> (f32, f32) {
        let n = self.pages.len() + 1;
        // Measured by the last frame; 200 px a page until then.
        let row: f32 = (0..n).map(|i| self.slot_ws.get(i).copied().unwrap_or(200.0)).sum::<f32>() + GAP * (n as f32 - 1.0);
        ((row + 2.0 * PAD).max(OPEN_MIN_W).round(), HEAD_H + self.slot_h + PAD)
    }

    /// Drag in the open notch: the page at slot `from` moves to slot `to` (slot 0 is the page on screen).
    fn move_page(&mut self, from: usize, to: usize) {
        let n = self.pages.len() + 1;
        if from == to || from >= n || to >= n {
            return;
        }
        let Some(blank) = widgets::make("shelf") else { return };
        let shown = std::mem::replace(&mut self.widget, blank);
        self.pages.insert(0, (self.item.clone(), shown));
        let p = self.pages.remove(from);
        self.pages.insert(to, p);
        if from < self.slot_ws.len() && to < self.slot_ws.len() {
            let w = self.slot_ws.remove(from);
            self.slot_ws.insert(to, w);
        }
        let (item, w) = self.pages.remove(0);
        self.item = item;
        self.widget = w;
        self.page_changed();
    }

    pub fn needs(&self) -> Vec<Need> {
        // A desktop card shows the flyout view: it reads what an open flyout reads. Every page keeps its data warm.
        let mut n: Vec<Need> = std::iter::once(&self.widget).chain(self.pages.iter().map(|p| &p.1)).flat_map(|w| w.needs(self.desk || self.notch)).collect();
        if self.notch {
            n.push(if self.pc_battery { Need::Telemetry } else { Need::Batteries });
            n.push(if self.call.is_some() { Need::Mic } else { Need::MicCall });
            if self.tab == 2 {
                n.push(Need::Mixer);
            }
        }
        n
    }

    /// The charge the notch shows: this PC's, else the first Bluetooth device that tells one. (percent, charging)
    fn charge(&self, data: &Data) -> Option<(f64, bool)> {
        use crate::widgets::data::{flag, num};
        if self.pc_battery {
            let s = data.sample()?;
            return Some((num(s, "batteryPercent")?, flag(s, "charging")));
        }
        let list = data.get("batteries");
        let d = list.as_array()?.iter().find(|d| num(d, "battery").is_some())?;
        Some((num(d, "battery")?, flag(d, "charging")))
    }

    pub fn event(&mut self, event: &WindowEvent) -> Out {
        if self.notch && matches!(event, WindowEvent::MouseInput { .. } | WindowEvent::CursorMoved { .. } | WindowEvent::CursorLeft { .. }) {
            crate::overlay::notch_touched();
        }
        // Locked, a left click on the padlock or a music button is all there is, and the wheel there (the music's volume): no
        // page taken off, no notch carried away.
        if self.notch && self.locked && matches!(event, WindowEvent::MouseInput { .. } | WindowEvent::MouseWheel { .. } | WindowEvent::CursorMoved { .. } | WindowEvent::CursorLeft { .. }) {
            // The move that brought the cursor here may have gone through the window: a click reads where it really is.
            if let (WindowEvent::MouseInput { .. }, Some(p), Some(r)) = (event, crate::overlay::cursor(), crate::overlay::actual_rect(self.panel.hwnd)) {
                let s = self.panel.scale as f32;
                self.panel.input.cursor = ((p.0 - r.left) as f32 / self.panel.sx() as f32, (p.1 - r.top) as f32 / s);
            }
            if !matches!(event, WindowEvent::MouseInput { button: MouseButton::Right, .. }) && self.panel.window_event(event, None) {
                self.panel.redraw();
            }
            return Out::None;
        }
        match event {
            WindowEvent::Moved(p) => {
                self.panel.moved((p.x, p.y));
                self.save_at = Some(Instant::now() + Duration::from_millis(80));
                return Out::Moved;
            }
            WindowEvent::MouseInput { state: ElementState::Pressed, button: MouseButton::Right, .. } => {
                // A right-click is how one walks in League: it took the notch's widgets off one by one.
                if self.over_game() {
                    return Out::None;
                }
                // A desktop widget goes by its switch in the menu, the notch by its own: a stray right-click took them away.
                if self.desk {
                    return Out::None;
                }
                // The open notch: the page under the cursor is the one that leaves, never the last.
                if self.notch {
                    let c = self.panel.input.cursor;
                    let page = self.slots.iter().position(|s| crate::widgets::ui::inside(*s, c)).filter(|_| self.tab == 0 && self.grow > 0.85 && !self.pages.is_empty());
                    let Some(i) = page else { return Out::None };
                    for _ in 0..i {
                        self.turn(1);
                    }
                }
                return Out::Close;
            }
            WindowEvent::MouseInput { state, button: MouseButton::Left, .. } => {
                self.press = (*state == ElementState::Pressed).then_some(self.panel.input.cursor);
                if let Some(c) = self.press {
                    self.quiet = false;
                    self.clicked |= !crate::widgets::ui::inside(self.keys, c);
                    let in_page = |s: &[f32; 4]| crate::widgets::ui::inside(*s, c);
                    self.keys_page = if self.desk { Some(0) } else { self.slots.iter().position(in_page).filter(|_| self.notch) };
                }
                if self.press.is_none() && self.drag_page.take().is_some() {
                    self.save_at = Some(Instant::now());
                    self.panel.redraw();
                }
            }
            WindowEvent::CursorMoved { .. } => {
                self.panel.window_event(event, None);
                self.hover = true;
                if let Some(from) = self.drag_page {
                    // Follows the cursor: the page takes the slot it is over.
                    if let Some(to) = slot_at(&self.slots, self.panel.input.cursor.0).filter(|&to| to != from) {
                        self.move_page(from, to);
                        self.drag_page = Some(to);
                    }
                    self.panel.redraw();
                    return Out::None;
                }
                if let Some(at) = self.press {
                    let c = self.panel.input.cursor;
                    let on_page = (self.notch && self.tab == 0 && self.grow > 0.85 && self.slots.len() > 1).then(|| self.slots.iter().position(|s| crate::widgets::ui::inside(*s, at))).flatten();
                    if self.panel.input.active.is_none() && (c.0 - at.0).hypot(c.1 - at.1) > MOVE_PX && on_page.is_some() {
                        // A page picked up in the open notch: it moves along the row (the header still carries the notch).
                        self.drag_page = on_page;
                        self.keys_page = None;
                        self.press = None;
                        self.panel.input.down = false;
                        self.panel.input.press_at = None;
                        self.panel.input.press = None;
                    } else if self.panel.input.active.is_none() && (c.0 - at.0).hypot(c.1 - at.1) > MOVE_PX && !self.over_game() {
                        // Carried away: a normal card while it moves (let go in the zone, it hangs again).
                        if self.notch {
                            self.unnotch_for_drag();
                        }
                        // Windows' move loop eats the release: the widget never sees this press as a click.
                        self.press = None;
                        self.panel.input.down = false;
                        self.panel.input.press_at = None;
                        self.panel.input.press = None;
                        // Carried by hand, not by Windows' move loop: the loop keeps the card at the size it had when it
                        // started, puts that size back on release (a notch un-notched mid-drag came back cut), and
                        // snaps a window dragged to a screen edge. `about_to_wait` moves the card with the cursor.
                        if let Some((cx, cy)) = crate::overlay::cursor() {
                            self.carry = Some((cx - self.panel.pos.0, cy - self.panel.pos.1));
                        }
                        self.panel.redraw();
                        return Out::None;
                    }
                }
                self.panel.redraw();
                return Out::None;
            }
            WindowEvent::CursorLeft { .. } => (self.hover, self.clicked, self.quiet) = (false, false, false),
            WindowEvent::Focused(false) => {
                self.keys_page = None;
                self.panel.input.keys.clear();
                self.sync_keyboard();
            }
            _ => {}
        }
        if self.panel.window_event(event, None) {
            self.panel.redraw();
        }
        Out::None
    }

    /// A key for the card's text field; None for one it has no use for.
    pub fn key(&mut self, key: Option<widgets::ui::KeyIn>) {
        if let Some(k) = key.filter(|_| self.typing) {
            self.panel.input.keys.push(k);
            self.panel.redraw();
        }
    }

    /// Whether the bar takes this card back, and reaches for it: not the notch (a bar at the top lies under it), nor a
    /// desktop widget.
    pub fn docks(&self) -> bool {
        !self.notch && !self.desk
    }

    /// The window takes the keyboard while the page clicked last has a text field: without it the keys went to the window
    /// behind, which beeps at each one (#178). Never over a game: activating this window would push it out of the way.
    fn sync_keyboard(&mut self) {
        let widget = match self.keys_page {
            Some(0) => Some(&self.widget),
            Some(i) => self.pages.get(i - 1).map(|p| &p.1),
            None => None,
        };
        let on = widget.is_some_and(|w| w.wants_focus());
        if on != self.typing && !(on && crate::overlay::game_screen().is_some()) {
            self.typing = on;
            crate::overlay::set_focusable(self.panel.hwnd, on);
            self.panel.redraw();
        }
    }

    /// The notch picked up: a normal card under the cursor, no size jump left for the move loop to fight.
    fn unnotch_for_drag(&mut self) {
        self.notch = false;
        self.hover = false;
        self.grow = 0.0;
        self.big = false;
        crate::overlay::keep_on_top(self.panel.hwnd, self.item.widget == "media");
        crate::overlay::mark_notch(self.panel.hwnd, false);
        self.release_notch(self.tile);
    }

    pub fn draw(&mut self, style: &Style, data: &Data) -> Frame {
        if self.desk {
            return self.draw_desk(style, data);
        }
        if self.notch {
            return self.draw_notch(style, data);
        }
        let (widget, span) = (&mut self.widget, self.item.span);
        // « Ambiance Musique » on a solid theme: the card shows the blurred cover, like the bar behind its tiles.
        let cover = self.cover.clone();
        let radius = self.panel.radius;
        let big = self.big;
        let mut toggle = false;
        let frame = self.panel.draw(style, data, |ui, r| {
            if let Some(c) = cover.as_deref() {
                ui.picture_blurred(&crate::island::cover_key(c), c, r, radius, 4.0);
            }
            if !(big && widget.expanded(ui, r)) {
                widget.tile(ui, r, span);
            }
            toggle = std::mem::take(&mut ui.toggle_flyout);
        });
        // A click on the media card switches between the bar tile and the large player.
        if toggle && self.item.widget == "media" {
            self.big = !self.big;
            let c = if self.big { (BIG.0, BIG.1) } else { card(&self.item, &style.size) };
            self.panel.radius = if self.big { 22.0 } else { (c.1 * 0.36).round() };
            self.panel.resize(c);
            self.panel.redraw();
        }
        frame
    }

    /// The notch. Closed: a small pill with the live activity (playing cover, unread count, battery). Open (under the
    /// cursor, unless locked): a panel with its header (tabs, battery, lock, Settings) and every page side by side,
    /// or the file shelf on the second tab.
    fn draw_notch(&mut self, style: &Style, data: &Data) -> Frame {
        use crate::ui::paint::Align;
        use crate::widgets::data::{flag, list, text};
        use crate::widgets::ui::glyph;
        // Again at each frame: winit rewrites the styles from its own flags. Nothing is written when it is already so.
        if self.locked && self.padlock.is_none() {
            self.padlock = Some(Padlock::watch(&self.panel));
        }
        let over = self.padlock.as_ref().map_or(AWAY, |l| l.over.load(Ordering::Relaxed));
        crate::overlay::set_click_through(self.panel.hwnd, self.locked && over != ON_BUTTON);
        if self.locked && over != ON_BUTTON {
            // No event tells that the cursor left the button, or let go beside it.
            self.panel.input = Default::default();
            let turned = WHEEL.swap(0, Ordering::Relaxed);
            if let (true, Some(p), Some(r)) = (over == ON_NOTCH && turned != 0, crate::overlay::cursor(), crate::overlay::actual_rect(self.panel.hwnd)) {
                let s = self.panel.scale as f32;
                self.panel.input.cursor = ((p.0 - r.left) as f32 / self.panel.sx() as f32, (p.1 - r.top) as f32 / s);
                self.panel.input.wheel = turned as f32 / 120.0;
            }
        }
        // Eases toward its hover size (~180 ms), snaps with reduced motion.
        let now = Instant::now();
        let dt = now.duration_since(self.step_at).as_secs_f32().min(0.05);
        self.step_at = now;
        let on_keys = self.grow < 0.2 && [self.keys, self.call_key].iter().any(|k| crate::widgets::ui::inside(*k, self.panel.input.cursor));
        // Hidden, it comes back as a pill first: its track buttons can be reached.
        let target = if self.drag_page.is_some() || self.typing || (notch_opens(self.hover, self.clicked, self.over_game()) && !self.locked && !on_keys && !self.quiet && self.away < 0.2) { 1.0 } else { 0.0 };
        let opening = self.grow == 0.0 && target == 1.0;
        if self.notch && !self.over_game() && (opening || self.grow == 1.0 && target == 0.0) {
            sfx::play(if opening { Sfx::Open } else { Sfx::Close });
        }
        self.grow = if crate::motion::reduced() { target } else { self.grow + (target - self.grow) * (1.0 - (-dt * 18.0).exp()) };
        if (self.grow - target).abs() < 0.01 {
            self.grow = target;
        }
        let dictating = crate::dictation::on(data);
        let off = if self.auto_hide && notch_hides(self.hover || over != AWAY, dictating, target == 1.0 || self.grow > 0.2) { 1.0 } else { 0.0 };
        let was = self.away;
        self.away = if crate::motion::reduced() { off } else { self.away + (off - self.away) * (1.0 - (-dt * 18.0).exp()) };
        if (self.away - off).abs() < 0.01 {
            self.away = off;
        }
        // Its edge and shadow would still show under the top of the screen.
        self.panel.opacity = if self.away == 1.0 { 0.0 } else { 1.0 };
        // Also just back: the cursor on it opens it on the next frame.
        let easing = self.grow != target || self.away != off || self.away != was;
        // Lyrics (same LRCLIB lines as the floating player and the wide media tile): the sung line in the closed pill.
        let m = data.get("media:state");
        let mut ask = None;
        let mut line: Option<(Line, i64, f32, Option<i64>)> = None;
        if style.settings.show_lyrics && !text(m, "title").is_empty() {
            let key = crate::widgets::act::lyrics_key(text(m, "artist"), text(m, "title"));
            if key != self.lyrics_asked {
                self.lyrics_asked = key.clone();
                let dur_ms = crate::widgets::data::num(m, "durationMs").unwrap_or(0.0).round() as i64;
                ask = Some(Act::Lyrics(text(m, "artist").into(), text(m, "title").into(), text(m, "album").into(), dur_ms, text(m, "sourceApp").into()));
            }
            if let Some(lines) = data.lyrics(&key) {
                if !lines.is_empty() {
                    let pos = crate::widgets::media::live_position(m, crate::widgets::media::now_ms());
                    let i = current(lines, pos);
                    let next = lines.get(i.map_or(0, |i| i + 1)).map(|n| n.0 - pos);
                    line = Some(match i.map(|i| (lines[i].clone(), progress(lines, i, pos))) {
                        Some((l, p)) if !l.1.is_empty() => (l, pos, p, next),
                        _ => (Line(0, "♪".into(), Vec::new()), pos, 1.0, next),
                    });
                }
            }
        }
        self.sings = line.is_some();
        let cur = line.as_ref().map(|l| l.0.1.clone()).unwrap_or_default();
        if cur != self.lyric_on {
            self.lyric_prev = std::mem::replace(&mut self.lyric_on, cur);
            self.lyric_at = Some(now);
        }
        // 0 -> 1 over 320 ms, eased out (cubic); whole at once with reduced motion.
        let slide = match self.lyric_at {
            Some(at) if !crate::motion::reduced() => (at.elapsed().as_secs_f32() / 0.32).min(1.0),
            _ => 1.0,
        };
        let slide = 1.0 - (1.0 - slide).powi(3);
        let prev_line = (slide < 1.0).then(|| self.lyric_prev.clone()).filter(|l| !l.is_empty());
        // A call (any app on the microphone: Discord, Teams, Zoom): its time and a mute switch in the closed pill.
        let mic = data.get("mic");
        let in_call = !list(mic, "inUse").is_empty();
        if in_call != self.call.is_some() {
            self.call = in_call.then(Instant::now);
        }
        self.layout_notch(style.size);
        let charge = self.charge(data);
        let (g, locked, tab) = (self.grow, self.locked, self.tab);
        let (auto_hide, lift) = (self.auto_hide, self.rest.1 * self.away);
        let playing = text(m, "status") == "Playing";
        let thumb = text(m, "thumbnail").to_string();
        let unread = list(data.get("notifications"), "notes").len();
        let call = self.call.map(|t| (t.elapsed().as_secs_f64(), flag(mic, "muted")));
        let mut call_key = [0.0; 4];
        let (mut extra_w, mut lock_at) = (0.0, [0.0; 4]);
        let names: Vec<String> = self.items().into_iter().map(|it| it.widget).collect();
        let (drag, slot_h) = (self.drag_page, self.slot_h);
        let keys_page = self.keys_page;
        let mut slot_ws: Vec<f32> = Vec::new();
        let mut used_h = SLOT_H;
        let tile_h = crate::widgets::tile_height(style.size);
        let span = self.item.span;
        let spans: Vec<crate::widgets::Span> = std::iter::once(span).chain(self.pages.iter().map(|p| p.0.span)).collect();
        let (widget, pages, shelf, vol, levels) = (&mut self.widget, &mut self.pages, &mut self.shelf, &mut self.vol, &mut self.levels);
        let mut scrolled = false;
        let mut slots: Vec<[f32; 4]> = Vec::new();
        let mut keys = [0.0; 4];
        let mut skips = [[0.0; 4]; 4];
        // Once shown the track buttons stay: between two tracks the player is empty for a moment, and the notch opened under the click.
        let has_media = !text(m, "title").is_empty() || !thumb.is_empty() || self.keys[2] > 0.0;
        // The heart's room in the closed notch, for a player that has one.
        let loved = if has_media && m["liked"].is_boolean() { 22.0 } else { 0.0 };
        WHEEL_ON.store(has_media, Ordering::Relaxed);
        let (mut lock_hit, mut eye_hit, mut tab_hit, mut settings) = (false, false, None, false);
        let mut frame = self.panel.draw(style, data, |ui, r| {
            // The top TUCK px are above the screen.
            let r = [r[0], r[1] + TUCK - lift, r[2], r[3] - TUCK + lift];
            let cx = ui.cx;
            // The wheel on the pill, or on the open notch's header, turns the music (its pages go first, below).
            let band = if g < 0.85 { r } else { [r[0], r[1], r[2], HEAD_H] };
            scrolled = has_media && vol.wheel(ui, band, m);
            slot_ws = std::iter::once(&**widget).chain(pages.iter().map(|p| &*p.1)).enumerate().map(|(i, w)| slot_w(&names[i], w, cx)).collect();
            // The bar's ink: white on dark bars, near black on Frost White.
            let white = cx.theme.text;
            let muted = cx.theme.muted;
            let tint = |a: f32| [white[0], white[1], white[2], white[3] * a];
            // The battery chip: glyph + percent, `w` wide, centred on `cy`.
            let battery = |ui: &mut Ui, x: f32, cy: f32| {
                if let Some((pct, charging)) = charge {
                    let s = json!({ "batteryPercent": pct, "charging": charging });
                    ui.glyph(crate::widgets::system::battery_glyph(Some(&s)), 14.0, x + 8.0, cy, crate::widgets::devices::ring_color(pct, charging));
                    ui.label_ltr(&format!("{}%", pct.clamp(0.0, 100.0).round()), 11.0, 600, x + 18.0, BATT_W - 18.0, cy, Align::Start, white);
                }
            };
            // The time and its chip's width: measured on zeros, so the pill keeps its size from one minute to the next.
            let time = cx.settings.notch_clock.then(|| crate::widgets::format::time(cx.lang, &cx.settings.time_format, &cx.now));
            let time_w = time.as_ref().map_or(0.0, |t| ui.measure(&t.replace(|c: char| c.is_ascii_digit(), "0"), 11.0, 600).ceil() + 12.0);
            if time.is_some() {
                ui.wake_in(crate::widgets::to_next_minute(cx));
            }
            // Just turned: the music's level, its speaker, a bar and the percent.
            let level = |ui: &mut Ui, v: f64, x0: f32, w: f32, cy: f32| {
                let pw = 34.0;
                ui.glyph(crate::widgets::audio::speaker(v, false), 12.0, x0 + 7.0, cy, white);
                let bar = [x0 + 20.0, cy - 2.0, w - 20.0 - pw - 4.0, 4.0];
                ui.quad(Quad::new(bar[0], bar[1], bar[2], bar[3], tint(0.18)).radius(2.0));
                ui.quad(Quad::new(bar[0], bar[1], bar[2] * (v as f32 / 100.0).clamp(0.0, 1.0), bar[3], cx.theme.accent).radius(2.0));
                ui.label_ltr(&format!("{}%", v.round()), 11.0, 600, x0 + w - pw, pw, cy, Align::End, white);
                ui.wake_in(0.1);
            };
            if g < 0.2 {
                // Closed: the playing cover at the start, unread notifications and the battery at the end.
                let cy = r[1] + r[3] / 2.0;
                if has_media {
                    // Back, the cover (play / pause), forward: they work without opening the notch, and locked.
                    let (back, fwd) = ([ui.at(r, 4.0, 22.0), cy - 11.0, 22.0, 22.0], [ui.at(r, 52.0, 22.0), cy - 11.0, 22.0, 22.0]);
                    if ui.icon_button(back, glyph::PREV, 10.0, white, None) {
                        ui.act(Act::Media(MediaCommand::Previous));
                    }
                    if ui.icon_button(fwd, glyph::NEXT, 10.0, white, None) {
                        ui.act(Act::Media(MediaCommand::Next));
                    }
                    let love = [ui.at(r, 76.0, 22.0), cy - 11.0, 22.0, 22.0];
                    crate::widgets::media::heart(ui, love, 10.0, m, white);
                    keys = [ui.at(r, 0.0, 78.0 + loved), r[1], 78.0 + loved, r[3]];
                    let art = [ui.at(r, 28.0, 20.0), cy - 10.0, 20.0, 20.0];
                    let toggle = [ui.at(r, 27.0, 22.0), cy - 11.0, 22.0, 22.0];
                    skips = [back, toggle, fwd, if loved > 0.0 { love } else { [0.0; 4] }];
                    if thumb.is_empty() || !ui.picture(&crate::island::cover_key(&thumb), &thumb, art, true, 6.0) {
                        ui.music_note(art, muted);
                    }
                    if ui.hovered(toggle) {
                        ui.quad(Quad::new(art[0], art[1], art[2], art[3], [0.0, 0.0, 0.0, 0.5]).radius(6.0));
                        ui.glyph(if playing { glyph::PAUSE } else { glyph::PLAY }, 10.0, art[0] + 10.0, cy, [1.0, 1.0, 1.0, 1.0]);
                    }
                    if ui.clicked(toggle) {
                        ui.act(Act::Media(MediaCommand::TogglePlayPause));
                    }
                    if playing {
                        // Three still bars: the track plays (no animation: the notch never redraws on its own).
                        for (i, h) in [7.0f32, 11.0, 8.0].into_iter().enumerate() {
                            let bx = ui.at(r, 82.0 + loved + i as f32 * 4.0, 2.5);
                            ui.quad(Quad::new(bx, cy - h / 2.0, 2.5, h, cx.theme.accent).radius(1.25));
                        }
                    }
                }
                extra_w += loved;
                let mut end = r[2] - 8.0;
                let lyric_end = end - if charge.is_some() { BATT_W } else { 0.0 } - if call.is_some() { CALL_W } else { 0.0 } - if unread > 0 { 34.0 } else { 0.0 } - if has_media { time_w } else { 0.0 } - if dictating { crate::dictation::CHIP_W } else { 0.0 } - 8.0;
                // In the middle, or before the chips when they reach it.
                lock_at = [ui.at(r, ((r[2] - PADLOCK) / 2.0).min(lyric_end - PADLOCK), PADLOCK), cy - PADLOCK / 2.0, PADLOCK, PADLOCK];
                // The padlock takes the sung line's place under the cursor.
                let padlock = locked && vol.level().is_none() && (over != AWAY || line.is_none());
                if let Some(v) = vol.level() {
                    // In the line's place, and the padlock's for that moment.
                    let x = loved + if playing { 100.0 } else { 84.0 };
                    let w = (lyric_end - x).max(60.0);
                    level(ui, v, ui.at(r, x, w), w, cy);
                } else if let Some((l, pos, p, next)) = line.as_ref().filter(|_| !padlock) {
                    // The sung line, lit as it is sung; too long, it slides across its time (the media tile's way).
                    let x = loved + if playing { 100.0 } else { 84.0 };
                    let w = (lyric_end - x).max(20.0);
                    let x0 = ui.at(r, x, w);
                    let size = 12.0;
                    let full_w = ui.measure(&l.1, size, 700);
                    let t = sung(l, *pos, |s| ui.measure(s, size, 700));
                    let lx = if full_w > w {
                        let off = (full_w - w) * ((p - 0.15) / 0.7).clamp(0.0, 1.0);
                        if widgets::caret::is_rtl(&l.1) { x0 + w - full_w + off } else { x0 - off }
                    } else if cx.rtl {
                        x0 + w - full_w
                    } else {
                        x0
                    };
                    let drop = 14.0;
                    ui.clipped([x0, r[1], w, r[3]], |ui| {
                        // The old line leaves downward, the new one comes down from the top.
                        if let Some(old) = &prev_line {
                            let ox = if cx.rtl { x0 + w - ui.measure(old, size, 700).min(w) } else { x0 };
                            ui.label_ltr(old, size, 700, ox, w, cy + drop * slide, Align::Start, tint(1.0 - slide));
                        }
                        ui.karaoke(&l.1, size, 700, lx, cy - drop * (1.0 - slide), tint(slide), t);
                    });
                    if slide < 1.0 {
                        ui.wake_in(1.0 / 60.0);
                    }
                    if playing {
                        if t < 1.0 || full_w > w {
                            ui.wake_in(1.0 / 30.0);
                        } else if let Some(n) = next {
                            ui.wake_in(((*n).max(30) as f32) / 1000.0);
                        }
                    }
                }
                if padlock && ui.icon_button(lock_at, glyph::LOCK, 11.0, if over == AWAY { muted } else { white }, None) {
                    lock_hit = true;
                }
                if charge.is_some() {
                    end -= BATT_W;
                    battery(ui, ui.at(r, end, BATT_W), cy);
                }
                if let Some(t) = &time {
                    // Beside a track the pill grows by the time; with none it takes the empty start.
                    let off = if has_media { end - time_w } else { 14.0 };
                    ui.label(t, 11.0, 600, ui.at(r, off, time_w), time_w, cy, Align::Start, white);
                    if has_media {
                        end = off;
                        extra_w += time_w;
                    }
                }
                if dictating {
                    end -= crate::dictation::CHIP_W;
                    extra_w += crate::dictation::CHIP_W;
                    crate::dictation::chip(ui, ui.at(r, end, crate::dictation::CHIP_W), cy);
                }
                if let Some((secs, muted)) = call {
                    end -= CALL_W;
                    let b = [ui.at(r, end, CALL_W), cy - 11.0, CALL_W, 22.0];
                    call_key = [b[0], r[1], CALL_W, r[3]];
                    if ui.hovered(b) {
                        ui.quad(Quad::new(b[0], b[1], b[2], b[3], tint(0.12)).radius(11.0));
                    }
                    let (mic_glyph, color) = if muted { ('\u{EC54}', crate::widgets::ui::RED) } else { (glyph::MIC, crate::widgets::ui::GREEN) };
                    ui.glyph(mic_glyph, 12.0, b[0] + 14.0, cy, color);
                    ui.label_ltr(&crate::widgets::format::clock(secs), 11.0, 600, b[0] + 24.0, CALL_W - 28.0, cy, Align::Start, white);
                    if ui.clicked(b) {
                        ui.act(Act::MicMute(!muted));
                    }
                    ui.wake_in(1.0 - (secs.fract() as f32));
                }
                if unread > 0 {
                    end -= 34.0;
                    let x = ui.at(r, end, 34.0);
                    ui.glyph(glyph::BELL, 12.0, x + 8.0, cy, white);
                    ui.label_ltr(&unread.min(99).to_string(), 11.0, 600, x + 16.0, 18.0, cy, Align::Start, white);
                }
            } else if g > 0.85 {
                // Header: the two tabs, then battery, lock and Settings at the end.
                let hy = r[1] + 8.0 + 12.0;
                let tabs = [('\u{E80F}', cx.t("settings.tab.widgets")), (glyph::FOLDER, cx.t("widget.shelf.name"))];
                let mut x = PAD;
                for (i, (g, label)) in tabs.into_iter().enumerate() {
                    let w = ui.measure(label, 12.0, 600) + 36.0;
                    let b = [ui.at(r, x, w), hy - 12.0, w, 24.0];
                    let on = tab == i;
                    if on {
                        ui.quad(Quad::new(b[0], b[1], w, 24.0, tint(0.12)).radius(12.0));
                    }
                    ui.glyph(g, 12.0, ui.at(b, 10.0, 12.0) + 6.0, hy, if on { white } else { muted });
                    ui.label(label, 12.0, 600, ui.at(b, 26.0, w - 30.0), w - 30.0, hy, Align::Start, if on { white } else { muted });
                    if ui.clicked(b) {
                        tab_hit = Some(i);
                    }
                    x += w + 4.0;
                }
                let mut end = r[2] - PAD;
                end -= 24.0;
                if ui.icon_button([ui.at(r, end, 24.0), hy - 12.0, 24.0, 24.0], glyph::SETTINGS, 13.0, muted, None) {
                    settings = true;
                }
                end -= 26.0;
                if ui.icon_button([ui.at(r, end, 24.0), hy - 12.0, 24.0, 24.0], glyph::UNLOCK, 12.0, muted, None) {
                    lock_hit = true;
                }
                // The eye: crossed out, the notch hides while the cursor is not on it.
                end -= 26.0;
                let (eye, color, lit) = if auto_hide { (glyph::EYE_OFF, white, Some(tint(0.12))) } else { (glyph::EYE, muted, None) };
                if ui.icon_button([ui.at(r, end, 24.0), hy - 12.0, 24.0, 24.0], eye, 13.0, color, lit) {
                    eye_hit = true;
                }
                // The speaker: every app's own volume in place of the pages, lit while shown.
                end -= 26.0;
                let on = tab == 2;
                if ui.icon_button([ui.at(r, end, 24.0), hy - 12.0, 24.0, 24.0], glyph::VOLUME[3], 13.0, if on { white } else { muted }, on.then_some(tint(0.12))) {
                    tab_hit = Some(if on { 0 } else { 2 });
                }
                if charge.is_some() {
                    end -= BATT_W + 4.0;
                    battery(ui, ui.at(r, end, BATT_W), hy);
                }
                if let Some(t) = &time {
                    end -= time_w + 4.0;
                    ui.label(t, 11.0, 600, ui.at(r, end, time_w), time_w, hy, Align::Start, white);
                }
                if dictating {
                    end -= crate::dictation::CHIP_W + 4.0;
                    crate::dictation::chip(ui, ui.at(r, end, crate::dictation::CHIP_W), hy);
                }
                if let Some(v) = vol.level() {
                    let w = (end - x - 16.0).min(160.0);
                    if w >= 90.0 {
                        level(ui, v, ui.at(r, end - w - 8.0, w), w, hy);
                    }
                }
                let top = r[1] + HEAD_H;
                if tab == 1 {
                    shelf.flyout(ui, [r[0] + PAD, top, r[2] - 2.0 * PAD, slot_h]);
                } else if tab == 2 {
                    let apps = cx.data.get("mixer");
                    let apps = apps.as_array().map_or(&[][..], Vec::as_slice);
                    let w = r[2] - 2.0 * PAD;
                    ui.label(&cx.t("volume.apps").to_uppercase(), cx.size.small - 1.0, 600, ui.at(r, PAD, w), w, top + 6.0, Align::Start, cx.theme.faint);
                    let list = top + 18.0;
                    if apps.is_empty() {
                        ui.label(cx.t("volume.noApps"), cx.size.small, 400, ui.at(r, PAD, w), w, list + 12.0, Align::Start, muted);
                    }
                    let rows = crate::widgets::audio::APP_ROW * 6.0;
                    let h = crate::widgets::audio::app_rows(ui, [r[0] + PAD - 4.0, list, w + 8.0, rows], apps, levels, 7);
                    used_h = 18.0 + h.max(crate::widgets::audio::APP_ROW) + PAD;
                } else {
                    // Every page side by side, as large as it goes: its large view, else its flyout view (the row grows to
                    // the tallest, up to `SLOT_MAX_H`), else its tile, centred. A page is dragged along the row.
                    let typed = ui.keys();
                    let mut x = PAD;
                    let all = std::iter::once(widget).chain(pages.iter_mut().map(|p| &mut p.1));
                    for (i, w) in all.enumerate() {
                        ui.input.keys = if keys_page == Some(i) { typed.clone() } else { Vec::new() };
                        let sw = slot_ws[i];
                        let s = [ui.at(r, x, sw), top, sw, slot_h];
                        if drag == Some(i) {
                            ui.quad(Quad::new(s[0] - 6.0, s[1], sw + 12.0, slot_h, tint(0.08)).radius(14.0));
                        } else if i > 0 && drag != Some(i - 1) {
                            let sep = ui.at(r, x - GAP / 2.0, 1.0);
                            ui.quad(Quad::new(sep, top + 16.0, 1.0, slot_h - 32.0, tint(0.10)));
                        }
                        if has_large_view(&names[i]) {
                            let big = [s[0], top + ((slot_h - SLOT_H) / 2.0).round(), sw, SLOT_H];
                            if !w.expanded(ui, big) {
                                w.tile(ui, [s[0], top + (slot_h - tile_h) / 2.0, sw, tile_h], spans[i]);
                            }
                        } else if w.flyout_width(cx).is_some() {
                            let h = ui.clipped(s, |ui| w.flyout(ui, [s[0], top, sw, SLOT_MAX_H]));
                            used_h = used_h.max(h);
                        } else {
                            w.tile(ui, [s[0], top + (slot_h - tile_h) / 2.0, sw, tile_h], spans[i]);
                        }
                        slots.push(s);
                        x += sw + GAP;
                    }
                    ui.input.keys.clear();
                }
                // No page took the wheel (a list, a slider): the music gets it, and the notch stays open.
                if has_media && vol.wheel(ui, r, m) {
                    ui.wake_in(0.0);
                }
            }
            // No flyout opens from the notch.
            ui.toggle_flyout = false;
            ui.close_flyout = false;
        });
        self.slots = slots;
        self.keys = keys;
        self.call_key = call_key;
        if g < 0.2 && extra_w != self.extra_w {
            self.extra_w = extra_w;
            self.panel.redraw();
        }
        self.quiet |= scrolled;
        if let Some(l) = &self.padlock {
            let (r, s, sx) = (self.panel.card_rect(), self.panel.scale as f32, self.panel.sx() as f32);
            let (top, h) = (r[1] + TUCK, r[3] - TUCK);
            // Still closing, or hidden: nothing to click.
            let [lock, back, toggle, fwd, love, call] = if g == 0.0 && self.away == 0.0 { [lock_at, skips[0], skips[1], skips[2], skips[3], call_key] } else { [[0.0; 4]; 6] };
            *l.rects.lock() = [[r[0], top, r[2], h.max(PEEK)], lock, back, toggle, fwd, love, call].map(|[x, y, w, h]| [x * sx, y * s, w * sx, h * s]);
        }
        // The open notch takes the size its pages asked for (next frame).
        let used_h = if g > 0.85 && tab != 1 { used_h.clamp(if tab == 2 { 0.0 } else { SLOT_H }, SLOT_MAX_H).round() } else { self.slot_h };
        if slot_ws != self.slot_ws || used_h != self.slot_h {
            (self.slot_ws, self.slot_h) = (slot_ws, used_h);
            self.panel.redraw();
        }
        if opening {
            for w in std::iter::once(&mut self.widget).chain(self.pages.iter_mut().map(|p| &mut p.1)) {
                w.opened(&mut frame.acts);
            }
        }
        if let Some(t) = tab_hit.filter(|&t| t != self.tab) {
            self.tab = t;
            if t == 1 {
                self.shelf.opened(&mut frame.acts);
            }
            if t == 2 {
                frame.acts.push(Act::Poke(Need::Mixer));
            }
            self.panel.redraw();
        }
        if let Some(a) = ask {
            frame.acts.push(a);
        }
        if lock_hit {
            self.set_locked(!self.locked);
            // Just unlocked, the cursor is on it: it does not hide under the click.
            self.hover = self.auto_hide && !self.locked;
        }
        self.auto_hide ^= eye_hit;
        if settings {
            frame.acts.push(crate::widgets::Act::LucentSettings);
        }
        frame.moving |= easing;
        if self.away == 1.0 {
            // Out of sight: no frame for the sung line or the clock.
            frame.wake = None;
        }
        self.sync_keyboard();
        frame
    }
}

impl Pinned {
    /// A desktop card: the widget's flyout view (the photo frame: its picture), the card sized to what it drew.
    fn draw_desk(&mut self, style: &Style, data: &Data) -> Frame {
        let widget = &mut self.widget;
        let photo = self.item.widget == "media-frame";
        let cover = self.cover.clone();
        let radius = self.panel.radius;
        let mut want = None;
        let frame = self.panel.draw(style, data, |ui, r| {
            if let Some(c) = cover.as_deref() {
                ui.picture_blurred(&crate::island::cover_key(c), c, r, radius, 4.0);
            }
            if photo {
                widget.tile(ui, r, crate::widgets::Span::Two);
            } else {
                want = Some(desk_flyout(widget.as_mut(), ui, r));
            }
            // No flyout to open or close here.
            ui.toggle_flyout = false;
            ui.close_flyout = false;
        });
        if let Some(c) = want.filter(|c| (c.0 - self.panel.card.0).abs() > 0.5 || (c.1 - self.panel.card.1).abs() > 0.5) {
            self.save_at = Some(Instant::now() + Duration::from_millis(80));
            self.panel.resize(c);
            self.panel.redraw();
        }
        self.sync_keyboard();
        frame
    }
}

fn desk_flyout(widget: &mut dyn DockWidget, ui: &mut widgets::ui::Ui, r: [f32; 4]) -> (f32, f32) {
    // The initial 320 px card is only a placeholder. Measure at the final content width.
    let w = widget.flyout_width(ui.cx).unwrap_or(320.0);
    let h = widget.flyout(ui, [r[0] + DESK_PAD, r[1] + DESK_PAD, w, 2000.0]);
    (w + 2.0 * DESK_PAD, (h + 2.0 * DESK_PAD).max(64.0).round())
}

/// The cursor opens the notch; over a game it takes a click, as the top edge is where one pushes the camera up.
fn notch_opens(hover: bool, clicked: bool, over_game: bool) -> bool {
    hover && (clicked || !over_game)
}

/// The notch with its eye crossed out goes, but not under the cursor, while open, or during a dictation: its chip there is
/// the only sign that the microphone is on.
fn notch_hides(on_it: bool, dictating: bool, open: bool) -> bool {
    !on_it && !dictating && !open
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_notch_hides_only_when_nothing_needs_it() {
        assert!(notch_hides(false, false, false));
        assert!(!notch_hides(true, false, false), "the cursor is on it");
        assert!(!notch_hides(false, true, false), "the microphone is on");
        assert!(!notch_hides(false, false, true), "a page is being typed in or dragged");
        // Locked and hidden, the strip left at the top edge still answers the cursor.
        let mut rects = [[0.0; 4]; 7];
        rects[0] = [100.0, 0.0, 230.0, PEEK];
        assert_eq!((zone(&rects, (215.0, 0.0)), zone(&rects, (215.0, 16.0))), (ON_NOTCH, AWAY));
    }

    #[test]
    fn a_locked_notch_takes_the_mouse_on_its_buttons_only() {
        let rects = [[100.0, 0.0, 230.0, 32.0], [203.0, 4.0, 24.0, 24.0], [104.0, 5.0, 22.0, 22.0], [127.0, 5.0, 22.0, 22.0], [152.0, 5.0, 22.0, 22.0], [176.0, 5.0, 10.0, 22.0], [270.0, 0.0, 64.0, 32.0]];
        assert_eq!(zone(&rects, (215.0, 16.0)), ON_BUTTON);
        assert_eq!(zone(&rects, (115.0, 16.0)), ON_BUTTON, "back");
        assert_eq!(zone(&rects, (163.0, 16.0)), ON_BUTTON, "forward");
        assert_eq!(zone(&rects, (139.0, 16.0)), ON_BUTTON, "play / pause on the cover");
        assert_eq!(zone(&rects, (190.0, 16.0)), ON_NOTCH, "the sung line");
        assert_eq!(zone(&rects, (215.0, 1.0)), ON_NOTCH, "above the padlock");
        assert_eq!(zone(&rects, (90.0, 16.0)), AWAY);
        assert_eq!(zone(&rects, (300.0, 16.0)), ON_BUTTON, "the call chip");
        assert_eq!(zone(&[[0.0; 4]; 7], (0.0, 0.0)), AWAY, "not laid out yet");
    }

    #[cfg(windows)]
    #[test]
    fn the_locked_pill_takes_the_wheel_only_with_a_track() {
        use windows::Win32::UI::WindowsAndMessaging::{MSLLHOOKSTRUCT, WM_MOUSEWHEEL};
        let turn = |delta: i16| {
            let e = MSLLHOOKSTRUCT { mouseData: (delta as u16 as u32) << 16, ..Default::default() };
            unsafe { wheel_hook(0, WPARAM(WM_MOUSEWHEEL as usize), LPARAM(&raw const e as isize)) }.0
        };
        WHEEL_ON.store(false, Ordering::Relaxed);
        turn(120);
        assert_eq!(WHEEL.swap(0, Ordering::Relaxed), 0, "no track: the window behind scrolls");
        WHEEL_ON.store(true, Ordering::Relaxed);
        assert_eq!((turn(-120), turn(-120)), (1, 1));
        assert_eq!(WHEEL.swap(0, Ordering::Relaxed), -240, "two notches down");
    }

    #[test]
    fn over_a_game_the_notch_opens_on_a_click_only() {
        assert!(notch_opens(true, false, false));
        assert!(!notch_opens(true, false, true), "the cursor pushing the camera up");
        assert!(notch_opens(true, true, true));
        assert!(!notch_opens(false, true, true), "the cursor left");
    }
    use crate::widgets::Span;

    struct Fixed;
    impl crate::dock::Measure for Fixed {
        fn measure(&mut self, _: &str, _: lucent_render::TextStyle) -> [f32; 2] {
            [49.0, 16.0]
        }
        fn has_icons(&self) -> bool {
            true
        }
    }

    fn with_ui(f: impl FnOnce(&mut widgets::ui::Ui)) {
        let parts = widgets::CxParts {
            settings: &Default::default(),
            theme: &crate::ui::theme::theme("dark", ""),
            size: &crate::ui::theme::size("medium"),
            lang: Lang::En,
            now: chrono::Local::now(),
            card_radius: 14.0,
            icons: &Default::default(),
            pictures: &Default::default(),
        };
        let data = Data::default();
        let cx = parts.cx(&data, "desk-calendar");
        let mut p = crate::ui::paint::Painter::new(1.0, (366.0, 246.0));
        f(&mut widgets::ui::Ui::new(&mut p, &mut Fixed, &mut Default::default(), &mut Vec::new(), &cx, 1.0));
    }

    /// The notch with the time and a dictation, drawn by the real renderer in windows that are never shown:
    /// `LUCENT_SHOTS=<folder> cargo test -p lucent-app shots_of_the_notch -- --ignored --nocapture`.
    #[cfg(windows)]
    #[test]
    #[ignore = "needs a GPU and LUCENT_SHOTS"]
    fn shots_of_the_notch() {
        #[cfg(windows)]
        use winit::platform::windows::EventLoopBuilderExtWindows;
        struct App;
        impl winit::application::ApplicationHandler for App {
            fn window_event(&mut self, _: &ActiveEventLoop, _: winit::window::WindowId, _: WindowEvent) {}
            fn resumed(&mut self, event_loop: &ActiveEventLoop) {
                let dir = std::path::PathBuf::from(std::env::var("LUCENT_SHOTS").expect("LUCENT_SHOTS"));
                let mut gpus = Vec::new();
                let size = crate::ui::theme::size("medium");
                let now = chrono::Utc::now().timestamp_millis();
                let song = json!({ "available": true, "title": "Blue", "artist": "Yone", "status": "Playing", "positionMs": 0, "durationMs": 200_000, "canSeek": true, "canNext": true, "canPrevious": true, "liked": true });
                let talk = |phase: &str| json!({ "phase": phase, "since": now - 7_000 });
                // Name, theme, language, clock, locked, open, topics.
                let cases = [
                    ("idle", "black", Lang::Fr, "auto", false, false, vec![]),
                    ("idle-12h", "beige", Lang::En, "12h", false, false, vec![]),
                    ("idle-ar", "black", Lang::Ar, "12h", true, false, vec![]),
                    ("song", "black", Lang::Fr, "auto", false, false, vec![("media:state", song.clone())]),
                    ("song-ar", "black", Lang::Ar, "12h", false, false, vec![("media:state", song.clone())]),
                    ("talk", "black", Lang::Fr, "auto", false, false, vec![("dictation", talk("recording"))]),
                    ("talk-light", "frost", Lang::En, "12h", false, false, vec![("dictation", talk("recording"))]),
                    ("talk-song-locked", "black", Lang::En, "12h", true, false, vec![("media:state", song.clone()), ("dictation", talk("recording"))]),
                    ("talk-song-ar", "black", Lang::Ar, "12h", true, false, vec![("media:state", song.clone()), ("dictation", talk("recording"))]),
                    ("text", "black", Lang::Fr, "auto", false, false, vec![("dictation", talk("transcribing"))]),
                    ("open", "black", Lang::Fr, "auto", false, true, vec![("media:state", song.clone())]),
                    ("eye-open", "black", Lang::Fr, "auto", false, true, vec![("media:state", song.clone())]),
                    ("eye-sliding", "black", Lang::Fr, "auto", false, false, vec![("media:state", song.clone())]),
                    ("eye-hidden", "black", Lang::Fr, "auto", false, false, vec![("media:state", song.clone())]),
                    ("eye-talk", "black", Lang::Fr, "auto", false, false, vec![("dictation", talk("recording"))]),
                    ("open-talk", "black", Lang::De, "12h", false, true, vec![("media:state", song), ("dictation", talk("recording"))]),
                ];
                for (name, theme, lang, clock, locked, open, topics) in cases {
                    let settings = lucent_core::storage::settings::Settings { theme: theme.into(), time_format: clock.into(), ..Default::default() };
                    let theme = crate::ui::theme::theme(theme, "");
                    let style = Style { settings: &settings, theme: &theme, size: &size, lang };
                    let mut data = Data::default();
                    data.apply("batteries", json!([{ "name": "Mouse", "battery": 80 }]));
                    for (t, v) in topics {
                        data.apply(t, v);
                    }
                    let item = Item { instance: NOTCH_MEDIA.into(), widget: "media".into(), span: Span::Two };
                    let mut p = Pinned::new(event_loop, &mut gpus, &Saved { item, pos: (0, 0), notch: true, desk: false, pages: vec![hub()], locked: false }, &size, lang, false).unwrap();
                    p.pc_battery = false;
                    p.locked = locked;
                    p.padlock = locked.then(|| Arc::new(Padlock { over: AtomicU8::new(AWAY), rects: Default::default() }));
                    p.auto_hide = name.starts_with("eye");
                    p.away = match name { "eye-sliding" => 0.5, "eye-hidden" => 1.0, _ => 0.0 };
                    for _ in 0..4 {
                        (p.hover, p.grow) = (open, if open { 1.0 } else { 0.0 });
                        p.draw(&style, &data);
                    }
                    p.panel.shot = Some(dir.join(format!("notch-{name}.png")));
                    p.draw(&style, &data);
                    // The chip stays out of the track's buttons and bars.
                    println!("{name}: pill {} px, extra {}", p.rest.0, p.extra_w);
                }
                // The song's heart on the other players: floating (small, large) and the card.
                for (name, lang, liked) in [("liked", Lang::Fr, json!(true)), ("not-liked", Lang::Ar, json!(false)), ("no-heart", Lang::En, Value::Null)] {
                    let settings = lucent_core::storage::settings::Settings { theme: "black".into(), ..Default::default() };
                    let theme = crate::ui::theme::theme("black", "");
                    let style = Style { settings: &settings, theme: &theme, size: &size, lang };
                    let song = json!({ "available": true, "title": "A rather long song title here", "artist": "Yone", "status": "Playing", "positionMs": 0, "durationMs": 200_000, "canSeek": true, "canNext": true, "canPrevious": true, "liked": liked });
                    let mut data = Data::default();
                    data.apply("media:state", song.clone());
                    let mut i = crate::island::Island::new(event_loop, &mut gpus, lang, (0, 0), false).unwrap();
                    i.shots(&style, song, &dir, name);
                    let item = Item { instance: "media".into(), widget: "media".into(), span: Span::Two };
                    let mut p = Pinned::new(event_loop, &mut gpus, &Saved { item, pos: (0, 0), notch: false, desk: true, pages: vec![], locked: false }, &size, lang, false).unwrap();
                    for _ in 0..4 {
                        p.draw(&style, &data);
                    }
                    p.panel.shot = Some(dir.join(format!("card-{name}.png")));
                    p.draw(&style, &data);
                }
                // The eye crossed out: hidden, the cursor at the top edge brings it back and opens it, and it goes when that leaves.
                let settings = lucent_core::storage::settings::Settings::default();
                let theme = crate::ui::theme::theme("black", "");
                let (style, data) = (Style { settings: &settings, theme: &theme, size: &size, lang: Lang::Fr }, Data::default());
                let item = Item { instance: NOTCH_MEDIA.into(), widget: "media".into(), span: Span::Two };
                let mut p = Pinned::new(event_loop, &mut gpus, &Saved { item, pos: (0, 0), notch: true, desk: false, pages: vec![hub()], locked: false }, &size, Lang::Fr, false).unwrap();
                p.auto_hide = true;
                // As the app does: another frame only while one is asked for.
                let rest = |p: &mut Pinned| {
                    for n in 0.. {
                        assert!(n < 200, "never at rest");
                        std::thread::sleep(Duration::from_millis(16));
                        if !p.draw(&style, &data).moving {
                            return (p.away, p.grow, p.panel.card_rect()[3] - TUCK);
                        }
                    }
                    unreachable!()
                };
                assert_eq!(rest(&mut p), (1.0, 0.0, 0.0), "nobody on it");
                let r = p.panel.card_rect();
                let at = |y: f32| winit::dpi::PhysicalPosition::new((r[0] + r[2] / 2.0) as f64 * p.panel.sx(), (r[1] + TUCK + y) as f64 * p.panel.scale);
                let position = at(1.0);
                p.event(&WindowEvent::CursorMoved { device_id: winit::event::DeviceId::dummy(), position });
                let (away, grow, h) = rest(&mut p);
                assert!(away == 0.0 && grow == 1.0 && h > 100.0, "open under the cursor: {away} {grow} {h}");
                p.event(&WindowEvent::CursorLeft { device_id: winit::event::DeviceId::dummy() });
                assert_eq!(rest(&mut p), (1.0, 0.0, 0.0), "the cursor left");
                p.auto_hide = false;
                assert_eq!(rest(&mut p), (0.0, 0.0, PILL.1), "the eye open: always there");
                println!("eye: cursor in, open, out, hidden: ok");
                for phase in ["recording", "transcribing"] {
                    let mut data = Data::default();
                    data.apply("dictation", talk(phase));
                    let work = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
                    let mut pill = crate::dictation::Pill::new(event_loop, &mut gpus, work, false, Lang::En, false).unwrap();
                    pill.panel.shot = Some(dir.join(format!("pill-{phase}.png")));
                    pill.draw(&Default::default(), &size, Lang::En, &data);
                }
                event_loop.exit();
            }
        }
        winit::event_loop::EventLoop::builder().with_any_thread(true).build().unwrap().run_app(&mut App).unwrap();
    }

    #[test]
    fn desk_calendar_first_frame_uses_full_width() {
        with_ui(|ui| {
            let mut widget = widgets::make("calendar").unwrap();
            let size = desk_flyout(widget.as_mut(), ui, [23.0, 23.0, 320.0, 200.0]);
            assert_eq!(size.0, 640.0 + 2.0 * DESK_PAD);
            assert_eq!(size, desk_flyout(widget.as_mut(), ui, [23.0, 23.0, size.0, size.1]));
        });
    }

    #[test]
    fn desktop_widgets_draw_on_the_initial_card() {
        for &id in DESK {
            with_ui(|ui| {
                let mut widget = widgets::make(id).unwrap();
                if id == "media-frame" {
                    widget.tile(ui, [23.0, 23.0, DESK_PHOTO.0, DESK_PHOTO.1], Span::Two);
                } else {
                    let (w, h) = desk_flyout(widget.as_mut(), ui, [23.0, 23.0, 320.0, 200.0]);
                    assert!(w.is_finite() && w > 0.0 && h.is_finite() && h >= 64.0, "{id}");
                }
            });
        }
    }

    #[test]
    fn focused_field_narrower_than_caret_is_safe() {
        with_ui(|ui| {
            for w in [-131.0, 0.0, 1.0, 1.5] {
                ui.edit_line([420.0, 0.0, w, 28.0], "", "", Some(&mut Default::default()), 12.5);
            }
        });
    }


    #[test]
    fn the_saved_list_round_trips_and_drops_unknown_widgets() {
        let list = vec![Saved { item: Item { instance: "cpu-1".into(), widget: "cpu".into(), span: Span::One }, pos: (-300, 40), notch: false, desk: false, pages: Vec::new(), locked: false }, Saved { item: Item { instance: "clock-1".into(), widget: "clock".into(), span: Span::One }, pos: (900, 0), notch: true, desk: false, pages: vec![Item { instance: "calendar-1".into(), widget: "calendar".into(), span: Span::Two }], locked: true }, Saved { item: Item { instance: "desk-weather".into(), widget: "weather".into(), span: Span::Two }, pos: (40, 60), notch: false, desk: true, pages: Vec::new(), locked: false }];
        assert_eq!(parse(&to_json(&list)), list);
        assert!(parse(r#"[{"x":1,"y":2,"item":[{"instanceId":"a","widgetId":"nope","span":"1x1"}]}]"#).is_empty());
        assert!(parse("garbage").is_empty());
        // Saved before the notch existed: a normal card.
        assert!(!parse(r#"[{"x":1,"y":2,"item":[{"instanceId":"cpu-1","widgetId":"cpu","span":"1x1"}]}]"#)[0].notch);
    }

    #[test]
    fn the_notch_zone_is_the_top_middle_third() {
        let mon = RECT { left: 1920, top: 0, right: 3840, bottom: 1080 };
        assert!(in_notch_zone((2880, 30), mon, 1.0));
        assert!(in_notch_zone((2880 + 300, 130), mon, 1.0));
        assert!(!in_notch_zone((2880 + 400, 30), mon, 1.0));
        assert!(!in_notch_zone((2880, 200), mon, 1.0));
        assert_eq!(notch_pos(mon, 200.0, 1.5, 1.5), (2880 - 150, -30));
    }

    #[test]
    fn a_dragged_page_lands_on_the_slot_it_is_over() {
        // Three pages: 320, 220 and 300 wide, 14 px apart.
        let slots = [[14.0, 60.0, 320.0, 150.0], [348.0, 60.0, 220.0, 150.0], [582.0, 60.0, 300.0, 150.0]];
        assert_eq!(slot_at(&slots, 0.0), Some(0));
        assert_eq!(slot_at(&slots, 400.0), Some(1));
        assert_eq!(slot_at(&slots, 2000.0), Some(2));
        assert_eq!(slot_at(&[], 10.0), None);
    }

    fn rect(left: i32, top: i32, w: i32, h: i32) -> RECT {
        RECT { left, top, right: left + w, bottom: top + h }
    }

    #[test]
    fn calendar_restores_inside_the_screen_clear_of_the_photo() {
        let work = rect(0, 0, 2560, 1440);
        let photo = rect(2180, 40, 240, 240);
        let calendar = rect(2180, 88, 668, 364);
        let pos = desk_position(work, calendar, &[photo], 12);
        assert_eq!(pos, (1892, 292));
        assert_eq!(desk_position(work, rect(pos.0, pos.1, 668, 364), &[photo], 12), pos);
    }

    #[test]
    fn desktop_drop_respects_secondary_work_area_and_manual_positions() {
        let work = rect(-1920, 30, 1920, 1000);
        assert_eq!(desk_position(work, rect(-2100, 0, 360, 360), &[], 18), (-1920, 30));
        assert_eq!(desk_position(work, rect(-50, 900, 360, 360), &[], 18), (-360, 670));
        assert_eq!(desk_position(work, rect(-650, 95, 360, 360), &[rect(-289, 95, 150, 150)], 18), (-650, 95));
    }

    #[test]
    fn desktop_finds_tight_spaces_and_handles_oversized_cards() {
        let work = rect(0, 0, 600, 400);
        let taken = [rect(0, 0, 300, 400), rect(300, 0, 300, 200)];
        assert_eq!(desk_position(work, rect(30, 20, 300, 200), &taken, 12), (300, 200));
        assert_eq!(desk_position(work, rect(125, 125, 668, 450), &taken, 12), (0, 0));
        assert_eq!(desk_position(work, rect(0, 0, 400, 400), &taken[..1], 12), (200, 0));
    }
}
