//! Synced lyrics for the playing track: word/syllable-timed lyrics from LyricsPlus (Apple Music / Musixmatch /
//! Spotify) raced in parallel with LRCLIB (lrclib.net) fallback. Only asked while the user turned « Afficher les
//! paroles » on: the request carries the track's artist, title, album and duration, nothing else.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

/// One timed line: milliseconds from the start of the track, and its text (empty = an instrumental gap).
pub type Line = (i64, String);

/// One timed word or syllable span inside an enhanced-LRC line (char offsets in the cleaned text).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Word {
    pub start_ms: i64,
    pub end_ms: Option<i64>,
    pub char_start: usize,
    pub char_end: usize,
}

/// One parsed LRC or LyricsPlus line with optional word/syllable spans and explicit end timestamp.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimedLine {
    pub at_ms: i64,
    pub end_ms: Option<i64>,
    pub text: String,
    pub words: Vec<Word>,
}

static HAS_WORDS: AtomicBool = AtomicBool::new(false);
static WORD_CACHE: LazyLock<Mutex<Vec<(u64, Vec<TimedLine>)>>> = LazyLock::new(Default::default);

const LYRICSPLUS_URL: &str = "https://lyricsplus.binimum.org/v2/lyrics/get";
const LYRICSPLUS_SOURCES: &str = "apple,lyricsplus,musixmatch-word,musixmatch,spotify";
const LYRICSPLUS_TIMEOUT: Duration = Duration::from_millis(3500);
const LYRICSPLUS_DURATION_TOLERANCE_MS: i64 = 8_000;
const INSTRUMENTAL_GAP_MS: i64 = 4_500;
const WORD_CACHE_CAP: usize = 64;

fn lines_key(lines: &[Line]) -> u64 {
    let mut h = DefaultHasher::new();
    lines.len().hash(&mut h);
    if !lines.is_empty() {
        let idxs = [0, 1.min(lines.len() - 1), lines.len() / 2, lines.len().saturating_sub(2), lines.len() - 1];
        for i in idxs {
            lines[i].0.hash(&mut h);
            lines[i].1.hash(&mut h);
        }
    }
    h.finish()
}

fn remember_words(lines: &[Line], timed: Vec<TimedLine>) {
    let key = lines_key(lines);
    if let Ok(mut cache) = WORD_CACHE.lock() {
        cache.retain(|(k, _)| *k != key);
        if cache.len() >= WORD_CACHE_CAP {
            cache.remove(0);
        }
        cache.push((key, timed));
        HAS_WORDS.store(true, Ordering::Release);
    }
}

fn with_words<T>(lines: &[Line], i: usize, f: impl FnOnce(&[TimedLine]) -> T) -> Option<T> {
    if !HAS_WORDS.load(Ordering::Acquire) {
        return None;
    }
    let key = lines_key(lines);
    let cache = WORD_CACHE.lock().ok()?;
    let timed = cache.iter().rev().find(|(k, _)| *k == key).map(|(_, t)| t.as_slice())?;
    if timed.len() != lines.len() {
        return None;
    }
    if let (Some(tl), Some((at, txt))) = (timed.get(i), lines.get(i)) {
        if tl.at_ms != *at || tl.text != *txt {
            return None;
        }
    }
    Some(f(timed))
}

/// The synced lyrics of a track, or an empty list when LRCLIB has none (or only plain, untimed lyrics).
pub async fn fetch(artist: &str, title: &str, album: &str, duration_s: i64) -> Result<Vec<Line>, String> {
    fetch_for("", artist, title, album, duration_s.saturating_mul(1000)).await
}

/// Fetches synced lyrics for the active `source` player (`sourceApp` AUMID), racing word/syllable-synced
/// LyricsPlus against Spotifast's local cache / LRCLIB so word-level timings win whenever available while
/// preserving fast fallback on misses or duration mismatches.
pub async fn fetch_for(source: &str, artist: &str, title: &str, album: &str, duration_ms: i64) -> Result<Vec<Line>, String> {
    let from_spotifast = super::spotifast::is_spotifast_aumid(source);
    let spotifast_cached = if from_spotifast {
        super::spotifast::cached_lyrics(None, artist, title, album, duration_ms)
    } else {
        None
    };

    let duration_s = if duration_ms > 0 { (duration_ms + 500) / 1000 } else { 0 };
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(12))
        .user_agent(concat!("LucentObsidian/", env!("CARGO_PKG_VERSION"), " (Windows)"))
        .build()
        .map_err(|e| e.to_string())?;

    let lp_handle = {
        let client = client.clone();
        let artist = artist.to_string();
        let title = title.to_string();
        let album = album.to_string();
        tokio::spawn(async move { fetch_lyricsplus(&client, &artist, &title, &album, duration_ms).await })
    };
    let lrc_res = if let Some(cached) = spotifast_cached {
        Ok((cached, false))
    } else {
        fetch_lrclib(&client, artist, title, album, duration_s).await
    };
    let lp_res = lp_handle.await.ok().flatten();

    if let Some((lines, true)) = lp_res {
        return Ok(lines);
    }
    if let Ok((lines, true)) = &lrc_res {
        if !lines.is_empty() {
            return Ok(lines.clone());
        }
    }
    if let Some((lines, false)) = lp_res {
        return Ok(lines);
    }
    match lrc_res {
        Ok((lines, _)) if !lines.is_empty() => return Ok(lines),
        Ok(_) => {
            if from_spotifast {
                if let Some(cached) = super::spotifast::cached_lyrics(None, artist, title, album, duration_ms) {
                    return Ok(cached);
                }
                tokio::time::sleep(Duration::from_millis(750)).await;
                if let Some(cached) = super::spotifast::cached_lyrics(None, artist, title, album, duration_ms) {
                    return Ok(cached);
                }
            }
            Ok(Vec::new())
        }
        Err(e) => {
            if from_spotifast {
                if let Some(cached) = super::spotifast::cached_lyrics(None, artist, title, album, duration_ms) {
                    return Ok(cached);
                }
                tokio::time::sleep(Duration::from_millis(750)).await;
                if let Some(cached) = super::spotifast::cached_lyrics(None, artist, title, album, duration_ms) {
                    return Ok(cached);
                }
            }
            Err(e)
        }
    }
}

