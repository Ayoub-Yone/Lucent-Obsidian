//! « Chat IA »: a conversation with the AIs that can answer (`providers::chat`) and the models downloaded through
//! Ollama (`providers::local_ai`, ids `local:<name>`), in message bubbles. The header names the AI that answers next;
//! a click on it lists every AI ranked best to worst (`chat::ARENA`) to switch. Also a desktop card (`pinned::DESK`).
//! The AI is picked per message. An AI not set up yet connects right there: a key AI takes its free key pasted in the
//! row (saved like Settings', DPAPI), a CLI AI opens its official sign-in. Lucent keeps the conversation and sends all of it with each message, so the next
//! reply can come from another AI that sees everything said before.
//
// shortcut: the conversation lives in memory and ends with Lucent; store it in `kv` if chats should survive a restart.
// shortcut: a reply shows once complete (no word-by-word streaming); read the CLIs' stream-json output to stream.

use std::time::Instant;

use lucent_core::providers::{chat, local_ai::PREFIX};
use lucent_render::Quad;
use serde_json::Value;

use super::caret::Caret;
use super::data::{num, text};
use super::ui::{KeyIn, RED, Ui, glyph};
use crate::ui::theme::Theme;
use super::{Act, Cx, DockWidget, Span};
use crate::ui::paint::Align;
use crate::ui::theme::{ink_on, with_alpha};

pub fn make(id: &str) -> Option<Box<dyn DockWidget>> {
    (id == "ai-chat").then(|| Box::new(Chat::default()) as Box<dyn DockWidget>)
}

/// Longest message typed (chars).
const MAX_DRAFT: usize = 4000;
const TEXT: f32 = 13.0;
const LINE: f32 = 18.0;
/// Bubble padding, CSS px.
const PAD_X: f32 = 12.0;
const PAD_Y: f32 = 8.0;
/// Between two bubbles of one author; a new author gets twice as much.
const GAP: f32 = 4.0;
/// The AI's name above its first bubble in a row.
const NAME_H: f32 = 18.0;
/// A bubble is at most this share of the panel.
const BUBBLE: f32 = 0.8;
const HEADER: f32 = 46.0;
const FIELD: f32 = 40.0;
const PICK_ROW: f32 = 46.0;
/// The conversation and the ranking scroll past these heights.
const VIEW: f32 = 360.0;
const PICK_VIEW: f32 = 420.0;
/// Arena scores the ranking bars run between.
const BAR_FLOOR: f32 = 1100.0;
const BAR_TOP: f32 = 1550.0;
/// The connect step under a row with a one-line hint: a key field, or a sign-in button.
const KEY_STEP: f32 = 88.0;
const CLI_STEP: f32 = 64.0;
/// One hint line.
const HINT_LINE: f32 = 16.0;
/// While a sign-in may be running, the AI list is read again this often (s).
const POLL: f32 = 3.0;
const DEEPSEEK_KEY_URL: &str = "https://platform.deepseek.com/api_keys";

#[derive(Default)]
struct Chat {
    /// `(who, text)`: `user` or an AI id.
    turns: Vec<(String, String)>,
    draft: String,
    caret: Caret,
    ai: Option<String>,
    /// The request waiting for its reply (id, AI, sent at).
    pending: Option<(u64, String, Instant)>,
    /// The last turn says a setting was changed: « Undo » shows under it.
    changed: bool,
    next_id: u64,
    error: Option<String>,
    /// Each turn wrapped (lines, widest line) for (turn count, text width): turns are only appended or all cleared.
    layout: Option<(usize, u32, Vec<(Vec<String>, f32)>)>,
    /// Turn count and pending state last painted: a change scrolls to the newest line.
    seen: (usize, bool),
    /// The ranked AI list shows instead of the conversation.
    picking: bool,
    /// The AI list was asked for (a desktop card never gets `opened`).
    asked: bool,
    /// The AI whose connect step is open in the ranking.
    connecting: Option<String>,
    /// The key typed there: never shown, never kept past Save.
    key: String,
    key_caret: Caret,
    /// Last time the AI list was asked for while connecting.
    polled: Option<Instant>,
    /// Height the open step's hint took when last drawn: a longer hint makes the step taller (next frame).
    hint_h: f32,
}

