//! D-Bus: one connection to the session, one to the system, blocking calls. Never from the UI thread for anything slow.

use std::sync::OnceLock;
use std::time::Duration;

use serde::Serialize;
use zbus::blocking::{Connection, connection::Builder};
use zbus::zvariant::{DynamicType, OwnedValue, Value};

const TIMEOUT: Duration = Duration::from_secs(5);

pub fn session() -> Result<&'static Connection, String> {
    static C: OnceLock<Option<Connection>> = OnceLock::new();
    C.get_or_init(|| Builder::session().ok()?.method_timeout(TIMEOUT).build().ok()).as_ref().ok_or_else(|| "no D-Bus session".into())
}

pub fn system() -> Result<&'static Connection, String> {
    static C: OnceLock<Option<Connection>> = OnceLock::new();
    C.get_or_init(|| Builder::system().ok()?.method_timeout(TIMEOUT).build().ok()).as_ref().ok_or_else(|| "no D-Bus system bus".into())
}

/// `(service, object path, interface)`
pub type At<'a> = (&'a str, &'a str, &'a str);

pub fn call<B: Serialize + DynamicType>(c: Result<&Connection, String>, at: At, method: &str, body: &B) -> Result<zbus::Message, String> {
    c?.call_method(Some(at.0), at.1, Some(at.2), method, body).map_err(|e| match e {
        // The service's own words, without the error's name.
        zbus::Error::MethodError(_, Some(text), _) => text,
        e => e.to_string(),
    })
}

pub fn ask<B: Serialize + DynamicType, R: serde::de::DeserializeOwned + zbus::zvariant::Type>(c: Result<&Connection, String>, at: At, method: &str, body: &B) -> Result<R, String> {
    call(c, at, method, body)?.body().deserialize::<R>().map_err(|e| e.to_string())
}

pub fn value(c: Result<&Connection, String>, at: At, name: &str) -> Result<OwnedValue, String> {
    ask(c, (at.0, at.1, "org.freedesktop.DBus.Properties"), "Get", &(at.2, name))
}

pub fn get<T: TryFrom<OwnedValue>>(c: Result<&Connection, String>, at: At, name: &str) -> Option<T> {
    T::try_from(value(c, at, name).ok()?).ok()
}

pub fn set(c: Result<&Connection, String>, at: At, name: &str, v: Value<'_>) -> Result<(), String> {
    call(c, (at.0, at.1, "org.freedesktop.DBus.Properties"), "Set", &(at.2, name, v)).map(drop)
}

pub fn all(c: Result<&Connection, String>, at: At) -> Result<std::collections::HashMap<String, OwnedValue>, String> {
    ask(c, (at.0, at.1, "org.freedesktop.DBus.Properties"), "GetAll", &(at.2,))
}

pub fn has(c: Result<&Connection, String>, name: &str) -> bool {
    ask(c, ("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus"), "NameHasOwner", &(name,)).unwrap_or(false)
}

/// Every name on the session bus.
pub fn names() -> Vec<String> {
    ask(session(), ("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus"), "ListNames", &()).unwrap_or_default()
}

pub fn pid_of(name: &str) -> u32 {
    ask(session(), ("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus"), "GetConnectionUnixProcessID", &(name,)).unwrap_or(0)
}

/// Calls `f` for every signal `rule` picks, on a thread of its own, as long as the bus lives.
pub fn listen(name: &str, system_bus: bool, rules: &[&str], f: impl Fn(&zbus::Message) + Send + 'static) {
    let rules: Vec<String> = rules.iter().map(|r| r.to_string()).collect();
    let _ = std::thread::Builder::new().name(name.into()).spawn(move || {
        // Its own connection: only its signals arrive there.
        let Ok(c) = (if system_bus { Connection::system() } else { Connection::session() }) else { return };
        for r in &rules {
            let _ = c.call_method(Some("org.freedesktop.DBus"), "/org/freedesktop/DBus", Some("org.freedesktop.DBus"), "AddMatch", &(r.as_str(),));
        }
        for m in zbus::blocking::MessageIterator::from(&c).flatten() {
            if m.header().message_type() == zbus::message::Type::Signal {
                f(&m);
            }
        }
    });
}
