//! Apps: the open windows grouped by app, the pins, and starting things. An app is its menu entry: the `.desktop` file's
//! path is the pin's target and the icon's key; a program without one is its own path.

use std::path::Path;
use std::time::{Duration, Instant};

use lucent_win::Win32::Foundation::HWND;
use lucent_win::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, IsIconic, IsWindowVisible, SHOW_WINDOW_CMD};
use lucent_win::desk::{self, Op};
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

use super::desktop::{self, Entry};
use super::{icons, proc};

/// The shared code's word for « the app with this id », here a menu entry's (`shell:AppsFolder\org.kde.dolphin`).
pub const APPS_FOLDER_PREFIX: &str = "shell:AppsFolder\\";
pub const ICON_PX: i32 = 128;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppEntry {
    /// Stable id: pinned shortcut path, or lowercase exe path for unpinned running apps.
    pub id: String,
    pub name: String,
    pub exe_path: Option<String>,
    pub icon_key: String,
    pub pinned_path: Option<String>,
    /// What Open / New window / Pin launch: the pin, the exe, or `shell:AppsFolder\<AUMID>` for a web app. None when
    /// nothing can start it again (a web app with no Start entry).
    pub launch_path: Option<String>,
    pub windows: Vec<AppWindow>,
    pub is_active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppWindow {
    pub hwnd: i64,
    pub title: String,
    pub is_minimized: bool,
    pub is_active: bool,
}

/// One Lucent pin, in dock order. Persisted as JSON in `kv.pinned_apps`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pin {
    /// Launch target (shortcut, executable, folder or `shell:AppsFolder\<AUMID>`); also the dock id.
    pub target: String,
    pub name: String,
    pub icon_key: String,
    /// Executable matched against open windows. None for packaged AUMIDs: their windows stay unpinned entries.
    pub exe: Option<String>,
}

/// None until loaded from SQLite or seeded once from the Windows taskbar pins.
static PINS: Lazy<Mutex<Option<Vec<Pin>>>> = Lazy::new(|| Mutex::new(None));
/// Unpinned app keys in the order they first appeared, so focus (EnumWindows z-order) never reorders the dock.
static LAUNCH_ORDER: Lazy<Mutex<Vec<String>>> = Lazy::new(|| Mutex::new(Vec::new()));
pub fn set_pins(pins: Vec<Pin>) {
    *PINS.lock() = Some(pins);
}

/// `pins` without `target`.
pub fn without_pin(mut pins: Vec<Pin>, target: &str) -> Vec<Pin> {
    pins.retain(|p| p.target != target);
    pins
}

/// Persist the pin list (`kv.pinned_apps`) and make it the live one.
pub fn save_pins(db: &crate::storage::db::Db, pins: Vec<Pin>) -> Result<(), String> {
    let json = serde_json::to_string(&pins).map_err(|e| e.to_string())?;
    db.kv_set("pinned_apps", &json).map_err(|e| e.to_string())?;
    set_pins(pins);
    Ok(())
}

/// Last parts of a dotted exe name that say nothing about the app (`WhatsApp.Root`, `Foo.Desktop`).
const GENERIC_PARTS: &[&str] = &["root", "main", "app", "desktop", "client", "shell", "host", "windows"];
/// A file stem without a generic last part: `WhatsApp.Root` -> `WhatsApp`, `Foo.Desktop` -> `Foo`.
pub fn tidy_stem(stem: &str) -> &str {
    match stem.rsplit_once('.') {
        Some((head, last)) if !head.is_empty() && GENERIC_PARTS.iter().any(|g| last.eq_ignore_ascii_case(g)) => head,
        _ => stem,
    }
}

/// `tidy_stem` for a name that looks like a file stem (one word): "WhatsApp.Root" -> "WhatsApp",
/// "Google Chrome" stays as it is.
pub fn tidy_name(name: &str) -> &str {
    if name.contains(char::is_whitespace) { name } else { tidy_stem(name) }
}

/// Pinned shortcuts first (with any matching running windows), then unpinned running apps grouped by exe.
/// Sorts `groups` by first appearance: closed apps leave `order`, new ones join at the end.
fn stable_order<T>(order: &mut Vec<String>, groups: &mut [(String, T)]) {
    order.retain(|k| groups.iter().any(|(g, _)| g == k));
    for (k, _) in groups.iter() {
        if !order.contains(k) {
            order.push(k.clone());
        }
    }
    groups.sort_by_key(|(k, _)| order.iter().position(|o| o == k));
}

