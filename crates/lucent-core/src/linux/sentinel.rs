//! What the desktop tells Lucent: windows, sleep, drives, brightness, and Lucent's own shortcuts. Those are registered
//! with KDE (System Settings › Shortcuts › Lucent Obsidian) with a key only when no other program has it.

use std::collections::HashMap;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use parking_lot::Mutex;
use zbus::zvariant::OwnedValue;

use super::bus;

pub use super::last_external_foreground;

#[derive(Debug, Clone, Copy)]
pub enum SentinelEvent {
    EmergencyRestore,
    SessionEnding,
    /// WM_CLOSE (e.g. a graceful `taskkill`): restore and quit the whole app.
    CloseRequested,
    TaskbarRecreated,
    /// The session moved to a Remote Desktop screen, or back to this PC.
    SessionReturned,
    /// A volume arrived or left (WM_DEVICECHANGE): the USB widget re-lists its drives.
    DevicesChanged,
    /// The laptop panel's brightness changed outside Lucent (Fn keys, Windows' slider), in percent.
    BrightnessChanged(u32),
    ForegroundChanged(isize),
    /// The foreground window maximized, unmaximized, minimized, or finished moving/resizing.
    WindowStateChanged,
    /// Alt+Space (`searchHotkey`): open Lucent search.
    SearchHotkey,
    /// The dictation shortcut (`dictation.hotkey`).
    DictationHotkey,
    /// The bar's shortcut (`barHotkey`).
    BarHotkey,
    /// Ctrl+Alt+Shift+B: snapshot Lucent's state, then open the bug report.
    BugReportHotkey,
    /// The PC woke from sleep or hibernation.
    Resumed,
}

type Callback = Box<dyn Fn(SentinelEvent) + Send + Sync>;

static CALLBACK: OnceLock<Callback> = OnceLock::new();

fn dispatch(e: SentinelEvent) {
    if let Some(f) = CALLBACK.get() {
        f(e);
    }
}

// Shortcuts.

const ACCEL: bus::At = ("org.kde.kglobalaccel", "/kglobalaccel", "org.kde.KGlobalAccel");
const COMPONENT: &str = "lucent-obsidian";
const ALT: i32 = 0x0800_0000;
const CTRL: i32 = 0x0400_0000;

/// What a shortcut does, by its name in System Settings.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Hotkey {
    Search,
    Dictation,
    Bar,
    Start,
    Switcher,
}

impl Hotkey {
    const ALL: [Hotkey; 5] = [Hotkey::Search, Hotkey::Dictation, Hotkey::Bar, Hotkey::Start, Hotkey::Switcher];

    fn id(self) -> &'static str {
        match self {
            Hotkey::Search => "search",
            Hotkey::Dictation => "dictation",
            Hotkey::Bar => "bar",
            Hotkey::Start => "start",
            Hotkey::Switcher => "switcher",
        }
    }

    fn name(self) -> &'static str {
        let fr = crate::i18n::Lang::system() == Some(crate::i18n::Lang::Fr);
        match (self, fr) {
            (Hotkey::Search, true) => "Recherche Lucent",
            (Hotkey::Search, _) => "Lucent search",
            (Hotkey::Dictation, true) => "Dictée",
            (Hotkey::Dictation, _) => "Dictation",
            (Hotkey::Bar, true) => "Montrer ou cacher la barre",
            (Hotkey::Bar, _) => "Show or hide the bar",
            (Hotkey::Start, true) => "Menu Lucent",
            (Hotkey::Start, _) => "Lucent menu",
            (Hotkey::Switcher, true) => "Changer de fenêtre (Lucent)",
            (Hotkey::Switcher, _) => "Switch windows (Lucent)",
        }
    }

    fn action(self) -> Vec<String> {
        [COMPONENT, self.id(), "Lucent Obsidian", self.name()].map(String::from).to_vec()
    }
}

/// Wanted by a setting, and the key it got (0: another program has it).
static KEYS: Mutex<Vec<(Hotkey, i32)>> = Mutex::new(Vec::new());

