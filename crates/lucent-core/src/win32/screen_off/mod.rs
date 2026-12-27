//! « Turn screens off » (brightness flyout): chosen monitors go dark until the user brings them back.
//!
//! Each monitor goes dark the best way it manages (`Method`), picked automatically: DDC/CI power-off, else removal
//! from the desktop, else (the last screen on it) a black cover over a dimmed backlight. A power-off is checked a
//! few seconds later; a monitor that fails it, or does not power back on, is remembered and never asked again.
//! Windows on a covered screen move to a lit one and return on wake. The wake shortcut lights everything; a click
//! does too when all are dark, and until then no other key or mouse input reaches any program.
//!
//! One worker thread owns every change and only runs while something is dark.

mod display;
mod input;
mod store;
mod windows_home;

use std::sync::atomic::{AtomicU32, Ordering::SeqCst};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use once_cell::sync::{Lazy, OnceCell};
use parking_lot::Mutex;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{BLACK_BRUSH, GetStockObject, HBRUSH};
use windows::Win32::System::Power::{GetPwrCapabilities, SYSTEM_POWER_CAPABILITIES};
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, HOT_KEY_MODIFIERS, LASTINPUTINFO, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, RegisterHotKey, UnregisterHotKey, VK_F9};
use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, HWND_TOPMOST, KillTimer, MSG, PM_NOREMOVE, PeekMessageW, PostThreadMessageW, RegisterClassW, SC_MONITORPOWER, SW_HIDE, SWP_NOACTIVATE, SWP_SHOWWINDOW, SetCursor, SetTimer, SetWindowPos, ShowWindow, WM_APP, WM_HOTKEY, WM_SETCURSOR, WM_SYSCOMMAND, WM_TIMER, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP};
use windows::core::w;

use self::store::{Dark, Method, Store};
use self::windows_home::Homes;
use super::brightness;

/// The wake shortcuts offered in Settings: (id, label, modifiers, key).
pub const WAKE_KEYS: [(&str, &str, HOT_KEY_MODIFIERS, u16); 4] = [
    ("ctrl-alt-m", "Ctrl + Alt + M", HOT_KEY_MODIFIERS(MOD_CONTROL.0 | MOD_ALT.0), b'M' as u16),
    ("ctrl-alt-w", "Ctrl + Alt + W", HOT_KEY_MODIFIERS(MOD_CONTROL.0 | MOD_ALT.0), b'W' as u16),
    ("ctrl-alt-shift-m", "Ctrl + Alt + Shift + M", HOT_KEY_MODIFIERS(MOD_CONTROL.0 | MOD_ALT.0 | MOD_SHIFT.0), b'M' as u16),
    ("f9", "F9", HOT_KEY_MODIFIERS(0), VK_F9.0),
];

/// The shortcut a saved id names (the first one for an unknown id).
fn wake_key(id: &str) -> &'static (&'static str, &'static str, HOT_KEY_MODIFIERS, u16) {
    WAKE_KEYS.iter().find(|k| k.0 == id).unwrap_or(&WAKE_KEYS[0])
}

pub fn wake_key_label(id: &str) -> &'static str {
    wake_key(id).1
}

