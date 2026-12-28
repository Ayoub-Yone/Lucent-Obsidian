//! The services asked for a track's timed lyrics (all free, no account, no key), and the choice between their answers.
//! Each gets the track's artist, title, album and length, nothing else. LRCLIB alone lacks many known songs and turns
//! requests away when it is busy.

use std::io::Read;
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use tokio::time::Instant;

use super::lyrics::{self, Line};
use super::spotifast::{clean_artist, clean_title};
use crate::search::fold;

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Track {
    pub artist: String,
    pub title: String,
    pub album: String,
    /// 0 = the player does not say.
    pub secs: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, PartialOrd)]
enum Service {
    // The better timed ones first: the order breaks ties.
    LyricsPlus,
    Unison,
    Binimum,
    Lrcmux,
    Lrclib,
    /// LRCLIB by the title alone: the artist is often written another way (« Ноггано », « Noggano »).
    LrclibTitle,
    Kugou,
    Netease,
    /// Not a service: the song in another length (single, album, remaster). Only its words are of use.
    Edition,
}
use Service::*;

/// Asked together; the second ones only when no word is timed in the first.
const WAVES: [&[Service]; 2] = [&[LyricsPlus, Unison, Lrclib], &[Binimum, Lrcmux, LrclibTitle, Kugou, Netease]];

type Found = Vec<(Service, Vec<Line>)>;

/// Told the first lyrics that come, while the others are still asked: a song may start singing at once.
pub type Early<'a> = &'a (dyn Fn(&[Line]) + Send + Sync);

/// The best timed lyrics of a track. `known` is what the player itself has.
pub(super) async fn find(client: &reqwest::Client, track: &Track, known: Option<Vec<Line>>, early: Early<'_>) -> Result<Vec<Line>, String> {
    let mut failed = None;
    for named in names(track) {
        let (mut found, error) = gather(client, Arc::new(named), early).await;
        failed = failed.or(error);
        if !found.iter().any(|f| f.0 != Edition) {
            continue;
        }
        found.extend(known.map(|k| (Netease, k)));
        return Ok(settle(found));
    }
    match (known, failed) {
        (Some(known), _) => Ok(known),
        (None, Some(e)) => Err(e),
        _ => Ok(Vec::new()),
    }
}

async fn gather(client: &reqwest::Client, track: Arc<Track>, early: Early<'_>) -> (Found, Option<String>) {
    let (mut found, mut failed): (Found, _) = (Vec::new(), None);
    let mut told = false;
    for (n, wave) in WAVES.iter().enumerate() {
        let mut asked = tokio::task::JoinSet::new();
        for &service in *wave {
            let (client, track) = (client.clone(), track.clone());
            asked.spawn(async move { (service, ask(service, &client, &track).await) });
        }
        let mut until = Instant::now() + Duration::from_secs(if found.is_empty() { 8 } else { 4 });
        while let Ok(Some(answer)) = tokio::time::timeout_at(until, asked.join_next()).await {
            match answer {
                Ok((service, Ok(songs))) => found.extend(songs.into_iter().filter_map(|(mine, s)| match mine {
                    true => fits(&s, track.secs).then_some((service, s)),
                    false => timed(&s).then_some((Edition, s)),
                })),
                Ok((_, Err(e))) if n == 0 => failed = Some(e),
                _ => {}
            }
            if !told && found.iter().any(|f| f.0 != Edition) {
                told = true;
                early(&settle(found.clone()));
            }
            if ready(&found) {
                // The others are only there to compare: they get a moment, not the song's first verse.
                until = until.min(Instant::now() + Duration::from_millis(1500));
            }
        }
        if ready(&found) || timed(&settle(found.clone())) {
            break;
        }
    }
    (found, failed)
}

/// Timed words of this very length are there.
fn ready(found: &Found) -> bool {
    found.iter().any(|f| f.0 != Edition && timed(&f.1))
}

