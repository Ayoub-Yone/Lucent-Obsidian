//! Synced lyrics for the playing track, from LRCLIB (lrclib.net) and the services of `lyric_sources`. Only asked while the user
//! turned « Afficher les paroles » on: the request carries the track's artist, title, album and duration, nothing else.

use std::time::Duration;

pub use super::lyric_sources::Early;

/// One timed line: milliseconds from the start of the track, its text (empty = an instrumental gap) and, when its words
/// are timed too, how far it is sung and when: (ms, bytes of the text), from each word's start to the end of the line.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Line(pub i64, pub String, #[serde(default)] pub Vec<(i64, usize)>);

impl Line {
    /// The light is still on its way through the words at `ms`.
    pub fn filling(&self, ms: i64) -> bool {
        self.2.last().is_some_and(|end| ms < end.0)
    }
}

/// The synced lyrics of a track, or an empty list when nobody has any (or only plain, untimed lyrics).
pub async fn fetch(artist: &str, title: &str, album: &str, duration_s: i64) -> Result<Vec<Line>, String> {
    fetch_for("", artist, title, album, duration_s.saturating_mul(1000), &|_| ()).await
}

/// Fetches synced lyrics for the active `source` player (`sourceApp` AUMID). Spotifast's local cache only times lines: it
/// is one answer among the services', and the one left offline. `early` hears the first lyrics found, before the best.
pub async fn fetch_for(source: &str, artist: &str, title: &str, album: &str, duration_ms: i64, early: Early<'_>) -> Result<Vec<Line>, String> {
    let from_spotifast = super::spotifast::is_spotifast_aumid(source);
    let cached = || super::spotifast::cached_lyrics(None, artist, title, album, duration_ms).filter(|_| from_spotifast);
    let secs = if duration_ms > 0 { (duration_ms + 500) / 1000 } else { 0 };
    let track = super::lyric_sources::Track { artist: artist.into(), title: title.into(), album: album.into(), secs };
    let found = super::lyric_sources::find(&client()?, &track, cached(), early).await;
    if from_spotifast && found.as_ref().map_or(true, |l| l.is_empty()) {
        // Spotifast fetches Spotify/LRCLIB asynchronously on track start; check once more after the network round-trip.
        tokio::time::sleep(Duration::from_millis(750)).await;
        if let Some(cached) = cached() {
            return Ok(cached);
        }
    }
    found
}

pub(super) fn client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(8))
        .timeout(Duration::from_secs(12))
        .user_agent(concat!("LucentObsidian/", env!("CARGO_PKG_VERSION"), " (Windows)"))
        .build()
        .map_err(|e| e.to_string())
}

/// Every version of a song LRCLIB has, whatever its length.
pub(super) async fn hits(client: &reqwest::Client, artist: &str, title: &str) -> Result<Vec<serde_json::Value>, String> {
    // Search, not the exact `/api/get`: players report album names and durations LRCLIB rarely matches exactly.
    let q = [("artist_name", artist), ("track_name", title)];
    let res = client.get("https://lrclib.net/api/search").query(&q).send().await.map_err(|e| e.to_string())?;
    let v: serde_json::Value = res.error_for_status().map_err(|e| e.to_string())?.json().await.map_err(|e| e.to_string())?;
    Ok(v.as_array().cloned().unwrap_or_default())
}

/// The hits with synced lyrics, best first: the closest duration (within 5 s when the player gave one), then one with timed
/// words, the same album breaking ties. The duration first: another cut of the song starts seconds earlier or later.
pub(super) fn ranked<'a>(hits: &'a [serde_json::Value], album: &str, duration_s: i64) -> Vec<&'a serde_json::Value> {
    let mut out: Vec<_> = hits
        .iter()
        .filter_map(|h| {
            h.get("syncedLyrics")?.as_str().filter(|s| !s.trim().is_empty())?;
            let d = h.get("duration").and_then(|d| d.as_f64()).map_or(i64::MAX / 4, |d| (d.round() as i64 - duration_s).abs());
            if duration_s > 0 && d > 5 {
                return None;
            }
            let no_words = h.get("hasWordSync").and_then(|w| w.as_bool()) != Some(true);
            let other_album = !album.is_empty() && h.get("albumName").and_then(|a| a.as_str()).is_none_or(|a| !a.eq_ignore_ascii_case(album));
            Some((if duration_s > 0 { (d, no_words, other_album) } else { (0, false, other_album) }, h))
        })
        .collect();
    out.sort_by_key(|(k, _)| *k);
    out.into_iter().map(|(_, h)| h).collect()
}

