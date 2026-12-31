//! Lucent Stage: the playing track over a whole screen, or behind the desktop's icons while music plays. Its official video behind, the words as they are sung,
//! the clock, what was played before and the controls. The sound stays the player's own; the video is silent and follows it.
//!
//! The one part of Lucent that uses WebView2 (Windows' browser engine): YouTube plays nowhere else. It lives on its own
//! thread, started when the player opens and gone when it closes: the docks never wait for it and pay nothing for it.
//! On Linux the same page is in Qt's browser (`linux/stage/page.rs`).

use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use lucent_core::host::HostRef;
use lucent_core::i18n::{Lang, bi, ui};
use lucent_core::providers::{clip, lyrics, mood, queue};
use lucent_core::win32::apps_enum;
use lucent_core::win32::audio::{self, AppAudio};
use lucent_core::win32::media_smtc::{self, MediaCommand, MediaState};
use lucent_core::win32::meter;
use serde_json::{Value, json};
#[cfg(windows)]
use webview2_com::Microsoft::Web::WebView2::Win32::*;
#[cfg(windows)]
use webview2_com::{
    CoreWebView2EnvironmentOptions, CreateCoreWebView2ControllerCompletedHandler, CreateCoreWebView2EnvironmentCompletedHandler, NavigationStartingEventHandler,
    NewWindowRequestedEventHandler, ProcessFailedEventHandler, WebMessageReceivedEventHandler, take_pwstr,
};
#[cfg(windows)]
use windows::Win32::Foundation::{LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Foundation::HWND;
#[cfg(windows)]
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MapWindowPoints, MonitorFromPoint};
#[cfg(windows)]
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
#[cfg(windows)]
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
#[cfg(windows)]
use windows::Win32::System::Power::{ES_DISPLAY_REQUIRED, SetThreadExecutionState};
#[cfg(windows)]
use windows::Win32::UI::WindowsAndMessaging::*;
#[cfg(not(windows))]
use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
#[cfg(windows)]
use windows::core::{HSTRING, Interface, PCWSTR, w};

use crate::widgets::act::{lyrics_key, report, track_lyrics};

#[cfg(not(windows))]
#[path = "linux/stage/page.rs"]
mod page;
mod playlist;

const PAGE: &str = include_str!("stage/index.html");
/// The page's own origin: a name that exists nowhere, served from a folder (YouTube refuses pages without an origin).
const HOST: &str = "stage.lucent.example";
/// The level of the music reaches the page this often (ms); the rest every `SLOW`th time.
const TICK: u32 = 33;
const SLOW: u32 = 6;
/// The timer that ends a page which does not answer when asked to leave (ms, longer than its way out).
#[cfg(windows)]
const LEAVE: usize = 2;
const LEAVE_MS: u32 = 900;
/// Songs kept in the list.
const HISTORY: usize = 20;
const HISTORY_KEY: &str = "music_history";

/// The window's class (`w!` in `window` says the same).
pub const CLASS: &str = "LucentObsidianStage";

/// The open player's window; -1 while it starts, 0 = closed.
static OPEN: AtomicIsize = AtomicIsize::new(0);
/// The same for the one behind the icons.
static WALL: AtomicIsize = AtomicIsize::new(0);
/// The wallpaper outlives a pause this long: the gap between two songs is no end.
const QUIET: Duration = Duration::from_secs(8);

#[cfg(not(windows))]
pub use page::covers;

/// The open player (not the wallpaper) covers `monitor`: the bar, the notch and what floats there leave it the screen.
#[cfg(windows)]
pub fn covers(monitor: RECT) -> bool {
    let (open, mut r) = (HWND(OPEN.load(Ordering::SeqCst).max(0) as *mut _), RECT::default());
    !open.is_invalid()
        && unsafe { IsWindowVisible(open).as_bool() && GetWindowRect(open, &mut r).is_ok() }
        && r.left <= monitor.left && r.top <= monitor.top && r.right >= monitor.right && r.bottom >= monitor.bottom
}

/// Open the player on the screen the pointer is on (on Linux: on every screen), or close it.
pub fn toggle(host: &HostRef, rt: &tokio::runtime::Handle) {
    let open = OPEN.load(Ordering::SeqCst);
    if open > 0 {
        #[cfg(windows)]
        let _ = unsafe { PostMessageW(Some(HWND(open as *mut _)), WM_CLOSE, WPARAM(0), LPARAM(0)) };
        #[cfg(not(windows))]
        page::ask_close(false);
        return;
    }
    media_smtc::music_first();
    start(host, rt, false);
}

/// A song plays (a video or a page without an artist is none).
fn song(m: &MediaState) -> bool {
    m.status == "Playing" && !m.title.is_empty() && !m.artist.is_empty()
}

/// « Lucent Stage en fond d'écran »: put it behind the icons when a song starts. It goes by itself (`Stage::settle`).
pub fn follow(host: &HostRef, rt: &tokio::runtime::Handle) {
    if host.settings().stage_wallpaper && song(&media_smtc::latest()) && !lucent_core::win32::power::battery_saver() {
        start(host, rt, true);
    }
}

fn start(host: &HostRef, rt: &tokio::runtime::Handle, wall: bool) {
    let slot = if wall { &WALL } else { &OPEN };
    if slot.compare_exchange(0, -1, Ordering::SeqCst, Ordering::SeqCst).is_err() {
        return;
    }
    let (host, rt) = (host.clone(), rt.clone());
    let started = std::thread::Builder::new().name("lucent-stage".into()).spawn(move || {
        let lang = Lang::parse(&host.settings().language);
        IS_WALL.set(wall);
        #[cfg(not(windows))]
        let r = run(host.clone(), rt.clone(), lang);
        #[cfg(windows)]
        let r = unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let r = run(host.clone(), rt.clone(), lang);
            STAGE.with(|s| s.borrow_mut().take());
            CoUninitialize();
            r
        };
        slot.store(0, Ordering::SeqCst);
        // Tried again at every song: said once.
        static SAID: AtomicBool = AtomicBool::new(false);
        match r {
            // A song that started while it left.
            Ok(()) if wall && IS_WALL.get() => follow(&host, &rt),
            Err(_) if wall && SAID.swap(true, Ordering::SeqCst) => {}
            r => report("Lucent Stage", r),
        }
    });
    if started.is_err() {
        slot.store(0, Ordering::SeqCst);
    }
}

/// What the page is told from other threads, for the track `.0`.
type News = (String, Value);