async fn fetch_lrclib(client: &reqwest::Client, artist: &str, title: &str, album: &str, duration_s: i64) -> Result<(Vec<Line>, bool), String> {
    let mut lrclib_err = None;
    match search_lrclib(client, artist, title, album, duration_s).await {
        Ok((lines, has_words)) if !lines.is_empty() => return Ok((lines, has_words)),
        Ok(_) => {}
        Err(e) => lrclib_err = Some(e),
    }

    let cleaned_artist = super::spotifast::clean_artist(artist);
    let cleaned_title = super::spotifast::clean_title(title);
    if cleaned_artist != artist.trim() || cleaned_title != title.trim() {
        match search_lrclib(client, &cleaned_artist, &cleaned_title, album, duration_s).await {
            Ok((lines, has_words)) if !lines.is_empty() => return Ok((lines, has_words)),
            Ok(_) => {}
            Err(e) if lrclib_err.is_none() => lrclib_err = Some(e),
            Err(_) => {}
        }
    }

    match lrclib_err {
        Some(e) => Err(e),
        None => Ok((Vec::new(), false)),
    }
}

async fn fetch_lyricsplus(client: &reqwest::Client, artist: &str, title: &str, album: &str, duration_ms: i64) -> Option<(Vec<Line>, bool)> {
    let duration_s = if duration_ms > 0 { (duration_ms + 500) / 1000 } else { 0 };
    match query_lyricsplus(client, artist, title, album, duration_s, duration_ms).await {
        Ok(Some(hit)) => return Some(hit),
        Ok(None) => {}
        // Don't double-stall on a slow/unreachable upstream; let LRCLIB answer immediately.
        Err(_) => return None,
    }
    let cleaned_artist = super::spotifast::clean_artist(artist);
    let cleaned_title = super::spotifast::clean_title(title);
    if cleaned_artist != artist.trim() || cleaned_title != title.trim() || !album.trim().is_empty() {
        if let Ok(Some(hit)) = query_lyricsplus(client, &cleaned_artist, &cleaned_title, "", duration_s, duration_ms).await {
            return Some(hit);
        }
    }
    None
}

async fn query_lyricsplus(
    client: &reqwest::Client,
    artist: &str,
    title: &str,
    album: &str,
    duration_s: i64,
    expected_duration_ms: i64,
) -> Result<Option<(Vec<Line>, bool)>, ()> {
    if title.trim().is_empty() {
        return Ok(None);
    }
    let mut params: Vec<(&str, String)> = vec![
        ("title", title.trim().to_string()),
        ("artist", artist.trim().to_string()),
        ("source", LYRICSPLUS_SOURCES.to_string()),
    ];
    if !album.trim().is_empty() {
        params.push(("album", album.trim().to_string()));
    }
    if duration_s > 0 {
        params.push(("duration", duration_s.to_string()));
    }
    let res = match client.get(LYRICSPLUS_URL).query(&params).timeout(LYRICSPLUS_TIMEOUT).send().await {
        Ok(r) => r,
        Err(_) => return Err(()),
    };
    if !res.status().is_success() {
        return Ok(None);
    }
    let v: serde_json::Value = match res.json().await {
        Ok(v) => v,
        Err(_) => return Ok(None),
    };
    let Some(timed) = parse_lyricsplus_json(&v, expected_duration_ms) else {
        return Ok(None);
    };
    let has_words = timed.iter().any(|l| !l.words.is_empty());
    let has_detail = has_words || timed.iter().any(|l| l.end_ms.is_some());
    let lines: Vec<Line> = timed.iter().map(|l| (l.at_ms, l.text.clone())).collect();
    if has_detail {
        remember_words(&lines, timed);
    }
    Ok(Some((lines, has_words)))
}

async fn search_lrclib(client: &reqwest::Client, artist: &str, title: &str, album: &str, duration_s: i64) -> Result<(Vec<Line>, bool), String> {
    // Search, not the exact `/api/get`: players report album names and durations LRCLIB rarely matches exactly.
    let q = [("artist_name", artist), ("track_name", title)];
    let res = client.get("https://lrclib.net/api/search").query(&q).send().await.map_err(|e| e.to_string())?;
    let v: serde_json::Value = res.error_for_status().map_err(|e| e.to_string())?.json().await.map_err(|e| e.to_string())?;
    let hits = v.as_array().map_or(&[][..], Vec::as_slice);
    let Some(lrc) = pick(hits, album, duration_s) else { return Ok((Vec::new(), false)) };
    let timed = parse_lrc_timed(lrc);
    let has_words = timed.iter().any(|l| !l.words.is_empty());
    let lines: Vec<Line> = timed.iter().map(|l| (l.at_ms, l.text.clone())).collect();
    if has_words {
        remember_words(&lines, timed);
    }
    Ok((lines, has_words))
}

fn parse_total_duration_ms(v: &serde_json::Value) -> Option<i64> {
    if let Some(n) = v.as_f64().filter(|n| n.is_finite() && *n > 0.0) {
        return Some(if n < 10_000.0 { (n * 1000.0).round() as i64 } else { n.round() as i64 });
    }
    let s = v.as_str()?.trim();
    if s.is_empty() {
        return None;
    }
    let parts: Vec<&str> = s.split(':').collect();
    match parts.as_slice() {
        [m, sec] => stamp(&format!("{m}:{sec}")),
        [h, m, sec] => {
            let h: i64 = h.trim().parse().ok()?;
            if h < 0 {
                return None;
            }
            let rest = stamp(&format!("{m}:{sec}"))?;
            h.checked_mul(3_600_000)?.checked_add(rest)
        }
        _ => None,
    }
}

