//! Out-of-process taskbar guardian.
//!
//! In-process hooks cannot run when lucent is hard-killed (Task Manager "End task",
//! `taskkill /F`, a debugger stop, a fatal fault). The guardian is a second, windowless copy of the
//! same executable that waits on lucent's process handle; the moment lucent exits, it repairs
//! the taskbar from the persisted original state if lucent did not already restore it.

use std::os::windows::process::CommandExt;
use std::process::{Child, Command};

use once_cell::sync::Lazy;
use parking_lot::Mutex;
use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{
    CREATE_NO_WINDOW, DETACHED_PROCESS, GetExitCodeProcess, INFINITE, OpenProcess, PROCESS_ACCESS_RIGHTS, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SYNCHRONIZE, WaitForSingleObject,
};

use super::taskbar;

pub const GUARDIAN_FLAG: &str = "--lucent-guardian";

/// The guardian this process started. It watches the process, not one taskbar mode: one is enough until it ends.
static GUARDIAN: Lazy<Mutex<Option<Child>>> = Lazy::new(|| Mutex::new(None));

/// Launch the guardian for the current process, unless the one launched before still runs (the taskbar is armed again
/// on every change of its mode in Settings). Failure is logged, never fatal.
pub fn spawn() {
    let Ok(exe) = std::env::current_exe() else { return };
    let start = || {
        Command::new(exe)
            .arg(GUARDIAN_FLAG)
            .arg(std::process::id().to_string())
            .creation_flags(CREATE_NO_WINDOW.0 | DETACHED_PROCESS.0)
            .spawn()
    };
    if let Err(err) = start_unless_running(&mut GUARDIAN.lock(), start) {
        eprintln!("[lucent] could not start taskbar guardian: {err}");
    }
}

/// Starts a process into `slot` unless the one it holds still runs. True when one was started.
fn start_unless_running(slot: &mut Option<Child>, start: impl FnOnce() -> std::io::Result<Child>) -> std::io::Result<bool> {
    if slot.as_mut().is_some_and(|child| matches!(child.try_wait(), Ok(None))) {
        return Ok(false);
    }
    *slot = Some(start()?);
    Ok(true)
}

/// Waiting needs the first right, reading the exit code the second: without it every crash was logged as code 0.
const WATCH: PROCESS_ACCESS_RIGHTS = PROCESS_ACCESS_RIGHTS(PROCESS_SYNCHRONIZE.0 | PROCESS_QUERY_LIMITED_INFORMATION.0);

/// How a finished process ended, for exit.log: 0 after a logged quit is normal, anything else is a crash or a hard kill.
fn exit_code(handle: HANDLE) -> String {
    let mut code = 0u32;
    match unsafe { GetExitCodeProcess(handle, &mut code) } {
        Ok(()) => format!("{code:#x}"),
        Err(err) => format!("unknown ({err})"),
    }
}