/// The songs a service has, each with « it has the track's length » (else it is another edition).
async fn ask(service: Service, client: &reqwest::Client, t: &Track) -> Result<Vec<(bool, Vec<Line>)>, String> {
    let secs = t.secs.to_string();
    let (artist, title) = (t.artist.as_str(), t.title.as_str());
    let one = |lines: Vec<Line>| if lines.is_empty() { Vec::new() } else { vec![(true, lines)] };
    Ok(match service {
        Edition => Vec::new(),
        Lrclib | LrclibTitle => {
            let artist = if service == Lrclib { artist } else { "" };
            let mut hits = lyrics::hits(client, artist, title).await;
            // Often busy for a second. Its words are nearly the only ones for Russian songs.
            for wait in [700, 1800] {
                if hits.is_err() {
                    tokio::time::sleep(Duration::from_millis(wait)).await;
                    hits = lyrics::hits(client, artist, title).await;
                }
            }
            let mut hits = hits?;
            if service == LrclibTitle {
                hits.retain(|h| t.is(text(&h["trackName"]), text(&h["artistName"]), None));
            }
            let mine = lyrics::ranked(&hits, &t.album, t.secs);
            let worded = hits.iter().filter(|h| h["hasWordSync"] == true && !mine.contains(h));
            let others = worded.filter(|h| t.is(text(&h["trackName"]), text(&h["artistName"]), None)).take(3);
            mine.iter().take(4).map(|h| (true, lyrics::lines(h))).chain(others.map(|h| (false, lyrics::lines(h)))).collect()
        }
        Lrcmux => {
            // 45 songs an hour each, 10 at once: asked last, a refusal is not an error.
            let q = [("artist", artist), ("title", title), ("album", &t.album), ("duration", &secs), ("level", "word"), ("format", "json")];
            let v = json(client.get("https://api.lrcmux.dev/get").query(&q)).await?;
            let k = &v["track"];
            if !t.is(text(&k["title"]), text(&k["artist"]), k["duration"].as_i64().map(|s| s * 1000)) {
                return Ok(Vec::new());
            }
            one(lrcmux(&v))
        }
        LyricsPlus => {
            // shortcut: a volunteer's server; run our own copy of it (it is open source) if Lucent gets many users.
            let mut q = vec![("title", title), ("artist", artist), ("album", t.album.as_str())];
            if t.secs > 0 {
                q.push(("duration", &secs));
            }
            let v = json(client.get("https://lyricsplus.binimum.org/v2/lyrics/get").query(&q)).await?;
            let m = &v["metadata"];
            let named = (text(&m["title"]), text(&m["artist"]));
            if !t.is(named.0, named.1, None) {
                return Ok(Vec::new());
            }
            // It may be the end of the words instead of the song's: a little short is no other cut.
            let ms = clock(text(&m["totalDuration"])).filter(|ms| !(0..=12_000).contains(&(t.secs * 1000 - ms)));
            vec![(t.is(named.0, named.1, ms), lyrics_plus(&v))]
        }
        Unison => {
            let v = json(client.get("https://unison.boidu.dev/lyrics").query(&[("song", title), ("artist", artist), ("duration", &secs)])).await?;
            let d = &v["data"];
            if !t.is(text(&d["song"]), text(&d["artist"]), d["duration"].as_f64().map(|s| (s * 1000.0) as i64)) {
                return Ok(Vec::new());
            }
            let words = text(&d["lyrics"]);
            one(if words.trim_start().starts_with('<') { ttml(words) } else { lyrics::parse_lrc(words) })
        }
        Binimum => {
            let v = json(client.get("https://lyrics-api.binimum.org/").query(&[("track", title), ("artist", artist), ("duration", &secs)])).await?;
            let hits = v["results"].as_array().into_iter().flatten();
            let mine = hits.filter(|h| t.is(text(&h["track_name"]), text(&h["artist_name"]), h["duration"].as_i64().map(|s| s * 1000)));
            let Some(hit) = mine.min_by_key(|h| h["timing_type"] != "word") else { return Ok(Vec::new()) };
            let url = text(&hit["lyricsUrl"]);
            // An address from outside: only the one place it is known to give.
            if !url.starts_with("https://lrc.red/") {
                return Ok(Vec::new());
            }
            let res = client.get(url).send().await.and_then(|r| r.error_for_status()).map_err(|e| e.to_string())?;
            one(ttml(&res.text().await.map_err(|e| e.to_string())?))
        }
        Kugou => {
            let (words, ms) = (format!("{artist} - {title}"), (t.secs * 1000).to_string());
            let q = [("ver", "1"), ("man", "yes"), ("client", "mobi"), ("keyword", &words), ("duration", &ms), ("hash", "")];
            let v = json(client.get("https://krcs.kugou.com/search").query(&q)).await?;
            let mut hits = v["candidates"].as_array().into_iter().flatten();
            let Some(hit) = hits.find(|h| t.is(text(&h["song"]), text(&h["singer"]), h["duration"].as_i64())) else { return Ok(Vec::new()) };
            let q = [("ver", "1"), ("client", "pc"), ("id", text(&hit["id"])), ("accesskey", text(&hit["accesskey"])), ("fmt", "krc"), ("charset", "utf8")];
            let v = json(client.get("https://lyrics.kugou.com/download").query(&q)).await?;
            one(krc(text(&v["content"])).map(|s| no_credits(rows(&s, '<', '>', true), t)).unwrap_or_default())
        }
        Netease => {
            let words = format!("{artist} {title}");
            let v = json(client.get("https://music.163.com/api/search/get").query(&[("s", words.as_str()), ("type", "1"), ("limit", "10")])).await?;
            let mut hits = v["result"]["songs"].as_array().into_iter().flatten();
            let by = |h: &Value| h["artists"].as_array().into_iter().flatten().map(|a| text(&a["name"])).collect::<Vec<_>>().join(", ");
            let Some(id) = hits.find(|h| t.is(text(&h["name"]), &by(h), h["duration"].as_i64())).and_then(|h| h["id"].as_i64()) else {
                return Ok(Vec::new());
            };
            let id = id.to_string();
            let q = [("id", id.as_str()), ("cp", "false"), ("lv", "0"), ("kv", "0"), ("tv", "0"), ("rv", "0"), ("yv", "0"), ("ytv", "0"), ("yrv", "0")];
            let v = json(client.get("https://music.163.com/api/song/lyric/v1").query(&q)).await?;
            let words = rows(text(&v["yrc"]["lyric"]), '(', ')', false);
            one(no_credits(if words.is_empty() { lyrics::parse_lrc(text(&v["lrc"]["lyric"])) } else { words }, t))
        }
    })
}

/// A service's answer; « not found » is an empty one.
async fn json(req: reqwest::RequestBuilder) -> Result<Value, String> {
    let res = req.send().await.map_err(|e| e.to_string())?;
    if res.status().as_u16() == 404 {
        return Ok(Value::Null);
    }
    res.error_for_status().map_err(|e| e.to_string())?.json().await.map_err(|e| e.to_string())
}

