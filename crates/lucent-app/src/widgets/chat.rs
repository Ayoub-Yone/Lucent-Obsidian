//! « Chat IA »: a conversation with the AIs whose official CLI is installed (`providers::chat`), the AI picked per
//! message from a row of chips. Lucent keeps the conversation and sends all of it with each message, so the next
//! reply can come from another AI that sees everything said before.
//
// shortcut: the conversation lives in memory and ends with Lucent; store it in `kv` if chats should survive a restart.
// shortcut: a reply shows once complete (no word-by-word streaming); read the CLIs' stream-json output to stream.

use lucent_core::providers::chat::CHAT_AIS;
use lucent_render::Quad;
use serde_json::Value;

use super::caret::Caret;
use super::data::{num, text};
use super::ui::{KeyIn, RED, Ui, glyph};
use super::{Act, Cx, DockWidget, Span};
use crate::ui::paint::Align;
use crate::ui::theme::with_alpha;

pub fn make(id: &str) -> Option<Box<dyn DockWidget>> {
    (id == "ai-chat").then(|| Box::new(Chat::default()) as Box<dyn DockWidget>)
}

/// Longest message typed (chars).
const MAX_DRAFT: usize = 4000;
const TEXT: f32 = 12.5;
const LINE: f32 = 18.0;
const HEAD: f32 = 18.0;
const GAP: f32 = 12.0;
/// The conversation scrolls past this height.
const VIEW: f32 = 340.0;

#[derive(Default)]
struct Chat {
    /// `(who, text)`: `user` or an AI id.
    turns: Vec<(String, String)>,
    draft: String,
    caret: Caret,
    ai: Option<&'static str>,
    /// The request waiting for its reply (id, AI).
    pending: Option<(u64, &'static str)>,
    next_id: u64,
    error: Option<String>,
    /// Wrapped lines of each turn, for (turn count, text width): turns are only appended or all cleared.
    layout: Option<(usize, u32, Vec<Vec<String>>)>,
    /// Turn count and pending state last painted: a change scrolls to the newest line.
    seen: (usize, bool),
}

fn static_id(id: &str) -> Option<&'static str> {
    CHAT_AIS.iter().copied().find(|a| *a == id)
}

fn ai_name(id: &str) -> &'static str {
    super::ai::provider(id).map_or("AI", |(_, n)| n)
}

/// The AIs with their CLI installed (`chat:ais`), in button order.
fn installed(cx: &Cx) -> Vec<&'static str> {
    cx.data.get("chat:ais").as_array().into_iter().flatten().filter_map(|v| static_id(v.as_str()?)).collect()
}

/// `text` wrapped to `w`, its own line breaks kept (an empty line stays one blank line).
fn wrap(ui: &mut Ui, text: &str, w: f32) -> Vec<String> {
    let mut out = Vec::new();
    for para in text.trim().lines() {
        let lines = crate::settings::wrap_lines(ui, para, TEXT, w);
        if lines.is_empty() {
            out.push(String::new());
        } else {
            out.extend(lines);
        }
    }
    out
}

impl Chat {
    /// Take the reply to the pending request, if it came.
    fn take_reply(&mut self, cx: &Cx) {
        let Some((id, who)) = self.pending else { return };
        let v: &Value = cx.data.get("chat:reply");
        if num(v, "id") != Some(id as f64) {
            return;
        }
        self.pending = None;
        match v.get("text").and_then(Value::as_str) {
            Some(t) => self.turns.push((who.to_string(), t.to_string())),
            None => self.error = Some(text(v, "error").to_string()),
        }
    }

    fn send(&mut self, ui: &mut Ui) {
        let Some(ai) = self.ai else { return };
        let msg = self.draft.trim().to_string();
        if msg.is_empty() || self.pending.is_some() {
            return;
        }
        self.turns.push(("user".into(), msg));
        self.next_id += 1;
        ui.act(Act::Chat(self.next_id, ai, self.turns.clone()));
        self.pending = Some((self.next_id, ai));
        self.draft.clear();
        self.caret = Caret::default();
        self.error = None;
    }