/// A hit's lines: with their words when LRCLIB times those, else its LRC.
pub(super) fn lines(hit: &serde_json::Value) -> Vec<Line> {
    let get = |key: &str| hit.get(key).and_then(|v| v.as_str()).unwrap_or_default();
    parse_lyricsfile(get("lyricsfile")).unwrap_or_else(|| parse_lrc(get("syncedLyrics")))
}

/// A `lyricsfile`, LRCLIB's own format for timed words. It is YAML, always written the same way: one `key: value` per
/// row, `- text: …` at the margin for a line, indented for a word of it. None when it is anything else or times no words.
fn parse_lyricsfile(src: &str) -> Option<Vec<Line>> {
    #[derive(Default)]
    struct Timed {
        text: String,
        start: i64,
        end: i64,
    }
    let mut lines: Vec<(Timed, Vec<Timed>)> = Vec::new();
    for row in src.lines().skip_while(|r| *r != "lines:").skip(1).take_while(|r| r.starts_with([' ', '-'])) {
        let body = row.trim_start_matches([' ', '-']);
        let of_word = row.len() - body.len() > 2;
        if row.trim_start().starts_with('-') {
            if of_word {
                lines.last_mut()?.1.push(Timed::default());
            } else {
                lines.push(Default::default());
            }
        }
        let Some((key, value)) = body.split_once(": ") else { continue };
        let (line, words) = lines.last_mut()?;
        let item = if of_word { words.last_mut()? } else { line };
        let ms = || value.parse::<u32>().ok().map(i64::from);
        match key {
            "text" => item.text = yaml_text(value)?.trim().to_string(),
            "start_ms" => item.start = ms()?,
            "end_ms" => item.end = ms()?,
            _ => {}
        }
    }
    // Where the light stands as each word starts, then at the end of the line. A line whose words are not its own text in
    // order lights up whole.
    let light = |line: &Timed, words: &[Timed]| {
        words.first()?;
        let (mut at, mut out) = (0, Vec::with_capacity(words.len() + 1));
        for w in words {
            out.push((w.start, at));
            at += line.text[at..].find(&w.text)? + w.text.len();
        }
        out.push((line.end, line.text.len()));
        out.is_sorted_by_key(|m| m.0).then_some(out)
    };
    lines.iter().find(|l| !l.1.is_empty())?;
    Some(with_gaps(lines.iter().map(|(line, words)| (Line(line.start, line.text.clone(), light(line, words).unwrap_or_default()), line.end)).collect()))
}

/// Lines and when each ends, with the gaps nobody marks: nothing sung for 5 s is one, and so is what follows the last line.
pub(super) fn with_gaps(mut lines: Vec<(Line, i64)>) -> Vec<Line> {
    lines.retain(|l| !l.0.1.is_empty());
    lines.sort_by_key(|l| l.0.0);
    let starts: Vec<i64> = lines.iter().skip(1).map(|l| l.0.0).collect();
    let mut out = Vec::with_capacity(lines.len() + 1);
    for (i, (line, end)) in lines.into_iter().enumerate() {
        // Without its end, a line stays until the next one.
        let quiet = end > line.0 && starts.get(i).is_none_or(|next| next - end >= 5000);
        out.push(line);
        if quiet {
            out.push(Line(end + 1000, String::new(), Vec::new()));
        }
    }
    out
}

