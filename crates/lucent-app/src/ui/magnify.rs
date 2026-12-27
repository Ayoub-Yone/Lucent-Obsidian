//! Dock magnification, a wave as on the macOS Dock: the icon under the cursor grows most, its neighbours a little and none
//! shrinks. The slots make room by moving aside, the point under the cursor kept fixed; dock.rs widens the bar by what the
//! strip gains. Icons are capped inside the capsule plus the glass bulge. Bottom / top dock only.

/// The hovered icon's scale.
pub const MAG_PEAK: f32 = 1.34;
pub const MAG_LIFT: f32 = 4.0;
/// How far the glass capsule swells over the hovered icon (px, toward the screen centre).
pub const GLASS_BULGE: f32 = 8.5;
/// The glass droplet's radius over an app, in resting icons: what the bulge is as wide as.
pub const BULGE_PER_ICON: f32 = 0.77;
/// Envelope / scale easing rate, 1/s (settles in ~0.22 s, no overshoot).
pub const SPRING: f32 = 18.0;

/// Scale at a (fractional) slot distance from the cursor: +34 %, ~+18 % one slot away, ~+3 % two slots away.
pub fn wave_scale(distance_in_slots: f32) -> f32 {
    const SIGMA: f32 = 0.9;
    let x = distance_in_slots;
    if !x.is_finite() {
        return 1.0;
    }
    1.0 + (MAG_PEAK - 1.0) * (-(x * x) / (2.0 * SIGMA * SIGMA)).exp()
}

/// Lay a strip out with the given scales (none under 1): what the slots gain left of `cursor_x` pushes left, the rest
/// pushes right, so the strip point under the cursor stays put. `room`: how far the strip may reach past its left and
/// right ends; a wave that needs more is flattened. Returns (final scales, shift of each slot, reach past each end).
pub fn layout_strip(lefts: &[f32], widths: &[f32], scales: &[f32], cursor_x: f32, room: [f32; 2]) -> (Vec<f32>, Vec<f32>, [f32; 2]) {
    let gains: Vec<f32> = widths.iter().zip(scales).map(|(w, s)| w * (s - 1.0)).collect();
    let mut reach = [0.0f32; 2];
    for ((l, w), g) in lefts.iter().zip(widths).zip(&gains) {
        let before = if *w > 0.0 { ((cursor_x - l) / w).clamp(0.0, 1.0) } else { 0.0 };
        reach[0] += g * before;
        reach[1] += g * (1.0 - before);
    }
    let flat = (0..2).filter(|&i| reach[i] > room[i]).map(|i| room[i].max(0.0) / reach[i]).fold(1.0, f32::min);
    let reach = reach.map(|r| r * flat);
    let mut x = -reach[0];
    let shifts = gains.iter().map(|g| {
        let shift = x + g * flat / 2.0;
        x += g * flat;
        shift
    }).collect();
    (scales.iter().map(|s| 1.0 + (s - 1.0) * flat).collect(), shifts, reach)
}

/// Largest icon scale that keeps an icon of `icon_half` (half height) centred at `center` inside the capsule
/// [`top`, `bottom`] (+ `bulge` above it) after a lift of `lift` px, for a dock at the bottom of the screen.
pub fn max_icon_scale(center: f32, icon_half: f32, top: f32, bottom: f32, bulge: f32, lift: f32) -> f32 {
    if icon_half <= 0.0 {
        return MAG_PEAK;
    }
    let margin = 1.5;
    let toward_centre = (center - top) + bulge - margin - lift;
    let toward_edge = (bottom - center) - margin;
    MAG_PEAK.min(toward_centre / icon_half).min(toward_edge / icon_half).max(1.0)
}

/// Per-slot output of one step, in screen order.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SlotMotion {
    pub shift: f32,
    pub scale: f32,
    /// Toward the screen centre: negative = up for a bottom dock.
    pub lift: f32,
}

/// The magnifier's springs for one icon strip.
#[derive(Default)]
pub struct Magnifier {
    weight: f32,
    scales: Vec<f32>,
}

pub struct Step {
    pub slots: Vec<SlotMotion>,
    /// Index (screen order) of the largest icon.
    pub best: Option<usize>,
    /// Something still heads for its target.
    pub moving: bool,
    /// Glass droplet radius target over the strip (`BULGE_PER_ICON`), when the cursor is over it.
    pub radius: Option<f32>,
    /// How far the strip reaches past its resting left and right ends.
    pub reach: [f32; 2],
}

