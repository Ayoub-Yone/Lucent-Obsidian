//! « Réserver l'espace » (`windowOverlap: "reserve"`): the dock's band at its screen edge is taken off the work area
//! (`rcWork`) through shell appbars, so maximized and snapped windows stop above the dock instead of going under it.
//!
//! Safety, as for the taskbar (see taskbar.rs):
//! * A band is the bar plus its offset (`window_manager::reserved_thickness`, at most 120 logical px), never the
//!   dock window's popover space, and only while the dock stays on screen (no auto-hide).
//! * Every appbar is removed by `release_all`, called from `taskbar::restore` (every exit path, the emergency hotkey,
//!   session end, panics). It is lock-free: the registered windows sit in atomics.
//! * Their handles are mirrored to `%APPDATA%\lucent\appbars.json`; the guardian removes them after a hard kill
//!   (Explorer keeps a dead appbar's band otherwise), and so does the next launch.
//!
//! One appbar per docked monitor, each a click-through window owned by the sentinel thread (an appbar needs a
//! window whose thread pumps messages for the shell's ABN_POSCHANGED). Other threads only post the wanted bands.

use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::time::{Duration, Instant};

use once_cell::sync::Lazy;
use parking_lot::Mutex;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromRect};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    ABE_BOTTOM, ABE_LEFT, ABE_RIGHT, ABE_TOP, ABM_ACTIVATE, ABM_NEW, ABM_QUERYPOS, ABM_REMOVE, ABM_SETPOS,
    ABM_WINDOWPOSCHANGED, ABN_POSCHANGED, APPBARDATA, SHAppBarMessage,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, LWA_ALPHA, RegisterClassW, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOZORDER, SetLayeredWindowAttributes,
    SetWindowPos, ShowWindow, WM_ACTIVATE, WM_APP, WM_CLOSE, WM_WINDOWPOSCHANGED, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::w;

use super::dock::{DockEdge, MonitorRect};

/// The shell's notifications for our appbars (ABN_*), as `uCallbackMessage`.
const WM_APPBAR_NOTIFY: u32 = WM_APP + 0x31;
/// Monitors with a reserved band, at most.
const MAX_BANDS: usize = 8;

/// The band one docked monitor reserves, physical px.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Band {
    pub monitor: RECT,
    /// ABE_BOTTOM / ABE_TOP / ABE_LEFT / ABE_RIGHT.
    pub edge: u32,
    pub thickness: i32,
}

impl Band {
    /// `logical` px at `edge` of `monitor`, scaled to its DPI.
    pub fn new(monitor: MonitorRect, edge: DockEdge, logical: f64, scale: f64) -> Band {
        let monitor = RECT { left: monitor.x, top: monitor.y, right: monitor.x + monitor.width as i32, bottom: monitor.y + monitor.height as i32 };
        let edge = match edge {
            DockEdge::Bottom => ABE_BOTTOM,
            DockEdge::Top => ABE_TOP,
            DockEdge::Left => ABE_LEFT,
            DockEdge::Right => ABE_RIGHT,
        };
        Band { monitor, edge, thickness: (logical * scale).round().max(0.0) as i32 }
    }

    /// What we ask the shell for: the band flush with the monitor's edge.
    fn proposed(&self) -> RECT {
        let (m, t) = (self.monitor, self.thickness);
        match self.edge {
            ABE_BOTTOM => RECT { top: m.bottom - t, ..m },
            ABE_TOP => RECT { bottom: m.top + t, ..m },
            ABE_LEFT => RECT { right: m.left + t, ..m },
            _ => RECT { left: m.right - t, ..m },
        }
    }
}

/// The rect to set once ABM_QUERYPOS moved the proposed band clear of other appbars on that edge (`allowed`, a visible
/// Windows taskbar): still measured from the monitor's own edge, where the dock sits, so windows stop at the dock and not
/// one dock height above the taskbar. A taskbar thicker than the dock leaves nothing to reserve (empty band).
pub fn band_rect(band: &Band, allowed: RECT) -> RECT {
    let (m, t) = (band.monitor, band.thickness);
    match band.edge {
        ABE_BOTTOM => RECT { top: (m.bottom - t).min(allowed.bottom), ..allowed },
        ABE_TOP => RECT { bottom: (m.top + t).max(allowed.top), ..allowed },
        ABE_LEFT => RECT { right: (m.left + t).max(allowed.left), ..allowed },
        _ => RECT { left: (m.right - t).min(allowed.right), ..allowed },
    }
}

