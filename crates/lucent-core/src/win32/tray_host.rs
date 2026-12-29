//! Live notification-area icons: what each app shows *now* (UniKey's V / E, a mail count, a mute state).
//!
//! Windows keeps no readable copy of a tray icon once it changed: `NotifyIconSettings\IconSnapshot` is the first
//! picture only. The icon travels in the `WM_COPYDATA` message `Shell_NotifyIcon` sends to the window of class
//! `Shell_TrayWnd`, so Lucent owns an invisible window of that class kept above Explorer's:
//! * every message is forwarded to Explorer's taskbar and its answer returned, so the Windows tray stays exact and
//!   takes over seamlessly the moment Lucent exits (the window dies with the process);
//! * the icon, its callback message and its version are noted on the way, which also gives real clicks and the app's
//!   own right-click menu (`click`).
//!
//! Safety: the window exists only while Lucent replaces the taskbar and Explorer's taskbar is there. Explorer gone
//! (crash, restart) = the window goes at the next tick, so a starting Explorer never finds a taskbar that is not its
//! own. Its thread does nothing else, and forwarding gives up on a hung Explorer.
//! Nothing is read from another process: the data is what the app itself sent.
//!
//! A second invisible window stands in for Explorer's button band (`TaskbandHWND`): `ITaskbarList3` looks it up on the
//! first `Shell_TrayWnd`, and fails without it, so Discord's unread count never arrived. It notes the overlay icons
//! (`badge`) and hands the rest to Explorer.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, GetPropW, RemovePropW, SetPropW, ChangeWindowMessageFilterEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, EnumWindows,
    FindWindowW, GetCursorPos, GetMessageW, GetWindowRect, HICON, HWND_TOPMOST, InSendMessage, IsWindow, MSG, MSGFLT_ALLOW, PostMessageW,
    RegisterClassW, RegisterWindowMessageW, SC_TASKLIST, SMTO_ABORTIFHUNG, SWP_NOACTIVATE, SendMessageTimeoutW, SendNotifyMessageW,
    SetTimer, SetWindowPos, WM_CLOSE, WM_COMMAND, WM_CONTEXTMENU, WM_COPYDATA, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SYSCOMMAND, WM_TIMER, WM_USER, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::{BOOL, w};

use super::{apps_enum, from_wide, taskbar};
use crate::host::HostRef;

/// Back above Explorer's taskbar within this long when Windows raised it.
const TICK_MS: u32 = 250;
const FORWARD_TIMEOUT_MS: u32 = 3000;
const NOTIFY_MAGIC: u32 = 0x3475_3423;
const NIM_ADD: u32 = 0;
const NIM_MODIFY: u32 = 1;
const NIM_DELETE: u32 = 2;
const NIM_SETVERSION: u32 = 4;
const NIN_SELECT: u32 = WM_USER;

/// One `Shell_NotifyIcon` call. `None` = the call does not touch that field.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Notify {
    pub message: u32,
    pub hwnd: u32,
    pub uid: u32,
    pub guid: Option<[u8; 16]>,
    pub callback: Option<u32>,
    pub icon: Option<u32>,
    /// Live tooltip string (`szTip`, parsed when `NIF_TIP` is set).
    pub tip: Option<String>,
    /// `NIS_HIDDEN`: the icon is in the overflow (`Hidden icons`), not on the taskbar. It is not a request to drop it.
    pub hidden: Option<bool>,
    pub version: u32,
}

/// Snapshot of an active notification icon tracked in real time by `tray_host`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveIcon {
    pub id: String,
    pub exe: String,
    pub tip: Option<String>,
    /// PNG data URL, or the key of the larger picture it comes from (`apps_enum::resource_icon_key`).
    pub png: Option<String>,
    /// The app has shown more than one picture: they tell its state (`tray_icons::sharpest`).
    pub repainted: bool,
    /// `NIS_HIDDEN`: the icon is in the overflow (`Hidden icons`), not on the taskbar. It is not a request to drop it.
    pub hidden: bool,
    pub clickable: bool,
}

/// The `WM_COPYDATA` payload: magic, NIM_* message, then NOTIFYICONDATAW with 32-bit handles (same layout for 32 and
/// 64-bit apps). Any process can send one, so every field is bounds-checked.
pub fn parse(blob: &[u8]) -> Option<Notify> {
    let at = |offset: usize| blob.get(offset..offset + 4).and_then(|b| b.try_into().ok()).map(u32::from_le_bytes);
    if at(0)? != NOTIFY_MAGIC {
        return None;
    }
    let flags = at(20)?;
    let has = |flag: u32| flags & flag != 0;
    // Parse `szTip` (up to 128 UTF-16 code units at byte offsets 32..288) when `NIF_TIP` (0x04) is set.
    let tip = if has(0x04) {
        blob.get(32..288).map(|raw| {
            let units: Vec<u16> = raw.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            from_wide(&units).trim().to_string()
        })
    } else {
        None
    };
    Some(Notify {
        message: at(4)?,
        hwnd: at(12)?,
        uid: at(16)?,
        guid: has(0x20).then(|| blob.get(944..960).and_then(|b| b.try_into().ok())).flatten(),
        callback: has(0x01).then(|| at(24)).flatten(),
        icon: has(0x02).then(|| at(28)).flatten(),
        tip,
        // NIS_HIDDEN, when the mask covers it.
        hidden: if has(0x08) && at(292).unwrap_or(0) & 1 != 0 { at(288).map(|s| s & 1 != 0) } else { None },
        version: at(808).unwrap_or(0),
    })
}

struct Live {
    /// Names this icon among those of its app (`icon_id`).
    id: String,
    hwnd: isize,
    uid: u32,
    guid: Option<[u8; 16]>,
    pid: u32,
    exe: String,
    callback: u32,
    version: u32,
    /// `NIS_HIDDEN`: the icon is in the overflow (`Hidden icons`), not on the taskbar. It is not a request to drop it.
    hidden: bool,
    tip: Option<String>,
    png: Option<String>,
    repainted: bool,
    changed: Instant,
}

