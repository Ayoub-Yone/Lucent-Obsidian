//! Pomodoro, Stopwatch, Todos, Quick Notes and Quick Folders (UtilityWidgets.tsx; Clock and World Clocks are in
//! clock.rs). Timers wake the dock only while they run; they, todos and notes live in the core's SQLite tables.

use std::time::{Duration, Instant};

use lucent_render::Quad;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::data::{flag, list, num, text};
use super::format;
use super::kept::Kept;
use super::caret::Caret;
use super::ui::{GREEN, KeyIn, RED, Ui, glyph};
use super::{Act, Cx, DockWidget, Span};
use crate::dock::Measure;
use crate::ui::paint::Align;
use crate::ui::theme::Size;

pub fn make(id: &str) -> Option<Box<dyn DockWidget>> {
    Some(match id {
        "pomodoro" => Box::new(Pomodoro::default()),
        "study" => Box::new(Study::default()),
        "stopwatch" => Box::new(Stopwatch::default()),
        "todos" => Box::new(Todos::default()),
        "notes" => Box::new(Notes::default()),
        "folders" => Box::new(Folders),
        "desk-widgets" => Box::new(DeskMenu),
        "divider" => Box::new(Divider),
        _ => return None,
    })
}

/// A two-line tile body (title + muted line) after a glyph, as most utility tiles draw it.
pub(super) fn two_lines(ui: &mut Ui, r: [f32; 4], x: f32, w: f32, title: &str, sub: &str) {
    let cx = ui.cx;
    let cy = r[1] + r[3] / 2.0;
    ui.label(title, cx.size.font, 600, ui.at(r, x, w), w, cy - crate::widgets::ls(7.0), Align::Start, cx.theme.text);
    ui.label(sub, cx.size.small, 400, ui.at(r, x, w), w, cy + crate::widgets::ls(8.0), Align::Start, cx.theme.muted);
}

// ---------------------------------------------------------------- Divider

/// A thin line between two groups of widgets, as the one after the open apps (across the column on a side bar).
struct Divider;

impl DockWidget for Divider {
    fn width(&mut self, cx: &Cx, _m: &mut dyn Measure, _span: Span, _size: &Size) -> f32 {
        // Wide enough to grab and to right-click.
        if cx.settings.side() { super::SIDE_TILE } else { 9.0 }
    }

    fn tile(&mut self, ui: &mut Ui, r: [f32; 4], _span: Span) {
        let (mx, my, track) = (r[0] + r[2] / 2.0, r[1] + r[3] / 2.0, ui.cx.theme.track);
        let line = if ui.cx.settings.side() { [mx - r[2] * 0.275, my - 0.5, r[2] * 0.55, 1.0] } else { [mx - 0.5, my - r[3] * 0.275, 1.0, r[3] * 0.55] };
        ui.quad(Quad::new(line[0], line[1], line[2], line[3], track));
    }
}

// ---------------------------------------------------------------- Pomodoro

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Phase {
    Focus,
    Break,
}

/// Focus n -> break n -> focus n + 1, four rounds then back to 1.
fn next_phase(phase: Phase, round: u32) -> (Phase, u32) {
    match phase {
        Phase::Focus => (Phase::Break, round),
        Phase::Break => (Phase::Focus, if round >= 4 { 1 } else { round + 1 }),
    }
}

/// The rounds as they are stored (Unix ms and ms).
#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
struct Rounds {
    phase: Phase,
    round: u32,
    ends: Option<i64>,
    /// Left when paused; None = a full round of the current phase (its length follows Settings).
    remaining: Option<i64>,
}

impl Default for Rounds {
    fn default() -> Self {
        Rounds { phase: Phase::Focus, round: 1, ends: None, remaining: None }
    }
}

impl Rounds {
    fn total(&self, cx: &Cx) -> i64 {
        let m = if self.phase == Phase::Focus { cx.settings.pomodoro_focus_minutes } else { cx.settings.pomodoro_break_minutes };
        m.max(1) as i64 * 60_000
    }

    fn left(&self, cx: &Cx) -> i64 {
        match self.ends {
            Some(e) => (e - cx.now.timestamp_millis()).max(0),
            None => self.remaining.unwrap_or_else(|| self.total(cx)),
        }
    }

    /// The running phase ran out: the next one waits for a click, as in the WebView. The toast's id is the phase's
    /// end: two docks showing this widget make one toast.
    fn finish(&mut self, cx: &Cx) -> crate::toast::Toast {
        let id = format!("pomodoro-{}", self.ends.unwrap_or_default());
        let focus_done = self.phase == Phase::Focus;
        let title = if focus_done { cx.tf("pomodoro.focusDone", &[("round", &self.round.to_string())]) } else { cx.t("pomodoro.breakDone").to_string() };
        (self.phase, self.round) = next_phase(self.phase, self.round);
        self.ends = None;
        self.remaining = None;
        let subtitle = if focus_done {
            cx.tf("pomodoro.takeBreak", &[("minutes", &cx.settings.pomodoro_break_minutes.to_string())])
        } else {
            cx.tf("pomodoro.ready", &[("round", &self.round.to_string())])
        };
        crate::toast::Toast::new(id, "system", title, Some(subtitle))
    }
}

#[derive(Default)]
struct Pomodoro {
    now: Rounds,
    kept: Kept,
}

impl Pomodoro {
    fn set(&mut self, cx: &Cx, acts: &mut Vec<Act>, rounds: Rounds) {
        self.now = rounds;
        self.kept.save(cx, acts, "pomodoro", &rounds);
    }
}

impl DockWidget for Pomodoro {
    fn tile(&mut self, ui: &mut Ui, r: [f32; 4], span: Span) {
        let cx = ui.cx;
        self.unseen(cx, ui.acts);
        ui.card(r, false);
        self.face(ui, r, span);
    }

    fn unseen(&mut self, cx: &Cx, acts: &mut Vec<Act>) -> Option<f32> {
        if let Some(rounds) = self.kept.sync(cx, acts, "pomodoro") {
            self.now = rounds;
        }
        let left = self.now.ends? - cx.now.timestamp_millis();
        if left > 0 {
            return Some(left as f32 / 1000.0);
        }
        let mut next = self.now;
        acts.push(Act::Toast(next.finish(cx)));
        self.set(cx, acts, next);
        None
    }

