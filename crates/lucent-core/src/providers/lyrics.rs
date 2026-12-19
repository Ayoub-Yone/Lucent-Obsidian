//! Synced lyrics for the playing track from LRCLIB (lrclib.net: free, no account, no key). Only asked while the user
//! turned « Afficher les paroles » on: the request carries the track's artist, title, album and duration, nothing else.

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

/// One parsed LRC line with optional enhanced-LRC word spans (`<mm:ss.xx>`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimedLine {
    pub at_ms: i64,
    pub text: String,
    pub words: Vec<Word>,
}

static HAS_WORDS: AtomicBool = AtomicBool::new(false);
static WORD_CACHE: LazyLock<Mutex<Vec<(u64, Vec<TimedLine>)>>> = LazyLock::new(Default::default);

fn lines_key(lines: &[Line]) -> u64 {
    let mut h = DefaultHasher::new();
    lines.hash(&mut h);
    h.finish()
}

fn remember_words(lines: &[Line], timed: Vec<TimedLine>) {
    let key = lines_key(lines);
    if let Ok(mut cache) = WORD_CACHE.lock() {
        cache.retain(|(k, _)| *k != key);
        if cache.len() >= 16 {
            cache.remove(0);
        }
        cache.push((key, timed));
        HAS_WORDS.store(true, Ordering::Release);
    }
}

fn with_words<T>(lines: &[Line], f: impl FnOnce(&[TimedLine]) -> T) -> Option<T> {
    if !HAS_WORDS.load(Ordering::Acquire) {
        return None;
    }
    let key = lines_key(lines);
    let cache = WORD_CACHE.lock().ok()?;
    let timed = cache.iter().rev().find(|(k, _)| *k == key).map(|(_, t)| t.as_slice())?;
    (timed.len() == lines.len()).then(|| f(timed))
}

/// The synced lyrics of a track, or an empty list when LRCLIB has none (or only plain, untimed lyrics).
pub async fn fetch(artist: &str, title: &str, album: &str, duration_s: i64) -> Result<Vec<Line>, String> {
    fetch_for("", artist, title, album, duration_s.saturating_mul(1000)).await
}

/// Fetches synced lyrics for the active `source` player (`sourceApp` AUMID), checking Spotifast's local lyrics cache
/// first and retrying LRCLIB with cleaned artist/title strings when raw metadata misses.
pub async fn fetch_for(source: &str, artist: &str, title: &str, album: &str, duration_ms: i64) -> Result<Vec<Line>, String> {
    let from_spotifast = super::spotifast::is_spotifast_aumid(source);
    if from_spotifast {
        if let Some(cached) = super::spotifast::cached_lyrics(None, artist, title, album, duration_ms) {
            return Ok(cached);
        }
    }

    let duration_s = if duration_ms > 0 { (duration_ms + 500) / 1000 } else { 0 };
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(8))
        .timeout(Duration::from_secs(12))
        .user_agent(concat!("LucentObsidian/", env!("CARGO_PKG_VERSION"), " (Windows)"))
        .build()
        .map_err(|e| e.to_string())?;

    let mut lrclib_err = None;
    match search_lrclib(&client, artist, title, album, duration_s).await {
        Ok(lines) if !lines.is_empty() => return Ok(lines),
        Ok(_) => {}
        Err(e) => lrclib_err = Some(e),
    }

    let cleaned_artist = super::spotifast::clean_artist(artist);
    let cleaned_title = super::spotifast::clean_title(title);
    if cleaned_artist != artist.trim() || cleaned_title != title.trim() {
        match search_lrclib(&client, &cleaned_artist, &cleaned_title, album, duration_s).await {
            Ok(lines) if !lines.is_empty() => return Ok(lines),
            Ok(_) => {}
            Err(e) if lrclib_err.is_none() => lrclib_err = Some(e),
            Err(_) => {}
        }
    }

    if from_spotifast {
        // Spotifast fetches Spotify/LRCLIB asynchronously on track start; check once more after the network round-trip.
        if let Some(cached) = super::spotifast::cached_lyrics(None, artist, title, album, duration_ms) {
            return Ok(cached);
        }
        tokio::time::sleep(Duration::from_millis(750)).await;
        if let Some(cached) = super::spotifast::cached_lyrics(None, artist, title, album, duration_ms) {
            return Ok(cached);
        }
    }

    match lrclib_err {
        Some(e) => Err(e),
        None => Ok(Vec::new()),
    }
}

