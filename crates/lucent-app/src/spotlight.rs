//! Spotlight: the search of the Start menu in one glass field in the middle of the screen, like macOS 26's. The dock's
//! Search tile (« Recherche au milieu de l'écran »), Alt+Space (`searchHotkey`, via the sentinel) or a lone Win press
//! (`winKeySearch` / `winKeyOpensSearch`) open it; Escape, a second press or a click in another window closes it.
//!
//! Empty, it is the field alone: the magnifier, the placeholder, the caret. Typed text opens the list under it, on the
//! rows the Start menu shows (`widgets::search`): what the query says whole first (a path, a sum, a setting in words,
//! a whole command word), then the apps, the files, and the rest. ↑ / ↓ select, Enter opens, Esc steps back (a
//! confirmation, the query) and then closes; Escape gives the keyboard back to the window that had it.
//!
//! The window is a `Panel`, built once and kept hidden (nothing runs while it rests): live liquid glass over the desktop
//! behind it on a liquid-glass theme (`LABEL`, as the floating cards), else the flat frosted frame of the theme surface.
//! While open it takes the keyboard (`overlay::set_focusable`): Windows telling it that the focus went elsewhere closes it.

use std::time::{Duration, Instant};

use lucent_core::i18n::{self, Lang};
use lucent_core::win32::app_search;
use lucent_render::Gpu;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::UI::WindowsAndMessaging::{IsWindow, SetForegroundWindow};
use winit::dpi::{LogicalPosition, LogicalSize};
use winit::event::WindowEvent;
use winit::event_loop::ActiveEventLoop;

use crate::overlay;
use crate::panel::{Frame, Panel, Style};
use crate::ui::paint::Align;
use crate::widgets::act::Act;
use crate::widgets::answer::Answer;
use crate::widgets::caret::Caret;
use crate::widgets::data::{Data, text};
use crate::widgets::say;
use crate::widgets::search::{self, Item, Search};
use crate::widgets::ui::{KeyIn, glyph};
use crate::widgets::Need;

/// The card, CSS px (less on a narrow screen: `card`).
const W: f32 = 640.0;
/// The field: the card's first row.
const FIELD_H: f32 = 54.0;
/// One result row.
const ROW_H: f32 = 50.0;
/// Rows in view at most (the list scrolls past them).
const ROWS: usize = 7;
/// Room above and below the list, and the key hint under it.
const LIST_PAD: f32 = 8.0;
const HINT_H: f32 = 30.0;
/// « No matching apps », a line above what is left to show (the web search).
const NONE_H: f32 = 28.0;
const RADIUS: f32 = 26.0;
/// To the screen's edges, and the list's own to the card's.
const MARGIN: f32 = 24.0;
const SIDE: f32 = 18.0;
/// Where the text starts in the field (the magnifier's room), and the size it is typed at.
const TEXT_X: f32 = 56.0;
const TEXT_SIZE: f32 = 22.0;
/// The typed line's height: an input method keeps its candidates from covering it.
const IME_H: f32 = 28.0;
/// The field's middle sits at this share of the work area's height: above the centre, the list grows under it.
const MIDDLE: f32 = 0.40;
/// In / out motion (s): the glass grows from 94 %, the content fades.
const SHOW_S: f32 = 0.16;
const HIDE_S: f32 = 0.13;
/// `Ui::scroll` id of the list (a panel's ids start at 0).
const LIST: u64 = 1;
/// The capture of the desktop behind the field (live liquid glass): main.rs sets it while the theme and the dock have it.
pub const LABEL: &str = "spotlight";
/// How long the opened field waits, invisible, for the first captured frame: past it, the flat frosted frame (no
/// capture came: none can, a screenshot is being taken, the duplication fails).
const LIVE_WAIT: Duration = Duration::from_millis(400);

