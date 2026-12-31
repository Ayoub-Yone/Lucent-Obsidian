//! What a music app plays next. Windows does not say, so each app's own way is used: Liner, Kernl and Deezer keep their queue
//! in a file, Spotify the playlist it plays, YouTube Music has it in the tab's address. Only those entries are read, never
//! an account or a cookie, and a queue without the playing song in it is no answer.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::lyrics;
use crate::search::fold;
use crate::win32::media_smtc::MediaState;

/// Songs kept on each side of the playing one.
const REACH: usize = 20;

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize)]
pub struct Track {
    pub title: String,
    pub artist: String,
    /// An https address.
    pub cover: Option<String>,
}

/// Both from the playing song outwards.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize)]
pub struct Queue {
    pub past: Vec<Track>,
    pub next: Vec<Track>,
}

pub async fn around(m: &MediaState) -> Option<Queue> {
    let app = m.source_app.to_ascii_lowercase();
    if m.is_liner {
        let (list, at) = tokio::task::spawn_blocking(liner).await.ok()??;
        split(&list, at, m)
    } else if by_kernl(m) {
        let (list, at) = tokio::task::spawn_blocking(kernl).await.ok()??;
        split(&list, at, m)
    } else if app.contains("deezer") {
        deezer(m).await
    } else if app.contains("spotify") {
        // Its shuffled order is written nowhere: nothing rather than a wrong song.
        if m.shuffle == Some(true) { None } else { spotify(m).await }
    } else {
        youtube_music(m).await
    }
}

fn same_artist(a: &str, b: &str) -> bool {
    let (a, b) = (fold(a), fold(b));
    a.is_empty() || b.is_empty() || a.contains(&b) || b.contains(&a) || a.split(',').any(|a| b.contains(a.trim()))
}

/// Whether this PC has a player that starts a song from its address: Kernl.
#[cfg(windows)]
pub fn plays_links() -> bool {
    use windows::Win32::System::Registry::{HKEY_CLASSES_ROOT, RRF_RT_REG_SZ, RegGetValueW};
    use windows::core::w;
    unsafe { RegGetValueW(HKEY_CLASSES_ROOT, w!("kernl"), w!("URL Protocol"), RRF_RT_REG_SZ, None, None, None) }.is_ok()
}

#[cfg(not(windows))]
pub fn plays_links() -> bool {
    false
}

/// The address that makes Kernl play this song, open or not: its number is in Kernl's own queue, else YouTube Music's
/// public search has it (the same numbers).
pub async fn link(title: &str, artist: &str) -> Option<String> {
    let kept = tokio::task::spawn_blocking(kernl_session).await.ok()?;
    let mut id = kept.and_then(|v| number(kept_songs(&v), title, artist));
    if id.is_none() {
        // « params »: songs only, no video.
        let body = json!({ "context": { "client": { "clientName": "WEB_REMIX", "clientVersion": "1.20250101.01.00", "hl": "en" } }, "query": format!("{artist} {title}"), "params": "EgWKAQIIAWoKEAkQBRAKEAMQBA==" });
        let res = lyrics::client().ok()?.post("https://music.youtube.com/youtubei/v1/search?prettyPrint=false").json(&body).send().await.ok()?;
        let mut list = Vec::new();
        results(&res.error_for_status().ok()?.json().await.ok()?, &mut list);
        id = number(list, title, artist);
    }
    Some(format!("kernl://track?id={}", id?))
}

/// (number, title, artist) of the songs in Kernl's queue.
fn kept_songs(v: &Value) -> Vec<(String, String, String)> {
    let list = v.pointer("/state/queue").and_then(Value::as_array);
    list.into_iter().flatten().map(|t| (word(t, "/id"), word(t, "/title"), word(t, "/artists"))).collect()
}

/// The same from a page of search results.
fn results(v: &Value, out: &mut Vec<(String, String, String)>) {
    match v {
        Value::Object(o) => {
            if let Some(r) = o.get("musicResponsiveListItemRenderer") {
                let column = |i: usize| word(r, &format!("/flexColumns/{i}/musicResponsiveListItemFlexColumnRenderer/text/runs/0/text"));
                out.push((word(r, "/playlistItemData/videoId"), column(0), column(1)));
            }
            o.values().for_each(|v| results(v, out));
        }
        Value::Array(a) => a.iter().for_each(|v| results(v, out)),
        _ => {}
    }
}

