//! Windows hides keys typed in an administrator's window from other programs; a helper worked around it. The desktop's own
//! shortcuts work everywhere here.

pub const SETUP_FLAG: &str = "--lucent-admin-keys";

pub fn active() -> bool {
    false
}

pub fn outdated() -> bool {
    false
}

pub fn set(_on: bool) -> Result<(), String> {
    Ok(())
}

pub fn run_setup(_args: &[String]) -> i32 {
    0
}
