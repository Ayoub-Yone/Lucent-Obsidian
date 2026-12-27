//! What `screen_off` remembers (`screens.json`): which monitors cannot be powered off, and which are dark now, so a
//! crash never leaves a monitor off or dimmed.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::win32::brightness::Levels;

/// How a monitor goes dark, best first.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub(super) enum Method {
    /// DDC/CI power-off: no light, the desktop does not change.
    Power,
    /// Removed from the desktop: the monitor sleeps for lack of signal.
    Disconnect,
    /// Black cover with the backlight as low as it goes: some glow remains on an LCD.
    Cover,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Dark {
    pub id: String,
    pub number: u32,
    pub device: String,
    pub internal: bool,
    pub method: Method,
    pub levels: Levels,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Store {
    /// Monitors that failed a DDC/CI power-off or power-on.
    pub no_power: BTreeSet<String>,
    pub dark: Vec<Dark>,
}

fn path() -> std::path::PathBuf {
    crate::storage::db::data_dir().join("screens.json")
}

pub(super) fn load() -> Store {
    std::fs::read(path()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

/// Written whole, then renamed: a crash mid-write keeps the previous file.
pub(super) fn save(store: &Store) {
    let (path, temp) = (path(), path().with_extension("tmp"));
    let written = serde_json::to_vec(store).map_err(std::io::Error::other).and_then(|b| std::fs::write(&temp, b));
    if written.and_then(|()| std::fs::rename(&temp, &path)).is_err() {
        crate::win32::exit_log("[lucent] could not save screens.json");
    }
}
