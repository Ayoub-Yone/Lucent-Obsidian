//! Settings › Appearance: the choices made on a picture of the result (icon packs, bar colours) and the colour picker.

use lucent_render::{Quad, Rgba};

use super::{Act, Align, CARD_R, Lang, PILL_H, Pending, Settings, State, Ui, bar_colors, dk, pills, rainbow, set_bar_colors, tr, veil};
use crate::ui::iconpack;
use crate::ui::wallpaper::{self, Motif};
use crate::ui::theme::{self, Theme, with_alpha};

pub(super) const CARD_H: f32 = 78.0;
const GAP: f32 = 10.0;

/// Bar colours to start from: two ends of one light, never the same purple as everyone.
pub(super) const RAMPS: [&str; 12] = [
    "custom/#2A1210/#8A3B1E",
    "custom/#3A2A24/#96593A",
    "custom/#3A0D1A/#9A2740",
    "custom/#2A1B2E/#6B3F5B",
    "custom/#0F1626/#3D5A80",
    "custom/#0B2B33/#1F6F78",
    "custom/#1C2A1A/#4F6838",
    "custom/#1A1C20/#43474F",
    "custom/#D9C9AE/#EFE6D5",
    "custom/#F0CFC6/#F7EAE2",
    "custom/#B9D3E8/#E8F0F5",
    "custom/#E8C547/#F3E2A0",
];
const RAMP_NAMES: [&str; 12] = ["ramp.ember", "ramp.copper", "ramp.cherry", "ramp.plum", "ramp.nightfall", "ramp.tide", "ramp.moss", "ramp.graphite", "ramp.sand", "ramp.blush", "ramp.sky", "ramp.citrus"];

pub(super) fn ramp_name(lang: Lang, v: &str) -> String {
    RAMPS.iter().position(|r| *r == v).map_or_else(String::new, |i| dk(lang, RAMP_NAMES[i], v))
}

fn columns(n: usize) -> usize {
    if n % 4 == 0 { 4 } else { 3 }
}

pub(super) fn cards_h(n: usize) -> f32 {
    let rows = n.div_ceil(columns(n)) as f32;
    rows * CARD_H + (rows - 1.0).max(0.0) * GAP
}

/// Cards `(name, picked)` with a picture each, drawn by `sample(ui, rect, index)`. The one clicked.
pub(super) fn cards(ui: &mut Ui, r: [f32; 4], items: &[(String, bool)], mut sample: impl FnMut(&mut Ui, [f32; 4], usize)) -> Option<usize> {
    let t = ui.t().clone();
    let cols = columns(items.len());
    let w = (r[2] - (cols - 1) as f32 * GAP) / cols as f32;
    let mut hit = None;
    for (i, (name, on)) in items.iter().enumerate() {
        let c = [ui.at(r, (i % cols) as f32 * (w + GAP), w), r[1] + (i / cols) as f32 * (CARD_H + GAP), w, CARD_H];
        let edge = if *on { t.accent } else { veil(&t, if ui.hovered(c) { 0.22 } else { 0.08 }) };
        ui.quad(Quad::new(c[0], c[1], w, CARD_H, veil(&t, if ui.hovered(c) { 0.07 } else { 0.04 })).radius(CARD_R - 2.0).border(if *on { 2.0 } else { 1.0 }, edge));
        sample(ui, [c[0] + 8.0, c[1] + 8.0, w - 16.0, 40.0], i);
        ui.label(name, 12.0, if *on { 600 } else { 500 }, c[0] + 8.0, w - 16.0, c[1] + CARD_H - 15.0, Align::Center, if *on { t.text } else { t.muted });
        if ui.clicked(c) {
            hit = Some(i);
        }
    }
    hit
}

