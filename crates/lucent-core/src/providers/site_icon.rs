//! A website tile's own icon: read from the site itself (never a favicon service), checked, shrunk and kept as a PNG
//! in `%APPDATA%\…\site_icons`. No file means no icon yet, and the tile keeps its globe.

use std::io::Cursor;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use image::{ImageFormat, Rgba, RgbaImage};
use once_cell::sync::Lazy;
use reqwest::{Client, Url};

use crate::storage::db::data_dir;

const MAX_PAGE: usize = 512 * 1024;
const MAX_ICON: usize = 1024 * 1024;
/// Declared icons tried before giving up, `/favicon.ico` included.
const TRIES: usize = 4;

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

static ICON_CLIENT: Lazy<Result<Client, String>> = Lazy::new(|| {
    Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(8))
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 5 {
                attempt.error("too many redirects")
            } else if !is_public_url(attempt.url()) {
                attempt.error("blocked redirect target")
            } else {
                attempt.follow()
            }
        }))
        .user_agent(concat!("Mozilla/5.0 (Windows NT 10.0) LucentObsidian/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| e.to_string())
});

/// Rejects non-HTTP(S) schemes, `localhost`, and private/loopback/link-local IP literals.
fn is_public_url(url: &Url) -> bool {
    if !matches!(url.scheme(), "http" | "https") {
        return false;
    }
    let Some(host) = url.host_str() else { return false };
    let host = host.trim_matches(['[', ']']);
    if host.is_empty() || host.eq_ignore_ascii_case("localhost") || host.to_ascii_lowercase().ends_with(".localhost") {
        return false;
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        return match ip {
            IpAddr::V4(v4) => !v4.is_loopback() && !v4.is_private() && !v4.is_link_local() && !v4.is_unspecified(),
            IpAddr::V6(v6) => {
                if let Some(v4) = v6.to_ipv4_mapped() {
                    !v4.is_loopback() && !v4.is_private() && !v4.is_link_local() && !v4.is_unspecified()
                } else {
                    let seg0 = v6.segments()[0];
                    !v6.is_loopback() && !v6.is_unspecified() && (seg0 & 0xfe00) != 0xfc00 && (seg0 & 0xffc0) != 0xfe80
                }
            }
        };
    }
    true
}

/// Where the icon of the site at `url` is kept (whether or not it is there). The name is a hash (FNV-1a) of the
/// address without its query, so the folder does not spell out the user's links.
pub fn path(url: &str) -> PathBuf {
    let page = url.split(['?', '#']).next().unwrap_or_default();
    let hash = page.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3));
    data_dir().join("site_icons").join(format!("{hash:016x}.png"))
}

/// Downloads the icon of the site at `url` into `path(url)`.
pub async fn fetch(url: &str) -> Result<(), String> {
    let mut page = Url::parse(url).map_err(|e| e.to_string())?;
    if !is_public_url(&page) {
        return Err("blocked non-public URL".into());
    }
    // A query can carry a one-time token: the icon does not need it.
    page.set_query(None);
    page.set_fragment(None);
    let client = ICON_CLIENT.clone()?;

    // An unreadable page (sign-in wall, bot check) can still serve /favicon.ico.
    let (base, html) = match get(&client, page.clone(), MAX_PAGE, false).await {
        Ok((at, body)) => (at, String::from_utf8_lossy(&body).into_owned()),
        Err(_) => (page, String::new()),
    };
    let mut icons = declared_icons(&html, &base);
    icons.truncate(TRIES - 1);
    icons.extend(base.join("/favicon.ico"));

    for icon in icons {
        if !is_public_url(&icon) {
            continue;
        }
        let Ok((_, bytes)) = get(&client, icon, MAX_ICON, true).await else { continue };
        let Some(png) = to_png(&bytes) else { continue };
        let to = path(url);
        let id = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let part = to.with_extension(format!("{}.{}.part", std::process::id(), id));
        std::fs::create_dir_all(to.parent().ok_or("no folder")?).map_err(|e| e.to_string())?;
        std::fs::write(&part, png).map_err(|e| e.to_string())?;
        let res = std::fs::rename(&part, &to).map_err(|e| e.to_string());
        if res.is_err() {
            let _ = std::fs::remove_file(&part);
        }
        return res;
    }
    Err("no readable icon".into())
}

