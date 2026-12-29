//! The official video of the playing track, for the full-screen player: found with YouTube's own search and lined up
//! with the song. Only asked while that player is open; the request carries the artist and the title.

use serde_json::{Value, json};

use super::lyrics::{self, Line};
use crate::search::fold;

/// A video and where it stands against the track: from each track position (ms) on, how much later (ms) the same moment
/// comes in the video. Empty = the same time.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Clip {
    pub id: String,
    pub sync: Vec<(i64, i64)>,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Hit {
    id: String,
    title: String,
    channel: String,
    secs: i64,
    /// YouTube's « official artist channel » note.
    artist_channel: bool,
    /// The label's sound over a still cover (« Provided to YouTube by … »).
    still: bool,
}

/// The best videos of a track, best first (some refuse to play outside YouTube, the next one stands in). `track` is its
/// lyrics, if any.
pub async fn find(artist: &str, title: &str, duration_ms: i64, track: &[Line]) -> Result<Vec<Clip>, String> {
    let client = lyrics::client()?;
    let (everyone, artist, title) = (artist, super::spotifast::clean_artist(artist), super::spotifast::clean_title(title));
    let hits = rank(search(&client, &format!("{artist} {title} official video")).await?, everyone, &title, duration_ms / 1000);
    if hits.is_empty() {
        return Ok(Vec::new());
    }
    // The same song timed on the video itself, when someone did it.
    let timed = lyrics::hits(&client, &artist, &title).await.unwrap_or_default();
    let mut out = Vec::new();
    for h in hits.into_iter().take(3) {
        let mut sync = Vec::new();
        if (h.secs - duration_ms / 1000).abs() > 1 {
            sync = match line_up(track, &of_length(&timed, duration_ms / 1000), &of_length(&timed, h.secs)) {
                Some(s) => s,
                None => cuts(&client, &h.id).await.unwrap_or_default(),
            };
        }
        out.push(Clip { id: h.id, sync });
    }
    Ok(out)
}

async fn search(client: &reqwest::Client, query: &str) -> Result<Vec<Hit>, String> {
    // shortcut: the web page's own search call, no key but no promise either; move to the Data API if YouTube closes it.
    let body = json!({ "context": { "client": { "clientName": "WEB", "clientVersion": "2.20250101.00.00", "hl": "en" } }, "query": query });
    let res = client.post("https://www.youtube.com/youtubei/v1/search?prettyPrint=false").json(&body).send().await.map_err(|e| e.to_string())?;
    let v: Value = res.error_for_status().map_err(|e| e.to_string())?.json().await.map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    collect(&v, &mut out);
    Ok(out)
}

fn collect(v: &Value, out: &mut Vec<Hit>) {
    match v {
        Value::Object(o) => {
            if let Some(r) = o.get("videoRenderer") {
                let s = |p: &str| r.pointer(p).and_then(Value::as_str).unwrap_or_default().to_string();
                let id = s("/videoId");
                // It goes into the player's page: nothing but an id.
                if id.len() == 11 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
                    let secs = s("/lengthText/simpleText").split(':').try_fold(0i64, |t, p| Some(t * 60 + p.parse::<i64>().ok()?)).unwrap_or(0);
                    let artist_channel = r["ownerBadges"].to_string().contains("VERIFIED_ARTIST");
                    let still = r["detailedMetadataSnippets"].to_string().contains("Provided to YouTube by");
                    out.push(Hit { id, title: s("/title/runs/0/text"), channel: s("/ownerText/runs/0/text"), secs, artist_channel, still });
                }
            }
            o.values().for_each(|v| collect(v, out));
        }
        Value::Array(a) => a.iter().for_each(|v| collect(v, out)),
        _ => {}
    }
}