struct Stage {
    host: HostRef,
    rt: tokio::runtime::Handle,
    #[cfg(windows)]
    controller: ICoreWebView2Controller,
    #[cfg(windows)]
    view: ICoreWebView2,
    #[cfg(not(windows))]
    page: page::Page,
    news: (Sender<News>, Receiver<News>),
    ticks: u32,
    /// What the page has.
    shown: Option<MediaState>,
    history: Option<String>,
    /// The track whose words and video were asked, and since when a new one holds still.
    asked: String,
    waiting: (String, Instant),
    /// The track whose queue was asked, and when: players write it down a little late.
    queued: (String, Instant),
    #[cfg(windows)]
    hwnd: HWND,
    /// The wallpaper: windows hide it, and since when no song plays.
    covered: bool,
    quiet: Option<Instant>,
}

thread_local! {
    /// This thread's player is the wallpaper.
    static IS_WALL: Cell<bool> = const { Cell::new(false) };
    static STAGE: RefCell<Option<Stage>> = const { RefCell::new(None) };
}

#[cfg(windows)]
fn text(e: impl std::fmt::Display) -> String {
    e.to_string()
}

/// The same player in a program of its own (`page`): what it says and the time that passes come to this loop.
#[cfg(not(windows))]
fn run(host: HostRef, rt: tokio::runtime::Handle, lang: Lang) -> Result<(), String> {
    use std::sync::mpsc::RecvTimeoutError;
    let (wall, slot) = (IS_WALL.get(), if IS_WALL.get() { &WALL } else { &OPEN });
    let (tx, rx) = channel();
    let page = page::Page::open(PAGE, &format!("https://{HOST}"), lang.code(), wall, tx)?;
    let now = Instant::now();
    STAGE.with(|s| {
        *s.borrow_mut() = Some(Stage {
            host,
            rt,
            page,
            news: channel(),
            ticks: 0,
            shown: None,
            history: None,
            asked: String::new(),
            waiting: (String::new(), now),
            queued: (String::new(), now),
            covered: false,
            quiet: None,
        })
    });
    let (mut ready, mut leaves, mut next) = (false, None::<Instant>, now);
    // Looks left to put a window on every screen, and when the next one is.
    let mut spread = (0, now);
    let ended = loop {
        let wait = next.saturating_duration_since(Instant::now());
        match rx.recv_timeout(wait) {
            // It has faded out.
            Ok(page::Heard::Said(s)) if s == "close" => break Ok(()),
            Ok(page::Heard::Said(s)) if s == "ready" => {
                ready = true;
                spread = (if wall { 0 } else { 40 }, now);
                STAGE.with(|s| {
                    if let Some(s) = s.borrow_mut().as_mut() {
                        s.page.show();
                        // Said again when a screen joins: its page knows nothing yet.
                        (s.shown, s.history, s.covered) = (None, None, false);
                        s.asked.clear();
                    }
                });
                if wall {
                    slot.store(1, Ordering::SeqCst);
                }
            }
            Ok(page::Heard::Said(s)) => command(HWND(slot.load(Ordering::SeqCst) as *mut _), &s),
            Ok(page::Heard::Close) => {
                STAGE.with(|s| if let Some(s) = s.borrow().as_ref() { s.tell(&json!({ "close": true })) });
                leaves.get_or_insert(Instant::now() + Duration::from_millis(LEAVE_MS.into()));
            }
            Ok(page::Heard::Gone) if ready => break Ok(()),
            Ok(page::Heard::Gone) => break Err("qml6 (qt6-webengine) ?".into()),
            Err(RecvTimeoutError::Disconnected) => break Ok(()),
            Err(RecvTimeoutError::Timeout) => {
                next = Instant::now() + Duration::from_millis(TICK.into());
                if leaves.is_some_and(|t| Instant::now() >= t) {
                    break Ok(());
                }
                if !ready && now.elapsed() > Duration::from_secs(30) {
                    break Err("QtWebEngine ?".into());
                }
                if ready {
                    STAGE.with(|s| {
                        if let Some(s) = s.borrow_mut().as_mut() {
                            if let Some(w) = s.page.window().filter(|_| !wall) {
                                slot.store(w, Ordering::SeqCst);
                            }
                            if spread.0 > 0 && Instant::now() >= spread.1 {
                                spread = (if s.page.spread() { 0 } else { spread.0 - 1 }, Instant::now() + Duration::from_millis(250));
                            }
                            s.tick();
                        }
                    });
                }
            }
        }
    };
    // Its window goes before another one may open.
    let stage = STAGE.with(|s| s.borrow_mut().take());
    drop(stage);
    ended
}

#[cfg(windows)]
unsafe fn run(host: HostRef, rt: tokio::runtime::Handle, lang: Lang) -> Result<(), String> {
    unsafe {
        let mut version = windows::core::PWSTR::null();
        let there = GetAvailableCoreWebView2BrowserVersionString(PCWSTR::null(), &mut version);
        if there.is_err() || take_pwstr(version).is_empty() {
            return Err("Microsoft Edge WebView2 is not installed: https://go.microsoft.com/fwlink/p/?LinkId=2124703".into());
        }
        let dir = lucent_core::storage::db::data_dir().join("stage");
        std::fs::create_dir_all(dir.join("page")).map_err(text)?;
        std::fs::write(dir.join("page").join("index.html"), PAGE).map_err(text)?;

        let hwnd = window()?;
        let _close = Close(hwnd);
        let options = CoreWebView2EnvironmentOptions::default();
        // The video must not show up as a player of its own in Windows' media controls, which Lucent follows.
        options.set_additional_browser_arguments("--autoplay-policy=no-user-gesture-required --disable-features=HardwareMediaKeyHandling,MediaSessionService,msWebOOUI,msPdfOOUI".into());
        let options: ICoreWebView2EnvironmentOptions = options.into();
        let (tx, rx) = channel();
        let folder = HSTRING::from(dir.join("web").as_os_str());
        CreateCoreWebView2EnvironmentCompletedHandler::wait_for_async_operation(
            Box::new(move |done| CreateCoreWebView2EnvironmentWithOptions(PCWSTR::null(), &folder, &options, &done).map_err(webview2_com::Error::WindowsError)),
            Box::new(move |code, env| {
                code?;
                let _ = tx.send(env);
                Ok(())
            }),
        )
        .map_err(|e| format!("{e:?}"))?;
        let env = rx.try_recv().ok().flatten().ok_or("WebView2 did not start")?;
        let (tx, rx) = channel();
        CreateCoreWebView2ControllerCompletedHandler::wait_for_async_operation(
            Box::new(move |done| env.CreateCoreWebView2Controller(hwnd, &done).map_err(webview2_com::Error::WindowsError)),
            Box::new(move |code, c| {
                code?;
                let _ = tx.send(c);
                Ok(())
            }),
        )
        .map_err(|e| format!("{e:?}"))?;
        let controller = rx.try_recv().ok().flatten().ok_or("WebView2 did not start")?;
        let view = setup(&controller, hwnd).map_err(text)?;
        STAGE.with(|s| {
            *s.borrow_mut() = Some(Stage {
                host,
                rt,
                controller,
                view: view.clone(),
                news: channel(),
                ticks: 0,
                shown: None,
                history: None,
                asked: String::new(),
                waiting: (String::new(), Instant::now()),
                queued: (String::new(), Instant::now()),
                hwnd,
                covered: false,
                quiet: None,
            })
        });
        view.Navigate(&HSTRING::from(format!("https://{HOST}/index.html?lang={}", lang.code()))).map_err(text)?;
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        Ok(())
    }
}

