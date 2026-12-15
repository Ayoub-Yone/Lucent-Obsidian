//! Shared Apple iOS 26 / macOS Tahoe Liquid Glass physics and reusable immediate-mode UI controls.
//!
//! Centralizes the 240 Hz sub-stepped spring physics, 3-phase press compression/rebound, localized
//! touch-point illumination, internal caustic wave, magnetic `tanh` hold tug, and cursor-following
//! specular lighting used by the Media player, Todos widget, and future widgets:
//! - [`Spring`], [`ButtonLens`], [`StripLens`], [`MediaGlass`] — zero-allocation spring physics primitives.
//! - [`GlassTrack`] — N-slot sliding Liquid Glass capsule for segmented filters, tabs, and action strips.
//! - [`GlassBank`] — bounded keyed pool of [`ButtonLens`] states for dynamic lists (buttons, pills, checkboxes).
//! - [`glass_well`], [`glass_row`], [`glass_undo_bar`] — consistent Liquid Glass surfaces and floating cards.
//! - Full `motion::reduced()` support (instant snap, zero oscillation) and 0 GPU cost once settled.

use std::collections::HashMap;
use std::time::Instant;

use lucent_render::{LensParams, Quad, Rgba};

use super::ui::{Ui, glyph, inside};
use crate::dock::Button;
use crate::ui::paint::Align;
use crate::ui::theme::{ink_on, with_alpha};

/// Default top-left Liquid Glass specular light direction (matches `liquid_switch`).
pub(crate) const GLASS_LIGHT: [f32; 2] = [-0.48, -0.86];

/// Specular light direction for a Liquid Glass control: rests at `GLASS_LIGHT` and leans subtly toward the cursor
/// when hovered so the highlight glides along the curved rim.
pub(crate) fn glass_light(r: [f32; 4], cursor: (f32, f32), hot: bool) -> [f32; 2] {
    if !hot || r[2] <= 0.0 || r[3] <= 0.0 {
        return GLASS_LIGHT;
    }
    let dx = ((cursor.0 - (r[0] + r[2] * 0.5)) / (r[2] * 0.5)).clamp(-1.0, 1.0);
    let dy = ((cursor.1 - (r[1] + r[3] * 0.5)) / (r[3] * 0.5)).clamp(-1.0, 1.0);
    let lx = GLASS_LIGHT[0] + dx * 0.42;
    let ly = GLASS_LIGHT[1] + dy * 0.36;
    let len = (lx * lx + ly * ly).sqrt().max(1e-4);
    [lx / len, ly / len]
}

/// On the exact mouse-down frame inside `r`, returns the normalized click impact point `[-1, 1] x [-1, 1]`.
pub(crate) fn pressed_in(ui: &Ui, r: [f32; 4]) -> Option<[f32; 2]> {
    if !ui.enabled {
        return None;
    }
    let (x, y, Button::Left) = ui.input.press? else { return None };
    if !inside(r, (x, y)) {
        return None;
    }
    let nx = ((x - (r[0] + r[2] * 0.5)) / (r[2] * 0.5).max(1.0)).clamp(-1.0, 1.0);
    let ny = ((y - (r[1] + r[3] * 0.5)) / (r[3] * 0.5).max(1.0)).clamp(-1.0, 1.0);
    Some([nx, ny])
}

/// Rubber-band magnetic tug (CSS px, clamped smoothly via `tanh` to ±2.2 px) while a button is held down.
pub(crate) fn hold_tug(ui: &Ui, r: [f32; 4], held: bool) -> [f32; 2] {
    if !held || !ui.enabled {
        return [0.0, 0.0];
    }
    let Some((px, py, Button::Left)) = ui.input.press_at else {
        return [0.0, 0.0];
    };
    let dx = ui.input.cursor.0 - px;
    let dy = ui.input.cursor.1 - py;
    let max_x = (r[2] * 0.11).clamp(1.4, 2.4);
    let max_y = (r[3] * 0.09).clamp(1.2, 2.0);
    [max_x * (dx / 14.0).tanh(), max_y * (dy / 14.0).tanh()]
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Spring {
    pub(crate) value: f32,
    pub(crate) speed: f32,
}

impl Spring {
    pub(crate) const fn new(value: f32) -> Self {
        Self { value, speed: 0.0 }
    }

    #[inline]
    pub(crate) fn step(&mut self, goal: f32, freq: f32, damping: f32, dt: f32) {
        let accel = freq * freq * (goal - self.value) - 2.0 * damping * freq * self.speed;
        self.speed += accel * dt;
        self.value += self.speed * dt;
    }

    #[inline]
    pub(crate) fn settle(&mut self, goal: f32) -> bool {
        if self.speed.abs() < 0.015 && (goal - self.value).abs() < 0.001 {
            self.value = goal;
            self.speed = 0.0;
            true
        } else {
            false
        }
    }
}

/// Interactive Liquid Glass button physics: elastic emerge/retract, 3-phase inward compression -> release rebound,
/// localized touch-point illumination, expanding internal caustic wave, and rubber-band hold tug.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ButtonLens {
    pub(crate) presence: Spring,
    /// Negative while depressed into the surface (`-1..0`), positive during elastic release rebound (`0..0.45`).
    pub(crate) press: Spring,
    hold_pulse: f32,
    /// Localized internal glow under the click impact point (`0..1`).
    pub(crate) flash: f32,
    /// Linear time `0..1` of the expanding caustic wave (`1` = finished).
    ripple_t: f32,
    /// Normalized impact coordinates `[-1, 1] x [-1, 1]`.
    pub(crate) touch: [f32; 2],
    /// Magnetic rubber-band tug while holding (CSS px).
    pub(crate) tug_x: Spring,
    pub(crate) tug_y: Spring,
}

impl Default for ButtonLens {
    fn default() -> Self {
        Self {
            presence: Spring::new(0.0),
            press: Spring::new(0.0),
            hold_pulse: 0.0,
            flash: 0.0,
            ripple_t: 1.0,
            touch: [0.0, 0.0],
            tug_x: Spring::new(0.0),
            tug_y: Spring::new(0.0),
        }
    }
}