impl Live {
    fn is(&self, n: &Notify) -> bool {
        match n.guid {
            Some(_) => self.guid == n.guid,
            None => self.hwnd == n.hwnd as isize && self.uid == n.uid,
        }
    }

}

/// What is kept between runs. An app that never hears `TaskbarCreated` (Bloody7, nvcontainer, SecurityHealthSystray)
/// is known only from the registration it sent while Lucent ran, and a restart of Lucent would lose its icon — and
/// with it the app's own right-click menu — until the app itself restarts. The window, the icon id and the callback
/// message stay valid as long as the app runs, so they are written down and taken back at the next start once the
/// window is checked to be alive.
#[derive(Clone, Serialize, Deserialize)]
struct Saved {
    id: String,
    hwnd: isize,
    uid: u32,
    guid: Option<[u8; 16]>,
    pid: u32,
    exe: String,
    callback: u32,
    version: u32,
    hidden: bool,
    #[serde(default)]
    tip: Option<String>,
    #[serde(default)]
    png: Option<String>,
    #[serde(default)]
    repainted: bool,
    /// Unix milliseconds of the last change (`changed`).
    at_ms: i64,
}

static DIRTY: AtomicBool = AtomicBool::new(false);
static SAVED_AT: Lazy<Mutex<Option<Instant>>> = Lazy::new(|| Mutex::new(None));
/// Writes are at least this far apart.
const SAVE_EVERY: Duration = Duration::from_secs(3);

fn cache_path() -> std::path::PathBuf {
    crate::storage::db::data_dir().join("tray-icons.json")
}

fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

fn saved_of(l: &Live) -> Saved {
    Saved {
        id: l.id.clone(),
        hwnd: l.hwnd,
        uid: l.uid,
        guid: l.guid,
        pid: l.pid,
        exe: l.exe.clone(),
        callback: l.callback,
        version: l.version,
        hidden: l.hidden,
        tip: l.tip.clone(),
        png: l.png.clone(),
        repainted: l.repainted,
        at_ms: now_ms().saturating_sub(l.changed.elapsed().as_millis() as i64),
    }
}

/// Clickable icons only: the rest the registry covers anyway.
fn save_cache() {
    let path = cache_path();
    let saved: Vec<Saved> = {
        let live = LIVE.lock();
        live.iter().filter(|l| l.callback != 0).take(64).map(saved_of).collect()
    };
    let Some(dir) = path.parent() else { return };
    let _ = std::fs::create_dir_all(dir);
    if let Ok(text) = serde_json::to_string(&saved) {
        let _ = std::fs::write(&path, text);
    }
}

/// Write the cache out if anything changed, at most once per `SAVE_EVERY`.
fn flush_cache(now: Instant) {
    if !DIRTY.load(Ordering::SeqCst) {
        return;
    }
    let mut at = SAVED_AT.lock();
    if at.is_some_and(|t| now.duration_since(t) < SAVE_EVERY) {
        return;
    }
    *at = Some(now);
    DIRTY.store(false, Ordering::SeqCst);
    drop(at);
    save_cache();
}

/// Saved entries whose window is still that of the same executable, as live icons.
fn restore_saved(saved: Vec<Saved>, now: Instant, now_ms: i64, alive: impl Fn(&Saved) -> bool) -> Vec<Live> {
    saved
        .into_iter()
        .filter(|s| s.callback != 0 && alive(s))
        .map(|s| {
            let age = (now_ms - s.at_ms).max(0) as u64;
            Live {
                id: s.id,
                hwnd: s.hwnd,
                uid: s.uid,
                guid: s.guid,
                pid: s.pid,
                exe: s.exe,
                callback: s.callback,
                version: s.version,
                hidden: s.hidden,
                tip: s.tip,
                png: s.png,
                repainted: s.repainted,
                changed: now.checked_sub(Duration::from_millis(age)).unwrap_or(now),
            }
        })
        .collect()
}

fn restore_cache() {
    let path = cache_path();
    let Ok(text) = std::fs::read_to_string(&path) else { return };
    let Ok(saved) = serde_json::from_str::<Vec<Saved>>(&text) else { return };
    let restored = restore_saved(saved, Instant::now(), now_ms(), |s| {
        let hwnd = HWND(s.hwnd as usize as *mut c_void);
        unsafe { IsWindow(Some(hwnd)) }.as_bool()
            && apps_enum::window_pid(hwnd) == s.pid
            && super::tray_icons::exe_of(s.pid).as_deref() == Some(s.exe.as_str())
    });
    let mut live = LIVE.lock();
    for l in restored {
        if !live.iter().any(|o| o.id == l.id) {
            live.push(l);
        }
    }
}

/// The same from one run of the app to the next (no window handle, no version folder), so a pin on the bar still finds it.
/// A second copy of the app with the same icon number gets the next suffix.
fn icon_id(exe: &str, uid: u32, guid: Option<[u8; 16]>, taken: &[Live]) -> String {
    let base = match guid {
        Some(g) => format!("live:guid:{:032x}", u128::from_be_bytes(g)),
        None => format!("live:{}:{uid:x}", exe.rsplit('\\').next().unwrap_or(exe)),
    };
    let free = |id: &String| !taken.iter().any(|l| l.id == *id);
    std::iter::once(base.clone()).chain((2..).map(|n| format!("{base}:{n}"))).find(free).unwrap_or(base)
}

static LIVE: Lazy<Mutex<Vec<Live>>> = Lazy::new(|| Mutex::new(Vec::new()));
static APP: std::sync::OnceLock<HostRef> = std::sync::OnceLock::new();
static HOST: AtomicIsize = AtomicIsize::new(0);

