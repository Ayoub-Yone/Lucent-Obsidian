//! One Lucent at a time, and a trace of what ended it. A small second process waits for Lucent's end, however it comes, and
//! gives Plasma's panels back if Lucent could not.

use super::exit_log;

pub const GUARDIAN_FLAG: &str = "--lucent-guardian";

pub fn spawn() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        use std::process::{Command, Stdio};
        let Ok(exe) = std::env::current_exe() else { return };
        let child = Command::new(exe).args([GUARDIAN_FLAG, &std::process::id().to_string()]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
        if let Ok(mut c) = child {
            std::thread::spawn(move || c.wait());
        }
    });
}

/// The guardian's whole life.
pub fn run(pid: u32) {
    // Its parent is Lucent until Lucent ends.
    while std::os::unix::process::parent_id() == pid {
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    // Another Lucent took over: the panels are its own to give back.
    if !instance_running(OPTIMIZED_MUTEX) {
        super::taskbar::give_back();
    }
}

/// The Tauri app never ran on Linux.
pub const TAURI_MUTEX: &str = "tauri";
pub const OPTIMIZED_MUTEX: &str = "lucent-obsidian";

/// Holds the lock file as long as the process lives.
pub struct SingleInstanceGuard(#[allow(dead_code)] std::fs::File);

fn lock(name: &str) -> Option<std::fs::File> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR").map_or_else(std::env::temp_dir, std::path::PathBuf::from);
    let f = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(dir.join(format!("{name}.lock"))).ok()?;
    rustix::fs::flock(&f, rustix::fs::FlockOperation::NonBlockingLockExclusive).ok()?;
    Some(f)
}

/// Returns `None` when another process owns it.
pub fn acquire_single_instance(name: &str) -> Option<SingleInstanceGuard> {
    lock(name).map(SingleInstanceGuard)
}

pub fn instance_running(name: &str) -> bool {
    lock(name).is_none()
}

pub fn install_crash_guards() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current();
        exit_log(&format!("panic on thread {}: {info}", thread.name().unwrap_or("?")));
        previous(info);
    }));
}

/// Ends the process if closing it stalls: a lingering Lucent holds the lock and blocks the next launch.
pub fn arm_exit_watchdog() {
    use std::sync::atomic::{AtomicBool, Ordering};
    static ARMED: AtomicBool = AtomicBool::new(false);
    if !ARMED.swap(true, Ordering::SeqCst) {
        std::thread::spawn(|| {
            std::thread::sleep(std::time::Duration::from_secs(3));
            std::process::exit(0);
        });
    }
}

/// A helper that must not outlive Lucent: ended by a thread once Lucent's own process is gone is too late, so the helpers
/// are ended here, when Lucent exits.
pub(super) fn die_with_us(pid: u32) {
    HELPERS.lock().push(pid);
}

static HELPERS: parking_lot::Mutex<Vec<u32>> = parking_lot::Mutex::new(Vec::new());

/// Ends Lucent's helpers. Called last.
pub fn end_helpers() {
    let me = std::process::id();
    for p in std::mem::take(&mut *HELPERS.lock()) {
        // The number may be another program's by now.
        if super::proc::stat(p).is_some_and(|s| s.0 == me) {
            if let Some(p) = rustix::process::Pid::from_raw(p as i32) {
                let _ = rustix::process::kill_process(p, rustix::process::Signal::TERM);
            }
        }
    }
}