/// What brings the screens back (from `Settings`).
#[derive(Debug, Clone, PartialEq)]
pub struct Wake {
    /// A `WAKE_KEYS` id.
    pub key: String,
    /// "left" | "right" | "middle" | "any", or None. Only used when every screen is dark.
    pub click: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Screen {
    /// The monitor's device path.
    pub id: String,
    /// The number on its square, from 1.
    pub number: u32,
    pub off: bool,
    /// GDI device name, as in the brightness ids.
    pub device: String,
    pub internal: bool,
}

enum Command {
    Off(Vec<String>, Wake, mpsc::Sender<Result<(), String>>),
    On(Vec<String>),
    Quit,
}

const WM_COMMAND_QUEUED: u32 = WM_APP + 1;
/// How long after a power-off the monitor is asked whether it stayed off.
const VERIFY_AFTER: Duration = Duration::from_secs(5);

static COMMANDS: Lazy<Mutex<Vec<Command>>> = Lazy::new(|| Mutex::new(Vec::new()));
static THREAD_ID: AtomicU32 = AtomicU32::new(0);
static THREAD: Lazy<Mutex<Option<std::thread::JoinHandle<()>>>> = Lazy::new(|| Mutex::new(None));
static STORE: Lazy<Mutex<Store>> = Lazy::new(|| Mutex::new(store::load()));
/// The number of a monitor that did not answer the power-on (0: none): it needs its own power button.
static STUCK: AtomicU32 = AtomicU32::new(0);

/// Persists a proposed store change before making it visible to the worker or touching a display.
fn update(change: impl FnOnce(&mut Store)) -> Result<(), String> {
    let mut current = STORE.lock();
    let mut next = (*current).clone();
    change(&mut next);
    store::save(&next).map_err(|error| {
        let message = format!("could not save screen recovery state: {error}");
        crate::win32::exit_log(&message);
        message
    })?;
    *current = next;
    Ok(())
}

/// Changes in-memory state even if persistence fails. Used only after a recovery record already exists,
/// where keeping the current session usable is safer and the old record remains a valid startup fallback.
fn remember(change: impl FnOnce(&mut Store)) {
    let mut current = STORE.lock();
    change(&mut current);
    if let Err(error) = store::save(&current) {
        crate::win32::exit_log(&format!("[lucent] could not update screens.json: {error}"));
    }
}

/// Every monitor on the desktop, plus the dark ones that left it, so each can be brought back from the menu.
pub fn screens() -> Vec<Screen> {
    let active = display::active();
    let s = STORE.lock();
    let mut out: Vec<Screen> = s
        .dark
        .iter()
        .map(|d| {
            let device = active.iter().find(|m| m.id == d.id).map_or(&d.device, |m| &m.device).clone();
            Screen { id: d.id.clone(), number: d.number, off: true, device, internal: d.internal }
        })
        .collect();
    let mut number = 1;
    for m in active {
        if out.iter().any(|o| o.id == m.id) {
            continue;
        }
        while out.iter().any(|o| o.number == number) {
            number += 1;
        }
        out.push(Screen { id: m.id, number, off: false, device: m.device, internal: m.internal });
    }
    out.sort_by_key(|o| o.number);
    out
}

/// The monitor waiting for its power button, if any.
pub fn stuck() -> Option<u32> {
    Some(STUCK.load(SeqCst)).filter(|n| *n != 0)
}

/// Whether the brightness id (`ddc:<device>:<n>` or `internal`) belongs to a darkened screen.
pub(crate) fn holds(brightness_id: &str) -> bool {
    STORE.lock().dark.iter().any(|d| {
        if d.internal { brightness_id == "internal" } else { brightness_id.starts_with(&format!("ddc:{}:", d.device)) }
    })
}

fn send(command: Command) {
    let thread = THREAD_ID.load(SeqCst);
    if thread != 0 {
        COMMANDS.lock().push(command);
        unsafe {
            let _ = PostThreadMessageW(thread, WM_COMMAND_QUEUED, WPARAM(0), LPARAM(0));
        }
    }
}

fn request(command: impl FnOnce(mpsc::Sender<Result<(), String>>) -> Command) -> Result<(), String> {
    // Let the click on the button be released first.
    std::thread::sleep(Duration::from_millis(300));
    start()?;
    let (done, result) = mpsc::channel();
    send(command(done));
    result.recv().unwrap_or_else(|_| Err("the screen worker stopped".into()))
}

/// Darken the screens in `ids`. Blocking: call it off the UI thread.
pub fn off(ids: &[String], wake_on: &Wake) -> Result<(), String> {
    request(|done| Command::Off(ids.to_vec(), wake_on.clone(), done))
}

/// Light these screens again.
pub fn on(ids: Vec<String>) {
    send(Command::On(ids));
}

static LISTENER: OnceCell<Box<dyn Fn() + Send + Sync>> = OnceCell::new();

/// Calls `changed` whenever screens have gone dark or come back, so their brightness can be re-read at once.
pub fn on_change(changed: impl Fn() + Send + Sync + 'static) {
    let _ = LISTENER.set(Box::new(changed));
}

fn changed() {
    if let Some(listener) = LISTENER.get() {
        listener();
    }
}

/// Light every screen and wait for it (app exit). No-op when none are dark.
pub fn wake() {
    // Held until the worker is done, so a second caller waits too instead of exiting mid-restore.
    let mut thread = THREAD.lock();
    send(Command::Quit);
    if let Some(handle) = thread.take() {
        let _ = handle.join();
    }
}

/// At startup: light what a crash or a power cut left dark.
pub fn recover() {
    {
        let s = STORE.lock();
        if s.dark.is_empty() && s.unrestored.is_empty() {
            return;
        }
    }
    let _ = std::thread::Builder::new().name("lucent-screens-recover".into()).spawn(|| {
        display::reattach();
        std::thread::sleep(Duration::from_secs(2));
        let dark: Vec<Dark> = {
            let s = STORE.lock();
            s.dark.iter().chain(&s.unrestored).cloned().collect()
        };
        let failed = relight_all(&dark);
        remember(|s| s.relit(&dark, &failed));
        changed();
    });
}

fn start() -> Result<(), String> {
    let mut thread = THREAD.lock();
    if THREAD_ID.load(SeqCst) != 0 {
        return Ok(());
    }
    if let Some(old) = thread.take() {
        let _ = old.join();
    }
    let (ready, started) = mpsc::channel();
    *thread = Some(std::thread::Builder::new().name("lucent-screens".into()).spawn(move || worker(ready)).map_err(|e| e.to_string())?);
    match started.recv() {
        Ok(Ok(())) => Ok(()),
        Ok(Err(error)) => {
            if let Some(handle) = thread.take() {
                let _ = handle.join();
            }
            Err(error)
        }
        Err(_) => {
            if let Some(handle) = thread.take() {
                let _ = handle.join();
            }
            Err("the screen worker did not start".into())
        }
    }
}

/// All at once: each monitor takes a second or more to answer, and they need not wait for each other.
/// Returns the ids of those that did not take their state back.
fn relight_all(dark: &[Dark]) -> Vec<String> {
    std::thread::scope(|scope| {
        let running: Vec<_> = dark.iter().map(|d| (d, scope.spawn(move || relight(d)))).collect();
        running.into_iter().filter_map(|(d, t)| (!t.join().unwrap_or(false)).then(|| d.id.clone())).collect()
    })
}

/// The monitor's own state back (power, backlight). Disconnected ones must be back on the desktop first.
fn relight(d: &Dark) -> bool {
    let device = display::active().into_iter().find(|m| m.id == d.id).map_or_else(|| d.device.clone(), |m| m.device);
    let mut powered = true;
    if d.method == Method::Power {
        let lit = (0..4).any(|attempt| {
            if attempt > 0 {
                std::thread::sleep(Duration::from_millis(700));
            }
            brightness::set_power(&device, true) && brightness::power(&device) != Some(false)
        });
        powered = lit;
        if !lit {
            STUCK.store(d.number, SeqCst);
            // Never trusted with a power-off again.
            remember(|s| {
                s.no_power.insert(d.id.clone());
            });
        }
    }
    brightness::undim(&device, d.internal, &d.levels) && powered
}

#[derive(Default)]
struct Worker {
    covers: Vec<(String, HWND)>,
    /// What is off the desktop now.
    detached: Vec<String>,
    /// What was last asked to leave it: the desktop is only touched when this changes.
    wanted: Vec<String>,
    homes: Homes,
    /// Power-offs to check: (id, when, the monitor refused the message).
    verify: Vec<(String, Instant, bool)>,
    /// The registered wake shortcut: (id in `WAKE_KEYS`, hotkey id).
    key: Option<(String, i32)>,
    /// The monitors on the desktop at the last look.
    seen: Vec<String>,
    last_tick: Option<Instant>,
    blanked_input: u32,
}

fn worker(ready: mpsc::Sender<Result<(), String>>) {
    let mut w = Worker::default();
    let mut msg = MSG::default();
    unsafe {
        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
        let class = WNDCLASSW {
            lpfnWndProc: Some(cover_proc),
            hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
            lpszClassName: w!("LucentScreenCover"),
            ..Default::default()
        };
        RegisterClassW(&class);
        let thread = GetCurrentThreadId();
        let hook = match input::start(thread) {
            Ok(hook) => hook,
            Err(error) => {
                let _ = ready.send(Err(error));
                return;
            }
        };
        let timer = SetTimer(None, 0, 500, None);
        if timer == 0 {
            let _ = ready.send(Err("could not start the screen-monitoring timer".into()));
            drop(hook);
            return;
        }
        THREAD_ID.store(thread, SeqCst);
        let _ = ready.send(Ok(()));

        let mut quit = false;
        while !quit && GetMessageW(&mut msg, None, 0, 0).as_bool() {
            match msg.message {
                WM_COMMAND_QUEUED => {
                    let queued: Vec<Command> = COMMANDS.lock().drain(..).collect();
                    for command in queued {
                        match command {
                            Command::Off(ids, wake_on, done) => {
                                let result = w.arm(&wake_on).and_then(|()| w.darken(&ids));
                                let _ = done.send(result);
                            }
                            Command::On(ids) => w.light(&ids),
                            Command::Quit => quit = true,
                        }
                    }
                }
                WM_HOTKEY | input::WM_WAKE_CLICK => quit = true,
                WM_TIMER => w.tick(),
                _ => {
                    DispatchMessageW(&msg);
                }
            }
            quit |= STORE.lock().dark.is_empty();
        }

        THREAD_ID.store(0, SeqCst);
        COMMANDS.lock().clear();
        drop(hook);
        w.verify.clear();
        let all: Vec<String> = STORE.lock().dark.iter().map(|d| d.id.clone()).collect();
        w.light(&all);
        let _ = KillTimer(None, timer);
        if let Some((_, id)) = w.key.take() {
            let _ = UnregisterHotKey(None, id);
        }
    }
}

impl Worker {
    /// The way back comes first: without the shortcut, nothing goes dark.
    fn arm(&mut self, wake_on: &Wake) -> Result<(), String> {
        let k = wake_key(&wake_on.key);
        if self.key.as_ref().is_none_or(|(id, _)| *id != wake_on.key) {
            // The new shortcut is registered before the old one goes: if it is taken, the old one still wakes.
            let next = if self.key.as_ref().is_some_and(|(_, n)| *n == 1) { 2 } else { 1 };
            unsafe {
                RegisterHotKey(None, next, k.2 | MOD_NOREPEAT, u32::from(k.3))
                    .map_err(|_| "the wake shortcut is used by another app: pick another one in Settings".to_string())?;
                if let Some((_, old)) = self.key.replace((wake_on.key.clone(), next)) {
                    let _ = UnregisterHotKey(None, old);
                }
            }
        }
        input::set_click(wake_on.click.as_deref());
        input::set_key(k.2.0, k.3);
        Ok(())
    }

