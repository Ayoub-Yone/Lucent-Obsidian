//! Opt-in Start menu v2 (`LUCENT_START_V2=1`). Kept in a sibling module so the default menu in `start.rs`
//! stays byte-for-byte in behaviour. All colours derive from the current theme and accent; no prototype
//! hex values are copied.

use std::sync::atomic::Ordering;

use lucent_render::{Quad, Rgba};

use crate::widgets::ui::{KeyIn, Ui, glyph, inside};
use crate::widgets::data::text;
use super::{Adding, Caret, StartMenu, CELL_H, COLS, CMD_H, LIST_H, ROWS, SEARCH_H, SHOW_ALL};
use crate::ui::paint::Align;
use crate::ui::theme::{self, Theme};
use crate::widgets::{folder, system};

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
        if self.modes.is_open() {
            return self.modes.page(ui, r);
        }
        // Only v2-owned layers consume Escape before the shared priority chain in `keys`.
        if self.picking.is_some() || self.adding.is_some() {
            self.esc_layer(ui, |m, _| { m.picking = None; m.adding = None; });
        }
        self.keys(ui);
        let cx = ui.cx;
        let p = palette(&cx.theme);
        let mut y = r[1];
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
        let secondary = !self.query.is_empty() || self.radio_list.is_some() || self.picking.is_some() || self.all_apps;
        if secondary {
            let title = if let Some(i) = self.radio_list {
                cx.t(if i == 0 { "sysmenu.wifi" } else { "sysmenu.bluetooth" }).to_string()
            } else if self.picking.is_some() {
                folder::s(cx.lang, "Choisir une fonction", "Choose a shortcut").to_string()
            } else if self.all_apps && !searching {
                cx.t("sysmenu.allApps").to_string()
            } else {
                cx.t("sysmenu.results").to_string()
            };
            y += self.back_header(ui, r, y, &title, &p);
            if self.picking.is_some() {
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
                y = self.v2_results_body(ui, r, y, &cmds, &grid, searching, p);
            }
            return y + self.footer_band(ui, r, y);
        }
        y += self.home_tabs(ui, r, y, &p);
        // Pinned grid: base two rows, a third row only when more than 12 items (6 x 3 cap).
        let rows = if grid.len() > COLS * 2 { 3 } else { 2 };
        let cw = r[2] / COLS as f32;
        let slot = |ui: &Ui, k: usize| [ui.at(r, (k % COLS) as f32 * cw, cw), y + (k / COLS) as f32 * CELL_H, cw - 4.0, CELL_H - 4.0];
        for (k, item) in grid.iter().enumerate().take(COLS * rows) {
            let b = slot(ui, k);
            if ui.enabled && inside(b, ui.input.cursor) {
                ui.quad(Quad::new(b[0], b[1], b[2], b[3], p.hover).radius(14.0));
            }
            self.cell(ui, item, b);
        }
        y += rows as f32 * CELL_H + 14.0;
        y += self.quick_row(ui, r, y);
        y + self.footer_band(ui, r, y)
    }

    /// Search results / commands body shared by home search and the v2 search page.
    fn v2_results_body(&mut self, ui: &mut Ui, r: [f32; 4], mut y: f32, cmds: &[crate::widgets::search::Item], grid: &[super::Item], searching: bool, p: Palette) -> f32 {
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
        let cell = pick.and_then(|i| i.checked_sub(cmds.len()));
        let cw = r[2] / COLS as f32;
        for (k, item) in grid.iter().enumerate() {
            let b = [ui.at(r, (k % COLS) as f32 * cw, cw), y + (k / COLS) as f32 * CELL_H, cw - 4.0, CELL_H - 4.0];
            if ui.enabled && inside(b, ui.input.cursor) || cell == Some(k) && searching {
                ui.quad(Quad::new(b[0], b[1], b[2], b[3], p.hover).radius(14.0));
            }
            self.cell(ui, item, b);
        }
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
            let cx = parts.cx(&data, "start");
            let states: [(&str, StartMenu); 6] = [
                ("home", StartMenu { v2: true, ..Default::default() }),
                ("all apps", StartMenu { v2: true, all_apps: true, ..Default::default() }),
                ("search", StartMenu { v2: true, query: "a".into(), ..Default::default() }),
                ("wifi", StartMenu { v2: true, radio_list: Some(0), ..Default::default() }),
                ("bluetooth", StartMenu { v2: true, radio_list: Some(1), ..Default::default() }),
                ("editing", StartMenu { v2: true, editing: true, ..Default::default() }),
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
}
