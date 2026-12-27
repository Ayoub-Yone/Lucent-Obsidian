//! Brightness (BrightnessWidget.tsx): a slider per lit screen, and in the flyout the squares that turn screens off and
//! back on (`screen_off`).

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use lucent_core::i18n::{Lang, bi};
use lucent_core::win32::screen_off;
use lucent_render::Quad;

use super::audio::{Pending, resolve};
use super::data::{flag, num, text};
use super::format;
use super::ui::{AMBER, Ui, glyph, text_w};
use super::{Act, Cx, DockWidget, Need, Span, span_width};
use crate::dock::Measure;
use crate::ui::paint::Align;
use crate::ui::theme::Size;

pub fn make(id: &str) -> Option<Box<dyn DockWidget>> {
    (id == "brightness").then(|| Box::new(Brightness::default()) as Box<dyn DockWidget>)
}

/// Screens: the laptop panel (WMI) and DDC/CI monitors. Wheel over the tile: ±5 % on every display.
#[derive(Default)]
struct Brightness {
    local: HashMap<String, Pending>,
    /// The monitors ticked for « Turn off » or « Turn on ».
    picked: HashSet<String>,
    /// The monitors, re-read a few times a second while the flyout is open.
    screens: Option<(Vec<screen_off::Screen>, Instant)>,
}