/// The secret a key AI is connected with (its first one: a DeepSeek key for DeepSeek, OpenRouter's for the free
/// OpenRouter AIs, MiniMax's M Plan key for MiniMax), and where to get a free key (empty when there is none).
fn key_of(id: &str) -> Option<(&'static str, &'static str)> {
    let name = *chat::keys(id).first()?;
    let url = match name {
        "gemini_api_key" => crate::settings::GEMINI_KEY_URL,
        "openrouter_api_key" => crate::settings::OPENROUTER_KEY_URL,
        // MiniMax has no free key: its M Plan key is pasted below, and its region chosen in Settings › Accounts.
        "minimax_api_key" => "",
        _ => DEEPSEEK_KEY_URL,
    };
    Some((name, url))
}

/// The explanation over a connect step.
fn connect_hint(cx: &Cx, id: &str) -> String {
    match key_of(id).map(|k| k.0) {
        Some("gemini_api_key") => cx.t("chat.keyGemini").to_string(),
        Some("openrouter_api_key") => cx.t("chat.keyOpenRouter").to_string(),
        Some("minimax_api_key") => cx.t("chat.keyMinimax").to_string(),
        Some(_) => cx.t("chat.keyDeepSeek").to_string(),
        None => cx.tf("chat.cliSignIn", &[("ai", ai_name(id))]),
    }
}

fn step_h(id: &str) -> f32 {
    if key_of(id).is_some() { KEY_STEP } else { CLI_STEP }
}

/// A cloud AI's name, or a local model's own name.
fn ai_name(id: &str) -> &str {
    chat::chat_name(id)
}

/// The AIs that can answer (`chat:ais`), best first.
fn installed(cx: &Cx) -> Vec<String> {
    cx.data.get("chat:ais").as_array().into_iter().flatten().filter_map(|v| Some(v.as_str()?.to_string())).collect()
}

/// The ranking: every free AI, set up or not, and the downloaded models, best first.
fn ranked(ais: &[String]) -> Vec<String> {
    let mut all: Vec<String> = chat::CHAT_AIS.iter().map(|a| a.to_string()).collect();
    all.extend(ais.iter().filter(|a| !chat::CHAT_AIS.contains(&a.as_str())).cloned());
    chat::rank(&mut all);
    all
}

/// `text` wrapped to `w`, its own line breaks kept (an empty line stays one blank line), and its widest line.
fn wrap(ui: &mut Ui, text: &str, w: f32) -> (Vec<String>, f32) {
    let mut out = Vec::new();
    for para in text.trim().lines() {
        let lines = crate::settings::wrap_lines(ui, para, TEXT, w);
        if lines.is_empty() {
            out.push(String::new());
        } else {
            out.extend(lines);
        }
    }
    let widest = out.iter().map(|l| ui.measure(l, TEXT, 400)).fold(0.0, f32::max).min(w);
    (out, widest)
}

/// What an AI answers with: its ranked model, or « On this PC » for a downloaded one.
fn model_line(cx: &Cx, id: &str) -> String {
    match chat::arena(id) {
        Some((m, _)) if id.starts_with(PREFIX) => format!("{m} · {}", cx.t("chat.onPc")),
        Some((m, _)) => m.to_string(),
        None if id.starts_with(PREFIX) => cx.t("chat.onPc").to_string(),
        None => String::new(),
    }
}

/// A bubble's height for `n` lines.
fn bubble_h(n: usize) -> f32 {
    n.max(1) as f32 * LINE + 2.0 * PAD_Y
}

