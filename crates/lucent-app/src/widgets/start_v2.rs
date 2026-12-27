//! Opt-in Start menu v2 (`LUCENT_START_V2=1`). Kept in a sibling module so the default menu in `start.rs`
//! stays byte-for-byte in behaviour. All colours derive from the current theme and accent; no prototype
//! hex values are copied.

use std::sync::atomic::Ordering;

use lucent_render::{Quad, Rgba};

use lucent_core::i18n::{self, Dock};

use crate::widgets::ui::{KeyIn, RED, Ui, glyph, inside};
use crate::widgets::data::text;
use super::{Act, Adding, App, Caret, Cx, StartMenu, CELL_H, COLS, CMD_H, LIST_H, PIN_COLORS, ROWS, SEARCH_H, SHOW_ALL, TILE_H, account, has_location, is_pinned, pin_color, regroup, unpin_from};
use crate::dock::Button;
use crate::ui::paint::Align;
use crate::ui::theme::{self, Theme, with_alpha};
use crate::widgets::{folder, search, system};

/// Read once when the widget is created; tests set `StartMenu.v2` directly instead of touching the process env.
pub(super) fn enabled() -> bool {
    std::env::var("LUCENT_START_V2").is_ok_and(|v| v == "1")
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

    fn height(&self, cx: &Cx) -> f32 {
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
                if is_pinned(cx, &app.target) {
                    rows += 1; // Make folder with…
                }
                28.0 + 6.0 + rows as f32 * 28.0 + if is_pinned(cx, &app.target) { 38.0 } else { 8.0 }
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

    /// The popover's bounds, clamped to the content area below the header. Cells inside it are skipped so their
    /// labels cannot bleed through the quad (the renderer draws all quads before all texts).
    fn v2_menu_rect(&self, cx: &Cx, area: [f32; 4]) -> Option<[f32; 4]> {
        let m = self.v2_menu.as_ref()?;
        let w = 216.0_f32.min(area[2] - 8.0);
        let h = m.height(cx).min(area[3] - 8.0);
        let x = if cx.rtl { m.anchor[0] + m.anchor[2] - w } else { m.anchor[0] }.clamp(area[0] + 4.0, area[0] + area[2] - w - 4.0);
        let y = (m.anchor[1] - 40.0).clamp(area[1] + 4.0, area[1] + area[3] - h - 4.0);
        Some([x, y, w, h])
    }

    /// Draw the grid cells, skipping those covered by the open popover.
    fn v2_cells(&mut self, ui: &mut Ui, r: [f32; 4], y: f32, items: &[super::Item], rows: usize, pop: Option<[f32; 4]>, p: &Palette) {
        let cw = r[2] / COLS as f32;
        let slot = |ui: &Ui, k: usize| [ui.at(r, (k % COLS) as f32 * cw, cw), y + (k / COLS) as f32 * CELL_H, cw - 4.0, CELL_H - 4.0];
        for (k, item) in items.iter().enumerate().take(COLS * rows) {
            let b = slot(ui, k);
            if pop.is_some_and(|c| c[0] < b[0] + b[2] && b[0] < c[0] + c[2] && c[1] < b[1] + b[3] && b[1] < c[1] + c[3]) {
                continue;
            }
            if ui.enabled && inside(b, ui.input.cursor) {
                ui.quad(Quad::new(b[0], b[1], b[2], b[3], p.hover).radius(14.0));
            }
            self.cell(ui, item, b);
        }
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
        let name_w = b[2] - 40.0;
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
            let lw = rb[2] - 40.0;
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
                    i18n::ui(cx.lang, if pinned { "menu.unpinStart" } else { "menu.pinStart" }).to_string(), p.text, false,
                )];
                if !games {
                    acts.push((A::Dock, glyph::LAYERS, i18n::dock(cx.lang, Dock::Pin).to_string(), p.text, false));
                    if search::can_elevate(&app.target) {
                        acts.push((A::Admin, glyph::CPU, i18n::ui(cx.lang, "menu.runAsAdmin").to_string(), p.text, false));
                    }
                }
                if has_location(&app.target) {
                    acts.push((A::Location, glyph::FOLDER, i18n::ui(cx.lang, "apps.openLocation").to_string(), p.text, false));
                }
                if pinned && self.query.is_empty() {
                    acts.push((A::Pair, glyph::ADD, s(cx.lang, "Créer un dossier avec…", "Make folder with…").to_string(), p.text, false));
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
                } else if pinned {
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
                let rename = row(ui, y, glyph::NOTE, s(cx.lang, "Renommer", "Rename"), p.text, false);
                y += 28.0;
                let ungroup = row(ui, y, glyph::DELETE, s(cx.lang, "Dissocier", "Ungroup"), p.text, false);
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
        let h = 34.0 + (rows + hidden) as f32 * 28.0 + 8.0;
        let x = if cx.rtl { r[0] + 4.0 } else { r[0] + r[2] - w - 4.0 };
        let y = (footer_y - h - 4.0).max(r[1] + 4.0);
        Some([x, y, w, h])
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
        let row = |ui: &mut Ui, y: f32, g: char, label: &str, sub: &str| -> bool {
            let rb = [b[0] + 8.0, y, b[2] - 16.0, 26.0];
            if ui.hovered(rb) {
                ui.quad(Quad::new(rb[0], rb[1], rb[2], rb[3], p.hover).radius(8.0));
            }
            ui.glyph(g, 12.0, ui.at(rb, 10.0, 14.0) + 7.0, y + 13.0, p.text);
            let lw = rb[2] - 40.0;
            ui.label(label, 12.0, 500, ui.at(rb, 32.0, lw), lw, y + 13.0, Align::Start, p.text);
            if !sub.is_empty() {
                ui.label(sub, 10.0, 400, ui.at(rb, 32.0, lw), lw, y + 24.0, Align::Start, p.muted);
            }
            ui.clicked(rb)
        };
        let label = if active.is_empty() { s(cx.lang, "Scènes", "Scenes").to_string() } else { active.to_string() };
        if row(ui, y, glyph::LAYERS, s(cx.lang, "Scènes", "Scenes"), &label) {
            self.v2_gear = false;
            self.v2_scenes.open = true;
            self.v2_menu = None;
            self.v2_scenes.bar = None;
            self.v2_scenes.del_armed = false;
            ui.moving = true;
        }
        y += 28.0;
        if row(ui, y, glyph::SETTINGS, s(cx.lang, "Paramètres Lucent", "Lucent settings"), "") {
            self.v2_gear = false;
            ui.act(Act::LucentSettings);
            ui.close_flyout = true;
        }
        y += 28.0;
        let (show_win, show_discord) = (cx.settings.start_show_windows_settings, cx.settings.start_show_discord);
        if show_win {
            let hit = row(ui, y, glyph::SETTINGS, s(cx.lang, "Paramètres Windows", "Windows settings"), "");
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
            let hit = row(ui, y, glyph::CHAT, "Discord", "");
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
            if row(ui, y, glyph::REFRESH, cx.t("settings.adminKeysUpdate"), "") {
                self.v2_gear = false;
                ui.act(Act::UpdateNow);
                ui.close_flyout = true;
            }
        }
        // Hidden items can be restored from ⚙ while editing.
        if self.editing {
            let mut ry = y + 28.0;
            if !show_win {
                let hit = row(ui, ry, glyph::SETTINGS, s(cx.lang, "Paramètres Windows", "Windows settings"), "");
                let rb = [b[0] + 8.0, ry, b[2] - 16.0, 26.0];
                super::edit_badge(ui, rb, false);
                if hit {
                    ui.act(Act::Flag("winsettings", true));
                }
                ry += 28.0;
            }
            if !show_discord {
                let hit = row(ui, ry, glyph::CHAT, "Discord", "");
                let rb = [b[0] + 8.0, ry, b[2] - 16.0, 26.0];
                super::edit_badge(ui, rb, false);
                if hit {
                    ui.act(Act::Flag("discord", true));
                }
            }
        }
    }

    /// The v2 footer band: edit bar, or account + status + ⚙ + power. `start_footer` order is never rewritten.
    fn v2_footer_band(&mut self, ui: &mut Ui, r: [f32; 4], y: f32, p: &Palette) -> f32 {
        let cx = ui.cx;
        let s = folder::s;
        let h = if self.editing && self.reset_armed { 70.0 } else { 52.0 };
        let band = [r[0] - 12.0, y, r[2] + 24.0, h];
        ui.quad(Quad::new(band[0], band[1], band[2], band[3], p.panel).radius(cx.card_radius.min(14.0)));
        ui.hairline(band[0] + 14.0, band[1], band[2] - 28.0);
        let cy = y + 26.0;
        if self.editing {
            let scene = cx.data.get("profiles").get("active").and_then(serde_json::Value::as_str).unwrap_or("");
            let label = if scene.is_empty() {
                s(cx.lang, "Modification de la disposition", "Editing layout").to_string()
            } else {
                format!("{} · {}", s(cx.lang, "Modification de la disposition", "Editing layout"), scene)
            };
            ui.label(&label, 12.0, 600, ui.at(r, 14.0, r[2] - 190.0), r[2] - 190.0, cy, Align::Start, p.text);
            let done_label = s(cx.lang, "Terminé", "Done");
            let done_w = ui.measure(&done_label, 12.0, 600) + 22.0;
            let done_r = [ui.at(r, r[2] - done_w, done_w), cy - 13.0, done_w, 26.0];
            ui.quad(Quad::new(done_r[0], done_r[1], done_r[2], done_r[3], p.accent).radius(13.0));
            ui.label(&done_label, 12.0, 600, done_r[0], done_r[2], cy, Align::Center, theme::ink_on(p.accent));
            let reset_label = cx.t(if self.reset_armed { "sysmenu.resetConfirm" } else { "sysmenu.resetLayout" });
            let rw = ui.measure(reset_label, 12.0, 500) + 16.0;
            let reset_r = [ui.at(r, r[2] - done_w - rw - 8.0, rw), cy - 13.0, rw, 26.0];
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
        let quick = 36.0;
        let power_r = [ui.at(r, r[2] - quick, quick), cy - quick / 2.0, quick, quick];
        let gear_r = [ui.at(r, r[2] - quick * 2.0 - 4.0, quick), cy - quick / 2.0, quick, quick];
        // Order from `start_footer` is preserved as a read-only row; v2 draws ⚙ and power at its end.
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
        let status_end = [ui.at(r, r[2] - quick * 2.0 - 12.0, quick * 2.0 + 12.0), cy - 12.0, quick * 2.0 + 12.0, 24.0];
        let room = if cx.rtl { status_end[0] - r[0] } else { r[0] + r[2] - status_end[0] - status_end[2] } - 8.0;
        ui.label(&status, 11.0, 400, ui.at(r, 0.0, room.max(40.0)), room.max(40.0), cy, Align::Start, p.muted);
        account(ui, r, cy, status_end);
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
    fn v2_scenes_page(&mut self, ui: &mut Ui, r: [f32; 4], y: f32, p: &Palette) -> f32 {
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
        let content = names.len() as f32 * row_h + 52.0;
        let height = (LIST_H - 28.0 - (ly - y)).max(80.0);
        let view = [r[0], ly, r[2], height.min(content)];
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
                ui.label(name, 13.0, 600, ui.at(r, 12.0, r[2] - 150.0), r[2] - 150.0, ry + 19.0, Align::Start, p.text);
                let dots = [ui.at(r, r[2] - 34.0, 26.0), ry + 6.0, 26.0, 24.0];
                let bar_open = self.v2_scenes.bar.as_deref() == Some(name.as_str());
                if ui.icon_button(dots, if bar_open { glyph::CLOSE } else { '\u{22EF}' }, 12.0, p.muted, None) {
                    self.v2_scenes.bar = if bar_open { None } else { Some(name.clone()) };
                    self.v2_scenes.del_armed = false;
                }
                if is_active {
                    let (eb, edit) = ui.pill_button(if cx.rtl { dots[0] + dots[2] + 8.0 } else { dots[0] - 8.0 }, ry + 18.0, s(cx.lang, "Modifier la disposition", "Edit layout"), 11.0, !cx.rtl);
                    if edit {
                        self.v2_scenes.open = false;
                        self.editing = true;
                        ui.moving = true;
                    }
                    let _ = eb;
                }
                if ui.clicked(row) && !is_active {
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
            let (nb, add) = ui.pill_button(if cx.rtl { r[0] + r[2] } else { r[0] }, ry + 14.0, s(cx.lang, "+ Nouvelle scène", "+ New scene"), 12.0, cx.rtl);
            let _ = nb;
            if add {
                self.v2_scenes.new_open = true;
                self.v2_scenes.new_name.clear();
                self.v2_scenes.new_caret = Caret::default();
            }
            ry += 36.0;
            ui.label(s(cx.lang, "Changer de scène remplace aussi la disposition de la barre et les applications épinglées",
                "Switching also changes the dock layout and pinned apps"), 11.0, 400, r[0] + 4.0, r[2] - 8.0, ry + 10.0, Align::Start, p.muted);
        });
        view[3] + (ly - y)
    }

    /// Back icon + title for a v2 secondary page.
    fn back_header(&mut self, ui: &mut Ui, r: [f32; 4], y: f32, title: &str, p: &Palette) -> f32 {
        let cx = ui.cx;
        let cy = y + 14.0;
        let g = if cx.rtl { glyph::CHEVRON_RIGHT } else { glyph::CHEVRON_LEFT };
        if ui.icon_button([ui.at(r, 0.0, 28.0), cy - 14.0, 28.0, 28.0], g, 12.0, p.text, None) {
            self.query.clear();
            self.caret = Caret::default();
            self.all_apps = false;
            self.radio_list = None;
            self.picking = None;
            self.adding = None;
            self.letters_open = false;
            self.jump = None;
            self.jump_snap = None;
            ui.input.scroll.remove(&ui.id(2));
            ui.moving = true;
        }
        ui.label(title, 13.0, 600, ui.at(r, 36.0, r[2] - 48.0), r[2] - 48.0, cy, Align::Start, p.text);
        28.0 + 6.0
    }

    /// Home tabs: `Pinned | Modes` and `All apps ›`. No `+` new-folder button in v2.
    fn home_tabs(&mut self, ui: &mut Ui, r: [f32; 4], y: f32, p: &Palette) -> f32 {
        let cx = ui.cx;
        let cy = y + 14.0;
        let pw = ui.measure("Pinned", 12.0, 600) + 22.0;
        let mw = ui.measure("Modes", 12.0, 600) + 22.0;
        let pinned_r = [ui.at(r, 0.0, pw), cy - 13.0, pw, 26.0];
        ui.quad(Quad::new(pinned_r[0], pinned_r[1], pinned_r[2], pinned_r[3], p.accent_soft).radius(13.0).border(1.5, p.accent));
        ui.label("Pinned", 12.0, 600, pinned_r[0], pinned_r[2], cy, Align::Center, p.text);
        let modes_r = [ui.at(r, pinned_r[2] + 6.0, mw), cy - 13.0, mw, 26.0];
        ui.quad(Quad::new(modes_r[0], modes_r[1], modes_r[2], modes_r[3], p.panel).radius(13.0).border(1.0, p.border));
        ui.label("Modes", 12.0, 600, modes_r[0], modes_r[2], cy, Align::Center, p.text);
        if ui.clicked(modes_r) {
            self.modes.open_list(ui);
            ui.moving = true;
        }
        let label = format!("{} ›", cx.t("sysmenu.allApps"));
        let (_, go) = ui.pill_button(if cx.rtl { r[0] } else { r[0] + r[2] }, cy, &label, 12.0, !cx.rtl);
        if go {
            self.all_apps = true;
            self.letters_open = false;
            self.jump = None;
            self.jump_snap = None;
            ui.input.scroll.remove(&ui.id(2));
            ui.moving = true;
        }
        28.0 + 6.0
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
        if self.modes.is_open() {
            return self.modes.page(ui, r);
        }
        // Only v2-owned layers consume Escape before the shared priority chain in `keys`: one layer per Esc.
        if self.v2_scenes.new_open {
            self.esc_layer(ui, |m, _| { m.v2_scenes.new_open = false; m.v2_scenes.new_name.clear(); });
        } else if self.v2_scenes.rename.is_some() {
            self.esc_layer(ui, |m, _| { m.v2_scenes.rename = None; });
        } else if self.v2_scenes.bar.is_some() {
            self.esc_layer(ui, |m, _| { m.v2_scenes.bar = None; m.v2_scenes.del_armed = false; });
        } else if self.v2_scenes.open {
            self.esc_layer(ui, |m, _| { m.v2_scenes.open = false; });
        } else if self.v2_gear {
            self.esc_layer(ui, |m, _| { m.v2_gear = false; });
        } else if self.v2_menu.as_ref().is_some_and(|m| m.pair.is_some()) {
            self.esc_layer(ui, |m, _| { if let Some(menu) = m.v2_menu.as_mut() { menu.pair = None; } });
        } else if self.v2_menu.is_some() {
            self.esc_layer(ui, |m, _| { m.v2_menu = None; });
        }
        if self.picking.is_some() || self.adding.is_some() {
            self.esc_layer(ui, |m, _| { m.picking = None; m.adding = None; });
        }
        self.v2_scenes_keys(ui);
        self.keys(ui);
        let cx = ui.cx;
        let p = palette(&cx.theme);
        let enabled = ui.enabled;
        let blocked = self.v2_menu.is_some() || self.v2_gear;
        if blocked {
            ui.enabled = false;
        }
        let mut y = r[1];
        let grid_top;
        // Search pill (present on home and secondary pages).
        ui.quad(Quad::new(r[0], y, r[2], SEARCH_H, p.track).radius(SEARCH_H / 2.0).border(1.0, p.border));
        ui.glyph(glyph::SEARCH, 14.0, ui.at(r, 18.0, 14.0) + 7.0, y + SEARCH_H / 2.0, p.muted);
        ui.edit_line(
            [ui.at(r, 42.0, r[2] - 60.0), y, r[2] - 60.0, SEARCH_H],
            &self.query,
            cx.t("sysmenu.searchPlaceholder"),
            if self.renaming.is_none() && self.adding != Some(Adding::Site) { Some(&mut self.caret) } else { None },
            14.0,
        );
        y += SEARCH_H + 12.0;
        let (cmds, grid, searching) = self.results(cx);
        let secondary = !self.query.is_empty() || self.radio_list.is_some() || self.picking.is_some() || self.all_apps || self.v2_scenes.open;
        let footer_y;
        if secondary {
            let title = if self.v2_scenes.open {
                folder::s(cx.lang, "Scènes", "Scenes").to_string()
            } else if let Some(i) = self.radio_list {
                cx.t(if i == 0 { "sysmenu.wifi" } else { "sysmenu.bluetooth" }).to_string()
            } else if self.picking.is_some() {
                folder::s(cx.lang, "Choisir une fonction", "Choose a shortcut").to_string()
            } else if self.all_apps && !searching {
                cx.t("sysmenu.allApps").to_string()
            } else {
                cx.t("sysmenu.results").to_string()
            };
            y += self.back_header(ui, r, y, &title, &p);
            grid_top = y;
            if self.v2_scenes.open {
                y += self.v2_scenes_page(ui, r, y, &p);
            } else if self.picking.is_some() {
                if let Some(slot) = self.picking {
                    self.picker(ui, r, y, slot);
                }
                y += ROWS as f32 * CELL_H + 14.0;
            } else if let Some(i) = self.radio_list {
                let on = self.radio(cx, i);
                system::radio_list(ui, r, y, i, on);
                y += ROWS as f32 * CELL_H + 14.0;
            } else if self.all_apps && !searching {
                y += self.all_list(ui, r, y, LIST_H - 28.0);
            } else {
                y = self.v2_results_body(ui, r, y, &cmds, &grid, searching, &p);
            }
            footer_y = y;
            y += self.v2_footer_band(ui, r, y, &p);
        } else {
            y += self.home_tabs(ui, r, y, &p);
            grid_top = y;
            // Pinned grid: base two rows, a third row only when more than 12 items (6 x 3 cap).
            let rows = if grid.len() > COLS * 2 { 3 } else { 2 };
            let area = [r[0], grid_top, r[2], rows as f32 * CELL_H + 14.0 + 2.0 * (TILE_H + 6.0) + 8.0 + 70.0];
            let quick_h = 2.0 * (TILE_H + 6.0) + 8.0;
            footer_y = grid_top + rows as f32 * CELL_H + 14.0 + quick_h;
            let pop = if self.v2_gear {
                self.v2_gear_rect(ui.cx, r, footer_y)
            } else {
                self.v2_menu_rect(ui.cx, area)
            };
            if pop.is_none() {
                self.drag_step(ui, &grid, None);
            }
            self.v2_cells(ui, r, y, &grid, rows, pop, &p);
            y += rows as f32 * CELL_H + 14.0;
            if !blocked {
                y += self.quick_row(ui, r, y);
            } else {
                y += quick_h;
            }
            y += self.v2_footer_band(ui, r, y, &p);
        }
        ui.enabled = enabled;
        let used = y - r[1];
        if self.v2_menu.is_some() {
            let area = [r[0], grid_top, r[2], used - (grid_top - r[1])];
            self.v2_draw_menu(ui, area, &p);
        } else if self.v2_gear {
            self.v2_draw_gear(ui, r, footer_y, &p);
        }
        used
    }

    /// Search results / commands body shared by home search and the v2 search page.
    fn v2_results_body(&mut self, ui: &mut Ui, r: [f32; 4], mut y: f32, cmds: &[crate::widgets::search::Item], grid: &[super::Item], searching: bool, p: &Palette) -> f32 {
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
        y += taken;
        let area = ROWS as f32 * CELL_H - taken;
        if grid.is_empty() && cmds.is_empty() {
            let msg = if searching && text(cx.data.get("search"), "query") == self.query { cx.t("search.noResults") } else { "" };
            ui.wrapped(msg, 12.0, 400, r[0] + 40.0, r[2] - 80.0, y + area / 2.0 - 16.0, 16.0, p.muted);
        }
        let pop = self.v2_menu_rect(ui.cx, [r[0], y, r[2], area + 52.0]);
        self.v2_cells(ui, r, y, grid, ROWS, pop, p);
        y + area
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{DockWidget, WIDTH};
    use crate::ui::theme::{contrast, theme};
    use crate::widgets::{FLYOUT_MAX_H, FLYOUT_PAD};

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

    #[test]
    fn t03_v2_views_fit_the_card() {
        use crate::widgets::{CxParts, Data};
        let settings = lucent_core::storage::settings::Settings::default();
        let theme = theme("dark", "");
        for (size_id, lang) in [("medium", lucent_core::i18n::Lang::En), ("large", lucent_core::i18n::Lang::Fr), ("xs", lucent_core::i18n::Lang::Ar)] {
            let size = crate::ui::theme::size(size_id);
            let parts = CxParts { settings: &settings, theme: &theme, size: &size, lang, now: chrono::Local::now(), card_radius: 14.0, icons: &Default::default(), pictures: &Default::default() };
            let mut data = Data::default();
            let nets: Vec<serde_json::Value> = (0..40).map(|i| serde_json::json!({ "name": format!("Net {i}"), "ssid": format!("Net {i}"), "id": format!("{i}") })).collect();
            data.apply("wifi", nets.clone().into());
            data.apply("bluetooth", nets.into());
            data.apply("apps:all", serde_json::json!([{ "name": "A", "path": "a.lnk" }]).into());
            data.apply("dock:pins", serde_json::json!([{ "name": "A", "path": "C:\\a.exe" }]).into());
            data.apply("profiles", serde_json::json!({ "active": "Scene 1", "names": ["Scene 1", "Scene 2"] }).into());
            let cx = parts.cx(&data, "start");
            let states: [(&str, StartMenu); 10] = [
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
            ];
            for (name, mut m) in states {
                let r = [20.0, 20.0, WIDTH - 2.0 * FLYOUT_PAD, 600.0];
                let mut p = crate::ui::paint::Painter::new(1.0, (700.0, 900.0));
                let mut input = crate::widgets::ui::Input { cursor: (-9.0, -9.0), ..Default::default() };
                let (mut acts, mut fixed) = (Vec::new(), Fixed);
                let used = m.flyout(&mut Ui::new(&mut p, &mut fixed, &mut input, &mut acts, &cx, 1.0), r);
                assert!(used + 2.0 * FLYOUT_PAD <= FLYOUT_MAX_H, "{size_id}, {name}: {used} is cut off");
            }
        }
    }

    #[test]
    fn t04_v2_escape_steps_back_once() {
        use crate::widgets::{CxParts, Data};
        let settings = lucent_core::storage::settings::Settings::default();
        let theme = theme("dark", "");
        let size = crate::ui::theme::size("medium");
        let parts = CxParts { settings: &settings, theme: &theme, size: &size, lang: lucent_core::i18n::Lang::En, now: chrono::Local::now(), card_radius: 14.0, icons: &Default::default(), pictures: &Default::default() };
        let data = Data::default();
        let cx = parts.cx(&data, "start");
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
            crate::widgets::Cx {
                data,
                settings: &self.settings,
                theme: &self.theme,
                size: &self.size,
                lang: lucent_core::i18n::Lang::En,
                rtl: false,
                now: chrono::Local::now(),
                instance: "start",
                card_radius: 14.0,
                icons: &self.icons,
                pictures: &self.pictures,
            }
        }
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
        // Draw the gear popover through the public path.
        let mut p = crate::ui::paint::Painter::new(1.0, (700.0, 900.0));
        let area = [r[0], 100.0, r[2], 300.0];
        let footer_y = area[1] + area[3];
        let mut input = crate::widgets::ui::Input::default();
        let mut u = Ui::new(&mut p, &mut fixed, &mut input, &mut acts, &cx, 1.0);
        m.v2_draw_gear(&mut u, r, footer_y, &pal);
        let texts: Vec<&str> = p.texts.iter().map(|t| t.text.as_str()).collect();
        assert!(texts.contains(&"Scenes"), "Scenes is always in ⚙");
        assert!(!texts.iter().any(|t| t.contains("Windows settings") || t.contains("Discord")), "hidden items stay hidden");
        // Editing adds them back with a + badge and `Act::Flag` restores them.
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
        let y = r[1] + SEARCH_H + 12.0 + 34.0;
        let pal = palette(&fx.theme);
        let mut acts = Vec::new();
        let mut fixed = Fixed;
        // Switch S2 by clicking its row.
        let mut m = StartMenu { v2: true, v2_scenes: Scenes { open: true, ..Default::default() }, ..Default::default() };
        let mut p = crate::ui::paint::Painter::new(1.0, (700.0, 900.0));
        let mut input = click_at(r[0] + 60.0, y + 42.0 + 18.0);
        m.v2_scenes_page(&mut Ui::new(&mut p, &mut fixed, &mut input, &mut acts, &cx, 1.0), r, y, &pal);
        assert!(acts.iter().any(|a| matches!(a, Act::Profile(ProfileOp::Switch(s)) if s == "S2")));
        acts.clear();
        // Delete S1: first click arms, second emits Delete.
        let mut m = StartMenu { v2: true, v2_scenes: Scenes { open: true, bar: Some("S1".into()), ..Default::default() }, ..Default::default() };
        let del_x = r[0] + r[2] - 60.0;
        let del_y = y + 42.0 + 14.0;
        let mut p = crate::ui::paint::Painter::new(1.0, (700.0, 900.0));
        let mut input = click_at(del_x, del_y);
        m.v2_scenes_page(&mut Ui::new(&mut p, &mut fixed, &mut input, &mut acts, &cx, 1.0), r, y, &pal);
        assert!(m.v2_scenes.del_armed, "first click only arms delete");
        assert!(!acts.iter().any(|a| matches!(a, Act::Profile(ProfileOp::Delete(_)))));
        let mut p = crate::ui::paint::Painter::new(1.0, (700.0, 900.0));
        let mut input = click_at(del_x, del_y);
        m.v2_scenes_page(&mut Ui::new(&mut p, &mut fixed, &mut input, &mut acts, &cx, 1.0), r, y, &pal);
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

        // active still old: wait, no editing.
        m.v2_finish_new(&mut Ui::new(&mut p, &mut fixed, &mut input, &mut acts, &cx, 1.0));
        assert!(!m.editing);
        // active updated to default generated name: Rename then editing.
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
        let y = r[1] + SEARCH_H + 12.0 + 34.0;
        let pal = palette(&fx.theme);
        let mut p = crate::ui::paint::Painter::new(1.0, (700.0, 900.0));
        let mut input = click_at(r[0] + r[2] - 28.0, y + 20.0);
        let mut acts = Vec::new();
        let mut fixed = Fixed;
        let mut m = StartMenu { v2: true, v2_scenes: Scenes { open: true, ..Default::default() }, ..Default::default() };
        m.v2_scenes_page(&mut Ui::new(&mut p, &mut fixed, &mut input, &mut acts, &cx, 1.0), r, y, &pal);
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
}