impl ButtonLens {
    pub(crate) fn snap_reduced(&mut self, hot: bool, held: bool) {
        self.presence = Spring::new((hot || held) as u8 as f32);
        self.press = Spring::new(if held { -0.7 } else { 0.0 });
        self.hold_pulse = 0.0;
        self.flash = if held { 0.45 } else { 0.0 };
        self.ripple_t = 1.0;
        self.touch = [0.0, 0.0];
        self.tug_x = Spring::new(0.0);
        self.tug_y = Spring::new(0.0);
    }

    pub(crate) fn trigger_press(&mut self, impact: [f32; 2]) {
        self.hold_pulse = 0.052;
        self.flash = 1.0;
        self.ripple_t = 0.0;
        self.touch = impact;
    }

    #[inline]
    pub(crate) fn step_sub(&mut self, hot: bool, held: bool, tug_goal: [f32; 2], h: f32) {
        self.hold_pulse = (self.hold_pulse - h).max(0.0);
        let depressed = held || self.hold_pulse > 0.0;
        let pres_goal = (hot || depressed || self.flash > 0.08) as u8 as f32;
        let (pf, pd) = if pres_goal > 0.5 { (36.0, 0.78) } else { (28.0, 0.92) };
        self.presence.step(pres_goal, pf, pd, h);

        if depressed {
            // Crisp inward gel compression while pressed.
            self.press.step(-1.0, 52.0, 0.86, h);
            self.flash = (self.flash * (-3.0 * h).exp()).max(0.76);
        } else {
            // Elastic spring release rebound (clean ~+0.24 single pop, settles smoothly in ~250 ms).
            self.press.step(0.0, 40.0, 0.38, h);
            self.flash *= (-10.5 * h).exp();
        }
        if self.ripple_t < 1.0 {
            self.ripple_t = (self.ripple_t + h / 0.30).min(1.0);
        }
        self.tug_x.step(tug_goal[0], 46.0, 0.80, h);
        self.tug_y.step(tug_goal[1], 46.0, 0.80, h);
    }

    pub(crate) fn settle(&mut self, hot: bool, held: bool, tug_goal: [f32; 2]) -> bool {
        let depressed = held || self.hold_pulse > 0.0;
        let pres_goal = (hot || depressed || self.flash > 0.08) as u8 as f32;
        let press_goal = if depressed { -1.0 } else { 0.0 };
        if self.flash < 0.004 && !depressed {
            self.flash = 0.0;
        }
        let s1 = self.presence.settle(pres_goal);
        let s2 = self.press.settle(press_goal);
        let s3 = self.tug_x.settle(tug_goal[0]);
        let s4 = self.tug_y.settle(tug_goal[1]);
        !s1 || !s2 || !s3 || !s4 || self.hold_pulse > 0.0 || self.flash > 0.0 || self.ripple_t < 1.0
    }

    /// Advance this lens one frame over `dt` (clamped at 42 ms, 240 Hz sub-stepped). True while animating.
    pub(crate) fn step_frame(&mut self, dt: f32, hot: bool, held: bool, impact: Option<[f32; 2]>, tug_goal: [f32; 2], reduced: bool) -> bool {
        if reduced {
            self.snap_reduced(hot, held);
            return false;
        }
        if let Some(im) = impact {
            self.trigger_press(im);
        }
        let dt = dt.min(0.042);
        let steps = (dt * 240.0).ceil().max(1.0) as u32;
        let h = dt / steps as f32;
        for _ in 0..steps {
            self.step_sub(hot, held, tug_goal, h);
        }
        self.settle(hot, held, tug_goal)
    }

    pub(crate) fn presence_val(&self) -> f32 {
        self.presence.value.max(self.press.value.abs() * 0.8).clamp(0.0, 1.12)
    }

    /// Cubic ease-out caustic wave radius `0..1`.
    pub(crate) fn ripple(&self) -> f32 {
        let inv = 1.0 - self.ripple_t.clamp(0.0, 1.0);
        1.0 - inv * inv * inv
    }

    pub(crate) fn tug(&self) -> [f32; 2] {
        [self.tug_x.value, self.tug_y.value]
    }

    pub(crate) fn params(&self, vel: f32, light: [f32; 2], cover_alpha: f32) -> LensParams {
        LensParams {
            presence: self.presence_val(),
            press: self.press.value.clamp(-1.05, 0.55),
            vel: vel.clamp(-1.0, 1.0),
            flash: self.flash.clamp(0.0, 1.0),
            ripple: self.ripple(),
            touch: self.touch,
            light,
            cover_alpha,
        }
    }
}

// ------------------------------------------------------------------ Shared Liquid Glass Controls

/// N-slot sliding Liquid Glass capsule (segmented filters, tabs, priority/preset pills).
#[derive(Debug, Default)]
pub(crate) struct GlassTrack {
    x: Spring,
    w: Spring,
    body: ButtonLens,
    inited: bool,
    last: Option<Instant>,
}

