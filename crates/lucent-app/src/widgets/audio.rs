//! Volume (VolumeWidget.tsx), Brightness (BrightnessWidget.tsx) and Microphone (ActivityWidgets.tsx).
//! Writes are optimistic: the tile shows the asked level at once and keeps it until the core reports one that
//! agrees (or a short timeout), so a fast wheel or a drag never jumps back.

use std::collections::HashMap;
use std::time::Instant;

use lucent_core::i18n::bi;
use lucent_core::storage::settings::MAX_BRIGHTNESS_NAME;
use lucent_render::Quad;
use serde_json::Value;

use super::caret::Caret;
use super::chat::tool;
use super::clock::hand;
use super::data::{flag, list, num, text};
use super::format;
use super::ui::{AMBER, GREEN, KeyIn, RED, Ui, glyph, text_w};
use super::{Act, Cx, DockWidget, Need, Span, span_width};
use crate::dock::Measure;
use crate::ui::paint::Align;
use crate::ui::theme::{Size, with_alpha};

pub fn make(id: &str) -> Option<Box<dyn DockWidget>> {
    match id {
        "volume" => Some(Box::new(Volume::default())),
        "brightness" => Some(Box::new(Brightness::default())),
        "mic" => Some(Box::new(Mic::default())),
        _ => None,
    }
}

/// A local value that wins over the reported one until they agree or `hold` seconds passed.
#[derive(Clone, Copy)]
pub(crate) struct Pending {
    pub value: f64,
    pub at: Instant,
}

pub(super) fn resolve(p: &mut Option<Pending>, real: Option<f64>, hold: f32) -> Option<f64> {
    if let Some(x) = *p {
        if real.is_some_and(|r| (r - x.value).abs() < 0.5) || x.at.elapsed().as_secs_f32() > hold {
            *p = None;
        } else {
            return Some(x.value);
        }
    }
    real
}

/// Wheel lines -> volume step: 2 % a notch, 4 % when notches come fast (`wheelStep`).
/// The volume change for `lines` wheel lines: `step` % a notch (« Pas du volume »), twice that on a fast spin.
pub(crate) fn wheel_step(lines: f32, last: &mut Option<Instant>, step: f64) -> i32 {
    let fast = last.is_some_and(|t| t.elapsed().as_millis() < 60);
    *last = Some(Instant::now());
    let s = step.clamp(1.0, 25.0).round() as i32;
    let m = if fast || lines.abs() >= 2.0 { 2 * s } else { s };
    if lines > 0.0 { m } else { -m }
}

pub(crate) fn speaker(volume: f64, muted: bool) -> char {
    if muted || volume <= 0.0 {
        glyph::MUTE
    } else if volume < 34.0 {
        glyph::VOLUME[1]
    } else if volume < 67.0 {
        glyph::VOLUME[2]
    } else {
        glyph::VOLUME[3]
    }
}

#[derive(Default)]
struct Volume {
    routing: Option<u32>,
    pending: Option<Pending>,
    apps: HashMap<u32, Pending>,
    last_wheel: Option<Instant>,
}

impl DockWidget for Volume {
    fn opened(&mut self, _: &mut Vec<Act>) { self.routing = None; }

    fn width(&mut self, _cx: &Cx, m: &mut dyn Measure, span: Span, size: &Size) -> f32 {
        // `fit="icon"`: 4 px 7 px around the glyph and the StableValue « 100% ».
        if span == Span::One { 7.0 + 17.0 + 8.0 + text_w(m, "100%", size.small, 600) + 7.0 + 2.0 } else { span_width(size, span) }
    }

    fn tile(&mut self, ui: &mut Ui, r: [f32; 4], span: Span) {
        let cx = ui.cx;
        let s = cx.data.get("audio:state");
        let available = flag(s, "available");
        let muted = flag(s, "muted");
        let shown = resolve(&mut self.pending, num(s, "volume"), 1.5).unwrap_or(0.0);
        if self.pending.is_some() {
            ui.wake_in(0.3);
        }
        if ui.card(r, available) {
            ui.toggle_flyout = true;
        }
        let lines = ui.wheel(r);
        if lines != 0.0 && available {
            let step = wheel_step(lines, &mut self.last_wheel, ui.cx.settings.volume_step);
            let v = (shown + step as f64).clamp(0.0, 100.0);
            self.pending = Some(Pending { value: v, at: Instant::now() });
            ui.act(Act::Volume(v as u32));
        }
        let g = speaker(shown, muted || !available);
        let gc = if muted || !available || shown <= 0.0 { RED } else { cx.theme.text };
        let cy = r[1] + r[3] / 2.0;
        let label = if !available { "–".to_string() } else if muted { "0%".to_string() } else { format!("{}%", shown.round()) };
        // A side bar's tile is too narrow for glyph and number in a row: one above the other.
        if span == Span::One && cx.settings.side() {
            ui.glyph(g, 15.0, r[0] + r[2] / 2.0, cy - crate::widgets::ls(6.0), gc);
            ui.label_ltr(&label, cx.size.small, 600, r[0] + 2.0, r[2] - 4.0, cy + crate::widgets::ls(8.0), Align::Center, cx.theme.text);
            return;
        }
        if span == Span::One {
            ui.glyph(g, 17.0, ui.at(r, 7.0, 17.0) + 8.5, cy, gc);
            let w = r[2] - 32.0 - 7.0;
            ui.label_ltr(&label, cx.size.small, 600, ui.at(r, 32.0, w), w, cy, Align::End, cx.theme.text);
            return;
        }
        let pad = 10.0;
        ui.glyph(g, 18.0, ui.at(r, pad, 18.0) + 9.0, cy, gc);
        let w = r[2] - pad * 2.0 - 26.0;
        let x = ui.at(r, pad + 26.0, w);
        let font = cx.size.font;
        let big = if !available { "–".to_string() } else if muted { cx.t("volume.muted").to_string() } else { label.clone() };
        let bw = text_w(ui.m, &big, font, 600);
        ui.label_ltr(&big, font, 600, ui.at([x, 0.0, w, 0.0], w - bw, bw), bw + 1.0, cy - crate::widgets::ls(5.0), Align::Start, cx.theme.text);
        ui.label(cx.t("volume.title"), font, 600, ui.at([x, 0.0, w, 0.0], 0.0, w - bw - 6.0), w - bw - 6.0, cy - crate::widgets::ls(5.0), Align::Start, cx.theme.text);
        ui.progress([x, cy + crate::widgets::ls(6.0), w, 4.0], if muted { 0.0 } else { shown as f32 / 100.0 }, cx.theme.accent);
    }

