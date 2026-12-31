//! Opt-in Start menu v2 (`LUCENT_START_V2=1`). Kept in a sibling module so the default menu in `start.rs`
//! stays byte-for-byte in behaviour. All colours derive from the current theme and accent; no prototype
//! hex values are copied.
//!
//! Layout: the original Start menu's frame (`start.rs::frame`) shared by every v2 view. Search, header tabs/back,
//! body, quick row (home only) and footer are derived from the same metrics so the draw rects, hit rects, scroll
//! viewports and footer never disagree.

use std::sync::atomic::Ordering;
use std::time::Instant;

use lucent_render::{Quad, Rgba};

use lucent_core::i18n::{self, Dock, Text, tr};
use lucent_core::storage::settings::custom_start_tile;

use crate::widgets::ui::{KeyIn, RED, Ui, glyph, inside};
use crate::widgets::data::text;
use super::{Act, Adding, App, Caret, Cx, StartMenu, CELL_H, COLS, CMD_H, FOLD_S, PIN_COLORS, SHIFT_DELAY, SHOW_ALL, has_location, is_pinned, key, pin_color, regroup, tile_glyph, tile_picture_key, unpin_from};
use crate::dock::Button;
use crate::ui::paint::Align;
use crate::ui::theme::{self, Theme, with_alpha};
use crate::widgets::{folder, search, system};

fn s(lang: lucent_core::i18n::Lang, fr: &'static str, en: &'static str) -> &'static str {
    folder::s(lang, fr, en)
}

/// Read once when the widget is created. Test builds ignore it, so a shell that still has the variable set cannot
/// turn the default menu's tests into v2 runs; v2 tests set `StartMenu.v2` directly.
pub(super) fn enabled() -> bool {
    !cfg!(test) && std::env::var("LUCENT_START_V2").is_ok_and(|v| v == "1")
}

/// V13's single-row quick bar and the gap above the footer; all other frame metrics come from `start.rs::frame`.
const V2_QUICK_H: f32 = 44.0;
const V2_QUICK_GAP: f32 = 8.0;
/// Quick row: a closed custom shortcut, the space between items, and the most the three may grow by together.
const Q_ROUND: f32 = 44.0;
const Q_GAP: f32 = 6.0;
const Q_BUDGET: f32 = 150.0;
/// Hover delays before a shortcut opens and closes.
const Q_OPEN: std::time::Duration = std::time::Duration::from_millis(58);
const Q_CLOSE: std::time::Duration = std::time::Duration::from_millis(94);
const V2_ROWS: usize = super::ROWS;
/// V13 popover metrics: 220 logical px wide, 6 px padding, 30 px per row.
const V2_POP_W: f32 = 220.0;
const V2_POP_PAD: f32 = 6.0;
const V2_MI_H: f32 = 30.0;

/// One derived layout for every v2 view, in content coordinates (`r[1]` is the top of the content rect).
#[derive(Clone, Copy)]
pub(super) struct Layout {
    pub content_h: f32,
    pub body_y: f32,
    pub body_h: f32,
    pub quick_y: f32,
    pub footer_y: f32,
    pub grid_h: f32,
}

/// The three footer zones and the two operation button rects, in content coordinates.
#[derive(Clone, Copy)]
pub(super) struct FooterZones {
    pub acc: [f32; 4],
    pub status: [f32; 4],
    pub power: [f32; 4],
    pub gear: [f32; 4],
}

/// Straight-alpha compositing over an opaque background.
fn over(fg: Rgba, bg: Rgba) -> Rgba {
    let a = fg[3].clamp(0.0, 1.0);
    let mut c = [0.0; 4];
    for i in 0..3 {
        c[i] = fg[i] * a + bg[i] * (1.0 - a);
    }
    c[3] = 1.0;
    c
}

/// Local v2 palette: every colour comes from `Theme` (current theme + accent + glass tones).
#[derive(Clone, Copy)]
pub(super) struct Palette {
    pub panel: Rgba,
    pub hover: Rgba,
    pub track: Rgba,
    pub border: Rgba,
    pub text: Rgba,
    pub muted: Rgba,
    pub accent: Rgba,
    pub accent_soft: Rgba,
}

pub(super) fn palette(t: &Theme) -> Palette {
    let base = over(t.menu, if theme::is_dark(t) { [0.0, 0.0, 0.0, 1.0] } else { [1.0, 1.0, 1.0, 1.0] });
    let panel = over(t.card, base);
    Palette {
        panel,
        hover: over(t.card_hover, base),
        track: over(t.track, base),
        border: over(t.border, base),
        text: t.text,
        muted: t.muted,
        accent: t.accent,
        accent_soft: theme::mix_oklch(over(t.track, base), t.accent, 0.22),
    }
}

/// The shared `⋯` hit rect, strictly inside its cell so entering the button never leaves the card's hover area.
pub(super) fn dots_rect(ui: &Ui, b: [f32; 4]) -> [f32; 4] {
    [ui.at(b, b[2] - 24.0, 20.0), b[1] + 4.0, 20.0, 20.0]
}

/// Target of the v2 shared `⋯` / right-click menu. `anchor` is the cell that opened it.
#[derive(Clone)]
pub(super) enum MenuTarget {
    App(App),
    /// The group's stable `id` from `Group::id`, never a transient grid index.
    Folder(u64),
}

#[derive(Clone, Copy, PartialEq)]
enum MenuAction {
    Start,
    Dock,
    Admin,
    Location,
    Pair,
    /// Keep the app out of the launcher and search (3.0.32); unpinned apps only, as in the default menu.
    Hide,
    Uninstall,
    Rename,
    Ungroup,
}

/// State of the v2 shared app/folder popover (display only; no stored format changes).
#[derive(Clone)]
pub(super) struct Menu {
    target: MenuTarget,
    pub(super) anchor: [f32; 4],
    /// Where the pointer was when the menu was asked for: it opens there (V13).
    at: Option<[f32; 2]>,
    /// An app waiting for a second app click to make a folder with.
    pub(super) pair: Option<App>,
    uninstall_armed: bool,
    /// The opening click's release must not immediately close the popover.
    just_opened: bool,
}

impl Menu {
    pub(super) fn app(app: App, anchor: [f32; 4]) -> Self {
        Self { target: MenuTarget::App(app), anchor, at: None, pair: None, uninstall_armed: false, just_opened: true }
    }

    pub(super) fn folder(id: u64, anchor: [f32; 4]) -> Self {
        Self { target: MenuTarget::Folder(id), anchor, at: None, pair: None, uninstall_armed: false, just_opened: true }
    }

    pub(super) fn at(mut self, p: (f32, f32)) -> Self {
        self.at = Some([p.0, p.1]);
        self
    }

    /// The actual visible menu rows: height is derived only from these, never padded with empty slots.
    fn actions(&self, cx: &Cx, query_empty: bool) -> Vec<(MenuAction, char, String, bool)> {
        match &self.target {
            MenuTarget::Folder(_) => vec![
                (MenuAction::Rename, '\u{E70F}', s(cx.lang, "Renommer", "Rename").to_string(), false),
                (MenuAction::Ungroup, glyph::DESKTOPS, s(cx.lang, "Dissocier", "Ungroup").to_string(), false),
            ],
            MenuTarget::App(app) => {
                if self.pair.is_some() {
                    return vec![(MenuAction::Pair, glyph::ADD, String::new(), false)];
                }
                let pinned = is_pinned(cx, &app.target);
                let games = app.target == crate::widgets::act::GAMES_APP;
                // Explicitly distinguish Start pins from Lucent dock pins (no duplicate "Pin to Lucent").
                let mut rows = vec![(
                    MenuAction::Start,
                    if pinned { glyph::UNPIN } else { glyph::PIN },
                    s(cx.lang, if pinned { "Désépingler du démarrage" } else { "Épingler au démarrage" },
                      if pinned { "Unpin from Start" } else { "Pin to Start" }).to_string(),
                    false,
                )];
                if !games {
                    rows.push((MenuAction::Dock, glyph::PIN, i18n::dock(cx.lang, Dock::Pin).to_string(), false));
                    if search::can_elevate(&app.target) {
                        rows.push((MenuAction::Admin, glyph::CPU, i18n::ui(cx.lang, "apps.runAsAdmin").to_string(), false));
                    }
                }
                if has_location(&app.target) {
                    rows.push((MenuAction::Location, glyph::OPEN, i18n::ui(cx.lang, "apps.openLocation").to_string(), false));
                }
                if pinned && query_empty {
                    rows.push((MenuAction::Pair, glyph::ADD, s(cx.lang, "Créer un dossier avec…", "Make folder with…").to_string(), false));
                }
                if !games && !pinned {
                    rows.push((MenuAction::Hide, glyph::EYE_OFF, i18n::ui(cx.lang, "apps.hide").to_string(), false));
                }
                if !games {
                    let label = if self.uninstall_armed {
                        i18n::ui_fill(cx.lang, "apps.uninstallConfirm", &[("name", &app.name)])
                    } else {
                        i18n::ui(cx.lang, "apps.uninstall").to_string()
                    };
                    rows.push((MenuAction::Uninstall, glyph::DELETE, label, true));
                }
                rows
            }
        }
    }

    fn height(&self, cx: &Cx, query_empty: bool) -> f32 {
        let rows = self.actions(cx, query_empty).len();
        let swatches = matches!(self.target, MenuTarget::App(_)) && self.pair.is_none() && query_empty && match &self.target {
            MenuTarget::App(app) => is_pinned(cx, &app.target),
            _ => false,
        };
        V2_POP_PAD * 2.0 + (rows + swatches as usize) as f32 * V2_MI_H
    }
}

/// A popover of `size` opening at `at` inside `area`: toward the reading end and downward, flipped up when it
/// would pass the bottom, always kept inside.
fn place_pop(at: [f32; 2], size: [f32; 2], area: [f32; 4], rtl: bool) -> [f32; 4] {
    let [w, h] = size;
    let x = if rtl { at[0] - w } else { at[0] };
    let y = if at[1] + h <= area[1] + area[3] - 4.0 { at[1] } else { at[1] - h };
    let x = x.min(area[0] + area[2] - w - 4.0).max(area[0] + 4.0);
    let y = y.min(area[1] + area[3] - h - 4.0).max(area[1] + 4.0);
    [x, y, w, h]
}

/// v2's ✕: always on a disc, so it is easy to see; the disc lights up and the mark grows on hover, and it sinks
/// when pressed.
pub(super) fn close_button(ui: &mut Ui, r: [f32; 4]) -> bool {
    let p = palette(&ui.cx.theme);
    let hover = ui.hovered(r);
    let d = r[2].min(r[3]) - if ui.held(r) { 3.0 } else { 0.0 };
    let (cx, cy) = (r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);
    let fill = if hover { theme::mix_oklch(p.track, p.text, 0.22) } else { p.track };
    ui.quad(Quad::new(cx - d / 2.0, cy - d / 2.0, d, d, fill).radius(d / 2.0).border(1.0, if hover { p.muted } else { p.border }));
    ui.glyph(glyph::CLOSE, d * if hover { 0.52 } else { 0.46 }, cx, cy, p.text);
    ui.clicked(r)
}

#[derive(Default)]
pub(super) struct QuickAnim {
    /// The open custom shortcut (its place among the three).
    target: Option<usize>,
    /// A change waiting for its delay.
    pending: Option<(Option<usize>, Instant)>,
    /// The shortcut with the keyboard focus, as last drawn.
    focus: Option<usize>,
    /// Opening progress and speed of each shortcut.
    p: [(f32, f32); 3],
    at: Option<Instant>,
    /// The travelling drop: head x, head speed, tail x, tail speed; `None` at rest.
    flow: Option<[f32; 4]>,
    /// How sticky the liquid is just now, 0..1: rises at once, lets go slowly.
    glue: f32,
}

/// One step of an under-damped spring, in small fixed substeps so 60 Hz and 120 Hz agree.
fn spring(mut x: f32, mut v: f32, to: f32, stiffness: f32, damping: f32, dt: f32) -> (f32, f32) {
    let n = (dt / 0.004).ceil().clamp(0.0, 16.0) as usize;
    for _ in 0..n {
        let h = dt / n as f32;
        v += ((to - x) * stiffness - v * damping) * h;
        x += v * h;
    }
    (x, v)
}

/// A shortcut's opening: springy going out, slower coming back so the two masses overlap on a switch.
fn open_step(p: f32, v: f32, to: f32, dt: f32) -> (f32, f32) {
    let (k, c) = if to > 0.5 { (230.0, 20.0) } else { (42.0, 11.5) };
    spring(p, v, to, k, c, dt)
}

/// The drop flowing to `to`: a quick head, a lagging tail. `None` once both have arrived.
fn flow_step([hx, hv, tx, tv]: [f32; 4], to: f32, dt: f32) -> Option<[f32; 4]> {
    let (hx, hv) = spring(hx, hv, to, 150.0, 19.0, dt);
    let (tx, tv) = spring(tx, tv, to, 22.0, 8.5, dt);
    ((hx - to).abs() + (tx - to).abs() > 4.0 || tv.abs() > 12.0).then_some([hx, hv, tx, tv])
}

/// The pointer (or focus) is on `over`: it becomes the open one once it has stayed for the delay. True while waiting.
fn quick_hover(q: &mut QuickAnim, over: Option<usize>, now: Instant) -> bool {
    if over == q.target {
        q.pending = None;
        return false;
    }
    let since = match q.pending {
        Some((p, at)) if p == over => at,
        _ => now,
    };
    if now.duration_since(since) >= if over.is_some() { Q_OPEN } else { Q_CLOSE } {
        q.target = over;
        q.pending = None;
        return false;
    }
    q.pending = Some((over, since));
    true
}

/// The widths of one radio and of the three shortcuts, in a row `row` wide. `want` is what each shortcut would grow
/// by; together they never pass the budget, nor squeeze a radio under `radio_min`.
fn quick_widths(row: f32, radio_min: f32, want: [f32; 3]) -> (f32, [f32; 3]) {
    let fixed = 4.0 * Q_GAP + 3.0 * Q_ROUND;
    let budget = Q_BUDGET.min(row - fixed - 2.0 * radio_min).max(0.0);
    let total: f32 = want.iter().sum();
    let k = if total > budget { budget / total } else { 1.0 };
    let slots = want.map(|w| Q_ROUND + w * k);
    let radio = (row - 4.0 * Q_GAP - slots.iter().sum::<f32>()) / 2.0;
    (radio, slots)
}

/// An opaque palette tone as a clear tint, so the live glass under the menu shows through it.
fn tint(t: &Theme, fill: Rgba) -> Rgba {
    let p = palette(t);
    let dark = theme::is_dark(t);
    let white = |d: f32, l: f32| [1.0, 1.0, 1.0, if dark { d } else { l }];
    if fill == p.panel {
        white(0.075, 0.42)
    } else if fill == p.hover {
        white(0.15, 0.62)
    } else if fill == p.track {
        white(0.10, 0.34)
    } else if fill[3] >= 0.999 {
        [fill[0], fill[1], fill[2], 0.62]
    } else {
        fill
    }
}

/// The gradient rim of a pane of glass: bright along the top, faint at the sides, a return of light below.
fn rim(q: Quad, fill: [Rgba; 3], strength: f32) -> Quad {
    let w = |a: f32| [1.0, 1.0, 1.0, a * strength];
    let mut q = q.ramp(0.0, [0.0, 0.45, 1.0], fill).border(1.0, w(0.1));
    q.edge = [w(0.36), w(0.07), w(0.18)];
    q
}

/// A raised surface: a soft shadow, the fill and border, and a light along the top edge. Pressed, it sits flat and
/// darker. All tones come from the theme.
fn surface(ui: &mut Ui, b: [f32; 4], radius: f32, fill: Rgba, border: Rgba, lift: f32) {
    let dark = theme::is_dark(&ui.cx.theme);
    let pressed = ui.held(b);
    if !pressed && lift > 0.0 {
        let a = if dark { 0.18 } else { 0.09 };
        ui.quad(Quad::new(b[0], b[1] + lift, b[2], b[3], [0.0, 0.0, 0.0, a]).radius(radius).soft(lift * 3.0));
    }
    let fill = if pressed { theme::mix_oklch(fill, [0.0, 0.0, 0.0, 1.0], if dark { 0.18 } else { 0.07 }) } else { fill };
    let c = tint(&ui.cx.theme, fill);
    let a = |k: f32| [c[0], c[1], c[2], (c[3] * k).min(1.0)];
    let pane = rim(Quad::new(b[0], b[1], b[2], b[3], c).radius(radius), [a(1.5), a(0.85), a(0.65)], if pressed { 0.4 } else { 1.0 });
    ui.quad(pane);
    // A coloured border (focus, a switched-on tile) still shows over the rim.
    if border != palette(&ui.cx.theme).border {
        ui.quad(Quad::new(b[0], b[1], b[2], b[3], [0.0; 4]).radius(radius).border(1.0, border));
    }
    if !pressed {
        top_light(ui, b, radius);
    }
}

/// The menu's own pane, under everything: a sheen from the top, a lit rim, frost grain, and a soft light that
/// follows the pointer (it redraws only when the pointer moves).
fn card_glass(ui: &mut Ui, r: [f32; 4], h: f32) {
    let b = [r[0] - 12.0, r[1] - 12.0, r[2] + 24.0, h + 24.0];
    let dark = theme::is_dark(&ui.cx.theme);
    let w = |d: f32, l: f32| [1.0, 1.0, 1.0, if dark { d } else { l }];
    let sheen = Quad::new(b[0], b[1], b[2], b[3], w(0.0, 0.0)).radius(24.0);
    ui.quad(rim(sheen, [w(0.11, 0.3), w(0.012, 0.06), w(0.045, 0.14)], 1.0));
    ui.quad(Quad::new(b[0], b[1], b[2], b[3], w(0.07, 0.16)).radius(24.0).grain());
    let (cx, cy) = ui.input.cursor;
    if inside(b, (cx, cy)) {
        let at = [(cx - b[0]) / b[2], (cy - b[1]) / b[3]];
        ui.quad(Quad::new(b[0], b[1], b[2], b[3], w(0.09, 0.3)).radius(24.0).radial_sheen(at, 0.42));
    }
}

/// The one-pixel light along a surface's top edge.
fn top_light(ui: &mut Ui, b: [f32; 4], radius: f32) {
    let a = if theme::is_dark(&ui.cx.theme) { 0.08 } else { 0.6 };
    let inset = radius.min(b[2] / 2.0) * 0.7;
    ui.quad(Quad::new(b[0] + inset, b[1] + 1.0, b[2] - 2.0 * inset, 1.0, [1.0, 1.0, 1.0, a]));
}

/// A switch tile's flag name and whether it is on.
fn tile_state(cx: &Cx, id: &str) -> (&'static str, bool) {
    let st = &cx.settings;
    match id {
        "clear" => ("clear", st.clear_mode),
        "ambiance" => ("ambiance", st.music_ambiance),
        "bulge" => ("bulge", st.glass_bulge),
        "capture" => ("capture", st.capture_visible),
        "autohide" => ("autohide", st.auto_hide_dock),
        "eco" => ("eco", st.eco_mode),
        _ => ("dnd", st.do_not_disturb),
    }
}

/// A page or popover that just changed: how far in it is (0..1, eased), `None` once settled.
fn entering(since: Option<Instant>, now: Instant, ms: f32) -> Option<f32> {
    let t = now.duration_since(since?).as_secs_f32() * 1000.0 / ms;
    (t < 1.0 && !crate::motion::reduced()).then(|| 1.0 - (1.0 - t.max(0.0)).powi(3))
}

/// The round frame behind a footer button.
fn ring(ui: &mut Ui, r: [f32; 4], p: &Palette) {
    let fill = if ui.hovered(r) { theme::mix_oklch(p.track, p.text, 0.16) } else { p.track };
    let d = 32.0_f32.min(r[2]);
    surface(ui, [r[0] + (r[2] - d) / 2.0, r[1] + (r[3] - d) / 2.0, d, d], d / 2.0, fill, p.border, 2.0);
}

/// A profile's name as v2 shows it: the automatic « Profile N » reads « Scene N ». The stored name is untouched.
fn scene_name(name: &str, lang: lucent_core::i18n::Lang) -> String {
    let auto = i18n::bi(lang, "Profil", "Profile");
    for base in [auto, "Profile", "Profil"] {
        if let Some(n) = name.strip_prefix(base).and_then(|rest| rest.strip_prefix(' ')) {
            if !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()) {
                return format!("{} {n}", folder::s(lang, "Scène", "Scene"));
            }
        }
    }
    name.to_string()
}

/// State of the v2 Scenes page (the existing profiles, renamed in v2 only).
#[derive(Default)]
pub(super) struct Scenes {
    pub open: bool,
    pub new_open: bool,
    pub new_name: String,
    pub new_caret: Caret,
    /// `(previous active, requested name)` while waiting for `ProfileOp::New` to update `active`.
    pub pending: Option<(String, String)>,
    pub bar: Option<String>,
    pub del_armed: bool,
    pub rename: Option<(String, String)>,
    pub rename_caret: Caret,
}

impl StartMenu {
    /// The one frame geometry every v2 view uses, derived from the original home formula in `start.rs::frame`.
    /// The outer frame is independent of the current view, query and pin count; extra content scrolls in `body_h`.
    fn v2_layout(&self) -> Layout {
        let f = super::frame();
        let content_h = f.content_h();
        let footer_y = content_h - f.band_h;
        let quick_y = footer_y - V2_QUICK_H - V2_QUICK_GAP;
        let body_y = f.search_h + f.search_gap + f.head_h + f.head_gap;
        let body_h = quick_y - body_y - V2_QUICK_GAP;
        Layout { content_h, body_y, body_h, quick_y, footer_y, grid_h: f.grid_h }
    }

