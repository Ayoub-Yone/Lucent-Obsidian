//! Windows that ask for attention: KWin says which, until they come to the front.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use lucent_core::win32::apps_enum::AppEntry;
use lucent_win::desk;

static ENABLED: AtomicBool = AtomicBool::new(false);

pub struct Hook;

fn asking() -> Vec<isize> {
    desk::windows().into_iter().filter(|(_, w)| w.attention && !w.active).map(|(id, _)| id).collect()
}

impl Hook {
    pub fn new(on_change: impl Fn() + Send + Sync + 'static) -> Result<Self, String> {
        let last = parking_lot::Mutex::new(Vec::new());
        desk::on_change(move |_| {
            let mut now = if ENABLED.load(Relaxed) { asking() } else { Vec::new() };
            now.sort_unstable();
            let mut last = last.lock();
            if *last != now {
                *last = now;
                drop(last);
                on_change();
            }
        });
        Ok(Hook)
    }

    pub fn set_enabled(&self, enabled: bool) {
        ENABLED.store(enabled, Relaxed);
    }
}

pub fn app_ids(list: &[AppEntry]) -> HashSet<String> {
    if !ENABLED.load(Relaxed) {
        return HashSet::new();
    }
    let asking = asking();
    list.iter().filter(|a| a.windows.iter().any(|w| asking.contains(&(w.hwnd as isize)))).map(|a| a.id.clone()).collect()
}