    fn flyout_width(&self, _cx: &Cx) -> Option<f32> {
        Some(320.0)
    }

    fn flyout(&mut self, ui: &mut Ui, r: [f32; 4]) -> f32 {
        let cx = ui.cx;
        let (text_c, muted_c, faint, accent) = (cx.theme.text, cx.theme.muted, cx.theme.faint, cx.theme.accent);
        let s = cx.data.get("audio:state");
        if let Some(pid) = self.routing {
            let apps = cx.data.get("mixer");
            if let Some(app) = apps.as_array().and_then(|rows| rows.iter().find(|a| num(a, "pid") == Some(pid as f64))) {
                let outputs = list(s, "devices");
                let current = text(app, "output");
                let top = r[1] + 38.0;
                if ui.icon_button([ui.at(r, 0.0, 32.0), r[1], 32.0, 32.0], if cx.rtl { '\u{E72A}' } else { '\u{E72B}' }, 16.0, text_c, None) {
                    self.routing = None;
                }
                let title = format!("{} · {}", text(app, "name"), cx.t("volume.output"));
                ui.label(&title, 13.0, 600, ui.at(r, 38.0, r[2] - 42.0), r[2] - 42.0, r[1] + 16.0, Align::Start, text_c);
                let height = 34.0 * (1 + outputs.len()) as f32;
                let view = height.min((r[3] - 38.0).clamp(68.0, 340.0));
                let mut picked = None;
                ui.scroll(5, [r[0], top, r[2], view], height, |ui, off| {
                    for k in 0..=outputs.len() {
                        let y = top + 34.0 * k as f32 - off;
                        let (id, name) = if k == 0 {
                            ("", lucent_core::i18n::bi(cx.lang, "Périphérique par défaut du système", "Follow system default"))
                        } else {
                            let d = &outputs[k - 1];
                            (text(d, "id"), text(d, "name"))
                        };
                        let selected = id.eq_ignore_ascii_case(current);
                        if ui.row([r[0], y, r[2], 34.0]) {
                            picked = Some(id.to_owned());
                        }
                        ui.label(
                            name,
                            12.0,
                            400,
                            ui.at(r, 6.0, r[2] - 36.0),
                            r[2] - 36.0,
                            y + 17.0,
                            Align::Start,
                            if selected { accent } else { text_c },
                        );
                        if selected {
                            ui.glyph(glyph::CHECK, 13.0, ui.at(r, r[2] - 24.0, 14.0) + 7.0, y + 17.0, accent);
                        }
                    }
                });
                if let Some(id) = picked {
                    ui.act(Act::AppOutput(pid, id));
                    self.routing = None;
                }
                return 38.0 + view;
            }
            self.routing = None;
        }
        let muted = flag(s, "muted");
        let shown = resolve(&mut self.pending, num(s, "volume"), 1.5).unwrap_or(0.0);
        let small = cx.size.small;
        // Master: mute button, slider, value. A drag while muted moves the knob at once (the core un-mutes on a level > 0).
        let mut y = r[1];
        let cy = y + 16.0;
        let level = if muted && self.pending.is_none() { 0.0 } else { shown };
        if ui.icon_button([ui.at(r, 0.0, 32.0), y, 32.0, 32.0], speaker(level, muted), 17.0, if muted { RED } else { text_c }, None) {
            ui.act(Act::Mute(!muted));
        }
        let sw = r[2] - 40.0 - 48.0;
        if let Some(v) = ui.slider(1, [ui.at(r, 40.0, sw), cy - crate::widgets::ls(2.0), sw, 4.0], level as f32 / 100.0, accent, cx.rtl, 0.02) {
            let v = (v * 100.0).round() as f64;
            self.pending = Some(Pending { value: v, at: Instant::now() });
            ui.act(Act::Volume(v as u32));
        }
        ui.label_ltr(&format!("{}%", level.round()), 13.0, 600, ui.at(r, r[2] - 40.0, 40.0), 40.0, cy, if cx.rtl { Align::Start } else { Align::End }, text_c);
        y += 32.0 + 12.0;

        // Outputs, then microphones: compact rows, three at most on show, the rest scrolled. A click makes one Windows'
        // default (every role), the same `Act::AudioDevice` for both kinds.
        let caps = |s: &str| s.to_uppercase();
        y = devices(ui, r, y, &caps(cx.t("volume.output")), list(s, "devices"), 3, '\u{E7F5}');
        let mics = list(s, "inputs");
        if !mics.is_empty() {
            y = devices(ui, r, y, &caps(cx.t("widget.mic.name")), mics, 4, '\u{E720}');
        }

        // Per-app mixer: the wheel changes a volume only over a slider (`Ui::slider` takes it there).
        ui.label(&caps(cx.t("volume.apps")), small - 1.0, 600, r[0], r[2], y + 6.0, Align::Start, faint);
        y += 16.0;
        let apps = cx.data.get("mixer");
        let apps = apps.as_array().map_or(&[][..], Vec::as_slice);
        if apps.is_empty() {
            ui.label(cx.t("volume.noApps"), small, 400, r[0] + 4.0, r[2] - 8.0, y + 10.0, Align::Start, muted_c);
            y += 22.0;
        }
        let foot = if cfg!(windows) { 4.0 + SPATIAL_ROW } else { 0.0 };
        let max_h = (r[3] - foot - (y - r[1])).clamp(APP_ROW, 420.0 - foot - (y - r[1]).min(300.0));
        y += mixer_rows(ui, [r[0], y, r[2], max_h], apps, &mut self.apps, 2, Some(&mut self.routing));

        // Spatial sound is chosen on Windows' own page of the default output (#243).
        if cfg!(windows) {
            y += 4.0;
            if ui.row([r[0], y, r[2], SPATIAL_ROW]) {
                ui.act(Act::Open(SPATIAL_PAGE.into()));
            }
            let inner = [r[0] + 8.0, y, r[2] - 16.0, SPATIAL_ROW];
            let cy = y + SPATIAL_ROW / 2.0;
            ui.label(bi(cx.lang, "Son spatial", "Spatial sound"), 12.0, 400, ui.at(inner, 0.0, inner[2] - 20.0), inner[2] - 20.0, cy, Align::Start, text_c);
            ui.glyph(glyph::OPEN, 12.0, ui.at(inner, inner[2] - 12.0, 12.0) + 6.0, cy, muted_c);
            y += SPATIAL_ROW;
        }
        y - r[1]
    }

