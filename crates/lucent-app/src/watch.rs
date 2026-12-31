//! The visibility watcher, one thread for every dock: lucent-core's foreground-only fullscreen rule (`should_hide_for`,
//! woken at once by the sentinel's EVENT_SYSTEM_FOREGROUND hook, 150 ms fallback poll) and its auto-hide state machine
//! (`AutoHide`, 35 ms polls near a dock or mid-slide, 100 ms otherwise), plus monitor hot-plug detection. It only
//! decides; the event loop shows, hides and slides the windows.

use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use lucent_core::win32::dock::{
    AUTO_HIDE_IDLE_POLL, AUTO_HIDE_MARGIN, AUTO_HIDE_POLL, AutoHide, AutoHideEffect, AutoHideSample, DockEdge, EdgeDwell, FULLSCREEN_DWELL, ForegroundInfo, FullscreenHold, MAXIMIZED_DWELL, SHELL_CLASSES, StaleHold, at_reveal_edge,
    d3d_decides, d3d_fullscreen, foreground_info, in_edge_gap, near_any, should_hide_for, still_covers_monitor,
};
use parking_lot::Mutex;
#[cfg(windows)]
use windows::Win32::Foundation::LPARAM;
use windows::Win32::Foundation::{HWND, POINT, RECT};
#[cfg(windows)]
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
#[cfg(windows)]
use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, HDC, HMONITOR};
#[cfg(windows)]
use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GWL_EXSTYLE, GetWindowLongPtrW, IsZoomed, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowRect, IsIconic, IsWindowVisible};
#[cfg(windows)]
use windows::core::BOOL;
use winit::event_loop::EventLoopProxy;

fn buttons_down() -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON};
    unsafe { GetAsyncKeyState(VK_LBUTTON.0 as i32) < 0 || GetAsyncKeyState(VK_RBUTTON.0 as i32) < 0 }
}

const FULLSCREEN_POLL: Duration = Duration::from_millis(150);
const MONITOR_POLL: Duration = Duration::from_millis(500);
/// Cursor polls stay fast within this many physical px of a dock (as the Tauri watcher's `POLL_NEAR_PX`).
const NEAR_PX: i32 = 240;
/// Debounce leaving « Mode jeu » so a brief foreground drop or overlay popup never flashes a topmost dock over a game.
const GAME_LEAVE_GRACE: Duration = Duration::from_millis(350);
/// Transient `NULL` / staging foreground handles during exclusive fullscreen switches stay suppressed longer.
const NULL_FG_GRACE: Duration = Duration::from_millis(1000);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// Dock `index` is behind a fullscreen app on its monitor (true) or not any more.
    Fullscreen(usize, isize, bool),
    AutoHide(usize, AutoHideEffect),
    /// Whatever keeps dock `index` open was left behind (`StaleHold`): close it.
    ReleaseHolds(usize),
    /// Monitors were added, removed or moved, or a work area changed. True when a screen itself changed (not just its
    /// work area).
    Monitors(bool),
    /// Every 500 ms (taskbar re-hide).
    Tick,
    /// A maximized or fullscreen app window is in front on dock `index`'s screen (the adaptive bar stretches).
    Maximized(usize, bool),
    /// « Mode jeu »: a game is in front (every dock steps back, Lucent goes quiet) or not any more.
    Game(bool),
    /// A fullscreen app that is no game (a video, Lucent Stage) is in front on dock `index`'s screen: the dynamic notch steps back.
    Video(usize, bool),
}

/// What the watcher knows of one dock (screen physical px), kept current by the event loop.
#[derive(Debug, Clone, Default)]
pub struct Dock {
    pub monitor: RECT,
    pub window: RECT,
    /// The capsule, an open menu, the preview card: what counts as "near the dock".
    pub rects: Vec<RECT>,
    pub scale: f64,
    /// Something open keeps it on screen.
    pub hold: bool,
    /// The event loop showed it itself (Win key): the watcher's auto-hide starts again from « shown ».
    pub revealed: bool,
    /// The dock window (kept above Windows' auto-hide taskbar).
    pub hwnd: isize,
    /// Its own edge when it differs per screen; `None` = the shared one.
    pub edge: Option<DockEdge>,
    /// How the event loop shows it right now (hidden over a fullscreen app / slid away by auto-hide): the watcher
    /// starts again from there after `set_docks`, not from « shown ». Starting from « shown » left a hidden dock
    /// hidden for good (no Reveal is sent for a dock the watcher believes visible), e.g. after a resolution change.
    pub full: bool,
    pub auto_hidden: bool,
}

impl Dock {
    fn touches_reveal_edge(&self, cursor: POINT, edge: DockEdge) -> bool {
        let span = if edge.vertical() { (self.window.top, self.window.bottom) } else { (self.window.left, self.window.right) };
        at_reveal_edge(cursor, self.monitor, span, edge)
    }
}

#[derive(Default)]
struct State {
    generation: u64,
    docks: Vec<Dock>,
    auto_hide: bool,
    hide_on_fullscreen: bool,
    hide_on_maximized: bool,
    game_mode: bool,
    edge: Option<DockEdge>,
    /// « Seulement sur le bureau »: an app window in front slides the dock away like auto-hide.
    desktop_only: bool,
    keep_others: bool,
    adaptive_keep_stretched: bool,
    adaptive_split_stretch: bool,
}

/// What `set_docks` needs besides the docks.
#[derive(Debug, Clone, Copy)]
pub struct Rules {
    pub auto_hide: bool,
    pub hide_on_fullscreen: bool,
    pub hide_on_maximized: bool,
    /// « Mode jeu »: a game in front (even windowed) hides the dock on its screen.
    pub game_mode: bool,
    pub edge: DockEdge,
    pub desktop_only: bool,
    /// A game takes the dock of its own screen only, not every dock.
    pub keep_others: bool,
    /// Keep the adaptive bar stretched while any visible, uncloaked maximized window exists on the monitor.
    pub adaptive_keep_stretched: bool,
    /// Keep the adaptive bar stretched when snapped split-screen windows fill the monitor.
    pub adaptive_split_stretch: bool,
}