    fn tick(&self, cx: &Cx, _open: bool) -> Option<f32> {
        // The seconds while it runs (and its end on time); nothing while stopped.
        self.now.ends.map(|_| ((self.now.left(cx) % 1000) as f32 / 1000.0).max(0.02) + 0.01)
    }
}

impl Pomodoro {
    /// The round, its time left and its buttons, on a card already drawn.
    fn face(&mut self, ui: &mut Ui, r: [f32; 4], span: Span) {
        let cx = ui.cx;
        let ms = cx.now.timestamp_millis();
        let state = self.now;
        let running = state.ends.is_some();
        let left = state.left(cx);
        let total = state.total(cx);
        let color = if state.phase == Phase::Focus { RED } else { GREEN };
        let cy = r[1] + r[3] / 2.0;
        let one = span == Span::One;
        let clock = format::clock((left as f64 / 1000.0).ceil());
        if let Some((x, y)) = ui.stacked(r, span, &clock, if running { color } else { cx.theme.text }) {
            if ui.icon_button([x - 9.0, y - 11.0, 18.0, 18.0], if running { glyph::PAUSE } else { glyph::PLAY }, 9.0, crate::ui::theme::ink_on(color), Some(color)) {
                let (ends, remaining) = if running { (None, Some(left)) } else { (Some(ms + left), state.remaining) };
                self.set(cx, ui.acts, Rounds { ends, remaining, ..state });
            }
            return;
        }
        // Buttons at the reading end: play / pause (28), reset (24) on 2x1.
        let play = [ui.at(r, r[2] - 8.0 - if one { 28.0 } else { 28.0 + 4.0 + 24.0 }, 28.0), cy - crate::widgets::ls(14.0), 28.0, 28.0];
        if ui.icon_button(play, if running { glyph::PAUSE } else { glyph::PLAY }, 12.0, crate::ui::theme::ink_on(color), Some(color)) {
            let (ends, remaining) = if running { (None, Some(left)) } else { (Some(ms + left), state.remaining) };
            self.set(cx, ui.acts, Rounds { ends, remaining, ..state });
        }
        let mut text_w = r[2] - 10.0 - 8.0 - 28.0 - 6.0;
        if !one {
            let reset = [ui.at(r, r[2] - 8.0 - 24.0, 24.0), cy - crate::widgets::ls(12.0), 24.0, 24.0];
            if ui.icon_button(reset, glyph::REFRESH, 12.0, cx.theme.text, None) {
                self.set(cx, ui.acts, Rounds::default());
            }
            text_w -= 28.0;
        }
        let label = if state.phase == Phase::Focus { cx.tf("pomodoro.focus", &[("round", &state.round.to_string())]) } else { cx.t("pomodoro.break").to_string() };
        let big = cx.size.font + 4.0;
        let top = if one { cy - crate::widgets::ls(7.0) } else { cy - crate::widgets::ls(11.0) };
        ui.label(&label, cx.size.small, 400, ui.at(r, 10.0, text_w), text_w, top - 2.0, Align::Start, cx.theme.muted);
        ui.label_ltr(&clock, big, 600, ui.at(r, 10.0, text_w), text_w, top + big * 0.75, if cx.rtl { Align::End } else { Align::Start }, if running { color } else { cx.theme.text });
        if !one {
            let frac = 1.0 - left as f32 / total as f32;
            ui.progress([ui.at(r, 10.0, text_w), top + big * 0.75 + 11.0, text_w, 3.0], frac.clamp(0.0, 1.0), color);
        }
    }
}

// ---------------------------------------------------------------- Study

/// Finished focus rounds are kept this long.
const STUDY_DAYS: i64 = 60;

/// One card for a study session: its own focus timer and tasks, the next calendar event, and the last seven days
/// (focus per day, apps used most).
#[derive(Default)]
struct Study {
    timer: Pomodoro,
    todos: Todos,
    /// Finished focus rounds: when each ended (Unix ms) and its minutes.
    log: Vec<(i64, u32)>,
    kept: Kept,
    /// The log was read: a round that ends before that waits, or saving it would erase the others.
    ready: bool,
}

/// Focus minutes of each of the seven days up to `today`, oldest first.
fn focus_week(log: &[(i64, u32)], today: chrono::NaiveDate) -> [u32; 7] {
    let mut days = [0; 7];
    for (end, minutes) in log {
        let Some(at) = chrono::DateTime::from_timestamp_millis(*end) else { continue };
        let ago = (today - at.with_timezone(&chrono::Local).date_naive()).num_days();
        if (0..7).contains(&ago) {
            days[6 - ago as usize] += minutes;
        }
    }
    days
}

impl Study {
    fn step(&mut self, cx: &Cx, acts: &mut Vec<Act>) -> Option<f32> {
        if let Some(log) = self.kept.sync(cx, acts, "study-log") {
            (self.log, self.ready) = (log, true);
        }
        if let Some(rounds) = self.timer.kept.sync(cx, acts, "pomodoro") {
            self.timer.now = rounds;
        }
        let was = self.timer.now;
        let ended = was.ends.filter(|e| *e <= cx.now.timestamp_millis());
        if ended.is_some() && !self.ready {
            return Some(0.2);
        }
        let wake = self.timer.unseen(cx, acts);
        // Two bars with this widget both see the end: the round counts once.
        if let Some(end) = ended.filter(|e| was.phase == Phase::Focus && !self.log.iter().any(|l| l.0 == *e)) {
            self.log.push((end, (was.total(cx) / 60_000) as u32));
            self.log.retain(|l| end - l.0 < STUDY_DAYS * 86_400_000);
            self.kept.save(cx, acts, "study-log", &self.log);
        }
        wake
    }

