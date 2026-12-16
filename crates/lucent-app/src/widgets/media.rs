//! Media controller (MediaController.tsx) and Image Frame (MediaFrameWidget.tsx).
//!
//! Media: SMTC `media:state` (pushed by the core, no polling). The cover is a picture layer (data URL decoded off
//! the UI thread); transport and the seek bar keep left-to-right order in Arabic too. The wheel over the tile sets
//! the playing app's own mixer volume. The tile redraws on its own only while a seek bar is shown and playing.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::time::Instant;

use lucent_core::win32::media_smtc::MediaCommand;
use lucent_render::Quad;
use serde_json::{Value, json};

use super::glass::{Clock, Spring};
use super::transport::{Backdrop, Strip, Transport};
use super::audio::{Pending, resolve, wheel_step};
use super::data::{flag, num, text};
use super::format;
use super::ui::{Ui, glyph};
use super::act::lyrics_key;
use super::{Act, Cx, DockWidget, Need, Span, tile_height};
use crate::dock::Measure;
use crate::ui::paint::Align;
use crate::ui::theme::{Size, oklch, with_alpha};

pub fn make(id: &str) -> Option<Box<dyn DockWidget>> {
    match id {
        "media" => Some(Box::new(Media::default())),
        "media-frame" => Some(Box::new(Frame::default())),
        _ => None,
    }
}

fn hash_key(prefix: &str, s: &str) -> String {
    let mut h = DefaultHasher::new();
    s.hash(&mut h);
    format!("{prefix}:{:x}", h.finish())
}

pub(crate) use lucent_core::win32::meter::{exe_key, same_app};

/// The source app's display name from its AUMID (`sourceName`).
pub(super) fn source_name(aumid: &str) -> String {
    // The players people use most, by name (Deezer's AUMID ends in « Music », browsers in their exe).
    let low = aumid.to_ascii_lowercase();
    for (needle, name) in [("liner", "Liner"), ("spotifast", "Spotifast"), ("spotify", "Spotify"), ("deezer", "Deezer"), ("zunemusic", "Media Player"), ("msedge", "Edge"), ("chrome", "Chrome"), ("firefox", "Firefox"), ("opera", "Opera"), ("brave", "Brave")] {
        if low.contains(needle) {
            return name.into();
        }
    }
    let base = aumid.rsplit('!').next().unwrap_or(aumid);
    let base = base.strip_suffix(".exe").unwrap_or(base);
    let name = base.split(['.', '_']).filter(|s| !s.is_empty()).last().unwrap_or("");
    let mut c = name.chars();
    c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
}

pub(crate) fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// Position now: the player's last report advanced by the time spent playing since (`livePosition`).
pub(crate) fn live_position(m: &Value, now: i64) -> i64 {
    let dur = num(m, "durationMs").unwrap_or(0.0) as i64;
    let at = num(m, "positionAt").unwrap_or(0.0) as i64;
    let playing = text(m, "status") == "Playing";
    let elapsed = if playing && at > 0 { (now - at).max(0) } else { 0 };
    (num(m, "positionMs").unwrap_or(0.0) as i64 + elapsed).min(dur)
}

/// Keep cache keys only. Reusing an atlas slot after eviction would show an unrelated cover.
#[derive(Default)]
struct CoverChange {
    current: String,
    previous: String,
    since: Option<Instant>,
}

impl CoverChange {
    fn update(&mut self, ui: &mut Ui, key: &str) -> f32 {
        if self.current != key && ui.cx.pictures.peek(key).is_some() {
            self.previous = std::mem::replace(&mut self.current, key.into());
            self.since = (!self.previous.is_empty()).then(Instant::now);
        }
        let Some(at) = self.since else { return 1.0 };
        let t = (at.elapsed().as_secs_f32() / 0.36).min(1.0);
        if t >= 1.0 || crate::motion::reduced() {
            self.since = None;
            self.previous.clear();
            return 1.0;
        }
        ui.moving = true;
        t * t * (3.0 - 2.0 * t)
    }
}

#[derive(Default)]
struct SeekMotion {
    lift: Spring,
    clock: Clock,
}

fn track_id(m: &Value) -> u64 {
    let mut h = DefaultHasher::new();
    (text(m, "sourceApp"), text(m, "title"), text(m, "artist"), num(m, "durationMs").unwrap_or(0.0) as i64).hash(&mut h);
    h.finish()
}

#[derive(Default)]
pub(crate) struct Media {
    cover: CoverChange,
    /// A seek the player has not reported back yet: (target ms, when, the report it answered).
    held: Option<(i64, Instant, i64, u64)>,
    last_wheel: Option<Instant>,
    /// The source app's volume after the last wheel notch, and the badge's deadline.
    app_volume: Option<(u32, Pending)>,
    badge_until: Option<Instant>,
    /// The track lyrics were last asked for (`lyrics_key`).
    asked: String,
    compact: Transport,
    large: Transport,
    tile_seek: SeekMotion,
    panel_seek: SeekMotion,
    seek_track: Option<u64>,
    art_scale: Option<Spring>,
    art_clock: Clock,
    opening: Option<Instant>,
}

impl Media {
    fn position(&mut self, m: &Value) -> i64 {
        let now = now_ms();
        let reported = num(m, "positionAt").unwrap_or(0.0) as i64;
        let playing = text(m, "status") == "Playing";
        let dur = num(m, "durationMs").unwrap_or(0.0) as i64;
        match self.held {
            Some((ms, at, rep, track)) if rep == reported && track == track_id(m) && at.elapsed().as_millis() < 2500 => {
                (ms + if playing { at.elapsed().as_millis() as i64 } else { 0 }).min(dur)
            }
            _ => {
                self.held = None;
                live_position(m, now)
            }
        }
    }