/// The window goes with the player, however it ends.
#[cfg(windows)]
struct Close(HWND);

#[cfg(windows)]
impl Drop for Close {
    fn drop(&mut self) {
        unsafe {
            if IsWindow(Some(self.0)).as_bool() {
                let _ = DestroyWindow(self.0);
            }
        }
    }
}

/// `live_stage` may play in a corner and leave the keyboard alone: `LUCENT_STAGE_AT` = left, top, right, bottom.
#[cfg(windows)]
fn corner() -> Option<RECT> {
    if !cfg!(test) {
        return None;
    }
    let at: Vec<i32> = std::env::var("LUCENT_STAGE_AT").ok()?.split(',').filter_map(|n| n.trim().parse().ok()).collect();
    let [left, top, right, bottom] = at[..] else { return None };
    Some(RECT { left, top, right, bottom })
}

/// A clear window over the whole screen the pointer is on, shown once the page is ready: the page draws all of it, and the
/// desktop shows around the scene as it comes and goes. Not topmost: another app comes over it, and the bar with it (`covers`).
#[cfg(windows)]
unsafe fn window() -> Result<HWND, String> {
    unsafe {
        let module = GetModuleHandleW(None).map_err(text)?;
        let class = WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: module.into(),
            lpszClassName: w!("LucentObsidianStage"),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hIcon: LoadIconW(Some(module.into()), PCWSTR(1 as _)).unwrap_or_default(),
            ..Default::default()
        };
        // Already there from the last time: the same class.
        RegisterClassW(&class);
        let mut at = POINT::default();
        // The wallpaper: the main screen, which holds the point (0, 0).
        if !IS_WALL.get() {
            let _ = GetCursorPos(&mut at);
        }
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(MonitorFromPoint(at, MONITOR_DEFAULTTOPRIMARY), &mut info).as_bool() {
            return Err("no screen".into());
        }
        let r = corner().unwrap_or(info.rcMonitor);
        let ex = if IS_WALL.get() { WS_EX_NOREDIRECTIONBITMAP | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT } else { WS_EX_NOREDIRECTIONBITMAP };
        CreateWindowExW(ex, w!("LucentObsidianStage"), w!("Lucent Obsidian"), WS_POPUP | WS_CLIPCHILDREN, r.left, r.top, r.right - r.left, r.bottom - r.top, None, None, Some(module.into()), None).map_err(text)
    }
}

/// Put the window behind the desktop's icons, over the wallpaper. Windows 11 24H2 keeps both inside Progman; before, the
/// icons' window and a WorkerW behind it are apart (Progman makes them on 0x052C). None: Explorer is not there.
#[cfg(windows)]
unsafe fn behind_icons(hwnd: HWND) -> Option<()> {
    unsafe {
        let progman = FindWindowW(w!("Progman"), None).ok()?;
        SendMessageTimeoutW(progman, 0x052C, WPARAM(0xD), LPARAM(1), SMTO_ABORTIFHUNG, 1000, None);
        let icons = |of: HWND| FindWindowExW(Some(of), None, w!("SHELLDLL_DefView"), None).ok();
        let one = GetWindowLongPtrW(progman, GWL_EXSTYLE) as u32 & WS_EX_NOREDIRECTIONBITMAP.0 != 0;
        let (parent, after) = if one {
            (progman, icons(progman)?)
        } else {
            let mut host = None;
            loop {
                host = Some(FindWindowExW(None, host, w!("WorkerW"), None).ok()?);
                if host.and_then(icons).is_some() {
                    break;
                }
            }
            (FindWindowExW(None, host, w!("WorkerW"), None).ok()?, HWND_TOP)
        };
        SetWindowLongPtrW(hwnd, GWL_STYLE, (WS_CHILD | WS_CLIPCHILDREN | WS_CLIPSIBLINGS).0 as isize);
        SetParent(hwnd, Some(parent)).ok()?;
        fit(hwnd);
        SetWindowPos(hwnd, Some(after), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED).ok()
    }
}

#[cfg(windows)]
fn main_screen() -> Option<RECT> {
    let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    unsafe { GetMonitorInfoW(MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY), &mut info) }.as_bool().then_some(info.rcMonitor)
}

/// Windows hide the wallpaper, on every screen it is on.
#[cfg(windows)]
fn hidden() -> bool {
    main_screen().is_some_and(crate::watch::desktop_covered)
}

#[cfg(not(windows))]
fn hidden() -> bool {
    lucent_win::desk::monitors().iter().all(|m| crate::watch::desktop_covered(m.rect))
}

