//! What an OpenRouter account spent, hour by hour. A management key reads it from OpenRouter; without one, Lucent keeps
//! its own record from the total it reads at each poll, from the first poll on.

use chrono::{DateTime, NaiveDate, NaiveDateTime, SecondsFormat};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// The `kv` key of Lucent's own record.
pub const KV: &str = "openrouter_spend";
const HOUR: i64 = 3600;
/// The longest month, and a day for the time zones.
const KEEP: i64 = 32 * 86_400;

fn hour(ts: i64) -> i64 {
    ts.div_euclid(HOUR) * HOUR
}

/// Lucent's own record. Times are Unix seconds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tracked {
    /// Whose total it is (a hash of the key): another account starts over.
    who: u64,
    /// The account's total; false for the key's own, all that some keys can read.
    account: bool,
    total: f64,
    since: i64,
    hours: Vec<(i64, f64)>,
}

/// The record after reading `total`: what was added since the last read goes to this hour.
pub fn track(prev: Option<Tracked>, who: u64, account: bool, total: f64, now: i64) -> Tracked {
    let Some(mut t) = prev.filter(|p| p.who == who) else {
        return Tracked { who, account, total, since: now, hours: Vec::new() };
    };
    if t.account && !account {
        // The account's total could not be read this time: the next one that can says what was missed.
        return t;
    }
    let added = total - t.total;
    if t.account == account && added > 0.0 {
        match t.hours.last_mut() {
            Some((h, usd)) if *h == hour(now) => *usd += added,
            _ => t.hours.push((hour(now), added)),
        }
    }
    (t.account, t.total) = (account, total);
    t.hours.retain(|(h, _)| *h > now - KEEP);
    t
}

/// Spending by hour, known from `since` on.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Spend {
    pub hours: Vec<(i64, f64)>,
    pub since: i64,
    /// Read from OpenRouter, the account's whole month: not only what Lucent saw.
    pub whole: bool,
}

impl Spend {
    pub fn json(&self) -> Value {
        json!({ "hours": self.hours, "since": self.since })
    }

    /// Everything spent from `ts` on.
    pub fn from(&self, ts: i64) -> f64 {
        self.hours.iter().filter(|(h, _)| *h >= ts).map(|(_, usd)| usd).sum()
    }
}

/// The body of `POST /analytics/query` for every hour kept.
pub fn query(now: i64) -> Value {
    let iso = |ts: i64| DateTime::from_timestamp(ts, 0).unwrap_or_default().to_rfc3339_opts(SecondsFormat::Secs, true);
    json!({ "metrics": ["credits_usage"], "granularity": "hour", "time_range": { "start": iso(hour(now) - KEEP), "end": iso(now) }, "limit": 1000 })
}

fn stamp(s: &str) -> Option<i64> {
    let plain = || NaiveDateTime::parse_from_str(s.get(..19)?, "%Y-%m-%d %H:%M:%S").ok().map(|d| d.and_utc().timestamp());
    DateTime::parse_from_rfc3339(s).ok().map(|d| d.timestamp()).or_else(plain)
}

fn num(v: &Value) -> Option<f64> {
    v.as_f64().or_else(|| v.as_str()?.parse().ok())
}