    fn needs(&self, open: bool) -> Vec<Need> {
        if open { vec![Need::Audio, Need::Mixer] } else { vec![Need::Audio] }
    }
}

/// The row under the volume mixer that opens `SPATIAL_PAGE`, CSS px.
const SPATIAL_ROW: f32 = 28.0;
/// Windows' page of the default output, where its spatial sound is.
const SPATIAL_PAGE: &str = "ms-settings:sound-defaultoutputproperties";

/// One app's row in a mixer list, CSS px.
pub(crate) const APP_ROW: f32 = 44.0;

/// Every app's own volume (`mixer`) in `r` (its height: the most the list takes), scrolled past that (`scroll` id `n`):
/// icon, name, percent, mute and slider. `levels` holds the levels asked and not reported yet. Returns the height used.
pub(crate) fn app_rows(ui: &mut Ui, r: [f32; 4], apps: &[Value], levels: &mut HashMap<u32, Pending>, n: u64) -> f32 {
    mixer_rows(ui, r, apps, levels, n, None)
}

fn mixer_rows(ui: &mut Ui, r: [f32; 4], apps: &[Value], levels: &mut HashMap<u32, Pending>, n: u64, mut routing: Option<&mut Option<u32>>) -> f32 {
    let cx = ui.cx;
    let (text_c, muted_c, accent, small) = (cx.theme.text, cx.theme.muted, cx.theme.accent, cx.size.small);
    let (list_top, row_h) = (r[1], APP_ROW);
    let view = (apps.len() as f32 * row_h).min(r[3]);
    let mut sends = Vec::new();
    ui.scroll(n, [r[0], list_top, r[2], view], apps.len() as f32 * row_h, |ui, off| {
            for (k, a) in apps.iter().enumerate() {
                let ry = list_top + k as f32 * row_h - off;
                let pid = num(a, "pid").unwrap_or(0.0) as u32;
                let app_muted = flag(a, "muted");
                let mut p = levels.get(&pid).copied();
                let lvl = resolve(&mut p, num(a, "volume"), 1.5).unwrap_or(0.0);
                match p {
                    Some(p) => levels.insert(pid, p),
                    None => levels.remove(&pid),
                };
                let shown = if app_muted { 0.0 } else { lvl };
                let ix = ui.at(r, 4.0, 28.0);
                let alpha = if flag(a, "active") { 1.0 } else { 0.65 };
                if flag(a, "isSystem") {
                    ui.glyph(glyph::VOLUME[3], 18.0, ix + 14.0, ry + 22.0, [muted_c[0], muted_c[1], muted_c[2], muted_c[3] * alpha]);
                } else {
                    ui.app_icon(text(a, "iconKey"), [ix + 3.0, ry + 11.0, 22.0, 22.0]);
                }
                let inner = [r[0] + 40.0, ry, r[2] - 44.0, row_h];
                let inner = if cx.rtl { [r[0] + 4.0, ry, r[2] - 44.0, row_h] } else { inner };
                let name = if flag(a, "isSystem") { cx.t("volume.systemSounds") } else { text(a, "name") };
                let pct = format!("{}%", shown.round());
                let pw = text_w(ui.m, &pct, small, 400);
                ui.label(name, small, 400, ui.at(inner, 0.0, inner[2] - pw - 8.0), inner[2] - pw - 8.0, ry + 10.0, Align::Start, text_c);
                ui.label_ltr(&pct, small, 400, ui.at(inner, inner[2] - pw, pw), pw + 1.0, ry + 10.0, Align::Start, muted_c);
                let by = ry + 28.0;
                if ui.icon_button([ui.at(inner, 0.0, 24.0), by - 12.0, 24.0, 24.0], speaker(lvl, app_muted), 14.0, if app_muted { RED } else { text_c }, None) {
                    sends.push(Act::AppMute(pid, !app_muted));
                }
                // The 14 px knob overhangs the track by 7 px: the scroll view clips at the card edge, so leave it room.
                let routable = routing.is_some() && a["output"].is_string() && pid != 0 && !flag(a, "isSystem");
                let sw = inner[2] - 38.0 - if routable { 30.0 } else { 0.0 };
                if routable {
                    let color = if text(a, "output").is_empty() { muted_c } else { accent };
                    if ui.icon_button([ui.at(inner, inner[2] - 26.0, 26.0), by - 13.0, 26.0, 26.0], '\u{E7F5}', 15.0, color, None) {
                        if let Some(target) = routing.as_deref_mut() {
                            *target = Some(pid);
                        }
                    }
                }
                if let Some(v) = ui.slider(100 + pid as u64, [ui.at(inner, 30.0, sw), by - 2.0, sw, 4.0], shown as f32 / 100.0, accent, cx.rtl, 0.02) {
                    let v = (v * 100.0).round() as f64;
                    levels.insert(pid, Pending { value: v, at: Instant::now() });
                    sends.push(Act::AppVolume(pid, v as u32));
                }
            }
    });
    for a in sends {
        ui.act(a);
    }
    view
}