/// Parse a LyricsPlus `/v2/lyrics/get` JSON payload into word/syllable-timed lines.
///
/// Rejects unsynced responses and mismatched track cuts (e.g. a DJ mix whose `totalDuration`
/// differs from the player's duration by more than `LYRICSPLUS_DURATION_TOLERANCE_MS`), filters
/// overlapping `isBackground` syllables when lead vocals exist, and inserts empty gap markers on
/// long instrumental breaks.
pub fn parse_lyricsplus_json(v: &serde_json::Value, expected_duration_ms: i64) -> Option<Vec<TimedLine>> {
    if let Some(kind) = v.get("type").and_then(|t| t.as_str()) {
        if kind.eq_ignore_ascii_case("plain") || kind.eq_ignore_ascii_case("unsynced") {
            return None;
        }
    }
    if expected_duration_ms > 0 {
        if let Some(meta_dur) = v.get("metadata").and_then(|m| m.get("totalDuration")).and_then(parse_total_duration_ms) {
            if meta_dur > 0 && (meta_dur - expected_duration_ms).abs() > LYRICSPLUS_DURATION_TOLERANCE_MS {
                return None;
            }
        }
    }
    let arr = v.get("lyrics").and_then(|l| l.as_array())?;
    if arr.is_empty() {
        return None;
    }

    let mut raw: Vec<TimedLine> = Vec::with_capacity(arr.len());
    for item in arr {
        let time = item.get("time").and_then(|t| t.as_i64())?;
        if time < 0 {
            continue;
        }
        if expected_duration_ms > 0 && time > expected_duration_ms + 12_000 {
            return None;
        }
        let line_dur = item.get("duration").and_then(|d| d.as_i64()).unwrap_or(0).max(0);
        let syls = item.get("syllabus").and_then(|s| s.as_array()).map(Vec::as_slice).unwrap_or(&[]);
        if !syls.is_empty() {
            let has_lead = syls.iter().any(|s| {
                !s.get("isBackground").and_then(|b| b.as_bool()).unwrap_or(false)
                    && s.get("text").and_then(|t| t.as_str()).is_some_and(|t| !t.trim().is_empty())
            });
            let mut out = String::new();
            let mut char_len = 0usize;
            let mut pending_space = false;
            let mut words: Vec<Word> = Vec::new();
            let mut prev_start = 0i64;
            for s in syls {
                let is_bg = s.get("isBackground").and_then(|b| b.as_bool()).unwrap_or(false);
                if has_lead && is_bg {
                    continue;
                }
                let Some(piece) = s.get("text").and_then(|t| t.as_str()) else { continue };
                let s_time = s.get("time").and_then(|t| t.as_i64()).unwrap_or(time).max(0);
                let s_dur = s.get("duration").and_then(|d| d.as_i64()).unwrap_or(0).max(0);
                let start_ms = s_time.max(prev_start);
                prev_start = start_ms;
                let end_ms = (s_dur > 0).then(|| start_ms.saturating_add(s_dur));
                let had_leading_ws = piece.chars().next().is_some_and(char::is_whitespace);
                let had_trailing_ws = piece.chars().last().is_some_and(char::is_whitespace);
                if let Some((cs, ce)) = push_normalized(&mut out, &mut char_len, &mut pending_space, piece) {
                    words.push(Word { start_ms, end_ms, char_start: cs, char_end: ce });
                } else if (had_leading_ws || had_trailing_ws) && !out.is_empty() {
                    pending_space = true;
                }
                if had_trailing_ws && !out.is_empty() {
                    pending_space = true;
                }
            }
            if !out.is_empty() && !words.is_empty() {
                let at_ms = words[0].start_ms;
                let end_ms = words
                    .iter()
                    .filter_map(|w| w.end_ms)
                    .max()
                    .or_else(|| (line_dur > 0).then(|| time.saturating_add(line_dur)));
                raw.push(TimedLine { at_ms, end_ms, text: out, words });
                continue;
            }
        }
        let text = item.get("text").and_then(|t| t.as_str()).unwrap_or("").trim().to_string();
        if text.is_empty() {
            continue;
        }
        let end_ms = (line_dur > 0).then(|| time.saturating_add(line_dur));
        raw.push(TimedLine { at_ms: time, end_ms, text, words: Vec::new() });
    }

    if raw.is_empty() {
        return None;
    }
    raw.sort_by_key(|l| (l.at_ms, !l.text.is_empty()));

    // Insert empty instrumental-break markers when there is a real vocal gap between lines.
    let mut out: Vec<TimedLine> = Vec::with_capacity(raw.len() + 8);
    for i in 0..raw.len() {
        let cur_end = raw[i].end_ms;
        let next_at = raw.get(i + 1).map(|n| n.at_ms);
        out.push(raw[i].clone());
        if let (Some(end_ms), Some(next_ms)) = (cur_end, next_at) {
            if next_ms - end_ms >= INSTRUMENTAL_GAP_MS {
                out.push(TimedLine { at_ms: end_ms + 300, end_ms: Some(next_ms), text: String::new(), words: Vec::new() });
            }
        }
    }
    if expected_duration_ms > 0 {
        if let Some(last_end) = out.last().and_then(|l| l.end_ms) {
            if expected_duration_ms - last_end >= INSTRUMENTAL_GAP_MS + 1500 {
                out.push(TimedLine { at_ms: last_end + 300, end_ms: Some(expected_duration_ms), text: String::new(), words: Vec::new() });
            }
        }
    }
    Some(out)
}

/// The synced lyrics of the best hit: closest duration (within 5 s when known), same album, then enhanced word stamps.
fn pick<'a>(hits: &'a [serde_json::Value], album: &str, duration_s: i64) -> Option<&'a str> {
    hits.iter()
        .filter_map(|h| {
            let lrc = h.get("syncedLyrics")?.as_str().filter(|s| !s.trim().is_empty())?;
            let d = h.get("duration").and_then(|d| d.as_f64()).map_or(i64::MAX / 4, |d| (d.round() as i64 - duration_s).abs());
            if duration_s > 0 && d > 5 {
                return None;
            }
            let other_album = !album.is_empty() && h.get("albumName").and_then(|a| a.as_str()).is_none_or(|a| !a.eq_ignore_ascii_case(album));
            let no_words = !has_inline_stamps(lrc);
            Some(((if duration_s > 0 { d } else { 0 }, other_album, no_words), lrc))
        })
        .min_by_key(|(k, _)| *k)
        .map(|(_, lrc)| lrc)
}