/// What a dock click does to one window (taskbar semantics).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Activation {
    /// Minimized: restore + focus.
    Restore,
    /// The foreground window: minimize.
    Minimize,
    /// Behind others: focus.
    Focus,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct BrowserProfile {
    /// Folder under the browser's « User Data » (`Default`, `Profile 1`…), passed as `--profile-directory`.
    pub dir: String,
    pub name: String,
}

/// Profiles from the browser's `Local State` (`profile.info_cache`), sorted by name.
fn parse_profiles(local_state: &str) -> Vec<BrowserProfile> {
    let Ok(json) = serde_json::from_str::<serde_json::Value>(local_state) else { return Vec::new() };
    let Some(cache) = json.pointer("/profile/info_cache").and_then(|c| c.as_object()) else { return Vec::new() };
    let mut out: Vec<BrowserProfile> = cache
        .iter()
        // The folder goes into a quoted command-line argument.
        .filter(|(dir, _)| !dir.is_empty() && !dir.contains('"'))
        .map(|(dir, info)| BrowserProfile {
            dir: dir.clone(),
            name: info.get("name").and_then(|n| n.as_str()).filter(|n| !n.trim().is_empty()).unwrap_or(dir).to_string(),
        })
        .collect();
    out.sort_by_key(|p| p.name.to_lowercase());
    out
}

/// A folder name no profile uses yet: the browser creates the profile on its first launch with it.
fn next_profile_dir(user_data: &Path) -> String {
    (1..).map(|n| format!("Profile {n}")).find(|d| !user_data.join(d).exists()).unwrap_or_default()
}

/// `activation` for the window states given.
fn activation_for_state(hwnd: HWND, foreground: HWND, minimized: bool) -> Activation {
    if minimized {
        Activation::Restore
    } else if hwnd == foreground {
        Activation::Minimize
    } else {
        Activation::Focus
    }
}

/// An open window of another app, as the taskbar would list it.
pub struct RawWindow {
    pub hwnd: HWND,
    pub title: String,
    pub exe: String,
    pub entry: Option<Entry>,
    pub app_id: String,
}

impl RawWindow {
    /// What tells its app from the others.
    fn key(&self) -> String {
        match &self.entry {
            Some(e) => e.path.clone(),
            None if !self.exe.is_empty() => self.exe.clone(),
            None => format!("hwnd:{}", self.hwnd.0 as i64),
        }
    }
}

fn h(id: isize) -> HWND {
    HWND(id as *mut core::ffi::c_void)
}

/// `pins` plus `target` at the end (dock order = list order); unchanged if that target or its program is already pinned.
pub fn with_pin(mut pins: Vec<Pin>, target: String, name: String, icon_key: String, exe: Option<String>) -> Vec<Pin> {
    // Several entries may share one program (web apps of a browser): only two programs without entry are compared by it.
    let bare = |t: &str| !t.ends_with(".desktop");
    if !pins.iter().any(|p| p.target == target || bare(&p.target) && bare(&target) && p.exe.is_some() && p.exe == exe) {
        pins.push(Pin { target, name, icon_key, exe });
    }
    pins
}

/// Menu entries, programs and folders can be pinned from the file manager.
pub fn drop_name(path: &Path) -> Option<&str> {
    use std::os::unix::fs::PermissionsExt;
    if !path.is_absolute() {
        return None;
    }
    let meta = path.metadata().ok()?;
    if meta.is_dir() {
        return path.file_name()?.to_str();
    }
    (path.extension().is_some_and(|e| e == "desktop" || e == "AppImage") || meta.permissions().mode() & 0o111 != 0).then(|| path.file_stem()?.to_str()).flatten()
}

pub fn dropped_pin(target: String) -> Option<Pin> {
    let name = drop_name(Path::new(&target))?.to_owned();
    let name = desktop::of_target(&target).map_or(name, |e| e.name);
    let exe = target_exe(&target);
    Some(Pin { icon_key: target.clone(), target, name, exe })
}

pub fn load_pins(db: &crate::storage::db::Db) {
    if let Some(pins) = db.kv_get("pinned_apps").and_then(|j| serde_json::from_str::<Vec<Pin>>(&j).ok()) {
        set_pins(pins);
    }
}

/// What to pin for `target`: its menu entry when it has one.
pub fn stable_target(target: &str) -> String {
    if target.starts_with(APPS_FOLDER_PREFIX) || target.starts_with('/') && !target.ends_with(".desktop") && Path::new(target).is_file() {
        let e = if target.starts_with(APPS_FOLDER_PREFIX) { desktop::of_target(target) } else { desktop::of_window("", Some(target)) };
        if let Some(e) = e {
            return e.path;
        }
    }
    target.to_string()
}