impl GlassTrack {
    /// Draw a recessed glass pill track with a spring-gliding Liquid Glass capsule over `active`
    /// (and subtly responding to press/hover). Returns the clicked segment index, if any.
    pub(crate) fn segmented(&mut self, ui: &mut Ui, r: [f32; 4], labels: &[&str], active: usize, font_size: f32) -> Option<usize> {
        if labels.is_empty() {
            return None;
        }
        let active = active.min(labels.len() - 1);
        let pad = 2.0;
        let on_dark = ui.t().text[0] > 0.5;
        let track_fill = if on_dark { [1.0, 1.0, 1.0, 0.07] } else { [0.0, 0.0, 0.0, 0.06] };
        let track_rim = if on_dark { [1.0, 1.0, 1.0, 0.08] } else { [1.0, 1.0, 1.0, 0.45] };
        ui.quad(Quad::new(r[0], r[1], r[2], r[3], track_fill).radius(r[3] / 2.0).border(0.75, track_rim));

        // Proportional widths so every translated label fits cleanly.
        let inner_w = (r[2] - 2.0 * pad).max(1.0);
        let measured: Vec<f32> = labels.iter().map(|l| ui.measure(l, font_size, 600) + 16.0).collect();
        let sum: f32 = measured.iter().sum::<f32>().max(1.0);
        let mut slots: Vec<[f32; 4]> = Vec::with_capacity(labels.len());
        let mut cursor_x = r[0] + pad;
        for (i, mw) in measured.iter().enumerate() {
            let sw = if i + 1 == labels.len() { (r[0] + r[2] - pad - cursor_x).max(1.0) } else { inner_w * (*mw / sum) };
            let sx = if ui.rtl() { r[0] + r[2] - (cursor_x - r[0]) - sw } else { cursor_x };
            slots.push([sx, r[1] + pad, sw, (r[3] - 2.0 * pad).max(1.0)]);
            cursor_x += sw;
        }

        let target = slots[active];
        let now = Instant::now();
        let dt = self.last.map_or(1.0 / 60.0, |prev| now.duration_since(prev).as_secs_f32()).min(0.042);
        self.last = Some(now);
        let reduced = crate::motion::reduced();

        let impact = pressed_in(ui, r);
        let held = ui.held(r);
        let tug = hold_tug(ui, target, held);

        if !self.inited || reduced {
            self.x = Spring::new(target[0]);
            self.w = Spring::new(target[2]);
            self.body.snap_reduced(true, held);
            self.inited = true;
        } else {
            if let Some(im) = impact {
                self.body.trigger_press(im);
            }
            let steps = (dt * 240.0).ceil().max(1.0) as u32;
            let h = dt / steps as f32;
            for _ in 0..steps {
                self.x.step(target[0], 30.0, 0.74, h);
                self.w.step(target[2], 32.0, 0.80, h);
                self.body.step_sub(true, held, tug, h);
            }
            let sx = self.x.settle(target[0]);
            let sw = self.w.settle(target[2]);
            let sb = self.body.settle(true, held, tug);
            if !sx || !sw || sb {
                ui.moving = true;
            }
        }

        let [tx, ty] = self.body.tug();
        let lr = [self.x.value + tx, target[1] + ty * 0.4, self.w.value.max(12.0), target[3]];
        let vel = (self.x.speed / 360.0).clamp(-1.0, 1.0);
        let hot = ui.hovered(r);
        let light = glass_light(lr, ui.input.cursor, hot);
        let fill = if on_dark { [1.0, 1.0, 1.0, 0.14] } else { [1.0, 1.0, 1.0, 0.72] };
        ui.quad(Quad::new(lr[0], lr[1], lr[2], lr[3], fill).liquid_lens(self.body.params(vel, light, 0.0), None));

        let (text_c, muted_c) = (ui.t().text, ui.t().muted);
        let mut clicked = None;
        for (i, (&label, &s)) in labels.iter().zip(slots.iter()).enumerate() {
            let cy = (s[1] + s[3] * 0.5).round();
            let col = if i == active || ui.hovered(s) { text_c } else { muted_c };
            ui.label(label, font_size, if i == active { 600 } else { 500 }, s[0], s[2], cy, Align::Center, col);
            if ui.clicked(s) {
                clicked = Some(i);
            }
        }
        clicked
    }
}

/// Smoothstep `0..1` helper matching WGSL `smoothstep(edge0, edge1, x)`.
#[inline]
pub(crate) fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0).max(1e-5)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Bounded keyed pool of [`ButtonLens`] instances so widgets with dynamic rows (checkboxes, action icons, pills)
/// get 240 Hz Liquid Glass physics with one call and zero per-row boilerplate.
#[derive(Debug, Default)]
pub(crate) struct GlassBank {
    entries: HashMap<u64, (ButtonLens, Instant)>,
}

impl GlassBank {
    fn step(&mut self, ui: &mut Ui, key: u64, r: [f32; 4], always_visible: bool) -> (ButtonLens, bool, bool) {
        let now = Instant::now();
        let hover = ui.hovered(r);
        let held = ui.held(r);
        let impact = pressed_in(ui, r);
        let tug = hold_tug(ui, r, held);
        let hot = always_visible || hover;
        let reduced = crate::motion::reduced();

        // Keep map bounded even across scrolling / list switching.
        if self.entries.len() > 160 {
            self.entries.retain(|_, (_, at)| now.duration_since(*at).as_secs_f32() < 2.0);
        }

        let (lens, last) = self.entries.entry(key).or_insert_with(|| {
            let mut l = ButtonLens::default();
            if always_visible {
                l.presence = Spring::new(1.0);
            }
            (l, now)
        });
        let elapsed = now.duration_since(*last).as_secs_f32();
        *last = now;
        // After an idle pause (0 FPS when settled), start the new transition with one clean 60 Hz step
        // while keeping the settled lens state intact.
        let dt = if elapsed > 0.25 { 1.0 / 60.0 } else { elapsed.max(1.0 / 240.0) };
        if lens.step_frame(dt, hot, held, impact, tug, reduced) {
            ui.moving = true;
        }
        (*lens, hover, held)
    }