/// The videos that are this song's, best first: the title in the video's, the artist in its title or channel, a length a
/// clip can have, no lyric video, cover or remix unless the track is one. A visualizer only from the artist's own channel:
/// some songs have nothing else. After their real clips, before anyone's copies. `artist` may name several: one is enough.
fn rank(hits: Vec<Hit>, artist: &str, title: &str, secs: i64) -> Vec<Hit> {
    const OTHER: [&str; 22] = [
        "lyric", "paroles", "letra", "testo", "audio", "remix", "speed", "sped", "slowed", "react", "live", "cover", "type beat", "karaoke",
        "instrumental", "nightcore", "8d", "teaser", "behind", "making of", "1 hour", "tutorial",
    ];
    const CLIP: [&str; 6] = ["official", "officiel", "oficial", "ufficiale", "clip", "music video"];
    let words = |s: &str| fold(s).split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ");
    let title = words(title);
    let mut artists: Vec<String> = [", ", ";", " & ", " x ", " X ", " feat. ", " ft. "].iter().fold(vec![artist.to_string()], |all, by| all.iter().flat_map(|a| a.split(by).map(String::from)).collect());
    artists.iter_mut().for_each(|a| *a = words(a));
    artists.retain(|a| !a.is_empty());
    // Whole words: « live » is not in « alive ».
    let has = |text: &str, part: &str| format!(" {text} ").contains(&format!(" {part}"));
    if title.is_empty() || artists.is_empty() {
        return Vec::new();
    }
    let mut scored: Vec<(i32, Hit)> = hits
        .into_iter()
        .filter_map(|h| {
            let (t, c) = (words(&h.title), words(&h.channel));
            let fits = secs <= 0 || (h.secs * 10 >= secs * 7 && h.secs <= secs * 5 / 2 + 60);
            let topic = h.still || h.channel.ends_with("- Topic");
            let by = |text: &str| artists.iter().any(|a| has(text, a));
            if !fits || topic || !has(&t, &title) || !(by(&t) || by(&c)) || OTHER.iter().any(|w| has(&t, w) && !has(&title, w)) {
                return None;
            }
            let clip = i32::from(CLIP.iter().any(|w| has(&t, w)));
            let score = match (h.artist_channel, ["visualizer", "visualiser"].iter().any(|w| has(&t, w) && !has(&title, w))) {
                (true, false) => 4 + clip,
                // A clip put out by two channels together (« A and B ») may come without the note.
                (false, false) if by(&c) && h.channel.contains(" and ") => 3,
                (true, true) => 2,
                (false, false) => clip,
                (false, true) => return None,
            };
            Some((score, h))
        })
        .collect();
    // Stable: YouTube's own order breaks ties.
    scored.sort_by_key(|(s, _)| -s);
    scored.into_iter().map(|(_, h)| h).collect()
}

fn of_length(timed: &[Value], secs: i64) -> Vec<Vec<Line>> {
    timed.iter().filter(|t| t["duration"].as_f64().is_some_and(|d| (d - secs as f64).abs() <= 1.5)).map(lyrics::lines).collect()
}

/// The shifts from the lyrics shown to the ones timed on the video. People time lines up to half a second apart: the two
/// versions timed most alike say the same thing (within a second) more exactly.
fn line_up(track: &[Line], songs: &[Vec<Line>], videos: &[Vec<Line>]) -> Option<Vec<(i64, i64)>> {
    let shown = videos.iter().filter_map(|v| offsets(track, v)).max_by_key(|o| o.found)?;
    let pairs = songs.iter().flat_map(|s| videos.iter().filter_map(|v| offsets(s, v)));
    let close = pairs.filter(|o| (o.shifts[0].1 - shown.shifts[0].1).abs() <= 1000 && o.spread < shown.spread);
    Some(close.min_by_key(|o| o.spread).map_or(shown.shifts, |o| o.shifts))
}

#[derive(Debug, PartialEq)]
struct Offsets {
    /// Lines found in both, and how far they stand from the shifts (ms, on average).
    found: usize,
    spread: i64,
    shifts: Vec<(i64, i64)>,
}

/// How the lines of `track` lie on `video`, the same song timed on the clip. None when too few match to say.
fn offsets(track: &[Line], video: &[Line]) -> Option<Offsets> {
    let key = |l: &Line| fold(&l.1).chars().filter(|c| c.is_alphanumeric()).collect::<String>();
    let sung = |ls: &[Line]| ls.iter().map(|l| (l.0, key(l))).filter(|l| !l.1.is_empty()).collect::<Vec<_>>();
    let (track, video) = (sung(track), sung(video));
    let (mut found, mut from) = (Vec::new(), 0);
    for (ms, words) in &track {
        if let Some(n) = video[from..].iter().take(6).position(|v| v.1 == *words) {
            found.push((*ms, video[from + n].0 - ms));
            from += n + 1;
        }
    }
    if found.len() < 5 || found.len() * 2 < track.len() {
        return None;
    }
    // The middle of the five around: one line timed badly moves nothing. A new shift only when it really moved.
    let (mut out, mut spread): (Vec<(i64, i64)>, i64) = (Vec::new(), 0);
    for (i, (ms, own)) in found.iter().enumerate() {
        let a = i.saturating_sub(2).min(found.len() - 5);
        let mut near: Vec<i64> = found[a..a + 5].iter().map(|f| f.1).collect();
        near.sort_unstable();
        spread += (own - near[2]).abs();
        match out.last() {
            None => out.push((0, near[2])),
            Some(last) if (last.1 - near[2]).abs() >= 600 => out.push((*ms, near[2])),
            _ => {}
        }
    }
    Some(Offsets { found: found.len(), spread: spread / found.len() as i64, shifts: out })
}

