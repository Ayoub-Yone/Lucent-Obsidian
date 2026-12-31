//! NetEase Cloud Music (`cloudmusic.exe`) desktop player integration.
//!
//! The standard Win32 build of NetEase Cloud Music is a CEF app (`OrpheusBrowserHost`) that does
//! not publish a Windows SMTC session natively. It does keep its main window title updated to
//! `Track - Artist` (even when hidden to the tray), exposes a standard WASAPI audio session whose
//! state reflects playback (`AudioSessionStateActive` vs inactive), and accepts `WM_APPCOMMAND`
//! media messages directly on its main window.

use std::path::Path;

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Media::Audio::{
    AudioSessionStateActive, IAudioSessionControl2, IAudioSessionManager2, IMMDeviceEnumerator,
    MMDeviceEnumerator, eConsole, eRender,
};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, PostMessageW, WM_APPCOMMAND};
use windows::core::{Interface, w};

use super::apps_enum;
use super::media_smtc::MediaCommand;
use super::meter::{exe_key, same_app};

pub const EXE_NAME: &str = "cloudmusic.exe";
const APP_NAMES: [&str; 3] = ["网易云音乐", "NetEase Cloud Music", "CloudMusic"];

// WinUser.h WM_APPCOMMAND media command codes (hiword of lParam).
const APPCOMMAND_MEDIA_NEXTTRACK: u32 = 11;
const APPCOMMAND_MEDIA_PREVIOUSTRACK: u32 = 12;
const APPCOMMAND_MEDIA_PLAY_PAUSE: u32 = 14;

/// True when an SMTC `SourceAppUserModelId` already belongs to NetEase Cloud Music (e.g. a
/// Microsoft Store build or an SMTC bridge plugin), so the window fallback should step aside.
pub fn is_cloudmusic_aumid(aumid: &str) -> bool {
    aumid
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|token| {
            token.eq_ignore_ascii_case("cloudmusic")
                || token.eq_ignore_ascii_case("neteasecloudmusic")
        })
}

fn strip_suffix_ignore_case<'a>(text: &'a str, suffix: &str) -> Option<&'a str> {
    let cut = text.len().checked_sub(suffix.len())?;
    if text.is_char_boundary(cut) && text[cut..].eq_ignore_ascii_case(suffix) {
        Some(&text[..cut])
    } else {
        None
    }
}

fn is_idle_title(text: &str) -> bool {
    text.is_empty() || APP_NAMES.iter().any(|name| text.eq_ignore_ascii_case(name))
}

/// Parse NetEase Cloud Music's `OrpheusBrowserHost` window title into `(track, artist)`.
///
/// Accepts `Track - Artist` (plus en/em-dash, middle-dot, and pipe variants) and strips a trailing
/// app name if present. Returns `None` for idle titles (`网易云音乐`, `NetEase Cloud Music`,
/// `CloudMusic`, or empty).
pub fn parse_window_title(title: &str) -> Option<(String, String)> {
    const SEPARATORS: [&str; 5] = [" - ", " – ", " — ", " · ", " | "];
    let mut text = title.trim();
    'strip: for sep in SEPARATORS {
        for name in APP_NAMES {
            if let Some(head) = strip_suffix_ignore_case(text, &format!("{sep}{name}")) {
                text = head.trim();
                break 'strip;
            }
        }
    }
    let text = text.trim_matches(|c: char| c.is_whitespace() || matches!(c, '-' | '–' | '—' | '·' | '|'));
    if is_idle_title(text) {
        return None;
    }
    // Split on the *last* separator: " - " is far more common inside track names
    // ("Song - Live") than inside artist names.
    for sep in SEPARATORS {
        if let Some((track, artist)) = text.rsplit_once(sep) {
            let (track, artist) = (track.trim(), artist.trim());
            if !track.is_empty() && !artist.is_empty() {
                return Some((track.to_string(), artist.to_string()));
            }
        }
    }
    Some((text.to_string(), String::new()))
}

/// Main `OrpheusBrowserHost` window belonging to `cloudmusic.exe` (found even when hidden to tray).
pub fn main_hwnd() -> Option<HWND> {
    let hwnd = unsafe { FindWindowW(w!("OrpheusBrowserHost"), None) }.ok()?;
    if hwnd.is_invalid() {
        return None;
    }
    let pid = apps_enum::window_pid(hwnd);
    if pid == 0 {
        return None;
    }
    let path = apps_enum::process_image_path(pid)?;
    let matches = Path::new(&path)
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case(EXE_NAME));
    matches.then_some(hwnd)
}

/// `(hwnd, track, artist)` from the running `cloudmusic.exe` main window, if a track is loaded.
pub fn window_info() -> Option<(HWND, String, String)> {
    let hwnd = main_hwnd()?;
    let title = apps_enum::window_title(hwnd);
    let (track, artist) = parse_window_title(&title)?;
    Some((hwnd, track, artist))
}

