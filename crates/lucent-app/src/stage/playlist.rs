//! What Lucent keeps about a playlist, on this PC only: the name typed for it, and the songs not to play in it again.
//! Kernl says which playlist plays, but neither its name nor a way to take a song out: such a song is passed when it
//! starts, and stays in the playlist.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use lucent_core::host::HostRef;
use lucent_core::providers::queue::{self, Playlist};
use lucent_core::win32::media_smtc::{self, MediaCommand, MediaState};
use serde_json::{Value, json};

use crate::widgets::act::lyrics_key;

const KEY: &str = "stage_playlists";
/// Songs passed in a minute at most: a playlist with nothing left to play must not turn forever.
const PASSES: usize = 10;

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
struct Song {
    title: String,
    artist: String,
}

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct Kept {
    name: String,
    never: Vec<Song>,
}

impl Kept {
    fn passes(&self, song: &str) -> bool {
        self.never.iter().any(|s| lyrics_key(&s.artist, &s.title) == song)
    }
}

type All = BTreeMap<String, Kept>;

fn load(host: &HostRef) -> All {
    host.db().kv_get(KEY).and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default()
}

/// The playlist as the page shows it.
pub fn shown(host: &HostRef, p: &Playlist) -> Value {
    let kept = load(host).remove(&p.id).unwrap_or_default();
    json!({ "id": p.id, "cover": p.cover, "name": kept.name, "never": kept.never })
}

/// What the page asked: `name`, `never` or `again`, about the playlist and the song in `arg`.
pub fn change(host: &HostRef, what: &str, arg: &str) -> Result<(), String> {
    static ONE: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
    let _one = ONE.lock();
    let mut all = load(host);
    edit(&mut all, what, &serde_json::from_str(arg).map_err(|e| e.to_string())?).ok_or("not a playlist")?;
    host.db().kv_set(KEY, &json!(all).to_string()).map_err(|e| e.to_string())
}

fn edit(all: &mut All, what: &str, arg: &Value) -> Option<()> {
    let id = arg["id"].as_str().filter(|id| id.starts_with("kernl:") && id.len() <= 100)?;
    let kept = all.entry(id.to_string()).or_default();
    if what == "name" {
        kept.name = arg["name"].as_str()?.trim().chars().take(60).collect();
    } else {
        let song: Song = serde_json::from_value(arg.clone()).ok()?;
        let key = lyrics_key(&song.artist, &song.title);
        kept.never.retain(|s| lyrics_key(&s.artist, &s.title) != key);
        if what == "never" {
            kept.never.insert(0, song);
        }
    }
    if *kept == Kept::default() {
        all.remove(id);
    }
    Some(())
}

/// `m` just started: on to the next one if it is not to play in this playlist. On a thread of its own: it may wait.
/// shortcut: going back over such a song comes forward again; remember the direction if someone minds.
pub fn pass(host: &HostRef, m: &MediaState) {
    let song = lyrics_key(&m.artist, &m.title);
    if !load(host).values().any(|k| k.passes(&song)) {
        return;
    }
    // Kernl writes down where it is a few seconds late.
    for _ in 0..15 {
        let now = media_smtc::latest();
        if lyrics_key(&now.artist, &now.title) != song {
            return;
        }
        if let Some(p) = queue::playlist(&now, true).filter(|_| now.status == "Playing") {
            if load(host).get(&p.id).is_some_and(|k| k.passes(&song)) && may_pass(Instant::now()) {
                if let Err(e) = media_smtc::send(MediaCommand::Next) {
                    eprintln!("lucent-obsidian: pass: {e}");
                }
            }
            return;
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

fn may_pass(now: Instant) -> bool {
    static LAST: parking_lot::Mutex<Vec<Instant>> = parking_lot::Mutex::new(Vec::new());
    let mut last = LAST.lock();
    last.retain(|at| now.duration_since(*at) < Duration::from_secs(60));
    let may = last.len() < PASSES;
    if may {
        last.push(now);
    }
    may
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_playlist_keeps_its_name_and_the_songs_to_pass() {
        let mut all = All::new();
        let song = json!({ "id": "kernl:pl_a", "title": "SELECT", "artist": "Gazo" });
        edit(&mut all, "name", &json!({ "id": "kernl:pl_a", "name": "  Rap FR  " })).unwrap();
        edit(&mut all, "never", &song).unwrap();
        edit(&mut all, "never", &song).unwrap();
        let kept = &all["kernl:pl_a"];
        assert_eq!((kept.name.as_str(), kept.never.len()), ("Rap FR", 1), "once, however often it is asked");
        assert!(kept.passes(&lyrics_key("GAZO", "select")) && !kept.passes(&lyrics_key("Gazo", "KAT")));
        let read: All = serde_json::from_str(&json!(all).to_string()).unwrap();
        assert_eq!(read, all);
        edit(&mut all, "again", &song).unwrap();
        assert!(all["kernl:pl_a"].never.is_empty());
        edit(&mut all, "name", &json!({ "id": "kernl:pl_a", "name": "" })).unwrap();
        assert!(all.is_empty(), "nothing left to keep");
        assert_eq!(edit(&mut all, "name", &json!({ "id": "other", "name": "x" })), None);
        assert!(all.is_empty());
    }

    #[test]
    fn a_playlist_with_nothing_left_stops_turning() {
        let now = Instant::now();
        assert_eq!((0..30).filter(|_| may_pass(now)).count(), PASSES);
        assert!(may_pass(now + Duration::from_secs(61)));
    }
}
