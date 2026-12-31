//! AI usage-limit trackers: Claude, ChatGPT, Gemini, Antigravity, OpenRouter, Grok, DeepSeek, GLM (AiUsageWidgets.tsx). Tiles show slim bars
//! (green, amber / red near the limit) with reset times and an alert ring past the Settings › Automations thresholds;
//! a click opens the telemetry flyout: every tier, this window's burn chart with its projection to 100 %, the plan
//! and a Refresh that re-reads the provider at once. `ai-usage` puts Claude and ChatGPT in one tile, a row each.
//! Its two rows can be pinned to chosen limits in its flyout, and « Service colors » turns every bar into a gradient.
//
// shortcut: the burn chart's history lives in memory (the WebView kept it in localStorage), so after a restart the
// chart starts as a straight line from the window's start; persist the samples in `kv` if that matters.

use chrono::{DateTime, Datelike, Local, TimeZone};
use lucent_core::automations::burn;
use lucent_render::{Quad, Rgba};
use serde_json::Value;

use super::data::{list, num, text};
use super::provider::{self, Mark, parts};
use super::ui::{AMBER, RED, Ui, glyph, text_w};
use super::{Act, Cx, DockWidget, Need, Span, brand, format, option_choice, span_width, spend_chart};
use crate::dock::Measure;
use crate::ui::paint::Align;
use crate::ui::theme::{Size, rgba, with_alpha};

const GREEN: Rgba = rgba(0x22, 0xC5, 0x5E, 1.0);
const CORAL: Rgba = rgba(0xEF, 0x44, 0x44, 1.0);

/// An AI provider's id and display name (`accounts::AI_PROVIDERS`).
pub fn provider(id: &str) -> Option<(&'static str, &'static str)> {
    lucent_core::providers::accounts::ai(id).map(|p| (p.id, p.name))
}

pub fn make(id: &str) -> Option<Box<dyn DockWidget>> {
    if id == "ai-usage" {
        return Some(Box::new(AiUsageAll { services: [provider("claude")?, provider("chatgpt")?] }));
    }
    let (id, name) = provider(id)?;
    Some(Box::new(AiUsage { id, name, history: Vec::new(), today: false }))
}

/// One usage tier as the provider reports it (`UsageTier`).
struct Tier<'a> {
    key: &'a str,
    label: &'a str,
    percent: f64,
    /// The provider sent no figure for it: « -- », never « 0 % ».
    missing: bool,
    /// Unix ms of the next reset.
    resets: Option<i64>,
    window_secs: Option<f64>,
}

fn tiers(d: &Value) -> Vec<Tier<'_>> {
    list(d, "tiers")
        .iter()
        .map(|t| Tier {
            key: text(t, "key"),
            label: text(t, "label"),
            percent: num(t, "percent").unwrap_or(0.0),
            missing: t["usageMissing"] == true || num(t, "percent").is_none(),
            resets: DateTime::parse_from_rfc3339(text(t, "resetsAt")).ok().map(|d| d.timestamp_millis()),
            window_secs: num(t, "windowSeconds").filter(|w| *w > 0.0),
        })
        .collect()
}

/// `usageColor`: red from 90 %, amber from 70 %.
fn usage_color(p: f64, base: Rgba) -> Rgba {
    if p >= 90.0 {
        RED
    } else if p >= 70.0 {
        AMBER
    } else {
        base
    }
}

/// Usage runs ahead of the elapsed share of the window by 15 points or more (from 40 %).
fn ahead_of_pace(t: &Tier, now: i64) -> bool {
    let (Some(w), Some(reset)) = (t.window_secs, t.resets) else { return false };
    if t.missing || t.percent < 40.0 {
        return false;
    }
    let elapsed = 1.0 - (reset - now) as f64 / 1000.0 / w;
    elapsed > 0.0 && elapsed <= 1.0 && t.percent - elapsed * 100.0 >= 15.0
}

/// Straight-line burn since the window opened (usage is 0 % at every reset): `lucent_core::automations::burn`.
fn projection(t: &Tier, now: i64) -> Option<burn::Projection> {
    if t.missing {
        return None;
    }
    burn::projection(t.percent, t.resets, t.window_secs, now)
}

/// The tier the chart follows: the longest window, the first of equals (Weekly before Opus, like the stable JS sort).
fn chart_tier<'t, 'a>(tiers: &'t [Tier<'a>]) -> Option<&'t Tier<'a>> {
    tiers.iter().filter(|t| !t.missing && t.window_secs.is_some() && t.resets.is_some()).min_by(|a, b| b.window_secs.partial_cmp(&a.window_secs).unwrap_or(std::cmp::Ordering::Equal))
}

/// The tier closest to its limit, the first of equals; None when no tier has a figure.
fn most_used<'t, 'a>(tiers: &'t [Tier<'a>]) -> Option<&'t Tier<'a>> {
    tiers.iter().filter(|t| !t.missing).reduce(|top, t| if t.percent > top.percent { t } else { top })
}

/// The bar colour of a service far from its limits.
fn usage_accent(cx: &Cx, id: &str) -> Rgba {
    if cx.settings.ai_colors {
        brand::usage_base(cx.theme, id)
    } else if id == "chatgpt" {
        cx.theme.accent
    } else {
        GREEN
    }
}

/// Where the service's colour ends, amber sits and red begins, as shares of the whole track: a short bar never has a
/// red tip, and from 70 % the heat spreads back as the limit gets close.
fn heat_stops(p: f64) -> [f32; 3] {
    let k = ((p - 70.0) / 25.0).clamp(0.0, 1.0) as f32;
    [0.55 - 0.40 * k, 0.70 - 0.15 * k, 1.0 - 0.10 * k]
}

/// The usage bar of service `id` in `r`: one colour, or the service's own warming up with « Service colors » on.
fn usage_bar(ui: &mut Ui, r: [f32; 4], percent: f64, id: &str) {
    let base = usage_accent(ui.cx, id);
    let share = (percent / 100.0) as f32;
    if ui.cx.settings.ai_colors {
        let [warm, hot] = brand::usage_heat(ui.cx.theme);
        ui.progress_ramp(r, share, heat_stops(percent), [base, warm, hot]);
    } else {
        ui.progress(r, share, usage_color(percent, base));
    }
}

/// Known tiers are localized by key; others keep the backend's English label.
fn tier_label<'a>(cx: &Cx, t: &Tier<'a>) -> &'a str {
    lucent_core::i18n::ui_dyn(cx.lang, &format!("tier.{}", t.key)).unwrap_or(t.label)
}

/// "Mon 16:05".
fn when(cx: &Cx, ms: i64) -> String {
    let Some(d) = Local.timestamp_millis_opt(ms).single() else { return String::new() };
    let wd = format::weekday_short(cx.lang, d.weekday().num_days_from_monday());
    format!("{} {}", wd.trim_end_matches('.'), format::time(cx.lang, &cx.settings.time_format, &d))
}

/// `when` for a window of `span` ms: the day alone, « January 5 », in one longer than a week, where weekdays repeat.
/// A provider's month turns at midnight UTC: the day is UTC's, or west of it the month would start on the 30th.
fn when_in(cx: &Cx, ms: i64, span: i64) -> String {
    match chrono::DateTime::from_timestamp_millis(ms) {
        Some(d) if span > 8 * 86_400_000 => format::month_day(cx.lang, d.date_naive()),
        _ => when(cx, ms),
    }
}

fn reset_label(cx: &Cx, t: &Tier, now: i64, long: bool) -> String {
    let Some(reset) = t.resets else { return String::new() };
    let short = format::reset_in(cx.lang, (reset - now) as f64 / 1000.0);
    if !long {
        return short;
    }
    if (reset - now) < 24 * 3_600_000 { cx.tf("ai.resetIn", &[("time", &short)]) } else { when(cx, reset) }
}

