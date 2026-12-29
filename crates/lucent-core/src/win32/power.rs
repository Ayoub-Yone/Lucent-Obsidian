//! Windows-button power section: lock, sleep, restart, shut down. Restart and shut down are only
//! sent after the in-menu confirmation step. `LUCENT_POWER_DRY_RUN=1` logs the action to
//! exit.log instead of running it (end-to-end checks never power the machine off).

use std::os::windows::process::CommandExt;
use std::process::Command;
use std::time::{Duration, SystemTime};

use parking_lot::Mutex;

use windows::Win32::System::Power::SetSuspendState;
use windows::Win32::System::Shutdown::LockWorkStation;
use windows::Win32::System::Threading::CREATE_NO_WINDOW;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerAction {
    Lock,
    Sleep,
    Restart,
    Shutdown,
}

impl PowerAction {
    pub fn parse(raw: &str) -> Option<PowerAction> {
        match raw {
            "lock" => Some(PowerAction::Lock),
            "sleep" => Some(PowerAction::Sleep),
            "restart" => Some(PowerAction::Restart),
            "shutdown" => Some(PowerAction::Shutdown),
            _ => None,
        }
    }

    /// `shutdown.exe` arguments (restart / shut down only). The normal session-end path runs, so
    /// WM_QUERYENDSESSION restores the taskbar before Windows goes down.
    fn shutdown_args(self) -> Option<[&'static str; 3]> {
        match self {
            PowerAction::Restart => Some(["/r", "/t", "0"]),
            PowerAction::Shutdown => Some(["/s", "/t", "0"]),
            PowerAction::Lock | PowerAction::Sleep => None,
        }
    }
}

fn dry_run() -> bool {
    std::env::var("LUCENT_POWER_DRY_RUN").is_ok_and(|v| v == "1")
}

pub fn run(action: PowerAction) -> Result<(), String> {
    if dry_run() {
        super::exit_log(&format!("power action (dry run): {action:?}"));
        return Ok(());
    }
    if let Some(args) = action.shutdown_args() {
        return Command::new("shutdown.exe")
            .args(args)
            .creation_flags(CREATE_NO_WINDOW.0)
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("shutdown.exe: {e}"));
    }
    unsafe {
        match action {
            PowerAction::Lock => LockWorkStation().map_err(|e| e.to_string()),
            // Sleep (not hibernate), wake events allowed.
            _ => {
                if SetSuspendState(false, false, false) {
                    Ok(())
                } else {
                    Err("SetSuspendState failed".into())
                }
            }
        }
    }
}

/// A shut down, restart or sleep asked for later. It lives in this process: closing Lucent drops it.
#[derive(Debug, Clone, Copy)]
struct Plan {
    action: PowerAction,
    at: SystemTime,
    warned: bool,
}

/// What a plan asks for now.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Step {
    None,
    /// Look again in this long.
    Wait(Duration),
    /// A minute is left: say so (once).
    Warn(PowerAction),
    Run(PowerAction),
}

static PLAN: Mutex<Option<Plan>> = Mutex::new(None);
const WARNING: Duration = Duration::from_secs(60);
/// Past due by more than this, the PC slept through it: the plan is dropped, never run on waking up.
const LATE: Duration = Duration::from_secs(60);

/// Plan `action` in `minutes` (it replaces the plan there was).
pub fn plan(action: PowerAction, minutes: u32) {
    *PLAN.lock() = Some(Plan { action, at: SystemTime::now() + Duration::from_secs(u64::from(minutes) * 60), warned: minutes < 2 });
}

pub fn cancel_plan() {
    *PLAN.lock() = None;
}

/// The planned action and the time left.
pub fn planned() -> Option<(PowerAction, Duration)> {
    PLAN.lock().map(|p| (p.action, p.at.duration_since(SystemTime::now()).unwrap_or_default()))
}

pub fn next_step() -> Step {
    advance(&mut PLAN.lock(), SystemTime::now())
}