    /// Interactive Liquid Glass icon button (stays rock-steady on integer pixel centers while the glass droplet
    /// compresses, ripples with caustics, and glides its Fresnel highlight under the cursor).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn icon_button(
        &mut self,
        ui: &mut Ui,
        key: u64,
        r: [f32; 4],
        g: char,
        glyph_size: f32,
        ink: Rgba,
        filled: Option<Rgba>,
    ) -> bool {
        let always = filled.is_some();
        let (lens, hover, _) = self.step(ui, key, r, always);
        let pres = lens.presence_val();
        if pres > 0.015 {
            let [tx, ty] = lens.tug();
            let lr = [r[0] + tx, r[1] + ty, r[2], r[3]];
            let on_dark = ui.t().text[0] > 0.5;
            let fill = match filled {
                Some(c) => with_alpha(c, (0.86 + 0.14 * hover as u8 as f32).min(1.0)),
                None => if on_dark { [1.0, 1.0, 1.0, 0.12] } else { [1.0, 1.0, 1.0, 0.62] },
            };
            let light = glass_light(lr, ui.input.cursor, hover);
            ui.quad(Quad::new(lr[0], lr[1], lr[2], lr[3], fill).liquid_lens(lens.params(0.0, light, 0.0), None));
        }
        let cx = (r[0] + r[2] * 0.5).round();
        let cy = (r[1] + r[3] * 0.5).round();
        let icon_col = if filled.is_some() { ink } else if hover { [ink[0], ink[1], ink[2], 1.0] } else { ink };
        ui.glyph(g, glyph_size, cx, cy, icon_col);
        ui.clicked(r)
    }

    /// Interactive Liquid Glass pill button (optional icon + label). Returns true on click.
    /// Always keeps a continuous frosted base capsule underneath non-active pills while smoothly
    /// cross-fading the refractive `liquid_lens` overlay so hover-off never blinks or pops.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn pill(
        &mut self,
        ui: &mut Ui,
        key: u64,
        r: [f32; 4],
        icon: Option<char>,
        label: &str,
        font_size: f32,
        ink: Rgba,
        tint: Option<Rgba>,
        active: bool,
    ) -> bool {
        let always = active || tint.is_some();
        let (lens, hover, _) = self.step(ui, key, r, always);
        let on_dark = ui.t().text[0] > 0.5;
        let pres = lens.presence_val();
        let [tx, ty] = lens.tug();

        // Continuous directional-glass base capsule for non-always-lit pills (cross-fades smoothly under the lens).
        if !always {
            let base_k = 1.0 - smoothstep(0.18, 0.92, pres) * 0.78;
            if base_k > 0.01 {
                let rad = r[3] / 2.0;
                let (top_f, mid_f, bot_f) = if on_dark {
                    ([1.0, 1.0, 1.0, 0.10 * base_k], [1.0, 1.0, 1.0, 0.055 * base_k], [1.0, 1.0, 1.0, 0.075 * base_k])
                } else {
                    ([1.0, 1.0, 1.0, 0.72 * base_k], [1.0, 1.0, 1.0, 0.48 * base_k], [0.92, 0.94, 0.98, 0.56 * base_k])
                };
                let edge = if on_dark {
                    [[1.0, 1.0, 1.0, 0.24 * base_k], [1.0, 1.0, 1.0, 0.06 * base_k], [1.0, 1.0, 1.0, 0.12 * base_k]]
                } else {
                    [[1.0, 1.0, 1.0, 0.92 * base_k], [1.0, 1.0, 1.0, 0.45 * base_k], [0.70, 0.75, 0.85, 0.32 * base_k]]
                };
                ui.quad(
                    Quad::new(r[0] + tx * 0.4, r[1] + ty * 0.4, r[2], r[3], [0.0; 4])
                        .radius(rad)
                        .ramp(0.0, [0.0, 0.5, 1.0], [top_f, mid_f, bot_f])
                        .border_ramp(0.85, edge),
                );
            }
        }

        if pres > 0.018 {
            let lr = [r[0] + tx, r[1] + ty, r[2], r[3]];
            let fill = match (active, tint) {
                (true, Some(c)) => with_alpha(c, 0.90),
                (false, Some(c)) => with_alpha(c, if on_dark { 0.24 } else { 0.20 }),
                (true, None) => if on_dark { [1.0, 1.0, 1.0, 0.18] } else { [1.0, 1.0, 1.0, 0.80] },
                (false, None) => if on_dark { [1.0, 1.0, 1.0, 0.11] } else { [1.0, 1.0, 1.0, 0.62] },
            };
            let light = glass_light(lr, ui.input.cursor, hover);
            let mut params = lens.params(0.0, light, 0.0);
            // For resting pills, blend opacity smoothly without shrinking the horizontal pill width awkwardly.
            let overlay_a = if always { 1.0 } else { smoothstep(0.02, 0.80, pres) };
            if !always {
                params.presence = 0.88 + 0.12 * pres.min(1.0);
            }
            ui.quad(Quad::new(lr[0], lr[1], lr[2], lr[3], fill).liquid_lens(params, None).opacity(overlay_a));
        }
        let cy = (r[1] + r[3] * 0.5).round();
        let text_col = if active { tint.map_or(ink, ink_on) } else if hover { [ink[0], ink[1], ink[2], 1.0] } else { ink };
        match icon {
            Some(g) => {
                let ix = ui.at(r, 8.0, 12.0) + 6.0;
                ui.glyph(g, font_size - 0.5, ix.round(), cy, text_col);
                let lx = ui.at(r, 22.0, (r[2] - 28.0).max(0.0));
                ui.label(label, font_size, if active { 600 } else { 500 }, lx, (r[2] - 28.0).max(0.0), cy, Align::Start, text_col);
            }
            None => {
                ui.label(label, font_size, if active { 600 } else { 500 }, r[0] + 6.0, (r[2] - 12.0).max(0.0), cy, Align::Center, text_col);
            }
        }
        ui.clicked(r)
    }

    /// Direct 1-click tri-state Liquid Glass priority button: displays the priority level right inside
    /// a fixed-width capsule (`flag` + 3 ascending intensity bars) with zero sub-drawer and zero layout shift.
    /// Level: `0` = normal (muted), `1` = medium (amber, 2 bars), `2` = high (red, 3 bars).
    pub(crate) fn priority_button(&mut self, ui: &mut Ui, key: u64, r: [f32; 4], level: i64, bare: bool) -> bool {
        let on_dark = ui.t().text[0] > 0.5;
        let muted = ui.t().muted;
        let (active, color) = match level {
            2 => (true, super::ui::RED),
            1 => (true, super::ui::AMBER),
            _ => (false, muted),
        };
        let (lens, hover, _) = self.step(ui, key, r, active);
        let pres = lens.presence_val();
        let [tx, ty] = lens.tug();

        if !active && !bare {
            let base_k = 1.0 - smoothstep(0.18, 0.92, pres) * 0.78;
            if base_k > 0.01 {
                let rad = r[3] / 2.0;
                let (top_f, mid_f, bot_f) = if on_dark {
                    ([1.0, 1.0, 1.0, 0.09 * base_k], [1.0, 1.0, 1.0, 0.045 * base_k], [1.0, 1.0, 1.0, 0.065 * base_k])
                } else {
                    ([1.0, 1.0, 1.0, 0.68 * base_k], [1.0, 1.0, 1.0, 0.45 * base_k], [0.92, 0.94, 0.98, 0.52 * base_k])
                };
                let edge = if on_dark {
                    [[1.0, 1.0, 1.0, 0.22 * base_k], [1.0, 1.0, 1.0, 0.05 * base_k], [1.0, 1.0, 1.0, 0.10 * base_k]]
                } else {
                    [[1.0, 1.0, 1.0, 0.88 * base_k], [1.0, 1.0, 1.0, 0.42 * base_k], [0.70, 0.75, 0.85, 0.28 * base_k]]
                };
                ui.quad(
                    Quad::new(r[0] + tx * 0.4, r[1] + ty * 0.4, r[2], r[3], [0.0; 4])
                        .radius(rad)
                        .ramp(0.0, [0.0, 0.5, 1.0], [top_f, mid_f, bot_f])
                        .border_ramp(0.8, edge),
                );
            }
        }
        if pres > 0.018 {
            let lr = [r[0] + tx, r[1] + ty, r[2], r[3]];
            let fill = if active {
                with_alpha(color, if on_dark { 0.34 } else { 0.26 })
            } else if on_dark {
                [1.0, 1.0, 1.0, 0.12]
            } else {
                [1.0, 1.0, 1.0, 0.64]
            };
            let light = glass_light(lr, ui.input.cursor, hover);
            let mut params = lens.params(0.0, light, 0.0);
            let overlay_a = if active { 1.0 } else { smoothstep(0.02, 0.80, pres) };
            if !active && !bare {
                params.presence = 0.88 + 0.12 * pres.min(1.0);
            }
            ui.quad(Quad::new(lr[0], lr[1], lr[2], lr[3], fill).liquid_lens(params, None).opacity(overlay_a));
        }

        // Flag glyph on the start side + 3 ascending micro-bars indicating 0 / 1 / 2 right inside the button.
        let cy = (r[1] + r[3] * 0.5).round();
        let flag_col = if active || hover { [color[0], color[1], color[2], 1.0] } else { color };
        let fx = (ui.at(r, 7.0, 11.0) + 5.5).round();
        ui.glyph(glyph::FLAG, 11.0, fx, cy, flag_col);

        let lit_bars = match level {
            2 => 3,
            1 => 2,
            _ => 0,
        };
        let dim = if on_dark { [1.0, 1.0, 1.0, 0.22] } else { [0.0, 0.0, 0.0, 0.18] };
        let base_y = cy + 4.5;
        let bar_start = 21.0;
        for b in 0..3 {
            let bh = 4.0 + b as f32 * 2.5;
            let bx = ui.at(r, bar_start + b as f32 * 4.5, 2.5).round();
            let bc = if b < lit_bars { color } else { dim };
            ui.quad(Quad::new(bx, (base_y - bh).round(), 2.5, bh, bc).radius(1.25));
        }

        ui.clicked(r)
    }

    /// Liquid Glass checkbox droplet: generous `hit` rect (e.g. `28×28`), crisp `visual_size` droplet (`18×18`)
    /// with gelatinous press compression, caustic ring ripple, priority ring tint, and rock-steady check glyph.
    pub(crate) fn checkbox(
        &mut self,
        ui: &mut Ui,
        key: u64,
        hit: [f32; 4],
        visual_size: f32,
        checked: bool,
        ring_color: Rgba,
        fill_color: Rgba,
    ) -> bool {
        let (lens, hover, _) = self.step(ui, key, hit, checked);
        let [tx, ty] = lens.tug();
        let cx = (hit[0] + hit[2] * 0.5 + tx * 0.5).round();
        let cy = (hit[1] + hit[3] * 0.5 + ty * 0.5).round();
        // Subtle inward compress on press, single clean rebound pop on release.
        let scale = (1.0 + lens.press.value * 0.14).clamp(0.84, 1.12);
        let d = visual_size * scale;
        let b = [cx - d * 0.5, cy - d * 0.5, d, d];

        if checked {
            let light = glass_light(b, ui.input.cursor, hover);
            let params = lens.params(0.0, light, 0.0);
            ui.quad(Quad::new(b[0], b[1], b[2], b[3], with_alpha(fill_color, 0.94)).liquid_lens(params, None));
            ui.glyph(glyph::CHECK, (visual_size * 0.54).round(), cx, cy, ink_on(fill_color));
        } else {
            // Unchecked: translucent priority/accent wash on hover + crisp ring + caustic wave when tapped.
            let wash_a = if hover { 0.22 } else { 0.08 };
            let wash = if ring_color == ui.t().muted { [1.0, 1.0, 1.0, if hover { 0.08 } else { 0.0 }] } else { with_alpha(ring_color, wash_a) };
            ui.quad(Quad::new(b[0], b[1], b[2], b[3], wash).radius(d * 0.5).border(1.5, if hover { fill_color } else { ring_color }));
            if lens.flash > 0.05 {
                let light = glass_light(b, ui.input.cursor, hover);
                ui.quad(Quad::new(b[0], b[1], b[2], b[3], with_alpha(fill_color, 0.28)).liquid_lens(lens.params(0.0, light, 0.0), None));
            }
        }
        ui.clicked(hit)
    }
}

