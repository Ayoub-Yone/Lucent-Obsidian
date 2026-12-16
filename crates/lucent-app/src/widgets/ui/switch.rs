//! A single switch thumb. The CPU handles capture, snapping and spring motion.
//! The renderer draws the track and its refraction together in one instance.

use crate::ui::theme::ink_on;
use super::{Button, Input, Kind, Quad, Ui, inside, rgba};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::Instant;

pub const SWITCH_W: f32 = 63.0;
pub const SWITCH_H: f32 = 28.0;
const TRAVEL: f32 = 22.0;

#[derive(Clone, Copy, Hash)]
enum Style {
    Widget,
    Start,
    Settings,
}

impl Style {
    fn size(self) -> (f32, f32) {
        match self {
            Self::Widget => (34.0, 16.0),
            Self::Start => (36.0, 16.0),
            Self::Settings => (SWITCH_W, SWITCH_H),
        }
    }

    // Widget scope and logical control stay fixed through scrolling and filtering.
    fn key(self, scope: u64, id: impl Hash) -> u64 {
        let mut h = DefaultHasher::new();
        (scope, self, id).hash(&mut h);
        h.finish() | (1 << 63)
    }
}

#[derive(Debug, Default)]
struct Spring {
    value: f32,
    speed: f32,
}

impl Spring {
    fn step(&mut self, goal: f32, frequency: f32, damping: f32, dt: f32) {
        let acceleration = frequency * frequency * (goal - self.value) - 2.0 * damping * frequency * self.speed;
        self.speed += acceleration * dt;
        self.value += self.speed * dt;
    }

    fn settle(&mut self, goal: f32) -> bool {
        if self.speed.abs() < 0.018 && (goal - self.value).abs() < 0.0008 {
            self.value = goal;
            self.speed = 0.0;
            true
        } else {
            false
        }
    }
}

#[derive(Debug)]
pub(super) struct Motion {
    position: Spring,
    lift: Spring,
    hover: f32,
    pulse: f32,
    last: Instant,
}

impl Motion {
    fn new(on: bool, now: Instant) -> Self {
        Self {
            position: Spring { value: on as u8 as f32, speed: 0.0 },
            lift: Spring::default(),
            hover: 0.0,
            pulse: 0.0,
            last: now,
        }
    }

    fn advance(&mut self, now: Instant, goal: f32, held: bool, hot: bool, reduced: bool) -> bool {
        let dt = now.duration_since(self.last).as_secs_f32().min(0.042);
        self.last = now;
        if reduced {
            self.position = Spring { value: goal, speed: 0.0 };
            self.lift = Spring { value: held as u8 as f32, speed: 0.0 };
            self.pulse = 0.0;
            self.hover = 0.0;
            return false;
        }
        let hover = hot as u8 as f32;
        // Bound each integration step even on a slow frame or after a long pause.
        let steps = (dt * 240.0).ceil().max(1.0) as u32;
        let h = dt / steps as f32;
        for _ in 0..steps {
            self.pulse = (self.pulse - h).max(0.0);
            let up = held || self.pulse > 0.0;
            let (freq, damping) = if held { (61.0, 0.94) } else { (31.0, 0.77) };
            self.position.step(goal, freq, damping, h);
            self.lift.step(up as u8 as f32, if up { 42.0 } else { 32.0 }, 0.79, h);
        }
        self.hover += (hover - self.hover) * (1.0 - (-26.0 * dt).exp());
        if (self.hover - hover).abs() < 0.003 {
            self.hover = hover;
        }
        let still = self.position.settle(goal);
        let landed = self.lift.settle((held || self.pulse > 0.0) as u8 as f32);
        !still || !landed || self.pulse > 0.0 || self.hover != hover
    }
}

#[derive(Debug)]
pub(super) struct Drag {
    key: u64,
    start: f32,
    anchor: f32,
    moved: bool,
}