/// A small bar in the colours of `t`.
fn small_bar(ui: &mut Ui, r: [f32; 4], t: &Theme) {
    let round = r[3] * 0.36;
    if t.surface[3] < 0.5 {
        ui.quad(Quad::new(r[0], r[1], r[2], r[3], [1.0, 1.0, 1.0, 0.1]).radius(round).border(1.0, [1.0, 1.0, 1.0, 0.24]));
        return;
    }
    let bar = Quad::new(r[0], r[1], r[2], r[3], t.surface).radius(round).border(1.0, veil(ui.t(), 0.12));
    ui.quad(match t.surface_end {
        Some(end) => bar.ramp(1.0, [0.0, 0.5, 1.0], [t.surface, t.menu, end]),
        None => bar,
    });
}

/// The icon pack on four of the user's own apps, on a bar like theirs.
pub(super) fn icon_sample(ui: &mut Ui, r: [f32; 4], pack: &str, s: &Settings) {
    const STAND_INS: [&str; 4] = [r"C:\Windows\explorer.exe", r"C:\Windows\System32\notepad.exe", r"C:\Windows\System32\Taskmgr.exe", r"C:\Windows\System32\control.exe"];
    let t = theme::theme(&s.theme, &s.accent);
    small_bar(ui, r, &t);
    let pins = ui.cx.data.get("dock:pins").as_array().cloned().unwrap_or_default();
    let mut keys: Vec<String> = pins.iter().filter_map(|p| p.get("iconKey")?.as_str()).filter(|k| iconpack::is_app(k)).map(str::to_string).collect();
    keys.extend(STAND_INS.map(str::to_string));
    keys.truncate(4);
    let prefix = iconpack::prefix(pack, &t);
    let prefix = if prefix.is_empty() { iconpack::ORIGINAL } else { &prefix };
    let edge = 26.0;
    let gap = ((r[2] - 4.0 * edge) / 5.0).clamp(2.0, 10.0);
    let x0 = r[0] + (r[2] - 4.0 * edge - 3.0 * gap) / 2.0;
    for (i, key) in keys.iter().enumerate() {
        ui.app_icon(&format!("{prefix}{key}"), [x0 + i as f32 * (edge + gap), r[1] + (r[3] - edge) / 2.0, edge, edge]);
    }
}

/// A bar in the colour `id`, with what a bar holds: tiles and the time.
pub(super) fn color_sample(ui: &mut Ui, r: [f32; 4], id: &str, s: &Settings) {
    let t = theme::theme(id, &s.accent);
    let r = [r[0], r[1] + 4.0, r[2], r[3] - 8.0];
    small_bar(ui, r, &t);
    let edge = r[3] - 14.0;
    for i in 0..3 {
        ui.quad(Quad::new(r[0] + 9.0 + i as f32 * (edge + 5.0), r[1] + 7.0, edge, edge, with_alpha(t.text, if i == 0 { 0.9 } else { 0.28 })).radius(edge * 0.28));
    }
    ui.label_ltr("12:45", 12.0, 600, r[0], r[2] - 11.0, r[1] + r[3] / 2.0, Align::End, t.text);
}

pub(super) const PICKER_H: f32 = 160.0;

