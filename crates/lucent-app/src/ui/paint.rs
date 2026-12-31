//! Scene builder shared by the dock and its widgets: CSS px in, physical px out, with an optional clip rect
//! (scrolling lists, flyouts) applied to quads and strings alike.

use lucent_render::{Quad, Rgba, TextDraw, TextStyle};

use crate::dock::Measure;

pub struct Painter {
    /// CSS -> physical px.
    pub s: f32,
    pub quads: Vec<Quad>,
    pub texts: Vec<TextDraw>,
    /// The whole window, physical px `[left, top, right, bottom]`.
    pub window: [f32; 4],
    /// Current clip, CSS px `[x, y, w, h]` (None = the window).
    clip: Option<[f32; 4]>,
}

/// Horizontal alignment of a string in its box.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Align {
    Start,
    Center,
    End,
}

impl Painter {
    pub fn new(s: f32, window: (f32, f32)) -> Painter {
        Painter { s, quads: Vec::new(), texts: Vec::new(), window: [0.0, 0.0, window.0 * s, window.1 * s], clip: None }
    }

    /// The clip in physical `[left, top, right, bottom]`.
    fn clip_px(&self) -> [f32; 4] {
        match self.clip {
            Some([x, y, w, h]) => {
                let s = self.s;
                [(x * s).max(self.window[0]), (y * s).max(self.window[1]), ((x + w) * s).min(self.window[2]), ((y + h) * s).min(self.window[3])]
            }
            None => self.window,
        }
    }

    /// Clip everything painted from now to `r` (inside any clip already set); returns the clip to restore.
    pub fn push_clip(&mut self, r: [f32; 4]) -> Option<[f32; 4]> {
        let old = self.clip;
        self.clip = Some(match old {
            Some(o) => {
                let (l, t) = (r[0].max(o[0]), r[1].max(o[1]));
                let (rr, b) = ((r[0] + r[2]).min(o[0] + o[2]), (r[1] + r[3]).min(o[1] + o[3]));
                [l, t, (rr - l).max(0.0), (b - t).max(0.0)]
            }
            None => r,
        });
        old
    }

    pub fn pop_clip(&mut self, old: Option<[f32; 4]>) {
        self.clip = old;
    }

    /// Run `f` with everything it paints clipped to `r`.
    pub fn clipped<T>(&mut self, r: [f32; 4], f: impl FnOnce(&mut Painter) -> T) -> T {
        let old = self.push_clip(r);
        let out = f(self);
        self.pop_clip(old);
        out
    }

    /// The sung share of a line of text: `f` paints it inside `r`, whose moving edge (the right one, the left one if `rtl`)
    /// falls between two pixels. Text is cut at whole pixels, so the pixel under the edge is painted apart, as strong as
    /// it is covered: a slow word fills smoothly, not pixel by pixel. `f` gets that strength.
    pub fn filled(&mut self, [x, y, w, h]: [f32; 4], rtl: bool, mut f: impl FnMut(&mut Painter, f32)) {
        let px = 1.0 / self.s;
        let edge = (if rtl { x } else { x + w }) * self.s;
        let whole = if rtl { edge.ceil() } else { edge.floor() } * px;
        let part = (edge - whole * self.s).abs();
        // Clips are rounded outwards to whole pixels: a hair inside, or a rounding error would light one pixel more.
        let hair = 0.02 * px;
        let (body, last) = if rtl { ([whole + hair, y, x + w - whole - hair, h], whole - px) } else { ([x, y, whole - x - hair, h], whole) };
        if body[2] > 0.0 {
            self.clipped(body, |p| f(p, 1.0));
        }
        if part > 0.004 {
            self.clipped([last + hair, y, px - 2.0 * hair, h], |p| f(p, part));
        }
    }

    /// What was painted since `from` (quads, texts), only inside `r` (CSS px) and at `alpha`: a card still opening.
    pub fn reveal(&mut self, from: (usize, usize), [x, y, w, h]: [f32; 4], alpha: f32) {
        let s = self.s;
        let cut = |c: [f32; 4]| [c[0].max(x * s), c[1].max(y * s), c[2].min((x + w) * s), c[3].min((y + h) * s)];
        for q in &mut self.quads[from.0..] {
            q.clip = cut(q.clip);
            q.shape[3] *= alpha;
        }
        for t in &mut self.texts[from.1..] {
            t.clip = cut(t.clip);
            t.color[3] *= alpha;
        }
    }