impl Chat {
    /// Take the reply to the pending request, if it came.
    fn take_reply(&mut self, cx: &Cx) {
        let Some((id, who, _)) = self.pending.clone() else { return };
        let v: &Value = cx.data.get("chat:reply");
        if num(v, "id") != Some(id as f64) {
            return;
        }
        self.pending = None;
        match v.get("text").and_then(Value::as_str) {
            Some(t) => {
                self.changed = v.get("changed").is_some();
                let note = if v.get("unchanged").is_some() { format!("\n\n{}", cx.t("chat.unchanged")) } else { String::new() };
                self.turns.push((who, format!("{t}{note}")));
            }
            None => self.error = Some(text(v, "error").to_string()),
        }
    }

    fn send(&mut self, ui: &mut Ui) {
        let Some(ai) = self.ai.clone() else { return };
        let msg = self.draft.trim().to_string();
        if msg.is_empty() || self.pending.is_some() {
            return;
        }
        self.turns.push(("user".into(), msg));
        self.next_id += 1;
        self.changed = false;
        // A model on this PC can change Lucent's settings when asked to.
        ui.act(if ai.starts_with(PREFIX) {
            use crate::settings::ask;
            let (changes, sure) = ask::changes(&self.turns[self.turns.len() - 1].1, ui.cx.lang, ui.cx.settings);
            Act::ChatLocal(self.next_id, ai.clone(), self.turns.clone(), changes, sure, ask::catalog(ui.cx.settings))
        } else {
            Act::Chat(self.next_id, ai.clone(), self.turns.clone())
        });
        self.pending = Some((self.next_id, ai, Instant::now()));
        self.draft.clear();
        self.caret = Caret::default();
        self.error = None;
    }

    /// Store the typed key for the AI being connected, then read the AI list again.
    fn save_key(&mut self, ui: &mut Ui) {
        let Some((name, _)) = self.connecting.as_deref().and_then(key_of) else { return };
        let key = self.key.trim().to_string();
        if key.is_empty() {
            return;
        }
        ui.act(Act::Secret(name, key));
        ui.act(Act::ChatAis);
        self.key.clear();
        self.key_caret = Caret::default();
        self.connecting = None;
    }

    /// Under a row not set up: its key field and « Get a free key », or its sign-in button.
    fn connect_step(&mut self, ui: &mut Ui, r: [f32; 4], t: &Theme, id: &str, top: f32) {
        let cx = ui.cx;
        let x = 40.0;
        let w = r[2] - x - 12.0;
        let hint_h = ui.wrapped(&connect_hint(cx, id), 11.5, 400, ui.at(r, x, w), w, top, HINT_LINE, t.muted).max(HINT_LINE);
        if hint_h != self.hint_h {
            self.hint_h = hint_h;
            ui.wake_in(0.0);
        }
        let y = top + hint_h + 10.0;
        match key_of(id) {
            Some((_, url)) => {
                if !url.is_empty() {
                    let (_, hit) = ui.pill_button(ui.at(r, x, 0.0), y + 14.0, cx.t("aichat.getKey"), 11.5, false);
                    if hit {
                        ui.act(Act::Open(url.into()));
                    }
                }
                let fy = if url.is_empty() { y + 14.0 } else { y + 32.0 };
                let save = cx.t("common.save");
                let sw = ui.measure(save, 11.5, 600) + 24.0;
                let fw = w - sw - 8.0;
                // Never shown back: one dot per character.
                let dots = "•".repeat(self.key.chars().count());
                ui.text_field([ui.at(r, x, fw), fy, fw, 30.0], &dots, cx.t("settings.secret.paste"), Some(&mut self.key_caret), 12.0);
                let can = !self.key.trim().is_empty();
                let sb = [ui.at(r, x + fw + 8.0, sw), fy, sw, 30.0];
                ui.quad(Quad::new(sb[0], sb[1], sw, 30.0, with_alpha(t.accent, if can { 1.0 } else { 0.35 })).radius(15.0));
                ui.label(save, 11.5, 600, sb[0], sw, fy + 15.0, Align::Center, ink_on(t.accent));
                if ui.clicked(sb) && can {
                    self.save_key(ui);
                }
            }
            None => {
                let label = cx.t(match id {
                    "claude" => "account.signIn.claude",
                    "chatgpt" => "account.signIn.chatgpt",
                    _ => "account.signIn.antigravity",
                });
                if ui.pill_button(ui.at(r, x, 0.0), y + 16.0, label, 11.5, false).1 {
                    if let Some(a) = chat::CHAT_AIS.iter().find(|a| **a == id) {
                        ui.act(Act::SignIn(a));
                        self.polled = Some(Instant::now());
                    }
                }
            }
        }
    }