    /// The timer at the top of the card.
    fn clock(&mut self, ui: &mut Ui, r: [f32; 4]) {
        let cx = ui.cx;
        let ms = cx.now.timestamp_millis();
        let state = self.timer.now;
        let (left, running) = (state.left(cx), state.ends.is_some());
        let color = if state.phase == Phase::Focus { RED } else { GREEN };
        let label = if state.phase == Phase::Focus { cx.tf("pomodoro.focus", &[("round", &state.round.to_string())]) } else { cx.t("pomodoro.break").to_string() };
        let w = r[2] - 92.0;
        ui.label(&label, 12.0, 500, ui.at(r, 0.0, w), w, r[1] + 8.0, Align::Start, cx.theme.muted);
        ui.label_ltr(&format::clock((left as f64 / 1000.0).ceil()), 30.0, 600, ui.at(r, 0.0, w), w, r[1] + 32.0, if cx.rtl { Align::End } else { Align::Start }, if running { color } else { cx.theme.text });
        let play = [ui.at(r, r[2] - 40.0, 40.0), r[1] + 6.0, 40.0, 40.0];
        if ui.icon_button(play, if running { glyph::PAUSE } else { glyph::PLAY }, 15.0, crate::ui::theme::ink_on(color), Some(color)) {
            let (ends, remaining) = if running { (None, Some(left)) } else { (Some(ms + left), state.remaining) };
            self.timer.set(cx, ui.acts, Rounds { ends, remaining, ..state });
        }
        let reset = [ui.at(r, r[2] - 40.0 - 8.0 - 30.0, 30.0), r[1] + 11.0, 30.0, 30.0];
        if ui.icon_button(reset, glyph::REFRESH, 13.0, cx.theme.text, None) {
            self.timer.set(cx, ui.acts, Rounds::default());
        }
        let done = 1.0 - left as f32 / state.total(cx) as f32;
        ui.progress([r[0], r[1] + 56.0, r[2], 4.0], done.clamp(0.0, 1.0), color);
    }

    /// The last seven days: focus per day, then the apps used most. Returns its height.
    fn week(&self, ui: &mut Ui, r: [f32; 4]) -> f32 {
        use chrono::Datelike;
        let cx = ui.cx;
        let (text_c, muted, faint, accent) = (cx.theme.text, cx.theme.muted, cx.theme.faint, cx.theme.accent);
        let today = cx.now.date_naive();
        let days = focus_week(&self.log, today);
        let mut y = r[1];
        let total = match days.iter().sum::<u32>() {
            0 => String::new(),
            m => cx.tf("study.focused", &[("time", &format::duration(cx.lang, m as f64 * 60.0))]),
        };
        let tw = ui.measure(&total, 12.0, 500) + 1.0;
        ui.label(cx.t("study.week"), 12.5, 600, ui.at(r, 0.0, r[2] - tw - 8.0), r[2] - tw - 8.0, y + 8.0, Align::Start, text_c);
        ui.label(&total, 12.0, 500, ui.at(r, r[2] - tw, tw), tw, y + 8.0, Align::Start, muted);
        y += 24.0;
        let max = days.iter().copied().max().unwrap_or(0).max(60) as f32;
        let w = r[2] / 7.0;
        for (i, m) in days.iter().enumerate() {
            let x = ui.at(r, i as f32 * w, w);
            let h = (*m as f32 / max * 36.0).max(3.0);
            ui.quad(Quad::new(x + w / 2.0 - 9.0, y + 36.0 - h, 18.0, h, if *m == 0 { cx.theme.track } else if i == 6 { accent } else { with(accent, 0.55) }).radius(4.0_f32.min(h / 2.0)));
            let day = today - chrono::Duration::days(6 - i as i64);
            ui.label(&format::weekday_short(cx.lang, day.weekday().num_days_from_monday()), 10.5, 400, x, w, y + 46.0, Align::Center, if i == 6 { text_c } else { faint });
        }
        y += 60.0;
        let apps = cx.data.get("screen-week").as_array().map_or(&[][..], Vec::as_slice);
        let top = apps.first().and_then(|a| num(a, "seconds")).unwrap_or(1.0).max(1.0);
        for a in apps {
            let name = a.get("domain").and_then(Value::as_str).unwrap_or_else(|| text(a, "app"));
            let secs = num(a, "seconds").unwrap_or(0.0);
            let d = format::duration(cx.lang, secs);
            let dw = ui.measure(&d, 11.5, 500) + 1.0;
            ui.label(name, 11.5, 500, ui.at(r, 0.0, r[2] - dw - 8.0), r[2] - dw - 8.0, y + 6.0, Align::Start, text_c);
            ui.label(&d, 11.5, 500, ui.at(r, r[2] - dw, dw), dw, y + 6.0, Align::Start, muted);
            ui.progress([r[0], y + 15.0, r[2], 3.0], (secs / top) as f32, accent);
            y += 25.0;
        }
        ui.label(cx.t("screenTime.local"), 11.0, 400, r[0], r[2], y + 7.0, Align::Start, faint);
        y + 14.0 - r[1]
    }
}

impl DockWidget for Study {
    fn tile(&mut self, ui: &mut Ui, r: [f32; 4], span: Span) {
        let cx = ui.cx;
        self.step(cx, ui.acts);
        if !self.todos.asked {
            self.todos.asked = true;
            ui.act(Act::LoadTodos(cx.instance.to_string()));
        }
        if ui.card(r, true) {
            ui.toggle_flyout = true;
        }
        let before = ui.acts.len();
        self.timer.face(ui, r, span);
        // Its buttons sit on the card: they do not open it too.
        if ui.acts.len() > before {
            ui.toggle_flyout = false;
        }
    }

    fn unseen(&mut self, cx: &Cx, acts: &mut Vec<Act>) -> Option<f32> {
        self.step(cx, acts)
    }

    fn tick(&self, cx: &Cx, open: bool) -> Option<f32> {
        self.timer.tick(cx, open).or_else(|| open.then(|| super::clock::to_next_minute(cx)))
    }

    fn needs(&self, open: bool) -> Vec<super::Need> {
        use super::Need;
        if open { vec![Need::ScreenTime, Need::Providers, Need::ScreenWeek] } else { vec![Need::ScreenTime] }
    }

    fn flyout_width(&self, _cx: &Cx) -> Option<f32> {
        Some(320.0)
    }

    fn opened(&mut self, acts: &mut Vec<Act>) {
        self.todos.opened(acts);
    }

    fn wants_focus(&self) -> bool {
        true
    }

