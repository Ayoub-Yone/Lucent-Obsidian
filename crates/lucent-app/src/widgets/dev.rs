//! Developer widgets: GitHub contribution heatmap + notifications, LeetCode, custom API counter (DevWidgets.tsx).
//! The heatmap is a chart: weeks run left to right in every language.

use lucent_render::{Quad, Rgba};
use super::data::{flag, list, num, text};
use super::provider::{self, Mark, parts};
use super::ui::{GREEN, Ui, glyph};
use super::{Act, DockWidget, Need, Span, format};
use crate::ui::paint::Align;
use crate::ui::theme::rgba;

pub fn make(id: &str) -> Option<Box<dyn DockWidget>> {
    Some(match id {
        "github" => Box::new(Github),
        "leetcode" => Box::new(Leetcode),
        "api-counter" => Box::new(ApiCounter),
        _ => return None,
    })
}

/// GitHub's greens above the empty level (which is the theme track).
const GREENS: [Rgba; 4] = [rgba(0x0E, 0x44, 0x29, 1.0), rgba(0x00, 0x6D, 0x32, 1.0), rgba(0x26, 0xA6, 0x41, 1.0), rgba(0x39, 0xD3, 0x53, 1.0)];
const LEETCODE: Rgba = rgba(0xFF, 0xA1, 0x16, 1.0);

/// 0 (none) .. 4 (busiest quarter of the year's best day).
fn level(count: f64, max: f64) -> usize {
    if count <= 0.0 {
        return 0;
    }
    let q = count / max.max(1.0);
    if q > 0.75 {
        4
    } else if q > 0.5 {
        3
    } else if q > 0.25 {
        2
    } else {
        1
    }
}

/// Between two days of the heatmap.
const DAY_GAP: f32 = 1.5;

/// How many of the `have` weeks fill `w` x `h`, and the side of a day: seven days take the height, and the last week
/// that would not quite fit makes them a hair smaller, so the squares end where the room does.
fn heatmap(w: f32, h: f32, have: usize) -> (usize, f32) {
    let day = ((h - 6.0 * DAY_GAP) / 7.0).max(1.0);
    let n = (((w + DAY_GAP) / (day + DAY_GAP)).ceil().max(1.0) as usize).min(have.max(1));
    (n, day.min((w - (n as f32 - 1.0) * DAY_GAP) / n as f32).max(1.0))
}

struct Github;

impl DockWidget for Github {
    fn tile(&mut self, ui: &mut Ui, r: [f32; 4], span: Span) {
        let cx = ui.cx;
        let v = provider::view(cx, "github");
        let Some(d) = v.data else {
            provider::state_tile(ui, r, span, "github", Mark::Brand("github"), "GitHub", &v);
            return;
        };
        let notifications = num(d, "notifications").unwrap_or(0.0);
        if ui.card(r, true) {
            let to = if notifications > 0.0 { "https://github.com/notifications".to_string() } else { format!("https://github.com/{}", text(d, "login")) };
            ui.act(Act::OpenTarget(to));
        }
        // No room for the squares on a side bar: the logo in the middle, with its badge.
        let alone = span == Span::One && cx.settings.side();
        let r = if alone { provider::alone(r, 22.0) } else { r };
        let x = provider::mark(ui, r, "github", 22.0);
        if notifications > 0.0 {
            let label = if flag(d, "notificationsMore") { "50+".to_string() } else { (notifications as i64).to_string() };
            provider::badge(ui, r, 22.0, &label, cx.theme.accent);
        }
        if alone {
            return;
        }
        let all: Vec<Vec<f64>> = list(d, "weeks").iter().map(|w| w.as_array().map_or_else(Vec::new, |days| days.iter().map(|c| c.as_f64().unwrap_or(0.0)).collect())).collect();
        let max = all.iter().flatten().copied().fold(1.0, f64::max);
        if all.is_empty() {
            return;
        }
        let gap = DAY_GAP;
        let (gx, gw, gh) = (x, r[2] - x - 10.0, r[3] - 8.0);
        let (n, cell) = heatmap(gw, gh, all.len());
        let weeks = &all[all.len() - n..];
        let left = if cx.rtl { r[0] + 10.0 } else { r[0] + gx };
        let top = r[1] + (r[3] - (7.0 * cell + 6.0 * gap)) / 2.0;
        let track = cx.theme.track;
        for (w, week) in weeks.iter().enumerate() {
            for (day, count) in week.iter().take(7).enumerate() {
                let c = match level(*count, max) {
                    0 => track,
                    l => GREENS[l - 1],
                };
                ui.quad(Quad::new(left + w as f32 * (cell + gap), top + day as f32 * (cell + gap), cell, cell, c).radius(1.5));
            }
        }
    }

    fn needs(&self, _open: bool) -> Vec<Need> {
        vec![Need::Providers]
    }
}

struct Leetcode;