/// Bounded keyed pool of 240 Hz sub-stepped scalar springs for collapsible drawers, accordion rows,
/// drag-and-drop row displacement, and elevation lifts. Respects `motion::reduced()` and sleeps at 0% CPU once settled.
#[derive(Debug, Default)]
pub(crate) struct SpringBank {
    entries: HashMap<u64, (Spring, Instant)>,
}

impl SpringBank {
    /// Step a keyed spring toward `goal` at 240 Hz; initializes to `initial` if newly seen or idle >350 ms.
    pub(crate) fn step(&mut self, ui: &mut Ui, key: u64, goal: f32, freq: f32, damping: f32, initial: f32) -> f32 {
        let now = Instant::now();
        if crate::motion::reduced() {
            self.entries.insert(key, (Spring::new(goal), now));
            return goal;
        }
        if self.entries.len() > 256 {
            self.entries.retain(|_, (_, at)| now.duration_since(*at).as_secs_f32() < 3.0);
        }
        let (sp, last) = self.entries.entry(key).or_insert_with(|| (Spring::new(initial), now));
        let elapsed = now.duration_since(*last).as_secs_f32();
        *last = now;
        // After an idle pause (0 FPS when settled), keep the spring's current value intact and take one clean step.
        let dt = if elapsed > 0.25 { 1.0 / 60.0 } else { elapsed.clamp(1.0 / 240.0, 0.042) };
        let steps = (dt * 240.0).ceil().max(1.0) as u32;
        let h = dt / steps as f32;
        for _ in 0..steps {
            sp.step(goal, freq, damping, h);
        }
        // Position springs (values >> 1) settle within 0.25 px; 0..1 springs settle within 0.002.
        let tol = if goal.abs() > 2.0 || sp.value.abs() > 2.0 { 0.25 } else { 0.002 };
        let vtol = if tol > 0.1 { 2.0 } else { 0.02 };
        if sp.speed.abs() < vtol && (goal - sp.value).abs() < tol {
            sp.value = goal;
            sp.speed = 0.0;
        } else {
            ui.moving = true;
        }
        sp.value
    }

