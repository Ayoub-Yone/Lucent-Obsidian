//! Whether a song is a party or a slow, sad one, for the words of the full-screen player: from how fast it is sung, its
//! words, and the loudness and tempo Deezer's public catalogue gives. Only asked while that player is open; the request
//! carries the artist and the title.

use serde_json::Value;

use super::lyrics::{self, Line};
use super::spotifast::{clean_artist, clean_title};
use crate::search::fold;

/// Starts of words.
const UP: &str = "danc party club tonight jump shake celebrat happy funk danse fete soiree soleil ambiance bouge champagne танц вечерин хорошо";
const DOWN: &str = "cry tear lonely alone goodbye hurt broken sorry died lost pain pleur larme adieu manque mourir triste douleur quitte oubli плак плач слез больн прощай умер груст";

/// "festive", "calm", or "" in between and when nothing tells.
pub async fn of(artist: &str, title: &str, lines: &[Line]) -> &'static str {
    let (gain, bpm) = sound(&clean_artist(artist), &clean_title(title)).await.unwrap_or_default();
    name(score(lines, gain, bpm))
}

fn name(score: f64) -> &'static str {
    if score > 0.7 { "festive" } else if score < -0.7 { "calm" } else { "" }
}

/// Set on 64 well-known songs, half of each kind, English, French and Russian: 3 of the slow ones pass for a party, 2 of
/// the others for calm. `gain` and `bpm`: 0 = not known.
fn score(lines: &[Line], gain: f64, bpm: f64) -> f64 {
    let (mut words, mut secs) = (0, 0.0);
    for w in lines.windows(2) {
        let (n, s) = (w[0].1.split_whitespace().count(), (w[1].0 - w[0].0) as f64 / 1000.0);
        // Longer: the voice stops inside.
        if n > 0 && s > 0.3 && s < 8.0 {
            words += n;
            secs += s;
        }
    }
    let mut out = 0.0;
    if secs > 0.0 {
        out += ((words as f64 / secs - 1.8) / 0.6).clamp(-1.5, 1.5);
    }
    if gain != 0.0 {
        out += ((gain + 9.6) / 1.6).clamp(-1.5, 1.5);
    }
    out += match bpm {
        108.0..=135.0 => 0.6,
        1.0..100.0 => -0.6,
        _ => 0.0,
    };
    let text = fold(&lines.iter().map(|l| l.1.as_str()).collect::<Vec<_>>().join(" "));
    let count = |stems: &str| text.split(|c: char| !c.is_alphabetic()).filter(|w| stems.split(' ').any(|s| w.starts_with(s))).count() as f64;
    out + ((count(UP) - count(DOWN)) / lines.len().max(1) as f64 * 3.0).clamp(-1.0, 1.0)
}

/// The track's loudness (dB) and tempo, 0 where the catalogue has none.
async fn sound(artist: &str, title: &str) -> Option<(f64, f64)> {
    let client = lyrics::client().ok()?;
    let query = format!("{artist} {title}");
    let found = client.get("https://api.deezer.com/search").query(&[("q", query.as_str()), ("limit", "5")]).send().await.ok()?;
    let found: Value = found.error_for_status().ok()?.json().await.ok()?;
    let (artist, title) = (fold(artist), fold(title));
    let near = |a: &str, b: &str| !a.is_empty() && !b.is_empty() && (a.contains(b) || b.contains(a));
    let text = |t: &Value, at: &str| fold(t.pointer(at).and_then(Value::as_str).unwrap_or_default());
    let id = found["data"].as_array()?.iter().find(|t| near(&text(t, "/artist/name"), &artist) && near(&text(t, "/title_short"), &title))?["id"].as_u64()?;
    let t: Value = client.get(format!("https://api.deezer.com/track/{id}")).send().await.ok()?.error_for_status().ok()?.json().await.ok()?;
    Some((t["gain"].as_f64().unwrap_or(0.0), t["bpm"].as_f64().unwrap_or(0.0)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sung(every_ms: i64, text: &str) -> Vec<Line> {
        (0..12).map(|i| Line(i * every_ms, text.into(), vec![])).collect()
    }

    #[test]
    fn a_party_a_slow_song_and_one_in_between() {
        let party = sung(2000, "on danse toute la nuit, bouge avec moi");
        let sad = sung(5000, "je pleure et tu me manques");
        assert_eq!(name(score(&party, -7.0, 128.0)), "festive");
        assert_eq!(name(score(&sad, -12.0, 80.0)), "calm");
        // Without the catalogue the words are enough when they are clear.
        assert_eq!((name(score(&party, 0.0, 0.0)), name(score(&sad, 0.0, 0.0))), ("festive", "calm"));
        assert_eq!(name(score(&sung(2800, "un deux trois quatre cinq"), -9.6, 0.0)), "");
        assert_eq!(name(score(&[], 0.0, 0.0)), "");
    }

    /// `cargo test -p lucent-core live_mood -- --ignored --nocapture`: `LUCENT_MOOD` = the JSON file of songs {k, a, t, lrc}.
    #[test]
    #[ignore]
    fn live_mood() {
        let songs: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(std::env::var("LUCENT_MOOD").unwrap()).unwrap()).unwrap();
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        for s in songs {
            let lines: Vec<Line> = s["lrc"].as_str().unwrap_or_default().lines().filter_map(|l| {
                let (at, text) = l.strip_prefix('[')?.split_once(']')?;
                let (m, sec) = at.split_once(':')?;
                Some(Line((m.parse::<f64>().ok()? * 60_000.0 + sec.parse::<f64>().ok()? * 1000.0) as i64, text.trim().into(), vec![]))
            }).collect();
            let (a, t) = (s["a"].as_str().unwrap(), s["t"].as_str().unwrap());
            let known = rt.block_on(sound(&clean_artist(a), &clean_title(t)));
            let (gain, bpm) = known.unwrap_or_default();
            println!("{} {:8} {known:?} {a} - {t}", s["k"].as_str().unwrap(), name(score(&lines, gain, bpm)));
        }
    }
}
