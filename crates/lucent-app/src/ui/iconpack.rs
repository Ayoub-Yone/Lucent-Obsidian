//! « Pack d'icônes »: every app icon redrawn in one style, in the bar's own colours. Not a filter over the picture:
//! the logo is lifted off its own tile (the tile's colour is fitted, what differs from it is the logo) and drawn again
//! in one ink on a tile of the bar. An icon with no tile keeps its shape, its light and dark becoming strengths of ink.
//!
//! A redrawn icon has its own key, `pack:<style>|<icon key>`: a new style is a new key, so nothing has to be thrown away.

use std::collections::VecDeque;

use image::imageops::FilterType;
use image::{Rgba32FImage, RgbaImage};
use lucent_render::{ICON_SIZE, Rgba};

use super::icons;
use super::theme::{Body, Theme, from_oklab, hex, ink_on, oklab, with_alpha};

/// The first one leaves the icons alone.
pub const PACKS: [&str; 6] = ["original", "bar", "glyph", "accent", "shape", "tint"];
const PREFIX: &str = "pack:";
const N: usize = ICON_SIZE as usize;

/// What a pack paints with: the tile, and the ink of the logo on it.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Style<'a> {
    pack: &'a str,
    tile: Rgba,
    ink: Rgba,
}

/// The key prefix of `pack` on a bar of theme `t`; empty when the icons stay as they are.
pub fn prefix(pack: &str, t: &Theme) -> String {
    if pack == PACKS[0] || !PACKS.contains(&pack) {
        return String::new();
    }
    // Glass has no colour of its own: a smoked tile reads over any wallpaper, and over the dark menus.
    let glass = t.body == Body::Live || t.surface[3] < 0.5;
    let [l, a, b] = oklab(t.surface);
    let light = !glass && l > 0.6;
    let bar_tile = if glass { [0.09, 0.1, 0.125, 0.62] } else { from_oklab([if light { l - 0.045 } else { (l + 0.07).max(0.225) }, a, b], 1.0) };
    let (tile, ink) = match pack {
        "accent" => (t.accent, ink_on(t.accent)),
        // A tile for the logos that have none: white over glass, where a dark one would be a hole.
        "shape" if glass => ([1.0; 4], t.text),
        // A grey bar has no hue to give: the accent's.
        "tint" if glass || a.hypot(b) < 0.02 => (t.accent, t.text),
        _ => (bar_tile, if glass { [1.0; 4] } else { with_alpha(t.text, 1.0) }),
    };
    let code = |c: Rgba| c.map(|v| format!("{:02X}", (v.clamp(0.0, 1.0) * 255.0).round() as u8)).concat();
    format!("{PREFIX}{pack},{},{}|", code(tile), code(ink))
}

/// The prefix that asks for the icon as it is, whatever the pack in use (Settings' « original » sample).
pub const ORIGINAL: &str = "pack:original|";

/// Is `key` an app's icon? Lucent's own pictures and the user's (`media:`) are never redrawn. Tray icons (`data:`) are
/// 16 px bitmaps drawn at their own size.
pub fn is_app(key: &str) -> bool {
    const OWN: [&str; 11] = [PREFIX, super::wallpaper::THUMB, "brand:", "lucide:", "lucent:", "media:", "settings:", "metric:", "devices:", "picker:", "data:"];
    !OWN.iter().any(|p| key.starts_with(p))
}

/// `pack:<style>|<icon key>` -> the style and the icon it redraws.
pub fn split(key: &str) -> Option<(&str, &str)> {
    key.strip_prefix(PREFIX)?.split_once('|')
}

fn parse(style: &str) -> Option<Style<'_>> {
    let mut parts = style.split(',');
    let pack = parts.next()?;
    let mut color = || {
        let c = parts.next()?;
        let alpha = u8::from_str_radix(c.get(6..8)?, 16).ok()?;
        Some(with_alpha(hex(&format!("#{}", c.get(..6)?))?, alpha as f32 / 255.0))
    };
    Some(Style { pack, tile: color()?, ink: color()? })
}