struct AiUsage {
    id: &'static str,
    name: &'static str,
    /// (ms, %) samples of the chart tier in its current window.
    history: Vec<(i64, f64)>,
    /// The spending bars show today by hour, not the month by day.
    today: bool,
}

impl AiUsage {
    /// One sample per ≥ 10 min, or on any change, kept for the current window only.
    fn record(&mut self, t: &Tier, now: i64) {
        if let Some(p) = projection(t, now) {
            burn::record_history(&mut self.history, t.percent, &p, now);
        }
    }
}

fn percentage(cx: &Cx, t: &Tier) -> String {
    if t.missing { "--".into() } else { format::percent(cx.lang, t.percent) }
}

/// The limits of the combined tile's two services, None without data.
type Limits<'a> = [Option<Vec<Tier<'a>>>; 2];

/// The weekly limit of one model: its key changes with the model's name.
fn scoped(key: &str) -> bool {
    key.starts_with("weekly_scoped:")
}

/// Service `id`'s keys among the `pins` (`service/tier_key`, one per line).
fn pin_keys<'a>(pins: &'a str, id: &'a str) -> impl Iterator<Item = &'a str> {
    pins.lines().filter_map(move |p| p.split_once('/').filter(|(s, _)| *s == id).map(|(_, k)| k))
}

/// Whether limit `i` of service `id` is pinned: by its own key, or for a model that is gone.
fn pinned(pins: &str, id: &str, tiers: &[Tier], i: usize) -> bool {
    let own = |t: &Tier| pin_keys(pins, id).any(|k| k == t.key);
    own(&tiers[i])
        || tiers.iter().position(|t| scoped(t.key) && !own(t)) == Some(i)
            && pin_keys(pins, id).any(|k| scoped(k) && tiers.iter().all(|t| t.key != k))
}

/// Every pinned limit there is data for, with its service's index, in the order of the flyout.
fn pinned_limits<'a>(pins: &'a str, ids: [&'static str; 2], all: &'a Limits<'a>) -> impl Iterator<Item = (usize, &'a Tier<'a>)> {
    (0..2).flat_map(move |s| {
        let tiers = all[s].as_deref().unwrap_or_default();
        (0..tiers.len()).filter(move |&i| pinned(pins, ids[s], tiers, i)).map(move |i| (s, &tiers[i]))
    })
}

/// The tile's two lines: (service, limit; None = no data, or no limit at all). Two pins take both, one takes its
/// service's; the rest is the most used limit of each service.
fn tile_lines<'a>(pins: &'a str, ids: [&'static str; 2], all: &'a Limits<'a>) -> [(usize, Option<&'a Tier<'a>>); 2] {
    let auto = |s: usize| (s, all[s].as_deref().and_then(|ts| most_used(ts).or(ts.first())));
    let mut chosen = pinned_limits(pins, ids, all).map(|(s, t)| (s, Some(t)));
    match (chosen.next(), chosen.next()) {
        (Some(a), Some(b)) => [a, b],
        (Some(a), None) if a.0 == 0 => [a, auto(1)],
        (Some(a), None) => [auto(0), a],
        _ => [auto(0), auto(1)],
    }
}