fn text(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}

// ---- Is it this song? ----

fn key(s: &str) -> String {
    fold(s).replace('ё', "е").split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ")
}

/// A name in Latin letters, roughly: « Набиев » and « Nabiyev » are the same.
fn latin(s: &str) -> String {
    const FROM: &str = "абвгдежзийклмнопрстуфхцчшщъыьэюяіїє";
    const TO: [&str; 35] = [
        "a", "b", "v", "g", "d", "e", "z", "z", "i", "", "k", "l", "m", "n", "o", "p", "r", "s", "t", "u", "f", "k", "ts", "c", "s", "sc", "", "", "", "e",
        "u", "a", "i", "i", "e",
    ];
    let mut out = String::new();
    for c in s.chars().filter(|c| c.is_alphanumeric()) {
        let own = c.to_string();
        for l in FROM.chars().position(|f| f == c).map_or(own.as_str(), |n| TO[n]).replace('x', "ks").chars() {
            if !matches!(l, 'h' | 'j' | 'y') && !out.ends_with(l) {
                out.push(l);
            }
        }
    }
    out
}

impl Track {
    /// A service's hit is this very song: a search also gives others of the same name, or another cut whose words come
    /// at other times. `ms` is its length when known.
    fn is(&self, title: &str, artist: &str, ms: Option<i64>) -> bool {
        if ms.is_some_and(|ms| self.secs > 0 && ms > 0 && (ms - self.secs * 1000).abs() > 3500) {
            return false;
        }
        // One name in an alphabet we cannot compare is let through, not both. Cyrillic is read in Latin letters instead.
        let mixed = |a: &str, b: &str| !a.is_empty() && !b.is_empty() && a.is_ascii() != b.is_ascii();
        let russian = |s: &str| s.contains(|c| ('\u{400}'..='\u{4ff}').contains(&c));
        let other = |a: &str, b: &str| mixed(a, b) && !russian(a) && !russian(b);
        let core = |s: &str| {
            let s = clean_title(s);
            let head = key(s.split(['(', '[']).next().unwrap_or_default());
            if head.is_empty() { key(&s) } else { head }
        };
        let (a, b) = (core(&self.title), core(title));
        let alike = |a: &str, b: &str| !latin(a).is_empty() && mixed(a, b) && latin(a) == latin(b);
        let titled = !a.is_empty() && a.replace(' ', "") == b.replace(' ', "") || alike(&a, &b);
        let (x, y) = (format!(" {} ", key(&self.artist)), format!(" {} ", key(artist)));
        let one_of = |all: &str, some: &str| {
            let some = some.replace(" feat. ", ",").replace(" x ", ",");
            some.split([',', ';', '&', '/']).map(key).any(|p| !p.is_empty() && all.contains(&format!(" {p} ")))
        };
        let sung = one_of(&x, artist) || one_of(&y, &self.artist) || alike(x.trim(), y.trim());
        (titled && (sung || other(x.trim(), y.trim()))) || (sung && other(&a, &b))
    }
}

/// How to ask for a track, the most faithful first: as the player says it, then without what stores and videos add.
/// Browsers give « Artist - Title (Official Video) » by a channel.
fn names(t: &Track) -> Vec<Track> {
    const VIDEO: [&str; 21] =
        ["клип", "клипа", "премьера", "видео", "текст", "аудио", "официальное", "official", "officiel", "oficial", "ufficiale", "clip", "video", "audio", "lyric", "lyrics", "paroles", "letra", "visualizer", "visualiser", "prod"];
    let mut title = String::new();
    let mut rest = t.title.trim().split('|').next().unwrap_or_default();
    while let Some(open) = rest.find(['(', '[']) {
        let Some(len) = rest[open..].find([')', ']']) else { break };
        let inner = key(&rest[open..open + len]);
        let noise = inner.split(' ').any(|w| VIDEO.contains(&w));
        title.push_str(if noise { rest[..open].trim_end() } else { &rest[..open + len + 1] });
        rest = &rest[open + len + 1..];
    }
    title.push_str(rest);
    let title = title.trim();
    let artist = t.artist.trim().trim_end_matches("VEVO").trim_end_matches(" - Topic").trim();
    let mut out: Vec<Track> = Vec::new();
    let mut add = |artist: &str, title: &str| {
        let named = Track { artist: artist.trim().into(), title: title.trim().into(), ..t.clone() };
        if !named.artist.is_empty() && !named.title.is_empty() && !out.contains(&named) {
            out.push(named);
        }
    };
    let clean = |a: &str, b: &str| (clean_artist(a), clean_title(b));
    let parts = title.split_once(" - ").or_else(|| title.split_once(" – "));
    // The channel is the artist, or a label's: the title says it.
    if let Some((by, name)) = parts.filter(|p| key(artist).replace(' ', "") == key(p.0).replace(' ', "") || artist.is_empty() || t.artist.ends_with("VEVO")) {
        let (a, b) = clean(by, name);
        add(&a, &b);
    }
    add(artist, title);
    let (a, b) = clean(artist, title);
    add(&a, &b);
    let first = a.split(['&', '/']).next().unwrap_or_default();
    add(first, &b);
    if let Some((by, name)) = parts {
        let (a, b) = clean(by, name);
        add(&a, &b);
    }
    out
}

// ---- Which one ----

