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

    /// Fade what was painted since `from` (quads, texts) at the left and right ends of `r`, over `widths` (CSS px; 0 =
    /// a plain end). A shape in a fade is drawn in slices, each more see-through, so it works over live glass too.
    pub fn fade_ends(&mut self, m: &mut dyn Measure, from: (usize, usize), r: [f32; 4], widths: [f32; 2]) {
        self.fade_ends_slices(m, from, r, widths, 14);
    }

    /// Same as `fade_ends` with a caller-chosen slice count per faded end, intersecting each `TextDraw`
    /// with its existing clip rect so clipped interior bands never get redundantly sliced.
    pub fn fade_ends_slices(&mut self, m: &mut dyn Measure, from: (usize, usize), r: [f32; 4], widths: [f32; 2], slices: usize) {
        let slices = slices.max(1);
        let s = self.s;
        let (l, rr) = ((r[0] * s).round(), ((r[0] + r[2]) * s).round());
        let span = (rr - l).max(0.0);
        let (mut fl, mut fr) = ((widths[0] * s).round().max(0.0), (widths[1] * s).round().max(0.0));
        if fl + fr < 1.0 || span < 1.0 {
            return;
        }
        if fl + fr > span {
            let k = span / (fl + fr);
            fl = (fl * k).floor();
            fr = (fr * k).floor();
            if fl + fr < 1.0 {
                return;
            }
        }
        // (left, right, alpha), left to right.
        let mut parts = vec![(l + fl, rr - fr, 1.0)];
        for i in 0..slices {
            let (a, b) = (i as f32 / slices as f32, (i + 1) as f32 / slices as f32);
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
            let (x0, x1) = ((q.rect[0] - pad).max(q.clip[0]), (q.rect[0] + q.rect[2] + pad).min(q.clip[2]));
            if x1 <= x0 {
                continue;
            }
            if x0 >= l + fl && x1 <= rr - fr {
                self.quads.push(q);
            } else {
                self.quads.extend(cut(x0, x1, q.clip).map(|(clip, a)| q.clipped(clip).opacity(q.shape[3] * a)));
            }
        }
        for t in self.texts.split_off(from.1) {
            let (x0, x1) = ((t.x - 2.0).max(t.clip[0]), (t.x + m.measure(&t.text, t.style)[0] + 2.0).min(t.clip[2]));
            if x1 <= x0 {
                continue;
            }
            if x0 >= l + fl && x1 <= rr - fr {
                self.texts.push(t);
            } else {
                self.texts.extend(cut(x0, x1, t.clip).map(|(clip, a)| TextDraw { text: t.text.clone(), style: t.style, x: t.x, y: t.y, color: [t.color[0], t.color[1], t.color[2], t.color[3] * a], clip }));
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

    /// Width of the first `char_end` chars of `text`, CSS px (reads from `text`'s single shaped buffer).
    pub fn measure_prefix(&self, m: &mut dyn Measure, text: &str, char_end: usize, size: f32, weight: u16, icons: bool) -> f32 {
        m.measure_prefix(text, char_end, self.style(size, weight, icons)) / self.s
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
        let full_w = m.measure(text, style)[0] / self.s;
        let fitted = if full_w <= w {
            text.to_string()
        } else {
            let ell_w = m.measure("…", style)[0] / self.s;
            let budget = (w - ell_w).max(0.0);
            let chars: Vec<char> = text.chars().collect();
            let (mut lo, mut hi) = (0usize, chars.len());
            while lo < hi {
                let mid = (lo + hi).div_ceil(2);
                if m.measure_prefix(text, mid, style) / self.s <= budget {
                    lo = mid;
                } else {
                    hi = mid - 1;
                }
            }
            if lo == 0 {
                String::new()
            } else {
                let prefix: String = chars[..lo].iter().collect();
                let trimmed = prefix.trim_end();
                if trimmed.is_empty() { String::new() } else { format!("{trimmed}…") }
            }
        };
        if fitted.is_empty() {
            return 0.0;
        }
        let tw = if fitted == text { full_w } else { m.measure(&fitted, style)[0] / self.s };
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
#[cfg(test)]
pub fn ellipsize(text: &str, max: f32, mut width: impl FnMut(&str) -> f32) -> String {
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
    let prefix: String = chars[..lo].iter().collect();
    let trimmed = prefix.trim_end();
    if trimmed.is_empty() { String::new() } else { format!("{trimmed}…") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ellipsis_keeps_what_fits() {
        let w = |t: &str| t.chars().count() as f32 * 10.0;
        assert_eq!(ellipsize("abc", 30.0, w), "abc");
        assert_eq!(ellipsize("abcdef", 40.0, w), "abc…");
        assert_eq!(ellipsize("abcdef", 5.0, w), "");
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