/// One notification per icon. The executable alone cannot identify sibling icons.
fn announce_change(id: &str, png: Option<String>) {
    if let Some(app) = APP.get() {
        app.emit(&format!("tray:icon:{id}"), png.map_or(serde_json::Value::Null, serde_json::Value::String));
    }
}

fn record(n: &Notify) {
    if n.message == NIM_DELETE {
        let removed = {
            let mut live = LIVE.lock();
            live.iter().position(|l| l.is(n)).map(|i| live.remove(i))
        };
        if let Some(l) = removed {
            DIRTY.store(true, Ordering::SeqCst);
            announce_change(&l.id, None);
        }
        return;
    }
    if !matches!(n.message, NIM_ADD | NIM_MODIFY | NIM_SETVERSION) {
        return;
    }
    // The sender waits for our answer, so its icon is still valid here.
    let png = n
        .icon
        .filter(|h| *h != 0)
        .and_then(|h| {
            let icon = HICON(h as usize as *mut c_void);
            apps_enum::resource_icon_key(icon).or_else(|| Some(format!("data:image/png;base64,{}", STANDARD.encode(apps_enum::native_icon_png(icon)?))))
        });
    let known = LIVE.lock().iter().any(|l| l.is(n));
    // Looked up outside the lock: a new icon only.
    let owner = if known {
        None
    } else {
        let hwnd = HWND(n.hwnd as usize as *mut c_void);
        let pid = apps_enum::window_pid(hwnd);
        // An elevated app never hears `TaskbarCreated` from us: its first change is how it gets known.
        let Some(exe) = super::tray_icons::exe_of(pid) else { return };
        Some((pid, exe))
    };
    let event = {
        let mut live = LIVE.lock();
        if let Some((pid, exe)) = owner {
            let id = icon_id(&exe, n.uid, n.guid, &live);
            live.push(Live {
                id,
                hwnd: n.hwnd as isize,
                uid: n.uid,
                guid: n.guid,
                pid,
                exe,
                callback: 0,
                version: 0,
                hidden: false,
                tip: None,
                png: None,
                repainted: false,
                changed: Instant::now(),
            });
        }
        let Some(l) = live.iter_mut().find(|l| l.is(n)) else { return };
        let kept = |l: &Live| (l.hwnd, l.callback, l.version, l.hidden, l.tip.is_some(), l.png.is_some());
        let before = kept(l);
        // An icon added again by GUID may come from a new window.
        if n.hwnd != 0 {
            l.hwnd = n.hwnd as isize;
        }
        if let Some(callback) = n.callback {
            l.callback = callback;
        }
        if n.message == NIM_SETVERSION {
            l.version = n.version;
        }
        if let Some(hidden) = n.hidden {
            l.hidden = hidden;
        }
        if let Some(tip) = &n.tip {
            l.tip = (!tip.is_empty()).then(|| tip.clone());
        }
        let event = if png.is_some() && png != l.png {
            l.repainted |= l.png.is_some();
            l.png = png.clone();
            l.changed = Instant::now();
            png.map(|png| (l.id.clone(), l.exe.clone(), png, l.repainted))
        } else {
            None
        };
        // Not for a new picture or tooltip: an icon that repaints all day (a meter) would write to the disk all day.
        if kept(l) != before {
            DIRTY.store(true, Ordering::SeqCst);
        }
        event
    };
    if let Some((id, exe, png, repainted)) = event {
        announce_change(&id, Some(super::tray_icons::sharpest(png, &exe, repainted)));
    }
}

/// Snapshot all active notification icons registered through the tray host window.
pub fn live_icons() -> Vec<LiveIcon> {
    let live = LIVE.lock();
    live.iter()
        .map(|l| LiveIcon {
            id: l.id.clone(),
            exe: l.exe.clone(),
            tip: l.tip.clone(),
            png: l.png.clone(),
            repainted: l.repainted,
            hidden: l.hidden,
            clickable: l.callback != 0,
        })
        .collect()
}

/// Whether the live icon identified by `id` registered a callback message.
pub fn clickable_id(id: &str) -> bool {
    LIVE.lock().iter().find(|l| l.id == id).is_some_and(|l| l.callback != 0)
}

/// The icon an app shows: the one it changed last when it has several.
fn with_icon<T>(exe_lower: &str, f: impl FnOnce(&Live) -> T) -> Option<T> {
    let live = LIVE.lock();
    live.iter().filter(|l| l.exe == exe_lower).max_by_key(|l| l.changed).map(f)
}

/// Executables (lower case) that show a tray icon now, as the apps told the host.
pub fn shown_exes() -> Vec<String> {
    let mut out: Vec<String> = LIVE.lock().iter().map(|l| l.exe.clone()).collect();
    out.sort();
    out.dedup();
    out
}

/// The app's current tray icon (`LiveIcon::png` and `repainted`).
pub fn icon_of(exe_lower: &str) -> Option<(String, bool)> {
    with_icon(exe_lower, |l| Some((l.png.clone()?, l.repainted))).flatten()
}

/// The app told us where its clicks go: `click` reaches its own handler.
pub fn clickable(exe_lower: &str) -> bool {
    with_icon(exe_lower, |l| l.callback != 0).unwrap_or(false)
}

