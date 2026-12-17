//! « Gaming Hub »: every game found on this PC (lucent-core `games`: Steam, Epic, Riot, then game shortcuts), one click
//! to play, and the « Mode jeu » switch (the dock steps back and Lucent goes quiet while a game is in front).

use serde_json::Value;

use super::answer::Tweak;
use super::data::text;
use super::ui::{Ui, glyph};
use super::{Act, Cx, DockWidget, Need, Span};
use crate::ui::paint::Align;

pub fn make(id: &str) -> Option<Box<dyn DockWidget>> {
    match id {
        "games" => Some(Box::new(Hub)),
        "launcher" => Some(Box::new(Launcher)),
        _ => None,
    }
}

/// « Jeux »: one click opens the launcher (Settings › Gaming).
struct Launcher;

impl DockWidget for Launcher {
    fn tile(&mut self, ui: &mut Ui, r: [f32; 4], span: Span) {
        let cx = ui.cx;
        if ui.card(r, true) {
            ui.act(Act::Launch(super::act::GAMES_APP.into()));
        }
        let cy = r[1] + r[3] / 2.0;
        if span == Span::One {
            return ui.app_icon(super::act::GAMES_APP, [r[0] + (r[2] - 24.0) / 2.0, cy - crate::widgets::ls(12.0), 24.0, 24.0]);
        }
        ui.app_icon(super::act::GAMES_APP, [ui.at(r, 10.0, 24.0), cy - crate::widgets::ls(12.0), 24.0, 24.0]);
        let (x, w) = (42.0, r[2] - 52.0);
        ui.label(cx.t("widget.launcher.name"), cx.size.font, 600, ui.at(r, x, w), w, cy, Align::Start, cx.theme.text);
    }
}

const COLUMNS: usize = 4;
const CELL_W: f32 = 80.0;
const CELL_H: f32 = 84.0;
const ICON: f32 = 44.0;

struct Hub;

impl DockWidget for Hub {
    fn tile(&mut self, ui: &mut Ui, r: [f32; 4], span: Span) {
        let cx = ui.cx;
        if ui.card(r, true) {
            ui.toggle_flyout = true;
        }
        let cy = r[1] + r[3] / 2.0;
        let accent = cx.theme.accent;
        if span == Span::One {
            ui.glyph(glyph::GAME, 18.0, r[0] + r[2] / 2.0, cy, accent);
            return;
        }
        ui.glyph(glyph::GAME, 18.0, ui.at(r, 10.0, 18.0) + 9.0, cy, accent);
        let x = 10.0 + 18.0 + 8.0;
        let w = r[2] - x - 10.0;
        ui.label(lucent_core::i18n::bi(cx.lang, "Jeux", "Games"), cx.size.font, 600, ui.at(r, x, w), w, cy - crate::widgets::ls(7.0), Align::Start, cx.theme.text);
        let line = if cx.settings.game_mode {
            lucent_core::i18n::bi(cx.lang, "Mode jeu actif", "Game mode on")
        } else {
            lucent_core::i18n::bi(cx.lang, "Mode jeu coupé", "Game mode off")
        };
        ui.label(line, cx.size.small, 400, ui.at(r, x, w), w, cy + crate::widgets::ls(8.0), Align::Start, cx.theme.muted);
    }

    fn flyout_width(&self, _cx: &Cx) -> Option<f32> {
        Some(COLUMNS as f32 * CELL_W + 24.0)
    }

    fn opened(&mut self, acts: &mut Vec<Act>) {
        acts.push(Act::Poke(Need::Games));
    }