    /// Scrub locally. Only a left release belonging to this bar may send a seek.
    fn seek_bar(&mut self, ui: &mut Ui, r: [f32; 4], m: &Value, ink: lucent_render::Rgba) -> (i64, bool) {
        use crate::dock::Button;
        use super::ui::inside;
        let dur = num(m, "durationMs").unwrap_or(0.0) as i64;
        let pos = self.position(m);
        if r[2] <= 0.0 || dur <= 0 { return (pos, false); }
        let hit = [r[0], r[1] - 5.0, r[2], r[3] + 8.0];
        let id = ui.id(0x5ee6);
        let enabled = ui.enabled && flag(m, "canSeek");
        if ui.input.active == Some(id) && (!enabled || self.seek_track != Some(track_id(m))) {
            ui.input.active = None;
            self.seek_track = None;
        }
        if enabled && ui.input.active.is_none() && ui.input.press.is_some_and(|(x, y, b)| b == Button::Left && inside(hit, (x, y))) {
            self.seek_track = Some(track_id(m));
            ui.input.active = Some(id);
            ui.input.press_at = None;
        }
        let captured = ui.input.active == Some(id);
        let hot = enabled && ui.hovered(hit);
        let mut shown = pos;
        if captured && enabled {
            let frac = ((ui.input.cursor.0 - r[0]) / r[2]).clamp(0.0, 1.0);
            shown = (frac as f64 * dur as f64).round() as i64;
        }
        let focused = enabled && ui.named_slider(hit, ui.cx.t("media.seek"), (shown as f32 / dur as f32).clamp(0.0, 1.0));
        let step = focused && !captured && ui.input.kb_step != 0.0;
        if step {
            shown = (shown + (ui.input.kb_step.signum() * 5000.0) as i64).clamp(0, dur);
        }
        if step || (captured && matches!(ui.input.release, Some((_, _, Button::Left)))) {
            self.seek_track = None;
            self.held = Some((shown, Instant::now(), num(m, "positionAt").unwrap_or(0.0) as i64, track_id(m)));
            ui.act(Act::Seek(shown));
        }
        let active = captured && enabled && ui.input.down;
        let motion = if r[3] < 4.0 { &mut self.tile_seek } else { &mut self.panel_seek };
        let dt = motion.clock.tick();
        let reduced = crate::motion::reduced();
        ui.moving |= motion.lift.follow(if active { 1.0 } else if hot { 0.4 } else { 0.0 }, dt, 37.0, 0.78, reduced);
        let lift = motion.lift.value.clamp(0.0, 1.08);
        let frac = (shown as f32 / dur as f32).clamp(0.0, 1.0);
        let cy = r[1] + r[3] * 0.5;
        let h = r[3] + lift * if r[3] >= 4.0 { 3.0 } else { 1.0 };
        let track = Quad::new(r[0], cy - h * 0.5, r[2], h, with_alpha(ink, 0.21)).radius(h * 0.5);
        ui.quad(track);
        let fill = ui.media_ink(ink);
        if frac > 0.0 {
            ui.quad(Quad::new(r[0], cy - h * 0.5, (r[2] * frac).max(h), h, fill).radius(h * 0.5));
        }
        if enabled {
            let compact = r[3] < 4.0;
            let d = if compact { 4.0 + lift * 4.0 } else { 7.0 + lift * 10.0 };
            let w = d * (1.0 + 0.53 * lift);
            let x = r[0] + (r[2] * frac - 0.5 * w).clamp(0.0, (r[2] - w).max(0.0));
            let lens = [x, cy - d * 0.5, w, d];
            let base = Quad::new(x, lens[1], w, d, ink).radius(d * 0.5);
            ui.quad(Quad::new(x, lens[1] + 1.0, w, d, [0.0, 0.0, 0.0, 0.27]).radius(d * 0.5).soft(1.5));
            ui.quad(base.opacity(1.0 - 0.86 * lift.min(1.0)));
            if lift > 0.01 {
                let mut params = super::glass::ButtonLens::default().params(0.0, super::glass::glass_light(lens, ui.input.cursor, hot), 0.0);
                params.presence = lift;
                ui.quad(Quad::new(x, lens[1], w, d, with_alpha(ink, 0.38)).liquid_lens(params, None));
            }
        }
        (shown, captured || ui.hovered(hit))
    }

    /// Wheel over the tile: the source app's own mixer volume, with a short « Spotify 45% » badge.
    /// The wheel over `r` sets the playing app's own volume (its mixer session).
    pub(crate) fn wheel(&mut self, ui: &mut Ui, r: [f32; 4], m: &Value) {
        let lines = ui.wheel(r);
        if lines == 0.0 || !flag(m, "available") {
            return;
        }
        let key = exe_key(text(m, "sourceApp"));
        let mixer = ui.cx.data.get("mixer");
        let Some(app) = mixer.as_array().into_iter().flatten().find(|a| !flag(a, "isSystem") && same_app(&key, &exe_key(text(a, "exe")))) else {
            // Not read yet (or the player is not in the mixer): ask, the next notch finds it.
            ui.act(Act::Poke(Need::Mixer));
            return;
        };
        let pid = num(app, "pid").unwrap_or(0.0) as u32;
        let real = num(app, "volume");
        let mut pending = self.app_volume.map(|(_, p)| p).filter(|_| self.app_volume.is_some_and(|(p, _)| p == pid));
        let current = resolve(&mut pending, real, 2.0).unwrap_or(0.0);
        let v = (current + wheel_step(lines, &mut self.last_wheel, ui.cx.settings.volume_step) as f64).clamp(0.0, 100.0);
        self.app_volume = Some((pid, Pending { value: v, at: Instant::now() }));
        self.badge_until = Some(Instant::now() + std::time::Duration::from_millis(1200));
        ui.act(Act::AppVolume(pid, v as u32));
    }

    /// The floating player: right after a wheel notch, the volume fills the card's background from the reading
    /// start, with the number in large faint type behind the content.
    pub(crate) fn backdrop(&mut self, ui: &mut Ui, r: [f32; 4], radius: f32) {
        let Some(until) = self.badge_until else { return };
        let left = until.saturating_duration_since(Instant::now()).as_secs_f32();
        if left <= 0.0 {
            self.badge_until = None;
            return;
        }
        ui.wake_in(left);
        let Some((_, p)) = self.app_volume else { return };
        let a = (left / 0.25).min(1.0);
        let w = r[2] * (p.value as f32 / 100.0).clamp(0.0, 1.0);
        let x = if ui.rtl() { r[0] + r[2] - w } else { r[0] };
        ui.clipped(r, |ui| ui.quad(Quad::new(x, r[1], w, r[3], [1.0, 1.0, 1.0, 0.16 * a]).radius(radius)));
        let label = format!("{} %", p.value.round());
        ui.label_ltr(&label, 30.0, 800, r[0], r[2] - 16.0, r[1] + r[3] / 2.0, Align::End, [1.0, 1.0, 1.0, 0.22 * a]);
    }

    pub(crate) fn badge(&mut self, ui: &mut Ui, r: [f32; 4], m: &Value) {
        let Some(until) = self.badge_until else { return };
        if Instant::now() >= until {
            self.badge_until = None;
            return;
        }
        ui.wake_in(until.saturating_duration_since(Instant::now()).as_secs_f32());
        let Some((_, p)) = self.app_volume else { return };
        let mixer = ui.cx.data.get("mixer");
        let key = exe_key(text(m, "sourceApp"));
        let name = mixer.as_array().into_iter().flatten().find(|a| same_app(&key, &exe_key(text(a, "exe")))).map(|a| text(a, "name").to_string()).filter(|n| !n.is_empty()).unwrap_or_else(|| source_name(text(m, "sourceApp")));
        let small = ui.cx.size.small;
        let label = format!("{name} {}%", p.value.round());
        let w = ui.measure(&label, small, 600) + 14.0;
        let b = [r[0] + (r[2] - w) / 2.0, r[1] + 3.0, w, small + 8.0];
        let theme = ui.cx.theme;
        ui.quad(Quad::new(b[0], b[1], b[2], b[3], theme.menu).radius(b[3] / 2.0).border(1.0, theme.border));
        ui.label_ltr(&label, small, 600, b[0], b[2], b[1] + b[3] / 2.0, Align::Center, theme.text);
    }