/// Most of its lines have their words timed.
fn timed(lines: &[Line]) -> bool {
    let sung = lines.iter().filter(|l| !l.1.is_empty());
    let (all, words) = sung.fold((0, 0), |(n, w), l| (n + 1, w + usize::from(!l.2.is_empty())));
    words * 2 > all
}

/// Lyrics that belong to a song of this length.
fn fits(lines: &[Line], secs: i64) -> bool {
    let last = lines.iter().rfind(|l| !l.1.is_empty());
    last.is_some_and(|l| secs <= 0 || l.0 <= (secs + 1) * 1000)
}

/// How much later (ms) the lines of `a` come than the same ones in `b`, when that is the same all along.
fn apart(a: &[Line], b: &[Line]) -> Option<i64> {
    let sung = |ls: &[Line]| ls.iter().map(|l| (l.0, key(&l.1))).filter(|l| !l.1.is_empty()).collect::<Vec<_>>();
    let b = sung(b);
    let mut by: Vec<i64> =
        sung(a).iter().filter_map(|(ms, t)| b.iter().filter(|o| o.1 == *t).map(|o| ms - o.0).min_by_key(|d| d.abs())).collect();
    if by.len() < 4 {
        return None;
    }
    by.sort_unstable();
    let middle = by[by.len() / 2];
    let mut off: Vec<i64> = by.iter().map(|d| (d - middle).abs()).collect();
    off.sort_unstable();
    (off[off.len() / 2] <= 400).then_some(middle)
}

/// Timed words before timed lines, then what the other services confirm: now and then one is seconds off, being timed on
/// the video or another master.
fn choose(found: Found) -> Vec<Line> {
    let votes = |me: usize| {
        let same = |(n, o): (usize, &(Service, Vec<Line>))| {
            // The same file served twice says nothing more.
            let copy = o.1.iter().map(|l| l.0).eq(found[me].1.iter().map(|l| l.0));
            n != me && !copy && apart(&found[me].1, &o.1).is_some_and(|d| d.abs() <= 600)
        };
        // Three agree: enough. More would only be LRCLIB's many versions of one file.
        found.iter().enumerate().filter(|f| same(*f)).count().min(2)
    };
    let ranked: Vec<(usize, usize)> = (0..found.len()).map(|n| (n, votes(n))).collect();
    // `rev`: the last maximum wins, so the first service does.
    let best = |words: bool| {
        let mut order: Vec<_> = ranked.iter().filter(|r| !words || timed(&found[r.0].1)).copied().collect();
        order.sort_by(|a, b| found[a.0].0.partial_cmp(&found[b.0].0).unwrap_or(std::cmp::Ordering::Equal));
        order.into_iter().rev().max_by_key(|r| r.1)
    };
    let Some(sure) = best(false) else { return Vec::new() };
    let pick = best(true).unwrap_or(sure);
    let mut lines = found[pick.0].1.clone();
    // Words nobody confirms, while the others agree on when the lines come: moved there.
    if pick.1 == 0 && sure.1 == 2 {
        let agreed = &found[sure.0].1;
        if let Some(late) = apart(&lines, agreed) {
            for l in &mut lines {
                l.0 -= late;
                l.2.iter_mut().for_each(|w| w.0 -= late);
            }
        } else {
            // Not off by the same all along: another cut. The lines agreed on take its words one by one.
            let mut with = agreed.clone();
            graft(&mut with, &words(&lines));
            if timed(&with) {
                lines = with;
            }
        }
    }
    // Listeners time lines up to half a second late; the label's own lines start on the voice. When those have no words,
    // the listener's lines come when they do.
    if matches!(found[pick.0].0, Lrclib | LrclibTitle | Kugou | Netease) {
        let label = found.iter().find(|f| matches!(f.0, LyricsPlus | Binimum) && !timed(&f.1));
        if let Some((_, label)) = label.filter(|l| apart(&lines, &l.1).is_some_and(|d| (-400..=900).contains(&d))) {
            pull(&mut lines, label);
        }
    }
    lines
}

/// Moves each line to where the same one starts in `label`; one that is written otherwise moves like those around it.
fn pull(lines: &mut [Line], label: &[Line]) {
    let label: Vec<(i64, String)> = label.iter().map(|l| (l.0, key(&l.1))).collect();
    let same: Vec<(i64, i64)> = lines
        .iter()
        .filter(|l| !l.1.is_empty())
        .filter_map(|l| {
            let k = key(&l.1);
            let by = label.iter().filter(|o| o.1 == k).map(|o| o.0 - l.0).min_by_key(|d| d.abs())?;
            (by.abs() <= 1200).then_some((l.0, by))
        })
        .collect();
    for l in lines {
        let by = same.iter().find(|s| s.0 == l.0).map(|s| s.1).or_else(|| {
            let mut near = same.clone();
            near.sort_by_key(|s| (s.0 - l.0).abs());
            near.truncate(3);
            near.sort_by_key(|s| s.1);
            near.get(near.len() / 2).map(|s| s.1)
        });
        let by = by.unwrap_or(0).max(-l.0);
        l.0 += by;
        l.2.iter_mut().for_each(|w| w.0 += by);
    }
}

/// The lyrics chosen, their untimed lines given the words of the other files where those sing the same.
fn settle(mut found: Found) -> Vec<Line> {
    let songs: Found = found.iter().filter(|f| f.0 != Edition).cloned().collect();
    let mut lines = choose(songs);
    found.retain(|f| f.1.iter().any(|l| !l.2.is_empty()));
    graft(&mut lines, &found.iter().flat_map(|f| words(&f.1)).collect::<Vec<_>>());
    lines
}