/// `[mm:ss.xx] text` lines (several stamps on one line allowed), sorted by time; applies `[offset:±ms]`,
/// strips UTF-8 BOM, and preserves enhanced-LRC inline word stamps (`<mm:ss.xx>`); other metadata tags skipped.
pub fn parse_lrc_timed(src: &str) -> Vec<TimedLine> {
    let mut raw_lines: Vec<TimedLine> = Vec::new();
    let mut offset_ms: i64 = 0;
    for raw in src.trim_start_matches('\u{FEFF}').lines() {
        let mut rest = raw.trim();
        let mut stamps = Vec::new();
        while let Some(body) = rest.strip_prefix('[') {
            let Some(end) = body.find(']') else { break };
            let tag = &body[..end];
            if let Some(ms) = stamp(tag) {
                stamps.push(ms);
            } else {
                if stamps.is_empty() {
                    if let Some((k, v)) = tag.split_once(':') {
                        if k.trim().eq_ignore_ascii_case("offset") {
                            if let Ok(o) = v.trim().parse::<i64>() {
                                offset_ms = o;
                            }
                        }
                    }
                }
                break;
            }
            rest = body[end + 1..].trim_start();
        }
        if stamps.is_empty() {
            continue;
        }
        let first_stamp = stamps[0];
        let (text, base_words) = parse_inline_words(rest.trim(), first_stamp);
        for ms in stamps {
            let shift = ms - first_stamp;
            let words = if shift == 0 {
                base_words.clone()
            } else {
                base_words
                    .iter()
                    .map(|w| Word {
                        start_ms: w.start_ms.saturating_add(shift).max(0),
                        end_ms: w.end_ms.map(|e| e.saturating_add(shift).max(0)),
                        char_start: w.char_start,
                        char_end: w.char_end,
                    })
                    .collect()
            };
            let end_ms = words.last().and_then(|w| w.end_ms);
            raw_lines.push(TimedLine { at_ms: ms, end_ms, text: text.clone(), words });
        }
    }
    if offset_ms != 0 {
        for line in &mut raw_lines {
            line.at_ms = line.at_ms.saturating_sub(offset_ms).max(0);
            if let Some(end) = &mut line.end_ms {
                *end = end.saturating_sub(offset_ms).max(0);
            }
            for w in &mut line.words {
                w.start_ms = w.start_ms.saturating_sub(offset_ms).max(0);
                if let Some(end) = &mut w.end_ms {
                    *end = end.saturating_sub(offset_ms).max(0);
                }
            }
        }
    }
    // At an equal timestamp, keep sung text after an empty gap so `current()` picks the sung line.
    raw_lines.sort_by_key(|l| (l.at_ms, !l.text.is_empty()));
    raw_lines
}

/// `[mm:ss.xx] text` lines, sorted by time; applies `[offset:±ms]` and strips UTF-8 BOM and inline word tags.
pub fn parse_lrc(src: &str) -> Vec<Line> {
    parse_lrc_timed(src).into_iter().map(|l| (l.at_ms, l.text)).collect()
}

fn has_inline_stamps(s: &str) -> bool {
    let mut rest = s;
    while let Some(open) = rest.find('<') {
        let after = &rest[open + 1..];
        if let Some(close) = after.find('>') {
            if stamp(&after[..close]).is_some() {
                return true;
            }
        }
        rest = after;
    }
    false
}

fn push_normalized(out: &mut String, char_len: &mut usize, pending_space: &mut bool, piece: &str) -> Option<(usize, usize)> {
    let mut start = None;
    let mut end = 0usize;
    let mut had_leading_ws = false;
    for ch in piece.chars() {
        if ch.is_whitespace() {
            if start.is_none() {
                had_leading_ws = true;
            } else {
                *pending_space = true;
            }
            continue;
        }
        if (*pending_space || (start.is_none() && had_leading_ws)) && !out.is_empty() {
            out.push(' ');
            *char_len += 1;
        }
        *pending_space = false;
        let pos = *char_len;
        if start.is_none() {
            start = Some(pos);
        }
        out.push(ch);
        *char_len += 1;
        end = *char_len;
    }
    if start.is_none() && had_leading_ws && !out.is_empty() {
        *pending_space = true;
    }
    start.map(|s| (s, end))
}

/// Parse enhanced-LRC inline word stamps (`<00:12.34>`) while preserving literal `<...>` text.
fn parse_inline_words(s: &str, line_ms: i64) -> (String, Vec<Word>) {
    if !s.contains('<') {
        return (s.to_string(), Vec::new());
    }
    let mut segments: Vec<(Option<i64>, String)> = Vec::new();
    let mut cur_stamp: Option<i64> = None;
    let mut cur_text = String::new();
    let mut saw_stamp = false;
    let mut rest = s;
    while let Some(open) = rest.find('<') {
        cur_text.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        if let Some(close) = after.find('>') {
            if let Some(ms) = stamp(&after[..close]) {
                if !cur_text.is_empty() || saw_stamp {
                    segments.push((cur_stamp, std::mem::take(&mut cur_text)));
                }
                cur_stamp = Some(ms);
                saw_stamp = true;
                rest = &after[close + 1..];
                continue;
            }
        }
        cur_text.push('<');
        rest = after;
    }
    cur_text.push_str(rest);
    if !saw_stamp {
        return (s.to_string(), Vec::new());
    }
    segments.push((cur_stamp, cur_text));

    let mut out = String::with_capacity(s.len());
    let mut char_len = 0usize;
    let mut pending_space = false;
    let mut words: Vec<Word> = Vec::new();
    for (ts, piece) in segments {
        if let Some(ms) = ts {
            if let Some(prev) = words.last_mut() {
                if prev.end_ms.is_none() {
                    prev.end_ms = Some(ms);
                }
            }
        }
        if let Some((char_start, char_end)) = push_normalized(&mut out, &mut char_len, &mut pending_space, &piece) {
            words.push(Word {
                start_ms: ts.unwrap_or(line_ms),
                end_ms: None,
                char_start,
                char_end,
            });
        }
    }
    (out, words)
}

fn stamp(s: &str) -> Option<i64> {
    let (m, rest) = s.trim().split_once(':')?;
    let m: i64 = m.trim().parse().ok()?;
    if m < 0 {
        return None;
    }
    let rest = rest.trim();
    let (sec_str, frac_str) = match rest.split_once('.').or_else(|| rest.split_once(':')) {
        Some((a, b)) => (a, Some(b)),
        None => (rest, None),
    };
    if sec_str.is_empty() || !sec_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let sec: i64 = sec_str.parse().ok()?;
    let ms_frac = match frac_str {
        None => 0i64,
        Some(f) => {
            if f.is_empty() || !f.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let take = f.len().min(9);
            let scale = 10f64.powi(take as i32);
            let v: f64 = f[..take].parse().ok()?;
            (v / scale * 1000.0).round() as i64
        }
    };
    m.checked_mul(60_000)?.checked_add(sec.checked_mul(1000)?)?.checked_add(ms_frac)
}

