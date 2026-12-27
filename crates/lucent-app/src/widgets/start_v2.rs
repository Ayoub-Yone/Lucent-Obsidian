//! Opt-in Start menu v2 (`LUCENT_START_V2=1`). Kept in a sibling module so the default menu in `start.rs`
//! stays byte-for-byte in behaviour. All colours derive from the current theme and accent; no prototype
//! hex values are copied.
//!
//! Layout: one unified frame (600 wide, 420 tall, +86 when more than 12 pinned items) shared by every view.
//! Search, header tabs/back, body, quick row (home only) and footer are derived from the same metrics so the
//! draw rects, hit rects, scroll viewports and footer never disagree.

use std::sync::atomic::Ordering;
use std::time::Instant;

use lucent_render::{Quad, Rgba};

use lucent_core::i18n::{self, Dock, Text, tr};
use lucent_core::storage::settings::custom_start_tile;

use crate::widgets::ui::{KeyIn, RED, Ui, glyph, inside};
use crate::widgets::data::text;
use super::{Act, Adding, App, Caret, Cx, StartMenu, CELL_H, COLS, CMD_H, FOLD_S, PIN_COLORS, SEARCH_H, SHIFT_DELAY, SHOW_ALL, has_location, is_pinned, key, pin_color, regroup, tile_glyph, tile_picture_key, unpin_from};
use super::super::FLYOUT_PAD;
use crate::dock::Button;
use crate::ui::paint::Align;
use crate::ui::theme::{self, Theme, with_alpha};
use crate::widgets::{folder, search, system};

/// Read once when the widget is created; tests set `StartMenu.v2` directly instead of touching the process env.
pub(super) fn enabled() -> bool {
    std::env::var("LUCENT_START_V2").is_ok_and(|v| v == "1")
}

/// V13's final effective frame: 600 x 420, plus a third grid row (86) when more than 12 pinned items.
const V2_BASE_H: f32 = 420.0;
const V2_THIRD_ROW: f32 = 86.0;
const V2_SEARCH_GAP: f32 = 16.0;
const V2_HEAD_GAP: f32 = 11.0;
const V2_BODY_GAP: f32 = 9.0;
const V2_QUICK_H: f32 = 44.0;
const V2_QUICK_GAP: f32 = 8.0;
const V2_BAND_H: f32 = 52.0;
const V2_EDIT_BAND_H: f32 = 70.0;

/// One derived layout for every v2 view, in content coordinates (`r[1]` = 0).
#[derive(Clone, Copy)]
pub(super) struct Layout {
    pub content_h: f32,
    pub body_y: f32,
    pub home_body_h: f32,
    pub body_h: f32,
    pub footer_y: f32,
    pub rows: usize,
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
    Folder(usize),
}

/// State of the v2 shared app/folder popover (display only; no stored format changes).
#[derive(Clone)]
pub(super) struct Menu {
    target: MenuTarget,
    anchor: [f32; 4],
    /// An app waiting for a second app click to make a folder with.
    pub(super) pair: Option<App>,
    uninstall_armed: bool,
    /// The opening click's release must not immediately close the popover.
    just_opened: bool,
}

impl Menu {
    pub(super) fn app(app: App, anchor: [f32; 4]) -> Self {
        Self { target: MenuTarget::App(app), anchor, pair: None, uninstall_armed: false, just_opened: true }
    }

    pub(super) fn folder(i: usize, anchor: [f32; 4]) -> Self {
        Self { target: MenuTarget::Folder(i), anchor, pair: None, uninstall_armed: false, just_opened: true }
    }

    fn height(&self, cx: &Cx, query_empty: bool) -> f32 {
        match &self.target {
            MenuTarget::Folder(_) => 28.0 + 6.0 + 2.0 * 28.0 + 8.0,
            MenuTarget::App(app) => {
                if self.pair.is_some() {
                    return 28.0 + 6.0 + 28.0 + 8.0;
                }
                let games = app.target == crate::widgets::act::GAMES_APP;
                let mut rows = 2; // Pin/Unpin Start, Pin to dock
                if !games && search::can_elevate(&app.target) {
                    rows += 1;
                }
                if has_location(&app.target) {
                    rows += 1;
                }
                if !games {
                    rows += 1; // Uninstall
                }
                let pair = query_empty && is_pinned(cx, &app.target);
                if pair {
                    rows += 1; // Make folder with…
                }
                28.0 + 6.0 + rows as f32 * 28.0 + if pair { 38.0 } else { 8.0 }
            }
        }
    }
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
    /// The one frame geometry every v2 view uses. The pin count (ignoring the current query) keeps the outer
    /// frame stable when switching Pinned / Modes / All apps / Search / Scenes.
    fn v2_layout(&self, cx: &Cx) -> Layout {
        // Query-independent pin count, matching V13's `PINS.length + S.groups.length > 12`:
        // searching or switching views must never resize the outer frame.
        let grouped = |p: &App| self.groups.iter().any(|g| g.apps.iter().any(|a| a.target.eq_ignore_ascii_case(&p.target)));
        let pins = super::pins(cx).iter().filter(|p| !grouped(p)).count() + self.groups.len();
        let rows = if pins > COLS * 2 { 3 } else { 2 };
        let extra = if rows == 3 { V2_THIRD_ROW } else { 0.0 };
        let content_h = V2_BASE_H + extra - 2.0 * FLYOUT_PAD;
        let body_y = SEARCH_H + V2_SEARCH_GAP + 28.0 + V2_HEAD_GAP;
        let home_body_h = rows as f32 * CELL_H + 14.0;
        let quick_y = body_y + home_body_h + V2_BODY_GAP;
        let footer_y = content_h - V2_BAND_H;
        debug_assert!((quick_y + V2_QUICK_H + V2_QUICK_GAP - footer_y).abs() < 0.01);
        Layout { content_h, body_y, home_body_h, body_h: footer_y - body_y - V2_QUICK_GAP, footer_y, rows }
    }

    /// Consume one Escape for a v2 layer that owns focus; returns true if consumed.
    fn esc_layer(&mut self, ui: &mut Ui, close: impl FnOnce(&mut Self, &mut Ui)) -> bool {
        if let Some(i) = ui.input.keys.iter().position(|k| matches!(k, KeyIn::Escape)) {
            ui.input.keys.remove(i);
            close(self, ui);
            true
        } else {
            false
        }
    }