/// The number of that very song: another one of the same artist is no answer. It goes into an address.
fn number(list: Vec<(String, String, String)>, title: &str, artist: &str) -> Option<String> {
    let title = fold(title);
    let safe = |id: &str| !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    list.into_iter().find(|(id, t, a)| safe(id) && fold(t) == title && same_artist(a, artist)).map(|s| s.0)
}

/// The two sides of the playing song, found by its title: of several, the one nearest to where the app says it is.
fn split(list: &[Track], at: usize, m: &MediaState) -> Option<Queue> {
    let title = fold(&m.title);
    let i = (0..list.len()).filter(|&i| fold(&list[i].title) == title).min_by_key(|&i| (!same_artist(&list[i].artist, &m.artist), i.abs_diff(at)))?;
    Some(Queue { past: list[..i].iter().rev().take(REACH).cloned().collect(), next: list[i + 1..].iter().take(REACH).cloned().collect() })
}

fn word(v: &Value, p: &str) -> String {
    v.pointer(p).and_then(Value::as_str).unwrap_or_default().replace('\u{a0}', " ")
}

fn https(url: String) -> Option<String> {
    url.starts_with("https://").then_some(url)
}

fn roaming() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(PathBuf::from)
}

fn liner() -> Option<(Vec<Track>, usize)> {
    session(&stored(&roaming()?.join("@liner/client/Local Storage/leveldb"), "file://", "liner_player_session_v2", "")?)
}

/// Kernl plays in a WebView2: Windows only knows it under the engine's name, which any app may bear.
fn kernl() -> Option<(Vec<Track>, usize)> {
    session(&kernl_session()?)
}

fn kernl_session() -> Option<Value> {
    let dir = PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("com.kernl.desktop/EBWebView/Default/Local Storage/leveldb");
    stored(&dir, "http://tauri.localhost", "kernl_player_session_v2", "")
}

#[derive(Clone, Debug, PartialEq)]
pub struct Playlist {
    pub id: String,
    /// An https address.
    pub cover: Option<String>,
}

/// The playlist `m` plays from. Only Kernl tells, by its id, without its name. `now`: only if the app says it is at this
/// song, or right beside it. It writes that a few seconds late, and another playlist may have the song too. Reads files.
pub fn playlist(m: &MediaState, now: bool) -> Option<Playlist> {
    by_kernl(m).then(kernl_session)?.and_then(|v| playing_from(&v, m, now))
}

fn playing_from(v: &Value, m: &MediaState, now: bool) -> Option<Playlist> {
    let (list, at) = session(v)?;
    let near = if now { list.get(at.saturating_sub(1)..(at + 2).min(list.len()))? } else { &list[..] };
    split(near, at, m)?;
    let id = word(v, "/state/playbackContext").strip_prefix("playlist:").filter(|id| !id.is_empty()).map(|id| format!("kernl:{id}"))?;
    Some(Playlist { id, cover: https(word(v, "/state/playbackContextCover")) })
}

/// Whether Kernl may be what plays `m`.
pub fn by_kernl(m: &MediaState) -> bool {
    let app = m.source_app.to_ascii_lowercase();
    app.contains("msedgewebview2") || app.contains("kernl")
}

/// The shortcut that likes the playing song, in the only player that has one for the whole PC: Kernl, as set there.
pub fn like_shortcut(m: &MediaState) -> Option<String> {
    let file = by_kernl(m).then(roaming)??.join("com.kernl.desktop/overlay-settings.json");
    wanted(&serde_json::from_slice(&std::fs::read(file).ok()?).ok()?)
}

fn wanted(v: &Value) -> Option<String> {
    let keys = word(v, "/likeShortcut");
    (v["enabled"] == true && crate::win32::desktops::keys(&keys).is_some()).then_some(keys)
}

fn session(v: &Value) -> Option<(Vec<Track>, usize)> {
    let list = v.pointer("/state/queue")?.as_array()?;
    let list = list.iter().map(|t| Track { title: word(t, "/title"), artist: word(t, "/artists"), cover: https(word(t, "/coverUrl")) }).collect();
    Some((list, v.pointer("/state/currentIndex").and_then(Value::as_u64).unwrap_or(0) as usize))
}

async fn get(client: &reqwest::Client, url: &str) -> Option<String> {
    client.get(url).send().await.ok()?.error_for_status().ok()?.text().await.ok()
}

