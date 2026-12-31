//! Clipboard history: every text and picture copied while Lucent runs, but what password managers mark as private.
//! Read through ext-data-control, which lets a program without the focus watch the clipboard.

use std::io::{Cursor, Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, QueueHandle, event_created_child};
use wayland_protocols::ext::data_control::v1::client::{
    ext_data_control_device_v1::{self, ExtDataControlDeviceV1 as Device},
    ext_data_control_manager_v1::ExtDataControlManagerV1 as Manager,
    ext_data_control_offer_v1::{self, ExtDataControlOfferV1 as Offer},
    ext_data_control_source_v1::{self, ExtDataControlSourceV1 as Source},
};

use crate::host::HostRef;

/// Unpinned items kept (Windows' own Win+V keeps 25).
const MAX_RECENT: usize = 25;
/// Larger texts are skipped (they are pasted from their source anyway).
const MAX_TEXT_UNITS: usize = 1_000_000;
const MAX_IMAGE_PIXELS: u64 = 40_000_000;
const THUMB_PX: u32 = 240;
/// Text sent to the UI per item (the full text stays here for paste-back).
const PREVIEW_CHARS: usize = 400;
const PINS_KEY: &str = "clipboard_pins";
#[derive(Clone, PartialEq)]
enum Content {
    Text(String),
    Image { png: Vec<u8>, thumb: String, width: u32, height: u32 },
}

#[derive(Clone)]
struct Entry {
    id: u64,
    pinned: bool,
    at: i64,
    content: Content,
}

/// What the dock sees of an item.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipView {
    pub id: u64,
    /// "text" | "image"
    pub kind: &'static str,
    /// First `PREVIEW_CHARS` characters (text items).
    pub text: String,
    /// Full character count (text items).
    pub chars: usize,
    /// PNG data URL, at most `THUMB_PX` px (image items).
    pub thumb: Option<String>,
    pub width: u32,
    pub height: u32,
    pub pinned: bool,
    pub at: i64,
}

/// A pinned item as stored in `kv.clipboard_pins`.
#[derive(Serialize, Deserialize)]
struct Saved {
    at: i64,
    text: Option<String>,
    png: Option<String>,
    thumb: Option<String>,
    #[serde(default)]
    width: u32,
    #[serde(default)]
    height: u32,
}

static ENTRIES: Lazy<Mutex<Vec<Entry>>> = Lazy::new(|| Mutex::new(Vec::new()));
/// Newest first. Copying something already in the list moves it to the top (keeping its id and
/// pin); unpinned items beyond `max_recent` fall off the end, pinned ones never do.
fn push_entry(entries: &mut Vec<Entry>, mut entry: Entry, max_recent: usize) {
    if let Some(pos) = entries.iter().position(|e| e.content == entry.content) {
        let existing = entries.remove(pos);
        entry.id = existing.id;
        entry.pinned = existing.pinned;
    }
    entries.insert(0, entry);
    let mut recent = 0;
    entries.retain(|e| {
        if e.pinned {
            return true;
        }
        recent += 1;
        recent <= max_recent
    });
}

fn preview(text: &str) -> String {
    text.chars().take(PREVIEW_CHARS).collect()
}

fn view(e: &Entry) -> ClipView {
    match &e.content {
        Content::Text(text) => ClipView {
            id: e.id,
            kind: "text",
            text: preview(text),
            chars: text.chars().count(),
            thumb: None,
            width: 0,
            height: 0,
            pinned: e.pinned,
            at: e.at,
        },
        Content::Image { thumb, width, height, .. } => ClipView {
            id: e.id,
            kind: "image",
            text: String::new(),
            chars: 0,
            thumb: Some(thumb.clone()),
            width: *width,
            height: *height,
            pinned: e.pinned,
            at: e.at,
        },
    }
}

pub fn list() -> Vec<ClipView> {
    ENTRIES.lock().iter().map(view).collect()
}

pub fn set_pinned(id: u64, pinned: bool) -> Vec<ClipView> {
    mutate(|entries| {
        if let Some(e) = entries.iter_mut().find(|e| e.id == id) {
            e.pinned = pinned;
        }
    })
}

pub fn delete(id: u64) -> Vec<ClipView> {
    mutate(|entries| entries.retain(|e| e.id != id))
}

/// Forget the recent items; pinned ones stay.
pub fn clear() -> Vec<ClipView> {
    mutate(|entries| entries.retain(|e| e.pinned))
}

fn mutate(f: impl FnOnce(&mut Vec<Entry>)) -> Vec<ClipView> {
    let (views, pins_changed) = {
        let mut entries = ENTRIES.lock();
        let before = pinned_signature(&entries);
        f(&mut entries);
        (entries.iter().map(view).collect::<Vec<_>>(), before != pinned_signature(&entries))
    };
    if pins_changed {
        save_pins();
    }
    broadcast(&views);
    views
}