    fn flyout(&mut self, ui: &mut Ui, r: [f32; 4]) -> f32 {
        let cx = ui.cx;
        self.clock(ui, r);
        let mut y = r[1] + 74.0;
        // The next event, when a calendar is set up.
        let view = super::provider::view(cx, "calendar");
        if let Some(all) = view.data.filter(|_| !view.sample()).map(super::calendar::events) {
            let coming = || all.iter().filter(|e| e.end > cx.now);
            if let Some(e) = coming().find(|e| !e.all_day).or_else(|| coming().next()) {
                let when = format::start_time(cx.lang, &cx.settings.time_format, e.start.naive_local(), e.all_day, cx.now.date_naive());
                let ww = ui.measure(&when, 12.0, 500).min(r[2] * 0.5) + 1.0;
                ui.quad(Quad::new(ui.at(r, 0.0, 3.0), y, 3.0, 18.0, super::calendar::EVENT_BLUE).radius(1.5));
                let tw = r[2] - 11.0 - ww - 8.0;
                ui.label(e.title, 12.5, 600, ui.at(r, 11.0, tw), tw, y + 9.0, Align::Start, cx.theme.text);
                ui.label(&when, 12.0, 500, ui.at(r, r[2] - ww, ww), ww, y + 9.0, Align::Start, cx.theme.muted);
                y += 32.0;
            }
        }
        y += self.todos.body(ui, [r[0], y, r[2], r[3]], 130.0) + 14.0;
        ui.quad(Quad::new(r[0], y - 4.0, r[2], 1.0, cx.theme.border));
        y += 6.0;
        y += self.week(ui, [r[0], y, r[2], r[3]]);
        y - r[1]
    }
}

// ---------------------------------------------------------------- Stopwatch

/// The stopwatch as it is stored (Unix ms and ms): a running one also counts the time Lucent is closed.
#[derive(Clone, Copy, Default, PartialEq, Debug, Serialize, Deserialize)]
struct Lap {
    started: Option<i64>,
    accumulated: i64,
}

impl Lap {
    fn elapsed(&self, now: i64) -> i64 {
        self.accumulated + self.started.map_or(0, |s| (now - s).max(0))
    }

    fn toggled(self, now: i64) -> Lap {
        Lap { started: if self.started.is_some() { None } else { Some(now) }, accumulated: self.elapsed(now) }
    }
}

#[derive(Default)]
struct Stopwatch {
    now: Lap,
    kept: Kept,
}

impl Stopwatch {
    fn set(&mut self, cx: &Cx, acts: &mut Vec<Act>, lap: Lap) {
        self.now = lap;
        self.kept.save(cx, acts, "stopwatch", &lap);
    }
}

impl DockWidget for Stopwatch {
    fn tile(&mut self, ui: &mut Ui, r: [f32; 4], span: Span) {
        let cx = ui.cx;
        if let Some(lap) = self.kept.sync(cx, ui.acts, "stopwatch") {
            self.now = lap;
        }
        ui.card(r, false);
        let cy = r[1] + r[3] / 2.0;
        let ms = cx.now.timestamp_millis();
        let running = self.now.started.is_some();
        let show_reset = span != Span::One || (!running && self.now.elapsed(ms) > 0);
        let main = format::clock(Duration::from_millis(self.now.elapsed(ms).max(0) as u64).as_secs_f64());
        if let Some((x, y)) = ui.stacked(r, span, &main, cx.theme.text) {
            let at = |i: f32| [x - 9.0 + i * 11.0, y - 11.0, 18.0, 18.0];
            let (play, reset) = if show_reset { (at(-1.0), at(1.0)) } else { (at(0.0), at(0.0)) };
            if ui.icon_button(play, if running { glyph::PAUSE } else { glyph::PLAY }, 9.0, crate::ui::theme::ink_on(cx.theme.accent), Some(cx.theme.accent)) {
                self.set(cx, ui.acts, self.now.toggled(ms));
            }
            if show_reset && ui.icon_button(reset, glyph::REFRESH, 9.0, cx.theme.text, None) {
                self.set(cx, ui.acts, Lap::default());
            }
            return;
        }
        let mut end = r[2] - 8.0;
        if show_reset {
            let b = [ui.at(r, end - 24.0, 24.0), cy - crate::widgets::ls(12.0), 24.0, 24.0];
            if ui.icon_button(b, glyph::REFRESH, 11.0, cx.theme.text, None) {
                self.set(cx, ui.acts, Lap::default());
            }
            end -= 24.0 + 6.0;
        }
        let b = [ui.at(r, end - 24.0, 24.0), cy - crate::widgets::ls(12.0), 24.0, 24.0];
        if ui.icon_button(b, if running { glyph::PAUSE } else { glyph::PLAY }, 11.0, crate::ui::theme::ink_on(cx.theme.accent), Some(cx.theme.accent)) {
            self.set(cx, ui.acts, self.now.toggled(ms));
        }
        end -= 24.0 + 6.0;
        let e = Duration::from_millis(self.now.elapsed(ms).max(0) as u64);
        let big = cx.size.font + 4.0;
        let tenths = format!(".{}", e.subsec_millis() / 100);
        let w = end - 10.0;
        // Never mirrored (a clock); fixed slots so the digits never push the tenths around.
        let mw = ui.measure(&"0".repeat(main.len().saturating_sub(1)), big, 600) + ui.measure(":", big, 600);
        let x = ui.at(r, 10.0, w.min(mw + 16.0));
        ui.label_ltr(&main, big, 600, x, mw + 1.0, cy, Align::Start, cx.theme.text);
        ui.label_ltr(&tenths, cx.size.small, 400, x + mw + 1.0, 16.0, cy + crate::widgets::ls(3.0), Align::Start, cx.theme.muted);
    }

    fn tick(&self, _cx: &Cx, _open: bool) -> Option<f32> {
        self.now.started.map(|_| 0.1)
    }
}

// ---------------------------------------------------------------- Todos

#[derive(Default)]
struct Todos {
    asked: bool,
    draft: String,
    caret: Caret,
}

impl Todos {
    fn topic(cx: &Cx) -> String {
        format!("todos:{}", cx.instance)
    }
}