impl Drag {
    fn new(key: u64, x: f32, left: f32, scale: f32, on: bool, rtl: bool) -> Self {
        let unit = (x - left) / scale;
        let local = if rtl { SWITCH_W - unit } else { unit };
        let end = on as u8 as f32;
        let from_thumb = (local - (20.5 + TRAVEL * end)).abs() <= 18.5;
        let anchor = if from_thumb { end } else { ((local - 20.5) / TRAVEL).clamp(0.0, 1.0) };
        Self { key, start: x, anchor, moved: false }
    }

    fn position(&mut self, x: f32, scale: f32, rtl: bool) -> Option<f32> {
        let dx = x - self.start;
        self.moved |= dx.abs() >= 3.0;
        if !self.moved {
            return None;
        }
        let raw = self.anchor + (if rtl { -dx } else { dx }) / (TRAVEL * scale);
        let edge = raw.clamp(0.0, 1.0);
        Some(edge + 0.083 * ((raw - edge) * 1.6).tanh())
    }
}

impl Input {
    // Capture on press, preview while held, commit only on release. Consume a
    // cancelled drag too, so the surrounding Start tile can't turn it into a tap.
    fn switch_pointer(&mut self, key: u64, hit: [f32; 4], on: bool, rtl: bool, clip: Option<[f32; 4]>) -> (Option<f32>, bool) {
        let visible = |p| clip.is_none_or(|r| inside(r, p));
        let scale = (hit[2] - 8.0) / SWITCH_W;
        if let Some((x, y, Button::Left)) = self.press {
            if visible((x, y)) && inside(hit, (x, y)) && self.active.is_none() {
                // Claim the press now, even if filtering removes this switch before release.
                self.press_at = None;
                self.active = Some(key);
                self.switch_drag = Some(Drag::new(key, x, hit[0] + 4.0, scale, on, rtl));
            }
        }
        let Some(drag) = self.switch_drag.as_mut().filter(|d| d.key == key && self.active == Some(key)) else {
            return (None, false);
        };
        if let Some((x, y, Button::Left)) = self.release {
            let pos = drag.position(x, scale, rtl);
            self.switch_drag = None;
            self.press_at = None;
            // Allow a little overshoot past the end, but never commit over the next row or a distant tile.
            let in_row = inside([hit[0] - 8.0, hit[1], hit[2] + 16.0, hit[3]], (x, y));
            let changed = visible((x, y)) && match pos {
                None => inside(hit, (x, y)),
                Some(v) => in_row && if on { v < 0.5 } else { v > 0.5 },
            };
            return (None, changed);
        }
        (drag.position(self.cursor.0, scale, rtl), false)
    }
}