/// Guardian entry point: block until `pid` exits, then repair if needed.
pub fn run(pid: u32) {
    unsafe {
        let Ok(handle) = OpenProcess(WATCH, false, pid) else {
            // The watched process is already gone.
            taskbar::repair_from_persisted();
            super::appbar::repair_from_persisted();
            return;
        };
        let waited = WaitForSingleObject(handle, INFINITE);
        let code = exit_code(handle);
        let _ = CloseHandle(handle);
        if waited == WAIT_OBJECT_0 {
            super::exit_log(&format!("guardian: lucent pid {pid} ended with exit code {code}"));
            taskbar::repair_from_persisted();
            // A killed Lucent never removed its appbars: Explorer would keep their bands off the work area.
            super::appbar::repair_from_persisted();
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Single instance, crash-path restore hooks and the exit watchdog (moved from src-tauri's win32/mod.rs)
// ---------------------------------------------------------------------------------------------

use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError, HANDLE};
use windows::Win32::System::Console::SetConsoleCtrlHandler;
use windows::Win32::System::Threading::CreateMutexW;
use windows::core::{BOOL, HSTRING};

use super::exit_log;

/// The Tauri app's mutex. Its name predates both renames: WinGlass, WinGloss and Lucent never run side by side.
pub const TAURI_MUTEX: &str = r"Global\WinGlassSingleInstanceMutex";
/// lucent-obsidian's own mutex: one native dock per session. Former name kept, so it never runs beside an old copy.
pub const OPTIMIZED_MUTEX: &str = r"Local\LucentOptimizedSingleInstance";

/// Keeps the named mutex handle alive for the lifetime of the process.
pub struct SingleInstanceGuard(#[allow(dead_code)] HANDLE);

// The handle is only held, never used across threads.
unsafe impl Send for SingleInstanceGuard {}
unsafe impl Sync for SingleInstanceGuard {}

/// Acquire the named mutex `name`. Returns `None` when another process owns it.
pub fn acquire_single_instance(name: &str) -> Option<SingleInstanceGuard> {
    unsafe {
        let handle = CreateMutexW(None, true, &HSTRING::from(name)).ok()?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let _ = CloseHandle(handle);
            return None;
        }
        Some(SingleInstanceGuard(handle))
    }
}

/// Does some process hold the named mutex `name` (checked without taking it)?
pub fn instance_running(name: &str) -> bool {
    use windows::Win32::System::Threading::{OpenMutexW, SYNCHRONIZATION_SYNCHRONIZE};
    match unsafe { OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, &HSTRING::from(name)) } {
        Ok(h) => {
            unsafe {
                let _ = CloseHandle(h);
            }
            true
        }
        Err(_) => false,
    }
}

unsafe extern "system" fn console_ctrl_handler(ctrl_type: u32) -> BOOL {
    exit_log(&format!("console control event {ctrl_type}"));
    taskbar::restore();
    // FALSE: let the default handler terminate the process after we restored.
    BOOL(0)
}

/// Install every crash-path restore hook that does not depend on a UI toolkit (panic hook, console Ctrl+C / close).
pub fn install_crash_guards() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current();
        let name = thread.name().unwrap_or("?");
        exit_log(&format!("panic on thread {name}: {info}"));
        // Only a main-thread panic exits the process; a worker unwind leaves Lucent running,
        // so restoring here would put the native taskbar back permanently behind the live dock.
        if name == "main" {
            taskbar::restore();
        }
        previous(info);
    }));
    unsafe {
        if let Err(err) = SetConsoleCtrlHandler(Some(console_ctrl_handler), true) {
            eprintln!("[lucent] SetConsoleCtrlHandler failed: {err}");
        }
    }
}

static EXIT_WATCHDOG: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
const EXIT_GRACE: std::time::Duration = std::time::Duration::from_secs(3);

/// Called once the taskbar has been restored for exit: if WebView2 / COM / GPU teardown stalls, end the
/// process after `EXIT_GRACE` instead of lingering (a lingering lucent holds the single-instance
/// mutex and blocks the next launch). Safe because restoration already happened.
pub fn arm_exit_watchdog() {
    use std::sync::atomic::Ordering;
    if EXIT_WATCHDOG.swap(true, Ordering::SeqCst) {
        return;
    }
    let _ = std::thread::Builder::new().name("lucent-exit-watchdog".into()).spawn(|| {
        std::thread::sleep(EXIT_GRACE);
        taskbar::restore();
        unsafe {
            let _ = windows::Win32::System::Threading::TerminateProcess(windows::Win32::System::Threading::GetCurrentProcess(), 0);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_guardian_starts_only_once_the_first_has_ended() {
        // Stays alive until its input closes, like a guardian waiting for Lucent.
        let waiting = || Command::new("cmd").arg("/k").stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::null()).creation_flags(CREATE_NO_WINDOW.0).spawn();
        let mut slot = None;
        assert!(start_unless_running(&mut slot, waiting).unwrap());
        let first = slot.as_ref().unwrap().id();
        // The taskbar mode changed three times in Settings.
        for _ in 0..3 {
            assert!(!start_unless_running(&mut slot, || panic!("one guardian already runs")).unwrap());
        }
        assert_eq!(slot.as_ref().unwrap().id(), first);
        let child = slot.as_mut().unwrap();
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(start_unless_running(&mut slot, waiting).unwrap());
        let child = slot.as_mut().unwrap();
        child.kill().unwrap();
        child.wait().unwrap();
    }

    #[test]
    fn the_guardian_reads_how_lucent_really_ended() {
        // 0xC0000005, an access violation: what a crash in a graphics driver ends with.
        let mut child = Command::new("cmd").args(["/c", "exit -1073741819"]).creation_flags(CREATE_NO_WINDOW.0).spawn().unwrap();
        let open = |rights| unsafe { OpenProcess(rights, false, child.id()) }.unwrap();
        let (watch, wait_only) = (open(WATCH), open(PROCESS_SYNCHRONIZE));
        child.wait().unwrap();
        assert_eq!(exit_code(watch), "0xc0000005");
        assert!(exit_code(wait_only).starts_with("unknown"), "the rights used before: the code cannot be read");
        unsafe {
            let _ = CloseHandle(watch);
            let _ = CloseHandle(wait_only);
        }
    }
}