    fn flyout(&mut self, ui: &mut Ui, r: [f32; 4]) -> f32 {
        let cx = ui.cx;
        let data = cx.data.get("games");
        let games = data.as_array().map_or(&[][..], Vec::as_slice);
        let (text_c, muted, faint) = (cx.theme.text, cx.theme.muted, cx.theme.faint);
        let mut y = r[1];
        ui.label(lucent_core::i18n::bi(cx.lang, "Jeux", "Games"), cx.size.font, 600, r[0], r[2], y + 9.0, Align::Start, text_c);
        if !games.is_empty() {
            let n = games.len().to_string();
            ui.label_ltr(&n, cx.size.small, 500, r[0], r[2], y + 9.0, if cx.rtl { Align::Start } else { Align::End }, muted);
        }
        y += 24.0;
        if games.is_empty() {
            let line = if data.is_null() {
                lucent_core::i18n::bi(cx.lang, "Recherche des jeux…", "Looking for games…")
            } else {
                lucent_core::i18n::bi(cx.lang, "Aucun jeu trouvé (Steam, Epic, Riot, Battle.net…)", "No games found (Steam, Epic, Riot, Battle.net…)")
            };
            ui.label(line, 12.0, 400, r[0], r[2], y + 24.0, Align::Center, muted);
            y += 48.0;
        } else {
            let rows = games.len().div_ceil(COLUMNS);
            let content = rows as f32 * CELL_H;
            let view = [r[0], y, r[2], content.min(CELL_H * 3.5)];
            let gx = r[0] + (r[2] - COLUMNS as f32 * CELL_W) / 2.0;
            ui.scroll(1, view, content, |ui, off| {
                for (i, g) in games.iter().enumerate() {
                    let (col, row) = (i % COLUMNS, i / COLUMNS);
                    let col = if cx.rtl { COLUMNS - 1 - col } else { col };
                    let b = [gx + col as f32 * CELL_W, view[1] - off + row as f32 * CELL_H, CELL_W - 4.0, CELL_H - 4.0];
                    if b[1] + b[3] < view[1] || b[1] > view[1] + view[3] {
                        continue;
                    }
                    if ui.row(b) {
                        ui.act(Act::PlayGame(text(g, "launch").to_string(), text(g, "args").to_string()));
                        ui.close_flyout = true;
                    }
                    let icon = [b[0] + (b[2] - ICON) / 2.0, b[1] + 8.0, ICON, ICON];
                    match g.get("icon").and_then(Value::as_str).filter(|k| !k.is_empty()) {
                        Some(key) => ui.app_icon(key, icon),
                        None => ui.glyph(glyph::GAME, 22.0, icon[0] + ICON / 2.0, icon[1] + ICON / 2.0, muted),
                    }
                    ui.label(text(g, "name"), 11.0, 500, b[0] + 4.0, b[2] - 8.0, b[1] + 8.0 + ICON + 14.0, Align::Center, text_c);
                }
            });
            y += view[3];
        }
        // « Mode jeu »: the switch, and what it does.
        y += 8.0;
        ui.hairline(r[0], y, r[2]);
        y += 8.0;
        let on = cx.settings.game_mode;
        ui.label(lucent_core::i18n::bi(cx.lang, "Mode jeu", "Game mode"), 12.5, 600, ui.at(r, 4.0, r[2] - 50.0), r[2] - 50.0, y + 10.0, Align::Start, text_c);
        if ui.toggle("game", ui.at(r, r[2] - 38.0, 34.0), y + 10.0, on) {
            ui.act(Act::Tweak(Tweak::Flag("game", !on)));
        }
        y += 24.0;
        let hint = lucent_core::i18n::bi(
            cx.lang,
            "Devant un jeu, le dock se retire de tous les écrans et Lucent passe en mode efficacité : rien n'est relevé, la mémoire est rendue à Windows.",
            "With a game in front, the dock steps back on every screen and Lucent goes into efficiency mode: nothing is polled, its memory goes back to Windows.",
        );
        y += ui.wrapped(hint, 10.5, 400, r[0] + 4.0, r[2] - 8.0, y, 14.0, faint);
        y - r[1]
    }

    fn needs(&self, open: bool) -> Vec<Need> {
        if open { vec![Need::Games] } else { Vec::new() }
    }
}
