//! What every HTTPS-provider widget shares (`useProvider` + `ProviderState`): the provider's data once it has
//! some, else a tile saying it is loading, failed or needs setting up.

use serde_json::Value;

use super::data::text;
use super::ui::{AMBER, Ui, glyph};
use super::{Act, Cx, Span};
use crate::ui::paint::Align;

pub struct View<'a> {
    pub status: &'a str,
    pub data: Option<&'a Value>,
    pub error: Option<&'a str>,
}

pub fn view<'a>(cx: &Cx<'a>, id: &str) -> View<'a> {
    let r = cx.data.provider(id);
    if r.is_null() {
        return View { status: "loading", data: None, error: None };
    }
    View { status: text(r, "status"), data: r.get("data").filter(|d| !d.is_null()), error: r.get("error").and_then(Value::as_str) }
}

/// What a provider tile shows at its start: a Fluent icon or the provider's brand tile.
#[derive(Clone, Copy)]
pub enum Mark<'a> {
    Glyph(char),
    Brand(&'a str),
    /// An AI service's logo, as « Plain AI logos » wants it.
    Ai(&'a str),
}

impl View<'_> {
    /// Simulation mode (`isSample` in the WebView): sample data, sample titles.
    pub fn sample(&self) -> bool {
        self.status == "simulated"
    }
}

/// The unconfigured / error / loading tile. A click on an error tile refetches; on « Set up » it opens Settings on
/// the row that configures the provider.
pub fn state_tile(ui: &mut Ui, r: [f32; 4], span: Span, id: &str, mark: Mark, name: &str, v: &View) {
    let cx = ui.cx;
    let loading = matches!(v.status, "loading" | "refreshing");
    if ui.card(r, !loading) {
        if v.status == "unconfigured" {
            ui.act(Act::Setup(id.to_string()));
        } else {
            ui.act(Act::Refresh(id.to_string()));
        }
    }
    let cy = r[1] + r[3] / 2.0;
    let (text_c, muted) = (cx.theme.text, cx.theme.muted);
    let r = if span == Span::One && cx.settings.side() { alone(r, if matches!(mark, Mark::Glyph(_)) { 18.0 } else { 22.0 }) } else { r };
    let gs = match mark {
        Mark::Glyph(g) => {
            ui.glyph(g, 18.0, ui.at(r, 10.0, 18.0) + 9.0, cy, text_c);
            18.0
        }
        Mark::Brand(b) | Mark::Ai(b) => {
            let s = 22.0_f32.min(r[3] - 8.0);
            let draw = if matches!(mark, Mark::Ai(_)) { super::brand::ai_logo } else { super::brand::brand };
            draw(ui, b, ui.at(r, 10.0, s), cy - s / 2.0, s);
            s
        }
    };
    let x = 10.0 + gs + 8.0;
    let w = r[2] - x - 8.0;
    if span == Span::One {
        return;
    }
    ui.label(name, cx.size.font, 600, ui.at(r, x, w), w, cy - crate::widgets::ls(7.0), Align::Start, text_c);
    let (line, c) = if loading {
        (cx.t("common.loading").to_string(), muted)
    } else if v.status == "error" {
        (v.error.unwrap_or(cx.t("common.error")).to_string(), AMBER)
    } else {
        (cx.t("common.setup").to_string(), muted)
    };
    let small = cx.size.small;
    if v.status == "error" {
        ui.glyph(glyph::FLAG, 9.0, ui.at(r, x, 10.0) + 5.0, cy + crate::widgets::ls(8.0), AMBER);
        let (tx, tw) = (ui.at(r, x + 14.0, w - 14.0), w - 14.0);
        let hovered = ui.hovered(r);
        if !ui.marquee(&line, small, 400, tx, tw, cy + crate::widgets::ls(8.0), c, hovered) {
            ui.label(&line, small, 400, tx, tw, cy + crate::widgets::ls(8.0), Align::Start, c);
        }
    } else {
        ui.label(&line, small, 400, ui.at(r, x, w), w, cy + crate::widgets::ls(8.0), Align::Start, c);
    }
}

/// One line of differently coloured parts from `x` (offset from the reading start of `r`) within `w`, centred on `cy`;
/// a part that does not fit is ellipsized and the rest dropped.
#[allow(clippy::too_many_arguments)]
pub fn parts(ui: &mut Ui, r: [f32; 4], x: f32, w: f32, cy: f32, size: f32, weight: u16, parts: &[(&str, lucent_render::Rgba)]) {
    let space = ui.measure(" ", size, weight);
    let mut off = 0.0;
    for (t, c) in parts {
        let room = w - off;
        if room <= 1.0 {
            break;
        }
        off += ui.label(t, size, weight, ui.at(r, x + off, room), room, cy, Align::Start, *c) + space;
    }
}

/// The part of `r` where a `s` px mark at offset 10 sits in the middle: a side bar's tile with a mark and no text.
pub fn alone(r: [f32; 4], s: f32) -> [f32; 4] {
    [r[0] + (r[2] - s) / 2.0 - 10.0, r[1], s + 20.0, r[3]]
}

/// The provider's brand tile, 16 px over its figure: a side bar's small tile. False when the tile keeps its row.
pub fn stacked(ui: &mut Ui, r: [f32; 4], span: Span, id: &str, value: &str, color: lucent_render::Rgba) -> bool {
    let Some((x, y)) = ui.stacked(r, span, value, color) else { return false };
    let s = crate::widgets::ls(16.0);
    super::brand::brand(ui, id, x - s / 2.0, y - s / 2.0, s);
    true
}

/// The provider's brand tile at the reading start of `r`, `s` px, vertically centred; returns the offset after it.
pub fn mark(ui: &mut Ui, r: [f32; 4], id: &str, s: f32) -> f32 {
    super::brand::brand(ui, id, ui.at(r, 10.0, s), r[1] + (r[3] - s) / 2.0, s);
    10.0 + s + 8.0
}

/// A count badge (`-end-1.5 -top-1.5`) on the top end corner of a `s` px mark at offset 10.
pub fn badge(ui: &mut Ui, r: [f32; 4], s: f32, label: &str, fill: lucent_render::Rgba) {
    let bw = (ui.measure(label, 9.0, 700) + 8.0).max(15.0);
    let top = r[1] + (r[3] - s) / 2.0 - 6.0;
    let x = ui.at(r, 10.0 + s + 6.0 - bw, bw);
    ui.quad(lucent_render::Quad::new(x, top, bw, 15.0, fill).radius(7.5));
    ui.label_ltr(label, 9.0, 700, x, bw, top + 7.5, Align::Center, [1.0; 4]);
}
