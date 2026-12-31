//! The desktop picture, through Plasma's own scripting (it writes what System Settings would).

use std::path::{Path, PathBuf};

use super::{bus, proc};

/// One screen: Windows' id for it, its size in px and its picture (empty: a plain colour).
#[derive(Debug, Clone, PartialEq)]
pub struct Screen {
    pub id: String,
    pub size: (u32, u32),
    pub picture: String,
}

/// Pictures Windows takes as a wallpaper, in `dir` and its folders, by path.
// shortcut: the first 60 of a folder, a longer list needs pages in the gallery.
pub fn pictures(dir: &Path) -> Vec<PathBuf> {
    fn walk(dir: &Path, deep: u8, out: &mut Vec<PathBuf>) {
        let mut entries: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).collect();
        entries.sort();
        for p in entries {
            if p.is_dir() {
                if deep > 0 {
                    walk(&p, deep - 1, out);
                }
            } else if p.extension().is_some_and(|x| ["jpg", "jpeg", "png"].iter().any(|k| x.eq_ignore_ascii_case(k))) {
                out.push(p);
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, 2, &mut out);
    out.truncate(60);
    out
}

fn script(js: &str) -> Result<String, String> {
    bus::ask(bus::session(), ("org.kde.plasmashell", "/PlasmaShell", "org.kde.PlasmaShell"), "evaluateScript", &(js,))
}

fn quoted(s: &str) -> String {
    serde_json::Value::from(s).to_string()
}

/// The screens in the order Lucent numbers its bars: the primary one first, then from left to right.
pub fn screens() -> Result<Vec<Screen>, String> {
    let text = script(
        "print(JSON.stringify(desktops().filter(d => d.screen >= 0).map(d => { d.currentConfigGroup = ['Wallpaper', 'org.kde.image', 'General']; const g = screenGeometry(d.screen); return { screen: d.screen, x: g.x, y: g.y, w: g.width, h: g.height, picture: d.wallpaperPlugin == 'org.kde.image' ? String(d.readConfig('Image', '')) : '' }; })))",
    )?;
    let list: Vec<serde_json::Value> = serde_json::from_str(text.trim()).map_err(|e| e.to_string())?;
    let ms = lucent_win::desk::monitors();
    let mut out: Vec<((bool, i64), Screen)> = list
        .iter()
        .map(|s| {
            let n = |k: &str| s[k].as_f64().unwrap_or(0.0) as i64;
            let primary = ms.iter().any(|m| m.primary && (m.logical.0 as i64, m.logical.1 as i64) == (n("x"), n("y")));
            let picture = s["picture"].as_str().unwrap_or_default().trim_start_matches("file://").to_string();
            ((!primary, n("x")), Screen { id: n("screen").to_string(), size: (n("w") as u32, n("h") as u32), picture })
        })
        .collect();
    out.sort_by_key(|s| s.0);
    Ok(out.into_iter().map(|s| s.1).collect())
}

/// `picture` on the screen `id`, or on every screen.
pub fn set(id: Option<&str>, picture: &Path) -> Result<(), String> {
    if !picture.is_file() {
        return Err("the picture is no longer there".into());
    }
    let only = id.map_or("true".into(), |i| format!("d.screen == {}", i.parse::<i32>().unwrap_or(-1)));
    let url = quoted(&format!("file://{}", picture.display()));
    script(&format!("desktops().filter(d => {only}).forEach(d => {{ d.wallpaperPlugin = 'org.kde.image'; d.currentConfigGroup = ['Wallpaper', 'org.kde.image', 'General']; d.writeConfig('Image', {url}); }})")).map(drop)
}

/// No picture on any screen: a plain colour.
pub fn clear() -> Result<(), String> {
    script("desktops().forEach(d => { d.wallpaperPlugin = 'org.kde.color'; })").map(drop)
}

/// The user's own pictures: `Pictures/Lucent Wallpapers`.
pub fn folder() -> Option<PathBuf> {
    Some(proc::user_dir("PICTURES").unwrap_or_else(|| proc::home().join("Pictures")).join("Lucent Wallpapers"))
}

/// The wallpapers that come with the system.
pub fn windows_folder() -> PathBuf {
    PathBuf::from("/usr/share/wallpapers")
}