/// A sung word: how it is spelled for comparison, when it starts and ends.
type Word = (String, i64, i64);

fn words(lines: &[Line]) -> Vec<Word> {
    let mut out = Vec::new();
    for Line(_, text, marks) in lines.iter().filter(|l| !l.2.is_empty()) {
        for (at, w) in spelled(text) {
            let start = marks.iter().rfind(|m| m.1 <= at).unwrap_or(&marks[0]).0;
            let end = marks.iter().find(|m| m.1 >= at + w.len()).map_or(start, |m| m.0);
            out.push((key(w), start, end));
        }
    }
    out
}

/// The words of a line and where each starts, bare signs left out.
fn spelled(text: &str) -> Vec<(usize, &str)> {
    text.split_whitespace().map(|w| (w.as_ptr() as usize - text.as_ptr() as usize, w)).filter(|w| !key(w.1).is_empty()).collect()
}

/// Another edition sings a line at another moment, but its words follow each other the same way. Lines are cut
/// differently from file to file, so a line is looked for in the run of all their words.
fn graft(lines: &mut [Line], sung: &[Word]) {
    let starts: Vec<i64> = lines.iter().map(|l| l.0).collect();
    for (i, line) in lines.iter_mut().enumerate().filter(|(_, l)| l.2.is_empty() && !l.1.is_empty()) {
        let mine = spelled(&line.1);
        let keys: Vec<String> = mine.iter().map(|w| key(w.1)).collect();
        // It must hold before the next line: across a cut the gap is not the singer's.
        let room = starts.get(i + 1).map_or(8000, |next| next - line.0 + 500);
        // « Quel bail » and « Quels bails » are one: spelled by ear, a word in three may differ by its end.
        let near = |(a, b): (&String, &Word)| {
            let head = a.chars().zip(b.0.chars()).take_while(|(x, y)| x == y).count();
            head >= 3 && head * 3 >= a.chars().count().max(b.0.chars().count()) * 2
        };
        let alike = |w: &[Word]| {
            let off = keys.iter().zip(w).filter(|(a, b)| **a != b.0);
            off.clone().all(near) && (off.count() * 3 <= keys.len() || keys.len() < 4)
        };
        let same = |w: &&[Word]| {
            alike(w) && w.is_sorted_by_key(|w| w.1) && w[w.len() - 1].1 - w[0].1 < room
        };
        let Some(found) = (!keys.is_empty()).then(|| sung.windows(keys.len()).filter(same).min_by_key(|w| (w[0].1 - line.0).abs())).flatten() else {
            continue;
        };
        let late = line.0 - found[0].1;
        line.2 = mine.iter().zip(found).map(|(m, w)| (w.1 + late, m.0)).collect();
        let last = &found[found.len() - 1];
        line.2.push((last.2.max(last.1 + 200) + late, line.1.len()));
    }
}

// ---- Their formats ----

/// `[h:]m:s.ms` or plain seconds.
fn clock(s: &str) -> Option<i64> {
    let s = s.trim().trim_end_matches('s');
    let secs = s.split(':').try_fold(0.0, |t, p| Some(t * 60.0 + p.parse::<f64>().ok().filter(|v| (0.0..1e6).contains(v))?))?;
    Some((secs * 1000.0).round() as i64)
}

fn lyrics_plus(v: &Value) -> Vec<Line> {
    let ms = |v: &Value, key: &str| v[key].as_f64().map(|n| n as i64);
    let row = |l: &Value| {
        let (start, len) = (ms(l, "time")?, ms(l, "duration").unwrap_or(0));
        let words = l["syllabus"].as_array().into_iter().flatten().filter(|w| w["isBackground"] != true);
        let pieces: Vec<_> = words.filter_map(|w| Some((ms(w, "time")?, text(&w["text"]).to_string()))).collect();
        Some(lyrics::line(start, start + len, pieces, text(&l["text"])))
    };
    lyrics::with_gaps(v["lyrics"].as_array().into_iter().flatten().filter_map(row).collect())
}

fn lrcmux(v: &Value) -> Vec<Line> {
    let row = |l: &Value| {
        let start = l["start"].as_i64()?;
        let words = l["words"].as_array().into_iter().flatten();
        let pieces = words.filter_map(|w| Some((w["start"].as_i64()?, text(&w["text"]).to_string()))).collect();
        Some(lyrics::line(start, l["end"].as_i64().unwrap_or(start), pieces, text(&l["text"])))
    };
    lyrics::with_gaps(v["lines"].as_array().into_iter().flatten().filter_map(row).collect())
}

/// Apple's kind of TTML: a `<p>` per line, a `<span>` per word or part of one. Spans with a role are second voices and
/// translations.
fn ttml(src: &str) -> Vec<Line> {
    let Ok(doc) = roxmltree::Document::parse(src) else { return Vec::new() };
    fn pieces(node: roxmltree::Node, out: &mut Vec<(i64, String)>, plain: &mut String) {
        for n in node.children() {
            if n.is_text() {
                let t = n.text().unwrap_or_default();
                plain.push_str(t);
                if let Some(last) = out.last_mut() {
                    last.1.push_str(t);
                }
            } else if n.is_element() && !n.attributes().any(|a| a.name() == "role") {
                if let Some(at) = n.attribute("begin").and_then(clock) {
                    out.push((at, String::new()));
                }
                pieces(n, out, plain);
            }
        }
    }
    let row = |p: roxmltree::Node| {
        let (start, end) = (clock(p.attribute("begin")?)?, p.attribute("end").and_then(clock));
        let (mut words, mut plain) = (Vec::new(), String::new());
        pieces(p, &mut words, &mut plain);
        Some(lyrics::line(start, end.unwrap_or(start), words, &plain))
    };
    lyrics::with_gaps(doc.descendants().filter(|n| n.tag_name().name() == "p").filter_map(row).collect())
}

