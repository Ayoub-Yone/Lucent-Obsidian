//! Files and text dragged onto Lucent's windows, and out of them (`lucent_win::dnd`).

use std::sync::OnceLock;

use lucent_win::Win32::Foundation::HWND;
use lucent_win::dnd::{self, Payload};

/// What a drop (or the clipboard) holds.
#[derive(Clone, Debug, PartialEq)]
pub enum Dropped {
    Files(Vec<String>),
    Text(String),
}

/// Where drops go: the window, the point (client physical px), what was dropped. Set once at start.
pub type Sink = Box<dyn Fn(isize, i32, i32, Dropped) + Send + Sync>;

static SINK: OnceLock<Sink> = OnceLock::new();
pub fn on_drop(sink: Sink) {
    let _ = SINK.set(sink);
}

/// Where a drag over a dock window is (client physical px), None once it left or dropped: hovering an app icon
/// brings that app forward unless the drag contains a pinnable item.
pub type HoverSink = Box<dyn Fn(isize, Option<(i32, i32)>, bool) + Send + Sync>;

static HOVER: OnceLock<HoverSink> = OnceLock::new();
pub fn on_hover(sink: HoverSink) {
    let _ = HOVER.set(sink);
}

fn dropped(p: Payload) -> Dropped {
    match p {
        Payload::Uris(u) => {
            let files: Vec<String> = u.iter().filter_map(|u| super::recent::from_uri(u)).collect();
            if files.is_empty() { Dropped::Text(u.join("\n")) } else { Dropped::Files(files) }
        }
        Payload::Text(t) => Dropped::Text(t),
    }
}

/// Something the dock can keep: an app, a program or a folder.
fn pinnable(p: &Payload) -> bool {
    matches!(p, Payload::Uris(u) if u.iter().filter_map(|u| super::recent::from_uri(u)).any(|f| super::apps_enum::drop_name(std::path::Path::new(&f)).is_some()))
}

/// Take drags over this window.
pub fn accept(hwnd: HWND, on: bool) {
    let _ = dnd::HOOKS.set(dnd::Hooks {
        hover: Box::new(|id, at, what| {
            if let Some(f) = HOVER.get() {
                f(id, at, what.is_some_and(pinnable));
            }
        }),
        drop: Box::new(|id, x, y, what| {
            if let Some(f) = SINK.get() {
                f(id, x, y, dropped(what));
            }
        }),
    });
    dnd::accept(hwnd.0 as isize, on);
}

/// Drags a file out of Lucent; ends when it is dropped. True: somebody took it.
pub fn copy_out(path: &str, text: Option<&str>, _ui_thread: u32) -> Result<bool, String> {
    let mut data = super::clipboard::file_data(&[path.to_string()]);
    if let Some(t) = text {
        data.push(("text/plain;charset=utf-8".into(), t.as_bytes().to_vec()));
    }
    let (tx, rx) = std::sync::mpsc::channel();
    dnd::START.get().ok_or("no window to drag from")?(data, tx);
    Ok(rx.recv().unwrap_or(false))
}

/// What the clipboard holds.
pub fn clipboard() -> Option<Dropped> {
    let (mime, bytes) = super::clipboard::read(&["text/uri-list", "text/plain;charset=utf-8", "UTF8_STRING", "text/plain"])?;
    let text = String::from_utf8_lossy(&bytes);
    Some(dropped(Payload::of(&mime, &text))).filter(|d| !matches!(d, Dropped::Text(t) if t.is_empty()))
}
