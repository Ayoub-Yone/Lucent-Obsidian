//! Playback buttons of a window preview: those of the hovered app's own media session. WinRT stays off the UI thread.

use std::time::Duration;
use std::sync::mpsc::{self, Sender};

#[cfg(windows)]
use lucent_core::win32::apps_enum;
use lucent_core::win32::{apps_enum::AppEntry, media_smtc::{self, MediaCommand, Status}};
#[cfg(not(windows))]
use lucent_core::win32::media_smtc::Session;
#[cfg(windows)]
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as Session,
    GlobalSystemMediaTransportControlsSessionManager as MediaManager,
};
#[cfg(windows)]
use windows::Win32::Foundation::HWND;
#[cfg(windows)]
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
#[cfg(windows)]
use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;
use winit::{event_loop::EventLoopProxy, window::WindowId};

use crate::UserEvent;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Previous,
    Play,
    Pause,
    Next,
}

impl Action {
    fn transport(self) -> MediaCommand {
        match self {
            Self::Previous => MediaCommand::Previous,
            Self::Play => MediaCommand::Play,
            Self::Pause => MediaCommand::Pause,
            Self::Next => MediaCommand::Next,
        }
    }
}

/// A new target or a session event clears the age. Keep a fallback for missed Windows events.
pub fn refresh_due(pending: bool, age: Option<Duration>) -> bool {
    !pending && age.is_none_or(|age| age >= Duration::from_secs(15))
}

/// The app a preview shows, as media sessions name it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    app: String,
    package: Option<String>,
    exe: Option<String>,
    windows: Vec<i64>,
}

impl Target {
    pub fn for_app(app: &AppEntry) -> Option<Self> {
        let mut windows: Vec<_> = app.windows.iter().map(|w| w.hwnd).collect();
        windows.sort_unstable();
        let package = [app.launch_path.as_deref(), Some(app.icon_key.as_str())].into_iter().flatten()
            .find_map(|s| s.to_ascii_lowercase().strip_prefix("shell:appsfolder\\").map(str::to_owned));
        let exe = app.exe_path.as_deref().map(str::to_ascii_lowercase);
        (package.is_some() || exe.is_some()).then(|| Self { app: app.id.clone(), package, exe, windows })
    }
}