    fn lines(&mut self, ui: &mut Ui, w: f32) -> &[(Vec<String>, f32)] {
        let key = (self.turns.len(), w as u32);
        if self.layout.as_ref().is_none_or(|(n, lw, _)| (*n, *lw) != key) {
            let lines = self.turns.iter().map(|(_, t)| wrap(ui, t, w)).collect();
            self.layout = Some((key.0, key.1, lines));
        }
        &self.layout.as_ref().unwrap().2
    }

    /// The header: the AI that answers next (a click lists them all), and « New chat ».
    fn header(&mut self, ui: &mut Ui, r: [f32; 4], t: &Theme, ais: &[String]) {
        let cx = ui.cx;
        let y = r[1];
        let cy = y + HEADER / 2.0;
        let mut right = 0.0;
        if !self.turns.is_empty() || self.error.is_some() {
            let (b, hit) = ui.pill_button(if cx.rtl { r[0] } else { r[0] + r[2] }, cy, cx.t("chat.new"), 11.5, !cx.rtl);
            right = b[2] + 8.0;
            if hit {
                // A reply still on its way is dropped when it comes (its id no longer matches).
                *self = Chat { ai: self.ai.take(), next_id: self.next_id, asked: self.asked, ..Chat::default() };
            }
        }
        // Top start: Settings › AI Chat (add an AI, keys, models).
        let left = 30.0;
        if ui.icon_button([ui.at(r, 0.0, 24.0), cy - 12.0, 24.0, 24.0], glyph::SETTINGS, 13.0, t.muted, None) {
            ui.act(Act::Setup("ai-chat".into()));
            ui.close_flyout = true;
        }
        let area = [ui.at(r, left, r[2] - right - left), y + 3.0, r[2] - right - left, HEADER - 6.0];
        if ui.hovered(area) || self.picking {
            ui.quad(Quad::new(area[0], area[1], area[2], area[3], t.card_hover).radius(12.0));
        }
        // The AI's badge: a tinted circle, its rank inside.
        let d = 30.0;
        let bx = ui.at(r, left + 6.0, d);
        ui.quad(Quad::new(bx, cy - d / 2.0, d, d, with_alpha(t.accent, 0.18)).radius(d / 2.0));
        let rank = self.ai.as_ref().and_then(|a| ranked(ais).iter().position(|x| x == a));
        match rank {
            Some(i) => {
                ui.label(&(i + 1).to_string(), 12.5, 700, bx, d, cy, Align::Center, t.accent);
            }
            None => ui.glyph(glyph::CHAT, 14.0, bx + d / 2.0, cy, t.accent),
        }
        let x = left + 6.0 + d + 10.0;
        let w = r[2] - right - x - 30.0;
        match &self.ai {
            Some(a) => {
                let sub = model_line(cx, a);
                ui.label(ai_name(a), 14.0, 650, ui.at(r, x, w), w, if sub.is_empty() { cy } else { cy - 8.0 }, Align::Start, t.text);
                if !sub.is_empty() {
                    ui.label(&sub, 11.5, 400, ui.at(r, x, w), w, cy + 9.0, Align::Start, t.muted);
                }
            }
            None => {
                ui.label(cx.t("widget.ai-chat.name"), 14.0, 650, ui.at(r, x, w), w, cy, Align::Start, t.text);
            }
        }
        ui.glyph(if self.picking { glyph::UP } else { glyph::DOWN }, 10.0, ui.at(r, r[2] - right - 18.0, 0.0), cy, t.muted);
        if ui.clicked(area) {
            self.picking = !self.picking;
        }
    }