fn pinned_signature(entries: &[Entry]) -> Vec<u64> {
    entries.iter().filter(|e| e.pinned).map(|e| e.id).collect()
}

fn broadcast(views: &[ClipView]) {
    if let Some(app) = APP.get() {
        app.emit("clipboard:changed", serde_json::to_value(views).unwrap_or_default());
    }
}

fn load_pins(app: &HostRef) {
    let Some(json) = app.db().kv_get(PINS_KEY) else { return };
    let Ok(saved) = serde_json::from_str::<Vec<Saved>>(&json) else { return };
    let mut entries = ENTRIES.lock();
    for s in saved {
        let content = match (s.text, s.png.and_then(|p| STANDARD.decode(p).ok()), s.thumb) {
            (Some(text), _, _) => Content::Text(text),
            (None, Some(png), Some(thumb)) => Content::Image { png, thumb, width: s.width, height: s.height },
            _ => continue,
        };
        entries.push(Entry { id: NEXT_ID.fetch_add(1, Ordering::SeqCst), pinned: true, at: s.at, content });
    }
}

fn save_pins() {
    let Some(app) = APP.get() else { return };
    let saved: Vec<Saved> = ENTRIES
        .lock()
        .iter()
        .filter(|e| e.pinned)
        .map(|e| match &e.content {
            Content::Text(text) => Saved { at: e.at, text: Some(text.clone()), png: None, thumb: None, width: 0, height: 0 },
            Content::Image { png, thumb, width, height } => Saved {
                at: e.at,
                text: None,
                png: Some(STANDARD.encode(png)),
                thumb: Some(thumb.clone()),
                width: *width,
                height: *height,
            },
        })
        .collect();
    if let Ok(json) = serde_json::to_string(&saved) {
        if let Err(err) = app.db().kv_set(PINS_KEY, &json) {
            eprintln!("[lucent] could not save pinned clipboard items: {err}");
        }
    }
}

fn image_content(img: image::DynamicImage) -> Option<Content> {
    let (width, height) = (img.width(), img.height());
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > MAX_IMAGE_PIXELS {
        return None;
    }
    let png = encode_png(&img)?;
    let thumb = encode_png(&img.thumbnail(THUMB_PX, THUMB_PX))?;
    Some(Content::Image { png, thumb: format!("data:image/png;base64,{}", STANDARD.encode(thumb)), width, height })
}

fn encode_png(img: &image::DynamicImage) -> Option<Vec<u8>> {
    let mut out = Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).ok()?;
    Some(out.into_inner())
}

static NEXT_ID: AtomicU64 = AtomicU64::new(1);
static APP: OnceLock<HostRef> = OnceLock::new();

/// What Lucent puts on the clipboard: (type, bytes).
type Data = Vec<(String, Vec<u8>)>;

struct Link {
    connection: Connection,
    queue: QueueHandle<State>,
    manager: Manager,
    device: Device,
}

/// The connection that watches and fills the clipboard, made on first use.
fn link() -> Result<&'static Link, String> {
    static LINK: OnceLock<Result<Link, String>> = OnceLock::new();
    LINK.get_or_init(|| {
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new().name("lucent-clipboard".into()).spawn(move || run(tx)).map_err(|e| e.to_string())?;
        rx.recv_timeout(Duration::from_secs(5)).map_err(|_| "the clipboard did not answer".to_string())?
    })
    .as_ref()
    .map_err(Clone::clone)
}

fn run(tx: mpsc::Sender<Result<Link, String>>) {
    let start = || -> Result<_, String> {
        let connection = Connection::connect_to_env().map_err(|e| e.to_string())?;
        let (globals, queue) = registry_queue_init::<State>(&connection).map_err(|e| e.to_string())?;
        let qh = queue.handle();
        let manager: Manager = globals.bind(&qh, 1..=1, ()).map_err(|_| "this desktop does not share its clipboard")?;
        let seat: wl_seat::WlSeat = globals.bind(&qh, 1..=1, ()).map_err(|e| e.to_string())?;
        let device = manager.get_data_device(&seat, &qh, ());
        Ok((Link { connection, queue: qh, manager, device }, queue))
    };
    match start() {
        Ok((l, mut queue)) => {
            let mut state = State::default();
            let _ = tx.send(Ok(l));
            while queue.blocking_dispatch(&mut state).is_ok() {}
        }
        Err(e) => drop(tx.send(Err(e))),
    }
}

/// What the clipboard offers now, and in which types.
static CURRENT: Mutex<Option<(Offer, Vec<String>)>> = Mutex::new(None);