impl Ui<'_> {
    pub fn toggle(&mut self, id: &str, x: f32, cy: f32, on: bool) -> bool {
        self.lens_switch(Style::Widget, id, x, cy, on)
    }

    pub fn glass_toggle(&mut self, id: &str, x: f32, cy: f32, on: bool) -> bool {
        self.lens_switch(Style::Start, id, x, cy, on)
    }

    pub fn toggle_large(&mut self, id: impl Hash, x: f32, cy: f32, on: bool) -> bool {
        self.lens_switch(Style::Settings, id, x, cy, on)
    }

    fn lens_switch(&mut self, style: Style, id: impl Hash, x: f32, cy: f32, on: bool) -> bool {
        let key = style.key(self.id_base, id);
        let (width, height) = style.size();
        let hit_h = (height + 10.0).max(30.0);
        let hit = [x - 4.0, cy - hit_h * 0.5, width + 8.0, hit_h];
        let rtl = self.rtl();
        let clip = self.p.clip_rect();
        let hot = self.hovered(hit) && clip.is_none_or(|r| inside(r, self.input.cursor));
        let focused = self.enabled && {
            self.a11y_kind.set(Kind::Switch(on));
            self.kb_stop(hit)
        };
        let input = &mut self.input;
        let (drag, click) = if self.enabled {
            input.switch_pointer(key, hit, on, rtl, clip)
        } else {
            // A panel can lose input mid-drag. Do not commit the stale press
            // if it becomes interactive again before the button is released.
            if input.active == Some(key) {
                input.active = None;
                input.switch_drag = None;
                input.press_at = None;
            }
            (None, false)
        };
        let held = self.enabled && input.active == Some(key) && input.down;
        let arrow = input.kb_step != 0.0 && ((input.kb_step > 0.0) != rtl) != on;
        let keyboard = focused && (input.kb_activate || arrow);
        let changed = click || keyboard;
        let goal = drag.unwrap_or((on != changed) as u8 as f32);
        let now = Instant::now();
        if input.switches.len() > 256 {
            input.switches.retain(|_, state| now.duration_since(state.last).as_millis() < 500);
        }
        let m = input.switches.entry(key).or_insert_with(|| Motion::new(on, now));
        if !self.enabled {
            m.pulse = 0.0;
        } else if (matches!(input.press, Some((_, _, Button::Left))) && input.active == Some(key)) || keyboard {
            m.pulse = 0.105;
        }
        self.moving |= m.advance(now, goal, held, hot, crate::motion::reduced());
        let pos = m.position.value;
        let lift = m.lift.value.clamp(0.0, 1.055);
        let hover = m.hover;
        let stretch = (m.position.speed.abs() / 7.0).min(1.0);
        let off = match style {
            _ if self.t().text[0] <= 0.5 => rgba(138, 138, 144, 1.0),
            Style::Start => self.t().track,
            _ => rgba(81, 81, 84, 1.0),
        };
        let accent = self.t().accent;
        let f = ((pos - 0.18) / 0.64).clamp(0.0, 1.0);
        let blend = f * f * (3.0 - 2.0 * f);
        let track = std::array::from_fn(|i| off[i] + blend * (accent[i] - off[i]));
        // Preserve the accent itself, including white. Fade the thumb to the theme's contrasting ink.
        let thumb = ink_on(accent).map(|v| 1.0 + blend * (v - 1.0));
        let rect = Quad::new(x, cy - height * 0.5, width, height, track);
        self.quad(rect.liquid_switch(thumb, if rtl { 1.0 - pos } else { pos }, lift, hover, stretch));
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    const HIT: [f32; 4] = [0.0, 0.0, 71.0, 38.0];

    fn draw(input: &mut Input, f: impl FnOnce(&mut Ui)) -> Vec<Quad> {
        draw_direction(input, false, "#007aff", f)
    }

    fn draw_direction(input: &mut Input, rtl: bool, accent: &str, f: impl FnOnce(&mut Ui)) -> Vec<Quad> {
        use crate::ui::{paint::Painter, theme};
        use crate::widgets::Cx;
        struct NoText;
        impl crate::dock::Measure for NoText {
            fn measure(&mut self, _: &str, _: lucent_render::TextStyle) -> [f32; 2] {
                unreachable!()
            }
            fn has_icons(&self) -> bool {
                false
            }
        }
        let cx = Cx {
            data: &Default::default(), settings: &Default::default(), theme: &theme::theme("liquid-glass", accent),
            size: &theme::size("medium"), lang: lucent_core::i18n::Lang::En, rtl, now: chrono::Local::now(),
            instance: "test", card_radius: 10.0, icons: &Default::default(), pictures: &Default::default(),
        };
        let mut p = Painter::new(1.0, (200.0, 160.0));
        f(&mut Ui::new(&mut p, &mut NoText, input, &mut Vec::new(), &cx, 1.0));
        p.quads
    }

    #[test]
    fn filtering_modules_does_not_transfer_position_to_the_next_result() {
        let mut i = Input::default();
        for (id, on) in [("games", true), ("clock", false), ("games", true)] {
            let q = draw(&mut i, |ui| {
                ui.toggle_large(("module", id), 4.0, 19.0, on);
            });
            assert_eq!(q[0].uv[0], on as u8 as f32);
        }
        assert_eq!(i.switches.len(), 2);
    }

    #[test]
    fn compact_switches_keep_capture_across_scroll_and_cancel_when_disabled() {
        let mut i = Input::default();
        i.pointer_down(Button::Left, (15.0, 19.0));
        let q = draw(&mut i, |ui| {
            ui.toggle("game", 4.0, 19.0, false);
            ui.glass_toggle("clear", 4.0, 60.0, false);
        });
        assert_eq!(q[0].rect[2..], [34.0, 16.0]);
        assert_eq!(q[1].rect[2..], [36.0, 16.0]);
        assert!(q[1].fill[0][3] < 1.0);
        let key = i.active.unwrap();
        i.end_frame();
        i.switches.get_mut(&key).unwrap().pulse = 0.0;
        i.pointer_down(Button::Right, (15.0, 27.0));
        draw(&mut i, |ui| { ui.toggle("game", 4.0, 27.0, false); });
        assert_eq!(i.switches.len(), 2);
        assert_eq!(i.switches[&key].pulse, 0.0);
        i.end_frame();
        draw(&mut i, |ui| {
            ui.enabled = false;
            assert!(!ui.toggle("game", 4.0, 27.0, false));
        });
        assert!(i.active.is_none() && i.switch_drag.is_none());
        i.pointer_up(Button::Left, (15.0, 27.0));
        draw(&mut i, |ui| { assert!(!ui.toggle("game", 4.0, 27.0, false)); });
    }

    #[test]
    fn switch_click_commits_once_even_when_both_events_arrive_in_one_frame() {
        let mut i = Input::default();
        i.pointer_down(Button::Left, (23.0, 15.0));
        i.pointer_up(Button::Left, (24.0, 16.0));
        assert_eq!(i.switch_pointer(5, HIT, false, false, None), (None, true));
        assert!(i.press_at.is_none());
        assert_eq!(i.switch_pointer(5, HIT, false, false, None), (None, false));
        i.end_frame();
        assert_eq!(i.active, None);
    }

    #[test]
    fn switch_drag_previews_and_snaps_in_both_directions() {
        for rtl in [false, true] {
            for on in [false, true] {
                let mut i = Input::default();
                let (from, to) = if on != rtl { (46.5, 24.5) } else { (24.5, 46.5) };
                i.pointer_down(Button::Left, (from, 19.0));
                assert_eq!(i.switch_pointer(5, HIT, on, rtl, None), (None, false));
                i.end_frame();
                i.cursor = (35.5, 19.0);
                assert_eq!(i.switch_pointer(5, HIT, on, rtl, None), (Some(0.5), false));
                i.pointer_up(Button::Left, (to, 19.0));
                assert_eq!(i.switch_pointer(5, HIT, on, rtl, None), (None, true));
            }
        }
    }

    #[test]
    fn switch_drag_back_or_out_of_row_cancels() {
        for end in [(24.5, 19.0), (35.5, 19.0), (46.5, 75.0), (1000.0, 19.0), (-100.0, 19.0)] {
            let mut i = Input::default();
            i.pointer_down(Button::Left, (24.5, 19.0));
            i.switch_pointer(5, HIT, false, false, None);
            i.end_frame();
            i.cursor = (46.5, 19.0);
            assert_eq!(i.switch_pointer(5, HIT, false, false, None), (Some(1.0), false));
            i.pointer_up(Button::Left, end);
            assert_eq!(i.switch_pointer(5, HIT, false, false, None), (None, false));
            assert!(i.press_at.is_none());
        }
    }

    #[test]
    fn cancelled_drags_never_click_the_parent_tile_or_a_filtered_replacement() {
        let tile = [0.0, 0.0, 150.0, 40.0];
        for id in ["wifi", "bluetooth"] {
            let mut i = Input::default();
            i.pointer_down(Button::Left, (15.0, 19.0));
            draw(&mut i, |ui| { assert!(!ui.glass_toggle("wifi", 4.0, 19.0, false)); });
            i.end_frame();
            i.pointer_up(Button::Left, (90.0, 19.0));
            draw(&mut i, |ui| {
                assert!(!ui.glass_toggle(id, 4.0, 19.0, false));
                assert!(!ui.pointer_clicked(tile, Button::Left));
                assert_eq!(ui.kb_count(), 1);
            });
            i.end_frame();
            i.pointer_down(Button::Left, (90.0, 19.0));
            i.pointer_up(Button::Left, (90.0, 19.0));
            draw(&mut i, |ui| {
                assert!(!ui.glass_toggle(id, 4.0, 19.0, false));
                assert!(ui.pointer_clicked(tile, Button::Left));
            });
        }
    }

    #[test]
    fn clipped_switch_only_accepts_presses_and_releases_in_the_visible_area() {
        for (start, end, changed) in [(8.0, 19.0, false), (19.0, 8.0, false), (19.0, 19.0, true)] {
            let mut i = Input::default();
            i.pointer_down(Button::Left, (15.0, start));
            i.pointer_up(Button::Left, (15.0, end));
            draw(&mut i, |ui| {
                ui.clipped([0.0, 14.0, 120.0, 50.0], |ui| {
                    assert_eq!(ui.toggle_large(1, 4.0, 19.0, false), changed);
                });
            });
        }
    }

    #[test]
    fn keyboard_and_screen_reader_share_one_named_switch_in_either_direction() {
        for rtl in [false, true] {
            for on in [false, true] {
                for step in [-1.0, 0.0, 1.0] {
                    let mut i = Input::default();
                    i.kb_focus = Some(0);
                    i.kb_step = step;
                    i.kb_activate = step == 0.0;
                    let q = draw_direction(&mut i, rtl, "#007aff", |ui| {
                        ui.control_name("Wi-Fi".into());
                        let changed = ui.glass_toggle("wifi", 4.0, 19.0, on);
                        assert_eq!(changed, step == 0.0 || ((step > 0.0) != rtl) != on);
                        let controls = ui.take_a11y();
                        assert_eq!(controls.len(), 1);
                        let c = &controls[0];
                        assert_eq!(c.role, accesskit::Role::Switch);
                        assert_eq!(c.name, "Wi-Fi");
                        assert_eq!((c.toggled, c.stop), (Some(on), Some(0)));
                        assert_eq!(ui.kb_rect(), Some(c.rect));
                    });
                    assert_eq!(q.len(), 1);
                }
            }
        }
    }

    #[test]
    fn white_accent_keeps_a_contrasting_thumb() {
        let q = draw_direction(&mut Input::default(), false, "#ffffff", |ui| {
            ui.toggle_large(1, 4.0, 19.0, true);
            ui.toggle_large(2, 4.0, 60.0, false);
        });
        assert_eq!(q[0].fill[0], [1.0; 4]);
        assert!(q[0].fill[1][0] < 0.1);
        assert_eq!(q[1].fill[1], [1.0; 4]);
    }

    #[test]
    fn new_press_recovers_after_a_lost_release() {
        let mut i = Input::default();
        i.pointer_down(Button::Left, (15.0, 19.0));
        draw(&mut i, |ui| { assert!(!ui.toggle("first", 4.0, 19.0, false)); });
        i.end_frame();
        i.pointer_down(Button::Left, (15.0, 60.0));
        i.pointer_up(Button::Left, (15.0, 60.0));
        draw(&mut i, |ui| {
            assert!(!ui.toggle("first", 4.0, 19.0, false));
            assert!(ui.toggle("second", 4.0, 60.0, false));
        });
    }

    #[test]
    fn switch_returns_to_rest_and_respects_reduced_motion() {
        let mut now = Instant::now();
        let mut m = Motion::new(false, now);
        for _ in 0..50 {
            now += Duration::from_millis(16);
            m.advance(now, 0.5, true, true, false);
        }
        assert_eq!((m.lift.value, m.position.value), (1.0, 0.5));
        for _ in 0..50 {
            now += Duration::from_millis(16);
            m.advance(now, 1.0, false, false, false);
        }
        assert!(!m.advance(now, 1.0, false, false, false));
        assert_eq!((m.lift.value, m.position.value), (0.0, 1.0));
        assert!(!m.advance(now, 0.0, false, true, true));
        assert_eq!((m.lift.value, m.position.value, m.hover), (0.0, 0.0, 0.0));
    }
}