/// True when `cloudmusic.exe` currently has an active WASAPI render session (i.e. playing audio).
/// Must be called on a COM-initialized thread (such as `media_smtc`'s MTA thread).
pub fn is_audio_active() -> bool {
    unsafe {
        let Ok(enumerator) = CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) else {
            return false;
        };
        let Ok(device) = enumerator.GetDefaultAudioEndpoint(eRender, eConsole) else {
            return false;
        };
        let Ok(manager) = device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else {
            return false;
        };
        let Ok(list) = manager.GetSessionEnumerator() else {
            return false;
        };
        for i in 0..list.GetCount().unwrap_or(0) {
            let Ok(control) = list.GetSession(i) else { continue };
            let Ok(c2) = control.cast::<IAudioSessionControl2>() else { continue };
            let pid = c2.GetProcessId().unwrap_or(0);
            if pid == 0 {
                continue;
            }
            let exe = exe_key(&apps_enum::process_image_path(pid).unwrap_or_default());
            if same_app("cloudmusic", &exe) && control.GetState().ok() == Some(AudioSessionStateActive) {
                return true;
            }
        }
    }
    false
}

/// The `APPCOMMAND_*` code to post for `command`, or `None` when a toggle would move away from
/// the requested play/pause state.
pub fn appcommand_for(command: MediaCommand, playing: bool) -> Option<u32> {
    match command {
        MediaCommand::Pause if !playing => None,
        MediaCommand::Play if playing => None,
        MediaCommand::TogglePlayPause | MediaCommand::Play | MediaCommand::Pause => {
            Some(APPCOMMAND_MEDIA_PLAY_PAUSE)
        }
        MediaCommand::Next => Some(APPCOMMAND_MEDIA_NEXTTRACK),
        MediaCommand::Previous => Some(APPCOMMAND_MEDIA_PREVIOUSTRACK),
    }
}

/// Send a transport command directly to NetEase Cloud Music's main window via `WM_APPCOMMAND`,
/// avoiding global media keys that would toggle unrelated background players.
pub fn send_command(hwnd: HWND, command: MediaCommand, playing: bool) -> Result<(), String> {
    let Some(cmd) = appcommand_for(command, playing) else {
        return Ok(());
    };
    let lparam = LPARAM(((cmd as usize) << 16) as isize);
    unsafe { PostMessageW(Some(hwnd), WM_APPCOMMAND, WPARAM(hwnd.0 as usize), lparam) }
        .map_err(|e| format!("cloudmusic transport failed: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_cloudmusic_aumids() {
        for id in [
            "cloudmusic.exe",
            "CloudMusic.exe",
            "cloudmusic",
            "NeteaseCloudMusic_1234!App",
            "com.netease.cloudmusic",
        ] {
            assert!(is_cloudmusic_aumid(id), "{id} should match");
        }
    }

    #[test]
    fn ignores_unrelated_aumids() {
        for id in ["Spotify.exe", "chrome.exe", "Liner.exe", "music.exe", ""] {
            assert!(!is_cloudmusic_aumid(id), "{id} should not match");
        }
    }

    #[test]
    fn parses_track_and_artist_titles() {
        assert_eq!(parse_window_title("晴天 - 周杰伦"), Some(("晴天".into(), "周杰伦".into())));
        assert_eq!(parse_window_title("In the End – Linkin Park"), Some(("In the End".into(), "Linkin Park".into())));
        assert_eq!(
            parse_window_title("Heroes - 2017 Remaster - David Bowie"),
            Some(("Heroes - 2017 Remaster".into(), "David Bowie".into()))
        );
        assert_eq!(
            parse_window_title("夜曲 - 周杰伦 - 网易云音乐"),
            Some(("夜曲".into(), "周杰伦".into()))
        );
    }

    #[test]
    fn rejects_idle_titles() {
        for title in ["", "   ", "网易云音乐", "NetEase Cloud Music", "CloudMusic", " - 网易云音乐"] {
            assert_eq!(parse_window_title(title), None, "{title:?} should be rejected");
        }
    }

    #[test]
    fn keeps_single_field_track_titles() {
        assert_eq!(parse_window_title("Podcast Episode 1"), Some(("Podcast Episode 1".into(), String::new())));
    }

    #[test]
    fn appcommand_respects_play_pause_state() {
        assert_eq!(appcommand_for(MediaCommand::Pause, false), None);
        assert_eq!(appcommand_for(MediaCommand::Play, true), None);
        assert_eq!(appcommand_for(MediaCommand::Pause, true), Some(APPCOMMAND_MEDIA_PLAY_PAUSE));
        assert_eq!(appcommand_for(MediaCommand::Play, false), Some(APPCOMMAND_MEDIA_PLAY_PAUSE));
        assert_eq!(appcommand_for(MediaCommand::TogglePlayPause, true), Some(APPCOMMAND_MEDIA_PLAY_PAUSE));
        assert_eq!(appcommand_for(MediaCommand::TogglePlayPause, false), Some(APPCOMMAND_MEDIA_PLAY_PAUSE));
        assert_eq!(appcommand_for(MediaCommand::Next, true), Some(APPCOMMAND_MEDIA_NEXTTRACK));
        assert_eq!(appcommand_for(MediaCommand::Previous, false), Some(APPCOMMAND_MEDIA_PREVIOUSTRACK));
    }
}
