//! The glass droplet's motion, ported from the glass part of `attachMagnifier` in src/lib/magnify.ts:
//! an envelope eased in / out, the cursor X through a critically damped spring (its velocity leans the
//! droplet), Y across the pill. `step` says whether anything is still moving; once it is not, the app
//! stops redrawing (0 GPU while the cursor rests or is away).

use lucent_render::Hover;

/// Envelope / radius / Y easing rate, 1/s (settles in ~0.22 s, no overshoot).
const SPRING: f32 = 18.0;
/// Angular frequency of the cursor spring, rad/s (~45 px lag at a fast 1000 px/s swipe).
const GLASS_OMEGA: f32 = 45.0;

/// One exact step of a critically damped spring toward `target` (no overshoot at any dt).
pub fn spring_step(x: f32, v: f32, target: f32, omega: f32, dt: f32) -> (f32, f32) {
    let d = x - target;
    let e = (-omega * dt).exp();
    let c = (v + omega * d) * dt;
    (target + (d + c) * e, (v - c * omega) * e)
}

#[derive(Default)]
pub struct Droplet {
    glass: f32,
    x: f32,
    vel: f32,
    y: f32,
    radius: f32,
}

impl Droplet {
    pub fn new(pill_h: f32) -> Droplet {
        Droplet { y: 1.0, radius: pill_h * 0.6, ..Default::default() }
    }

    /// Advance by `dt` seconds. `cursor`: CSS px from the pill's top-left corner; `inside`: over the pill;
    /// `strip_radius`: the magnifier's droplet radius while the cursor is over the icon strip (else the
    /// whole-capsule radius). Docked at the bottom, the droplet swells upward (`lift_dir` −1). Returns true while
    /// still moving.
    pub fn step(&mut self, dt: f32, cursor: (f32, f32), inside: bool, pill_h: f32, strip_radius: Option<f32>) -> bool {
        let dt = dt.clamp(0.0, 0.05);
        let k = 1.0 - (-dt * SPRING).exp();
        let target = if inside { 1.0 } else { 0.0 };
        let radius_target = strip_radius.unwrap_or(pill_h * 0.6);
        let lift_dir = -1.0;
        let half = (pill_h / 2.0).max(1.0);
        let gy = (((cursor.1 - half) / half) * lift_dir).clamp(-1.0, 1.0);
        // Entering from rest: start under the cursor instead of sweeping in from afar. (magnify.ts tests this after
        // the envelope grew, so at 60 Hz it never fired; checked before, as its comment intends.)
        let from_rest = self.glass < 0.02 && target > 0.0;
        self.glass += (target - self.glass) * k;
        if self.glass < 0.003 && target == 0.0 {
            self.glass = 0.0;
            self.x = cursor.0;
            self.vel = 0.0;
            self.y = gy;
            self.radius = radius_target;
            return false;
        }
        self.radius += (radius_target - self.radius) * k;
        let mut moving = (target - self.glass).abs() > 0.003 || (radius_target - self.radius).abs() > 0.05;
        if from_rest {
            (self.x, self.vel, self.y) = (cursor.0, 0.0, gy);
        } else {
            (self.x, self.vel) = spring_step(self.x, self.vel, cursor.0, GLASS_OMEGA, dt);
            self.y += (gy - self.y) * k;
        }
        moving |= self.vel.abs() > 2.0 || (inside && (cursor.0 - self.x).abs() > 0.25);
        moving |= (gy - self.y).abs() > 0.003;
        moving
    }

    pub fn hover(&self) -> Hover {
        if self.glass < 0.003 {
            return Hover::default();
        }
        Hover { active: self.glass, x: self.x, vel: self.vel, y: self.y, radius: self.radius, ..Hover::default() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_spring_never_overshoots_and_settles() {
        let (mut x, mut v) = (0.0f32, 0.0f32);
        for _ in 0..120 {
            (x, v) = spring_step(x, v, 100.0, GLASS_OMEGA, 1.0 / 60.0);
            assert!(x <= 100.0 + 1e-3);
        }
        assert!((x - 100.0).abs() < 0.01 && v.abs() < 0.1);
    }

    #[test]
    fn the_droplet_rises_under_the_cursor_then_sleeps_once_it_left() {
        let mut d = Droplet::new(48.0);
        assert!(d.step(1.0 / 60.0, (300.0, 24.0), true, 48.0, None));
        assert_eq!(d.hover().x, 300.0, "enters under the cursor");
        let mut frames = 0;
        while d.step(1.0 / 60.0, (300.0, 24.0), true, 48.0, None) {
            frames += 1;
            assert!(frames < 120, "settles while the cursor rests");
        }
        assert!(d.hover().active > 0.99 && d.hover().y.abs() < 0.01);
        // Leaves: the envelope decays, then nothing moves any more and the hover is fully off.
        let mut frames = 0;
        while d.step(1.0 / 60.0, (300.0, 80.0), false, 48.0, None) {
            frames += 1;
            assert!(frames < 120, "settles after leaving");
        }
        assert_eq!(d.hover().active, 0.0);
    }
}