/// Bands wanted by the last layout (any thread writes, the sentinel thread applies).
static DESIRED: Lazy<Mutex<Vec<Band>>> = Lazy::new(|| Mutex::new(Vec::new()));
/// Window of each slot whose appbar the shell knows, 0 = none. Atomics so `release_all` never waits on a lock.
static REGISTERED: [AtomicIsize; MAX_BANDS] = [const { AtomicIsize::new(0) }; MAX_BANDS];
static CLASS_READY: AtomicBool = AtomicBool::new(false);

// A restart or release invalidates queued repairs, even if the same bands are requested again.
static GENERATION: AtomicU32 = AtomicU32::new(0);

#[derive(Default)]
struct Retry {
    next: Option<Instant>,
    delay: Duration,
}

impl Retry {
    fn waiting(&self, now: Instant) -> bool {
        self.next.is_some_and(|next| now < next)
    }

    fn failed(&mut self, now: Instant) {
        self.delay = (self.delay * 2).clamp(Duration::from_millis(500), Duration::from_secs(30));
        self.next = Some(now + self.delay);
    }
}

/// Sentinel-thread state. One slow monitor must not hold up the others.
struct Slot {
    hwnd: HWND,
    target: Option<Band>,
    generation: u32,
    applied: Option<RECT>,
    retry: Retry,
}

impl Slot {
    /// A layout change or a new Explorer always gets an immediate attempt.
    fn retarget(&mut self, band: Band, generation: u32) -> bool {
        if self.target == Some(band) && self.generation == generation {
            return false;
        }
        self.target = Some(band);
        self.generation = generation;
        self.applied = None;
        self.retry = Retry::default();
        true
    }
}

thread_local! {
    static SLOTS: RefCell<Vec<Slot>> = const { RefCell::new(Vec::new()) };
}

/// Ask for these bands (none = give the whole screen back). Applied on the sentinel thread.
pub fn set_bands(bands: Vec<Band>) {
    let bands = if super::taskbar::quitting() { Vec::new() } else { bands.into_iter().take(MAX_BANDS).collect() };
    {
        let mut desired = DESIRED.lock();
        if *desired == bands {
            return;
        }
        *desired = bands;
    }
    super::sentinel::post_appbar_sync();
}

/// Explorer restarted: it forgot every appbar. Register them again.
pub fn explorer_restarted() {
    GENERATION.fetch_add(1, Ordering::SeqCst);
    for slot in &REGISTERED {
        slot.store(0, Ordering::SeqCst);
    }
    super::sentinel::post_appbar_sync();
}

fn appbar_data(hwnd: HWND) -> APPBARDATA {
    APPBARDATA { cbSize: std::mem::size_of::<APPBARDATA>() as u32, hWnd: hwnd, ..Default::default() }
}

fn remove(hwnd: isize) {
    let mut abd = appbar_data(HWND(hwnd as *mut core::ffi::c_void));
    let _bypass = super::tray_host::bypass_for_shell();
    unsafe {
        SHAppBarMessage(ABM_REMOVE, &mut abd);
    }
}

/// Some band reserves screen space right now (« Réserver l'espace »).
pub fn reserving() -> bool {
    REGISTERED.iter().any(|s| s.load(Ordering::SeqCst) != 0)
}

/// Give the whole screen back now (every exit path, via `taskbar::restore`). Lock-free and idempotent.
pub fn release_all() {
    // Forget what was asked too, or the same bands asked again later were taken as already applied and nothing was
    // reserved any more (« the reserve space settings loose it's function »). Never waits: this runs in the panic hook.
    if let Some(mut d) = DESIRED.try_lock() {
        d.clear();
    }
    GENERATION.fetch_add(1, Ordering::SeqCst);
    let mut any = false;
    for slot in &REGISTERED {
        let hwnd = slot.swap(0, Ordering::SeqCst);
        if hwnd != 0 {
            remove(hwnd);
            any = true;
        }
    }
    if any {
        clear_persisted();
    }
}

/// Guardian / next launch: remove the appbars a killed Lucent left behind.
pub fn repair_from_persisted() {
    let Some(path) = state_file() else { return };
    let Ok(text) = std::fs::read_to_string(&path) else { return };
    for hwnd in serde_json::from_str::<Vec<isize>>(&text).unwrap_or_default() {
        remove(hwnd);
    }
    let _ = std::fs::remove_file(path);
}