/// The rows in Spotlight's order: what the query says whole, the apps, the files, then the rest as the menu lists them.
/// A stable sort: each group keeps the search's own order.
pub(crate) fn order(mut items: Vec<Item>, q: &str) -> Vec<Item> {
    let rank = |i: &Item| match i {
        _ if search::said(i, q) => 0,
        // Windows settings pages keep the search's exact-name ranking, but do not fall below files.
        Item::App { .. } | Item::Answer(Answer::Page { .. }) => 1,
        Item::File { .. } => 2,
        _ => 3,
    };
    items.sort_by_key(rank);
    items
}

/// The row Enter runs before an arrow moved the selection, the Start menu's `default_pick`: the app whose name (or
/// pinyin) the query starts with beats a command it may spell; else the first row (what the query says, else the best app).
fn first_pick(items: &[Item], q: &str) -> Option<usize> {
    if items.is_empty() {
        return None;
    }
    let what = say::subject(q).map_or_else(|| app_search::fold(q.trim()), |(s, _)| app_search::fold(&s));
    // The top row is already the exact name typed (the Windows page or the app): keep the search ranking.
    let exact_top = items.first().is_some_and(|i| match i {
        Item::App { name, .. } => app_search::fold(name) == what,
        Item::Answer(Answer::Page { title, .. }) => app_search::fold(title) == what,
        _ => false,
    });
    if exact_top {
        return Some(0);
    }
    let app = items.iter().position(|i| matches!(i, Item::App { .. }));
    let named = app.is_some_and(|k| matches!(&items[k], Item::App { name, .. } if app_search::starts_with(name, &what)));
    if named { app } else { Some(0) }
}

/// A row that opens something (an app, a file, a page): what opens takes the keyboard, the window that had it before
/// the field does not get it back.
fn opens(item: &Item) -> bool {
    match item {
        Item::App { .. } | Item::Path { .. } | Item::File { .. } | Item::Url(_) | Item::Web(_) => true,
        Item::Answer(Answer::Page { .. }) => true,
        Item::Say(s) => matches!(s.act, Act::Open(_) | Act::OpenTarget(_) | Act::OpenPath(_) | Act::Launch(_) | Act::LucentSettings),
        _ => false,
    }
}

/// The card (CSS px) for `rows` results (`none`: a « no match » line first): the field alone while nothing is typed.
fn card(rows: usize, none: bool, max_rows: usize, work_w: f32) -> (f32, f32) {
    let w = (work_w - 2.0 * MARGIN).clamp(200.0, W);
    if rows == 0 && !none {
        return (w, FIELD_H);
    }
    let list = rows.min(max_rows) as f32 * ROW_H;
    (w, FIELD_H + 1.0 + 2.0 * LIST_PAD + if none { NONE_H } else { 0.0 } + list + HINT_H)
}

/// Rows that fit under the field on this screen (at least three).
fn max_rows(work: RECT, scale: f64) -> usize {
    let s = scale as f32;
    let h = (work.bottom - work.top) as f32;
    let field_bottom = h * MIDDLE + FIELD_H * s / 2.0;
    let room = h - field_bottom - (1.0 + 2.0 * LIST_PAD + HINT_H + MARGIN) * s;
    (room / (ROW_H * s)).floor().clamp(3.0, ROWS as f32) as usize
}

/// Where the card's top-left goes (physical px): centred, its field at `MIDDLE` of the work area's height.
fn place(work: RECT, scale: f64, card: (f32, f32)) -> (i32, i32) {
    let s = scale as f32;
    let (w, h) = ((work.right - work.left) as f32, (work.bottom - work.top) as f32);
    let x = work.left as f32 + (w - card.0 * s) / 2.0;
    let y = (work.top as f32 + h * MIDDLE - FIELD_H * s / 2.0).max(work.top as f32 + MARGIN * s);
    (x.round() as i32, y.round() as i32)
}