    fn lines(&mut self, ui: &mut Ui, w: f32) -> &[Vec<String>] {
        let key = (self.turns.len(), w as u32);
        if self.layout.as_ref().is_none_or(|(n, lw, _)| (*n, *lw) != key) {
            let lines = self.turns.iter().map(|(_, t)| wrap(ui, t, w)).collect();
            self.layout = Some((key.0, key.1, lines));
        }
        &self.layout.as_ref().unwrap().2
    }
}

impl DockWidget for Chat {
    fn tile(&mut self, ui: &mut Ui, r: [f32; 4], span: Span) {
        let cx = ui.cx;
        self.take_reply(cx);
        if ui.card(r, true) {
            ui.toggle_flyout = true;
        }
        let cy = r[1] + r[3] / 2.0;
        let (text_c, muted, accent) = (cx.theme.text, cx.theme.muted, cx.theme.accent);
        let font = cx.size.font;
        if span == Span::One {
            ui.glyph(glyph::CHAT, 17.0, r[0] + r[2] / 2.0, cy, accent);
            return;
        }
        ui.glyph(glyph::CHAT, 17.0, ui.at(r, 10.0, 17.0) + 8.5, cy, accent);
        let x = 10.0 + 17.0 + 8.0;
        let w = r[2] - x - 10.0;
        let sub = match (self.pending, self.turns.last()) {
            (Some((_, ai)), _) => cx.tf("chat.answering", &[("ai", ai_name(ai))]),
            (None, Some((who, t))) if who != "user" => t.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim().to_string(),
            _ => cx.t("chat.ask").to_string(),
        };
        ui.label(cx.t("widget.ai-chat.name"), font, 600, ui.at(r, x, w), w, cy - crate::widgets::ls(7.0), Align::Start, text_c);
        ui.label(&sub, cx.size.small, 400, ui.at(r, x, w), w, cy + crate::widgets::ls(8.0), Align::Start, muted);
    }

    fn flyout_width(&self, _cx: &Cx) -> Option<f32> {
        Some(400.0)
    }

    fn opened(&mut self, acts: &mut Vec<Act>) {
        acts.push(Act::ChatAis);
    }

    fn wants_focus(&self) -> bool {
        true
    }