    /// Tint the panel without replacing the live desktop. Crossfade the old picture as the new one arrives.
    pub(crate) fn wash(&mut self, ui: &mut Ui, r: [f32; 4], radius: f32, key: &str, src: &str, opacity: f32) -> bool {
        if src.is_empty() { return false; }
        let mix = self.cover.update(ui, key);
        let alpha = ui.alpha;
        if mix < 1.0 && ui.cx.pictures.peek(&self.cover.previous).is_some() {
            ui.alpha = alpha * opacity * (1.0 - mix);
            ui.picture_blurred(&self.cover.previous, "", r, radius, 4.0);
        }
        ui.alpha = alpha * opacity * mix;
        let ready = ui.picture_blurred(key, src, r, radius, 4.0);
        ui.alpha = alpha;
        if ready {
            let tint = |a| [0.026, 0.030, 0.050, a];
            let white = |a| [1.0, 1.0, 1.0, a];
            let dark = if opacity < 0.4 { 0.42 } else { 1.0 };
            ui.quad(Quad::new(r[0], r[1], r[2], r[3], [0.0; 4]).radius(radius)
                .ramp(0.0, [0.0, 0.49, 1.0], [tint(0.42 * dark), tint(0.56 * dark), tint(0.61 * dark)])
                .border_ramp(1.0, [white(0.25), white(0.07), white(0.11)]));
            let x = if ui.rtl() { 0.84 } else { 0.16 };
            ui.quad(Quad::new(r[0], r[1], r[2], r[3], white(0.065)).radius(radius)
                .liquid_light([x, 0.03], 1.15, white(0.22), tint(0.18)));
        }
        ready
    }

    pub(crate) fn begin_expand(&mut self) {
        self.opening = Some(Instant::now());
    }

    /// Animate from the current scale when playback reverses mid-transition.
    pub(crate) fn art_scale(&mut self, ui: &mut Ui, m: &Value, large: bool) -> f32 {
        let playing = text(m, "status") == "Playing";
        let target = playing as u8 as f32;
        let scale = self.art_scale.get_or_insert_with(|| Spring::new(target));
        ui.moving |= scale.follow(target, self.art_clock.tick(), 21.0, 0.74, crate::motion::reduced());
        1.0 - (1.0 - scale.value) * if large { 0.13 } else { 0.09 }
    }

    fn artwork(&mut self, ui: &mut Ui, m: &Value, key: &str, r: [f32; 4], radius: f32, ink: lucent_render::Rgba) {
        let k = self.art_scale(ui, m, r[2] > 100.0);
        let mix = self.cover.update(ui, key);
        let side = r[2] * k * (1.0 - 0.065 * (std::f32::consts::PI * mix).sin());
        let x = r[0] + (r[2] - side) * 0.5;
        let y = r[1] + (r[3] - side) * 0.5;
        let cover = text(m, "thumbnail");
        let radius = radius.min(side * 0.5);
        let rect = [x, y, side, side];
        let blur = (side * 0.045).clamp(1.0, 10.0);
        ui.quad(Quad::new(x + 1.0, y + blur * 0.7, side - 2.0, side, [0.0, 0.0, 0.0, 0.26]).radius(radius).soft(blur));
        ui.quad(Quad::new(x, y, side, side, ui.t().card_hover).radius(radius));
        let alpha = ui.alpha;
        if mix < 1.0 && ui.cx.pictures.peek(&self.cover.previous).is_some() {
            ui.picture(&self.cover.previous, "", rect, true, radius);
            ui.alpha *= mix;
        }
        let loaded = !cover.is_empty() && ui.picture(key, cover, rect, true, radius);
        ui.alpha = alpha;
        if !loaded { ui.music_note(rect, ink); }
        let white = |a| [1.0, 1.0, 1.0, a];
        ui.quad(Quad::new(x, y, side, side, [0.0; 4]).radius(radius)
            .border_ramp(1.0, [white(0.39), white(0.08), white(0.19)]));
    }

    pub(crate) fn compact_controls(&mut self, ui: &mut Ui, r: [f32; 4], m: &Value, full: bool, ink: lucent_render::Rgba, key: &str) -> Option<MediaCommand> {
        let strip = Strip::edge(r, ui.rtl(), full, !text(m, "sourceApp").is_empty());
        let cover = ui.cx.pictures.peek(key).map(|(layer, uv)| Backdrop { rect: r, layer, uv });
        self.compact.draw(ui, strip, m, ink, cover)
    }
}

pub(crate) fn compact_width(r: [f32; 4], m: &Value) -> f32 {
    Strip::edge(r, false, true, !text(m, "sourceApp").is_empty()).width
}

impl DockWidget for Media {
    fn width(&mut self, cx: &Cx, _m: &mut dyn Measure, span: Span, size: &Size) -> f32 {
        if cx.settings.hide_idle_media {
            let m = cx.data.get("media:state");
            if !flag(m, "available") || text(m, "title").is_empty() {
                return 0.0;
            }
        }
        super::span_width(size, span)
    }

    fn expanded(&mut self, ui: &mut Ui, r: [f32; 4]) -> bool {
        let cx = ui.cx;
        let m = cx.data.get("media:state");
        let (text_c, muted) = (cx.theme.text, cx.theme.muted);
        // No card of its own: the window behind it (island backdrop, pinned glass) is the background.
        let card_click = ui.clicked(r);
        let pad = 14.0;
        // The window resizes once. Move the artwork from the compact inset and reveal the controls in place.
        let t = self.opening.map_or(1.0, |at| (at.elapsed().as_secs_f32() / 0.26).min(1.0));
        let t = if crate::motion::reduced() { 1.0 } else { t };
        if t < 1.0 { ui.moving = true; } else { self.opening = None; }
        let enter = 1.0 - (1.0 - t).powi(3);
        let side = 36.0 + 22.0 * enter;
        let inset = 6.0 + (pad - 6.0) * enter;
        let art = [ui.at(r, inset, side), r[1] + inset, side, side];
        let thumb = text(m, "thumbnail");
        let key = crate::island::cover_key(thumb);
        self.artwork(ui, m, &key, art, 12.0, text_c);
        let tx = inset + side + 12.0;
        let tw = r[2] - tx - pad;
        let title = match text(m, "title") {
            "" => cx.t("media.notPlaying"),
            t => t,
        };
        let second = match text(m, "artist") {
            "" => source_name(text(m, "sourceApp")),
            a => a.to_string(),
        };
        ui.label(title, 15.0, 700, ui.at(r, tx, tw), tw, art[1] + side * 0.5 - 9.0, Align::Start, text_c);
        ui.label(&second, 12.0, 400, ui.at(r, tx, tw), tw, art[1] + side * 0.5 + 11.0, Align::Start, muted);
        // Seek bar with both times, then the transport centred under it.
        let sy = r[1] + 84.0;
        let alpha = ui.alpha;
        ui.alpha *= crate::smoothstep(0.05, 0.83, t);
        let seek = [r[0] + pad, sy, r[2] - 2.0 * pad, 4.0];
        let dur = num(m, "durationMs").unwrap_or(0.0);
        let mut seeking = false;
        if dur > 0.0 {
            let (pos, busy) = self.seek_bar(ui, seek, m, text_c);
            seeking = busy;
            ui.label_ltr(&format::clock(pos as f64 / 1000.0), 10.5, 500, seek[0], seek[2], sy + 14.0, Align::Start, muted);
            ui.label_ltr(&format::clock(dur / 1000.0), 10.5, 500, seek[0], seek[2], sy + 14.0, Align::End, muted);
        }
        let ty = r[1] + r[3] - 26.0;
        let mid = r[0] + r[2] / 2.0;
        let playing = text(m, "status") == "Playing";
        let strip = Strip::center(mid, ty, 40.0, 34.0, 13.0);
        let backing = ui.cx.pictures.peek(&key).map(|(layer, uv)| Backdrop { rect: r, layer, uv });
        let hit = self.large.draw(ui, strip, m, text_c, backing).is_some() || strip.contains(ui.input.cursor);
        ui.alpha = alpha;
        self.wheel(ui, r, m);
        self.badge(ui, r, m);
        if card_click && !hit && !seeking {
            ui.toggle_flyout = true;
        }
        if playing {
            ui.wake_in(0.5);
        }
        true
    }