fn pin_of(e: &Entry) -> Pin {
    Pin { target: e.path.clone(), name: e.name.clone(), icon_key: e.path.clone(), exe: entry_exe(e) }
}

/// First run: what is pinned on Plasma's taskbar (read only), else the usual programs.
fn seed() -> Vec<Pin> {
    let text = std::fs::read_to_string(proc::config().join("plasma-org.kde.plasma.desktop-appletsrc")).unwrap_or_default();
    let mut out: Vec<Pin> = Vec::new();
    let mut add = |id: &str| {
        let entry = match id {
            "preferred://browser" => proc::output("xdg-settings", &["get", "default-web-browser"]).and_then(|b| desktop::by_id(b.trim())),
            "preferred://filemanager" => proc::output("xdg-mime", &["query", "default", "inode/directory"]).and_then(|b| desktop::by_id(b.trim())),
            id => id.strip_prefix("applications:").and_then(desktop::by_id).or_else(|| desktop::of_target(&super::recent::from_uri(id)?)),
        };
        if let Some(p) = entry.map(|e| pin_of(&e)).filter(|p| !out.iter().any(|o| o.target == p.target)) {
            out.push(p);
        }
    };
    text.lines().filter_map(|l| l.strip_prefix("launchers=")).flat_map(|l| l.split(',')).for_each(&mut add);
    for id in ["preferred://filemanager", "preferred://browser", "applications:org.kde.konsole.desktop"] {
        add(id);
    }
    out.truncate(12);
    out
}

pub fn pins() -> Vec<Pin> {
    if let Some(p) = PINS.lock().as_ref() {
        return p.clone();
    }
    let seed = seed();
    PINS.lock().get_or_insert(seed).clone()
}

/// The file manager's own « Properties » window.
pub fn show_properties(target: &str) -> Result<(), String> {
    let path = desktop::of_target(target).map_or_else(|| target.to_string(), |e| e.path);
    super::bus::call(super::bus::session(), ("org.freedesktop.FileManager1", "/org/freedesktop/FileManager1", "org.freedesktop.FileManager1"), "ShowItemProperties", &(vec![super::recent::to_uri(&path)], "")).map(drop)
}

/// A file pin whose file is gone for good. An unplugged drive comes back: only what is not under a mount point tells.
pub fn file_gone(target: &str) -> bool {
    target.starts_with('/') && !["/mnt/", "/media/", "/run/media/"].iter().any(|m| target.starts_with(m)) && !Path::new(target).exists()
}

pub fn target_alive(target: &str) -> bool {
    match target.strip_prefix(APPS_FOLDER_PREFIX) {
        Some(id) => desktop::by_id(id).is_some(),
        None => !file_gone(target),
    }
}

/// The program file a menu entry starts.
fn entry_exe(e: &Entry) -> Option<String> {
    let p = proc::which(&desktop::program(&e.exec)?)?;
    // `/usr/bin/x` is often a link to the program that then shows up in the process list.
    Some(p.canonicalize().unwrap_or(p).to_string_lossy().into_owned())
}

pub fn target_exe(target: &str) -> Option<String> {
    match desktop::of_target(target) {
        Some(e) => entry_exe(&e),
        None => Some(target.to_string()).filter(|t| Path::new(t).is_file()),
    }
}

/// `None` once it ended.
pub fn process_image_path(pid: u32) -> Option<String> {
    proc::exe(pid)
}

pub fn window_pid(hwnd: HWND) -> u32 {
    desk::pid_of(hwnd.0 as isize)
}

pub fn window_title(hwnd: HWND) -> String {
    desk::window(hwnd.0 as isize).map(|w| w.title).unwrap_or_default()
}

/// The id of its app: its menu entry's, else what it calls itself.
pub fn window_aumid(hwnd: HWND) -> Option<String> {
    let w = desk::window(hwnd.0 as isize)?;
    Some(desktop::of_window(&w.app_id, proc::exe(w.pid).as_deref()).map_or(w.app_id, |e| e.id)).filter(|i| !i.is_empty())
}

