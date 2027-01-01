//! Lucent's windows on Linux: what overlay.rs does with raw Win32, through the layer surfaces of `lucent-winit`.
//! A layer surface has no frame, is in no window list and takes the keyboard only when asked: there is no style to set.

use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering::Relaxed};
use std::time::Duration;

use lucent_win::desk;
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Gdi::{HMONITOR, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTONULL, MonitorFromPoint};
use winit::sys;
use winit::window::WindowLevel;

pub use crate::bar_rects::{bar_rect, clip_rect_to_monitor};

fn id(hwnd: HWND) -> isize {
    hwnd.0 as isize
}

/// Nothing takes the pointer until the bar says where.
pub fn prepare(hwnd: HWND, _exclude_from_capture: bool) {
    set_click_through(hwnd, true);
}

/// KWin leaves Lucent's windows out of the pictures Lucent asks for; it cannot leave them out of other programs' ones.
pub fn set_excluded(_: HWND, _exclude_from_capture: bool) {}

pub fn is_visible(hwnd: HWND) -> bool {
    sys::is_visible(id(hwnd))
}

pub fn show_no_activate(hwnd: HWND) {
    show_at_level(hwnd, true);
}

pub fn show_at_level(hwnd: HWND, topmost: bool) {
    sys::show(id(hwnd));
    set_topmost(hwnd, topmost);
}

/// « Not on top » is still over the apps' windows, but under a fullscreen one: Wayland has no place in between.
pub fn set_topmost(hwnd: HWND, topmost: bool) {
    sys::set_level(id(hwnd), if topmost { WindowLevel::AlwaysOnTop } else { WindowLevel::Normal });
}

/// Plasma's panels are under the bar already.
pub fn keep_above_taskbar(_: HWND, _: RECT) -> bool {
    false
}

/// « Show desktop » leaves these windows alone.
pub fn restore_if_minimized(_: HWND, _: RECT) -> bool {
    false
}

pub fn ignore_alt_f4(_: HWND) {}

/// Physical px.
pub fn place(hwnd: HWND, r: RECT) {
    sys::place(id(hwnd), r);
}

/// Only this part of the window (its own px) takes the pointer.
pub fn clip(hwnd: HWND, left: i32, top: i32, right: i32, bottom: i32) {
    sys::clip(id(hwnd), RECT { left, top, right, bottom });
}

/// The shapes that take the pointer, in the window's px: known beforehand, as Wayland does not say where the pointer is
/// while it is over nothing of ours.
pub fn set_shapes(hwnd: HWND, rects: Vec<RECT>) {
    sys::set_input(id(hwnd), Some(rects));
}

/// The whole window takes the pointer again.
pub fn all_shapes(hwnd: HWND) {
    sys::set_input(id(hwnd), None);
}

pub fn actual_rect(hwnd: HWND) -> Option<RECT> {
    desk::rect_of(id(hwnd))
}

/// (the monitor minus the desktop's panels, the whole monitor), physical px.
pub fn areas(monitor: HMONITOR) -> Option<(RECT, RECT)> {
    desk::monitor(monitor.0 as isize).map(|m| (m.work, m.rect))
}

/// A window corner saved on another PC: as it is while a screen holds it, else inside the nearest screen.
pub fn on_a_screen(pos: (i32, i32)) -> (i32, i32) {
    let p = POINT { x: pos.0, y: pos.1 };
    if !unsafe { MonitorFromPoint(p, MONITOR_DEFAULTTONULL) }.is_invalid() {
        return pos;
    }
    let Some((work, _)) = areas(unsafe { MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST) }) else { return pos };
    (pos.0.min(work.right - 400).max(work.left), pos.1.min(work.bottom - 300).max(work.top))
}

pub fn hide(hwnd: HWND) {
    sys::hide(id(hwnd));
}

/// Far away while the pointer is over nothing of ours.
pub fn cursor() -> Option<(i32, i32)> {
    Some(desk::cursor())
}

pub fn set_click_through(hwnd: HWND, on: bool) {
    if sys::is_click_through(id(hwnd)) != on {
        sys::set_click_through(id(hwnd), on);
    }
}

#[allow(dead_code)] // the pinned widgets' tests ask it on Windows
pub fn is_click_through(hwnd: HWND) -> bool {
    sys::is_click_through(id(hwnd))
}

pub fn set_focusable(hwnd: HWND, on: bool) {
    sys::set_focusable(id(hwnd), on);
}