fn advance(plan: &mut Option<Plan>, now: SystemTime) -> Step {
    let Some(p) = plan else { return Step::None };
    let action = p.action;
    match p.at.duration_since(now) {
        Ok(left) if left > Duration::ZERO => {
            if p.warned {
                Step::Wait(left)
            } else if left > WARNING {
                Step::Wait(left - WARNING)
            } else {
                p.warned = true;
                Step::Warn(action)
            }
        }
        late => {
            *plan = None;
            if late.is_err_and(|e| e.duration() > LATE) { Step::None } else { Step::Run(action) }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_planned_shutdown_warns_once_then_runs_and_never_on_waking_up() {
        let t0 = SystemTime::now();
        let s = Duration::from_secs;
        let new = || Some(Plan { action: PowerAction::Shutdown, at: t0 + s(600), warned: false });
        let mut p = new();
        assert_eq!(advance(&mut p, t0), Step::Wait(s(540)));
        assert_eq!(advance(&mut p, t0 + s(540)), Step::Warn(PowerAction::Shutdown));
        assert_eq!(advance(&mut p, t0 + s(540)), Step::Wait(s(60)));
        assert_eq!(advance(&mut p, t0 + s(600)), Step::Run(PowerAction::Shutdown));
        assert_eq!(advance(&mut p, t0 + s(601)), Step::None);
        // The PC slept through it.
        let mut p = new();
        assert_eq!(advance(&mut p, t0 + s(3600)), Step::None);
        assert!(p.is_none());
    }

    #[test]
    fn only_known_actions_parse_and_only_restart_shutdown_use_shutdown_exe() {
        assert_eq!(PowerAction::parse("lock"), Some(PowerAction::Lock));
        assert_eq!(PowerAction::parse("sleep"), Some(PowerAction::Sleep));
        assert_eq!(PowerAction::parse("hibernate"), None);
        assert_eq!(PowerAction::parse("Shutdown"), None);
        assert_eq!(PowerAction::Restart.shutdown_args(), Some(["/r", "/t", "0"]));
        assert_eq!(PowerAction::Shutdown.shutdown_args(), Some(["/s", "/t", "0"]));
        assert_eq!(PowerAction::Lock.shutdown_args(), None);
        assert_eq!(PowerAction::Sleep.shutdown_args(), None);
    }
}

/// The PC actually has a battery (a laptop, tablet or handheld). A desktop reports "no system battery" on mains
/// power, and its tile would only ever read "Plugged in": the widget stays out of the bar and the picker.
pub fn has_battery() -> bool {
    // BATTERY_FLAG_NO_BATTERY: the one flag of SYSTEM_POWER_STATUS::BatteryFlag a desktop reports.
    const NO_BATTERY: u8 = 128;
    let mut status = windows::Win32::System::Power::SYSTEM_POWER_STATUS::default();
    unsafe { windows::Win32::System::Power::GetSystemPowerStatus(&mut status) }.is_ok() && status.BatteryFlag != NO_BATTERY
}

/// Windows' battery saver (Energy saver) is on right now.
pub fn battery_saver() -> bool {
    let mut status = windows::Win32::System::Power::SYSTEM_POWER_STATUS::default();
    unsafe { windows::Win32::System::Power::GetSystemPowerStatus(&mut status) }.is_ok() && status.SystemStatusFlag == 1
}

/// Turns battery saver on or off through its threshold: 100 % starts it at once (on battery), 20 % is Windows' default.
// shortcut: no public API toggles it directly; on mains power Windows only applies it once the PC runs on battery.
pub fn set_battery_saver(on: bool) -> Result<(), String> {
    let level = if on { "100" } else { "20" };
    for args in [&["/setdcvalueindex", "SCHEME_CURRENT", "SUB_ENERGYSAVER", "ESBATTTHRESHOLD", level][..], &["/setactive", "SCHEME_CURRENT"][..]] {
        let ok = Command::new("powercfg").args(args).creation_flags(CREATE_NO_WINDOW.0).status().map_err(|e| e.to_string())?.success();
        if !ok {
            return Err(format!("powercfg {}", args.join(" ")));
        }
    }
    Ok(())
}