/// Both lines are pinned: no other limit can be.
fn pins_full(pins: &str, ids: [&'static str; 2], all: &Limits) -> bool {
    pinned_limits(pins, ids, all).nth(1).is_some()
}

/// `pins` with limit `i` of service `id` pinned or not. Limits missing from the data stay remembered, except a gone
/// model's another limit stands for: that one takes its place.
fn toggled(pins: &str, id: &str, tiers: &[Tier], i: usize) -> String {
    let on = |k: usize| pinned(pins, id, tiers, k);
    let replaced = scoped(tiers[i].key) || (0..tiers.len()).any(|k| on(k) && pin_keys(pins, id).all(|key| key != tiers[k].key));
    let kept = pins.lines().filter(|p| match p.split_once('/') {
        Some((s, k)) if s == id => tiers.iter().all(|t| t.key != k) && !(replaced && scoped(k)),
        other => other.is_some(),
    });
    let now = (0..tiers.len()).filter(|&k| on(k) != (k == i)).map(|k| format!("{id}/{}", tiers[k].key));
    kept.map(str::to_string).chain(now).collect::<Vec<_>>().join("\n")
}

/// `TierRow`: label, bar, pace warning, reset (or balance), percent.
#[allow(clippy::too_many_arguments)]
fn tier_row(ui: &mut Ui, r: [f32; 4], x: f32, w: f32, cy: f32, t: &Tier, now: i64, long: bool, balance: Option<&str>, id: &str) {
    let cx = ui.cx;
    let small = cx.size.small;
    let (muted, faint, text_c) = (cx.theme.muted, cx.theme.faint, cx.theme.text);
    let row = [ui.at(r, x, w), cy - crate::widgets::ls(7.0), w, 14.0];
    // The columns were drawn for the medium bar's 11 px text: they widen with it (« 60% » read « 6… » on a big bar).
    let k = (small / 11.0).max(1.0);
    let (label_w, bar_x, pct_w) = (44.0 * k, 50.0 * k, 34.0 * k);
    ui.label(tier_label(cx, t), small, 400, ui.at(row, 0.0, label_w), label_w, cy, Align::Start, muted);
    let pct = percentage(cx, t);
    ui.label_ltr(&pct, small, 700, ui.at(row, w - pct_w, pct_w), pct_w, cy, if cx.rtl { Align::Start } else { Align::End }, text_c);
    let mut end = w - pct_w - 6.0;
    let pace = ahead_of_pace(t, now);
    let reset = balance.map_or_else(|| reset_label(cx, t, now, long), str::to_string);
    let rw = if reset.is_empty() { 0.0 } else { ui.measure(&reset, small, 400) + 2.0 };
    // A Small / Extra small dock has no room for it beside the 14 px bar (it was drawn under the bar): the
    // flyout still shows it.
    if rw > 0.0 && end - rw - 6.0 - if pace { 14.0 } else { 0.0 } - bar_x >= 14.0 {
        end -= rw;
        ui.label_ltr(&reset, small, 400, ui.at(row, end, rw), rw, cy, Align::Start, faint);
        end -= 6.0;
    }
    if pace {
        end -= 10.0;
        ui.glyph(glyph::WARNING, 9.0, ui.at(row, end, 10.0) + 5.0, cy, AMBER);
        end -= 4.0;
    }
    let bw = (end - bar_x).max(14.0);
    usage_bar(ui, [ui.at(row, bar_x, bw), cy - crate::widgets::ls(2.0), bw, 4.0], t.percent, id);
}

/// A dashed line from `a` to `b`: `on` px dashes, `off` px gaps.
fn dashed(ui: &mut Ui, a: (f32, f32), b: (f32, f32), w: f32, on: f32, off: f32, color: Rgba) {
    let len = ((b.0 - a.0).powi(2) + (b.1 - a.1).powi(2)).sqrt();
    let mut s = 0.0;
    while s < len {
        let e = (s + on).min(len);
        let at = |d: f32| (a.0 + (b.0 - a.0) * d / len, a.1 + (b.1 - a.1) * d / len);
        brand::stroke(ui, at(s), at(e), w, color);
        s += on + off;
    }
}

/// "At this pace it lasts until January 1", or when it runs out.
fn pace_line(cx: &Cx, p: &burn::Projection) -> (String, Rgba) {
    let when = |ms: i64| when_in(cx, ms, p.end - p.start);
    match p.out_at {
        Some(o) => (cx.tf("ai.outByPace", &[("when", &when(o))]), CORAL),
        None => (cx.tf("ai.safePace", &[("when", &when(p.end))]), cx.theme.muted),
    }
}

impl AiUsage {
    /// `BurnChart` in `[x, y, w, 104]`; returns its height with the caption.
    fn burn_chart(&self, ui: &mut Ui, x: f32, y: f32, w: f32, t: &Tier, now: i64) -> f32 {
        let cx = ui.cx;
        let accent = usage_accent(cx, self.id);
        let Some(p) = projection(t, now) else { return 0.0 };
        let h = 104.0;
        // Time runs left to right in every language.
        let px = |ms: i64| x + (ms - p.start) as f32 / (p.end - p.start) as f32 * w;
        let py = |pct: f64| y + h - (pct.clamp(0.0, 100.0) as f32 / 100.0) * (h - 8.0);
        let faint = cx.theme.faint;
        dashed(ui, (x, py(100.0)), (x + w, py(100.0)), 1.0, 2.0, 4.0, faint);
        ui.label_ltr("100%", 9.0, 400, x + w - 40.0, 40.0, py(100.0) - 7.0, Align::End, faint);
        let mut pts: Vec<(i64, f64)> = vec![(p.start, 0.0)];
        pts.extend(self.history.iter().copied().filter(|&(ts, _)| ts > p.start && ts < now));
        pts.push((now, t.percent));
        // Area under the line: one column per 2 px, fading down.
        let (x0, x1) = (px(p.start), px(now));
        let mut cxp = x0;
        let mut seg = 0;
        while cxp < x1 {
            let ms = p.start + ((cxp - x) / w * (p.end - p.start) as f32) as i64;
            while seg + 1 < pts.len() - 1 && pts[seg + 1].0 < ms {
                seg += 1;
            }
            let (a, b) = (pts[seg], pts[(seg + 1).min(pts.len() - 1)]);
            let f = if b.0 > a.0 { (ms - a.0) as f64 / (b.0 - a.0) as f64 } else { 1.0 };
            let top = py(a.1 + (b.1 - a.1) * f.clamp(0.0, 1.0));
            let cw = 2.0_f32.min(x1 - cxp);
            ui.quad(Quad::new(cxp, top, cw, y + h - top, with_alpha(accent, 0.32)).ramp(0.0, [0.0, 0.5, 1.0], [with_alpha(accent, 0.32), with_alpha(accent, 0.14), with_alpha(accent, 0.0)]));
            cxp += 2.0;
        }
        let line: Vec<(f32, f32)> = pts.iter().map(|&(ts, pct)| (px(ts), py(pct))).collect();
        brand::polyline(ui, &line, 2.2, accent);
        let end_pct = if p.out_at.is_some() { 100.0 } else { t.percent + p.pace * (p.end - now) as f64 };
        let end_x = px(p.out_at.unwrap_or(p.end));
        dashed(ui, (px(now), py(t.percent)), (end_x, py(end_pct)), 2.0, 4.0, 4.0, if p.out_at.is_some() { CORAL } else { cx.theme.muted });
        let (nx, ny) = (px(now), py(t.percent));
        ui.quad(Quad::new(nx - 8.0, ny - 8.0, 16.0, 16.0, with_alpha(accent, 0.22)).radius(8.0));
        ui.quad(Quad::new(nx - 3.6, ny - 3.6, 7.2, 7.2, accent).radius(3.6));
        let cy = y + h + 12.0;
        let start = when_in(cx, p.start, p.end - p.start);
        let sw = ui.measure(&start, 11.0, 400) + 4.0;
        let row = [x, y, w, h];
        ui.label_ltr(&start, 11.0, 400, ui.at(row, 0.0, sw), sw, cy, Align::Start, faint);
        let (summary, c) = pace_line(cx, &p);
        ui.label(&summary, 11.0, 400, ui.at(row, sw + 8.0, w - sw - 8.0), w - sw - 8.0, cy, Align::End, c);
        h + 20.0
    }
}

/// Prepaid dollars that run down by the cent: the balance leads the tile, and the flyout lists what was spent.
fn prepaid(id: &str) -> bool {
    id == "openrouter"
}

/// A balance: the prepaid ones keep their cents, the others are whole amounts.
fn balance_text(cx: &Cx, id: &str, d: &Value, v: f64) -> String {
    if prepaid(id) {
        return format::dollars(cx.lang, v);
    }
    format::money(cx.lang, v, d.get("currency").and_then(Value::as_str).unwrap_or("USD"), false)
}

/// The spending rows of a prepaid account's flyout: `(label, figures)`. A figure that was not reported has no row.
fn spending_rows(cx: &Cx, d: &Value) -> Vec<(&'static str, String)> {
    let mut rows = Vec::new();
    let n = |key: &'static str, v: String| cx.tf(key, &[("n", &v)]);
    for p in list(d, "periods") {
        let label = match text(p, "key") {
            "week" => "ai.spending.week",
            _ => "revenue.days30",
        };
        let mut parts = vec![format::dollars(cx.lang, num(p, "cost").unwrap_or(0.0))];
        parts.extend(num(p, "requests").map(|v| n("ai.spending.requests", format::count(cx.lang, v))));
        parts.extend(num(p, "tokens").map(|v| n("ai.spending.tokens", format::tokens(cx.lang, v))));
        rows.push((cx.t(label), parts.join(" · ")));
    }
    // What the pasted OpenRouter key itself spent: other keys of the account are not in it.
    for (key, label) in [("keyDay", "ai.openrouter.keyDay"), ("keyMonth", "ai.openrouter.keyMonth")] {
        rows.extend(num(d, key).map(|v| (cx.t(label), format::dollars(cx.lang, v))));
    }
    rows
}

/// The plan the provider names; « Pay as you go » for an account that only buys credits.
fn plan_name<'a>(cx: &Cx, d: &'a Value) -> &'a str {
    if d["payAsYouGo"] == true { cx.t("ai.spending.payg") } else { text(d, "plan") }
}

/// Small uppercase section heading.
fn heading(ui: &mut Ui, r: [f32; 4], y: f32, label: &str) {
    let faint = ui.cx.theme.faint;
    let up = label.to_uppercase();
    ui.label(&up, 10.5, 600, r[0], r[2], y + 6.0, Align::Start, faint);
}

/// The plan's pill at offset `x` of a flyout header row centred on `cy`, clear of the button at the row's end.
fn plan_pill(ui: &mut Ui, r: [f32; 4], x: f32, cy: f32, plan: &str) {
    if plan.is_empty() {
        return;
    }
    let (fill, text_c) = (ui.cx.theme.card_hover, ui.cx.theme.text);
    let pw = (ui.measure(plan, 11.0, 600) + 16.0).min(r[2] - x - 36.0);
    let px = ui.at(r, x, pw);
    ui.quad(Quad::new(px, cy - 10.0, pw, 20.0, fill).radius(10.0));
    ui.label(plan, 11.0, 600, px, pw, cy, Align::Center, text_c);
}

/// The pins `tier_list` offers.
struct Pins<'a> {
    /// The `limits` option.
    limits: &'a str,
    /// Two are set: the others do nothing.
    full: bool,
}