/// Encoded icon -> the redrawn icon's mip chain.
pub fn mips(style: &str, bytes: &[u8]) -> Option<Vec<Vec<u8>>> {
    let Some(style) = parse(style) else { return icons::icon_mips(bytes) };
    Some(icons::mip_chain(redraw(style, bytes)?))
}

fn smooth(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// `mask` without its outer `k` px.
fn erode(mask: &[bool], k: usize) -> Vec<bool> {
    let mut m = mask.to_vec();
    for _ in 0..k {
        let p = m.clone();
        for (i, v) in m.iter_mut().enumerate() {
            let (x, y) = (i % N, i / N);
            *v = p[i] && x > 0 && x < N - 1 && y > 0 && y < N - 1 && p[i - 1] && p[i + 1] && p[i - N] && p[i + N];
        }
    }
    m
}

fn median(mut v: Vec<f32>) -> f32 {
    if v.is_empty() {
        return 0.0;
    }
    let mid = v.len() / 2;
    *v.select_nth_unstable_by(mid, f32::total_cmp).1
}

/// Least squares of each OKLab channel as `c0 + c1 x + c2 y` over the picked pixels: a tile's flat colour or gradient.
fn fit_plane(lab: &[[f32; 3]], pick: &[bool]) -> Option<[[f32; 3]; 3]> {
    let (mut m, mut r) = ([[0.0f64; 3]; 3], [[0.0f64; 3]; 3]);
    for i in (0..N * N).filter(|&i| pick[i]) {
        let v = at(i).map(f64::from);
        for a in 0..3 {
            for b in 0..3 {
                m[a][b] += v[a] * v[b];
                r[a][b] += v[a] * lab[i][b] as f64;
            }
        }
    }
    let minor = |i: usize, j: usize| {
        let (a, b) = ((i + 1) % 3, (i + 2) % 3);
        let (c, d) = ((j + 1) % 3, (j + 2) % 3);
        m[a][c] * m[b][d] - m[a][d] * m[b][c]
    };
    let det = (0..3).map(|j| m[0][j] * minor(0, j)).sum::<f64>();
    (det.abs() > 1e-6).then(|| std::array::from_fn(|ch| std::array::from_fn(|j| ((0..3).map(|i| minor(i, j) * r[i][ch]).sum::<f64>() / det) as f32)))
}

/// The plane's terms at pixel `i`: 1, x and y from the centre.
fn at(i: usize) -> [f32; 3] {
    let n = (N - 1) as f32;
    [1.0, (i % N) as f32 / n - 0.5, (i / N) as f32 / n - 0.5]
}

/// The icon taken apart: straight colour and alpha of each pixel, how much ink each takes, and the colour of its own
/// tile when the logo could be lifted off one.
struct Parts {
    rgb: Vec<[f32; 3]>,
    alpha: Vec<f32>,
    ink: Vec<f32>,
    tile: Option<[[f32; 3]; 3]>,
}

fn take_apart(img: &RgbaImage) -> Parts {
    let px: Vec<[f32; 4]> = img.pixels().map(|p| p.0.map(|c| c as f32 / 255.0)).collect();
    let alpha: Vec<f32> = px.iter().map(|p| p[3]).collect();
    let rgb: Vec<[f32; 3]> = px.iter().map(|p| if p[3] > 0.0 { [p[0] / p[3], p[1] / p[3], p[2] / p[3]] } else { [0.0; 3] }).collect();
    let lab: Vec<[f32; 3]> = rgb.iter().map(|c| oklab([c[0], c[1], c[2], 1.0])).collect();
    let solid: Vec<bool> = alpha.iter().map(|a| *a > 0.5).collect();
    let area = solid.iter().filter(|s| **s).count();
    if area < 200 {
        return Parts { ink: alpha.clone(), rgb, alpha, tile: None };
    }
    if let Some((ink, plane)) = lift_logo(&lab, &solid, area) {
        return Parts { rgb, alpha, ink, tile: Some(plane) };
    }
    // No tile of its own: the light and dark of the shape become strengths of the ink, colour borders thin gaps.
    let lights: Vec<f32> = (0..N * N).filter(|&i| solid[i]).map(|i| lab[i][0]).collect();
    let mut sorted = lights;
    sorted.sort_unstable_by(f32::total_cmp);
    let pct = |p: f32| sorted[((sorted.len() - 1) as f32 * p) as usize];
    let (lo, hi) = (pct(0.04), pct(0.96));
    let inside = erode(&solid, 3);
    let ink = (0..N * N)
        .map(|i| {
            let t = (1.0 - (hi - lab[i][0]) / (hi - lo).max(0.3)).clamp(0.0, 1.0);
            let step = |d: usize| (0..3).map(|c| (lab[i + d][c] - lab[i - d][c]).powi(2)).sum::<f32>().sqrt();
            let gap = if inside[i] { smooth(0.1, 0.3, step(1).max(step(N))) } else { 0.0 };
            alpha[i] * (0.46 + 0.54 * t) * (1.0 - 0.5 * gap)
        })
        .collect();
    Parts { rgb, alpha, ink, tile: None }
}

/// The logo on a tile: the tile's colour is fitted on a ring inside its edge, the logo is what differs from it. None when
/// that is not one clean mark standing clear of the edge (a photo, a folder, a drawing with many colours).
fn lift_logo(lab: &[[f32; 3]], solid: &[bool], area: usize) -> Option<(Vec<f32>, [[f32; 3]; 3])> {
    let (mut x0, mut y0, mut x1, mut y1) = (N, N, 0, 0);
    for i in (0..N * N).filter(|&i| solid[i]) {
        (x0, y0, x1, y1) = (x0.min(i % N), y0.min(i / N), x1.max(i % N), y1.max(i / N));
    }
    if (area as f32) < 0.7 * ((x1 - x0 + 1) * (y1 - y0 + 1)) as f32 {
        return None;
    }
    let ring_of = |from: usize, to: usize| {
        let (a, b) = (erode(solid, from), erode(solid, to));
        (0..N * N).filter(|&i| a[i] && !b[i]).collect::<Vec<_>>()
    };
    let ring = ring_of(4, 10);
    let mut pick = vec![false; N * N];
    ring.iter().for_each(|&i| pick[i] = true);
    let mut kept = ring.len();
    let mut plane = None;
    let off = |p: &[[f32; 3]; 3], i: usize| {
        let v = at(i);
        (0..3).map(|c| (lab[i][c] - (p[c][0] * v[0] + p[c][1] * v[1] + p[c][2] * v[2])).powi(2)).sum::<f32>().sqrt()
    };
    // The ring crosses a bit of the logo sometimes: what does not fit is left out and the plane fitted again.
    for _ in 0..4 {
        if kept < 60 {
            break;
        }
        let p = fit_plane(lab, &pick)?;
        let limit = (2.0 * median(ring.iter().map(|&i| off(&p, i)).collect())).max(0.05);
        kept = 0;
        for &i in &ring {
            pick[i] = off(&p, i) < limit;
            kept += pick[i] as usize;
        }
        plane = Some(p);
    }
    let plane = plane?;
    let e: Vec<f32> = (0..N * N).map(|i| off(&plane, i)).collect();
    let inside = erode(solid, 3);
    let hard: Vec<f32> = (0..N * N).map(|i| if inside[i] { smooth(0.07, 0.2, e[i]) } else { 0.0 }).collect();
    let mean = |f: &dyn Fn(f32) -> f32| (0..N * N).filter(|&i| solid[i]).map(|i| f(hard[i])).sum::<f32>() / area as f32;
    let share = kept as f32 / ring.len().max(1) as f32;
    let cover = mean(&|h| h);
    let blur = mean(&|h| 4.0 * h * (1.0 - h)) / cover.max(0.02);
    let band = ring_of(8, 14);
    let touch = if band.is_empty() { 1.0 } else { band.iter().map(|&i| hard[i]).sum::<f32>() / band.len() as f32 };
    let clean = share > 0.7 && (0.05..0.6).contains(&cover) && blur < 0.42 && (touch < 0.17 || (share > 0.88 && blur < 0.1));
    if !clean {
        return None;
    }
    let top = median((0..N * N).filter(|&i| hard[i] > 0.5).map(|i| e[i]).collect());
    let mut ink: Vec<f32> = (0..N * N).map(|i| if inside[i] { ((e[i] - 0.03) / (0.85 * top - 0.03).max(0.01)).clamp(0.0, 1.0) } else { 0.0 }).collect();
    drop_specks(&mut ink);
    Some((ink, plane))
}

/// Marks under 2 % of the largest one are dirt from the tile's light, not the logo.
fn drop_specks(ink: &mut [f32]) {
    let mut of = vec![0usize; N * N];
    let mut sizes = vec![0usize];
    let mut queue = VecDeque::new();
    for start in 0..N * N {
        if of[start] != 0 || ink[start] <= 0.3 {
            continue;
        }
        let id = sizes.len();
        sizes.push(0);
        of[start] = id;
        queue.push_back(start);
        while let Some(i) = queue.pop_front() {
            sizes[id] += 1;
            let (x, y) = (i % N, i / N);
            for (ok, j) in [(x > 0, i.wrapping_sub(1)), (x < N - 1, i + 1), (y > 0, i.wrapping_sub(N)), (y < N - 1, i + N)] {
                if ok && of[j] == 0 && ink[j] > 0.3 {
                    of[j] = id;
                    queue.push_back(j);
                }
            }
        }
    }
    let least = sizes.iter().max().copied().unwrap_or(0) as f32 * 0.02;
    for (v, id) in ink.iter_mut().zip(&of) {
        if *id != 0 && (sizes[*id] as f32) < least {
            *v = 0.0;
        }
    }
}

/// The part of `layer` (premultiplied) that `weight` covers, scaled so its longer side is `share` of the icon, centred.
fn place(layer: &[[f32; 4]], weight: &[f32], share: f32) -> Vec<[f32; 4]> {
    let (mut x0, mut y0, mut x1, mut y1) = (N, N, 0, 0);
    for i in (0..N * N).filter(|&i| weight[i] > 0.2) {
        (x0, y0, x1, y1) = (x0.min(i % N), y0.min(i / N), x1.max(i % N), y1.max(i / N));
    }
    let mut out = vec![[0.0; 4]; N * N];
    if x1 < x0 {
        return out;
    }
    let (w, h) = (x1 - x0 + 1, y1 - y0 + 1);
    let k = N as f32 * share / w.max(h) as f32;
    let size = |v: usize| ((v as f32 * k).round() as u32).clamp(1, N as u32);
    let crop = Rgba32FImage::from_fn(w as u32, h as u32, |x, y| image::Rgba(layer[(y0 + y as usize) * N + x0 + x as usize]));
    let scaled = image::imageops::resize(&crop, size(w), size(h), FilterType::CatmullRom);
    let (ox, oy) = ((N as u32 - scaled.width()) / 2, (N as u32 - scaled.height()) / 2);
    for (x, y, p) in scaled.enumerate_pixels() {
        let a = p[3].clamp(0.0, 1.0);
        out[((oy + y) * N as u32 + ox + x) as usize] = [p[0].clamp(0.0, a), p[1].clamp(0.0, a), p[2].clamp(0.0, a), a];
    }
    out
}

/// The tile's shape: the continuous corner of the app icons around it, antialiased.
fn tile_cover(i: usize) -> f32 {
    let [_, x, y] = at(i);
    let d = ((2.0 * x).abs().powf(4.6) + (2.0 * y).abs().powf(4.6)).powf(1.0 / 4.6);
    ((1.0 - d) * N as f32 / 2.0 + 0.5).clamp(0.0, 1.0)
}

fn redraw(style: Style, bytes: &[u8]) -> Option<RgbaImage> {
    let p = take_apart(&icons::icon_square(bytes)?);
    let lifted = p.tile.is_some();
    let over = |top: [f32; 4], under: [f32; 4]| -> [f32; 4] { std::array::from_fn(|c| top[c] + under[c] * (1.0 - top[3])) };
    let solid = |c: [f32; 3], a: f32| [c[0] * a, c[1] * a, c[2] * a, a];
    // The tile, lit from the top left like the app icons it stands among.
    let base = oklab(style.tile);
    let lit = |lab: [f32; 3], i: usize| {
        let [_, x, y] = at(i);
        let [r, g, b, _] = from_oklab([(lab[0] - 0.05 * (x + y)).clamp(0.0, 1.0), lab[1], lab[2]], 1.0);
        [r, g, b]
    };
    let ink = [style.ink[0], style.ink[1], style.ink[2]];
    let out: Vec<[f32; 4]> = match style.pack {
        "glyph" => {
            let mark: Vec<[f32; 4]> = p.ink.iter().map(|m| solid(ink, *m)).collect();
            let mark = place(&mark, &p.ink, if lifted { 0.8 } else { 0.9 });
            // White ink over glass (`prefix`'s see-through tile): a soft shade keeps it readable on a bright wallpaper.
            if style.tile[3] < 1.0 { shaded(&mark) } else { mark }
        }
        "shape" => {
            let (layer, weight): (Vec<[f32; 4]>, &[f32]) = if lifted { (p.rgb.iter().zip(&p.ink).map(|(c, m)| solid(*c, *m)).collect(), &p.ink) } else { (p.rgb.iter().zip(&p.alpha).map(|(c, a)| solid(*c, *a)).collect(), &p.alpha) };
            let mark = place(&layer, weight, if lifted { 0.6 } else { 0.7 });
            let own = |i: usize| match &p.tile {
                Some(t) => {
                    let v = at(i);
                    let [r, g, b, _] = from_oklab(std::array::from_fn(|c| t[c][0] + t[c][1] * v[1] + t[c][2] * v[2]), 1.0);
                    [r, g, b]
                }
                None => lit(base, i),
            };
            (0..N * N).map(|i| { let c = tile_cover(i); over(mark[i], solid(own(i), 1.0)).map(|v| v * c) }).collect()
        }
        "tint" => {
            // One hue from deep to pale, on the icon's own lights: every picture stays readable, none keeps its colours.
            let (deep, mid, pale) = ([0.24, base[1] * 0.9, base[2] * 0.9], [0.62, base[1] * 1.6, base[2] * 1.6], [0.97, base[1] * 0.25, base[2] * 0.25]);
            let mix = |a: [f32; 3], b: [f32; 3], t: f32| -> [f32; 3] { std::array::from_fn(|c| a[c] + (b[c] - a[c]) * t) };
            p.rgb
                .iter()
                .zip(&p.alpha)
                .map(|(c, a)| {
                    let t = ((oklab([c[0], c[1], c[2], 1.0])[0] - 0.15) / 0.8).clamp(0.0, 1.0);
                    let [r, g, b, _] = from_oklab(if t < 0.5 { mix(deep, mid, t * 2.0) } else { mix(mid, pale, t * 2.0 - 1.0) }, 1.0);
                    solid([r, g, b], *a)
                })
                .collect()
        }
        _ => {
            let mark: Vec<[f32; 4]> = p.ink.iter().map(|m| solid(ink, *m)).collect();
            let mark = place(&mark, &p.ink, if lifted { 0.6 } else { 0.68 });
            (0..N * N).map(|i| { let c = tile_cover(i); over(mark[i], solid(lit(base, i), style.tile[3])).map(|v| v * c) }).collect()
        }
    };
    let raw = out.iter().flat_map(|p| p.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8)).collect();
    RgbaImage::from_raw(ICON_SIZE, ICON_SIZE, raw)
}