/// The line showing at `ms`: the last one started, None before the first.
pub fn current(lines: &[Line], ms: i64) -> Option<usize> {
    lines.partition_point(|l| l.0 <= ms).checked_sub(1)
}

/// How much of line `i` is lit at `ms`, 0..1 (the karaoke fill). Uses word/syllable stamps when present;
/// line-level lyrics light up whole when they start.
pub fn sung(lines: &[Line], i: usize, ms: i64) -> f32 {
    if let Some(p) = with_words(lines, i, |timed| {
        if timed.get(i).is_some_and(|l| !l.words.is_empty()) {
            Some(timed_progress_with(timed, i, ms, 0, None))
        } else {
            None
        }
    })
    .flatten()
    {
        return p;
    }
    lines.get(i).map_or(0.0, |l| if ms >= l.0 { 1.0 } else { 0.0 })
}

/// Pixel-accurate version of `sung` using the caller's prefix-width measurement `(text, char_end) -> px`
/// so proportional typefaces stay aligned without shaping separate prefix strings.
pub fn sung_pixel(lines: &[Line], i: usize, ms: i64, mut measure_prefix: impl FnMut(&str, usize) -> f32) -> f32 {
    if let Some(p) = with_words(lines, i, |timed| {
        if timed.get(i).is_some_and(|l| !l.words.is_empty()) {
            Some(timed_progress_with(timed, i, ms, 0, Some(&mut measure_prefix)))
        } else {
            None
        }
    })
    .flatten()
    {
        return p;
    }
    lines.get(i).map_or(0.0, |l| if ms >= l.0 { 1.0 } else { 0.0 })
}

/// How far `ms` is through line `i`'s time on screen, 0..1 (up to the next line; 4 s for the last): what a line too
/// wide for its card scrolls with.
pub fn progress(lines: &[Line], i: usize, ms: i64) -> f32 {
    let Some(start) = lines.get(i).map(|l| l.0) else { return 0.0 };
    let end = lines.get(i + 1).map_or(start + 4000, |n| n.0);
    if end <= start {
        return 1.0;
    }
    ((ms - start) as f32 / (end - start) as f32).clamp(0.0, 1.0)
}

/// Estimate the song's normal vocal pace (ms/char) from non-empty lines, ignoring long pauses.
fn ms_per_char<'a>(len: usize, get: impl Fn(usize) -> (i64, &'a str)) -> f32 {
    let mut rates: Vec<f32> = Vec::new();
    for idx in 0..len.saturating_sub(1) {
        let (start, text) = get(idx);
        let chars = text.trim().chars().count();
        if chars < 6 {
            continue;
        }
        let next = get(idx + 1).0;
        let span = next - start;
        if span <= 0 || span > 10_000 {
            continue;
        }
        let r = span as f32 / chars as f32;
        if (25.0..=260.0).contains(&r) {
            rates.push(r);
        }
    }
    if rates.len() < 3 {
        return 85.0;
    }
    rates.sort_by(|a, b| a.total_cmp(b));
    rates[rates.len() / 4].clamp(45.0, 125.0)
}

fn song_ms_per_char(lines: &[Line]) -> f32 {
    ms_per_char(lines.len(), |i| (lines[i].0, lines[i].1.as_str()))
}

fn timed_ms_per_char(timed: &[TimedLine]) -> f32 {
    ms_per_char(timed.len(), |i| (timed[i].at_ms, timed[i].text.as_str()))
}

/// Character fraction where the final word of `text` starts (0.0 for a single word).
fn last_word_start_frac(text: &str) -> f32 {
    let trimmed = text.trim();
    let total = trimmed.chars().count();
    if total == 0 {
        return 0.0;
    }
    let mut last_space = None;
    for (idx, ch) in trimmed.chars().enumerate() {
        if ch.is_whitespace() {
            last_space = Some(idx);
        }
    }
    match last_space {
        Some(s) if s + 1 < total => (s + 1) as f32 / total as f32,
        _ => 0.0,
    }
}

/// Map elapsed time within a line-level LRC interval to highlight progress (0..1): normal lines sweep linearly,
/// while stretched lines (held final note or trailing gap) keep lead-in words at vocal pace and hold the last word.
fn line_level_progress(text: &str, elapsed_ms: i64, span_ms: i64, ms_per_char: f32) -> f32 {
    if elapsed_ms <= 0 {
        return 0.0;
    }
    if span_ms <= 0 || elapsed_ms >= span_ms {
        return 1.0;
    }
    let span = span_ms as f32;
    let elapsed = elapsed_ms as f32;
    let chars = text.trim().chars().count().max(1) as f32;
    let natural = (180.0 + chars * ms_per_char).clamp(800.0, 4600.0);
    if span <= natural * 1.15 {
        return (elapsed / span).clamp(0.0, 1.0);
    }
    let split = last_word_start_frac(text);
    if split <= 0.0 {
        let hold = span.min(4500.0);
        return (elapsed / hold.max(1.0)).clamp(0.0, 1.0);
    }
    let lead_ms = natural * split;
    let tail_natural = natural * (1.0 - split);
    let hold_ms = (tail_natural + (span - natural) * 0.45).min(tail_natural + 3200.0).min(span - lead_ms);
    if elapsed <= lead_ms {
        (elapsed / lead_ms.max(1.0)) * split
    } else {
        let tail_frac = ((elapsed - lead_ms) / hold_ms.max(1.0)).clamp(0.0, 1.0);
        (split + tail_frac * (1.0 - split)).clamp(0.0, 1.0)
    }
}

/// Highlight progress for line `i` at `ms`, 0..1: word/syllable-timed when cached for `lines`,
/// otherwise explicit line duration or line-level vocal pacing with held final-word sustain.
pub fn line_progress(lines: &[Line], i: usize, ms: i64, duration_ms: i64) -> f32 {
    if let Some(p) = with_words(lines, i, |timed| timed_progress_with(timed, i, ms, duration_ms, None)) {
        return p;
    }
    line_progress_plain(lines, i, ms, duration_ms)
}