impl DockWidget for Todos {
    fn tile(&mut self, ui: &mut Ui, r: [f32; 4], span: Span) {
        let cx = ui.cx;
        if !self.asked {
            self.asked = true;
            ui.act(Act::LoadTodos(cx.instance.to_string()));
        }
        if ui.card(r, true) {
            ui.toggle_flyout = true;
        }
        let d = cx.data.get(&Self::topic(cx));
        let items = list(d, "items");
        let pending: Vec<&Value> = items.iter().filter(|t| !flag(t, "done")).collect();
        let cy = r[1] + r[3] / 2.0;
        let accent = cx.theme.accent;
        if let Some((x, y)) = ui.stacked(r, span, &pending.len().to_string(), cx.theme.text) {
            ui.glyph(glyph::LIST, 16.0, x, y, accent);
            return;
        }
        ui.glyph(glyph::LIST, 17.0, ui.at(r, 10.0, 17.0) + 8.5, cy, accent);
        let x = 10.0 + 17.0 + 8.0;
        let w = r[2] - x - 10.0;
        let title = if pending.is_empty() { cx.t("todos.allDone").to_string() } else { cx.tf("todos.count", &[("count", &pending.len().to_string())]) };
        match (span != Span::One).then(|| pending.first()).flatten() {
            Some(first) => {
                ui.label(&title, cx.size.font, 600, ui.at(r, x, w), w, cy - crate::widgets::ls(7.0), Align::Start, cx.theme.text);
                // The first open task, with a ring that marks it done.
                let line = [ui.at(r, x, w), cy + crate::widgets::ls(1.0), w, 14.0];
                let dot = [ui.at(line, 0.0, 9.0), cy + crate::widgets::ls(3.5), 9.0, 9.0];
                let muted = cx.theme.muted;
                let hover = ui.hovered(line);
                ui.quad(Quad::new(dot[0], dot[1], 9.0, 9.0, if hover { with(accent, 0.25) } else { [0.0; 4] }).radius(4.5).border(1.0, muted));
                ui.label(text(first, "text"), cx.size.small, 400, ui.at(line, 13.0, w - 13.0), w - 13.0, cy + crate::widgets::ls(8.0), Align::Start, muted);
                if ui.clicked(line) {
                    ui.toggle_flyout = false;
                    if let Some(id) = num(first, "id") {
                        ui.act(Act::TodoDone(cx.instance.to_string(), id as i64, true));
                    }
                }
            }
            None => {
                ui.label(&title, cx.size.font, 600, ui.at(r, x, w), w, cy, Align::Start, cx.theme.text);
            }
        }
    }

    fn flyout_width(&self, _cx: &Cx) -> Option<f32> {
        Some(300.0)
    }

    fn opened(&mut self, _acts: &mut Vec<Act>) {
        self.draft.clear();
    }

    fn wants_focus(&self) -> bool {
        true
    }

    fn flyout(&mut self, ui: &mut Ui, r: [f32; 4]) -> f32 {
        self.body(ui, r, 280.0)
    }
}

impl Todos {
    /// The field and the tasks, their list at most `max_h` tall.
    fn body(&mut self, ui: &mut Ui, r: [f32; 4], max_h: f32) -> f32 {
        let cx = ui.cx;
        let list_id = cx.instance.to_string();
        for k in ui.keys() {
            match k {
                KeyIn::Text(t) if self.draft.chars().count() + t.chars().count() > 500 => {}
                KeyIn::Enter if !self.draft.trim().is_empty() => {
                    ui.act(Act::TodoAdd(list_id.clone(), std::mem::take(&mut self.draft)));
                }
                KeyIn::Escape => ui.close_flyout = true,
                k => {
                    self.caret.key(&mut self.draft, &k);
                }
            }
        }
        let (text_c, muted, faint, accent) = (cx.theme.text, cx.theme.muted, cx.theme.faint, cx.theme.accent);
        let mut y = r[1];
        let field = [r[0], y, r[2] - 32.0 - 6.0, 32.0];
        let field = [ui.at(r, 0.0, field[2]), y, field[2], 32.0];
        ui.text_field(field, &self.draft, cx.t("todos.placeholder"), Some(&mut self.caret), 12.5);
        let add = [ui.at(r, r[2] - 32.0, 32.0), y, 32.0, 32.0];
        if ui.icon_button(add, glyph::ADD, 14.0, crate::ui::theme::ink_on(accent), Some(accent)) && !self.draft.trim().is_empty() {
            ui.act(Act::TodoAdd(list_id.clone(), std::mem::take(&mut self.draft)));
        }
        y += 32.0 + 8.0;
        let d = cx.data.get(&format!("todos:{list_id}"));
        if let Some(e) = d.get("error").and_then(Value::as_str) {
            ui.label(e, 11.0, 400, r[0], r[2], y + 6.0, Align::Start, super::ui::RED);
            y += 16.0;
        }
        let items = list(d, "items");
        if items.is_empty() {
            ui.label(cx.t("todos.empty"), 12.5, 400, r[0], r[2], y + 12.0, Align::Start, muted);
            y += 26.0;
        }
        let row_h = 26.0;
        let view_h = (items.len() as f32 * row_h).min(max_h);
        let body = [r[0], y, r[2], view_h];
        ui.scroll(1, body, items.len() as f32 * row_h, |ui, off| {
            for (i, t) in items.iter().enumerate() {
                let ry = body[1] - off + i as f32 * row_h;
                if ry + row_h < body[1] || ry > body[1] + body[3] {
                    continue;
                }
                let row = [r[0], ry, r[2], row_h - 2.0];
                let hover = ui.hovered(row);
                if hover {
                    let c = ui.t().card;
                    ui.quad(Quad::new(row[0], row[1], row[2], row[3], c).radius(8.0));
                }
                let done = flag(t, "done");
                let id = num(t, "id").unwrap_or(0.0) as i64;
                let cyr = ry + row_h / 2.0 - 1.0;
                let check = [ui.at(row, 6.0, 16.0), cyr - 8.0, 16.0, 16.0];
                ui.quad(Quad::new(check[0], check[1], 16.0, 16.0, if done { accent } else { [0.0; 4] }).radius(8.0).border(1.0, if done { accent } else { muted }));
                if done {
                    ui.glyph(glyph::CHECK, 9.0, check[0] + 8.0, cyr, crate::ui::theme::ink_on(accent));
                }
                if ui.clicked(check) {
                    ui.act(Act::TodoDone(list_id.clone(), id, !done));
                }
                let tw = r[2] - 6.0 - 16.0 - 8.0 - 26.0;
                let tx = ui.at(row, 6.0 + 16.0 + 8.0, tw);
                let w = ui.label(text(t, "text"), 12.5, 400, tx, tw, cyr, Align::Start, if done { faint } else { text_c });
                if done {
                    let lx = if cx.rtl { tx + tw - w } else { tx };
                    ui.quad(Quad::new(lx, cyr, w, 1.0, faint));
                }
                if hover {
                    let del = [ui.at(row, r[2] - 22.0, 20.0), cyr - 10.0, 20.0, 20.0];
                    if ui.icon_button(del, glyph::CLOSE, 10.0, muted, None) {
                        ui.act(Act::TodoDelete(list_id.clone(), id));
                    }
                }
            }
        });
        y += view_h;
        if items.iter().any(|t| flag(t, "done")) {
            y += 6.0;
            let line = cx.t("todos.clear");
            let w = ui.measure(line, cx.size.small, 400) + 16.0;
            let b = [ui.at(r, 0.0, w), y, w, 18.0];
            let c = if ui.hovered(b) { text_c } else { muted };
            ui.glyph(glyph::DELETE, 10.0, ui.at(b, 0.0, 10.0) + 5.0, y + 9.0, c);
            ui.label(line, cx.size.small, 400, ui.at(b, 14.0, w - 14.0), w - 14.0, y + 9.0, Align::Start, c);
            if ui.clicked(b) {
                ui.act(Act::TodoClearDone(list_id.clone()));
            }
            y += 18.0;
        }
        y - r[1]
    }
}

