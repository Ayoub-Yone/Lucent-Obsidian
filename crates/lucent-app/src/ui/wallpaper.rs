//! Wallpapers Lucent draws itself, in any two colours (the bar's own first of all): sheets of folded silk and a paper
//! lotus. Also the gallery of Settings › Wallpaper: its thumbnails, and turning a pick into a file Windows can show.

use std::path::PathBuf;

use image::RgbaImage;
use image::imageops::FilterType;
use lucent_core::win32::wallpaper::Screen;
use lucent_render::{ICON_SIZE, Rgba};

use super::theme::{custom_colors, from_oklab, oklab};

/// The start of a drawn wallpaper's name: `lucent:folds/#0B2B33/#1F6F78`.
const DRAWN: &str = "lucent:";
/// The start of a thumbnail's icon key: `wall:0|<source>` is its left half, `wall:1|` its right one (an icon layer is
/// a 128 px square, too coarse for a whole picture).
pub const THUMB: &str = "wall:";

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Motif {
    Folds,
    Lotus,
}

pub fn drawn_id(motif: Motif, colors: &str) -> String {
    format!("{DRAWN}{}/{colors}", if motif == Motif::Folds { "folds" } else { "lotus" })
}

fn parse(src: &str) -> Option<(Motif, Rgba, Rgba)> {
    let (motif, colors) = src.strip_prefix(DRAWN)?.split_once('/')?;
    let (a, b) = custom_colors(&format!("custom/{colors}"))?;
    Some((if motif == "folds" { Motif::Folds } else { Motif::Lotus }, a, b.unwrap_or_else(|| second(a))))
}

/// The same light, further on: a second colour that already goes with `c`.
pub fn second(c: Rgba) -> Rgba {
    let [l, a, b] = oklab(c);
    from_oklab([if l > 0.6 { l - 0.2 } else { l + 0.22 }, a * 1.3, b * 1.3], 1.0)
}