/// The wallpaper covers the main screen, whatever became of the screens (a child window is not told).
#[cfg(windows)]
fn fit(hwnd: HWND) {
    let (Some(want), mut is) = (corner().or_else(main_screen), RECT::default()) else { return };
    unsafe {
        if GetWindowRect(hwnd, &mut is).is_ok() && is != want {
            let mut at = [POINT { x: want.left, y: want.top }];
            MapWindowPoints(None, GetParent(hwnd).ok(), &mut at);
            let _ = SetWindowPos(hwnd, None, at[0].x, at[0].y, want.right - want.left, want.bottom - want.top, SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }
}

#[cfg(windows)]
unsafe fn setup(controller: &ICoreWebView2Controller, hwnd: HWND) -> windows::core::Result<ICoreWebView2> {
    unsafe {
        let mut r = RECT::default();
        GetClientRect(hwnd, &mut r)?;
        controller.SetBounds(r)?;
        if let Ok(c) = controller.cast::<ICoreWebView2Controller2>() {
            c.SetDefaultBackgroundColor(COREWEBVIEW2_COLOR { A: 0, R: 0, G: 0, B: 0 })?;
        }
        let view = controller.CoreWebView2()?;
        let s = view.Settings()?;
        s.SetAreDefaultContextMenusEnabled(false)?;
        s.SetAreDevToolsEnabled(cfg!(debug_assertions))?;
        s.SetIsStatusBarEnabled(false)?;
        s.SetIsZoomControlEnabled(false)?;
        s.SetAreHostObjectsAllowed(false)?;
        view.cast::<ICoreWebView2_8>()?.SetIsMuted(true)?;
        let page = HSTRING::from(lucent_core::storage::db::data_dir().join("stage").join("page").as_os_str());
        view.cast::<ICoreWebView2_3>()?.SetVirtualHostNameToFolderMapping(&HSTRING::from(HOST), &page, COREWEBVIEW2_HOST_RESOURCE_ACCESS_KIND_DENY_CORS)?;
        let mut token = 0;
        let own = format!("https://{HOST}/");
        // The page stays the page: no link leads this window elsewhere or opens another.
        let home = own.clone();
        view.add_NavigationStarting(
            &NavigationStartingEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else { return Ok(()) };
                let mut uri = windows::core::PWSTR::null();
                args.Uri(&mut uri)?;
                args.SetCancel(!take_pwstr(uri).starts_with(&home))
            })),
            &mut token,
        )?;
        view.add_NewWindowRequested(&NewWindowRequestedEventHandler::create(Box::new(|_, args| args.map_or(Ok(()), |a| a.SetHandled(true)))), &mut token)?;
        let window = hwnd.0 as isize;
        view.add_ProcessFailed(
            &ProcessFailedEventHandler::create(Box::new(move |_, args| {
                let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
                if let Some(a) = args {
                    a.ProcessFailedKind(&mut kind)?;
                }
                // A helper process comes back by itself; without the browser or the page there is nothing left to show.
                if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED || kind == COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED {
                    let _ = PostMessageW(Some(HWND(window as *mut _)), WM_CLOSE, WPARAM(0), LPARAM(0));
                }
                Ok(())
            })),
            &mut token,
        )?;
        view.add_WebMessageReceived(
            &WebMessageReceivedEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else { return Ok(()) };
                let (mut from, mut said) = (windows::core::PWSTR::null(), windows::core::PWSTR::null());
                args.Source(&mut from)?;
                if take_pwstr(from).starts_with(&own) && args.TryGetWebMessageAsString(&mut said).is_ok() {
                    command(HWND(window as *mut _), &take_pwstr(said));
                }
                Ok(())
            })),
            &mut token,
        )?;
        Ok(view)
    }
}

/// A button of the page.
fn command(hwnd: HWND, said: &str) {
    let (what, arg) = said.split_once(' ').unwrap_or((said, ""));
    let act: Box<dyn FnOnce() -> Result<(), String> + Send> = match what {
        #[cfg(windows)]
        "ready" => {
            unsafe {
                if IS_WALL.get() {
                    if behind_icons(hwnd).is_none() {
                        IS_WALL.set(false); // not again before the next song
                        let _ = DestroyWindow(hwnd);
                        return;
                    }
                    let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                    seen();
                    SetTimer(Some(hwnd), 1, TICK, None);
                    return;
                }
                let _ = ShowWindow(hwnd, if corner().is_some() { SW_SHOWNOACTIVATE } else { SW_SHOW });
                // Windows may refuse the foreground (the user typed elsewhere since the click): over the other windows anyway.
                for after in [HWND_TOPMOST, HWND_NOTOPMOST] {
                    let _ = SetWindowPos(hwnd, Some(after), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                }
                if corner().is_none() {
                    let _ = SetForegroundWindow(hwnd);
                }
                seen();
                focus();
                SetTimer(Some(hwnd), 1, TICK, None);
            }
            return;
        }
        // It has faded out.
        #[cfg(windows)]
        "close" => {
            let _ = unsafe { PostMessageW(Some(hwnd), WM_TIMER, WPARAM(LEAVE), LPARAM(0)) };
            return;
        }
        // Another picture on the desktop: the glass that holds a still of it takes a new one.
        "scene" => return lucent_core::graphics::dxgi_capture::retake_snapshot_soon(),
        "toggle" => Box::new(|| media_smtc::send(MediaCommand::TogglePlayPause)),
        "next" => Box::new(|| media_smtc::send(MediaCommand::Next)),
        "previous" => Box::new(|| media_smtc::send(MediaCommand::Previous)),
        "like" => Box::new(|| {
            let m = media_smtc::latest();
            match queue::like_shortcut(&m).filter(|_| m.liked.is_none()) {
                Some(keys) => lucent_core::win32::desktops::press(&keys),
                None => crate::widgets::act::like(),
            }
        }),
        "name" | "never" | "again" => {
            let host = STAGE.with(|s| {
                let mut s = s.try_borrow_mut().ok()?;
                let s = s.as_mut()?;
                s.queued.0.clear(); // shown anew at the next look
                Some(s.host.clone())
            });
            let Some(host) = host else { return };
            // Here and now: the look comes after it.
            let kept = playlist::change(&host, what, arg);
            let next = what == "never";
            Box::new(move || {
                kept?;
                if next { media_smtc::send(MediaCommand::Next) } else { Ok(()) }
            })
        }
        "shuffle" => Box::new(|| media_smtc::switch(true)),
        "repeat" => Box::new(|| media_smtc::switch(false)),
        "skip" => {
            let Some((by, title)) = arg.split_once(' ') else { return };
            let (by, title) = (by.parse().unwrap_or(0), title.to_string());
            Box::new(move || skip(by, &title))
        }
        "play" => {
            let Ok(song) = serde_json::from_str::<Value>(arg) else { return };
            let Some(rt) = STAGE.with(|s| s.try_borrow().ok()?.as_ref().map(|s| s.rt.clone())) else { return };
            let window = hwnd.0 as isize;
            Box::new(move || play(&rt, window, song["title"].as_str().unwrap_or_default(), song["artist"].as_str().unwrap_or_default()))
        }
        "volume" => match arg.parse() {
            Ok(v) => Box::new(move || turn(v)),
            Err(_) => return,
        },
        "seek" => match arg.parse::<i64>() {
            Ok(ms) => Box::new(move || media_smtc::seek(ms)),
            Err(_) => return,
        },
        _ => return,
    };
    let _ = std::thread::Builder::new().name("lucent-stage-act".into()).spawn(move || report("media", act()));
}

/// The player `source` in Windows' mixer.
fn in_mixer<'a>(apps: &'a [AppAudio], source: &str) -> Option<&'a AppAudio> {
    let key = meter::exe_key(source);
    apps.iter().find(|a| !a.is_system && meter::same_app(&key, &meter::exe_key(&a.exe)))
}