/// Kugou's file: « krc1 », then a zlib stream under a fixed mask.
fn krc(content: &str) -> Option<String> {
    use base64::Engine;
    const MASK: [u8; 16] = [64, 71, 97, 119, 94, 50, 116, 71, 81, 54, 49, 45, 206, 210, 110, 105];
    let bytes = base64::engine::general_purpose::STANDARD.decode(content).ok()?;
    let packed: Vec<u8> = bytes.strip_prefix(b"krc1")?.iter().zip(MASK.iter().cycle()).map(|(b, m)| b ^ m).collect();
    let mut out = Vec::new();
    // Bounded: a small file can unpack to gigabytes.
    flate2::read::ZlibDecoder::new(&packed[..]).take(4 << 20).read_to_end(&mut out).ok()?;
    Some(String::from_utf8_lossy(&out).into_owned())
}

/// Rows of `[start,length]` then a tag `start,length,0` before each word: Kugou's `<…>` counts from the line, NetEase's
/// `(…)` from the song.
fn rows(src: &str, open: char, close: char, from_line: bool) -> Vec<Line> {
    fn numbers<const N: usize>(s: &str) -> Option<[i64; N]> {
        s.split(',').map(|n| n.parse().ok().filter(|n| (0..100_000_000).contains(n))).collect::<Option<Vec<i64>>>()?.try_into().ok()
    }
    let row = |row: &str| {
        let (head, mut rest) = row.trim_end_matches('\r').strip_prefix('[')?.split_once(']')?;
        let [start, len] = numbers(head)?;
        let mut words: Vec<(i64, String)> = Vec::new();
        while let Some(at) = rest.find(open) {
            let tag = rest[at + 1..].split_once(close).and_then(|(t, after)| Some((numbers::<3>(t)?, after)));
            let (before, next) = rest.split_at(if tag.is_some() { at } else { at + open.len_utf8() });
            if let Some(last) = words.last_mut() {
                last.1.push_str(before);
            }
            rest = next;
            if let Some(([ms, ..], after)) = tag {
                words.push((if from_line { start + ms } else { ms }, String::new()));
                rest = after;
            }
        }
        words.last_mut()?.1.push_str(rest);
        Some(lyrics::line(start, start + len, words, ""))
    };
    lyrics::with_gaps(src.lines().filter_map(row).collect())
}