/// The clipboard in the first of `mimes` it has.
pub(super) fn read(mimes: &[&str]) -> Option<(String, Vec<u8>)> {
    let l = link().ok()?;
    let (mime, r) = {
        let now = CURRENT.lock();
        let (offer, types) = now.as_ref()?;
        let mime = mimes.iter().find_map(|m| types.iter().find(|t| t.eq_ignore_ascii_case(m)))?.clone();
        let (r, w) = rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC).ok()?;
        offer.receive(mime.clone(), w.as_fd());
        l.connection.flush().ok()?;
        (mime, r)
    };
    // A program that never answers must not hold Lucent.
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = std::fs::File::from(r).take(64 << 20).read_to_end(&mut bytes);
        let _ = tx.send(bytes);
    });
    Some((mime, rx.recv_timeout(Duration::from_secs(2)).ok()?))
}

pub fn read_text() -> Option<String> {
    let (_, bytes) = read(&["text/plain;charset=utf-8", "UTF8_STRING", "text/plain"])?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

#[derive(Default)]
struct State {
    offers: Vec<(Offer, Vec<String>)>,
    seen: bool,
}

/// The type to read, best first: a text, else a picture. None: private or something else. Pure.
fn wanted(types: &[String]) -> Option<&str> {
    let has = |t: &str| types.iter().find(|m| m.eq_ignore_ascii_case(t)).map(String::as_str);
    if has("x-kde-passwordManagerHint").is_some() || has(OWN).is_some() {
        return None;
    }
    // A picture copied in a browser also brings its address as HTML, never as plain text.
    ["text/plain;charset=utf-8", "UTF8_STRING", "text/plain", "image/png", "image/jpeg", "image/bmp"].iter().find_map(|t| has(t))
}

/// On what Lucent puts there itself.
const OWN: &str = "application/x-lucent-obsidian";

impl Dispatch<Device, ()> for State {
    fn event(state: &mut Self, _: &Device, event: ext_data_control_device_v1::Event, _: &(), conn: &Connection, _: &QueueHandle<Self>) {
        use ext_data_control_device_v1::Event;
        match event {
            Event::DataOffer { id } => state.offers.push((id, Vec::new())),
            Event::Selection { id } => {
                let first = !std::mem::replace(&mut state.seen, true);
                let Some(o) = id else {
                    *CURRENT.lock() = None;
                    return;
                };
                let types = state.offers.iter().find(|x| x.0 == o).map(|x| x.1.clone()).unwrap_or_default();
                let mime = wanted(&types).map(String::from);
                *CURRENT.lock() = Some((o.clone(), types));
                if let (Some(mime), Ok((r, w))) = (mime, rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC)) {
                    o.receive(mime.clone(), w.as_fd());
                    let _ = conn.flush();
                    drop(w);
                    // What was there before Lucent is not news, only the first item of the list.
                    let _ = first;
                    std::thread::spawn(move || keep(&mime, r));
                }
                state.offers.retain(|x| {
                    let same = x.0 == o;
                    if !same {
                        x.0.destroy();
                    }
                    same
                });
            }
            Event::PrimarySelection { id: Some(o) } => {
                state.offers.retain(|x| x.0 != o);
                o.destroy();
            }
            _ => {}
        }
    }

    event_created_child!(State, Device, [ext_data_control_device_v1::EVT_DATA_OFFER_OPCODE => (Offer, ())]);
}

impl Dispatch<Offer, ()> for State {
    fn event(state: &mut Self, offer: &Offer, event: ext_data_control_offer_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let (ext_data_control_offer_v1::Event::Offer { mime_type }, Some(o)) = (event, state.offers.iter_mut().find(|o| o.0 == *offer)) {
            o.1.push(mime_type);
        }
    }
}