    /// One navigation step back, shared by the back arrow and Esc (the arrow calls this directly, never via an
    /// injected key event). Every branch makes a real state change, including Modes subpages.
    fn v2_back(&mut self, ui: &mut Ui) {
        if self.v2_scenes.new_open {
            self.v2_scenes.new_open = false;
            self.v2_scenes.new_name.clear();
            self.v2_scenes.new_caret = Caret::default();
        } else if self.v2_scenes.rename.is_some() {
            self.v2_scenes.rename = None;
        } else if self.v2_scenes.bar.is_some() {
            self.v2_scenes.bar = None;
            self.v2_scenes.del_armed = false;
        } else if self.v2_scenes.open {
            self.v2_scenes.open = false;
            self.v2_scenes.pending = None;
        } else if self.v2_gear {
            self.v2_gear = false;
        } else if self.v2_menu.as_ref().is_some_and(|m| m.pair.is_some()) {
            if let Some(menu) = self.v2_menu.as_mut() { menu.pair = None; }
        } else if self.v2_menu.is_some() {
            self.v2_menu = None;
        } else if self.modes.is_open() {
            self.modes.back(ui);
        } else if self.radio_list.take().is_some() {
        } else if self.picking.take().is_some() {
        } else if self.letters_open {
            self.letters_open = false;
        } else if !self.query.is_empty() {
            self.set_query(ui, String::new());
        } else if self.all_apps {
            self.all_apps = false;
            self.letters_open = false;
            self.jump = None;
            self.jump_snap = None;
        } else if self.editing {
            self.editing = false;
            self.reset_armed = false;
        }
        ui.moving = true;
    }

    /// Consume one Escape for a v2-owned layer and step back through the shared navigation rules.
    fn v2_back_step(&mut self, ui: &mut Ui) -> bool {
        if let Some(i) = ui.input.keys.iter().position(|k| matches!(k, KeyIn::Escape)) {
            ui.input.keys.remove(i);
            self.v2_back(ui);
            true
        } else {
            false
        }
    }

    /// The app/folder popover's bounds: V13's 220 px width, 6 px padding, 30 px rows, opening at the pointer and
    /// flipping upward when it would reach the footer. It floats over the content (see `Ui::punch`).
    fn v2_menu_rect(&self, cx: &Cx, area: [f32; 4]) -> Option<[f32; 4]> {
        let m = self.v2_menu.as_ref()?;
        let w = V2_POP_W.min(area[2] - 8.0);
        let h = m.height(cx, self.query.is_empty()).min(area[3] - 8.0);
        let fallback_x = if cx.rtl { m.anchor[0] + 24.0 } else { m.anchor[0] + m.anchor[2] - 24.0 };
        let at = m.at.unwrap_or([fallback_x, m.anchor[1] + 24.0]);
        Some(place_pop(at, [w, h], area, cx.rtl))
    }

    pub(super) fn overlaps(a: [f32; 4], b: [f32; 4]) -> bool {
        a[0] < b[0] + b[2] && b[0] < a[0] + a[2] && a[1] < b[1] + b[3] && b[1] < a[1] + a[3]
    }

    /// The opaque popover card: the labels under it are cut away first, then a soft shadow and the panel.
    fn v2_pop_card(ui: &mut Ui, b: [f32; 4], p: &Palette) {
        ui.punch(b);
        ui.quad(Quad::new(b[0], b[1] + 6.0, b[2], b[3], [0.0, 0.0, 0.0, 0.4]).radius(14.0).soft(18.0));
        ui.quad(Quad::new(b[0], b[1], b[2], b[3], p.panel).radius(12.0));
        ui.quad(rim(Quad::new(b[0], b[1], b[2], b[3], [0.0; 4]).radius(12.0), [[0.0; 4]; 3], 1.0));
        top_light(ui, b, 12.0);
    }

    /// Draw the grid cells of a search page.
    fn v2_cells(&mut self, ui: &mut Ui, r: [f32; 4], y: f32, items: &[super::Item], rows: usize, p: &Palette) {
        let cw = r[2] / COLS as f32;
        let slot = |ui: &Ui, k: usize| [ui.at(r, (k % COLS) as f32 * cw, cw), y + (k / COLS) as f32 * CELL_H, cw - 4.0, CELL_H - 4.0];
        for (k, item) in items.iter().enumerate().take(COLS * rows) {
            let b = slot(ui, k);
            if ui.enabled && inside(b, ui.input.cursor) {
                surface(ui, [b[0], b[1], b[2], b[3]], 14.0, p.hover, p.border, 2.0);
            }
            let visible = ui.enabled && !self.drag.as_ref().is_some_and(|d| d.live)
                && (inside(b, ui.input.cursor) || self.v2_kbd_cell == Some(k) || self.v2_menu.as_ref().is_some_and(|m| m.anchor == b));
            let dots = visible.then(|| dots_rect(ui, b));
            self.cell(ui, item, b, dots);
        }
    }

    /// The home grid with the baseline drag state machine: insertion, merge, folder card, glide and `drag_step`.
    /// PR A does not add any new motion; it restores the exact input and save logic of `start.rs::flyout`.
    fn v2_grid_with_drag(&mut self, ui: &mut Ui, r: [f32; 4], y: f32, m: &Layout, grid: &[super::Item], _p: &Palette) {
        let area = [r[0], y, r[2], m.grid_h];
        let cw = r[2] / COLS as f32;
        let slot = |ui: &Ui, k: usize| [ui.at(r, (k % COLS) as f32 * cw, cw), y + (k / COLS) as f32 * CELL_H, cw - 4.0, CELL_H - 4.0];
        if self.fold.is_some() {
            let now = Instant::now();
            let dt = self.fold_at.map_or(0.0, |t| (now - t).as_secs_f32().min(0.05));
            self.fold_at = Some(now);
            let step = dt / FOLD_S;
            self.fold_t = if self.fold_open { (self.fold_t + step).min(1.0) } else { (self.fold_t - step).max(0.0) };
            if self.fold_t <= 0.0 && !self.fold_open {
                self.fold = None;
            } else if (self.fold_open && self.fold_t < 1.0) || !self.fold_open {
                ui.moving = true;
            }
        }
        let t = if self.fold.is_some() { self.fold_t } else { 0.0 };
        let live = self.drag.as_ref().is_some_and(|d| d.live) && t < 0.5;
        let groups = self.groups.clone();
        let dkey = self.drag.as_ref().map(|d| match (&d.app, &d.item) {
            (Some(a), _) => format!("app:{}", a.target.to_lowercase()),
            (None, it) => key(it, &groups),
        });
        let base: Vec<super::Item> = grid.iter().filter(|it| Some(key(it, &groups)) != dkey).cloned().collect();
        if live {
            let d = self.drag.as_mut().expect("live drag");
            if d.ins.is_none() && d.from.is_none() {
                d.ins = grid.iter().position(|it| Some(key(it, &groups)) == dkey);
            }
        }
        let shown_of = |d: &Option<super::Drag>| -> Vec<super::Item> {
            match d.as_ref().filter(|_| live).and_then(|d| d.ins.map(|i| (i, d))) {
                Some((i, d)) => {
                    let mut v = base.clone();
                    let it = match &d.app {
                        Some(a) => super::Item::App(a.clone(), None),
                        None => d.item.clone(),
                    };
                    v.insert(i.min(v.len()), it);
                    v.truncate(COLS * V2_ROWS);
                    v
                }
                None if live => base.clone(),
                None => grid.iter().take(COLS * V2_ROWS).cloned().collect(),
            }
        };
        let mut shown = shown_of(&self.drag);
        if live {
            let c = ui.input.cursor;
            if let Some(k) = (0..shown.len()).find(|&k| inside(slot(ui, k), c)) {
                let b = slot(ui, k);
                let it = shown[k].clone();
                let d = self.drag.as_mut().expect("live drag");
                let is_self = Some(key(&it, &groups)) == dkey;
                let centre = (c.0 - (b[0] + b[2] / 2.0)).abs() < b[2] * 0.22;
                d.merge = None;
                if !is_self {
                    if centre && d.app.is_some() {
                        d.merge = Some(it.clone());
                        d.ins_at = None;
                    } else if let Some(j) = base.iter().position(|x| key(x, &groups) == key(&it, &groups)) {
                        let after = (c.0 > b[0] + b[2] / 2.0) != ui.cx.rtl;
                        let want = if after { j + 1 } else { j };
                        let rested = d.ins_at.is_some_and(|(w, at)| w == want && at.elapsed() >= SHIFT_DELAY);
                        if d.ins == Some(want) {
                            d.ins_at = None;
                        } else if rested {
                            d.ins = Some(want);
                            d.ins_at = None;
                        } else {
                            if d.ins_at.map(|(w, _)| w) != Some(want) {
                                d.ins_at = Some((want, Instant::now()));
                            }
                            ui.wake_in(SHIFT_DELAY.as_secs_f32());
                        }
                    }
                }
            } else if let Some(d) = self.drag.as_mut() {
                d.merge = None;
                d.ins_at = None;
            }
            shown = shown_of(&self.drag);
        }
        let now = Instant::now();
        let dt = self.pos_at.map_or(0.0, |pt| (now - pt).as_secs_f32().min(0.05));
        self.pos_at = Some(now);
        let k_ease = 1.0 - (-dt * 16.0).exp();
        let mut rects = Vec::with_capacity(shown.len());
        for (k, it) in shown.iter().enumerate() {
            let b = slot(ui, k);
            let pos = self.pos.entry(key(it, &groups)).or_insert([b[0], b[1]]);
            pos[0] += (b[0] - pos[0]) * k_ease;
            pos[1] += (b[1] - pos[1]) * k_ease;
            if (b[0] - pos[0]).abs() > 0.3 || (b[1] - pos[1]).abs() > 0.3 {
                ui.moving = true;
            } else {
                *pos = [b[0], b[1]];
            }
            rects.push([pos[0], pos[1], b[2], b[3]]);
        }
        self.pos.retain(|k, _| shown.iter().any(|it| key(it, &groups) == *k));
        let merge_rect = self.drag.as_ref().and_then(|d| d.merge.as_ref()).and_then(|mm| shown.iter().position(|it| it == mm)).map(|k| rects[k]);
        let card = self.folder_card(area);
        let enabled = ui.enabled;
        ui.enabled = enabled && t == 0.0;
        let target = if live { merge_rect } else { rects.iter().copied().find(|b| ui.hovered(*b)) };
        let mut glow = std::mem::take(&mut self.glow);
        glow.draw(ui, target);
        self.glow = glow;
        for (k, (item, b)) in shown.iter().zip(&rects).enumerate() {
            if live && Some(key(item, &groups)) == dkey {
                continue;
            }
            if card.is_some_and(|c| Self::overlaps(c, *b)) {
                continue;
            }
            let visible = !live && ui.enabled
                && (inside(*b, ui.input.cursor) || self.v2_kbd_cell == Some(k) || self.v2_menu.as_ref().is_some_and(|m| m.anchor == *b));
            let dots = visible.then(|| dots_rect(ui, *b));
            self.cell(ui, item, *b, dots);
        }
        ui.enabled = enabled;
        let panel = self.folder_panel(ui, area, t);
        // Pressed and released outside the open card (not the click that is opening it): close it.
        if self.fold_open && t > 0.9 && !live && ui.enabled {
            let out = |c: [f32; 4], x: f32, y: f32| !inside(c, (x, y));
            if let (Some(c), Some((x, y, Button::Left))) = (panel, ui.input.release) {
                if out(c, x, y) && ui.input.press_at.is_none_or(|(px, py, _)| out(c, px, py)) {
                    self.close_folder(ui);
                }
            }
        }
        if live && self.fold_open && panel.is_some_and(|pp| !inside(pp, ui.input.cursor)) {
            self.close_folder(ui);
        }
        self.drag_step(ui, &shown, panel);
    }

    /// The v2 shared `⋯` / right-click menu: app and folder actions bound to real identities, with click-outside
    /// and Esc to close. The pane is sized from the actual rows and never covers its anchor or the footer.
    fn v2_draw_menu(&mut self, ui: &mut Ui, area: [f32; 4], p: &Palette) {
        let Some(b) = self.v2_menu_rect(ui.cx, area) else { return };
        let cx = ui.cx;
        let just_opened = self.v2_menu.as_ref().is_some_and(|m| m.just_opened);
        if let Some(m) = self.v2_menu.as_mut() {
            m.just_opened = false;
        }
        if !just_opened {
            if let Some((x, y, Button::Left)) = ui.input.release {
                if !inside(b, (x, y)) {
                    self.v2_menu = None;
                    return;
                }
            }
        }
        Self::v2_pop_card(ui, b, p);
        let mut y = b[1] + V2_POP_PAD;
        let row = |ui: &mut Ui, y: f32, g: char, label: &str, icon: Rgba, ink: Rgba| -> bool {
            let rb = [b[0] + V2_POP_PAD, y, b[2] - 2.0 * V2_POP_PAD, V2_MI_H];
            if ui.hovered(rb) {
                ui.quad(Quad::new(rb[0], rb[1], rb[2], rb[3], p.hover).radius(8.0));
            }
            ui.glyph(g, 12.0, ui.at(rb, 10.0, 14.0) + 7.0, y + V2_MI_H / 2.0, icon);
            let lw = rb[2] - 40.0;
            ui.label(label, 12.0, 500, ui.at(rb, 32.0, lw), lw, y + V2_MI_H / 2.0, Align::Start, ink);
            ui.clicked(rb)
        };
        let state = self.v2_menu.clone().map(|m| (m.target, m.anchor, m.pair));
        let mut hit = None;
        if let Some((ref target, ..)) = state {
            let swatch_target = match target {
                MenuTarget::App(app) if self.query.is_empty() && is_pinned(cx, &app.target) => Some(app.clone()),
                _ => None,
            };
            let armed = self.v2_menu.as_ref().is_some_and(|m| m.uninstall_armed);
            let actions = self.v2_menu.as_ref().unwrap().actions(cx, self.query.is_empty());
            for (a, g, label, danger) in &actions {
                if *a == MenuAction::Uninstall {
                    if let Some(app) = &swatch_target {
                        self.v2_swatches(ui, b, y, app, p);
                        y += V2_MI_H;
                    }
                }
                let icon = if *danger { RED } else { p.muted };
                let ink = if *danger && armed { RED } else { p.text };
                if row(ui, y, *g, label, icon, ink) {
                    hit = Some(*a);
                }
                y += V2_MI_H;
            }
            // Games has no Uninstall row: its colours go last.
            if !actions.iter().any(|a| a.0 == MenuAction::Uninstall) {
                if let Some(app) = &swatch_target {
                    self.v2_swatches(ui, b, y, app, p);
                }
            }
        }
        match (hit, state) {
            (Some(MenuAction::Pair), Some((MenuTarget::App(app), _, _))) => {
                if let Some(m) = self.v2_menu.as_mut() { m.pair = Some(app.clone()); }
                // The second app is picked on the Pinned grid.
                self.all_apps = false;
                self.letters_open = false;
                ui.moving = true;
            }
            (Some(a), Some((MenuTarget::App(app), _, _))) => {
                let pinned = is_pinned(cx, &app.target);
                match a {
                    MenuAction::Start => {
                        if pinned {
                            ui.act(Act::UnpinStart(app.target.clone()));
                            let groups = unpin_from(self.groups.clone(), &app.target);
                            if groups != self.groups {
                                self.save(ui, groups);
                            }
                        } else {
                            ui.act(Act::PinStart(app.target.clone(), app.name.clone()));
                        }
                        self.v2_menu = None;
                    }
                    MenuAction::Dock => {
                        ui.act(Act::Pin(app.target.clone(), app.name.clone()));
                        self.v2_menu = None;
                    }
                    MenuAction::Admin => {
                        ui.act(Act::RunAsAdmin(app.target.clone()));
                        self.v2_menu = None;
                        ui.close_flyout = true;
                    }
                    MenuAction::Location => {
                        ui.act(Act::OpenPath(app.target.clone()));
                        self.v2_menu = None;
                        ui.close_flyout = true;
                    }
                    MenuAction::Hide => {
                        ui.act(Act::HideApp(app.target.clone(), app.name.clone()));
                        if !self.query.is_empty() {
                            ui.act(Act::Search(self.query.clone()));
                        }
                        self.v2_menu = None;
                    }
                    MenuAction::Uninstall => {
                        let armed = self.v2_menu.as_ref().is_some_and(|m| m.uninstall_armed);
                        if armed {
                            ui.act(Act::Uninstall(app.target.clone(), app.name.clone()));
                            self.v2_menu = None;
                            ui.close_flyout = true;
                        } else if let Some(m) = self.v2_menu.as_mut() {
                            m.uninstall_armed = true;
                        }
                    }
                    _ => {}
                }
            }
            (Some(MenuAction::Rename), Some((MenuTarget::Folder(id), anchor, _))) => {
                if let Some(i) = self.groups.iter().position(|g| g.id == id) {
                    let name = self.groups[i].name.clone();
                    self.v2_menu = None;
                    self.open_folder(ui, i, anchor);
                    self.name_caret = Caret::default();
                    self.renaming = Some(name);
                } else {
                    self.v2_menu = None;
                }
            }
            (Some(MenuAction::Ungroup), Some((MenuTarget::Folder(id), _, _))) => {
                self.v2_menu = None;
                if let Some(i) = self.groups.iter().position(|g| g.id == id) {
                    let mut gs = self.groups.clone();
                    gs.remove(i);
                    self.save(ui, gs);
                }
            }
            _ => {}
        }
    }

    /// The pin's colour swatches, one menu row (the first one clears the colour).
    fn v2_swatches(&mut self, ui: &mut Ui, b: [f32; 4], y: f32, app: &App, p: &Palette) {
        let current = pin_color(ui.cx, &app.target);
        let sy = y + V2_MI_H / 2.0;
        let step = (b[2] - 2.0 * V2_POP_PAD - 8.0) / (PIN_COLORS.len() + 1) as f32;
        let d = (step - 4.0).min(18.0);
        for k in 0..=PIN_COLORS.len() {
            let x = ui.at(b, V2_POP_PAD + 4.0 + k as f32 * step, d);
            let sw = [x, sy - d / 2.0, d, d];
            let chosen = PIN_COLORS.get(k).map(|c| c.to_string());
            let on = current == chosen;
            match chosen.as_deref().and_then(crate::ui::theme::hex) {
                Some(c) => ui.quad(Quad::new(sw[0], sw[1], d, d, c).radius(d / 2.0)),
                None => {
                    ui.quad(Quad::new(sw[0], sw[1], d, d, [0.0; 4]).radius(d / 2.0).border(1.0, p.muted));
                    ui.glyph(glyph::CLOSE, 8.0, sw[0] + d / 2.0, sy, p.muted);
                }
            }
            if on || ui.hovered(sw) {
                ui.quad(Quad::new(sw[0] - 2.0, sw[1] - 2.0, d + 4.0, d + 4.0, [0.0; 4]).radius(d / 2.0 + 2.0).border(if on { 2.0 } else { 1.0 }, p.text));
            }
            if !on && ui.clicked(sw) {
                ui.act(Act::StartPinColor(app.target.clone(), chosen.unwrap_or_default()));
                self.v2_menu = None;
            }
        }
    }

    /// Second click of « Make folder with… »: validate before writing.
    pub(super) fn v2_pair_target(&mut self, ui: &mut Ui, other: &App) {
        let Some(first) = self.v2_menu.take().and_then(|m| m.pair) else { return };
        let same = first.target.eq_ignore_ascii_case(&other.target);
        let from = self.groups.iter().position(|g| g.apps.iter().any(|a| a.target.eq_ignore_ascii_case(&first.target)));
        let already = from.is_some_and(|f| self.groups[f].apps.iter().any(|a| a.target.eq_ignore_ascii_case(&other.target)));
        if same || already || !self.query.trim().is_empty() {
            return;
        }
        let name = folder::s(ui.cx.lang, "Dossier", "Folder");
        let groups = regroup(self.groups.clone(), other, from, None, Some(&first), name);
        self.save(ui, groups);
    }

    /// The ⚙ popover sits above the footer, over the quick row.
    fn v2_gear_rect(&self, cx: &Cx, r: [f32; 4], footer_y: f32) -> Option<[f32; 4]> {
        if !self.v2_gear {
            return None;
        }
        let show_win = cx.settings.start_show_windows_settings;
        let show_discord = cx.settings.start_show_discord;
        let rows = 2 + show_win as usize + show_discord as usize + matches!(text(cx.data.get("update"), "state"), "available" | "failed") as usize;
        let hidden = if self.editing { 2 - show_win as usize - show_discord as usize } else { 0 };
        let w = V2_POP_W.min(r[2] - 8.0);
        let h = (V2_POP_PAD * 2.0 + (rows + hidden) as f32 * V2_MI_H).min(footer_y - r[1] - 8.0);
        let x = if cx.rtl { r[0] + 4.0 } else { r[0] + r[2] - w - 4.0 };
        let y = (footer_y - h - 4.0).max(r[1] + 4.0);
        Some([x, y, w, h])
    }

    /// Draw one ⚙ row icon (V13's semantic glyphs, using existing project icon resources).
    fn v2_gear_icon(ui: &mut Ui, g: char, kind: &str, x: f32, cy: f32, p: &Palette) {
        let b = [x - 7.0, cy - 7.0, 14.0, 14.0];
        let lucide = match kind {
            "sliders" => Some("sliders-horizontal"),
            "layers" => Some("layers"),
            "discord" => Some("message-circle"),
            _ => None,
        };
        if let Some(name) = lucide {
            if ui.loaded_mask(&crate::ui::icons::lucide_key(name), b, p.text) {
                return;
            }
        }
        ui.glyph(g, 12.0, x, cy, p.text);
    }