/// Deezer keeps numbers only: their names come from its public catalogue, asked once each.
async fn deezer(m: &MediaState) -> Option<Queue> {
    static KNOWN: parking_lot::Mutex<Option<HashMap<u64, Track>>> = parking_lot::Mutex::new(None);
    let v = tokio::task::spawn_blocking(|| stored(&roaming()?.join("Deezer/Local Storage/leveldb"), "file://", "com.deezer.kmp.queue.", ".queueSync")).await.ok()??;
    let at = v.pointer("/metadata/queuePosition").and_then(Value::as_u64).unwrap_or(0) as usize;
    let ids: Vec<u64> = v.pointer("/trackList/queueTrackList")?.as_array()?.iter().filter_map(|t| word(t, "/playableId").parse().ok()).collect();
    let from = at.saturating_sub(REACH).min(ids.len());
    let client = lyrics::client().ok()?;
    let mut list = Vec::new();
    for &id in ids[from..].iter().take(2 * REACH + 1) {
        let known = KNOWN.lock().as_ref().and_then(|k| k.get(&id).cloned());
        let track = match known {
            Some(t) => t,
            None => {
                let v: Value = serde_json::from_str(&get(&client, &format!("https://api.deezer.com/track/{id}")).await?).ok()?;
                let t = Track { title: word(&v, "/title"), artist: word(&v, "/artist/name"), cover: https(word(&v, "/album/cover_medium")) };
                KNOWN.lock().get_or_insert_default().insert(id, t.clone());
                t
            }
        };
        list.push(track);
    }
    split(&list, at - from, m)
}

/// The playlist or album Spotify last wrote it was playing, from the page it offers for embedding.
async fn spotify(m: &MediaState) -> Option<Queue> {
    static KNOWN: parking_lot::Mutex<(String, Vec<Track>)> = parking_lot::Mutex::new((String::new(), Vec::new()));
    let of = tokio::task::spawn_blocking(spotify_context).await.ok()??;
    let known = { Some(KNOWN.lock().clone()).filter(|k| k.0 == of).map(|k| k.1) };
    let list = match known {
        Some(l) => l,
        None => {
            let l = embedded(&get(&lyrics::client().ok()?, &format!("https://open.spotify.com/embed/{of}")).await?)?;
            *KNOWN.lock() = (of, l.clone());
            l
        }
    };
    split(&list, 0, m)
}

fn embedded(page: &str) -> Option<Vec<Track>> {
    let from = page.find("__NEXT_DATA__")?;
    let data = page[from..].split_once('>')?.1.split_once("</script>")?.0;
    let v: Value = serde_json::from_str(data).ok()?;
    let list = v.pointer("/props/pageProps/state/data/entity/trackList")?.as_array()?;
    Some(list.iter().map(|t| Track { title: word(t, "/title"), artist: word(t, "/subtitle"), cover: None }).collect())
}

/// "playlist/<id>" or "album/<id>".
fn spotify_context() -> Option<String> {
    let mut homes = vec![roaming()?.join("Spotify")];
    let packages = PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("Packages");
    for p in std::fs::read_dir(packages).into_iter().flatten().flatten().filter(|p| p.file_name().to_string_lossy().starts_with("SpotifyAB.")) {
        homes.extend(["LocalState/Spotify", "LocalCache/Roaming/Spotify", "LocalCache/Spotify"].map(|d| p.path().join(d)));
    }
    let users = homes.iter().filter_map(|h| std::fs::read_dir(h.join("Users")).ok()).flatten().flatten();
    let file = users.map(|u| u.path().join("context_player_state_restore")).filter_map(|f| Some((f.metadata().ok()?.modified().ok()?, f))).max()?.1;
    context(&std::fs::read(file).ok()?)
}

fn context(state: &[u8]) -> Option<String> {
    let after = |from: usize, what: &[u8]| state[from..].windows(what.len()).position(|w| w == what).map(|i| from + i + what.len());
    let at = after(0, b"context_uri")?;
    let (kind, at) = ["playlist", "album"].iter().filter_map(|k| Some((*k, after(at, format!("spotify:{k}:").as_bytes())?))).min_by_key(|k| k.1)?;
    let id: String = state[at..].iter().map(|&b| b as char).take_while(char::is_ascii_alphanumeric).take(22).collect();
    (id.len() == 22).then(|| format!("{kind}/{id}"))
}