async fn search_lrclib(client: &reqwest::Client, artist: &str, title: &str, album: &str, duration_s: i64) -> Result<Vec<Line>, String> {
    // Search, not the exact `/api/get`: players report album names and durations LRCLIB rarely matches exactly.
    let q = [("artist_name", artist), ("track_name", title)];
    let res = client.get("https://lrclib.net/api/search").query(&q).send().await.map_err(|e| e.to_string())?;
    let v: serde_json::Value = res.error_for_status().map_err(|e| e.to_string())?.json().await.map_err(|e| e.to_string())?;
    let hits = v.as_array().map_or(&[][..], Vec::as_slice);
    let Some(lrc) = pick(hits, album, duration_s) else { return Ok(Vec::new()) };
    let timed = parse_lrc_timed(lrc);
    let lines: Vec<Line> = timed.iter().map(|l| (l.at_ms, l.text.clone())).collect();
    if timed.iter().any(|l| !l.words.is_empty()) {
        remember_words(&lines, timed);
    }
    Ok(lines)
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
            raw_lines.push(TimedLine { at_ms: ms, text: text.clone(), words });
        }
    }
    if offset_ms != 0 {
        for line in &mut raw_lines {
            line.at_ms = line.at_ms.saturating_sub(offset_ms).max(0);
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

/// How much of line `i` is lit at `ms`, 0..1 (the karaoke fill). Uses enhanced-LRC word stamps when present;
/// line-level lyrics light up whole when they start.
pub fn sung(lines: &[Line], i: usize, ms: i64) -> f32 {
    if let Some(p) = with_words(lines, |timed| timed_progress(timed, i, ms, 0)) {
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
fn song_ms_per_char(lines: &[Line]) -> f32 {
    let mut rates: Vec<f32> = Vec::new();
    for (idx, (start, text)) in lines.iter().enumerate() {
        let chars = text.trim().chars().count();
        if chars < 6 {
            continue;
        }
        let Some(next) = lines.get(idx + 1).map(|n| n.0) else { continue };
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

/// Highlight progress for line `i` at `ms`, 0..1: word-by-word when enhanced-LRC stamps are cached for `lines`,
/// otherwise line-level vocal pacing with held final-word sustain on long intervals.
pub fn line_progress(lines: &[Line], i: usize, ms: i64, duration_ms: i64) -> f32 {
    if let Some(p) = with_words(lines, |timed| timed_progress(timed, i, ms, duration_ms)) {
        return p;
    }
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

/// Highlight progress for `timed[i]` at `ms`, 0..1: uses word spans when present, else line-level vocal pacing.
pub fn timed_progress(timed: &[TimedLine], i: usize, ms: i64, duration_ms: i64) -> f32 {
    let Some(line) = timed.get(i) else { return 0.0 };
    let next_ms = timed.get(i + 1..).and_then(|tail| tail.iter().find(|n| n.at_ms > line.at_ms)).map(|n| n.at_ms);
    if line.words.is_empty() {
        if ms <= line.at_ms {
            return 0.0;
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
        let plain: Vec<Line> = timed.iter().map(|l| (l.at_ms, l.text.clone())).collect();
        return line_level_progress(&line.text, ms - line.at_ms, end - line.at_ms, song_ms_per_char(&plain));
    }
    let total = line.text.chars().count();
    if total == 0 {
        return if ms >= line.at_ms { 1.0 } else { 0.0 };
    }
    if ms < line.words[0].start_ms {
        return 0.0;
    }
    let mut lit = 0.0f32;
    for (wi, w) in line.words.iter().enumerate() {
        if ms < w.start_ms {
            break;
        }
        let end_ms = w
            .end_ms
            .or_else(|| line.words.get(wi + 1).map(|n| n.start_ms))
            .or(next_ms)
            .unwrap_or_else(|| {
                if duration_ms > w.start_ms {
                    duration_ms.min(w.start_ms + 4000)
                } else {
                    w.start_ms + 1000
                }
            });
        if ms >= end_ms || end_ms <= w.start_ms {
            lit = w.char_end as f32;
        } else {
            let frac = (ms - w.start_ms) as f32 / (end_ms - w.start_ms) as f32;
            lit = w.char_start as f32 + frac * (w.char_end - w.char_start) as f32;
            break;
        }
    }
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
}