    /// Draw the ⚙ popover: Scenes (with the current scene name and chevron on the right), Lucent settings,
    /// Windows settings, Discord, and the upstream Update action. Row height follows V13's 30 px items.
    fn v2_draw_gear(&mut self, ui: &mut Ui, r: [f32; 4], footer_y: f32, p: &Palette) {
        let cx = ui.cx;
        let Some(b) = self.v2_gear_rect(cx, r, footer_y) else { return };
        let just_opened = self.v2_gear_just_opened;
        self.v2_gear_just_opened = false;
        if !just_opened {
            if let Some((x, y, Button::Left)) = ui.input.release {
                if !inside(b, (x, y)) {
                    self.v2_gear = false;
                    return;
                }
            }
        }
        Self::v2_pop_card(ui, b, p);
        let s = folder::s;
        let active = cx.data.get("profiles").get("active").and_then(serde_json::Value::as_str).unwrap_or("");
        let mut y = b[1] + V2_POP_PAD;
        let row = |ui: &mut Ui, y: f32, g: char, icon: &str, label: &str, right: &str| -> bool {
            let rb = [b[0] + V2_POP_PAD, y, b[2] - 2.0 * V2_POP_PAD, V2_MI_H];
            if ui.hovered(rb) {
                ui.quad(Quad::new(rb[0], rb[1], rb[2], rb[3], p.hover).radius(8.0));
            }
            Self::v2_gear_icon(ui, g, icon, ui.at(rb, 10.0, 14.0) + 7.0, y + V2_MI_H / 2.0, p);
            let right_w = if right.is_empty() { 0.0 } else { (ui.measure(right, 11.0, 400) + 16.0).min(rb[2] * 0.45) };
            let lw = rb[2] - 44.0 - right_w;
            ui.label(label, 12.0, 500, ui.at(rb, 32.0, lw), lw, y + V2_MI_H / 2.0, Align::Start, p.text);
            if right_w > 0.0 {
                let rx = ui.at(rb, rb[2] - right_w, right_w);
                ui.label(right, 11.0, 400, rx, right_w - 14.0, y + V2_MI_H / 2.0, Align::End, p.muted);
                let chev = if cx.rtl { glyph::CHEVRON_LEFT } else { glyph::CHEVRON_RIGHT };
                ui.glyph(chev, 10.0, ui.at(rb, rb[2] - 10.0, 12.0) + 6.0, y + V2_MI_H / 2.0, p.muted);
            }
            ui.clicked(rb)
        };
        let scenes_right = scene_name(active, cx.lang);
        if row(ui, y, glyph::LAYERS, "layers", s(cx.lang, "Scènes", "Scenes"), &scenes_right) {
            self.v2_gear = false;
            self.v2_scenes.open = true;
            self.v2_menu = None;
            self.v2_scenes.bar = None;
            self.v2_scenes.del_armed = false;
            ui.moving = true;
        }
        y += V2_MI_H;
        if row(ui, y, glyph::SETTINGS, "sliders", s(cx.lang, "Paramètres Lucent", "Lucent settings"), "") {
            self.v2_gear = false;
            ui.act(Act::LucentSettings);
            ui.close_flyout = true;
        }
        y += V2_MI_H;
        let (show_win, show_discord) = (cx.settings.start_show_windows_settings, cx.settings.start_show_discord);
        if show_win {
            let hit = row(ui, y, glyph::DESKTOPS, "win", s(cx.lang, "Paramètres Windows", "Windows settings"), "");
            if self.editing {
                let rb = [b[0] + V2_POP_PAD, y, b[2] - 2.0 * V2_POP_PAD, V2_MI_H];
                super::edit_badge(ui, rb, true);
                if hit { ui.act(Act::Flag("winsettings", false)); }
            } else if hit {
                self.v2_gear = false;
                ui.act(Act::Open("ms-settings:".into()));
                ui.close_flyout = true;
            }
            y += V2_MI_H;
        }
        if show_discord {
            let hit = row(ui, y, glyph::CHAT, "discord", "Discord", "");
            if self.editing {
                let rb = [b[0] + V2_POP_PAD, y, b[2] - 2.0 * V2_POP_PAD, V2_MI_H];
                super::edit_badge(ui, rb, true);
                if hit { ui.act(Act::Flag("discord", false)); }
            } else if hit {
                self.v2_gear = false;
                ui.act(Act::Open(crate::settings::DISCORD_URL.into()));
                ui.close_flyout = true;
            }
            y += V2_MI_H;
        }
        if matches!(text(cx.data.get("update"), "state"), "available" | "failed") {
            if row(ui, y, glyph::REFRESH, "update", s(cx.lang, "Mise à jour", "Update"), "") {
                self.v2_gear = false;
                ui.act(Act::UpdateNow);
                ui.close_flyout = true;
            }
            y += V2_MI_H;
        }
        // Hidden items can be restored from ⚙ while editing.
        if self.editing {
            if !show_win {
                let hit = row(ui, y, glyph::DESKTOPS, "win", s(cx.lang, "Paramètres Windows", "Windows settings"), "");
                let rb = [b[0] + V2_POP_PAD, y, b[2] - 2.0 * V2_POP_PAD, V2_MI_H];
                super::edit_badge(ui, rb, false);
                if hit { ui.act(Act::Flag("winsettings", true)); }
                y += V2_MI_H;
            }
            if !show_discord {
                let hit = row(ui, y, glyph::CHAT, "discord", "Discord", "");
                let rb = [b[0] + V2_POP_PAD, y, b[2] - 2.0 * V2_POP_PAD, V2_MI_H];
                super::edit_badge(ui, rb, false);
                if hit { ui.act(Act::Flag("discord", true)); }
            }
        }
    }