/// The final address and at most `cap` bytes of the body. `whole`: a longer body is an error, not cut short.
async fn get(client: &Client, url: Url, cap: usize, whole: bool) -> Result<(Url, Vec<u8>), String> {
    let mut resp = client.get(url).send().await.and_then(|r| r.error_for_status()).map_err(|e| e.without_url().to_string())?;
    let at = resp.url().clone();
    let mut body = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| e.without_url().to_string())? {
        body.extend_from_slice(&chunk);
        if body.len() > cap {
            if whole {
                return Err("too large".into());
            }
            body.truncate(cap);
            break;
        }
    }
    Ok((at, body))
}

/// The page's `<link rel="icon">` addresses, best first: tab icons of 32 px and up, then touch icons, then smaller
/// ones. SVG is left out (this crate does not rasterize it).
fn declared_icons(html: &str, base: &Url) -> Vec<Url> {
    let lower = html.to_ascii_lowercase();
    let mut found: Vec<((u8, u32), Url)> = Vec::new();
    for (start, _) in lower.match_indices("<link") {
        let attrs = attributes(&html[start + 5..]);
        let attr = |name: &str| attrs.iter().find(|(n, _)| n == name).map_or("", |(_, v)| v.as_str());
        let rel = attr("rel").to_ascii_lowercase();
        let touch = rel.split_whitespace().any(|r| r.starts_with("apple-touch-icon"));
        if !touch && !rel.split_whitespace().any(|r| r == "icon") {
            continue;
        }
        let href = attr("href").trim().replace("&amp;", "&");
        let Ok(url) = base.join(&href) else { continue };
        if href.is_empty() || !matches!(url.scheme(), "http" | "https") || url.path().to_ascii_lowercase().ends_with(".svg") || attr("type").contains("svg") {
            continue;
        }
        let size = attr("sizes").split(['x', 'X']).next().and_then(|n| n.trim().parse::<u32>().ok());
        let size = size.unwrap_or(if touch { 180 } else { 32 });
        let rank = if size < 32 { 2 } else { u8::from(touch) };
        found.push(((rank, size.abs_diff(64)), url));
    }
    found.sort_by_key(|(key, _)| *key);
    found.into_iter().map(|(_, url)| url).collect()
}

/// The attributes of a tag, from just after its name to its `>` (names lowercased).
fn attributes(tag: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut rest = tag;
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == '/');
        if rest.is_empty() || rest.starts_with('>') {
            return out;
        }
        let end = rest.find(|c: char| c.is_whitespace() || c == '=' || c == '>').unwrap_or(rest.len());
        // A stray `=` where a name should be: step over it.
        let end = end.max(rest.chars().next().map_or(1, char::len_utf8));
        let name = rest[..end].to_ascii_lowercase();
        rest = rest[end..].trim_start();
        let mut value = "";
        if let Some(after) = rest.strip_prefix('=') {
            let after = after.trim_start();
            if let Some(quote) = after.chars().next().filter(|c| matches!(c, '"' | '\'')) {
                let inner = &after[1..];
                let close = inner.find(quote).unwrap_or(inner.len());
                value = &inner[..close];
                rest = inner.get(close + 1..).unwrap_or("");
            } else {
                let close = after.find(|c: char| c.is_whitespace() || c == '>').unwrap_or(after.len());
                value = &after[..close];
                rest = &after[close..];
            }
        }
        out.push((name, value.to_string()));
    }
}