/// When the app last changed its icon: the answer of an app that shows no window (UniKey switching V / E).
pub fn changed_at(exe_lower: &str) -> Option<Instant> {
    with_icon(exe_lower, |l| l.changed)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Click {
    Left,
    Double,
    Right,
}

/// (wParam, lParam) of each callback message Explorer would send for `click`, per NOTIFYICON_VERSION.
pub fn click_params(version: u32, uid: u32, click: Click, x: i32, y: i32) -> Vec<(usize, isize)> {
    let mut messages = match click {
        Click::Left => vec![WM_LBUTTONDOWN, WM_LBUTTONUP],
        // The second press of a double click: the first one was already sent as `Left`.
        Click::Double => vec![WM_LBUTTONDBLCLK, WM_LBUTTONUP],
        Click::Right => vec![WM_RBUTTONDOWN, WM_RBUTTONUP],
    };
    if version >= 3 {
        match click {
            Click::Left => messages.push(NIN_SELECT),
            Click::Right => messages.push(WM_CONTEXTMENU),
            Click::Double => {}
        }
    }
    messages
        .into_iter()
        .map(|m| {
            if version >= 4 {
                (((y as u16 as usize) << 16) | x as u16 as usize, (((uid as u16 as u32) << 16) | m) as isize)
            } else {
                (uid as usize, m as isize)
            }
        })
        .collect()
}

/// Shared helper forwarding mouse/context messages to an icon's owner HWND at the cursor.
fn send_click(hwnd: isize, pid: u32, callback: u32, version: u32, uid: u32, click: Click) -> bool {
    if callback == 0 {
        return false;
    }
    let target = HWND(hwnd as *mut c_void);
    let mut cursor = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut cursor);
        // The click on the dock was ours: pass the right to come to the front (a menu that cannot never closes).
        let _ = AllowSetForegroundWindow(pid);
    }
    click_params(version, uid, click, cursor.x, cursor.y)
        .into_iter()
        .all(|(w, l)| unsafe { PostMessageW(Some(target), callback, WPARAM(w), LPARAM(l)) }.is_ok())
}

/// Click a specific live icon by its stable `tray_host` ID.
pub fn click_by_id(id: &str, click: Click) -> bool {
    let found = {
        let live = LIVE.lock();
        live.iter().find(|l| l.id == id).map(|l| (l.hwnd, l.pid, l.callback, l.version, l.uid))
    };
    let Some((hwnd, pid, callback, version, uid)) = found else { return false };
    send_click(hwnd, pid, callback, version, uid, click)
}

/// Click the app's icon as the taskbar would, at the cursor. False when it is unknown or Windows refused the message.
pub fn click(exe_lower: &str, click: Click) -> bool {
    let Some((hwnd, pid, callback, version, uid)) = with_icon(exe_lower, |l| (l.hwnd, l.pid, l.callback, l.version, l.uid)) else { return false };
    send_click(hwnd, pid, callback, version, uid, click)
}

/// Hand a message to Explorer's taskbar and return its answer (0 when it is gone or hung).
fn forward(msg: u32, wparam: WPARAM, lparam: LPARAM) -> isize {
    taskbar::primary().map_or(0, |real| forward_to(real, msg, wparam, lparam))
}

fn forward_to(real: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> isize {
    let mut answer = 0usize;
    unsafe {
        SendMessageTimeoutW(real, msg, wparam, lparam, SMTO_ABORTIFHUNG, FORWARD_TIMEOUT_MS, Some(&mut answer));
    }
    answer as isize
}

fn on_copy_data(wparam: WPARAM, lparam: LPARAM) -> isize {
    let mut answer = forward(WM_COPYDATA, wparam, lparam);
    // Windows marshals the structure and its buffer into this process for the duration of the message.
    let Some(data) = (unsafe { (lparam.0 as *const COPYDATASTRUCT).as_ref() }) else { return answer };
    // 1 = Shell_NotifyIcon; 0 (app bars) and 3 (icon position) are Explorer's alone.
    if data.dwData != 1 || data.lpData.is_null() {
        return answer;
    }
    let blob = unsafe { std::slice::from_raw_parts(data.lpData as *const u8, data.cbData as usize) };
    let Some(n) = parse(blob) else { return answer };
    if n.message == NIM_ADD && answer == 0 {
        // Explorer already has the icon of an app that adds it again on our `TaskbarCreated`: update it instead, so the
        // app is not told that its icon failed.
        let mut again = blob.to_vec();
        again[4..8].copy_from_slice(&NIM_MODIFY.to_le_bytes());
        let copy = COPYDATASTRUCT { dwData: 1, cbData: again.len() as u32, lpData: again.as_mut_ptr() as *mut c_void };
        answer = forward(WM_COPYDATA, wparam, LPARAM(&copy as *const COPYDATASTRUCT as isize));
    }
    record(&n);
    answer
}

/// What `ITaskbarList3` sends to the button band (seen on Windows 11 with a stand-in band on a private desktop).
const BAND_PROP: windows::core::PCWSTR = w!("TaskbandHWND");
const BAND_FIRST: u32 = WM_USER + 50;
const BAND_LAST: u32 = WM_USER + 85;
const BAND_OVERLAY_ICON: u32 = WM_USER + 79;

static BAND: AtomicIsize = AtomicIsize::new(0);
/// Overlay icons by window: the process that owned it, and the PNG data URL.
static BADGES: Lazy<Mutex<std::collections::HashMap<isize, (u32, String)>>> = Lazy::new(Default::default);
static ON_BADGE: std::sync::OnceLock<Box<dyn Fn() + Send + Sync>> = std::sync::OnceLock::new();

/// Called on the host thread each time an app sets, changes or removes its overlay icon.
pub fn on_badge(f: impl Fn() + Send + Sync + 'static) {
    let _ = ON_BADGE.set(Box::new(f));
}

/// The overlay icon (Discord's unread count) `hwnd` shows on its taskbar button.
pub fn badge(hwnd: isize) -> Option<String> {
    let (pid, png) = BADGES.lock().get(&hwnd)?.clone();
    (apps_enum::window_pid(HWND(hwnd as *mut c_void)) == pid).then_some(png)
}

/// The sender destroys its icon when this message returns: it is drawn now.
fn set_badge(hwnd: isize, icon: HICON) {
    let window = HWND(hwnd as *mut c_void);
    let png = if icon.is_invalid() { None } else { apps_enum::native_icon_png(icon) };
    let mut badges = BADGES.lock();
    badges.retain(|&h, _| unsafe { IsWindow(Some(HWND(h as *mut c_void))) }.as_bool());
    match png {
        Some(png) => badges.insert(hwnd, (apps_enum::window_pid(window), format!("data:image/png;base64,{}", STANDARD.encode(png)))),
        None => badges.remove(&hwnd),
    };
    drop(badges);
    if let Some(changed) = ON_BADGE.get() {
        changed();
    }
}

/// These carry shared memory made for this very process (thumbnail buttons, tooltip, clip, the overlay's description):
/// Explorer could not open it. The sender
/// frees it itself once the message returns.
fn band_shares_memory(msg: u32) -> bool {
    matches!(msg.wrapping_sub(WM_USER), 76 | 77 | 80 | 81 | 85)
}

unsafe extern "system" fn band_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if band_shares_memory(msg) {
        return LRESULT(0);
    }
    if !matches!(msg, BAND_FIRST..=BAND_LAST) && (msg < 0xC000 || msg != unsafe { RegisterWindowMessageW(w!("SHELLHOOK")) }) {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    if msg == BAND_OVERLAY_ICON {
        set_badge(wparam.0 as isize, HICON(lparam.0 as *mut c_void));
    }
    let real = taskbar::primary().map(|tray| HWND(unsafe { GetPropW(tray, BAND_PROP) }.0)).filter(|band| !band.is_invalid());
    let Some(real) = real else { return LRESULT(0) };
    if unsafe { InSendMessage() }.as_bool() {
        return LRESULT(forward_to(real, msg, wparam, lparam));
    }
    let _ = unsafe { PostMessageW(Some(real), msg, wparam, lparam) };
    LRESULT(0)
}

fn create_band(host: HWND) {
    unsafe {
        let instance = GetModuleHandleW(None).ok().map(Into::into);
        let made = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, w!("LucentTaskBand"), w!(""), WS_POPUP, 0, 0, 0, 0, None, None, instance, None);
        let Ok(band) = made else { return };
        // Lucent running as administrator still hears ordinary apps.
        for msg in BAND_FIRST..=BAND_LAST {
            let _ = ChangeWindowMessageFilterEx(band, msg, MSGFLT_ALLOW, None);
        }
        BAND.store(band.0 as isize, Ordering::SeqCst);
        let _ = SetPropW(host, BAND_PROP, Some(windows::Win32::Foundation::HANDLE(band.0)));
    }
}