/// Pixel-accurate highlight progress for line `i` at `ms`, 0..1, mapping timed word/syllable boundaries
/// through the caller's prefix-width measurement `(text, char_end) -> px` so proportional glyphs
/// (`i`/`l` vs `W`/`M`) stay aligned without shaping separate prefix strings.
pub fn line_pixel_progress(
    lines: &[Line],
    i: usize,
    ms: i64,
    duration_ms: i64,
    mut measure_prefix: impl FnMut(&str, usize) -> f32,
) -> f32 {
    if let Some(p) = with_words(lines, i, |timed| timed_progress_with(timed, i, ms, duration_ms, Some(&mut measure_prefix))) {
        return p;
    }
    line_progress_plain(lines, i, ms, duration_ms)
}

fn line_progress_plain(lines: &[Line], i: usize, ms: i64, duration_ms: i64) -> f32 {
    let Some((start, text)) = lines.get(i) else { return 0.0 };
    let start = *start;
    if ms <= start {
        return 0.0;
    }
    let next_ms = lines.get(i + 1..).and_then(|tail| tail.iter().find(|n| n.0 > start)).map(|n| n.0);
    let end = next_ms.unwrap_or_else(|| {
        if duration_ms > start {
            start + (duration_ms - start).min(4000)
        } else {
            start + 4000
        }
    });
    if end <= start {
        return 1.0;
    }
    line_level_progress(text, ms - start, end - start, song_ms_per_char(lines))
}

/// Highlight progress for `timed[i]` at `ms`, 0..1: uses word/syllable spans when present,
/// explicit line end duration when present, else line-level vocal pacing.
pub fn timed_progress(timed: &[TimedLine], i: usize, ms: i64, duration_ms: i64) -> f32 {
    timed_progress_with(timed, i, ms, duration_ms, None)
}