    /// Fade what was painted since `from` (quads, texts) at the left and right ends of `r`, over `widths` (CSS px; 0 =
    /// a plain end). A shape in a fade is drawn in slices, each more see-through, so it works over live glass too.
    pub fn fade_ends(&mut self, m: &mut dyn Measure, from: (usize, usize), r: [f32; 4], widths: [f32; 2]) {
        const SLICES: usize = 14;
        let s = self.s;
        let (l, rr) = ((r[0] * s).round(), ((r[0] + r[2]) * s).round());
        let (fl, fr) = ((widths[0] * s).round(), (widths[1] * s).round());
        if fl + fr < 1.0 || fl + fr > rr - l {
            return;
        }
        // (left, right, alpha), left to right.
        let mut parts = vec![(l + fl, rr - fr, 1.0)];
        for i in 0..SLICES {
            let (a, b) = (i as f32 / SLICES as f32, (i + 1) as f32 / SLICES as f32);
            let t = (a + b) / 2.0;
            let alpha = t * t * (3.0 - 2.0 * t);
            parts.push((l + (a * fl).round(), l + (b * fl).round(), alpha));
            parts.push((rr - (b * fr).round(), rr - (a * fr).round(), alpha));
        }
        parts.retain(|p| p.1 > p.0);
        let cut = |x0: f32, x1: f32, clip: [f32; 4]| {
            parts.iter().filter(move |p| p.0 < x1 && p.1 > x0).map(move |p| ([clip[0].max(p.0), clip[1], clip[2].min(p.1), clip[3]], p.2)).filter(|(c, _)| c[2] > c[0])
        };
        for q in self.quads.split_off(from.0) {
            let pad = q.shape[2] * 2.0 + 1.0;
            let (x0, x1) = (q.rect[0] - pad, q.rect[0] + q.rect[2] + pad);
            if x0 >= l + fl && x1 <= rr - fr {
                self.quads.push(q);
            } else {
                self.quads.extend(cut(x0, x1, q.clip).map(|(clip, a)| q.clipped(clip).opacity(q.shape[3] * a)));
            }
        }
        for t in self.texts.split_off(from.1) {
            let (x0, x1) = (t.x - 2.0, t.x + m.measure(&t.text, t.style)[0] + 2.0);
            if x0 >= l + fl && x1 <= rr - fr {
                self.texts.push(t);
            } else {
                self.texts.extend(cut(x0, x1, t.clip).map(|(clip, a)| TextDraw { text: t.text.clone(), style: t.style, x: t.x, y: t.y, color: [t.color[0], t.color[1], t.color[2], t.color[3] * a], clip }));
            }
        }
    }

    /// Cut `r` (CSS px) out of every string painted so far. Within a layer the renderer draws all quads and then
    /// all texts, so an opaque popover alone cannot cover the labels under it.
    pub fn punch(&mut self, m: &mut dyn Measure, r: [f32; 4]) {
        let s = self.s;
        let (l, t, rr, b) = (r[0] * s, r[1] * s, (r[0] + r[2]) * s, (r[1] + r[3]) * s);
        for d in std::mem::take(&mut self.texts) {
            let [w, h] = m.measure(&d.text, d.style);
            let [cl, ct, cr, cb] = d.clip;
            let hit = d.x.max(cl) < rr && (d.x + w).min(cr) > l && d.y.max(ct) < b && (d.y + h).min(cb) > t;
            if !hit {
                self.texts.push(d);
                continue;
            }
            // Above, below, left and right of the hole.
            let parts = [[cl, ct, cr, cb.min(t)], [cl, ct.max(b), cr, cb], [cl, ct.max(t), cr.min(l), cb.min(b)], [cl.max(rr), ct.max(t), cr, cb.min(b)]];
            for clip in parts {
                if clip[2] > clip[0] && clip[3] > clip[1] {
                    self.texts.push(TextDraw { clip, ..d.clone() });
                }
            }
        }
    }

    pub fn quad(&mut self, mut q: Quad) {
        let s = self.s;
        q.rect = q.rect.map(|v| v * s);
        q.shape[0] *= s;
        q.shape[1] *= s;
        q.shape[2] *= s;
        q.tex[2] *= s;
        if self.clip.is_some() {
            q = q.clipped(self.clip_px());
        }
        self.quads.push(q);
    }

    pub fn style(&self, size: f32, weight: u16, icons: bool) -> TextStyle {
        TextStyle { size: size * self.s, weight, icons }
    }