/// Every tier of `d` from `y` down: label, pin, note, percentage and bar; returns the y after the last one's 10 px gap.
#[allow(clippy::too_many_arguments)]
fn tier_list(ui: &mut Ui, r: [f32; 4], mut y: f32, d: &Value, all: &[Tier], now: i64, id: &str, pins: Option<&Pins>) -> f32 {
    let cx = ui.cx;
    let (text_c, muted, faint) = (cx.theme.text, cx.theme.muted, cx.theme.faint);
    for (i, t) in all.iter().enumerate() {
        let p = projection(t, now);
        let note = if let (true, Some(b)) = (t.key == "credits", num(d, "balance")) {
            cx.tf("ai.left", &[("amount", &balance_text(cx, id, d, b))])
        } else if let Some(o) = p.as_ref().and_then(|p| p.out_at) {
            cx.tf("ai.outBy", &[("when", &when(cx, o))])
        } else if t.resets.is_some() {
            cx.tf("ai.resets", &[("when", &reset_label(cx, t, now, true))])
        } else {
            String::new()
        };
        let rcy = y + 8.0;
        let label = tier_label(cx, t);
        let mut lw = ui.measure(label, 12.5, 600) + 2.0;
        ui.label(label, 12.5, 600, ui.at(r, 0.0, lw), lw, rcy, Align::Start, text_c);
        if let Some(p) = pins {
            let on = pinned(p.limits, id, all, i);
            // Nothing to choose with a single limit, but one pinned before the others went can still be let go.
            if on || all.len() > 1 {
                let b = [ui.at(r, lw + 2.0, 20.0), rcy - 10.0, 20.0, 20.0];
                if p.full && !on {
                    ui.glyph(glyph::PIN, 11.0, b[0] + 10.0, rcy, with_alpha(faint, 0.4));
                } else if ui.icon_button(b, glyph::PIN, 11.0, if on { cx.theme.accent } else { faint }, None) {
                    ui.act(Act::WidgetOption(cx.instance.to_string(), "limits", toggled(p.limits, id, all, i)));
                }
                lw += 22.0;
            }
        }
        let pct = percentage(cx, t);
        ui.label_ltr(&pct, 12.5, 700, ui.at(r, r[2] - 38.0, 38.0), 38.0, rcy, if cx.rtl { Align::Start } else { Align::End }, text_c);
        let room = r[2] - lw - 38.0 - 16.0;
        let c = if p.as_ref().is_some_and(|p| p.out_at.is_some()) { AMBER } else { muted };
        ui.label(&note, 11.5, 400, ui.at(r, lw + 8.0, room), room, rcy, Align::End, c);
        usage_bar(ui, [r[0], y + 18.0, r[2], 6.0], t.percent, id);
        y += 18.0 + 6.0 + 10.0;
    }
    y
}

impl DockWidget for AiUsage {
    fn tile(&mut self, ui: &mut Ui, r: [f32; 4], span: Span) {
        let cx = ui.cx;
        let v = provider::view(cx, self.id);
        let Some(d) = v.data else {
            provider::state_tile(ui, r, span, self.id, Mark::Ai(self.id), self.name, &v);
            return;
        };
        let now = cx.now.timestamp_millis();
        let all = tiers(d);
        // Not while a read runs, nor after one that failed: the figures shown then are the previous ones.
        if v.status == "ok" {
            if let Some(t) = chart_tier(&all) {
                self.record(t, now);
            }
        }
        if ui.card(r, true) {
            ui.toggle_flyout = true;
        }
        // No alert ring round the tile (removed on request: a red / amber outline clashed with the bar); the quota
        // toasts still warn at the thresholds.
        let one = span == Span::One;
        let s = if one { 26.0 } else { 24.0 };
        let cy = r[1] + r[3] / 2.0;
        // A side bar's tile is too narrow for mark and figure in a row: one above the other.
        if one && cx.settings.side() {
            let s = crate::widgets::ls(16.0);
            brand::ai_logo(ui, self.id, r[0] + (r[2] - s) / 2.0, cy - crate::widgets::ls(6.0) - s / 2.0, s);
            let top = most_used(&all);
            let pct = top.map_or_else(|| "–".to_string(), |t| format::percent(cx.lang, t.percent));
            let c = top.map_or(cx.theme.text, |t| usage_color(t.percent, cx.theme.text));
            ui.label_ltr(&pct, cx.size.small, 600, r[0] + 2.0, r[2] - 4.0, cy + crate::widgets::ls(9.0), Align::Center, c);
            return;
        }
        brand::ai_logo(ui, self.id, ui.at(r, 10.0, s), cy - s / 2.0, s);
        let x = 10.0 + s + 8.0;
        let w = r[2] - x - 10.0;
        let (text_c, muted, small) = (cx.theme.text, cx.theme.muted, cx.size.small);
        if one {
            let top = all.iter().filter(|t| !t.missing).max_by(|a, b| a.percent.total_cmp(&b.percent));
            let mut fs = cx.size.font + 5.0;
            let big = match num(d, "balance") {
                // The amount left says more than the share of a budget spent. Too long for the tile: smaller, then
                // without its cents.
                Some(b) if prepaid(self.id) => {
                    let exact = format::dollars(cx.lang, b);
                    if ui.measure(&exact, fs, 700) > w {
                        fs = cx.size.font + 1.0;
                    }
                    if ui.measure(&exact, fs, 700) > w { format::money(cx.lang, b.trunc(), "USD", true) } else { exact }
                }
                _ => top.map_or_else(|| "–".to_string(), |t| format::percent(cx.lang, t.percent)),
            };
            let healthy = if self.id == "chatgpt" { cx.theme.accent } else { text_c };
            let c = top.map_or(text_c, |t| usage_color(t.percent, healthy));
            ui.label_ltr(&big, fs, 700, ui.at(r, x, w), w, cy - crate::widgets::ls(6.0), if cx.rtl { Align::End } else { Align::Start }, c);
            let sub = top.map_or(self.name, |t| tier_label(cx, t));
            ui.label(sub, small, 400, ui.at(r, x, w), w, cy + crate::widgets::ls(9.0), Align::Start, muted);
            return;
        }
        let long = span == Span::Three;
        let shown = &all[..all.len().min(if long { 3 } else { 2 })];
        let balance = match (num(d, "balance"), num(d, "budget")) {
            (Some(b), Some(_)) => {
                let m = balance_text(cx, self.id, d, b);
                // The word only fits on the wide card; the amount alone is clear next to the bar.
                Some(if long { cx.tf("ai.left", &[("amount", &m)]) } else { m })
            }
            _ => None,
        };
        let mut rows = shown.len() as f32;
        if shown.len() < 2 {
            rows += 1.0;
        }
        let pitch = small + 4.0;
        let mut ry = cy - (rows - 1.0) * pitch / 2.0;
        if shown.len() < 2 {
            let plan = plan_name(cx, d);
            parts(ui, r, x, w, ry, small, 600, &[(self.name, text_c), (plan, cx.theme.faint)]);
            ry += pitch;
        }
        for t in shown {
            let b = (t.key == "credits").then_some(balance.as_deref()).flatten();
            tier_row(ui, r, x, w, ry, t, now, long, b, self.id);
            ry += pitch;
        }
    }

    fn tick(&self, cx: &Cx, _open: bool) -> Option<f32> {
        // Reset countdowns and the burn chart move by the minute.
        Some(super::clock::to_next_minute(cx))
    }

    fn needs(&self, _open: bool) -> Vec<Need> {
        vec![Need::Providers]
    }

    fn flyout_width(&self, cx: &Cx) -> Option<f32> {
        provider::view(cx, self.id).data.map(|_| 340.0)
    }