/// The tab says which song of which list plays; YouTube Music's own page call gives that list.
/// shortcut: the tab must be the one in front in its window; an extension would be needed to see the others.
async fn youtube_music(m: &MediaState) -> Option<Queue> {
    static KNOWN: parking_lot::Mutex<(String, Vec<Track>)> = parking_lot::Mutex::new((String::new(), Vec::new()));
    let url = tokio::task::spawn_blocking(crate::win32::screen_time::youtube_music_url).await.ok()?;
    let known = KNOWN.lock().clone();
    let Some((video, of)) = url.as_deref().and_then(tab) else { return split(&known.1, 0, m) };
    if known.0 == of {
        if let Some(q) = split(&known.1, 0, m) {
            return Some(q);
        }
    }
    let body = json!({ "context": { "client": { "clientName": "WEB_REMIX", "clientVersion": "1.20250101.01.00", "hl": "en" } }, "videoId": video, "playlistId": of, "isAudioOnly": true });
    let res = lyrics::client().ok()?.post("https://music.youtube.com/youtubei/v1/next?prettyPrint=false").json(&body).send().await.ok()?;
    let mut list = Vec::new();
    panel(&res.error_for_status().ok()?.json().await.ok()?, &mut list);
    *KNOWN.lock() = (of, list.clone());
    split(&list, 0, m)
}

/// The song and the list of a YouTube Music address.
fn tab(url: &str) -> Option<(String, String)> {
    let query = url.trim_start_matches("https://").strip_prefix("music.youtube.com/watch?")?;
    let part = |name: &str| {
        let v = query.split(['&', '#']).find_map(|p| p.strip_prefix(name)?.strip_prefix('='))?;
        (!v.is_empty() && v.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')).then(|| v.to_string())
    };
    Some((part("v")?, part("list")?))
}

fn panel(v: &Value, out: &mut Vec<Track>) {
    match v {
        Value::Object(o) => {
            if let Some(r) = o.get("playlistPanelVideoRenderer") {
                let cover = r.pointer("/thumbnail/thumbnails").and_then(Value::as_array).and_then(|t| t.last()).map(|t| word(t, "/url"));
                out.push(Track { title: word(r, "/title/runs/0/text"), artist: word(r, "/longBylineText/runs/0/text"), cover: cover.and_then(https) });
            }
            // « counterpart »: the same song again, as its video.
            o.iter().filter(|(k, _)| *k != "counterpart").for_each(|(_, v)| panel(v, out));
        }
        Value::Array(a) => a.iter().for_each(|v| panel(v, out)),
        _ => {}
    }
}

// ---- Chromium's Local Storage: LevelDB, read and never written. Anything unexpected ends the search, nothing panics.

/// The newest value of the page's entry named `start`…`end`.
fn stored(dir: &Path, origin: &str, start: &str, end: &str) -> Option<Value> {
    let from = [b"_", origin.as_bytes(), b"\0\x01", start.as_bytes()].concat();
    let ours = |k: &[u8]| k.starts_with(&from) && k.ends_with(end.as_bytes());
    let mut best: Option<(u64, Vec<u8>)> = None;
    for f in std::fs::read_dir(dir).ok()?.flatten().map(|f| f.path()) {
        let Some(kind) = f.extension().and_then(|e| e.to_str()).filter(|e| matches!(*e, "ldb" | "log")) else { continue };
        let Ok(bytes) = std::fs::read(&f) else { continue };
        let mut keep = |k: &[u8], seq: u64, v: &[u8]| {
            if ours(k) && best.as_ref().is_none_or(|b| b.0 <= seq) {
                best = Some((seq, v.to_vec()));
            }
        };
        if kind == "log" {
            for r in records(&bytes) {
                let _ = batch(&r, &mut keep);
            }
        } else {
            let _ = table(&bytes, &from, &mut keep);
        }
    }
    let (_, v) = best?;
    let text = match v.split_first()? {
        (0, t) => String::from_utf16_lossy(&t.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect::<Vec<_>>()),
        (1, t) => t.iter().map(|&b| b as char).collect(),
        _ => return None,
    };
    serde_json::from_str(&text).ok()
}

fn varint(b: &mut &[u8]) -> Option<usize> {
    let mut v = 0u64;
    for shift in (0..35).step_by(7) {
        let (&c, rest) = b.split_first()?;
        *b = rest;
        v |= ((c & 127) as u64) << shift;
        if c < 128 {
            return usize::try_from(v).ok();
        }
    }
    None
}

fn take<'a>(b: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
    let (a, rest) = b.split_at_checked(n)?;
    *b = rest;
    Some(a)
}