    /// Width of `text`, CSS px.
    pub fn measure(&self, m: &mut dyn Measure, text: &str, size: f32, weight: u16, icons: bool) -> f32 {
        m.measure(text, self.style(size, weight, icons))[0] / self.s
    }

    /// `text` vertically centred on `cy`; `x` is its start edge, or its end edge when `from_end`. Returns its width.
    #[allow(clippy::too_many_arguments)]
    pub fn text(&mut self, m: &mut dyn Measure, text: &str, size: f32, weight: u16, icons: bool, x: f32, cy: f32, from_end: bool, color: Rgba) -> f32 {
        let style = self.style(size, weight, icons);
        let [w, h] = m.measure(text, style);
        let left = if from_end { x * self.s - w } else { x * self.s };
        let clip = self.clip_px();
        self.texts.push(TextDraw { text: text.to_string(), style, x: left.round(), y: (cy * self.s - h / 2.0).round(), color, clip });
        w / self.s
    }

    /// `text` in the box `[x, w]` centred on `cy`, aligned, shortened with « … » when it does not fit. Returns its width.
    #[allow(clippy::too_many_arguments)]
    pub fn label(&mut self, m: &mut dyn Measure, text: &str, size: f32, weight: u16, x: f32, w: f32, cy: f32, align: Align, color: Rgba) -> f32 {
        if w <= 1.0 || text.is_empty() {
            return 0.0;
        }
        let style = self.style(size, weight, false);
        let fitted = ellipsize(text, w, |t| m.measure(t, style)[0] / self.s);
        let tw = m.measure(&fitted, style)[0] / self.s;
        let left = match align {
            Align::Start => x,
            Align::Center => x + (w - tw) / 2.0,
            Align::End => x + w - tw,
        };
        self.text(m, &fitted, size, weight, false, left, cy, false, color)
    }

    /// One icon-font glyph centred in the square `[cx, cy]` of `size`.
    pub fn glyph(&mut self, m: &mut dyn Measure, glyph: char, size: f32, cx: f32, cy: f32, color: Rgba) {
        let g = glyph.to_string();
        let w = self.measure(m, &g, size, 400, true);
        self.text(m, &g, size, 400, true, cx - w / 2.0, cy, false, color);
    }
}