#[derive(Clone)]
pub struct Watch {
    state: Arc<Mutex<State>>,
    poke: Sender<()>,
}

impl Watch {
    /// A new set of docks (start, monitor change): the per-dock state starts over.
    pub fn set_docks(&self, docks: Vec<Dock>, r: Rules) {
        let mut s = self.state.lock();
        s.generation += 1;
        (s.docks, s.auto_hide, s.hide_on_fullscreen, s.edge, s.desktop_only, s.game_mode, s.keep_others) = (docks, r.auto_hide, r.hide_on_fullscreen, Some(r.edge), r.desktop_only, r.game_mode, r.keep_others);
        s.hide_on_maximized = r.hide_on_maximized;
        s.adaptive_keep_stretched = r.adaptive_keep_stretched;
        s.adaptive_split_stretch = r.adaptive_split_stretch;
        drop(s);
        self.poke();
    }

    pub fn update(&self, index: usize, f: impl FnOnce(&mut Dock)) {
        if let Some(d) = self.state.lock().docks.get_mut(index) {
            f(d);
        }
    }

    /// The docks may slide away when the pointer leaves them.
    #[cfg(not(windows))]
    pub fn hides(&self) -> bool {
        let s = self.state.lock();
        s.auto_hide || s.desktop_only || s.hide_on_maximized
    }

    /// Foreground changed: check now.
    pub fn poke(&self) {
        let _ = self.poke.send(());
    }
}

pub fn start<E: From<Event> + Send + 'static + std::fmt::Debug>(proxy: EventLoopProxy<E>) -> Watch {
    let (poke, rx) = mpsc::channel();
    let watch = Watch { state: Arc::new(Mutex::new(State::default())), poke };
    let state = watch.state.clone();
    let _ = std::thread::Builder::new().name("lucent-watch".into()).spawn(move || run(state, rx, proxy));
    watch
}

#[derive(Default)]
struct PerDock {
    hwnd: isize,
    full: Option<bool>,
    /// A fullscreen video (no game) is in front on this screen.
    video: bool,
    /// Lucent Stage has this screen for itself (`stage_alone`).
    stage: bool,
    /// The window that covers this screen (`covered_elsewhere`), 0 when none.
    cover: isize,
    maximized: bool,
    /// Keeps the dock behind a fullscreen app through foreground flickers, and the window that hid it.
    hold: FullscreenHold,
    hold_hwnd: isize,
    unmax_since: Option<Instant>,
    /// Hidden, and the pointer at the edge brings it back.
    #[cfg(not(windows))]
    waits_at_edge: bool,
    auto: AutoHide,
    /// Shown by the edge over the window that hides it.
    peek: bool,
    dwell: EdgeDwell,
    /// A window animation just landed with the cursor at the edge: it must leave the edge before resting there counts.
    landed: bool,
    stale: StaleHold,
}

/// A fullscreen app (or a game covering it) is in front on `monitor` now.
pub fn fullscreen_in_front(monitor: RECT) -> bool {
    let fg = foreground_info(unsafe { GetForegroundWindow() });
    should_hide_for(fg.as_ref(), monitor, fg.as_ref().is_some_and(d3d_decides) && d3d_fullscreen())
}

/// Another program (the taskbar and Alt+Tab too) is in front on `monitor`, over Lucent Stage when it is open there.
fn app_over(fg: Option<&ForegroundInfo>, monitor: RECT) -> bool {
    fg.is_some_and(|f| !f.own_process && f.monitor == monitor)
}

/// Lucent Stage has `monitor` for itself: the bar leaves it. A menu of ours takes the focus as it opens: with Lucent in front
/// (but Stage), or nothing, the last answer stands (`was`), else the menu hid its own bar and closed at once.
fn stage_alone(was: bool, covers: bool, fg: Option<&ForegroundInfo>, monitor: RECT) -> bool {
    covers && if fg.is_none_or(|f| f.own_process && f.class != crate::stage::CLASS) { was } else { !app_over(fg, monitor) }
}

/// Nothing of the desktop shows on `monitor`: a fullscreen app, a maximized one, or snapped ones side by side.
pub fn desktop_covered(monitor: RECT) -> bool {
    fullscreen_in_front(monitor) || any_maximized_on(monitor) || any_snapped_on(monitor)
}

impl PerDock {
    /// True while a window animation runs (`genie`): the dock on
    /// screen stays as it is, so it never blinks away and pops back mid-pour. Once a restored window has landed
    /// (`landing`) the edge peek ends too, so the bar does not linger over it.
    fn keep_through_genie(&mut self, genie: bool, landing: bool, fullscreen_app: bool) -> bool {
        if landing {
            (self.peek, self.landed) = (false, true);
        }
        let keep = genie && !landing && !fullscreen_app && self.full == Some(false);
        if keep {
            self.hold = FullscreenHold::default();
        }
        keep
    }

    /// Focus went to another screen while a fullscreen window still covers this one: its dock stays behind it, as the
    /// Windows taskbar does. `front`: the window that hides the dock right now, if it is the one in front. An app that
    /// comes to the front on this screen ends it; Alt+Tab, Start or a Lucent window there does not.
    fn covered_elsewhere(&mut self, front: Option<isize>, fg: Option<&ForegroundInfo>, monitor: RECT, still_covers: impl Fn(isize) -> bool) -> bool {
        if let Some(front) = front {
            self.cover = front;
            return false;
        }
        let away = elsewhere(fg, monitor);
        if self.cover != 0 && !((away || desktop_in_front(fg)) && still_covers(self.cover)) {
            self.cover = 0;
        }
        away && self.cover != 0
    }

    fn visibility_event(&mut self, index: usize, state: bool) -> Option<Event> {
        (self.full.replace(state) != Some(state)).then_some(Event::Fullscreen(index, self.hwnd, state))
    }
}

fn reconcile_docks(per: &mut Vec<PerDock>, docks: &[Dock]) {
    let mut previous = std::mem::take(per);
    *per = docks.iter().map(|dock| {
        let old = previous.iter().position(|p| p.hwnd == dock.hwnd);
        old.map_or_else(|| PerDock { hwnd: dock.hwnd, hold: FullscreenHold::new(dock.full), auto: if dock.auto_hidden { AutoHide::hidden() } else { AutoHide::default() }, ..PerDock::default() }, |i| previous.swap_remove(i))
    }).collect();
}

