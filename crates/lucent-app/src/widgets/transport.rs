//! Playback controls for the dock, floating player and expanded cards.
//! Layout and hit testing use the same rectangles. Only the glass moves.
use super::{Act, glass::{ButtonLens, Clock, Spring, glass_light, hold_tug, pressed_in}, ui::{Ui, glyph, inside}};
use super::data::{flag, text};
use crate::ui::theme::{ink_on, with_alpha};
use lucent_core::win32::media_smtc::MediaCommand;
use lucent_render::{Quad, Rgba};
use serde_json::Value;

type Rect = [f32; 4];

#[derive(Clone, Copy)]
pub(super) struct Strip {
    slots: [Rect; 3],
    source: Option<Rect>,
    pub(super) width: f32,
}

impl Strip {
    // Keep the physical playback order in RTL. Mirror the group and the launcher as units.
    pub(super) fn edge(r: Rect, rtl: bool, full: bool, source: bool) -> Self {
        let size = (r[3] * 0.75).clamp(16.0, 30.0).min(r[2] * 0.42);
        let pad = (r[3] * 0.14).clamp(3.0, 7.0);
        let small = size * 0.88;
        let gap = size * 0.1;
        let buttons = if full { size + 2.0 * (small + gap) } else { size };
        let open = (size * 0.78).max(15.0);
        let reserve = if source && full && r[2] - buttons - pad - open >= 46.0 { open + 8.0 } else { 0.0 };
        let width = buttons + reserve + pad;
        let cy = r[1] + r[3] / 2.0;
        let start = if rtl { r[0] + pad + reserve } else { r[0] + r[2] - width };
        let sx = if rtl { r[0] + pad } else { r[0] + r[2] - pad - open };
        let source = (reserve > 0.0).then_some(square(sx + open * 0.5, cy, open));
        let mut strip = Self::center(start + buttons * 0.5, cy, size, small, gap);
        strip.width = width;
        strip.source = source;
        if !full {
            strip.slots[0] = [0.0; 4];
            strip.slots[2] = [0.0; 4];
        }
        strip
    }

    pub(super) fn center(x: f32, y: f32, size: f32, small: f32, gap: f32) -> Self {
        let d = (size + small) * 0.5 + gap;
        Self { slots: [square(x - d, y, small), square(x, y, size), square(x + d, y, small)], source: None, width: 2.0 * d + small }
    }

    pub(super) fn contains(self, point: (f32, f32)) -> bool {
        self.slots.iter().any(|&r| inside(r, point)) || self.source.is_some_and(|r| inside(r, point))
    }
}

fn square(x: f32, y: f32, side: f32) -> Rect {
    [x - side / 2.0, y - side / 2.0, side, side]
}

#[derive(Default)]
pub(super) struct Transport {
    clock: Clock,
    lens: ButtonLens,
    open: ButtonLens,
    center: Spring,
    playing: Option<Spring>,
}