    fn flyout(&mut self, ui: &mut Ui, r: [f32; 4]) -> f32 {
        let cx = ui.cx;
        let v = provider::view(cx, self.id);
        let Some(d) = v.data else { return 0.0 };
        let now = cx.now.timestamp_millis();
        let all = tiers(d);
        let (text_c, faint) = (cx.theme.text, cx.theme.faint);
        let mut y = r[1];
        // Header: brand, name, plan, close.
        let hcy = y + 14.0;
        brand::ai_logo(ui, self.id, ui.at(r, 0.0, 26.0), y + 1.0, 26.0);
        let nw = ui.measure(self.name, 14.0, 700) + 2.0;
        ui.label(self.name, 14.0, 700, ui.at(r, 34.0, nw), nw, hcy, Align::Start, text_c);
        let plan = plan_name(cx, d);
        plan_pill(ui, r, 34.0 + nw + 8.0, hcy, plan);
        if ui.icon_button([ui.at(r, r[2] - 28.0, 28.0), y, 28.0, 28.0], glyph::CLOSE, 13.0, text_c, None) {
            ui.close_flyout = true;
        }
        y += 28.0 + 12.0;

        heading(ui, r, y, cx.t("ai.section.usage"));
        y += 12.0 + 8.0;
        y = tier_list(ui, r, y, d, &all, now, self.id, None) + 2.0;

        if d["spend"].is_object() {
            let pace = chart_tier(&all).and_then(|t| projection(t, now)).map(|p| pace_line(cx, &p));
            spend_chart::draw(ui, [r[0], y, r[2]], d, usage_accent(cx, self.id), &mut self.today, pace);
            y += spend_chart::HEIGHT + 12.0;
        } else if let Some(t) = chart_tier(&all) {
            if projection(t, now).is_some() {
                let panel_y = y;
                let section = match t.window_secs.unwrap_or(0.0) / 86_400.0 {
                    days if days > 8.0 => "ai.section.month",
                    days if days >= 6.0 => "ai.section.week",
                    _ => "ai.section.window",
                };
                let inner = [r[0] + 10.0, y + 10.0, r[2] - 20.0, 0.0];
                // The panel goes under what follows: draw it first at its known height.
                ui.panel([r[0], panel_y, r[2], 10.0 + 12.0 + 8.0 + 104.0 + 20.0 + 10.0]);
                heading(ui, inner, inner[1], cx.t(section));
                let h = self.burn_chart(ui, inner[0], inner[1] + 20.0, inner[2], t, now);
                y = panel_y + 10.0 + 20.0 + h + 10.0 + 12.0;
            }
        }

        let rows = if prepaid(self.id) { spending_rows(cx, d) } else { Vec::new() };
        if !rows.is_empty() {
            heading(ui, r, y, cx.t("ai.section.spending"));
            y += 12.0 + 6.0;
            for (label, figures) in rows {
                let cy = y + 8.0;
                let fw = (ui.measure(&figures, 11.5, 600) + 2.0).min(r[2] * 0.72);
                let lw = r[2] - fw - 8.0;
                ui.label(label, 11.5, 400, ui.at(r, 0.0, lw), lw, cy, Align::Start, cx.theme.muted);
                ui.label(&figures, 11.5, 600, ui.at(r, r[2] - fw, fw), fw, cy, Align::End, text_c);
                y += 20.0;
            }
            y += 10.0;
        }

        heading(ui, r, y, cx.t("ai.section.subscription"));
        let busy = v.status == "refreshing";
        let label = cx.t(if busy { "common.loading" } else { "ai.refresh" });
        let bw = ui.measure(label, 12.0, 600) + 12.0 + 22.0;
        let lw = r[2] - bw - 10.0;
        let source = if prepaid(self.id) { "ai.keyCaption" } else { "ai.sourceCaption" };
        let caption = cx.tf(source, &[("name", self.name)]);
        // Too long for one line it takes more, never cut: the button stays level with the middle of the text.
        let text_h = ui.wrapped(&caption, 11.0, 400, ui.at(r, 0.0, lw), lw, y + 30.0, 14.0, faint);
        let br = [ui.at(r, r[2] - bw, bw), y + 1.0 + text_h / 2.0, bw, 28.0];
        let plan = if plan.is_empty() { cx.t("ai.planUnknown").to_string() } else { plan.to_string() };
        ui.label(&plan, 12.5, 600, ui.at(r, 0.0, lw), lw, y + 22.0, Align::Start, text_c);
        let fill = if ui.hovered(br) { cx.theme.track } else { cx.theme.card_hover };
        ui.quad(Quad::new(br[0], br[1], bw, 28.0, fill).radius(14.0));
        ui.glyph(glyph::REFRESH, 11.0, ui.at(br, 11.0, 12.0) + 6.0, br[1] + 14.0, text_c);
        ui.label(label, 12.0, 600, ui.at(br, 28.0, bw - 34.0), bw - 34.0, br[1] + 14.0, Align::Start, text_c);
        if !busy && ui.clicked(br) {
            ui.act(Act::Refresh(self.id.to_string()));
        }
        y + 32.0 + text_h - r[1]
    }
}

/// Claude and ChatGPT in one tile: a row each, on the limit closest to running out, or the two limits pinned.
struct AiUsageAll {
    /// (id, name), top row first.
    services: [(&'static str, &'static str); 2],
}

impl AiUsageAll {
    fn ids(&self) -> [&'static str; 2] {
        self.services.map(|(id, _)| id)
    }
}

/// Whether the combined tile writes its limits' names: the widget's own choice, else on the wide sizes. A side bar has
/// no room for them.
fn names_shown(cx: &Cx, span: Span) -> bool {
    !cx.settings.side()
        && match cx.opt("names") {
            Some("on") => true,
            Some("off") => false,
            _ => span != Span::One,
        }
}

/// Room for the widest name a limit can have at the small size, at most the wide sizes' 44 px: every usual limit counts,
/// shown or not, so the tile keeps its width when another one takes the line.
fn name_room(cx: &Cx, m: &mut dyn Measure, ids: [&str; 2]) -> f32 {
    let mut widest = 0.0_f32;
    for key in ["tier.five_hour", "tier.seven_day", "tier.seven_day_opus", "tier.primary_window", "tier.secondary_window"] {
        widest = widest.max(text_w(m, cx.t(key), cx.size.small, 400));
    }
    for t in ids.iter().filter_map(|id| provider::view(cx, id).data).flat_map(tiers) {
        widest = widest.max(text_w(m, tier_label(cx, &t), cx.size.small, 400));
    }
    // Measured at scale 1: another scale may round a name up.
    (widest + 1.0).min(44.0)
}

/// The columns both lines of the combined tile share, so their bars line up.
struct Columns {
    /// Start and width of the content after the logos.
    x: f32,
    w: f32,
    /// Room for the names, when they show.
    name: Option<f32>,
    pct: f32,
}

/// One line of the combined tile, centred on `cy`: limit `t` of a service, or what its missing data says.
#[allow(clippy::too_many_arguments)]
fn limit_row(ui: &mut Ui, r: [f32; 4], span: Span, col: &Columns, cy: f32, (id, name): (&'static str, &'static str), t: Option<&Tier>, pct: &str, now: i64) {
    let cx = ui.cx;
    let small = cx.size.small;
    let (muted, faint, text_c) = (cx.theme.muted, cx.theme.faint, cx.theme.text);
    let one = span == Span::One;
    let &Columns { x, w, pct: pw, .. } = col;
    let (px, pct_align) = (ui.at(r, x + w - pw, pw), if cx.rtl { Align::Start } else { Align::End });

    let v = provider::view(cx, id);
    if v.data.is_none() {
        if one {
            ui.label_ltr(pct, small, 700, px, pw, cy, pct_align, muted);
            return;
        }
        let failed = v.status == "error";
        let line = cx.t(match v.status {
            "loading" | "refreshing" => "common.loading",
            "error" => "ai.cantUpdate",
            _ => "common.setup",
        });
        let lw = if failed { w - 16.0 } else { w };
        ui.label(line, small, 400, ui.at(r, x, lw), lw, cy, Align::Start, muted);
        if failed {
            ui.glyph(glyph::WARNING, 9.0, ui.at(r, x + w - 10.0, 10.0) + 5.0, cy, AMBER);
        }
        return;
    }

    let used = t.filter(|t| !t.missing).map_or(0.0, |t| t.percent);
    // On a side bar « 100% » can be wider than the room left (« 100 % » in French): smaller beats cut off.
    let tw = ui.measure(pct, small, 700);
    let size = if tw > pw { small * pw / tw * 0.97 } else { small };
    ui.label_ltr(pct, size, 700, px, pw, cy, pct_align, text_c);

    let mut end = x + w - pw - 6.0;
    let mut start = x;
    if let Some(nw) = col.name {
        ui.label(t.map_or(name, |t| tier_label(cx, t)), small, 400, ui.at(r, x, nw), nw, cy, Align::Start, muted);
        start += nw + 6.0;
    }
    if !one {
        let alert = used >= 90.0;
        if span == Span::Three {
            let reset = t.map(|t| reset_label(cx, t, now, true)).unwrap_or_default();
            let rw = if reset.is_empty() { 0.0 } else { ui.measure(&reset, small, 400) + 2.0 };
            if rw > 0.0 && end - rw - 6.0 - if alert { 14.0 } else { 0.0 } - start >= 14.0 {
                end -= rw;
                ui.label_ltr(&reset, small, 400, ui.at(r, end, rw), rw, cy, Align::Start, faint);
                end -= 6.0;
            }
        }
        if alert {
            end -= 10.0;
            ui.glyph(glyph::WARNING, 9.0, ui.at(r, end, 10.0) + 5.0, cy, RED);
            end -= 4.0;
        }
    }
    // Beside a label a stub of a bar still reads (an extra small bar's alert row leaves 10 px).
    let bw = end - start;
    if bw >= if one { 14.0 } else { 4.0 } {
        usage_bar(ui, [ui.at(r, start, bw), cy - 2.0, bw, 4.0], used, id);
    }
}

