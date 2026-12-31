//! The spending bars of a prepaid AI account's flyout: a bar per day of this month, or per hour of today.

use chrono::{DateTime, Datelike, Months, NaiveDate, TimeZone, Timelike};
use lucent_render::{Quad, Rgba};
use serde_json::Value;

use super::data::num;
use super::format;
use super::ui::Ui;
use crate::ui::paint::Align;

/// The panel's height, its margins included.
pub const HEIGHT: f32 = 172.0;
const BARS_H: f32 = 84.0;

/// One value per day of the month, or per hour of the day; None for what is not known, or still to come.
struct Bars {
    values: Vec<Option<f64>>,
    now: usize,
}

fn days_in_month(d: NaiveDate) -> i64 {
    d.with_day(1).and_then(|first| Some((first.checked_add_months(Months::new(1))? - first).num_days())).unwrap_or(31)
}

/// `hours`: (Unix seconds, dollars), known from `since` on. `key_day`: what the key itself spent today, which stands in
/// for the part of the first day that came before `since`.
fn bars<Tz: TimeZone>(hours: &[(i64, f64)], since: i64, key_day: Option<f64>, now: &DateTime<Tz>, today: bool) -> Bars {
    let at = |ts: i64| now.timezone().timestamp_opt(ts, 0).single();
    let date = now.date_naive();
    let first = at(since).map(|d| (d.date_naive(), d.hour()));
    let (n, i) = if today { (24, now.hour() as usize) } else { (days_in_month(date) as usize, date.day0() as usize) };
    let mut values: Vec<Option<f64>> = (0..n)
        .map(|k| {
            let known = first.is_some_and(|f| if today { f <= (date, k as u32) } else { f.0.with_day(1) < date.with_day(1) || f.0.day0() as usize <= k });
            (k <= i && known).then_some(0.0)
        })
        .collect();
    for (d, usd) in hours.iter().filter_map(|&(ts, usd)| Some((at(ts)?, usd))) {
        let d_date = d.date_naive();
        let k = match today {
            true if d_date == date => d.hour() as usize,
            false if d_date.with_day(1) == date.with_day(1) => d_date.day0() as usize,
            _ => continue,
        };
        if let Some(v) = values.get_mut(k) {
            *v = Some(v.unwrap_or(0.0) + usd);
        }
    }
    if let (false, Some(spent), true) = (today, key_day, first.is_some_and(|f| f.0 == date)) {
        values[i] = Some(values[i].unwrap_or(0.0).max(spent));
    }
    Bars { values, now: i }
}

fn hours(spend: &Value) -> Vec<(i64, f64)> {
    spend["hours"].as_array().into_iter().flatten().filter_map(|h| Some((h[0].as_i64()?, h[1].as_f64()?))).collect()
}

fn mix(a: Rgba, b: Rgba, k: f32) -> Rgba {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * k)
}