    /// Every free AI and downloaded model, best first, with its model and Arena score. A click picks a ready one; one
    /// not set up yet is dimmed and opens Settings › AI Chat.
    fn ranking(&mut self, ui: &mut Ui, r: [f32; 4], t: &Theme, ais: &[String], top: f32) -> f32 {
        let rows = ranked(ais);
        let cx = ui.cx;
        let mut y = top;
        let note = cx.tf("chat.ranked", &[("date", chat::ARENA_DATE)]);
        ui.label(&note, 11.0, 500, ui.at(r, 6.0, r[2] - 12.0), r[2] - 12.0, y + 10.0, Align::Start, t.muted);
        y += 24.0;
        // A sign-in finishes in its own window: read the list again until the AI shows up.
        if let Some(c) = self.connecting.clone() {
            if ais.contains(&c) {
                self.connecting = None;
            } else if key_of(&c).is_none() && self.polled.is_some_and(|p| p.elapsed().as_secs_f32() >= POLL) {
                self.polled = Some(Instant::now());
                ui.act(Act::ChatAis);
            }
            if self.polled.is_some() {
                ui.wake_in(POLL);
            }
        }
        let step = self.connecting.as_deref().map_or(0.0, |c| step_h(c) + (self.hint_h - HINT_LINE).max(0.0));
        let content = rows.len() as f32 * PICK_ROW + step;
        let view = content.min(PICK_VIEW);
        let mut picked = None;
        let mut toggle = None;
        let open = self.connecting.clone();
        let mut step_at = None;
        ui.scroll(2, [r[0], y, r[2], view], content, |ui, off| {
            let mut ry = y - off - PICK_ROW;
            for (i, a) in rows.iter().enumerate() {
                let ready = ais.contains(a);
                ry += PICK_ROW;
                if open.as_ref() == Some(a) {
                    step_at = Some((a.clone(), ry + PICK_ROW - 4.0));
                }
                // Rows under the open one move down by its connect step.
                if i > 0 && open.as_ref() == Some(&rows[i - 1]) {
                    ry += step;
                }
                if ry + PICK_ROW < y || ry > y + view {
                    continue;
                }
                let row = [r[0], ry + 2.0, r[2], PICK_ROW - 4.0];
                let on = self.ai.as_ref() == Some(a);
                if on {
                    ui.quad(Quad::new(row[0], row[1], row[2], row[3], with_alpha(t.accent, 0.16)).radius(12.0));
                } else if open.as_ref() == Some(a) {
                    ui.quad(Quad::new(row[0], row[1], row[2], row[3] + step, t.card_hover).radius(12.0));
                } else if ui.hovered(row) {
                    ui.quad(Quad::new(row[0], row[1], row[2], row[3], t.card_hover).radius(12.0));
                }
                let cy = ry + PICK_ROW / 2.0;
                ui.label(&(i + 1).to_string(), 13.0, 700, ui.at(r, 6.0, 26.0), 26.0, cy, Align::Center, if i < 3 { t.accent } else { t.muted });
                let score = chat::arena(a).map(|s| s.1);
                let bar_w = 56.0;
                let w = r[2] - 40.0 - bar_w - 22.0;
                let sub = if ready { model_line(cx, a) } else { format!("{} · {}", model_line(cx, a), cx.t("chat.setUp")) };
                ui.label(ai_name(a), 13.0, 600, ui.at(r, 40.0, w), w, if sub.is_empty() { cy } else { cy - 8.0 }, Align::Start, if ready { t.text } else { with_alpha(t.text, 0.72) });
                if !sub.is_empty() {
                    ui.label(&sub, 11.0, 400, ui.at(r, 40.0, w), w, cy + 9.0, Align::Start, t.muted);
                }
                if let Some(s) = score {
                    let bx = ui.at(r, r[2] - 12.0 - bar_w, bar_w);
                    ui.label(&s.to_string(), 11.5, 600, bx, bar_w, cy - 7.0, Align::End, if ready { t.text } else { t.muted });
                    let f = ((s as f32 - BAR_FLOOR) / (BAR_TOP - BAR_FLOOR)).clamp(0.04, 1.0);
                    ui.quad(Quad::new(bx, cy + 7.0, bar_w, 4.0, t.track).radius(2.0));
                    let fx = if cx.rtl { bx + bar_w * (1.0 - f) } else { bx };
                    ui.quad(Quad::new(fx, cy + 7.0, bar_w * f, 4.0, with_alpha(t.accent, if ready { 1.0 } else { 0.4 })).radius(2.0));
                }
                if ui.clicked(row) {
                    if ready {
                        picked = Some(a.clone());
                    } else {
                        toggle = Some(a.clone());
                    }
                }
            }
        });
        if let Some(a) = picked {
            self.ai = Some(a);
            self.picking = false;
            self.connecting = None;
        }
        if let Some(a) = toggle {
            self.connecting = if self.connecting.as_ref() == Some(&a) { None } else { Some(a) };
            self.key.clear();
            self.key_caret = Caret::default();
            self.polled = None;
        }
        // The connect step is drawn over the open space under its row, inside the visible list.
        if let Some((id, sy)) = step_at.filter(|(_, sy)| *sy >= y - 4.0 && *sy + step <= y + view + 4.0) {
            self.connect_step(ui, r, t, &id, sy);
        }
        y + view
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
        let sub = match (&self.pending, self.turns.last()) {
            (Some((_, ai, _)), _) => cx.tf("chat.answering", &[("ai", ai_name(ai))]),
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
        self.asked = true;
        acts.push(Act::ChatAis);
    }

    fn wants_focus(&self) -> bool {
        true
    }

    fn flyout(&mut self, ui: &mut Ui, r: [f32; 4]) -> f32 {
        let cx = ui.cx;
        self.take_reply(cx);
        if !self.asked {
            self.asked = true;
            ui.act(Act::ChatAis);
        }
        let t = cx.theme.clone();
        let ais = installed(cx);
        if self.ai.as_ref().is_none_or(|a| !ais.contains(a)) {
            self.ai = ais.first().cloned();
        }
        let typing_key = self.picking && self.connecting.as_deref().is_some_and(|c| key_of(c).is_some());
        for k in ui.keys() {
            match k {
                KeyIn::Escape if self.connecting.is_some() => {
                    self.connecting = None;
                    self.key.clear();
                }
                KeyIn::Enter if typing_key => self.save_key(ui),
                KeyIn::Text(s) if typing_key && self.key.chars().count() + s.chars().count() > 400 => {}
                k if typing_key => {
                    self.key_caret.key(&mut self.key, &k);
                }
                KeyIn::Escape if self.picking => self.picking = false,
                KeyIn::Escape => ui.close_flyout = true,
                KeyIn::Enter => self.send(ui),
                KeyIn::Text(s) if self.draft.chars().count() + s.chars().count() > MAX_DRAFT => {}
                k => {
                    self.caret.key(&mut self.draft, &k);
                }
            }
        }

        // ------------------------------------------------ header
        self.header(ui, r, &t, &ais);
        let mut y = r[1] + HEADER + 4.0;
        ui.quad(Quad::new(r[0], y - 1.0, r[2], 1.0, with_alpha(t.text, 0.08)));
        y += 8.0;
        if !self.picking && ais.is_empty() && cx.data.get("chat:ais").is_array() {
            self.picking = true;
        }
        if self.picking {
            return self.ranking(ui, r, &t, &ais, y) - r[1] + 4.0;
        }

        // ------------------------------------------------ conversation
        let tw = (r[2] * BUBBLE - 2.0 * PAD_X).floor();
        if self.turns.is_empty() && self.pending.is_none() {
            let hint = if ais.is_empty() && cx.data.get("chat:ais").is_array() { cx.t("chat.none") } else if self.ai.as_deref().is_some_and(|a| a.starts_with(PREFIX)) { cx.t("chat.emptyLocal") } else { cx.t("chat.empty") };
            let d = 44.0;
            let mid = r[0] + r[2] / 2.0;
            ui.quad(Quad::new(mid - d / 2.0, y + 8.0, d, d, with_alpha(t.accent, 0.16)).radius(d / 2.0));
            ui.glyph(glyph::CHAT, 18.0, mid, y + 8.0 + d / 2.0, t.accent);
            y += 8.0 + d + 12.0;
            for line in crate::settings::wrap_lines(ui, hint, 12.5, r[2] - 48.0) {
                ui.label(&line, 12.5, 400, r[0] + 24.0, r[2] - 48.0, y + 9.0, Align::Center, t.muted);
                y += 18.0;
            }
            y += 14.0;
        } else {
            let pending = self.pending.clone();
            let turns = self.turns.clone();
            let lines = self.lines(ui, tw).to_vec();
            // Each turn's height: a name over an AI's first bubble in a row, a wider gap where the author changes.
            let mut heights = Vec::with_capacity(turns.len());
            for (i, ((who, _), (l, _))) in turns.iter().zip(&lines).enumerate() {
                let new_author = i == 0 || turns[i - 1].0 != *who;
                let name = if who != "user" && new_author { NAME_H } else { 0.0 };
                heights.push(if new_author && i > 0 { 2.0 * GAP } else { 0.0 } + name + bubble_h(l.len()) + GAP);
            }
            let pending_h = pending.as_ref().map_or(0.0, |(_, ai, _)| {
                let name = if turns.last().is_none_or(|l| l.0 != *ai) { NAME_H } else { 0.0 };
                2.0 * GAP + name + bubble_h(1)
            });
            let content = heights.iter().sum::<f32>() + pending_h;
            let view = content.min(VIEW);
            let seen = (turns.len(), pending.is_some());
            if seen != self.seen {
                self.seen = seen;
                ui.scroll_to(1, f32::MAX);
            }
            ui.scroll(1, [r[0], y, r[2], view], content, |ui, off| {
                let mut ty = y - off;
                for (i, (((who, _), (l, widest)), h)) in turns.iter().zip(&lines).zip(&heights).enumerate() {
                    if ty + h >= y && ty <= y + view {
                        let new_author = i == 0 || turns[i - 1].0 != *who;
                        let mut by = ty + if new_author && i > 0 { 2.0 * GAP } else { 0.0 };
                        let user = who == "user";
                        if !user && new_author {
                            ui.label(ai_name(who), 11.0, 600, ui.at(r, 6.0, tw), tw, by + NAME_H / 2.0, Align::Start, t.muted);
                            by += NAME_H;
                        }
                        let bw = widest + 2.0 * PAD_X;
                        let bh = bubble_h(l.len());
                        let bx = if user { ui.at(r, r[2] - bw, bw) } else { ui.at(r, 0.0, bw) };
                        let (fill, ink) = if user { (t.accent, ink_on(t.accent)) } else { (t.track, t.text) };
                        ui.quad(Quad::new(bx, by, bw, bh, fill).radius(bh.min(36.0) / 2.0));
                        for (k, line) in l.iter().enumerate() {
                            let ly = by + PAD_Y + LINE * (k as f32 + 0.5);
                            if ly > y - LINE && ly < y + view + LINE {
                                ui.label(line, TEXT, 400, bx + PAD_X, widest + 1.0, ly, Align::Start, ink);
                            }
                        }
                    }
                    ty += h;
                }
                if let Some((_, ai, since)) = &pending {
                    let mut by = ty + 2.0 * GAP;
                    if turns.last().is_none_or(|l| l.0 != *ai) {
                        ui.label(ai_name(ai), 11.0, 600, ui.at(r, 6.0, tw), tw, by + NAME_H / 2.0, Align::Start, t.muted);
                        by += NAME_H;
                    }
                    // « Typing »: three dots, the lit one moving every third of a second.
                    let (bw, bh) = (56.0, bubble_h(1));
                    let bx = ui.at(r, 0.0, bw);
                    ui.quad(Quad::new(bx, by, bw, bh, t.track).radius(bh / 2.0));
                    let lit = (since.elapsed().as_secs_f32() * 3.0) as usize % 3;
                    for d in 0..3 {
                        let a = if d == lit { 0.9 } else { 0.35 };
                        ui.quad(Quad::new(bx + 16.0 + d as f32 * 10.0, by + bh / 2.0 - 3.0, 6.0, 6.0, with_alpha(t.text, a)).radius(3.0));
                    }
                    ui.wake_in(0.34);
                }
            });
            y += view + 8.0;
            if self.changed && self.pending.is_none() {
                let label = lucent_core::i18n::bi(cx.lang, "Annuler la dernière action", "Undo last change");
                if ui.pill_button(ui.at(r, 0.0, 0.0), y + 10.0, label, 11.5, cx.rtl).1 {
                    ui.act(Act::UndoSettings);
                    self.changed = false;
                }
                y += 28.0;
            }
        }
        if let Some(e) = &self.error {
            y += ui.wrapped(e, 11.5, 400, r[0] + 6.0, r[2] - 12.0, y, 16.0, RED) + 8.0;
        }

        // ------------------------------------------------ message field: one capsule, the send button inside
        if !ais.is_empty() {
            let can_send = !self.draft.trim().is_empty() && self.pending.is_none();
            let field = [r[0], y, r[2], FIELD];
            ui.quad(Quad::new(field[0], y, r[2], FIELD, t.track).radius(FIELD / 2.0).border(1.0, with_alpha(t.accent, 0.55)));
            let d = FIELD - 10.0;
            let send = [ui.at(r, r[2] - 5.0 - d, d), y + 5.0, d, d];
            let placeholder = cx.tf("chat.message", &[("ai", self.ai.as_deref().map_or("AI", ai_name))]);
            let ew = r[2] - 16.0 - d - 12.0;
            ui.edit_line([ui.at(r, 16.0, ew), y, ew, FIELD], &self.draft, &placeholder, Some(&mut self.caret), TEXT);
            ui.quad(Quad::new(send[0], send[1], d, d, with_alpha(t.accent, if can_send { 1.0 } else { 0.35 })).radius(d / 2.0));
            ui.glyph(glyph::UP, 12.0, send[0] + d / 2.0, send[1] + d / 2.0, ink_on(t.accent));
            if ui.clicked(send) && can_send {
                self.send(ui);
            }
            y += FIELD;
        }
        y - r[1]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_ai_connects_the_right_way() {
        assert_eq!(key_of("gemini").map(|k| k.0), Some("gemini_api_key"));
        for a in ["glm", "gemma", "nemotron"] {
            assert_eq!(key_of(a), Some(("openrouter_api_key", crate::settings::OPENROUTER_KEY_URL)), "{a}");
        }
        assert_eq!(key_of("deepseek"), Some(("deepseek_api_key", DEEPSEEK_KEY_URL)));
        assert_eq!(key_of("minimax"), Some(("minimax_api_key", "")));
        assert_eq!(step_h("minimax"), KEY_STEP);
        for a in ["claude", "chatgpt", "antigravity"] {
            assert!(key_of(a).is_none(), "{a} signs in through its CLI");
            assert_eq!(step_h(a), CLI_STEP);
        }
        for a in chat::CHAT_AIS {
            assert!(key_of(a).is_some() || matches!(*a, "claude" | "chatgpt" | "antigravity"), "{a} has no way to connect");
        }
        let mut ranked_ids = ranked(&["local:gemma3:1b".to_string()]);
        assert_eq!(ranked_ids.len(), chat::CHAT_AIS.len() + 1);
        assert_eq!(ranked_ids.pop().as_deref(), Some("local:gemma3:1b"));
    }
}