fn state_file() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|appdata| PathBuf::from(appdata).join("lucent").join("appbars.json"))
}

fn persist() {
    let live: Vec<isize> = REGISTERED.iter().map(|s| s.load(Ordering::SeqCst)).filter(|h| *h != 0).collect();
    if live.is_empty() {
        return clear_persisted();
    }
    if let (Some(path), Ok(json)) = (state_file(), serde_json::to_string(&live)) {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(path, json);
    }
}

fn clear_persisted() {
    if let Some(path) = state_file() {
        let _ = std::fs::remove_file(path);
    }
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        // Another appbar (the Windows taskbar) moved: check ours on the next turn of the loop, never from inside a
        // shell call that is dispatching this message to us.
        WM_APPBAR_NOTIFY => {
            if wparam.0 as u32 == ABN_POSCHANGED {
                super::sentinel::post_appbar_sync();
            }
            LRESULT(0)
        }
        // SetWindowPos can call us synchronously while sync holds SLOTS. Only consult the atomic handles.
        WM_WINDOWPOSCHANGED | WM_ACTIVATE => {
            if REGISTERED.iter().any(|slot| slot.load(Ordering::SeqCst) == hwnd.0 as isize) {
                let message = if msg == WM_ACTIVATE { ABM_ACTIVATE } else { ABM_WINDOWPOSCHANGED };
                let bypass = super::tray_host::bypass_for_shell();
                if bypass.ready() {
                    unsafe { SHAppBarMessage(message, &mut appbar_data(hwnd)) };
                }
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        // A graceful `taskkill` closes every window: the sentinel quits the app, this one just stays until then.
        WM_CLOSE => LRESULT(0),
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// A 1x1, fully transparent, click-through window that is never activated: the shell's handle for one appbar.
fn create_window() -> Option<HWND> {
    unsafe {
        let instance = GetModuleHandleW(None).ok()?;
        let class = w!("LucentAppBarWindow");
        if !CLASS_READY.swap(true, Ordering::SeqCst) {
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(wnd_proc), hInstance: instance.into(), lpszClassName: class, ..Default::default() });
        }
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE,
            class,
            w!("lucent appbar"),
            WS_POPUP,
            -32000,
            -32000,
            1,
            1,
            None,
            None,
            Some(instance.into()),
            None,
        )
        .ok()?;
        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 0, LWA_ALPHA);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        Some(hwnd)
    }
}

fn work_area_reserves(band: &Band, rect: RECT) -> bool {
    let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    let monitor = unsafe { MonitorFromRect(&band.monitor, MONITOR_DEFAULTTONEAREST) };
    if !unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
        return true;
    }
    covers(band.edge, rect, info.rcWork)
}

fn covers(edge: u32, rect: RECT, w: RECT) -> bool {
    match edge {
        ABE_BOTTOM => w.bottom <= rect.top,
        ABE_TOP => w.top >= rect.bottom,
        ABE_LEFT => w.left >= rect.right,
        _ => w.right <= rect.left,
    }
}

/// Check on the sentinel thread so the 500 ms watch and ABN_POSCHANGED share each slot's retry deadline.
pub fn verify_reserved() {
    if !super::taskbar::quitting() && !DESIRED.lock().is_empty() {
        super::sentinel::post_appbar_check();
    }
}

/// FALSE can mean this HWND is already registered. Clean up the stale entry, then wait for the watch.
fn register(abd: &mut APPBARDATA, mut send: impl FnMut(u32, &mut APPBARDATA) -> usize) -> bool {
    abd.uCallbackMessage = WM_APPBAR_NOTIFY;
    if send(ABM_NEW, abd) == 0 {
        send(ABM_REMOVE, abd);
        return false;
    }
    true
}

