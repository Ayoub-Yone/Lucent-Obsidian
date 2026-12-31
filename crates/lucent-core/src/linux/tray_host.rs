//! Unread counts on app icons: programs tell them with the signal Ubuntu's launcher started
//! (`com.canonical.Unity.LauncherEntry`), which Plasma's taskbar reads too.

use std::collections::HashMap;
use std::sync::OnceLock;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use parking_lot::Mutex;
use zbus::zvariant::OwnedValue;

use super::{apps_enum, bus, icons};
use crate::host::HostRef;

/// Menu entry id -> count.
static COUNTS: Mutex<Option<HashMap<String, i64>>> = Mutex::new(None);
static ON_BADGE: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();

pub fn on_badge(f: impl Fn() + Send + Sync + 'static) {
    let _ = ON_BADGE.set(Box::new(f));
}

fn drawing(count: i64) -> Option<String> {
    let text = if count > 99 { "99".to_string() } else { count.to_string() };
    // Digits as strokes: no font is loaded for drawings.
    const DIGITS: [&str; 10] = ["M1 1h6v12h-6z", "M2 3l3-2v12", "M1 1h6v6h-6v6h6", "M1 1h6v12h-6M2 7h5", "M1 1v6h6M7 1v12", "M7 1h-6v6h6v6h-6", "M7 1h-6v12h6v-6h-6", "M1 1h6l-4 12", "M1 1h6v12h-6zM1 7h6", "M7 7h-6v-6h6v12h-6"];
    let w = text.len() as f32 * 10.0 - 2.0;
    let digits: String = text.bytes().enumerate().map(|(i, b)| format!("<path transform='translate({} 9)' d='{}'/>", 16.0 - w / 2.0 + i as f32 * 10.0, DIGITS[usize::from(b - b'0')])).collect();
    let svg = format!("<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 32 32'><circle cx='16' cy='16' r='16' fill='#e5344a'/><g fill='none' stroke='#fff' stroke-width='2.6' stroke-linejoin='round' stroke-linecap='round'>{digits}</g></svg>");
    icons::svg_png(svg.as_bytes(), 48).map(|p| format!("data:image/png;base64,{}", STANDARD.encode(p)))
}

pub fn badge(hwnd: isize) -> Option<String> {
    let id = apps_enum::window_aumid(windows::Win32::Foundation::HWND(hwnd as *mut _))?;
    let n = *COUNTS.lock().as_ref()?.get(&id)?;
    drawing(n)
}

pub fn start(_app: HostRef) {
    bus::listen("lucent-badges", false, &["type='signal',interface='com.canonical.Unity.LauncherEntry',member='Update'"], |m| {
        let Ok((uri, p)) = m.body().deserialize::<(String, HashMap<String, OwnedValue>)>() else { return };
        let id = uri.trim_start_matches("application://").trim_end_matches(".desktop").to_string();
        let mut all = COUNTS.lock();
        let all = all.get_or_insert_default();
        let old = all.get(&id).copied();
        let count = p.get("count").and_then(|v| i64::try_from(v).ok()).or(old).unwrap_or(0);
        let shown = p.get("count-visible").map_or(old.is_some(), |v| bool::try_from(v).unwrap_or(false));
        if shown && count > 0 { all.insert(id.clone(), count) } else { all.remove(&id) };
        if all.get(&id).copied() != old {
            if let Some(f) = ON_BADGE.get() {
                f();
            }
        }
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_count_is_drawn() {
        assert!(super::drawing(7).is_some() && super::drawing(1234).is_some());
    }
}