/// The entry of a window. Kept: asked for every window, several times a second.
fn entry_of(app_id: &str, pid: u32, exe: &str) -> Option<Entry> {
    type Seen = std::collections::HashMap<(String, u32), (Instant, Option<Entry>)>;
    static SEEN: Lazy<Mutex<Seen>> = Lazy::new(Default::default);
    let key = (app_id.to_string(), pid);
    if let Some((at, e)) = SEEN.lock().get(&key) {
        if at.elapsed() < Duration::from_secs(30) {
            return e.clone();
        }
    }
    let found = desktop::of_window(app_id, Some(exe).filter(|e| !e.is_empty()));
    let mut seen = SEEN.lock();
    if seen.len() > 200 {
        seen.clear();
    }
    seen.insert(key, (Instant::now(), found.clone()));
    found
}

/// Front to back, like Windows' own list.
pub fn enumerate_windows() -> Vec<RawWindow> {
    desk::windows()
        .into_iter()
        .filter(|(_, w)| !w.skip_taskbar && w.pid != std::process::id() && !proc::HELPERS.lock().contains(&w.pid))
        .map(|(id, w)| {
            let exe = proc::exe(w.pid).unwrap_or_default();
            RawWindow { hwnd: h(id), entry: entry_of(&w.app_id, w.pid, &exe), title: w.title, exe, app_id: w.app_id }
        })
        .collect()
}

pub fn display_name(exe: &str, fallback_title: &str) -> String {
    let name = friendly_name(exe);
    if name.is_empty() { fallback_title.to_string() } else { name }
}

/// « Firefox » for `/usr/lib/firefox/firefox`: its menu entry's name, else its file's.
pub fn friendly_name(exe: &str) -> String {
    if let Some(e) = desktop::of_window("", Some(exe)).filter(|_| !exe.is_empty()) {
        return e.name;
    }
    let file = Path::new(exe).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let stem = tidy_stem(file.strip_suffix(".exe").unwrap_or(&file));
    let mut c = stem.chars();
    c.next().map_or_else(String::new, |f| f.to_uppercase().chain(c).collect())
}

pub fn list_apps() -> Vec<AppEntry> {
    let raw = enumerate_windows();
    let foreground = unsafe { GetForegroundWindow() };
    let front = if foreground.0.is_null() || window_pid(foreground) == std::process::id() { super::last_external_foreground() } else { foreground.0 as isize };
    let to_window = |w: &RawWindow| AppWindow { hwnd: w.hwnd.0 as i64, title: w.title.clone(), is_minimized: unsafe { IsIconic(w.hwnd).as_bool() }, is_active: w.hwnd.0 as isize == front };

    let mut used = vec![false; raw.len()];
    let mut out = Vec::new();
    for pin in pins() {
        if !target_alive(&pin.target) {
            continue;
        }
        let entry = desktop::of_target(&pin.target);
        let mut windows = Vec::new();
        let mut exe = None;
        for (i, w) in raw.iter().enumerate() {
            let its = match (&entry, &w.entry) {
                (Some(p), Some(e)) => p.path == e.path || p.id == e.id,
                (None, None) => pin.exe.as_deref().is_some_and(|p| exe_matches(p, &w.exe)),
                _ => false,
            };
            if !used[i] && its {
                used[i] = true;
                exe.get_or_insert_with(|| w.exe.clone());
                windows.push(to_window(w));
            }
        }
        let is_active = windows.iter().any(|w| w.is_active);
        out.push(AppEntry {
            id: pin.target.clone(),
            name: entry.map_or(pin.name, |e| e.name),
            exe_path: exe.filter(|e| !e.is_empty()).or(pin.exe),
            icon_key: pin.icon_key,
            launch_path: Some(pin.target.clone()),
            pinned_path: Some(pin.target),
            windows,
            is_active,
        });
    }

    let mut groups: Vec<(String, Vec<usize>)> = Vec::new();
    for (i, w) in raw.iter().enumerate().filter(|(i, _)| !used[*i]) {
        let key = w.key();
        match groups.iter_mut().find(|(k, _)| *k == key) {
            Some((_, idx)) => idx.push(i),
            None => groups.push((key, vec![i])),
        }
    }
    let mut order = LAUNCH_ORDER.lock();
    // Several at once: Lucent just started. The order they were launched in, not the one they were last used in.
    if groups.iter().filter(|(k, _)| !order.contains(k)).count() > 1 {
        groups.sort_by_cached_key(|(_, windows)| windows.iter().filter_map(|&i| proc::stat(window_pid(raw[i].hwnd)).map(|s| s.1)).min().unwrap_or(u64::MAX));
    }
    stable_order(&mut order, &mut groups);
    drop(order);
    for (key, indices) in groups {
        let first = &raw[indices[0]];
        let windows: Vec<AppWindow> = indices.iter().map(|&i| to_window(&raw[i])).collect();
        let is_active = windows.iter().any(|w| w.is_active);
        let exe_path = Some(first.exe.clone()).filter(|e| !e.is_empty());
        let (name, icon_key, launch_path) = match &first.entry {
            Some(e) => (e.name.clone(), e.path.clone(), Some(e.path.clone())),
            None => {
                // An interpreter's file would start nothing useful.
                let known = exe_path.clone().filter(|e| !["python", "java", "electron", "node", "wine", "bash"].iter().any(|i| Path::new(e).file_name().is_some_and(|n| n.to_string_lossy().starts_with(i))));
                (known.as_deref().map_or_else(|| first.title.clone(), |e| display_name(e, &first.title)), format!("hwnd:{}", first.hwnd.0 as i64), known)
            }
        };
        out.push(AppEntry { id: key, name, exe_path, icon_key, pinned_path: None, launch_path, windows, is_active });
    }
    out
}