    fn darken(&mut self, ids: &[String]) -> Result<(), String> {
        STUCK.store(0, SeqCst);
        self.apply(ids)
    }

    /// Puts screens in the dark, choosing each one's method. Recovery state is committed before the first change.
    fn apply(&mut self, ids: &[String]) -> Result<(), String> {
        let numbered = screens();
        let active = display::active();
        let no_power = STORE.lock().no_power.clone();
        // Windows cannot run with no screen: one always stays on the desktop.
        let mut spare = active.len().saturating_sub(1);
        let mut fresh = Vec::new();
        for screen in numbered.iter().filter(|s| !s.off && ids.contains(&s.id)) {
            let Some(m) = active.iter().find(|m| m.id == screen.id) else { continue };
            let method = if !m.internal && !no_power.contains(&m.id) && brightness::power(&m.device).is_some() {
                Method::Power
            } else if spare > 0 {
                spare -= 1;
                Method::Disconnect
            } else {
                Method::Cover
            };
            // A screen still dimmed from a failed restore: its real levels are the saved ones.
            // Read on its own line, so the store is not locked while the monitor is asked.
            let saved = STORE.lock().unrestored.iter().find(|d| d.id == m.id).map(|d| d.levels.clone());
            fresh.push(Dark {
                id: m.id.clone(),
                number: screen.number,
                device: m.device.clone(),
                internal: m.internal,
                method,
                levels: saved.unwrap_or_else(|| brightness::levels(&m.device, m.internal)),
            });
        }
        if fresh.is_empty() {
            return Ok(());
        }
        // Save every selected screen and its original brightness in one transaction. If this fails, nothing
        // has been changed yet, so the user can safely retry without being left with a dark display.
        update(|s| {
            s.unrestored.retain(|d| !fresh.iter().any(|f| f.id == d.id));
            s.dark.extend(fresh.clone());
        })?;

        // Windows leave and covers go up first, so nothing shows while the hardware catches up.
        self.refresh();
        for d in fresh {
            if self.detached.contains(&d.id) {
                continue;
            }
            // The original levels are already on disk before we touch the backlight.
            brightness::dim(&d.device, d.internal, &d.levels);
            if d.method == Method::Disconnect {
                remember(|s| {
                    if let Some(saved) = s.dark.iter_mut().find(|saved| saved.id == d.id) {
                        // Windows refused to remove it: it is only covered.
                        saved.method = Method::Cover;
                    }
                });
            }
            if d.method == Method::Power {
                let refused = !brightness::set_power(&d.device, false);
                let when = if refused { Instant::now() } else { Instant::now() + VERIFY_AFTER };
                self.verify.push((d.id, when, refused));
            }
        }
        changed();
        Ok(())
    }