impl State {
    /// The colour picker of the bar: a square (paler to the left, darker down), the hue under it, and one or two ends.
    pub(super) fn color_block(&mut self, ui: &mut Ui, r: [f32; 4], s: &mut Settings, lang: Lang, p: &mut Pending) {
        let t = ui.t().clone();
        let (mut start, mut end) = bar_colors(s);
        let second = self.color_end && end.is_some();
        let now = if second { end.unwrap_or(start) } else { start };
        // A grey has no hue and black no saturation: while the colour is the one just picked, its place in the square is kept.
        let mut hsv = self.picked.as_ref().filter(|(hex, _)| *hex == theme::to_hex(now)).map_or_else(|| theme::hsv(now), |(_, hsv)| *hsv);
        let mut picked = false;

        let side = 178.0;
        let w = r[2] - side - 20.0;
        let sq = [ui.at(r, 0.0, w), r[1], w, r[3] - 28.0];
        if let Some((x, y)) = ui.pad(990, sq) {
            (hsv[1], hsv[2], picked) = (x, 1.0 - y, true);
        }
        let track = [sq[0] + 4.0, r[1] + r[3] - 10.0, w - 8.0, 4.0];
        if let Some(h) = ui.slider(991, track, hsv[0] / 360.0, [0.0; 4], false, 1.0 / 120.0) {
            (hsv[0], picked) = ((h * 360.0).min(359.9), true);
        }
        let round = |q: Quad| q.radius(10.0);
        let (white, black) = ([1.0; 4], [0.0, 0.0, 0.0, 1.0]);
        ui.quad(round(Quad::new(sq[0], sq[1], sq[2], sq[3], theme::from_hsv([hsv[0], 1.0, 1.0]))));
        ui.quad(round(Quad::new(sq[0], sq[1], sq[2], sq[3], white).ramp(1.0, [0.0, 0.5, 1.0], [white, with_alpha(white, 0.5), with_alpha(white, 0.0)])));
        ui.quad(round(Quad::new(sq[0], sq[1], sq[2], sq[3], black).ramp(0.0, [0.0, 0.5, 1.0], [with_alpha(black, 0.0), with_alpha(black, 0.5), black]).border(1.0, veil(&t, 0.12))));
        let knob = |ui: &mut Ui, x: f32, y: f32, c: Rgba| {
            ui.quad(Quad::new(x - 9.0, y - 8.0, 18.0, 18.0, [0.0, 0.0, 0.0, 0.35]).radius(9.0).soft(3.0));
            ui.quad(Quad::new(x - 8.0, y - 8.0, 16.0, 16.0, c).radius(8.0).border(2.5, [1.0; 4]));
        };
        rainbow(ui, track, track[1] + 2.0, false);
        knob(ui, track[0] + hsv[0] / 360.0 * track[2], track[1] + 2.0, theme::from_hsv([hsv[0], 1.0, 1.0]));
        knob(ui, sq[0] + hsv[1] * sq[2], sq[1] + (1.0 - hsv[2]) * sq[3], theme::from_hsv(hsv));

        // The two ends, and what else can be done with them.
        let col = [ui.at(r, w + 20.0, side), r[1], side, r[3]];
        let well = (side - 10.0) / 2.0;
        let ends: Vec<(bool, Rgba)> = [Some((false, start)), end.map(|c| (true, c))].into_iter().flatten().collect();
        let width = if ends.len() == 1 { side } else { well };
        for (is_end, c) in ends {
            let b = [ui.at(col, if is_end { well + 10.0 } else { 0.0 }, width), col[1], width, 46.0];
            let on = is_end == second;
            ui.quad(Quad::new(b[0], b[1], b[2], b[3], c).radius(10.0).border(if on { 2.5 } else { 1.0 }, if on { t.text } else { veil(&t, 0.18) }));
            if ui.clicked(b) {
                self.color_end = is_end;
            }
        }
        let mut changed = false;
        let button = |ui: &mut Ui, n: usize, label: &str| {
            let b = [col[0], col[1] + 58.0 + n as f32 * (PILL_H + 8.0), side, PILL_H];
            pills(ui, b, &[(tr(lang, label_key(label)).to_string(), None, false)], false).is_some()
        };
        if end.is_none() {
            if button(ui, 0, "add") {
                end = Some(crate::ui::wallpaper::second(start));
                (self.color_end, changed) = (true, true);
            }
        } else {
            if button(ui, 0, "swap") {
                (start, end, changed) = (end.unwrap_or(start), Some(start), true);
            }
            if button(ui, 1, "one") {
                (end, self.color_end, changed) = (None, false, true);
            }
        }
        if picked {
            let c = theme::from_hsv(hsv);
            self.picked = Some((theme::to_hex(c), hsv));
            if second { end = Some(c) } else { start = c }
            changed = true;
        }
        if changed {
            set_bar_colors(s, start, end);
            p.changed = true;
        }
    }
}

fn label_key(which: &str) -> &'static str {
    match which {
        "add" => "color.add",
        "swap" => "color.swap",
        _ => "color.one",
    }
}