/// The playing app's own volume. A slider asks many times, each on its thread: the last one asked wins.
fn turn(volume: u32) -> Result<(), String> {
    static WANTED: AtomicU32 = AtomicU32::new(0);
    static ONE: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
    WANTED.store(volume, Ordering::SeqCst);
    let _one = ONE.lock();
    let apps = audio::sessions()?;
    let Some(app) = in_mixer(&apps, &media_smtc::latest().source_app) else { return Ok(()) };
    if app.muted {
        audio::set_app_mute(app.pid, false)?;
    }
    audio::set_app_volume(app.pid, WANTED.load(Ordering::SeqCst)).map(drop)
}

/// Start a song played before, whatever plays now. Kernl comes to the front with it: the player `window` goes back over it.
fn play(rt: &tokio::runtime::Handle, window: isize, title: &str, artist: &str) -> Result<(), String> {
    let link = rt.block_on(queue::link(title, artist)).ok_or_else(|| format!("« {title} » ?"))?;
    let now = media_smtc::latest();
    if now.status == "Playing" && !queue::by_kernl(&now) {
        media_smtc::send(MediaCommand::Pause)?;
    }
    apps_enum::shell_open(&link, None)?;
    // Closed, it takes about ten seconds to open.
    let (until, mut there) = (Instant::now() + Duration::from_secs(20), None::<Instant>);
    while Instant::now() < until && there.is_none_or(|t| t.elapsed() < Duration::from_secs(1)) {
        std::thread::sleep(Duration::from_millis(80));
        let hwnd = HWND(window as *mut _);
        #[cfg(windows)]
        let there_still = unsafe { IsWindow(Some(hwnd)) }.as_bool();
        #[cfg(not(windows))]
        let there_still = true;
        if OPEN.load(Ordering::SeqCst) != window || !there_still {
            return Ok(()); // closed meanwhile
        }
        let front = apps_enum::process_image_path(apps_enum::window_pid(unsafe { GetForegroundWindow() })).unwrap_or_default();
        if front.to_ascii_lowercase().ends_with(r"\kernl.exe") {
            lucent_core::win32::win_key::take_foreground(hwnd);
        }
        let m = media_smtc::latest();
        if there.is_none() && m.title == title && m.status == "Playing" {
            there = Some(Instant::now());
        }
    }
    if there.is_some() { Ok(()) } else { Err(format!("« {title} » ?")) }
}

/// Go to a song of the list, `by` songs further (or back): Windows can only ask a player for the next or the previous one.
fn skip(by: i32, title: &str) -> Result<(), String> {
    static BUSY: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
    let Some(_busy) = BUSY.try_lock() else { return Ok(()) };
    let command = if by < 0 { MediaCommand::Previous } else { MediaCommand::Next };
    let there = || media_smtc::latest().title == title;
    for _ in 0..by.unsigned_abs().min(40) {
        if there() {
            break;
        }
        let from = media_smtc::latest().title;
        // « Previous » first goes back to the start of the song: asked twice then.
        let moved = (0..if by < 0 { 2 } else { 1 }).any(|_| {
            let until = Instant::now() + Duration::from_millis(2500);
            media_smtc::send(command).is_ok() && {
                while media_smtc::latest().title == from && Instant::now() < until {
                    std::thread::sleep(Duration::from_millis(40));
                }
                media_smtc::latest().title != from
            }
        });
        if !moved {
            break;
        }
    }
    if there() { Ok(()) } else { Err(format!("« {title} » ?")) }
}

/// Made in a hidden window, the page thinks nobody sees it and draws nothing until told otherwise.
#[cfg(windows)]
fn seen() {
    STAGE.with(|s| {
        if let Ok(Some(s)) = s.try_borrow().as_deref() {
            let _ = unsafe { s.controller.SetIsVisible(false).and_then(|()| s.controller.SetIsVisible(true)) };
        }
    });
}

/// The keyboard goes to the page.
#[cfg(windows)]
fn focus() {
    STAGE.with(|s| {
        if let Ok(Some(s)) = s.try_borrow().as_deref() {
            if corner().is_none() {
                let _ = unsafe { s.controller.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC) };
            }
        }
    });
}

#[cfg(windows)]
unsafe extern "system" fn proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_CREATE => {
                if IS_WALL.get() { &WALL } else { &OPEN }.store(hwnd.0 as isize, Ordering::SeqCst);
                LRESULT(0)
            }
            // The bar's button, Alt+F4: the page plays its way out first.
            WM_CLOSE => {
                STAGE.with(|s| {
                    if let Ok(Some(s)) = s.try_borrow().as_deref() {
                        s.tell(&json!({ "close": true }));
                    }
                });
                SetTimer(Some(hwnd), LEAVE, LEAVE_MS, None);
                LRESULT(0)
            }
            WM_TIMER if w.0 == LEAVE => {
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            }
            WM_TIMER => {
                STAGE.with(|s| {
                    if let Ok(mut s) = s.try_borrow_mut() {
                        if let Some(s) = s.as_mut() {
                            s.tick();
                        }
                    }
                });
                LRESULT(0)
            }
            WM_SETFOCUS => {
                focus();
                LRESULT(0)
            }
            // Its screen changed resolution, or went away: cover the one it is on now.
            WM_DISPLAYCHANGE | WM_DPICHANGED if IS_WALL.get() => {
                fit(hwnd);
                LRESULT(0)
            }
            WM_DISPLAYCHANGE | WM_DPICHANGED => {
                let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
                if GetMonitorInfoW(windows::Win32::Graphics::Gdi::MonitorFromWindow(hwnd, MONITOR_DEFAULTTOPRIMARY), &mut info).as_bool() {
                    let r = info.rcMonitor;
                    let _ = SetWindowPos(hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
                }
                LRESULT(0)
            }
            WM_SIZE => {
                STAGE.with(|s| {
                    if let Ok(Some(s)) = s.try_borrow().as_deref() {
                        let mut r = RECT::default();
                        if GetClientRect(hwnd, &mut r).is_ok() {
                            let _ = s.controller.SetBounds(r);
                        }
                    }
                });
                LRESULT(0)
            }
            WM_DESTROY => {
                let stage = STAGE.with(|s| s.try_borrow_mut().ok().and_then(|mut s| s.take()));
                if let Some(s) = stage {
                    let _ = s.controller.Close();
                }
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, w, l),
        }
    }
}

impl Stage {
    fn tell(&self, v: &Value) {
        #[cfg(not(windows))]
        self.page.tell(v);
        #[cfg(windows)]
        let _ = unsafe { self.view.PostWebMessageAsJson(&HSTRING::from(v.to_string())) };
    }

