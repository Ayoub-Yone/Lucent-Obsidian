//! Shared springs and light response for interactive glass controls.
use std::time::Instant;

use lucent_render::LensParams;
use super::ui::{Ui, inside};
use crate::dock::Button;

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

/// A bounded displacement from the press point, in CSS pixels.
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

/// Response of one control, independent of the hit area or glyph.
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
        !s1 || !s2 || !s3 || !s4 || self.hold_pulse > 0.0 || self.flash > (if depressed { 0.76 } else { 0.0 }) || self.ripple_t < 1.0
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

/// Keep the simulation independent of the refresh rate. Do not integrate a long idle gap.
#[derive(Default)]
pub(crate) struct Clock(Option<Instant>);

impl Clock {
    pub(crate) fn tick(&mut self) -> f32 {
        let now = Instant::now();
        self.0.replace(now).map_or(0.0, |t| (now - t).as_secs_f32().min(0.042))
    }
}

impl Spring {
    pub(crate) fn follow(&mut self, goal: f32, dt: f32, freq: f32, damping: f32, reduced: bool) -> bool {
        if reduced {
            *self = Self::new(goal);
            return false;
        }
        let steps = (dt * 240.0).ceil().max(1.0) as u32;
        for _ in 0..steps {
            self.step(goal, freq, damping, dt / steps as f32);
        }
        !self.settle(goal)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_click_rebounds_and_a_long_hold_eventually_sleeps() {
        for fps in [30, 60, 144, 240] {
            let dt = 1.0 / fps as f32;
            let mut lens = ButtonLens::default();
            let step = |lens: &mut ButtonLens, down, start: bool| {
                lens.step_frame(dt, down, down, start.then_some([0.3, -0.5]), [0.0; 2], false)
            };
            assert!(step(&mut lens, false, true));
            assert!(lens.press.value < 0.0);
            let mut bounced = false;
            for _ in 0..fps * 2 {
                step(&mut lens, false, false);
                bounced |= lens.press.value > 0.01;
            }
            assert!(bounced);
            assert!(!step(&mut lens, false, false));
            assert_eq!(lens.presence_val(), 0.0);
            step(&mut lens, true, true);
            for _ in 0..fps * 2 { step(&mut lens, true, false); }
            assert!(!step(&mut lens, true, false));
        }
    }

    #[test]
    fn reduced_motion_drops_velocity_flash_and_tug_on_release() {
        let mut lens = ButtonLens::default();
        lens.step_frame(0.042, true, true, Some([0.5, 0.0]), [1.0, 1.0], false);
        assert!(!lens.step_frame(0.02, false, false, None, [0.0; 2], true));
        assert_eq!((lens.press.speed, lens.presence_val(), lens.flash, lens.tug()), (0.0, 0.0, 0.0, [0.0; 2]));
        let mut glide = Spring::new(1.0);
        assert!(!glide.follow(-3.0, 0.042, 42.0, 0.79, true));
        assert_eq!((glide.value, glide.speed), (-3.0, 0.0));
    }
}