/// What the bar's colour is taken from (`bar_follow`).
pub(super) const FOLLOWS: [&str; 4] = ["off", "wallpaper", "accent", "lights"];

pub(super) fn follow_name(lang: Lang, v: &str) -> String {
    tr(lang, match v {
        "wallpaper" => "follow.wallpaper",
        "accent" => "follow.windows",
        "lights" => "follow.lights",
        _ => "follow.off",
    })
    .to_string()
}

pub(super) fn pack_name(lang: Lang, v: &str) -> String {
    tr(lang, match v {
        "bar" => "settings.barColor",
        "glyph" => "pack.glyph",
        "accent" => "settings.accent",
        "shape" => "pack.shape",
        "tint" => "pack.tint",
        _ => "pack.original",
    })
    .to_string()
}

/// The groups of Settings › Wallpaper, one section each.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Walls {
    /// Drawn by Lucent: the bar's colours first, then these.
    Drawn,
    Own,
    Windows,
}

const WALL_COLS: usize = 3;
/// Drawn wallpapers after the two in the bar's own colours.
const DRAWN: [(Motif, &str); 7] = [
    (Motif::Folds, "#0B2B33/#1F6F78"),
    (Motif::Lotus, "#2A1210/#8A3B1E"),
    (Motif::Folds, "#0F1626/#3D5A80"),
    (Motif::Lotus, "#1A1C20/#43474F"),
    (Motif::Folds, "#D9C9AE/#EFE6D5"),
    (Motif::Lotus, "#1C2A1A/#4F6838"),
    (Motif::Folds, "#3A0D1A/#9A2740"),
];

fn wall_sources(group: Walls, s: &Settings, data: &crate::widgets::Data) -> Vec<String> {
    let list = |k: &str| data.get("wallpapers")[k].as_array().into_iter().flatten().filter_map(|v| v.as_str()).map(str::to_string).collect();
    match group {
        Walls::Own => list("own"),
        Walls::Windows => list("windows"),
        Walls::Drawn => {
            let (start, end) = bar_colors(s);
            let mine = theme::custom_id(start, end);
            let mine = mine.trim_start_matches("custom/");
            [(Motif::Folds, mine), (Motif::Lotus, mine)].into_iter().chain(DRAWN).map(|(m, c)| wallpaper::drawn_id(m, c)).collect()
        }
    }
}

/// A screen shows a wallpaper picked in Lucent, and its old one is known.
pub(super) fn wall_changed(data: &crate::widgets::Data) -> bool {
    data.get("wallpapers")["before"] == true
}

fn wall_h(w: f32) -> f32 {
    ((w - (WALL_COLS - 1) as f32 * GAP) / WALL_COLS as f32 * 9.0 / 16.0).round()
}

pub(super) fn walls_h(group: Walls, w: f32, s: &Settings, data: &crate::widgets::Data) -> f32 {
    let rows = wall_sources(group, s, data).len().div_ceil(WALL_COLS) as f32;
    let head = if group == Walls::Own { PILL_H + 12.0 } else { 0.0 };
    head + if rows > 0.0 { rows * (wall_h(w) + GAP) - GAP } else { 24.0 }
}

impl State {
    /// The way back once Lucent changed the wallpaper, and the screens to change (when there are several), over the gallery.
    pub(super) fn wall_screens(&mut self, ui: &mut Ui, r: [f32; 4], lang: Lang, p: &mut Pending) {
        let mut top = r[1];
        if wall_changed(ui.cx.data) {
            if pills(ui, [r[0], top, r[2], PILL_H], &[(tr(lang, "wallpaper.back").to_string(), None, false)], false).is_some() {
                p.acts.push(Act::WallpaperBack);
            }
            top += PILL_H + 6.0;
        }
        if self.screens < 2 {
            return;
        }
        let mut items = vec![(tr(lang, "wallpaper.everyScreen").to_string(), None, self.wall_screen == 0)];
        items.extend((1..=self.screens).map(|n| (format!("{} {n}", super::screens_text(lang, 3)), None, self.wall_screen == n)));
        if let Some(i) = pills(ui, [r[0], top, r[2], PILL_H], &items, false) {
            self.wall_screen = i;
        }
    }

