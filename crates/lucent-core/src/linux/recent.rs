//! « Recently opened »: the list the desktop's programs share (`recently-used.xbel`), newest first.

use std::path::Path;

use serde::Serialize;

use super::{apps_enum, proc};

const SCAN: usize = 60;

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RecentItem {
    pub path: String,
    /// File or folder name.
    pub name: String,
    pub is_dir: bool,
    /// Last opened (shortcut write time), Unix ms.
    pub opened_at: i64,
}

/// Files never opened from the dock (they run code); they are shown in the file manager instead.
pub fn runs_code(path: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    const RISKY: [&str; 12] = ["exe", "bat", "msi", "sh", "bash", "fish", "py", "pl", "rb", "desktop", "appimage", "run"];
    let p = Path::new(path);
    p.extension().and_then(|e| e.to_str()).is_some_and(|e| RISKY.iter().any(|r| e.eq_ignore_ascii_case(r))) || p.extension().is_none() && std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// `%C3%A9` -> `é`. Pure.
pub(super) fn from_uri(uri: &str) -> Option<String> {
    let rest = uri.strip_prefix("file://")?;
    let (mut out, b) = (Vec::new(), rest.as_bytes());
    let mut i = 0;
    while i < b.len() {
        match (b[i], rest.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok())) {
            (b'%', Some(v)) => {
                out.push(v);
                i += 3;
            }
            (c, _) => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

pub(super) fn to_uri(path: &str) -> String {
    let safe = |b: u8| b.is_ascii_alphanumeric() || b"/-._~!$&'()*+,;=:@".contains(&b);
    format!("file://{}", path.bytes().map(|b| if safe(b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect::<String>())
}

/// `(path, last opened)` and the programs that opened it, newest first. Pure.
pub(super) fn parse(xml: &str) -> Vec<(String, i64, Vec<String>)> {
    let Ok(doc) = roxmltree::Document::parse(xml) else { return Vec::new() };
    let mut out: Vec<_> = doc
        .descendants()
        .filter(|n| n.has_tag_name("bookmark"))
        .filter_map(|n| {
            let at = ["visited", "modified"].iter().filter_map(|k| chrono::DateTime::parse_from_rfc3339(n.attribute(*k)?).ok()).map(|t| t.timestamp_millis()).max()?;
            let apps = n.descendants().filter(|a| a.tag_name().name() == "application").filter_map(|a| a.attribute("exec")).map(|e| e.trim_matches('\'').to_string()).collect();
            Some((from_uri(n.attribute("href")?)?, at, apps))
        })
        .collect();
    out.sort_by_key(|i| std::cmp::Reverse(i.1));
    out
}

pub(super) fn read() -> Vec<(String, i64, Vec<String>)> {
    std::fs::read_to_string(proc::data().join("recently-used.xbel")).map(|x| parse(&x)).unwrap_or_default()
}

/// Newest first; one entry per target.
pub fn list(limit: usize) -> Vec<RecentItem> {
    let mut out: Vec<RecentItem> = Vec::new();
    for (path, opened_at, _) in read().into_iter().take(SCAN) {
        if out.len() >= limit {
            break;
        }
        let Ok(meta) = std::fs::metadata(&path) else { continue };
        if out.iter().all(|i| i.path != path) {
            let name = Path::new(&path).file_name().map_or_else(|| path.clone(), |n| n.to_string_lossy().into_owned());
            out.push(RecentItem { name, is_dir: meta.is_dir(), opened_at, path });
        }
    }
    out
}

/// Shows a file in the file manager.
pub(super) fn reveal(path: &str) -> Result<(), String> {
    use super::bus;
    bus::call(bus::session(), ("org.freedesktop.FileManager1", "/org/freedesktop/FileManager1", "org.freedesktop.FileManager1"), "ShowItems", &(vec![to_uri(path)], "")).map(drop)
}

/// Open an item of the current list.
pub fn open(path: &str) -> Result<(), String> {
    if !list(SCAN).iter().any(|i| i.path == path) {
        return Err("this item is no longer in the recent files".into());
    }
    if runs_code(path) && !Path::new(path).is_dir() { reveal(path) } else { apps_enum::shell_open(path, None) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shared_list_is_read_newest_first() {
        let x = r#"<xbel xmlns:bookmark="b"><bookmark href="file:///a%20b.txt" modified="2026-01-01T00:00:00Z" visited="2026-01-01T00:00:00Z"><info><metadata><bookmark:applications><bookmark:application name="k" exec="&apos;kate %u&apos;"/></bookmark:applications></metadata></info></bookmark><bookmark href="file:///%C3%A9" modified="2026-02-01T00:00:00Z"/></xbel>"#;
        let l = parse(x);
        assert_eq!((l[0].0.as_str(), l[1].0.as_str(), l[1].2.as_slice()), ("/é", "/a b.txt", &["kate %u".to_string()][..]));
        assert_eq!(from_uri(&to_uri("/é à.txt")).as_deref(), Some("/é à.txt"));
    }
}