    fn tile(&mut self, ui: &mut Ui, r: [f32; 4], span: Span) {
        let cx = ui.cx;
        let m = cx.data.get("media:state");
        let idle = !flag(m, "available") || text(m, "title").is_empty();
        let (text_c, muted_c) = (cx.theme.text, cx.theme.muted);
        let (font, small) = (cx.size.font, cx.size.small);
        let cy = r[1] + r[3] / 2.0;
        let art_side = r[3] - 8.0;
        let art = [ui.at(r, 4.0, art_side), r[1] + 4.0, art_side, art_side];
        let inner_radius = (cx.card_radius - 4.0).max(6.0);
        // The seek bar gets a band of its own at the foot and the text block sits above it, so the second line
        // never lands on the bar; offsets follow the tile height (a 30 px bar leaves a 24 px tile).
        let top_pad = (r[3] * 0.04).max(1.0);
        let bar_h = (r[3] * 0.085).clamp(1.5, 3.0);
        let bar_pad = (r[3] * 0.03).max(1.0);
        let seek_y = r[1] + r[3] - bar_pad - bar_h;
        let lines = |font: f32, small: f32, two: bool, bottom: f32| -> (f32, f32) {
            let mid = (r[1] + top_pad + bottom) / 2.0;
            if !two {
                return (mid, mid);
            }
            let line_gap = (small * 0.22).max(1.0);
            let half = (font + line_gap + small) / 2.0;
            (mid - half + font / 2.0, mid + half - small / 2.0)
        };
        if idle {
            if cx.settings.hide_idle_media || r[2] <= 0.0 {
                return;
            }
            ui.card(r, false);
            ui.quad(Quad::new(art[0], art[1], art[2], art[3], cx.theme.card_hover).radius(inner_radius));
            ui.music_note(art, text_c);
            // The artwork opens Liner (the WebView's « Open Liner » button).
            if ui.clicked(art) {
                ui.act(Act::OpenLiner);
            }
            let x = art_side + 12.0;
            let w = r[2] - x - 8.0;
            let (t1, t2) = lines(font, small, span != Span::One, r[1] + r[3]);
            if span == Span::One {
                ui.label(cx.t("media.notPlaying"), font, 600, ui.at(r, x, w), w, t1, Align::Start, text_c);
            } else {
                ui.label(cx.t("media.notPlaying"), font, 600, ui.at(r, x, w), w, t1, Align::Start, text_c);
                ui.label(cx.t("media.hint"), small, 400, ui.at(r, x, w), w, t2, Align::Start, muted_c);
            }
            return;
        }
        let thumb = text(m, "thumbnail");
        let full = span != Span::One;
        let seek = full && flag(m, "canSeek") && num(m, "durationMs").unwrap_or(0.0) > 0.0;
        // Card first (the click lands on it unless a control took it).
        let card_click = ui.card(r, true);
        let key = hash_key("cover", thumb);
        let strip = Strip::edge(r, ui.rtl(), full, !text(m, "sourceApp").is_empty());
        let show_art = r[2] - strip.width >= art_side + 59.0 || !full;
        let backdrop = ui.backdrop_cover && !thumb.is_empty();
        let live = cx.theme.body == crate::ui::theme::Body::Live;
        let on_cover = backdrop || (full && self.wash(ui, r, cx.card_radius, &key, thumb, if live { 0.50 } else { 0.90 }));
        let (ink, ink2) = if on_cover { ([1.0; 4], [1.0, 1.0, 1.0, 0.80]) } else { (text_c, muted_c) };
        let single = !full && r[2] < art_side + strip.width + 10.0;
        if show_art {
            let mut slot = art;
            if single {
                let d = (r[2] - strip.width - 6.0).clamp(0.0, art_side);
                slot = [ui.at(r, 3.0, d), cy - d * 0.5, d, d];
            }
            if slot[2] >= 12.0 { self.artwork(ui, m, &key, slot, inner_radius, ink); }
        }
        let hit = self.compact_controls(ui, r, m, full, ink, &key).is_some() || strip.contains(ui.input.cursor);
        if !full {
            self.wheel(ui, r, m);
            self.badge(ui, r, m);
            if card_click && !hit { ui.toggle_flyout = true; }
            return;
        }
        let x = if show_art { art_side + 12.0 } else { 9.0 };
        let w = (r[2] - x - strip.width - 5.0).max(0.0);
        let second = match text(m, "artist") {
            "" => source_name(text(m, "sourceApp")),
            a => a.to_string(),
        };
        let text_bottom = if seek { seek_y - (small * 0.18).max(1.0) } else { r[1] + r[3] };
        let two = text_bottom - r[1] - top_pad >= font + small + 1.0;
        let (title_cy, second_cy) = lines(font, small, two, text_bottom);
        ui.label(text(m, "title"), font, 600, ui.at(r, x, w), w, title_cy, Align::Start, ink);
        // A wide tile shows the sung line in place of the artist (same LRCLIB lines as the floating player).
        let mut line = None;
        if two && cx.settings.show_lyrics {
            let key = lyrics_key(text(m, "artist"), text(m, "title"));
            if key != self.asked {
                self.asked = key.clone();
                let dur_ms = num(m, "durationMs").unwrap_or(0.0).round() as i64;
                ui.act(Act::Lyrics(text(m, "artist").into(), text(m, "title").into(), text(m, "album").into(), dur_ms, text(m, "sourceApp").into()));
            }
            let ly = cx.data.get("lyrics");
            if ly.get("key").and_then(Value::as_str) == Some(key.as_str()) {
                let lines: Vec<(i64, String)> = ly.get("lines").and_then(|l| serde_json::from_value(l.clone()).ok()).unwrap_or_default();
                if !lines.is_empty() {
                    let pos = self.position(m);
                    let i = lucent_core::providers::lyrics::current(&lines, pos);
                    let next = lines.get(i.map_or(0, |i| i + 1)).map(|n| n.0);
                    if let (Some(n), true) = (next, text(m, "status") == "Playing") {
                        ui.wake_in(((n - pos).max(30) as f32) / 1000.0);
                    }
                    // The line lit whole once it starts; a line wider than the tile scrolls over its time (`progress`).
                    let t = i.map_or(0.0, |i| lucent_core::providers::lyrics::sung(&lines, i, pos));
                    let p = i.map_or(0.0, |i| lucent_core::providers::lyrics::progress(&lines, i, pos));
                    let sung_line = i.map(|i| lines[i].1.clone()).filter(|t| !t.is_empty());
                    if sung_line.is_some() && t < 1.0 && text(m, "status") == "Playing" {
                        ui.wake_in(1.0 / 60.0);
                    }
                    // The ♪ of an instrumental gap is not sung: drawn whole.
                    line = Some(match sung_line {
                        Some(l) => (l, t, p),
                        None => ("♪".into(), 1.0, 1.0),
                    });
                }
            }
        }
        match line {
            _ if !two => 0.0,
            Some((l, t, p)) => {
                let full_w = ui.measure(&l, small, 700);
                let x0 = ui.at(r, x, w);
                if full_w > w {
                    // Too long: it slides right to left as it is sung, held still at both ends (the floating player's way).
                    let off = (full_w - w) * ((p - 0.15) / 0.7).clamp(0.0, 1.0);
                    let lx = if cx.rtl { x0 + w - full_w + off } else { x0 - off };
                    ui.clipped([x0, r[1], w, r[3]], |ui| ui.karaoke(&l, small, 700, lx, second_cy, ink, t));
                    if text(m, "status") == "Playing" {
                        ui.wake_in(1.0 / 60.0);
                    }
                    0.0
                } else {
                    let lx = if cx.rtl { x0 + w - full_w } else { x0 };
                    ui.karaoke(&l, small, 700, lx, second_cy, ink, t)
                }
            }
            None if cx.settings.legacy_mode && full && flag(m, "isLiner") => {
                // « Mode Legacy »: the 2.x « LINER » pill after the artist (accent at 30 %, its rim at 55 %).
                let y = second_cy;
                let ps = (small - 2.0).max(7.0);
                let pw = ui.measure("LINER", ps, 600) + 6.0;
                let aw = ui.measure(&second, small, 400).min((w - pw - 4.0).max(0.0));
                ui.label(&second, small, 400, ui.at(r, x, aw), aw, y, Align::Start, ink2);
                let px = ui.at(r, x + aw + 4.0, pw);
                let ph = ps * 1.55;
                let accent = cx.theme.accent;
                ui.quad(Quad::new(px, y - ph / 2.0, pw, ph, with_alpha(accent, 0.3)).radius(ph / 2.0).border(1.0, with_alpha(accent, 0.55)));
                ui.label_ltr("LINER", ps, 600, px, pw, y, Align::Center, ink)
            }
            None => ui.label(&second, small, 400, ui.at(r, x, w), w, second_cy, Align::Start, ink2),
        };
        let seeking = seek && w >= 22.0 && self.seek_bar(ui, [ui.at(r, x, w), seek_y - 1.0, w, bar_h], m, ink).1;
        self.wheel(ui, r, m);
        self.badge(ui, r, m);
        if card_click && !hit && !seeking {
            ui.toggle_flyout = true;
        }
    }