/// A line and its end from its words or parts of words, each with the spaces around it; `plain` when none is timed.
pub(super) fn line(start: i64, end: i64, pieces: Vec<(i64, String)>, plain: &str) -> (Line, i64) {
    let (mut text, mut words) = (String::new(), Vec::with_capacity(pieces.len() + 1));
    for (ms, piece) in pieces {
        let spaced = piece.starts_with(char::is_whitespace);
        if (spaced || piece.trim().is_empty()) && !text.is_empty() && !text.ends_with(' ') {
            text.push(' ');
        }
        let mut parts = piece.split_whitespace().peekable();
        if parts.peek().is_some() {
            words.push((ms, text.len()));
        }
        while let Some(p) = parts.next() {
            text.push_str(p);
            if parts.peek().is_some() || piece.ends_with(char::is_whitespace) {
                text.push(' ');
            }
        }
    }
    text.truncate(text.trim_end().len());
    let Some(last) = words.last() else {
        return (Line(start, plain.split_whitespace().collect::<Vec<_>>().join(" "), Vec::new()), end);
    };
    // Some files leave the end out, or before the last word.
    let end = if end > last.0 { end } else { last.0 + 400 };
    words.push((end, text.len()));
    if !words.is_sorted_by_key(|w| w.0) {
        words.clear();
    }
    (Line(start, text, words), end)
}

/// A YAML string on one row: plain, 'single quoted' or "double quoted" (its escapes are JSON's).
fn yaml_text(s: &str) -> Option<String> {
    match s.chars().next() {
        Some('\'') => s.strip_prefix('\'')?.strip_suffix('\'').map(|t| t.replace("''", "'")),
        Some('"') => serde_json::from_str(s).ok(),
        // A text over several rows.
        Some('|' | '>') => None,
        _ => Some(s.to_string()),
    }
}

/// `[mm:ss.xx] text` lines (several stamps on one line allowed), sorted by time; metadata tags (`[ar:…]`) skipped. Its
/// words may be timed too: `<mm:ss.xx> word`.
pub fn parse_lrc(src: &str) -> Vec<Line> {
    let mut out = Vec::new();
    for raw in src.lines() {
        let mut rest = raw.trim();
        let mut stamps = Vec::new();
        while let Some(body) = rest.strip_prefix('[') {
            let Some(end) = body.find(']') else { break };
            match stamp(&body[..end]) {
                Some(ms) => stamps.push(ms),
                None => break,
            }
            rest = &body[end + 1..];
        }
        if let (Some(&start), Some(words)) = (stamps.first(), tagged(rest)) {
            let end = words.last().filter(|w| w.1.trim().is_empty()).map_or(0, |w| w.0);
            out.push(line(start, end, words, "").0);
            continue;
        }
        let text = rest.trim().to_string();
        out.extend(stamps.into_iter().map(|ms| Line(ms, text.clone(), Vec::new())));
    }
    out.sort_by_key(|l| l.0);
    out
}

/// The words of `<00:01.00> a <00:01.50> b`.
fn tagged(row: &str) -> Option<Vec<(i64, String)>> {
    let parts = row.trim().strip_prefix('<')?.split('<');
    parts.map(|p| p.split_once('>').and_then(|(ms, word)| Some((stamp(ms)?, word.to_string())))).collect()
}

fn stamp(s: &str) -> Option<i64> {
    let (m, sec) = s.split_once(':')?;
    let m: i64 = m.trim().parse().ok()?;
    let sec: f64 = sec.trim().parse().ok()?;
    (sec >= 0.0).then(|| m * 60_000 + (sec * 1000.0).round() as i64)
}

/// The line showing at `ms`: the last one started, None before the first.
pub fn current(lines: &[Line], ms: i64) -> Option<usize> {
    lines.partition_point(|l| l.0 <= ms).checked_sub(1)
}