/// `text` cut to fit `max` px (measured by `width`), with « … » when shortened.
pub fn ellipsize(text: &str, max: f32, mut width: impl FnMut(&str) -> f32) -> String {
    // A box made for its text (`width + 24`, drawn in `- 24`) can come back a rounding error narrower at 125 % or
    // 150 %, and « Discord » showed as « Disc… ». Far under one physical pixel, so nothing sticks out.
    let max = max + 0.01;
    if width(text) <= max {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    // Binary search on the kept prefix length.
    let (mut lo, mut hi) = (0usize, chars.len());
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let s: String = chars[..mid].iter().collect::<String>() + "…";
        if width(&s) <= max {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    if lo == 0 {
        return String::new();
    }
    chars[..lo].iter().collect::<String>().trim_end().to_string() + "…"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn punch_cuts_only_what_is_under_the_hole() {
        struct M;
        impl Measure for M {
            fn measure(&mut self, t: &str, _: TextStyle) -> [f32; 2] {
                [t.len() as f32 * 10.0, 10.0]
            }
            fn has_icons(&self) -> bool {
                false
            }
        }
        let mut p = Painter::new(1.0, (100.0, 100.0));
        p.text(&mut M, "abcdef", 10.0, 400, false, 0.0, 50.0, false, [1.0; 4]);
        p.text(&mut M, "x", 10.0, 400, false, 80.0, 10.0, false, [1.0; 4]);
        p.punch(&mut M, [20.0, 40.0, 20.0, 20.0]);
        let under = |c: [f32; 4]| c[0] < 40.0 && c[2] > 20.0 && c[1] < 60.0 && c[3] > 40.0;
        assert!(p.texts.iter().filter(|t| t.text == "abcdef").all(|t| !under(t.clip)));
        assert!(p.texts.iter().any(|t| t.text == "abcdef"), "what sticks out stays");
        assert_eq!(p.texts.iter().filter(|t| t.text == "x").count(), 1, "far text untouched");
    }

    #[test]
    fn ellipsis_keeps_what_fits() {
        let w = |t: &str| t.chars().count() as f32 * 10.0;
        assert_eq!(ellipsize("abc", 30.0, w), "abc");
        assert_eq!(ellipsize("abcdef", 40.0, w), "abc…");
        assert_eq!(ellipsize("abcdef", 5.0, w), "");
    }

    /// A box sized to its text (« width + padding ») and drawn less the padding is the text's width again, give or take
    /// the float rounding of a scale like 125 %.
    #[test]
    fn a_box_sized_to_its_text_never_shortens_it() {
        for s in [1.0, 1.25, 1.5, 1.75, 2.0, 2.25] {
            for px in 10..800 {
                let w = |t: &str| px as f32 * t.chars().count() as f32 / 7.0 / s;
                for pad in [10.0, 16.0, 24.0] {
                    let room = (w("Discord") + pad) - pad;
                    assert_eq!(ellipsize("Discord", room, w), "Discord", "{px} px at {s}, padding {pad}");
                }
                // One physical pixel short is still too narrow.
                assert_ne!(ellipsize("Discord", w("Discord") - 1.0 / s, w), "Discord", "{px} px at {s}");
            }
        }
    }

    #[test]
    fn a_slow_word_fills_a_little_more_at_every_frame() {
        // 30 px sung in 4 s at 60 fps: 0.125 px a frame, on a 100 % and a 150 % screen, left to right and right to left.
        for (s, rtl) in [(1.0, false), (1.5, false), (1.0, true), (1.5, true)] {
            let lit = |ms: f32| {
                let (w, mut sum) = (30.0 * ms / 4000.0, 0.0);
                let x = if rtl { 700.3 - w } else { 700.3 };
                Painter::new(s, (2000.0, 100.0)).filled([x, 0.0, w, 20.0], rtl, |p, a| {
                    let c = p.clip_px();
                    // What the text renderer draws of it: whole pixels.
                    sum += (c[2].ceil() - c[0].floor()) * a;
                });
                sum
            };
            let steps: Vec<f32> = (6..240).map(|n| lit((n + 1) as f32 * 1000.0 / 60.0) - lit(n as f32 * 1000.0 / 60.0)).collect();
            assert!(steps.iter().all(|d| (d - 0.125 * s).abs() < 0.02), "{s} {rtl}: {steps:?}");
        }
    }

    #[test]
    fn ends_fade_in_slices_without_gaps() {
        struct M;
        impl Measure for M {
            fn measure(&mut self, t: &str, _: TextStyle) -> [f32; 2] {
                [t.len() as f32 * 10.0, 10.0]
            }
            fn has_icons(&self) -> bool {
                true
            }
        }
        let mut p = Painter::new(1.0, (200.0, 50.0));
        let r = [10.0, 0.0, 100.0, 50.0];
        p.clipped(r, |p| {
            p.quad(Quad::new(0.0, 0.0, 60.0, 20.0, [1.0; 4]));
            p.quad(Quad::new(50.0, 0.0, 10.0, 20.0, [1.0; 4]));
            p.text(&mut M, "abcde", 10.0, 400, false, 0.0, 10.0, false, [1.0; 4]);
        });
        p.fade_ends(&mut M, (0, 0), r, [28.0, 0.0]);
        // The shape over the end: 14 slices and the rest, side by side, always less see-through. The inner one: whole.
        let mut cut: Vec<_> = p.quads[..15].iter().map(|q| (q.clip[0], q.clip[2], q.shape[3])).collect();
        cut.sort_by(|a, b| a.0.total_cmp(&b.0));
        assert_eq!((cut[0].0, p.quads.len(), p.texts.len()), (10.0, 16, 15));
        assert!(cut.windows(2).all(|w| w[0].1 == w[1].0 && w[0].2 < w[1].2), "{cut:?}");
        assert_eq!((cut[14].2, p.quads[15].shape[3]), (1.0, 1.0));
    }

    #[test]
    fn clips_nest_and_reach_quads() {
        let mut p = Painter::new(2.0, (100.0, 50.0));
        p.clipped([10.0, 10.0, 50.0, 20.0], |p| {
            p.clipped([0.0, 0.0, 30.0, 100.0], |p| p.quad(Quad::new(0.0, 0.0, 5.0, 5.0, [1.0; 4])));
        });
        p.quad(Quad::new(0.0, 0.0, 5.0, 5.0, [1.0; 4]));
        assert_eq!(p.quads[0].clip, [20.0, 20.0, 60.0, 60.0]);
        assert_eq!(p.quads[1].clip, lucent_render::NO_CLIP);
        assert_eq!(p.quads[0].rect, [0.0, 0.0, 10.0, 10.0]);
    }
}