impl DockWidget for Leetcode {
    fn tile(&mut self, ui: &mut Ui, r: [f32; 4], span: Span) {
        let cx = ui.cx;
        let v = provider::view(cx, "leetcode");
        let Some(d) = v.data else {
            provider::state_tile(ui, r, span, "leetcode", Mark::Brand("leetcode"), "LeetCode", &v);
            return;
        };
        if ui.card(r, true) {
            ui.act(Act::OpenTarget(format!("https://leetcode.com/u/{}/", text(d, "username"))));
        }
        let solved = format::count(cx.lang, num(d, "solved").unwrap_or(0.0));
        if provider::stacked(ui, r, span, "leetcode", &solved, cx.theme.text) {
            return;
        }
        let x = provider::mark(ui, r, "leetcode", 22.0);
        let cy = r[1] + r[3] / 2.0;
        let one = span == Span::One;
        let bar = if one { 0.0 } else { 44.0 + 8.0 };
        let w = r[2] - x - 10.0 - bar;
        let (text_c, muted, small) = (cx.theme.text, cx.theme.muted, cx.size.small);
        if one {
            parts(ui, r, x, w, cy - crate::widgets::ls(7.0), cx.size.font, 600, &[(&solved, text_c)]);
        } else {
            parts(ui, r, x, w, cy - crate::widgets::ls(7.0), cx.size.font, 600, &[(&solved, text_c), (cx.t("leetcode.solved"), muted)]);
        }
        let streak = num(d, "streak").unwrap_or(0.0) as i64;
        let s = if one { streak.to_string() } else { cx.tf("leetcode.streak", &[("count", &streak.to_string())]) };
        ui.glyph(glyph::FIRE, 10.0, ui.at(r, x, 10.0) + 5.0, cy + crate::widgets::ls(8.0), LEETCODE);
        ui.label(&s, small, 400, ui.at(r, x + 13.0, w - 13.0), w - 13.0, cy + crate::widgets::ls(8.0), Align::Start, LEETCODE);
        if !one {
            // Easy / medium / hard share of the solved problems.
            let (e, m, h) = (num(d, "easy").unwrap_or(0.0), num(d, "medium").unwrap_or(0.0), num(d, "hard").unwrap_or(0.0));
            let total = (e + m + h).max(1.0);
            let br = [ui.at(r, r[2] - 10.0 - 44.0, 44.0), cy - crate::widgets::ls(2.5), 44.0, 5.0];
            ui.quad(Quad::new(br[0], br[1], 44.0, 5.0, cx.theme.track).radius(2.5));
            let mut off = 0.0;
            for (share, c) in [(e, rgba(0x00, 0xB8, 0xA3, 1.0)), (m, rgba(0xFF, 0xC0, 0x1E, 1.0)), (h, rgba(0xFF, 0x37, 0x5F, 1.0))] {
                let sw = (share / total) as f32 * 44.0;
                if sw > 0.0 {
                    ui.quad(Quad::new(ui.at(br, off, sw), br[1], sw, 5.0, c).radius(2.5));
                }
                off += sw;
            }
        }
    }

    fn needs(&self, _open: bool) -> Vec<Need> {
        vec![Need::Providers]
    }
}

struct ApiCounter;

impl DockWidget for ApiCounter {
    fn tile(&mut self, ui: &mut Ui, r: [f32; 4], span: Span) {
        let cx = ui.cx;
        let name = cx.t("widget.api-counter.name");
        let v = provider::view(cx, "api_counter");
        let Some(d) = v.data else {
            provider::state_tile(ui, r, span, "api_counter", Mark::Brand("api_counter"), name, &v);
            return;
        };
        ui.card(r, false);
        let value = format::count(cx.lang, num(d, "value").unwrap_or(0.0));
        if provider::stacked(ui, r, span, "api_counter", &value, cx.theme.text) {
            return;
        }
        let x = provider::mark(ui, r, "api_counter", 22.0);
        let cy = r[1] + r[3] / 2.0;
        let w = r[2] - x - 10.0;
        ui.label_ltr(&value, cx.size.font + 5.0, 600, ui.at(r, x, w), w, cy - crate::widgets::ls(6.0), if cx.rtl { Align::End } else { Align::Start }, cx.theme.text);
        let delta = format::signed(cx.lang, num(d, "deltaToday").unwrap_or(0.0));
        let label = text(d, "label");
        if span == Span::One || label.is_empty() {
            parts(ui, r, x, w, cy + crate::widgets::ls(9.0), cx.size.small, 400, &[(&delta, GREEN)]);
        } else {
            parts(ui, r, x, w, cy + crate::widgets::ls(9.0), cx.size.small, 400, &[(label, cx.theme.muted), ("·", cx.theme.muted), (&delta, GREEN)]);
        }
    }

    fn needs(&self, _open: bool) -> Vec<Need> {
        vec![Need::Providers]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fixed 26 weeks left a quarter of the double tile empty.
    #[test]
    fn the_heatmap_fills_its_tile() {
        use crate::widgets::{span_width, tile_height};
        for id in ["xs", "compact", "medium", "large", "60", "72", "48/12"] {
            let size = crate::ui::theme::size(id);
            for span in [Span::One, Span::Two] {
                let (w, h) = (span_width(&size, span) - 50.0, tile_height(&size) - 8.0);
                let (n, day) = heatmap(w, h, 52);
                let (wide, tall) = (n as f32 * (day + DAY_GAP) - DAY_GAP, 7.0 * (day + DAY_GAP) - DAY_GAP);
                assert!(wide <= w + 0.01 && wide > w - 1.0, "{id} {span:?}: {n} weeks take {wide} of {w}");
                assert!(tall <= h + 0.01 && tall > h * 0.75, "{id} {span:?}: {tall} of {h}");
            }
        }
        assert_eq!(heatmap(156.0, 30.0, 4).0, 4, "a new account shows what it has");
    }

    #[test]
    fn heatmap_levels_follow_the_webview_quartiles() {
        assert_eq!(level(0.0, 10.0), 0);
        assert_eq!(level(1.0, 10.0), 1);
        assert_eq!(level(3.0, 10.0), 2);
        assert_eq!(level(6.0, 10.0), 3);
        assert_eq!(level(10.0, 10.0), 4);
        assert_eq!(level(2.0, 0.0), 4, "a max of 0 counts as 1");
    }
}