/// The panel at `[x, y]`, `w` wide. `today` is which of the two shows; `pace` the month's forecast.
pub fn draw(ui: &mut Ui, [x, y, w]: [f32; 3], d: &Value, accent: Rgba, today: &mut bool, pace: Option<(String, Rgba)>) {
    let cx = ui.cx;
    let (text_c, muted, faint) = (cx.theme.text, cx.theme.muted, cx.theme.faint);
    ui.panel([x, y, w, HEIGHT]);
    let r = [x + 10.0, y + 10.0, w - 20.0, 22.0];
    let cy = r[1] + 11.0;
    // The switch, at the row's end.
    let labels = [cx.t("ai.spend.month"), cx.t("common.today")];
    let widths = labels.map(|l| ui.measure(l, 11.0, 600) + 20.0);
    let sw = widths[0] + widths[1] + 4.0;
    ui.quad(Quad::new(ui.at(r, r[2] - sw, sw), r[1], sw, 22.0, cx.theme.track).radius(11.0));
    let mut at = r[2] - sw + 2.0;
    for (i, (label, lw)) in labels.into_iter().zip(widths).enumerate() {
        let b = [ui.at(r, at, lw), r[1] + 2.0, lw, 18.0];
        let on = *today == (i == 1);
        if on || ui.hovered(b) {
            ui.quad(Quad::new(b[0], b[1], lw, 18.0, if on { mix(cx.theme.track, text_c, 0.18) } else { cx.theme.card_hover }).radius(9.0));
        }
        ui.label(label, 11.0, 600, b[0] + 10.0, lw - 20.0, cy, Align::Start, if on { text_c } else { muted });
        if ui.clicked_named(b, label) {
            *today = i == 1;
        }
        at += lw;
    }
    let title = cx.t(if *today { "common.today" } else { "ai.section.month" }).to_uppercase();
    let tw = r[2] - sw - 8.0;
    ui.label(&title, 10.5, 600, ui.at(r, 0.0, tw), tw, cy, Align::Start, faint);

    let spend = &d["spend"];
    let (hours, since) = (hours(spend), spend["since"].as_i64().unwrap_or(i64::MAX));
    let b = bars(&hours, since, num(d, "keyDay"), &cx.now, *today);
    let top = b.values.iter().flatten().fold(0.0_f64, |a, v| a.max(*v));
    let money = |v: f64| format::dollars(cx.lang, v);
    let name = |i: usize| {
        let date = cx.now.date_naive();
        if *today {
            date.and_hms_opt(i as u32, 0, 0).map(|t| format::time(cx.lang, &cx.settings.time_format, &t)).unwrap_or_default()
        } else {
            date.with_day(i as u32 + 1).map(|t| format::month_day(cx.lang, t)).unwrap_or_default()
        }
    };

    // Time runs left to right in every language.
    let (by, n) = (r[1] + 22.0 + 24.0, b.values.len());
    let step = (r[2] + 2.0) / n as f32;
    // Without OpenRouter's own history the bars start with Lucent's record: say so, or the days before look like zeros.
    let from = b.values.iter().position(Option::is_some).filter(|&i| i > 0);
    let mut line = if let Some(i) = from {
        let seen = b.values.iter().flatten().sum();
        cx.tf("ai.spend.since", &[("when", &name(i)), ("amount", &money(seen))])
    } else if *today {
        let day = bars(&hours, since, num(d, "keyDay"), &cx.now, false);
        cx.tf("ai.spend.today", &[("amount", &money(day.values[day.now].unwrap_or(0.0)))])
    } else {
        cx.tf("ai.spend.most", &[("amount", &money(top))])
    };
    for (i, v) in b.values.iter().enumerate() {
        let bx = r[0] + step * i as f32;
        let over = ui.hovered([bx, by, step, BARS_H]);
        if over {
            line = format!("{}: {}", name(i), v.map_or_else(|| "--".into(), money));
        }
        let h = v.map_or(2.0, |v| if top > 0.0 { ((v / top) as f32 * BARS_H).max(2.0) } else { 2.0 });
        let c = match v {
            None => cx.theme.track,
            Some(_) if over => mix(accent, text_c, 0.75),
            Some(_) if i == b.now => mix(accent, text_c, 0.45),
            Some(_) => accent,
        };
        ui.quad(Quad::new(bx, by + BARS_H - h, step - 2.0, h, c).radius((h / 2.0).min(2.0)));
    }
    ui.label(&line, 11.5, 600, r[0], r[2], r[1] + 22.0 + 11.0, Align::Start, text_c);

    // Under the bars they name, which never flip.
    let cy = by + BARS_H + 12.0;
    let first = name(0);
    let fw = ui.measure(&first, 11.0, 400) + 4.0;
    ui.label_ltr(&first, 11.0, 400, r[0], fw, cy, Align::Start, faint);
    let (end, c) = pace.filter(|_| !*today).unwrap_or_else(|| (name(n - 1), faint));
    ui.label_ltr(&end, 11.0, 400, r[0] + fw + 8.0, r[2] - fw - 8.0, cy, Align::End, c);
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Duration, FixedOffset};

    #[test]
    fn hours_fall_on_the_days_and_hours_of_this_pc() {
        // December 30, 20:30, five hours behind UTC: already the 31st there.
        let now = FixedOffset::west_opt(5 * 3600).unwrap().with_ymd_and_hms(2026, 12, 30, 20, 30, 0).unwrap();
        let ago = |h: i64| (now - Duration::hours(h)).timestamp() / 3600 * 3600;
        let list = [(ago(0), 1.0), (ago(2), 2.0), (ago(21), 4.0), (ago(24 * 30), 8.0)];
        let month = bars(&list, 0, Some(9.0), &now, false);
        assert_eq!((month.values.len(), month.now), (31, 29));
        assert_eq!((month.values[29], month.values[28], month.values[27], month.values[30]), (Some(3.0), Some(4.0), Some(0.0), None));
        assert_eq!(month.values.iter().flatten().sum::<f64>(), 7.0, "last month's are not in it");
        let today = bars(&list, 0, Some(9.0), &now, true);
        assert_eq!((today.values.len(), today.values[20], today.values[18], today.values[0], today.values[21]), (24, Some(1.0), Some(2.0), Some(0.0), None));
        // Recorded since 18:00 only: the days before are unknown, and the key says what today lacks.
        let month = bars(&list[..2], ago(2), Some(9.0), &now, false);
        assert_eq!((month.values[28], month.values[29]), (None, Some(9.0)));
        let today = bars(&list[..2], ago(2), Some(9.0), &now, true);
        assert_eq!((today.values[17], today.values[18], today.values[19]), (None, Some(2.0), Some(0.0)));
        assert_eq!(NaiveDate::from_ymd_opt(2028, 2, 1).map(days_in_month), Some(29));
    }
}