/// Registers `h` with `key` (Qt's number; 0 = none) unless the user chose another one in System Settings.
fn register(h: Hotkey, key: i32) {
    listen_keys();
    let a = h.action();
    let _ = bus::call(bus::session(), ACCEL, "doRegister", &(&a,));
    // 2: active now. Without « no autoloading », the user's own choice wins over `key`.
    let got: Vec<i32> = bus::ask(bus::session(), ACCEL, "setShortcut", &(&a, vec![key], 2u32)).unwrap_or_default();
    let mut keys = KEYS.lock();
    keys.retain(|k| k.0 != h);
    keys.push((h, got.first().copied().unwrap_or(0)));
}

fn release(h: Hotkey) {
    KEYS.lock().retain(|k| k.0 != h);
    if bus::has(bus::session(), ACCEL.0) {
        let _ = bus::call(bus::session(), ACCEL, "setInactive", &(h.action(),));
    }
}

/// Asked for: `None` = the setting is off.
fn got(h: Hotkey) -> Option<i32> {
    KEYS.lock().iter().find(|k| k.0 == h).map(|k| k.1)
}

static HELD: AtomicBool = AtomicBool::new(false);

/// The dictation shortcut is held down now.
pub fn dictation_held() -> bool {
    HELD.load(Ordering::SeqCst)
}

fn listen_keys() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let rule = "type='signal',interface='org.kde.kglobalaccel.Component',path='/component/lucent_obsidian'";
        bus::listen("lucent-hotkeys", false, &[rule], |m| {
            let Ok((_, action, _)) = m.body().deserialize::<(String, String, i64)>() else { return };
            let Some(h) = Hotkey::ALL.into_iter().find(|h| h.id() == action) else { return };
            match m.header().member().map(|m| m.as_str().to_string()).as_deref() {
                Some("globalShortcutPressed") => match h {
                    Hotkey::Search => dispatch(SentinelEvent::SearchHotkey),
                    Hotkey::Bar => dispatch(SentinelEvent::BarHotkey),
                    Hotkey::Dictation => {
                        HELD.store(true, Ordering::SeqCst);
                        dispatch(SentinelEvent::DictationHotkey);
                    }
                    Hotkey::Start => super::win_key::pressed(),
                    Hotkey::Switcher => super::win_key::alt_tab(),
                },
                Some("globalShortcutReleased") if h == Hotkey::Dictation => HELD.store(false, Ordering::SeqCst),
                _ => {}
            }
        });
    });
}

/// The Lucent menu and the window switcher: listed in System Settings without a key, for the user to give them one.
pub(super) fn offer(h: Hotkey, on: bool) {
    if on { register(h, 0) } else { release(h) }
}

/// Alt+Space, KRunner's own key on most desktops: « taken » then.
pub fn set_search_hotkey(on: bool) {
    if on { register(Hotkey::Search, ALT | 0x20) } else { release(Hotkey::Search) }
}

pub fn search_hotkey_status() -> &'static str {
    match got(Hotkey::Search) {
        None => "off",
        Some(0) => "taken",
        Some(_) => "on",
    }
}

/// `ctrl-alt-d` -> Qt's key number. Pure.
fn qt_key(id: &str) -> i32 {
    id.split('-').fold(0, |k, p| {
        k | match p {
            "ctrl" => CTRL,
            "alt" => ALT,
            "space" => 0x20,
            p if p.len() == 1 => i32::from(p.as_bytes()[0].to_ascii_uppercase()),
            p => p.strip_prefix('f').and_then(|n| n.parse::<i32>().ok()).map_or(0, |n| 0x0100_002F + n),
        }
    })
}

pub fn set_dictation_hotkey(id: Option<&str>) {
    match id {
        Some(id) => register(Hotkey::Dictation, qt_key(id)),
        None => release(Hotkey::Dictation),
    }
}

pub fn dictation_hotkey_taken() -> bool {
    got(Hotkey::Dictation) == Some(0)
}

pub fn set_bar_hotkey(id: &str) {
    if ["ctrl-alt-h", "ctrl-alt-b", "f9"].contains(&id) { register(Hotkey::Bar, qt_key(id)) } else { release(Hotkey::Bar) }
}

