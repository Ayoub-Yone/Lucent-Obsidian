//! Modes (« Travail », « Jeu », « Musique »…): what one click on the Start menu sets up. Apps to open, sound output and
//! microphone, volumes, music, and a few switches. Kept as a JSON list in the note `start-modes`; a field left out
//! (None) is something the mode does not touch. The app runs them (`lucent-app/src/modes.rs`).

use serde::{Deserialize, Serialize};

/// The note the list is kept in.
pub const NOTE: &str = "start-modes";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct App {
    pub name: String,
    pub path: String,
}

/// An audio device: its name too, to say which one is missing when it is unplugged.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Device {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Mode {
    pub id: u64,
    pub name: String,
    /// Place in the app's icon row.
    pub icon: usize,
    pub apps: Vec<App>,
    /// A playlist or page, as typed (`link_target` reads it).
    pub link: String,
    /// Play or pause the music.
    pub play: Option<bool>,
    pub output: Option<Device>,
    pub volume: Option<u32>,
    pub input: Option<Device>,
    pub mic_muted: Option<bool>,
    pub brightness: Option<u32>,
    pub dnd: Option<bool>,
    pub dark: Option<bool>,
    /// A saved bar profile (`storage::profiles`).
    pub profile: Option<String>,
    /// Runs when the Windows session opens. One mode at most.
    pub at_startup: bool,
}

pub fn parse(raw: &str) -> Vec<Mode> {
    serde_json::from_str(raw).unwrap_or_default()
}

pub fn to_json(modes: &[Mode]) -> String {
    serde_json::to_string(modes).unwrap_or_else(|_| "[]".into())
}

/// Puts `m` back in the list. Two modes at startup would fight over the sound: the last one asked for keeps it.
pub fn upsert(modes: &mut Vec<Mode>, m: Mode) {
    if m.at_startup {
        modes.iter_mut().for_each(|o| o.at_startup = false);
    }
    match modes.iter_mut().find(|o| o.id == m.id) {
        Some(o) => *o = m,
        None => modes.push(m),
    }
}

/// What a typed link opens: a web page or a `spotify:` address, nothing else (never a file or a program). A Spotify
/// page becomes its app address, which the desktop player opens on the right playlist.
pub fn link_target(raw: &str) -> Option<String> {
    let t = raw.trim();
    if t.is_empty() || t.chars().any(|c| c.is_whitespace() || c.is_control() || c == '"') {
        return None;
    }
    let lower = t.to_ascii_lowercase();
    if lower.starts_with("spotify:") {
        return Some(t.into());
    }
    let url = if lower.starts_with("https://") || lower.starts_with("http://") {
        t.to_string()
    } else if t.contains(':') || t.contains('\\') || !t.contains('.') {
        return None;
    } else {
        format!("https://{t}")
    };
    if let Some(path) = url.strip_prefix("https://open.spotify.com/") {
        let mut parts = path.split(['?', '#']).next().unwrap_or_default().trim_end_matches('/').rsplit('/');
        if let (Some(id), Some(kind @ ("playlist" | "album" | "track" | "artist" | "show" | "episode"))) = (parts.next(), parts.next()) {
            return Some(format!("spotify:{kind}:{id}"));
        }
    }
    Some(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_round_trip_and_old_notes_still_read() {
        let m = Mode { id: 3, name: "Jeu".into(), volume: Some(40), dnd: Some(true), output: Some(Device { id: "x".into(), name: "Casque".into() }), ..Mode::default() };
        assert_eq!(parse(&to_json(&[m.clone()])), [m]);
        assert_eq!(parse(r#"[{"id":1,"name":"A"}]"#), [Mode { id: 1, name: "A".into(), ..Mode::default() }], "missing fields are left alone");
        assert!(parse("").is_empty() && parse("{bad").is_empty());
    }

    #[test]
    fn one_mode_at_startup() {
        let m = |id| Mode { id, at_startup: true, ..Mode::default() };
        let mut l = Vec::new();
        upsert(&mut l, m(1));
        upsert(&mut l, m(2));
        assert_eq!(l.iter().map(|m| m.at_startup).collect::<Vec<_>>(), [false, true]);
        upsert(&mut l, m(1));
        assert_eq!(l.iter().map(|m| (m.id, m.at_startup)).collect::<Vec<_>>(), [(1, true), (2, false)]);
    }

    #[test]
    fn links_open_pages_and_spotify_only() {
        let t = |s: &str| link_target(s);
        assert_eq!(t(" https://open.spotify.com/playlist/37i9?si=ab ").as_deref(), Some("spotify:playlist:37i9"));
        assert_eq!(t("https://open.spotify.com/intl-fr/album/4aaw").as_deref(), Some("spotify:album:4aaw"));
        assert_eq!(t("open.spotify.com/track/1x").as_deref(), Some("spotify:track:1x"));
        assert_eq!(t("https://open.spotify.com/").as_deref(), Some("https://open.spotify.com/"));
        assert_eq!(t("spotify:playlist:1").as_deref(), Some("spotify:playlist:1"));
        assert_eq!(t("youtube.com/watch?v=1").as_deref(), Some("https://youtube.com/watch?v=1"));
        for bad in ["", "musique", r"C:\x.exe", r"\\srv\a.exe", "file:///c:/x.exe", "javascript:alert(1)", "a.com b"] {
            assert_eq!(t(bad), None, "{bad}");
        }
    }
}
