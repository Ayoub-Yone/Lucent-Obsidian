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

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Store {
    /// Monitors that failed a DDC/CI power-off or power-on.
    pub no_power: BTreeSet<String>,
    pub dark: Vec<Dark>,
    /// Lit again, but the monitor did not take its old state back: retried at the next start.
    pub unrestored: Vec<Dark>,
}

impl Store {
    /// Records the outcome of relighting `tried`: those in `failed` keep their saved levels.
    pub fn relit(&mut self, tried: &[Dark], failed: &[String]) {
        let was_tried = |d: &Dark| tried.iter().any(|t| t.id == d.id);
        self.dark.retain(|d| !was_tried(d));
        self.unrestored.retain(|d| !was_tried(d));
        self.unrestored.extend(tried.iter().filter(|d| failed.contains(&d.id)).cloned());
    }
}

fn path() -> std::path::PathBuf {
    crate::storage::db::data_dir().join("screens.json")
}

pub(super) fn load() -> Store {
    std::fs::read(path()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

/// Written whole, then renamed: a crash mid-write keeps the previous file.
pub(super) fn save(store: &Store) -> std::io::Result<()> {
    let path = path();
    let temp = path.with_extension("tmp");
    let bytes = serde_json::to_vec(store).map_err(std::io::Error::other)?;
    std::fs::write(&temp, bytes)?;
    std::fs::rename(temp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_restore_keeps_the_saved_levels() {
        let dark = |id: &str| Dark {
            id: id.into(),
            number: 1,
            device: String::new(),
            internal: false,
            method: Method::Cover,
            levels: Levels { brightness: Some(70), contrast: None },
        };
        let mut store = Store { dark: vec![dark("a"), dark("b")], ..Default::default() };
        let tried = store.dark.clone();
        store.relit(&tried, &["b".into()]);
        assert!(store.dark.is_empty());
        assert_eq!(store.unrestored.len(), 1);
        assert_eq!(store.unrestored[0].levels.brightness, Some(70));
        // A later success forgets it.
        let tried = store.unrestored.clone();
        store.relit(&tried, &[]);
        assert!(store.unrestored.is_empty());
    }
}