    /// Crisp 0..1 spring reveal for collapsible panels, accordion drawers, and pop-in pickers.
    pub(crate) fn reveal(&mut self, ui: &mut Ui, key: u64, open: bool) -> f32 {
        let goal = if open { 1.0 } else { 0.0 };
        self.step(ui, key, goal, 28.0, 0.88, 0.0).clamp(0.0, 1.0)
    }

    /// Immediately set a keyed spring to `value` with zero velocity.
    pub(crate) fn snap(&mut self, key: u64, value: f32) {
        self.entries.insert(key, (Spring::new(value), Instant::now()));
    }

    /// Read the current value of a keyed spring without advancing it.
    pub(crate) fn value(&self, key: u64, default: f32) -> f32 {
        self.entries.get(&key).map_or(default, |(sp, _)| sp.value)
    }

    /// Drop all tracked springs (e.g. when switching to another list).
    pub(crate) fn clear(&mut self) {
        self.entries.clear();
    }
}

/// Clipped, alpha-faded, gentle-slide reveal container driven by a `0..1` spring `progress`.
/// Disables pointer input while nearly collapsed (`progress <= 0.40`) so closing drawers never hijack clicks.
pub(crate) fn glass_reveal<T>(
    ui: &mut Ui,
    r: [f32; 4],
    progress: f32,
    f: impl FnOnce(&mut Ui, f32) -> T,
) -> Option<T> {
    if progress <= 0.005 || r[3] <= 0.5 {
        return None;
    }
    let fade = smoothstep(0.06, 0.84, progress);
    let slide_y = -(1.0 - progress.min(1.0)) * 5.0;
    let prev_alpha = ui.alpha;
    let prev_enabled = ui.enabled;
    ui.alpha *= fade;
    ui.enabled = prev_enabled && progress > 0.40;
    let out = ui.clipped(r, |ui| f(ui, r[1] + slide_y));
    ui.alpha = prev_alpha;
    ui.enabled = prev_enabled;
    Some(out)
}

/// Directional Fresnel Liquid Glass surface (matching `liquid_switch` and iOS 26 / macOS Tahoe):
/// soft ambient shadow, translucent 3-stop body gradient, overhead specular sheen, and 3-stop directional `border_ramp`.
fn paint_glass_body(ui: &mut Ui, r: [f32; 4], rad: f32, shadow_y: f32, shadow_blur: f32, density: f32) {
    let on_dark = ui.t().text[0] > 0.5;
    let shadow_a = if on_dark { 0.46 * density } else { 0.14 * density };
    if shadow_blur > 0.5 {
        ui.quad(Quad::new(r[0] + 1.0, r[1] + shadow_y, (r[2] - 2.0).max(0.0), r[3], [0.0, 0.0, 0.0, shadow_a]).radius(rad).soft(shadow_blur));
    }
    let body = if on_dark {
        [
            [0.24, 0.27, 0.34, 0.72 * density],
            [0.14, 0.16, 0.21, 0.86 * density],
            [0.18, 0.20, 0.27, 0.82 * density],
        ]
    } else {
        [
            [1.0, 1.0, 1.0, 0.90 * density],
            [0.95, 0.965, 0.99, 0.84 * density],
            [0.91, 0.935, 0.98, 0.88 * density],
        ]
    };
    let rim = if on_dark {
        [[1.0, 1.0, 1.0, 0.34], [0.86, 0.92, 1.0, 0.09], [0.92, 0.95, 1.0, 0.18]]
    } else {
        [[1.0, 1.0, 1.0, 0.98], [1.0, 1.0, 1.0, 0.58], [0.72, 0.78, 0.88, 0.42]]
    };
    ui.quad(
        Quad::new(r[0], r[1], r[2], r[3], [0.0; 4])
            .radius(rad)
            .ramp(0.0, [0.0, 0.45, 1.0], body)
            .border_ramp(1.0, rim),
    );
    // Overhead specular caustic sheen along the top curve of the glass.
    let sheen_a = if on_dark { 0.13 * density } else { 0.55 * density };
    let sheen_h = (r[3] * 0.36).clamp(10.0, 36.0);
    ui.quad(
        Quad::new(r[0] + 1.0, r[1] + 1.0, (r[2] - 2.0).max(0.0), sheen_h, [1.0; 4])
            .radius((rad - 1.0).max(2.0))
            .ramp(0.0, [0.0, 0.35, 1.0], [[1.0, 1.0, 1.0, sheen_a], [1.0, 1.0, 1.0, sheen_a * 0.22], [1.0, 1.0, 1.0, 0.0]]),
    );
}