    /// Step back one v2 layer. Shared by Esc and the top-left back button, so both unwind Scenes identically.
    fn v2_back_step(&mut self, ui: &mut Ui) -> bool {
        if self.v2_scenes.new_open {
            self.esc_layer(ui, |m, _| { m.v2_scenes.new_open = false; m.v2_scenes.new_name.clear(); })
        } else if self.v2_scenes.rename.is_some() {
            self.esc_layer(ui, |m, _| { m.v2_scenes.rename = None; })
        } else if self.v2_scenes.bar.is_some() {
            self.esc_layer(ui, |m, _| { m.v2_scenes.bar = None; m.v2_scenes.del_armed = false; })
        } else if self.v2_scenes.open {
            self.esc_layer(ui, |m, _| { m.v2_scenes.open = false; m.v2_scenes.pending = None; })
        } else if self.v2_gear {
            self.esc_layer(ui, |m, _| { m.v2_gear = false; })
        } else if self.v2_menu.as_ref().is_some_and(|m| m.pair.is_some()) {
            self.esc_layer(ui, |m, _| { if let Some(menu) = m.v2_menu.as_mut() { menu.pair = None; } })
        } else if self.v2_menu.is_some() {
            self.esc_layer(ui, |m, _| { m.v2_menu = None; })
        } else {
            false
        }
    }

    /// The popover's bounds, clamped to the content area below the header. Cells inside it are skipped so their
    /// labels cannot bleed through the quad (the renderer draws all quads before all texts).
    fn v2_menu_rect(&self, cx: &Cx, area: [f32; 4]) -> Option<[f32; 4]> {
        let m = self.v2_menu.as_ref()?;
        let w = 216.0_f32.min(area[2] - 8.0);
        let h = m.height(cx, self.query.is_empty()).min(area[3] - 8.0);
        let x = if cx.rtl { m.anchor[0] + m.anchor[2] - w } else { m.anchor[0] }.clamp(area[0] + 4.0, area[0] + area[2] - w - 4.0);
        let y = (m.anchor[1] - 40.0).clamp(area[1] + 4.0, area[1] + area[3] - h - 4.0);
        Some([x, y, w, h])
    }

    fn overlaps(a: [f32; 4], b: [f32; 4]) -> bool {
        a[0] < b[0] + b[2] && b[0] < a[0] + a[2] && a[1] < b[1] + b[3] && b[1] < a[1] + a[3]
    }

    /// Draw grid cells, skipping those covered by the open popover.
    fn v2_cells(&mut self, ui: &mut Ui, r: [f32; 4], y: f32, items: &[super::Item], rows: usize, pop: Option<[f32; 4]>, p: &Palette) {
        let cw = r[2] / COLS as f32;
        let slot = |ui: &Ui, k: usize| [ui.at(r, (k % COLS) as f32 * cw, cw), y + (k / COLS) as f32 * CELL_H, cw - 4.0, CELL_H - 4.0];
        for (k, item) in items.iter().enumerate().take(COLS * rows) {
            let b = slot(ui, k);
            if pop.is_some_and(|c| Self::overlaps(c, b)) {
                continue;
            }
            if ui.enabled && inside(b, ui.input.cursor) {
                ui.quad(Quad::new(b[0], b[1], b[2], b[3], p.hover).radius(14.0));
            }
            let dots = (ui.enabled && !self.drag.as_ref().is_some_and(|d| d.live)).then(|| dots_rect(ui, b));
            self.cell(ui, item, b, dots);
        }
    }