/// True when `fg` represents a real switch to another app (not Lucent itself, and not Windows' own
/// Start/Search popup hovering over a fullscreen app/game, #269).
fn is_real_switch(fg: Option<&ForegroundInfo>) -> bool {
    fg.is_some_and(|f| !f.own_process && !f.native_start)
}

/// Hold `gaming` across transient NULL/staging/overlay foreground flickers so topmost windows never flash over a game.
/// Returns `(gaming, fast_poll)`.
fn resolve_gaming(was_gaming: bool, game_mode: bool, fg: Option<&ForegroundInfo>, start_over_game: bool, un_game_since: &mut Option<Instant>, now: Instant) -> (bool, bool) {
    if !game_mode {
        *un_game_since = None;
        return (false, false);
    }
    if fg.is_some_and(|f| f.game && !f.own_process) {
        *un_game_since = None;
        return (true, false);
    }
    if start_over_game {
        *un_game_since = None;
        return (true, false);
    }
    if !was_gaming || fg.is_some_and(|f| f.own_process) {
        *un_game_since = None;
        return (false, false);
    }
    let since = *un_game_since.get_or_insert(now);
    let transient_shell = fg.is_none_or(|f| matches!(f.class.as_str(), "ForegroundStaging" | "TaskSwitcherOverlayWnd"));
    let grace = if transient_shell { NULL_FG_GRACE } else { GAME_LEAVE_GRACE };
    let hold = now.duration_since(since) < grace;
    if !hold {
        *un_game_since = None;
    }
    (hold, hold)
}

/// Whether game mode hides the dock on `monitor`: during `GAME_LEAVE_GRACE` (`fg` is not a game), keep an
/// already-hidden bar hidden, but never hide a bar on another screen just because focus moved there (#282).
fn gaming_hides(gaming: bool, keep_others: bool, fg: Option<&ForegroundInfo>, monitor: RECT, was_hidden: bool) -> bool {
    gaming && (!keep_others || fg.is_some_and(|f| f.monitor == monitor && (f.game || was_hidden)))
}

/// « Seulement sur le bureau » (Lucent 2.1.5 `desktop_in_front`): the desktop, a shell surface (Start, Alt+Tab, the
/// tray) or Lucent itself is in front.

pub fn desktop_in_front(fg: Option<&ForegroundInfo>) -> bool {
    fg.is_none_or(|fg| fg.own_process || fg.wallpaper || SHELL_CLASSES.contains(&fg.class.as_str()))
}

/// The adaptive bar's trigger: an app window in front on this screen, maximized or covering it.
pub fn maximized_on(fg: Option<&ForegroundInfo>, monitor: RECT) -> bool {
    fg.is_some_and(|fg| {
        let covers = fg.rect.left <= fg.monitor.left && fg.rect.top <= fg.monitor.top && fg.rect.right >= fg.monitor.right && fg.rect.bottom >= fg.monitor.bottom;
        !desktop_in_front(Some(fg)) && fg.monitor == monitor && (fg.zoomed || covers)
    })
}

/// Any visible, uncloaked, maximized app window on `monitor`: keeps the adaptive bar stretched when a smaller
/// unmaximized window is opened on top of a maximized app.
#[cfg(windows)]
fn any_maximized_on(monitor: RECT) -> bool {
    struct Ctx {
        monitor: RECT,
        found: bool,
    }
    unsafe extern "system" fn cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = unsafe { &mut *(lparam.0 as *mut Ctx) };
        unsafe {
            if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() || !IsZoomed(hwnd).as_bool() {
                return BOOL(1);
            }
            let mut cloaked = 0u32;
            let _ = DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, &mut cloaked as *mut u32 as *mut _, std::mem::size_of::<u32>() as u32);
            if cloaked != 0 {
                return BOOL(1);
            }
        }
        if let Some(info) = foreground_info(hwnd) {
            if !desktop_in_front(Some(&info)) && !info.wallpaper && info.monitor == ctx.monitor {
                ctx.found = true;
                return BOOL(0);
            }
        }
        BOOL(1)
    }
    let mut ctx = Ctx { monitor, found: false };
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut ctx as *mut Ctx as isize));
    }
    ctx.found
}

#[cfg(not(windows))]
fn any_maximized_on(monitor: RECT) -> bool {
    app_windows_on(monitor).any(|(_, zoomed)| zoomed)
}

/// (place, maximized) of the app windows shown on `monitor`.
#[cfg(not(windows))]
fn app_windows_on(monitor: RECT) -> impl Iterator<Item = (RECT, bool)> {
    lucent_win::desk::windows().into_iter().filter(|(_, w)| !w.minimized && !w.skip_taskbar).filter_map(move |(id, _)| {
        let i = foreground_info(HWND(id as *mut _)).filter(|i| !desktop_in_front(Some(i)) && i.monitor == monitor)?;
        Some((i.rect, i.zoomed))
    })
}

/// Visible, uncloaked app windows on `monitor` filling the screen in Windows Snap (e.g. left/right split).
#[cfg(windows)]
fn any_snapped_on(monitor: RECT) -> bool {
    struct Ctx {
        monitor: RECT,
        rects: Vec<RECT>,
    }
    unsafe extern "system" fn cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = unsafe { &mut *(lparam.0 as *mut Ctx) };
        unsafe {
            if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
                return BOOL(1);
            }
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
            if ex & (WS_EX_TOOLWINDOW.0 | WS_EX_TRANSPARENT.0) != 0 {
                return BOOL(1);
            }
            let mut cloaked = 0u32;
            let _ = DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, &mut cloaked as *mut u32 as *mut _, std::mem::size_of::<u32>() as u32);
            if cloaked != 0 {
                return BOOL(1);
            }
        }
        if let Some(info) = foreground_info(hwnd) {
            if !desktop_in_front(Some(&info)) && !info.wallpaper && info.monitor == ctx.monitor {
                ctx.rects.push(info.rect);
            }
        }
        BOOL(1)
    }
    let mut ctx = Ctx { monitor, rects: Vec::new() };
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut ctx as *mut Ctx as isize));
    }
    covers_split(&ctx.rects, monitor)
}

