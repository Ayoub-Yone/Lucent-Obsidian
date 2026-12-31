//! Icons by name, from the user's icon theme and the themes it builds on; SVG drawn at the size asked for.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use parking_lot::Mutex;

use super::proc;

struct Theme {
    roots: Vec<PathBuf>,
    /// (folder, size in px, scalable)
    dirs: Vec<(String, u32, bool)>,
    inherits: Vec<String>,
}

fn roots() -> Vec<PathBuf> {
    let system = std::env::var("XDG_DATA_DIRS").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    let mut out = vec![proc::home().join(".icons"), proc::data().join("icons")];
    out.extend(system.split(':').map(|d| Path::new(d).join("icons")));
    out.extend([proc::data().join("flatpak/exports/share/icons"), "/var/lib/flatpak/exports/share/icons".into()]);
    out.retain(|d| d.is_dir());
    out
}

fn load(name: &str) -> Option<Theme> {
    let roots: Vec<PathBuf> = roots().into_iter().map(|r| r.join(name)).filter(|p| p.is_dir()).collect();
    let text = roots.iter().find_map(|r| std::fs::read_to_string(r.join("index.theme")).ok())?;
    let get = |g: &str, k: &str| proc::ini(&text, g, k);
    let list = |v: Option<String>| v.unwrap_or_default().split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect::<Vec<_>>();
    // One pass: a theme has hundreds of folders.
    let mut sizes: HashMap<&str, (u32, bool)> = HashMap::new();
    let mut group = "";
    for l in text.lines().map(str::trim) {
        if let Some(g) = l.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            group = g;
        } else if let Some((k, v)) = l.split_once('=') {
            let s = sizes.entry(group).or_insert((0, false));
            match k.trim() {
                "Size" => s.0 = v.trim().parse().unwrap_or(0),
                "Type" => s.1 = v.trim().eq_ignore_ascii_case("scalable"),
                _ => {}
            }
        }
    }
    let dirs = list(get("Icon Theme", "Directories")).into_iter().chain(list(get("Icon Theme", "ScaledDirectories")));
    let dirs = dirs.map(|d| (sizes.get(d.as_str()).copied().unwrap_or_default(), d)).map(|((s, v), d)| (d, s, v)).collect();
    Some(Theme { roots, dirs, inherits: list(get("Icon Theme", "Inherits")) })
}

fn theme(name: &str) -> Option<Arc<Theme>> {
    static THEMES: Mutex<Option<HashMap<String, Option<Arc<Theme>>>>> = Mutex::new(None);
    THEMES.lock().get_or_insert_default().entry(name.into()).or_insert_with(|| load(name).map(Arc::new)).clone()
}

/// The theme chosen in System Settings.
pub fn current() -> String {
    proc::kde("kdeglobals", "Icons", "Theme").unwrap_or_else(|| "breeze".into())
}

fn in_theme(name: &str, icon: &str, px: u32, seen: &mut Vec<String>) -> Option<PathBuf> {
    if seen.iter().any(|s| s == name) {
        return None;
    }
    seen.push(name.into());
    let t = theme(name)?;
    // The drawing that scales, else the smallest picture large enough, else the largest.
    let mut best: Option<(u32, PathBuf)> = None;
    for (dir, size, scalable) in &t.dirs {
        for r in &t.roots {
            for ext in ["svg", "png", "svgz"] {
                let p = r.join(dir).join(format!("{icon}.{ext}"));
                if !p.is_file() {
                    continue;
                }
                let svg = ext != "png";
                // Small drawings are simplified ones.
                let far = match (*size, svg) {
                    (_, true) if *scalable && *size >= 32 => 0,
                    (s, true) => 1 + px.saturating_sub(s.min(px)),
                    (s, false) if s >= px => 2 + (s - px),
                    (s, false) => 1000 + (px - s),
                };
                if best.as_ref().is_none_or(|b| far < b.0) {
                    best = Some((far, p));
                }
            }
        }
    }
    best.map(|b| b.1).or_else(|| t.inherits.iter().find_map(|i| in_theme(i, icon, px, seen)))
}

/// The file of an icon: a path as it is, else the theme's, its parents', then hicolor's.
pub fn find(icon: &str, px: u32) -> Option<PathBuf> {
    if icon.starts_with('/') {
        return Some(PathBuf::from(icon)).filter(|p| p.is_file());
    }
    let icon = ["png", "svg", "xpm"].iter().find_map(|x| icon.strip_suffix(&format!(".{x}"))).unwrap_or(icon);
    if icon.is_empty() {
        return None;
    }
    let mut seen = Vec::new();
    [current().as_str(), "hicolor", "breeze", "Adwaita"].iter().find_map(|t| in_theme(t, icon, px, &mut seen)).or_else(|| {
        std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/share".into()).split(':').flat_map(|d| ["png", "svg", "xpm"].map(|x| Path::new(d).join("pixmaps").join(format!("{icon}.{x}")))).find(|p| p.is_file())
    })
}

/// A picture file as a square-ish PNG, at most `px` large when it is a drawing.
pub fn png_of(path: &Path, px: u32) -> Option<Vec<u8>> {
    let bytes = std::fs::read(path).ok()?;
    if path.extension().is_some_and(|x| x == "svg" || x == "svgz") {
        return svg_png(&bytes, px);
    }
    if bytes.starts_with(b"\x89PNG") {
        return Some(bytes);
    }
    let img = image::load_from_memory(&bytes).ok()?;
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).ok()?;
    Some(out.into_inner())
}

pub fn svg_png(bytes: &[u8], px: u32) -> Option<Vec<u8>> {
    use resvg::{tiny_skia, usvg};
    // KDE's symbolic drawings take the text colour of the theme.
    let mut opt = usvg::Options::default();
    if proc::kde("kdeglobals", "Colors:Window", "ForegroundNormal").is_some() {
        opt.style_sheet = Some(".ColorScheme-Text{color:#fcfcfc}".into());
    }
    let tree = usvg::Tree::from_data(bytes, &opt).ok()?;
    let (w, h) = (tree.size().width(), tree.size().height());
    let s = px as f32 / w.max(h);
    let mut map = tiny_skia::Pixmap::new(px, px)?;
    let at = tiny_skia::Transform::from_scale(s, s).post_translate((px as f32 - w * s) / 2.0, (px as f32 - h * s) / 2.0);
    resvg::render(&tree, at, &mut map.as_mut());
    map.encode_png().ok()
}

pub fn png(icon: &str, px: u32) -> Option<Vec<u8>> {
    png_of(&find(icon, px)?, px)
}