impl DockWidget for AiUsageAll {
    fn width(&mut self, cx: &Cx, m: &mut dyn Measure, span: Span, size: &Size) -> f32 {
        if span != Span::One || !names_shown(cx, span) {
            return span_width(size, span);
        }
        // The line offsets of `ls` are only set while the tiles paint.
        let mark = 14.0 * (size.font / 13.0).max(1.0);
        let pct = text_w(m, &format::percent(cx.lang, 88.0), size.small, 700);
        10.0 + mark + 7.0 + name_room(cx, m, self.ids()) + 6.0 + 29.0 + 6.0 + pct + 10.0
    }

    fn tile(&mut self, ui: &mut Ui, r: [f32; 4], span: Span) {
        let cx = ui.cx;
        if ui.card(r, true) {
            ui.toggle_flyout = true;
        }
        let now = cx.now.timestamp_millis();
        let ids = self.ids();
        let all = ids.map(|id| provider::view(cx, id).data.map(tiers));
        let lines = tile_lines(cx.opt("limits").unwrap_or_default(), ids, &all);
        let pcts = lines.map(|(s, t)| match t {
            Some(t) => percentage(cx, t),
            None if all[s].is_some() => "--".into(),
            None => "–".into(),
        });
        let one = span == Span::One;
        // A side bar's tile has just the room for the mark and « 100% ».
        let narrow = one && r[2] < 70.0;
        // Two limits of one service: its logo once, for both.
        let single = !narrow && lines[0].0 == lines[1].0;
        let s = crate::widgets::ls(if single { 18.0 } else { 14.0 });
        let (pad, gap) = match () {
            _ if narrow => (4.0, 4.0),
            _ if single => (10.0, 6.0),
            _ if one => (10.0, 7.0),
            _ => (10.0, 8.0),
        };
        let x = pad + s + gap;
        let w = r[2] - x - pad;
        let pct = if narrow {
            w.min(34.0)
        } else {
            // No narrower than two digits: the bars keep their length from 0 to 99 %.
            let least = ui.measure(&format::percent(cx.lang, 88.0), cx.size.small, 700);
            pcts.iter().fold(least, |pw, p| pw.max(ui.measure(p, cx.size.small, 700)))
        };
        let name = names_shown(cx, span).then(|| if one { name_room(cx, ui.m, ids) } else { 44.0 });
        let col = Columns { x, w, name, pct };
        let (cy, half) = (r[1] + r[3] / 2.0, crate::widgets::ls(8.5));
        if single {
            brand::ai_logo(ui, ids[lines[0].0], ui.at(r, pad, s), cy - s / 2.0, s);
        }
        for (((service, t), pct), cy) in lines.into_iter().zip(&pcts).zip([cy - half, cy + half]) {
            if !single {
                brand::ai_logo(ui, ids[service], ui.at(r, pad, s), cy - s / 2.0, s);
            }
            limit_row(ui, r, span, &col, cy, self.services[service], t, pct, now);
        }
    }

    fn options(&mut self, ui: &mut Ui, r: [f32; 4]) -> f32 {
        let cx = ui.cx;
        let choices = [("auto", cx.t("settings.timeAuto")), ("off", cx.t("switch.off")), ("on", cx.t("switch.on"))];
        option_choice(ui, r, r[1], "names", cx.t("wopt.names"), &choices, cx.opt("names").unwrap_or("auto"))
    }

    fn tick(&self, cx: &Cx, _open: bool) -> Option<f32> {
        // Reset countdowns move by the minute.
        Some(super::clock::to_next_minute(cx))
    }

    fn needs(&self, _open: bool) -> Vec<Need> {
        vec![Need::Providers]
    }

    fn flyout_width(&self, _cx: &Cx) -> Option<f32> {
        Some(340.0)
    }

    fn flyout(&mut self, ui: &mut Ui, r: [f32; 4]) -> f32 {
        let cx = ui.cx;
        let now = cx.now.timestamp_millis();
        let (text_c, muted, faint) = (cx.theme.text, cx.theme.muted, cx.theme.faint);
        let mut y = r[1];
        let tw = r[2] - 36.0;
        ui.label(cx.t("widget.ai-usage.name"), 14.0, 700, ui.at(r, 0.0, tw), tw, y + 14.0, Align::Start, text_c);
        if ui.icon_button([ui.at(r, r[2] - 28.0, 28.0), y, 28.0, 28.0], glyph::CLOSE, 13.0, text_c, None) {
            ui.close_flyout = true;
        }
        y += 28.0;
        let mut gap = 12.0;
        let ids = self.ids();
        let all = ids.map(|id| provider::view(cx, id).data.map(tiers));
        let limits = cx.opt("limits").unwrap_or_default();
        let pins = Pins { limits, full: pins_full(limits, ids, &all) };
        for ((id, name), tiers) in self.services.into_iter().zip(&all) {
            y += gap;
            gap = 16.0;
            let v = provider::view(cx, id);
            let hcy = y + 14.0;
            brand::ai_logo(ui, id, ui.at(r, 0.0, 20.0), hcy - 10.0, 20.0);
            let nw = ui.measure(name, 13.0, 600) + 2.0;
            ui.label(name, 13.0, 600, ui.at(r, 28.0, nw), nw, hcy, Align::Start, text_c);
            // Before the plan: a button is read out by the text drawn last, here the service's name.
            let br = [ui.at(r, r[2] - 28.0, 28.0), y, 28.0, 28.0];
            if v.status == "refreshing" {
                ui.glyph(glyph::REFRESH, 12.0, br[0] + 14.0, hcy, faint);
            } else if ui.icon_button(br, glyph::REFRESH, 12.0, text_c, None) {
                ui.act(Act::Refresh(id.to_string()));
            }
            y += 28.0 + 8.0;
            if let (Some(d), Some(tiers)) = (v.data, tiers) {
                plan_pill(ui, r, 28.0 + nw + 8.0, hcy, text(d, "plan"));
                // The section ends at its last bar, without the gap to a next tier.
                y = (tier_list(ui, r, y, d, tiers, now, id, Some(&pins)) - 10.0).max(y);
                continue;
            }
            if v.status == "unconfigured" {
                let line = cx.t("common.setup");
                let lw = (ui.measure(line, 12.0, 400) + 2.0).min(r[2]);
                let lr = [ui.at(r, 0.0, lw), y, lw, 18.0];
                let c = if ui.hovered(lr) { text_c } else { muted };
                ui.label(line, 12.0, 400, lr[0], lw, y + 9.0, Align::Start, c);
                if ui.clicked(lr) {
                    ui.act(Act::Setup(id.to_string()));
                    ui.close_flyout = true;
                }
            } else {
                let line = if v.status == "error" { v.error.unwrap_or(cx.t("ai.cantUpdate")) } else { cx.t("common.loading") };
                ui.label(line, 12.0, 400, r[0], r[2], y + 9.0, Align::Start, muted);
            }
            y += 18.0;
        }
        // Only where there are pins to explain.
        if all.iter().flatten().any(|t| t.len() > 1) || pinned_limits(limits, ids, &all).next().is_some() {
            y += 14.0;
            y += ui.wrapped(cx.t("ai.pinHelp"), 11.0, 400, r[0], r[2], y, 15.0, muted);
        }
        y - r[1]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const H: i64 = 3_600_000;

    fn tier(percent: f64, resets: i64, window_h: f64) -> Tier<'static> {
        Tier { key: "five_hour", label: "Session", percent, missing: false, resets: Some(resets), window_secs: Some(window_h * 3600.0) }
    }