    /// A monitor that refused the power-off, lit itself again or left the desktop goes dark the next best way.
    fn verify_power_offs(&mut self) {
        let now = Instant::now();
        let (due, later): (Vec<_>, Vec<_>) = std::mem::take(&mut self.verify).into_iter().partition(|v| v.1 <= now);
        self.verify = later;
        for (id, _, refused) in due {
            let failed = refused || display::active().iter().find(|m| m.id == id).is_none_or(|m| brightness::power(&m.device) == Some(true));
            if !failed {
                continue;
            }
            remember(|s| {
                s.no_power.insert(id.clone());
            });
            let ids = [id];
            self.light(&ids);
            if stuck().is_none() {
                let _ = self.apply(&ids);
            }
        }
    }

    fn light(&mut self, ids: &[String]) {
        self.verify.retain(|v| !ids.contains(&v.0));
        let leaving: Vec<Dark> = STORE.lock().dark.iter().filter(|d| ids.contains(&d.id)).cloned().collect();
        if leaving.is_empty() {
            return;
        }
        // Keep recovery records until the monitors are restored. Disconnecting monitors must rejoin the
        // desktop first; marking them as covers makes refresh reattach them without forgetting recovery state.
        remember(|s| {
            for d in &mut s.dark {
                if ids.contains(&d.id) && d.method == Method::Disconnect {
                    d.method = Method::Cover;
                }
            }
        });
        self.refresh();
        let failed = relight_all(&leaving);
        remember(|s| s.relit(&leaving, &failed));
        self.refresh();
        self.homes.restore(ids);
        changed();
    }

