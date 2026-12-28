//! Trending: what people search for right now in this country (Google Trends), one at a time on the bar, the whole
//! list in the flyout, a click to read about it.

use std::time::{Duration, Instant};

use lucent_render::Quad;

use super::data::{num, text};
use super::ui::{Ui, glyph};
use super::{Act, Cx, DockWidget, Span};
use crate::ui::paint::Align;
use crate::ui::theme::with_alpha;

pub fn make(id: &str) -> Option<Box<dyn DockWidget>> {
    (id == "trends").then(|| Box::new(Trends { asked: None }) as Box<dyn DockWidget>)
}

/// How long one trend stays on the bar, and how long the next takes to slide in (s).
const STAY: f32 = 8.0;
const SLIDE: f32 = 0.35;
const FRESH: Duration = Duration::from_secs(30 * 60);
/// After a failed read (no network).
const RETRY: Duration = Duration::from_secs(2 * 60);

struct Trends {
    asked: Option<Instant>,
}

/// Which trend shows at `ms` (Unix) and how far it has slid in, 0..1. The same on every bar. Pure.
fn turn(ms: i64, count: usize) -> (usize, f32) {
    let stay = (STAY * 1000.0) as i64;
    ((ms.div_euclid(stay) % count.max(1) as i64) as usize, (ms.rem_euclid(stay) as f32 / 1000.0 / SLIDE).min(1.0))
}

fn still(cx: &Cx) -> bool {
    crate::motion::reduced() || cx.settings.eco_mode || lucent_core::win32::os::eco()
}

/// « 10 k+ searches ».
fn searches(cx: &Cx, n: f64) -> String {
    cx.t("trends.searches").replace("{n}", &super::format::count(cx.lang, n))
}

impl Trends {
    fn ask(&mut self, ui: &mut Ui) {
        let failed = ui.cx.data.get("trends").get("error").is_some();
        if self.asked.is_none_or(|t| t.elapsed() > if failed { RETRY } else { FRESH }) {
            self.asked = Some(Instant::now());
            ui.act(Act::Trends);
        }
    }
}

impl DockWidget for Trends {
    fn tile(&mut self, ui: &mut Ui, r: [f32; 4], span: Span) {
        self.ask(ui);
        let cx = ui.cx;
        if ui.card(r, true) {
            ui.toggle_flyout = true;
        }
        let (cy, t) = (r[1] + r[3] / 2.0, cx.theme);
        if span == Span::One {
            ui.glyph(glyph::FIRE, 18.0, r[0] + r[2] / 2.0, cy, t.accent);
            return;
        }
        ui.glyph(glyph::FIRE, 18.0, ui.at(r, 10.0, 18.0) + 9.0, cy, t.accent);
        let x = 10.0 + 18.0 + 8.0;
        let w = r[2] - x - 10.0;
        let (big, small) = (cx.size.font, cx.size.small);
        let data = cx.data.get("trends");
        let Some(list) = data.as_array().filter(|l| !l.is_empty()) else {
            ui.label(cx.t("widget.trends.name"), big, 600, ui.at(r, x, w), w, cy - crate::widgets::ls(7.0), Align::Start, t.text);
            let line = if data.is_null() { cx.t("common.loading") } else { cx.t("trends.offline") };
            ui.label(line, small, 400, ui.at(r, x, w), w, cy + crate::widgets::ls(8.0), Align::Start, t.muted);
            return;
        };
        let (i, slid) = turn(cx.now.timestamp_millis(), list.len().min(10));
        let slid = if still(cx) { 1.0 } else { 1.0 - (1.0 - slid).powi(3) };
        let rise = (1.0 - slid) * 7.0;
        let item = &list[i];
        ui.label(text(item, "title"), big, 600, ui.at(r, x, w), w, cy - crate::widgets::ls(7.0) + rise, Align::Start, with_alpha(t.text, t.text[3] * slid));
        ui.label(&searches(cx, num(item, "searches").unwrap_or(0.0)), small, 400, ui.at(r, x, w), w, cy + crate::widgets::ls(8.0) + rise, Align::Start, with_alpha(t.muted, t.muted[3] * slid));
    }

