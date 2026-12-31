//! What people search for right now, in this PC's country (Google Trends' public feed: free, no account, no key).
//! Asked only while the Trending widget is on a bar; the request carries nothing but the country.

use std::time::Duration;

use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Trend {
    pub title: String,
    /// Searches, at least (Google rounds down: « 2000+ »).
    pub searches: u32,
    /// When it took off, Unix seconds.
    pub at: i64,
}

fn unescape(s: &str) -> String {
    [("&lt;", "<"), ("&gt;", ">"), ("&quot;", "\""), ("&apos;", "'"), ("&#39;", "'"), ("&amp;", "&")].iter().fold(s.trim().to_string(), |s, (from, to)| s.replace(from, to))
}

/// The feed's items, the most searched first. Pure.
pub fn parse(xml: &str) -> Vec<Trend> {
    fn between<'a>(s: &'a str, tag: &str) -> Option<&'a str> {
        s.split_once(&format!("<{tag}>"))?.1.split_once(&format!("</{tag}>")).map(|(v, _)| v)
    }
    let mut out: Vec<Trend> = xml
        .split("<item>")
        .skip(1)
        .filter_map(|item| {
            let title: String = unescape(between(item, "title")?).chars().filter(|c| !c.is_control()).take(120).collect();
            let digits: String = between(item, "ht:approx_traffic").unwrap_or_default().chars().filter(char::is_ascii_digit).take(9).collect();
            let at = between(item, "pubDate").and_then(|d| chrono::DateTime::parse_from_rfc2822(d.trim()).ok()).map_or(0, |d| d.timestamp());
            (!title.is_empty()).then(|| Trend { title, searches: digits.parse().unwrap_or(0), at })
        })
        .collect();
    out.sort_by_key(|t| std::cmp::Reverse((t.searches, t.at)));
    out.truncate(20);
    out
}

/// This PC's country (`FR`), from Windows' own region setting.
#[cfg(windows)]
pub fn country() -> String {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW};
    use windows::core::w;
    let mut buf = [0u16; 16];
    let mut size = std::mem::size_of_val(&buf) as u32;
    let r = unsafe { RegGetValueW(HKEY_CURRENT_USER, w!(r"Control Panel\International\Geo"), w!("Name"), RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr() as *mut _), Some(&mut size)) };
    let name = String::from_utf16_lossy(&buf).trim_end_matches('\0').to_ascii_uppercase();
    if r.is_ok() && name.len() == 2 && name.bytes().all(|b| b.is_ascii_uppercase()) { name } else { "US".into() }
}

#[cfg(not(windows))]
pub fn country() -> String {
    let set = ["LC_ALL", "LC_ADDRESS", "LANG"].iter().find_map(|v| std::env::var(v).ok().filter(|v| !v.is_empty())).unwrap_or_default();
    // `fr_FR.UTF-8`
    let name = set.split(['.', '@']).next().and_then(|l| l.split_once('_')).map(|l| l.1.to_ascii_uppercase()).unwrap_or_default();
    if name.len() == 2 && name.bytes().all(|b| b.is_ascii_uppercase()) { name } else { "US".into() }
}

pub async fn fetch(country: &str) -> Result<Vec<Trend>, String> {
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(8))
        .timeout(Duration::from_secs(12))
        .user_agent(concat!("LucentObsidian/", env!("CARGO_PKG_VERSION"), " (Windows)"))
        .build()
        .map_err(|e| e.to_string())?;
    let res = client.get(format!("https://trends.google.com/trending/rss?geo={country}")).send().await.map_err(|e| e.to_string())?;
    let xml = res.error_for_status().map_err(|e| e.to_string())?.text().await.map_err(|e| e.to_string())?;
    let list = parse(&xml);
    if list.is_empty() { Err(format!("no trends for {country}")) } else { Ok(list) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_feed_is_read_most_searched_first() {
        let xml = "<rss><channel><title>Daily Search Trends</title>
            <item><title>thunder &amp; pistons</title><ht:approx_traffic>200+</ht:approx_traffic><pubDate>Tue, 22 Dec 2026 17:10:00 -0800</pubDate></item>
            <item><title>pleine lune noël</title><ht:approx_traffic>10,000+</ht:approx_traffic><pubDate>Tue, 22 Dec 2026 16:00:00 -0800</pubDate></item>
            <item><title></title></item>
            <item><title>no numbers</title></item></channel></rss>";
        let list = parse(xml);
        assert_eq!(list.iter().map(|t| (t.title.as_str(), t.searches)).collect::<Vec<_>>(), [("pleine lune noël", 10_000), ("thunder & pistons", 200), ("no numbers", 0)]);
        assert_eq!(list[0].at, 1_797_984_000);
        assert!(parse("<html>sorry</html>").is_empty());
        assert_eq!(country().len(), 2);
    }
}