fn file_name(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

#[cfg_attr(not(windows), allow(dead_code))]
fn browser_exe(path: &str) -> bool {
    matches!(file_name(path), "chrome.exe" | "msedge.exe" | "firefox.exe" | "brave.exe" | "opera.exe" | "vivaldi.exe" | "arc.exe")
}

#[cfg_attr(not(windows), allow(dead_code))]
fn media_matches(source: &str, package: Option<&str>, exe: Option<&str>, window_ids: &[String]) -> bool {
    let source = source.to_ascii_lowercase();
    if package == Some(source.as_str()) {
        return true;
    }
    let Some(exe) = exe else { return false };
    let name = file_name(exe);
    if name == "spotify.exe" && source.starts_with("spotifyab.spotifymusic_zpdnekdrzrea0!") {
        return true;
    }
    // Chromium can expose unrelated tabs with a shared app ID. Match app-specific IDs above.
    !browser_exe(exe) && (source == exe || source == name || window_ids.iter().any(|id| id.eq_ignore_ascii_case(&source)))
}

/// The player of the hovered app. A browser's could be any of its tabs.
#[cfg(not(windows))]
fn media_session(target: &Target) -> Option<Session> {
    use lucent_core::win32::meter::{exe_key, same_app};
    let own = [target.exe.as_deref().map(exe_key), Some(exe_key(&target.app))];
    let browser = |k: &str| ["chrome", "chromium", "msedge", "microsoft-edge", "firefox", "brave", "opera", "vivaldi", "librewolf", "zen"].iter().any(|b| k.contains(b));
    if own.iter().flatten().any(|k| browser(k)) {
        return None;
    }
    let mut matching = media_smtc::sessions().into_iter().filter(|s| {
        let key = exe_key(&media_smtc::session_aumid(s));
        !key.is_empty() && own.iter().flatten().any(|o| !o.is_empty() && same_app(&key, o))
    });
    let session = matching.next()?;
    matching.next().is_none().then_some(session)
}

#[cfg(windows)]
fn media_session(manager: &MediaManager, target: &Target) -> Option<Session> {
    let exe = target.exe.as_deref();
    // Desktop apps can register an explicit Windows identity instead of using their executable name.
    let window_ids = exe.filter(|exe| !browser_exe(exe)).map_or_else(Vec::new, |exe| {
        target.windows.iter().filter_map(|&raw| {
            let hwnd = HWND(raw as isize as *mut _);
            let mut pid = 0;
            unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
            // The window might have closed since the preview was drawn. Check its current owner.
            apps_enum::process_image_path(pid).filter(|path| path.eq_ignore_ascii_case(exe))?;
            apps_enum::window_aumid(hwnd)
        }).collect()
    });
    let mut matching = media_smtc::sessions(manager).into_iter().filter(|s| media_matches(&media_smtc::session_aumid(s), target.package.as_deref(), exe, &window_ids));
    let session = matching.next()?;
    // A window preview cannot distinguish two sessions with the same app identity.
    matching.next().is_none().then_some(session)
}

fn media_actions(session: &Session) -> Vec<Action> {
    let Some(c) = media_smtc::playback(session) else { return Vec::new() };
    let previous = c.previous.then_some(Action::Previous);
    let play = if c.status == Status::Playing {
        (c.toggle || c.pause).then_some(Action::Pause)
    } else {
        (c.toggle || c.play).then_some(Action::Play)
    };
    let next = c.next.then_some(Action::Next);
    [previous, play, next].into_iter().flatten().collect()
}

fn act(session: &Session, action: Action) -> bool {
    media_actions(session).contains(&action)
        && (media_smtc::try_transport(session, action.transport())
            || (matches!(action, Action::Play | Action::Pause)
                && media_actions(session).contains(&action)
                && media_smtc::try_transport(session, MediaCommand::TogglePlayPause)))
}

pub struct Request {
    pub bar: WindowId,
    pub target: Target,
    pub action: Option<Action>,
}

pub fn start(proxy: EventLoopProxy<UserEvent>) -> Sender<Request> {
    let (tx, rx) = mpsc::channel::<Request>();
    let _ = std::thread::Builder::new().name("lucent-preview-actions".into()).spawn(move || {
        #[cfg(windows)]
        let initialized = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() };
        #[cfg(windows)]
        let mut media = None;
        while let Ok(Request { bar, target, action }) = rx.recv() {
            #[cfg(windows)]
            if media.is_none() {
                media = MediaManager::RequestAsync().and_then(|op| op.join()).ok();
            }
            #[cfg(windows)]
            let session = media.as_ref().and_then(|m| media_session(m, &target));
            #[cfg(not(windows))]
            let session = media_session(&target);
            let result = action.map(|a| session.as_ref().is_some_and(|s| act(s, a)));
            let actions = session.as_ref().map(media_actions).unwrap_or_default();
            if proxy.send_event(UserEvent::PreviewActions { bar, target, actions, result }).is_err() {
                break;
            }
        }
        #[cfg(windows)]
        drop(media);
        #[cfg(windows)]
        if initialized {
            unsafe { CoUninitialize() };
        }
    });
    tx
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_events_invalidate_the_cache_and_wait_for_an_inflight_query() {
        assert!(refresh_due(false, None));
        assert!(!refresh_due(false, Some(Duration::from_secs(1))));
        assert!(!refresh_due(true, None));
        assert!(refresh_due(false, Some(Duration::from_secs(15))));
    }

    #[test]
    fn spotify_sessions_match_without_targeting_the_current_browser_tab() {
        let spotify = r"c:\spotify\spotify.exe";
        assert!(media_matches("Spotify.exe", None, Some(spotify), &[]));
        assert!(media_matches("SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify", None, Some(spotify), &[]));
        assert!(!media_matches(r"c:\other\spotify.exe", None, Some(spotify), &[]));
        assert!(!media_matches("chrome.exe", None, Some(r"c:\chrome.exe"), &[]));
        assert!(media_matches("MSEdge._crx_123", Some("msedge._crx_123"), Some(r"c:\msedge.exe"), &[]));
    }

    #[test]
    fn desktop_window_ids_allow_media_matching_without_adopting_browser_tabs() {
        let reported = "Vendor.DesktopPlayer";
        let ids = [reported.to_string()];
        assert!(media_matches(reported, None, Some(r"c:\player.exe"), &ids));
        assert!(!media_matches("Other.DesktopPlayer", None, Some(r"c:\player.exe"), &ids));
        assert!(!media_matches(reported, None, Some(r"c:\chrome.exe"), &ids));
    }
}