    pub(super) fn walls_block(&mut self, ui: &mut Ui, group: Walls, r: [f32; 4], s: &Settings, lang: Lang, p: &mut Pending) {
        let t = ui.t().clone();
        let screen = (self.wall_screen > 0).then_some(self.wall_screen);
        let mut top = r[1];
        if group == Walls::Own {
            let labels = ["wallpaper.add", "wallpaper.folder"].map(|k| (tr(lang, k).to_string(), None, false));
            match pills(ui, [r[0], top, r[2], PILL_H], &labels, false) {
                Some(0) => p.acts.push(Act::WallpaperAdd(self.hwnd, labels[0].0.clone(), screen)),
                Some(_) => p.acts.push(Act::WallpaperFolder),
                None => {}
            }
            top += PILL_H + 12.0;
        }
        let all = wall_sources(group, s, ui.cx.data);
        if all.is_empty() {
            let text = if ui.cx.data.get("wallpapers").is_null() { "wallpaper.loading" } else { "wallpaper.empty" };
            ui.label(tr(lang, text), 12.0, 400, r[0], r[2], top + 12.0, Align::Center, t.muted);
        }
        let shown: Vec<String> = ui.cx.data.get("wallpapers")["shown"].as_array().into_iter().flatten().map(|v| v.as_str().unwrap_or_default().to_string()).collect();
        let shown: Vec<&String> = shown.iter().enumerate().filter(|(i, _)| screen.is_none_or(|n| n == i + 1)).map(|(_, p)| p).collect();
        let (w, h) = ((r[2] - (WALL_COLS - 1) as f32 * GAP) / WALL_COLS as f32, wall_h(r[2]));
        for (i, src) in all.iter().enumerate() {
            let c = [ui.at(r, (i % WALL_COLS) as f32 * (w + GAP), w), top + (i / WALL_COLS) as f32 * (h + GAP), w, h];
            let name = src.rsplit(['\\', '/']).next().unwrap_or(src);
            let name = if group == Walls::Drawn { format!("{} {}", tr(lang, "settings.tab.wallpaper"), i + 1) } else { name.to_string() };
            if ui.clicked_named(c, &name) {
                p.acts.push(Act::WallpaperSet(src.clone(), screen));
            }
            // Only what shows is decoded.
            if !ui.in_view(c) {
                continue;
            }
            ui.quad(Quad::new(c[0], c[1], w, h, t.track).radius(12.0));
            // Each half shows its own layer over the whole card, cut at the middle: the four corners stay round.
            for (n, half) in [[c[0] - 2.0, c[1] - 2.0, w / 2.0 + 2.0, h + 4.0], [c[0] + w / 2.0, c[1] - 2.0, w / 2.0 + 2.0, h + 4.0]].into_iter().enumerate() {
                ui.wall_half(&format!("{}{n}|{src}", wallpaper::THUMB), c, half, n as f32, 12.0);
            }
            let on = !shown.is_empty() && shown.iter().all(|p| wallpaper::is_shown(src, p));
            let hot = ui.hovered(c);
            ui.quad(Quad::new(c[0], c[1], w, h, [0.0; 4]).radius(12.0).border(if on { 2.5 } else { 1.0 }, if on { t.accent } else { veil(&t, if hot { 0.4 } else { 0.12 }) }));
            if on {
                let (x, y) = (ui.at(c, w - 28.0, 20.0) + 10.0, c[1] + 18.0);
                ui.quad(Quad::new(x - 10.0, y - 10.0, 20.0, 20.0, t.accent).radius(10.0));
                ui.glyph(crate::widgets::ui::glyph::CHECK, 10.0, x, y, theme::ink_on(t.accent));
            }
        }
    }
}
