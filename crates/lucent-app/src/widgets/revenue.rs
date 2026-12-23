//! Founder revenue metrics: Stripe, Polar, Dodo Payments, DataFast (RevenueWidgets.tsx).
//! 1x1: 30-day total · 2x1: total + sparkline + delta · 3x1: total, goal ring, net sparkline.

use serde_json::Value;

use super::data::{list, num, text};
use super::provider::{self, Mark, parts};
use super::ui::{GREEN, RED, Ui, glyph};
use super::{DockWidget, Need, Span, brand, format};
use crate::ui::paint::Align;

pub fn make(id: &str) -> Option<Box<dyn DockWidget>> {
    let (id, name) = match id {
        "stripe" => ("stripe", "Stripe"),
        "polar" => ("polar", "Polar"),
        "dodo" => ("dodo", "Dodo"),
        "datafast" => ("datafast", "DataFast"),
        _ => return None,
    };
    Some(Box::new(Revenue { id, name }))
}

struct Revenue {
    id: &'static str,
    name: &'static str,
}

/// `Delta`: an up / down chevron and the absolute change.
// shortcut: the WebView's ▲ / ▼ are drawn with the Fluent chevrons (the text font may lack the triangles).
fn delta(ui: &mut Ui, x: f32, cy: f32, size: f32, v: f64, end: bool) -> f32 {
    let up = v >= 0.0;
    let c = if up { GREEN } else { RED };
    let label = format::percent(ui.cx.lang, v.abs());
    let w = size + 2.0 + ui.measure(&label, size, 600);
    let x0 = if end { x - w } else { x };
    ui.glyph(if up { glyph::UP } else { glyph::DOWN }, size - 2.0, x0 + size / 2.0, cy, c);
    ui.label_ltr(&label, size, 600, x0 + size + 2.0, w - size - 2.0, cy, Align::Start, c);
    w
}

impl DockWidget for Revenue {
    fn tile(&mut self, ui: &mut Ui, r: [f32; 4], span: Span) {
        let cx = ui.cx;
        let v = provider::view(cx, self.id);
        let Some(d) = v.data else {
            provider::state_tile(ui, r, span, self.id, Mark::Brand(self.id), self.name, &v);
            return;
        };
        ui.card(r, false);
        let cur = text(d, "currency");
        let total = num(d, "total30d").unwrap_or(0.0);
        let goal = num(d, "goal").unwrap_or(0.0);
        let change = num(d, "deltaPercent").unwrap_or(0.0);
        let daily: Vec<f32> = list(d, "daily").iter().filter_map(Value::as_f64).map(|x| x as f32).collect();
        let color = if change >= 0.0 { GREEN } else { RED };
        let cy = r[1] + r[3] / 2.0;
        let (text_c, muted, small) = (cx.theme.text, cx.theme.muted, cx.size.small);
        let big = format::money(cx.lang, total, cur, true);
        if provider::stacked(ui, r, span, self.id, &big, text_c) {
            return;
        }
        let x = provider::mark(ui, r, self.id, 22.0);
        let sub = match span {
            Span::One => cx.t("revenue.days30").to_string(),
            Span::Three => cx.tf("revenue.providerDaysShort", &[("name", self.name)]),
            _ => cx.tf("revenue.providerDays30", &[("name", self.name)]),
        };
        let large = cx.size.font + 5.0;
        // The total column is as wide as its readings; the rest of the card holds the charts.
        let room = match span {
            Span::Two => r[2] - x - 10.0 - 64.0,
            Span::Three => r[2] * 0.3,
            _ => r[2] - x - 10.0,
        };
        let tw = (ui.measure(&big, large, 600).max(ui.measure(&sub, small, 400)) + 2.0).min(room);
        ui.label_ltr(&big, large, 600, ui.at(r, x, tw), tw, cy - crate::widgets::ls(6.0), if cx.rtl { Align::End } else { Align::Start }, text_c);
        ui.label(&sub, small, 400, ui.at(r, x, tw), tw, cy + crate::widgets::ls(9.0), Align::Start, muted);
        let end = r[2] - 10.0;
        match span {
            Span::One | Span::Auto => {}
            Span::Two => {
                let sr = [ui.at(r, end - 58.0, 58.0), cy - crate::widgets::ls(14.0), 58.0, 16.0];
                ui.spark(sr, &daily, None, color);
                let ex = if cx.rtl { r[0] + 10.0 } else { r[0] + end };
                delta(ui, ex, cy + crate::widgets::ls(9.0), small, change, !cx.rtl);
            }
            Span::Three => {
                let sw = 56.0;
                let sr = [ui.at(r, end - sw, sw), cy - crate::widgets::ls(13.0), sw, 15.0];
                ui.spark(sr, &daily, None, color);
                let net = format::money(cx.lang, num(d, "net30d").unwrap_or(0.0), cur, true);
                let ex = if cx.rtl { r[0] + 10.0 } else { r[0] + end };
                let dw = delta(ui, ex, cy + crate::widgets::ls(9.0), small, change, !cx.rtl);
                let nw = ui.measure(&net, small, 400) + 4.0;
                ui.label_ltr(&net, small, 400, ui.at(r, end - dw - nw, nw), nw, cy + crate::widgets::ls(9.0), Align::Start, text_c);
                // Goal ring and its two lines between the total and the charts.
                let gx = x + tw + 10.0;
                let room = end - sw.max(dw + nw) - 8.0 - gx;
                if room > 40.0 {
                    let pct = if goal > 0.0 { total / goal * 100.0 } else { 0.0 };
                    let rc = (ui.at(r, gx, 28.0) + 14.0, cy);
                    brand::ring(ui, rc, 28.0, 3.5, pct as f32, cx.theme.accent);
                    let lw = room - 34.0;
                    let of = cx.tf("revenue.of", &[("current", &big), ("goal", &format::money(cx.lang, goal, cur, true))]);
                    parts(ui, r, gx + 34.0, lw, cy - crate::widgets::ls(7.0), small, 400, &[(&of, text_c)]);
                    let g = cx.tf("revenue.goal", &[("percent", &pct.round().to_string())]);
                    parts(ui, r, gx + 34.0, lw, cy + crate::widgets::ls(8.0), small, 400, &[(&g, muted)]);
                }
            }
        }
    }

    fn needs(&self, _open: bool) -> Vec<Need> {
        vec![Need::Providers]
    }
}