    fn tick(&mut self) {
        self.verify_power_offs();
        let resumed = self.last_tick.is_some_and(|t| t.elapsed() > Duration::from_secs(10));
        self.last_tick = Some(Instant::now());
        let before = std::mem::take(&mut self.seen);
        self.refresh();
        // After sleep or a cable change monitors come back on: power them off again.
        if resumed || (!before.is_empty() && before != self.seen) {
            let powered: Vec<String> = STORE.lock().dark.iter().filter(|d| d.method == Method::Power).map(|d| d.device.clone()).collect();
            for device in powered {
                brightness::set_power(&device, false);
            }
        }
        // The last lit screen was unplugged: light the rest rather than leave the user blind.
        let dark: Vec<String> = STORE.lock().dark.iter().map(|d| d.id.clone()).collect();
        let lost_lit = before.iter().any(|id| !dark.contains(id) && !self.seen.contains(id));
        if lost_lit && self.seen.iter().all(|id| dark.contains(id)) {
            self.light(&dark);
        }
        self.blank_leftovers();
    }

    /// Every screen dark, some only covered: the system's monitor power-off removes their glow too. Windows wakes
    /// them on mouse movement (under the covers), so it is sent again once the input stops. Not on Modern Standby,
    /// where it would put the PC to sleep.
    fn blank_leftovers(&mut self) {
        let lit = {
            let s = STORE.lock();
            self.seen.iter().any(|id| !s.dark.iter().any(|d| &d.id == id)) || !s.dark.iter().any(|d| d.method == Method::Cover)
        };
        let Some((_, cover)) = self.covers.first() else { return };
        if lit || !self.verify.is_empty() {
            return;
        }
        let mut capabilities = SYSTEM_POWER_CAPABILITIES::default();
        let mut input = LASTINPUTINFO { cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
        unsafe {
            if !GetPwrCapabilities(&mut capabilities) || capabilities.AoAc || !GetLastInputInfo(&mut input).as_bool() {
                return;
            }
            if input.dwTime != self.blanked_input && GetTickCount().wrapping_sub(input.dwTime) > 3000 {
                self.blanked_input = input.dwTime;
                DefWindowProcW(*cover, WM_SYSCOMMAND, WPARAM(SC_MONITORPOWER as usize), LPARAM(2));
            }
        }
    }

    /// Makes the desktop match the store: detached screens, covers, windows and cursor.
    fn refresh(&mut self) {
        let dark = STORE.lock().dark.clone();
        let mut detach: Vec<String> = dark.iter().filter(|d| d.method == Method::Disconnect).map(|d| d.id.clone()).collect();
        if detach != self.wanted {
            self.wanted = detach.clone();
            if !self.detached.is_empty() {
                display::reattach();
                self.detached.clear();
            }
            // Windows cannot run with no screen: the last one stays, under its cover.
            if detach.len() >= display::active().len() {
                detach.pop();
            }
            // Windows moves their windows itself: note where they were, to send them home on wake.
            self.homes.remember(&detach);
            if !detach.is_empty() && display::detach(&detach) {
                self.detached = detach;
            }
        }

        let all = display::active();
        self.seen = all.iter().map(|m| m.id.clone()).collect();
        let is_dark = |id: &str| dark.iter().any(|d| d.id == id);
        input::set_layout(all.iter().map(|m| (m.rect, is_dark(&m.id))).collect());

        self.covers.retain(|(id, window)| {
            let keep = is_dark(id);
            if !keep {
                unsafe {
                    let _ = DestroyWindow(*window);
                }
            }
            keep
        });
        for d in &dark {
            if !self.covers.iter().any(|c| c.0 == d.id) {
                let style = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
                let window = unsafe { CreateWindowExW(style, w!("LucentScreenCover"), w!(""), WS_POPUP, 0, 0, 0, 0, None, None, None, None) };
                if let Ok(window) = window {
                    self.covers.push((d.id.clone(), window));
                }
            }
        }
        for (id, window) in &self.covers {
            unsafe {
                match all.iter().find(|m| &m.id == id) {
                    Some(m) => {
                        let r = m.rect;
                        let _ = SetWindowPos(*window, Some(HWND_TOPMOST), r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOACTIVATE | SWP_SHOWWINDOW);
                    }
                    // Gone from the desktop: Windows would drop the cover on a lit screen.
                    None => {
                        let _ = ShowWindow(*window, SW_HIDE);
                    }
                }
            }
        }

        self.homes.evacuate(&all, is_dark);
    }
}

unsafe extern "system" fn cover_proc(window: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_SETCURSOR {
        unsafe { SetCursor(None) };
        return LRESULT(1);
    }
    unsafe { DefWindowProcW(window, msg, wparam, lparam) }
}