    /// The wallpaper, once a second: does it still belong there, and does anyone see it?
    fn settle(&mut self) {
        if song(&media_smtc::latest()) {
            self.quiet = None;
        }
        let quiet = self.quiet.get_or_insert_with(Instant::now).elapsed();
        if !self.host.settings().stage_wallpaper || quiet > QUIET {
            #[cfg(not(windows))]
            page::ask_close(true);
            #[cfg(windows)]
            let _ = unsafe { PostMessageW(Some(self.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) };
            return;
        }
        #[cfg(windows)]
        fit(self.hwnd);
        // Its WM_SIZE finds this player busy: the page follows here.
        #[cfg(windows)]
        let (mut now, mut page) = (RECT::default(), RECT::default());
        #[cfg(windows)]
        unsafe {
            if GetClientRect(self.hwnd, &mut now).is_ok() && self.controller.Bounds(&mut page).is_ok() && now != page {
                let _ = self.controller.SetBounds(now);
            }
        }
        let covered = OPEN.load(Ordering::SeqCst) != 0 || hidden();
        if covered != self.covered {
            self.covered = covered;
            self.tell(&json!({ "covered": covered }));
            #[cfg(windows)]
            if let Ok(v) = self.view.cast::<ICoreWebView2_19>() {
                let _ = unsafe { v.SetMemoryUsageTargetLevel(if covered { COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW } else { COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL }) };
            }
        }
    }

    fn tick(&mut self) {
        if IS_WALL.get() && self.ticks % (SLOW * 5) == 1 {
            self.settle();
        }
        // Half as often for the wallpaper, which stays all day.
        if let Some(m) = self.shown.as_ref().filter(|m| m.status == "Playing" && !self.covered && (!IS_WALL.get() || self.ticks % 2 == 0)) {
            self.tell(&json!({ "level": meter::level(&meter::exe_key(&m.source_app)) }));
            if IS_WALL.get() {
                lucent_core::graphics::dxgi_capture::backdrop_moves();
            }
        }
        self.ticks += 1;
        // Behind windows, once a second is enough to follow the songs.
        if self.ticks % if self.covered { SLOW * 5 } else { SLOW } != 1 {
            return;
        }
        if self.shown.is_none() {
            self.tell(&json!({ "setup": self.words() }));
        }
        let m = media_smtc::latest();
        if m.status == "Playing" && !IS_WALL.get() {
            // A video is on: the screen does not go to sleep.
            #[cfg(windows)]
            unsafe { SetThreadExecutionState(ES_DISPLAY_REQUIRED) };
        }
        #[cfg(not(windows))]
        self.page.keep_awake(m.status == "Playing" && !IS_WALL.get());
        let key = lyrics_key(&m.artist, &m.title);
        if self.shown.as_ref() != Some(&m) {
            let mut v = json!({ "key": key, "state": MediaState { thumbnail: None, ..m.clone() } });
            if self.shown.as_ref().is_none_or(|s| s.thumbnail != m.thumbnail) {
                let colors = m.thumbnail.as_deref().and_then(crate::ambiance::Cover::decode).map(|c| c.palette);
                v["cover"] = json!({ "src": m.thumbnail, "colors": colors });
            }
            self.tell(&v);
            self.shown = Some(m.clone());
        }
        let history = self.host.db().kv_get(HISTORY_KEY);
        if history != self.history {
            self.tell(&json!({ "history": history.as_deref().and_then(|h| serde_json::from_str::<Value>(h).ok()) }));
            self.history = history;
        }
        self.ask(&key, &m);
        // About every second: the mixer may be turned from elsewhere.
        if !self.covered && !IS_WALL.get() && self.ticks % (SLOW * 5) == 1 {
            let (id, tx, source) = (self.asked.clone(), self.news.0.clone(), m.source_app.clone());
            self.rt.spawn_blocking(move || {
                let apps = audio::sessions().unwrap_or_default();
                let _ = tx.send((id, json!({ "volume": in_mixer(&apps, &source).map(|a| if a.muted { 0 } else { a.volume }) })));
            });
        }
        if !self.covered && song(&m) && self.asked == self.waiting.0 && (self.queued.0 != self.asked || self.queued.1.elapsed() > Duration::from_secs(10)) {
            self.queued = (self.asked.clone(), Instant::now());
            let (id, tx, host, playing) = (self.asked.clone(), self.news.0.clone(), self.host.clone(), m.clone());
            self.rt.spawn(async move {
                let from = tokio::task::spawn_blocking(move || queue::playlist(&playing, false).map(|p| playlist::shown(&host, &p))).await.unwrap_or_default();
                let around = queue::around(&m).await;
                let like = around.is_some() && queue::like_shortcut(&m).is_some();
                let _ = tx.send((id, json!({ "key": key, "queue": around, "like": like, "playlist": from })));
            });
        }
        while let Ok((of, v)) = self.news.1.try_recv() {
            if of == self.asked {
                self.tell(&v);
            }
        }
    }

    /// The words and the video of a new track, once its title and length stopped changing (players send them in pieces).
    fn ask(&mut self, key: &str, m: &MediaState) {
        let id = format!("{key}\u{1f}{}", m.duration_ms / 1000);
        // Some players never give a length: asked without it after a while.
        let still = Duration::from_millis(if m.duration_ms > 0 { 400 } else { 2500 });
        if !due(&mut self.asked, &mut self.waiting, key, &id, still, Instant::now()) || m.title.is_empty() {
            return;
        }
        self.asked = id.clone();
        self.queued.0.clear();
        let (key, m, tx) = (key.to_string(), m.clone(), self.news.0.clone());
        self.rt.spawn(async move {
            let first = {
                let (id, key, tx) = (id.clone(), key.clone(), parking_lot::Mutex::new(tx.clone()));
                move |lines: &[lyrics::Line]| drop(tx.lock().send((id.clone(), json!({ "key": key, "lyrics": lines }))))
            };
            let lines = track_lyrics(&m.source_app, &m.artist, &m.title, &m.album, m.duration_ms, &first).await.unwrap_or_default();
            let _ = tx.send((id.clone(), json!({ "key": key, "lyrics": lines })));
            let lines: Vec<lyrics::Line> = serde_json::from_value(lines).unwrap_or_default();
            if !lines.is_empty() {
                let (id, key, tx, m, lines) = (id.clone(), key.clone(), tx.clone(), m.clone(), lines.clone());
                tokio::spawn(async move { tx.send((id, json!({ "key": key, "mood": mood::of(&m.artist, &m.title, &lines).await }))) });
            }
            let clips = clip::find(&m.artist, &m.title, m.duration_ms, &lines).await.unwrap_or_else(|e| {
                eprintln!("lucent-obsidian: video: {e}");
                Vec::new()
            });
            let _ = tx.send((id, json!({ "key": key, "clips": clips })));
        });
    }

    /// The page's words and settings.
    fn words(&self) -> Value {
        let s = self.host.settings();
        let lang = Lang::parse(&s.language);
        json!({
            "lang": lang.code(),
            "hour12": match s.time_format.as_str() { "12h" => json!(true), "24h" => json!(false), _ => Value::Null },
            "edge": s.position,
            "wall": IS_WALL.get(),
            "plays": queue::plays_links(),
            "idle": ui(lang, "media.notPlaying"),
            "font": bi(lang, "Police et animation", "Font and animation"),
            "appear": bi(lang, "Apparition des mots", "How the words appear"),
            "ways": {
                "auto": bi(lang, "Auto, selon la chanson", "Auto, from the song"),
                "spring": bi(lang, "Rebond", "Bouncy"),
                "smooth": bi(lang, "Lisse, de tous les côtés", "Smooth, from every side"),
                "calm": bi(lang, "Calme", "Calm"),
                "festive": bi(lang, "Mélangé", "Mixed up"),
            },
            "clock": ui(lang, "widget.clock.name"),
            "glass": bi(lang, "Verre", "Glass"),
            "grab": bi(lang, "Glisser pour déplacer, tirer le coin pour étirer, double-clic pour remettre en place", "Drag to move, pull the corner to stretch, double-click to put back"),
            "previous": ui(lang, "common.previous"),
            "next": ui(lang, "common.next"),
            "play": ui(lang, "common.play"),
            "pause": ui(lang, "common.pause"),
            "seek": ui(lang, "media.seek"),
            "volume": ui(lang, "volume.title"),
            "close": ui(lang, "common.close"),
            "like": bi(lang, "J'aime", "Like"),
            "nameit": bi(lang, "Nommer cette playlist", "Name this playlist"),
            "name": bi(lang, "Nom de la playlist", "Playlist name"),
            "never": bi(lang, "Ne plus jouer dans cette playlist", "Never play in this playlist"),
            "passed": bi(lang, "Sons sautés", "Skipped songs"),
            "stay": bi(lang, "Ils restent dans la playlist, Lucent passe au suivant.", "They stay in the playlist, Lucent goes to the next one."),
            "again": bi(lang, "Rejouer", "Play again"),
            "gone": bi(lang, "« {} » ne sera plus joué ici", "“{}” will not play here again"),
            "undo": bi(lang, "Annuler", "Undo"),
            "shuffle": bi(lang, "Lecture aléatoire", "Shuffle"),
            "repeat": bi(lang, "Répéter", "Repeat"),
            "list": bi(lang, "Liste des titres", "Song list"),
            "lyrics": bi(lang, "Paroles", "Lyrics"),
            "clip": bi(lang, "Clip vidéo", "Music video"),
            "shift": bi(lang, "Maj + ← / → : décaler le clip", "Shift + ← / →: shift the video"),
        })
    }
}

/// Whether the words of `id` (the song `key`, then its length) are to be asked now: it held still, and the page lacks them.
fn due(asked: &mut String, waiting: &mut (String, Instant), key: &str, id: &str, still: Duration, now: Instant) -> bool {
    if waiting.0 != id {
        // The page forgets a song's words as soon as another shows: back on it, they are asked again. A length that comes
        // late is the same song.
        if waiting.0.rsplit_once('\u{1f}').is_none_or(|(k, _)| k != key) {
            asked.clear();
        }
        *waiting = (id.to_string(), now);
    }
    asked != id && now.duration_since(waiting.1) >= still
}

/// The songs played, newest first: what plays joins the list, its cover as a small picture. Kept on this PC only.
pub fn heard(host: &HostRef) {
    static LAST: parking_lot::Mutex<(String, Option<String>)> = parking_lot::Mutex::new((String::new(), None));
    let m = media_smtc::latest();
    if !song(&m) {
        return;
    }
    let key = lyrics_key(&m.artist, &m.title);
    let (cover, new) = {
        let mut last = LAST.lock();
        if last.0 == key && last.1 == m.thumbnail {
            return;
        }
        let (cover, new) = (own_cover(&last, &key, &m.thumbnail), last.0 != key);
        *last = (key.clone(), m.thumbnail.clone());
        (cover, new)
    };
    let host = host.clone();
    let _ = std::thread::Builder::new().name("lucent-heard".into()).spawn(move || {
        let keep = |cover: Option<&str>| {
            static ONE: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
            let _one = ONE.lock();
            let old = host.db().kv_get(HISTORY_KEY).and_then(|h| serde_json::from_str(&h).ok()).unwrap_or_default();
            let _ = host.db().kv_set(HISTORY_KEY, &Value::Array(join(old, &m.title, &m.artist, cover.and_then(small))).to_string());
        };
        keep(cover.as_deref());
        if new {
            playlist::pass(&host, &m);
        }
        if cover.is_none() && m.thumbnail.is_some() {
            // Still the same after a while: two songs of one album.
            std::thread::sleep(Duration::from_secs(5));
            let now = media_smtc::latest();
            if lyrics_key(&now.artist, &now.title) == key && now.thumbnail == m.thumbnail {
                keep(m.thumbnail.as_deref());
            }
        }
    });
}

/// The cover said with a song, unless it is the one of the song before (`last`): players change it after the title.
fn own_cover(last: &(String, Option<String>), key: &str, cover: &Option<String>) -> Option<String> {
    cover.clone().filter(|_| last.0 == key || last.1 != *cover)
}

fn join(mut list: Vec<Value>, title: &str, artist: &str, cover: Option<String>) -> Vec<Value> {
    let key = lyrics_key(artist, title);
    let of = |v: &Value| lyrics_key(v["artist"].as_str().unwrap_or_default(), v["title"].as_str().unwrap_or_default());
    let kept = list.iter().find(|v| of(v) == key).map(|v| v["cover"].clone()).unwrap_or_default();
    list.retain(|v| of(v) != key);
    list.insert(0, json!({ "title": title, "artist": artist, "cover": cover.map_or(kept, Value::String) }));
    list.truncate(HISTORY);
    list
}

/// A cover as a 96 px JPEG data URL.
fn small(cover: &str) -> Option<String> {
    use base64::Engine;
    let image = image::load_from_memory(&crate::ui::icons::picture_bytes(cover)?).ok()?;
    let mut out = std::io::Cursor::new(Vec::new());
    image.resize_to_fill(96, 96, image::imageops::FilterType::Triangle).into_rgb8().write_to(&mut out, image::ImageFormat::Jpeg).ok()?;
    Some(format!("data:image/jpeg;base64,{}", base64::engine::general_purpose::STANDARD.encode(out.into_inner())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_volume_is_the_playing_apps() {
        let app = |pid, exe: &str, is_system| AppAudio { pid, output: None, pids: vec![pid], exe: exe.into(), name: String::new(), icon_key: String::new(), is_system, active: true, volume: 40, muted: false };
        let apps = [app(1, "", true), app(2, "chrome.exe", false), app(3, r"C:\Apps\liner.exe", false)];
        assert_eq!(in_mixer(&apps, "com.hkamori.liner").map(|a| a.pid), Some(3));
        assert_eq!(in_mixer(&apps, "Spotify.exe").map(|a| a.pid), None);
        assert_eq!(in_mixer(&apps, "").map(|a| a.pid), None);
    }

    #[test]
    fn a_song_left_and_found_again_asks_its_words_again() {
        let (t, still) = (Instant::now(), Duration::from_millis(400));
        let (mut asked, mut waiting) = (String::new(), (String::new(), t));
        // What is asked, for each (time, song, length) the player shows.
        let mut show = |ms: u64, song: &str, secs: i64| {
            let id = format!("{song}\u{1f}{secs}");
            let ask = due(&mut asked, &mut waiting, song, &id, still, t + Duration::from_millis(ms));
            if ask {
                asked = id;
            }
            ask
        };
        assert_eq!([show(0, "a", 164), show(500, "a", 164), show(1000, "a", 164)], [false, true, false]);
        // Skipped, and back before the other song was even asked.
        assert_eq!([show(1200, "b", 200), show(1400, "a", 164), show(1900, "a", 164), show(2400, "a", 164)], [false, false, true, false]);
        // The player says nothing for a moment between two songs.
        assert_eq!([show(3000, "", 0), show(3200, "a", 164), show(3700, "a", 164)], [false, false, true]);
        // The length goes and comes back: the page kept the words.
        assert_eq!([show(4000, "a", 0), show(4200, "a", 164), show(4700, "a", 164)], [false; 3]);
    }

    #[test]
    fn the_cover_of_the_song_before_is_not_taken() {
        let (a, b) = (Some("a".to_string()), Some("b".to_string()));
        let last = ("one".to_string(), a.clone());
        assert_eq!(own_cover(&last, "two", &a), None);
        assert_eq!(own_cover(&last, "two", &b), b);
        assert_eq!(own_cover(&last, "one", &a), a);
    }

    #[test]
    fn a_song_heard_again_moves_up_and_keeps_its_cover() {
        let mut list = Vec::new();
        for n in 0..HISTORY + 3 {
            list = join(list, &format!("Song {n}"), "Band", Some(format!("c{n}")));
        }
        assert_eq!(list.len(), HISTORY);
        list = join(list, "song 10", "BAND", None);
        assert_eq!((list.len(), list[0]["title"].as_str(), list[0]["cover"].as_str()), (HISTORY, Some("song 10"), Some("c10")));
        assert_eq!(list.iter().filter(|v| v["cover"] == "c10").count(), 1);
        assert_eq!(list[1]["title"], format!("Song {}", HISTORY + 2));
    }

    /// `cargo test -p lucent-app live_stage -- --ignored`: the real player for `LUCENT_STAGE_SECS` seconds (default 30) over
    /// the screen the pointer is on, following what plays. Set `APPDATA` to a throw-away folder first.
    #[test]
    #[ignore]
    fn live_stage() {
        lucent_core::storage::db::set_data_folder("lucent-stage-test");
        let sink: lucent_core::events::Sink = std::sync::Arc::new(lucent_core::events::NullSink);
        media_smtc::start(sink.clone());
        let db = lucent_core::storage::db::Db::open().unwrap();
        let settings = lucent_core::storage::settings::Settings { language: "fr".into(), stage_wallpaper: std::env::var_os("LUCENT_STAGE_WALL").is_some(), ..Default::default() };
        let simple = std::sync::Arc::new(lucent_core::host::SimpleHost { db, settings: parking_lot::RwLock::new(settings), sink });
        let host: HostRef = simple.clone();
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let handle = rt.handle().clone();
        std::thread::spawn(move || rt.block_on(std::future::pending::<()>()));
        let secs = std::env::var("LUCENT_STAGE_SECS").ok().and_then(|s| s.parse().ok()).unwrap_or(30);
        if host.settings().stage_wallpaper {
            // The wallpaper instead: a song must play. Turned off, it goes by itself.
            std::thread::sleep(Duration::from_secs(2));
            println!("song: {}", song(&media_smtc::latest()));
            follow(&host, &handle);
            std::thread::sleep(Duration::from_secs(secs));
            assert!(WALL.load(Ordering::SeqCst) > 0, "it is there");
            simple.settings.write().stage_wallpaper = false;
            std::thread::sleep(Duration::from_secs(4));
            assert_eq!(WALL.load(Ordering::SeqCst), 0);
            return;
        }
        toggle(&host, &handle);
        // « title|artist »: played from the list after five seconds.
        let click = std::env::var("LUCENT_STAGE_PLAY").ok();
        for i in 0..secs {
            std::thread::sleep(Duration::from_secs(1));
            if let Some((title, artist)) = click.as_deref().filter(|_| i == 5).and_then(|c| c.split_once('|')) {
                println!("before: {}", media_smtc::latest().title);
                let at = Instant::now();
                assert_eq!(play(&handle, OPEN.load(Ordering::SeqCst), title, artist), Ok(()));
                let front = unsafe { GetForegroundWindow() }.0 as isize == OPEN.load(Ordering::SeqCst);
                println!("after {:?}: {} ({}), in front: {front}", at.elapsed(), media_smtc::latest().title, media_smtc::latest().status);
            }
            heard(&host);
        }
        assert!(OPEN.load(Ordering::SeqCst) > 0, "it opened, and nothing closed it");
        toggle(&host, &handle);
        std::thread::sleep(Duration::from_secs(2));
        assert_eq!(OPEN.load(Ordering::SeqCst), 0);
        println!("{:?}", host.db().kv_get(HISTORY_KEY).map(|h| h.len()));
    }

    #[test]
    fn covers_are_kept_small() {
        use base64::Engine;
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(600, 400, image::Rgba([200, 40, 40, 255])).write_to(&mut png, image::ImageFormat::Png).unwrap();
        let url = format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(png.into_inner()));
        let small = small(&url).unwrap();
        assert!(small.starts_with("data:image/jpeg;base64,") && small.len() < 8000, "{}", small.len());
        assert_eq!(super::small("not a picture"), None);
    }
}
