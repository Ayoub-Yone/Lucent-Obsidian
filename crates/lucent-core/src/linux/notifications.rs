//! Notifications, read as they are sent: Lucent listens to the bus beside the desktop's own notification service, which
//! keeps showing them. Those sent before Lucent started are not known.

use std::collections::HashMap;

use parking_lot::Mutex;
use serde::Serialize;
use zbus::zvariant::OwnedValue;

use super::{bus, desktop};

const MAX: usize = 60;
const SERVICE: bus::At = ("org.freedesktop.Notifications", "/org/freedesktop/Notifications", "org.freedesktop.Notifications");

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Note {
    pub id: u32,
    pub app: String,
    /// AppUserModelId: opens the app, and its icon key.
    pub aumid: String,
    pub title: String,
    pub body: String,
    /// Unix ms.
    pub at: i64,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct Center {
    pub access: bool,
    pub notes: Vec<Note>,
}

static NOTES: Mutex<Vec<Note>> = Mutex::new(Vec::new());
static LISTENS: Mutex<Option<bool>> = Mutex::new(None);
type Changed = Box<dyn Fn() + Send + Sync>;
static CHANGED: std::sync::OnceLock<Changed> = std::sync::OnceLock::new();

pub fn on_change(f: impl Fn() + Send + Sync + 'static) {
    let _ = CHANGED.set(Box::new(f));
}

fn changed() {
    if let Some(f) = CHANGED.get() {
        f();
    }
}

/// The text without its markup. Pure.
fn plain(body: &str) -> String {
    let (mut out, mut tag) = (String::new(), false);
    let known = |rest: &str| ["b>", "/b>", "i>", "/i>", "u>", "/u>", "a ", "a>", "/a>", "img", "br", "/p>", "p>", "span", "/span"].iter().any(|t| rest.starts_with(t));
    for (i, c) in body.char_indices() {
        match c {
            '<' if known(&body[i + 1..]) => {
                tag = true;
                if body[i + 1..].starts_with("br") {
                    out.push('\n');
                }
            }
            '>' if tag => tag = false,
            c if !tag => out.push(c),
            _ => {}
        }
    }
    out.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&").trim().to_string()
}

type Sent = (String, u32, String, String, String, Vec<String>, HashMap<String, OwnedValue>, i32);

fn note(sent: Sent) -> Option<Note> {
    let (app, _, icon, title, body, _, hints, _) = sent;
    let hint = |k: &str| hints.get(k).and_then(|v| <&str>::try_from(v).ok()).unwrap_or_default().to_string();
    let transient = hints.get("transient").is_some_and(|v| bool::try_from(v).unwrap_or(false) || u8::try_from(v).unwrap_or(0) == 1);
    // Volume and brightness popups replace each other and are not news.
    if transient || title.is_empty() || !hint("x-kde-osd").is_empty() || !hint("x-canonical-private-synchronous").is_empty() {
        return None;
    }
    let entry = [hint("desktop-entry"), app.clone(), icon].iter().find_map(|i| desktop::by_id(i)).or_else(|| desktop::all().iter().find(|e| !app.is_empty() && e.name == app).cloned());
    Some(Note {
        id: 0,
        aumid: entry.as_ref().map(|e| e.id.clone()).unwrap_or_default(),
        app: if app.is_empty() { entry.map(|e| e.name).unwrap_or_default() } else { app },
        title: plain(&title),
        body: plain(&body),
        at: chrono::Utc::now().timestamp_millis(),
    })
}

fn listen() -> bool {
    use zbus::message::Type;
    let Ok(c) = zbus::blocking::Connection::session() else { return false };
    let rules = ["type='method_call',interface='org.freedesktop.Notifications',member='Notify'", "type='method_return',sender='org.freedesktop.Notifications'", "type='signal',interface='org.freedesktop.Notifications',member='NotificationClosed'"];
    // The replies are said by the service's own number, which the name stands for.
    if c.call_method(Some("org.freedesktop.DBus"), "/org/freedesktop/DBus", Some("org.freedesktop.DBus.Monitoring"), "BecomeMonitor", &(rules.as_slice(), 0u32)).is_err() {
        return false;
    }
    std::thread::Builder::new()
        .name("lucent-notes".into())
        .spawn(move || {
            // Sent, waiting for the number the service gives them.
            let mut waiting: Vec<(String, u32, u32, Note)> = Vec::new();
            for m in zbus::blocking::MessageIterator::from(&c).flatten() {
                let h = m.header();
                match h.message_type() {
                    Type::MethodCall if h.member().is_some_and(|n| n.as_str() == "Notify") => {
                        let Ok(sent) = m.body().deserialize::<Sent>() else { continue };
                        let replaces = sent.1;
                        if let (Some(n), Some(from)) = (note(sent), h.sender()) {
                            waiting.push((from.to_string(), h.primary().serial_num().get(), replaces, n));
                            if waiting.len() > 20 {
                                waiting.remove(0);
                            }
                        }
                    }
                    Type::MethodReturn => {
                        let (Some(to), Some(serial)) = (h.destination(), h.reply_serial()) else { continue };
                        let Some(i) = waiting.iter().position(|w| w.0 == to.as_str() && w.1 == serial.get()) else { continue };
                        let (_, _, replaces, mut n) = waiting.remove(i);
                        let Ok(id) = m.body().deserialize::<u32>() else { continue };
                        n.id = id;
                        let mut notes = NOTES.lock();
                        notes.retain(|o| o.id != id && (replaces == 0 || o.id != replaces));
                        notes.insert(0, n);
                        notes.truncate(MAX);
                        drop(notes);
                        changed();
                    }
                    // 2: the user closed it, 3: the app did. 1: its time on screen is over, it stays in the list.
                    Type::Signal => {
                        if let Ok((id, 2 | 3)) = m.body().deserialize::<(u32, u32)>() {
                            NOTES.lock().retain(|n| n.id != id);
                            changed();
                        }
                    }
                    _ => {}
                }
            }
        })
        .is_ok()
}

/// Starts listening on first use.
pub fn list() -> Center {
    let access = *LISTENS.lock().get_or_insert_with(listen);
    Center { access, notes: NOTES.lock().clone() }
}

pub fn dismiss(id: u32) -> Result<(), String> {
    NOTES.lock().retain(|n| n.id != id);
    bus::call(bus::session(), SERVICE, "CloseNotification", &(id,)).map(drop)
}

pub fn clear() -> Result<(), String> {
    let all = std::mem::take(&mut *NOTES.lock());
    for n in all {
        let _ = bus::call(bus::session(), SERVICE, "CloseNotification", &(n.id,));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn markup_is_not_text() {
        assert_eq!(super::plain("<b>Hi</b> a &lt; b<br/>x <3"), "Hi a < b\nx <3");
    }
}