    fn flyout_width(&self, _cx: &Cx) -> Option<f32> {
        Some(340.0)
    }

    fn flyout(&mut self, ui: &mut Ui, r: [f32; 4]) -> f32 {
        self.ask(ui);
        let cx = ui.cx;
        let t = cx.theme;
        let data = cx.data.get("trends");
        let list = data.as_array().map_or(&[][..], Vec::as_slice);
        let mut y = r[1];
        ui.label(cx.t("widget.trends.name"), cx.size.font, 600, r[0], r[2], y + 9.0, Align::Start, t.text);
        ui.label("Google Trends", 10.5, 400, r[0], r[2], y + 9.0, Align::End, t.faint);
        y += 24.0;
        if list.is_empty() {
            let line = if data.is_null() { cx.t("common.loading") } else { cx.t("trends.offline") };
            ui.label(line, 12.0, 400, r[0], r[2], y + 24.0, Align::Center, t.muted);
            return y + 48.0 - r[1];
        }
        let row_h = 38.0;
        let content = list.len() as f32 * row_h;
        let view = [r[0], y, r[2], content.min(342.0)];
        let most = num(&list[0], "searches").unwrap_or(1.0).max(1.0);
        ui.scroll(1, view, content, |ui, off| {
            for (i, item) in list.iter().enumerate() {
                let row = [r[0], view[1] - off + i as f32 * row_h, r[2], row_h - 2.0];
                if row[1] + row_h < view[1] || row[1] > view[1] + view[3] {
                    continue;
                }
                if ui.row(row) {
                    ui.act(Act::Open(format!("https://www.google.com/search?q={}", super::search::encode(text(item, "title")))));
                    ui.close_flyout = true;
                }
                let cy = row[1] + row[3] / 2.0;
                ui.label_ltr(&(i + 1).to_string(), 12.0, 600, ui.at(row, 6.0, 20.0), 20.0, cy, Align::Center, if i < 3 { t.accent } else { t.muted });
                let n = num(item, "searches").unwrap_or(0.0);
                let tw = row[2] - 34.0 - 74.0;
                ui.label(text(item, "title"), 12.5, 600, ui.at(row, 34.0, tw), tw, cy, Align::Start, t.text);
                // Square root: 100 and 10 000 searches both leave a readable bar.
                let bar = 58.0 * ((n / most).sqrt() as f32).clamp(0.04, 1.0);
                ui.label_ltr(&format!("{}+", super::format::count(cx.lang, n)), 10.5, 400, ui.at(row, row[2] - 66.0, 58.0), 58.0, cy - 5.0, Align::End, t.muted);
                ui.quad(Quad::new(ui.at(row, row[2] - 8.0 - bar, bar), cy + 6.0, bar, 3.0, with_alpha(t.accent, 0.75)).radius(1.5));
            }
        });
        y + view[3] - r[1]
    }

    fn tick(&self, cx: &Cx, _open: bool) -> Option<f32> {
        let count = cx.data.get("trends").as_array().map_or(0, Vec::len);
        if count < 2 {
            return Some(30.0);
        }
        let ms = cx.now.timestamp_millis();
        if !still(cx) && turn(ms, count).1 < 1.0 {
            return Some(1.0 / 60.0);
        }
        Some(STAY - ms.rem_euclid((STAY * 1000.0) as i64) as f32 / 1000.0 + 0.004)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trends_take_turns_and_slide_in() {
        let stay = (STAY * 1000.0) as i64;
        assert_eq!(turn(0, 3), (0, 0.0));
        assert_eq!(turn(stay - 1, 3), (0, 1.0));
        assert_eq!(turn(stay * 2, 3).0, 2);
        assert_eq!(turn(stay * 3 + 100, 3).0, 0);
        assert!(turn(stay + 100, 3).1 > 0.2 && turn(5, 0).0 == 0);
    }
}
