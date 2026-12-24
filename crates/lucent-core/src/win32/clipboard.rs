//! Clipboard history (« Presse-papiers » widget): the last texts and images copied, one click pastes
//! an item back into the app that had focus, pinned items survive restarts.
//!
//! * Lazy: the listener (message-only window + `AddClipboardFormatListener`) starts with the first
//!   `clipboard_list` call, i.e. only once a Clipboard widget is on the dock.
//! * Privacy: content a password manager marks private (`ExcludeClipboardContentFromMonitorProcessing`,
//!   `CanIncludeInClipboardHistory` = 0, `Clipboard Viewer Ignore`) is never read. Unpinned history
//!   lives in memory only; only items the user pins are written to the database (`kv.clipboard_pins`).
//! * Paste-back: the item goes on the clipboard (text, or image as CF_DIB + "PNG"), the last
//!   external foreground window gets focus back if needed, then Ctrl+V is sent.

use std::io::Cursor;
use std::sync::atomic::{AtomicIsize, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use once_cell::sync::{Lazy, OnceCell};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use crate::host::HostRef;
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::DataExchange::{
    AddClipboardFormatListener, CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
    IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock};
use windows::Win32::System::Ole::{CF_DIB, CF_UNICODETEXT};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP, SendInput, VIRTUAL_KEY, VK_CONTROL,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, ASFW_ANY, CreateWindowExW, DefWindowProcW, DispatchMessageW, GetForegroundWindow,
    GetMessageW, HWND_MESSAGE, MSG, RegisterClassW, TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE,
    WM_CLIPBOARDUPDATE, WNDCLASSW,
};
use windows::core::{PCWSTR, w};

use super::sentinel;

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
static NEXT_ID: AtomicU64 = AtomicU64::new(1);
static APP: OnceCell<HostRef> = OnceCell::new();
static LISTENER: AtomicIsize = AtomicIsize::new(0);
/// Sequence number of our own last write: the listener ignores that change.
static OWN_SEQ: AtomicU32 = AtomicU32::new(0);
static STARTED: OnceCell<Result<(), String>> = OnceCell::new();

// ---------------------------------------------------------------------------------------------
// Pure list logic (unit tested)
// ---------------------------------------------------------------------------------------------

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

// ---------------------------------------------------------------------------------------------
// Public API (commands)
// ---------------------------------------------------------------------------------------------

pub fn list() -> Vec<ClipView> {
    ENTRIES.lock().iter().map(view).collect()
}