fn destroy_band(host: HWND) {
    unsafe {
        let _ = RemovePropW(host, BAND_PROP);
        let _ = DestroyWindow(HWND(BAND.swap(0, Ordering::SeqCst) as *mut c_void));
    }
    BADGES.lock().clear();
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_COPYDATA => LRESULT(on_copy_data(wparam, lparam)),
        // Asked to close with the app (taskkill): the sentinel answers, this window lives as long as its thread.
        WM_CLOSE => LRESULT(0),
        // Commands programs send to "the taskbar" (Show desktop, Run…, open Start). Registered messages (0xC000+) are
        // broadcasts Explorer gets on its own.
        _ if matches!(msg, WM_COMMAND | WM_USER..0xC000) || (msg == WM_SYSCOMMAND && wparam.0 as u32 & 0xFFF0 == SC_TASKLIST) => {
            if unsafe { InSendMessage() }.as_bool() {
                return LRESULT(forward(msg, wparam, lparam));
            }
            if let Some(real) = taskbar::primary() {
                let _ = unsafe { PostMessageW(Some(real), msg, wparam, lparam) };
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// Ask every app to add its tray icon again (what Explorer does when it restarts), so the icons that were already
/// there reach us. Explorer and Lucent are left out.
fn ask_for_icons(real: HWND) {
    struct Ctx {
        msg: u32,
        skip: [u32; 2],
    }
    unsafe extern "system" fn cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = unsafe { &*(lparam.0 as *const Ctx) };
        if !ctx.skip.contains(&apps_enum::window_pid(hwnd)) {
            let _ = unsafe { SendNotifyMessageW(hwnd, ctx.msg, WPARAM(0), LPARAM(0)) };
        }
        BOOL(1)
    }
    unsafe {
        let ctx = Ctx { msg: RegisterWindowMessageW(w!("TaskbarCreated")), skip: [std::process::id(), apps_enum::window_pid(real)] };
        let _ = EnumWindows(Some(cb), LPARAM(&ctx as *const Ctx as isize));
    }
}

/// When each process may be asked (again) (`ask_again`).
static ASK_AT: Lazy<Mutex<std::collections::HashMap<u32, Instant>>> = Lazy::new(|| Mutex::new(std::collections::HashMap::new()));

/// Left alone this long first: a program that is still starting adds its icon by itself, and « the taskbar is new »
/// in the middle of that can break its start.
const ASK_AFTER: Duration = Duration::from_secs(15);
const ASK_EVERY: Duration = Duration::from_secs(60);

/// The processes to ask now.
fn due(ask_at: &mut std::collections::HashMap<u32, Instant>, pids: &std::collections::HashSet<u32>, now: Instant) -> Vec<u32> {
    // Forgotten a while after their last turn: the process ended or got its icon.
    ask_at.retain(|_, at| now.duration_since(*at) < 5 * ASK_EVERY);
    pids.iter()
        .copied()
        .filter(|pid| {
            let at = ask_at.entry(*pid).or_insert(now + ASK_AFTER);
            let due = now >= *at;
            if due {
                *at = now + ASK_EVERY;
            }
            due
        })
        .collect()
}

/// A running app whose icon the host never heard (it missed the first ask): its own windows are asked again, at most
/// once a minute per process, so its right-click menu becomes reachable.
pub fn ask_again(pids: &std::collections::HashSet<u32>) {
    if HOST.load(Ordering::SeqCst) == 0 || pids.is_empty() {
        return;
    }
    let due = due(&mut ASK_AT.lock(), pids, Instant::now());
    send_created(due);
}

/// The app is being clicked and the host never heard its icon: ask it now, whatever the schedule (#92). A click comes
/// long after the app started, so it is no longer in the middle of that.
pub fn ask_now(pids: &std::collections::HashSet<u32>) {
    if HOST.load(Ordering::SeqCst) == 0 {
        return;
    }
    let next = Instant::now() + ASK_EVERY;
    ASK_AT.lock().extend(pids.iter().map(|pid| (*pid, next)));
    send_created(pids.iter().copied().collect());
}

/// `TaskbarCreated` to every top-level window of these processes.
fn send_created(due: Vec<u32>) {
    if due.is_empty() {
        return;
    }
    struct Ctx {
        msg: u32,
        pids: Vec<u32>,
    }
    unsafe extern "system" fn cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = unsafe { &*(lparam.0 as *const Ctx) };
        if ctx.pids.contains(&apps_enum::window_pid(hwnd)) {
            let _ = unsafe { SendNotifyMessageW(hwnd, ctx.msg, WPARAM(0), LPARAM(0)) };
        }
        BOOL(1)
    }
    unsafe {
        let ctx = Ctx { msg: RegisterWindowMessageW(w!("TaskbarCreated")), pids: due };
        let _ = EnumWindows(Some(cb), LPARAM(&ctx as *const Ctx as isize));
    }
}

fn create_host(real: HWND) {
    let rect = rect_of(real);
    let made = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
            w!("Shell_TrayWnd"),
            w!("Lucent tray host"),
            WS_POPUP,
            rect.left,
            rect.top,
            rect.right - rect.left,
            rect.bottom - rect.top,
            None,
            None,
            GetModuleHandleW(None).ok().map(Into::into),
            None,
        )
    };
    match made {
        Ok(hwnd) => {
            unsafe {
                // Lucent running as administrator still hears ordinary apps.
                let _ = ChangeWindowMessageFilterEx(hwnd, WM_COPYDATA, MSGFLT_ALLOW, None);
            }
            HOST.store(hwnd.0 as isize, Ordering::SeqCst);
            create_band(hwnd);
            restore_cache();
            raise(hwnd, real);
            ask_for_icons(real);
        }
        Err(err) => eprintln!("[lucent] could not create the tray host: {err}"),
    }
}