pub struct Spotlight {
    pub panel: Panel,
    /// Built hidden from screen capture (the docks' live glass must not see it).
    pub excluded: bool,
    /// The menu's search: what is typed, and the confirmation of a destructive command.
    search: Search,
    caret: Caret,
    /// The selected row, once an arrow moved it (`picked`; before: `first_pick`).
    selected: usize,
    picked: bool,
    open: bool,
    closing: bool,
    /// The window that had the keyboard gets it back when the field is gone (Escape, never a launch).
    restore: bool,
    prev: isize,
    /// 0 hidden .. 1 shown.
    show: f32,
    last: Option<Instant>,
    /// The screen it opened on, and how many of its rows fit there.
    work: RECT,
    max_rows: usize,
    /// When its next frame is due (the list gliding to its selection).
    pub wake: Option<Instant>,
    /// Live glass: from when the field waits, invisible, for the desktop behind it. None once the frame came, or it
    /// gave up (`LIVE_WAIT`).
    wait: Option<Instant>,
    /// Dark ink over a bright backdrop (0 white text .. 1 dark), eased; below 0: not measured yet.
    ink: f32,
}

impl Spotlight {
    /// A hidden field, ready for the next search (a window and its renderer take too long to build on the key press).
    pub fn new(event_loop: &ActiveEventLoop, gpus: &mut Vec<Gpu>, lang: Lang, excluded: bool) -> Result<Spotlight, String> {
        let panel = Panel::new(event_loop, gpus, (0, 0), (W, FIELD_H), RADIUS, lang, "LucentObsidianSpotlight", excluded)?;
        Ok(Spotlight {
            panel,
            excluded,
            search: Search::default(),
            caret: Caret::default(),
            selected: 0,
            picked: false,
            open: false,
            closing: false,
            restore: false,
            prev: 0,
            show: 0.0,
            last: None,
            work: RECT::default(),
            max_rows: ROWS,
            wake: None,
            wait: None,
            ink: -1.0,
        })
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    /// What it reads while open (the launcher's index).
    pub fn needs(&self) -> Vec<Need> {
        if self.open { vec![Need::AppIndex] } else { Vec::new() }
    }

    /// Show the empty field in the middle of `work`, with the keyboard. `acts` carries the learned-ranking note request.
    pub fn open(&mut self, work: RECT, scale: f64, acts: &mut Vec<Act>) {
        self.search = Search::default();
        self.search.opened_acts(acts);
        self.caret = Caret::default();
        self.selected = 0;
        self.picked = false;
        self.work = work;
        self.max_rows = max_rows(work, scale);
        self.panel.scale = scale;
        self.panel.input = Default::default();
        self.panel.card = (0.0, 0.0);
        self.fit(0, false);
        // An input method's candidates open under the typed line, not at the window's corner.
        let [cx, cy, w, _] = self.panel.card_rect();
        let line = [cx + TEXT_X, cy + (FIELD_H - IME_H) / 2.0, w - TEXT_X - 14.0, IME_H];
        self.panel.window.set_ime_cursor_area(LogicalPosition::new(line[0], line[1]), LogicalSize::new(line[2], line[3]));
        // Before the field takes the keyboard: the last external window gets it back on Escape. The sentinel skips
        // Lucent's own windows, so the Win-key path (the key helper focuses the dock) restores the app in front.
        self.prev = lucent_core::win32::last_external_foreground();
        self.open = true;
        self.closing = false;
        self.restore = false;
        self.show = 0.0;
        self.last = None;
        self.wake = None;
        // Live glass: the field waits for the desktop behind it. The frame held from the last time is stale, and out
        // of the capture first: the glass never refracts the field itself.
        self.wait = self.panel.live.as_ref().map(|_| Instant::now());
        // The text takes the ink of the backdrop it opens on at once (then eases as the backdrop changes).
        self.ink = -1.0;
        if self.wait.is_some() {
            self.panel.forget_frame();
            overlay::set_excluded(self.panel.hwnd, true);
        }
        self.panel.show();
        overlay::set_focusable(self.panel.hwnd, true);
    }

    /// Close (a short fade). `restore`: the window that had the keyboard gets it back.
    pub fn close(&mut self, restore: bool) {
        if !self.open {
            return;
        }
        self.closing = true;
        self.restore |= restore;
        self.panel.redraw();
    }

    /// Gone: hidden, and the keyboard back where it was.
    fn hide(&mut self) {
        self.panel.hide();
        self.wait = None;
        self.panel.opacity = 1.0;
        // The input context is the thread's, shared with the docks' windows: their corner is their own again.
        self.panel.window.set_ime_cursor_area(LogicalPosition::new(0.0, 0.0), LogicalSize::new(0.0, 0.0));
        // The field was focusable while open: back to a passive panel, as the switcher and the picker are.
        overlay::set_focusable(self.panel.hwnd, false);
        self.open = false;
        let prev = HWND(self.prev as *mut core::ffi::c_void);
        if self.restore && self.prev != 0 && unsafe { IsWindow(Some(prev)) }.as_bool() {
            let _ = unsafe { SetForegroundWindow(prev) };
        }
    }

    /// The card follows its rows; the field stays where it opened.
    fn fit(&mut self, rows: usize, none: bool) {
        let scale = self.panel.scale;
        let work_w = (self.work.right - self.work.left) as f32 / scale as f32;
        let card = card(rows, none, self.max_rows, work_w);
        if card != self.panel.card {
            self.panel.card = card;
            self.panel.place(place(self.work, scale, card));
        }
    }

    fn set_query(&mut self, q: String, acts: &mut Vec<Act>) {
        self.search.query_acts(q, acts);
        self.selected = 0;
        self.picked = false;
        // The next list starts from its top (no glide from the old offset).
        self.panel.input.scroll.remove(&LIST);
    }

    /// One key. What it asks for goes to `acts`; a row that ran, or Escape, closes the field.
    fn key(&mut self, k: KeyIn, data: &Data, lang: Lang, disabled: &[String], acts: &mut Vec<Act>) {
        let q = self.search.query.clone();
        let mut typed = q.clone();
        if self.caret.key(&mut typed, &k) {
            if typed != self.search.query {
                self.set_query(typed, acts);
            }
            return;
        }
        let items = order(self.search.find(data, lang, disabled, &q), &q);
        let n = items.len();
        match k {
            KeyIn::Down | KeyIn::PageDown | KeyIn::Up | KeyIn::PageUp if n > 0 => {
                // The first arrow moves from the row Enter would have run.
                let from = (if self.picked { self.selected } else { first_pick(&items, &q).unwrap_or(0) }) as isize;
                let page = self.max_rows as isize;
                let to = match k {
                    KeyIn::Down => from + 1,
                    KeyIn::PageDown => from + page,
                    KeyIn::Up => from - 1,
                    _ => from - page,
                };
                self.selected = to.clamp(0, n as isize - 1) as usize;
                self.picked = true;
            }
            KeyIn::Enter => {
                let at = if self.picked { Some(self.selected.min(n.saturating_sub(1))) } else { first_pick(&items, &q) };
                if let Some(item) = at.and_then(|i| items.get(i))
                    && self.search.run_acts(item, data, acts)
                {
                    self.close(!opens(item));
                }
            }
            KeyIn::Escape if !self.search.disarm() => {
                if q.is_empty() {
                    self.close(true);
                } else {
                    self.set_query(String::new(), acts);
                }
            }
            KeyIn::Escape => {}
            _ => {}
        }
    }

    /// The highlighted row: the one the arrows moved to, else the row Enter runs.
    fn selection(&self, items: &[Item]) -> Option<usize> {
        if items.is_empty() {
            return None;
        }
        if self.picked { Some(self.selected.min(items.len() - 1)) } else { first_pick(items, &self.search.query) }
    }

    /// Input for the field's window. True: the keyboard went to another window, close.
    pub fn window_event(&mut self, event: &WindowEvent, key: Option<KeyIn>) -> bool {
        if let WindowEvent::Focused(false) = event {
            return true;
        }
        if self.panel.window_event(event, key) {
            self.panel.redraw();
        }
        false
    }

    /// One frame: the keys since the last one, then the field and its rows sized for them.
    pub fn draw(&mut self, style: &Style, data: &Data, disabled: &[String]) -> Frame {
        // Hidden: nothing to draw (a stray redraw request must not start the show motion).
        if !self.open {
            return Frame::default();
        }
        let now = Instant::now();
        // Live glass: invisible until the desktop behind the field is captured, so the flat frame never shows first.
        // Over once the frame came, once the field is closing already, or after `LIVE_WAIT` without one.
        if self.wait.is_some_and(|since| self.closing || self.panel.is_live() || since.elapsed() >= LIVE_WAIT) {
            self.wait = None;
            self.last = None;
        }
        if let Some(since) = self.wait {
            // Nothing on screen yet (the window has to be up for its capture to start): drawn again when a frame came
            // (`Panel::on_frame`), or at the end of the wait. The keys typed meanwhile wait for the first frame.
            self.panel.opacity = 0.0;
            let mut frame = self.panel.draw(style, data, |_, _| {});
            frame.wake = Some(LIVE_WAIT.saturating_sub(since.elapsed()).as_secs_f32());
            return frame;
        }
        self.panel.opacity = 1.0;
        let dt = self.last.map_or(1.0 / 60.0, |t| (now - t).as_secs_f32()).min(0.05);
        self.last = Some(now);
        // Over a bright backdrop the text turns to dark ink, as the dock's does (`ink_target`), and eased.
        let ink_goal = if self.panel.is_live() { crate::ink_target(self.panel.rel_lum, self.ink) } else { 0.0 };
        self.ink = if self.ink < 0.0 { ink_goal } else { self.ink + (ink_goal - self.ink) * (1.0 - (-dt / crate::LUM_TAU).exp()) };
        let inked = crate::ui::theme::adapt_glass_ink(style.theme, self.ink);
        let style = Style { settings: style.settings, theme: &inked, size: style.size, lang: style.lang };
        let target = if self.closing { 0.0 } else { 1.0 };
        let full = if self.closing { HIDE_S } else { SHOW_S };
        self.show = if crate::motion::reduced() { target } else if target > self.show { (self.show + dt / full).min(1.0) } else { (self.show - dt / full).max(0.0) };
        let eased = 1.0 - (1.0 - self.show).powi(3);
        self.panel.zoom = 0.94 + 0.06 * eased;
        self.panel.alpha = eased;
        if self.closing && self.show <= 0.0 {
            self.hide();
            return Frame::default();
        }
        // Keys first: the card is sized for what they asked. None while leaving.
        let mut acts = Vec::new();
        if self.closing {
            self.panel.input.keys.clear();
        }
        for k in std::mem::take(&mut self.panel.input.keys) {
            self.key(k, data, style.lang, disabled, &mut acts);
        }
        let q = self.search.query.clone();
        let items = order(self.search.find(data, style.lang, disabled, &q), &q);
        // « No matching apps » only once the results for this query are in, and when nothing but the web search is left.
        let typed = !q.trim().is_empty();
        let none = typed
            && text(data.get("search"), "query") == q
            && (if search::looks_like_path(&q) { items.is_empty() } else { items.iter().all(|i| matches!(i, Item::Web(_) | Item::Url(_) | Item::Action(_) | Item::Answer(_) | Item::Say(_) | Item::Widget(_))) });
        self.fit(if typed { items.len() } else { 0 }, none);
        let sel = self.selection(&items);
        let (n, max_rows, closing, show) = (items.len(), self.max_rows, self.closing, self.show);
        let placeholder = i18n::ui(style.lang, "search.placeholder");
        let mut clicked = None;
        let mut cleared = false;
        let Self { panel, search, caret, .. } = self;
        let mut frame = panel.draw(&style, data, |ui, r| {
            ui.enabled = !closing && show > 0.5;
            ui.acts.extend(acts);
            let t = ui.t().clone();
            let cy = r[1] + FIELD_H / 2.0;
            ui.glyph(glyph::SEARCH, 19.0, ui.at(r, 22.0, 20.0) + 10.0, cy, t.muted);
            // Room for the « × » that clears the field once something is typed.
            let fw = r[2] - TEXT_X - 14.0 - if search.query.is_empty() { 0.0 } else { 38.0 };
            ui.edit_line([ui.at(r, TEXT_X, fw), r[1], fw, FIELD_H], &search.query, placeholder, Some(caret), TEXT_SIZE);
            if !search.query.is_empty() && ui.icon_button([ui.at(r, r[2] - 14.0 - 24.0, 24.0), cy - 12.0, 24.0, 24.0], glyph::CLOSE, 10.0, t.muted, Some(t.track)) {
                cleared = true;
            }
            // A path waits for its results: the field alone until they are in (the card's own rule), no hint inside it.
            if !typed || (items.is_empty() && !none) {
                return;
            }
            ui.hairline(r[0] + 1.0, r[1] + FIELD_H, r[2] - 2.0);
            let mut top = r[1] + FIELD_H + 1.0 + LIST_PAD;
            let inner_w = r[2] - 2.0 * SIDE;
            if none {
                let message = ui.cx.t(if search::looks_like_path(&q) { "search.noPath" } else { "search.noResults" });
                ui.label(message, 13.0, 400, ui.at(r, SIDE, inner_w), inner_w, top + NONE_H / 2.0, Align::Start, t.muted);
                top += NONE_H;
            }
            let list_h = n.min(max_rows) as f32 * ROW_H;
            let list = [r[0] + 6.0, top, r[2] - 12.0, list_h];
            // The selection stays in view: the wheel's target follows it before the list glides there.
            let id = ui.id(LIST);
            if let (Some(row), Some(target)) = (sel, ui.input.scroll.get_mut(&id)) {
                let y = row as f32 * ROW_H;
                let max = (n as f32 * ROW_H - list_h).max(0.0);
                *target = if y < *target { y } else if y + ROW_H > *target + list_h { y + ROW_H - list_h } else { *target };
                *target = target.clamp(0.0, max);
            }
            ui.scroll(LIST, list, n as f32 * ROW_H, |ui, off| {
                for (i, item) in items.iter().enumerate() {
                    let y = top + i as f32 * ROW_H - off;
                    if y + ROW_H < top || y > top + list_h {
                        continue;
                    }
                    if search.spotlight_row(ui, item, [list[0], y, list[2], ROW_H - 4.0], Some(i) == sel) {
                        clicked = Some(i);
                    }
                }
            });
            ui.label(ui.cx.t("search.hint"), 11.5, 400, r[0], r[2], r[1] + r[3] - HINT_H / 2.0, Align::Center, t.faint);
        });
        if cleared {
            self.set_query(String::new(), &mut frame.acts);
            frame.moving = true;
        }
        if let Some(i) = clicked {
            self.selected = i;
            self.picked = true;
            let item = items.get(i).cloned();
            if let Some(item) = item
                && self.search.run_acts(&item, data, &mut frame.acts)
            {
                self.close(!opens(&item));
            }
        }
        // Still coming in, going, or the ink is following the backdrop: draw again.
        if self.closing || self.show < 1.0 || (ink_goal - self.ink).abs() > 0.002 {
            frame.moving = true;
        }
        frame
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::widgets::answer::Tweak;
    use crate::widgets::say::Say;

    fn app(name: &str) -> Item {
        Item::App { name: name.into(), path: name.into(), folder: None }
    }

    #[test]
    fn the_field_grows_under_its_rows_and_stops_at_the_rows_in_view() {
        // Nothing typed: the field alone.
        assert_eq!(card(0, false, ROWS, 1920.0), (W, FIELD_H));
        // Three rows: a hairline, the list, the key hint.
        assert_eq!(card(3, false, ROWS, 1920.0), (W, FIELD_H + 1.0 + 2.0 * LIST_PAD + 3.0 * ROW_H + HINT_H));
        // Past the rows in view the list scrolls: no « no match » line under a list that is cut.
        let full = FIELD_H + 1.0 + 2.0 * LIST_PAD + ROWS as f32 * ROW_H + HINT_H;
        assert_eq!(card(20, false, ROWS, 1920.0).1, full);
        assert_eq!(card(usize::MAX, true, ROWS, 1920.0).1, full + NONE_H);
        assert_eq!(card(1, true, ROWS, 1920.0).1, FIELD_H + 1.0 + 2.0 * LIST_PAD + NONE_H + ROW_H + HINT_H);
        // A narrow screen keeps a margin to its edges; a wide one does not stretch past W.
        assert_eq!(card(4, false, ROWS, 1920.0).0, W);
        assert_eq!(card(4, false, ROWS, 600.0).0, 600.0 - 2.0 * MARGIN);
    }

    #[test]
    fn the_field_sits_above_the_middle_and_the_tallest_list_fits_below() {
        let work = RECT { left: 0, top: 0, right: 2560, bottom: 1400 };
        let (x, y) = place(work, 1.0, (W, FIELD_H));
        assert_eq!(x, 960, "centred");
        assert_eq!(y, (1400.0 * MIDDLE - FIELD_H / 2.0).round() as i32);
        let rows = max_rows(work, 1.0);
        assert_eq!(rows, ROWS, "a tall screen shows them all");
        let bottom = y as f32 + card(usize::MAX, true, rows, 2560.0).1;
        assert!(bottom <= 1400.0 - MARGIN + 0.5, "the card ends at {bottom}");
        // 150 %: the same in physical px.
        let (x, _) = place(work, 1.5, (W, FIELD_H));
        assert_eq!(x, ((2560.0 - W * 1.5) / 2.0).round() as i32);
        // A short screen shows fewer rows, never less than three, and the field never touches its top.
        let small = RECT { left: -1366, top: 40, right: 0, bottom: 600 };
        let rows = max_rows(small, 1.0);
        assert!((3..ROWS).contains(&rows), "{rows} rows on a 560 px screen");
        let (x, y) = place(small, 1.0, (W, FIELD_H));
        assert_eq!(x, -1366 + (1366.0 - W) as i32 / 2);
        assert_eq!(y, 40 + (560.0 * MIDDLE - FIELD_H / 2.0).round() as i32);
        let tiny = RECT { left: 0, top: 0, right: 800, bottom: 120 };
        assert_eq!(max_rows(tiny, 1.0), 3);
        assert_eq!(place(tiny, 1.0, (W, FIELD_H)).1, MARGIN as i32);
    }

    #[test]
    fn what_the_query_says_comes_first_then_the_apps_and_the_files() {
        let q = "restart";
        let items = vec![
            Item::Web(q.into()),
            app("Restart Manager Wizard"),
            Item::File { name: "restart.txt".into(), path: r"C:\restart.txt".into(), is_dir: false },
            Item::Action(2),
            Item::Answer(Answer::Value { title: "4".into(), sub: String::new(), copy: "4".into() }),
            Item::Widget("notes"),
        ];
        let got = order(items, q);
        let names: Vec<String> = got.iter().map(|i| match i {
            Item::App { name, .. } => name.clone(),
            Item::File { name, .. } => name.clone(),
            Item::Action(_) => "action".into(),
            Item::Answer(_) => "answer".into(),
            Item::Widget(_) => "widget".into(),
            _ => "web".into(),
        }).collect();
        // The Restart command and the computed answer are said whole: first, in the search's own order.
        assert_eq!(names, ["action", "answer", "Restart Manager Wizard", "restart.txt", "web", "widget"]);
        // A word that only begins a command is not said: the app it matches leads.
        let got = order(vec![Item::Action(2), app("Restarto"), Item::Web("res".into())], "res");
        assert!(matches!(got[0], Item::App { .. }) && matches!(got[1], Item::Action(2)));
    }

    #[test]
    fn enter_runs_what_the_start_menu_would_run() {
        assert_eq!(first_pick(&[], "x"), None);
        // « obsidian » is a theme too: the app named as typed wins.
        let items = order(vec![app("Obsidian"), Item::Answer(Answer::Tweak { title: "Thème Obsidian".into(), sub: String::new(), tweak: Tweak::Theme("obsidian") })], "obsidian");
        assert!(matches!(items[0], Item::Answer(_)), "said whole: first in the list");
        assert_eq!(first_pick(&items, "obsidian"), Some(1), "but Enter launches the app");
        // A setting in words beats an app that only starts like it.
        let items = order(vec![app("Themes"), Item::Answer(Answer::Tweak { title: "Thème Cobalt".into(), sub: String::new(), tweak: Tweak::Theme("cobalt") })], "theme cobalt");
        assert_eq!(first_pick(&items, "theme cobalt"), Some(0));
        // Nothing said: the best app, else the first row.
        let items = order(vec![Item::Web("spotify".into()), app("Spotify")], "spotify");
        assert_eq!(first_pick(&items, "spotify"), Some(0));
        assert_eq!(first_pick(&[Item::Web("zzz".into())], "zzz"), Some(0));
        // « ouvre moi spotify stp »: what the sentence is about names the app.
        let items = order(vec![Item::Say(Say { title: "Ouvrir Spotify".into(), act: Act::OpenTarget("spotify".into()), confirm: false }), app("Spotify")], "ouvre moi spotify stp");
        assert_eq!(first_pick(&items, "ouvre moi spotify stp"), Some(1));
        // An exact Windows settings page stays ahead of files and is what Enter runs (the Search widget ranks it 3500).
        let page = Item::Answer(Answer::Page { title: "Bluetooth".into(), uri: "ms-settings:bluetooth" });
        let items = order(vec![page, app("Bluetooth File Transfer"), Item::File { name: "bluetooth.txt".into(), path: "bluetooth.txt".into(), is_dir: false }], "bluetooth");
        assert!(matches!(items[0], Item::Answer(Answer::Page { .. })), "the page ranks with the apps, above the file");
        assert_eq!(first_pick(&items, "bluetooth"), Some(0), "an exact page is not pushed down to an app prefix");
        // A page that only starts like the query does not beat the app named as typed.
        let page = Item::Answer(Answer::Page { title: "Bluetooth settings".into(), uri: "ms-settings:bluetooth" });
        let items = order(vec![page, app("Bluetooth File Transfer")], "bluetooth file");
        assert_eq!(first_pick(&items, "bluetooth file"), Some(1));
    }

    #[test]
    fn a_launch_leaves_the_keyboard_to_what_it_opens() {
        assert!(opens(&app("Chrome")) && opens(&Item::Web("x".into())) && opens(&Item::File { name: "a.txt".into(), path: "a".into(), is_dir: false }));
        assert!(opens(&Item::Answer(Answer::Page { title: "Bluetooth".into(), uri: "ms-settings:bluetooth" })));
        assert!(opens(&Item::Say(Say { title: "Lucent settings".into(), act: Act::LucentSettings, confirm: false })));
        // A setting changed in words keeps the user where they were: the keyboard goes back.
        assert!(!opens(&Item::Say(Say { title: "Mute".into(), act: Act::Mute(true), confirm: false })));
        assert!(!opens(&Item::Answer(Answer::Value { title: "4".into(), sub: String::new(), copy: "4".into() })));
        assert!(!opens(&Item::Widget("notes")));
    }
}