#[cfg(not(windows))]
fn any_snapped_on(monitor: RECT) -> bool {
    covers_split(&app_windows_on(monitor).map(|w| w.0).collect::<Vec<_>>(), monitor)
}

/// True when 2+ snapped windows together cover at least 85% of `monitor` (e.g. left/right or 3/4-way Snap).
fn covers_split(rects: &[RECT], monitor: RECT) -> bool {
    let mw = (monitor.right - monitor.left) as i64;
    let mh = (monitor.bottom - monitor.top) as i64;
    if mw <= 0 || mh <= 0 || rects.len() < 2 {
        return false;
    }
    let min_h = (mh * 40) / 100;
    let clipped: Vec<RECT> = rects
        .iter()
        .filter_map(|r| {
            let l = r.left.max(monitor.left);
            let t = r.top.max(monitor.top);
            let right = r.right.min(monitor.right);
            let b = r.bottom.min(monitor.bottom);
            (right > l && (b - t) as i64 >= min_h).then_some(RECT { left: l, top: t, right, bottom: b })
        })
        .collect();
    if clipped.len() < 2 {
        return false;
    }
    let mut xs: Vec<i32> = clipped.iter().flat_map(|r| [r.left, r.right]).collect();
    xs.sort_unstable();
    xs.dedup();
    let mut covered: i64 = 0;
    for w in xs.windows(2) {
        let (x0, x1) = (w[0], w[1]);
        let mut ys: Vec<(i32, i32)> = clipped.iter().filter(|r| r.left <= x0 && r.right >= x1).map(|r| (r.top, r.bottom)).collect();
        if ys.is_empty() {
            continue;
        }
        ys.sort_unstable();
        let (mut cur_t, mut cur_b) = ys[0];
        let mut y_span: i64 = 0;
        for (t, b) in ys.into_iter().skip(1) {
            if t <= cur_b {
                cur_b = cur_b.max(b);
            } else {
                y_span += (cur_b - cur_t) as i64;
                (cur_t, cur_b) = (t, b);
            }
        }
        y_span += (cur_b - cur_t) as i64;
        covered += (x1 - x0) as i64 * y_span;
    }
    covered * 100 >= mw * mh * 85
}
/// Focus is on another screen (or the desktop, whose window spans them all), so whatever covered this
/// one may still do so.
fn elsewhere(fg: Option<&ForegroundInfo>, monitor: RECT) -> bool {
    fg.is_none_or(|f| f.monitor != monitor || matches!(f.class.as_str(), "Progman" | "WorkerW"))
}

/// Something of `hwnd` can be seen. Once the last app closes, Windows can leave the front to a minimized, hidden or empty
/// window: that is the desktop (#315).
fn on_screen(hwnd: HWND) -> bool {
    #[cfg_attr(not(windows), allow(unused_mut))]
    let (mut cloaked, mut r) = (0u32, RECT::default());
    unsafe {
        #[cfg(windows)]
        let _ = DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, &mut cloaked as *mut u32 as *mut _, std::mem::size_of::<u32>() as u32);
        IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool() && cloaked == 0 && GetWindowRect(hwnd, &mut r).is_ok() && r.right - r.left > 1 && r.bottom - r.top > 1
    }
}

/// Window `hwnd` still covers `monitor`.
fn still_covers(hwnd: isize, monitor: RECT) -> bool {
    let h = windows::Win32::Foundation::HWND(hwnd as *mut _);
    (unsafe { IsWindowVisible(h).as_bool() && !IsIconic(h).as_bool() }) && still_covers_monitor(foreground_info(h).as_ref(), monitor)
}