pub fn timed_progress_with(
    timed: &[TimedLine],
    i: usize,
    ms: i64,
    duration_ms: i64,
    measure_prefix: Option<&mut dyn FnMut(&str, usize) -> f32>,
) -> f32 {
    let Some(line) = timed.get(i) else { return 0.0 };
    let next_ms = timed.get(i + 1..).and_then(|tail| tail.iter().find(|n| n.at_ms > line.at_ms)).map(|n| n.at_ms);
    if line.words.is_empty() {
        if ms <= line.at_ms {
            return 0.0;
        }
        if let Some(explicit_end) = line.end_ms.filter(|&e| e > line.at_ms) {
            return ((ms - line.at_ms) as f32 / (explicit_end - line.at_ms) as f32).clamp(0.0, 1.0);
        }
        let end = next_ms.unwrap_or_else(|| {
            if duration_ms > line.at_ms {
                line.at_ms + (duration_ms - line.at_ms).min(4000)
            } else {
                line.at_ms + 4000
            }
        });
        if end <= line.at_ms {
            return 1.0;
        }
        return line_level_progress(&line.text, ms - line.at_ms, end - line.at_ms, timed_ms_per_char(timed));
    }
    let total = line.text.chars().count();
    if total == 0 {
        return if ms >= line.at_ms { 1.0 } else { 0.0 };
    }
    if ms < line.words[0].start_ms {
        return 0.0;
    }
    let mut done_chars = 0usize;
    let mut active: Option<(usize, usize, f32)> = None;
    for (wi, w) in line.words.iter().enumerate() {
        if ms < w.start_ms {
            break;
        }
        let end_ms = w
            .end_ms
            .or_else(|| line.words.get(wi + 1).map(|n| n.start_ms))
            .or(line.end_ms)
            .or(next_ms)
            .unwrap_or_else(|| {
                if duration_ms > w.start_ms {
                    duration_ms.min(w.start_ms + 4000)
                } else {
                    w.start_ms + 1000
                }
            });
        if ms >= end_ms || end_ms <= w.start_ms {
            done_chars = w.char_end.min(total);
        } else {
            let frac = (ms - w.start_ms) as f32 / (end_ms - w.start_ms) as f32;
            active = Some((w.char_start.min(total), w.char_end.min(total), frac));
            break;
        }
    }
    if let Some(meas) = measure_prefix {
        let total_w = meas(&line.text, total);
        if total_w > 0.0 {
            return match active {
                Some((cs, ce, frac)) => {
                    let x0 = if cs == 0 { 0.0 } else { meas(&line.text, cs) };
                    let x1 = meas(&line.text, ce);
                    ((x0 + frac * (x1 - x0)) / total_w).clamp(0.0, 1.0)
                }
                None => {
                    if done_chars >= total {
                        1.0
                    } else if done_chars == 0 {
                        0.0
                    } else {
                        (meas(&line.text, done_chars) / total_w).clamp(0.0, 1.0)
                    }
                }
            };
        }
    }
    let lit = match active {
        Some((cs, ce, frac)) => cs as f32 + frac * (ce - cs) as f32,
        None => done_chars as f32,
    };
    (lit / total as f32).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_lights_up_whole_when_it_starts() {
        let lines = vec![(1000, "on est la".to_string()), (3000, "b".to_string())];
        assert_eq!(sung(&lines, 0, 999), 0.0);
        assert_eq!(sung(&lines, 0, 1000), 1.0);
        assert_eq!(sung(&lines, 5, 0), 0.0);
        assert_eq!(progress(&lines, 0, 2000), 0.5);
        assert_eq!(progress(&lines, 1, 5000), 0.5);
    }

    #[test]
    fn lrc_lines_are_timed_sorted_and_tags_skipped() {
        let lines = parse_lrc("[ar:Someone]\n[00:12.50] Second\n[00:01.00] [01:00.00] Twice\n[00:05.20]\nno stamp");
        assert_eq!(lines, vec![(1000, "Twice".into()), (5200, String::new()), (12500, "Second".into()), (60000, "Twice".into())]);
    }

    #[test]
    fn lrc_handles_bom_offset_sign_and_colon_centiseconds() {
        // Positive offset shifts timestamps earlier; negative offset delays them.
        let earlier = parse_lrc("\u{FEFF}[offset:+500]\n[00:02.00]<00:02.00>Hello <00:02.40>world\n[00:00.20]Early");
        assert_eq!(earlier, vec![(0, "Early".into()), (1500, "Hello world".into())]);

        let later = parse_lrc("[offset:-500]\n[00:02:25]Delayed");
        assert_eq!(later, vec![(2750, "Delayed".into())]);

        assert_eq!(stamp("-1:00.00"), None);
        assert_eq!(stamp("00:inf"), None);
        assert_eq!(stamp("00:1e5"), None);
    }

    #[test]
    fn enhanced_lrc_preserves_word_timings_and_offset() {
        let src = "[offset:+500]\n[00:10.00] <00:10.20>Hello <00:10.80>world<00:11.60>\n[00:15.00] Next";
        let timed = parse_lrc_timed(src);
        assert_eq!(timed.len(), 2);
        assert_eq!(timed[0].at_ms, 9500);
        assert_eq!(timed[0].text, "Hello world");
        assert_eq!(
            timed[0].words,
            vec![
                Word { start_ms: 9700, end_ms: Some(10300), char_start: 0, char_end: 5 },
                Word { start_ms: 10300, end_ms: Some(11100), char_start: 6, char_end: 11 },
            ]
        );
        // Before first word starts at 9700: still 0.
        assert_eq!(timed_progress(&timed, 0, 9600, 0), 0.0);
        // Halfway through "Hello" (9700..10300): 2.5 / 11 chars.
        assert!((timed_progress(&timed, 0, 10000, 0) - 2.5 / 11.0).abs() < 1e-4);
        // Halfway through "world" (10300..11100): (6 + 2.5) / 11 chars.
        assert!((timed_progress(&timed, 0, 10700, 0) - 8.5 / 11.0).abs() < 1e-4);
        // After trailing end tag (11100), even before next line (14500): fully lit.
        assert_eq!(timed_progress(&timed, 0, 11100, 0), 1.0);
    }

    #[test]
    fn enhanced_lrc_handles_syllables_pauses_and_literal_angle_brackets() {
        let timed = parse_lrc_timed("[00:01.00]<00:01.00>To<00:01.40>night<00:01.80> <00:02.20><3<00:02.60>");
        assert_eq!(timed[0].text, "Tonight <3");
        assert_eq!(timed[0].words.len(), 3);
        assert_eq!(timed[0].words[0], Word { start_ms: 1000, end_ms: Some(1400), char_start: 0, char_end: 2 });
        assert_eq!(timed[0].words[1], Word { start_ms: 1400, end_ms: Some(1800), char_start: 2, char_end: 7 });
        assert_eq!(timed[0].words[2], Word { start_ms: 2200, end_ms: Some(2600), char_start: 8, char_end: 10 });
        // Pauses at "Tonight" (7/10) during the silent gap 1800..2200.
        assert!((timed_progress(&timed, 0, 2000, 0) - 0.7).abs() < 1e-4);
    }

    #[test]
    fn line_progress_keeps_lead_words_at_vocal_pace_and_stretches_held_last_word() {
        // Long interval (12.6 s) followed by normal verse lines (~90-105 ms/char): lead words must finish in ~4 s
        // instead of crawling across all 12.6 s, while the final word stretches across the sustain.
        let lines = vec![
            (3_910, "Oh to feel your hands run through my hair again".into()),
            (16_500, String::new()),
            (44_410, "Is that too much to ask for?".into()),
            (46_350, "Shall I beg?".into()),
            (48_880, "I can't forget".into()),
            (50_430, "You know that it's killing me inside".into()),
            (54_090, "Cuz it should've been me instead that night".into()),
            (58_050, "Next".into()),
        ];
        // At +3.5 s into the 12.6 s line, lead-in words should already be ~75%+ lit (linear would be 28%).
        let p_mid = line_progress(&lines, 0, 3_910 + 3_500, 120_000);
        assert!(p_mid > 0.72 && p_mid < 0.90, "expected natural vocal pace, got {p_mid:.3}");
        // At +4.5 s, all lead words are lit and only the final word ("again") is still extending.
        let p_hold = line_progress(&lines, 0, 3_910 + 4_500, 120_000);
        assert!(p_hold >= 0.88 && p_hold < 0.98, "expected held last word, got {p_hold:.3}");
        // Normal-speed verse line sweeps linearly across its exact timestamp span.
        let p_fast = line_progress(&lines, 2, 44_410 + 970, 120_000);
        assert!((p_fast - 0.5).abs() < 1e-4, "normal line should stay linear, got {p_fast:.3}");
        // Last line finishes with the track when less than 4 s remain.
        let last = lines.len() - 1;
        assert!((line_progress(&lines, last, 59_050, 60_050) - 0.5).abs() < 1e-4);
        assert_eq!(line_progress(&lines, last, 60_050, 60_050), 1.0);
    }

    #[test]
    fn duplicate_timestamp_prefers_sung_line_over_empty_gap() {
        let lines = parse_lrc("[00:10.00] Hello\n[00:10.00]\n[00:14.00] World");
        let idx = current(&lines, 10_500).unwrap();
        assert_eq!(lines[idx].1, "Hello");
    }

    #[test]
    fn cached_enhanced_words_drive_line_progress_and_sung() {
        let src = "[00:05.00]<00:05.00>Alpha <00:06.00>Omega<00:07.00>\n[00:12.00]End";
        let timed = parse_lrc_timed(src);
        let lines: Vec<Line> = timed.iter().map(|l| (l.at_ms, l.text.clone())).collect();
        remember_words(&lines, timed);
        // Halfway through "Alpha" (5 chars out of 11): 2.5 / 11.
        assert!((line_progress(&lines, 0, 5500, 20_000) - 2.5 / 11.0).abs() < 1e-4);
        assert!((sung(&lines, 0, 5500) - 2.5 / 11.0).abs() < 1e-4);
        // Finished at 7000 ms (trailing word tag), well before next line at 12000 ms.
        assert_eq!(line_progress(&lines, 0, 7000, 20_000), 1.0);
    }

    #[test]
    fn the_closest_duration_with_synced_lyrics_wins() {
        let hits: Vec<serde_json::Value> = serde_json::from_str(
            r#"[{"duration":200,"syncedLyrics":"[00:01.00]far"},{"duration":181,"albumName":"X","syncedLyrics":"[00:01.00]near"},
                {"duration":180,"syncedLyrics":null},{"duration":179,"albumName":"Y","syncedLyrics":"[00:01.00]same"},
                {"duration":179,"albumName":"Y","syncedLyrics":"[00:01.00]<00:01.00>word <00:01.50>timed"}]"#,
        )
        .unwrap();
        assert_eq!(pick(&hits, "Y", 180), Some("[00:01.00]<00:01.00>word <00:01.50>timed"));
        assert_eq!(pick(&hits, "", 150), None, "nothing within 5 s");
    }

    #[test]
    fn the_current_line_is_the_last_one_started() {
        let lines = parse_lrc("[00:01.00]a\n[00:05.00]b");
        assert_eq!(current(&lines, 500), None);
        assert_eq!(current(&lines, 1000), Some(0));
        assert_eq!(current(&lines, 4999), Some(0));
        assert_eq!(current(&lines, 9000), Some(1));
    }

    #[test]
    fn lyricsplus_parses_syllables_filters_background_inserts_gaps_and_validates_duration() {
        let payload = serde_json::json!({
            "type": "Word",
            "metadata": { "source": "Apple", "totalDuration": "3:50.435" },
            "lyrics": [
                {
                    "time": 14818, "duration": 2881,
                    "text": "Turn every situation into heaven, yeah",
                    "syllabus": [
                        { "time": 14818, "duration": 285, "text": "Turn " },
                        { "time": 15103, "duration": 256, "text": "every " },
                        { "time": 15359, "duration": 761, "text": "situation " },
                        { "time": 16120, "duration": 179, "text": "into " },
                        { "time": 16299, "duration": 623, "text": "heaven, " },
                        { "time": 16922, "duration": 777, "text": "yeah" }
                    ]
                },
                {
                    "time": 24961, "duration": 3457,
                    "text": "I'm just a poor boy (Ooh, poor)",
                    "syllabus": [
                        { "time": 24961, "duration": 433, "text": "I'm " },
                        { "time": 25394, "duration": 418, "text": "just " },
                        { "time": 25812, "duration": 453, "text": "a " },
                        { "time": 26294, "duration": 850, "text": "poor " },
                        { "time": 27144, "duration": 1170, "text": "boy " },
                        { "time": 25052, "duration": 2497, "text": "(Ooh, ", "isBackground": true },
                        { "time": 27549, "duration": 869, "text": "poor)", "isBackground": true }
                    ]
                },
                {
                    "time": 28500, "duration": 2000,
                    "text": "Is this just fantasy?",
                    "syllabus": [
                        { "time": 28500, "duration": 400, "text": "Is " },
                        { "time": 28900, "duration": 400, "text": "this " },
                        { "time": 29300, "duration": 400, "text": "just " },
                        { "time": 29700, "duration": 300, "text": "fan" },
                        { "time": 30000, "duration": 200, "text": "ta" },
                        { "time": 30200, "duration": 300, "text": "sy?" }
                    ]
                }
            ]
        });

        // Wrong track cut (e.g. 5:26 track vs 3:50 payload) is rejected cleanly.
        assert!(parse_lyricsplus_json(&payload, 326_000).is_none());

        let timed = parse_lyricsplus_json(&payload, 230_000).expect("matching duration parses");
        // Line 0 + auto instrumental gap at 17699+300 before 24961 + Line 1 + Line 2 + trailing outro gap.
        assert_eq!(timed[0].text, "Turn every situation into heaven, yeah");
        assert_eq!(timed[1].text, "");
        assert_eq!(timed[1].at_ms, 17999);
        assert_eq!(timed[2].text, "I'm just a poor boy");
        assert_eq!(timed[3].text, "Is this just fantasy?");
        assert_eq!(timed[3].words.len(), 6);
        assert_eq!(timed[3].words[3].char_start, 13);
        assert_eq!(timed[3].words[3].char_end, 16); // "fan"
        assert_eq!(timed[3].words[4].char_start, 16);
        assert_eq!(timed[3].words[4].char_end, 18); // "ta"
        assert_eq!(timed[3].words[5].char_start, 18);
        assert_eq!(timed[3].words[5].char_end, 21); // "sy?"

        // At 16850 ms on Despacito line 0, "Turn every situation into heaven," is nearly finished (~84%), not ~50%.
        let p = timed_progress(&timed, 0, 16850, 230_000);
        assert!(p > 0.80 && p < 0.90, "expected end of 'heaven', got {p:.3}");

        // Proportional pixel measurement maps narrow vs wide glyphs accurately.
        let narrow_wide = vec![TimedLine {
            at_ms: 0,
            end_ms: Some(2200),
            text: "iii WWW".into(),
            words: vec![
                Word { start_ms: 0, end_ms: Some(1000), char_start: 0, char_end: 3 },
                Word { start_ms: 1200, end_ms: Some(2200), char_start: 4, char_end: 7 },
            ],
        }];
        let mut meas = |s: &str, char_end: usize| -> f32 {
            s.chars()
                .take(char_end)
                .map(|c| match c {
                    'i' => 4.0,
                    ' ' => 4.0,
                    'W' => 16.0,
                    _ => 10.0,
                })
                .sum()
        };
        // Total width = 3*4 + 4 + 3*16 = 64.
        // Mid "iii" (500 ms): 6/64 = 0.09375.
        let px_mid = timed_progress_with(&narrow_wide, 0, 500, 5000, Some(&mut meas));
        assert!((px_mid - 6.0 / 64.0).abs() < 1e-4, "expected 0.09375, got {px_mid:.4}");
        // Inter-word gap after "iii" (1100 ms): 12/64 = 0.1875 (vs 3/7 = 0.428 by char count).
        let px_gap = timed_progress_with(&narrow_wide, 0, 1100, 5000, Some(&mut meas));
        assert!((px_gap - 12.0 / 64.0).abs() < 1e-4, "expected 0.1875, got {px_gap:.4}");
        // Start of "WWW" (1200 ms): 16/64 = 0.2500.
        let px_w = timed_progress_with(&narrow_wide, 0, 1200, 5000, Some(&mut meas));
        assert!((px_w - 16.0 / 64.0).abs() < 1e-4, "expected 0.2500, got {px_w:.4}");
    }
}