/// One device section of the flyout from `y`: its caps title, then `rows` in 24 px lines, at most 3 on show and the
/// rest behind the wheel (`scroll` id `n`). Returns the y under it.
#[allow(clippy::too_many_arguments)]
fn devices(ui: &mut Ui, r: [f32; 4], y: f32, title: &str, rows: &[Value], n: u64, icon: char) -> f32 {
    const ROW: f32 = 24.0;
    let cx = ui.cx;
    let (text_c, muted_c, faint, accent) = (cx.theme.text, cx.theme.muted, cx.theme.faint, cx.theme.accent);
    ui.label(title, cx.size.small - 1.0, 600, r[0], r[2], y + 6.0, Align::Start, faint);
    let top = y + 14.0;
    let view = rows.len().min(3) as f32 * ROW;
    let mut pick = None;
    ui.scroll(n, [r[0], top, r[2], view], rows.len() as f32 * ROW, |ui, off| {
        for (k, d) in rows.iter().enumerate() {
            let ry = top + k as f32 * ROW - off;
            let def = flag(d, "isDefault");
            if ui.row([r[0], ry, r[2], ROW]) && !def {
                pick = Some(text(d, "id").to_string());
            }
            let inner = [r[0] + 8.0, ry, r[2] - 16.0, ROW];
            let cy = ry + ROW / 2.0;
            ui.glyph(icon, 12.0, ui.at(inner, 0.0, 12.0) + 6.0, cy, muted_c);
            let name = Some(text(d, "name")).filter(|n| !n.is_empty()).unwrap_or(cx.t("volume.unknownDevice"));
            ui.label(name, 12.0, 400, ui.at(inner, 20.0, inner[2] - 40.0), inner[2] - 40.0, cy, Align::Start, text_c);
            if def {
                ui.glyph(glyph::CHECK, 12.0, ui.at(inner, inner[2] - 12.0, 12.0) + 6.0, cy, accent);
            }
        }
    });
    if let Some(id) = pick {
        ui.act(Act::AudioDevice(id));
    }
    top + view + 10.0
}

/// Screens: the laptop panel (WMI) and DDC/CI monitors. Wheel over the tile: one step
/// (`brightness_step`) on every display. The flyout's pencils name them.
#[derive(Default)]
struct Brightness {
    local: HashMap<String, Pending>,
    /// The display being renamed (its id) and its new name.
    renaming: Option<(String, String)>,
    caret: Caret,
}

/// The card filled from the bottom up to `level` (0..1), inside its round corners.
fn level_fill(ui: &mut Ui, r: [f32; 4], level: f32) {
    let top = 1.0 - level;
    let on = with_alpha(AMBER, 0.32);
    ui.quad(Quad::new(r[0], r[1], r[2], r[3], on).radius(ui.cx.card_radius).ramp(0.0, [top, top + 0.5 / r[3].max(1.0), 1.0], [with_alpha(AMBER, 0.0), on, on]));
}

/// A sun that turns with `level` (0..1), half a turn from dark to full; its rays grow with it.
fn sun(ui: &mut Ui, size: f32, c: (f32, f32), level: f32) {
    let core = size * 0.21;
    ui.quad(Quad::new(c.0 - core, c.1 - core, core * 2.0, core * 2.0, [0.0; 4]).radius(core).border(1.4, AMBER));
    for ray in 0..8 {
        hand(ui, c, ray as f32 * 45.0 + level * 180.0, size * 0.34, size * (0.38 + 0.08 * level), 1.4, AMBER);
    }
}