/// Without the title and the credits these services sing first (« 作词 : … », « Produced by: … »).
/// Empty when they are not this song's: the note put on instrumentals, or a listener's Chinese words over a foreign one.
fn no_credits(mut lines: Vec<Line>, t: &Track) -> Vec<Line> {
    let chinese = |s: &str| s.contains(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)) && !s.contains(|c| ('\u{3040}'..='\u{30ff}').contains(&c));
    let sung = lines.iter().filter(|l| !l.1.is_empty()).count();
    let foreign = !chinese(&t.artist) && !chinese(&t.title) && lines.iter().filter(|l| chinese(&l.1)).count() * 2 > sung;
    if foreign || lines.iter().any(|l| l.1.contains("纯音乐")) {
        return Vec::new();
    }
    let title = key(&t.title);
    let credit = |l: &Line| {
        let k = key(&l.1);
        l.1.is_empty() || l.1.contains([':', '\u{ff1a}']) || k.contains(" by ") && l.0 < 1000 || (k.starts_with(&title) || k.ends_with(&title)) && l.1.contains(" - ")
    };
    // Only at the head, and never the whole song.
    let head = lines.iter().take_while(|l| credit(l)).count();
    if head < lines.len() {
        lines.drain(..head);
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(artist: &str, title: &str, secs: i64) -> Track {
        Track { artist: artist.into(), title: title.into(), album: String::new(), secs }
    }

    fn song(late: i64, words: bool) -> Vec<Line> {
        (0..6).map(|n| lyrics::line(1000 * n + late, 1000 * n + 900 + late, if words { vec![(1000 * n + late, format!("line {n}"))] } else { vec![] }, &format!("Line {n}")).0).collect()
    }

    #[test]
    fn only_the_same_song_is_taken() {
        let t = track("Gazo & Tiakola", "NOTRE DAME", 216);
        assert!(t.is("Notre Dame", "Gazo, Tiakola", Some(216_133)));
        assert!(!t.is("Notre Dame", "Gazo", Some(280_000)), "another cut");
        assert!(!track("Hans Zimmer", "Time", 275).is("Time", "Blacklieder", Some(274_690)));
        assert!(!track("Pink Floyd", "Time", 0).is("Time After Time", "Pink Floyd", None));
        assert!(track("The Weeknd", "Starboy", 230).is("Starboy (feat. Daft Punk)", "The Weeknd", Some(230_461)));
        assert!(track("Rauf & Faik", "Детство", 188).is("Detstvo", "Rauf & Faik", Some(188_000)));
        assert!(!track("Каста", "Детство", 188).is("Detstvo", "Rauf & Faik", Some(188_000)));
        assert!(!t.is("", "", None));
        assert!(track("Ноггано", "Ролексы", 253).is("Ролексы", "Noggano", Some(254_000)));
        assert!(track("Руслан Набиев", "По ресторанам", 0).is("По ресторанам", "Ruslan Nabiyev", None));
        assert!(!track("Хлеб", "Секрет", 0).is("Секрет", "Агата Кристи", None));
    }

    #[test]
    fn a_video_s_name_becomes_the_song_s() {
        let asked = |a, t| names(&track(a, t, 0)).into_iter().map(|t| (t.artist, t.title)).collect::<Vec<_>>();
        let pair = |a: &str, t: &str| (a.to_string(), t.to_string());
        assert_eq!(asked("NinhoVEVO", "Ninho - Lettre à une femme (Clip officiel)")[0], pair("Ninho", "Lettre à une femme"));
        assert_eq!(asked("Rec. 118", "SCH - Otto [Official Video] | 2019").last(), Some(&pair("SCH", "Otto")));
        assert_eq!(asked("Jul", "Tchikita"), [pair("Jul", "Tchikita")]);
        assert!(asked("Gazo & Tiakola", "NOTRE DAME").contains(&pair("Gazo", "NOTRE DAME")));
        assert_eq!(asked("Metro Boomin", "Superhero (Heroes & Villains)")[0].1, "Superhero (Heroes & Villains)");
        assert!(asked("", "").is_empty());
    }

    #[test]
    fn the_words_the_others_confirm_win() {
        // One alone with words but 4 s late: the next one with words, confirmed, is taken.
        let found = vec![(LyricsPlus, song(4000, true)), (Kugou, song(100, true)), (Lrclib, song(0, false)), (Lrclib, song(-50, false))];
        assert_eq!(choose(found.clone()), song(100, true));
        // No other words: they are moved where the lines come.
        let alone = choose(vec![found[0].clone(), found[2].clone(), found[3].clone(), (Netease, song(30, false))]);
        assert!(timed(&alone) && alone[0].0.abs() <= 100, "{alone:?}");
        assert_eq!(alone[0].2[0].0, alone[0].0);
        // Off by more and more: another cut, only its words are taken.
        let mut cut = song(0, true);
        cut.iter_mut().enumerate().for_each(|(n, l)| {
            l.0 += 3000 * n as i64;
            l.2.iter_mut().for_each(|w| w.0 += 3000 * n as i64);
        });
        let taken = choose(vec![(Lrcmux, cut), found[2].clone(), found[3].clone(), (Netease, song(30, false))]);
        assert!(timed(&taken) && taken[5].0 == 5000 && taken[5].2[0].0 == 5000, "{taken:?}");
        // Lines only, or nothing.
        assert_eq!(choose(vec![(Lrclib, song(0, false))]), song(0, false));
        assert!(choose(Vec::new()).is_empty());
        assert!(!fits(&song(0, true), 3) && fits(&song(0, true), 60) && !fits(&[], 0));
    }

    #[test]
    fn another_edition_lends_its_words() {
        let mut lines = lyrics::parse_lrc("[00:10.00]Ой, мама - не женюсь\n[00:14.00]Autre chose\n[00:20.00]женюсь");
        // The same words 5 s later, cut in two lines.
        let other = lyrics::parse_lrc("[00:15.00]<00:15.00>ой <00:15.50>мама\n[00:16.00]<00:16.00>не <00:16.40>женюсь <00:17.00>");
        let found = vec![(Lrclib, lines.clone()), (Edition, other.clone())];
        assert_eq!(settle(found)[0].2, [(10_000, 0), (10_500, 6), (11_000, 17), (11_400, 22), (12_000, lines[0].1.len())]);
        graft(&mut lines, &words(&other));
        assert!(lines[1].2.is_empty(), "never guessed");
        assert_eq!(lines[2].2, [(20_000, 0), (20_600, 12)]);
        // It has no lines of its own to give, and a run that does not fit before the next line is left.
        assert!(settle(vec![(Edition, other.clone())]).is_empty());
        let mut tight = lyrics::parse_lrc("[00:10.00]ой мама не женюсь\n[00:10.50]x");
        graft(&mut tight, &words(&other));
        assert!(tight[0].2.is_empty());
    }

    #[test]
    fn a_listener_s_lines_come_when_the_label_s_do() {
        // Niska, « Giuseppe »: LRCLIB is half a second late.
        let label = lyrics::parse_lrc("[00:01.81]Quels bails\n[00:05.10]Méchant, méchant\n[00:08.08]La cité, la cité\n[00:12.45]J'ai le sourire\n[00:13.78]Et que je vois");
        let words = lyrics::parse_lrc(
            "[00:02.52]<00:02.52>Quel <00:02.80>bail?<00:03.20>\n[00:05.68]<00:05.68>Méchant, <00:06.30>méchant<00:07.00>\n[00:08.70]<00:08.70>La <00:08.90>cité, <00:09.40>la <00:09.60>cité<00:10.00>\n[00:13.05]<00:13.05>J'ai <00:13.20>le <00:13.30>sourire<00:13.90>\n[00:14.40]<00:14.40>Et <00:14.50>que <00:14.60>je <00:14.70>vois<00:15.00>",
        );
        let got = choose(vec![(LyricsPlus, label.clone()), (Lrclib, words.clone())]);
        assert_eq!(got.iter().map(|l| l.0).collect::<Vec<_>>(), [1920, 5100, 8080, 12_450, 13_780]);
        assert_eq!(got[0].2, [(1920, 0), (2200, 5), (2600, 10)], "« Quel bail » is not « Quels bails »: moved like the next ones");
        // Another cut keeps its own times.
        let far: Vec<Line> = label.iter().map(|l| Line(l.0 + 4000, l.1.clone(), vec![])).collect();
        assert_eq!(choose(vec![(LyricsPlus, far), (Lrclib, words.clone())]), words);
    }

    #[test]
    fn every_format_gives_the_same_line() {
        let want = (1000, "Oh maybe (you)", vec![(1000, 0), (1200, 3), (1500, 6), (1800, 9), (2000, 14)]);
        let is = |lines: Vec<Line>| {
            assert_eq!((lines[0].0, lines[0].1.as_str(), lines[0].2.clone()), want);
            assert_eq!(lines[1], Line(3000, String::new(), vec![]), "then nothing is sung");
        };
        is(ttml(
            r#"<tt xmlns="http://www.w3.org/ns/ttml" xmlns:m="urn:m"><body><div><p begin="1.000" end="0:02.000"><span begin="1.000">Oh</span> <span begin="1.2">may</span><span begin="1.5s">be</span> <span begin="00:00:01.800">(you)</span><span m:role="x-bg"><span begin="1.9">hey</span></span></p></div></body></tt>"#,
        ));
        is(rows("[id:$1]\n[1000,1000]<0,200,0>Oh <200,300,0>may<500,300,0>be <800,200,0>(you)", '<', '>', true));
        is(rows("{\"t\":0}\n[1000,1000](1000,200,0)Oh (1200,300,0)may(1500,300,0)be (1800,200,0)(you)", '(', ')', false));
        is(lyrics_plus(&serde_json::json!({ "lyrics": [{ "time": 1000, "duration": 1000, "text": "Oh maybe (you)", "syllabus": [
            { "time": 1000, "text": "Oh " }, { "time": 1200, "text": "may" }, { "time": 1500, "text": "be " }, { "time": 1800, "text": "(you)" },
            { "time": 1900, "text": "hey", "isBackground": true }] }] })));
        is(lrcmux(&serde_json::json!({ "lines": [{ "start": 1000, "end": 2000, "text": "Oh maybe (you)", "words": [
            { "start": 1000, "text": "Oh " }, { "start": 1200, "text": "may" }, { "start": 1500, "text": "be " }, { "start": 1800, "text": "(you)" }] },
            { "text": "untimed" }] })));
        for bad in ["", "<tt>", "<tt><p begin='x'>a</p></tt>"] {
            assert!(ttml(bad).is_empty(), "{bad}");
        }
        assert_eq!(krc("a3JjMQ=="), None);
        assert_eq!(krc("not base64!"), None);
        assert_eq!([clock("2:37.766"), clock("00:04:34.690"), clock(""), clock("-1")], [Some(157_766), Some(274_690), None, None]);
    }

    #[test]
    fn the_credits_are_not_sung() {
        let lines = lyrics::parse_lrc("[00:00.00]Otto - SCH\n[00:01.00]作词 : SCH\n[00:02.00]Written by\u{ff1a}Kore\n[00:12.00]Premier vers\n[00:14.00]Il dit : oui");
        let kept = no_credits(lines, &track("SCH", "Otto", 0));
        assert_eq!(kept.iter().map(|l| l.1.as_str()).collect::<Vec<_>>(), ["Premier vers", "Il dit : oui"]);
        let of = |lrc: &str, by: &str| no_credits(lyrics::parse_lrc(lrc), &track(by, "Time", 0)).len();
        assert_eq!(of("[00:05.00]纯音乐，请欣赏", "周杰伦"), 0, "« instrumental, enjoy »");
        assert_eq!(of("[00:05.00]制作人 某人\n[00:09.00]一枝花", "Hans Zimmer"), 0);
        assert_eq!(of("[00:05.00]一枝花", "周杰伦"), 1);
        assert_eq!(of("[00:05.00]無敵の笑顔で", "YOASOBI"), 1, "Japanese");
    }

    /// `cargo test -p lucent-core live_lyrics -- --ignored --nocapture`: `LUCENT_SONGS` = a JSON file of [artist, title, seconds].
    #[test]
    #[ignore]
    fn live_lyrics() {
        let songs: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(std::env::var("LUCENT_SONGS").unwrap()).unwrap()).unwrap();
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            for some in songs.chunks(4) {
              let mut set = tokio::task::JoinSet::new();
              for s in some.to_vec() {
                set.spawn(async move {
                    let at = Instant::now();
                    let got = lyrics::fetch_for("", text(&s[0]), text(&s[1]), "", s[2].as_i64().unwrap_or(0) * 1000, &|_| ()).await;
                    let kind = match &got {
                        Err(e) => format!("ERROR {e}"),
                        Ok(l) if l.is_empty() => "NONE".into(),
                        Ok(l) => format!("{} {} lines, first at {}: {:.40}", if timed(l) { "WORDS" } else { "LINES" }, l.len(), l[0].0, l[0].1),
                    };
                    println!("{:>5} ms  {} | {}  {kind}", at.elapsed().as_millis(), text(&s[0]), text(&s[1]));
                });
              }
              while set.join_next().await.is_some() {}
            }
        });
    }
}