    fn flyout_width(&self, _cx: &Cx) -> Option<f32> {
        Some(280.0)
    }

    fn flyout(&mut self, ui: &mut Ui, r: [f32; 4]) -> f32 {
        let cx = ui.cx;
        let m = cx.data.get("media:state");
        let (text_c, muted_c, track, hover) = (cx.theme.text, cx.theme.muted, cx.theme.track, cx.theme.card_hover);
        let (font, small) = (cx.size.font, cx.size.small);
        let mut y = r[1];
        let side = r[2];
        // « Ambiance Musique »: the cover's own colour glows under it.
        if let Some(c) = cx.data.get("ambient:palette").get(0).and_then(|c| serde_json::from_value::<[f32; 3]>(c.clone()).ok()) {
            ui.quad(Quad::new(r[0] + 8.0, y + 14.0, side - 16.0, side - 8.0, [c[0], c[1], c[2], 0.55]).radius(18.0).soft(22.0));
        }
        let thumb = text(m, "thumbnail");
        let key = hash_key("cover", thumb);
        if !thumb.is_empty() {
            let alpha = ui.alpha;
            ui.alpha *= 0.20;
            ui.picture_blurred(&key, thumb, [r[0], y, side, side], 18.0, 4.0);
            ui.alpha = alpha;
        }
        self.artwork(ui, m, &key, [r[0], y, side, side], 18.0, text_c);
        y += side + 12.0;
        let title = match text(m, "title") {
            "" => cx.t("media.notPlaying"),
            t => t,
        };
        ui.label(title, font, 600, r[0], r[2], y + 8.0, Align::Start, text_c);
        y += 18.0;
        let second = match text(m, "artist") {
            "" => source_name(text(m, "sourceApp")),
            a => a.to_string(),
        };
        ui.label(&second, small, 400, r[0], r[2], y + 8.0, Align::Start, muted_c);
        y += 26.0;
        if flag(m, "canSeek") && num(m, "durationMs").unwrap_or(0.0) > 0.0 {
            let (pos, _) = self.seek_bar(ui, [r[0], y, r[2], 4.0], m, text_c);
            let dur = num(m, "durationMs").unwrap_or(0.0) as i64;
            y += 14.0;
            ui.label_ltr(&format::clock(pos as f64 / 1000.0), small, 500, r[0], r[2], y, Align::Start, muted_c);
            ui.label_ltr(&format::clock(dur as f64 / 1000.0), small, 500, r[0], r[2], y, Align::End, muted_c);
            y += 14.0;
        }
        let strip = Strip::center(r[0] + r[2] * 0.5, y + 22.0, 44.0, 38.0, 15.0);
        self.large.draw(ui, strip, m, text_c, None);
        y += 44.0;
        let src = text(m, "sourceApp");
        let liner = flag(m, "isLiner");
        if liner || !src.is_empty() {
            y += 12.0;
            let b = [r[0], y, r[2], 32.0];
            let label = if liner { cx.t("media.showLiner").to_string() } else { source_name(src) };
            ui.quad(Quad::new(b[0], b[1], b[2], b[3], if ui.hovered(b) { hover } else { track }).radius(16.0).border(1.0, cx.theme.border));
            ui.label(&label, 12.0, 600, b[0] + 30.0, b[2] - 60.0, y + 16.0, Align::Center, text_c);
            ui.glyph('\u{E8A7}', 11.0, ui.at(b, b[2] - 25.0, 14.0) + 7.0, y + 16.0, muted_c);
            if ui.named_click(b, &label) {
                ui.act(if liner { Act::OpenLiner } else { Act::ShowPlayer(src.into()) });
            }
            y += 32.0;
        }
        y - r[1]
    }

    fn needs(&self, _open: bool) -> Vec<Need> {
        vec![Need::Media]
    }

    fn tick(&self, cx: &Cx, open: bool) -> Option<f32> {
        let m = cx.data.get("media:state");
        let playing = text(m, "status") == "Playing";
        let seek = flag(m, "canSeek") && num(m, "durationMs").unwrap_or(0.0) > 0.0;
        if !playing || !seek || text(m, "title").is_empty() {
            return None;
        }
        // About one step per 0.4 px of a ~180 px bar: duration / 400, between 0.1 and 1 s (`useNow` in SeekBar).
        let dur = num(m, "durationMs").unwrap_or(0.0) as f32 / 1000.0;
        let every = (dur / 400.0).clamp(0.1, 1.0);
        Some(if open { every.min(0.5) } else { every })
    }
}

/// `FrameConfig` of the note `media-frame:<instance>`.
#[derive(Clone, Debug, PartialEq)]
struct FrameConfig {
    /// `file` (a frame file name), `url`, `preset` (aurora / dusk / mono) or none.
    source: Option<(String, String)>,
    /// `cover` (fills, but a frame far wider than the picture shows it over its blurred copy), `fill` (always fills, at the
    /// zoom and place chosen) or `contain` (whole).
    fit: &'static str,
    ratio: f32,
    /// `fill`: how close (1..`MAX_ZOOM`) and which part, 0..1 across and down.
    zoom: f32,
    at: (f32, f32),
}

