//! Process-level parts on Linux: one instance, `--quit`, what the desktop tells (`sentinel`). Plasma's own panels are
//! never hidden or changed, so there is nothing to give back.

use std::sync::Arc;
use std::time::{Duration, Instant};

use lucent_core::win32::dock::{DockEdge, MonitorRect};
use lucent_core::win32::taskbar::{self, TaskbarMode};
use lucent_core::win32::guardian::{self, OPTIMIZED_MUTEX, SingleInstanceGuard};
use lucent_core::win32::sentinel::{self, SentinelEvent};
use lucent_core::win32::{appbar, exit_log, proc};
use parking_lot::Mutex;
use winit::event_loop::EventLoopProxy;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// Quit: the emergency hotkey, session end, SIGTERM.
    Quit,
    TaskbarRecreated,
    SessionReturned,
    /// Another window took the foreground: the fullscreen check runs now.
    Foreground,
    /// A window changed size or state: the dock watcher checks now.
    WindowState,
    /// The PC woke from sleep: the bars are made again.
    Resumed,
    SearchHotkey,
    DictationHotkey,
    BarHotkey,
    DevicesChanged,
    BrightnessChanged,
}

/// The copy that gives the desktop's panels back (`guardian`).
pub fn run_guardian() -> bool {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() != Some(guardian::GUARDIAN_FLAG) {
        return false;
    }
    if let Some(pid) = args.next().and_then(|p| p.parse().ok()) {
        guardian::run(pid);
    }
    true
}

pub fn single_instance() -> Option<SingleInstanceGuard> {
    guardian::acquire_single_instance(OPTIMIZED_MUTEX)
}

/// `lucent-obsidian --quit`: close the copy that is running.
pub const QUIT_FLAG: &str = "--quit";

/// Asks every other copy of this program to quit, and ends what still runs after `wait`.
pub fn quit_running(wait: Duration) -> bool {
    use rustix::process::{Pid, Signal, kill_process};
    // A replaced program file reads « … (deleted) ».
    let name = |p: u32| proc::exe(p).map(|e| e.trim_end_matches(" (deleted)").rsplit('/').next().unwrap_or_default().to_string());
    let (me, own) = (std::process::id(), name(std::process::id()));
    let uid = rustix::process::getuid().as_raw();
    let mine = |p: u32| std::os::unix::fs::MetadataExt::uid(&match std::fs::metadata(format!("/proc/{p}")) { Ok(m) => m, Err(_) => return false }) == uid;
    // It leaves by itself, its work done.
    let guards = |p: u32| std::fs::read(format!("/proc/{p}/cmdline")).is_ok_and(|c| c.split(|b| *b == 0).any(|a| a == guardian::GUARDIAN_FLAG.as_bytes()));
    let others = || proc::pids().into_iter().filter(|&p| p != me && own.is_some() && name(p) == own && mine(p) && !guards(p)).collect::<Vec<_>>();
    let send = |s: Signal| others().into_iter().filter_map(|p| Pid::from_raw(p as i32)).for_each(|p| {
        let _ = kill_process(p, s);
    });
    let gone = |wait: Duration| {
        let until = Instant::now() + wait;
        while !others().is_empty() {
            if Instant::now() >= until {
                return false;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        true
    };
    send(Signal::TERM);
    if gone(wait) {
        return true;
    }
    exit_log("lucent-obsidian: --quit timed out, ending the app process");
    send(Signal::KILL);
    gone(Duration::from_secs(5))
}

/// Start the sentinel; its events reach the event loop through `proxy`.
pub fn start_sentinel<E: From<Event> + 'static + Send + std::fmt::Debug>(proxy: EventLoopProxy<E>) {
    let proxy = Arc::new(Mutex::new(proxy));
    sentinel::start(Box::new(move |event| {
        let ev = match event {
            SentinelEvent::EmergencyRestore | SentinelEvent::SessionEnding | SentinelEvent::CloseRequested => {
                exit_log(&format!("lucent-obsidian: sentinel {event:?}"));
                Event::Quit
            }
            SentinelEvent::TaskbarRecreated => Event::TaskbarRecreated,
            SentinelEvent::SessionReturned => Event::SessionReturned,
            SentinelEvent::ForegroundChanged(_) => Event::Foreground,
            SentinelEvent::WindowStateChanged => Event::WindowState,
            SentinelEvent::Resumed => {
                exit_log("lucent-obsidian: woke from sleep");
                Event::Resumed
            }
            SentinelEvent::SearchHotkey => Event::SearchHotkey,
            SentinelEvent::DictationHotkey => Event::DictationHotkey,
            SentinelEvent::BarHotkey => Event::BarHotkey,
            SentinelEvent::DevicesChanged => Event::DevicesChanged,
            SentinelEvent::BrightnessChanged(_) => Event::BrightnessChanged,
            #[allow(unreachable_patterns)]
            _ => return,
        };
        let _ = proxy.lock().send_event(ev.into());
    }));
}

/// Called right after the main dock's first successful present.
pub fn log_first_frame() {
    static FIRST: std::sync::Once = std::sync::Once::new();
    FIRST.call_once(|| {
        // Field 22 of /proc/self/stat: the start, in clock ticks since boot (100 a second on every Linux).
        let started = std::fs::read_to_string("/proc/self/stat").ok().and_then(|s| s.rsplit(')').next()?.split_whitespace().nth(19)?.parse::<f64>().ok());
        let up = std::fs::read_to_string("/proc/uptime").ok().and_then(|s| s.split_whitespace().next()?.parse::<f64>().ok());
        if let (Some(s), Some(up)) = (started, up) {
            exit_log(&format!("lucent-obsidian: startup process_to_first_frame_ms={}", ((up - s / 100.0) * 1000.0).round()));
        }
    });
}

/// The desktop's own panels, hidden as long as this lives, and the bars' room at the screens' edges.
pub struct TaskbarGuard {
    mode: TaskbarMode,
    applied: bool,
}

impl TaskbarGuard {
    pub fn arm(mode: &str) -> Option<TaskbarGuard> {
        guardian::install_crash_guards();
        Some(TaskbarGuard { mode: TaskbarMode::parse(mode), applied: false })
    }

    /// Returns true once, when the docks are on screen.
    pub fn apply(&mut self, presented: bool) -> bool {
        if !presented || std::mem::replace(&mut self.applied, true) {
            return false;
        }
        taskbar::apply(self.mode);
        true
    }

    pub fn applied(&self) -> bool {
        self.applied
    }

    /// The docks go beside the panels that stay (`taskbar::read_panels`).
    pub fn hides(&self) -> bool {
        false
    }

    /// « Réserver l'espace »: one band per dock, each at its own edge.
    pub fn set_bands(&self, bands: Vec<(MonitorRect, f64, f64, DockEdge)>) {
        appbar::set_bands(bands.into_iter().map(|(m, logical, scale, edge)| appbar::Band::new(m, edge, logical, scale)).collect());
    }

    pub fn explorer_restarted(&self) {}

    pub fn screens_changed(&mut self, _screen: bool) {}

    pub fn enforce(&mut self) {}
}

impl Drop for TaskbarGuard {
    fn drop(&mut self) {
        if self.applied {
            taskbar::give_back();
        }
    }
}