impl Magnifier {
    /// `slots`: resting `(left, width)` in screen order, pill-local px; `cursor_x`: pill-local; `inside`: over the
    /// dock; `cap`: max scale; `icon`: an icon's resting size. `k` = 1 − exp(−dt · SPRING). `room`: how far the strip may
    /// reach past its ends (`layout_strip`); None: each icon grows in its own slot, nothing slides sideways.
    pub fn step(&mut self, k: f32, slots: &[(f32, f32)], cursor_x: f32, inside: bool, cap: f32, icon: f32, room: Option<[f32; 2]>) -> Step {
        let n = slots.len();
        // The icons' springs cross while the strip mirrors (a live switch to Arabic) or a dragged icon passes the
        // last one: no magnification until they are back in screen order (`clamp(left, right)` panicked).
        if slots.windows(2).any(|p| p[1].0 < p[0].0) {
            self.reset();
            return Step { slots: vec![SlotMotion { shift: 0.0, scale: 1.0, lift: 0.0 }; n], best: None, moving: false, radius: None, reach: [0.0; 2] };
        }
        if self.scales.len() != n {
            self.scales = vec![1.0; n];
        }
        let mut moving = false;
        let (left, right) = if n > 0 { (slots[0].0, slots[n - 1].0 + slots[n - 1].1) } else { (0.0, 0.0) };
        let slot = if n > 0 { (right - left) / n as f32 } else { 0.0 };
        let over = n > 0 && inside && cursor_x >= left - slot * 0.25 && cursor_x <= right + slot * 0.25;
        let w_target = if over { 1.0 } else { 0.0 };
        self.weight += (w_target - self.weight) * k;
        if (w_target - self.weight).abs() > 0.002 {
            moving = true;
        }
        let cx = cursor_x.clamp(left, right);
        // A low cap flattens the whole wave, not only its top: the neighbours stay smaller than the hovered icon.
        let mut height = ((cap - 1.0) / (MAG_PEAK - 1.0)).clamp(0.0, 1.0);
        if let (None, [a, b, ..]) = (room, slots) {
            // Nothing makes room: two icons with the cursor between them may grow until they touch.
            let spare = (b.0 - a.0 - icon).max(0.0);
            height = height.min(spare / (icon * (wave_scale(0.5) - 1.0)).max(0.01));
        }
        for (i, &(l, w)) in slots.iter().enumerate() {
            let distance = (cx - (l + w / 2.0)) / slot.max(1.0);
            let target = 1.0 + (wave_scale(distance) - 1.0) * height * self.weight;
            self.scales[i] += (target - self.scales[i]) * k;
            if (target - self.scales[i]).abs() > 0.002 {
                moving = true;
            }
        }
        let (scales, shifts, reach) = match room {
            None => (self.scales.clone(), vec![0.0; n], [0.0; 2]),
            Some(room) => {
                let (lefts, widths): (Vec<f32>, Vec<f32>) = slots.iter().copied().unzip();
                layout_strip(&lefts, &widths, &self.scales, cx, room)
            }
        };
        let mut best: Option<usize> = None;
        let out = (0..n)
            .map(|i| {
                if best.is_none_or(|b| scales[i] > scales[b]) {
                    best = Some(i);
                }
                let grow = (scales[i] - 1.0).max(0.0) / (MAG_PEAK - 1.0);
                SlotMotion { shift: shifts[i], scale: scales[i], lift: -MAG_LIFT * grow }
            })
            .collect();
        Step { slots: out, best, moving, radius: over.then_some(icon * BULGE_PER_ICON), reach }
    }