pub fn bar_hotkey_taken() -> bool {
    got(Hotkey::Bar) == Some(0)
}

// Events.

/// Ctrl+C, a graceful `kill`: Lucent quits as from its own menu.
fn watch_signals() {
    use std::os::unix::net::UnixStream;
    let Ok((mut r, w)) = UnixStream::pair() else { return };
    for s in [signal_hook::consts::SIGTERM, signal_hook::consts::SIGINT, signal_hook::consts::SIGHUP] {
        let Ok(w) = w.try_clone() else { return };
        let _ = signal_hook::low_level::pipe::register(s, w);
    }
    let _ = std::thread::Builder::new().name("lucent-signals".into()).spawn(move || {
        use std::io::Read;
        while r.read(&mut [0u8; 1]).is_ok_and(|n| n > 0) {
            dispatch(SentinelEvent::CloseRequested);
        }
    });
}

pub fn start(callback: Callback) {
    if CALLBACK.set(callback).is_err() {
        return;
    }
    watch_signals();
    lucent_win::desk::on_change(|c| match c {
        lucent_win::desk::Change::Active(_) => {
            let front = lucent_win::desk::active();
            if front != 0 && lucent_win::desk::pid_of(front) != std::process::id() {
                super::set_last_external_foreground(front);
                dispatch(SentinelEvent::ForegroundChanged(front));
            }
        }
        lucent_win::desk::Change::Windows => dispatch(SentinelEvent::WindowStateChanged),
        lucent_win::desk::Change::Monitors => super::taskbar::read_panels(),
    });
    let rules = [
        "type='signal',sender='org.freedesktop.login1',interface='org.freedesktop.login1.Manager'",
        "type='signal',sender='org.freedesktop.UDisks2',interface='org.freedesktop.DBus.ObjectManager'",
        "type='signal',sender='org.freedesktop.UDisks2',interface='org.freedesktop.DBus.Properties',arg0='org.freedesktop.UDisks2.Filesystem'",
        "type='signal',sender='org.bluez',interface='org.freedesktop.DBus.ObjectManager'",
    ];
    bus::listen("lucent-system", true, &rules, |m| match m.header().member().map(|m| m.as_str().to_string()).as_deref() {
        Some("PrepareForSleep") if m.body().deserialize::<bool>() == Ok(false) => dispatch(SentinelEvent::Resumed),
        Some("PrepareForShutdown") if m.body().deserialize::<bool>() == Ok(true) => dispatch(SentinelEvent::SessionEnding),
        Some("InterfacesAdded" | "InterfacesRemoved" | "PropertiesChanged") => dispatch(SentinelEvent::DevicesChanged),
        _ => {}
    });
    bus::listen("lucent-brightness", false, &["type='signal',interface='org.kde.ScreenBrightness.Display',member='BrightnessChanged'", "type='signal',path_namespace='/org/kde/ScreenBrightness',interface='org.freedesktop.DBus.Properties'"], |m| {
        let changed: HashMap<String, OwnedValue> = m.body().deserialize::<(String, HashMap<String, OwnedValue>, Vec<String>)>().map(|b| b.1).unwrap_or_default();
        if let Some(b) = changed.get("Brightness").and_then(|v| i32::try_from(v).ok()) {
            dispatch(SentinelEvent::BrightnessChanged(b.max(0) as u32));
        }
    });
    super::taskbar::read_panels();
}

/// Lucent quits: its shortcuts stop working, and keep their keys for the next time.
pub fn stop() {
    let keys: Vec<Hotkey> = KEYS.lock().iter().map(|k| k.0).collect();
    keys.into_iter().for_each(release);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcuts_have_qts_numbers() {
        assert_eq!(qt_key("ctrl-alt-d"), CTRL | ALT | 0x44);
        assert_eq!(qt_key("ctrl-alt-space"), CTRL | ALT | 0x20);
        assert_eq!(qt_key("f8"), 0x0100_0037);
    }
}