fn with(c: lucent_render::Rgba, a: f32) -> lucent_render::Rgba {
    [c[0], c[1], c[2], c[3] * a]
}

// ---------------------------------------------------------------- Quick Notes

#[derive(Default)]
struct Notes {
    asked: bool,
    /// The text being edited (None: show the stored note).
    text: Option<String>,
    /// Last keystroke not yet saved.
    dirty: Option<Instant>,
    caret: Caret,
    /// How far the text is scrolled (px), and the caret it was last scrolled to.
    scroll: f32,
    seen_at: Option<usize>,
}

/// Saved 400 ms after the last keystroke (and when the flyout closes), as the WebView's debounce.
const NOTE_DEBOUNCE: Duration = Duration::from_millis(400);

impl Notes {
    fn stored<'a>(cx: &'a Cx) -> &'a str {
        cx.data.get(&format!("note:{}", cx.instance)).as_str().unwrap_or("")
    }

    fn flush(&mut self, ui: &mut Ui) {
        if self.dirty.take().is_some() {
            if let Some(t) = &self.text {
                ui.act(Act::NoteSave(ui.cx.instance.to_string(), t.clone()));
            }
        }
    }
}

impl DockWidget for Notes {
    fn tile(&mut self, ui: &mut Ui, r: [f32; 4], span: Span) {
        let cx = ui.cx;
        if !self.asked {
            self.asked = true;
            ui.act(Act::LoadNote(cx.instance.to_string()));
        }
        if !ui.open {
            // Closed with unsaved text: save now, then follow the store again.
            self.flush(ui);
            if self.text.as_deref().is_some_and(|t| t == Self::stored(cx)) {
                self.text = None;
            }
        }
        if ui.card(r, true) {
            ui.toggle_flyout = true;
        }
        let cy = r[1] + r[3] / 2.0;
        if span == Span::One && cx.settings.side() {
            ui.glyph(glyph::NOTE, 17.0, r[0] + r[2] / 2.0, cy, super::ui::AMBER);
            return;
        }
        ui.glyph(glyph::NOTE, 17.0, ui.at(r, 10.0, 17.0) + 8.5, cy, super::ui::AMBER);
        let x = 10.0 + 17.0 + 8.0;
        let w = r[2] - x - 8.0;
        let body = self.text.as_deref().unwrap_or(Self::stored(cx));
        let first = body.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
        two_lines(ui, r, x, w, cx.t("notes.title"), if first.is_empty() { cx.t("notes.hint") } else { first });
    }

    fn flyout_width(&self, _cx: &Cx) -> Option<f32> {
        Some(340.0)
    }

    fn opened(&mut self, _acts: &mut Vec<Act>) {
        self.text = None;
        // At the end of the note, scrolled to it.
        self.caret = Caret::default();
        self.seen_at = None;
    }

    fn wants_focus(&self) -> bool {
        true
    }