    /// Immediately at rest (drag start, layout change mid-hover keeps the weight).
    pub fn reset(&mut self) {
        self.weight = 0.0;
        self.scales.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Five 42 px slots, 2 px apart, 38 px icons.
    const LEFTS: [f32; 5] = [0.0, 44.0, 88.0, 132.0, 176.0];
    const WIDTHS: [f32; 5] = [42.0; 5];
    const FREE: [f32; 2] = [100.0; 2];

    #[test]
    fn neighbours_grow_a_little_and_none_shrinks() {
        assert_eq!(wave_scale(0.0), MAG_PEAK);
        assert!(wave_scale(1.0) > 1.15 && wave_scale(1.0) < 1.2);
        assert!(wave_scale(-2.0) > 1.02 && wave_scale(-2.0) < 1.05);
        assert_eq!(wave_scale(f32::NAN), 1.0);
        assert!((0..60).all(|i| wave_scale(i as f32 / 10.0) >= wave_scale((i + 1) as f32 / 10.0) && wave_scale(i as f32 / 10.0) >= 1.0));
    }

    #[test]
    fn the_wave_pushes_its_neighbours_aside_around_the_cursor() {
        // The cursor sweeps the strip: the slots never touch, the point under it stays under it.
        for c in 0..=218 {
            let c = c as f32;
            let scales: Vec<f32> = LEFTS.iter().map(|l| wave_scale((c - (l + 21.0)) / 44.0)).collect();
            let (s, shifts, reach) = layout_strip(&LEFTS, &WIDTHS, &scales, c, FREE);
            let left = |i: usize| LEFTS[i] + 21.0 + shifts[i] - 21.0 * s[i];
            for i in 0..4 {
                assert!((left(i + 1) - (left(i) + 42.0 * s[i]) - 2.0).abs() < 1e-3, "the resting gap at {c}");
            }
            assert!((left(0) + reach[0]).abs() < 1e-3 && (left(4) + 42.0 * s[4] - 218.0 - reach[1]).abs() < 1e-3);
            if let Some(i) = (0..5).find(|&i| c >= LEFTS[i] && c <= LEFTS[i] + 42.0) {
                assert!((left(i) + (c - LEFTS[i]) * s[i] - c).abs() < 1e-3, "the point under the cursor at {c}");
            }
        }
        // No room on the right: a flatter wave, still in order, that stays inside.
        let scales: Vec<f32> = LEFTS.iter().map(|l| wave_scale((197.0 - (l + 21.0)) / 44.0)).collect();
        let (s, _, reach) = layout_strip(&LEFTS, &WIDTHS, &scales, 197.0, [100.0, 3.0]);
        assert!(reach[1] <= 3.001 && s[4] > s[3] && s[3] > 1.0 && s[4] < scales[4]);
        assert_eq!(layout_strip(&LEFTS, &WIDTHS, &scales, 197.0, [0.0; 2]).0, [1.0; 5]);
        assert!(layout_strip(&[], &[], &[], 0.0, FREE).0.is_empty());
    }

    #[test]
    fn icons_never_leave_the_capsule() {
        // 48 px bar, icon 30 centred at 24: the bulge leaves room for the full peak, a rigid capsule caps the
        // lifted icon at (24 - 1.5 - 4) / 15.
        assert_eq!(max_icon_scale(24.0, 15.0, 0.0, 48.0, GLASS_BULGE, MAG_LIFT), MAG_PEAK);
        assert!((max_icon_scale(24.0, 15.0, 0.0, 48.0, 0.0, MAG_LIFT) - 18.5 / 15.0).abs() < 1e-6);
        assert_eq!(max_icon_scale(24.0, 0.0, 0.0, 48.0, 0.0, 0.0), MAG_PEAK);
    }

    #[test]
    fn crossed_slots_rest_instead_of_panicking() {
        // Mid-mirror: the first slot's spring is already right of the last one.
        let slots = [(812.0, 42.0), (700.0, 42.0), (666.0, 42.0)];
        let mut m = Magnifier::default();
        let s = m.step(0.3, &slots, 720.0, true, MAG_PEAK, 38.0, Some(FREE));
        assert!(s.slots.iter().all(|m| m.scale == 1.0 && m.shift == 0.0) && s.best.is_none() && s.radius.is_none());
    }

    #[test]
    fn icons_growing_in_place_never_slide_shrink_nor_touch() {
        let slots = [(0.0, 42.0), (44.0, 42.0), (88.0, 42.0), (132.0, 42.0)];
        let mut m = Magnifier::default();
        let k = 1.0 - (-SPRING / 60.0f32).exp();
        // The cursor sweeps the strip, then rests on the second icon.
        for i in 0..400 {
            let x = if i < 200 { i as f32 } else { 65.0 };
            let s = m.step(k, &slots, x, true, MAG_PEAK, 38.0, None);
            assert!(s.slots.iter().all(|m| m.shift == 0.0 && m.scale >= 1.0 && m.scale <= MAG_PEAK) && s.reach == [0.0; 2], "{:?}", s.slots);
            assert!(s.slots.windows(2).all(|p| 19.0 * (p[0].scale + p[1].scale) <= 44.001), "two icons overlap at {x}");
        }
        let s = m.step(k, &slots, 65.0, true, MAG_PEAK, 38.0, None);
        assert!(!s.moving && s.best == Some(1) && s.slots[1].scale > 1.15 && s.slots[1].lift < -1.5);
        assert!(s.slots[0].scale > 1.05 && s.slots[0].scale < s.slots[1].scale);
        assert_eq!(s.radius, Some(38.0 * BULGE_PER_ICON), "the bulge is the same either way");
        // A rigid capsule still caps them.
        assert!((0..200).map(|_| m.step(k, &slots, 65.0, true, 1.1, 38.0, None)).last().unwrap().slots.iter().all(|m| m.scale <= 1.101));
    }

    #[test]
    fn the_magnifier_grows_then_settles_back() {
        let slots = [(0.0, 42.0), (44.0, 42.0), (88.0, 42.0)];
        let mut m = Magnifier::default();
        let k = 1.0 - (-SPRING / 60.0f32).exp();
        let mut step = m.step(k, &slots, 65.0, true, MAG_PEAK, 38.0, Some(FREE));
        for _ in 0..120 {
            step = m.step(k, &slots, 65.0, true, MAG_PEAK, 38.0, Some(FREE));
        }
        assert!(!step.moving && step.best == Some(1) && step.slots[1].scale > 1.3 && step.slots[1].lift < -3.0);
        assert!(step.slots[0].scale > 1.1 && step.slots[0].shift < -5.0 && step.slots[2].shift > 5.0, "its neighbours grow and move aside");
        assert_eq!(step.radius, Some(38.0 * BULGE_PER_ICON), "as wide as the icon, however close the icons are");
        let mut frames = 0;
        loop {
            let s = m.step(k, &slots, 65.0, false, MAG_PEAK, 38.0, Some(FREE));
            if !s.moving && s.slots.iter().all(|m| (m.scale - 1.0).abs() < 0.002) && s.reach[0] + s.reach[1] < 0.5 {
                break;
            }
            frames += 1;
            assert!(frames < 120, "settles once the cursor left");
        }
    }
}