impl Transport {
    pub(super) fn draw(&mut self, ui: &mut Ui, strip: Strip, m: &Value, ink: Rgba, cover: Option<Backdrop>) -> Option<MediaCommand> {
        let dt = self.clock.tick();
        let reduced = crate::motion::reduced();
        let playing = text(m, "status") == "Playing";
        let available = flag(m, "available") || !text(m, "title").is_empty();
        let can = [flag(m, "canPrevious"), available, flag(m, "canNext")];
        let play = strip.slots[1];
        let size = play[2];
        let cy = play[1] + size * 0.5;
        let hot = strip.slots.iter().position(|&b| ui.hovered(b));
        let target = hot.filter(|&i| can[i]);
        let active = target.map(|i| strip.slots[i]);
        let held = active.is_some_and(|b| ui.held(b));
        let impact = active.and_then(|b| pressed_in(ui, b));
        let tug = active.map_or([0.0; 2], |b| hold_tug(ui, b, held && !reduced));
        // Interpolate across gaps without inventing a click target there.
        let pointer = ui.input.cursor;
        let bridge = ui.enabled && hot.is_none() && strip.slots[0][2] > 0.0 &&
            (pointer.1 - cy).abs() < size * 0.42 && pointer.0 >= strip.slots[0][0] && pointer.0 < strip.slots[2][0] + strip.slots[2][2];
        let goal = match active {
            Some(b) => b[0] + b[2] * 0.5 - play[0],
            None if bridge => pointer.0 - play[0],
            None => self.center.value,
        };
        if self.lens.presence_val() < 0.01 || impact.is_some() {
            self.center = Spring::new(goal);
        }
        ui.moving |= self.center.follow(goal, dt, 40.0, 0.79, reduced);
        ui.moving |= self.lens.step_frame(dt, active.is_some() || bridge, held, impact, tug, reduced);
        let state = self.playing.get_or_insert_with(|| Spring::new(playing as u8 as f32));
        ui.moving |= state.follow(playing as u8 as f32, dt, 32.0, 0.76, reduced);
        let pause = state.value.clamp(0.0, 1.0);
        let accent = ui.cx.settings.accent_controls || ui.cx.settings.legacy_mode;
        let disc = if accent { ui.t().accent } else { ink };
        let center_ink = ink_on(disc);
        let x = play[0] + size * 0.5;
        let press = if target == Some(1) { self.lens.press.value } else { 0.0 };
        let proximity = (1.0 - (self.center.value / size - 0.5).abs() * 1.6).clamp(0.0, 1.0);
        let lift = proximity * self.lens.presence_val().min(1.0);
        let d = size * (0.90 + 0.08 * press - 0.035 * lift);
        ui.quad(Quad::new(x - d / 2.0, cy - d / 2.0 + 1.6, d, d, [0.0, 0.0, 0.0, 0.17]).radius(d * 0.5).soft(2.5));
        ui.quad(Quad::new(x - d / 2.0, cy - d / 2.0, d, d, with_alpha(disc, if available { 0.96 - 0.47 * lift } else { 0.42 })).radius(d * 0.5));
        if self.lens.presence_val() > 0.001 {
            let [dx, dy] = self.lens.tug();
            let rect = square(play[0] + self.center.value + dx, cy + dy, size * 1.08);
            let v = self.center.speed / (size * 13.0);
            let light = glass_light(rect, ui.input.cursor, active.is_some());
            let backdrop = cover.map(|c| c.slice(rect));
            let tint = if target == Some(1) { disc } else { ink };
            ui.quad(Quad::new(rect[0], rect[1], rect[2], rect[3], with_alpha(tint, 0.18))
                .liquid_lens(self.lens.params(v, light, 0.28), backdrop));
        }
        let mut cmd = None;
        for (i, b) in strip.slots.into_iter().enumerate() {
            if b[2] <= 0.0 { continue; }
            let mx = b[0] + b[2] * 0.5;
            let name = match i {
                0 => "common.previous",
                2 => "common.next",
                _ if playing => "common.pause",
                _ => "common.play",
            };
            if can[i] && ui.named_click(b, ui.cx.t(name)) {
                let action = [MediaCommand::Previous, MediaCommand::TogglePlayPause, MediaCommand::Next][i];
                cmd = Some(action);
                ui.act(Act::Media(action));
            }
            if i == 1 {
                // Both symbols share a fixed baseline. Never rasterise a new font size per frame.
                if pause < 1.0 { ui.glyph(glyph::PLAY, size * 0.44, mx + size * 0.03, cy, with_alpha(center_ink, 1.0 - pause)); }
                if pause > 0.0 { ui.glyph(glyph::PAUSE, size * 0.44, mx, cy, with_alpha(center_ink, pause)); }
            } else {
                let color = if can[i] { ink } else { with_alpha(ink, 0.34) };
                ui.glyph(if i == 0 { glyph::PREV } else { glyph::NEXT }, b[2] * 0.51, mx, cy, color);
            }
        }
        if let Some(b) = strip.source {
            let sx = if ui.rtl() { b[0] + b[2] + 3.5 } else { b[0] - 4.5 };
            ui.quad(Quad::new(sx, cy - size * 0.24, 1.0, size * 0.48, with_alpha(ink, 0.19)).radius(0.5));
            let hot = ui.hovered(b);
            ui.moving |= self.open.step_frame(dt, hot, ui.held(b), pressed_in(ui, b), [0.0; 2], reduced);
            if self.open.presence_val() > 0.001 {
                ui.quad(Quad::new(b[0], b[1], b[2], b[3], with_alpha(ink, 0.17))
                    .liquid_lens(self.open.params(0.0, glass_light(b, ui.input.cursor, hot), 0.2), cover.map(|c| c.slice(b))));
            }
            let src = text(m, "sourceApp");
            if ui.named_click(b, &super::media::source_name(src)) { ui.act(Act::ShowPlayer(src.into())); }
            ui.glyph('\u{E8A7}', (b[2] * 0.52).max(9.0), b[0] + b[2] / 2.0, cy, with_alpha(ink, if hot { 1.0 } else { 0.77 }));
        }
        cmd
    }
}

