//! Icons of programs that run in the background (StatusNotifierItem), as Plasma's own tray gets them.

use std::collections::HashMap;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::Serialize;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

use super::{apps_enum, bus, desktop, icons, proc};

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TrayIcon {
    /// NotifyIconSettings sub-key (stable across restarts), or `is:<exe>` from IconStreams (Windows 10).
    pub id: String,
    pub name: String,
    /// The app's whole tooltip on one line, when it says more than `name` (sync state, battery, unread mail).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tip: Option<String>,
    pub exe: String,
    /// PNG data URL (drawn at its own size) or an icon key (`apps_enum::icon_png`); None = the dock draws its fallback glyph.
    pub icon_png: Option<String>,
    /// Lives in the "hidden icons" overflow rather than on the taskbar.
    pub is_hidden_overflow: bool,
    /// lucent's own tray entry (the dock handles Open / Settings / Quit itself).
    pub is_self: bool,
    /// The app's own clicks and right-click menu are reachable (`Action::Menu`).
    pub has_menu: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Open,
    /// The app's main window to the front (lucent's own Settings are opened by the dock).
    Settings,
    Quit,
    /// Left / double click on the icon itself, as on the taskbar (icons pinned to the dock).
    Click,
    DoubleClick,
    /// The app's own right-click menu, at the cursor.
    Menu,
}