/// The same program file, or the same file name under the pin's folder (an app that updated itself).
pub fn exe_matches(pin: &str, win: &str) -> bool {
    if pin == win {
        return true;
    }
    let (Some((dir, file)), Some((wdir, wfile))) = (pin.rsplit_once('/'), win.rsplit_once('/')) else { return false };
    file == wfile && !matches!(dir, "/usr/bin" | "/bin" | "/usr/local/bin") && wdir.starts_with(dir)
}

/// PNG of an icon key: a menu entry, `hwnd:<n>`, `file:<path>`, a folder, a picture, a program or an icon's name.
pub fn icon_png(key: &str) -> Option<Vec<u8>> {
    let px = ICON_PX as u32;
    if let Some(id) = key.strip_prefix("hwnd:").and_then(|n| n.parse::<isize>().ok()) {
        let w = desk::window(id)?;
        return [w.icon_name.as_str(), w.app_id.as_str(), w.app_id.to_lowercase().as_str(), "application-x-executable"].iter().find_map(|n| icons::png(n, px));
    }
    if let Some(e) = desktop::of_target(key) {
        return icons::png(&e.icon, px).or_else(|| icons::png(&e.id, px)).or_else(|| icons::png("application-x-executable", px));
    }
    let path = Path::new(key.strip_prefix("file:").unwrap_or(key));
    if path.is_dir() {
        return icons::png(folder_icon(path), px);
    }
    if path.extension().and_then(|e| e.to_str()).is_some_and(|e| ["png", "jpg", "jpeg", "ico", "svg", "webp", "bmp", "gif"].contains(&e.to_lowercase().as_str())) {
        if let Some(b) = icons::png_of(path, px) {
            return Some(b);
        }
    }
    if !key.contains(['/', ':']) {
        return icons::png(key, px);
    }
    if let Some(e) = desktop::of_window("", Some(key)) {
        return icons::png(&e.icon, px);
    }
    if !path.exists() {
        return None;
    }
    // The drawing of its kind (`text-plain`, `application-pdf`).
    let mime = proc::output("xdg-mime", &["query", "filetype", key]).unwrap_or_default();
    let mime = mime.trim().replace('/', "-");
    let general = format!("{}-x-generic", mime.split('-').next().unwrap_or("text"));
    [mime.as_str(), general.as_str(), "text-x-generic"].iter().find_map(|n| icons::png(n, px))
}

fn folder_icon(path: &Path) -> &'static str {
    let kinds = [("DOWNLOAD", "folder-download"), ("DOCUMENTS", "folder-documents"), ("PICTURES", "folder-pictures"), ("MUSIC", "folder-music"), ("VIDEOS", "folder-videos"), ("DESKTOP", "user-desktop")];
    if path == proc::home() {
        return "user-home";
    }
    kinds.iter().find(|(k, _)| proc::user_dir(k).as_deref() == Some(path)).map_or("folder", |k| k.1)
}

pub fn activation(hwnd: HWND) -> Result<Activation, String> {
    unsafe {
        if desk::window(hwnd.0 as isize).is_none() && !IsWindowVisible(hwnd).as_bool() {
            return Err("window no longer exists".into());
        }
        Ok(activation_for_state(hwnd, GetForegroundWindow(), IsIconic(hwnd).as_bool()))
    }
}

pub fn toggle_window(hwnd_raw: i64) -> Result<(), String> {
    let hwnd = h(hwnd_raw as isize);
    match activation(hwnd)? {
        Activation::Restore | Activation::Focus => focus(hwnd),
        Activation::Minimize => minimize_window(hwnd),
    }
    Ok(())
}