const MAX_ZOOM: f32 = 4.0;

impl Default for FrameConfig {
    fn default() -> FrameConfig {
        FrameConfig { source: Some(("preset".into(), "aurora".into())), fit: "cover", ratio: 1.0, zoom: 1.0, at: (0.5, 0.5) }
    }
}

fn shape_ratio(shape: &str) -> f32 {
    match shape {
        "banner" => 5.0 / 2.0,
        "wide" => 16.0 / 9.0,
        _ => 1.0,
    }
}

/// Widest an Image widget gets: 5x the widest shape (banner, 5:2).
pub const FRAME_MAX_RATIO: f32 = 12.5;

/// The picture file an Image widget shows, from its note in `data`.
pub fn frame_file(data: &crate::widgets::Data, instance: &str) -> Option<String> {
    let raw = data.get(&format!("note:media-frame:{instance}")).as_str()?;
    parse_frame(raw).source.filter(|(k, _)| k == "file").map(|(_, n)| n)
}

pub fn frame_ratio(data: &crate::widgets::Data, instance: &str) -> f32 {
    data.get(&format!("note:media-frame:{instance}")).as_str().map_or(1.0, |raw| if raw.is_empty() { 1.0 } else { parse_frame(raw).ratio })
}

/// The note with its width (`ratio`, tile heights) replaced; the rest kept as written.
pub fn frame_with_ratio(data: &crate::widgets::Data, instance: &str, ratio: f32) -> String {
    let raw = data.get(&format!("note:media-frame:{instance}")).as_str().unwrap_or_default();
    let mut v = serde_json::from_str::<Value>(raw).ok().filter(Value::is_object).unwrap_or_else(|| frame_json(&FrameConfig::default(), "square").parse().unwrap_or_default());
    v["ratio"] = json!(ratio.clamp(1.0, FRAME_MAX_RATIO));
    v.to_string()
}

fn parse_frame(raw: &str) -> FrameConfig {
    let Ok(v) = serde_json::from_str::<Value>(raw) else { return FrameConfig::default() };
    let d = FrameConfig::default();
    let source = match v.get("source") {
        None => d.source,
        Some(Value::Null) => None,
        Some(s) => match text(s, "kind") {
            "file" => Some(("file".into(), text(s, "name").into())),
            "url" => Some(("url".into(), text(s, "url").into())),
            "preset" => Some(("preset".into(), text(s, "id").into())),
            _ => None,
        },
    };
    let ratio = num(&v, "ratio").map(|r| r as f32).unwrap_or_else(|| shape_ratio(text(&v, "shape"))).clamp(1.0, FRAME_MAX_RATIO);
    let fit = FITS.iter().find(|f| f.0 == text(&v, "fit")).map_or("cover", |f| f.0);
    let part = |key: &str| num(&v, key).map_or(0.5, |p| (p as f32).clamp(0.0, 1.0));
    FrameConfig { source, fit, ratio, zoom: num(&v, "zoom").map_or(1.0, |z| (z as f32).clamp(1.0, MAX_ZOOM)), at: (part("x"), part("y")) }
}

fn frame_json(c: &FrameConfig, shape: &str) -> String {
    let source = match &c.source {
        Some((k, v)) if k == "file" => json!({ "kind": "file", "name": v }),
        Some((k, v)) if k == "url" => json!({ "kind": "url", "url": v }),
        Some((_, v)) => json!({ "kind": "preset", "id": v }),
        None => Value::Null,
    };
    json!({ "source": source, "fit": c.fit, "shape": shape, "ratio": c.ratio, "zoom": c.zoom, "x": c.at.0, "y": c.at.1 }).to_string()
}

/// The three preset gradients (`.lb-frame-*`, 120deg in OKLCH).
fn preset_colors(id: &str) -> [lucent_render::Rgba; 3] {
    match id {
        "dusk" => [oklch(0.58, 0.19, 25.0, 1.0), oklch(0.42, 0.17, 320.0, 1.0), oklch(0.74, 0.13, 70.0, 1.0)],
        "mono" => [oklch(0.22, 0.01, 270.0, 1.0), oklch(0.48, 0.01, 270.0, 1.0), oklch(0.30, 0.01, 270.0, 1.0)],
        _ => [oklch(0.62, 0.17, 160.0, 1.0), oklch(0.48, 0.20, 265.0, 1.0), oklch(0.70, 0.15, 200.0, 1.0)],
    }
}

const PRESETS: [(&str, &str); 3] = [("aurora", "frame.preset.aurora"), ("dusk", "frame.preset.dusk"), ("mono", "frame.preset.mono")];
const FITS: [(&str, &str); 3] = [("cover", "settings.timeAuto"), ("fill", "frame.cover"), ("contain", "frame.contain")];
const SHAPES: [(&str, &str); 3] = [("square", "frame.square"), ("wide", "frame.wide"), ("banner", "frame.banner")];

#[derive(Default)]
struct Frame {
    /// Parsed from the note; parsed again whenever the note changes (a picked picture, an edge drag).
    config: Option<FrameConfig>,
    raw: Option<String>,
    asked: bool,
    /// Changed by a slider still held: saved once, when it is let go.
    unsaved: bool,
}

impl Frame {
    fn config(&mut self, cx: &Cx) -> FrameConfig {
        if let Some(raw) = cx.data.get(&format!("note:media-frame:{}", cx.instance)).as_str() {
            if self.raw.as_deref() != Some(raw) {
                self.raw = Some(raw.to_string());
                self.config = Some(if raw.is_empty() { FrameConfig::default() } else { parse_frame(raw) });
            }
        }
        self.config.clone().unwrap_or_default()
    }
}

impl DockWidget for Frame {
    fn width(&mut self, cx: &Cx, _m: &mut dyn Measure, _span: Span, size: &Size) -> f32 {
        tile_height(size) * self.config(cx).ratio
    }

    fn tile(&mut self, ui: &mut Ui, r: [f32; 4], _span: Span) {
        let cx = ui.cx;
        if !self.asked {
            self.asked = true;
            ui.act(Act::LoadNote(format!("media-frame:{}", cx.instance)));
        }
        let c = self.config(cx);
        let radius = cx.card_radius;
        if ui.card(r, true) {
            ui.toggle_flyout = true;
        }
        match &c.source {
            Some((k, id)) if k == "preset" => {
                let [a, b, d] = preset_colors(id);
                ui.quad(Quad::new(r[0], r[1], r[2], r[3], a).radius(radius).ramp(2.0, [0.0, 0.5, 1.0], [a, b, d]));
            }
            Some((k, name)) if k == "file" => {
                let key = format!("frame:{name}");
                let shown = match c.fit {
                    "fill" => ui.picture_part(&key, name, r, radius, c.zoom, c.at),
                    "contain" => ui.picture(&key, name, r, false, radius),
                    _ => ui.picture_framed(&key, name, r, radius),
                };
                if !shown {
                    ui.glyph(glyph::PHOTO, 16.0, r[0] + r[2] / 2.0, r[1] + r[3] / 2.0, cx.theme.muted);
                }
            }
            // shortcut: web image URLs are not fetched by the native dock (placeholder); fetch through the providers' HTTP client if wanted.
            _ => ui.glyph(glyph::PHOTO, 16.0, r[0] + r[2] / 2.0, r[1] + r[3] / 2.0, cx.theme.muted),
        }
        // Concentric glass rim.
        ui.quad(Quad::new(r[0], r[1], r[2], r[3], [0.0; 4]).radius(radius).border(1.0, [1.0, 1.0, 1.0, 0.14]));
    }