/// The best there is: OpenRouter's hours, else its full days (`/activity`) with today from `own`, else `own`.
pub fn spend(answer: Option<&Value>, activity: Option<&Value>, own: Option<&Tracked>, now: i64) -> Option<Spend> {
    // The time bucket is named after the granularity: `date__hour`.
    let row = |r: &Value| {
        let at = r.as_object()?.iter().find(|(k, _)| k.starts_with("date")).and_then(|(_, v)| stamp(v.as_str()?))?;
        Some((hour(at), num(&r["credits_usage"])?))
    };
    if let Some(rows) = answer.and_then(|a| a["data"]["data"].as_array()) {
        let hours: Vec<_> = rows.iter().filter_map(row).collect();
        if hours.len() == rows.len() {
            return Some(Spend { hours, since: hour(now) - KEEP, whole: true });
        }
    }
    let own_from = |ts: i64| own.iter().flat_map(|t| &t.hours).copied().filter(move |(h, _)| *h >= ts);
    if let Some(rows) = activity.and_then(|a| a["data"].as_array()) {
        let today = now.div_euclid(86_400) * 86_400;
        // A UTC day sits at its noon: the same date in nearly every time zone.
        let day = |r: &Value| {
            let date: NaiveDate = r["date"].as_str()?.get(..10)?.parse().ok()?;
            Some((date.and_hms_opt(12, 0, 0)?.and_utc().timestamp(), num(&r["usage"])?))
        };
        let hours = rows.iter().filter_map(day).filter(|(h, _)| *h < today).chain(own_from(today)).collect();
        return Some(Spend { hours, since: today - 30 * 86_400, whole: true });
    }
    own.map(|t| Spend { hours: own_from(0).collect(), since: t.since, whole: false })
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOON: i64 = 1_798_632_000; // 2026-12-30 12:00 UTC

    #[test]
    fn lucent_records_what_each_read_adds() {
        let t = track(None, 1, true, 100.0, NOON);
        assert!(t.hours.is_empty(), "what came before is unknown");
        let t = track(Some(t), 1, true, 101.0, NOON + 60);
        let t = track(Some(t), 1, true, 101.5, NOON + 120);
        let t = track(Some(t), 1, true, 101.5, NOON + HOUR);
        let t = track(Some(t), 1, true, 103.5, NOON + 2 * HOUR + 5);
        assert_eq!((t.since, &t.hours), (NOON, &vec![(NOON, 1.5), (NOON + 2 * HOUR, 2.0)]));
        let same = track(Some(t.clone()), 1, false, 7.0, NOON + 3 * HOUR);
        assert_eq!(same, t, "the key's own total never mixes with the account's");
        assert!(track(Some(t.clone()), 2, true, 900.0, NOON + 3 * HOUR).hours.is_empty(), "another account");
        let late = track(Some(t), 1, true, 104.0, NOON + 40 * 86_400);
        assert_eq!(late.hours, [(NOON + 40 * 86_400, 0.5)]);
        let kept: Tracked = serde_json::from_str(&serde_json::to_string(&late).unwrap()).unwrap();
        assert_eq!(kept, late);
    }

    // The shape of OpenRouter's API reference (its day example, by hour), with made-up figures.
    #[test]
    fn openrouters_hours_come_first_then_its_days_then_lucents_record() {
        let own = track(Some(track(None, 1, true, 0.0, NOON)), 1, true, 0.25, NOON + 60);
        let days = json!({ "data": [{ "date": "2026-12-29", "usage": 4.0 }, { "date": "2026-12-29", "usage": 1.0 }] });
        let answer = json!({ "data": { "data": [{ "date__hour": "2026-12-30T11:00:00.000Z", "credits_usage": 1.5 }, { "date__hour": "2026-12-30 12:00:00", "credits_usage": "0.5" }], "metadata": {} } });
        let s = spend(Some(&answer), Some(&days), Some(&own), NOON).unwrap();
        assert_eq!((s.hours.as_slice(), s.whole, s.from(NOON)), ([(NOON - HOUR, 1.5), (NOON, 0.5)].as_slice(), true, 0.5));
        let odd = json!({ "data": { "data": [{ "when": "?" }] } });
        let s = spend(Some(&odd), Some(&days), Some(&own), NOON).unwrap();
        assert_eq!(s.hours, [(NOON - 86_400, 4.0), (NOON - 86_400, 1.0), (NOON, 0.25)], "an answer it cannot read is not zero");
        let s = spend(None, None, Some(&own), NOON).unwrap();
        assert_eq!((s.hours.as_slice(), s.since, s.whole), ([(NOON, 0.25)].as_slice(), NOON, false));
        assert!(spend(None, None, None, NOON).is_none());
        let q = query(NOON + 61);
        assert_eq!((q["time_range"]["start"].as_str(), q["time_range"]["end"].as_str()), (Some("2026-11-28T12:00:00Z"), Some("2026-12-30T12:01:01Z")));
    }
}