    #[test]
    fn pace_and_projection_follow_the_webview() {
        // 5 h window, 1 h in (20 % elapsed): 50 % used is 30 points ahead.
        let now = 10 * H;
        let t = tier(50.0, now + 4 * H, 5.0);
        assert!(ahead_of_pace(&t, now));
        assert!(!ahead_of_pace(&tier(30.0, now + 4 * H, 5.0), now), "under 40 % never warns");
        let p = projection(&t, now).unwrap();
        assert_eq!((p.start, p.end), (9 * H, 14 * H));
        // 50 % in 1 h: the other 50 % lasts another hour, before the reset.
        assert_eq!(p.out_at, Some(11 * H));
        // 10 % in 1 h lasts 9 more hours: past the reset, no out time.
        assert_eq!(projection(&tier(10.0, now + 4 * H, 5.0), now).unwrap().out_at, None);
        // Outside the window: nothing to project.
        assert_eq!(projection(&t, 15 * H), None);
    }

    #[test]
    fn openrouter_shows_cents_and_its_spending() {
        use crate::i18n::Lang;
        use crate::widgets::ui::{Input, pointer::with_data};
        let d = serde_json::json!({
            "provider": "OpenRouter", "plan": null, "tiers": [{ "key": "credits", "label": "Credits", "percent": 40.0, "resetsAt": (chrono::Utc::now() + chrono::Duration::days(15)).to_rfc3339(), "windowSeconds": 31 * 86_400 }], "balance": 12.34, "budget": 20.57, "currency": "USD",
            "payAsYouGo": true, "periods": [{ "key": "week", "cost": 7.0, "requests": 20.0, "tokens": 1500.0 }], "keyDay": 0.25, "keyMonth": 3.0,
        });
        let mut data = super::super::Data::default();
        data.apply("provider:openrouter", serde_json::json!({ "id": "openrouter", "status": "ok", "data": d }));
        for lang in [Lang::En, Lang::Fr, Lang::Ar] {
            let mut w = make("openrouter").unwrap();
            let (rows, left, plan, h) = with_data(&mut Input::default(), lang, &data, &mut Vec::new(), |ui| {
                for (span, width) in [(Span::One, 100.0), (Span::Two, 206.0), (Span::Three, 312.0)] {
                    w.tile(ui, [0.0, 0.0, width, 48.0], span);
                }
                // January 1 2027, midnight UTC, wherever this runs.
                assert!(lang != Lang::En || when_in(ui.cx, 1_798_761_600_000, 31 * 86_400_000) == "January 1");
                (spending_rows(ui.cx, &d), balance_text(ui.cx, "openrouter", &d, 12.34), plan_name(ui.cx, &d).to_string(), w.flyout(ui, [0.0, 0.0, 312.0, 0.0]))
            });
            assert!(h > 300.0, "{lang:?} {h}: the month's chart and the spending");
            if lang == Lang::En {
                assert_eq!((left.as_str(), plan.as_str()), ("$12.34", "Pay as you go"));
                let rows: Vec<(&str, &str)> = rows.iter().map(|(l, f)| (*l, f.as_str())).collect();
                assert_eq!(rows, [("7 days", "$7.00 · 20 requests · 1,500 tokens"), ("This key, today", "$0.25"), ("This key, this month", "$3.00")]);
            }
        }
    }