    fn flyout(&mut self, ui: &mut Ui, r: [f32; 4]) -> f32 {
        let cx = ui.cx;
        self.take_reply(cx);
        let t = cx.theme;
        let (text_c, muted_c, faint, accent, track) = (t.text, t.muted, t.faint, t.accent, t.track);
        let ais = installed(cx);
        if self.ai.is_none_or(|a| !ais.contains(&a)) {
            self.ai = ais.first().copied();
        }
        for k in ui.keys() {
            match k {
                KeyIn::Enter => self.send(ui),
                KeyIn::Escape => ui.close_flyout = true,
                KeyIn::Text(s) if self.draft.chars().count() + s.chars().count() > MAX_DRAFT => {}
                k => {
                    self.caret.key(&mut self.draft, &k);
                }
            }
        }

        // ------------------------------------------------ header
        let mut y = r[1];
        ui.label(cx.t("widget.ai-chat.name"), cx.size.font, 600, r[0], r[2], y + 10.0, Align::Start, text_c);
        if !self.turns.is_empty() || self.error.is_some() {
            let (_, hit) = ui.pill_button(if cx.rtl { r[0] } else { r[0] + r[2] }, y + 10.0, cx.t("chat.new"), 11.5, !cx.rtl);
            if hit {
                // A reply still on its way is dropped when it comes (its id no longer matches).
                *self = Chat { ai: self.ai, next_id: self.next_id, ..Chat::default() };
            }
        }
        y += 28.0;

        // ------------------------------------------------ conversation
        let w = r[2] - 12.0;
        if self.turns.is_empty() && self.pending.is_none() {
            let hint = if ais.is_empty() && cx.data.get("chat:ais").is_array() { cx.t("chat.none") } else { cx.t("chat.empty") };
            y += ui.wrapped(hint, 12.0, 400, r[0] + 4.0, r[2] - 8.0, y + 4.0, 17.0, muted_c) + 12.0;
        } else {
            let pending = self.pending;
            let turns = self.turns.clone();
            let lines = self.lines(ui, w).to_vec();
            let heights: Vec<f32> = lines.iter().map(|l| HEAD + l.len() as f32 * LINE + GAP).collect();
            let content = heights.iter().sum::<f32>() + if pending.is_some() { HEAD + GAP } else { 0.0 };
            let view = content.min(VIEW);
            let seen = (turns.len(), pending.is_some());
            if seen != self.seen {
                self.seen = seen;
                ui.scroll_to(1, f32::MAX);
            }
            ui.scroll(1, [r[0], y, r[2], view], content, |ui, off| {
                let mut ty = y - off;
                for (((who, _), l), h) in turns.iter().zip(&lines).zip(&heights) {
                    if ty + h >= y && ty <= y + view {
                        let (name, color) = if who == "user" { (cx.t("chat.you"), accent) } else { (ai_name(who), muted_c) };
                        ui.label(name, 11.0, 600, r[0] + 6.0, w, ty + HEAD / 2.0, Align::Start, color);
                        for (i, line) in l.iter().enumerate() {
                            let ly = ty + HEAD + LINE * (i as f32 + 0.5);
                            if ly > y - LINE && ly < y + view + LINE {
                                ui.label(line, TEXT, 400, r[0] + 6.0, w, ly, Align::Start, text_c);
                            }
                        }
                    }
                    ty += h;
                }
                if let Some((_, ai)) = pending {
                    ui.label(&cx.tf("chat.answering", &[("ai", ai_name(ai))]), 11.5, 400, r[0] + 6.0, w, ty + HEAD / 2.0, Align::Start, faint);
                }
            });
            y += view + 6.0;
        }
        if let Some(e) = &self.error {
            y += ui.wrapped(e, 11.0, 400, r[0] + 4.0, r[2] - 8.0, y, 15.0, RED) + 8.0;
        }

        // ------------------------------------------------ AI chips
        if !ais.is_empty() {
            let mut x = 0.0;
            for &a in &ais {
                let name = ai_name(a);
                let cw = ui.measure(name, 11.5, 600) + 22.0;
                let chip = [ui.at(r, x, cw), y, cw, 26.0];
                let on = self.ai == Some(a);
                let fill = if on { with_alpha(accent, 0.22) } else if ui.hovered(chip) { t.card_hover } else { track };
                ui.quad(Quad::new(chip[0], chip[1], cw, 26.0, fill).radius(13.0).border(1.0, if on { accent } else { [0.0; 4] }));
                ui.label(name, 11.5, 600, chip[0], cw, y + 13.0, Align::Center, if on { text_c } else { muted_c });
                if ui.clicked(chip) {
                    self.ai = Some(a);
                }
                x += cw + 6.0;
            }
            y += 26.0 + 10.0;

            // ------------------------------------------------ message field
            let can_send = !self.draft.trim().is_empty() && self.pending.is_none();
            let fw = r[2] - 42.0;
            let placeholder = cx.tf("chat.message", &[("ai", self.ai.map_or("AI", ai_name))]);
            ui.text_field([ui.at(r, 0.0, fw), y, fw, 34.0], &self.draft, &placeholder, Some(&mut self.caret), TEXT);
            let send = [ui.at(r, r[2] - 34.0, 34.0), y, 34.0, 34.0];
            ui.quad(Quad::new(send[0], send[1], 34.0, 34.0, with_alpha(accent, if can_send { 1.0 } else { 0.45 })).radius(17.0));
            ui.glyph(glyph::UP, 13.0, send[0] + 17.0, y + 17.0, [1.0; 4]);
            if ui.clicked(send) && can_send {
                self.send(ui);
            }
            y += 34.0;
        }
        y - r[1]
    }
}