impl Brightness {
    /// The displays with any local level applied: (id, label, percent).
    fn displays(&mut self, cx: &Cx) -> Vec<(String, String, f64)> {
        let all = cx.data.get("brightness");
        let all = all.as_array().map_or(&[][..], Vec::as_slice);
        let first_internal = all.first().is_some_and(|d| flag(d, "internal"));
        all.iter()
            .enumerate()
            .map(|(i, d)| {
                let id = text(d, "id").to_string();
                let mut p = self.local.get(&id).copied();
                let v = resolve(&mut p, num(d, "percent"), 2.0).unwrap_or(0.0);
                match p {
                    Some(p) => self.local.insert(id.clone(), p),
                    None => self.local.remove(&id),
                };
                let name = text(d, "name");
                let label = if flag(d, "internal") {
                    cx.t("brightness.internal").to_string()
                } else if all.len() > 1 || name.is_empty() || name.starts_with('#') {
                    cx.tf("brightness.monitor", &[("n", &(i + 1 - usize::from(first_internal)).to_string())])
                } else {
                    name.to_string()
                };
                (id, label, v)
            })
            .collect()
    }

    fn set(&mut self, ui: &mut Ui, id: &str, v: f64) {
        let v = v.clamp(0.0, 100.0).round();
        self.local.insert(id.to_string(), Pending { value: v, at: Instant::now() });
        ui.act(Act::Brightness(id.to_string(), v as u32));
    }

    fn rename(&mut self, ui: &mut Ui) {
        if let Some((id, name)) = self.renaming.take() {
            ui.act(Act::BrightnessName(id, name));
        }
    }
}

impl DockWidget for Brightness {
    /// The smallest tile holds its name and "100%" whole at every bar size.
    fn width(&mut self, cx: &Cx, m: &mut dyn Measure, span: Span, size: &Size) -> f32 {
        let fixed = span_width(size, span);
        if span != Span::One {
            return fixed;
        }
        let name = text_w(m, cx.t("brightness.short"), size.small, 400);
        fixed.max(name.max(text_w(m, &format::percent(cx.lang, 100.0), size.font, 600)) + 48.0)
    }

    fn tile(&mut self, ui: &mut Ui, r: [f32; 4], span: Span) {
        let cx = ui.cx;
        let list = self.displays(cx);
        if !self.local.is_empty() {
            ui.wake_in(0.5);
        }
        if ui.card(r, !list.is_empty()) {
            ui.toggle_flyout = true;
        }
        let lines = ui.wheel(r);
        let step = cx.settings.brightness_step;
        if lines != 0.0 {
            for (id, _, v) in &list {
                self.set(ui, id, v + if lines > 0.0 { step } else { -step });
            }
        }
        let main = list.first().map(|d| d.2);
        let cy = r[1] + r[3] / 2.0;
        let pad = 10.0;
        // No reading yet: a sun at rest, and no level behind it.
        let level = main.map(|v| ui.glide(2, v as f32 / 100.0));
        if let (Some(level), Span::One) = (level, span) {
            level_fill(ui, r, level);
        }
        let big = main.map_or_else(|| "–".to_string(), |v| format::percent(cx.lang, v));
        if let Some((x, y)) = ui.stacked(r, span, &big, cx.theme.text) {
            sun(ui, 16.0, (x, y), level.unwrap_or(1.0));
            return;
        }
        sun(ui, 18.0, (ui.at(r, pad, 18.0) + 9.0, cy), level.unwrap_or(1.0));
        let w = r[2] - pad * 2.0 - 26.0;
        let x = ui.at(r, pad + 26.0, w);
        let loaded = !cx.data.get("brightness").is_null();
        if span == Span::One {
            ui.label_ltr(&big, cx.size.font, 600, x, w, cy - crate::widgets::ls(7.0), if cx.rtl { Align::End } else { Align::Start }, cx.theme.text);
            let sub = if main.is_none() && loaded { cx.t("brightness.none") } else { cx.t("brightness.short") };
            ui.label(sub, cx.size.small, 400, x, w, cy + crate::widgets::ls(8.0), Align::Start, cx.theme.muted);
            return;
        }
        let Some(v) = main else {
            ui.label(if loaded { cx.t("brightness.none") } else { "–" }, cx.size.small, 400, x, w, cy, Align::Start, cx.theme.muted);
            return;
        };
        let vw = 38.0;
        let sw = w - vw - 8.0;
        if let Some(nv) = ui.slider(1, [ui.at([x, 0.0, w, 0.0], 0.0, sw), cy - crate::widgets::ls(2.0), sw, 4.0], v as f32 / 100.0, AMBER, cx.rtl, step as f32 / 100.0) {
            for (id, _, _) in &list {
                self.set(ui, id, nv as f64 * 100.0);
            }
        }
        ui.label_ltr(&format::percent(cx.lang, v), cx.size.font, 600, ui.at([x, 0.0, w, 0.0], w - vw, vw), vw, cy, if cx.rtl { Align::Start } else { Align::End }, cx.theme.text);
    }

    fn flyout_width(&self, _cx: &Cx) -> Option<f32> {
        Some(300.0)
    }