/// Cohesive floating Liquid Glass toolbar capsule (iOS 26 / macOS Tahoe action pill bar).
pub(crate) fn glass_capsule_bar(ui: &mut Ui, r: [f32; 4]) {
    let on_dark = ui.t().text[0] > 0.5;
    let rad = r[3] * 0.5;
    let body = if on_dark {
        [[1.0, 1.0, 1.0, 0.11], [1.0, 1.0, 1.0, 0.055], [1.0, 1.0, 1.0, 0.08]]
    } else {
        [[1.0, 1.0, 1.0, 0.82], [1.0, 1.0, 1.0, 0.62], [0.92, 0.94, 0.98, 0.70]]
    };
    let rim = if on_dark {
        [[1.0, 1.0, 1.0, 0.28], [1.0, 1.0, 1.0, 0.07], [1.0, 1.0, 1.0, 0.14]]
    } else {
        [[1.0, 1.0, 1.0, 0.96], [1.0, 1.0, 1.0, 0.50], [0.72, 0.78, 0.88, 0.35]]
    };
    ui.quad(
        Quad::new(r[0], r[1], r[2], r[3], [0.0; 4])
            .radius(rad)
            .ramp(0.0, [0.0, 0.5, 1.0], body)
            .border_ramp(0.9, rim),
    );
}

/// Bottom-anchored Liquid Glass sheet that smoothly glides UPWARD over `bounds` without moving the
/// outer popover or its bottom anchor buttons. Returns `true` if the user clicked the dimmed backdrop to dismiss.
pub(crate) fn glass_sheet<T>(
    ui: &mut Ui,
    bounds: [f32; 4],
    sheet_r: [f32; 4],
    progress: f32,
    f: impl FnOnce(&mut Ui, [f32; 4]) -> T,
) -> (bool, Option<T>) {
    if progress <= 0.005 {
        return (false, None);
    }
    let fade = smoothstep(0.04, 0.80, progress);
    let on_dark = ui.t().text[0] > 0.5;
    let dim_a = (if on_dark { 0.36 } else { 0.14 }) * fade;
    ui.quad(Quad::new(bounds[0], bounds[1], bounds[2], bounds[3], [0.0, 0.0, 0.0, dim_a]).radius(14.0));

    let slide_y = (1.0 - progress.min(1.0)) * (sheet_r[3] * 0.32).min(48.0);
    let r = [sheet_r[0], sheet_r[1] + slide_y, sheet_r[2], sheet_r[3]];
    let dismissed = ui.enabled && progress > 0.45 && ui.clicked(bounds) && !ui.clicked(r);

    let prev_alpha = ui.alpha;
    let prev_enabled = ui.enabled;
    ui.alpha *= fade;
    ui.enabled = prev_enabled && progress > 0.40;
    let out = ui.clipped(bounds, |ui| {
        paint_glass_body(ui, r, 16.0, -3.0, 14.0, 1.0);
        f(ui, r)
    });
    ui.alpha = prev_alpha;
    ui.enabled = prev_enabled;
    (dismissed, Some(out))
}

/// Recessed Liquid Glass groove / input capsule: carved-in optical shadow at the top edge and luminous
/// light-catching lip at the bottom edge (no harsh Tailwind neon focus box!).
pub(crate) fn glass_well(ui: &mut Ui, r: [f32; 4], radius: f32, focused: bool) {
    let on_dark = ui.t().text[0] > 0.5;
    let body = if on_dark {
        if focused {
            [[0.0, 0.0, 0.0, 0.34], [0.05, 0.07, 0.11, 0.28], [1.0, 1.0, 1.0, 0.06]]
        } else {
            [[0.0, 0.0, 0.0, 0.28], [0.0, 0.0, 0.0, 0.20], [1.0, 1.0, 1.0, 0.04]]
        }
    } else if focused {
        [[0.92, 0.94, 0.98, 0.76], [1.0, 1.0, 1.0, 0.90], [1.0, 1.0, 1.0, 0.97]]
    } else {
        [[0.85, 0.89, 0.95, 0.40], [0.95, 0.97, 1.0, 0.64], [1.0, 1.0, 1.0, 0.86]]
    };
    // Inverted Fresnel rim for a recessed groove: soft shadow on top, luminous catch-lip on bottom.
    let rim = if on_dark {
        if focused {
            [[1.0, 1.0, 1.0, 0.28], [1.0, 1.0, 1.0, 0.11], [1.0, 1.0, 1.0, 0.24]]
        } else {
            [[0.0, 0.0, 0.0, 0.28], [1.0, 1.0, 1.0, 0.06], [1.0, 1.0, 1.0, 0.18]]
        }
    } else if focused {
        [[0.70, 0.78, 0.92, 0.52], [1.0, 1.0, 1.0, 0.70], [1.0, 1.0, 1.0, 0.98]]
    } else {
        [[0.68, 0.75, 0.86, 0.34], [0.90, 0.93, 0.98, 0.45], [1.0, 1.0, 1.0, 0.94]]
    };
    ui.quad(
        Quad::new(r[0], r[1], r[2], r[3], [0.0; 4])
            .radius(radius)
            .ramp(0.0, [0.0, 0.55, 1.0], body)
            .border_ramp(if focused { 1.0 } else { 0.85 }, rim),
    );
}