fn run<E: From<Event> + std::fmt::Debug>(state: Arc<Mutex<State>>, poke: Receiver<()>, proxy: EventLoopProxy<E>) {
    let send = |e: Event| proxy.send_event(e.into()).is_ok();
    let (mut generation, mut per): (u64, Vec<PerDock>) = (u64::MAX, Vec::new());
    let mut monitors = monitor_rects();
    let mut last_tick = Instant::now();
    let mut was_gaming = false;
    let mut un_game_since: Option<Instant> = None;
    let mut game_hwnd: isize = 0;
    let mut game_mon = RECT::default();
    loop {
        let (docks, auto_hide, hide_full, hide_max, edge, desktop_only, game_mode, keep_others, adaptive_keep_stretched, adaptive_split_stretch) = {
            let mut s = state.lock();
            if s.generation != generation {
                generation = s.generation;
                reconcile_docks(&mut per, &s.docks);
            }
            for (d, st) in s.docks.iter_mut().zip(per.iter_mut()) {
                if std::mem::take(&mut d.revealed) {
                    st.auto = AutoHide::default();
                }
            }
            (s.docks.clone(), s.auto_hide, s.hide_on_fullscreen, s.hide_on_maximized, s.edge.unwrap_or(DockEdge::Bottom), s.desktop_only, s.game_mode, s.keep_others, s.adaptive_keep_stretched, s.adaptive_split_stretch)
        };
        let now = Instant::now();
        let front = unsafe { GetForegroundWindow() };
        let fg = foreground_info(front);
        let d3d = hide_full && fg.as_ref().is_some_and(d3d_decides) && d3d_fullscreen();
        let cursor = crate::overlay::cursor().map(|(x, y)| POINT { x, y });
        // An app window in front: a desktop-only dock slides away (the edge still brings it back).
        let app_in_front = desktop_only && !desktop_in_front(fg.as_ref()) && on_screen(front);
        // Genie lock: the dock stays put while a window pours into it or back out (its icon is the target).
        let genie = lucent_core::win32::genie::busy();
        let landing = genie && lucent_core::win32::genie::landing(front);
        let mut fast = false;
        // « Mode jeu »: a game in front steps every dock back, on every screen, even in a window.
        if let Some(f) = fg.as_ref().filter(|f| f.game && !f.own_process) {
            game_hwnd = front.0 as isize;
            game_mon = f.monitor;
        }
        let start_over_game = was_gaming
            && fg.as_ref().is_some_and(|f| f.native_start)
            && game_hwnd != 0
            && still_covers(game_hwnd, game_mon);
        let (gaming, game_fast) = resolve_gaming(was_gaming, game_mode, fg.as_ref(), start_over_game, &mut un_game_since, now);
        if !gaming {
            game_hwnd = 0;
        }
        fast |= game_fast;
        if gaming != was_gaming {
            was_gaming = gaming;
            if !send(Event::Game(gaming)) {
                return;
            }
        }
        for (i, (d, st)) in docks.iter().zip(per.iter_mut()).enumerate() {
            let edge = d.edge.unwrap_or(edge);
            // What hides the bar is the window in front; what keeps it stretched may sit behind it.
            let front_max = maximized_on(fg.as_ref(), d.monitor);
            let maximized = if adaptive_keep_stretched || adaptive_split_stretch {
                let transient_focus = fg.as_ref().is_none_or(|f| f.own_process);
                let raw = if transient_focus {
                    st.maximized
                } else {
                    front_max
                        || (adaptive_keep_stretched && any_maximized_on(d.monitor))
                        || (adaptive_split_stretch && !desktop_in_front(fg.as_ref()) && any_snapped_on(d.monitor))
                };
                if raw {
                    st.unmax_since = None;
                    true
                } else if st.maximized {
                    let since = *st.unmax_since.get_or_insert(now);
                    fast = true;
                    now.duration_since(since) < Duration::from_millis(180)
                } else {
                    false
                }
            } else {
                st.unmax_since = None;
                front_max
            };
            let fullscreen = should_hide_for(fg.as_ref(), d.monitor, d3d);
            let stage = stage_alone(st.stage, crate::stage::covers(d.monitor), fg.as_ref(), d.monitor);
            st.stage = stage;
            let video = stage || (fullscreen && fg.as_ref().is_some_and(|f| !f.game && !f.own_process));
            if video != st.video {
                st.video = video;
                if !send(Event::Video(i, video)) {
                    return;
                }
            }
            // Only a maximized window hides it (no fullscreen app, no game): a long rest at the edge shows it.
            let only_max = hide_max && front_max && !(hide_full && fullscreen) && !gaming;
            let mut full = (hide_full && fullscreen) || (hide_max && front_max);
            full |= gaming_hides(gaming, keep_others, fg.as_ref(), d.monitor, st.full == Some(true));
            // No foreground, a Lucent window, or Windows' native Start/Search host (`StartMenuExperienceHost` /
            // `SearchHost` / `SearchApp`) hovering over a fullscreen app that still covers its monitor is no switch
            // away (#269). Switching to another app or minimizing the fullscreen window (`!still_covers`) sets `switched`.
            let real = is_real_switch(fg.as_ref());
            if full && real {
                st.hold_hwnd = front.0 as isize;
            }
            let (rule, switched) = (full, real || st.hold_hwnd == 0 || !still_covers(st.hold_hwnd, d.monitor));
            full = st.hold.step(rule, switched, now);
            let keep = st.keep_through_genie(genie, landing && only_max, gaming || (hide_full && fullscreen));
            if !full {
                st.hold_hwnd = 0;
            }
            // Settling after a switch: polled fast so the dock comes back on time.
            fast |= full && !rule && switched;
            // `rule`, not `full`: while the hold settles, the window in front is already the one on the other screen.
            // A single dock comes back instead: it would be the only one left.
            let covered_elsewhere = docks.len() > 1 && st.covered_elsewhere((rule && real).then_some(front.0 as isize), fg.as_ref(), d.monitor, |h| still_covers(h, d.monitor));
            full |= covered_elsewhere;
            // Over a fullscreen app: a still cursor at the docked edge (no button down) shows the dock until the cursor
            // leaves it, then it hides again. Always in « Mode jeu »: with the Windows taskbar hidden too, a game in a
            // window otherwise left no taskbar at all (reported: « gamemode hides my taskbar and i cant get it back »). Not
            // over a fullscreen game: aiming low brought the bar up mid-game (#73).
            // No edge reveal over games any more (2026-12-13: nobody used it, and it brought the bar up mid-game): only a
            // screen whose game is not in front (focus on another screen) gets its bar back at the edge.
            #[cfg(not(windows))]
            {
                st.waits_at_edge = !keep && ((full && !stage && (covered_elsewhere || only_max)) || (!full && (auto_hide || app_in_front) && st.auto.is_hidden()));
            }
            if keep {
                full = false;
            } else if full && (covered_elsewhere || only_max) {
                if let Some(c) = cursor {
                    let margin = (AUTO_HIDE_MARGIN * d.scale).round() as i32;
                    let at_edge = d.touches_reveal_edge(c, edge);
                    st.landed &= at_edge;
                    if st.peek {
                        st.peek = at_edge || near_any(c, &d.rects, margin) || in_edge_gap(c, &d.rects, d.monitor, edge);
                    } else {
                        let wait = if only_max { MAXIMIZED_DWELL } else { FULLSCREEN_DWELL };
                        st.peek = st.dwell.step_for(at_edge && !st.landed, buttons_down(), c, now, wait);
                    }
                    fast |= at_edge || st.peek;
                }
                full = !st.peek;
            } else {
                st.peek = false;
                st.dwell.reset();
            }
            if stage {
                (full, st.peek) = (true, false);
            }
            // Never behind a fullscreen app: only a dock on screen is put back over the taskbar.
            if !full && d.hwnd != 0 && crate::overlay::keep_above_taskbar(windows::Win32::Foundation::HWND(d.hwnd as *mut _), d.window) {
                eprintln!("lucent-obsidian: dock {i} put back over the Windows taskbar");
            }
            if maximized != st.maximized {
                st.maximized = maximized;
                if !send(Event::Maximized(i, maximized)) {
                    return;
                }
            }
            if let Some(event) = st.visibility_event(i, full) {
                if full {
                    st.auto.settle();
                }
                if !send(event) {
                    return;
                }
            }
            // The rules say shown, yet its window is hidden (a theme switch, another program) and no change is left to
            // announce: the pointer at the edge brings it back.
            let lost = !full && !st.auto.is_hidden() && d.hwnd != 0 && cursor.is_some_and(|c| d.touches_reveal_edge(c, edge)) && !crate::overlay::is_visible(HWND(d.hwnd as *mut _));
            if lost && !send(Event::AutoHide(i, AutoHideEffect::Reveal)) {
                return;
            }
            // Edge hover never reveals over a fullscreen app (aim flicks).
            let hides = auto_hide || app_in_front;
            // A menu, card or drag left open with the pointer away, no button down and another app in front.
            let margin = (AUTO_HIDE_MARGIN * d.scale).round() as i32;
            let left_open = (hides || full) && d.hold && !genie && !buttons_down() && fg.as_ref().is_none_or(|f| !f.own_process) && cursor.is_some_and(|c| !near_any(c, &d.rects, margin));
            if st.stale.step(left_open, now) && !send(Event::ReleaseHolds(i)) {
                return;
            }
            if full || !hides {
                if !hides && st.auto.is_hidden() {
                    st.auto = AutoHide::default();
                    if !send(Event::AutoHide(i, AutoHideEffect::Reveal)) {
                        return;
                    }
                }
                continue;
            }
            let Some(c) = cursor else { continue };
            let sample = AutoHideSample {
                away: !d.rects.is_empty() && !near_any(c, &d.rects, margin) && !in_edge_gap(c, &d.rects, d.monitor, edge),
                at_edge: d.touches_reveal_edge(c, edge),
                // A window pouring into a hidden bar does not bring it back (#300).
                hold: d.hold || (genie && !st.auto.is_hidden()),
            };
            if let Some(effect) = st.auto.step(true, sample, now) {
                if !send(Event::AutoHide(i, effect)) {
                    return;
                }
            }
            fast |= st.auto.is_leaving() || near_any(c, &[d.window], NEAR_PX);
        }
        // Wayland tells where the pointer is only over a window of ours: a strip waits for it at the edge of a hidden dock.
        #[cfg(not(windows))]
        lucent_win::desk::set_edges(
            docks
                .iter()
                .zip(&per)
                .filter(|(_, st)| st.waits_at_edge)
                .map(|(d, _)| {
                    let (m, w, px) = (d.monitor, d.window, lucent_core::win32::dock::EDGE_REVEAL_PX);
                    match d.edge.unwrap_or(edge) {
                        DockEdge::Bottom => RECT { left: w.left, right: w.right, top: m.bottom - px, bottom: m.bottom },
                        DockEdge::Top => RECT { left: w.left, right: w.right, top: m.top, bottom: m.top + px },
                        DockEdge::Left => RECT { top: w.top, bottom: w.bottom, left: m.left, right: m.left + px },
                        DockEdge::Right => RECT { top: w.top, bottom: w.bottom, left: m.right - px, right: m.right },
                    }
                })
                .collect(),
        );
        if now.duration_since(last_tick) >= MONITOR_POLL {
            last_tick = now;
            let fresh = monitor_rects();
            if fresh != monitors {
                let screens = fresh.len() != monitors.len() || fresh.iter().zip(&monitors).any(|(a, b)| (a.0, a.1, a.2, a.3) != (b.0, b.1, b.2, b.3));
                monitors = fresh;
                if !send(Event::Monitors(screens)) {
                    return;
                }
            }
            if !send(Event::Tick) {
                return;
            }
        }
        let wait = if fast { AUTO_HIDE_POLL } else if !auto_hide && !desktop_only { FULLSCREEN_POLL } else { AUTO_HIDE_IDLE_POLL };
        match poke.recv_timeout(wait) {
            Err(RecvTimeoutError::Disconnected) => return,
            _ => while poke.try_recv().is_ok() {},
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_announces_the_free_screen_even_when_the_game_hides_the_primary() {
        let mut per = Vec::new();
        let docks = [1, 2].map(|hwnd| Dock { hwnd, ..Dock::default() });
        reconcile_docks(&mut per, &docks);
        assert_eq!(per[0].visibility_event(0, true), Some(Event::Fullscreen(0, 1, true)));
        assert_eq!(per[1].visibility_event(1, false), Some(Event::Fullscreen(1, 2, false)));
        reconcile_docks(&mut per, &docks);
        assert_eq!(per[1].visibility_event(1, false), None);
        assert_eq!(per[0].visibility_event(0, false), Some(Event::Fullscreen(0, 1, false)));
    }

    #[test]
    fn a_fullscreen_video_keeps_its_screen_while_another_one_is_used() {
        let here = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
        let small = RECT { left: 100, top: 100, right: 900, bottom: 700 };
        let on_other = ForegroundInfo { monitor: RECT { left: 1920, right: 3840, ..here }, ..fg("Chrome_WidgetWin_1", small, false) };
        let (chat, note) = (Some(&on_other), fg("Notepad", small, false));
        const VIDEO: isize = 7;
        let covers = |h: isize| h == VIDEO;
        let mut st = PerDock::default();
        assert!(!st.covered_elsewhere(None, chat, here, covers), "nothing covers it");
        // The video in front hides the dock by the usual rule; then a click on the other screen, however long.
        assert!(!st.covered_elsewhere(Some(VIDEO), None, here, covers));
        assert!((0..3).all(|_| st.covered_elsewhere(None, chat, here, covers)));
        // Alt+Tab opened over the video, then back to the other screen.
        assert!(!st.covered_elsewhere(None, Some(&fg("XamlExplorerHostIslandWindow", here, false)), here, covers));
        assert!(st.covered_elsewhere(None, chat, here, covers));
        // An app over the video: the dock is that app's again, on the other screen too.
        assert!(!st.covered_elsewhere(None, Some(&note), here, covers));
        assert!(!st.covered_elsewhere(None, chat, here, covers));
        // The video left fullscreen while the other screen was in use.
        assert!(!st.covered_elsewhere(Some(VIDEO), None, here, covers));
        assert!(!st.covered_elsewhere(None, chat, here, |_| false) && st.cover == 0);
    }

    #[test]
    fn a_window_animation_never_blinks_the_dock() {
        let shown = || PerDock { full: Some(false), peek: true, hold: FullscreenHold::new(true), ..PerDock::default() };
        // Minimizing: stays on screen, and the « hidden » hold is dropped so it does not vanish afterwards.
        let mut st = shown();
        assert!(st.keep_through_genie(true, false, false) && st.peek);
        assert!(!st.hold.step(false, true, Instant::now()));
        // The restored window landed: the peek ends and the edge must be left first.
        let mut st = shown();
        assert!(!st.keep_through_genie(true, true, false) && !st.peek && st.landed);
        // A hidden dock, a fullscreen app or no animation: the usual rules.
        assert!(!PerDock { full: Some(true), ..PerDock::default() }.keep_through_genie(true, false, false));
        assert!(!shown().keep_through_genie(true, false, true) && !shown().keep_through_genie(false, false, false));
    }

    fn fg(class: &str, rect: RECT, zoomed: bool) -> ForegroundInfo {
        let monitor = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
        ForegroundInfo { class: class.into(), own_process: false, zoomed, has_caption: true, has_thick_frame: true, rect, monitor, game: false, wallpaper: false, native_start: false }
    }

    #[test]
    fn stage_keeps_its_screen_until_an_app_comes_over_it() {
        let (here, there) = (RECT { left: 0, top: 0, right: 1920, bottom: 1080 }, RECT { left: 1920, top: 0, right: 3840, bottom: 1080 });
        let app = |monitor, own_process| ForegroundInfo { monitor, own_process, ..fg("App", here, false) };
        let stage = ForegroundInfo { class: crate::stage::CLASS.into(), ..app(here, true) };
        let mut alone = false;
        let mut step = |covers, fg: Option<&ForegroundInfo>| {
            alone = stage_alone(alone, covers, fg, here);
            alone
        };
        assert!(step(true, Some(&stage)));
        assert!(step(true, Some(&app(there, false))), "working on the other screen");
        assert!(step(true, Some(&app(here, true))), "the menu over Stage alone: the bar shows for it only");
        assert!(!step(true, Some(&app(here, false))));
        assert!(!step(true, None) && !step(true, Some(&app(here, true))), "the menu opened over that app takes the focus: its bar stays");
        assert!(step(true, Some(&stage)));
        assert!(!step(false, Some(&stage)), "closed");
    }

    #[test]
    fn the_reveal_zone_follows_each_monitor_edge() {
        let monitor = RECT { left: 1920, top: -150, right: 3520, bottom: 750 };
        let side = RECT { left: 1920, top: -100, right: 2550, bottom: 710 };
        let horizontal = RECT { left: 1960, top: 440, right: 3490, bottom: 750 };
        for (edge, window, cursor, outside_span) in [
            (DockEdge::Left, side, POINT { x: 1920, y: 300 }, POINT { x: 1920, y: -130 }),
            (DockEdge::Right, RECT { left: 2890, right: 3520, ..side }, POINT { x: 3519, y: 300 }, POINT { x: 3519, y: -130 }),
            (DockEdge::Top, RECT { top: -150, bottom: 160, ..horizontal }, POINT { x: 2800, y: -150 }, POINT { x: 1930, y: -150 }),
            (DockEdge::Bottom, horizontal, POINT { x: 2800, y: 749 }, POINT { x: 1930, y: 749 }),
        ] {
            let dock = Dock { monitor, window, ..Dock::default() };
            assert!(dock.touches_reveal_edge(cursor, edge), "{edge:?}");
            assert!(!dock.touches_reveal_edge(outside_span, edge), "{edge:?}");
            assert!(!dock.touches_reveal_edge(POINT { x: 1919, y: 300 }, edge), "{edge:?}");
        }
    }

    #[test]
    fn desktop_only_and_the_adaptive_bar_read_the_foreground() {
        let mon = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
        let small = RECT { left: 100, top: 100, right: 900, bottom: 700 };
        assert!(desktop_in_front(None));
        assert!(desktop_in_front(Some(&fg("Progman", mon, false))));
        assert!(!desktop_in_front(Some(&fg("Chrome_WidgetWin_1", small, false))));
        assert!(!maximized_on(Some(&fg("Chrome_WidgetWin_1", small, false)), mon));
        assert!(maximized_on(Some(&fg("Chrome_WidgetWin_1", small, true)), mon));
        assert!(maximized_on(Some(&fg("Chrome_WidgetWin_1", mon, false)), mon));
        assert!(!maximized_on(Some(&fg("WorkerW", mon, false)), mon), "the wallpaper never stretches the bar");
        let other = RECT { left: 1920, top: 0, right: 3840, bottom: 1080 };
        assert!(!maximized_on(Some(&fg("Chrome_WidgetWin_1", small, true)), other));
        // A covered screen is let go only once something on that screen comes to the front.
        assert!(elsewhere(Some(&fg("Chrome_WidgetWin_1", small, false)), other));
        assert!(elsewhere(Some(&fg("WorkerW", mon, false)), mon) && elsewhere(None, mon));
        assert!(!elsewhere(Some(&fg("Chrome_WidgetWin_1", small, false)), mon));
    }

    #[test]
    fn gaming_mode_holds_across_transient_foreground_drops() {
        let mon = RECT { left: 0, top: 0, right: 2560, bottom: 1440 };
        let mut since = None;
        let t0 = Instant::now();
        // Transient NULL foreground keeps game mode active until NULL_FG_GRACE elapses.
        assert_eq!(resolve_gaming(true, true, None, false, &mut since, t0), (true, true));
        assert_eq!(resolve_gaming(true, true, None, false, &mut since, t0 + Duration::from_millis(500)), (true, true));
        assert_eq!(resolve_gaming(true, true, None, false, &mut since, t0 + NULL_FG_GRACE + Duration::from_millis(1)), (false, false));
        // Brief non-game overlay flicker (< 350 ms) holds, then exits once sustained.
        let chrome = fg("Chrome_WidgetWin_1", mon, false);
        assert_eq!(resolve_gaming(true, true, Some(&chrome), false, &mut since, t0), (true, true));
        assert_eq!(resolve_gaming(true, true, Some(&chrome), false, &mut since, t0 + GAME_LEAVE_GRACE + Duration::from_millis(1)), (false, false));
        // Lucent's own foreground (e.g. Win key Search) leaves immediately.
        let own = ForegroundInfo { own_process: true, ..chrome };
        assert_eq!(resolve_gaming(true, true, Some(&own), false, &mut since, t0), (false, false));
    }

    #[test]
    fn native_start_over_covering_game_holds_game_mode_and_fullscreen() {
        let mon = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
        let start = ForegroundInfo { native_start: true, ..fg("Windows.UI.Core.CoreWindow", mon, false) };
        let own = ForegroundInfo { own_process: true, ..fg("LucentObsidianDock", mon, false) };
        let chrome = fg("Chrome_WidgetWin_1", mon, false);
        assert!(!is_real_switch(None));
        assert!(!is_real_switch(Some(&own)));
        assert!(!is_real_switch(Some(&start)));
        assert!(is_real_switch(Some(&chrome)));

        // FullscreenHold stays hidden while native Start hovers over a still-covering fullscreen app.
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        let mut hold = FullscreenHold::new(true);
        let switched_with_start = is_real_switch(Some(&start));
        assert!(hold.step(false, switched_with_start, ms(100)));
        assert!(hold.step(false, switched_with_start, ms(5100)));
        // Minimizing the fullscreen game (!still_covers) unhides after FULLSCREEN_SETTLE.
        let switched_minimized = true;
        assert!(hold.step(false, switched_minimized, ms(5200)));
        assert!(!hold.step(false, switched_minimized, ms(5450)));

        // Switching to a real app while fullscreen was held also unhides after FULLSCREEN_SETTLE.
        let mut hold2 = FullscreenHold::new(true);
        let switched_app = is_real_switch(Some(&chrome));
        assert!(hold2.step(false, switched_app, ms(100)));
        assert!(!hold2.step(false, switched_app, ms(350)));

        // Game Mode stays active indefinitely while start_over_game is true, then drops after GAME_LEAVE_GRACE.
        let mut since = None;
        assert_eq!(resolve_gaming(true, true, Some(&start), true, &mut since, t0), (true, false));
        assert_eq!(resolve_gaming(true, true, Some(&start), true, &mut since, t0 + Duration::from_secs(30)), (true, false));
        assert_eq!(resolve_gaming(true, true, Some(&start), false, &mut since, t0 + Duration::from_secs(31)), (true, true));
        assert_eq!(resolve_gaming(true, true, Some(&start), false, &mut since, t0 + Duration::from_secs(31) + GAME_LEAVE_GRACE + Duration::from_millis(1)), (false, false));
    }

    #[test]
    fn game_leave_grace_never_flashes_bar_on_other_screen() {
        let m1 = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
        let m2 = RECT { left: 1920, top: 0, right: 3840, bottom: 1080 };
        let game = ForegroundInfo { game: true, monitor: m1, ..fg("UnrealWindow", m1, false) };
        let chrome_m2 = ForegroundInfo { monitor: m2, ..fg("Chrome_WidgetWin_1", m2, false) };
        let overlay_m1 = ForegroundInfo { monitor: m1, ..fg("Chrome_WidgetWin_1", m1, false) };
        // Active game on m1 with keep_others on hides only m1.
        assert!(gaming_hides(true, true, Some(&game), m1, false));
        assert!(!gaming_hides(true, true, Some(&game), m2, false));
        // Clicking a non-game window on m2 during GAME_LEAVE_GRACE hides neither bar
        // (`covered_elsewhere` keeps m1 behind the game without stealing m1's cover HWND).
        assert!(!gaming_hides(true, true, Some(&chrome_m2), m2, false));
        assert!(!gaming_hides(true, true, Some(&chrome_m2), m1, true));
        // Non-game flicker on m1 while m1 was already hidden keeps m1 hidden.
        assert!(gaming_hides(true, true, Some(&overlay_m1), m1, true));
        // With keep_others off, game mode still hides both screens.
        assert!(gaming_hides(true, false, Some(&chrome_m2), m1, true));
        assert!(gaming_hides(true, false, Some(&chrome_m2), m2, false));
    }
    #[test]
    fn split_screen_windows_count_as_maximized_coverage() {
        let mon = RECT { left: 0, top: 0, right: 2560, bottom: 1440 };
        let left = RECT { left: 0, top: 0, right: 1280, bottom: 1382 };
        let right = RECT { left: 1280, top: 0, right: 2560, bottom: 1382 };
        assert!(!covers_split(&[left], mon));
        assert!(covers_split(&[left, right], mon));
        // Two small floating windows do not trigger stretch.
        let s1 = RECT { left: 100, top: 100, right: 700, bottom: 800 };
        let s2 = RECT { left: 800, top: 100, right: 1400, bottom: 800 };
        assert!(!covers_split(&[s1, s2], mon));
    }
}

/// Every monitor's rect and work area, in enumeration order: a change means a hot-plug, a move, a resolution change,
/// or the taskbar / appbars settling on the new size a little after it (a game that switched to 4:3 and back): the
/// docks are placed again on the final work area, not on the one Windows reported mid-change.
#[cfg(windows)]
fn monitor_rects() -> Vec<(i32, i32, i32, i32, i32, i32, i32, i32)> {
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITORINFO};
    type Out = Vec<(i32, i32, i32, i32, i32, i32, i32, i32)>;
    unsafe extern "system" fn each(m: HMONITOR, _: HDC, r: *mut RECT, data: LPARAM) -> BOOL {
        let out = unsafe { &mut *(data.0 as *mut Out) };
        let r = unsafe { *r };
        let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let w = if unsafe { GetMonitorInfoW(m, &mut info) }.as_bool() { info.rcWork } else { r };
        out.push((r.left, r.top, r.right, r.bottom, w.left, w.top, w.right, w.bottom));
        BOOL(1)
    }
    let mut out: Out = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(each), LPARAM(&mut out as *mut _ as isize));
    }
    out
}

#[cfg(not(windows))]
fn monitor_rects() -> Vec<(i32, i32, i32, i32, i32, i32, i32, i32)> {
    lucent_win::desk::monitors().into_iter().map(|m| (m.rect.left, m.rect.top, m.rect.right, m.rect.bottom, m.work.left, m.work.top, m.work.right, m.work.bottom)).collect()
}