    #[test]
    fn a_combined_row_shows_the_most_used_tier() {
        let named = |label, percent| Tier { label, ..tier(percent, 5 * H, 5.0) };
        let top = |ts: &[Tier<'static>]| most_used(ts).map(|t| t.label);
        assert_eq!(top(&[named("Weekly", 78.0), named("Fable", 55.0)]), Some("Weekly"));
        assert_eq!(top(&[named("Weekly", 40.0), named("Fable", 55.0)]), Some("Fable"));
        assert_eq!(top(&[named("Weekly", 60.0), named("Fable", 60.0)]), Some("Weekly"), "the first of equals");
        let missing = |label| Tier { missing: true, ..named(label, 99.0) };
        assert_eq!(top(&[missing("Weekly"), named("Fable", 0.0)]), Some("Fable"));
        assert_eq!(top(&[missing("Weekly"), missing("Fable")]), None);
        assert_eq!(top(&[]), None);
    }

    const IDS: [&str; 2] = ["claude", "chatgpt"];

    fn limits(keys: &[(&'static str, f64)]) -> Option<Vec<Tier<'static>>> {
        Some(keys.iter().map(|&(key, percent)| Tier { key, ..tier(percent, 5 * H, 5.0) }).collect())
    }

    /// The tile's lines as `service/key`, « - » for a line without a limit.
    fn lines(pins: &str, all: &Limits) -> [String; 2] {
        tile_lines(pins, IDS, all).map(|(s, t)| format!("{}/{}", IDS[s], t.map_or("-", |t| t.key)))
    }

    #[test]
    fn pins_choose_the_two_lines() {
        let all = [limits(&[("seven_day", 78.0), ("weekly_scoped:fable", 55.0)]), limits(&[("primary_window", 20.0), ("secondary_window", 72.0)])];
        assert_eq!(lines("", &all), ["claude/seven_day", "chatgpt/secondary_window"], "none: the most used of each");
        assert_eq!(lines("claude/weekly_scoped:fable", &all), ["claude/weekly_scoped:fable", "chatgpt/secondary_window"]);
        assert_eq!(lines("chatgpt/primary_window", &all), ["claude/seven_day", "chatgpt/primary_window"], "Claude stays first");
        assert_eq!(lines("chatgpt/primary_window\nclaude/weekly_scoped:fable", &all), ["claude/weekly_scoped:fable", "chatgpt/primary_window"]);
        assert_eq!(lines("claude/weekly_scoped:fable\nclaude/seven_day", &all), ["claude/seven_day", "claude/weekly_scoped:fable"], "both of one service, in the flyout's order");
        assert_eq!(lines("claude/seven_day_opus", &all), lines("", &all), "a missing limit is skipped");
        assert_eq!(lines("chatgpt/primary_window\nclaude/seven_day\nclaude/weekly_scoped:fable", &all), ["claude/seven_day", "claude/weekly_scoped:fable"], "three: the first two");
        // A service without data is one line, whatever is pinned there.
        let half = [None, limits(&[("primary_window", 20.0), ("secondary_window", 72.0)])];
        assert_eq!(lines("claude/seven_day\nclaude/weekly_scoped:fable", &half), ["claude/-", "chatgpt/secondary_window"]);
        assert_eq!(lines("claude/seven_day\nchatgpt/primary_window", &half), ["claude/-", "chatgpt/primary_window"]);
    }

    #[test]
    fn a_pin_follows_a_renamed_model() {
        let all = [limits(&[("seven_day", 78.0), ("weekly_scoped:saga", 12.0)]), None];
        let claude = all[0].as_deref().unwrap();
        let old = "claude/weekly_scoped:fable";
        assert_eq!(lines(old, &all)[0], "claude/weekly_scoped:saga");
        assert_eq!(toggled(old, "claude", claude, 1), "", "unpinning it forgets the old name");
        assert_eq!(toggled(old, "claude", claude, 0), "claude/seven_day\nclaude/weekly_scoped:saga", "the next change writes the new name");
        // The new model is pinned itself: the old one only waits, until the new one is let go.
        let both = "claude/weekly_scoped:fable\nclaude/weekly_scoped:saga";
        assert_eq!(pinned_limits(both, IDS, &all).count(), 1);
        assert_eq!(toggled(both, "claude", claude, 1), "");
        // Without any model limit there is nothing to stand in: remembered.
        let none = limits(&[("seven_day", 78.0), ("five_hour", 5.0)]).unwrap();
        assert_eq!(toggled(old, "claude", &none, 0), "claude/weekly_scoped:fable\nclaude/seven_day");
    }

    #[test]
    fn at_most_two_limits_are_pinned() {
        let all = [limits(&[("seven_day", 78.0), ("five_hour", 5.0)]), limits(&[("primary_window", 20.0), ("secondary_window", 72.0)])];
        let one = toggled("", "claude", all[0].as_deref().unwrap(), 1);
        assert_eq!(one, "claude/five_hour");
        assert!(!pins_full(&one, IDS, &all));
        let two = toggled(&one, "chatgpt", all[1].as_deref().unwrap(), 0);
        assert_eq!(two, "claude/five_hour\nchatgpt/primary_window");
        assert!(pins_full(&two, IDS, &all));
        assert_eq!(toggled(&two, "claude", all[0].as_deref().unwrap(), 1), "chatgpt/primary_window", "a set pin can still go");
        assert!(!pins_full("claude/five_hour\nclaude/seven_day_opus", IDS, &all), "one that is missing takes no line");
    }

    struct Fixed;
    impl Measure for Fixed {
        fn measure(&mut self, text: &str, style: lucent_render::TextStyle) -> [f32; 2] {
            [text.chars().count() as f32 * style.size * 0.5, style.size * 1.3]
        }
        fn has_icons(&self) -> bool {
            true
        }
    }

    #[test]
    fn the_small_tile_widens_for_names_only() {
        let width = |names: &str, claude: &str, percent: f64, side: bool| {
            let mut settings = lucent_core::storage::settings::Settings::default();
            settings.widget_options.entry("u".into()).or_default().insert("names".into(), names.into());
            if side {
                settings.position = "left".into();
            }
            let size = crate::ui::theme::size("medium");
            let parts = crate::widgets::CxParts { settings: &settings, theme: &crate::ui::theme::theme("black", ""), size: &size, lang: lucent_core::i18n::Lang::En, now: Local::now(), card_radius: 14.0, icons: &Default::default(), pictures: &Default::default() };
            let mut data = crate::widgets::Data::default();
            data.apply("provider:update", serde_json::json!({ "id": "claude", "status": "ok", "data": { "tiers": [{ "key": "k", "label": claude, "percent": percent }] } }));
            let cx = parts.cx(&data, "u");
            let mut w = AiUsageAll { services: IDS.map(|id| provider(id).unwrap()) };
            [Span::One, Span::Two].map(|s| w.width(&cx, &mut Fixed, s, &size))
        };
        assert_eq!(width("auto", "Fable", 50.0, false), [100.0, 206.0]);
        assert_eq!(width("off", "Fable", 50.0, false), [100.0, 206.0]);
        // « Session » is the widest of the usual names: 7 letters of 5.5 px, and the 1 px of rounding.
        let session = 10.0 + 14.0 + 7.0 + 39.5 + 6.0 + 29.0 + 6.0 + 16.5 + 10.0;
        assert_eq!(width("on", "Fable", 5.0, false), [session, 206.0]);
        assert_eq!(width("on", "Fable", 100.0, false)[0], session, "never from the live figure");
        assert_eq!(width("on", "A very long model", 5.0, false)[0], session + 4.5, "names stop at 44 px");
        assert_eq!(width("on", "Fable", 5.0, true)[0], 100.0, "no names on a side bar");
    }

    #[test]
    fn the_heat_belongs_to_the_track() {
        use super::super::ui::on_fill;
        let colors = [[0.0, 0.0, 0.0, 1.0], [0.5, 0.0, 0.0, 1.0], [1.0, 0.0, 0.0, 1.0]];
        // The shader's `ramp`: 0 = the service's colour, 0.5 = amber, 1 = red.
        let shade = |at: f32, (s, c): ([f32; 3], [Rgba; 3])| {
            assert!(s[0] < s[1] && s[1] < s[2], "{s:?}");
            let part = |a: f32, b: f32| ((at - a) / (b - a)).clamp(0.0, 1.0);
            if at < s[1] { c[0][0] + (c[1][0] - c[0][0]) * part(s[0], s[1]) } else { c[1][0] + (c[2][0] - c[1][0]) * part(s[1], s[2]) }
        };
        assert_eq!(heat_stops(20.0), [0.55, 0.70, 1.0]);
        for (p, tip) in [(20.0, 0.0), (55.0, 0.0), (70.0, 0.5), (78.0, 0.7025), (95.0, 1.0), (100.0, 1.0)] {
            let share = (p / 100.0) as f32;
            let (ltr, rtl) = (on_fill(heat_stops(p), colors, share, false), on_fill(heat_stops(p), colors, share, true));
            assert!((shade(1.0, ltr) - tip).abs() < 0.005, "{p} %: {}", shade(1.0, ltr));
            assert!((shade(0.0, rtl) - tip).abs() < 0.005, "{p} % mirrored: {}", shade(0.0, rtl));
            // The start of the bar keeps the service's colour at every level.
            assert_eq!((shade(0.0, ltr), shade(1.0, rtl)), (0.0, 0.0), "{p} %");
        }
        let hot = heat_stops(95.0);
        assert!(hot.iter().zip([0.15, 0.55, 0.90]).all(|(a, b)| (a - b).abs() < 1e-5) && hot == heat_stops(100.0), "{hot:?}");
    }

    #[test]
    fn a_tier_without_a_figure_is_not_zero() {
        let v = serde_json::json!({"tiers":[{"key":"x","percent":0,"usageMissing":true},{"key":"y"},{"key":"z","percent":0}]});
        assert_eq!(tiers(&v).iter().map(|t| t.missing).collect::<Vec<_>>(), [true, true, false]);
    }

    #[test]
    fn the_chart_follows_the_longest_window() {
        let ts = [tier(10.0, 5 * H, 5.0), tier(20.0, 100 * H, 168.0), Tier { key: "credits", label: "Credits", percent: 5.0, missing: false, resets: None, window_secs: None }];
        assert_eq!(chart_tier(&ts).map(|t| t.percent), Some(20.0));
        let weekly_then_opus = [tier(10.0, 5 * H, 5.0), tier(86.0, 100 * H, 168.0), tier(35.0, 90 * H, 168.0)];
        assert_eq!(chart_tier(&weekly_then_opus).map(|t| t.percent), Some(86.0), "equal windows keep the first");
        assert_eq!(usage_color(95.0, GREEN), RED);
        assert_eq!(usage_color(75.0, GREEN), AMBER);
        assert_eq!(usage_color(10.0, GREEN), GREEN);
    }
}