impl Brightness {
    /// The displays with any local level applied: (id, label, percent).
    fn displays(&mut self, cx: &Cx) -> Vec<(String, String, f64)> {
        let screens = self.screens();
        let all = cx.data.get("brightness");
        let all = all.as_array().map_or(&[][..], Vec::as_slice);
        let first_internal = all.first().is_some_and(|d| flag(d, "internal"));
        all.iter()
            .enumerate()
            .filter_map(|(i, d)| {
                let id = text(d, "id").to_string();
                let matches = |s: &&screen_off::Screen| if flag(d, "internal") { s.internal } else { id.starts_with(&format!("ddc:{}:", s.device)) };
                // The same number as the monitor's square below. A dark one has no slider.
                let screen = screens.iter().filter(matches).find(|s| !s.off);
                if screen.is_none() && screens.iter().any(|s| matches(&s)) {
                    return None;
                }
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
                    let n = screen.map_or(i + 1 - usize::from(first_internal), |s| s.number as usize);
                    cx.tf("brightness.monitor", &[("n", &n.to_string())])
                } else {
                    name.to_string()
                };
                Some((id, label, v))
            })
            .collect()
    }

    fn set(&mut self, ui: &mut Ui, id: &str, v: f64) {
        let v = v.clamp(0.0, 100.0).round();
        self.local.insert(id.to_string(), Pending { value: v, at: Instant::now() });
        ui.act(Act::Brightness(id.to_string(), v as u32));
    }

    fn screens(&mut self) -> Vec<screen_off::Screen> {
        if self.screens.as_ref().is_none_or(|(_, at)| at.elapsed().as_millis() >= 500) {
            self.screens = Some((screen_off::screens(), Instant::now()));
        }
        self.screens.as_ref().map(|s| s.0.clone()).unwrap_or_default()
    }

    /// One numbered square per monitor, ticked by a click, then the buttons that turn the ticked ones off or on. Returns the y under it.
    fn screen_picker(&mut self, ui: &mut Ui, r: [f32; 4], y: f32) -> f32 {
        const TILE: f32 = 44.0;
        const GAP: f32 = 8.0;
        let cx = ui.cx;
        let (text_c, faint, track, hover_c) = (cx.theme.text, cx.theme.faint, cx.theme.track, cx.theme.card_hover);
        let small = cx.size.small;
        ui.wake_in(0.6);
        let screens = self.screens();
        if screens.is_empty() {
            return y;
        }
        self.picked.retain(|id| screens.iter().any(|s| &s.id == id));
        let title = bi(cx.lang, "Éteindre des écrans", "Turn screens off");
        ui.label(title, small - 1.0, 600, r[0], r[2], y + 6.0, Align::Start, faint);
        let top = y + 18.0;
        let columns = (((r[2] + GAP) / (TILE + GAP)) as usize).max(1);
        // The highlight is the theme's own foreground (white on dark glass), its ink the opposite.
        let inverse = if text_c[0] + text_c[1] + text_c[2] > 1.5 { [0.0, 0.0, 0.0, 0.85] } else { [1.0, 1.0, 1.0, 1.0] };
        for (i, s) in screens.iter().enumerate() {
            let x = ui.at(r, (i % columns) as f32 * (TILE + GAP), TILE);
            let tile = [x, top + (i / columns) as f32 * (TILE + GAP), TILE, TILE];
            let on = self.picked.contains(&s.id);
            let fill = if on { text_c } else if ui.hovered(tile) { hover_c } else { track };
            ui.quad(Quad::new(tile[0], tile[1], tile[2], tile[3], fill).radius(10.0));
            let ink = if on { inverse } else if s.off { faint } else { text_c };
            // A small monitor: gray edges, neck and foot; the screen is lit or dark.
            let edge = if on { [0.45, 0.45, 0.45, 1.0] } else { faint };
            let mid = tile[0] + TILE / 2.0;
            ui.quad(Quad::new(mid - 10.0, tile[1] + 8.0, 20.0, 13.0, edge).radius(3.0));
            let glass = if s.off { [0.0, 0.0, 0.0, 0.9] } else { ink };
            ui.quad(Quad::new(mid - 8.5, tile[1] + 9.5, 17.0, 10.0, glass).radius(2.0));
            ui.quad(Quad::new(mid - 1.0, tile[1] + 21.0, 2.0, 3.0, edge));
            ui.quad(Quad::new(mid - 6.0, tile[1] + 24.0, 12.0, 2.0, edge).radius(1.0));
            ui.label_ltr(&s.number.to_string(), small, 600, tile[0], TILE, tile[1] + 35.0, Align::Center, ink);
            if ui.clicked(tile) {
                if !self.picked.remove(&s.id) {
                    self.picked.insert(s.id.clone());
                }
            }
        }
        let rows = screens.len().div_ceil(columns) as f32;
        self.screen_actions(ui, r, top + rows * (TILE + GAP), &screens)
    }

    /// Under the squares: the buttons for the ticked monitors, and how to bring screens back.
    fn screen_actions(&mut self, ui: &mut Ui, r: [f32; 4], mut y: f32, screens: &[screen_off::Screen]) -> f32 {
        let cx = ui.cx;
        let (s, lang, small) = (cx.settings, cx.lang, cx.size.small);
        let faint = cx.theme.faint;
        let click = (s.screens_wake_click != "off").then(|| s.screens_wake_click.clone());

        if let Some(n) = screen_off::stuck() {
            let line = format!("{} {n}: {}", bi(lang, "Écran", "Monitor"), bi(lang, "appuyez sur son bouton", "press its power button"));
            ui.label(&line, small - 1.0, 400, r[0], r[2], y + 6.0, Align::Start, faint);
            y += 16.0;
        }
        if !self.picked.is_empty() {
            // Each button acts on the ticked monitors it applies to.
            let ticked = |off: bool| screens.iter().filter(|m| m.off == off && self.picked.contains(&m.id)).map(|m| m.id.clone()).collect::<Vec<_>>();
            let (lit, dark) = (ticked(false), ticked(true));
            let mut x = 0.0;
            for (ids, label, turn_off) in [(lit, bi(lang, "Éteindre", "Turn off"), true), (dark, bi(lang, "Allumer", "Turn on"), false)] {
                if ids.is_empty() {
                    continue;
                }
                let (area, clicked) = ui.pill_button(ui.at(r, x, 0.0), y + 10.0, label, small, cx.rtl);
                x += area[2] + 6.0;
                if clicked {
                    ids.iter().for_each(|id| {
                        self.picked.remove(id);
                    });
                    ui.act(if turn_off {
                        let wake = screen_off::Wake { key: s.screens_wake_key.clone(), click: click.clone() };
                        Act::ScreensOff(ids, wake)
                    } else {
                        Act::ScreensOn(ids)
                    });
                }
            }
            y += 26.0;
        }

        for hint in wake_hints(lang, &s.screens_wake_key, click.as_deref()) {
            ui.label(&hint, small - 1.0, 400, r[0], r[2], y + 6.0, Align::Start, faint);
            y += 16.0;
        }
        y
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
        fixed.max(name.max(text_w(m, &format::percent(cx.lang, 100.0), size.font + 4.0, 600)) + 48.0)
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
        if lines != 0.0 {
            for (id, _, v) in &list {
                self.set(ui, id, v + if lines > 0.0 { 5.0 } else { -5.0 });
            }
        }
        let main = list.first().map(|d| d.2);
        let cy = r[1] + r[3] / 2.0;
        let pad = 10.0;
        let sun = if main.is_some_and(|v| v < 40.0) { '\u{EC8A}' } else { glyph::SUN };
        let big = main.map_or_else(|| "–".to_string(), |v| format::percent(cx.lang, v));
        if let Some((x, y)) = ui.stacked(r, span, &big, cx.theme.text) {
            ui.glyph(sun, 16.0, x, y, AMBER);
            return;
        }
        ui.glyph(sun, 18.0, ui.at(r, pad, 18.0) + 9.0, cy, AMBER);
        let w = r[2] - pad * 2.0 - 26.0;
        let x = ui.at(r, pad + 26.0, w);
        let loaded = !cx.data.get("brightness").is_null();
        if span == Span::One {
            ui.label_ltr(&big, cx.size.font + 4.0, 600, x, w, cy - crate::widgets::ls(5.0), if cx.rtl { Align::End } else { Align::Start }, cx.theme.text);
            let sub = if main.is_none() && loaded { cx.t("brightness.none") } else { cx.t("brightness.short") };
            ui.label(sub, cx.size.small, 400, x, w, cy + crate::widgets::ls(10.0), Align::Start, cx.theme.muted);
            return;
        }
        let Some(v) = main else {
            ui.label(if loaded { cx.t("brightness.none") } else { "–" }, cx.size.small, 400, x, w, cy, Align::Start, cx.theme.muted);
            return;
        };
        let vw = 38.0;
        let sw = w - vw - 8.0;
        if let Some(nv) = ui.slider(1, [ui.at([x, 0.0, w, 0.0], 0.0, sw), cy - crate::widgets::ls(2.0), sw, 4.0], v as f32 / 100.0, AMBER, cx.rtl, 0.05) {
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
        let mut y = r[1] + 30.0;
        for (k, (id, label, v)) in self.displays(cx).into_iter().enumerate() {
            let pct = format::percent(cx.lang, v);
            let pw = text_w(ui.m, &pct, small, 400);
            ui.label(&label, small, 400, ui.at(r, 0.0, r[2] - pw - 8.0), r[2] - pw - 8.0, y + 7.0, Align::Start, cx.theme.text);
            ui.label_ltr(&pct, small, 400, ui.at(r, r[2] - pw, pw), pw + 1.0, y + 7.0, Align::Start, cx.theme.muted);
            if let Some(nv) = ui.slider(10 + k as u64, [r[0] + 7.0, y + 22.0, r[2] - 14.0, 4.0], v as f32 / 100.0, AMBER, cx.rtl, 0.05) {
                self.set(ui, &id, nv as f64 * 100.0);
            }
            y += 40.0;
        }
        ui.label(cx.t("brightness.hint"), small - 1.0, 400, r[0], r[2], y + 6.0, Align::Start, cx.theme.faint);
        y = self.screen_picker(ui, r, y + 20.0);
        y - r[1]
    }

    fn needs(&self, _open: bool) -> Vec<Need> {
        vec![Need::Brightness]
    }
}

/// How to bring the screens back: the shortcut, and the click when one is set.
fn wake_hints(lang: Lang, key: &str, click: Option<&str>) -> Vec<String> {
    let mut hints = vec![format!("{}: {}", bi(lang, "Tout rallumer", "Wake all"), screen_off::wake_key_label(key))];
    if let Some(button) = click {
        let how = match button {
            "left" => bi(lang, "Ou clic gauche, tout éteint", "Or left click when all are off"),
            "right" => bi(lang, "Ou clic droit, tout éteint", "Or right click when all are off"),
            "any" => bi(lang, "Ou tout bouton, tout éteint", "Or any mouse button when all are off"),
            _ => bi(lang, "Ou clic central, tout éteint", "Or middle click when all are off"),
        };
        hints.push(how.to_string());
    }
    hints
}
