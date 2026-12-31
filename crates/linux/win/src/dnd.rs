//! Drag and drop between our windows and other programs: `lucent-winit` moves the bytes, lucent-core's `file_drag`
//! gives them their meaning.

use std::collections::HashSet;
use std::sync::OnceLock;
use std::sync::mpsc::Sender;

use parking_lot::Mutex;

#[derive(Clone, Debug, PartialEq)]
pub enum Payload {
    /// `file://` and other links.
    Uris(Vec<String>),
    Text(String),
}

impl Payload {
    pub fn of(mime: &str, data: &str) -> Payload {
        if mime == "text/uri-list" {
            Payload::Uris(data.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).map(String::from).collect())
        } else {
            Payload::Text(data.into())
        }
    }
}

pub struct Hooks {
    /// (window, screen place or None once it left, what is dragged when it is already known)
    pub hover: Box<dyn Fn(isize, Option<(i32, i32)>, Option<&Payload>) + Send + Sync>,
    pub drop: Box<dyn Fn(isize, i32, i32, Payload) + Send + Sync>,
}

/// A drag out of our window: the formats and their bytes; the sender gets « was it dropped somewhere ».
pub type Start = Box<dyn Fn(Vec<(String, Vec<u8>)>, Sender<bool>) + Send + Sync>;

pub static HOOKS: OnceLock<Hooks> = OnceLock::new();
pub static START: OnceLock<Start> = OnceLock::new();
static ACCEPT: Mutex<Option<HashSet<isize>>> = Mutex::new(None);

pub fn accept(id: isize, on: bool) {
    let mut a = ACCEPT.lock();
    let set = a.get_or_insert_default();
    if on { set.insert(id) } else { set.remove(&id) };
}

pub fn accepts(id: isize) -> bool {
    ACCEPT.lock().as_ref().is_some_and(|s| s.contains(&id))
}