pub fn minimize_window(hwnd: HWND) {
    desk::ask(Op::Minimize(hwnd.0 as isize, true));
}

pub fn restore_window(hwnd: HWND) {
    if unsafe { IsIconic(hwnd).as_bool() } {
        desk::ask(Op::Minimize(hwnd.0 as isize, false));
    }
}

/// Only windows the dock lists as app windows can be focused / closed from the dock.
pub fn listed(hwnd: i64) -> bool {
    enumerate_windows().iter().any(|w| w.hwnd.0 as i64 == hwnd)
}

pub fn close_window(hwnd: i64) -> Result<(), String> {
    if !listed(hwnd) {
        return Err("not an app window".into());
    }
    desk::ask(Op::Close(hwnd as isize));
    Ok(())
}

/// Brings `hwnd` in front of every other app, back from the taskbar if it was there.
pub fn focus(hwnd: HWND) {
    desk::ask(Op::Activate(hwnd.0 as isize));
}

// Starting things.

/// The click of an app that starts: heard only when it was not running at all.
pub fn launch_sound(target: &str) {
    if Path::new(target).is_dir() {
        return;
    }
    let entry = desktop::of_target(target);
    let exe = target_exe(target);
    let open = enumerate_windows().iter().any(|w| match (&entry, &w.entry) {
        (Some(a), Some(b)) => a.path == b.path,
        _ => exe.as_deref() == Some(w.exe.as_str()),
    });
    if !open {
        super::sfx::play(super::sfx::Sfx::Launch);
    }
}

fn start_entry(e: &Entry, action: Option<&str>, files: &[String], extra: &[&str]) -> Result<(), String> {
    launch_sound(&e.path);
    desktop::launch(e, action, files, extra)
}

/// Open an app: its window comes back when it has one, else it starts.
pub fn launch(target: &str) -> Result<(), String> {
    if let Some(e) = desktop::of_target(target) {
        if let Some(w) = enumerate_windows().into_iter().find(|w| w.entry.as_ref().is_some_and(|x| x.path == e.path)) {
            focus(w.hwnd);
            return Ok(());
        }
        return start_entry(&e, None, &[], &[]);
    }
    launch_direct(target)
}

/// Start it, whatever is open already.
pub fn launch_direct(target: &str) -> Result<(), String> {
    match desktop::of_target(target) {
        Some(e) => start_entry(&e, None, &[], &[]),
        None if target.starts_with(APPS_FOLDER_PREFIX) || target.ends_with(".desktop") => Err("this app is no longer installed".into()),
        None if runs(target) => {
            launch_sound(target);
            let mut c = std::process::Command::new(target);
            c.current_dir(proc::home());
            proc::start(&mut c)
        }
        None => shell_open(target, None),
    }
}

/// A program file, asked for by its own path.
fn runs(target: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(target).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

pub fn new_window_flag(exe: &str) -> Option<&'static str> {
    let name = Path::new(exe).file_name()?.to_str()?.to_ascii_lowercase();
    let is = |l: &[&str]| l.iter().any(|b| name.starts_with(b));
    if is(&["chrom", "google-chrome", "msedge", "microsoft-edge", "brave", "opera", "vivaldi", "thorium"]) {
        Some("--new-window")
    } else if is(&["firefox", "librewolf", "waterfox", "floorp", "zen"]) {
        Some("-new-window")
    } else {
        None
    }
}

pub fn launch_new_window(target: &str) -> Result<(), String> {
    let Some(e) = desktop::of_target(target) else { return launch_direct(target) };
    // The app's own « New window » action, else its browser's switch, else simply once more.
    if let Some(a) = e.actions.iter().find(|a| a.0.to_lowercase().replace(['-', '_'], "").contains("newwindow")) {
        return start_entry(&e, Some(&a.0.clone()), &[], &[]);
    }
    let flag = desktop::program(&e.exec).and_then(|p| new_window_flag(&p));
    start_entry(&e, None, &[], flag.as_slice())
}

/// As the administrator: the desktop asks for the password.
pub fn launch_elevated(target: &str) -> Result<(), String> {
    let exe = target_exe(target).ok_or("this app has no program to start")?;
    let mut c = std::process::Command::new("pkexec");
    c.arg("env");
    // A window needs to know the user's screen.
    for v in ["WAYLAND_DISPLAY", "XDG_RUNTIME_DIR", "DISPLAY", "XAUTHORITY"] {
        if let Ok(x) = std::env::var(v) {
            c.arg(format!("{v}={x}"));
        }
    }
    proc::start(c.arg(exe))
}