pub fn take_foreground(hwnd: HWND) {
    sys::take_foreground(id(hwnd));
}

pub fn has_keyboard(hwnd: HWND) -> bool {
    sys::has_keyboard(id(hwnd))
}

pub fn set_clipboard_text(text: &str) {
    if let Err(e) = lucent_core::win32::clipboard::copy_text(text) {
        eprintln!("lucent-obsidian: clipboard: {e}");
    }
}

pub fn clipboard_text() -> Option<String> {
    lucent_core::win32::clipboard::read_text()
}

const PICTURES: &str = "*.gif *.png *.jpg *.jpeg *.webp";

pub fn pick_image(_owner: isize, title: &str) -> Result<Option<PathBuf>, String> {
    dialog(title, "--getopenfilename", home(), Some(&format!("GIF, PNG, JPG, WebP ({PICTURES})")))
}

/// An app's menu entry, or any program.
pub fn pick_program(_owner: isize, title: &str) -> Result<Option<PathBuf>, String> {
    dialog(title, "--getopenfilename", PathBuf::from("/usr/share/applications"), None)
}

/// Open dialog for importing a local executable, script, AppImage, or `.desktop` file.
pub fn pick_custom_app(_owner: isize, title: &str) -> Result<Option<PathBuf>, String> {
    dialog(title, "--getopenfilename", home(), None)
}

pub fn pick_folder(_owner: isize, title: &str) -> Result<Option<PathBuf>, String> {
    dialog(title, "--getexistingdirectory", home(), None)
}

pub fn pick_json(_owner: isize, title: &str) -> Result<Option<PathBuf>, String> {
    dialog(title, "--getopenfilename", home(), Some("JSON (*.json)"))
}

pub fn pick_save(_owner: isize, title: &str, name: &str) -> Result<Option<PathBuf>, String> {
    let dir = lucent_core::win32::proc::user_dir("DOWNLOAD").unwrap_or_else(home);
    let picked = dialog(title, "--getsavefilename", dir.join(name), Some("JSON (*.json)"))?;
    Ok(picked.map(|p| if p.extension().is_none() { p.with_extension("json") } else { p }))
}

fn home() -> PathBuf {
    lucent_core::win32::proc::home()
}

/// KDE's own file dialog. Blocks: call it on a thread of its own. None when cancelled.
fn dialog(title: &str, kind: &str, from: PathBuf, filter: Option<&str>) -> Result<Option<PathBuf>, String> {
    // It must open over Lucent's windows, which are over everything: they step down while it is open.
    let _down = StepDown::new();
    let out = std::process::Command::new("kdialog")
        .args(["--title", title, kind])
        .arg(from)
        .args(filter)
        .stderr(std::process::Stdio::null())
        .output()
        .map_err(|e| if e.kind() == std::io::ErrorKind::NotFound { "kdialog is not installed".to_string() } else { e.to_string() })?;
    let path = String::from_utf8_lossy(&out.stdout).trim_end_matches('\n').to_string();
    Ok((out.status.success() && !path.is_empty()).then(|| PathBuf::from(path)))
}

struct StepDown;

/// Dialogs open now.
static DIALOGS: AtomicIsize = AtomicIsize::new(0);

impl StepDown {
    fn new() -> StepDown {
        if DIALOGS.fetch_add(1, Relaxed) == 0 {
            sys::set_all_below(true);
        }
        StepDown
    }
}

impl Drop for StepDown {
    fn drop(&mut self) {
        if DIALOGS.fetch_sub(1, Relaxed) == 1 {
            sys::set_all_below(false);
        }
    }
}

static NOTCH: AtomicIsize = AtomicIsize::new(0);
static NOTCH_OVER: AtomicBool = AtomicBool::new(false);

/// The compositor keeps the stack by itself: nothing has to be raised again.
pub fn keep_on_top(_: HWND, _: bool) {}

pub fn mark_notch(hwnd: HWND, on: bool) {
    if on {
        NOTCH.store(id(hwnd), Relaxed);
    } else {
        let _ = NOTCH.compare_exchange(id(hwnd), 0, Relaxed, Relaxed);
    }
}

pub fn notch_over_game() -> bool {
    NOTCH_OVER.load(Relaxed)
}

pub fn notch_touched() {}

/// The window of ours under the mouse, 0 = none.
pub fn under_cursor() -> isize {
    desk::under_cursor()
}