/// Without such lines: the parts of the video that are not the song (intro, scenes), marked by SponsorBlock's users.
/// Asked with the start of the id's hash, so the service never learns which video.
async fn cuts(client: &reqwest::Client, id: &str) -> Result<Vec<(i64, i64)>, String> {
    let hash = crate::updater::hex(&crate::updater::sha256(id.as_bytes())?);
    let url = format!("https://sponsor.ajay.app/api/skipSegments/{}?category=music_offtopic", &hash[..4]);
    let res = client.get(url).send().await.map_err(|e| e.to_string())?;
    if res.status().as_u16() == 404 {
        return Ok(Vec::new());
    }
    let v: Value = res.error_for_status().map_err(|e| e.to_string())?.json().await.map_err(|e| e.to_string())?;
    let mine = v.as_array().into_iter().flatten().find(|e| e["videoID"] == id);
    Ok(shifts(mine.and_then(|e| e["segments"].as_array()).into_iter().flatten().filter_map(|s| Some((s.pointer("/segment/0")?.as_f64()?, s.pointer("/segment/1")?.as_f64()?))).collect()))
}

/// Parts to skip (seconds in the video) as shifts of the track.
fn shifts(mut parts: Vec<(f64, f64)>) -> Vec<(i64, i64)> {
    parts.sort_by(|a, b| a.0.total_cmp(&b.0));
    let (mut skipped, mut until, mut out) = (0.0, 0.0f64, Vec::new());
    for (a, b) in parts {
        let a = a.max(until);
        if b > a {
            let at = a - skipped;
            skipped += b - a;
            until = b;
            out.push(((at * 1000.0) as i64, (skipped * 1000.0) as i64));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(id: &str, title: &str, channel: &str, secs: i64, artist_channel: bool) -> Hit {
        Hit { id: id.into(), title: title.into(), channel: channel.into(), secs, artist_channel, still: false }
    }

    #[test]
    fn the_official_clip_comes_first_and_lyric_videos_never() {
        let hits = vec![
            hit("words", "RnBoi, Nono La Grinta - AVEC MOI (Paroles)", "Paroles Françaises", 183, false),
            hit("copy", "RnBoi - AVEC MOI (Clip Officiel)", "RAP FR", 179, false),
            hit("clip", "RnBoi & Nono La Grinta - AVEC MOI (Clip Officiel)", "RnBoi and Nono La Grinta", 177, true),
            hit("short", "RnBoi - AVEC MOI Clip Officiel", "x", 58, false),
            hit("art", "AVEC MOI", "RnBoi - Topic", 183, false),
            hit("other", "RnBoi - OUI (Clip Officiel)", "RnBoi", 165, true),
        ];
        let ids = |h: Vec<Hit>| h.into_iter().map(|h| h.id).collect::<Vec<_>>();
        assert_eq!(ids(rank(hits, "RnBoi", "AVEC MOI", 182)), ["clip", "copy"]);
        // A word inside another is not that word, and a remix is wanted when the track is one.
        let hits = vec![hit("a", "Band - Alive", "Band", 200, false), hit("b", "Band - Song (X Remix)", "Band", 200, false)];
        assert_eq!(ids(rank(hits.clone(), "Band", "Alive", 200)), ["a"]);
        assert_eq!(ids(rank(hits, "Band", "Song (X Remix)", 200)), ["b"]);
    }

    #[test]
    fn the_artists_own_visualizer_stands_in_for_a_missing_clip() {
        let ids = |h: Vec<Hit>| rank(h, "Werenoi", "FBI", 182).into_iter().map(|h| h.id).collect::<Vec<_>>();
        let mut hits = vec![
            hit("copy", "Werenoi - FBI (Clip Officiel)", "Khorcheni PROD", 185, false),
            hit("fan", "Werenoi - FBI (Visualizer)", "RAP FR", 182, false),
            hit("own", "Werenoi - FBI (Official Visualizer)", "Werenoi", 182, true),
            hit("audio", "Werenoi - FBI (Audio)", "Werenoi", 182, true),
            hit("named", "Werenoi - FBI", "Werenoi Fans", 182, false),
        ];
        assert_eq!(ids(hits.clone()), ["own", "copy", "named"]);
        hits.push(hit("clip", "Werenoi - FBI", "Werenoi", 190, true));
        assert_eq!(ids(hits), ["clip", "own", "copy", "named"]);
    }

    #[test]
    fn a_clip_put_out_by_two_channels_passes_before_the_still_cover_and_the_copies() {
        // As YouTube answered on 2026-12-27.
        let hits = vec![
            hit("clip", "Freeze Corleone 667 x GAZO - SELECT", "Mangemort Squad and GAZO OFFICIEL", 222, false),
            Hit { still: true, ..hit("cover", "SELECT", "GAZO OFFICIEL", 219, true) },
            hit("copy", "Freeze Corleone 667 & GAZO - SELECT (Official Music Video)", "Smart Froggy", 222, false),
            hit("react", "My dad reacts to GAZO - SELECT", "Skilaw & l'Padre", 352, false),
        ];
        for artist in ["Gazo, Freeze corleone", "Gazo & Freeze Corleone", "Freeze Corleone x Gazo", "Gazo"] {
            assert_eq!(rank(hits.clone(), artist, "SELECT", 218).into_iter().map(|h| h.id).collect::<Vec<_>>(), ["clip", "copy"], "{artist}");
        }
    }

    #[test]
    fn search_answers_give_ids_lengths_and_channels() {
        let v = json!({ "a": [{ "videoRenderer": { "videoId": "UcLj3wLcQF4", "title": { "runs": [{ "text": "T" }] }, "lengthText": { "simpleText": "1:02:57" },
            "ownerText": { "runs": [{ "text": "C" }] }, "ownerBadges": [{ "metadataBadgeRenderer": { "style": "BADGE_STYLE_TYPE_VERIFIED_ARTIST" } }],
            "detailedMetadataSnippets": [{ "snippetText": { "runs": [{ "text": "Provided to YouTube by X" }] } }] } },
            { "videoRenderer": { "videoId": "\"><script>" } }] });
        let mut out = Vec::new();
        collect(&v, &mut out);
        assert_eq!(out, [Hit { still: true, ..hit("UcLj3wLcQF4", "T", "C", 3777, true) }]);
    }

    #[test]
    fn the_shift_follows_the_lines_and_ignores_one_bad_line() {
        let line = |ms: i64, n: usize| Line(ms, format!("Line {n}!"), Vec::new());
        let track: Vec<Line> = (0..20).map(|n| line(n as i64 * 4000, n)).collect();
        // 23 s of intro, a line timed 9 s off, and a scene of 5 s in the middle of the song.
        let video: Vec<Line> = (0..20).map(|n| line(n as i64 * 4000 + 23_000 + if n == 4 { 9000 } else { 0 } + if n >= 10 { 5000 } else { 0 }, n)).collect();
        assert_eq!(offsets(&track, &video), Some(Offsets { found: 20, spread: 450, shifts: vec![(0, 23_000), (40_000, 28_000)] }));
        assert_eq!(offsets(&track, &video[..4]), None, "too few lines");
        assert_eq!(offsets(&[], &video), None);
        // Shown lyrics timed 400 ms early: another version, timed like the video's, gives the exact shift.
        let early: Vec<Line> = track.iter().map(|l| Line((l.0 - 400).max(0), l.1.clone(), Vec::new())).collect();
        let clean: Vec<Line> = track.iter().map(|l| Line(l.0 + 23_000, l.1.clone(), Vec::new())).collect();
        let exact = line_up(&early, &[track.clone()], &[clean.clone()]);
        assert_eq!(exact.unwrap()[0].1, 23_000);
        // One that says something else altogether is not listened to.
        assert_eq!(line_up(&track, &[clean.clone()], &[video]).unwrap()[0].1, 23_000);
    }

    #[test]
    fn marked_parts_become_shifts() {
        assert_eq!(shifts(vec![(100.0, 110.0), (0.0, 20.0), (105.0, 112.0)]), [(0, 20_000), (80_000, 30_000), (80_000, 32_000)]);
        assert!(shifts(Vec::new()).is_empty());
    }

    /// `cargo test -p lucent-core live_clip -- --ignored --nocapture`: the real services.
    #[test]
    #[ignore]
    fn live_clip() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        for (artist, title, ms) in [("Werenoi", "FBI", 182_000), ("Werenoi", "Chemin de diamant", 0), ("Werenoi", "Animal", 0), ("Gazo, Freeze corleone", "PALANTIR", 199_000), ("Gazo, Freeze corleone", "SELECT", 218_581), ("Mister You", "Le Guide De La Debrouille (feat. Intouchable)", 266_021), ("RnBoi, Nono La Grinta", "AVEC MOI", 182_000), ("The Weeknd", "Blinding Lights", 200_000), ("Aya Nakamura", "Djadja", 171_000), ("Queen", "Bohemian Rhapsody - Remastered 2011", 354_000), ("Daft Punk", "One More Time", 320_000)] {
            rt.block_on(async {
                let l = lyrics::fetch(artist, title, "", ms / 1000).await.unwrap_or_default();
                println!("{title}: {} lines, words {} -> {:?}", l.len(), l.iter().any(|l| !l.2.is_empty()), find(artist, title, ms, &l).await);
            });
        }
    }
}