    fn flyout(&mut self, ui: &mut Ui, r: [f32; 4]) -> f32 {
        let cx = ui.cx;
        let keys = ui.keys();
        if !keys.is_empty() {
            let mut t = self.text.take().unwrap_or_else(|| Self::stored(cx).to_string());
            let before = t.clone();
            let c = &mut self.caret;
            for k in keys {
                match k {
                    KeyIn::Text(s) => c.insert(&mut t, &s.replace("\r\n", "\n").replace('\r', "\n")),
                    KeyIn::Enter => c.insert(&mut t, "\n"),
                    KeyIn::Tab => c.insert(&mut t, "    "),
                    KeyIn::Escape => ui.close_flyout = true,
                    KeyIn::Up | KeyIn::Down => {
                        c.sync(&t);
                        let to = super::caret::vertical(&t, c.at, k == KeyIn::Down);
                        c.move_to(&t, to, false);
                    }
                    // Home / End: the line's ends, as in a text editor.
                    KeyIn::Home | KeyIn::End | KeyIn::SelHome | KeyIn::SelEnd => {
                        c.sync(&t);
                        let (s, e) = super::caret::line_bounds(&t, c.at);
                        let to = if matches!(k, KeyIn::Home | KeyIn::SelHome) { s } else { e };
                        c.move_to(&t, to, matches!(k, KeyIn::SelHome | KeyIn::SelEnd));
                    }
                    k => {
                        c.key(&mut t, &k);
                    }
                }
            }
            if t != before {
                self.dirty = Some(Instant::now());
            }
            self.text = Some(t);
        }
        if let Some(at) = self.dirty {
            let left = NOTE_DEBOUNCE.saturating_sub(at.elapsed());
            if left.is_zero() {
                self.flush(ui);
            } else {
                ui.wake_in(left.as_secs_f32() + 0.01);
            }
        }
        let (text_c, faint) = (cx.theme.text, cx.theme.faint);
        let body = self.text.clone().unwrap_or_else(|| Self::stored(cx).to_string());
        let saved = self.dirty.is_none() && body == Self::stored(cx);
        ui.label(cx.t("widget.notes.name"), 13.0, 600, ui.at(r, 0.0, r[2] - 90.0), r[2] - 90.0, r[1] + 9.0, Align::Start, text_c);
        ui.label(if saved { cx.t("common.saved") } else { cx.t("common.saving") }, cx.size.small, 400, ui.at(r, r[2] - 90.0, 90.0), 90.0, r[1] + 9.0, Align::End, faint);
        let area = [r[0], r[1] + 24.0, r[2], 220.0];
        let (card, accent) = (cx.theme.card, cx.theme.accent);
        ui.quad(Quad::new(area[0], area[1], area[2], area[3], card).radius(8.0).border(1.0, with(accent, 0.6)));
        // shortcut: lines are not word-wrapped (each is ellipsized) and a line in right-to-left text places its
        // caret from the right edge by logical order; add a wrapping text layout to the painter if long paragraphs
        // become common.
        let (lh, size) = (18.0, 12.5);
        let lines: Vec<&str> = body.split('\n').collect();
        let starts: Vec<usize> = lines.iter().scan(0, |n, l| { let s = *n; *n += l.chars().count() + 1; Some(s) }).collect();
        let inner = [area[0] + 8.0, area[1] + 6.0, area[2] - 16.0, area[3] - 12.0];
        let max_scroll = (lines.len() as f32 * lh - inner[3]).max(0.0);
        let rtl = cx.rtl;
        let off_in = |ui: &mut Ui, l: &str, i: usize| if i == 0 { 0.0 } else { ui.measure(&l[..super::caret::byte(l, i)], size, 400) };
        // Pointer: a press places the caret, holding it down drags the selection's end.
        let press = ui.input.press.filter(|&(x, y, b)| ui.enabled && b == crate::dock::Button::Left && super::ui::inside(inner, (x, y)));
        let drag = press.is_none() && ui.enabled && ui.input.down && ui.input.press_at.is_some_and(|(x, y, b)| b == crate::dock::Button::Left && super::ui::inside(inner, (x, y)));
        if let Some((px, py)) = press.map(|p| (p.0, p.1)).or(drag.then_some(ui.input.cursor)) {
            let i = (((py - inner[1] + self.scroll) / lh).floor().max(0.0) as usize).min(lines.len() - 1);
            let l = lines[i];
            let target = if rtl { inner[0] + inner[2] - px } else { px - inner[0] };
            let n = l.chars().count();
            let (mut lo, mut hi) = (0, n);
            while lo < hi {
                let mid = (lo + hi) / 2;
                if off_in(ui, l, mid) < target { lo = mid + 1 } else { hi = mid }
            }
            if lo > 0 && target - off_in(ui, l, lo - 1) < off_in(ui, l, lo) - target {
                lo -= 1;
            }
            self.caret.sync(&body);
            self.caret.point(starts[i] + lo, drag);
            if self.text.is_none() {
                self.text = Some(body.clone());
            }
        }
        self.caret.sync(&body);
        let at = self.caret.at;
        let line_of = |c: usize| starts.iter().rposition(|&s| s <= c).unwrap_or(0);
        let cl = line_of(at);
        // The wheel scrolls; a caret that moved is brought back into view.
        self.scroll -= ui.wheel(inner) * lh * 3.0;
        if self.seen_at != Some(at) {
            self.seen_at = Some(at);
            let top = cl as f32 * lh;
            self.scroll = self.scroll.min(top).max(top + lh - inner[3]);
        }
        self.scroll = self.scroll.clamp(0.0, max_scroll);
        let (scroll, sel) = (self.scroll, self.caret.selection());
        ui.clipped(inner, |ui| {
            if body.is_empty() {
                ui.label(cx.t("notes.placeholder"), size, 400, inner[0], inner[2], inner[1] + lh / 2.0, Align::Start, faint);
            }
            let x_at = |ui: &mut Ui, l: &str, i: usize| {
                let o = off_in(ui, l, i);
                if rtl { inner[0] + inner[2] - o } else { inner[0] + o }
            };
            for (i, l) in lines.iter().enumerate() {
                let cy = inner[1] - scroll + i as f32 * lh + lh / 2.0;
                if cy + lh < inner[1] || cy - lh > inner[1] + inner[3] {
                    continue;
                }
                let (s, n) = (starts[i], l.chars().count());
                if let Some((a, b)) = sel.filter(|&(a, b)| a <= s + n && b >= s) {
                    let (xa, xb) = (x_at(ui, l, a.max(s) - s), x_at(ui, l, b.min(s + n) - s));
                    // A selected line break shows as a little extra width.
                    let extra = if b > s + n { 4.0 } else { 0.0 };
                    ui.quad(Quad::new(xa.min(xb) - if rtl { extra } else { 0.0 }, cy - lh / 2.0 + 1.0, (xa - xb).abs() + extra, lh - 2.0, with(accent, 0.35)).radius(2.0));
                }
                ui.label(l, size, 400, inner[0], inner[2], cy, Align::Start, text_c);
                if i == cl {
                    let x = super::ui::caret_x(x_at(ui, l, at - s), inner[0], inner[2]);
                    ui.quad(Quad::new(x, cy - crate::widgets::ls(7.5), 1.5, 15.0, accent));
                }
            }
        });
        24.0 + 220.0
    }
}

// ---------------------------------------------------------------- Quick folders

struct Folders;

const FOLDERS: [(&str, &str, &str, char); 4] = [
    ("downloads", "folders.downloads", "folders.downloads", glyph::DOWNLOAD),
    ("screenshots", "folders.screenshots", "folders.screenshotsShort", glyph::PHOTO),
    ("recent", "folders.recent", "folders.recentShort", glyph::HISTORY),
    ("recycle-bin", "folders.recycle", "folders.recycle", glyph::DELETE),
];