/// Soft recessed Liquid Glass drop-slot well shown behind a dragged row's landing position.
pub(crate) fn glass_drop_slot(ui: &mut Ui, r: [f32; 4], radius: f32) {
    let accent = ui.t().accent;
    let on_dark = ui.t().text[0] > 0.5;
    let fill = with_alpha(accent, if on_dark { 0.10 } else { 0.09 });
    let rim = [
        with_alpha(accent, if on_dark { 0.35 } else { 0.45 }),
        with_alpha(accent, if on_dark { 0.18 } else { 0.22 }),
        with_alpha(accent, if on_dark { 0.45 } else { 0.55 }),
    ];
    ui.quad(
        Quad::new(r[0] + 2.0, r[1] + 1.0, (r[2] - 4.0).max(0.0), (r[3] - 2.0).max(0.0), fill)
            .radius(radius)
            .border_ramp(1.0, rim),
    );
}

/// Liquid Glass list row card: directional frosted glass highlight when hovered/expanded, and smoothly
/// lifts into an elevated cut-glass card with overhead sheen & soft shadow as `lift` (`0..1`) rises.
pub(crate) fn glass_row(ui: &mut Ui, r: [f32; 4], radius: f32, hot: bool, lift: f32) {
    let on_dark = ui.t().text[0] > 0.5;
    let lift = lift.clamp(0.0, 1.0);
    if lift > 0.01 {
        paint_glass_body(ui, r, radius, 5.0 * lift, (12.0 * lift).max(2.0), lift);
        return;
    }
    if hot {
        let body = if on_dark {
            [[1.0, 1.0, 1.0, 0.095], [1.0, 1.0, 1.0, 0.048], [1.0, 1.0, 1.0, 0.068]]
        } else {
            [[1.0, 1.0, 1.0, 0.78], [1.0, 1.0, 1.0, 0.56], [0.94, 0.96, 1.0, 0.64]]
        };
        let rim = if on_dark {
            [[1.0, 1.0, 1.0, 0.24], [1.0, 1.0, 1.0, 0.06], [1.0, 1.0, 1.0, 0.13]]
        } else {
            [[1.0, 1.0, 1.0, 0.96], [1.0, 1.0, 1.0, 0.50], [0.74, 0.80, 0.90, 0.34]]
        };
        ui.quad(
            Quad::new(r[0], r[1], r[2], r[3], [0.0; 4])
                .radius(radius)
                .ramp(0.0, [0.0, 0.5, 1.0], body)
                .border_ramp(0.85, rim),
        );
    }
}

/// Floating Liquid Glass Undo capsule with shrinking progress strip. Returns true if the Undo button was clicked.
pub(crate) fn glass_undo_bar(
    ui: &mut Ui,
    bank: &mut GlassBank,
    key: u64,
    r: [f32; 4],
    message: &str,
    action_label: &str,
    remaining_frac: f32,
) -> bool {
    let rad = 14.0;
    paint_glass_body(ui, r, rad, 4.0, 10.0, 0.96);

    let accent = ui.t().accent;
    let bw = (ui.measure(action_label, 11.5, 600) + 20.0).min(r[2] * 0.45);
    let bh = 24.0;
    let bx = ui.at(r, r[2] - 8.0 - bw, bw);
    let by = r[1] + (r[3] - 4.0 - bh) * 0.5;
    let clicked = bank.pill(ui, key, [bx, by, bw, bh], None, action_label, 11.5, ink_on(accent), Some(accent), true);

    let tw = (r[2] - bw - 24.0).max(0.0);
    let tx = ui.at(r, 12.0, tw);
    ui.label(message, 12.0, 500, tx, tw, by + bh * 0.5, Align::Start, ui.t().text);

    // Shrinking progress hairline along the bottom of the capsule.
    let pr = [r[0] + 12.0, r[1] + r[3] - 4.5, (r[2] - 24.0).max(0.0), 2.0];
    ui.progress(pr, remaining_frac.clamp(0.0, 1.0), accent);
    clicked
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn button_lens_press_compresses_rebounds_and_settles() {
        let mut b = ButtonLens::default();
        assert!(b.step_frame(0.016, true, false, Some([0.2, -0.15]), [0.0, 0.0], false));
        assert_eq!(b.touch, [0.2, -0.15]);
        assert!(b.flash > 0.70, "impact should ignite touch-point illumination");

        let mut min_press = 0.0f32;
        let mut max_rebound = 0.0f32;
        let mut moving = true;
        for _ in 0..120 {
            moving = b.step_frame(0.016, false, false, None, [0.0, 0.0], false);
            min_press = min_press.min(b.press.value);
            max_rebound = max_rebound.max(b.press.value);
            if !moving {
                break;
            }
        }
        assert!(min_press < -0.50, "press should compress inward, got {min_press}");
        assert!(max_rebound > 0.18, "release should rebound elastically, got {max_rebound}");
        assert!(!moving && b.presence_val() < 0.01 && b.flash == 0.0);
    }

    #[test]
    fn button_lens_reduced_motion_snaps_without_oscillation() {
        let mut b = ButtonLens::default();
        assert!(!b.step_frame(0.016, true, true, Some([0.3, 0.2]), [1.5, -1.0], true));
        assert_eq!(b.presence_val(), 1.0);
        assert_eq!(b.tug(), [0.0, 0.0]);
    }

    #[test]
    fn smoothstep_is_monotonic_and_clamped() {
        assert_eq!(smoothstep(0.1, 0.9, 0.0), 0.0);
        assert_eq!(smoothstep(0.1, 0.9, 1.0), 1.0);
        assert!((smoothstep(0.0, 1.0, 0.5) - 0.5).abs() < 1e-5);
        assert!(smoothstep(0.0, 1.0, 0.75) > smoothstep(0.0, 1.0, 0.25));
    }
}