/// How much of a line is lit at `ms`, 0..1 of its width (the karaoke fill). With timed words the light runs through each
/// one until the next starts; `width` measures the beginning of the line as it is drawn, so it meets their edges. Nothing
/// is guessed when only the line is timed: like Liner without word timing, it lights up whole the moment it starts (any
/// estimated sweep drifts off the voice).
pub fn sung(Line(start, text, words): &Line, ms: i64, mut width: impl FnMut(&str) -> f32) -> f32 {
    if words.is_empty() {
        return if ms >= *start { 1.0 } else { 0.0 };
    }
    let next = words.partition_point(|w| w.0 <= ms);
    if next == 0 {
        return 0.0;
    }
    let Some(&(until, to)) = words.get(next) else { return 1.0 };
    let (since, from) = words[next - 1];
    let mut at = |n: usize| text.get(..n).filter(|t| !t.is_empty()).map_or(0.0, &mut width);
    let (a, b, full) = (at(from), at(to), at(text.len()));
    ((a + (b - a) * (ms - since) as f32 / (until - since) as f32) / full.max(1.0)).clamp(0.0, 1.0)
}

/// How far `ms` is through line `i`'s time on screen, 0..1 (up to the next line; 4 s for the last): what a line too
/// wide for its card scrolls with. With timed words it goes with the light, which stays in view.
pub fn progress(lines: &[Line], i: usize, ms: i64) -> f32 {
    let Some(line) = lines.get(i) else { return 0.0 };
    if !line.2.is_empty() {
        return sung(line, ms, |t| t.len() as f32);
    }
    let start = line.0;
    let end = lines.get(i + 1).map_or(start + 4000, |n| n.0);
    if end <= start {
        return 1.0;
    }
    ((ms - start) as f32 / (end - start) as f32).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn best<'a>(hits: &'a [serde_json::Value], album: &str, secs: i64) -> Option<&'a serde_json::Value> {
        ranked(hits, album, secs).first().copied()
    }

    fn texts(lines: &[Line]) -> Vec<(i64, &str)> {
        lines.iter().map(|l| (l.0, l.1.as_str())).collect()
    }

    #[test]
    fn a_line_lights_up_whole_when_it_starts() {
        let lines = parse_lrc("[00:01.00]on est la\n[00:03.00]b");
        assert_eq!(sung(&lines[0], 999, |_| 0.0), 0.0);
        assert_eq!(sung(&lines[0], 1000, |_| 0.0), 1.0);
        assert_eq!(progress(&lines, 0, 2000), 0.5);
        assert_eq!(progress(&lines, 1, 5000), 0.5);
    }

    #[test]
    fn lrc_lines_are_timed_sorted_and_tags_skipped() {
        let lines = parse_lrc("[ar:Someone]\n[00:12.50] Second\n[00:01.00][01:00.00] Twice\n[00:05.20]\nno stamp");
        assert_eq!(texts(&lines), [(1000, "Twice"), (5200, ""), (12500, "Second"), (60000, "Twice")]);
    }

    #[test]
    fn an_lrc_can_time_its_words() {
        let lines = parse_lrc("[00:01.00] <00:01.00> on <00:01.50> est <00:02.00>\n[00:03.00]a < b");
        assert_eq!(lines, [Line(1000, "on est".into(), vec![(1000, 0), (1500, 3), (2000, 6)]), Line(3000, "a < b".into(), vec![])]);
    }

    #[test]
    fn the_closest_duration_with_synced_lyrics_wins() {
        let hits: Vec<serde_json::Value> = serde_json::from_str(
            r#"[{"duration":200,"syncedLyrics":"[00:01.00]far"},{"duration":181,"albumName":"X","syncedLyrics":"[00:01.00]near"},
                {"duration":180,"syncedLyrics":null},{"duration":179,"albumName":"Y","syncedLyrics":"[00:01.00]same"}]"#,
        )
        .unwrap();
        assert_eq!(best(&hits, "Y", 180), Some(&hits[3]));
        assert_eq!(best(&hits, "", 150), None, "nothing within 5 s");
    }

    #[test]
    fn timed_words_win_only_at_the_same_length() {
        let hits: Vec<serde_json::Value> = serde_json::from_str(
            r#"[{"duration":180,"albumName":"Y","syncedLyrics":"[00:01.00]a"},{"duration":180,"albumName":"X","hasWordSync":true,"syncedLyrics":"[00:01.00]a"},
                {"duration":181,"albumName":"Y","hasWordSync":true,"syncedLyrics":"[00:02.00]a"}]"#,
        )
        .unwrap();
        assert_eq!(best(&hits, "Y", 180), Some(&hits[1]));
        assert_eq!(best(&hits[..1], "Y", 181), Some(&hits[0]));
        assert_eq!(best(&hits, "Y", 0), Some(&hits[0]), "length unknown: the album decides");
    }

    /// The way LRCLIB writes it.
    const FILE: &str = "version: '1.0'\nmetadata:\n  title: Test\n  duration_ms: 60000\nlines:\n- text: Don't stop, '90s kid\n  start_ms: 1000\n  end_ms: 3000\n  words:\n  - text: 'Don''t '\n    start_ms: 1000\n  - text: 'stop, '\n    start_ms: 1400\n  - text: '''90s '\n    start_ms: 2000\n  - text: \"kid\"\n    start_ms: 2400\n    end_ms: 3000\n- text: 'été: là'\n  start_ms: 4000\n  end_ms: 6000\n  words:\n  - text: 'été: '\n    start_ms: 4000\n  - text: là\n    start_ms: 5000\n- text: another text\n  start_ms: 20000\n  end_ms: 22000\n  words:\n  - text: than its words\n    start_ms: 20000\nplain: |-\n  not a line\n";

    #[test]
    fn a_lyricsfile_times_every_word() {
        let lines = parse_lyricsfile(FILE).unwrap();
        // The long silence between two lines and the end of the song are gaps.
        assert_eq!(texts(&lines), [(1000, "Don't stop, '90s kid"), (4000, "été: là"), (7000, ""), (20000, "another text"), (23000, "")]);
        assert_eq!(lines[0].2, [(1000, 0), (1400, 5), (2000, 11), (2400, 16), (3000, 20)]);
        assert_eq!(lines[1].2, [(4000, 0), (5000, 6), (6000, 10)]);
        assert_eq!(lines[3].2, [], "lit whole");
        let hit = serde_json::json!({ "lyricsfile": FILE, "syncedLyrics": "[00:09.00]lrc" });
        assert_eq!(super::lines(&hit), lines);
    }

    #[test]
    fn anything_else_falls_back_to_the_lrc() {
        let only_lines = "lines:\n- text: a\n  start_ms: 1\n  end_ms: 2\n";
        let block = FILE.replace("text: là", "text: |-\n      là");
        let open = FILE.replace("'été: là'", "'été:\n    là'");
        for file in ["", "lines: []\n", only_lines, &block, &open, &FILE.replace("5000", "soon"), "lines:\n  - text: a\n"] {
            let hit = serde_json::json!({ "lyricsfile": file, "syncedLyrics": "[00:09.00]lrc" });
            assert_eq!(texts(&super::lines(&hit)), [(9000, "lrc")], "{file:?}");
        }
    }

    #[test]
    fn the_light_meets_the_edges_of_the_words() {
        // « iii » 12 px, the space 4, « WWW » 48.
        let px = |t: &str| t.chars().map(|c| if c == 'W' { 16.0 } else { 4.0 }).sum::<f32>();
        let line = Line(900, "iii WWW".into(), vec![(1000, 0), (2000, 3), (4000, 7)]);
        for (ms, lit) in [(950, 0.0), (1500, 6.0), (2000, 12.0), (3000, 38.0), (4000, 64.0), (9000, 64.0)] {
            assert_eq!(sung(&line, ms, px), lit / 64.0, "{ms} ms");
            assert_eq!(line.filling(ms), lit < 64.0);
        }
        assert_eq!(progress(&[line], 0, 2000), 3.0 / 7.0, "it scrolls with the light");
    }

    #[test]
    fn a_line_without_words_is_still_two_values_in_json() {
        let line: Line = serde_json::from_str(r#"[1000,"a"]"#).unwrap();
        assert_eq!(line, Line(1000, "a".into(), Vec::new()));
        let timed = Line(0, "a b".into(), vec![(0, 0), (5, 1), (9, 3)]);
        assert_eq!(serde_json::from_value::<Line>(serde_json::to_value(&timed).unwrap()).unwrap(), timed);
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