fn position(hwnd: HWND, rect: RECT) {
    unsafe {
        let _ = SetWindowPos(
            hwnd, None, rect.left, rect.top, (rect.right - rect.left).max(1), (rect.bottom - rect.top).max(1),
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}

/// Sentinel thread only: register / move / remove appbars until they match the wanted bands. Each rect is set only when
/// it changes (or Explorer dropped the work-area reservation), so a re-check is cheap and loop-free.
pub(crate) fn sync(check_only: bool) {
    let generation = GENERATION.load(Ordering::SeqCst);
    let desired = DESIRED.lock().clone();
    let mut changed = false;
    let icons = std::cell::OnceCell::new();
    SLOTS.with(|slots| {
        let mut slots = slots.borrow_mut();
        while slots.len() < desired.len() {
            let Some(hwnd) = create_window() else { break };
            slots.push(Slot { hwnd, target: None, generation, applied: None, retry: Retry::default() });
        }
        for (i, slot) in slots.iter_mut().enumerate() {
            let Some(band) = desired.get(i) else {
                let hwnd = REGISTERED[i].swap(0, Ordering::SeqCst);
                if hwnd != 0 {
                    icons.get_or_init(super::desktop_icons::snapshot);
                    remove(hwnd);
                    changed = true;
                }
                slot.target = None;
                continue;
            };
            if super::taskbar::quitting() || GENERATION.load(Ordering::SeqCst) != generation {
                break;
            }
            let proposed = band.proposed();
            let registered = &REGISTERED[i];
            if slot.retarget(*band, generation) {
                // Explorer picks the monitor from the window. Do not move it on every ABN_POSCHANGED.
                position(slot.hwnd, proposed);
            } else if check_only || slot.retry.next.is_some() {
                if slot.applied.is_some() && registered.load(Ordering::SeqCst) != 0 && work_area_reserves(band, proposed) {
                    // Explorer can finish applying the band after ABM_SETPOS returns.
                    slot.retry = Retry::default();
                    if check_only {
                        continue;
                    }
                } else if slot.retry.waiting(Instant::now()) {
                    continue;
                }
            }

            // Only re-register a missing band after giving Explorer time to apply the last request.
            if slot.retry.next.is_some() && registered.load(Ordering::SeqCst) != 0 {
                icons.get_or_init(super::desktop_icons::snapshot);
                let hwnd = registered.swap(0, Ordering::SeqCst);
                if hwnd != 0 {
                    remove(hwnd);
                    changed = true;
                }
            }

            let mut abd = appbar_data(slot.hwnd);
            let bypass = super::tray_host::bypass_for_shell();
            if !bypass.ready() {
                slot.applied = None;
                slot.retry.failed(Instant::now());
                continue;
            }
            if registered.load(Ordering::SeqCst) == 0 {
                slot.applied = None;
                changed = true;
                if !register(&mut abd, |msg, data| unsafe { SHAppBarMessage(msg, data) }) {
                    slot.retry.failed(Instant::now());
                    continue;
                }
                registered.store(slot.hwnd.0 as isize, Ordering::SeqCst);
                if GENERATION.load(Ordering::SeqCst) != generation || super::taskbar::quitting() {
                    if registered.swap(0, Ordering::SeqCst) != 0 {
                        unsafe { SHAppBarMessage(ABM_REMOVE, &mut abd) };
                    }
                    break;
                }
            }
            abd.uEdge = band.edge;
            abd.rc = proposed;
            unsafe { SHAppBarMessage(ABM_QUERYPOS, &mut abd) };
            drop(bypass);

            let mut rect = band_rect(band, abd.rc);
            let reserved = work_area_reserves(band, proposed);
            if (rect.right <= rect.left || rect.bottom <= rect.top) && !reserved {
                rect = proposed;
            }
            if slot.applied == Some(rect) && reserved {
                continue;
            }
            icons.get_or_init(super::desktop_icons::snapshot);
            if registered.load(Ordering::SeqCst) == 0 || GENERATION.load(Ordering::SeqCst) != generation {
                break;
            }
            abd.rc = rect;
            let bypass = super::tray_host::bypass_for_shell();
            if bypass.ready() {
                unsafe { SHAppBarMessage(ABM_SETPOS, &mut abd) };
                // Cache the request, but move the window to the rect Explorer actually granted.
                slot.applied = Some(rect);
                position(slot.hwnd, abd.rc);
                changed = true;
                if work_area_reserves(band, proposed) {
                    slot.retry = Retry::default();
                    continue;
                }
            } else {
                slot.applied = None;
            }
            slot.retry.failed(Instant::now());
        }
    });
    if changed {
        persist();
        // A smaller work area re-flows the desktop icons (« mes raccourcis se mélangent »): put them back.
        if let Some(Some(icons)) = icons.into_inner() {
            let _ = std::thread::Builder::new().name("lucent-icons-settle".into()).spawn(move || icons.settle(&[250, 800, 2000]));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const QHD: MonitorRect = MonitorRect { x: 0, y: 0, width: 2560, height: 1440 };

    #[test]
    fn rejected_registration_cleans_up_without_retrying_inline() {
        for accepted in [false, true] {
            let mut calls = Vec::new();
            let ok = register(&mut appbar_data(HWND::default()), |msg, data| {
                assert_eq!(data.uCallbackMessage, WM_APPBAR_NOTIFY);
                calls.push(msg);
                usize::from(accepted)
            });
            assert_eq!(ok, accepted);
            assert_eq!(calls, if accepted { vec![ABM_NEW] } else { vec![ABM_NEW, ABM_REMOVE] });
        }
    }

    #[test]
    fn retries_wait_even_when_the_shell_sends_more_notifications() {
        let mut retry = Retry::default();
        let mut now = Instant::now();
        for ms in [500, 1000, 2000, 4000, 8000, 16000, 30000, 30000] {
            assert!(!retry.waiting(now));
            retry.failed(now);
            now += Duration::from_millis(ms);
            assert!(retry.waiting(now - Duration::from_millis(1)));
        }
        assert!(!retry.waiting(now));
    }

    #[test]
    fn a_new_band_or_explorer_cancels_the_wait() {
        let mut slot = Slot { hwnd: HWND::default(), target: None, generation: 0, applied: None, retry: Retry::default() };
        let band = Band::new(QHD, DockEdge::Bottom, 65.0, 1.0);
        let now = Instant::now();
        assert!(slot.retarget(band, 0));
        slot.retry.failed(now);
        assert!(!slot.retarget(band, 0));
        assert!(slot.retry.waiting(now));
        assert!(slot.retarget(band, 1));
        assert!(!slot.retry.waiting(now));
        slot.retry.failed(now);
        assert!(slot.retarget(Band { thickness: 80, ..band }, 1));
        assert!(!slot.retry.waiting(now));
    }

    #[test]
    fn a_short_inset_on_the_requested_edge_is_not_enough() {
        let monitor = MonitorRect { x: -1920, y: 351, width: 1920, height: 1080 };
        for edge in [DockEdge::Left, DockEdge::Top, DockEdge::Right, DockEdge::Bottom] {
            let band = Band::new(monitor, edge, 58.0, 1.25);
            assert_eq!(band.thickness, 73);
            let work = |t: i32| RECT { left: -1920 + t, top: 351 + t, right: -t, bottom: 1431 - t };
            assert!(!covers(band.edge, band.proposed(), work(72)));
            assert!(covers(band.edge, band.proposed(), work(73)));
            assert!(covers(band.edge, band.proposed(), work(80)));
        }
    }

    #[test]
    fn a_band_is_measured_from_the_monitor_edge_at_its_dpi() {
        let b = Band::new(QHD, DockEdge::Bottom, 58.0, 1.0);
        assert_eq!(b.proposed(), RECT { left: 0, top: 1382, right: 2560, bottom: 1440 });
        let second = MonitorRect { x: -2560, y: 0, width: 2560, height: 1440 };
        let t = Band::new(second, DockEdge::Top, 58.0, 1.5);
        assert_eq!(t.proposed(), RECT { left: -2560, top: 0, right: 0, bottom: 87 });
        let l = Band::new(QHD, DockEdge::Left, 70.0, 1.0);
        assert_eq!(l.proposed(), RECT { left: 0, top: 0, right: 70, bottom: 1440 });
    }

    #[test]
    fn alone_on_its_edge_the_band_is_what_was_proposed() {
        let b = Band::new(QHD, DockEdge::Bottom, 58.0, 1.0);
        assert_eq!(band_rect(&b, b.proposed()), b.proposed());
        let r = Band::new(QHD, DockEdge::Right, 70.0, 1.0);
        assert_eq!(band_rect(&r, r.proposed()), RECT { left: 2490, top: 0, right: 2560, bottom: 1440 });
    }

    #[test]
    fn a_visible_taskbar_below_shrinks_the_band_to_the_part_above_it() {
        let b = Band::new(QHD, DockEdge::Bottom, 58.0, 1.0);
        // The shell lifted the proposed band above a 48 px taskbar.
        let allowed = RECT { left: 0, top: 1334, right: 2560, bottom: 1392 };
        assert_eq!(band_rect(&b, allowed), RECT { left: 0, top: 1382, right: 2560, bottom: 1392 }, "windows stop at the dock's top");
        // A taskbar thicker than the dock already keeps windows above it: nothing left to reserve.
        let tall = RECT { left: 0, top: 1310, right: 2560, bottom: 1368 };
        let rect = band_rect(&b, tall);
        assert_eq!(rect.bottom - rect.top, 0);
    }
}
