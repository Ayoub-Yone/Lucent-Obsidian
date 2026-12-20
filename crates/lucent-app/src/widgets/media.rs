//! Media controller (MediaController.tsx) and Image Frame (MediaFrameWidget.tsx).
//!
//! Media: SMTC `media:state` (pushed by the core, no polling). The cover is a picture layer (data URL decoded off
//! the UI thread); transport and the seek bar keep left-to-right order in Arabic too. The wheel over the tile sets
//! the playing app's own mixer volume. The tile redraws on its own only while a seek bar is shown and playing.

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::time::Instant;

use lucent_core::win32::media_smtc::MediaCommand;
use lucent_render::Quad;
use serde_json::{Value, json};

use super::audio::{APP_ROW, Pending, resolve, wheel_step};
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
fn source_name(aumid: &str) -> String {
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

/// Small « open the app that plays » button in the corner `b` (bar tile, floating player).
pub(crate) fn open_source(ui: &mut Ui, b: [f32; 4], m: &Value, color: lucent_render::Rgba) {
    let aumid = text(m, "sourceApp");
    if aumid.is_empty() {
        return;
    }
    if ui.icon_button(b, '\u{E8A7}', 10.0, color, None) {
        ui.act(Act::ShowPlayer(aumid.to_string()));
    }
}

pub(crate) fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// Position now: the player's last report advanced by the time spent playing since (`livePosition`).
pub(crate) fn live_position(m: &Value, now: i64) -> i64 {
    let dur = num(m, "durationMs").unwrap_or(0.0) as i64;
    let at = num(m, "positionAt").unwrap_or(0.0) as i64;
    let playing = text(m, "status") == "Playing";
    let rate = num(m, "playbackRate").filter(|r| r.is_finite() && *r > 0.0).unwrap_or(1.0);
    let elapsed = if playing && at > 0 { (((now - at).max(0) as f64) * rate).round() as i64 } else { 0 };
    let pos = (num(m, "positionMs").unwrap_or(0.0) as i64 + elapsed).max(0);
    if dur > 0 { pos.min(dur) } else { pos }
}

/// Suppress small backward SMTC timeline jitter (`<= 450 ms`) while playing on the same track so
/// lyric line transitions never bounce backwards and forwards across a timestamp boundary.
pub(crate) fn stabilize_lyric_pos(state: &mut (String, i64), track_key: &str, raw_pos: i64, playing: bool, allow_backward: bool) -> i64 {
    const JITTER_TOLERANCE_MS: i64 = 450;
    let pos = raw_pos.max(0);
    if playing && !allow_backward && state.0 == track_key && pos < state.1 && state.1 - pos <= JITTER_TOLERANCE_MS {
        return state.1;
    }
    if state.0 != track_key {
        state.0.clear();
        state.0.push_str(track_key);
    }
    state.1 = pos;
    pos
}

#[derive(Default)]
pub(crate) struct Media {
    /// A seek the player has not reported back yet: (target ms, when, reported pos, reported at).
    held: Option<(i64, Instant, i64, i64)>,
    last_wheel: Option<Instant>,
    /// The source app's volume after the last wheel notch, and the badge's deadline.
    app_volume: Option<(u32, Pending)>,
    badge_until: Option<Instant>,
    /// The track lyrics were last asked for (`lyrics_key`), and a brief wait for `durationMs` on track switch.
    asked: String,
    /// The large player shows every app's own volume instead (its speaker button), and the levels asked there.
    mixer: bool,
    levels: HashMap<u32, Pending>,
    asked_wait: Option<(String, Instant)>,
    lyrics_cache: (String, usize, Vec<(i64, String)>),
    lyric_pos: (String, i64),
    show_lyrics_drawer: bool,
    last_lyric_idx: Option<usize>,
    cur_thumb: String,
    cur_thumb_key: String,
    prev_thumb: Option<(String, String, Instant)>,
}

impl Media {
    fn sync_thumb(&mut self, thumb: &str, key_fn: &impl Fn(&str) -> String) {
        if thumb != self.cur_thumb {
            if !self.cur_thumb.is_empty() && !thumb.is_empty() {
                let prev = std::mem::take(&mut self.cur_thumb);
                let prev_key = std::mem::take(&mut self.cur_thumb_key);
                self.prev_thumb = Some((prev_key, prev, Instant::now()));
            }
            self.cur_thumb = thumb.to_string();
            self.cur_thumb_key = if thumb.is_empty() { String::new() } else { key_fn(thumb) };
        } else if self.cur_thumb_key.is_empty() && !thumb.is_empty() {
            self.cur_thumb_key = key_fn(thumb);
        }
    }

    /// Album cover with a 300 ms crossfade on track change.
    fn paint_cover(&mut self, ui: &mut Ui, r: [f32; 4], radius: f32, thumb: &str, key_fn: impl Fn(&str) -> String) -> bool {
        self.sync_thumb(thumb, &key_fn);
        if thumb.is_empty() {
            return false;
        }
        let ok = ui.picture(&self.cur_thumb_key, thumb, r, true, radius);
        if ok {
            if let Some((prev_key, prev, at)) = self.prev_thumb.clone() {
                let t = at.elapsed().as_secs_f32() / 0.30;
                if t < 1.0 && !crate::motion::reduced() {
                    let fade = (1.0 - t).powi(2);
                    ui.picture_alpha(&prev_key, &prev, r, true, radius, fade);
                    ui.moving = true;
                } else {
                    self.prev_thumb = None;
                }
            }
        }
        ok
    }

    /// Request synced lyrics for `m` once per track and cache the parsed lines.
    fn sync_lyrics(&mut self, ui: &mut Ui, m: &Value) -> bool {
        let key = lyrics_key(text(m, "artist"), text(m, "title"));
        if key != self.asked {
            let dur_ms = num(m, "durationMs").unwrap_or(0.0).round() as i64;
            // MediaProperties often arrives ahead of TimelineProperties; wait briefly for `durationMs` so LRCLIB picks the matching cut.
            let ready = if dur_ms > 0 {
                true
            } else {
                let since = match &self.asked_wait {
                    Some((k, at)) if *k == key => *at,
                    _ => {
                        let now = Instant::now();
                        self.asked_wait = Some((key.clone(), now));
                        now
                    }
                };
                if since.elapsed().as_millis() >= 300 {
                    true
                } else {
                    ui.wake_in(0.08);
                    false
                }
            };
            if ready {
                self.asked = key.clone();
                self.asked_wait = None;
                self.last_lyric_idx = None;
                self.lyric_pos = (key.clone(), 0);
                self.held = None;
                ui.act(Act::Lyrics(text(m, "artist").into(), text(m, "title").into(), text(m, "album").into(), dur_ms, text(m, "sourceApp").into()));
            }
        }
        let ly = ui.cx.data.get("lyrics");
        if ly.get("key").and_then(Value::as_str) != Some(key.as_str()) {
            return false;
        }
        let raw_len = ly.get("lines").and_then(Value::as_array).map_or(0, Vec::len);
        if self.lyrics_cache.0 != key || self.lyrics_cache.1 != raw_len {
            let parsed: Vec<(i64, String)> = ly.get("lines").and_then(|l| serde_json::from_value(l.clone()).ok()).unwrap_or_default();
            self.lyrics_cache = (key, raw_len, parsed);
        }
        !self.lyrics_cache.2.is_empty()
    }

    fn position(&mut self, m: &Value) -> i64 {
        let now = now_ms();
        let rep_pos = num(m, "positionMs").unwrap_or(0.0) as i64;
        let rep_at = num(m, "positionAt").unwrap_or(0.0) as i64;
        let playing = text(m, "status") == "Playing";
        let dur = num(m, "durationMs").unwrap_or(0.0) as i64;
        let rate = num(m, "playbackRate").filter(|r| r.is_finite() && *r > 0.0).unwrap_or(1.0);
        match self.held {
            Some((ms, at, hp, ha)) if hp == rep_pos && ha == rep_at && at.elapsed().as_millis() < 2500 => {
                let elapsed = if playing { (at.elapsed().as_secs_f64() * 1000.0 * rate).round() as i64 } else { 0 };
                let pos = (ms + elapsed).max(0);
                if dur > 0 { pos.min(dur) } else { pos }
            }
            _ => {
                self.held = None;
                live_position(m, now)
            }
        }
    }

    /// The seek bar along `r`: a click seeks there (never mirrored). `controls`: buttons a short tile draws over the
    /// bar's hit area; a press on them is theirs alone. Returns `(shown_position_ms, pointer_hit_seek)`.
    fn seek_bar(&mut self, ui: &mut Ui, r: [f32; 4], controls: [f32; 4], m: &Value, preview_pill: bool) -> (i64, bool) {
        let dur = num(m, "durationMs").unwrap_or(0.0) as i64;
        let pos = self.position(m);
        let hit = [r[0], r[1] - 5.0, r[2], r[3] + 8.0];
        let over_controls = crate::widgets::ui::inside(controls, ui.input.cursor);
        let hover = ui.hovered(hit) && !over_controls;
        // Pressed on the bar, the pointer is the bar's: the card / dock never moves with it. Scrubs while held, seeks
        // on release.
        let id = ui.id(0x5ee6);
        if ui.press_in(hit, crate::dock::Button::Left) && !ui.input.press.is_some_and(|(x, y, _)| crate::widgets::ui::inside(controls, (x, y))) {
            ui.input.active = Some(id);
        }
        let scrub = (ui.input.active == Some(id)).then(|| ((ui.input.cursor.0 - r[0]) / r[2].max(1.0)).clamp(0.0, 1.0));
        if let Some(frac) = scrub {
            if ui.input.down {
                ui.moving = true;
            } else {
                let target = (frac as f64 * dur as f64) as i64;
                self.held = Some((target, Instant::now(), num(m, "positionMs").unwrap_or(0.0) as i64, num(m, "positionAt").unwrap_or(0.0) as i64));
                ui.act(Act::Seek(target));
            }
        }
        let active = scrub.is_some() || hover;
        let frac = scrub.unwrap_or(if dur > 0 { pos as f32 / dur as f32 } else { 0.0 });
        let accent = ui.t().accent;
        let cy = r[1] + r[3] * 0.5;
        let bar_h = if active { (r[3] + 1.5).min(5.0) } else { r[3] };
        let bar_r = [r[0], cy - bar_h * 0.5, r[2], bar_h];
        ui.progress_ltr(bar_r, frac, accent);
        if active && dur > 0 {
            let kx = bar_r[0] + bar_r[2] * frac.clamp(0.0, 1.0);
            let k = (bar_h + 5.0).clamp(7.0, 11.0);
            ui.quad(Quad::new(kx - k * 0.65, cy - k * 0.65, k * 1.3, k * 1.3, with_alpha(accent, 0.35)).radius(k * 0.65).soft(3.0));
            ui.quad(Quad::new(kx - k * 0.5, cy - k * 0.5, k, k, [1.0; 4]).radius(k * 0.5));
            if preview_pill {
                let hfrac = scrub.unwrap_or(((ui.input.cursor.0 - r[0]) / r[2].max(1.0)).clamp(0.0, 1.0));
                let preview_ms = (hfrac as f64 * dur as f64) / 1000.0;
                let lbl = format::clock(preview_ms);
                let pw = ui.measure(&lbl, 10.0, 600) + 10.0;
                let ph = 18.0;
                let px = (r[0] + r[2] * hfrac - pw * 0.5).clamp(r[0], (r[0] + r[2] - pw).max(r[0]));
                let py = cy - ph - 8.0;
                let theme = ui.cx.theme;
                ui.quad(Quad::new(px, py, pw, ph, theme.menu).radius(6.0).border(1.0, theme.border));
                ui.label_ltr(&lbl, 10.0, 600, px, pw, py + ph * 0.5, Align::Center, theme.text);
            }
        }
        (scrub.map_or(pos, |f| (f as f64 * dur as f64) as i64), active)
    }

    /// Middle-click on the media tile: mute/unmute the playing app in the mixer (or toggle play/pause if absent).
    fn middle_click(&mut self, ui: &mut Ui, r: [f32; 4], m: &Value) {
        if !flag(m, "available") || !ui.clicked_with(r, crate::dock::Button::Middle) {
            return;
        }
        let key = exe_key(text(m, "sourceApp"));
        let mixer = ui.cx.data.get("mixer");
        if let Some(app) = mixer.as_array().into_iter().flatten().find(|a| !flag(a, "isSystem") && same_app(&key, &exe_key(text(a, "exe")))) {
            let pid = num(app, "pid").unwrap_or(0.0) as u32;
            ui.act(Act::AppMute(pid, !flag(app, "muted")));
        } else {
            ui.act(Act::Poke(Need::Mixer));
            ui.act(Act::Media(MediaCommand::TogglePlayPause));
        }
    }

    /// Wheel over the tile: the source app's own mixer volume, with a short « Spotify 45% » badge.
    /// The wheel over `r` sets the playing app's own volume (its mixer session). True: it took a notch.
    pub(crate) fn wheel(&mut self, ui: &mut Ui, r: [f32; 4], m: &Value) -> bool {
        let lines = ui.wheel(r);
        if lines == 0.0 || !flag(m, "available") {
            return false;
        }
        let key = exe_key(text(m, "sourceApp"));
        let mixer = ui.cx.data.get("mixer");
        let Some(app) = mixer.as_array().into_iter().flatten().find(|a| !flag(a, "isSystem") && same_app(&key, &exe_key(text(a, "exe")))) else {
            // Not read yet (or the player is not in the mixer): ask, the next notch finds it.
            ui.act(Act::Poke(Need::Mixer));
            return true;
        };
        let pid = num(app, "pid").unwrap_or(0.0) as u32;
        let real = num(app, "volume");
        let mut pending = self.app_volume.map(|(_, p)| p).filter(|_| self.app_volume.is_some_and(|(p, _)| p == pid));
        let current = resolve(&mut pending, real, 2.0).unwrap_or(0.0);
        let v = (current + wheel_step(lines, &mut self.last_wheel, ui.cx.settings.volume_step) as f64).clamp(0.0, 100.0);
        self.app_volume = Some((pid, Pending { value: v, at: Instant::now() }));
        self.badge_until = Some(Instant::now() + std::time::Duration::from_millis(1200));
        ui.act(Act::AppVolume(pid, v as u32));
        true
    }

    /// The level the wheel just asked for, while its badge shows.
    pub(crate) fn level(&self) -> Option<f64> {
        self.badge_until.filter(|u| Instant::now() < *u).and(self.app_volume.map(|(_, p)| p.value))
    }

    /// Every app's own volume in the large player's place; its speaker, lit, goes back to the player.
    fn mixer_view(&mut self, ui: &mut Ui, r: [f32; 4]) {
        let cx = ui.cx;
        let pad = 14.0;
        let hy = r[1] + pad + 8.0;
        let w = r[2] - 2.0 * pad - 34.0;
        ui.label(&cx.t("volume.apps").to_uppercase(), cx.size.small - 1.0, 600, ui.at(r, pad, w), w, hy, Align::Start, cx.theme.faint);
        if ui.icon_button([ui.at(r, r[2] - pad - 30.0, 30.0), hy - 15.0, 30.0, 30.0], glyph::VOLUME[3], 14.0, cx.theme.text, Some(cx.theme.card_hover)) {
            self.mixer = false;
        }
        let apps = cx.data.get("mixer");
        let apps = apps.as_array().map_or(&[][..], Vec::as_slice);
        let top = hy + 18.0;
        if apps.is_empty() {
            ui.label(cx.t("volume.noApps"), cx.size.small, 400, ui.at(r, pad, r[2] - 2.0 * pad), r[2] - 2.0 * pad, top + 12.0, Align::Start, cx.theme.muted);
        }
        // Whole rows only, the rest scrolls.
        let rows = ((r[1] + r[3] - top - 4.0) / APP_ROW).floor().max(1.0) * APP_ROW;
        super::audio::app_rows(ui, [r[0] + pad - 4.0, top, r[2] - 2.0 * pad + 8.0, rows], apps, &mut self.levels, 3);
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

    /// Prev / play / next, left to right whatever the language, the group at the reading end. `reserve` is the room
    /// kept past the group for the open-app button. True: one was hit.
    fn transport(&mut self, ui: &mut Ui, r: [f32; 4], m: &Value, full: bool, on_cover: bool, reserve: f32) -> bool {
        let playing = text(m, "status") == "Playing";
        let cy = r[1] + r[3] / 2.0;
        let (small_b, play_b, gap, end) = controls(r[3]);
        let w = if full { small_b * 2.0 + play_b + gap * 2.0 } else { play_b };
        let x0 = ui.at(r, r[2] - end - reserve - w, w);
        let ink = if on_cover { [1.0; 4] } else { ui.t().text };
        let faint = with_alpha(ink, 0.3);
        let mut hit = false;
        let mut x = x0;
        if full {
            let can = flag(m, "canPrevious");
            if ui.icon_button([x, cy - small_b / 2.0, small_b, small_b], glyph::PREV, small_b * 0.5, if can { ui.media_ink(ink) } else { faint }, None) && can {
                ui.act(Act::Media(MediaCommand::Previous));
                hit = true;
            }
            x += small_b + gap;
        }
        // « Mode Legacy »: the 2.x play button, white on an accent disc.
        let legacy = ui.cx.settings.legacy_mode;
        if legacy {
            let accent = ui.t().accent;
            ui.quad(Quad::new(x, cy - play_b / 2.0, play_b, play_b, accent).radius(play_b / 2.0));
        }
        let play_ink = if legacy { [1.0; 4] } else { ui.media_ink(ink) };
        if ui.icon_button([x, cy - play_b / 2.0, play_b, play_b], if playing { glyph::PAUSE } else { glyph::PLAY }, play_b * if legacy { 0.46 } else { 0.5 }, play_ink, None) {
            ui.act(Act::Media(MediaCommand::TogglePlayPause));
            hit = true;
        }
        x += play_b + gap;
        if full {
            let can = flag(m, "canNext");
            if ui.icon_button([x, cy - small_b / 2.0, small_b, small_b], glyph::NEXT, small_b * 0.5, if can { ui.media_ink(ink) } else { faint }, None) && can {
                ui.act(Act::Media(MediaCommand::Next));
                hit = true;
            }
        }
        hit
    }
}

/// Transport sizes for a tile `h` px tall: small button, play button, gap, end margin. They follow the tile so the
/// controls stay inside a short one — a 30 px bar makes a 24 px tile, where 24/28 px buttons touched the edges.
fn controls(h: f32) -> (f32, f32, f32, f32) {
    let play = (h * 0.74).clamp(14.0, 28.0);
    let small = play * 0.86;
    let gap = play * 0.28;
    let end = (h * 0.21).min(8.0);
    (small, play, gap, end)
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
        if self.mixer {
            self.mixer_view(ui, r);
            return true;
        }
        let cx = ui.cx;
        let m = cx.data.get("media:state");
        let (text_c, muted) = (cx.theme.text, cx.theme.muted);
        // No card of its own: the window behind it (island backdrop, pinned glass) is the background.
        let card_click = ui.clicked(r);
        let pad = 14.0;
        let side = 64.0;
        let art = [ui.at(r, pad, side), r[1] + pad, side, side];
        let thumb = text(m, "thumbnail");
        ui.quad(Quad::new(art[0], art[1], side, side, cx.theme.card_hover).radius(12.0));
        // The floating player's own key: the one its small card already loaded.
        if !self.paint_cover(ui, art, 12.0, thumb, crate::island::cover_key) {
            ui.music_note(art, text_c);
        }
        let tx = pad + side + 12.0;
        let tw = r[2] - tx - pad;
        let title = match text(m, "title") {
            "" => cx.t("media.notPlaying"),
            t => t,
        };
        let second = match text(m, "artist") {
            "" => source_name(text(m, "sourceApp")),
            a => a.to_string(),
        };
        ui.label(title, 15.0, 700, ui.at(r, tx, tw), tw, art[1] + 20.0, Align::Start, text_c);
        ui.label(&second, 12.0, 400, ui.at(r, tx, tw), tw, art[1] + 40.0, Align::Start, muted);
        // Seek bar with both times, then the transport centred under it.
        let sy = art[1] + side + 14.0;
        let seek = [r[0] + pad, sy, r[2] - 2.0 * pad, 4.0];
        let dur = num(m, "durationMs").unwrap_or(0.0);
        let mut on_seek = false;
        if dur > 0.0 {
            let pos = if flag(m, "canSeek") {
                let (p, hit_seek) = self.seek_bar(ui, seek, [0.0; 4], m, true);
                on_seek = hit_seek;
                p
            } else {
                let p = self.position(m);
                ui.progress_ltr(seek, (p as f32 / dur as f32).clamp(0.0, 1.0), ui.t().accent);
                p
            };
            ui.label_ltr(&format::clock(pos as f64 / 1000.0), 10.5, 500, seek[0], seek[2], sy + 14.0, Align::Start, muted);
            ui.label_ltr(&format::clock(dur / 1000.0), 10.5, 500, seek[0], seek[2], sy + 14.0, Align::End, muted);
        }
        let ty = r[1] + r[3] - 26.0;
        let mid = r[0] + r[2] / 2.0;
        let ink = ui.media_ink(text_c);
        let playing = text(m, "status") == "Playing";
        let mut hit = false;
        if ui.icon_button([mid - 66.0, ty - 16.0, 32.0, 32.0], glyph::PREV, 15.0, ink, None) {
            ui.act(Act::Media(MediaCommand::Previous));
            hit = true;
        }
        if ui.icon_button([mid - 20.0, ty - 20.0, 40.0, 40.0], if playing { glyph::PAUSE } else { glyph::PLAY }, 20.0, ink, None) {
            ui.act(Act::Media(MediaCommand::TogglePlayPause));
            hit = true;
        }
        if ui.icon_button([mid + 34.0, ty - 16.0, 32.0, 32.0], glyph::NEXT, 15.0, ink, None) {
            ui.act(Act::Media(MediaCommand::Next));
            hit = true;
        }
        // The speaker at the reading end: every app's own volume, in this card.
        if ui.icon_button([ui.at(r, r[2] - pad - 30.0, 30.0), ty - 15.0, 30.0, 30.0], glyph::VOLUME[3], 14.0, muted, None) {
            self.mixer = true;
            ui.act(Act::Poke(Need::Mixer));
            hit = true;
        }
        self.wheel(ui, r, m);
        self.middle_click(ui, r, m);
        self.badge(ui, r, m);
        on_seek |= ui.hovered([seek[0], seek[1] - 8.0, seek[2], 20.0]);
        if card_click && !hit && !on_seek {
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
        let backdrop = ui.backdrop_cover && !thumb.is_empty();
        let on_cover = backdrop || (full && self.paint_cover(ui, r, cx.card_radius, thumb, |s| hash_key("cover", s)));
        if on_cover && !backdrop {
            // `.lb-cover-scrim`: keeps white text readable over any cover.
            ui.quad(Quad::new(r[0], r[1], r[2], r[3], [0.0; 4]).radius(cx.card_radius).ramp(1.0, [0.0, 0.55, 1.0], [[0.0, 0.0, 0.0, 0.62], [0.0, 0.0, 0.0, 0.42], [0.0, 0.0, 0.0, 0.3]]));
        } else {
            ui.quad(Quad::new(art[0], art[1], art[2], art[3], cx.theme.card_hover).radius(inner_radius));
            if !self.paint_cover(ui, art, inner_radius, thumb, |s| hash_key("cover", s)) {
                ui.music_note(art, text_c);
            }
        }
        let (ink, ink2) = if on_cover { ([1.0; 4], [1.0, 1.0, 1.0, 0.72]) } else { (text_c, muted_c) };
        // Transport and the open-app button scale with the tile; the open button gets a slot of its own at the
        // reading end instead of a corner box painted over the next button. It only shows under the pointer.
        let (small_b, play_b, gap, end) = controls(r[3]);
        let open_b = (small_b * 2.0 / 3.0).max(12.0);
        let open_w = if text(m, "sourceApp").is_empty() { 0.0 } else { open_b + gap };
        let corner = [ui.at(r, r[2] - end - open_b, open_b), cy - open_b / 2.0, open_b, open_b];
        let mut hit = self.transport(ui, r, m, full, on_cover, open_w) | ui.hovered(corner);
        if ui.hovered(r) {
            open_source(ui, corner, m, ui.media_ink(ink));
        }
        let x = if on_cover { 12.0 } else { art_side + 12.0 };
        let controls_w = (if full { small_b * 2.0 + play_b + gap * 2.0 } else { play_b }) + open_w;
        let tw = end + controls_w + 4.0;
        let w = (r[2] - x - tw).max(10.0);
        let second = match text(m, "artist") {
            "" => source_name(text(m, "sourceApp")),
            a => a.to_string(),
        };
        let text_bottom = if seek { seek_y - (small * 0.18).max(1.0) } else { r[1] + r[3] };
        let (title_cy, second_cy) = lines(font, small, true, text_bottom);
        ui.label(text(m, "title"), font, 600, ui.at(r, x, w), w, title_cy, Align::Start, ink);
        // A wide tile shows the sung line in place of the artist (same LRCLIB lines as the floating player).
        let mut line = None;
        if (full || ui.dock_lyric.is_some()) && cx.settings.show_lyrics && self.sync_lyrics(ui, m) {
            let raw_pos = self.position(m);
            let playing = text(m, "status") == "Playing";
            let pos = stabilize_lyric_pos(&mut self.lyric_pos, &self.lyrics_cache.0, raw_pos, playing, self.held.is_some());
            let lines = &self.lyrics_cache.2;
            let i = lucent_core::providers::lyrics::current(lines, pos);
            let next = lines.get(i.map_or(0, |i| i + 1)).map(|n| n.0);
            if let (Some(n), true) = (next, playing) {
                ui.wake_in(((n - pos).max(1) as f32) / 1000.0);
            }
            // The line lit whole once it starts; a line wider than the tile scrolls over its time (`progress`).
            let p = i.map_or(0.0, |i| lucent_core::providers::lyrics::progress(lines, i, pos));
            let sung_line = i.map(|i| lines[i].1.clone()).filter(|t| !t.trim().is_empty());
            if ui.dock_lyric.is_some() {
                let lyric_font = cx.size.font.clamp(12.0, 18.0);
                let dock_entry = if let Some(l) = sung_line {
                    let dur_ms = num(m, "durationMs").unwrap_or(0.0) as i64;
                    let dock_p = i.map_or(p, |idx| {
                        lucent_core::providers::lyrics::line_pixel_progress(lines, idx, pos, dur_ms, |t, end| ui.measure_prefix(t, end, lyric_font, 600))
                    });
                    Some((l, dock_p, playing, false))
                } else if playing {
                    // Instrumental gap before the next sung line.
                    let next_non_empty = lines.iter().skip(i.map_or(0, |idx| idx + 1)).find(|(_, s)| !s.trim().is_empty());
                    next_non_empty.map(|(next_ms, _)| {
                        let gap_start = i.map_or(0, |idx| lines[idx].0);
                        let span_ms = (next_ms - gap_start).max(1);
                        let gap_p = ((pos - gap_start) as f32 / span_ms as f32).clamp(0.0, 1.0);
                        ("• • •".into(), gap_p, true, true)
                    })
                } else {
                    None
                };
                if let Some((text, progress, playing, dots)) = dock_entry {
                    if let Some(slot) = &mut ui.dock_lyric {
                        slot.get_or_insert(super::DockLyric {
                            center: r[0] + r[2] / 2.0,
                            text,
                            progress,
                            playing,
                        });
                    }
                    if dots {
                        ui.wake_in(1.0 / 30.0);
                    }
                }
            } else {
                let t = i.map_or(0.0, |idx| {
                    lucent_core::providers::lyrics::sung_pixel(lines, idx, pos, |t, end| ui.measure_prefix(t, end, small, 700))
                });
                if sung_line.is_some() && t < 1.0 && playing {
                    ui.wake_in(1.0 / 60.0);
                }
                // The ♪ of an instrumental gap is not sung: drawn whole.
                line = Some(match sung_line {
                    Some(l) => (l, t, p),
                    None => ("♪".into(), 1.0, 1.0),
                });
            }
        }
        match line {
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
        if seek {
            let inset = cx.card_radius.min(14.0);
            let controls = [ui.at(r, r[2] - end - controls_w, controls_w), cy - play_b / 2.0, controls_w, play_b];
            let (_, seek_hit) = self.seek_bar(ui, [r[0] + inset, seek_y, r[2] - 2.0 * inset, bar_h], controls, m, false);
            hit |= seek_hit;
        }
        self.wheel(ui, r, m);
        self.middle_click(ui, r, m);
        self.badge(ui, r, m);
        if card_click && !hit {
            ui.toggle_flyout = true;
        }
    }

    fn flyout_width(&self, _cx: &Cx) -> Option<f32> {
        Some(280.0)
    }

    fn flyout(&mut self, ui: &mut Ui, r: [f32; 4]) -> f32 {
        let cx = ui.cx;
        let m = cx.data.get("media:state");
        let (text_c, muted_c, track, hover, accent) = (cx.theme.text, cx.theme.muted, cx.theme.track, cx.theme.card_hover, cx.theme.accent);
        let (font, small) = (cx.size.font, cx.size.small);
        let mut y = r[1];

        let sessions = m.get("sessions").and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
        if sessions.len() > 1 {
            let shown = sessions.len().min(4);
            let gap = 5.0;
            let pill_w = ((r[2] - gap * (shown - 1) as f32) / shown as f32).max(40.0);
            let pill_h = 24.0;
            for (idx, s) in sessions.iter().take(shown).enumerate() {
                let aumid = match text(s, "aumid") {
                    "" => text(s, "sourceApp"),
                    v => v,
                };
                let active = flag(s, "active");
                let is_playing = text(s, "status") == "Playing";
                let pr = [ui.at(r, idx as f32 * (pill_w + gap), pill_w), y, pill_w, pill_h];
                let bg = if active {
                    with_alpha(accent, 0.24)
                } else if ui.hovered(pr) {
                    hover
                } else {
                    track
                };
                let border = if active { with_alpha(accent, 0.65) } else { [0.0; 4] };
                ui.quad(Quad::new(pr[0], pr[1], pr[2], pr[3], bg).radius(8.0).border(1.0, border));
                let dot_pad = if is_playing {
                    let dx = ui.at(pr, 7.0, 5.0);
                    ui.quad(Quad::new(dx, pr[1] + pill_h * 0.5 - 2.5, 5.0, 5.0, if active { accent } else { super::ui::GREEN }).radius(2.5));
                    14.0
                } else {
                    6.0
                };
                let name = source_name(aumid);
                let lbl = if name.is_empty() { "Media".to_string() } else { name };
                ui.label(&lbl, 11.0, if active { 600 } else { 400 }, ui.at(pr, dot_pad, pr[2] - dot_pad - 5.0), pr[2] - dot_pad - 5.0, pr[1] + pill_h * 0.5, Align::Start, if active { text_c } else { muted_c });
                if ui.clicked(pr) && !active && !aumid.is_empty() {
                    ui.act(Act::SelectMediaSession(Some(aumid.to_string())));
                }
            }
            y += pill_h + 10.0;
        }

        let side = if self.show_lyrics_drawer { (r[2] * 0.56).round() } else { r[2] };
        let art_x = r[0] + (r[2] - side) * 0.5;
        let art_r = [art_x, y, side, side];
        // « Ambiance Musique »: the cover's own colour glows under it.
        if let Some(c) = cx.data.get("ambient:palette").get(0).and_then(|c| serde_json::from_value::<[f32; 3]>(c.clone()).ok()) {
            ui.quad(Quad::new(art_x + 8.0, y + 14.0, side - 16.0, side - 8.0, [c[0], c[1], c[2], 0.55]).radius(18.0).soft(22.0));
        }
        ui.quad(Quad::new(art_x, y, side, side, hover).radius(12.0));
        let thumb = text(m, "thumbnail");
        if !self.paint_cover(ui, art_r, 12.0, thumb, |s| hash_key("cover", s)) {
            ui.music_note(art_r, text_c);
        }
        self.wheel(ui, art_r, m);
        self.badge(ui, art_r, m);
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
            let (pos, _) = self.seek_bar(ui, [r[0], y, r[2], 4.0], [0.0; 4], m, true);
            let dur = num(m, "durationMs").unwrap_or(0.0) as i64;
            y += 14.0;
            ui.label_ltr(&format::clock(pos as f64 / 1000.0), small, 500, r[0], r[2], y, Align::Start, muted_c);
            ui.label_ltr(&format::clock(dur as f64 / 1000.0), small, 500, r[0], r[2], y, Align::End, muted_c);
            y += 14.0;
        }
        // Transport, centred, left to right.
        let playing = text(m, "status") == "Playing";
        let cyt = y + 22.0;
        let mid = r[0] + r[2] / 2.0;
        let faint = with_alpha(text_c, 0.3);
        let ink = ui.media_ink(text_c);
        let (cp, cn) = (flag(m, "canPrevious"), flag(m, "canNext"));
        if ui.icon_button([mid - 22.0 - 16.0 - 36.0, cyt - 18.0, 36.0, 36.0], glyph::PREV, 16.0, if cp { ink } else { faint }, None) && cp {
            ui.act(Act::Media(MediaCommand::Previous));
        }
        if ui.icon_button([mid - 22.0, cyt - 22.0, 44.0, 44.0], if playing { glyph::PAUSE } else { glyph::PLAY }, 20.0, ink, None) {
            ui.act(Act::Media(MediaCommand::TogglePlayPause));
        }
        if ui.icon_button([mid + 22.0 + 16.0, cyt - 18.0, 36.0, 36.0], glyph::NEXT, 16.0, if cn { ink } else { faint }, None) && cn {
            ui.act(Act::Media(MediaCommand::Next));
        }
        let has_lyrics = cx.settings.show_lyrics && flag(m, "available") && !text(m, "title").is_empty() && self.sync_lyrics(ui, m) && self.lyrics_cache.2.iter().any(|(_, s)| !s.trim().is_empty());
        if has_lyrics {
            let lb = [ui.at(r, 0.0, 30.0), cyt - 15.0, 30.0, 30.0];
            let filled = self.show_lyrics_drawer.then(|| with_alpha(accent, 0.24));
            let lcol = if self.show_lyrics_drawer { accent } else { muted_c };
            if ui.icon_button(lb, glyph::MUSIC, 14.0, lcol, filled) {
                self.show_lyrics_drawer = !self.show_lyrics_drawer;
                if self.show_lyrics_drawer {
                    self.mixer = false;
                }
                self.last_lyric_idx = None;
            }
        } else {
            self.show_lyrics_drawer = false;
        }
        // The speaker at the reading end: every app's own volume, under the player.
        let lit = self.mixer;
        if ui.icon_button([ui.at(r, r[2] - 30.0, 30.0), cyt - 15.0, 30.0, 30.0], glyph::VOLUME[3], 14.0, if lit { text_c } else { muted_c }, lit.then_some(hover)) {
            self.mixer = !lit;
            if self.mixer {
                self.show_lyrics_drawer = false;
            }
            ui.act(Act::Poke(Need::Mixer));
        }
        y += 44.0;
        if self.mixer {
            let apps = cx.data.get("mixer");
            let apps = apps.as_array().map_or(&[][..], Vec::as_slice);
            y += 8.0;
            ui.label(&cx.t("volume.apps").to_uppercase(), small - 1.0, 600, r[0], r[2], y + 6.0, Align::Start, cx.theme.faint);
            y += 18.0;
            if apps.is_empty() {
                ui.label(cx.t("volume.noApps"), small, 400, r[0], r[2], y + 10.0, Align::Start, muted_c);
                y += 22.0;
            }
            y += super::audio::app_rows(ui, [r[0] - 4.0, y, r[2] + 8.0, 4.0 * APP_ROW], apps, &mut self.levels, 3);
        } else if self.show_lyrics_drawer && has_lyrics {
            y += 8.0;
            ui.hairline(r[0], y, r[2]);
            y += 8.0;
            let raw_pos = self.position(m);
            let pos = stabilize_lyric_pos(&mut self.lyric_pos, &self.lyrics_cache.0, raw_pos, playing, self.held.is_some());
            let can_seek = flag(m, "canSeek") && num(m, "durationMs").unwrap_or(0.0) > 0.0;
            let raw_cur = lucent_core::providers::lyrics::current(&self.lyrics_cache.2, pos);
            let visible: Vec<(usize, i64, String)> = self
                .lyrics_cache
                .2
                .iter()
                .enumerate()
                .filter(|(_, (_, s))| !s.trim().is_empty())
                .map(|(orig, (ms, s))| (orig, *ms, s.clone()))
                .collect();
            let cur_row = raw_cur.and_then(|ci| visible.iter().position(|(orig, _, _)| *orig == ci));
            let row_h = 26.0;
            let avail_h = (r[3] - (y - r[1]) - if flag(m, "isLiner") { 44.0 } else { 0.0 }).clamp(row_h * 2.0, 182.0);
            let view_h = (visible.len() as f32 * row_h).min(avail_h);
            if cur_row != self.last_lyric_idx {
                self.last_lyric_idx = cur_row;
                if let Some(ci) = cur_row {
                    ui.scroll_to(77, (ci as f32 * row_h - view_h * 0.42).max(0.0));
                }
            }
            let list_top = y;
            let mut seek_to = None;
            ui.scroll(77, [r[0], list_top, r[2], view_h], visible.len() as f32 * row_h, |ui, off| {
                for (row_idx, (_, ms, line_text)) in visible.iter().enumerate() {
                    let ry = list_top + row_idx as f32 * row_h - off;
                    if ry + row_h < list_top || ry > list_top + view_h {
                        continue;
                    }
                    let rr = [r[0], ry, r[2], row_h];
                    let is_cur = cur_row == Some(row_idx);
                    let is_past = cur_row.is_some_and(|ci| row_idx < ci);
                    if is_cur {
                        ui.quad(Quad::new(rr[0], rr[1] + 1.0, rr[2], rr[3] - 2.0, with_alpha(accent, 0.14)).radius(7.0));
                        ui.quad(Quad::new(ui.at(rr, 2.0, 2.5), rr[1] + 5.0, 2.5, rr[3] - 10.0, accent).radius(1.25));
                    }
                    if can_seek && ui.row(rr) {
                        seek_to = Some(*ms);
                    }
                    let col = if is_cur {
                        text_c
                    } else if is_past {
                        with_alpha(text_c, 0.36)
                    } else {
                        with_alpha(text_c, 0.62)
                    };
                    let weight = if is_cur { 600 } else { 400 };
                    ui.label(line_text, 12.0, weight, ui.at(rr, 10.0, rr[2] - 16.0), rr[2] - 16.0, ry + row_h * 0.5, Align::Start, col);
                }
            });
            if let Some(ms) = seek_to {
                self.held = Some((ms, Instant::now(), num(m, "positionMs").unwrap_or(0.0) as i64, num(m, "positionAt").unwrap_or(0.0) as i64));
                ui.act(Act::Seek(ms));
            }
            if playing {
                ui.wake_in(0.25);
            }
            y += view_h;
        }
        if flag(m, "isLiner") {
            y += 12.0;
            let b = [r[0], y, r[2], 32.0];
            ui.quad(Quad::new(b[0], b[1], b[2], b[3], if ui.hovered(b) { hover } else { track }).radius(8.0));
            ui.label(cx.t("media.showLiner"), 12.0, 600, b[0], b[2], b[1] + 16.0, Align::Center, text_c);
            if ui.clicked(b) {
                ui.act(Act::OpenLiner);
            }
            y += 32.0;
        }
        y - r[1]
    }

    fn needs(&self, _open: bool) -> Vec<Need> {
        if self.mixer { vec![Need::Media, Need::Mixer] } else { vec![Need::Media] }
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
    fn the_clock_follows_the_thumb_while_it_is_dragged() {
        use crate::widgets::ui::{Input, pointer::with_ui};
        let m = json!({ "status": "Paused", "positionMs": 12_000, "positionAt": 0, "durationMs": 200_000 });
        let (mut media, mut input) = (Media::default(), Input::default());
        let mut shown = |input: &mut Input| with_ui(input, lucent_core::i18n::Lang::En, |ui| media.seek_bar(ui, [0.0, 50.0, 200.0, 4.0], [0.0; 4], &m, false).0);
        assert_eq!(shown(&mut input), 12_000);
        input.pointer_down(crate::dock::Button::Left, (20.0, 52.0));
        assert!((shown(&mut input) - 20_000).abs() < 50);
        input.cursor = (130.0, 52.0);
        assert!((shown(&mut input) - 130_000).abs() < 50, "held: the target, not the player's position");
        input.pointer_up(crate::dock::Button::Left, (130.0, 52.0));
        assert!((shown(&mut input) - 130_000).abs() < 50);
        assert!((shown(&mut input) - 130_000).abs() < 50, "and it stays there until the player answers");
    }

    #[test]
    fn the_speaker_swaps_the_large_player_for_every_apps_volume() {
        use crate::widgets::ui::{Input, pointer::with_data};
        let mut data = crate::widgets::Data::default();
        data.apply("media:state", json!({ "available": true, "status": "Playing", "title": "Song", "sourceApp": "Spotify.exe" }));
        data.apply("mixer", json!([{ "pid": 7, "name": "Spotify", "exe": "Spotify.exe", "volume": 40.0, "muted": false }]));
        let (mut media, mut input, mut acts) = (Media::default(), Input::default(), Vec::new());
        let r = [0.0, 0.0, 340.0, 150.0];
        let mut click = |media: &mut Media, at: (f32, f32), acts: &mut Vec<Act>| {
            input.pointer_down(crate::dock::Button::Left, at);
            with_data(&mut input, lucent_core::i18n::Lang::En, &data, acts, |ui| media.expanded(ui, r));
            input.pointer_up(crate::dock::Button::Left, at);
            with_data(&mut input, lucent_core::i18n::Lang::En, &data, acts, |ui| media.expanded(ui, r));
        };
        // The speaker sits at the reading end of the transport row.
        click(&mut media, (311.0, 124.0), &mut acts);
        assert!(media.mixer && acts.contains(&Act::Poke(Need::Mixer)) && media.needs(false).contains(&Need::Mixer));
        // The lit speaker at the top goes back to the player.
        click(&mut media, (311.0, 22.0), &mut acts);
        assert!(!media.mixer && !media.needs(false).contains(&Need::Mixer));
    }

    #[test]
    fn the_wheel_turns_the_playing_apps_own_volume() {
        use crate::widgets::ui::{Input, pointer::with_data};
        let mut data = crate::widgets::Data::default();
        let m = json!({ "available": true, "status": "Playing", "title": "Song", "sourceApp": "SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify" });
        data.apply("mixer", json!([{ "pid": 3, "exe": "chrome.exe", "volume": 90.0 }, { "pid": 7, "exe": "Spotify.exe", "volume": 40.0 }]));
        let (mut media, mut input, mut acts) = (Media::default(), Input::default(), Vec::new());
        let pill = [100.0, 0.0, 230.0, 32.0];
        input.cursor = (200.0, 16.0);
        input.wheel = 1.0;
        assert!(with_data(&mut input, lucent_core::i18n::Lang::En, &data, &mut acts, |ui| media.wheel(ui, pill, &m)));
        assert_eq!(acts, vec![Act::AppVolume(7, 42)], "Spotify's own session, one 2 % notch");
        assert_eq!(media.level(), Some(42.0));
        input.cursor = (50.0, 16.0);
        input.wheel = 1.0;
        assert!(!with_data(&mut input, lucent_core::i18n::Lang::En, &data, &mut acts, |ui| media.wheel(ui, pill, &m)), "off the pill");
    }

    #[test]
    fn the_live_position_runs_only_while_playing() {
        let m = json!({ "status": "Playing", "positionMs": 1000, "positionAt": 10_000, "durationMs": 5000 });
        assert_eq!(live_position(&m, 12_000), 3000);
        assert_eq!(live_position(&m, 99_000), 5000, "capped at the duration");
        assert_eq!(live_position(&m, 9_500), 1000, "never walks backwards if positionAt is ahead");
        let p = json!({ "status": "Paused", "positionMs": 1000, "positionAt": 10_000, "durationMs": 5000 });
        assert_eq!(live_position(&p, 12_000), 1000);
        let fast = json!({ "status": "Playing", "positionMs": 1000, "positionAt": 10_000, "durationMs": 10_000, "playbackRate": 1.5 });
        assert_eq!(live_position(&fast, 12_000), 4000);
        let unknown_dur = json!({ "status": "Playing", "positionMs": 1000, "positionAt": 10_000, "durationMs": 0 });
        assert_eq!(live_position(&unknown_dur, 12_000), 3000, "unknown duration does not clamp to 0");
    }

    #[test]
    fn stabilize_lyric_pos_clamps_smtc_backward_jitter_without_blocking_seeks() {
        let mut state = (String::new(), 0i64);
        assert_eq!(stabilize_lyric_pos(&mut state, "song-a", 15_020, true, false), 15_020);
        // Small SMTC backward jitter right after a line boundary (e.g. 180 ms) stays clamped.
        assert_eq!(stabilize_lyric_pos(&mut state, "song-a", 14_840, true, false), 15_020);
        // Forward progress updates normally.
        assert_eq!(stabilize_lyric_pos(&mut state, "song-a", 15_300, true, false), 15_300);
        // Genuine backward seek (> 450 ms) is respected immediately.
        assert_eq!(stabilize_lyric_pos(&mut state, "song-a", 12_000, true, false), 12_000);
        // Explicit held scrub or pause allows small backward moves immediately.
        assert_eq!(stabilize_lyric_pos(&mut state, "song-a", 11_900, true, true), 11_900);
        assert_eq!(stabilize_lyric_pos(&mut state, "song-a", 11_800, false, false), 11_800);
        // Track switch resets immediately.
        assert_eq!(stabilize_lyric_pos(&mut state, "song-b", 500, true, false), 500);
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