/// Start the listener once (blocks until its window exists). Loads the pinned items first.
pub fn ensure_started(app: &HostRef) -> Result<(), String> {
    STARTED
        .get_or_init(|| {
            let _ = APP.set(app.clone());
            load_pins(app);
            let (tx, rx) = mpsc::channel();
            std::thread::Builder::new()
                .name("lucent-clipboard".into())
                .spawn(move || run(tx))
                .map_err(|e| e.to_string())?;
            rx.recv_timeout(Duration::from_secs(5)).map_err(|_| "clipboard listener did not start".to_string())?
        })
        .clone()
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

/// Put the item back on the clipboard and paste it into the app that had focus.
/// Returns "pasted", or "copied" when there was no window to paste into.
pub fn paste(id: u64) -> Result<&'static str, String> {
    let content = ENTRIES.lock().iter().find(|e| e.id == id).map(|e| e.content.clone()).ok_or("this item is no longer in the history")?;
    write_clipboard(&content)?;
    // Most recently used goes to the top, as if copied again.
    mutate(|entries| {
        if let Some(pos) = entries.iter().position(|e| e.id == id) {
            let mut e = entries.remove(pos);
            e.at = chrono::Utc::now().timestamp_millis();
            entries.insert(0, e);
        }
    });

    let target = HWND(sentinel::last_external_foreground() as *mut core::ffi::c_void);
    if target.is_invalid() {
        return Ok("copied");
    }
    unsafe {
        if GetForegroundWindow() != target {
            let _ = AllowSetForegroundWindow(ASFW_ANY);
            super::apps_enum::focus(target);
            std::thread::sleep(Duration::from_millis(80));
        }
        // Never send Ctrl+V into the wrong window if focus did not land on `target`.
        if GetForegroundWindow() != target {
            return Ok("copied");
        }
    }
    send_ctrl_v()?;
    Ok("pasted")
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

// ---------------------------------------------------------------------------------------------
// Pins persistence
// ---------------------------------------------------------------------------------------------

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

// ---------------------------------------------------------------------------------------------
// Listener thread
// ---------------------------------------------------------------------------------------------

fn run(ready: mpsc::Sender<Result<(), String>>) {
    unsafe {
        let instance = GetModuleHandleW(None).unwrap_or_default();
        let class_name = w!("LucentClipboardListener");
        let wc = WNDCLASSW { lpfnWndProc: Some(wnd_proc), hInstance: instance.into(), lpszClassName: class_name, ..Default::default() };
        RegisterClassW(&wc);
        let hwnd = match CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class_name,
            w!("lucent clipboard"),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(instance.into()),
            None,
        ) {
            Ok(h) => h,
            Err(err) => {
                let _ = ready.send(Err(format!("clipboard window creation failed: {err}")));
                return;
            }
        };
        if let Err(err) = AddClipboardFormatListener(hwnd) {
            let _ = ready.send(Err(format!("clipboard listener failed: {err}")));
            return;
        }
        LISTENER.store(hwnd.0 as isize, Ordering::SeqCst);
        // What is on the clipboard right now is the first item.
        capture(hwnd);
        let _ = ready.send(Ok(()));

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_CLIPBOARDUPDATE {
        if unsafe { GetClipboardSequenceNumber() } != OWN_SEQ.load(Ordering::SeqCst) {
            capture(hwnd);
        }
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// Another app may hold the clipboard for a moment: retry briefly.
fn open_clipboard(owner: HWND) -> Result<ClipboardGuard, String> {
    for _ in 0..10 {
        if unsafe { OpenClipboard(Some(owner)) }.is_ok() {
            return Ok(ClipboardGuard);
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    Err("the clipboard is busy (another app is holding it)".into())
}

struct ClipboardGuard;
impl Drop for ClipboardGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

fn format_id(name: PCWSTR) -> u32 {
    unsafe { RegisterClipboardFormatW(name) }
}

fn available(format: u32) -> bool {
    format != 0 && unsafe { IsClipboardFormatAvailable(format) }.is_ok()
}

/// Bytes of a clipboard format up to `max_bytes` (clipboard must be open).
fn read_bytes(format: u32, max_bytes: usize) -> Option<Vec<u8>> {
    unsafe {
        let handle = GetClipboardData(format).ok()?;
        let global = HGLOBAL(handle.0);
        let size = GlobalSize(global);
        if size == 0 || size > max_bytes {
            return None;
        }
        let ptr = GlobalLock(global) as *const u8;
        if ptr.is_null() {
            return None;
        }
        let bytes = std::slice::from_raw_parts(ptr, size).to_vec();
        let _ = GlobalUnlock(global);
        Some(bytes)
    }
}

/// Password managers flag their copies so history tools skip them.
fn is_private() -> bool {
    if available(format_id(w!("ExcludeClipboardContentFromMonitorProcessing"))) || available(format_id(w!("Clipboard Viewer Ignore"))) {
        return true;
    }
    let history = format_id(w!("CanIncludeInClipboardHistory"));
    available(history) && read_bytes(history, 64).is_some_and(|b| b.len() >= 4 && u32::from_le_bytes([b[0], b[1], b[2], b[3]]) == 0)
}

fn capture(owner: HWND) {
    let content = {
        let Ok(_guard) = open_clipboard(owner) else { return };
        if is_private() {
            return;
        }
        read_content()
    };
    let Some(content) = content else { return };
    let views = {
        let mut entries = ENTRIES.lock();
        let entry = Entry { id: NEXT_ID.fetch_add(1, Ordering::SeqCst), pinned: false, at: chrono::Utc::now().timestamp_millis(), content };
        push_entry(&mut entries, entry, MAX_RECENT);
        entries.iter().map(view).collect::<Vec<_>>()
    };
    broadcast(&views);
}

fn read_content() -> Option<Content> {
    if available(u32::from(CF_UNICODETEXT.0)) {
        let bytes = read_bytes(u32::from(CF_UNICODETEXT.0), (MAX_TEXT_UNITS + 1) * 2)?;
        let units: Vec<u16> = bytes.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&u| u != 0).collect();
        if units.len() > MAX_TEXT_UNITS {
            return None;
        }
        let text = String::from_utf16_lossy(&units);
        return (!text.trim().is_empty()).then_some(Content::Text(text));
    }
    let png_format = format_id(w!("PNG"));
    let max_dib = (MAX_IMAGE_PIXELS as usize).saturating_mul(4).saturating_add(65_536);
    let max_png = 64 * 1024 * 1024;
    let rgba = if available(png_format) {
        read_bytes(png_format, max_png).and_then(|b| image::load_from_memory_with_format(&b, image::ImageFormat::Png).ok())
    } else if available(u32::from(CF_DIB.0)) {
        read_bytes(u32::from(CF_DIB.0), max_dib).and_then(|dib| decode_dib(&dib))
    } else {
        None
    }?;
    image_content(rgba)
}

/// CF_DIB is a BMP file without its 14-byte file header: add one and let the BMP decoder handle
/// every header version, bit depth and bitfield layout.
fn decode_dib(dib: &[u8]) -> Option<image::DynamicImage> {
    if dib.len() < 40 {
        return None;
    }
    let u32_at = |o: usize| u32::from_le_bytes([dib[o], dib[o + 1], dib[o + 2], dib[o + 3]]);
    let header_size = u32_at(0) as usize;
    if header_size < 40 || header_size > dib.len() {
        return None;
    }
    let w = i32::from_le_bytes([dib[4], dib[5], dib[6], dib[7]]).unsigned_abs() as u64;
    let h = i32::from_le_bytes([dib[8], dib[9], dib[10], dib[11]]).unsigned_abs() as u64;
    if w == 0 || h == 0 || w.saturating_mul(h) > MAX_IMAGE_PIXELS {
        return None;
    }
    let bit_count = u16::from_le_bytes([dib[14], dib[15]]);
    let compression = u32_at(16);
    let colors_used = u32_at(32) as usize;
    // BI_BITFIELDS with a plain BITMAPINFOHEADER: three DWORD masks follow the header.
    let masks = if header_size == 40 && compression == 3 { 12 } else { 0 };
    let palette_entries = if colors_used > 0 { colors_used } else if bit_count <= 8 { 1usize << bit_count } else { 0 };
    let palette = palette_entries.saturating_mul(4);
    let offset = 14usize.saturating_add(header_size).saturating_add(masks).saturating_add(palette);
    if offset > 14 + dib.len() {
        return None;
    }
    let mut bmp = Vec::with_capacity(14 + dib.len());
    bmp.extend_from_slice(b"BM");
    bmp.extend_from_slice(&((14 + dib.len()) as u32).to_le_bytes());
    bmp.extend_from_slice(&[0, 0, 0, 0]);
    bmp.extend_from_slice(&(offset as u32).to_le_bytes());
    bmp.extend_from_slice(dib);
    let mut img = image::load_from_memory_with_format(&bmp, image::ImageFormat::Bmp).ok()?.into_rgba8();
    // 32-bit BI_RGB screenshots often carry an all-zero alpha channel: treat it as opaque.
    if img.pixels().all(|p| p.0[3] == 0) {
        img.pixels_mut().for_each(|p| p.0[3] = 255);
    }
    Some(image::DynamicImage::ImageRgba8(img))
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

// ---------------------------------------------------------------------------------------------
// Writing (paste-back)
// ---------------------------------------------------------------------------------------------

pub(super) fn global_from(bytes: &[u8]) -> Result<HGLOBAL, String> {
    unsafe {
        let global = GlobalAlloc(GMEM_MOVEABLE, bytes.len()).map_err(|e| e.to_string())?;
        let ptr = GlobalLock(global) as *mut u8;
        if ptr.is_null() {
            let _ = GlobalFree(Some(global));
            return Err("GlobalLock failed".into());
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
        let _ = GlobalUnlock(global);
        Ok(global)
    }
}

/// On success the system owns the memory; on failure it is ours to free.
fn set_data(format: u32, bytes: &[u8]) -> Result<(), String> {
    let global = global_from(bytes)?;
    unsafe {
        if let Err(err) = SetClipboardData(format, Some(HANDLE(global.0))) {
            let _ = GlobalFree(Some(global));
            return Err(format!("SetClipboardData failed: {err}"));
        }
    }
    Ok(())
}

/// Bottom-up 32-bit BI_RGB DIB (the layout every app reads).
fn dib_from_rgba(img: &image::RgbaImage) -> Vec<u8> {
    let (w, h) = img.dimensions();
    let mut out = Vec::with_capacity(40 + (w * h * 4) as usize);
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(w as i32).to_le_bytes());
    out.extend_from_slice(&(h as i32).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    out.extend_from_slice(&(w * h * 4).to_le_bytes());
    out.extend_from_slice(&[0u8; 16]); // resolution + palette counts
    for y in (0..h).rev() {
        for x in 0..w {
            let [r, g, b, a] = img.get_pixel(x, y).0;
            out.extend_from_slice(&[b, g, r, a]);
        }
    }
    out
}

fn write_clipboard(content: &Content) -> Result<(), String> {
    let owner = HWND(LISTENER.load(Ordering::SeqCst) as *mut core::ffi::c_void);
    if owner.is_invalid() {
        return Err("clipboard listener not running".into());
    }
    let guard = open_clipboard(owner)?;
    unsafe { EmptyClipboard() }.map_err(|e| e.to_string())?;
    match content {
        Content::Text(text) => {
            let mut bytes: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
            bytes.extend_from_slice(&[0, 0]);
            set_data(u32::from(CF_UNICODETEXT.0), &bytes)?;
        }
        Content::Image { png, .. } => {
            let img = image::load_from_memory_with_format(png, image::ImageFormat::Png).map_err(|e| e.to_string())?.into_rgba8();
            set_data(u32::from(CF_DIB.0), &dib_from_rgba(&img))?;
            // Apps that understand "PNG" (browsers, Office, Paint) keep the transparency.
            let _ = set_data(format_id(w!("PNG")), png);
        }
    }
    OWN_SEQ.store(unsafe { GetClipboardSequenceNumber() }, Ordering::SeqCst);
    drop(guard);
    Ok(())
}

/// DROPFILES header (pFiles = 20, pt = 0,0, fNC = 0, fWide = 1) + double-NUL-terminated UTF-16 paths.
pub fn hdrop_bytes(paths: &[String]) -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&20u32.to_le_bytes());
    bytes.extend_from_slice(&[0u8; 12]);
    bytes.extend_from_slice(&1u32.to_le_bytes());
    for p in paths {
        bytes.extend(p.encode_utf16().chain([0]).flat_map(u16::to_le_bytes));
    }
    bytes.extend_from_slice(&[0, 0]);
    bytes
}

/// File shelf « Copier »: the files as CF_HDROP, so Explorer or any app pastes them (Ctrl+V).
pub fn copy_files(paths: &[String]) -> Result<(), String> {
    const CF_HDROP: u32 = 15;
    let owner = HWND(LISTENER.load(Ordering::SeqCst) as *mut core::ffi::c_void);
    let guard = open_clipboard(owner)?;
    unsafe { EmptyClipboard() }.map_err(|e| e.to_string())?;
    set_data(CF_HDROP, &hdrop_bytes(paths))?;
    OWN_SEQ.store(unsafe { GetClipboardSequenceNumber() }, Ordering::SeqCst);
    drop(guard);
    Ok(())
}

/// A text of the shelf: its file, and the text itself for apps that paste text.
pub fn copy_file_and_text(path: &str, text: &str) -> Result<(), String> {
    const CF_HDROP: u32 = 15;
    const CF_UNICODETEXT: u32 = 13;
    let owner = HWND(LISTENER.load(Ordering::SeqCst) as *mut core::ffi::c_void);
    let guard = open_clipboard(owner)?;
    unsafe { EmptyClipboard() }.map_err(|e| e.to_string())?;
    set_data(CF_HDROP, &hdrop_bytes(&[path.to_string()]))?;
    let bytes: Vec<u8> = text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
    set_data(CF_UNICODETEXT, &bytes)?;
    OWN_SEQ.store(unsafe { GetClipboardSequenceNumber() }, Ordering::SeqCst);
    drop(guard);
    Ok(())
}

/// Search answers « Copier »: one text as CF_UNICODETEXT.
pub fn copy_text(text: &str) -> Result<(), String> {
    const CF_UNICODETEXT: u32 = 13;
    let owner = HWND(LISTENER.load(Ordering::SeqCst) as *mut core::ffi::c_void);
    let guard = open_clipboard(owner)?;
    unsafe { EmptyClipboard() }.map_err(|e| e.to_string())?;
    let bytes: Vec<u8> = text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
    set_data(CF_UNICODETEXT, &bytes)?;
    OWN_SEQ.store(unsafe { GetClipboardSequenceNumber() }, Ordering::SeqCst);
    drop(guard);
    Ok(())
}

fn send_ctrl_v() -> Result<(), String> {
    let key = |vk: VIRTUAL_KEY, flags: KEYBD_EVENT_FLAGS| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, wScan: 0, dwFlags: flags, time: 0, dwExtraInfo: 0 } },
    };
    let v = VIRTUAL_KEY(u16::from(b'V'));
    let inputs = [
        key(VK_CONTROL, KEYBD_EVENT_FLAGS(0)),
        key(v, KEYBD_EVENT_FLAGS(0)),
        key(v, KEYEVENTF_KEYUP),
        key(VK_CONTROL, KEYEVENTF_KEYUP),
    ];
    let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
    if sent as usize == inputs.len() { Ok(()) } else { Err("Ctrl+V could not be sent".into()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(id: u64, s: &str, pinned: bool) -> Entry {
        Entry { id, pinned, at: id as i64, content: Content::Text(s.into()) }
    }

    fn texts(entries: &[Entry]) -> Vec<String> {
        entries
            .iter()
            .map(|e| match &e.content {
                Content::Text(t) => t.clone(),
                Content::Image { .. } => "<img>".into(),
            })
            .collect()
    }

    #[test]
    fn newest_first_and_recent_items_are_capped() {
        let mut list = Vec::new();
        for (i, s) in ["a", "b", "c", "d"].iter().enumerate() {
            push_entry(&mut list, text(i as u64, s, false), 3);
        }
        assert_eq!(texts(&list), ["d", "c", "b"]);
    }

    #[test]
    fn copying_again_moves_to_top_keeping_id_and_pin() {
        let mut list = vec![text(1, "b", false), text(2, "a", true)];
        push_entry(&mut list, text(9, "a", false), 25);
        assert_eq!(texts(&list), ["a", "b"]);
        assert_eq!(list[0].id, 2);
        assert!(list[0].pinned);
    }

    #[test]
    fn pinned_items_never_fall_off() {
        let mut list = vec![text(1, "pin", true)];
        for (i, s) in ["a", "b", "c"].iter().enumerate() {
            push_entry(&mut list, text(10 + i as u64, s, false), 2);
        }
        assert_eq!(texts(&list), ["c", "b", "pin"]);
    }

    #[test]
    fn dib_round_trips_through_the_bmp_decoder() {
        let mut img = image::RgbaImage::new(3, 2);
        img.put_pixel(0, 0, image::Rgba([255, 0, 0, 255]));
        img.put_pixel(2, 1, image::Rgba([0, 0, 255, 128]));
        let back = decode_dib(&dib_from_rgba(&img)).expect("decodes").into_rgba8();
        assert_eq!(back.dimensions(), (3, 2));
        assert_eq!(back.get_pixel(0, 0).0, [255, 0, 0, 255]);
        assert_eq!(back.get_pixel(2, 1).0[2], 255);
    }

    #[test]
    fn preview_is_bounded_by_characters_not_bytes() {
        let long = "é".repeat(PREVIEW_CHARS + 50);
        assert_eq!(preview(&long).chars().count(), PREVIEW_CHARS);
    }

    #[test]
    fn decode_dib_rejects_malformed_and_oversized_headers() {
        let mut bad_header = vec![0u8; 40];
        bad_header[0..4].copy_from_slice(&12u32.to_le_bytes());
        assert!(decode_dib(&bad_header).is_none());

        let mut huge = vec![0u8; 40];
        huge[0..4].copy_from_slice(&40u32.to_le_bytes());
        huge[4..8].copy_from_slice(&20_000i32.to_le_bytes());
        huge[8..12].copy_from_slice(&20_000i32.to_le_bytes());
        huge[14..16].copy_from_slice(&32u16.to_le_bytes());
        assert!(decode_dib(&huge).is_none());

        let mut bad_palette = vec![0u8; 44];
        bad_palette[0..4].copy_from_slice(&40u32.to_le_bytes());
        bad_palette[4..8].copy_from_slice(&1i32.to_le_bytes());
        bad_palette[8..12].copy_from_slice(&1i32.to_le_bytes());
        bad_palette[14..16].copy_from_slice(&8u16.to_le_bytes());
        bad_palette[32..36].copy_from_slice(&256u32.to_le_bytes());
        assert!(decode_dib(&bad_palette).is_none());

        // 1x1 8-bit indexed DIB with 2 palette entries (8 bytes) + 4-byte padded row:
        // verifies palette_entries * 4 is applied to colors_used, not only the else branch.
        let mut indexed = vec![0u8; 40 + 8 + 4];
        indexed[0..4].copy_from_slice(&40u32.to_le_bytes());
        indexed[4..8].copy_from_slice(&1i32.to_le_bytes());
        indexed[8..12].copy_from_slice(&1i32.to_le_bytes());
        indexed[12..14].copy_from_slice(&1u16.to_le_bytes());
        indexed[14..16].copy_from_slice(&8u16.to_le_bytes());
        indexed[32..36].copy_from_slice(&2u32.to_le_bytes());
        // Entry 0: black, Entry 1: red (BGRX).
        indexed[44..48].copy_from_slice(&[0, 0, 255, 0]);
        indexed[48] = 1;
        let decoded = decode_dib(&indexed).expect("valid indexed DIB decodes").into_rgba8();
        assert_eq!(decoded.get_pixel(0, 0).0, [255, 0, 0, 255]);
    }
}