    /// One-row quick bar (V13's final 44 px height). Uses the existing radio/switch logic and edit swapping,
    /// without PR B's capsule expansion, colours or motion.
    fn v2_quick_row(&mut self, ui: &mut Ui, r: [f32; 4], y: f32) -> f32 {
        let cx = ui.cx;
        let network = cx.data.sample().map(|s| text(s, "networkType").to_string()).unwrap_or_default();
        let layout = cx.settings.start_layout_ids();
        // Two radios first, three custom slots after, projected from the saved order without writing back.
        let radios: Vec<usize> = layout.iter().enumerate().filter(|(_, id)| **id == "wifi" || **id == "bluetooth").map(|(i, _)| i).collect();
        let customs: Vec<usize> = layout.iter().enumerate().filter(|(_, id)| **id != "wifi" && **id != "bluetooth").map(|(i, _)| i).collect();
        let customs: Vec<(&'static str, usize)> = customs
            .iter()
            .take(3)
            .enumerate()
            // The saved layout id is "tile0"/"tile1"/"tile2": use its real slot, never the layout index.
            .map(|(k, &i)| (layout[i], layout[i].strip_prefix("tile").and_then(|n| n.parse::<usize>().ok()).unwrap_or(k).min(2)))
            .collect();
        // What each shortcut says when open, and the room that takes.
        let mut labels: [String; 3] = Default::default();
        let mut full = [0.0_f32; 3];
        for (k, &(_, slot)) in customs.iter().enumerate() {
            let id = cx.settings.start_tile(slot);
            labels[k] = if id.is_empty() {
                cx.t("sysmenu.addTile").to_string()
            } else if let Some((_, _, name)) = custom_start_tile(&id) {
                name.to_string()
            } else {
                cx.t(super::start_tile(&id).1).to_string()
            };
            full[k] = (ui.measure(&labels[k], 12.0, 500) + 2.0).min(Q_BUDGET - 10.0);
        }
        // A radio keeps room for its whole name and its chevron.
        let name_w = ["sysmenu.wifi", "sysmenu.bluetooth"].iter().map(|k| ui.measure(cx.t(k), 13.0, 500)).fold(0.0, f32::max);
        let radio_min = (38.0 + name_w + 8.0 + 36.0).min((r[2] - 4.0 * Q_GAP - 3.0 * Q_ROUND) / 2.0);
        let want = |q: &QuickAnim| std::array::from_fn::<f32, 3, _>(|k| q.p[k].0.clamp(0.0, 1.035) * (full[k] + 8.0));
        let slot_rects = |ui: &Ui, q: &QuickAnim| {
            let (radio_w, slots) = quick_widths(r[2], radio_min, want(q));
            let mut x = 2.0 * (radio_w + Q_GAP);
            let rects = slots.map(|w| {
                let b = [ui.at(r, x, w), y, w, V2_QUICK_H];
                x += w + Q_GAP;
                b
            });
            (radio_w, rects)
        };
        let now = Instant::now();
        // While the button is down or coming up, nothing moves: a click lands on what was pressed.
        let frozen = ui.input.down || ui.input.release.is_some();
        if self.editing || self.picking.is_some() {
            self.v2_q = QuickAnim::default();
        } else if !frozen {
            let (_, now_rects) = slot_rects(ui, &self.v2_q);
            let over = (0..customs.len()).find(|&k| ui.hovered(now_rects[k])).or(self.v2_q.focus);
            let before = self.v2_q.target;
            let mut moving = quick_hover(&mut self.v2_q, over, now);
            let dt = self.v2_q.at.map_or(0.0, |at| now.duration_since(at).as_secs_f32().min(0.05));
            for k in 0..3 {
                let to = if self.v2_q.target == Some(k) { 1.0 } else { 0.0 };
                let (mut p, mut speed) = if crate::motion::reduced() { (to, 0.0) } else { open_step(self.v2_q.p[k].0, self.v2_q.p[k].1, to, dt) };
                if (p - to).abs() < 0.004 && speed.abs() < 0.05 {
                    (p, speed) = (to, 0.0);
                } else {
                    moving = true;
                }
                self.v2_q.p[k] = (p, speed);
            }
            // The drop leaves the shortcut that was open (or still closing) for the new one.
            let (_, rects) = slot_rects(ui, &self.v2_q);
            let centre = |b: [f32; 4]| b[0] + b[2] / 2.0;
            match self.v2_q.target {
                Some(k) if !crate::motion::reduced() && customs.len() == 3 => {
                    if before != self.v2_q.target && self.v2_q.flow.is_none() {
                        if let Some(j) = (0..3).filter(|&j| j != k && self.v2_q.p[j].0 > 0.15).max_by(|&a, &b| self.v2_q.p[a].0.total_cmp(&self.v2_q.p[b].0)) {
                            let from = centre(rects[j]);
                            self.v2_q.flow = Some([from, 0.0, from, 0.0]);
                        }
                    }
                    self.v2_q.flow = self.v2_q.flow.and_then(|f| flow_step(f, centre(rects[k]), dt));
                }
                _ => self.v2_q.flow = None,
            }
            moving |= self.v2_q.flow.is_some();
            // Closing shortcuts and a travelling drop keep it tacky; it lets go over about half a second.
            let closing = (0..3).filter(|&k| self.v2_q.target != Some(k)).map(|k| self.v2_q.p[k].0).fold(0.0, f32::max);
            let stretched = self.v2_q.flow.map_or(0.0, |[head, _, tail, _]| ((head - tail).abs() / 45.0).min(1.0));
            let wet = stretched.max((closing * 1.6).clamp(0.0, 1.0));
            self.v2_q.glue = if crate::motion::reduced() { 0.0 } else { wet.max(self.v2_q.glue * (-dt / 0.2).exp()) };
            if self.v2_q.glue < 0.02 {
                self.v2_q.glue = 0.0;
            }
            moving |= self.v2_q.glue > 0.0;
            self.v2_q.at = Some(now);
            ui.moving |= moving;
        }
        let (radio_w, open_rects) = slot_rects(ui, &self.v2_q);
        let mut radio_rects: Vec<(&'static str, [f32; 4])> = Vec::with_capacity(2);
        for (k, &i) in radios.iter().enumerate() {
            let b = [ui.at(r, k as f32 * (radio_w + Q_GAP), radio_w), y, radio_w, V2_QUICK_H];
            let id = layout[i];
            radio_rects.push((id, b));
            self.v2_radio_tile(ui, b, if id == "wifi" { 0 } else { 1 }, &network);
        }
        let mut custom_rects: Vec<(&'static str, [f32; 4])> = Vec::with_capacity(3);
        // At rest and in motion the three shortcuts are one liquid surface; editing keeps the plain tiles.
        let liquid = customs.len() == 3 && !self.editing && self.picking.is_none();
        if liquid {
            self.v2_liquid(ui, open_rects, &customs);
        }
        let mut focus = None;
        for (k, &(id, slot)) in customs.iter().enumerate() {
            let b = open_rects[k];
            custom_rects.push((id, b));
            if self.v2_quick_slot(ui, b, slot, &labels[k], full[k], self.v2_q.p[k].0, !liquid) {
                focus = Some(k);
            }
        }
        if focus != self.v2_q.focus {
            self.v2_q.focus = focus;
            ui.moving = true;
        }
        if self.editing {
            // A drag swaps within its own group only: the saved order's mix of the two is not disturbed.
            let radio = match (self.moving_item, ui.input.press) {
                (Some((false, id)), _) => id == "wifi" || id == "bluetooth",
                (_, Some((x, y, _))) => radio_rects.iter().any(|(_, b)| inside(*b, (x, y))),
                _ => false,
            };
            let rects = if radio { &radio_rects } else { &custom_rects };
            self.drag_swap(ui, false, rects, |ui, item, at| {
                let id = match item {
                    "wifi" | "bluetooth" => String::new(),
                    _ => ui.cx.settings.start_tile(item.as_bytes()[4] as usize - b'0' as usize),
                };
                ui.quad(lucent_render::Quad::new(at[0] - 18.0, at[1] - 18.0, 36.0, 36.0, ui.cx.theme.accent).radius(18.0));
                if tile_picture_key(&id).is_some_and(|k| ui.loaded_icon(&k, [at[0] - 10.0, at[1] - 10.0, 20.0, 20.0])) {
                    return;
                }
                let g = match item {
                    "wifi" => glyph::WIFI,
                    "bluetooth" => glyph::BLUETOOTH,
                    _ => tile_glyph(&id),
                };
                ui.glyph(g, 15.0, at[0], at[1], theme::ink_on(ui.cx.theme.accent));
            });
        }
        V2_QUICK_H
    }

    /// V13's single-row Wi-Fi / Bluetooth quick tile. Soft accent background, accent icon and a discernible border
    /// when on (all derived from the current theme); separate hit rects for the toggle and the device-list chevron.
    fn v2_radio_tile(&mut self, ui: &mut Ui, b: [f32; 4], i: usize, network: &str) {
        let cx = ui.cx;
        let p = palette(&cx.theme);
        let link = i == 0 && network == "ethernet";
        let on = self.radio(cx, i);
        let on_off = |on: Option<bool>| cx.t(match on { None => "sysmenu.unavailable", Some(true) => "sysmenu.on", Some(false) => "sysmenu.off" });
        let (g, key, status) = if link {
            (glyph::ETHERNET, "sysmenu.ethernet", cx.t("sysmenu.connected"))
        } else if i == 0 {
            (glyph::WIFI, "sysmenu.wifi", if on == Some(true) && network == "wifi" { cx.t("sysmenu.connected") } else { on_off(on) })
        } else {
            (glyph::BLUETOOTH, "sysmenu.bluetooth", on_off(on))
        };
        let cy = b[1] + b[3] / 2.0;
        let active = !link && on == Some(true);
        let fill = if ui.hovered(b) { p.hover } else if active { p.accent_soft } else { p.panel };
        let border = if active { with_alpha(p.accent, 0.45) } else { p.border };
        surface(ui, b, cx.card_radius.min(12.0), fill, border, 2.0);
        let ix = ui.at(b, 12.0, 20.0) + 10.0;
        ui.glyph(g, 15.0, ix, cy, if active { p.accent } else { p.muted });
        // The name takes what it needs; the state gets the rest.
        let room = b[2] - 38.0 - 36.0 - 6.0;
        let nw = (ui.measure(cx.t(key), 13.0, 500) + 2.0).min(room);
        let sw = (room - nw - 6.0).max(0.0);
        ui.label(cx.t(key), 13.0, 500, ui.at(b, 38.0, nw), nw, cy, Align::Start, p.text);
        // Squeezed by an opening shortcut, the state goes rather than showing two letters of itself.
        if sw >= ui.measure(status, 11.0, 400) {
            ui.label(status, 11.0, 400, ui.at(b, 38.0 + nw + 6.0, sw), sw, cy, Align::Start, p.muted);
        }
        if self.editing {
            return;
        }
        let chev = [ui.at(b, b[2] - 36.0, 36.0), b[1], 36.0, b[3]];
        ui.quad(Quad::new(ui.at(b, b[2] - 36.0, 1.0), b[1] + 1.0, 1.0, b[3] - 2.0, border));
        let arrow = if cx.rtl { glyph::CHEVRON_LEFT } else { glyph::CHEVRON_RIGHT };
        if on.is_some() {
            ui.glyph(arrow, 11.0, chev[0] + chev[2] / 2.0, cy, p.muted);
            if ui.clicked(chev) || ui.clicked_with(b, Button::Right) {
                self.radio_list = if self.radio_list == Some(i) { None } else { Some(i) };
                return;
            }
        }
        if ui.clicked(b) {
            if link {
                ui.act(Act::Open("ms-settings:network-ethernet".into()));
                ui.close_flyout = true;
            } else if let Some(v) = on {
                self.held[i] = Some((!v, Instant::now()));
                ui.act(Act::Radio(if i == 0 { "wifi" } else { "bluetooth" }, !v));
            }
        }
        if ui.enabled && inside(b, ui.input.cursor) {
            self.v2_hint = Some(format!("{}: {} · {}", cx.t(key), status, s(cx.lang, "clic pour basculer, › pour la liste", "click to toggle, › for the list")));
        }
    }

    /// The shared liquid skin under the three shortcuts: its shadow, then the surface.
    fn v2_liquid(&mut self, ui: &mut Ui, rects: [[f32; 4]; 3], customs: &[(&'static str, usize)]) {
        let cx = ui.cx;
        let p = palette(&cx.theme);
        let dark = theme::is_dark(&cx.theme);
        let left = rects.iter().map(|b| b[0]).fold(f32::MAX, f32::min);
        let right = rects.iter().map(|b| b[0] + b[2]).fold(f32::MIN, f32::max);
        let [_, y, _, h] = rects[0];
        let mut shape = lucent_render::Liquid {
            capsules: rects.map(|b| [b[0] + b[2] / 2.0 - left, b[2] / 2.0]),
            neck: 0.0,
            // Below 12 the three rest apart (they stand 6 px from each other).
            merge: 10.0 + 13.0 * self.v2_q.glue,
            active: std::array::from_fn(|k| {
                let id = cx.settings.start_tile(customs[k].1);
                if !id.is_empty() && custom_start_tile(&id).is_none() && tile_state(cx, &id).1 { 1.0 } else { 0.0 }
            }),
            ..Default::default()
        };
        if let Some([head, _, tail, _]) = self.v2_q.flow {
            // Longer threads are thinner, and both ends swell while they are apart.
            let gap = (head - tail).abs();
            let apart = ((gap - 4.0) / 30.0).clamp(0.0, 1.0);
            // Nothing shows while they sit together, so the outline never bulges at the start.
            shape.drops = [[head - left, 8.0 + 9.0 * apart], [tail - left, 6.0 + 11.0 * apart]];
            shape.neck = (16.0 - gap * 0.04).max(7.0) * apart;
            shape.flow = true;
        }
        let pointer = ui.input.cursor.0;
        shape.light = (pointer - left) / (right - left).max(1.0);
        shape.glint = if ui.hovered([left, y, right - left, h]) { 1.0 } else { 0.0 };
        let on = tint(&cx.theme, p.accent_soft);
        let base = tint(&cx.theme, p.panel);
        let shadow = [0.0, 0.0, 0.0, if dark { 0.3 } else { 0.13 }];
        ui.quad(Quad::new(left, y + 2.0, right - left, h, shadow).soft(6.0).liquid(shape, shadow));
        ui.quad(Quad::new(left, y, right - left, h, base).border(1.0, [1.0, 1.0, 1.0, 0.16]).liquid(shape, on));
    }

    /// A custom shortcut: the icon alone, or « icon + label » as `open` goes to 1. All click, picker and edit
    /// behaviour stays. True when it has the keyboard focus.
    #[allow(clippy::too_many_arguments)]
    fn v2_quick_slot(&mut self, ui: &mut Ui, b: [f32; 4], slot: usize, label: &str, full: f32, open: f32, skin: bool) -> bool {
        let cx = ui.cx;
        let st = cx.settings;
        let id = st.start_tile(slot);
        let custom = custom_start_tile(&id);
        let (g, _key) = super::start_tile(&id);
        let picture = tile_picture_key(&id);
        let cy = b[1] + b[3] / 2.0;
        let badge = [ui.at(b, b[2] - 20.0, 18.0), b[1] + 2.0, 18.0, 18.0];
        let remove = self.editing && ui.clicked(badge);
        // The icon stays at the reading start while the pill grows away from it.
        let icon_x = ui.at(b, 12.0, 20.0) + 10.0;
        let click = ui.clicked_named(b, label);
        let focused = ui.kb_stop(b);
        let words = |ui: &mut Ui, ink: Rgba| {
            let alpha = ((open - 0.35) / 0.5).clamp(0.0, 1.0);
            let room = b[2] - 48.0;
            if alpha <= 0.0 || room <= 0.0 {
                return;
            }
            let clip = [ui.at(b, 40.0, room), b[1], room, b[3]];
            let at = ui.at(b, 40.0, full);
            let saved = ui.alpha;
            ui.alpha *= alpha;
            ui.clipped(clip, |ui| ui.label(label, 12.0, 500, at, full, cy, Align::Start, ink));
            ui.alpha = saved;
        };
        if id.is_empty() {
            let p = palette(&cx.theme);
            let fill = if ui.hovered(b) { p.hover } else { p.panel };
            if skin {
                surface(ui, b, 12.0, fill, p.border, 2.0);
            }
            ui.glyph(glyph::ADD, 14.0, icon_x, cy, p.muted);
            words(ui, p.muted);
            if click || ui.clicked_with(b, Button::Right) {
                self.picking = Some(slot);
            }
            if ui.enabled && ui.hovered(b) {
                self.v2_hint = Some(cx.t("sysmenu.addTile").to_string());
            }
            return focused;
        }
        let (flag, on) = tile_state(cx, &id);
        let p = palette(&cx.theme);
        let active = custom.is_none() && on && !self.editing;
        let hover = ui.hovered(b);
        let fill = if hover { p.hover } else if active { p.accent_soft } else { p.panel };
        let border = if active || focused { with_alpha(p.accent, if focused { 0.9 } else { 0.45 }) } else { p.border };
        if skin {
            surface(ui, b, 12.0, fill, border, 2.0);
        } else if focused {
            ui.quad(Quad::new(b[0], b[1], b[2], b[3], [0.0; 4]).radius(b[3] / 2.0).border(1.5, with_alpha(p.accent, 0.9)));
        }
        let glyph = if custom.is_some() { tile_glyph(&id) } else { g };
        let ink = if active { p.accent } else { p.muted };
        if let Some(k) = &picture {
            let at = [icon_x - 10.0, cy - 10.0, 20.0, 20.0];
            if matches!(custom, Some(("app", ..))) {
                ui.app_icon(k, at);
            } else {
                ui.loaded_icon(k, at);
            }
        } else {
            ui.glyph(glyph, 15.0, icon_x, cy, ink);
        }
        words(ui, if active { p.accent } else { p.text });
        if let Some(("url", url, _)) = custom {
            if picture.is_none() && self.icons_asked.insert(url.to_string()) {
                ui.act(Act::SiteIcon(url.to_string()));
            }
        }
        if self.editing {
            close_button(ui, badge);
        }
        if remove {
            ui.act(Act::StartTile(slot, String::new()));
        } else if ui.clicked_with(b, Button::Right) || (self.editing && click) {
            self.picking = Some(slot);
        } else if click {
            if let Some((kind, target, _)) = custom {
                ui.act(if kind == "app" { Act::Launch(target.to_string()) } else { Act::Open(target.to_string()) });
                ui.close_flyout = true;
            } else if flag == "dnd" {
                ui.act(Act::Dnd(!on));
            } else {
                ui.act(Act::Flag(flag, !on));
            }
        }
        if ui.enabled && hover {
            let label = custom.map_or_else(|| cx.t(_key), |(_, _, name)| name);
            let state = if custom.is_none() && on { s(cx.lang, " (activé)", " (on)") } else { "" };
            self.v2_hint = Some(format!("{}{}: {}", label, state, s(cx.lang, "clic droit pour changer", "right-click to change")));
        }
        focused
    }

    /// The three non-overlapping footer zones, in the footer band whose top is `y` (never `r[1]`).
    fn v2_footer_zones(cx: &Cx, r: [f32; 4], y: f32, ui: &mut Ui, user: &str) -> FooterZones {
        let cy = y + 26.0;
        let quick = 36.0;
        let ops_w = quick * 2.0 + 16.0;
        let power_r = [ui.at(r, r[2] - quick, quick), cy - quick / 2.0, quick, quick];
        let gear_r = [ui.at(r, r[2] - quick * 2.0 - 4.0, quick), cy - quick / 2.0, quick, quick];
        let ops_x = if cx.rtl { r[0] } else { r[0] + r[2] - ops_w };
        let acc_room = if cx.rtl { r[0] + r[2] - ops_x - ops_w } else { ops_x - r[0] } - 8.0;
        let acc_w = (ui.measure(user, 13.0, 500) + 52.0).min(160.0).min(acc_room).max(40.0);
        let acc = [ui.at(r, 0.0, acc_w), cy - 18.0, acc_w, 36.0];
        let (sx, sw) = if cx.rtl {
            let right = acc[0] - 8.0;
            let left = ops_x + ops_w + 8.0;
            (left, (right - left).max(0.0))
        } else {
            let left = acc[0] + acc[2] + 8.0;
            let right = ops_x - 8.0;
            (left, (right - left).max(0.0))
        };
        FooterZones { acc, status: [sx, cy - 18.0, sw, 36.0], power: power_r, gear: gear_r }
    }

    /// The v2 footer band, split into three non-overlapping zones: account, status text, operations (⚙ + power).
    fn v2_footer_band(&mut self, ui: &mut Ui, r: [f32; 4], y: f32, p: &Palette) -> f32 {
        let cx = ui.cx;
        let s = folder::s;
        let h = super::frame().band_h;
        let band = [r[0] - 12.0, y, r[2] + 24.0, h];
        // The footer sits a step under the content.
        let floor = [0.0, 0.0, 0.0, if theme::is_dark(&cx.theme) { 0.14 } else { 0.035 }];
        ui.quad(Quad::new(band[0], band[1], band[2], band[3], floor).radius(cx.card_radius.min(14.0)));
        top_light(ui, band, cx.card_radius.min(14.0));
        ui.hairline(band[0] + 14.0, band[1], band[2] - 28.0);
        let cy = y + 26.0;
        if self.editing {
            let done_label = s(cx.lang, "Terminé", "Done");
            let done_w = ui.measure(&done_label, 12.0, 600) + 22.0;
            let done_r = [ui.at(r, r[2] - done_w, done_w), cy - 13.0, done_w, 26.0];
            let reset_label = cx.t(if self.reset_armed { "sysmenu.resetConfirm" } else { "sysmenu.resetLayout" });
            let rw = ui.measure(reset_label, 12.0, 500) + 16.0;
            let gear_r = [ui.at(r, r[2] - done_w - 36.0, 28.0), cy - 14.0, 28.0, 28.0];
            let reset_r = [ui.at(r, r[2] - done_w - rw - 44.0, rw), cy - 13.0, rw, 26.0];
            ring(ui, gear_r, p);
            if ui.icon_button(gear_r, glyph::SETTINGS, 15.0, p.text, None) {
                self.v2_gear = !self.v2_gear;
                self.v2_gear_just_opened = true;
            }
            let scene = cx.data.get("profiles").get("active").and_then(serde_json::Value::as_str).unwrap_or("");
            let label = if scene.is_empty() {
                s(cx.lang, "Modification de la disposition", "Editing layout").to_string()
            } else {
                format!("{} · {}", s(cx.lang, "Modification de la disposition", "Editing layout"), scene_name(scene, cx.lang))
            };
            let lw = if cx.rtl { reset_r[0] + reset_r[2] + 8.0 } else { reset_r[0] - 14.0 } - (if cx.rtl { r[0] + r[2] } else { r[0] }) - 8.0;
            ui.label(&label, 12.0, 600, ui.at(r, 14.0, lw.max(40.0)), lw.max(40.0), cy, Align::Start, p.text);
            ui.quad(Quad::new(done_r[0], done_r[1], done_r[2], done_r[3], p.accent).radius(13.0));
            ui.label(&done_label, 12.0, 600, done_r[0], done_r[2], cy, Align::Center, theme::ink_on(p.accent));
            ui.quad(Quad::new(reset_r[0], reset_r[1], reset_r[2], reset_r[3], [0.0; 4]).radius(13.0).border(1.0, if self.reset_armed { with_alpha(RED, 0.9) } else { p.border }));
            ui.label(reset_label, 12.0, 500, reset_r[0], reset_r[2], cy, Align::Center, p.text);
            if ui.clicked(done_r) {
                self.editing = false;
                self.reset_armed = false;
                self.v2_gear = false;
                ui.moving = true;
            }
            if ui.clicked(reset_r) {
                if self.reset_armed {
                    ui.act(Act::StartReset);
                    self.reset_armed = false;
                    self.editing = false;
                } else {
                    self.reset_armed = true;
                }
                self.v2_gear = false;
            }
            return h;
        }
        self.reset_armed = false;
        let user = std::env::var("USERNAME").unwrap_or_default();
        let z = Self::v2_footer_zones(cx, r, y, ui, &user);
        let (power_r, gear_r, acc) = (z.power, z.gear, z.acc);
        ui.row(acc);
        if ui.clicked(acc) {
            ui.act(Act::Open("ms-settings:yourinfo".into()));
            ui.close_flyout = true;
        }
        let ax = ui.at(acc, 6.0, 28.0);
        ui.quad(Quad::new(ax, cy - 14.0, 28.0, 28.0, cx.theme.track).radius(14.0));
        ui.glyph('\u{E77B}', 13.0, ax + 14.0, cy, p.text);
        if z.acc[2] > 56.0 {
            ui.label(&user, 13.0, 500, ui.at(acc, 42.0, z.acc[2] - 48.0), z.acc[2] - 48.0, cy, Align::Start, p.text);
        }
        // Zone C: operations. `start_footer` order is preserved as a read-only row.
        let ids = cx.settings.start_footer_ids();
        let power_first = ids.iter().position(|&id| id == "power").unwrap_or(0) < ids.iter().position(|&id| id == "lucent").unwrap_or(usize::MAX);
        let (first_r, second_r) = if power_first { (power_r, gear_r) } else { (gear_r, power_r) };
        let hovered = |ui: &Ui, b: [f32; 4]| ui.enabled && inside(b, ui.input.cursor);
        ring(ui, first_r, p);
        ring(ui, second_r, p);
        if ui.icon_button(first_r, if power_first { glyph::POWER } else { glyph::SETTINGS }, 15.0, p.text, None) {
            if power_first { ui.act(Act::PowerMenu); } else { self.v2_gear = !self.v2_gear; self.v2_gear_just_opened = true; }
        }
        if ui.icon_button(second_r, if power_first { glyph::SETTINGS } else { glyph::POWER }, 15.0, p.text, None) {
            if power_first { self.v2_gear = !self.v2_gear; self.v2_gear_just_opened = true; } else { ui.act(Act::PowerMenu); }
        }
        // Zone B: status text, measured and ellipsized strictly between account and operations.
        let status = if self.v2_menu.as_ref().is_some_and(|m| m.pair.is_some()) {
            s(cx.lang, "Cliquez une autre application · Échap pour annuler", "Click another app to make a folder · Esc cancels").to_string()
        } else if hovered(ui, power_r) {
            s(cx.lang, "Verrouiller, veille, redémarrer, éteindre", "Lock, sleep, restart, shut down").to_string()
        } else if hovered(ui, gear_r) {
            s(cx.lang, "Scènes et paramètres", "Scenes and settings").to_string()
        } else if let Some(hint) = self.v2_hint.clone() {
            hint
        } else {
            let ssid = cx.data.get("wifi").as_array().and_then(|l| l.iter().find(|n| crate::widgets::data::flag(n, "connected"))).map(|n| text(n, "ssid")).filter(|s| !s.is_empty());
            match ssid {
                Some(ssid) => format!("{} {}", s(cx.lang, "Connecté à", "Connected to"), ssid),
                None => {
                    let kind = cx.data.sample().map(|s| text(s, "networkType")).unwrap_or("");
                    match kind {
                        "ethernet" => "Ethernet".into(),
                        "disconnected" => s(cx.lang, "Non connecté", "Not connected").to_string(),
                        "wifi" => format!("Wi-Fi · {}", cx.t("sysmenu.connected")),
                        _ => String::new(),
                    }
                }
            }
        };
        let (sx, sw) = (z.status[0], z.status[2]);
        ui.label(&status, 11.0, 400, sx, sw, cy, Align::Start, p.muted);
        h
    }

    /// Advance the « New scene » flow once `active` has been updated by `ProfileOp::New`.
    fn v2_finish_new(&mut self, ui: &mut Ui) {
        let Some((before, want)) = self.v2_scenes.pending.clone() else { return };
        let active = ui.cx.data.get("profiles").get("active").and_then(serde_json::Value::as_str).map(str::to_string);
        if active.as_deref() == Some(want.as_str()) || active.as_deref().is_some_and(|a| a != before) {
            if let Some(current) = active.as_deref().filter(|a| *a != want).map(str::to_string) {
                ui.act(Act::Profile(crate::widgets::act::ProfileOp::Rename(current, want)));
            }
            self.v2_scenes.pending = None;
            self.v2_scenes.open = false;
            self.editing = true;
            ui.moving = true;
        }
    }

    /// Typing inside the Scenes page's new-name / rename fields, before the shared `keys`.
    fn v2_scenes_keys(&mut self, ui: &mut Ui) {
        if self.v2_scenes.new_open {
            for k in ui.keys() {
                match k {
                    KeyIn::Enter => {
                        let name = self.v2_scenes.new_name.trim().to_string();
                        let names: Vec<String> = crate::widgets::data::list(ui.cx.data.get("profiles"), "names").iter().filter_map(serde_json::Value::as_str).map(str::to_string).collect();
                        if !name.is_empty() && !names.iter().any(|n| n.eq_ignore_ascii_case(&name) || scene_name(n, ui.cx.lang).eq_ignore_ascii_case(&name)) {
                            let before = ui.cx.data.get("profiles").get("active").and_then(serde_json::Value::as_str).unwrap_or("").to_string();
                            ui.act(Act::Profile(crate::widgets::act::ProfileOp::New));
                            self.v2_scenes.pending = Some((before, name));
                        }
                        self.v2_scenes.new_open = false;
                        self.v2_scenes.new_name.clear();
                        self.v2_scenes.new_caret = Caret::default();
                    }
                    KeyIn::Escape => {
                        self.v2_scenes.new_open = false;
                        self.v2_scenes.new_name.clear();
                        self.v2_scenes.new_caret = Caret::default();
                    }
                    _ => {
                        self.v2_scenes.new_caret.key(&mut self.v2_scenes.new_name, &k);
                    }
                }
            }
        } else if let Some((old, name)) = self.v2_scenes.rename.clone() {
            for k in ui.keys() {
                match k {
                    KeyIn::Enter => {
                        let name = name.trim().to_string();
                        self.v2_scenes.rename = None;
                        if !name.is_empty() && name != old && name != scene_name(&old, ui.cx.lang) {
                            ui.act(Act::Profile(crate::widgets::act::ProfileOp::Rename(old.clone(), name)));
                        }
                    }
                    KeyIn::Escape => self.v2_scenes.rename = None,
                    _ => {
                        let mut next = name.clone();
                        self.v2_scenes.rename_caret.key(&mut next, &k);
                        self.v2_scenes.rename = Some((old.clone(), next));
                    }
                }
            }
        }
    }

    /// The Scenes page: one row per scene, Edit layout on the current one, ⋯ for Rename / Delete.
    /// `body_h` is the unified body height; « + New scene » and the bottom hint stay outside the scroll viewport.
    fn v2_scenes_page(&mut self, ui: &mut Ui, r: [f32; 4], y: f32, body_h: f32, p: &Palette) -> f32 {
        let cx = ui.cx;
        let s = folder::s;
        let prof = cx.data.get("profiles");
        let active = prof.get("active").and_then(serde_json::Value::as_str).map(str::to_string);
        let names: Vec<String> = crate::widgets::data::list(prof, "names").iter().filter_map(serde_json::Value::as_str).map(str::to_string).collect();
        let mut ly = y;
        if self.v2_scenes.new_open {
            let f = [r[0] + 6.0, ly, r[2] - 12.0, 30.0];
            ui.quad(Quad::new(f[0], f[1], f[2], f[3], p.track).radius(8.0).border(1.0, p.accent));
            ui.edit_line(f, &self.v2_scenes.new_name, s(cx.lang, "Nom de la scène", "Scene name"), Some(&mut self.v2_scenes.new_caret), 13.0);
            let (cb, cancel) = ui.pill_button(if cx.rtl { r[0] } else { r[0] + r[2] }, ly + 46.0, s(cx.lang, "Annuler", "Cancel"), 12.0, !cx.rtl);
            if cancel {
                self.v2_scenes.new_open = false;
                self.v2_scenes.new_name.clear();
            }
            let (ob, ok) = ui.pill_button(if cx.rtl { cb[0] + cb[2] + 8.0 } else { cb[0] - 8.0 }, ly + 46.0, s(cx.lang, "Créer", "Create"), 12.0, !cx.rtl);
            if ok {
                let name = self.v2_scenes.new_name.trim().to_string();
                if !name.is_empty() && !names.iter().any(|n| n.eq_ignore_ascii_case(&name) || scene_name(n, cx.lang).eq_ignore_ascii_case(&name)) {
                    let before = ui.cx.data.get("profiles").get("active").and_then(serde_json::Value::as_str).unwrap_or("").to_string();
                    ui.act(Act::Profile(crate::widgets::act::ProfileOp::New));
                    self.v2_scenes.pending = Some((before, name));
                }
                self.v2_scenes.new_open = false;
                self.v2_scenes.new_name.clear();
            }
            let _ = ob;
            ly += 70.0;
        }
        if let Some((old, name)) = self.v2_scenes.rename.clone() {
            let f = [r[0] + 6.0, ly, r[2] - 12.0, 30.0];
            ui.quad(Quad::new(f[0], f[1], f[2], f[3], p.track).radius(8.0).border(1.0, p.accent));
            ui.edit_line(f, &name, &old, Some(&mut self.v2_scenes.rename_caret), 13.0);
            let (cb, cancel) = ui.pill_button(if cx.rtl { r[0] } else { r[0] + r[2] }, ly + 46.0, s(cx.lang, "Annuler", "Cancel"), 12.0, !cx.rtl);
            let (_, ok) = ui.pill_button(if cx.rtl { cb[0] + cb[2] + 8.0 } else { cb[0] - 8.0 }, ly + 46.0, s(cx.lang, "Enregistrer", "Save"), 12.0, !cx.rtl);
            if cancel {
                self.v2_scenes.rename = None;
            } else if ok {
                let name = name.trim().to_string();
                self.v2_scenes.rename = None;
                if !name.is_empty() && name != old && name != scene_name(&old, cx.lang) && !names.iter().any(|n| n.eq_ignore_ascii_case(&name) || scene_name(n, cx.lang).eq_ignore_ascii_case(&name)) {
                    ui.act(Act::Profile(crate::widgets::act::ProfileOp::Rename(old.clone(), name)));
                }
            }
            ly += 70.0;
        }
        if names.is_empty() {
            let (_, edit) = ui.pill_button(if cx.rtl { r[0] } else { r[0] + r[2] }, ly + 20.0, s(cx.lang, "Modifier la disposition", "Edit layout"), 12.0, !cx.rtl);
            if edit {
                self.v2_scenes.open = false;
                self.editing = true;
                ui.moving = true;
            }
            ly += 54.0;
        }
        let row_h = 42.0;
        let hint_y = y + body_h - 16.0;
        let add_y = y + body_h - 48.0;
        let view_h = (add_y - 12.0 - ly).max(40.0);
        let view = [r[0], ly, r[2], view_h];
        let content = names.len() as f32 * row_h;
        ui.scroll(0xF02A, view, content, |ui, off| {
            let mut ry = ly - off;
            for name in &names {
                let row = [r[0], ry, r[2], row_h - 4.0];
                let cy = ry + (row_h - 4.0) / 2.0;
                let is_active = active.as_deref() == Some(name.as_str());
                let bar_open = self.v2_scenes.bar.as_deref() == Some(name.as_str());
                // A click anywhere else puts the Rename / Delete chips away.
                if bar_open && matches!(ui.input.release, Some((x, y, Button::Left)) if ui.enabled && !inside(row, (x, y))) {
                    self.v2_scenes.bar = None;
                    self.v2_scenes.del_armed = false;
                }
                if ui.hovered(row) {
                    ui.quad(Quad::new(row[0], row[1], row[2], row[3], p.hover).radius(10.0));
                }
                if is_active {
                    ui.quad(Quad::new(row[0], row[1], row[2], row[3], p.accent_soft).radius(10.0).border(1.5, p.accent));
                }
                // Chips live inside the row, right-aligned before the ⋯ / close button.
                let dots = [ui.at(r, r[2] - 32.0, 26.0), cy - 12.0, 26.0, 24.0];
                let mut edge = if cx.rtl { dots[0] + dots[2] + 8.0 } else { dots[0] - 8.0 };
                let mut edit_hit = false;
                let mut rename_hit = false;
                let mut delete_hit = false;
                let mut close_hit = false;
                if is_active && !bar_open {
                    let label = s(cx.lang, "Modifier la disposition", "Edit layout");
                    let w = ui.measure(label, 11.0, 500) + 34.0;
                    let cb = [if cx.rtl { edge } else { edge - w }, cy - 12.0, w, 24.0];
                    ui.quad(Quad::new(cb[0], cb[1], cb[2], cb[3], p.panel).radius(8.0).border(1.0, p.border));
                    ui.glyph('\u{E70F}', 10.0, ui.at(cb, 8.0, 12.0) + 6.0, cy, p.text);
                    let lw = cb[2] - 28.0;
                    ui.label(label, 11.0, 500, ui.at(cb, 22.0, lw), lw, cy, Align::Start, p.text);
                    edit_hit = ui.clicked(cb);
                    edge = if cx.rtl { cb[0] + cb[2] + 8.0 } else { cb[0] - 8.0 };
                }
                if bar_open {
                    let xbtn = [dots[0], dots[1], dots[2], dots[3]];
                    close_hit = close_button(ui, xbtn);
                    let del_label = s(cx.lang,
                        if self.v2_scenes.del_armed { "Oui, supprimer" } else { "Supprimer" },
                        if self.v2_scenes.del_armed { "Yes, delete" } else { "Delete" });
                    let dw = ui.measure(del_label, 11.0, 500) + 34.0;
                    let del = [if cx.rtl { edge } else { edge - dw }, cy - 12.0, dw, 24.0];
                    ui.quad(Quad::new(del[0], del[1], del[2], del[3], [0.0; 4]).radius(8.0).border(1.0, with_alpha(RED, if self.v2_scenes.del_armed { 0.9 } else { 0.5 })));
                    ui.glyph(glyph::DELETE, 10.0, ui.at(del, 8.0, 12.0) + 6.0, cy, with_alpha(RED, 0.9));
                    ui.label(del_label, 11.0, 500, ui.at(del, 22.0, dw - 28.0), dw - 28.0, cy, Align::Start, p.text);
                    delete_hit = ui.clicked(del);
                    edge = if cx.rtl { del[0] + del[2] + 8.0 } else { del[0] - 8.0 };
                    let ren_label = s(cx.lang, "Renommer", "Rename");
                    let rw = ui.measure(ren_label, 11.0, 500) + 34.0;
                    let ren = [if cx.rtl { edge } else { edge - rw }, cy - 12.0, rw, 24.0];
                    ui.quad(Quad::new(ren[0], ren[1], ren[2], ren[3], p.panel).radius(8.0).border(1.0, p.border));
                    ui.glyph('\u{E70F}', 10.0, ui.at(ren, 8.0, 12.0) + 6.0, cy, p.text);
                    ui.label(ren_label, 11.0, 500, ui.at(ren, 22.0, rw - 28.0), rw - 28.0, cy, Align::Start, p.text);
                    rename_hit = ui.clicked(ren);
                    edge = if cx.rtl { ren[0] + ren[2] + 8.0 } else { ren[0] - 8.0 };
                }
                let dots_hit = if bar_open { false } else { ui.icon_button(dots, '\u{22EF}', 12.0, p.muted, None) };
                // From the reading start (after the check mark) to the nearest chip.
                let lead = 12.0 + if is_active { 20.0 } else { 0.0 };
                let name_w = if cx.rtl { r[0] + r[2] - lead - edge } else { edge - r[0] - lead }.max(40.0);
                let name_x = if cx.rtl { edge } else { r[0] + lead };
                if is_active {
                    let cx_check = if cx.rtl { r[0] + r[2] - 20.0 } else { r[0] + 20.0 };
                    ui.glyph(glyph::CHECK, 11.0, cx_check, cy, p.accent);
                }
                ui.label(&scene_name(name, cx.lang), 13.0, 600, name_x, name_w, cy, Align::Start, p.text);
                if edit_hit {
                    self.v2_scenes.open = false;
                    self.editing = true;
                    ui.moving = true;
                } else if close_hit {
                    self.v2_scenes.bar = None;
                    self.v2_scenes.del_armed = false;
                } else if rename_hit {
                    self.v2_scenes.bar = None;
                    self.v2_scenes.rename_caret = Caret::default();
                    self.v2_scenes.rename = Some((name.clone(), scene_name(name, cx.lang)));
                } else if delete_hit {
                    if self.v2_scenes.del_armed {
                        ui.act(Act::Profile(crate::widgets::act::ProfileOp::Delete(name.clone())));
                        self.v2_scenes.bar = None;
                        self.v2_scenes.del_armed = false;
                    } else {
                        self.v2_scenes.del_armed = true;
                    }
                } else if dots_hit {
                    self.v2_scenes.bar = if bar_open { None } else { Some(name.clone()) };
                    self.v2_scenes.del_armed = false;
                } else if !is_active && !bar_open && ui.clicked(row) && !inside(dots, ui.input.cursor) {
                    ui.act(Act::Profile(crate::widgets::act::ProfileOp::Switch(name.clone())));
                }
                ry += row_h;
            }
        });
        let (_, add) = ui.pill_button(if cx.rtl { r[0] + r[2] } else { r[0] }, add_y, s(cx.lang, "+ Nouvelle scène", "+ New scene"), 12.0, cx.rtl);
        if add {
            self.v2_scenes.new_open = true;
            self.v2_scenes.new_name.clear();
            self.v2_scenes.new_caret = Caret::default();
        }
        ui.label(s(cx.lang, "Changer de scène remplace aussi la disposition de la barre et les applications épinglées",
            "Switching also changes the dock layout and pinned apps"), 11.0, 400, r[0] + 4.0, r[2] - 8.0, hint_y, Align::Start, p.muted);
        body_h
    }

    /// Back icon + title for a v2 secondary page. The back button calls the same `v2_back` transition as Esc,
    /// directly and in this frame (no synthetic key event, no one-frame delay).
    fn back_header(&mut self, ui: &mut Ui, r: [f32; 4], y: f32, title: &str, p: &Palette) -> f32 {
        let cx = ui.cx;
        let cy = y + 14.0;
        let g = if cx.rtl { glyph::CHEVRON_RIGHT } else { glyph::CHEVRON_LEFT };
        let back = [ui.at(r, 0.0, 28.0), cy - 14.0, 28.0, 28.0];
        let fill = if ui.hovered(back) { theme::mix_oklch(p.track, p.text, 0.16) } else { p.track };
        surface(ui, back, 9.0, fill, p.border, 2.0);
        if ui.icon_button(back, g, 12.0, p.text, None) {
            self.v2_back(ui);
        }
        let tw = r[2] - 48.0;
        ui.label(title, 13.0, 600, ui.at(r, 36.0, tw), tw, cy, Align::Start, p.text);
        super::frame().head_h + super::frame().head_gap
    }

    /// Home tabs: `Pinned | Modes` and `All apps ›`. No `+` new-folder button in v2.
    fn home_tabs(&mut self, ui: &mut Ui, r: [f32; 4], y: f32, p: &Palette) -> f32 {
        let cx = ui.cx;
        let s = folder::s;
        let cy = y + 14.0;
        let pinned_text = cx.t("sysmenu.pinned");
        let seg = (ui.measure(pinned_text, 12.0, 600).max(ui.measure("Modes", 12.0, 600)) + 28.0).max(80.0);
        let modes_on = self.modes.is_open();
        let target = if modes_on { 1.0 } else { 0.0 };
        let now = Instant::now();
        let (mut x, mut vel) = match self.v2_tab {
            Some((x, vel, at)) if !crate::motion::reduced() => crate::hover::spring_step(x, vel, target, 22.0, (now - at).as_secs_f32().min(0.05)),
            _ => (target, 0.0),
        };
        if (x - target).abs() > 0.004 || vel.abs() > 0.05 {
            ui.moving = true;
        } else {
            (x, vel) = (target, 0.0);
        }
        self.v2_tab = Some((x, vel, now));
        let track = [ui.at(r, 0.0, 2.0 * seg + 4.0), cy - 15.0, 2.0 * seg + 4.0, 30.0];
        let tc = tint(&cx.theme, p.track);
        ui.quad(Quad::new(track[0], track[1], track[2], track[3], tc).radius(15.0).border(1.0, [1.0, 1.0, 1.0, 0.1]));
        let thumb = [ui.at(r, 2.0 + x * seg, seg), cy - 13.0, seg, 26.0];
        ui.quad(Quad::new(thumb[0], thumb[1] + 2.0, thumb[2], thumb[3], [0.0, 0.0, 0.0, 0.3]).radius(13.0).soft(6.0));
        let hi = tint(&cx.theme, p.hover);
        ui.quad(rim(Quad::new(thumb[0], thumb[1], thumb[2], thumb[3], hi).radius(13.0), [[1.0, 1.0, 1.0, hi[3] * 1.4], hi, [1.0, 1.0, 1.0, hi[3] * 0.6]], 1.0));
        let pinned_r = [ui.at(r, 2.0, seg), cy - 13.0, seg, 26.0];
        let modes_r = [ui.at(r, 2.0 + seg, seg), cy - 13.0, seg, 26.0];
        ui.label(pinned_text, 12.0, 600, pinned_r[0], pinned_r[2], cy, Align::Center, if modes_on { p.muted } else { p.text });
        ui.label("Modes", 12.0, 600, modes_r[0], modes_r[2], cy, Align::Center, if modes_on { p.text } else { p.muted });
        if ui.clicked(pinned_r) && self.modes.is_open() {
            self.modes.close(ui);
            ui.moving = true;
        }
        if ui.clicked(modes_r) && !self.modes.is_open() {
            self.modes.open_list(ui);
            ui.moving = true;
        }
        if modes_on {
            let label = s(cx.lang, "Nouveau mode", "New mode");
            let (_, go) = ui.pill_button(if cx.rtl { r[0] } else { r[0] + r[2] }, cy, &label, 12.0, !cx.rtl);
            if go {
                self.modes.new_mode(ui);
            }
        } else {
            let label = format!("{} ›", tr(cx.lang, Text::AllApps));
            let (_, go) = ui.pill_button(if cx.rtl { r[0] } else { r[0] + r[2] }, cy, &label, 12.0, !cx.rtl);
            if go {
                self.all_apps = true;
                self.letters_open = false;
                self.jump = None;
                self.jump_snap = None;
                ui.input.scroll.remove(&ui.id(2));
                ui.moving = true;
            }
        }
        super::frame().head_h + super::frame().head_gap
    }

    /// v2 entry point. The old menu's `flyout` returns immediately when `v2` is set.
    pub(super) fn flyout_v2(&mut self, ui: &mut Ui, r: [f32; 4]) -> f32 {
        if SHOW_ALL.swap(false, Ordering::Relaxed) {
            self.all_apps = true;
            self.letters_open = false;
        }
        self.sync(ui.cx);
        self.prune(ui);
        self.modes.sync(ui);
        self.v2_finish_new(ui);
        self.v2_hint = None;
        let m = self.v2_layout();
        let f = super::frame();
        let cx = ui.cx;
        let p = palette(&cx.theme);
        // One Escape per frame, consumed by the innermost v2-owned layer before the shared key chain.
        // An open Modes page owns the keyboard, as in the default menu (its own `keys` runs in `v2_page`):
        // otherwise a mode's name or app search is typed into the search box.
        let modes_keys = self.modes.is_open() && !self.v2_gear && self.v2_menu.is_none();
        if !modes_keys {
            self.v2_back_step(ui);
            self.v2_scenes_keys(ui);
            self.keys(ui);
        }
        // Preserve the flyout's original input permission: the popover may answer input only when the flyout does.
        let input_ok = ui.enabled;
        card_glass(ui, r, m.content_h);
        let pairing = self.v2_menu.as_ref().is_some_and(|m| m.pair.is_some());
        // While « Make folder with… » waits for its second app, the grid must answer the click.
        let blocked = (self.v2_gear || (self.v2_menu.is_some() && !pairing)) && input_ok;
        if blocked {
            ui.enabled = false;
        }
        let mut y = r[1];
        // Search pill (present on every view, including Modes).
        ui.quad(Quad::new(r[0], y, r[2], f.search_h, p.track).radius(f.search_h / 2.0).border(1.0, p.border));
        ui.glyph(glyph::SEARCH, 14.0, ui.at(r, 18.0, 14.0) + 7.0, y + f.search_h / 2.0, p.muted);
        ui.edit_line(
            [ui.at(r, 42.0, r[2] - 60.0), y, r[2] - 60.0, f.search_h],
            &self.query,
            cx.t("sysmenu.searchPlaceholder"),
            if self.renaming.is_none() && self.adding != Some(Adding::Site) && !self.modes.is_open() { Some(&mut self.caret) } else { None },
            14.0,
        );
        y += f.search_h + f.search_gap;
        let (cmds, grid, searching) = self.results(cx);
        // Not the resting selection (always the first cell): only one the arrow keys or typing moved.
        self.v2_kbd_cell = if self.picked { self.pick(cx, &cmds, &grid).and_then(|i| i.checked_sub(cmds.len())) } else { None };
        // V13 keeps the Pinned / Modes tab row (and its + New mode / All apps › pill) on both home views;
        // only the body and quick row differ.
        let tabs = self.query.is_empty() && self.radio_list.is_none() && self.picking.is_none() && !self.all_apps && !self.v2_scenes.open;
        let home = tabs && !self.modes.is_open();
        y += if tabs {
            self.home_tabs(ui, r, y, &p)
        } else {
            let title = if self.v2_scenes.open {
                folder::s(cx.lang, "Scènes", "Scenes").to_string()
            } else if let Some(i) = self.radio_list {
                cx.t(if i == 0 { "sysmenu.wifi" } else { "sysmenu.bluetooth" }).to_string()
            } else if self.picking.is_some() {
                folder::s(cx.lang, "Choisir une fonction", "Choose a shortcut").to_string()
            } else if self.all_apps && !searching {
                tr(cx.lang, Text::AllApps).to_string()
            } else {
                cx.t("sysmenu.results").to_string()
            };
            let head = self.back_header(ui, r, y, &title, &p);
            // « Run as administrator » for the selected result, as the default menu's header has it.
            if searching && !self.v2_scenes.open {
                let app = self.pick(cx, &cmds, &grid).and_then(|i| i.checked_sub(cmds.len())).and_then(|i| grid.get(i));
                if let Some(super::Item::App(app, _)) = app {
                    if search::can_elevate(&app.target) && search::admin_button(ui, r, y + 14.0) {
                        ui.act(Act::RunAsAdmin(app.target.clone()));
                        self.query.clear();
                        ui.close_flyout = true;
                    }
                }
            }
            head
        };
        debug_assert!((y - r[1] - m.body_y).abs() < 0.01);
        let grid_top = y;
        // A page fades in when it replaces another (not on opening the menu, nor while typing).
        let page: u8 = if self.modes.is_open() {
            1
        } else if self.v2_scenes.open {
            2
        } else if self.picking.is_some() {
            3
        } else if let Some(i) = self.radio_list {
            4 + i as u8
        } else if searching {
            6
        } else if self.all_apps {
            7
        } else {
            0
        };
        let now = Instant::now();
        let since = match self.v2_page {
            Some((shown, since)) if shown == page => since,
            Some(_) => Some(now),
            None => None,
        };
        self.v2_page = Some((page, since));
        let body = ui.mark();
        if self.modes.is_open() {
            self.modes.v2_page(ui, r, y, m.body_h);
        } else if self.v2_scenes.open {
            self.v2_scenes_page(ui, r, y, m.body_h, &p);
        } else if let Some(slot) = self.picking {
            self.picker(ui, r, y, slot);
        } else if let Some(i) = self.radio_list {
            let on = self.radio(cx, i);
            system::radio_list(ui, r, y, i, on);
        } else if self.all_apps && !searching {
            self.all_list(ui, r, y, m.body_h);
        } else if !home {
            self.v2_results_body(ui, r, y, m.body_h, &cmds, &grid, searching, &p);
        } else {
            self.v2_grid_with_drag(ui, r, y, &m, &grid, &p);
            y = r[1] + m.quick_y;
            self.v2_quick_row(ui, r, y);
        }
        if let Some(p) = entering(since, now, 215.0) {
            ui.reveal(body, [r[0] - 12.0, grid_top, r[2] + 24.0, m.footer_y - (grid_top - r[1])], p);
            ui.moving = true;
        }
        let footer_y = r[1] + m.footer_y;
        self.v2_footer_band(ui, r, footer_y, &p);
        // Restore the exact original permission, never an unconditional `true`.
        ui.enabled = input_ok;
        let pop_area = [r[0], grid_top, r[2], m.footer_y - (grid_top - r[1])];
        let popover = self.v2_gear || self.v2_menu.as_ref().is_some_and(|m| m.pair.is_none());
        self.v2_pop_since = popover.then(|| self.v2_pop_since.unwrap_or(now));
        let card = ui.mark();
        if self.v2_gear {
            self.v2_draw_gear(ui, r, footer_y, &p);
        } else if self.v2_menu.as_ref().is_some_and(|m| m.pair.is_none()) {
            self.v2_draw_menu(ui, pop_area, &p);
        } else if pairing && input_ok && matches!(ui.input.release, Some((_, _, Button::Left))) && self.v2_menu.as_ref().is_some_and(|m| m.pair.is_some()) {
            // The click did not land on an app: give the pairing up.
            self.v2_menu = None;
        }
        if let Some(e) = entering(self.v2_pop_since, now, 160.0) {
            ui.reveal(card, [r[0] - 40.0, r[1] - 40.0, r[2] + 80.0, m.content_h + 80.0], 0.35 + 0.65 * e);
            ui.moving = true;
        }
        m.content_h
    }

    /// Search results / commands body shared by home search and the v2 search page.
    fn v2_results_body(&mut self, ui: &mut Ui, r: [f32; 4], y: f32, body_h: f32, cmds: &[search::Item], grid: &[super::Item], searching: bool, p: &Palette) -> f32 {
        let cx = ui.cx;
        let pick = self.pick(cx, cmds, grid);
        let mut clicked = None;
        for (i, cmd) in cmds.iter().enumerate() {
            if self.cmds.draw_item(ui, cmd, [r[0], y + i as f32 * CMD_H, r[2], CMD_H - 2.0], pick == Some(i)) {
                clicked = Some(i);
            }
        }
        if let Some(i) = clicked {
            self.select(i);
            self.run_command(ui, &cmds[i]);
        }
        let taken = cmds.len().div_ceil(2) as f32 * CELL_H;
        let area = ((body_h - taken) / CELL_H).floor().max(0.0) * CELL_H;
        let gy = y + taken;
        if grid.is_empty() && cmds.is_empty() {
            let msg = if searching && text(cx.data.get("search"), "query") == self.query { cx.t("search.noResults") } else { "" };
            ui.wrapped(msg, 12.0, 400, r[0] + 40.0, r[2] - 80.0, gy + area / 2.0 - 16.0, 16.0, p.muted);
        }
        self.v2_cells(ui, r, gy, grid, (area / CELL_H) as usize, p);
        y + body_h
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{DockWidget, WIDTH};
    use crate::ui::theme::{contrast, theme};
    use crate::widgets::{Data, FLYOUT_MAX_H, FLYOUT_PAD};

    #[test]
    fn t01_switch_is_opt_in() {
        // The default field is the old menu; tests set the field directly.
        assert!(!StartMenu::default().v2);
        // Whatever the shell holds, a test build builds the default menu.
        assert!(!enabled());
    }

    #[test]
    fn t17_main_text_contrast_and_accent_follow_the_theme() {
        for (id, accent) in [("cobalt", "#0A84FF"), ("frost", "#0A84FF"), ("old-beige", "#FF0000"), ("teal", "#2BB39A")] {
            let t = theme(id, accent);
            let p = palette(&t);
            assert!(contrast(p.text, p.panel) >= 4.5, "{id}: text contrast {}", contrast(p.text, p.panel));
            assert_eq!(p.accent, t.accent, "{id}: accent comes from the theme");
            assert_ne!(p.accent_soft, p.track, "{id}: accent tint is derived");
        }
    }

    struct Fixed;
    impl crate::dock::Measure for Fixed {
        fn measure(&mut self, _: &str, _: lucent_render::TextStyle) -> [f32; 2] {
            [40.0, 16.0]
        }
        fn has_icons(&self) -> bool {
            true
        }
    }

    fn data_with_pins(n: usize) -> Data {
        let mut data = Data::default();
        let pins: Vec<serde_json::Value> = (0..n).map(|i| serde_json::json!({ "name": format!("App {i}"), "path": format!("C:\\app{i}.exe") })).collect();
        data.apply("dock:pins", serde_json::Value::Array(pins));
        let nets: Vec<serde_json::Value> = (0..40).map(|i| serde_json::json!({ "name": format!("Net {i}"), "ssid": format!("Net {i}"), "id": format!("{i}") })).collect();
        data.apply("wifi", nets.clone().into());
        data.apply("bluetooth", nets.into());
        data.apply("apps:all", serde_json::json!([{ "name": "A", "path": "a.lnk" }]).into());
        data.apply("profiles", serde_json::json!({ "active": "Scene 1", "names": ["Scene 1", "Scene 2"] }).into());
        data
    }

    struct Fixture {
        settings: lucent_core::storage::settings::Settings,
        theme: Theme,
        size: crate::ui::theme::Size,
        icons: crate::ui::icons::Layers,
        pictures: crate::ui::icons::Pictures,
    }

    impl Fixture {
        fn new() -> Self {
            Self {
                settings: Default::default(),
                theme: theme("dark", ""),
                size: crate::ui::theme::size("medium"),
                icons: Default::default(),
                pictures: Default::default(),
            }
        }
        fn cx<'a>(&'a self, data: &'a crate::widgets::Data) -> crate::widgets::Cx<'a> {
            self.cx_lang(data, lucent_core::i18n::Lang::En)
        }
        fn cx_lang<'a>(&'a self, data: &'a crate::widgets::Data, lang: lucent_core::i18n::Lang) -> crate::widgets::Cx<'a> {
            crate::widgets::Cx {
                data,
                settings: &self.settings,
                theme: &self.theme,
                size: &self.size,
                lang,
                rtl: lang.is_rtl(),
                now: chrono::Local::now(),
                instance: "start",
                card_radius: 14.0,
                icons: &self.icons,
                pictures: &self.pictures,
            }
        }
    }

    fn cx_for<'a>(fx: &'a Fixture, lang: lucent_core::i18n::Lang, data: &'a Data) -> Cx<'a> {
        fx.cx_lang(data, lang)
    }

    fn flyout(m: &mut StartMenu, cx: &Cx, r: [f32; 4], mut input: crate::widgets::ui::Input) -> (crate::ui::paint::Painter, Vec<Act>) {
        let mut p = crate::ui::paint::Painter::new(1.0, (700.0, 900.0));
        let mut acts = Vec::new();
        let mut fixed = Fixed;
        m.flyout(&mut Ui::new(&mut p, &mut fixed, &mut input, &mut acts, cx, 1.0), r);
        (p, acts)
    }

    /// FIX-01 / FIX-02: one frame size across all major views, at every scale and pin count.
    #[test]
    fn t03_v2_views_fit_the_card() {
        for (size_id, lang) in [("medium", lucent_core::i18n::Lang::En), ("large", lucent_core::i18n::Lang::Fr), ("xs", lucent_core::i18n::Lang::Ar)] {
            let mut fx = Fixture::new();
            fx.size = crate::ui::theme::size(size_id);
            for pins in [3, 15] {
                let data = data_with_pins(pins);
                let cx = cx_for(&fx, lang, &data);
                let expected = super::super::frame().content_h();
                let states: Vec<(&str, StartMenu)> = vec![
                    ("home", StartMenu { v2: true, ..Default::default() }),
                    ("all apps", StartMenu { v2: true, all_apps: true, ..Default::default() }),
                    ("search", StartMenu { v2: true, query: "a".into(), ..Default::default() }),
                    ("wifi", StartMenu { v2: true, radio_list: Some(0), ..Default::default() }),
                    ("bluetooth", StartMenu { v2: true, radio_list: Some(1), ..Default::default() }),
                    ("editing", StartMenu { v2: true, editing: true, ..Default::default() }),
                    ("editing reset", StartMenu { v2: true, editing: true, reset_armed: true, ..Default::default() }),
                    ("gear", StartMenu { v2: true, v2_gear: true, ..Default::default() }),
                    ("scenes", StartMenu { v2: true, v2_scenes: Scenes { open: true, ..Default::default() }, ..Default::default() }),
                    ("popover", StartMenu { v2: true, v2_menu: Some(Menu::app(app("A", "C:\\a.exe"), [30.0, 130.0, 80.0, 80.0])), ..Default::default() }),
                    ("modes", StartMenu { v2: true, ..Default::default() }),
                    ("picker", StartMenu { v2: true, picking: Some(0), ..Default::default() }),
                ];
                for (name, mut m) in states {
                    if name == "modes" {
                        let mut fixed = Fixed;
                        let mut p = crate::ui::paint::Painter::new(1.0, (700.0, 900.0));
                        let mut input = crate::widgets::ui::Input::default();
                        let mut acts = Vec::new();
                        m.modes.open_list(&mut Ui::new(&mut p, &mut fixed, &mut input, &mut acts, &cx, 1.0));
                    }
                    let r = [20.0, 20.0, WIDTH - 2.0 * FLYOUT_PAD, FLYOUT_MAX_H];
                    let mut input = crate::widgets::ui::Input { cursor: (-9.0, -9.0), ..Default::default() };
                    let mut p = crate::ui::paint::Painter::new(1.0, (700.0, 900.0));
                    let mut acts = Vec::new();
                    let mut fixed = Fixed;
                    let used = m.flyout(&mut Ui::new(&mut p, &mut fixed, &mut input, &mut acts, &cx, 1.0), r);
                    let layout = m.v2_layout();
                    // Same configuration, same original Pinned home height (v1 is the frame reference).
                    let mut v1 = StartMenu::default();
                    let mut p1 = crate::ui::paint::Painter::new(1.0, (700.0, 900.0));
                    let mut i1 = crate::widgets::ui::Input { cursor: (-9.0, -9.0), ..Default::default() };
                    let mut a1 = Vec::new();
                    let mut f1 = Fixed;
                    let v1_h = v1.flyout(&mut Ui::new(&mut p1, &mut f1, &mut i1, &mut a1, &cx, 1.0), r);
                    assert_eq!(v1_h, expected, "{size_id}, {pins} pins: original home frame");
                    assert_eq!(used, v1_h, "{size_id}, {pins} pins, {name}: v2 matches original frame");
                    assert_eq!(layout.content_h, expected, "{size_id}, {pins} pins, {name}: derived layout");
                    assert!(used + 2.0 * FLYOUT_PAD <= FLYOUT_MAX_H, "{size_id}, {name}: {used} is cut off");
                }
            }
        }
    }

    /// FIX-03: hovering the three-dot button across frames never changes its rect or makes it disappear.
    #[test]
    fn t03_dots_hover_is_stable_across_frames() {
        let fx = Fixture::new();
        let mut data = data_with_pins(3);
        data.apply("dock:pins", serde_json::json!([
            { "name": "A", "path": "C:\\a.exe" },
            { "name": "B", "path": "C:\\b.exe" },
            { "name": "C", "path": "C:\\c.exe" },
        ]).into());
        let cx = fx.cx(&data);
        let r = [20.0, 20.0, WIDTH - 2.0 * FLYOUT_PAD, FLYOUT_MAX_H];
        let mut m = StartMenu { v2: true, ..Default::default() };
        let layout = m.v2_layout();
        let cell = [r[0], r[1] + layout.body_y, r[2] / COLS as f32 - 4.0, CELL_H - 4.0];
        let d = dots_rect(&Ui::new(
            &mut crate::ui::paint::Painter::new(1.0, (700.0, 900.0)),
            &mut Fixed, &mut crate::widgets::ui::Input::default(), &mut Vec::new(), &cx, 1.0,
        ), cell);
        let mut seen = Vec::new();
        for _ in 0..6 {
            let (p, acts) = flyout(&mut m, &cx, r, crate::widgets::ui::Input { cursor: (d[0] + d[2] / 2.0, d[1] + d[3] / 2.0), ..Default::default() });
            assert!(!acts.iter().any(|a| matches!(a, Act::Launch(..))), "hover never launches");
            let dots_quads: Vec<[f32; 4]> = p.quads.iter()
                .filter(|q| (q.rect[2] - d[2]).abs() < 0.01 && (q.rect[3] - d[3]).abs() < 0.01 && (q.shape[0] - 10.0).abs() < 0.01 && q.shape[1] > 0.0)
                .map(|q| q.rect)
                .collect();
            assert_eq!(dots_quads.len(), 1, "exactly one stable three-dot button is drawn");
            assert_eq!(dots_quads[0], d);
            seen.push(dots_quads[0]);
        }
        assert!(seen.iter().all(|x| *x == seen[0]));
        assert!(d[0] > cell[0] && d[0] + d[2] < cell[0] + cell[2], "dots stay strictly inside the card");
    }

    /// FIX-03: clicking the three-dot button (or right-clicking it) opens only the shared menu, never an app.
    #[test]
    fn t03_dots_click_opens_menu_only() {
        let fx = Fixture::new();
        let mut data = data_with_pins(3);
        data.apply("dock:pins", serde_json::json!([{ "name": "A", "path": "C:\\a.exe" }]).into());
        let cx = fx.cx(&data);
        let r = [20.0, 20.0, WIDTH - 2.0 * FLYOUT_PAD, FLYOUT_MAX_H];
        let mut m = StartMenu { v2: true, ..Default::default() };
        let layout = m.v2_layout();
        let cell = [r[0], r[1] + layout.body_y, r[2] / COLS as f32 - 4.0, CELL_H - 4.0];
        let d = dots_rect(&Ui::new(
            &mut crate::ui::paint::Painter::new(1.0, (700.0, 900.0)),
            &mut Fixed, &mut crate::widgets::ui::Input::default(), &mut Vec::new(), &cx, 1.0,
        ), cell);
        for (x, y) in [(d[0] + d[2] / 2.0, d[1] + d[3] / 2.0), (d[0] + 2.0, d[1] + 2.0)] {
            let mut m = StartMenu { v2: true, ..Default::default() };
            let mut input = click_at(x, y);
            input.down = false;
            let (_, acts) = flyout(&mut m, &cx, r, input);
            assert!(!acts.iter().any(|a| matches!(a, Act::Launch(..) | Act::Open(..))), "no launch from dots");
            assert!(matches!(m.v2_menu.as_ref().map(|mm| &mm.target), Some(MenuTarget::App(a)) if a.name == "A"));
            assert!(m.drag.is_none(), "dots press never starts a drag");
        }
        let mut input = click_at(d[0] + 10.0, d[1] + 10.0);
        input.release = Some((d[0] + 10.0, d[1] + 10.0, crate::dock::Button::Right));
        let (_, acts) = flyout(&mut m, &cx, r, input);
        assert!(!acts.iter().any(|a| matches!(a, Act::Launch(..))), "right-click on dots never launches");
    }

    /// FIX-04: the baseline drag state machine is wired into v2 (folder merge via centre drop, order save on insertion).
    #[test]
    fn t03_drag_merges_into_folder_and_saves_order() {
        let fx = Fixture::new();
        let mut data = data_with_pins(3);
        data.apply("dock:pins", serde_json::json!([
            { "name": "A", "path": "C:\\a.exe" },
            { "name": "B", "path": "C:\\b.exe" },
            { "name": "C", "path": "C:\\c.exe" },
        ]).into());
        let cx = fx.cx(&data);
        let r = [20.0, 20.0, WIDTH - 2.0 * FLYOUT_PAD, FLYOUT_MAX_H];
        let mut m = StartMenu { v2: true, ..Default::default() };
        let layout = m.v2_layout();
        let cw = r[2] / COLS as f32;
        let cell = |k: usize| [r[0] + k as f32 * cw, r[1] + layout.body_y, cw - 4.0, CELL_H - 4.0];
        let a = cell(0);
        let b = cell(1);
        let press = (a[0] + a[2] / 2.0, a[1] + a[3] / 2.0);
        let target = (b[0] + b[2] / 2.0, b[1] + b[3] / 2.0);
        // Press, move > 6 px to make the drag live, then release at the centre of B to merge into a folder.
        flyout(&mut m, &cx, r, crate::widgets::ui::Input { cursor: press, press_at: Some((press.0, press.1, Button::Left)), press: Some((press.0, press.1, Button::Left)), down: true, ..Default::default() });
        assert!(m.drag.as_ref().is_some_and(|d| !d.live));
        flyout(&mut m, &cx, r, crate::widgets::ui::Input { cursor: target, press_at: Some((press.0, press.1, Button::Left)), down: true, ..Default::default() });
        assert!(m.drag.as_ref().is_some_and(|d| d.live), "drag became live");
        let (_, acts) = flyout(&mut m, &cx, r, crate::widgets::ui::Input { cursor: target, press_at: Some((press.0, press.1, Button::Left)), release: Some((target.0, target.1, Button::Left)), ..Default::default() });
        assert!(m.drag.is_none());
        assert_eq!(m.groups.len(), 1, "dropping on an app centre makes a folder");
        assert_eq!(m.groups[0].apps.len(), 2);
        assert!(acts.iter().any(|a| matches!(a, Act::NoteSave(..))), "the folder is saved");
    }

    /// FIX-06: account, status and operations zones never overlap, including long names, long SSIDs and RTL.
    #[test]
    fn t03_footer_zones_do_not_overlap() {
        let fx = Fixture::new();
        let mut data = data_with_pins(3);
        data.apply("wifi", serde_json::json!([{ "name": "net", "ssid": "A_Very_Long_WiFi_SSID_That_Should_Be_Ellipsized_0000000000000", "connected": true }]).into());
        let r = [20.0, 20.0, WIDTH - 2.0 * FLYOUT_PAD, FLYOUT_MAX_H];
        let mut input = crate::widgets::ui::Input::default();
        for rtl in [false, true] {
            for user in ["tiger", "A_Very_Long_Windows_Account_Name_That_Overflows_The_Footer"] {
                let mut cx = cx_for(&fx, lucent_core::i18n::Lang::En, &data);
                cx.rtl = rtl;
                let mut p = crate::ui::paint::Painter::new(1.0, (700.0, 900.0));
                let mut acts = Vec::new();
                let mut fixed = Fixed;
                let mut u = Ui::new(&mut p, &mut fixed, &mut input, &mut acts, &cx, 1.0);
                let footer_y = r[1] + StartMenu::default().v2_layout().footer_y;
                let z = StartMenu::v2_footer_zones(&cx, r, footer_y, &mut u, user);
                let ops = [z.power[0].min(z.gear[0]), z.status[1], (z.power[0] + z.power[2]).max(z.gear[0] + z.gear[2]) - z.power[0].min(z.gear[0]), 36.0];
                assert!(!StartMenu::overlaps(z.acc, z.status), "account vs status ({rtl}, {})", user.len());
                assert!(!StartMenu::overlaps(z.status, ops), "status vs operations ({rtl}, {})", user.len());
                assert!(!StartMenu::overlaps(z.acc, ops), "account vs operations ({rtl}, {})", user.len());
                assert!(z.status[2] > 40.0, "status keeps usable width");
                assert!(inside(ops, (z.power[0] + z.power[2] / 2.0, z.power[1] + z.power[3] / 2.0)));
                assert!(inside(ops, (z.gear[0] + z.gear[2] / 2.0, z.gear[1] + z.gear[3] / 2.0)));
                assert!(z.power[1] >= footer_y, "power button lives in the footer, not the search bar");
                assert!(z.gear[1] >= footer_y, "settings button lives in the footer, not the search bar");
                assert!(z.acc[1] >= footer_y, "account hit rect lives in the footer");
                // Status text is ellipsized to the measured zone, never drawn over the account or buttons.
                let (shot, _) = flyout(&mut StartMenu { v2: true, ..Default::default() }, &cx, r, crate::widgets::ui::Input::default());
                let status: Vec<_> = shot.texts.iter().filter(|t| t.text.contains("Connected to") || t.text.contains("…")).collect();
                assert_eq!(status.len(), 1, "one status text is drawn");
                assert!(status[0].x >= z.status[0] - 0.5 && status[0].x <= z.status[0] + z.status[2], "status stays in its zone");
            }
        }
    }

    /// FIX-08: the Scenes body (including '+ New scene', the hint and a long list) stays above the footer.
    #[test]
    fn t03_scenes_content_never_enters_footer() {
        let fx = Fixture::new();
        let mut data = crate::widgets::Data::default();
        let names: Vec<String> = (0..40).map(|i| format!("Scene {i}")).collect();
        data.apply("profiles", serde_json::json!({ "active": "Scene 0", "names": names }).into());
        let cx = fx.cx(&data);
        let r = [20.0, 20.0, WIDTH - 2.0 * FLYOUT_PAD, FLYOUT_MAX_H];
        let mut m = StartMenu { v2: true, v2_scenes: Scenes { open: true, new_open: true, bar: Some("Scene 1".into()), ..Default::default() }, ..Default::default() };
        let layout = m.v2_layout();
        let y = r[1] + layout.body_y;
        let footer_y = r[1] + layout.footer_y;
        let (p, _) = flyout(&mut m, &cx, r, crate::widgets::ui::Input { cursor: (-9.0, -9.0), ..Default::default() });
        assert_eq!(y + m.v2_scenes_page(&mut Ui::new(
            &mut crate::ui::paint::Painter::new(1.0, (700.0, 900.0)), &mut Fixed,
            &mut crate::widgets::ui::Input::default(), &mut Vec::new(), &cx, 1.0,
        ), r, y, layout.body_h, &palette(&fx.theme)), footer_y - V2_QUICK_H - 2.0 * V2_QUICK_GAP);
        for t in &p.texts {
            // Scrolled rows may sit below the footer in unclipped coordinates, but their clip rect must end
            // above it; body text that is not clipped must stay above the footer. Footer text starts at/below it.
            if t.clip[3] <= footer_y + 1.0 {
                assert!(t.clip[3] <= footer_y, "clip never enters footer");
            } else if t.y < footer_y {
                assert!(t.y + t.style.size <= footer_y + 12.0, "{} intrudes into footer", t.text);
            }
        }
        assert!(p.texts.iter().any(|t| t.text.contains("Switching also changes")), "bottom hint is present");
        assert!(p.texts.iter().any(|t| t.text.contains("New scene")), "New scene button is present");
    }

    /// FIX-05: no raw i18n key is rendered by the v2 views or its app popover.
    #[test]
    fn t05_no_raw_i18n_keys_in_v2_views() {
        let fx = Fixture::new();
        let mut data = data_with_pins(3);
        data.apply("dock:pins", serde_json::json!([{ "name": "A", "path": "C:\\a.exe" }]).into());
        let cx = fx.cx(&data);
        let r = [20.0, 20.0, WIDTH - 2.0 * FLYOUT_PAD, FLYOUT_MAX_H];
        let a = app("A", "C:\\a.exe");
        let states = [
            StartMenu { v2: true, ..Default::default() },
            StartMenu { v2: true, all_apps: true, ..Default::default() },
            StartMenu { v2: true, v2_scenes: Scenes { open: true, ..Default::default() }, ..Default::default() },
            StartMenu { v2: true, v2_gear: true, ..Default::default() },
            StartMenu { v2: true, v2_menu: Some(Menu::app(a.clone(), [30.0, 130.0, 80.0, 80.0])), ..Default::default() },
            StartMenu { v2: true, v2_menu: Some(Menu::folder(1, [30.0, 130.0, 80.0, 80.0])), groups: vec![super::super::Group { name: "G".into(), apps: vec![a], id: 1 }], ..Default::default() },
        ];
        for (i, mut m) in states.into_iter().enumerate() {
            let (p, _) = flyout(&mut m, &cx, r, crate::widgets::ui::Input { cursor: (-9.0, -9.0), ..Default::default() });
            for t in &p.texts {
                let raw = t.text.split('.').count() >= 2
                    && t.text.chars().all(|c| c.is_ascii_lowercase() || c == '.' || c == '_')
                    && t.text.contains('.');
                assert!(!raw, "state {i} exposes raw i18n key {:?}", t.text);
            }
        }
    }

    #[test]
    fn t04_v2_escape_steps_back_once() {
        let fx = Fixture::new();
        let data = Data::default();
        let cx = fx.cx(&data);
        let r = [20.0, 20.0, WIDTH - 2.0 * FLYOUT_PAD, 600.0];
        let mut m = StartMenu { v2: true, all_apps: true, ..Default::default() };
        let mut p = crate::ui::paint::Painter::new(1.0, (700.0, 900.0));
        let mut input = crate::widgets::ui::Input { keys: vec![KeyIn::Escape], ..Default::default() };
        let (mut acts, mut fixed) = (Vec::new(), Fixed);
        let mut u = Ui::new(&mut p, &mut fixed, &mut input, &mut acts, &cx, 1.0);
        m.flyout(&mut u, r);
        assert!(!m.all_apps);
        assert!(!u.close_flyout, "one Escape steps back, it does not close the menu");
    }

    fn app(name: &str, target: &str) -> App {
        App { name: name.into(), target: target.into(), icon: target.into() }
    }

    #[test]
    fn t13_pair_rejects_self_and_existing_group_member() {
        use super::super::Group;
        let fx = Fixture::new();
        let data = crate::widgets::Data::default();
        let cx = fx.cx(&data);
        let a = app("A", "C:\\a.exe");
        let b = app("B", "C:\\b.exe");
        let c = app("C", "C:\\c.exe");
        let groups = vec![Group { name: "G".into(), apps: vec![a.clone(), b.clone()], id: 1 }];
        let mut m = StartMenu { v2: true, groups: groups.clone(), ..Default::default() };
        let mut p = crate::ui::paint::Painter::new(1.0, (700.0, 900.0));
        let mut input = crate::widgets::ui::Input::default();
        let mut acts = Vec::new();
        let mut fixed = Fixed;
        // Self-pairing and pairing an app already in the same group leave the note untouched.
        for other in [&a, &b] {
            m.v2_menu = Some(Menu { target: MenuTarget::App(a.clone()), anchor: [0.0; 4], at: None, pair: Some(a.clone()), uninstall_armed: false, just_opened: false });
            m.v2_pair_target(&mut Ui::new(&mut p, &mut fixed, &mut input, &mut acts, &cx, 1.0), other);
            assert_eq!(m.groups, groups);
            assert!(acts.is_empty());
        }
        // A valid target creates one folder and saves it.
        m.v2_menu = Some(Menu { target: MenuTarget::App(a.clone()), anchor: [0.0; 4], at: None, pair: Some(a.clone()), uninstall_armed: false, just_opened: false });
        m.v2_pair_target(&mut Ui::new(&mut p, &mut fixed, &mut input, &mut acts, &cx, 1.0), &c);
        assert!(m.groups.iter().any(|g| g.apps.contains(&a) && g.apps.contains(&c)));
        assert!(acts.iter().any(|a| matches!(a, Act::NoteSave(..))));
    }

    #[test]
    fn t22_popover_opens_at_the_pointer_and_stays_inside() {
        let area = [0.0, 100.0, 576.0, 400.0];
        assert_eq!(place_pop([80.0, 140.0], [220.0, 200.0], area, false), [80.0, 140.0, 220.0, 200.0]);
        assert_eq!(place_pop([560.0, 460.0], [220.0, 200.0], area, false), [352.0, 260.0, 220.0, 200.0]);
        assert_eq!(place_pop([300.0, 140.0], [220.0, 200.0], area, true)[0], 80.0);
    }

    #[test]
    fn t23_first_cell_shows_no_dots_until_the_keyboard_moves() {
        let fx = Fixture::new();
        let data = data_with_pins(3);
        let cx = fx.cx(&data);
        let r = [20.0, 20.0, WIDTH - 2.0 * FLYOUT_PAD, FLYOUT_MAX_H];
        let mut m = StartMenu { v2: true, ..Default::default() };
        // Count the button's quad: `Fixed` measures every string 40 px wide, so its "⋯" label is cut to nothing here.
        let dots = |p: &crate::ui::paint::Painter| {
            p.quads.iter().filter(|q| q.rect[2] == 20.0 && q.rect[3] == 20.0 && q.shape[0] == 10.0 && q.shape[1] > 0.0).count()
        };
        let (p, _) = flyout(&mut m, &cx, r, crate::widgets::ui::Input::default());
        assert_eq!(dots(&p), 0);
        m.select(1);
        let (p, _) = flyout(&mut m, &cx, r, crate::widgets::ui::Input::default());
        assert_eq!(dots(&p), 1);
    }

    /// « Make folder with… » through the real click path: the second click must reach the grid.
    #[test]
    fn t24_make_folder_with_two_real_clicks() {
        let fx = Fixture::new();
        let mut data = crate::widgets::Data::default();
        data.apply("dock:pins", serde_json::json!([{ "name": "A", "path": "C:\\a.exe" }, { "name": "B", "path": "C:\\b.exe" }]).into());
        let cx = fx.cx(&data);
        let r = [20.0, 20.0, WIDTH - 2.0 * FLYOUT_PAD, FLYOUT_MAX_H];
        let layout = StartMenu::default().v2_layout();
        let a = app("A", "C:\\a.exe");
        let mut menu = Menu::app(a, [r[0], r[1] + layout.body_y, 92.0, 82.0]);
        menu.pair = Some(app("A", "C:\\a.exe"));
        menu.just_opened = false;
        let mut m = StartMenu { v2: true, v2_menu: Some(menu), ..Default::default() };
        // The second cell of the grid.
        let cw = r[2] / COLS as f32;
        let (_, acts) = flyout(&mut m, &cx, r, click_at(r[0] + cw * 1.5, r[1] + layout.body_y + 40.0));
        assert!(!acts.iter().any(|a| matches!(a, Act::Launch(..))), "pairing never launches");
        assert!(m.groups.iter().any(|g| g.apps.len() == 2), "one folder with both");
        assert!(m.v2_menu.is_none());
    }

    #[test]
    fn t25_click_outside_closes_the_open_folder() {
        use super::super::Group;
        let fx = Fixture::new();
        let mut data = crate::widgets::Data::default();
        data.apply("dock:pins", serde_json::json!([{ "name": "A", "path": "C:\\a.exe" }, { "name": "B", "path": "C:\\b.exe" }]).into());
        let cx = fx.cx(&data);
        let r = [20.0, 20.0, WIDTH - 2.0 * FLYOUT_PAD, FLYOUT_MAX_H];
        let layout = StartMenu::default().v2_layout();
        let mut m = StartMenu {
            v2: true,
            groups: vec![Group { name: "F".into(), apps: vec![app("A", "C:\\a.exe"), app("B", "C:\\b.exe")], id: 1 }],
            fold: Some(0),
            fold_open: true,
            fold_t: 1.0,
            fold_from: [20.0, 120.0, 90.0, CELL_H],
            ..Default::default()
        };
        flyout(&mut m, &cx, r, click_at(r[0] + r[2] - 10.0, r[1] + layout.body_y + layout.grid_h - 10.0));
        assert!(!m.fold_open);
    }

    #[test]
    fn t26_automatic_profile_names_read_as_scenes() {
        let en = lucent_core::i18n::Lang::En;
        assert_eq!(scene_name("Profile 2", en), "Scene 2");
        assert_eq!(scene_name("Work", en), "Work");
        assert_eq!(scene_name("Profile A", en), "Profile A");
    }

    /// A mode's name is typed into the mode, not into the search box.
    #[test]
    fn t27_typing_in_a_mode_edits_the_mode() {
        let fx = Fixture::new();
        let data = data_with_pins(3);
        let cx = fx.cx(&data);
        let r = [20.0, 20.0, WIDTH - 2.0 * FLYOUT_PAD, FLYOUT_MAX_H];
        let mut m = StartMenu { v2: true, ..Default::default() };
        for label in ["Modes", "New mode"] {
            let (p, _) = flyout(&mut m, &cx, r, crate::widgets::ui::Input::default());
            let at = p.texts.iter().rev().find(|t| t.text == label).map(|t| (t.x + 3.0, t.y + 3.0)).expect(label);
            flyout(&mut m, &cx, r, click_at(at.0, at.1));
        }
        let input = crate::widgets::ui::Input { keys: vec![KeyIn::Text("Work".into())], ..Default::default() };
        let (_, acts) = flyout(&mut m, &cx, r, input);
        assert!(m.query.is_empty(), "nothing reached the search box");
        assert!(acts.iter().any(|a| matches!(a, Act::NoteSave(_, t) if t.contains("Work"))), "the name was saved");
    }

    /// The mode's name field and its icon row are on separate rows.
    #[test]
    fn t28_mode_name_does_not_overlap_the_icons() {
        let fx = Fixture::new();
        let data = data_with_pins(3);
        let cx = fx.cx(&data);
        let r = [20.0, 20.0, WIDTH - 2.0 * FLYOUT_PAD, FLYOUT_MAX_H];
        let mut m = StartMenu { v2: true, ..Default::default() };
        for label in ["Modes", "New mode"] {
            let (p, _) = flyout(&mut m, &cx, r, crate::widgets::ui::Input::default());
            let at = p.texts.iter().rev().find(|t| t.text == label).map(|t| (t.x + 3.0, t.y + 3.0)).expect(label);
            flyout(&mut m, &cx, r, click_at(at.0, at.1));
        }
        let (p, _) = flyout(&mut m, &cx, r, crate::widgets::ui::Input::default());
        let y = |label: &str| p.texts.iter().find(|t| t.text == label).map(|t| t.y).expect("drawn");
        assert!(y("Mode icon") - y("Mode 1") > 20.0);
    }

    /// 3.0.32's « Hide » is in the v2 menu for unpinned apps, and only for them.
    #[test]
    fn t29_hide_is_offered_for_unpinned_apps() {
        let fx = Fixture::new();
        let data = crate::widgets::Data::default();
        let cx = fx.cx(&data);
        let m = Menu::app(app("A", "C:\\a.exe"), [0.0; 4]);
        assert!(m.actions(&cx, true).iter().any(|a| a.0 == MenuAction::Hide));
        let mut pinned = crate::widgets::Data::default();
        pinned.apply("dock:pins", serde_json::json!([{ "name": "A", "path": "C:\\a.exe" }]).into());
        let cx = fx.cx(&pinned);
        assert!(!m.actions(&cx, true).iter().any(|a| a.0 == MenuAction::Hide));
    }

    #[test]
    fn t06_shortcut_widths_stay_inside_the_row() {
        let row = 576.0;
        let (radio, slots) = quick_widths(row, 146.0, [0.0; 3]);
        assert_eq!((radio, slots), (210.0, [44.0; 3]));
        for want in [[80.0, 0.0, 0.0], [0.0, 0.0, 400.0], [120.0, 120.0, 0.0]] {
            let (radio, slots) = quick_widths(row, 146.0, want);
            assert!((2.0 * radio + slots.iter().sum::<f32>() + 4.0 * Q_GAP - row).abs() < 0.01);
            assert!(radio >= 145.99, "{radio}");
            assert!(slots.iter().sum::<f32>() - 3.0 * Q_ROUND <= Q_BUDGET + 0.01);
        }
        // No room at all: nothing grows.
        assert_eq!(quick_widths(424.0, 134.0, [90.0, 0.0, 0.0]).1, [44.0; 3]);
    }

    #[test]
    fn t07_shortcut_opens_and_closes_after_its_delay() {
        let t = Instant::now();
        let ms = std::time::Duration::from_millis;
        let mut q = QuickAnim::default();
        assert!(quick_hover(&mut q, Some(1), t));
        assert!(quick_hover(&mut q, Some(1), t + ms(40)));
        assert!(!quick_hover(&mut q, Some(1), t + ms(60)));
        assert_eq!(q.target, Some(1));
        assert!(quick_hover(&mut q, None, t + ms(100)));
        assert_eq!(q.target, Some(1), "a short leave does not close it");
        assert!(!quick_hover(&mut q, None, t + ms(200)));
        assert_eq!(q.target, None);
    }

    #[test]
    fn t19_shortcut_spring_settles_alike_at_60_and_120_hz() {
        let run = |hz: f32| {
            let (mut p, mut v, mut peak) = (0.0_f32, 0.0_f32, 0.0_f32);
            let mut at_100ms = 0.0;
            for i in 1..=(hz as usize) {
                (p, v) = open_step(p, v, 1.0, 1.0 / hz);
                peak = peak.max(p);
                if (i as f32 / hz - 0.1).abs() < 0.5 / hz {
                    at_100ms = p;
                }
            }
            (at_100ms, peak, p)
        };
        let (a, b) = (run(60.0), run(120.0));
        assert!((a.0 - b.0).abs() < 0.02, "{a:?} {b:?}");
        assert!(a.1 > 1.0 && a.1 < 1.08, "a small, bounded overshoot: {a:?}");
        assert!((a.2 - 1.0).abs() < 0.004);
    }

    #[test]
    fn t20_the_drop_stretches_then_arrives() {
        let mut f = [100.0, 0.0, 100.0, 0.0];
        let mut widest = 0.0_f32;
        let mut frames = 0;
        while let Some(next) = flow_step(f, 200.0, 1.0 / 60.0) {
            f = next;
            widest = widest.max((f[0] - f[2]).abs());
            frames += 1;
            assert!(frames < 240, "it must come to rest");
        }
        assert!(widest > 30.0, "head and tail part: {widest}");
    }

    fn click_at(x: f32, y: f32) -> crate::widgets::ui::Input {
        crate::widgets::ui::Input {
            cursor: (x, y),
            press_at: Some((x, y, Button::Left)),
            press: Some((x, y, Button::Left)),
            release: Some((x, y, Button::Left)),
            ..Default::default()
        }
    }

    #[test]
    fn t14_ungroup_returns_apps_without_reducing_pins() {
        use super::super::Group;
        let fx = Fixture::new();
        let mut data = crate::widgets::Data::default();
        let a = app("A", "C:\\a.exe");
        let b = app("B", "C:\\b.exe");
        data.apply("dock:pins", serde_json::json!([{ "name": "A", "path": "C:\\a.exe" }, { "name": "B", "path": "C:\\b.exe" }]).into());
        let cx = fx.cx(&data);
        let mut m = StartMenu {
            v2: true,
            groups: vec![Group { name: "G".into(), apps: vec![a.clone(), b.clone()], id: 1 }],
            v2_menu: Some(Menu::folder(1, [20.0, 100.0, 80.0, 80.0])),
            ..Default::default()
        };
        let area = [20.0, 100.0, WIDTH - 2.0 * FLYOUT_PAD, 300.0];
        let b_pop = m.v2_menu_rect(&cx, area).unwrap();
        let mut p = crate::ui::paint::Painter::new(1.0, (700.0, 900.0));
        let mut input = click_at(b_pop[0] + 40.0, b_pop[1] + V2_POP_PAD + V2_MI_H + V2_MI_H / 2.0);
        let mut acts = Vec::new();
        let mut fixed = Fixed;
        let mut u = Ui::new(&mut p, &mut fixed, &mut input, &mut acts, &cx, 1.0);
        let pal = palette(&fx.theme);
        m.v2_draw_menu(&mut u, area, &pal);
        assert!(m.groups.is_empty(), "ungroup dissolves the folder");
        assert!(acts.iter().any(|a| matches!(a, Act::NoteSave(..))));
        assert_eq!(data.get("dock:pins").as_array().map(Vec::len), Some(2), "pins are unchanged");
    }

    #[test]
    fn t15_uninstall_first_click_does_not_execute() {
        let fx = Fixture::new();
        let data = crate::widgets::Data::default();
        let cx = fx.cx(&data);
        let a = app("A", "C:\\a.exe");
        let area = [20.0, 100.0, WIDTH - 2.0 * FLYOUT_PAD, 300.0];
        let mut m = StartMenu {
            v2: true,
            v2_menu: Some(Menu::app(a.clone(), [20.0, 100.0, 80.0, 80.0])),
            ..Default::default()
        };
        let b = m.v2_menu_rect(&cx, area).unwrap();
        let mut p = crate::ui::paint::Painter::new(1.0, (700.0, 900.0));
        let mut input = click_at(b[0] + 40.0, b[1] + V2_POP_PAD + 5.0 * V2_MI_H + V2_MI_H / 2.0);
        let mut acts = Vec::new();
        let mut fixed = Fixed;
        let pal = palette(&fx.theme);
        let mut u = Ui::new(&mut p, &mut fixed, &mut input, &mut acts, &cx, 1.0);
        m.v2_draw_menu(&mut u, area, &pal);
        assert!(!acts.iter().any(|a| matches!(a, Act::Uninstall(..))), "first click only arms");
        assert!(m.v2_menu.as_ref().is_some_and(|m| m.uninstall_armed));

        let mut input = click_at(b[0] + 40.0, b[1] + V2_POP_PAD + 5.0 * V2_MI_H + V2_MI_H / 2.0);
        let mut u = Ui::new(&mut p, &mut fixed, &mut input, &mut acts, &cx, 1.0);
        m.v2_draw_menu(&mut u, area, &pal);
        assert!(acts.iter().any(|a| matches!(a, Act::Uninstall(..))), "second click executes");
    }

    #[test]
    fn t16_popover_blocks_clicks_behind_it() {
        let fx = Fixture::new();
        let mut data = crate::widgets::Data::default();
        data.apply("dock:pins", serde_json::json!([{ "name": "A", "path": "C:\\a.exe" }]).into());
        let cx = fx.cx(&data);
        let a = app("A", "C:\\a.exe");
        let r = [20.0, 20.0, WIDTH - 2.0 * FLYOUT_PAD, 600.0];
        let cell = [r[0], 128.0, 90.0, 82.0];
        let mut m = StartMenu {
            v2: true,
            v2_menu: Some(Menu::app(a, cell)),
            ..Default::default()
        };
        let b = m.v2_menu_rect(&cx, [r[0], 128.0, r[2], 420.0]).unwrap();
        let mut p = crate::ui::paint::Painter::new(1.0, (700.0, 900.0));
        let mut input = click_at(b[0] + 40.0, b[1] + 30.0);
        let mut acts = Vec::new();
        let mut fixed = Fixed;
        m.flyout(&mut Ui::new(&mut p, &mut fixed, &mut input, &mut acts, &cx, 1.0), r);
        assert!(!acts.iter().any(|a| matches!(a, Act::Launch(..))), "covered grid cell cannot be launched");
    }

    #[test]
    fn t08_hidden_items_absent_from_gear_and_restored_in_edit() {
        let mut fx = Fixture::new();
        fx.settings.start_show_windows_settings = false;
        fx.settings.start_show_discord = false;
        let data = crate::widgets::Data::default();
        let cx = fx.cx(&data);
        let r = [20.0, 20.0, WIDTH - 2.0 * FLYOUT_PAD, 600.0];
        let mut acts = Vec::new();
        let mut fixed = Fixed;
        let pal = palette(&fx.theme);
        let mut m = StartMenu { v2: true, v2_gear: true, v2_gear_just_opened: true, ..Default::default() };
        let mut p = crate::ui::paint::Painter::new(1.0, (700.0, 900.0));
        let area = [r[0], 100.0, r[2], 300.0];
        let footer_y = area[1] + area[3];
        let mut input = crate::widgets::ui::Input::default();
        let mut u = Ui::new(&mut p, &mut fixed, &mut input, &mut acts, &cx, 1.0);
        m.v2_draw_gear(&mut u, r, footer_y, &pal);
        let texts: Vec<&str> = p.texts.iter().map(|t| t.text.as_str()).collect();
        assert!(texts.contains(&"Scenes"), "Scenes is always in ⚙");
        assert!(!texts.iter().any(|t| t.contains("Windows settings") || t.contains("Discord")), "hidden items stay hidden");
        assert!(!texts.iter().any(|t| t.contains('.') && t.len() > 4 && t.chars().all(|c| c.is_ascii_lowercase() || c == '.' || c == '_')), "no raw i18n key in ⚙");
        let mut p = crate::ui::paint::Painter::new(1.0, (700.0, 900.0));
        m.editing = true;
        m.v2_gear_just_opened = true;
        let gear = m.v2_gear_rect(&cx, r, footer_y).unwrap();
        let mut input = click_at(gear[0] + 40.0, gear[1] + V2_POP_PAD + 2.0 * V2_MI_H + V2_MI_H / 2.0);
        let mut u = Ui::new(&mut p, &mut fixed, &mut input, &mut acts, &cx, 1.0);
        m.v2_draw_gear(&mut u, r, footer_y, &pal);
        assert!(acts.iter().any(|a| matches!(a, Act::Flag("winsettings", true))), "Windows settings can be restored in edit mode");
    }

    #[test]
    fn t09_start_footer_order_is_unchanged_by_v2() {
        let fx = Fixture::new();
        let before = fx.settings.start_footer_ids();
        let mut data = crate::widgets::Data::default();
        data.apply("dock:pins", serde_json::json!([{ "name": "A", "path": "C:\\a.exe" }]).into());
        let cx = fx.cx(&data);
        let r = [20.0, 20.0, WIDTH - 2.0 * FLYOUT_PAD, 600.0];
        for m in [
            StartMenu { v2: true, v2_gear: true, ..Default::default() },
            StartMenu { v2: true, editing: true, reset_armed: true, ..Default::default() },
            StartMenu { v2: true, v2_scenes: Scenes { open: true, ..Default::default() }, ..Default::default() },
        ] {
            let mut m = m;
            let mut p = crate::ui::paint::Painter::new(1.0, (700.0, 900.0));
            let mut input = crate::widgets::ui::Input::default();
            let mut acts = Vec::new();
            let mut fixed = Fixed;
            m.flyout(&mut Ui::new(&mut p, &mut fixed, &mut input, &mut acts, &cx, 1.0), r);
        }
        assert_eq!(before, fx.settings.start_footer_ids());
    }

    use crate::widgets::act::ProfileOp;

    #[test]
    fn t10_scenes_ops_and_two_click_delete() {
        let fx = Fixture::new();
        let mut data = crate::widgets::Data::default();
        data.apply("profiles", serde_json::json!({ "active": "S1", "names": ["S1", "S2"] }).into());
        let cx = fx.cx(&data);
        let r = [20.0, 20.0, WIDTH - 2.0 * FLYOUT_PAD, 600.0];
        let m0 = StartMenu { v2: true, ..Default::default() };
        let layout = m0.v2_layout();
        let y = r[1] + layout.body_y;
        let pal = palette(&fx.theme);
        let mut acts = Vec::new();
        let mut fixed = Fixed;
        // Switch S2 by clicking its row.
        let mut m = StartMenu { v2: true, v2_scenes: Scenes { open: true, ..Default::default() }, ..Default::default() };
        let mut p = crate::ui::paint::Painter::new(1.0, (700.0, 900.0));
        let mut input = click_at(r[0] + 60.0, y + 42.0 + 18.0);
        m.v2_scenes_page(&mut Ui::new(&mut p, &mut fixed, &mut input, &mut acts, &cx, 1.0), r, y, layout.body_h, &pal);
        assert!(acts.iter().any(|a| matches!(a, Act::Profile(ProfileOp::Switch(s)) if s == "S2")));
        acts.clear();
        // Delete S1: first click arms, second emits Delete.
        let mut m = StartMenu { v2: true, v2_scenes: Scenes { open: true, bar: Some("S1".into()), ..Default::default() }, ..Default::default() };
        let del_x = r[0] + r[2] - 70.0;
        let del_y = y + 19.0;
        let mut p = crate::ui::paint::Painter::new(1.0, (700.0, 900.0));
        let mut input = click_at(del_x, del_y);
        m.v2_scenes_page(&mut Ui::new(&mut p, &mut fixed, &mut input, &mut acts, &cx, 1.0), r, y, layout.body_h, &pal);
        assert!(m.v2_scenes.del_armed, "first click only arms delete");
        assert!(!acts.iter().any(|a| matches!(a, Act::Profile(ProfileOp::Delete(_)))));
        let mut p = crate::ui::paint::Painter::new(1.0, (700.0, 900.0));
        let mut input = click_at(del_x, del_y);
        m.v2_scenes_page(&mut Ui::new(&mut p, &mut fixed, &mut input, &mut acts, &cx, 1.0), r, y, layout.body_h, &pal);
        assert!(acts.iter().any(|a| matches!(a, Act::Profile(ProfileOp::Delete(s)) if s == "S1")));
    }

    #[test]
    fn t11_new_scene_waits_for_active_and_rejects_duplicate() {
        let fx = Fixture::new();
        let mut data = crate::widgets::Data::default();
        data.apply("profiles", serde_json::json!({ "active": "S1", "names": ["S1"] }).into());
        let cx = fx.cx(&data);
        let mut acts = Vec::new();
        let mut fixed = Fixed;
        let mut p = crate::ui::paint::Painter::new(1.0, (700.0, 900.0));
        let mut input = crate::widgets::ui::Input::default();
        let mut m = StartMenu { v2: true, v2_scenes: Scenes { open: true, new_open: true, new_name: "S1".into(), ..Default::default() }, ..Default::default() };
        m.v2_scenes_keys(&mut Ui::new(&mut p, &mut fixed, &mut input, &mut acts, &cx, 1.0));
        assert!(acts.is_empty(), "duplicate name is rejected without any Act");
        assert!(m.v2_scenes.new_open);

        let mut input = crate::widgets::ui::Input { keys: vec![KeyIn::Enter], ..Default::default() };
        m.v2_scenes.new_name = "New".into();
        m.v2_scenes_keys(&mut Ui::new(&mut p, &mut fixed, &mut input, &mut acts, &cx, 1.0));
        assert!(acts.iter().any(|a| matches!(a, Act::Profile(ProfileOp::New))));
        assert!(!m.editing, "does not enter editing before active is updated");

        m.v2_finish_new(&mut Ui::new(&mut p, &mut fixed, &mut input, &mut acts, &cx, 1.0));
        assert!(!m.editing);
        acts.clear();
        data.apply("profiles", serde_json::json!({ "active": "Profile 2", "names": ["S1", "Profile 2"] }).into());
        let cx = fx.cx(&data);
        let mut u = Ui::new(&mut p, &mut fixed, &mut input, &mut acts, &cx, 1.0);
        m.v2_finish_new(&mut u);
        assert!(acts.iter().any(|a| matches!(a, Act::Profile(ProfileOp::Rename(o, n)) if o == "Profile 2" && n == "New")));
        assert!(m.editing);
    }

    #[test]
    fn t12_no_scenes_can_still_edit() {
        let fx = Fixture::new();
        let data = crate::widgets::Data::default();
        let cx = fx.cx(&data);
        let r = [20.0, 20.0, WIDTH - 2.0 * FLYOUT_PAD, 600.0];
        let m0 = StartMenu { v2: true, ..Default::default() };
        let layout = m0.v2_layout();
        let y = r[1] + layout.body_y;
        let pal = palette(&fx.theme);
        let mut p = crate::ui::paint::Painter::new(1.0, (700.0, 900.0));
        let mut input = click_at(r[0] + r[2] - 28.0, y + 20.0);
        let mut acts = Vec::new();
        let mut fixed = Fixed;
        let mut m = StartMenu { v2: true, v2_scenes: Scenes { open: true, ..Default::default() }, ..Default::default() };
        m.v2_scenes_page(&mut Ui::new(&mut p, &mut fixed, &mut input, &mut acts, &cx, 1.0), r, y, layout.body_h, &pal);
        assert!(m.editing && !m.v2_scenes.open, "Edit layout works with zero scenes");
    }

    #[test]
    fn t04_v2_escape_unwinds_scenes_layers_one_at_a_time() {
        let fx = Fixture::new();
        let data = crate::widgets::Data::default();
        let cx = fx.cx(&data);
        let r = [20.0, 20.0, WIDTH - 2.0 * FLYOUT_PAD, 600.0];
        let mut m = StartMenu {
            v2: true,
            v2_scenes: Scenes { open: true, new_open: true, new_name: "X".into(), ..Default::default() },
            ..Default::default()
        };
        let mut p = crate::ui::paint::Painter::new(1.0, (700.0, 900.0));
        let mut input = crate::widgets::ui::Input { keys: vec![KeyIn::Escape], ..Default::default() };
        let mut acts = Vec::new();
        let mut fixed = Fixed;
        let mut u = Ui::new(&mut p, &mut fixed, &mut input, &mut acts, &cx, 1.0);
        m.flyout(&mut u, r);
        assert!(!m.v2_scenes.new_open && m.v2_scenes.open, "Esc closes only the new-name field");
        assert!(!u.close_flyout);
    }

    #[test]
    fn t03_drag_reorders_apps_and_saves_order() {
        let fx = Fixture::new();
        let mut data = data_with_pins(3);
        data.apply("dock:pins", serde_json::json!([
            { "name": "A", "path": "C:\\a.exe" },
            { "name": "B", "path": "C:\\b.exe" },
            { "name": "C", "path": "C:\\c.exe" },
        ]).into());
        let cx = fx.cx(&data);
        let r = [20.0, 20.0, WIDTH - 2.0 * FLYOUT_PAD, FLYOUT_MAX_H];
        let mut m = StartMenu { v2: true, ..Default::default() };
        let layout = m.v2_layout();
        let cw = r[2] / COLS as f32;
        let cell = |k: usize| [r[0] + k as f32 * cw, r[1] + layout.body_y, cw - 4.0, CELL_H - 4.0];
        let a = cell(0);
        let b = cell(1);
        let press = (a[0] + a[2] / 2.0, a[1] + a[3] / 2.0);
        // Right edge of B: not its centre, so no merge — only an insertion reorder.
        let target = (b[0] + b[2] - 8.0, b[1] + b[3] / 2.0);
        flyout(&mut m, &cx, r, crate::widgets::ui::Input { cursor: press, press_at: Some((press.0, press.1, Button::Left)), press: Some((press.0, press.1, Button::Left)), down: true, ..Default::default() });
        flyout(&mut m, &cx, r, crate::widgets::ui::Input { cursor: target, press_at: Some((press.0, press.1, Button::Left)), down: true, ..Default::default() });
        assert!(m.drag.as_ref().is_some_and(|d| d.live));
        // Next frame, now live, records the insertion target.
        flyout(&mut m, &cx, r, crate::widgets::ui::Input { cursor: target, press_at: Some((press.0, press.1, Button::Left)), down: true, ..Default::default() });
        let want = m.drag.as_ref().and_then(|d| d.ins_at.map(|(w, _)| w)).expect("insertion target");
        // Simulate the SHIFT_DELAY dwell without waiting in the test.
        if let Some(d) = m.drag.as_mut() {
            d.ins_at = Some((want, Instant::now() - SHIFT_DELAY - std::time::Duration::from_millis(20)));
        }
        flyout(&mut m, &cx, r, crate::widgets::ui::Input { cursor: target, press_at: Some((press.0, press.1, Button::Left)), down: true, ..Default::default() });
        assert_eq!(m.drag.as_ref().and_then(|d| d.ins), Some(want));
        let (_, acts) = flyout(&mut m, &cx, r, crate::widgets::ui::Input { cursor: target, press_at: Some((press.0, press.1, Button::Left)), release: Some((target.0, target.1, Button::Left)), ..Default::default() });
        assert!(m.groups.is_empty(), "a reorder does not create a folder");
        assert!(acts.iter().any(|a| matches!(a, Act::NoteSave(n, _) if n.as_str() == super::super::ORDER_NOTE)), "the new order is saved");
    }

    #[test]
    fn t04_scenes_back_button_unwinds_one_layer() {
        let fx = Fixture::new();
        let data = crate::widgets::Data::default();
        let cx = fx.cx(&data);
        let r = [20.0, 20.0, WIDTH - 2.0 * FLYOUT_PAD, FLYOUT_MAX_H];
        let mut m = StartMenu {
            v2: true,
            v2_scenes: Scenes { open: true, new_open: true, new_name: "X".into(), ..Default::default() },
            ..Default::default()
        };
        let nav_y = r[1] + super::super::frame().search_h + super::super::frame().search_gap;
        let back = || click_at(r[0] + 14.0, nav_y + 14.0);
        flyout(&mut m, &cx, r, back());
        assert!(!m.v2_scenes.new_open && m.v2_scenes.open, "back unwinds only one layer, in the same frame");
        flyout(&mut m, &cx, r, back());
        assert!(!m.v2_scenes.open, "a second back leaves Scenes");
    }

    // ---------------------------------------------------------------- second-round regression tests

    fn nav_y(r: [f32; 4]) -> f32 {
        let f = super::super::frame();
        r[1] + f.search_h + f.search_gap + 14.0
    }

    #[test]
    fn t03_footer_controls_are_in_footer_and_account_clickable() {
        let fx = Fixture::new();
        let mut data = data_with_pins(3);
        data.apply("wifi", serde_json::json!([{ "name": "net", "ssid": "HomeWiFi", "connected": true }]).into());
        let cx = fx.cx(&data);
        let r = [20.0, 20.0, WIDTH - 2.0 * FLYOUT_PAD, FLYOUT_MAX_H];
        let layout = StartMenu::default().v2_layout();
        let footer_y = r[1] + layout.footer_y;
        let (p, _) = flyout(&mut StartMenu { v2: true, ..Default::default() }, &cx, r, crate::widgets::ui::Input::default());
        let band = p.quads.iter().find(|q| (q.rect[2] - (r[2] + 24.0)).abs() < 0.01 && (q.rect[3] - 52.0).abs() < 0.01)
            .map(|q| q.rect);
        assert!(band.is_some_and(|g| (g[1] - footer_y).abs() < 0.01), "footer band is at the shared footer_y");
        assert!(p.texts.iter().any(|t| t.text.contains("Connected to HomeWiFi") && t.y >= footer_y - 20.0),
            "status text is in the footer");

        // Click the visible account avatar in the footer (previously its hit rect sat in the search bar).
        let mut m = StartMenu { v2: true, ..Default::default() };
        let (_, acts) = flyout(&mut m, &cx, r, click_at(r[0] + 20.0, footer_y + 26.0));
        assert!(acts.iter().any(|a| matches!(a, Act::Open(s) if s == "ms-settings:yourinfo")), "account button is clickable");

        // Click the settings button in the footer: opens ⚙ anchored above the footer.
        let mut m = StartMenu { v2: true, ..Default::default() };
        flyout(&mut m, &cx, r, click_at(r[0] + r[2] - 56.0, footer_y + 26.0));
        assert!(m.v2_gear, "footer gear opens the settings popover");
        let gb = m.v2_gear_rect(&cx, r, footer_y).unwrap();
        assert!(gb[1] + gb[3] <= footer_y, "settings popover opens above the footer, never over its anchor");
        assert_eq!(gb[2], V2_POP_W, "settings popover follows V13's 220 px width");

        // Click the power button in the footer.
        let mut m = StartMenu { v2: true, ..Default::default() };
        let (_, acts) = flyout(&mut m, &cx, r, click_at(r[0] + r[2] - 18.0, footer_y + 26.0));
        assert!(acts.iter().any(|a| matches!(a, Act::PowerMenu)), "footer power opens the power menu");
    }

    #[test]
    fn t03_three_quick_slots_have_independent_identities() {
        let mut fx = Fixture::new();
        fx.settings.start_tiles = vec!["dnd".into(), "clear".into(), "ambiance".into()];
        let data = Data::default();
        let cx = fx.cx(&data);
        let r = [20.0, 20.0, WIDTH - 2.0 * FLYOUT_PAD, FLYOUT_MAX_H];
        let layout = StartMenu::default().v2_layout();
        let qy = r[1] + layout.quick_y + V2_QUICK_H / 2.0;
        let radio_w = (r[2] - 4.0 * 6.0 - 3.0 * 44.0) / 2.0;
        let slot_x = |k: usize| r[0] + 2.0 * (radio_w + 6.0) + k as f32 * (44.0 + 6.0) + 22.0;
        let cases = [
            (0, "dnd"),
            (1, "clear"),
            (2, "ambiance"),
        ];
        for (k, expected_flag) in cases {
            let mut m = StartMenu { v2: true, ..Default::default() };
            let (_, acts) = flyout(&mut m, &cx, r, click_at(slot_x(k), qy));
            assert_eq!(fx.settings.start_tile(k), expected_flag, "slot {k} reads its own setting");
            let matched = acts.iter().any(|a| match a {
                Act::Dnd(_) => expected_flag == "dnd",
                Act::Flag(flag, _) => *flag == expected_flag,
                _ => false,
            });
            assert!(matched, "clicking slot {k} dispatches its own action, got {acts:?}");
        }
        // Right-click on each slot opens its own picker index.
        for k in 0..3 {
            let mut m = StartMenu { v2: true, ..Default::default() };
            let mut input = click_at(slot_x(k), qy);
            input.release = Some((slot_x(k), qy, Button::Right));
            input.press_at = Some((slot_x(k), qy, Button::Right));
            flyout(&mut m, &cx, r, input);
            assert_eq!(m.picking, Some(k), "slot {k} opens picker for slot {k}");
        }
    }

    #[test]
    fn t03_popover_text_never_bleeds_through_and_actions_dispatch() {
        let fx = Fixture::new();
        let mut data = data_with_pins(3);
        data.apply("dock:pins", serde_json::json!([{ "name": "A", "path": "C:\\a.exe" }]).into());
        let cx = fx.cx(&data);
        let r = [20.0, 20.0, WIDTH - 2.0 * FLYOUT_PAD, FLYOUT_MAX_H];
        let layout = StartMenu::default().v2_layout();
        let cell = [r[0], r[1] + layout.body_y, r[2] / COLS as f32 - 4.0, CELL_H - 4.0];
        let d = dots_rect(&Ui::new(
            &mut crate::ui::paint::Painter::new(1.0, (700.0, 900.0)), &mut Fixed,
            &mut crate::widgets::ui::Input::default(), &mut Vec::new(), &cx, 1.0,
        ), cell);
        let mut m = StartMenu { v2: true, ..Default::default() };
        flyout(&mut m, &cx, r, click_at(d[0] + d[2] / 2.0, d[1] + d[3] / 2.0));
        let pop = m.v2_menu_rect(&cx, [r[0], r[1] + layout.body_y, r[2], layout.footer_y - layout.body_y]).unwrap();
        let (p, _) = flyout(&mut m, &cx, r, crate::widgets::ui::Input::default());
        let pop_px = [pop[0], pop[1], pop[0] + pop[2], pop[1] + pop[3]];
        let outside: Vec<_> = p.texts.iter().filter(|t| {
            !(t.clip[0] < pop_px[2] && t.clip[2] > pop_px[0] && t.clip[1] < pop_px[3] && t.clip[3] > pop_px[1])
        }).collect();
        assert!(!outside.is_empty(), "menu drew its own texts");
        assert!(p.texts.iter().any(|t| t.text == "Uninstall"), "app popover renders real rows");
        assert!(p.texts.iter().any(|t| t.text == "Pin to Lucent"), "Dock pin label is present");
        assert_eq!(p.texts.iter().filter(|t| t.text == "Pin to Lucent").count(), 1, "only one Pin to Lucent");
        assert!(p.texts.iter().any(|t| t.text == "Unpin from Start"), "Start pin label is distinct");

        // Click the popover's Uninstall row through the real flyout path (first click only arms).
        let mut m = StartMenu { v2: true, v2_menu: Some(Menu::app(app("A", "C:\\a.exe"), cell)), ..Default::default() };
        let b = m.v2_menu_rect(&cx, [r[0], r[1] + layout.body_y, r[2], layout.footer_y - layout.body_y]).unwrap();
        // Uninstall is always the menu's last row (the colour swatches sit above it).
        let uninstall_row = || click_at(b[0] + 40.0, b[1] + b[3] - V2_POP_PAD - V2_MI_H / 2.0);
        let (_, acts) = flyout(&mut m, &cx, r, uninstall_row());
        assert!(!acts.iter().any(|a| matches!(a, Act::Uninstall(..))), "first click arms only");
        assert!(m.v2_menu.as_ref().is_some_and(|m| m.uninstall_armed));
        // With the flyout's input permission off, the same click must not answer the popover.
        let mut m = StartMenu { v2: true, v2_menu: Some(Menu::app(app("A", "C:\\a.exe"), cell)), ..Default::default() };
        let mut p = crate::ui::paint::Painter::new(1.0, (700.0, 900.0));
        let mut input = uninstall_row();
        let mut acts = Vec::new();
        let mut fixed = Fixed;
        let mut u = Ui::new(&mut p, &mut fixed, &mut input, &mut acts, &cx, 1.0);
        u.enabled = false;
        m.flyout(&mut u, r);
        assert!(m.v2_menu.as_ref().is_some_and(|m| !m.uninstall_armed), "popover respects the flyout's input permission");
    }

    #[test]
    fn t03_back_arrow_changes_real_state_on_secondary_pages() {
        let fx = Fixture::new();
        let mut data = data_with_pins(3);
        data.apply("dock:pins", serde_json::json!([{ "name": "A", "path": "C:\\a.exe" }]).into());
        let cx = fx.cx(&data);
        let r = [20.0, 20.0, WIDTH - 2.0 * FLYOUT_PAD, FLYOUT_MAX_H];
        let back = || click_at(r[0] + 14.0, nav_y(r));
        let mut m = StartMenu { v2: true, all_apps: true, ..Default::default() };
        let (_, acts) = flyout(&mut m, &cx, r, back());
        assert!(!m.all_apps, "All apps back returns to home");
        assert!(acts.is_empty() && !m.v2_scenes.open);
        let mut m = StartMenu { v2: true, radio_list: Some(0), ..Default::default() };
        flyout(&mut m, &cx, r, back());
        assert_eq!(m.radio_list, None, "Wi-Fi list back returns to home");
        let mut m = StartMenu { v2: true, picking: Some(1), ..Default::default() };
        flyout(&mut m, &cx, r, back());
        assert_eq!(m.picking, None, "shortcut picker back returns to home");
        let mut m = StartMenu { v2: true, query: "abc".into(), ..Default::default() };
        flyout(&mut m, &cx, r, back());
        assert!(m.query.is_empty(), "search back clears the query");
    }

    #[test]
    fn t03_dynamic_status_follows_hover_and_recovers() {
        let fx = Fixture::new();
        let mut data = data_with_pins(3);
        data.apply("wifi", serde_json::json!([{ "name": "net", "ssid": "HomeWiFi", "connected": true }]).into());
        let cx = fx.cx(&data);
        let r = [20.0, 20.0, WIDTH - 2.0 * FLYOUT_PAD, FLYOUT_MAX_H];
        let layout = StartMenu::default().v2_layout();
        let qy = r[1] + layout.quick_y + 20.0;
        let radio_w = (r[2] - 4.0 * 6.0 - 3.0 * 44.0) / 2.0;
        let (base, _) = flyout(&mut StartMenu { v2: true, ..Default::default() }, &cx, r, crate::widgets::ui::Input::default());
        assert!(base.texts.iter().any(|t| t.text.contains("Connected to HomeWiFi")), "default status is the real network");
        let (hover, _) = flyout(&mut StartMenu { v2: true, ..Default::default() }, &cx, r,
            crate::widgets::ui::Input { cursor: (r[0] + radio_w / 2.0, qy), ..Default::default() });
        assert!(hover.texts.iter().any(|t| t.text.contains("Wi-Fi")), "hovering Wi-Fi shows its description");
        let (recovered, _) = flyout(&mut StartMenu { v2: true, ..Default::default() }, &cx, r, crate::widgets::ui::Input::default());
        assert!(recovered.texts.iter().any(|t| t.text.contains("Connected to HomeWiFi")), "leaving restores the default status");
        assert!(!recovered.texts.iter().any(|t| t.text.contains("Wi-Fi:")), "hover hint does not stick");
    }

    #[test]
    fn t03_scenes_row_one_click_one_action_and_gear_active_name() {
        let fx = Fixture::new();
        let mut data = crate::widgets::Data::default();
        data.apply("profiles", serde_json::json!({ "active": "Scene A", "names": ["Scene A", "Scene B"] }).into());
        let cx = fx.cx(&data);
        let r = [20.0, 20.0, WIDTH - 2.0 * FLYOUT_PAD, FLYOUT_MAX_H];
        let layout = StartMenu::default().v2_layout();
        let y = r[1] + layout.body_y;

        // The gear popover shows the active scene name on the same row as "Scenes", not below it.
        let (p, _) = flyout(&mut StartMenu { v2: true, v2_gear: true, ..Default::default() }, &cx, r, crate::widgets::ui::Input::default());
        let scenes_y = p.texts.iter().find(|t| t.text == "Scenes").map(|t| t.y);
        let name_y = p.texts.iter().find(|t| t.text == "Scene A").map(|t| t.y);
        assert!(scenes_y.is_some() && name_y.is_some() && (scenes_y.unwrap() - name_y.unwrap()).abs() <= 1.0,
            "active scene name sits beside the Scenes title");

        // Clicking ⋯ on the non-active row via the real flyout path opens its chips without switching scenes.
        let mut m = StartMenu { v2: true, v2_scenes: Scenes { open: true, ..Default::default() }, ..Default::default() };
        let (_, acts) = flyout(&mut m, &cx, r, click_at(r[0] + r[2] - 19.0, y + 42.0 + 19.0));
        assert_eq!(m.v2_scenes.bar.as_deref(), Some("Scene B"));
        assert!(!acts.iter().any(|a| matches!(a, Act::Profile(ProfileOp::Switch(_)))), "one click triggers only the dots action");
    }

    #[test]
    fn t03_radio_quick_tile_uses_soft_accent_and_separate_chevron() {
        let fx = Fixture::new();
        let data = data_with_pins(3);
        let cx = fx.cx(&data);
        let r = [20.0, 20.0, WIDTH - 2.0 * FLYOUT_PAD, FLYOUT_MAX_H];
        let layout = StartMenu::default().v2_layout();
        let qy = r[1] + layout.quick_y + V2_QUICK_H / 2.0;
        let radio_w = (r[2] - 4.0 * 6.0 - 3.0 * 44.0) / 2.0;
        let (p, _) = flyout(&mut StartMenu { v2: true, held: [Some((true, Instant::now())), None], ..Default::default() }, &cx, r,
            crate::widgets::ui::Input::default());
        let soft = palette(&fx.theme).accent_soft;
        assert!(p.quads.iter().any(|q| q.rect[2] == radio_w && q.rect[3] == V2_QUICK_H && q.fill[1][..3] == soft[..3]),
            "on radio uses theme-derived soft accent fill, not a solid accent disc");
        let mut m = StartMenu { v2: true, held: [Some((true, Instant::now())), None], ..Default::default() };
        flyout(&mut m, &cx, r, click_at(r[0] + radio_w - 18.0, qy));
        assert_eq!(m.radio_list, Some(0), "chevron opens the Wi-Fi list");
    }
}