    fn flyout(&mut self, ui: &mut Ui, r: [f32; 4]) -> f32 {
        let cx = ui.cx;
        let small = cx.size.small;
        ui.label(cx.t("widget.brightness.name"), 13.0, 600, r[0], r[2], r[1] + 9.0, Align::Start, cx.theme.text);
        let list = self.displays(cx);
        // Its monitor was unplugged: nothing is left to rename.
        self.renaming.take_if(|(id, _)| !list.iter().any(|d| d.0 == *id));
        for key in ui.keys() {
            match (key, &mut self.renaming) {
                (KeyIn::Enter, Some(_)) => self.rename(ui),
                (KeyIn::Escape, Some(_)) => self.renaming = None,
                (KeyIn::Text(s), Some((_, name))) if name.chars().count() + s.chars().count() > MAX_BRIGHTNESS_NAME => {}
                (key, Some((_, name))) => {
                    self.caret.key(name, &key);
                }
                _ => {}
            }
        }
        let (rename, cancel) = (bi(cx.lang, "Renommer", "Rename"), bi(cx.lang, "Annuler", "Cancel"));
        let mut y = r[1] + 30.0;
        for (k, (id, label, v)) in list.into_iter().enumerate() {
            let pct = format::percent(cx.lang, v);
            if let Some((_, name)) = self.renaming.as_ref().filter(|(i, _)| *i == id) {
                let w = r[2] - 56.0;
                ui.text_field([ui.at(r, 0.0, w), y - 4.0, w, 26.0], name, &label, Some(&mut self.caret), small);
                if tool(ui, [ui.at(r, w + 6.0, 24.0), y - 3.0, 24.0, 24.0], glyph::CHECK, rename, cx.theme.accent) {
                    self.rename(ui);
                } else if tool(ui, [ui.at(r, w + 32.0, 24.0), y - 3.0, 24.0, 24.0], glyph::CLOSE, cancel, cx.theme.muted) {
                    self.renaming = None;
                }
                // The field is taller than the label: its slider moves down, out from under it.
                y += 12.0;
            } else {
                let pw = text_w(ui.m, &pct, small, 400);
                let name = cx.settings.brightness_names.get(&id);
                let w = r[2] - pw - 8.0 - 26.0;
                let lw = ui.label(name.unwrap_or(&label), small, 400, ui.at(r, 0.0, w), w, y + 7.0, Align::Start, cx.theme.text);
                if tool(ui, [ui.at(r, lw + 4.0, 22.0), y - 2.0, 22.0, 16.0], '\u{E70F}', rename, cx.theme.muted) {
                    self.renaming = Some((id.clone(), name.cloned().unwrap_or_default()));
                    self.caret = Caret::default();
                }
                ui.label_ltr(&pct, small, 400, ui.at(r, r[2] - pw, pw), pw + 1.0, y + 7.0, Align::Start, cx.theme.muted);
            }
            if let Some(nv) = ui.slider(10 + k as u64, [r[0] + 7.0, y + 22.0, r[2] - 14.0, 4.0], v as f32 / 100.0, AMBER, cx.rtl, cx.settings.brightness_step as f32 / 100.0) {
                self.set(ui, &id, nv as f64 * 100.0);
            }
            y += 40.0;
        }
        let hint = cx.tf("brightness.hint", &[("n", &cx.settings.brightness_step.to_string())]);
        ui.label(&hint, small - 1.0, 400, r[0], r[2], y + 6.0, Align::Start, cx.theme.faint);
        y + 14.0 - r[1]
    }

    fn opened(&mut self, _acts: &mut Vec<Act>) {
        self.renaming = None;
    }

    /// The keyboard is taken only while a name is typed.
    fn wants_focus(&self) -> bool {
        self.renaming.is_some()
    }

    fn needs(&self, _open: bool) -> Vec<Need> {
        vec![Need::Brightness]
    }
}

/// Mute switch, live level and who is listening; polled every second while on the dock.
#[derive(Default)]
struct Mic {
    pending: Option<(bool, Instant)>,
}

impl DockWidget for Mic {
    fn tile(&mut self, ui: &mut Ui, r: [f32; 4], span: Span) {
        let cx = ui.cx;
        let mic = cx.data.get("mic");
        let loaded = !mic.is_null();
        let available = flag(mic, "available");
        let real = flag(mic, "muted");
        let muted = match self.pending {
            Some((m, at)) if m != real && at.elapsed().as_secs() < 3 => m,
            _ => {
                self.pending = None;
                real
            }
        };
        if ui.card(r, available) {
            self.pending = Some((!muted, Instant::now()));
            ui.act(Act::MicMute(!muted));
        }
        let in_use: Vec<&str> = list(mic, "inUse").iter().filter_map(Value::as_str).collect();
        let capturing = !in_use.is_empty();
        let status = if !loaded {
            cx.t("common.loading").to_string()
        } else if !available {
            cx.t("mic.none").to_string()
        } else if muted {
            cx.t("mic.muted").to_string()
        } else if capturing {
            cx.tf("mic.inUse", &[("apps", &in_use.join(", "))])
        } else {
            cx.t("mic.idle").to_string()
        };
        let color = if !available { cx.theme.faint } else if muted { RED } else if capturing { GREEN } else { cx.theme.text };
        let cy = r[1] + r[3] / 2.0;
        let bars_w = if capturing && !muted { 18.0 } else { 0.0 };
        let gx = if span == Span::One { r[0] + (r[2] - 17.0 - if bars_w > 0.0 { bars_w + 8.0 } else { 0.0 }) / 2.0 } else { ui.at(r, 10.0, 17.0) };
        let gx = if span == Span::One && cx.rtl { r[0] + r[2] - (gx - r[0]) - 17.0 } else { gx };
        ui.glyph(if muted { '\u{EC54}' } else { glyph::MIC }, 17.0, gx + 8.5, cy, color);
        if capturing && !muted {
            // Recording dot at the icon's top end corner.
            let dx = if cx.rtl { gx - 1.0 } else { gx + 13.0 };
            ui.quad(Quad::new(dx, cy - crate::widgets::ls(11.0), 6.0, 6.0, RED).radius(3.0));
            let level = num(mic, "level").unwrap_or(0.0) as f32;
            let bx = if span == Span::One {
                if cx.rtl { gx - 8.0 - bars_w } else { gx + 17.0 + 8.0 }
            } else {
                ui.at(r, r[2] - 10.0 - bars_w, bars_w)
            };
            for (i, th) in [0.15f32, 0.35, 0.6, 0.85].iter().enumerate() {
                let h = 14.0 * (0.3 + th * 0.7);
                let c = if level >= *th { GREEN } else { cx.theme.track };
                ui.quad(Quad::new(bx + i as f32 * 5.0, cy + crate::widgets::ls(7.0) - h, 3.0, h, c).radius(1.5));
            }
        }
        if span != Span::One {
            let w = r[2] - 20.0 - 25.0 - if bars_w > 0.0 { bars_w + 8.0 } else { 0.0 };
            let x = ui.at(r, 35.0, w);
            ui.label(cx.t("widget.mic.name"), cx.size.font, 600, x, w, cy - crate::widgets::ls(6.0), Align::Start, cx.theme.text);
            ui.label(&status, cx.size.small, 400, x, w, cy + crate::widgets::ls(8.0), Align::Start, cx.theme.muted);
        }
    }