fn rect_of(hwnd: HWND) -> RECT {
    let mut r = RECT::default();
    unsafe {
        let _ = GetWindowRect(hwnd, &mut r);
    }
    r
}

/// Above Explorer's taskbar, at its place: apps that line a flyout up with "the taskbar" still get the right spot.
fn raise(host: HWND, real: HWND) {
    let r = rect_of(real);
    unsafe {
        let _ = SetWindowPos(host, Some(HWND_TOPMOST), r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOACTIVATE);
    }
}

/// Appbar calls running now: `tick` leaves the windows in this order until they are done.
static BYPASS: AtomicU32 = AtomicU32::new(0);

/// Temporarily place the tray host below Explorer's `Shell_TrayWnd` so `SHAppBarMessage` inside this process
/// reaches Explorer directly instead of hitting our own `Shell_TrayWnd` proxy.
pub(crate) fn bypass_for_shell<T>(f: impl FnOnce() -> T) -> T {
    use windows::Win32::UI::WindowsAndMessaging::{HWND_BOTTOM, SWP_NOMOVE, SWP_NOSIZE};
    BYPASS.fetch_add(1, Ordering::SeqCst);
    let host = HWND(HOST.load(Ordering::SeqCst) as *mut c_void);
    let real = taskbar::primary();
    let lowered = if !host.is_invalid() && unsafe { IsWindow(Some(host)) }.as_bool() {
        if let Some(real) = real {
            unsafe {
                let _ = SetWindowPos(host, Some(real), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                // Behind a taskbar that is not topmost, a topmost host can still be found first.
                if FindWindowW(w!("Shell_TrayWnd"), None).ok() == Some(host) {
                    let _ = SetWindowPos(host, Some(HWND_BOTTOM), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                }
            }
            true
        } else {
            false
        }
    } else {
        false
    };
    let out = f();
    // Not while the taskbar is being given back: Explorer's own stays in front then.
    if BYPASS.fetch_sub(1, Ordering::SeqCst) == 1 && lowered && taskbar::replaced() {
        if let Some(real) = real {
            raise(host, real);
        }
    }
    out
}

fn tick() {
    let host = HWND(HOST.load(Ordering::SeqCst) as *mut c_void);
    let alive = !host.is_invalid() && unsafe { IsWindow(Some(host)) }.as_bool();
    let real = taskbar::primary().filter(|_| taskbar::replaced());
    match real {
        Some(real) if !alive => create_host(real),
        Some(real) => {
            // Not in the middle of an appbar call (`bypass_for_shell`), which needs Explorer's window first.
            if BYPASS.load(Ordering::SeqCst) == 0 && !super::dock::gaming() && unsafe { FindWindowW(w!("Shell_TrayWnd"), None) }.ok() != Some(host) {
                raise(host, real);
            }
            // Apps that died without removing their icon.
            let gone: Vec<String> = {
                let mut live = LIVE.lock();
                let dead = |l: &Live| !unsafe { IsWindow(Some(HWND(l.hwnd as *mut c_void))) }.as_bool();
                let gone = live.iter().filter(|l| dead(l)).map(|l| l.id.clone()).collect();
                live.retain(|l| !dead(l));
                gone
            };
            if !gone.is_empty() {
                DIRTY.store(true, Ordering::SeqCst);
            }
            for id in gone {
                announce_change(&id, None);
            }
            flush_cache(Instant::now());
        }
        None if alive => {
            destroy_band(host);
            unsafe {
                let _ = DestroyWindow(host);
            }
            HOST.store(0, Ordering::SeqCst);
            LIVE.lock().clear();
        }
        None => {}
    }
}

/// Start the host thread. Called once; the window itself comes and goes with the taskbar (`tick`).
pub fn start(app: HostRef) {
    let _ = APP.set(app);
    let spawned = std::thread::Builder::new().name("lucent-tray-host".into()).spawn(|| unsafe {
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wnd_proc),
            hInstance: GetModuleHandleW(None).unwrap_or_default().into(),
            lpszClassName: w!("Shell_TrayWnd"),
            ..Default::default()
        };
        if RegisterClassW(&wc) == 0 {
            eprintln!("[lucent] could not register the tray host class");
            return;
        }
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(band_proc), lpszClassName: w!("LucentTaskBand"), ..wc });
        tick();
        SetTimer(None, 0, TICK_MS, None);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if msg.message == WM_TIMER && msg.hwnd.is_invalid() {
                tick();
            } else {
                DispatchMessageW(&msg);
            }
        }
    });
    if let Err(err) = spawned {
        eprintln!("[lucent] could not start the tray host: {err}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::WindowsAndMessaging::WM_APP;

    #[test]
    fn a_starting_program_is_not_asked_for_its_icon() {
        let (mut at, pids, t0) = (Default::default(), [7].into(), Instant::now());
        let mut asked = |s: u64| due(&mut at, &pids, t0 + Duration::from_secs(s)) == [7];
        assert_eq!([0, 5, 14, 15, 20, 74, 75].map(|s| asked(s)), [false, false, false, true, false, false, true]);
    }

    fn blob(message: u32, flags: u32) -> Vec<u8> {
        let mut b = vec![0u8; 964];
        let mut put = |at: usize, v: u32| b[at..at + 4].copy_from_slice(&v.to_le_bytes());
        put(0, NOTIFY_MAGIC);
        put(4, message);
        put(8, 956);
        put(12, 0x1234);
        put(16, 7);
        put(20, flags);
        put(24, WM_APP + 1);
        put(28, 0xABCD);
        put(288, 1);
        put(292, 1);
        put(808, 4);
        b[944..960].copy_from_slice(&[9; 16]);
        b
    }

    #[test]
    fn an_overlay_icon_is_kept_until_the_app_removes_it() {
        use windows::Win32::UI::WindowsAndMessaging::{GetDesktopWindow, IDI_WARNING, LoadIconW};
        let hwnd = unsafe { GetDesktopWindow() }.0 as isize;
        set_badge(hwnd, unsafe { LoadIconW(None, IDI_WARNING) }.unwrap());
        assert!(badge(hwnd).is_some_and(|png| png.starts_with("data:image/png;base64,")));
        BADGES.lock().get_mut(&hwnd).unwrap().0 ^= 1;
        assert_eq!(badge(hwnd), None, "the handle belongs to another program now");
        set_badge(hwnd, HICON::default());
        assert!(!BADGES.lock().contains_key(&hwnd));
        assert!(!band_shares_memory(BAND_OVERLAY_ICON) && band_shares_memory(BAND_LAST));
    }

    /// The real `ITaskbarList3` against the band, on a private desktop: nothing reaches the taskbar in use.
    #[test]
    #[ignore]
    fn live_overlay_icon_from_itaskbarlist() {
        use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx};
        use windows::Win32::UI::Shell::{ITaskbarList3, TaskbarList};
        use windows::Win32::UI::WindowsAndMessaging::{IDI_WARNING, LoadIconW};
        windows::core::link!("user32.dll" "system" fn CreateDesktopW(name: windows::core::PCWSTR, device: *const c_void, mode: *const c_void, flags: u32, access: u32, security: *const c_void) -> *mut c_void);
        windows::core::link!("user32.dll" "system" fn SetThreadDesktop(desktop: *mut c_void) -> BOOL);
        let desk = unsafe { CreateDesktopW(w!("lucent-badge-test"), std::ptr::null(), std::ptr::null(), 0, 0x1000_0000, std::ptr::null()) } as isize;
        assert_ne!(desk, 0);
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || unsafe {
            assert!(SetThreadDesktop(desk as *mut c_void).as_bool());
            unsafe extern "system" fn plain(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
                unsafe { DefWindowProcW(h, m, w, l) }
            }
            let class = |name, proc| RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(proc), lpszClassName: name, ..Default::default() });
            class(w!("Shell_TrayWnd"), plain);
            class(w!("LucentTaskBand"), band_proc);
            let make = || CreateWindowExW(Default::default(), w!("Shell_TrayWnd"), w!(""), WS_POPUP, 0, 0, 1, 1, None, None, None, None).unwrap();
            let app = make();
            let host = make();
            // `app` is found first or `host` is: both lead to the band.
            create_band(host);
            let _ = SetPropW(app, BAND_PROP, Some(GetPropW(host, BAND_PROP)));
            tx.send(app.0 as isize).unwrap();
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                DispatchMessageW(&msg);
            }
        });
        let app = rx.recv().unwrap();
        std::thread::spawn(move || unsafe {
            assert!(SetThreadDesktop(desk as *mut c_void).as_bool());
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let list: ITaskbarList3 = CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER).unwrap();
            list.HrInit().unwrap();
            let hwnd = HWND(app as *mut c_void);
            list.SetOverlayIcon(hwnd, LoadIconW(None, IDI_WARNING).unwrap(), w!("3 unread")).unwrap();
            assert!(badge(app).is_some());
            list.SetOverlayIcon(hwnd, HICON::default(), None).unwrap();
            assert!(badge(app).is_none());
        }).join().unwrap();
    }

    #[test]
    fn notify_messages_parse_only_the_fields_they_set() {
        let all = parse(&blob(NIM_ADD, 0x2B)).unwrap();
        assert_eq!((all.message, all.hwnd, all.uid), (NIM_ADD, 0x1234, 7));
        assert_eq!((all.callback, all.icon, all.hidden, all.guid), (Some(WM_APP + 1), Some(0xABCD), Some(true), Some([9; 16])));
        // UniKey switching V / E: only the icon (and its tooltip) change; the callback known so far must stay.
        let icon = parse(&blob(NIM_MODIFY, 0x06)).unwrap();
        assert_eq!((icon.callback, icon.icon, icon.hidden, icon.guid), (None, Some(0xABCD), None, None));
        assert_eq!(parse(&blob(NIM_SETVERSION, 0)).unwrap().version, 4);
        // Short or foreign payloads are refused, never read past their end.
        assert!(parse(&[]).is_none());
        assert!(parse(&blob(NIM_ADD, 0x2B)[..18]).is_none());
        assert_eq!(parse(&blob(NIM_ADD, 0x2B)[..100]).unwrap().guid, None);
        assert!(parse(&[0; 964]).is_none());
    }

    #[test]
    fn notify_tooltip_and_multi_icon_ids_work() {
        let mut b = blob(NIM_ADD, 0x04 | 0x01);
        for (i, ch) in "Discord - Online\0".encode_utf16().enumerate() {
            b[32 + i * 2..32 + i * 2 + 2].copy_from_slice(&ch.to_le_bytes());
        }
        let n = parse(&b).unwrap();
        assert_eq!(n.tip.as_deref(), Some("Discord - Online"));

        let app = r"c:\x\app-1.2\app.exe";
        let first = Live {
            id: icon_id(app, 1, None, &[]),
            hwnd: 0x100,
            uid: 1,
            guid: None,
            pid: 42,
            exe: app.into(),
            callback: 0x8001,
            version: 4,
            hidden: false,
            tip: n.tip.clone(),
            png: None,
            repainted: false,
            changed: Instant::now(),
        };
        assert_eq!(first.id, "live:app.exe:1", "no window handle, no version folder");
        let live = [first];
        assert_eq!(icon_id(app, 2, None, &live), "live:app.exe:2", "its second icon");
        assert_eq!(icon_id(app, 1, None, &live), "live:app.exe:1:2", "a second copy of the app");
        assert_eq!(icon_id(app, 1, Some([0xAB; 16]), &live), format!("live:guid:{}", "ab".repeat(16)));
    }

    #[test]
    fn clicks_follow_the_icon_version() {
        // Version 0 (UniKey, WinForms): wParam = icon id, lParam = the mouse message.
        assert_eq!(click_params(0, 7, Click::Left, 10, 20), vec![(7, 0x201), (7, 0x202)]);
        assert_eq!(click_params(0, 7, Click::Double, 10, 20), vec![(7, 0x203), (7, 0x202)]);
        assert_eq!(click_params(0, 7, Click::Right, 10, 20), vec![(7, 0x204), (7, 0x205)]);
        assert_eq!(click_params(3, 7, Click::Right, 10, 20).last(), Some(&(7, 0x7B)));
        // Version 4: cursor in wParam (negative x on a left screen), icon id in lParam's high word.
        assert_eq!(click_params(4, 7, Click::Left, -5, 20).last(), Some(&((20 << 16) | 0xFFFB, (7 << 16) | 0x400)));
    }

    #[test]
    fn saved_icons_come_back_only_when_their_window_is_alive() {
        let now = Instant::now();
        let make = |id: &str, hwnd: isize| Saved {
            id: id.into(),
            hwnd,
            uid: 1,
            guid: None,
            pid: 42,
            exe: r"c:\x\app.exe".into(),
            callback: 0x8001,
            version: 4,
            hidden: false,
            tip: Some("tip".into()),
            png: Some("data:image/png;base64,AAAA".into()),
            repainted: true,
            at_ms: 1_000,
        };
        let saved = vec![make("live:app.exe:1", 0x100), make("live:app.exe:2", 0x200)];
        // Round trip through the cache text, as a restart does.
        let text = serde_json::to_string(&saved).unwrap();
        let back: Vec<Saved> = serde_json::from_str(&text).unwrap();
        let live = restore_saved(back, now, 1_500, |s| s.hwnd == 0x100);
        assert_eq!(live.len(), 1);
        let l = &live[0];
        assert_eq!((l.id.as_str(), l.hwnd, l.uid, l.callback, l.version), ("live:app.exe:1", 0x100, 1, 0x8001, 4));
        assert_eq!((l.tip.as_deref(), l.repainted), (Some("tip"), true));
        assert!(now.duration_since(l.changed) >= Duration::from_millis(500) && now.duration_since(l.changed) < Duration::from_millis(600));
        // An icon without a callback cannot be clicked: nothing to keep.
        let mut no_cb = saved.clone();
        for s in &mut no_cb {
            s.callback = 0;
        }
        assert!(restore_saved(no_cb, now, 1_500, |_| true).is_empty());
    }

    #[test]
    fn an_icon_in_the_hidden_overflow_is_still_shown_and_clickable() {
        // NIS_HIDDEN only places the icon in the overflow (the Hidden icons card's contents): never drop it for that.
        let id = "live:overflow.exe:1";
        LIVE.lock().push(Live {
            id: id.into(),
            hwnd: 0x100,
            uid: 1,
            guid: None,
            pid: 42,
            exe: r"c:\x\overflow.exe".into(),
            callback: 0x8001,
            version: 4,
            hidden: true,
            tip: None,
            png: None,
            repainted: false,
            changed: Instant::now(),
        });
        let (shown, clickable, found) = (shown_exes(), clickable_id(id), with_icon(r"c:\x\overflow.exe", |_| ()).is_some());
        LIVE.lock().clear();
        assert!(shown.contains(&r"c:\x\overflow.exe".to_string()), "it is listed among the tray icons");
        assert!(clickable, "its callback is still clickable");
        assert!(found, "its current picture is still known");
    }
}