/// Any icon file the site sent -> a PNG of at most 128 px. A dark mark on a transparent ground (GitHub's) would
/// vanish on a dark tile, so it gets a white disc behind it.
fn to_png(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut reader = image::ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?;
    let mut limits = image::Limits::default();
    (limits.max_image_width, limits.max_image_height) = (Some(2048), Some(2048));
    reader.limits(limits);
    let decoded = reader.decode().ok()?;
    let mut img = if decoded.width().max(decoded.height()) > 128 { decoded.thumbnail(128, 128) } else { decoded }.to_rgba8();
    let seen: Vec<&Rgba<u8>> = img.pixels().filter(|p| p[3] > 127).collect();
    if seen.is_empty() {
        return None;
    }
    let clear = img.pixels().filter(|p| p[3] < 128).count() * 10 > (img.width() * img.height()) as usize;
    let light = seen.iter().map(|p| (u32::from(p[0]) * 3 + u32::from(p[1]) * 6 + u32::from(p[2])) / 10).sum::<u32>() / seen.len() as u32;
    if clear && light < 60 {
        img = on_white_disc(&img);
    }
    let mut out = Cursor::new(Vec::new());
    img.write_to(&mut out, ImageFormat::Png).ok()?;
    Some(out.into_inner())
}

fn on_white_disc(mark: &RgbaImage) -> RgbaImage {
    let edge = mark.width().max(mark.height());
    let side = (edge * 5 / 4).max(16);
    let r = side as f32 / 2.0;
    let mut out = RgbaImage::from_fn(side, side, |x, y| {
        let d = (x as f32 + 0.5 - r).hypot(y as f32 + 0.5 - r);
        Rgba([255, 255, 255, ((r - d).clamp(0.0, 1.0) * 255.0) as u8])
    });
    image::imageops::overlay(&mut out, mark, i64::from((side - mark.width()) / 2), i64::from((side - mark.height()) / 2));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(w: u32, color: [u8; 4], format: ImageFormat) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        RgbaImage::from_pixel(w, w, Rgba(color)).write_to(&mut out, format).unwrap();
        out.into_inner()
    }

    #[test]
    fn the_best_declared_icon_comes_first() {
        let base = Url::parse("https://example.com/app/").unwrap();
        let html = r#"<head><LINK REL="apple-touch-icon" href="/touch.png"><link rel=icon sizes=16x16 href=small.png>
            <link href='big.png?a=1&amp;b=2' rel='shortcut icon' sizes="64x64"><link rel="icon" href="v.svg">
            <link rel="mask-icon" href="mask.png"><link rel="icon" href="data:image/png;base64,AA">"#;
        let got: Vec<String> = declared_icons(html, &base).iter().map(Url::to_string).collect();
        assert_eq!(got, ["https://example.com/app/big.png?a=1&b=2", "https://example.com/touch.png", "https://example.com/app/small.png"]);
        assert!(declared_icons("<link rel=\"icon", &base).is_empty());
        assert!(declared_icons("<link = é>", &base).is_empty());
    }

    #[test]
    fn icons_are_checked_shrunk_and_readable_on_dark() {
        assert!(to_png(b"<!DOCTYPE html>").is_none());
        let big = to_png(&picture(512, [200, 30, 30, 255], ImageFormat::Png)).unwrap();
        assert_eq!(image::load_from_memory(&big).unwrap().width(), 128);
        assert!(to_png(&picture(32, [0, 0, 0, 255], ImageFormat::Ico)).is_some());
        assert!(to_png(&picture(32, [0, 0, 0, 0], ImageFormat::Png)).is_none(), "fully transparent");
    }

    #[test]
    fn one_file_per_page_whatever_its_query() {
        assert_eq!(path("https://a.test/x?token=1"), path("https://a.test/x#y"));
        assert_ne!(path("https://a.test/x"), path("https://a.test/y"));
    }

    #[test]
    fn rejects_non_public_icon_urls() {
        assert!(is_public_url(&Url::parse("https://example.com/favicon.ico").unwrap()));
        assert!(!is_public_url(&Url::parse("http://127.0.0.1:8080/favicon.ico").unwrap()));
        assert!(!is_public_url(&Url::parse("http://localhost/favicon.ico").unwrap()));
        assert!(!is_public_url(&Url::parse("http://169.254.169.254/latest/meta-data/").unwrap()));
        assert!(!is_public_url(&Url::parse("http://10.0.0.1/favicon.ico").unwrap()));
        assert!(!is_public_url(&Url::parse("http://[::1]/favicon.ico").unwrap()));
        assert!(!is_public_url(&Url::parse("http://[::ffff:127.0.0.1]/favicon.ico").unwrap()));
        assert!(!is_public_url(&Url::parse("file:///C:/Windows/win.ini").unwrap()));
    }
}
