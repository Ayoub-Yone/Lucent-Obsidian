//! Opt-in Start menu v2 (`LUCENT_START_V2=1`). Kept in a sibling module so the default menu in `start.rs`
//! stays byte-for-byte in behaviour. All colours derive from the current theme and accent; no prototype
//! hex values are copied.

use std::sync::atomic::Ordering;

use lucent_render::{Quad, Rgba};

use crate::widgets::ui::{Ui, glyph, inside};
use super::{Adding, StartMenu, CELL_H, COLS, SEARCH_H, SHOW_ALL};
use crate::ui::paint::Align;
use crate::ui::theme::{self, Theme};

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
        self.keys(ui);
        let cx = ui.cx;
        let p = palette(&cx.theme);
        let mut y = r[1];
        // Search pill.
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
        // Home tabs; navigation is wired in the next commit.
        let cy = y + 14.0;
        let pw = ui.measure("Pinned", 12.0, 600) + 22.0;
        let mw = ui.measure("Modes", 12.0, 600) + 22.0;
        let pinned_r = [ui.at(r, 0.0, pw), cy - 13.0, pw, 26.0];
        ui.quad(Quad::new(pinned_r[0], pinned_r[1], pinned_r[2], pinned_r[3], p.accent_soft).radius(13.0).border(1.5, p.accent));
        ui.label("Pinned", 12.0, 600, pinned_r[0], pinned_r[2], cy, Align::Center, p.text);
        let modes_r = [ui.at(r, pinned_r[2] + 6.0, mw), cy - 13.0, mw, 26.0];
        ui.quad(Quad::new(modes_r[0], modes_r[1], modes_r[2], modes_r[3], p.panel).radius(13.0).border(1.0, p.border));
        ui.label("Modes", 12.0, 600, modes_r[0], modes_r[2], cy, Align::Center, p.text);
        ui.pill_button(if cx.rtl { r[0] } else { r[0] + r[2] }, cy, cx.t("sysmenu.results"), 12.0, !cx.rtl);
        y += 28.0 + 6.0;
        // Pinned grid: base two rows, a third row only when more than 12 items (6 x 3 cap).
        let (_, grid, _) = self.results(cx);
        let rows = if grid.len() > COLS * 2 { 3 } else { 2 };
        let cw = r[2] / COLS as f32;
        let slot = |ui: &Ui, k: usize| [ui.at(r, (k % COLS) as f32 * cw, cw), y + (k / COLS) as f32 * CELL_H, cw - 4.0, CELL_H - 4.0];
        for (k, item) in grid.iter().enumerate() {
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme::{contrast, theme};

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
}