/// Where a Chromium browser lists its profiles.
fn browser_user_data(exe: &str) -> Option<std::path::PathBuf> {
    let name = Path::new(exe).file_name()?.to_str()?.to_lowercase();
    let rel = [("google-chrome-beta", "google-chrome-beta"), ("google-chrome", "google-chrome"), ("chrome", "google-chrome"), ("chromium", "chromium"), ("brave", "BraveSoftware/Brave-Browser"), ("microsoft-edge", "microsoft-edge"), ("msedge", "microsoft-edge"), ("vivaldi", "vivaldi")];
    rel.iter().find(|(n, _)| name.starts_with(n)).map(|(_, d)| proc::config().join(d))
}

pub fn browser_profiles(target: &str) -> Vec<BrowserProfile> {
    let data = target_exe(target).and_then(|e| browser_user_data(&e));
    data.and_then(|d| std::fs::read_to_string(d.join("Local State")).ok()).map(|t| parse_profiles(&t)).unwrap_or_default()
}

pub fn launch_browser_profile(target: &str, profile: Option<String>) -> Result<(), String> {
    let e = desktop::of_target(target).ok_or("this app has no menu entry")?;
    let data = entry_exe(&e).and_then(|x| browser_user_data(&x)).ok_or("this app has no browser profiles")?;
    let dir = match profile {
        Some(dir) => browser_profiles(target).into_iter().find(|p| p.dir == dir).ok_or("this profile no longer exists")?.dir,
        None => next_profile_dir(&data),
    };
    start_entry(&e, None, &[], &[&format!("--profile-directory={dir}"), "--new-window"])
}

/// Files dropped on a dock icon: open them with that app.
pub fn open_files_with(target: &str, files: Vec<String>) -> Result<(), String> {
    match desktop::of_target(target) {
        Some(e) if ["%f", "%F", "%u", "%U"].iter().any(|c| e.exec.contains(c)) => start_entry(&e, None, &files, &[]),
        Some(e) => start_entry(&e, None, &[], &files.iter().map(String::as_str).collect::<Vec<_>>()),
        None => {
            launch_sound(target);
            proc::start(std::process::Command::new(target).args(files))
        }
    }
}

/// A task of an app's menu: `args` is the action's id.
pub fn launch_with(target: &str, file: &str, args: &str) -> Result<(), String> {
    let e = desktop::of_target(target).or_else(|| desktop::of_target(file)).ok_or("this app is no longer installed")?;
    start_entry(&e, Some(args).filter(|a| !a.is_empty()), &[], &[])
}

/// The media tile's « open the player ». A player that is not running is never started.
pub fn show_player(source: &str) -> Result<(), String> {
    use super::meter::{exe_key, same_app};
    let key = exe_key(source);
    if key.is_empty() {
        return Ok(());
    }
    let its = |w: &RawWindow| same_app(&key, &exe_key(&w.exe)) || same_app(&key, &w.app_id.to_lowercase()) || w.entry.as_ref().is_some_and(|e| same_app(&key, &e.id.to_lowercase()) || e.name.eq_ignore_ascii_case(&key));
    if let Some(w) = enumerate_windows().into_iter().find(its) {
        focus(w.hwnd);
        return Ok(());
    }
    // In the tray: the player shows its own window.
    super::media_smtc::raise(&key)
}

/// Quick folders, https links and the settings pages the shared code asks for by their Windows names.
pub fn open_target(target: &str) -> Result<(), String> {
    let folder = |kind: &str| shell_open(&proc::user_dir(kind).unwrap_or_else(proc::home).to_string_lossy(), None);
    match target {
        "downloads" => folder("DOWNLOAD"),
        "screenshots" => {
            let shots = proc::user_dir("PICTURES").unwrap_or_else(proc::home);
            let own = ["Screenshots", "Captures d’écran", "Captures d'écran"].iter().map(|n| shots.join(n)).find(|p| p.is_dir()).unwrap_or(shots);
            shell_open(&own.to_string_lossy(), None)
        }
        "recent" => shell_open("recentlyused:/files", None),
        "recycle-bin" => shell_open("trash:/", None),
        "documents" => folder("DOCUMENTS"),
        "pictures" => folder("PICTURES"),
        "desktop" => folder("DESKTOP"),
        "calendar-app" => ["org.kde.merkuro.calendar", "org.kde.korganizer", "org.gnome.Calendar"].iter().find_map(|i| desktop::by_id(i)).ok_or("no calendar app is installed".to_string()).and_then(|e| start_entry(&e, None, &[], &[])),
        t if t.starts_with("https://") || t.starts_with("http://") || t.starts_with("ms-settings:") => shell_open(t, None),
        _ => Err(format!("target '{target}' is not allowed")),
    }
}