#[derive(Clone, Copy)]
pub(super) struct Backdrop {
    pub rect: Rect,
    pub layer: u32,
    pub uv: Rect,
}

impl Backdrop {
    fn slice(self, lens: Rect) -> (u32, Rect, f32) {
        let [x, y, w, h] = self.rect;
        let [u, v, right, bottom] = self.uv;
        let px = |a: f32| u + (right - u) * ((a - x) / w).clamp(0.0, 1.0);
        let py = |a: f32| v + (bottom - v) * ((a - y) / h).clamp(0.0, 1.0);
        (self.layer, [px(lens[0]), py(lens[1]), px(lens[0] + lens[2]), py(lens[1] + lens[3])], 4.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::widgets::{Span, span_width, tile_height};
    use crate::ui::theme::size;

    #[test]
    fn controls_are_disjoint_at_all_presets_and_both_reading_directions() {
        for name in ["30", "xs", "compact", "medium", "large", "72"] {
            let s = size(name);
            for span in [Span::One, Span::Two, Span::Three] {
                for rtl in [true, false] {
                    let r = [8.0, 9.0, span_width(&s, span), tile_height(&s)];
                    let strip = Strip::edge(r, rtl, span != Span::One, true);
                    let mut boxes = strip.slots.into_iter().filter(|b| b[2] > 0.0).collect::<Vec<_>>();
                    assert!(boxes.windows(2).all(|p| p[0][0] + p[0][2] <= p[1][0]));
                    if span == Span::One {
                        assert_eq!(boxes.len(), 1);
                        assert!(strip.source.is_none());
                    } else {
                        let src = strip.source.unwrap();
                        assert!(boxes.iter().all(|b| src[0] + src[2] <= b[0] || b[0] + b[2] <= src[0]));
                        boxes.push(src);
                    }
                    for [x, y, w, h] in boxes {
                        assert!(x >= r[0] && y >= r[1] && x + w <= r[0] + r[2] && y + h <= r[1] + r[3]);
                    }
                }
            }
        }
    }

    #[test]
    fn floating_launcher_is_outside_the_grip_and_separate_from_next() {
        let r = [0.0, 0.0, 280.0, 48.0];
        for rtl in [true, false] {
            let strip = Strip::edge(r, rtl, true, true);
            let b = strip.source.unwrap();
            assert!(b[2] >= 22.0 && b[3] >= 22.0);
            for slot in strip.slots.into_iter().chain([b]) {
                if rtl { assert!(slot[0] + slot[2] <= strip.width); }
                else { assert!(slot[0] >= r[2] - strip.width); }
            }
        }
    }
}