impl Action {
    pub fn parse(s: &str) -> Option<Action> {
        match s {
            "open" => Some(Action::Open),
            "settings" => Some(Action::Settings),
            "quit" => Some(Action::Quit),
            "click" => Some(Action::Click),
            "doubleClick" => Some(Action::DoubleClick),
            "menu" => Some(Action::Menu),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Outcome {
    /// A main window was restored / focused.
    Focused,
    /// The tray item itself was invoked (silent UIA Invoke).
    Invoked,
    /// The executable was started again (single-instance apps surface their window).
    Launched,
    /// The app's hidden main window was shown.
    Shown,
    /// Every process exited after WM_CLOSE.
    Closed,
    /// Windows were closed, the background process was terminated.
    Terminated,
    /// A window is still visible after WM_CLOSE (e.g. a "save changes?" prompt): left to the user.
    StillOpen,
}

const WATCHER: bus::At = ("org.kde.StatusNotifierWatcher", "/StatusNotifierWatcher", "org.kde.StatusNotifierWatcher");
const ITEM: &str = "org.kde.StatusNotifierItem";

/// `org.kde.StatusNotifierItem-12-1/StatusNotifierItem` -> (service, object). Pure.
fn split(id: &str) -> (&str, String) {
    id.split_once('/').map_or((id, "/StatusNotifierItem".into()), |(s, p)| (s, format!("/{p}")))
}

fn text(p: &HashMap<String, OwnedValue>, k: &str) -> String {
    p.get(k).and_then(|v| <&str>::try_from(v).ok()).unwrap_or_default().to_string()
}

/// The largest of the pictures an item sends: ARGB, big endian.
fn pixmap(v: &OwnedValue) -> Option<Vec<u8>> {
    let all: Vec<(i32, i32, Vec<u8>)> = Value::from(v.clone()).downcast().ok()?;
    let (w, h, mut px) = all.into_iter().max_by_key(|p| p.0)?;
    if w <= 0 || h <= 0 || px.len() != (w * h * 4) as usize {
        return None;
    }
    for p in px.chunks_exact_mut(4) {
        p.rotate_left(1);
    }
    let mut out = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_raw(w as u32, h as u32, px)?.write_to(&mut out, image::ImageFormat::Png).ok()?;
    Some(out.into_inner())
}

fn picture(p: &HashMap<String, OwnedValue>) -> Option<String> {
    let attention = text(p, "Status") == "NeedsAttention";
    let of = |name: &str, map: &str| {
        let name = text(p, name);
        let dir = text(p, "IconThemePath");
        let own = (!dir.is_empty() && !name.is_empty()).then(|| ["svg", "png"].iter().map(|x| std::path::Path::new(&dir).join(format!("{name}.{x}"))).find(|f| f.is_file())).flatten();
        own.and_then(|f| icons::png_of(&f, 64)).or_else(|| icons::png(&name, 64)).or_else(|| pixmap(p.get(map)?))
    };
    let png = attention.then(|| of("AttentionIconName", "AttentionIconPixmap")).flatten().or_else(|| of("IconName", "IconPixmap"))?;
    Some(format!("data:image/png;base64,{}", STANDARD.encode(png)))
}

pub fn list() -> Vec<TrayIcon> {
    let ids: Vec<String> = bus::get(bus::session(), WATCHER, "RegisteredStatusNotifierItems").unwrap_or_default();
    let me = std::process::id();
    let mut out: Vec<TrayIcon> = ids
        .into_iter()
        .filter_map(|id| {
            let (service, path) = split(&id);
            let p = bus::all(bus::session(), (service, &path, ITEM)).ok()?;
            let pid = bus::pid_of(service);
            let exe = proc::exe(pid).unwrap_or_default();
            let title = text(&p, "Title");
            let tip = p.get("ToolTip").and_then(|t| Value::from(t.clone()).downcast::<(String, Vec<(i32, i32, Vec<u8>)>, String, String)>().ok());
            let tip = tip.map(|t| [t.2, t.3].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ")).filter(|t| !t.is_empty() && *t != title);
            let named = desktop::of_window(&text(&p, "Id"), Some(&exe));
            let name = Some(title).filter(|t| !t.is_empty()).or(named.map(|e| e.name)).unwrap_or_else(|| apps_enum::friendly_name(&exe));
            Some(TrayIcon {
                name,
                tip,
                icon_png: picture(&p),
                is_hidden_overflow: text(&p, "Status") == "Passive",
                is_self: pid == me,
                has_menu: true,
                exe,
                id,
            })
        })
        .collect();
    out.sort_by_key(|i| (i.is_hidden_overflow, i.name.to_lowercase()));
    out
}

/// One line of an item's own menu.
#[derive(Debug, Clone, PartialEq)]
pub struct MenuItem {
    pub id: i32,
    pub label: String,
    pub enabled: bool,
    pub separator: bool,
    pub checked: Option<bool>,
    /// Opens `children`, which some programs fill only when asked (`fill`).
    pub submenu: bool,
    pub children: Vec<MenuItem>,
}

type Layout = (i32, HashMap<String, OwnedValue>, Vec<OwnedValue>);

fn menu_item((id, p, children): Layout) -> Option<MenuItem> {
    let yes = |k: &str| p.get(k).is_none_or(|v| bool::try_from(v).unwrap_or(true));
    if !yes("visible") {
        return None;
    }
    // `_` marks the letter to press, `__` is one.
    let label = text(&p, "label").replace("__", "\u{1}").replace('_', "").replace('\u{1}', "_");
    let checked = (!text(&p, "toggle-type").is_empty()).then(|| p.get("toggle-state").and_then(|v| i32::try_from(v).ok()) == Some(1));
    let children = children.into_iter().filter_map(|c| Value::from(c).downcast::<Layout>().ok()).filter_map(menu_item).collect();
    Some(MenuItem { id, label, enabled: yes("enabled"), separator: text(&p, "type") == "separator", checked, submenu: text(&p, "children-display") == "submenu", children })
}

fn menu_path(id: &str) -> Option<(String, String)> {
    let (service, path) = split(id);
    let menu: OwnedObjectPath = bus::get(bus::session(), (service, &path, ITEM), "Menu")?;
    (menu.as_str() != "/" && menu.as_str() != "/NO_DBUSMENU").then(|| (service.to_string(), menu.to_string()))
}

/// The item's own menu, which the tray draws (dbusmenu). Empty: it draws its own (`act` with `Menu`).
pub fn menu(id: &str) -> Vec<MenuItem> {
    let Some((service, path)) = menu_path(id) else { return Vec::new() };
    layout(&service, &path, 0, 4)
}

/// The rows under `parent`, `depth` levels of submenus down.
fn layout(service: &str, path: &str, parent: i32, depth: u32) -> Vec<MenuItem> {
    let at = (service, path, "com.canonical.dbusmenu");
    let _ = bus::call(bus::session(), at, "AboutToShow", &(parent,));
    let r: Result<(u32, Layout), String> = bus::ask(bus::session(), at, "GetLayout", &(parent, -1i32, Vec::<String>::new()));
    let mut rows = r.ok().and_then(|(_, root)| menu_item(root)).map(|m| m.children).unwrap_or_default();
    if depth > 0 {
        for i in rows.iter_mut().filter(|i| i.submenu && i.enabled && i.children.is_empty()) {
            i.children = layout(service, path, i.id, depth - 1);
        }
    }
    rows
}

pub fn menu_click(id: &str, item: i32) -> Result<(), String> {
    let (service, path) = menu_path(id).ok_or("this program is gone")?;
    bus::call(bus::session(), (&service, &path, "com.canonical.dbusmenu"), "Event", &(item, "clicked", Value::from(0i32), 0u32)).map(drop)
}

pub fn act(id: &str, action: Action) -> Result<Outcome, String> {
    let (service, path) = split(id);
    let at = (service, path.as_str(), ITEM);
    let p = bus::all(bus::session(), at).map_err(|_| "this program is gone")?;
    let (x, y) = lucent_win::desk::cursor();
    let window = || {
        let pid = bus::pid_of(service);
        apps_enum::enumerate_windows().into_iter().find(|w| apps_enum::window_pid(w.hwnd) == pid)
    };
    match action {
        Action::Open | Action::Settings | Action::Click | Action::DoubleClick => {
            let only_menu = p.get("ItemIsMenu").is_some_and(|v| bool::try_from(v).unwrap_or(false));
            if !only_menu && bus::call(bus::session(), at, "Activate", &(x, y)).is_ok() {
                return Ok(Outcome::Invoked);
            }
            let w = window().ok_or("this program only has a menu")?;
            apps_enum::focus(w.hwnd);
            Ok(Outcome::Focused)
        }
        Action::Menu => bus::call(bus::session(), at, "ContextMenu", &(x, y)).map(|_| Outcome::Invoked),
        Action::Quit => {
            // Its own « Quit » first: it saves what it has to.
            fn quit(items: &[MenuItem]) -> Option<i32> {
                const WORDS: &[&str] = &["quit", "quitter", "exit", "salir", "beenden", "esci", "sair", "çıkış", "выход", "fermer"];
                items.iter().rev().find(|i| i.enabled && WORDS.iter().any(|w| i.label.to_lowercase().starts_with(w))).map(|i| i.id).or_else(|| items.iter().find_map(|i| quit(&i.children)))
            }
            if let Some(i) = quit(&menu(id)) {
                return menu_click(id, i).map(|()| Outcome::Closed);
            }
            let pid = rustix::process::Pid::from_raw(bus::pid_of(service) as i32).ok_or("this program is gone")?;
            // Asked to end, never killed.
            rustix::process::kill_process(pid, rustix::process::Signal::TERM).map(|()| Outcome::Terminated).map_err(|e| e.to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_items_address_is_split() {
        assert_eq!(split(":1.5/org/ayatana/x"), (":1.5", "/org/ayatana/x".to_string()));
        assert_eq!(split("org.a"), ("org.a", "/StatusNotifierItem".to_string()));
    }
}