/// The System Settings page that stands for a Windows one.
fn settings_page(uri: &str) -> &'static str {
    let pages = [
        ("network", "kcm_networkmanagement"),
        ("bluetooth", "kcm_bluetooth"),
        ("sound", "kcm_pulseaudio"),
        ("apps-volume", "kcm_pulseaudio"),
        ("display", "kcm_kscreen"),
        ("nightlight", "kcm_nightlight"),
        ("personalization-background", "kcm_wallpaper"),
        ("colors", "kcm_colors"),
        ("personalization", "kcm_lookandfeel"),
        ("taskbar", "kcm_lookandfeel"),
        ("notifications", "kcm_notifications"),
        ("privacy-microphone", "kcm_pulseaudio"),
        ("privacy", "kcm_app-permissions"),
        ("batterysaver", "kcm_powerdevilprofilesconfig"),
        ("power", "kcm_powerdevilprofilesconfig"),
        ("dateandtime", "kcm_clock"),
        ("region", "kcm_regionandlang"),
        ("keyboard", "kcm_keyboard"),
        ("startupapps", "kcm_autostart"),
        ("defaultapps", "kcm_componentchooser"),
        ("mouse", "kcm_mouse"),
        ("about", "kcm_about-distro"),
    ];
    pages.iter().find(|(k, _)| uri.contains(k)).map_or("", |p| p.1)
}

/// Opens a file, a folder or a link with the user's own app for it. `args`: for a program.
pub fn shell_open(target: &str, args: Option<&str>) -> Result<(), String> {
    use std::process::Command;
    let args = args.unwrap_or_default();
    // The shared code asks Explorer for its folders.
    if target.eq_ignore_ascii_case("explorer.exe") {
        let path = args.strip_prefix("/select,");
        let clean = path.unwrap_or(args).trim_matches('"');
        return if path.is_some() { super::recent::reveal(clean) } else { shell_open(clean, None) };
    }
    if target.starts_with("ms-settings:") {
        let page = settings_page(target);
        return proc::start(Command::new("systemsettings").args((!page.is_empty()).then_some(page)));
    }
    if !args.is_empty() {
        let program = target_exe(target).or_else(|| proc::which(target).map(|p| p.to_string_lossy().into_owned())).ok_or_else(|| format!("{target} was not found"))?;
        return proc::start(Command::new(program).args(desktop::words(args)));
    }
    if let Some(e) = desktop::of_target(target) {
        return start_entry(&e, None, &[], &[]);
    }
    if target.starts_with('/') && !Path::new(target).exists() {
        return Err(format!("{target} does not exist"));
    }
    proc::start(Command::new("xdg-open").arg(target))
}

/// The shared code's « ShellExecute »: `runas` is « as the administrator ».
pub fn shell_exec_sta(verb: &'static str, target: &'static str, args: Option<&'static str>, _show: SHOW_WINDOW_CMD) -> Result<(), String> {
    if verb == "runas" { launch_elevated(target) } else { shell_open(target, args) }
}

/// Show the desktop, or the windows again.
pub fn toggle_desktop() -> Result<(), String> {
    desk::ask(Op::ShowDesktop(!desk::desktop_shown()));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_updated_program_keeps_its_pin() {
        assert!(exe_matches("/opt/discord/Discord", "/opt/discord/Discord"));
        assert!(exe_matches("/home/a/app/x", "/home/a/app/1.2/x"));
        assert!(!exe_matches("/usr/bin/python3", "/usr/bin/x/python3"));
        assert!(!exe_matches("/opt/a/x", "/opt/b/x"));
    }

    #[test]
    fn a_click_restores_minimizes_or_focuses() {
        let (a, b) = (h(1), h(2));
        assert_eq!(activation_for_state(a, a, true), Activation::Restore);
        assert_eq!(activation_for_state(a, a, false), Activation::Minimize);
        assert_eq!(activation_for_state(a, b, false), Activation::Focus);
    }

    #[test]
    fn windows_settings_pages_have_a_kde_one() {
        assert_eq!(settings_page("ms-settings:network-wifi"), "kcm_networkmanagement");
        assert_eq!(settings_page("ms-settings:"), "");
    }
}