impl Dispatch<Source, Data> for State {
    fn event(_: &mut Self, source: &Source, event: ext_data_control_source_v1::Event, data: &Data, _: &Connection, _: &QueueHandle<Self>) {
        match event {
            ext_data_control_source_v1::Event::Send { mime_type, fd } => {
                let bytes = data.iter().find(|d| d.0 == mime_type).map(|d| d.1.clone()).unwrap_or_default();
                // The reader may be slow, or gone.
                std::thread::spawn(move || std::fs::File::from(fd).write_all(&bytes));
            }
            ext_data_control_source_v1::Event::Cancelled => source.destroy(),
            _ => {}
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(_: &mut Self, _: &wl_registry::WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}
wayland_client::delegate_noop!(State: Manager);
wayland_client::delegate_noop!(State: ignore wl_seat::WlSeat);

/// Reads what was copied into the list.
fn keep(mime: &str, from: OwnedFd) {
    let mut bytes = Vec::new();
    if std::fs::File::from(from).take(64 << 20).read_to_end(&mut bytes).is_err() || APP.get().is_none() {
        return;
    }
    let content = if mime.starts_with("image/") {
        image::load_from_memory(&bytes).ok().and_then(image_content)
    } else {
        String::from_utf8(bytes).ok().filter(|t| !t.trim().is_empty() && t.len() <= MAX_TEXT_UNITS).map(Content::Text)
    };
    if let Some(content) = content {
        let entry = Entry { id: NEXT_ID.fetch_add(1, Ordering::SeqCst), pinned: false, at: chrono::Utc::now().timestamp_millis(), content };
        mutate(|e| push_entry(e, entry, MAX_RECENT));
    }
}

/// Start the listener once. Loads the pinned items first.
pub fn ensure_started(app: &HostRef) -> Result<(), String> {
    if APP.set(app.clone()).is_ok() {
        load_pins(app);
    }
    link().map(drop)
}

fn put(mut data: Data) -> Result<(), String> {
    data.push((OWN.into(), Vec::new()));
    let l = link()?;
    let types: Vec<String> = data.iter().map(|d| d.0.clone()).collect();
    let source = l.manager.create_data_source(&l.queue, data);
    types.into_iter().for_each(|t| source.offer(t));
    l.device.set_selection(Some(&source));
    l.connection.flush().map_err(|e| e.to_string())
}

fn text_data(text: &str) -> Data {
    ["text/plain;charset=utf-8", "text/plain", "UTF8_STRING", "STRING"].iter().map(|t| (t.to_string(), text.as_bytes().to_vec())).collect()
}

/// Files as file managers exchange them.
pub(super) fn file_data(paths: &[String]) -> Data {
    let uris: Vec<String> = paths.iter().map(|p| super::recent::to_uri(p)).collect();
    vec![("text/uri-list".into(), format!("{}\r\n", uris.join("\r\n")).into_bytes()), ("x-special/gnome-copied-files".into(), format!("copy\n{}", uris.join("\n")).into_bytes())]
}

pub fn copy_text(text: &str) -> Result<(), String> {
    put(text_data(text))
}

pub fn copy_files(paths: &[String]) -> Result<(), String> {
    put(file_data(paths))
}

/// A text of the shelf: its file, and the text itself for apps that paste text.
pub fn copy_file_and_text(path: &str, text: &str) -> Result<(), String> {
    let mut d = file_data(&[path.to_string()]);
    d.extend(text_data(text));
    put(d)
}

/// Ctrl+V in the window in front.
pub fn send_ctrl_v() -> Result<(), String> {
    lucent_win::desk::ask(lucent_win::desk::Op::Keys(vec![29, 47]));
    Ok(())
}

/// Put the item back on the clipboard and paste it into the app that had focus.
/// Returns "pasted", or "copied" when there was no window to paste into.
pub fn paste(id: u64) -> Result<&'static str, String> {
    let content = ENTRIES.lock().iter().find(|e| e.id == id).map(|e| e.content.clone()).ok_or("this item is no longer in the history")?;
    put(match content {
        Content::Text(t) => text_data(&t),
        Content::Image { png, .. } => vec![("image/png".into(), png)],
    })?;
    // Most recently used goes to the top, as if copied again.
    mutate(|entries| {
        if let Some(pos) = entries.iter().position(|e| e.id == id) {
            let mut e = entries.remove(pos);
            e.at = chrono::Utc::now().timestamp_millis();
            entries.insert(0, e);
        }
    });
    let target = super::last_external_foreground();
    if target == 0 || lucent_win::desk::window(target).is_none() {
        return Ok("copied");
    }
    super::apps_enum::focus(windows::Win32::Foundation::HWND(target as *mut _));
    // The panel closes and the window gets the keyboard back.
    let until = std::time::Instant::now() + Duration::from_millis(600);
    while lucent_win::desk::active() != target && std::time::Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
    std::thread::sleep(Duration::from_millis(60));
    send_ctrl_v()?;
    Ok("pasted")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passwords_and_our_own_copies_are_left_alone() {
        let t = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(wanted(&t(&["text/html", "text/plain"])), Some("text/plain"));
        assert_eq!(wanted(&t(&["image/png", "text/html"])), Some("image/png"));
        assert_eq!(wanted(&t(&["text/plain", "x-kde-passwordManagerHint"])), None);
        assert_eq!(wanted(&t(&["text/plain", OWN])), None);
        assert_eq!(wanted(&t(&["application/x-color"])), None);
    }

    #[test]
    fn files_are_copied_as_links() {
        let d = file_data(&["/a b".into()]);
        assert_eq!(d[0].1, b"file:///a%20b\r\n");
        assert_eq!(d[1].1, b"copy\nfile:///a%20b");
    }
}
