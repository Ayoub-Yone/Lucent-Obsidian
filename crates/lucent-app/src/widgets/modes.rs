//! « Modes » in the Start menu: pills beside « Pinned » that set everything up in one click (apps, sound, microphone,
//! music…), and the pages that make them (the list, one mode, its apps). The pages take the whole menu, which is
//! already as tall as a flyout gets. Every change is saved at once in the note `lucent_core::storage::modes::NOTE`;
//! `crate::modes` runs them.

use lucent_core::storage::modes::{self as store, App, Device, Mode, When};
use lucent_render::Quad;
use serde_json::Value;

use super::caret::Caret;
use super::data::{list, text};
use super::folder::{self, s};
use super::ui::{KeyIn, RED, Ui, glyph, inside};
use super::{Act, Cx, FLYOUT_MAX_H, FLYOUT_PAD};
use crate::dock::Button;
use crate::ui::paint::Align;
use crate::ui::theme::with_alpha;

/// The pages' height: the menu keeps the same.
const PAGE_H: f32 = FLYOUT_MAX_H - 2.0 * FLYOUT_PAD;
const HEAD_H: f32 = 44.0;
const ROW_H: f32 = 38.0;
const OPTION_H: f32 = 30.0;
const PILL_H: f32 = 24.0;
/// Longest name shown in a pill beside « Pinned ».
const PILL_NAME: f32 = 96.0;
/// The icons a mode can wear.
const ICONS: [char; 10] = [glyph::BOLT, glyph::GAME, glyph::CODE, glyph::MUSIC, glyph::MOON, glyph::SUN, glyph::MIC, glyph::PHOTO, glyph::CHAT, glyph::TIMER];

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Page {
    #[default]
    Closed,
    List,
    Edit(u64),
    Apps(u64),
    /// The app that starts the mode.
    Trigger(u64),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Field {
    Name,
    Link,
}

#[derive(Default)]
pub struct Modes {
    /// The note as last read (None until it is), and the saves of this menu it has not come back with yet.
    raw: Option<String>,
    sent: Vec<String>,
    list: Vec<Mode>,
    page: Page,
    /// The text field with the caret on the mode's page.
    field: Option<Field>,
    caret: Caret,
    query: String,
    /// The setting whose choices are unfolded.
    unfolded: Option<&'static str>,
    delete_armed: bool,
    /// Height of the mode's page as last drawn (its choices unfold).
    content_h: f32,
}

fn icon(m: &Mode) -> char {
    ICONS[m.icon.min(ICONS.len() - 1)]
}

fn name(m: &Mode) -> &str {
    if m.name.trim().is_empty() { "Mode" } else { m.name.trim() }
}

/// No change / on / off, as the place in a list of choices.
fn tri(v: Option<bool>) -> usize {
    v.map_or(0, |on| if on { 1 } else { 2 })
}

fn untri(i: usize) -> Option<bool> {
    (i > 0).then_some(i == 1)
}

impl Modes {
    /// The menu opens: back to its own page, the list kept until the note is read again.
    pub fn reopened(&mut self) -> Modes {
        Modes { raw: self.raw.take(), list: std::mem::take(&mut self.list), ..Modes::default() }
    }

    pub fn is_open(&self) -> bool {
        self.page != Page::Closed
    }

    /// The open page lists Wi-Fi networks.
    pub fn wants_wifi(&self) -> bool {
        matches!(self.page, Page::Edit(id) if self.list.iter().any(|m| m.id == id && matches!(m.when, Some(When::Wifi(_)))))
    }

    pub fn sync(&mut self, ui: &Ui) {
        if let Some(raw) = ui.cx.data.get(&format!("note:{}", store::NOTE)).as_str() {
            if self.raw.as_deref() != Some(raw) {
                self.raw = Some(raw.to_string());
                // An own save coming back: `list` may already be ahead of it.
                if let Some(i) = self.sent.iter().position(|s| s == raw) {
                    self.sent.drain(..=i);
                } else {
                    self.list = store::parse(raw);
                }
            }
        }
    }

    fn save(&mut self, ui: &mut Ui) {
        let raw = store::to_json(&self.list);
        ui.act(Act::NoteSave(store::NOTE.into(), raw.clone()));
        self.sent.push(raw);
    }

    fn go(&mut self, ui: &mut Ui, page: Page) {
        self.page = page;
        self.field = None;
        self.unfolded = None;
        self.delete_armed = false;
        self.query.clear();
        self.caret = Caret::default();
        ui.moving = true;
    }

    fn back(&mut self, ui: &mut Ui) {
        let to = match self.page {
            Page::Apps(id) | Page::Trigger(id) => Page::Edit(id),
            Page::Edit(_) => Page::List,
            _ => Page::Closed,
        };
        self.go(ui, to);
    }

    fn edit(&mut self, ui: &mut Ui, id: u64) {
        self.go(ui, Page::Edit(id));
        ui.scroll_to(41, 0.0);
    }

    fn start(&mut self, ui: &mut Ui, id: u64) {
        ui.act(Act::RunMode(id));
        ui.close_flyout = true;
    }

    /// The pills of the header row `r`, from `from` to `to` px off its reading start: as many modes as fit, then « Modes »,
    /// which opens the list.
    pub fn pills(&mut self, ui: &mut Ui, r: [f32; 4], from: f32, to: f32, cy: f32) {
        let cx = ui.cx;
        let all = "Modes";
        let all_w = ui.measure(all, 12.0, 600) + 16.0;
        let mut x = from;
        let mut hit = None;
        for m in &self.list {
            let nw = ui.measure(name(m), 12.0, 500).min(PILL_NAME);
            let w = nw + 38.0;
            if x + w + 6.0 + all_w > to {
                break;
            }
            let b = [ui.at(r, x, w), cy - PILL_H / 2.0, w, PILL_H];
            let fill = if ui.hovered(b) { cx.theme.card_hover } else { cx.theme.card };
            ui.quad(Quad::new(b[0], b[1], w, PILL_H, fill).radius(PILL_H / 2.0).border(1.0, cx.theme.border));
            ui.glyph(icon(m), 12.0, ui.at(b, 9.0, 14.0) + 7.0, cy, cx.theme.accent);
            // One px more than measured: no ellipsis from rounding.
            ui.label(name(m), 12.0, 500, ui.at(b, 27.0, nw + 1.0), nw + 1.0, cy, Align::Start, cx.theme.text);
            if ui.clicked(b) {
                hit = Some((m.id, true));
            } else if ui.clicked_with(b, Button::Right) {
                hit = Some((m.id, false));
            }
            x += w + 6.0;
        }
        match hit {
            Some((id, true)) => self.start(ui, id),
            Some((id, false)) => self.edit(ui, id),
            None => {}
        }
        if x + all_w <= to && ui.pill_button(ui.at(r, x, all_w), cy, all, 12.0, false).1 {
            self.go(ui, Page::List);
        }
    }

    fn keys(&mut self, ui: &mut Ui) {
        for k in ui.keys() {
            if let Page::Apps(_) | Page::Trigger(_) = self.page {
                let mut q = self.query.clone();
                if self.caret.key(&mut q, &k) {
                    if q != self.query {
                        self.query = q;
                        if !self.query.trim().is_empty() {
                            ui.act(Act::Search(self.query.clone()));
                        }
                    }
                    continue;
                }
            } else if let (Page::Edit(id), Some(f)) = (self.page, self.field) {
                if let Some(m) = self.list.iter_mut().find(|m| m.id == id) {
                    let t = if f == Field::Name { &mut m.name } else { &mut m.link };
                    let before = t.clone();
                    if self.caret.key(t, &k) {
                        if *t != before {
                            self.save(ui);
                        }
                        continue;
                    }
                }
                if matches!(k, KeyIn::Enter | KeyIn::Escape) {
                    self.field = None;
                    continue;
                }
            }
            if k == KeyIn::Escape {
                if self.query.is_empty() { self.back(ui) } else { self.query.clear() }
            }
        }
        ui.moving |= ui.input.acted();
    }

    /// The open page, in place of the menu. Returns its height.
    pub fn page(&mut self, ui: &mut Ui, r: [f32; 4]) -> f32 {
        self.keys(ui);
        let r = [r[0], r[1], r[2], PAGE_H];
        match self.page {
            Page::Closed => {}
            Page::List => self.list_page(ui, r),
            Page::Edit(id) | Page::Apps(id) | Page::Trigger(id) => match self.list.iter().find(|m| m.id == id).cloned() {
                Some(m) if self.page == Page::Edit(id) => self.edit_page(ui, r, m),
                Some(m) => self.apps_page(ui, r, m),
                // Deleted from another bar's menu.
                None => self.go(ui, Page::List),
            },
        }
        PAGE_H
    }

    /// « ‹ » and the page's title (a mode's own page puts its name field there).
    fn head(&mut self, ui: &mut Ui, r: [f32; 4], title: Option<&str>) {
        let cx = ui.cx;
        let cy = r[1] + 17.0;
        if let Some(t) = title {
            ui.label(t, 15.0, 600, ui.at(r, 36.0, r[2] / 2.0), r[2] / 2.0, cy, Align::Start, cx.theme.text);
        }
        let g = if cx.rtl { glyph::CHEVRON_RIGHT } else { glyph::CHEVRON_LEFT };
        if ui.icon_button([ui.at(r, 0.0, 30.0), cy - 15.0, 30.0, 30.0], g, 13.0, cx.theme.text, None) {
            self.back(ui);
        }
    }

    fn list_page(&mut self, ui: &mut Ui, r: [f32; 4]) {
        let cx = ui.cx;
        let cy = r[1] + 17.0;
        self.head(ui, r, Some("Modes"));
        let end = if cx.rtl { r[0] } else { r[0] + r[2] };
        if ui.pill_button(end, cy, s(cx.lang, "Nouveau mode", "New mode"), 12.0, !cx.rtl).1 {
            let id = self.list.iter().map(|m| m.id).max().unwrap_or(0) + 1;
            let name = (1..).map(|n| format!("Mode {n}")).find(|n| !self.list.iter().any(|m| m.name == *n)).unwrap_or_default();
            // The name is selected: typing replaces it.
            self.edit(ui, id);
            self.field = Some(Field::Name);
            self.caret.sync(&name);
            self.caret.anchor = Some(0);
            self.list.push(Mode { id, name, ..Mode::default() });
            return self.save(ui);
        }
        let top = r[1] + HEAD_H;
        if self.list.is_empty() {
            let msg = s(cx.lang, "Un mode ouvre tes apps et règle le son, le micro et la musique en un clic.", "A mode opens your apps and sets the sound, the microphone and the music in one click.");
            ui.wrapped(msg, 13.0, 400, r[0] + 60.0, r[2] - 120.0, top + 40.0, 19.0, cx.theme.muted);
            return;
        }
        let row_h = 58.0;
        let view = [r[0], top, r[2], r[3] - HEAD_H];
        let mut hit = None;
        ui.scroll(40, view, self.list.len() as f32 * row_h, |ui, off| {
            let enabled = in_view(ui, view);
            for (i, m) in self.list.iter().enumerate() {
                let y = top + i as f32 * row_h - off;
                if y + row_h < top || y > top + view[3] {
                    continue;
                }
                let b = [r[0], y, r[2] - 8.0, row_h - 6.0];
                let cy = y + b[3] / 2.0;
                let fill = if ui.hovered(b) { cx.theme.card_hover } else { cx.theme.card };
                ui.quad(Quad::new(b[0], b[1], b[2], b[3], fill).radius(12.0).border(1.0, cx.theme.border));
                ui.glyph(icon(m), 18.0, ui.at(b, 14.0, 20.0) + 10.0, cy, cx.theme.accent);
                let e = [ui.at(b, b[2] - 40.0, 30.0), cy - 15.0, 30.0, 30.0];
                let tw = b[2] - 48.0 - 48.0;
                ui.label(name(m), 13.5, 600, ui.at(b, 48.0, tw), tw, cy - 9.0, Align::Start, cx.theme.text);
                ui.label(&summary(ui.cx, m), 11.5, 400, ui.at(b, 48.0, tw), tw, cy + 10.0, Align::Start, cx.theme.muted);
                if ui.icon_button(e, '\u{E70F}', 14.0, cx.theme.muted, None) || ui.clicked_with(b, Button::Right) {
                    hit = Some((m.id, false));
                } else if ui.clicked(b) && !inside(e, ui.input.cursor) {
                    hit = Some((m.id, true));
                }
            }
            ui.enabled = enabled;
        });
        match hit {
            Some((id, true)) => self.start(ui, id),
            Some((id, false)) => self.edit(ui, id),
            None => {}
        }
    }

    fn apps_page(&mut self, ui: &mut Ui, r: [f32; 4], mut m: Mode) {
        let cx = ui.cx;
        let trigger = self.page == Page::Trigger(m.id);
        self.head(ui, r, Some(if trigger { s(cx.lang, "Quand cette app s'ouvre", "When this app opens") } else { s(cx.lang, "Apps à ouvrir", "Apps to open") }));
        let end = if cx.rtl { r[0] } else { r[0] + r[2] };
        if ui.pill_button(end, r[1] + 17.0, s(cx.lang, "Terminé", "Done"), 12.0, !cx.rtl).1 {
            return self.back(ui);
        }
        let y = r[1] + HEAD_H;
        ui.text_field([r[0], y, r[2], 34.0], &self.query, s(cx.lang, "Rechercher une app", "Search apps"), Some(&mut self.caret), 13.0);
        if trigger {
            let is = |p: &str| matches!(&m.when, Some(When::App(a)) if a.path.eq_ignore_ascii_case(p));
            let (_, picked) = folder::pick_list(ui, r, y + 42.0, r[3] - HEAD_H - 42.0, &self.query, is);
            if let Some(a) = picked {
                m.when = Some(When::App(App { name: a.name, path: a.path }));
                store::upsert(&mut self.list, m);
                self.save(ui);
                self.back(ui);
            }
            return;
        }
        let has = |m: &Mode, p: &str| m.apps.iter().position(|a| a.path.eq_ignore_ascii_case(p));
        let (_, picked) = folder::pick_list(ui, r, y + 42.0, r[3] - HEAD_H - 42.0, &self.query, |p| has(&m, p).is_some());
        if let Some(a) = picked {
            match has(&m, &a.path) {
                Some(i) => drop(m.apps.remove(i)),
                None => m.apps.push(App { name: a.name, path: a.path }),
            }
            store::upsert(&mut self.list, m);
            self.save(ui);
        }
    }

    fn edit_page(&mut self, ui: &mut Ui, r: [f32; 4], mut m: Mode) {
        let cx = ui.cx;
        let cy = r[1] + 17.0;
        self.head(ui, r, None);
        if self.page != Page::Edit(m.id) {
            return;
        }
        let edge = if cx.rtl { r[0] } else { r[0] + r[2] };
        let (go, run) = ui.pill_button(edge, cy, cx.t("common.start"), 12.0, !cx.rtl);
        ui.quad(Quad::new(go[0], go[1], go[2], go[3], [0.0; 4]).radius(6.0).border(1.0, with_alpha(cx.theme.accent, 0.8)));
        let label = if self.delete_armed { s(cx.lang, "Oui, supprimer", "Yes, delete") } else { s(cx.lang, "Supprimer", "Delete") };
        let next = if cx.rtl { go[0] + go[2] + 8.0 } else { go[0] - 8.0 };
        let (del, delete) = ui.pill_button(next, cy, label, 12.0, !cx.rtl);
        ui.quad(Quad::new(del[0], del[1], del[2], del[3], [0.0; 4]).radius(6.0).border(1.0, with_alpha(RED, if self.delete_armed { 0.9 } else { 0.5 })));
        if run {
            return self.start(ui, m.id);
        }
        if delete && self.delete_armed {
            self.list.retain(|o| o.id != m.id);
            self.save(ui);
            return self.go(ui, Page::List);
        }
        self.delete_armed |= delete;
        let nw = r[2] - 36.0 - go[2] - del[2] - 24.0;
        let before = m.clone();
        self.text(ui, [ui.at(r, 36.0, nw), r[1], nw, 34.0], Field::Name, &m.name, s(cx.lang, "Nom du mode", "Mode name"));
        let view = [r[0], r[1] + HEAD_H, r[2], r[3] - HEAD_H];
        let h = self.content_h;
        let used = ui.scroll(41, view, h, |ui, off| {
            let enabled = in_view(ui, view);
            let used = self.settings(ui, [view[0], view[1] - off, view[2] - 10.0, view[3]], &mut m);
            ui.enabled = enabled;
            used
        });
        if used != h {
            self.content_h = used;
            ui.moving = true;
        }
        if m != before {
            store::upsert(&mut self.list, m);
            self.save(ui);
            ui.moving = true;
        }
    }

    /// A text field that takes the caret on a press.
    fn text(&mut self, ui: &mut Ui, b: [f32; 4], f: Field, value: &str, placeholder: &str) {
        if ui.enabled && ui.input.press.is_some_and(|(x, y, k)| k == Button::Left && inside(b, (x, y))) && self.field != Some(f) {
            self.field = Some(f);
            self.caret = Caret::default();
        }
        let on = self.field == Some(f);
        ui.text_field(b, value, placeholder, on.then_some(&mut self.caret), 13.0);
    }

    /// Everything a mode sets, one line each. Returns the height.
    fn settings(&mut self, ui: &mut Ui, r: [f32; 4], m: &mut Mode) -> f32 {
        let cx = ui.cx;
        let lang = cx.lang;
        let mut y = r[1];
        // Its icon.
        for (i, g) in ICONS.into_iter().enumerate() {
            let b = [ui.at(r, i as f32 * 38.0, 32.0), y, 32.0, 32.0];
            if ui.icon_button(b, g, 15.0, if m.icon == i { cx.theme.accent } else { cx.theme.muted }, (m.icon == i).then_some(cx.theme.track)) {
                m.icon = i;
            }
        }
        y += 44.0;
        // The apps: a click takes one out.
        ui.label(s(lang, "Apps à ouvrir", "Apps to open"), 12.5, 600, ui.at(r, 2.0, r[2] / 2.0), r[2] / 2.0, y + 12.0, Align::Start, cx.theme.text);
        let end = if cx.rtl { r[0] } else { r[0] + r[2] };
        if ui.pill_button(end, y + 12.0, s(lang, "Ajouter des apps", "Add apps"), 12.0, !cx.rtl).1 {
            self.go(ui, Page::Apps(m.id));
        }
        y += 30.0;
        let cols = 7;
        let cw = r[2] / cols as f32;
        let mut out = None;
        for (i, a) in m.apps.iter().enumerate() {
            let b = [ui.at(r, (i % cols) as f32 * cw, cw), y + (i / cols) as f32 * 62.0, cw - 4.0, 58.0];
            let hover = ui.hovered(b);
            if hover {
                ui.quad(Quad::new(b[0], b[1], b[2], b[3], cx.theme.card_hover).radius(10.0));
            }
            ui.app_icon(&a.path, [b[0] + (b[2] - 30.0) / 2.0, b[1] + 6.0, 30.0, 30.0]);
            let label = if hover { cx.t("common.remove") } else { a.name.as_str() };
            ui.label(label, 10.5, 500, b[0] + 3.0, b[2] - 6.0, b[1] + 47.0, Align::Center, if hover { RED } else { cx.theme.text });
            if ui.clicked(b) {
                out = Some(i);
            }
        }
        y += m.apps.len().div_ceil(cols) as f32 * 62.0 + 6.0;
        if let Some(i) = out {
            m.apps.remove(i);
        }
        // Music: a link, and play / pause.
        self.text(ui, [r[0], y, r[2], 34.0], Field::Link, &m.link, s(lang, "Lien à ouvrir : playlist Spotify, YouTube, site…", "Link to open: Spotify playlist, YouTube, website…"));
        y += 40.0;
        if !m.link.trim().is_empty() && store::link_target(&m.link).is_none() && self.field != Some(Field::Link) {
            y += ui.wrapped(s(lang, "Lien non reconnu : une page web ou une adresse Spotify", "Unknown link: a web page or a Spotify address"), 11.5, 400, r[0] + 4.0, r[2] - 8.0, y, 16.0, RED) + 6.0;
        }
        let keep = s(lang, "Ne pas changer", "Don't change");
        let music = [keep, s(lang, "Mettre la musique en lecture", "Play the music"), s(lang, "Mettre la musique en pause", "Pause the music")];
        if let Some(i) = self.choice(ui, r, &mut y, "music", s(lang, "Musique", "Music"), &music, tri(m.play)) {
            m.play = untri(i);
        }
        // Sound.
        let audio = cx.data.get("audio:state");
        for (key, label, devices, saved) in [("output", cx.t("volume.output"), "devices", &mut m.output), ("input", cx.t("widget.mic.name"), "inputs", &mut m.input)] {
            let mut all: Vec<Device> = list(audio, devices).iter().map(|d| Device { id: text(d, "id").into(), name: text(d, "name").into() }).collect();
            // Unplugged right now: still the one chosen.
            if let Some(d) = saved.as_ref().filter(|d| !all.iter().any(|a| a.id == d.id)) {
                all.push(d.clone());
            }
            let names: Vec<&str> = std::iter::once(keep).chain(all.iter().map(|d| d.name.as_str())).collect();
            let at = saved.as_ref().and_then(|d| all.iter().position(|a| a.id == d.id)).map_or(0, |i| i + 1);
            if let Some(i) = self.choice(ui, r, &mut y, key, label, &names, at) {
                *saved = i.checked_sub(1).map(|i| all[i].clone());
            }
        }
        let (on, off) = (s(lang, "Activé", "On"), s(lang, "Désactivé", "Off"));
        if let Some(i) = self.choice(ui, r, &mut y, "mic", s(lang, "Couper le micro", "Mute the microphone"), &[keep, on, off], tri(m.mic_muted)) {
            m.mic_muted = untri(i);
        }
        level(ui, r, &mut y, 42, cx.t("volume.title"), &mut m.volume, 50);
        level(ui, r, &mut y, 43, cx.t("widget.brightness.name"), &mut m.brightness, 80);
        // Windows and the bar.
        if let Some(i) = self.choice(ui, r, &mut y, "dnd", cx.t("sysmenu.dnd"), &[keep, on, off], tri(m.dnd)) {
            m.dnd = untri(i);
        }
        if let Some(i) = self.choice(ui, r, &mut y, "dark", s(lang, "Mode sombre", "Dark mode"), &[keep, on, off], tri(m.dark)) {
            m.dark = untri(i);
        }
        let profiles: Vec<&str> = std::iter::once(keep).chain(list(cx.data.get("profiles"), "names").iter().filter_map(Value::as_str)).collect();
        if profiles.len() > 1 || m.profile.is_some() {
            let at = m.profile.as_deref().and_then(|p| profiles.iter().skip(1).position(|n| *n == p)).map_or(0, |i| i + 1);
            if let Some(i) = self.choice(ui, r, &mut y, "profile", s(lang, "Profil", "Profile"), &profiles, at) {
                m.profile = (i > 0).then(|| profiles[i].to_string());
            }
        }
        self.trigger(ui, r, &mut y, m);
        let b = line(ui, r, y, s(lang, "Lancer à l'ouverture de Windows", "Start when Windows opens"));
        let click = ui.clicked(b);
        if ui.glass_toggle(ui.at(b, b[2] - 48.0, 36.0), b[1] + b[3] / 2.0, m.at_startup) || click {
            m.at_startup = !m.at_startup;
        }
        y += ROW_H + 6.0;
        if m.at_startup && !cx.settings.launch_at_login {
            y += ui.wrapped(s(lang, "Lucent ne démarre pas avec Windows : active-le dans Paramètres › Général.", "Lucent does not start with Windows: turn that on in Settings › General."), 11.5, 400, r[0] + 4.0, r[2] - 8.0, y, 16.0, RED) + 6.0;
        }
        y - r[1]
    }

    /// What starts the mode by itself: the kind, then the time, network, device or app.
    fn trigger(&mut self, ui: &mut Ui, r: [f32; 4], y: &mut f32, m: &mut Mode) {
        let cx = ui.cx;
        let lang = cx.lang;
        let audio = cx.data.get("audio:state");
        let devices = || -> Vec<Device> { ["devices", "inputs"].iter().flat_map(|k| list(audio, k)).map(|d| Device { id: text(d, "id").into(), name: text(d, "name").into() }).collect() };
        let kinds = [s(lang, "Non", "No"), s(lang, "À une heure fixe", "At a set time"), s(lang, "Sur un réseau Wi-Fi", "On a Wi-Fi network"), s(lang, "Quand un appareil audio se connecte", "When a sound device connects"), s(lang, "Quand une app s'ouvre", "When an app opens")];
        let at = match m.when {
            None => 0,
            Some(When::Time(_)) => 1,
            Some(When::Wifi(_)) => 2,
            Some(When::Device(_)) => 3,
            Some(When::App(_)) => 4,
        };
        if let Some(i) = self.choice(ui, r, y, "when", s(lang, "Lancer tout seul", "Start by itself"), &kinds, at).filter(|i| *i != at) {
            m.when = match i {
                1 => Some(When::Time(8 * 60)),
                2 => Some(When::Wifi(String::new())),
                3 => Some(When::Device(Device::default())),
                4 => Some(When::App(App::default())),
                _ => None,
            };
            // Straight to what is left to pick.
            match i {
                2 | 3 => self.unfolded = Some("when-what"),
                4 => self.go(ui, Page::Trigger(m.id)),
                _ => {}
            }
            return;
        }
        let pick = s(lang, "Choisir…", "Choose…");
        match &mut m.when {
            None => {}
            Some(When::Time(t)) => {
                let b = line(ui, r, *y, s(lang, "Heure", "Time"));
                let cy = b[1] + b[3] / 2.0;
                let sw = b[2] * 0.55 - 92.0;
                if let Some(to) = ui.slider(44, [ui.at(b, b[2] * 0.45, sw), cy - 3.0, sw, 6.0], *t as f32 / DAY_LAST, cx.theme.accent, cx.rtl, 5.0 / DAY_LAST) {
                    *t = (to * DAY_LAST / 5.0).round() as u32 * 5;
                }
                ui.label_ltr(&clock(cx, *t), 12.0, 600, ui.at(b, b[2] - 80.0, 70.0), 70.0, cy, Align::Center, cx.theme.text);
                *y += ROW_H + 6.0;
            }
            Some(When::Wifi(net)) => {
                let mut names: Vec<String> = cx.data.get("wifi").as_array().into_iter().flatten().filter(|n| super::data::flag(n, "saved") || super::data::flag(n, "connected")).map(|n| text(n, "ssid").to_string()).collect();
                if !net.is_empty() && !names.contains(net) {
                    names.push(net.clone());
                }
                let all: Vec<&str> = std::iter::once(pick).chain(names.iter().map(String::as_str)).collect();
                let at = names.iter().position(|n| n == net).map_or(0, |i| i + 1);
                if let Some(i) = self.choice(ui, r, y, "when-what", s(lang, "Réseau", "Network"), &all, at) {
                    *net = if i > 0 { all[i].to_string() } else { String::new() };
                }
            }
            Some(When::Device(d)) => {
                let mut found = devices();
                if !d.id.is_empty() && !found.iter().any(|f| f.id == d.id) {
                    found.push(d.clone());
                }
                let all: Vec<&str> = std::iter::once(pick).chain(found.iter().map(|d| d.name.as_str())).collect();
                let at = found.iter().position(|f| f.id == d.id).map_or(0, |i| i + 1);
                if let Some(i) = self.choice(ui, r, y, "when-what", s(lang, "Appareil", "Device"), &all, at) {
                    *d = i.checked_sub(1).map(|i| found[i].clone()).unwrap_or_default();
                }
            }
            Some(When::App(a)) => {
                let b = line(ui, r, *y, s(lang, "App", "App"));
                let cy = b[1] + b[3] / 2.0;
                let vw = b[2] * 0.55 - 34.0;
                let shown = if a.name.is_empty() { pick } else { a.name.as_str() };
                ui.label(shown, 12.0, 500, ui.at(b, b[2] - 30.0 - vw, vw), vw, cy, Align::End, if a.name.is_empty() { cx.theme.muted } else { cx.theme.accent });
                ui.glyph(if cx.rtl { glyph::CHEVRON_LEFT } else { glyph::CHEVRON_RIGHT }, 10.0, ui.at(b, b[2] - 24.0, 14.0) + 7.0, cy, cx.theme.muted);
                if ui.clicked(b) {
                    self.go(ui, Page::Trigger(m.id));
                }
                *y += ROW_H + 6.0;
            }
        }
    }

    /// A line whose choices unfold under it. The place of a new one, if picked.
    #[allow(clippy::too_many_arguments)]
    fn choice(&mut self, ui: &mut Ui, r: [f32; 4], y: &mut f32, key: &'static str, label: &str, choices: &[&str], at: usize) -> Option<usize> {
        let cx = ui.cx;
        let b = line(ui, r, *y, label);
        let cy = b[1] + b[3] / 2.0;
        let open = self.unfolded == Some(key);
        let vw = b[2] * 0.55 - 34.0;
        ui.label(choices[at.min(choices.len() - 1)], 12.0, 500, ui.at(b, b[2] - 30.0 - vw, vw), vw, cy, Align::End, if at > 0 { cx.theme.accent } else { cx.theme.muted });
        ui.glyph(if open { glyph::UP } else { glyph::DOWN }, 10.0, ui.at(b, b[2] - 24.0, 14.0) + 7.0, cy, cx.theme.muted);
        if ui.clicked(b) {
            self.unfolded = (!open).then_some(key);
            ui.moving = true;
        }
        *y += ROW_H + 6.0;
        let mut picked = None;
        if open {
            for (i, c) in choices.iter().enumerate() {
                let o = [ui.at(r, 14.0, r[2] - 14.0), *y, r[2] - 14.0, OPTION_H - 2.0];
                if ui.row(o) {
                    picked = Some(i);
                    self.unfolded = None;
                }
                let ocy = o[1] + o[3] / 2.0;
                ui.label(c, 12.0, 400, ui.at(o, 10.0, o[2] - 44.0), o[2] - 44.0, ocy, Align::Start, cx.theme.text);
                if i == at {
                    ui.glyph(glyph::CHECK, 12.0, ui.at(o, o[2] - 26.0, 14.0) + 7.0, ocy, cx.theme.accent);
                }
                *y += OPTION_H;
            }
            *y += 6.0;
        }
        picked
    }
}

/// Controls scrolled under the page's title stop answering a pointer that is up there. Returns `enabled` to put back.
fn in_view(ui: &mut Ui, view: [f32; 4]) -> bool {
    let was = ui.enabled;
    let away = |p: Option<(f32, f32, Button)>| p.is_some_and(|(x, y, _)| !inside(view, (x, y)));
    ui.enabled = was && !away(ui.input.press) && !away(ui.input.release);
    was
}

/// A setting's line: its card and label.
fn line(ui: &mut Ui, r: [f32; 4], y: f32, label: &str) -> [f32; 4] {
    let cx = ui.cx;
    let b = [r[0], y, r[2], ROW_H];
    let fill = if ui.hovered(b) { cx.theme.card_hover } else { cx.theme.card };
    ui.quad(Quad::new(b[0], b[1], b[2], b[3], fill).radius(10.0).border(1.0, cx.theme.border));
    let w = b[2] * 0.45 - 12.0;
    ui.label(label, 12.5, 500, ui.at(b, 12.0, w), w, y + ROW_H / 2.0, Align::Start, cx.theme.text);
    b
}

/// A percentage the mode sets once its switch is on.
fn level(ui: &mut Ui, r: [f32; 4], y: &mut f32, n: u64, label: &str, v: &mut Option<u32>, first: u32) {
    let cx = ui.cx;
    let b = line(ui, r, *y, label);
    let cy = b[1] + b[3] / 2.0;
    if let Some(p) = *v {
        let sw = b[2] * 0.55 - 120.0;
        let track = [ui.at(b, b[2] * 0.45, sw), cy - 3.0, sw, 6.0];
        if let Some(to) = ui.slider(n, track, p as f32 / 100.0, cx.theme.accent, cx.rtl, 0.02) {
            *v = Some((to * 100.0).round() as u32);
        }
        ui.label_ltr(&format!("{} %", v.unwrap_or(p)), 12.0, 500, ui.at(b, b[2] - 104.0, 44.0), 44.0, cy, Align::Center, cx.theme.text);
    }
    if ui.glass_toggle(ui.at(b, b[2] - 48.0, 36.0), cy, v.is_some()) {
        *v = if v.is_some() { None } else { Some(first) };
    }
    *y += ROW_H + 6.0;
}

/// The last time the slider reaches: 23:55.
const DAY_LAST: f32 = (24 * 60 - 5) as f32;

/// `minute` of the day as the clock shows it.
fn clock(cx: &Cx, minute: u32) -> String {
    let at = cx.now.date_naive().and_hms_opt(minute / 60 % 24, minute % 60, 0).unwrap_or_default();
    super::format::time(cx.lang, &cx.settings.time_format, &at)
}

/// What a mode does, in one line: its apps, its output, what starts it.
fn summary(cx: &Cx, m: &Mode) -> String {
    let lang = cx.lang;
    let apps: Vec<&str> = m.apps.iter().map(|a| a.name.as_str()).collect();
    let mut parts = Vec::new();
    if !apps.is_empty() {
        parts.push(apps.join(", "));
    }
    if let Some(d) = &m.output {
        parts.push(d.name.clone());
    }
    if m.play == Some(true) || !m.link.trim().is_empty() {
        parts.push(s(lang, "Musique", "Music").into());
    }
    if m.at_startup {
        parts.push("Windows".into());
    }
    match &m.when {
        Some(When::Time(t)) => parts.push(clock(cx, *t)),
        Some(When::Wifi(n)) if !n.is_empty() => parts.push(n.clone()),
        Some(When::Device(d)) if !d.name.is_empty() => parts.push(d.name.clone()),
        Some(When::App(a)) if !a.name.is_empty() => parts.push(a.name.clone()),
        _ => {}
    }
    parts.join(" · ")
}
