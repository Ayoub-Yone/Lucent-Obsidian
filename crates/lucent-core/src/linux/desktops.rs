//! Virtual desktops, through KWin.

use serde::Serialize;
use zbus::zvariant::Value;

use super::bus;

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Desktops {
    /// One entry per desktop, in Task View order: the user's name, or "" (the UI says « Bureau n »).
    pub names: Vec<String>,
    pub current: usize,
}

const AT: bus::At = ("org.kde.KWin", "/VirtualDesktopManager", "org.kde.KWin.VirtualDesktopManager");

/// (position, id, name)
fn read() -> Vec<(u32, String, String)> {
    bus::value(bus::session(), AT, "desktops").ok().and_then(|v| Value::from(v).downcast().ok()).unwrap_or_default()
}

pub fn list() -> Desktops {
    let all = read();
    let now: String = bus::get(bus::session(), AT, "current").unwrap_or_default();
    if all.is_empty() {
        return Desktops { names: vec![String::new()], current: 0 };
    }
    Desktops { current: all.iter().position(|d| d.1 == now).unwrap_or(0), names: all.into_iter().map(|d| d.2).collect() }
}

fn shortcut(name: &str) -> Result<(), String> {
    bus::call(bus::session(), ("org.kde.kglobalaccel", "/component/kwin", "org.kde.kglobalaccel.Component"), "invokeShortcut", &(name,)).map(drop)
}

/// KWin's overview: every window of every desktop, dragged from one to another there.
pub fn task_view() -> Result<(), String> {
    shortcut("Overview")
}

/// Press a shortcut written like « Alt+Shift+L ».
pub fn press(text: &str) -> Result<(), String> {
    let (mut held, key) = keys(text).ok_or("unknown shortcut")?;
    held.push(key);
    lucent_win::desk::ask(lucent_win::desk::Op::Keys(held));
    Ok(())
}

/// Its modifiers, at least one, and its letter, digit or F key, as the kernel numbers keys.
pub fn keys(text: &str) -> Option<(Vec<u32>, u32)> {
    let mut parts: Vec<String> = text.split('+').map(|p| p.trim().to_ascii_lowercase()).collect();
    let last = parts.pop()?;
    let last = last.strip_prefix("key").or(last.strip_prefix("digit")).unwrap_or(&last);
    let rows = [("1234567890", 2), ("qwertyuiop", 16), ("asdfghjkl", 30), ("zxcvbnm", 44)];
    let key = match last.as_bytes() {
        [c] => rows.iter().find_map(|(row, first)| row.bytes().position(|k| k == *c).map(|i| first + i as u32))?,
        [b'f', ..] => match last[1..].parse::<u32>().ok()? {
            n @ 1..=10 => 58 + n,
            n @ 11..=12 => 76 + n,
            n @ 13..=24 => 170 + n,
            _ => return None,
        },
        _ => return None,
    };
    let modifier = |p: &String| match p.as_str() {
        "ctrl" | "control" | "commandorcontrol" | "cmdorctrl" => Some(29),
        "alt" | "option" => Some(56),
        "shift" => Some(42),
        "super" | "meta" | "win" | "cmd" | "command" => Some(125),
        _ => None,
    };
    let modifiers = parts.iter().map(modifier).collect::<Option<Vec<_>>>()?;
    (!modifiers.is_empty()).then_some((modifiers, key))
}

/// Go to desktop `index` (0-based).
pub fn switch_to(index: usize) -> Result<Desktops, String> {
    let all = read();
    let id = all.get(index).map(|d| d.1.clone()).ok_or("this desktop no longer exists")?;
    bus::set(bus::session(), AT, "current", Value::from(id))?;
    Ok(Desktops { current: index, names: all.into_iter().map(|d| d.2).collect() })
}

/// Previous (-1) / next (+1) desktop, clamped at the ends.
pub fn step(delta: i32) -> Result<Desktops, String> {
    let now = list();
    switch_to((now.current as i64 + delta.signum() as i64).clamp(0, now.names.len() as i64 - 1) as usize)
}

/// A new desktop, and to it.
pub fn create() -> Result<(), String> {
    let n = read().len();
    bus::call(bus::session(), AT, "createDesktop", &(n as u32, ""))?;
    switch_to(n).map(drop)
}

#[cfg(test)]
mod tests {
    use super::keys;

    #[test]
    fn a_shortcut_is_read_as_key_numbers() {
        assert_eq!(keys("Alt+Shift+L"), Some((vec![56, 42], 38)));
        assert_eq!(keys("Ctrl+F11"), Some((vec![29], 87)));
        assert_eq!(keys("L"), None);
    }
}