/// The log's records, put back together from their 32 KB pages.
fn records(b: &[u8]) -> Vec<Vec<u8>> {
    let (mut out, mut part) = (Vec::new(), Vec::new());
    for mut page in b.chunks(32768) {
        while let Some(h) = take(&mut page, 7) {
            let Some(data) = take(&mut page, u16::from_le_bytes([h[4], h[5]]) as usize) else { break };
            match h[6] {
                1 => out.push(data.to_vec()),
                2 => part = data.to_vec(),
                3 => part.extend(data),
                4 => {
                    part.extend(data);
                    out.push(std::mem::take(&mut part));
                }
                _ => break,
            }
        }
    }
    out
}

fn batch(mut r: &[u8], keep: &mut impl FnMut(&[u8], u64, &[u8])) -> Option<()> {
    let mut seq = u64::from_le_bytes(take(&mut r, 8)?.try_into().ok()?);
    take(&mut r, 4)?;
    while let Some(kind) = take(&mut r, 1) {
        let n = varint(&mut r)?;
        let key = take(&mut r, n)?;
        let value = if kind[0] == 1 { let n = varint(&mut r)?; take(&mut r, n)? } else { &[] };
        keep(key, seq, value);
        seq += 1;
    }
    Some(())
}

/// Only the blocks that can hold a key starting with `from`.
fn table(b: &[u8], from: &[u8], keep: &mut impl FnMut(&[u8], u64, &[u8])) -> Option<()> {
    let mut foot = b.get(b.len().checked_sub(48)?..)?;
    for _ in 0..2 {
        varint(&mut foot)?;
    }
    for (last, at) in entries(&block(b, &mut foot)?)? {
        if last.as_slice() < from {
            continue;
        }
        for (k, v) in entries(&block(b, &mut at.as_slice())?)? {
            let (key, seq) = k.split_at_checked(k.len().checked_sub(8)?)?;
            keep(key, u64::from_le_bytes(seq.try_into().ok()?) >> 8, &v);
        }
        if !last.starts_with(from) {
            break;
        }
    }
    Some(())
}

fn block(b: &[u8], at: &mut &[u8]) -> Option<Vec<u8>> {
    let (from, len) = (varint(at)?, varint(at)?);
    let data = b.get(from..from.checked_add(len)?)?;
    match b.get(from + len)? {
        0 => Some(data.to_vec()),
        1 => snappy(data),
        _ => None,
    }
}

type Entry = (Vec<u8>, Vec<u8>);

fn entries(b: &[u8]) -> Option<Vec<Entry>> {
    let (rest, n) = b.split_last_chunk::<4>()?;
    let mut rest = rest.get(..rest.len().checked_sub(4 * u32::from_le_bytes(*n) as usize)?)?;
    let (mut out, mut key) = (Vec::new(), Vec::new());
    while !rest.is_empty() {
        let (shared, own, value) = (varint(&mut rest)?, varint(&mut rest)?, varint(&mut rest)?);
        key.truncate(shared);
        key.extend(take(&mut rest, own)?);
        out.push((key.clone(), take(&mut rest, value)?.to_vec()));
    }
    Some(out)
}

