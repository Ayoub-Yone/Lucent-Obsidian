//! The system: what it is, when the session began, and « eco » mode.

use std::sync::atomic::{AtomicBool, Ordering};

use lucent_win::Win32::Foundation::HWND;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OsVersion {
    pub major: u32,
    pub minor: u32,
    pub build: u32,
}

impl OsVersion {
    /// Lucent's own windows can be left out of a capture (KWin's `hide-caller-windows`).
    pub fn capture_exclusion(&self) -> bool {
        true
    }

    pub fn name(&self) -> &'static str {
        static NAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        NAME.get_or_init(|| {
            let text = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
            text.lines().find_map(|l| l.strip_prefix("PRETTY_NAME=")).map_or_else(|| "Linux".into(), |v| v.trim_matches('"').to_string())
        })
    }
}

/// The kernel's.
pub fn version() -> OsVersion {
    let text = std::fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default();
    let mut n = text.split(|c: char| !c.is_ascii_digit()).filter_map(|p| p.parse().ok());
    OsVersion { major: n.next().unwrap_or(0), minor: n.next().unwrap_or(0), build: n.next().unwrap_or(0) }
}

/// When this session was opened (Unix seconds).
pub fn logon_time() -> Option<i64> {
    let id = std::env::var("XDG_SESSION_ID").ok()?;
    let text = std::fs::read_to_string(format!("/run/systemd/sessions/{id}")).ok()?;
    text.lines().find_map(|l| l.strip_prefix("REALTIME="))?.parse::<i64>().ok().map(|us| us / 1_000_000)
}

pub fn dpi_for_window(hwnd: HWND) -> u32 {
    let r = lucent_win::desk::rect_of(hwnd.0 as isize).unwrap_or_default();
    let m = lucent_win::desk::monitors().into_iter().max_by_key(|m| lucent_win::desk::overlap(&m.rect, &r));
    m.map_or(96, |m| (96.0 * m.scale).round() as u32)
}

static ECO_SETTING: AtomicBool = AtomicBool::new(false);

pub fn set_eco_setting(on: bool) {
    ECO_SETTING.store(on, Ordering::Relaxed);
}

/// The setting, or the desktop's own « power save » profile.
pub fn eco() -> bool {
    static LOOKED: parking_lot::Mutex<Option<(std::time::Instant, bool)>> = parking_lot::Mutex::new(None);
    if ECO_SETTING.load(Ordering::Relaxed) {
        return true;
    }
    let mut l = LOOKED.lock();
    if let Some((at, v)) = *l {
        if at.elapsed().as_secs() < 30 {
            return v;
        }
    }
    let old = l.is_some_and(|x| x.1);
    *l = Some((std::time::Instant::now(), old));
    // Off this thread: the UI asks at every frame.
    std::thread::spawn(|| {
        let at = ("org.freedesktop.UPower.PowerProfiles", "/org/freedesktop/UPower/PowerProfiles", "org.freedesktop.UPower.PowerProfiles");
        let saver = super::bus::get::<String>(super::bus::system(), at, "ActiveProfile").as_deref() == Some("power-saver");
        *LOOKED.lock() = Some((std::time::Instant::now(), saver));
    });
    old
}

pub fn low_end_pc() -> bool {
    let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
    cores <= 2 || super::telemetry::memory().1 < 5.0
}