    fn needs(&self, _open: bool) -> Vec<Need> {
        vec![Need::Mic]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dock::Button;
    use crate::i18n::Lang;
    use crate::widgets::ui::{Input, pointer};
    use lucent_core::storage::settings::Settings;

    /// The devices a click at `p` in the volume flyout switches to, on a PC with 13 outputs and 11 microphones.
    fn picked(p: (f32, f32)) -> Vec<String> {
        let many = |kind: &str, n: usize| (0..n).map(|i| serde_json::json!({ "id": format!("{kind}{i}"), "name": "x", "isDefault": i == 0 })).collect::<Vec<_>>();
        let mut data = crate::widgets::Data::default();
        data.apply("audio:state", serde_json::json!({ "available": true, "volume": 50, "muted": false, "devices": many("out", 13), "inputs": many("mic", 11) }));
        let (mut input, mut acts, mut volume) = (Input::default(), Vec::new(), Volume::default());
        let mut frame = |input: &mut Input| pointer::with_data(input, Lang::En, &data, &mut acts, |ui| volume.flyout(ui, [0.0, 0.0, 300.0, 600.0]));
        frame(&mut input);
        input.pointer_down(Button::Left, p);
        frame(&mut input);
        input.pointer_up(Button::Left, p);
        frame(&mut input);
        acts.into_iter().filter_map(|a| if let Act::AudioDevice(id) = a { Some(id) } else { None }).collect()
    }

    #[test]
    fn output_picker_only_routes_the_selected_app() {
        let mut data = crate::widgets::Data::default();
        data.apply("audio:state", serde_json::json!({"available": true, "devices": [{"id":"speakers","name":"Speakers"}]}));
        data.apply("mixer", serde_json::json!([{"pid":42,"name":"Player","volume":60,"output":""}]));
        let (mut input, mut acts, mut volume) = (Input::default(), Vec::new(), Volume::default());
        let mut frame = |input: &mut Input| pointer::with_data(input, Lang::En, &data, &mut acts, |ui| volume.flyout(ui, [0.0, 0.0, 300.0, 600.0]));
        for p in [(283.0, 136.0), (100.0, 89.0), (283.0, 136.0), (100.0, 55.0)] {
            frame(&mut input);
            input.pointer_down(Button::Left, p);
            frame(&mut input);
            input.pointer_up(Button::Left, p);
            frame(&mut input);
        }
        assert_eq!(acts, [Act::AppOutput(42, "speakers".into()), Act::AppOutput(42, String::new())]);
    }

    #[test]
    #[cfg(windows)]
    fn the_spatial_sound_row_opens_the_page_of_the_default_output() {
        // Under « no apps », then under two apps.
        for (apps, y) in [(0, 124.0), (2, 190.0)] {
            let rows: Vec<_> = (1..=apps).map(|pid| serde_json::json!({ "pid": pid, "name": "Player", "volume": 60, "output": "" })).collect();
            let mut data = crate::widgets::Data::default();
            data.apply("audio:state", serde_json::json!({ "available": true, "volume": 50, "muted": false }));
            data.apply("mixer", serde_json::json!(rows));
            let (mut input, mut acts, mut volume) = (Input::default(), Vec::new(), Volume::default());
            let mut frame = |input: &mut Input| pointer::with_data(input, Lang::En, &data, &mut acts, |ui| volume.flyout(ui, [0.0, 0.0, 300.0, 600.0]));
            frame(&mut input);
            input.pointer_down(Button::Left, (100.0, y));
            frame(&mut input);
            input.pointer_up(Button::Left, (100.0, y));
            frame(&mut input);
            assert_eq!(acts, [Act::Open(SPATIAL_PAGE.into())], "{apps} apps");
        }
    }

    #[test]
    fn only_the_device_row_under_the_pointer_is_picked() {
        assert_eq!(picked((100.0, 94.0)), ["out1"]);
        // The outputs scrolled out of their list lie under the microphones, and both lists under the apps.
        assert_eq!(picked((100.0, 190.0)), ["mic1"]);
        assert_eq!(picked((100.0, 250.0)), [""; 0]);
        assert_eq!(picked((100.0, 330.0)), [""; 0]);
    }

    /// One frame of `w` (its flyout, else its tile) with two monitors at 50 %. Returns the acts and the texts shown.
    fn bright(w: &mut Brightness, s: &Settings, mut input: Input, flyout: bool) -> (Vec<Act>, Vec<String>) {
        let mut data = crate::widgets::Data::default();
        let monitor = |id: &str| serde_json::json!({ "id": id, "name": "", "internal": false, "percent": 50 });
        data.apply("brightness", serde_json::json!([monitor("a"), monitor("b")]));
        let mut acts = Vec::new();
        let texts = pointer::with_settings(&mut input, Lang::En, &data, s, &mut acts, |ui| {
            if flyout {
                w.flyout(ui, [0.0, 0.0, 276.0, 600.0]);
            } else {
                w.tile(ui, [0.0, 0.0, 200.0, 48.0], Span::Two);
            }
            ui.take_a11y().into_iter().filter(|a| a.role == accesskit::Role::Label).map(|a| a.name).collect()
        });
        (acts, texts)
    }

    fn typed(keys: Vec<KeyIn>) -> Input {
        Input { keys, ..Input::default() }
    }

    fn click(x: f32, y: f32) -> Input {
        Input { cursor: (x, y), press_at: Some((x, y, Button::Left)), release: Some((x, y, Button::Left)), ..Input::default() }
    }

    #[test]
    fn the_shown_level_eases_to_a_new_one() {
        let mut input = Input::default();
        let mut at = |to: f32| pointer::with_ui(&mut input, Lang::En, |ui| ui.glide(2, to));
        assert_eq!(at(0.5), 0.5, "at rest the first time");
        std::thread::sleep(std::time::Duration::from_millis(20));
        let on_the_way = at(1.0);
        assert!(on_the_way > 0.5 && on_the_way < 1.0, "{on_the_way}");
    }

    #[test]
    fn a_notch_changes_the_brightness_by_the_step_everywhere() {
        let level = |id: &str, v: u32| Act::Brightness(id.into(), v);
        for step in [5, 2, 1] {
            let s = Settings { brightness_step: step as f64, ..Default::default() };
            let turn = |x: f32, y: f32, wheel: f32, flyout: bool| bright(&mut Brightness::default(), &s, Input { cursor: (x, y), wheel, ..Input::default() }, flyout).0;
            // The tile, then its slider: every display. A fast spin is not doubled.
            for x in [15.0, 80.0] {
                assert_eq!(turn(x, 24.0, 1.0, false), [level("a", 50 + step), level("b", 50 + step)]);
                assert_eq!(turn(x, 24.0, -3.0, false), [level("a", 50 - step), level("b", 50 - step)]);
            }
            // The flyout's sliders: only the one under the pointer.
            assert_eq!(turn(100.0, 54.0, 1.0, true), [level("a", 50 + step)]);
            assert_eq!(turn(100.0, 94.0, -1.0, true), [level("b", 50 - step)]);
            let (_, texts) = bright(&mut Brightness::default(), &s, Input::default(), true);
            assert!(texts.iter().any(|t| t.contains(&format!("±{step}%"))), "{texts:?}");
        }
    }

    #[test]
    fn a_monitor_is_renamed_from_the_flyout() {
        let (mut w, mut s) = (Brightness::default(), Settings::default());
        // The pencil follows the label, 49 px wide in the test's measure.
        let pencil = |row: f32| click(64.0, 36.0 + 40.0 * row);
        let shows = |w: &mut Brightness, s: &Settings, name: &str| bright(w, s, Input::default(), true).1.iter().any(|t| t == name);
        assert!(shows(&mut w, &s, "Display 1") && shows(&mut w, &s, "Display 2") && !w.wants_focus());
        // Enter saves, and the keyboard is only held meanwhile.
        bright(&mut w, &s, pencil(1.0), true);
        assert!(w.wants_focus());
        let (acts, _) = bright(&mut w, &s, typed(vec![KeyIn::Text("Left".into()), KeyIn::Enter]), true);
        assert_eq!((acts, w.wants_focus()), (vec![Act::BrightnessName("b".into(), "Left".into())], false));
        s.set_brightness_name("b", "Left");
        assert!(shows(&mut w, &s, "Left") && shows(&mut w, &s, "Display 1") && !shows(&mut w, &s, "Display 2"));
        // Escape saves nothing.
        bright(&mut w, &s, pencil(1.0), true);
        let (acts, _) = bright(&mut w, &s, typed(vec![KeyIn::Text("x".into()), KeyIn::Escape]), true);
        assert!(acts.is_empty() && !w.wants_focus());
        // Text past the longest name is not taken, and an emptied field gives the default label back.
        bright(&mut w, &s, pencil(1.0), true);
        bright(&mut w, &s, typed(vec![KeyIn::Text("x".repeat(MAX_BRIGHTNESS_NAME))]), true);
        assert_eq!(w.renaming, Some(("b".into(), "Left".into())));
        let (acts, _) = bright(&mut w, &s, typed(vec![KeyIn::SelectAll, KeyIn::Backspace, KeyIn::Enter]), true);
        assert_eq!(acts, [Act::BrightnessName("b".into(), String::new())]);
        s.set_brightness_name("b", "");
        assert!(shows(&mut w, &s, "Display 2"));
        // A flyout closed while renaming opens again without the field.
        bright(&mut w, &s, pencil(0.0), true);
        w.opened(&mut Vec::new());
        assert!(!w.wants_focus());
    }
}