impl DockWidget for Folders {
    fn tile(&mut self, ui: &mut Ui, r: [f32; 4], span: Span) {
        let cx = ui.cx;
        ui.card(r, false);
        let shown = if span == Span::One { &FOLDERS[..2] } else { &FOLDERS[..] };
        let inner = [r[0] + 4.0, r[1] + 4.0, r[2] - 8.0, r[3] - 8.0];
        let gap = 2.0;
        let bw = (inner[2] - gap * (shown.len() as f32 - 1.0)) / shown.len() as f32;
        for (i, (id, _label, short, g)) in shown.iter().enumerate() {
            let b = [ui.at(inner, i as f32 * (bw + gap), bw), inner[1], bw, inner[3]];
            let hover = ui.hovered(b);
            if hover {
                let c = cx.theme.card_hover;
                ui.quad(Quad::new(b[0], b[1], b[2], b[3], c).radius(10.0));
            }
            let labelled = span == Span::Three;
            let gy = if labelled { b[1] + b[3] / 2.0 - 6.0 } else { b[1] + b[3] / 2.0 };
            ui.glyph(*g, 15.0, b[0] + bw / 2.0, gy, cx.theme.muted);
            if labelled {
                ui.label(cx.t(short), cx.size.small - 1.0, 400, b[0] + 2.0, bw - 4.0, gy + 15.0, Align::Center, cx.theme.text);
            }
            if ui.clicked(b) {
                ui.act(Act::OpenTarget(id.to_string()));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_divider_is_one_line_across_the_bar_or_across_the_column() {
        struct No;
        impl Measure for No {
            fn measure(&mut self, _: &str, _: lucent_render::TextStyle) -> [f32; 2] {
                [0.0; 2]
            }
            fn has_icons(&self) -> bool {
                true
            }
        }
        for (position, upright) in [("bottom", true), ("top", true), ("left", false), ("right", false)] {
            let settings = lucent_core::storage::settings::Settings { position: position.into(), ..Default::default() };
            let (theme, size) = (crate::ui::theme::theme("dark", ""), crate::ui::theme::size("medium"));
            let parts = crate::widgets::CxParts { settings: &settings, theme: &theme, size: &size, lang: lucent_core::i18n::Lang::En, now: chrono::Local::now(), card_radius: 14.0, icons: &Default::default(), pictures: &Default::default() };
            let data = crate::widgets::data::Data::default();
            let cx = parts.cx(&data, "d");
            let mut p = crate::ui::paint::Painter::new(1.0, (200.0, 200.0));
            let (mut input, mut acts, mut m) = (Default::default(), Vec::new(), No);
            let w = Divider.width(&cx, &mut m, Span::Auto, &size);
            Divider.tile(&mut Ui::new(&mut p, &mut m, &mut input, &mut acts, &cx, 1.0), [10.0, 10.0, w, 40.0], Span::Auto);
            assert_eq!(p.quads.len(), 1, "{position}: a line, no card");
            let r = p.quads[0].rect;
            assert_eq!(r[3] > r[2], upright, "{position}: {r:?}");
        }
    }

    #[test]
    fn pomodoro_rounds_cycle_like_the_webview() {
        assert_eq!(next_phase(Phase::Focus, 4), (Phase::Break, 4));
        assert_eq!(next_phase(Phase::Break, 4), (Phase::Focus, 1));
        assert_eq!(next_phase(Phase::Break, 2), (Phase::Focus, 3));
    }

    #[test]
    fn a_running_stopwatch_counts_through_a_restart() {
        let lap = Lap::default().toggled(1_000);
        let back: Lap = serde_json::from_str(&serde_json::to_string(&lap).unwrap()).unwrap();
        assert_eq!(back.elapsed(66_400), 65_400);
        let paused = back.toggled(66_400);
        assert_eq!((paused.started, paused.elapsed(900_000)), (None, 65_400));
        assert_eq!(paused.toggled(900_000).elapsed(901_000), 66_400);
        // The PC's clock set back does not run it backwards.
        assert_eq!(back.elapsed(0), 0);
    }
}

/// « Widgets du bureau »: a tile that opens the list of large cards living on the desktop, under every app (`pinned.rs`
/// desk mode), each switched on or off here (`Act::DeskWidget`); `desk:list` holds the ones shown.
struct DeskMenu;

impl DockWidget for DeskMenu {
    fn tile(&mut self, ui: &mut Ui, r: [f32; 4], span: Span) {
        let cx = ui.cx;
        if ui.card(r, true) {
            ui.toggle_flyout = true;
        }
        let cy = r[1] + r[3] / 2.0;
        if span == Span::One {
            ui.glyph(glyph::LAYERS, 17.0, r[0] + r[2] / 2.0, cy, cx.theme.text);
            return;
        }
        ui.glyph(glyph::LAYERS, 17.0, ui.at(r, 10.0, 17.0) + 8.5, cy, cx.theme.accent);
        let x = 10.0 + 17.0 + 8.0;
        let w = r[2] - x - 10.0;
        ui.label(cx.t("desk.title"), cx.size.font, 600, ui.at(r, x, w), w, cy, Align::Start, cx.theme.text);
    }

    fn flyout_width(&self, _cx: &Cx) -> Option<f32> {
        Some(280.0)
    }

    fn flyout(&mut self, ui: &mut Ui, r: [f32; 4]) -> f32 {
        let cx = ui.cx;
        let shown = cx.data.get("desk:list");
        let on = |id: &str| shown.as_array().is_some_and(|a| a.iter().any(|v| v.as_str() == Some(id)));
        let (text_c, muted) = (cx.theme.text, cx.theme.muted);
        let mut y = r[1];
        ui.label(cx.t("desk.title"), 14.0, 700, r[0], r[2], y + 12.0, Align::Start, text_c);
        y += 26.0;
        ui.label(cx.t("desk.hint"), cx.size.small, 400, r[0], r[2], y + 8.0, Align::Start, muted);
        y += 24.0;
        for id in crate::pinned::DESK {
            let row = [r[0], y, r[2], 34.0];
            let hit = ui.row(row);
            let w = r[2] - 10.0 - 34.0 - 16.0;
            ui.label(crate::picker::widget_name(cx.lang, id), 13.0, 500, ui.at(row, 10.0, w), w, y + 17.0, Align::Start, text_c);
            let flip = ui.toggle(ui.at(row, r[2] - 10.0 - 34.0, 34.0), y + 17.0, on(id));
            if hit || flip {
                ui.act(Act::DeskWidget((*id).to_string()));
            }
            y += 36.0;
        }
        y - r[1]
    }
}