    /// The home grid with the baseline drag state machine: insertion, merge, folder card, glide and `drag_step`.
    /// PR A does not add any new motion; it restores the exact input and save logic of `start.rs::flyout`.
    fn v2_grid_with_drag(&mut self, ui: &mut Ui, r: [f32; 4], y: f32, m: &Layout, grid: &[super::Item], pop: Option<[f32; 4]>, _p: &Palette) {
        let area = [r[0], y, r[2], m.home_body_h];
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
                    v.truncate(COLS * m.rows);
                    v
                }
                None if live => base.clone(),
                None => grid.iter().take(COLS * m.rows).cloned().collect(),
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
        ui.enabled = enabled && t == 0.0 && pop.is_none();
        let target = if live { merge_rect } else { rects.iter().copied().find(|b| ui.hovered(*b)) };
        let mut glow = std::mem::take(&mut self.glow);
        glow.draw(ui, target);
        self.glow = glow;
        for (item, b) in shown.iter().zip(&rects) {
            if live && Some(key(item, &groups)) == dkey {
                continue;
            }
            if card.is_some_and(|c| Self::overlaps(c, *b)) || pop.is_some_and(|c| Self::overlaps(c, *b)) {
                continue;
            }
            let dots = (!live && ui.enabled).then(|| dots_rect(ui, *b));
            self.cell(ui, item, *b, dots);
        }
        ui.enabled = enabled;
        let panel = self.folder_panel(ui, area, t);
        if live && self.fold_open && panel.is_some_and(|pp| !inside(pp, ui.input.cursor)) {
            self.close_folder(ui);
        }
        self.drag_step(ui, &shown, panel);
    }

    /// The v2 shared `⋯` / right-click menu: app actions, folder actions, and a click-outside / Esc to close.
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
        ui.quad(Quad::new(b[0], b[1], b[2], b[3], p.panel).radius(14.0).border(1.0, p.border));
        let s = folder::s;
        let title = match &self.v2_menu.as_ref().unwrap().target {
            MenuTarget::App(app) => app.name.clone(),
            MenuTarget::Folder(i) => self.groups.get(*i).map(|g| g.name.clone()).unwrap_or_default(),
        };
        let name_w = b[2] - 44.0;
        ui.label(&title, 12.0, 600, ui.at(b, 10.0, name_w), name_w, b[1] + 15.0, Align::Start, p.text);
        let close_r = [ui.at(b, b[2] - 26.0, 20.0), b[1] + 5.0, 20.0, 20.0];
        let close = ui.icon_button(close_r, glyph::CLOSE, 9.0, p.muted, None);
        let mut y = b[1] + 34.0;
        let row = |ui: &mut Ui, y: f32, g: char, label: &str, color: Rgba, danger: bool| -> bool {
            let rb = [b[0] + 8.0, y, b[2] - 16.0, 26.0];
            if ui.hovered(rb) {
                ui.quad(Quad::new(rb[0], rb[1], rb[2], rb[3], p.hover).radius(8.0));
            }
            ui.glyph(g, 12.0, ui.at(rb, 10.0, 14.0) + 7.0, y + 13.0, color);
            let lw = rb[2] - 44.0;
            ui.label(label, 12.0, 500, ui.at(rb, 32.0, lw), lw, y + 13.0, Align::Start, p.text);
            if danger {
                ui.quad(Quad::new(rb[0], rb[1], rb[2], rb[3], [0.0; 4]).radius(8.0).border(1.0, with_alpha(RED, 0.9)));
            }
            ui.clicked(rb)
        };
        #[derive(PartialEq)]
        enum A { Start, Dock, Admin, Location, Pair, Uninstall }
        let state = self.v2_menu.clone().map(|m| (m.target, m.anchor, m.pair, m.uninstall_armed));
        match state {
            Some((MenuTarget::App(_), _, Some(other), _)) => {
                let label = format!("{} {}", s(cx.lang, "Créer un dossier avec", "Make folder with"), other.name);
                if close || row(ui, y, glyph::FOLDER, &label, p.text, false) {
                    self.v2_pair_target(ui, &other);
                }
            }
            Some((MenuTarget::App(app), _, None, armed)) => {
                let pinned = is_pinned(cx, &app.target);
                let games = app.target == crate::widgets::act::GAMES_APP;
                let mut acts: Vec<(A, char, String, Rgba, bool)> = vec![(
                    A::Start, if pinned { glyph::UNPIN } else { glyph::PIN },
                    i18n::ui(cx.lang, if pinned { "apps.unpin" } else { "apps.pin" }).to_string(), p.text, false,
                )];
                if !games {
                    acts.push((A::Dock, glyph::PIN, i18n::dock(cx.lang, Dock::Pin).to_string(), p.text, false));
                    if search::can_elevate(&app.target) {
                        acts.push((A::Admin, glyph::CPU, i18n::ui(cx.lang, "apps.runAsAdmin").to_string(), p.text, false));
                    }
                }
                if has_location(&app.target) {
                    acts.push((A::Location, glyph::FOLDER, i18n::ui(cx.lang, "apps.openLocation").to_string(), p.text, false));
                }
                if pinned && self.query.is_empty() {
                    acts.push((A::Pair, glyph::FOLDER, s(cx.lang, "Créer un dossier avec…", "Make folder with…").to_string(), p.text, false));
                }
                if !games {
                    let label = if armed {
                        i18n::ui_fill(cx.lang, "apps.uninstallConfirm", &[("name", &app.name)])
                    } else {
                        i18n::ui(cx.lang, "apps.uninstall").to_string()
                    };
                    acts.push((A::Uninstall, glyph::DELETE, label, with_alpha(RED, 0.9), armed));
                }
                let mut hit = None;
                for (a, g, label, color, danger) in &acts {
                    if row(ui, y, *g, label, *color, *danger) {
                        hit = Some(a);
                    }
                    y += 28.0;
                }
                if close {
                    self.v2_menu = None;
                } else if let Some(a) = hit {
                    match a {
                        A::Start => {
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
                        A::Dock => {
                            ui.act(Act::Pin(app.target.clone(), app.name.clone()));
                            self.v2_menu = None;
                        }
                        A::Admin => {
                            ui.act(Act::RunAsAdmin(app.target.clone()));
                            self.v2_menu = None;
                            ui.close_flyout = true;
                        }
                        A::Location => {
                            ui.act(Act::OpenPath(app.target.clone()));
                            self.v2_menu = None;
                            ui.close_flyout = true;
                        }
                        A::Pair => {
                            if let Some(m) = self.v2_menu.as_mut() {
                                m.pair = Some(app.clone());
                            }
                        }
                        A::Uninstall if armed => {
                            ui.act(Act::Uninstall(app.target.clone(), app.name.clone()));
                            self.v2_menu = None;
                            ui.close_flyout = true;
                        }
                        A::Uninstall => {
                            if let Some(m) = self.v2_menu.as_mut() {
                                m.uninstall_armed = true;
                            }
                        }
                    }
                } else if pinned && self.query.is_empty() {
                    // Tile colour swatches, only for Start pins.
                    let current = pin_color(cx, &app.target);
                    let sy = y + 6.0;
                    for k in 0..=PIN_COLORS.len() {
                        let x = ui.at(b, 10.0 + k as f32 * 26.0, 20.0);
                        let sw = [x, sy - 10.0, 20.0, 20.0];
                        let chosen = PIN_COLORS.get(k).map(|c| c.to_string());
                        let on = current == chosen;
                        match chosen.as_deref().and_then(crate::ui::theme::hex) {
                            Some(c) => ui.quad(Quad::new(sw[0], sw[1], 20.0, 20.0, c).radius(10.0)),
                            None => {
                                ui.quad(Quad::new(sw[0], sw[1], 20.0, 20.0, [0.0; 4]).radius(10.0).border(1.0, p.muted));
                                ui.glyph(glyph::CLOSE, 8.0, sw[0] + 10.0, sy, p.muted);
                            }
                        }
                        if on || ui.hovered(sw) {
                            ui.quad(Quad::new(sw[0] - 3.0, sw[1] - 3.0, 26.0, 26.0, [0.0; 4]).radius(13.0).border(if on { 2.0 } else { 1.0 }, p.text));
                        }
                        if !on && ui.clicked(sw) {
                            ui.act(Act::StartPinColor(app.target.clone(), chosen.unwrap_or_default()));
                        }
                    }
                }
            }
            Some((MenuTarget::Folder(i), anchor, _, _)) => {
                let rename = row(ui, y, '\u{E70F}', s(cx.lang, "Renommer", "Rename"), p.text, false);
                y += 28.0;
                let ungroup = row(ui, y, glyph::DESKTOPS, s(cx.lang, "Dissocier", "Ungroup"), p.text, false);
                if close || rename {
                    self.v2_menu = None;
                    if rename {
                        self.open_folder(ui, i, anchor);
                        self.name_caret = Caret::default();
                        self.renaming = Some(self.groups.get(i).map(|g| g.name.clone()).unwrap_or_default());
                    }
                } else if ungroup {
                    self.v2_menu = None;
                    let mut gs = self.groups.clone();
                    if i < gs.len() {
                        gs.remove(i);
                        self.save(ui, gs);
                    }
                }
            }
            _ => self.v2_menu = None,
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
        let w = 216.0_f32.min(r[2] - 8.0);
        let h = (34.0 + (rows + hidden) as f32 * 28.0 + 8.0).min(footer_y - r[1] - 8.0);
        let x = if cx.rtl { r[0] + 4.0 } else { r[0] + r[2] - w - 4.0 };
        let y = (footer_y - h - 4.0).max(r[1] + 4.0);
        Some([x, y, w, h])
    }

    /// Draw one ⚙ row icon (V13's semantic glyphs, using existing project icon resources).
    fn v2_gear_icon(ui: &mut Ui, cx: &Cx, g: char, kind: &str, x: f32, cy: f32, p: &Palette) {
        match kind {
            "sliders" => {
                let b = [x - 7.0, cy - 7.0, 14.0, 14.0];
                if !ui.loaded_mask(&crate::ui::icons::lucide_key("sliders-horizontal"), b, p.text) {
                    ui.glyph(g, 12.0, x, cy, p.text);
                }
            }
            "win" => ui.glyph(glyph::DESKTOPS, 12.0, x, cy, p.text),
            "discord" => ui.app_icon(crate::settings::DISCORD_ICON, [x - 7.0, cy - 7.0, 14.0, 14.0]),
            _ => ui.glyph(g, 12.0, x, cy, p.text),
        }
        let _ = cx;
    }

    /// Draw the ⚙ popover: Scenes, Lucent settings, Windows settings, Discord (and the update pill).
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
        ui.quad(Quad::new(b[0], b[1], b[2], b[3], p.panel).radius(14.0).border(1.0, p.border));
        let s = folder::s;
        let active = cx.data.get("profiles").get("active").and_then(serde_json::Value::as_str).unwrap_or("");
        let mut y = b[1] + 8.0;
        let row = |ui: &mut Ui, y: f32, g: char, icon: &str, label: &str, sub: &str| -> bool {
            let rb = [b[0] + 8.0, y, b[2] - 16.0, 26.0];
            if ui.hovered(rb) {
                ui.quad(Quad::new(rb[0], rb[1], rb[2], rb[3], p.hover).radius(8.0));
            }
            Self::v2_gear_icon(ui, cx, g, icon, ui.at(rb, 10.0, 14.0) + 7.0, y + 13.0, p);
            let lw = rb[2] - 44.0;
            ui.label(label, 12.0, 500, ui.at(rb, 32.0, lw), lw, y + 13.0, Align::Start, p.text);
            if !sub.is_empty() {
                ui.label(sub, 10.0, 400, ui.at(rb, 32.0, lw), lw, y + 24.0, Align::Start, p.muted);
            }
            ui.clicked(rb)
        };
        let label = if active.is_empty() { s(cx.lang, "Scènes", "Scenes").to_string() } else { active.to_string() };
        if row(ui, y, glyph::LAYERS, "layers", s(cx.lang, "Scènes", "Scenes"), &label) {
            self.v2_gear = false;
            self.v2_scenes.open = true;
            self.v2_menu = None;
            self.v2_scenes.bar = None;
            self.v2_scenes.del_armed = false;
            ui.moving = true;
        }
        y += 28.0;
        if row(ui, y, glyph::SETTINGS, "sliders", s(cx.lang, "Paramètres Lucent", "Lucent settings"), "") {
            self.v2_gear = false;
            ui.act(Act::LucentSettings);
            ui.close_flyout = true;
        }
        y += 28.0;
        let (show_win, show_discord) = (cx.settings.start_show_windows_settings, cx.settings.start_show_discord);
        if show_win {
            let hit = row(ui, y, glyph::DESKTOPS, "win", s(cx.lang, "Paramètres Windows", "Windows settings"), "");
            if self.editing {
                let rb = [b[0] + 8.0, y, b[2] - 16.0, 26.0];
                super::edit_badge(ui, rb, true);
                if hit {
                    ui.act(Act::Flag("winsettings", false));
                }
            } else if hit {
                self.v2_gear = false;
                ui.act(Act::Open("ms-settings:".into()));
                ui.close_flyout = true;
            }
            y += 28.0;
        }
        if show_discord {
            let hit = row(ui, y, glyph::CHAT, "discord", "Discord", "");
            if self.editing {
                let rb = [b[0] + 8.0, y, b[2] - 16.0, 26.0];
                super::edit_badge(ui, rb, true);
                if hit {
                    ui.act(Act::Flag("discord", false));
                }
            } else if hit {
                self.v2_gear = false;
                ui.act(Act::Open(crate::settings::DISCORD_URL.into()));
                ui.close_flyout = true;
            }
            y += 28.0;
        }
        if matches!(text(cx.data.get("update"), "state"), "available" | "failed") {
            if row(ui, y, glyph::REFRESH, "update", s(cx.lang, "Mise à jour", "Update"), "") {
                self.v2_gear = false;
                ui.act(Act::UpdateNow);
                ui.close_flyout = true;
            }
        }
        // Hidden items can be restored from ⚙ while editing.
        if self.editing {
            let mut ry = y + 28.0;
            if !show_win {
                let hit = row(ui, ry, glyph::DESKTOPS, "win", s(cx.lang, "Paramètres Windows", "Windows settings"), "");
                let rb = [b[0] + 8.0, ry, b[2] - 16.0, 26.0];
                super::edit_badge(ui, rb, false);
                if hit {
                    ui.act(Act::Flag("winsettings", true));
                }
                ry += 28.0;
            }
            if !show_discord {
                let hit = row(ui, ry, glyph::CHAT, "discord", "Discord", "");
                let rb = [b[0] + 8.0, ry, b[2] - 16.0, 26.0];
                super::edit_badge(ui, rb, false);
                if hit {
                    ui.act(Act::Flag("discord", true));
                }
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
        let gap = 6.0;
        let round = 44.0;
        let radio_w = (r[2] - 4.0 * gap - 3.0 * round) / 2.0;
        let mut rects: Vec<(&'static str, [f32; 4])> = Vec::with_capacity(5);
        for (k, &i) in radios.iter().enumerate() {
            let b = [ui.at(r, k as f32 * (radio_w + gap), radio_w), y, radio_w, V2_QUICK_H];
            let id = layout[i];
            rects.push((id, b));
            let idx = if id == "wifi" { 0 } else { 1 };
            self.radio_tile(ui, b, idx, &network, false);
        }
        for (k, &i) in customs.iter().enumerate().take(3) {
            let b = [ui.at(r, 2.0 * (radio_w + gap) + k as f32 * (round + gap), round), y, round, V2_QUICK_H];
            let id = layout[i];
            rects.push((id, b));
            self.v2_quick_slot(ui, b, i);
        }
        if self.editing {
            self.drag_swap(ui, false, &rects, |ui, item, at| {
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

    /// Compact icon-only quick slot inside the single-row bar; all existing click, picker and edit behaviour stays.
    fn v2_quick_slot(&mut self, ui: &mut Ui, b: [f32; 4], slot: usize) {
        let cx = ui.cx;
        let st = cx.settings;
        let id = st.start_tile(slot);
        let custom = custom_start_tile(&id);
        let (g, _key) = super::start_tile(&id);
        let picture = tile_picture_key(&id);
        let cy = b[1] + b[3] / 2.0;
        let badge = [ui.at(b, b[2] - 20.0, 18.0), b[1] + 2.0, 18.0, 18.0];
        let remove = self.editing && ui.clicked(badge);
        if id.is_empty() {
            let fill = if ui.hovered(b) { cx.theme.card_hover } else { [0.0; 4] };
            ui.quad(Quad::new(b[0], b[1], b[2], b[3], fill).radius(cx.card_radius.min(12.0)).border(1.0, cx.theme.border));
            ui.glyph(glyph::ADD, 14.0, b[0] + b[2] / 2.0, cy, cx.theme.muted);
            if ui.clicked(b) || ui.clicked_with(b, Button::Right) {
                self.picking = Some(slot);
            }
            return;
        }
        let (flag, on) = match id.as_str() {
            "clear" => ("clear", st.clear_mode),
            "ambiance" => ("ambiance", st.music_ambiance),
            "bulge" => ("bulge", st.glass_bulge),
            "capture" => ("capture", st.capture_visible),
            "autohide" => ("autohide", st.auto_hide_dock),
            "eco" => ("eco", st.eco_mode),
            _ => ("dnd", st.do_not_disturb),
        };
        let disc = [b[0] + (b[2] - 32.0) / 2.0, cy - 16.0, 32.0, 32.0];
        ui.quad(Quad::new(b[0], b[1], b[2], b[3], if ui.hovered(b) { cx.theme.card_hover } else { [0.0; 4] }).radius(12.0).border(1.0, cx.theme.border));
        ui.quad(Quad::new(disc[0], disc[1], 32.0, 32.0, if custom.is_none() && on && !self.editing { cx.theme.accent } else { cx.theme.track }).radius(16.0));
        let glyph = if custom.is_some() { tile_glyph(&id) } else { g };
        if let Some(k) = &picture {
            let at = [b[0] + (b[2] - 20.0) / 2.0, cy - 10.0, 20.0, 20.0];
            if matches!(custom, Some(("app", ..))) {
                ui.app_icon(k, at);
            } else {
                ui.loaded_icon(k, at);
            }
        } else {
            ui.glyph(glyph, 15.0, b[0] + b[2] / 2.0, cy, if custom.is_none() && on && !self.editing { theme::ink_on(cx.theme.accent) } else { cx.theme.muted });
        }
        if let Some(("url", url, _)) = custom {
            if picture.is_none() && self.icons_asked.insert(url.to_string()) {
                ui.act(Act::SiteIcon(url.to_string()));
            }
        }
        if self.editing {
            ui.icon_button(badge, glyph::CLOSE, 8.0, cx.theme.text, Some(cx.theme.track));
        }
        if remove {
            ui.act(Act::StartTile(slot, String::new()));
        } else if ui.clicked_with(b, Button::Right) || (self.editing && ui.clicked(b)) {
            self.picking = Some(slot);
        } else if ui.clicked(b) {
            if let Some((kind, target, _)) = custom {
                ui.act(if kind == "app" { Act::Launch(target.to_string()) } else { Act::Open(target.to_string()) });
                ui.close_flyout = true;
            } else if flag == "dnd" {
                ui.act(Act::Dnd(!on));
            } else {
                ui.act(Act::Flag(flag, !on));
            }
        }
    }

    /// The three non-overlapping footer zones, shared by the draw and the layout regression tests.
    fn v2_footer_zones(cx: &Cx, r: [f32; 4], ui: &mut Ui, user: &str) -> FooterZones {
        let cy = r[1] + 26.0;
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
        let h = if self.editing && self.reset_armed { V2_EDIT_BAND_H } else { V2_BAND_H };
        let band = [r[0] - 12.0, y, r[2] + 24.0, h];
        ui.quad(Quad::new(band[0], band[1], band[2], band[3], p.panel).radius(cx.card_radius.min(14.0)));
        ui.hairline(band[0] + 14.0, band[1], band[2] - 28.0);
        let cy = y + 26.0;
        if self.editing {
            let done_label = s(cx.lang, "Terminé", "Done");
            let done_w = ui.measure(&done_label, 12.0, 600) + 22.0;
            let done_r = [ui.at(r, r[2] - done_w, done_w), cy - 13.0, done_w, 26.0];
            let reset_label = cx.t(if self.reset_armed { "sysmenu.resetConfirm" } else { "sysmenu.resetLayout" });
            let rw = ui.measure(reset_label, 12.0, 500) + 16.0;
            let reset_r = [ui.at(r, r[2] - done_w - rw - 8.0, rw), cy - 13.0, rw, 26.0];
            let scene = cx.data.get("profiles").get("active").and_then(serde_json::Value::as_str).unwrap_or("");
            let label = if scene.is_empty() {
                s(cx.lang, "Modification de la disposition", "Editing layout").to_string()
            } else {
                format!("{} · {}", s(cx.lang, "Modification de la disposition", "Editing layout"), scene)
            };
            let lw = if cx.rtl { reset_r[0] + reset_r[2] + 8.0 } else { reset_r[0] - 14.0 } - (if cx.rtl { r[0] + r[2] } else { r[0] }) - 8.0;
            ui.label(&label, 12.0, 600, ui.at(r, 14.0, lw.max(40.0)), lw.max(40.0), cy, Align::Start, p.text);
            ui.quad(Quad::new(done_r[0], done_r[1], done_r[2], done_r[3], p.accent).radius(13.0));
            ui.label(&done_label, 12.0, 600, done_r[0], done_r[2], cy, Align::Center, theme::ink_on(p.accent));
            ui.quad(Quad::new(reset_r[0], reset_r[1], reset_r[2], reset_r[3], [0.0; 4]).radius(13.0).border(1.0, if self.reset_armed { with_alpha(RED, 0.9) } else { p.border }));
            ui.label(reset_label, 12.0, 500, reset_r[0], reset_r[2], cy, Align::Center, p.text);
            if self.reset_armed {
                let hint = s(cx.lang,
                    "Réinitialise les tuiles rapides, la disposition, l'ordre du pied et les éléments masqués",
                    "Resets quick tiles, layout, footer order and hidden items");
                ui.label(hint, 11.0, 400, ui.at(r, 14.0, r[2] - 28.0), r[2] - 28.0, cy + 24.0, Align::Start, p.muted);
            }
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
        let z = Self::v2_footer_zones(cx, r, ui, &user);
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
        if ui.icon_button(first_r, if power_first { glyph::POWER } else { glyph::SETTINGS }, 15.0, p.text, None) {
            if power_first { ui.act(Act::PowerMenu); } else { self.v2_gear = !self.v2_gear; self.v2_gear_just_opened = true; }
        }
        if ui.icon_button(second_r, if power_first { glyph::SETTINGS } else { glyph::POWER }, 15.0, p.text, None) {
            if power_first { self.v2_gear = !self.v2_gear; self.v2_gear_just_opened = true; } else { ui.act(Act::PowerMenu); }
        }
        // Zone B: status text, measured and ellipsized strictly between account and operations.
        let status = if hovered(ui, power_r) {
            s(cx.lang, "Verrouiller, veille, redémarrer, éteindre", "Lock, sleep, restart, shut down").to_string()
        } else if hovered(ui, gear_r) {
            s(cx.lang, "Scènes et paramètres", "Scenes and settings").to_string()
        } else {
            let ssid = cx.data.get("wifi").as_array().and_then(|l| l.iter().find(|n| crate::widgets::data::flag(n, "connected"))).map(|n| text(n, "ssid")).filter(|s| !s.is_empty());
            match ssid {
                Some(ssid) => format!("{} {}", s(cx.lang, "Connecté à", "Connected to"), ssid),
                None => {
                    let kind = cx.data.sample().map(|s| text(s, "networkType")).unwrap_or("");
                    match kind {
                        "ethernet" => "Ethernet".into(),
                        "disconnected" => s(cx.lang, "Non connecté", "Not connected").to_string(),
                        _ => cx.t("toggle.wifi").to_string(),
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
                        if !name.is_empty() && !names.iter().any(|n| n.eq_ignore_ascii_case(&name)) {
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
                        if !name.is_empty() && name != old {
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
                if !name.is_empty() && !names.iter().any(|n| n.eq_ignore_ascii_case(&name)) {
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
            ly += 40.0;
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
        let open_extra = if self.v2_scenes.bar.is_some() { 34.0 } else { 0.0 };
        let content = names.len() as f32 * row_h + open_extra;
        ui.scroll(0xF02A, view, content, |ui, off| {
            let mut ry = ly - off;
            for name in &names {
                let row = [r[0], ry, r[2], row_h - 4.0];
                let is_active = active.as_deref() == Some(name.as_str());
                if ui.hovered(row) {
                    ui.quad(Quad::new(row[0], row[1], row[2], row[3], p.hover).radius(10.0));
                }
                if is_active {
                    ui.quad(Quad::new(row[0], row[1], row[2], row[3], [0.0; 4]).radius(10.0).border(1.5, p.accent));
                }
                let dots = [ui.at(r, r[2] - 34.0, 26.0), ry + 6.0, 26.0, 24.0];
                let mut name_w = if cx.rtl { dots[0] } else { dots[0] - 8.0 } - (if cx.rtl { r[0] + r[2] } else { r[0] }) - 12.0;
                if is_active {
                    let (eb, edit) = ui.pill_button(if cx.rtl { dots[0] + dots[2] + 8.0 } else { dots[0] - 8.0 }, ry + 18.0, s(cx.lang, "Modifier la disposition", "Edit layout"), 11.0, !cx.rtl);
                    let _ = eb;
                    if edit {
                        self.v2_scenes.open = false;
                        self.editing = true;
                        ui.moving = true;
                    }
                    name_w -= eb[2] + 8.0;
                }
                name_w = name_w.max(40.0);
                ui.label(name, 13.0, 600, ui.at(r, 12.0, name_w), name_w, ry + 19.0, Align::Start, p.text);
                let bar_open = self.v2_scenes.bar.as_deref() == Some(name.as_str());
                if ui.icon_button(dots, if bar_open { glyph::CLOSE } else { '\u{22EF}' }, 12.0, p.muted, None) {
                    self.v2_scenes.bar = if bar_open { None } else { Some(name.clone()) };
                    self.v2_scenes.del_armed = false;
                }
                if !is_active && ui.clicked(row) {
                    ui.act(Act::Profile(crate::widgets::act::ProfileOp::Switch(name.clone())));
                }
                ry += row_h;
                if bar_open {
                    let (del, delete) = ui.pill_button(if cx.rtl { r[0] + 28.0 } else { r[0] + r[2] - 28.0 }, ry + 14.0,
                        s(cx.lang, if self.v2_scenes.del_armed { "Oui, supprimer" } else { "Supprimer" }, if self.v2_scenes.del_armed { "Yes, delete" } else { "Delete" }), 11.0, !cx.rtl);
                    ui.quad(Quad::new(del[0], del[1], del[2], del[3], [0.0; 4]).radius(6.0).border(1.0, with_alpha(RED, if self.v2_scenes.del_armed { 0.9 } else { 0.5 })));
                    let (_ren, rename) = ui.pill_button(if cx.rtl { del[0] + del[2] + 8.0 } else { del[0] - 8.0 }, ry + 14.0,
                        s(cx.lang, "Renommer", "Rename"), 11.0, !cx.rtl);
                    if rename {
                        self.v2_scenes.bar = None;
                        self.v2_scenes.rename_caret = Caret::default();
                        self.v2_scenes.rename = Some((name.clone(), name.clone()));
                    } else if delete {
                        if self.v2_scenes.del_armed {
                            ui.act(Act::Profile(crate::widgets::act::ProfileOp::Delete(name.clone())));
                            self.v2_scenes.bar = None;
                            self.v2_scenes.del_armed = false;
                        } else {
                            self.v2_scenes.del_armed = true;
                        }
                    }
                    ry += 34.0;
                }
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

    /// Back icon + title for a v2 secondary page. The back button schedules one Escape so it unwinds exactly
    /// the same layers (including Scenes) as the keyboard.
    fn back_header(&mut self, ui: &mut Ui, r: [f32; 4], y: f32, title: &str, p: &Palette) -> f32 {
        let cx = ui.cx;
        let cy = y + 14.0;
        let g = if cx.rtl { glyph::CHEVRON_RIGHT } else { glyph::CHEVRON_LEFT };
        if ui.icon_button([ui.at(r, 0.0, 28.0), cy - 14.0, 28.0, 28.0], g, 12.0, p.text, None) {
            ui.input.keys.push(KeyIn::Escape);
            ui.moving = true;
        }
        let tw = r[2] - 48.0;
        ui.label(title, 13.0, 600, ui.at(r, 36.0, tw), tw, cy, Align::Start, p.text);
        28.0 + V2_HEAD_GAP
    }

    /// Home tabs: `Pinned | Modes` and `All apps ›`. No `+` new-folder button in v2.
    fn home_tabs(&mut self, ui: &mut Ui, r: [f32; 4], y: f32, p: &Palette) -> f32 {
        let cx = ui.cx;
        let s = folder::s;
        let cy = y + 14.0;
        let pinned_text = cx.t("sysmenu.pinned");
        let pw = ui.measure(pinned_text, 12.0, 600) + 22.0;
        let mw = ui.measure("Modes", 12.0, 600) + 22.0;
        let modes_on = self.modes.is_open();
        let pinned_r = [ui.at(r, 0.0, pw), cy - 13.0, pw, 26.0];
        let modes_r = [ui.at(r, (if cx.rtl { mw } else { pw }) + 6.0, mw), cy - 13.0, mw, 26.0];
        let (a, b) = if modes_on { (modes_r, pinned_r) } else { (pinned_r, modes_r) };
        ui.quad(Quad::new(a[0], a[1], a[2], a[3], p.accent_soft).radius(13.0).border(1.5, p.accent));
        ui.quad(Quad::new(b[0], b[1], b[2], b[3], p.panel).radius(13.0).border(1.0, p.border));
        ui.label(pinned_text, 12.0, 600, pinned_r[0], pinned_r[2], cy, Align::Center, p.text);
        ui.label("Modes", 12.0, 600, modes_r[0], modes_r[2], cy, Align::Center, p.text);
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
        28.0 + V2_HEAD_GAP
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
        let m = self.v2_layout(ui.cx);
        let cx = ui.cx;
        let p = palette(&cx.theme);
        // One Escape per frame, consumed by the innermost v2-owned layer before the shared key chain.
        if !self.modes.is_open() {
            self.v2_back_step(ui);
        }
        self.v2_scenes_keys(ui);
        self.keys(ui);
        let enabled = ui.enabled;
        let blocked = self.v2_menu.is_some() || self.v2_gear;
        if blocked {
            ui.enabled = false;
        }
        let mut y = r[1];
        // Search pill (present on every view, including Modes).
        ui.quad(Quad::new(r[0], y, r[2], SEARCH_H, p.track).radius(SEARCH_H / 2.0).border(1.0, p.border));
        ui.glyph(glyph::SEARCH, 14.0, ui.at(r, 18.0, 14.0) + 7.0, y + SEARCH_H / 2.0, p.muted);
        ui.edit_line(
            [ui.at(r, 42.0, r[2] - 60.0), y, r[2] - 60.0, SEARCH_H],
            &self.query,
            cx.t("sysmenu.searchPlaceholder"),
            if self.renaming.is_none() && self.adding != Some(Adding::Site) { Some(&mut self.caret) } else { None },
            14.0,
        );
        y += SEARCH_H + V2_SEARCH_GAP;
        let (cmds, grid, searching) = self.results(cx);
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
            self.back_header(ui, r, y, &title, &p)
        };
        debug_assert!((y - r[1] - m.body_y).abs() < 0.01);
        let grid_top = y;
        let mut content_bottom = y;
        if self.modes.is_open() {
            self.modes.v2_page(ui, r, y, m.body_h);
            content_bottom += m.body_h;
        } else if self.v2_scenes.open {
            content_bottom += self.v2_scenes_page(ui, r, y, m.body_h, &p);
        } else if self.picking.is_some() {
            if let Some(slot) = self.picking {
                self.picker(ui, r, y, slot);
            }
            content_bottom += m.body_h;
        } else if let Some(i) = self.radio_list {
            let on = self.radio(cx, i);
            system::radio_list(ui, r, y, i, on);
            content_bottom += m.body_h;
        } else if self.all_apps && !searching {
            content_bottom += self.all_list(ui, r, y, m.body_h);
        } else if !home {
            content_bottom = self.v2_results_body(ui, r, y, m.body_h, &cmds, &grid, searching, &p);
        } else {
            let pop = if self.v2_gear { self.v2_gear_rect(cx, r, r[1] + m.footer_y) } else { self.v2_menu_rect(cx, [r[0], grid_top, r[2], m.content_h - (grid_top - r[1])]) };
            self.v2_grid_with_drag(ui, r, y, &m, &grid, pop, &p);
            y += m.home_body_h + V2_BODY_GAP;
            if !blocked {
                y += self.v2_quick_row(ui, r, y);
            } else {
                y += V2_QUICK_H;
            }
            content_bottom = y;
        }
        debug_assert!((content_bottom - (r[1] + m.footer_y - V2_QUICK_GAP)).abs() < 0.01);
        self.v2_footer_band(ui, r, r[1] + m.footer_y, &p);
        ui.enabled = enabled;
        let pop_area = [r[0], grid_top, r[2], m.content_h - (grid_top - r[1])];
        if self.v2_menu.is_some() {
            self.v2_draw_menu(ui, pop_area, &p);
        } else if self.v2_gear {
            self.v2_draw_gear(ui, r, r[1] + m.footer_y, &p);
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
        let pop = self.v2_menu_rect(ui.cx, [r[0], gy, r[2], area]);
        self.v2_cells(ui, r, gy, grid, (area / CELL_H) as usize, pop, p);
        y + body_h
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{DockWidget, WIDTH};
    use crate::ui::theme::{contrast, theme};
    use crate::widgets::{Data, FLYOUT_MAX_H};

    #[test]
    fn t01_switch_is_opt_in() {
        // The default field is the old menu; tests set the field directly.
        assert!(!StartMenu::default().v2);
        // Only the exact value "1" enables v2.
        assert_eq!(std::env::var("LUCENT_START_V2").is_ok_and(|v| v == "1"), enabled());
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
                let expected = V2_BASE_H + if pins > COLS * 2 { V2_THIRD_ROW } else { 0.0 } - 2.0 * FLYOUT_PAD;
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
                    let layout = m.v2_layout(&cx);
                    assert_eq!(used, expected, "{size_id}, {pins} pins, {name}: frame height");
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
        let layout = m.v2_layout(&cx);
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
        let layout = m.v2_layout(&cx);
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
        let layout = m.v2_layout(&cx);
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
                let z = StartMenu::v2_footer_zones(&cx, r, &mut u, user);
                let ops = [z.power[0].min(z.gear[0]), z.status[1], (z.power[0] + z.power[2]).max(z.gear[0] + z.gear[2]) - z.power[0].min(z.gear[0]), 36.0];
                assert!(!StartMenu::overlaps(z.acc, z.status), "account vs status ({rtl}, {})", user.len());
                assert!(!StartMenu::overlaps(z.status, ops), "status vs operations ({rtl}, {})", user.len());
                assert!(!StartMenu::overlaps(z.acc, ops), "account vs operations ({rtl}, {})", user.len());
                assert!(z.status[2] > 40.0, "status keeps usable width");
                assert!(inside(ops, (z.power[0] + z.power[2] / 2.0, z.power[1] + z.power[3] / 2.0)));
                assert!(inside(ops, (z.gear[0] + z.gear[2] / 2.0, z.gear[1] + z.gear[3] / 2.0)));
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
        let layout = m.v2_layout(&cx);
        let y = r[1] + layout.body_y;
        let footer_y = r[1] + layout.footer_y;
        let (p, _) = flyout(&mut m, &cx, r, crate::widgets::ui::Input { cursor: (-9.0, -9.0), ..Default::default() });
        assert_eq!(y + m.v2_scenes_page(&mut Ui::new(
            &mut crate::ui::paint::Painter::new(1.0, (700.0, 900.0)), &mut Fixed,
            &mut crate::widgets::ui::Input::default(), &mut Vec::new(), &cx, 1.0,
        ), r, y, layout.body_h, &palette(&fx.theme)), footer_y - V2_QUICK_GAP);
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
            StartMenu { v2: true, v2_menu: Some(Menu::folder(0, [30.0, 130.0, 80.0, 80.0])), groups: vec![super::super::Group { name: "G".into(), apps: vec![a], id: 1 }], ..Default::default() },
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
            m.v2_menu = Some(Menu { target: MenuTarget::App(a.clone()), anchor: [0.0; 4], pair: Some(a.clone()), uninstall_armed: false, just_opened: false });
            m.v2_pair_target(&mut Ui::new(&mut p, &mut fixed, &mut input, &mut acts, &cx, 1.0), other);
            assert_eq!(m.groups, groups);
            assert!(acts.is_empty());
        }
        // A valid target creates one folder and saves it.
        m.v2_menu = Some(Menu { target: MenuTarget::App(a.clone()), anchor: [0.0; 4], pair: Some(a.clone()), uninstall_armed: false, just_opened: false });
        m.v2_pair_target(&mut Ui::new(&mut p, &mut fixed, &mut input, &mut acts, &cx, 1.0), &c);
        assert!(m.groups.iter().any(|g| g.apps.contains(&a) && g.apps.contains(&c)));
        assert!(acts.iter().any(|a| matches!(a, Act::NoteSave(..))));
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
            v2_menu: Some(Menu::folder(0, [20.0, 100.0, 80.0, 80.0])),
            ..Default::default()
        };
        let area = [20.0, 100.0, WIDTH - 2.0 * FLYOUT_PAD, 300.0];
        let b_pop = m.v2_menu_rect(&cx, area).unwrap();
        let mut p = crate::ui::paint::Painter::new(1.0, (700.0, 900.0));
        let mut input = click_at(b_pop[0] + 40.0, b_pop[1] + 34.0 + 28.0 + 13.0);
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
        let mut input = click_at(b[0] + 40.0, b[1] + 34.0 + 4.0 * 28.0 + 13.0);
        let mut acts = Vec::new();
        let mut fixed = Fixed;
        let pal = palette(&fx.theme);
        let mut u = Ui::new(&mut p, &mut fixed, &mut input, &mut acts, &cx, 1.0);
        m.v2_draw_menu(&mut u, area, &pal);
        assert!(!acts.iter().any(|a| matches!(a, Act::Uninstall(..))), "first click only arms");
        assert!(m.v2_menu.as_ref().is_some_and(|m| m.uninstall_armed));

        let mut input = click_at(b[0] + 40.0, b[1] + 34.0 + 4.0 * 28.0 + 13.0);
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
        let mut input = click_at(gear[0] + 40.0, gear[1] + 8.0 + 3.0 * 28.0 + 13.0);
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
        let layout = m0.v2_layout(&cx);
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
        let del_x = r[0] + r[2] - 60.0;
        let del_y = y + 42.0 + 14.0;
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
        let layout = m0.v2_layout(&cx);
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
        let layout = m.v2_layout(&cx);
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
        let layout = m.v2_layout(&cx);
        let back = || click_at(r[0] + 14.0, r[1] + layout.body_y + 14.0);
        flyout(&mut m, &cx, r, back());
        // The back button schedules one Escape, consumed on the following frame.
        flyout(&mut m, &cx, r, crate::widgets::ui::Input { keys: vec![KeyIn::Escape], ..Default::default() });
        assert!(!m.v2_scenes.new_open && m.v2_scenes.open, "back unwinds only one layer");
        flyout(&mut m, &cx, r, back());
        flyout(&mut m, &cx, r, crate::widgets::ui::Input { keys: vec![KeyIn::Escape], ..Default::default() });
        assert!(!m.v2_scenes.open, "a second back leaves Scenes");
    }
}