/// Lucent's windows that float over apps.
const FLOAT_CLASSES: &[&str] = &["LucentObsidianIsland", "LucentObsidianPinned", "LucentObsidianToast"];

/// While a game or a fullscreen app is in front, the floating windows on its screen go under it. The notch goes over a
/// game once it has settled, as on Windows.
pub fn start_float_keeper() {
    let _ = std::thread::Builder::new().name("lucent-float-top".into()).spawn(|| {
        let (wake, woken) = std::sync::mpsc::channel();
        let wake = parking_lot::Mutex::new(wake);
        desk::on_change(move |_| {
            let _ = wake.lock().send(());
        });
        let mut since: Option<std::time::Instant> = None;
        loop {
            let _ = woken.recv_timeout(Duration::from_secs(1));
            while woken.try_recv().is_ok() {}
            let game = game_screen();
            let over = game.is_some_and(|g| g.1) && since.get_or_insert_with(std::time::Instant::now).elapsed() >= Duration::from_secs(5);
            if !game.is_some_and(|g| g.1) {
                since = None;
            }
            NOTCH_OVER.store(over, Relaxed);
            match game {
                Some((screen, _)) => bury_floats(screen, over),
                None => restore(),
            }
        }
    });
}

/// The screen of the game or fullscreen app in front (the rule the docks hide by), if any; true = a game.
pub fn game_screen() -> Option<(RECT, bool)> {
    use lucent_core::win32::dock::{foreground_info, should_hide_for};
    let f = foreground_info(HWND(desk::foreground() as *mut _))?;
    (!f.own_process && f.class != "Progman" && (f.game || should_hide_for(Some(&f), f.monitor, false))).then_some((f.monitor, f.game))
}

/// Lucent can show something: no game or fullscreen app is in front, or the notch is over it or on another screen.
pub fn can_show() -> bool {
    let Some((screen, _)) = game_screen() else { return true };
    let notch = HWND(NOTCH.load(Relaxed) as *mut _);
    is_visible(notch) && (notch_over_game() || !on_screen(notch, screen))
}

/// Floating windows under a game, on top again once it leaves the front.
static BURIED: Mutex<Vec<isize>> = Mutex::new(Vec::new());

fn bury_floats(screen: RECT, keep_notch: bool) {
    let notch = NOTCH.load(Relaxed);
    let Ok(mut buried) = BURIED.lock() else { return };
    for (h, own) in desk::owns() {
        let hwnd = HWND(h as *mut _);
        if !own.visible || !FLOAT_CLASSES.contains(&own.class.as_str()) || !on_screen(hwnd, screen) {
            continue;
        }
        let was = buried.contains(&h);
        if keep_notch && h == notch {
            if was {
                buried.retain(|&b| b != h);
                set_topmost(hwnd, true);
            }
        } else if !was {
            set_topmost(hwnd, false);
            buried.push(h);
        }
    }
}

/// A floating card shown while a game or fullscreen app is in front on its screen: shown under it.
pub fn show_float(hwnd: HWND) {
    let under = game_screen().is_some_and(|(m, _)| on_screen(hwnd, m));
    set_topmost(hwnd, !under);
    sys::show(id(hwnd));
    if let (true, Ok(mut b)) = (under, BURIED.lock()) {
        if !b.contains(&id(hwnd)) {
            b.push(id(hwnd));
        }
    }
}

/// The window's centre lies on `screen`.
fn on_screen(hwnd: HWND, screen: RECT) -> bool {
    let Some(r) = desk::rect_of(id(hwnd)) else { return false };
    let (cx, cy) = ((r.left + r.right) / 2, (r.top + r.bottom) / 2);
    cx >= screen.left && cx < screen.right && cy >= screen.top && cy < screen.bottom
}

fn restore() {
    let buried = BURIED.lock().map(|mut b| std::mem::take(&mut *b)).unwrap_or_default();
    for h in buried {
        set_topmost(HWND(h as *mut _), true);
    }
}

/// Desktop widgets: under every app, over the wallpaper.
pub fn keep_on_desktop(hwnd: HWND, on: bool) {
    if on {
        sys::set_level(id(hwnd), WindowLevel::AlwaysOnBottom);
    }
}

/// The window follows the pointer until the button comes up; the app in front keeps the keyboard.
pub fn drag_keeping_clip(window: &winit::window::Window) {
    let _ = window.drag_window();
}
