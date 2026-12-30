//! Modes (« Travail », « Jeu », « Musique »…): what one click on the Start menu sets up. Apps to open, sound output and
//! microphone, volumes, music, and a few switches. Kept as a JSON list in the note `start-modes`; a field left out
//! (None) is something the mode does not touch. The app runs them (`lucent-app/src/modes.rs`).

use std::collections::HashMap;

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

/// What starts a mode by itself.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "camelCase")]
pub enum When {
    /// Every day, in minutes after midnight.
    Time(u32),
    /// The PC joins this Wi-Fi network ("" = none picked yet).
    Wifi(String),
    /// This output or microphone appears (a headset switched on).
    Device(Device),
    /// The app opens its first window.
    App(App),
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
    pub when: Option<When>,
}

/// The PC as the triggers see it; None = not known (yet), which is no reason to start or to re-arm anything.
pub struct Now<'a> {
    pub minute: u32,
    /// The connected network, "" = none.
    pub wifi: Option<&'a str>,
    pub devices: Option<&'a [String]>,
    pub open: &'a dyn Fn(&App) -> Option<bool>,
}

impl When {
    fn holds(&self, now: &Now) -> Option<bool> {
        match self {
            When::Time(m) => Some(*m == now.minute),
            When::Wifi(s) => now.wifi.map(|w| !s.is_empty() && w == s),
            When::Device(d) => now.devices.map(|l| l.iter().any(|id| *id == d.id)),
            When::App(a) => (now.open)(a),
        }
    }
}

/// How long a trigger has to be gone before it counts again: a Wi-Fi drop or a headset that reconnects starts nothing.
const REARM_MS: i64 = 60_000;

/// Which triggers were already there. A mode starts when its trigger appears, never for what was already so when Lucent
/// or the trigger itself was new.
#[derive(Default)]
pub struct Triggers {
    seen: HashMap<u64, (When, Seen)>,
}

#[derive(Clone, Copy, PartialEq)]
enum Seen {
    There,
    /// Gone since then (ms); None = never there, ready.
    Gone(Option<i64>),
}

impl Triggers {
    /// The modes to start now (`ms`: any steady clock).
    pub fn due(&mut self, modes: &[Mode], now: &Now, ms: i64) -> Vec<u64> {
        self.seen.retain(|id, (w, _)| modes.iter().any(|m| m.id == *id && m.when.as_ref() == Some(w)));
        let mut out = Vec::new();
        for m in modes {
            let Some(w) = &m.when else { continue };
            let Some(there) = w.holds(now) else { continue };
            let next = match (self.seen.get(&m.id).map(|s| s.1), there) {
                (Some(Seen::Gone(since)), true) => {
                    if since.is_none_or(|t| ms - t >= REARM_MS) {
                        out.push(m.id);
                    }
                    Seen::There
                }
                (_, true) => Seen::There,
                (Some(Seen::There), false) => Seen::Gone(Some(ms)),
                (Some(gone), false) => gone,
                (None, false) => Seen::Gone(None),
            };
            self.seen.insert(m.id, (w.clone(), next));
        }
        out
    }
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
    fn a_trigger_starts_its_mode_once_when_it_appears() {
        let home = |w: &str| Mode { id: 1, when: Some(When::Wifi(w.into())), ..Mode::default() };
        let mut t = Triggers::default();
        let mut at = |m: &Mode, wifi: Option<&str>, ms: i64| t.due(std::slice::from_ref(m), &Now { minute: 0, wifi, devices: None, open: &|_| None }, ms).len();
        assert_eq!(at(&home("Uni"), Some("Uni"), 0), 0, "already there when Lucent starts");
        assert_eq!(at(&home("Uni"), Some(""), 5_000), 0);
        assert_eq!(at(&home("Uni"), Some("Uni"), 10_000), 0, "a short drop");
        assert_eq!(at(&home("Uni"), Some(""), 20_000), 0);
        assert_eq!(at(&home("Uni"), None, 90_000), 0, "unknown");
        assert_eq!(at(&home("Uni"), Some("Uni"), 95_000), 1);
        assert_eq!(at(&home("Uni"), Some("Uni"), 99_000), 0, "once");
        assert_eq!(at(&home("Home"), Some("Home"), 100_000), 0, "a trigger just changed to what is already so");
        assert_eq!(at(&home(""), Some(""), 200_000), 0, "no network picked");
        assert_eq!(at(&home(""), Some(""), 300_000), 0);
    }

    #[test]
    fn every_kind_of_trigger_reads_the_pc_and_survives_the_note() {
        let (dev, app) = (Device { id: "x".into(), name: "Casque".into() }, App { name: "Word".into(), path: r"C:\w.exe".into() });
        let modes: Vec<Mode> = [When::Time(8 * 60), When::Wifi("Uni".into()), When::Device(dev), When::App(app)].into_iter().enumerate().map(|(i, w)| Mode { id: i as u64, when: Some(w), ..Mode::default() }).collect();
        assert_eq!(parse(&to_json(&modes)), modes);
        let mut t = Triggers::default();
        assert!(t.due(&modes, &Now { minute: 479, wifi: Some(""), devices: Some(&[]), open: &|_| Some(false) }, 0).is_empty());
        assert_eq!(t.due(&modes, &Now { minute: 480, wifi: Some("Uni"), devices: Some(&["x".into()]), open: &|a| Some(a.name == "Word") }, 1), [0, 1, 2, 3]);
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