/// `mark` over its own soft dark shade.
fn shaded(mark: &[[f32; 4]]) -> Vec<[f32; 4]> {
    let img = Rgba32FImage::from_fn(ICON_SIZE, ICON_SIZE, |x, y| image::Rgba([0.0, 0.0, 0.0, mark[y as usize * N + x as usize][3]]));
    let soft = image::imageops::blur(&img, 3.5);
    mark.iter().zip(soft.pixels()).map(|(m, s)| { let a = 0.45 * s[3].clamp(0.0, 1.0); [m[0], m[1], m[2], m[3] + a * (1.0 - m[3])] }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme::theme;

    fn png(px: impl Fn(f32, f32) -> [u8; 4]) -> Vec<u8> {
        let img = RgbaImage::from_fn(ICON_SIZE, ICON_SIZE, |x, y| image::Rgba(px(x as f32 / 127.0 - 0.5, y as f32 / 127.0 - 0.5)));
        let mut out = Vec::new();
        img.write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png).unwrap();
        out
    }

    /// A white ring on a blue tile that gets darker downwards.
    fn tiled() -> Vec<u8> {
        png(|x, y| {
            let d = x.hypot(y);
            if (0.12..0.24).contains(&d) { [255; 4] } else { [20, (110.0 - 60.0 * y) as u8, 230, 255] }
        })
    }

    fn drawn(pack: &str, bar: &str, icon: &[u8]) -> impl Fn(usize, usize) -> [u8; 4] + use<> {
        let key = prefix(pack, &theme(bar, "#0A84FF")) + "app.exe";
        let (style, of) = split(&key).unwrap();
        assert_eq!(of, "app.exe");
        let top = mips(style, icon).unwrap().remove(0);
        move |x, y| std::array::from_fn(|c| top[(y * N + x) * 4 + c])
    }

    #[test]
    fn a_logo_is_lifted_off_its_tile_and_drawn_in_the_bars_colours() {
        let px = drawn("bar", "beige", &tiled());
        assert_eq!(px(0, 0), [0; 4], "round corners");
        // The ring, now larger, in the bar's ink; the tile inside and around it in the bar's colour, no blue left.
        let ring = px(64 + 28, 64);
        assert!(ring.iter().all(|c| *c > 235), "{ring:?}");
        for at in [px(64, 64), px(64, 8)] {
            assert!(at[0] > at[2] && at[3] == 255, "a beige tile: {at:?}");
        }
        // On a light bar the ink is dark.
        assert!(drawn("bar", "frost", &tiled())(64 + 28, 64)[0] < 40);
        // Alone, there is nothing around it.
        assert_eq!(drawn("glyph", "black", &tiled())(64, 64)[3], 0);
        // « One shape » keeps the app's own colours.
        let own = drawn("shape", "black", &tiled())(64, 64);
        assert!(own[2] > 200 && own[0] < 60, "{own:?}");
    }

    #[test]
    fn an_icon_without_a_tile_keeps_its_shape() {
        // Two halves of a disc, dark and light: both stay, as two strengths of the same ink.
        let disc = png(|x, y| if x.hypot(y) > 0.4 { [0; 4] } else if x < 0.0 { [0, 60, 120, 255] } else { [90, 200, 250, 255] });
        let px = drawn("glyph", "black", &disc);
        let (dark, light) = (px(40, 64), px(88, 64));
        assert!(light[3] > dark[3] + 60 && dark[3] > 90, "{dark:?} {light:?}");
        assert_eq!(px(2, 2)[3], 0);
        assert!(dark[0].abs_diff(dark[2]) <= 2, "one ink, no colour of its own: {dark:?}");
    }

    #[test]
    fn only_app_icons_are_redrawn_and_original_leaves_them_alone() {
        assert_eq!(prefix("original", &theme("black", "#0A84FF")), "");
        assert_eq!(prefix("nope", &theme("black", "#0A84FF")), "");
        assert!(is_app(r"C:\Apps\Discord.lnk") && is_app("hwnd:42") && is_app("res:x") && is_app(r"file:C:\game.ico"));
        assert!(!is_app("lucide:x") && !is_app("media:frame-1.png") && !is_app("data:image/png;base64,AA") && !is_app("pack:bar,1,2|x"));
        assert_eq!(split(ORIGINAL), Some(("original", "")));
        assert_eq!(mips("original", &tiled()), icons::icon_mips(&tiled()));
        // Every pack on every kind of bar gives a style the loader reads back.
        for pack in &PACKS[1..] {
            for bar in ["black", "frost", "liquid-glass", "transparent", "custom/#336699"] {
                let key = prefix(pack, &theme(bar, "#0A84FF"));
                assert_eq!(parse(split(&key).unwrap().0).map(|s| s.pack), Some(*pack), "{key}");
            }
        }
        assert!(mips("bar,1C1C1FFF,F4F4F5FF", b"not a picture").is_none());
    }

    /// Contact sheet of real icons: `LUCENT_ICONS=<folder of PNG> LUCENT_PNG=<file>`, optional `LUCENT_BARS=black,beige`.
    #[test]
    #[ignore]
    fn live_sheet() {
        let mut files: Vec<_> = std::fs::read_dir(std::env::var("LUCENT_ICONS").unwrap()).unwrap().flatten().map(|f| f.path()).collect();
        files.sort();
        let pngs: Vec<Vec<u8>> = files.iter().filter_map(|f| std::fs::read(f).ok()).collect();
        let bars = std::env::var("LUCENT_BARS").unwrap_or("black,beige,cobalt,frost,liquid-glass".into());
        let bars: Vec<&str> = bars.split(';').flat_map(|b| b.split(',')).collect();
        let (cols, step) = (pngs.len() as u32, 76u32);
        let mut sheet = RgbaImage::new(cols * step, bars.len() as u32 * PACKS.len() as u32 * step);
        let took = std::time::Instant::now();
        for (b, bar) in bars.iter().enumerate() {
            let t = theme(bar, "#0A84FF");
            for (k, pack) in PACKS.iter().enumerate() {
                let key = prefix(pack, &t);
                for (c, png) in pngs.iter().enumerate() {
                    let level = split(&key).map_or_else(|| icons::icon_mips(png), |(s, _)| mips(s, png)).unwrap().remove(1);
                    let (x0, y0) = (c as u32 * step, (b * PACKS.len() + k) as u32 * step);
                    for y in 0..step {
                        for x in 0..step {
                            let bg = if t.surface[3] < 0.5 { [96.0, 128.0 + y as f32, 150.0] } else { [t.surface[0] * 255.0, t.surface[1] * 255.0, t.surface[2] * 255.0] };
                            let p: [f32; 4] = if (6..70).contains(&x) && (6..70).contains(&y) { std::array::from_fn(|i| level[(((y - 6) * 64 + x - 6) * 4) as usize + i] as f32) } else { [0.0; 4] };
                            let v = |i: usize| (p[i] + bg[i] * (1.0 - p[3] / 255.0)).round() as u8;
                            sheet.put_pixel(x0 + x, y0 + y, image::Rgba([v(0), v(1), v(2), 255]));
                        }
                    }
                }
            }
        }
        println!("{} icons redrawn in {:?}", pngs.len() * bars.len() * PACKS.len(), took.elapsed());
        sheet.save(std::env::var("LUCENT_PNG").unwrap()).unwrap();
    }
}