fn snappy(mut b: &[u8]) -> Option<Vec<u8>> {
    let size = varint(&mut b).filter(|&n| n <= 64 << 20)?;
    let mut out = Vec::with_capacity(size);
    let number = |b: &mut &[u8], n: usize| Some(take(b, n)?.iter().rev().fold(0usize, |v, &c| v << 8 | c as usize));
    while let Some(&[tag]) = take(&mut b, 1) {
        let high = (tag >> 2) as usize;
        let (len, back) = match tag & 3 {
            0 => {
                let len = if high < 60 { high } else { number(&mut b, high - 59)? } + 1;
                out.extend(take(&mut b, len)?);
                continue;
            }
            1 => ((high & 7) + 4, (tag as usize >> 5) << 8 | number(&mut b, 1)?),
            2 => (high + 1, number(&mut b, 2)?),
            _ => (high + 1, number(&mut b, 4)?),
        };
        let start = out.len().checked_sub(back).filter(|_| back > 0 && out.len() + len <= size)?;
        for i in start..start + len {
            out.push(out[i]);
        }
    }
    (out.len() == size).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(title: &str, artist: &str) -> Track {
        Track { title: title.into(), artist: artist.into(), cover: None }
    }

    #[test]
    fn the_playing_song_splits_its_queue() {
        let list = [track("A", "x"), track("B", "y"), track("A", "z"), track("C", "x")];
        let m = MediaState { title: "a".into(), artist: "Z".into(), ..Default::default() };
        let q = split(&list, 0, &m).unwrap();
        assert_eq!((q.past[0].title.as_str(), q.past.len(), q.next[0].title.as_str()), ("B", 2, "C"), "nearest first on both sides");
        assert_eq!(split(&list, 0, &MediaState { title: "D".into(), ..Default::default() }), None, "another queue than what plays");
    }

    #[test]
    fn the_playlist_is_the_playing_songs() {
        let songs: Vec<Value> = ["A", "B", "C", "D"].iter().map(|t| json!({ "title": t, "artists": "x" })).collect();
        let v = json!({ "state": { "queue": songs, "currentIndex": 0, "playbackContext": "playlist:pl_1", "playbackContextCover": "https://a/b" } });
        let of = |title: &str, now| playing_from(&v, &MediaState { title: title.into(), artist: "x".into(), ..Default::default() }, now);
        let p = Playlist { id: "kernl:pl_1".into(), cover: Some("https://a/b".into()) };
        assert_eq!([of("A", true), of("B", true), of("D", false)], [Some(p.clone()), Some(p.clone()), Some(p)]);
        assert_eq!([of("D", true), of("E", false)], [None, None], "far from where the app is; not in it");
        let mut album = v.clone();
        album["state"]["playbackContext"] = json!("album:1");
        assert_eq!(playing_from(&album, &MediaState { title: "A".into(), ..Default::default() }, false), None);
    }

    #[test]
    fn a_log_gives_its_newest_value_and_broken_files_nothing() {
        let dir = std::env::temp_dir().join(format!("lucent-queue-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let key = b"_file://\0\x01liner_x";
        let mut log = Vec::new();
        for (seq, json) in [(7u64, "{\"n\":2}"), (3, "{\"n\":1}")] {
            let mut r = [&seq.to_le_bytes()[..], &[1, 0, 0, 0, 1, key.len() as u8], key, &[json.len() as u8 + 1, 1], json.as_bytes()].concat();
            log.extend([&[0; 4][..], &(r.len() as u16).to_le_bytes(), &[1]].concat());
            log.append(&mut r);
        }
        std::fs::write(dir.join("1.log"), log).unwrap();
        std::fs::write(dir.join("2.ldb"), [255u8; 90]).unwrap();
        let v = stored(&dir, "file://", "liner_x", "");
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(v, Some(json!({ "n": 2 })));
    }

    #[test]
    fn packed_blocks_unpack_and_bad_ones_do_not_panic() {
        // "abcd", then six bytes from four back.
        assert_eq!(snappy(&[10, 3 << 2, b'a', b'b', b'c', b'd', 5 << 2 | 2, 4, 0]).as_deref(), Some(&b"abcdabcdab"[..]));
        assert_eq!(snappy(&[10, 5 << 2 | 2, 4, 0]), None, "from before the start");
        assert_eq!(snappy(&[10, 60 << 2]), None);
    }

    #[test]
    fn only_a_shortcut_that_can_be_pressed_likes() {
        let of = |enabled: bool, keys: &str| wanted(&json!({ "enabled": enabled, "likeShortcut": keys }));
        assert_eq!(of(true, "Alt+Shift+L").as_deref(), Some("Alt+Shift+L"));
        assert_eq!(of(true, "CommandOrControl+F5").as_deref(), Some("CommandOrControl+F5"));
        for bad in [of(false, "Alt+Shift+L"), of(true, "L"), of(true, "Alt+Space"), of(true, "Alt+F99"), of(true, "")] {
            assert_eq!(bad, None);
        }
    }

    #[test]
    fn addresses_and_contexts() {
        assert_eq!(tab("music.youtube.com/watch?v=abc_-1&list=RDAMVMabc"), Some(("abc_-1".into(), "RDAMVMabc".into())));
        assert_eq!(tab("https://music.youtube.com/watch?v=abc"), None);
        assert_eq!(tab("https://example.com/music.youtube.com/watch?v=a&list=b"), None);
        assert_eq!(context(b"..context_uri\x12'spotify:playlist:37i9dQZF1F5p3rmiWPIYgZ\x0a").as_deref(), Some("playlist/37i9dQZF1F5p3rmiWPIYgZ"));
    }

    #[test]
    fn the_number_of_a_song_is_of_that_very_song() {
        let row = |id: &str, title: &str, artist: &str| {
            let column = |t: &str| json!({ "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": t }, { "text": " • " }] } } });
            json!({ "musicResponsiveListItemRenderer": { "playlistItemData": { "videoId": id }, "flexColumns": [column(title), column(artist)] } })
        };
        let mut list = Vec::new();
        results(&json!({ "contents": [row("aa", "Comme Toi", "Josman"), row("b&x=1", "Memento MORI", "Josman"), row("c_-1", "Memento MORI", "Josman")] }), &mut list);
        assert_eq!(number(list.clone(), "memento mori", "Josman").as_deref(), Some("c_-1"));
        assert_eq!(number(list.clone(), "Memento MORI", "Gazo"), None);
        assert_eq!(number(list, "Walking Trophy", "Josman"), None);
        let kept = json!({ "state": { "queue": [{ "id": "nhys3nF4ZDU", "title": "Reflections", "artists": "The Neighbourhood" }] } });
        assert_eq!(number(kept_songs(&kept), "Reflections", "The Neighbourhood").as_deref(), Some("nhys3nF4ZDU"));
    }

    /// `cargo test -p lucent-core live_link -- --ignored --nocapture`: two songs, one that Kernl's queue does not have.
    #[test]
    #[ignore]
    fn live_link() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        assert!(plays_links());
        for (title, artist) in [("Sweater Weather", "The Neighbourhood"), ("Memento MORI", "Josman")] {
            println!("{title}: {:?}", rt.block_on(link(title, artist)).unwrap());
        }
    }

    /// `cargo test -p lucent-core live_queue -- --ignored --nocapture`: this PC's own players and the public pages.
    #[test]
    #[ignore]
    fn live_queue() {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
        if let Some((list, at)) = liner() {
            println!("liner: {} songs, at {at}: {:?}", list.len(), list.get(at));
            let m = MediaState { title: list[at].title.clone(), artist: list[at].artist.clone(), is_liner: true, ..Default::default() };
            println!("  next {:?}", around(&m).await.unwrap().next.iter().take(4).map(|t| &t.title).collect::<Vec<_>>());
        }
        if let Some((list, at)) = kernl() {
            println!("kernl: {} songs, at {at}: {:?}", list.len(), list.get(at));
            let m = MediaState { title: list[at].title.clone(), artist: list[at].artist.clone(), source_app: "msedgewebview2.exe".into(), ..Default::default() };
            println!("  {:?}", playlist(&m, true));
            println!("  next {:?}", around(&m).await.unwrap().next.iter().take(4).map(|t| &t.title).collect::<Vec<_>>());
        }
        let d = stored(&roaming().unwrap().join("Deezer/Local Storage/leveldb"), "file://", "com.deezer.kmp.queue.", ".queueSync").unwrap();
        let id = word(&d, "/trackList/queueTrackList/2/playableId");
        let v: Value = serde_json::from_str(&get(&lyrics::client().unwrap(), &format!("https://api.deezer.com/track/{id}")).await.unwrap()).unwrap();
        let q = deezer(&MediaState { title: word(&v, "/title"), ..Default::default() }).await.unwrap();
        println!("deezer: past {}, next {}: {:?}", q.past.len(), q.next.len(), q.next.first());
        let of = spotify_context();
        println!("spotify: {of:?}");
        let page = get(&lyrics::client().unwrap(), &format!("https://open.spotify.com/embed/{}", of.unwrap())).await;
        println!("  {:?}", page.as_deref().and_then(embedded).map(|l| (l.len(), l.first().cloned())));
        let body = json!({ "context": { "client": { "clientName": "WEB_REMIX", "clientVersion": "1.20250101.01.00", "hl": "en" } }, "videoId": "dQw4w9WgXcQ", "playlistId": "RDAMVMdQw4w9WgXcQ", "isAudioOnly": true });
        let v = lyrics::client().unwrap().post("https://music.youtube.com/youtubei/v1/next?prettyPrint=false").json(&body).send().await.unwrap().json().await.unwrap();
        let mut l = Vec::new();
        panel(&v, &mut l);
        println!("youtube music: {}, {:?}", l.len(), l.get(1));
        });
    }
}