fn smooth(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// One sheet over what is behind it: `d` = how far inside its edge (screen heights), its place in the two colours, its light.
fn lay(under: (f32, f32), d: f32, px: f32, shadow: f32, reach: f32, sheet: (f32, f32)) -> (f32, f32) {
    let on = smooth(-0.7 * px, 0.7 * px, d);
    let shade = under.1 - shadow * (-(-d).max(0.0) / reach).exp() * (1.0 - on);
    (under.0 * (1.0 - on) + sheet.0 * on, shade * (1.0 - on) + sheet.1 * on)
}

/// (place between the two colours, light added) at `x`, `y` in screen heights. `px` = the size of a pixel.
fn folds(x: f32, y: f32, aspect: f32, px: f32, light: bool) -> (f32, f32) {
    let (sin, cos) = (-24.0f32).to_radians().sin_cos();
    let (cx, cy) = (x - aspect / 2.0, y - 0.5);
    let (u, v) = (cx * cos + cy * sin, -cx * sin + cy * cos);
    let mut at = (0.0, -0.10);
    for i in 0..11 {
        let i = i as f32;
        let f = i / 10.0;
        let edge = -0.62 + 1.25 * f.powf(0.9) + 0.17 * (u * (1.5 + 0.25 * (i * 0.6).sin()) + i * 0.42 + 0.5).sin() + 0.06 * (u * 3.7 + i * 0.7 + 1.3).sin() * (0.4 + f) + 0.02 * (u * 7.0 + i).sin();
        let d = v - edge;
        if d < -0.6 {
            break;
        }
        let depth = (d / 0.34).clamp(0.0, 1.0);
        let curl = 0.5 + 0.5 * (u * 2.1 + i * 0.9 + v * 1.4).sin();
        let shine = (1.0 - depth).powf(2.2) * (0.10 + 0.16 * curl) + (-d.max(0.0) / 0.006).exp() * 0.10 * (0.35 + 0.65 * curl) - 0.07 * depth;
        at = lay(at, d, px, if light { 0.092 } else { 0.126 }, 0.055, (0.15 + 0.85 * (1.0 - depth) * curl, shine));
    }
    at
}

/// Rings of petals from the outside in: how many, their length, half width and how far they open (radians).
const RINGS: [(usize, f32, f32, f32); 4] = [(9, 0.98, 0.30, 1.35), (8, 0.80, 0.25, 1.12), (7, 0.62, 0.20, 0.90), (5, 0.45, 0.15, 0.62)];

fn lotus(x: f32, y: f32, aspect: f32, px: f32) -> (f32, f32) {
    let (dx, dy) = (x - aspect / 2.0, 1.12 - y);
    let far = (dx * 0.8).hypot(y - 0.62);
    let mut at = (0.25 * (-(far / 0.55).powi(2)).exp(), -0.05 - 0.10 * (far / 0.9).min(1.0));
    for (count, length, width, open) in RINGS {
        let mid = (count - 1) as f32 / 2.0;
        // The outer petals of a ring lie under the ones nearer the middle.
        for step in (0..count).map(|k| if k % 2 == 0 { k / 2 } else { count - 1 - k / 2 }) {
            let angle = (step as f32 - mid) / mid * open;
            let (sin, cos) = angle.sin_cos();
            let (across, up) = (dx * cos - dy * sin, dx * sin + dy * cos);
            let m = (up / length).clamp(0.0, 1.0);
            let half = width * (std::f32::consts::PI * m.powf(0.8)).sin().max(0.0).powf(0.75) + 1e-4;
            // Past the tip or under the root the distance is to that end: the shadow stays round.
            let d = if up > length { -across.hypot(up - length) } else if up < 0.0 { -across.hypot(up) } else { (half - across.abs()) * 0.8 };
            if d < -0.2 {
                continue;
            }
            let side = (across / half).clamp(-1.0, 1.0) * if angle < 0.0 { 1.0 } else { -1.0 };
            let shine = -0.13 + 0.26 * m.powf(1.8) + 0.07 * side + (-d.max(0.0) / 0.005).exp() * 0.16 * m;
            at = lay(at, d, px, 0.10, 0.03, ((m * 1.05 - 0.1).clamp(0.0, 1.0), shine));
        }
    }
    at
}

/// The wallpaper at `w` x `h`, drawn on every core but one.
pub fn draw(motif: Motif, start: Rgba, end: Rgba, w: u32, h: u32) -> RgbaImage {
    let (a, b) = (oklab(start), oklab(end));
    let light = a[0].min(b[0]) > 0.6;
    let (aspect, px) = (w as f32 / h as f32, 1.0 / h as f32);
    let mut img = RgbaImage::new(w, h);
    let cores = std::thread::available_parallelism().map_or(2, usize::from).saturating_sub(1).max(1);
    let rows = (h as usize).div_ceil(cores);
    std::thread::scope(|s| {
        for (n, part) in img.as_mut().chunks_mut(rows * w as usize * 4).enumerate() {
            s.spawn(move || {
                for (i, out) in part.chunks_exact_mut(4).enumerate() {
                    let (col, row) = (i as u32 % w, (n * rows) as u32 + i as u32 / w);
                    let (x, y) = ((col as f32 + 0.5) * px, (row as f32 + 0.5) * px);
                    let (t, shine) = if motif == Motif::Folds { folds(x, y, aspect, px, light) } else { lotus(x, y, aspect, px) };
                    let mix = |k: usize| a[k] + (b[k] - a[k]) * t;
                    let base = mix(0);
                    let l = (base + shine * if light { 0.75 } else { 1.0 }).clamp(0.03, if light { 0.985 } else { 1.0 });
                    // Lit silk holds more colour than its shadow.
                    let chroma = (0.6 + 0.48 * l / base.max(1e-3)).clamp(0.5, 1.25);
                    let c = from_oklab([l, mix(1) * chroma, mix(2) * chroma], 1.0);
                    // Half a step of noise: the long gradients showed bands.
                    let grain = (52.982_918 * (0.067_110_56 * col as f32 + 0.005_837_15 * row as f32).fract()).fract() - 0.5;
                    for k in 0..3 {
                        out[k] = (c[k].clamp(0.0, 1.0) * 255.0 + grain + 0.5) as u8;
                    }
                    out[3] = 255;
                }
            });
        }
    });
    img
}

/// A picture file, by what it holds: the Bing Wallpaper app names PNGs `.jpg`.
pub fn open(path: &std::path::Path) -> Result<image::DynamicImage, String> {
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    image::load_from_memory(&bytes).map_err(|e| e.to_string())
}

/// The two halves of a thumbnail as icon mips; `src` is a file or a drawn wallpaper.
pub fn thumb(src: &str) -> Option<[Vec<Vec<u8>>; 2]> {
    let n = ICON_SIZE;
    let small = match parse(src) {
        // Drawn at twice its size: the thin lit edges stay smooth.
        Some((motif, a, b)) => draw(motif, a, b, 512, 288),
        None => {
            let img = open(src.as_ref()).ok()?;
            // Cropped to 16:9 like the card, from a quick smaller copy of a 4K picture.
            img.thumbnail_exact(img.width().min(1024), (img.height() as u64 * img.width().min(1024) as u64 / img.width().max(1) as u64).max(1) as u32).resize_to_fill(512, 288, FilterType::Triangle).to_rgba8()
        }
    };
    let whole = image::imageops::resize(&small, 2 * n, n, FilterType::Triangle);
    Some([0, n].map(|x| super::icons::mip_chain(image::imageops::crop_imm(&whole, x, 0, n, n).to_image())))
}

/// The file Windows is given for `src` on a `w` x `h` screen: the picture itself, or the wallpaper drawn at that size
/// into Lucent's folder.
pub fn file_for(src: &str, (w, h): (u32, u32)) -> Result<PathBuf, String> {
    let Some((motif, a, b)) = parse(src) else { return Ok(PathBuf::from(src)) };
    let dir = lucent_core::storage::db::data_dir().join("wallpapers");
    let file = dir.join(format!("{}-{w}x{h}.png", file_stem(src)));
    if !file.is_file() {
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        // Named only once whole: a half-written picture never becomes the wallpaper.
        let part = dir.join("drawing.tmp");
        draw(motif, a, b, w.max(640), h.max(360)).save_with_format(&part, image::ImageFormat::Png).map_err(|e| e.to_string())?;
        std::fs::rename(&part, &file).map_err(|e| e.to_string())?;
    }
    Ok(file)
}

fn file_stem(src: &str) -> String {
    src.trim_start_matches(DRAWN).replace('/', "-").replace('#', "").to_lowercase()
}

/// Whether the desktop picture `shown` is the gallery's `src`.
pub fn is_shown(src: &str, shown: &str) -> bool {
    if src.starts_with(DRAWN) {
        let name = shown.rsplit(['\\', '/']).next().unwrap_or_default();
        return name.strip_prefix(&file_stem(src)).is_some_and(|rest| rest.starts_with('-') && rest.ends_with(".png"));
    }
    src.eq_ignore_ascii_case(shown)
}

/// By screen (Windows' id): the picture it had before Lucent changed it (empty: a plain colour), and the one Lucent put.
pub type Before = std::collections::BTreeMap<String, (String, String)>;

fn before_file() -> PathBuf {
    lucent_core::storage::db::data_dir().join("wallpapers").join("before.json")
}

/// The screens that still show Lucent's pick: one changed in Windows since then is left alone.
fn still_ours(mut all: Before, screens: &[Screen]) -> Before {
    all.retain(|id, (_, put)| screens.iter().any(|s| s.id == *id && s.picture.eq_ignore_ascii_case(put)));
    all
}

pub fn before(screens: &[Screen]) -> Before {
    let all = std::fs::read_to_string(before_file()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
    still_ours(all, screens)
}

/// `put` goes on `screen`: its first picture is kept through any number of picks, until it is picked again.
fn with_pick(mut all: Before, screen: &Screen, put: &str, keep: impl FnOnce(&str) -> String) -> Before {
    let first = all.remove(&screen.id).map_or_else(|| keep(&screen.picture), |(first, _)| first);
    if !first.eq_ignore_ascii_case(put) {
        all.insert(screen.id.clone(), (first, put.into()));
    }
    all
}

/// Remember what `screen` shows, right before `put` replaces it.
// shortcut: of a slideshow or Spotlight only the picture shown comes back; restart them too if users ask.
pub fn remember(screens: &[Screen], screen: &Screen, put: &std::path::Path) -> Result<(), String> {
    let file = before_file();
    std::fs::create_dir_all(file.parent().unwrap_or(&file)).map_err(|e| e.to_string())?;
    let all = with_pick(before(screens), screen, &put.to_string_lossy(), |shown| own_copy(shown).unwrap_or_else(|| shown.into()));
    std::fs::write(file, serde_json::to_string(&all).map_err(|e| e.to_string())?).map_err(|e| e.to_string())
}

/// Windows writes over the pictures of its Themes folder at every change: those are copied to Lucent's.
fn own_copy(shown: &str) -> Option<String> {
    if !shown.to_lowercase().contains(r"\microsoft\windows\themes\") {
        return None;
    }
    let bytes = std::fs::read(shown).ok()?;
    let ext = if image::guess_format(&bytes).ok()? == image::ImageFormat::Png { "png" } else { "jpg" };
    let dir = before_file().parent()?.to_path_buf();
    let to = (1..).map(|n| dir.join(format!("before-{n}.{ext}"))).find(|p| !p.exists())?;
    std::fs::write(&to, bytes).ok()?;
    Some(to.to_string_lossy().into_owned())
}

/// Copies a picked picture into the user's folder, as a PNG when Windows may not read its format. Never over another file.
pub fn add(picked: &std::path::Path) -> Result<PathBuf, String> {
    let dir = lucent_core::win32::wallpaper::folder().ok_or("no Pictures folder")?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let stem = picked.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let ext = picked.extension().unwrap_or_default().to_string_lossy().to_lowercase();
    let as_is = ["jpg", "jpeg", "png"].contains(&ext.as_str());
    let ext = if as_is { ext.as_str() } else { "png" };
    let to = (1..).map(|n| dir.join(if n == 1 { format!("{stem}.{ext}") } else { format!("{stem} ({n}).{ext}") })).find(|p| !p.exists()).ok_or("no free name")?;
    if as_is {
        std::fs::copy(picked, &to).map_err(|e| e.to_string())?;
    } else {
        open(picked)?.to_rgb8().save_with_format(&to, image::ImageFormat::Png).map_err(|e| e.to_string())?;
    }
    Ok(to)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme::hex;

    #[test]
    fn a_drawn_wallpaper_stays_in_its_two_colours_and_has_light_and_shade() {
        let (a, b) = (hex("#0B2B33").unwrap(), hex("#1F6F78").unwrap());
        for motif in [Motif::Folds, Motif::Lotus] {
            let img = draw(motif, a, b, 160, 90);
            let lum: Vec<u32> = img.pixels().map(|p| p.0[1] as u32).collect();
            assert!(lum.iter().max().unwrap() - lum.iter().min().unwrap() > 70, "{motif:?} is flat");
            let off = img.pixels().filter(|p| p.0[0] as i32 > p.0[1] as i32 + 6).count();
            assert_eq!(off, 0, "{motif:?}: red in a teal wallpaper");
        }
    }

    #[test]
    fn the_first_wallpaper_is_kept_until_it_is_back_or_changed_in_windows() {
        let on = |id: &str, picture: &str| Screen { id: id.into(), size: (1920, 1080), picture: picture.into() };
        let pick = |all, s: &Screen, put| with_pick(all, s, put, str::to_string);
        let all = pick(Before::new(), &on("A", r"C:\cat.jpg"), "folds.png");
        let all = pick(all, &on("A", "folds.png"), "lotus.png");
        let all = pick(all, &on("B", ""), "lotus.png");
        assert_eq!(all["A"], (r"C:\cat.jpg".to_string(), "lotus.png".to_string()), "two picks later, still the first one");
        assert_eq!(all["B"].0, "", "a plain colour is remembered too");
        // Screen B was changed in Windows since: only A goes back.
        let left = still_ours(all.clone(), &[on("A", "LOTUS.png"), on("B", "dog.jpg")]);
        assert_eq!(left.keys().collect::<Vec<_>>(), ["A"]);
        // The old one picked by hand: nothing left to undo.
        assert!(!pick(all, &on("A", "lotus.png"), r"c:\CAT.jpg").contains_key("A"));
    }

    #[test]
    fn a_drawn_wallpaper_is_recognised_on_the_desktop_at_any_size() {
        let src = drawn_id(Motif::Folds, "#0B2B33/#1F6F78");
        assert!(is_shown(&src, r"C:\Users\x\AppData\Roaming\lucent-obsidian\wallpapers\folds-0b2b33-1f6f78-3840x2160.png"));
        assert!(!is_shown(&src, r"C:\x\folds-0b2b33-2560x1440.png"));
        assert!(!is_shown(&drawn_id(Motif::Folds, "#0B2B33"), r"C:\x\lotus-0b2b33-1f6f78-1x1.png"));
        assert!(is_shown(r"C:\Pics\A.jpg", r"c:\pics\a.JPG") && !is_shown(r"C:\Pics\A.jpg", ""));
        assert_eq!(parse(&src).map(|p| p.0), Some(Motif::Folds));
        assert!(parse("lucent:folds/red").is_none() && parse(r"C:\a.jpg").is_none());
        assert_eq!(thumb(&src).unwrap()[1][0].len(), (ICON_SIZE * ICON_SIZE * 4) as usize);
    }

    /// `LUCENT_PNG=<folder>`: both motifs at 1080p in a few colours, and how long 4K takes.
    #[test]
    #[ignore = "writes pictures"]
    fn live_wallpapers() {
        let dir = PathBuf::from(std::env::var("LUCENT_PNG").expect("LUCENT_PNG"));
        for (n, c) in ["#0B2B33/#1F6F78", "#000000", "#D9C9AE/#EFE6D5"].iter().enumerate() {
            for motif in [Motif::Folds, Motif::Lotus] {
                let (m, a, b) = parse(&drawn_id(motif, c)).unwrap();
                draw(m, a, b, 1920, 1080).save(dir.join(format!("{m:?}-{n}.png"))).unwrap();
            }
        }
        let at = std::time::Instant::now();
        let img = draw(Motif::Lotus, [0.1, 0.1, 0.1, 1.0], [0.3, 0.3, 0.3, 1.0], 3840, 2160);
        let drawn = at.elapsed();
        img.save(dir.join("4k.png")).unwrap();
        println!("4K drawn in {drawn:?}, saved after {:?}", at.elapsed());
    }
}