    fn flyout_width(&self, _cx: &Cx) -> Option<f32> {
        Some(260.0)
    }

    fn flyout(&mut self, ui: &mut Ui, r: [f32; 4]) -> f32 {
        let cx = ui.cx;
        let mut c = self.config(cx);
        let (text_c, muted_c, track, hover, accent) = (cx.theme.text, cx.theme.muted, cx.theme.track, cx.theme.card_hover, cx.theme.accent);
        let small = cx.size.small;
        let mut y = r[1];
        let before = c.clone();
        // Presets: three swatches.
        ui.label(cx.t("frame.presets"), small, 600, r[0], r[2], y + 8.0, Align::Start, muted_c);
        y += 20.0;
        let sw = (r[2] - 16.0) / 3.0;
        for (i, (id, label)) in PRESETS.iter().enumerate() {
            let b = [ui.at(r, i as f32 * (sw + 8.0), sw), y, sw, 52.0];
            let [a, m, d] = preset_colors(id);
            ui.quad(Quad::new(b[0], b[1], b[2], 36.0, a).radius(8.0).ramp(2.0, [0.0, 0.5, 1.0], [a, m, d]));
            if c.source.as_ref().is_some_and(|(k, v)| k == "preset" && v == id) {
                ui.quad(Quad::new(b[0], b[1], b[2], 36.0, [0.0; 4]).radius(8.0).border(2.0, accent));
            }
            ui.label(cx.t(label), small, 500, b[0], b[2], b[1] + 46.0, Align::Center, text_c);
            if ui.clicked(b) {
                c.source = Some(("preset".into(), (*id).into()));
            }
        }
        y += 64.0;
        // Shape, then fit: segmented rows.
        let segmented = |ui: &mut Ui, y: f32, items: &[(&str, &'static str)], on: &dyn Fn(&str) -> bool| -> Option<String> {
            let w = (r[2] - 4.0 * (items.len() as f32 - 1.0)) / items.len() as f32;
            let mut out = None;
            for (i, (id, label)) in items.iter().enumerate() {
                let b = [ui.at(r, i as f32 * (w + 4.0), w), y, w, 28.0];
                let sel = on(id);
                ui.quad(Quad::new(b[0], b[1], b[2], b[3], if sel { with_alpha(accent, 0.9) } else if ui.hovered(b) { hover } else { track }).radius(8.0));
                ui.label(cx.t(label), small, 600, b[0], b[2], b[1] + 14.0, Align::Center, if sel { crate::ui::theme::ink_on(accent) } else { text_c });
                if ui.clicked(b) {
                    out = Some((*id).to_string());
                }
            }
            out
        };
        let ratio = c.ratio;
        let picked_shape = segmented(ui, y, &SHAPES, &|id| (shape_ratio(id) - ratio).abs() < 0.01);
        y += 36.0;
        let fit = c.fit;
        let picked_fit = segmented(ui, y, &FITS, &|id| id == fit);
        y += 28.0;
        let mut shape = SHAPES.iter().find(|(id, _)| (shape_ratio(id) - c.ratio).abs() < 0.01).map_or("square", |s| s.0).to_string();
        if let Some(s) = picked_shape {
            c.ratio = shape_ratio(&s);
            shape = s;
        }
        if let Some(f) = picked_fit.and_then(|f| FITS.iter().find(|x| x.0 == f)) {
            c.fit = f.0;
        }
        // The part of the picture that shows; the tile beside the card follows live.
        if c.fit == "fill" && c.source.as_ref().is_some_and(|s| s.0 == "file") {
            y += 8.0;
            let rtl = cx.rtl;
            let rows: [(&str, &mut f32, f32, f32); 3] = [("frame.zoom", &mut c.zoom, 1.0, MAX_ZOOM), ("frame.moveX", &mut c.at.0, 0.0, 1.0), ("frame.moveY", &mut c.at.1, 0.0, 1.0)];
            for (i, (label, value, min, max)) in rows.into_iter().enumerate() {
                let lw = 104.0;
                ui.label(cx.t(label), small, 500, ui.at(r, 0.0, lw), lw, y + 13.0, Align::Start, text_c);
                let w = r[2] - lw - 14.0;
                // Across follows the picture, left to right in every language.
                if let Some(v) = ui.slider(40 + i as u64, [ui.at(r, lw + 7.0, w), y + 11.0, w, 4.0], (*value - min) / (max - min), accent, rtl && i == 0, 0.05) {
                    *value = min + v * (max - min);
                }
                y += 26.0;
            }
        }
        if c != before {
            self.config = Some(c.clone());
            self.unsaved = true;
        }
        if self.unsaved && !ui.input.down {
            self.unsaved = false;
            ui.act(Act::NoteSave(format!("media-frame:{}", cx.instance), frame_json(&c, &shape)));
        }
        y - r[1]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(player: &mut Media, input: &mut super::super::ui::Input, m: Value, expanded: bool) -> (Vec<Act>, bool, Vec<super::super::ui::A11y>) {
        use crate::ui::{paint::Painter, theme};
        struct MeasureText;
        impl Measure for MeasureText {
            fn measure(&mut self, s: &str, style: lucent_render::TextStyle) -> [f32; 2] {
                [s.chars().count() as f32 * style.size * 0.5, style.size]
            }
            fn has_icons(&self) -> bool { false }
        }
        let mut data = crate::widgets::Data::default();
        data.apply("media:state", m);
        let settings = lucent_core::storage::settings::Settings { show_lyrics: false, ..Default::default() };
        let cx = Cx {
            data: &data, settings: &settings, theme: &theme::theme("liquid-glass", "#007aff"),
            size: &theme::size("medium"), lang: lucent_core::i18n::Lang::En, rtl: false, now: chrono::Local::now(),
            instance: "media", card_radius: 12.0, icons: &Default::default(), pictures: &Default::default(),
        };
        let mut p = Painter::new(1.5, (340.0, 150.0));
        let mut acts = Vec::new();
        let mut measure = MeasureText;
        let mut ui = Ui::new(&mut p, &mut measure, input, &mut acts, &cx, 1.0);
        if expanded { player.expanded(&mut ui, [0.0, 0.0, 340.0, 150.0]); }
        else { player.tile(&mut ui, [0.0, 0.0, 312.0, 38.0], Span::Three); }
        let result = (ui.toggle_flyout, ui.take_a11y());
        drop(ui);
        input.end_frame();
        (acts, result.0, result.1)
    }

    fn session() -> Value {
        json!({"title":"Track", "artist":"Artist", "sourceApp":"Spotify.exe", "status":"Playing",
            "canNext":true, "canPrevious":true, "canSeek":true, "available":true, "durationMs":100000})
    }

    #[test]
    fn dock_buttons_dispatch_once_even_at_their_lower_edges() {
        use crate::dock::Button;
        let mut player = Media::default();
        let mut input = Default::default();
        let (_, _, controls) = frame(&mut player, &mut input, session(), false);
        for name in ["Next", "Spotify", "Previous", "Pause"] {
            let b = controls.iter().find(|c| c.name == name && c.role == accesskit::Role::Button).unwrap().rect;
            let at = (b[0] + b[2] * 0.5, b[1] + b[3] - 0.1);
            input.pointer_down(Button::Left, at);
            input.pointer_up(Button::Left, at);
            let (actions, toggle, _) = frame(&mut player, &mut input, session(), false);
            assert!(!toggle);
            assert!(matches!((name, actions.as_slice()),
                ("Spotify", [Act::ShowPlayer(_)]) | ("Next", [Act::Media(MediaCommand::Next)]) |
                ("Previous", [Act::Media(MediaCommand::Previous)]) | ("Pause", [Act::Media(MediaCommand::TogglePlayPause)])));
        }
    }

    #[test]
    fn scrubbing_across_playback_controls_never_opens_the_card_or_skips() {
        use crate::dock::Button;
        let mut player = Media::default();
        let mut input = super::super::ui::Input::default();
        input.pointer_down(Button::Left, (65.0, 34.0));
        let (acts, toggle, _) = frame(&mut player, &mut input, session(), false);
        assert!(acts.is_empty() && !toggle);
        input.cursor = (264.0, 19.0);
        assert!(frame(&mut player, &mut input, session(), false).0.is_empty());
        input.pointer_up(Button::Left, input.cursor);
        let (acts, toggle, _) = frame(&mut player, &mut input, session(), false);
        assert!(matches!(acts.as_slice(), [Act::Seek(100000)]));
        assert!(!toggle);
    }

    #[test]
    fn expanded_seek_previews_time_and_cancels_when_song_changes() {
        use crate::dock::Button;
        let mut input = super::super::ui::Input::default();
        let mut player = Media::default();
        input.pointer_down(Button::Left, (170.0, 86.0));
        let (acts, _, nodes) = frame(&mut player, &mut input, session(), true);
        assert!(acts.is_empty());
        assert!(nodes.iter().any(|c| c.name == "00:50"));
        let mut next = session();
        next["title"] = json!("Another track");
        input.pointer_up(Button::Left, (220.0, 86.0));
        let (acts, toggle, _) = frame(&mut player, &mut input, next, true);
        assert!(acts.is_empty() && !toggle);
    }

    #[test]
    fn focused_slider_steps_and_drops_a_pending_seek_on_track_change() {
        let mut input = super::super::ui::Input::default();
        let mut player = Media::default();
        let (_, _, nodes) = frame(&mut player, &mut input, session(), true);
        let slider = nodes.iter().find(|c| c.role == accesskit::Role::Slider).unwrap();
        assert_eq!(slider.name, "Playback position");
        input.kb_focus = slider.stop;
        input.kb_step = 1.0;
        let (acts, toggle, _) = frame(&mut player, &mut input, session(), true);
        assert!(matches!(acts.as_slice(), [Act::Seek(5000)]) && !toggle);
        let mut next = session();
        next["title"] = json!("Another track");
        assert_eq!(player.position(&next), 0);
    }

    #[test]
    fn unavailable_actions_never_dispatch_or_expand() {
        use crate::dock::Button;
        let mut input = super::super::ui::Input::default();
        let mut player = Media::default();
        let mut m = session();
        m["canSeek"] = json!(false);
        m["canNext"] = json!(false);
        for p in [(220.0, 124.0), (170.0, 86.0)] {
            input.pointer_down(Button::Left, p);
            input.pointer_up(Button::Left, p);
            let (acts, toggle, _) = frame(&mut player, &mut input, m.clone(), true);
            assert!(acts.is_empty() && !toggle);
        }
    }

    #[test]
    fn source_names_and_mixer_keys_match_the_webview() {
        assert_eq!(exe_key("Spotify.exe"), "spotify");
        assert_eq!(exe_key("SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify"), "spotify");
        assert_eq!(exe_key(r"C:\Apps\MSEdge.exe"), "msedge");
        assert_eq!(source_name("Spotify.exe"), "Spotify");
        assert_eq!(source_name("spotifast.exe"), "Spotifast");
        assert_eq!(source_name("Microsoft.ZuneMusic_8wekyb3d8bbwe!Microsoft.ZuneMusic"), "Media Player");
        assert_eq!(source_name("Deezer.62021768415AF_q7m17pa7q8kj0!Deezer.Music"), "Deezer");
        assert_eq!(source_name("Vlc.exe"), "Vlc");
        assert!(same_app(&exe_key("com.hkamori.liner"), &exe_key("Liner.exe")));
        assert!(same_app("spotify", "spotify") && !same_app("spotify", "") && !same_app("com.a.b", "a"));
    }

    #[test]
    fn the_live_position_runs_only_while_playing() {
        let m = json!({ "status": "Playing", "positionMs": 1000, "positionAt": 10_000, "durationMs": 5000 });
        assert_eq!(live_position(&m, 12_000), 3000);
        assert_eq!(live_position(&m, 99_000), 5000, "capped at the duration");
        let p = json!({ "status": "Paused", "positionMs": 1000, "positionAt": 10_000, "durationMs": 5000 });
        assert_eq!(live_position(&p, 12_000), 1000);
    }

    #[test]
    fn a_frame_shows_the_part_of_the_picture_asked_for() {
        use crate::widgets::ui::crop_picture;
        // A picture twice as wide as high, on the middle band of its square layer, in a square frame.
        let b = [0.0, 0.25, 1.0, 0.75];
        let r = [0.0, 0.0, 60.0, 60.0];
        assert_eq!(crop_picture(r, b, 1.0, (0.5, 0.5)), [0.25, 0.25, 0.75, 0.75], "centred, full height");
        assert_eq!(crop_picture(r, b, 1.0, (0.0, 1.0)), [0.0, 0.25, 0.5, 0.75], "left end; nothing left over down");
        assert_eq!(crop_picture(r, b, 2.0, (1.0, 1.0)), [0.75, 0.5, 1.0, 0.75], "twice closer, bottom right corner");
    }

    #[test]
    fn frame_notes_round_trip() {
        let c = parse_frame(r#"{"source":{"kind":"file","name":"frame-1.gif"},"fit":"contain","shape":"wide"}"#);
        assert_eq!(c.source, Some(("file".into(), "frame-1.gif".into())));
        assert!(c.fit == "contain" && (c.ratio - 16.0 / 9.0).abs() < 1e-6);
        assert_eq!(parse_frame(&frame_json(&c, "wide")), c);
        assert_eq!(parse_frame("{bad"), FrameConfig::default());
        let fill = FrameConfig { fit: "fill", zoom: 2.5, at: (0.25, 1.0), ..c };
        assert_eq!(parse_frame(&frame_json(&fill, "wide")), fill);
        assert_eq!(parse_frame(r#"{"fit":"fill","zoom":99,"x":-3}"#), FrameConfig { fit: "fill", zoom: MAX_ZOOM, at: (0.0, 0.5), ..FrameConfig::default() });
        assert_eq!(parse_frame(r#"{"fit":"cover"}"#).fit, "cover", "frames saved by an older version look the same");
        assert_eq!(parse_frame(r#"{"source":null,"ratio":40}"#).ratio, FRAME_MAX_RATIO);
    }
}
