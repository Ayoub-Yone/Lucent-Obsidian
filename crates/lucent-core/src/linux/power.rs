//! Lock, sleep, restart, shut down, and the timer that does it later. `LUCENT_POWER_DRY_RUN=1` only logs.

use std::time::{Duration, SystemTime};

use parking_lot::Mutex;

use super::bus;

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
}

fn dry_run() -> bool {
    std::env::var("LUCENT_POWER_DRY_RUN").is_ok_and(|v| v == "1")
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


const LOGIN: bus::At = ("org.freedesktop.login1", "/org/freedesktop/login1", "org.freedesktop.login1.Manager");
const SHUTDOWN: bus::At = ("org.kde.Shutdown", "/Shutdown", "org.kde.Shutdown");

pub fn run(action: PowerAction) -> Result<(), String> {
    if dry_run() {
        super::exit_log(&format!("power action (dry run): {action:?}"));
        return Ok(());
    }
    // KDE ends the session first: programs save their work and may ask about it.
    let ends = |method: &str, fallback: &str| bus::call(bus::session(), SHUTDOWN, method, &()).or_else(|_| bus::call(bus::system(), LOGIN, fallback, &(true,))).map(drop);
    match action {
        PowerAction::Lock => bus::call(bus::session(), ("org.freedesktop.ScreenSaver", "/ScreenSaver", "org.freedesktop.ScreenSaver"), "Lock", &()).map(drop),
        PowerAction::Sleep => bus::call(bus::system(), LOGIN, "Suspend", &(true,)).map(drop),
        PowerAction::Restart => ends("logoutAndReboot", "Reboot"),
        PowerAction::Shutdown => ends("logoutAndShutdown", "PowerOff"),
    }
}

/// The PC actually has a battery of its own (not a mouse's).
pub fn has_battery() -> bool {
    let read = |p: std::path::PathBuf| std::fs::read_to_string(p).unwrap_or_default().trim().to_string();
    std::fs::read_dir("/sys/class/power_supply").into_iter().flatten().flatten().any(|e| read(e.path().join("type")) == "Battery" && read(e.path().join("scope")) != "Device")
}

const PROFILES: super::bus::At = ("org.freedesktop.UPower.PowerProfiles", "/org/freedesktop/UPower/PowerProfiles", "org.freedesktop.UPower.PowerProfiles");

/// The desktop's « power save » profile is on.
pub fn battery_saver() -> bool {
    super::bus::get::<String>(super::bus::system(), PROFILES, "ActiveProfile").is_some_and(|p| p == "power-saver")
}

pub fn set_battery_saver(on: bool) -> Result<(), String> {
    super::bus::set(super::bus::system(), PROFILES, "ActiveProfile", if on { "power-saver" } else { "balanced" }.into())
}
