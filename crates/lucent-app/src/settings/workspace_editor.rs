//! Settings › Automations. Edits are local until Save. Rule imports are previewed and
//! confirmed separately so opening a file cannot silently replace the user's rules.
use super::*;
use crate::widgets::act::ProfileOp;
use crate::workspaces::View;
use lucent_core::i18n::bi;
use lucent_core::storage::workspaces::{MAX_RULES, Power, Rule, Rules, Window};

const PAGE: usize = 4;
const ROW: f32 = 72.0;
const LIST: f32 = 278.0;

#[derive(Default)]
pub(super) struct Editor {
    view: View,
    selected: String,
    rename: Option<String>,
    draft: Option<(Option<usize>, Rule)>,
    incoming: Option<Rules>,
    page: usize,
    deleting: Option<usize>,
    delete_profile: bool,
    error: String,
}

impl Editor {
    pub(super) fn sync(&mut self, view: &View) -> bool {
        if &self.view == view {
            return false;
        }
        if self.view.names != view.names || self.view.active != view.active {
            self.selected = view.active.clone().or_else(|| view.names.first().cloned()).unwrap_or_default();
            self.rename = None;
            self.delete_profile = false;
        }
        if self.view.names != view.names || self.view.rules != view.rules {
            self.draft = None;
            self.incoming = None;
            self.deleting = None;
            self.error.clear();
            self.page = self.page.min(view.rules.rules.len().saturating_sub(1) / PAGE);
        }
        self.view.clone_from(view);
        true
    }

    pub(super) fn editing(&self) -> bool {
        self.draft.is_some() || self.rename.is_some() || self.incoming.is_some() || self.delete_profile || self.deleting.is_some()
    }

    pub(super) fn field(&mut self, f: Focus) -> Option<&mut String> {
        match f {
            Focus::WorkspaceApp => Some(&mut self.draft.as_mut()?.1.app),
            Focus::WorkspaceHours => Some(&mut self.draft.as_mut()?.1.hours),
            Focus::WorkspaceName => self.rename.as_mut(),
            _ => None,
        }
    }

    pub(super) fn height(&self) -> f32 {
        if self.draft.is_some() {
            return 410.0;
        }
        let count = self.incoming.as_ref().unwrap_or(&self.view.rules).rules.len();
        let head = if self.incoming.is_some() { 106.0 } else { LIST };
        head + ROW * count.min(PAGE) as f32 + if count > PAGE { 38.0 } else { 0.0 }
    }

    fn submit(&mut self, mut rules: Rules, p: &mut Pending) {
        if let Err(e) = rules.validate(&self.view.names) {
            self.error = e;
            return;
        }
        if rules.rules.is_empty() {
            rules.enabled = false;
        }
        self.error.clear();
        self.deleting = None;
        self.draft = None;
        self.incoming = None;
        p.cmds.push(Do::Rules(rules));
    }

    fn stage(&mut self, mut rules: Rules) {
        rules.enabled = false;
        self.page = 0;
        self.error.clear();
        self.deleting = None;
        self.incoming = Some(rules);
    }
}

impl SettingsPanel {
    pub fn preview_rules(&mut self, rules: Rules) {
        self.st.workspaces.stage(rules);
        self.panel.redraw();
    }
}

fn next(names: &[String], current: Option<&str>, optional: bool) -> Option<String> {
    let index = names.iter().position(|n| Some(n.as_str()) == current).map_or(0, |i| i + 1);
    names.get(index).or_else(|| if optional { None } else { names.first() }).cloned()
}

fn window(lang: Lang, value: Window) -> &'static str {
    match value {
        Window::Any => bi(lang, "Toute fenêtre", "Any window"),
        Window::Fullscreen => bi(lang, "Plein écran", "Fullscreen"),
        Window::Game => bi(lang, "Jeu", "Game"),
        Window::Maximized => bi(lang, "Agrandie", "Maximized"),
        Window::Desktop => bi(lang, "Bureau", "Desktop"),
    }
}

fn power(lang: Lang, value: Power) -> &'static str {
    match value {
        Power::Any => bi(lang, "Toute alimentation", "Any power"),
        Power::Battery => bi(lang, "Batterie", "Battery"),
        Power::Plugged => bi(lang, "Secteur", "Plugged in"),
        Power::Saver => bi(lang, "Économie", "Saver"),
    }
}

fn weekdays(lang: Lang) -> [&'static str; 7] {
    if lang == Lang::Fr {
        ["Lu", "Ma", "Me", "Je", "Ve", "Sa", "Di"]
    } else {
        ["Mo", "Tu", "We", "Th", "Fr", "Sa", "Su"]
    }
}

fn describe(lang: Lang, rule: &Rule) -> String {
    let mut parts = Vec::new();
    if !rule.app.is_empty() {
        parts.push(rule.app.clone());
    }
    if rule.window != Window::Any {
        parts.push(window(lang, rule.window).into());
    }
    if rule.power != Power::Any {
        parts.push(power(lang, rule.power).into());
    }
    if rule.screens != 0 {
        parts.push(format!("{} × {}", rule.screens, bi(lang, "écran", "screen")));
    }
    if !rule.hours.is_empty() {
        parts.push(rule.hours.clone());
    }
    let days = weekdays(lang);
    if !rule.days.is_empty() {
        parts.push(
            rule.days
                .iter()
                .filter_map(|i| days.get(i.wrapping_sub(1) as usize).copied())
                .collect::<Vec<_>>()
                .join(" "),
        );
    }
    parts.join(" · ")
}

type Rect = [f32; 4];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn import_remains_a_preview_until_confirmed_and_invalid_targets_never_apply() {
        let mut editor = Editor::default();
        editor.sync(&View {
            names: vec!["Work".into()],
            active: Some("Work".into()),
            ..Default::default()
        });
        let rule = Rule {
            profile: "Game".into(),
            screens: 1,
            ..Default::default()
        };
        let doc = Rules {
            rules: vec![rule],
            enabled: true,
            ..Default::default()
        };
        editor.stage(doc);
        assert!(editor.editing() && !editor.incoming.as_ref().unwrap().enabled);
        assert!(editor.view.rules.rules.is_empty());
        let mut p = Pending::default();
        let mut next = editor.incoming.clone().unwrap();
        editor.submit(next.clone(), &mut p);
        assert!(p.cmds.is_empty() && !editor.error.is_empty());
        next.rules[0].profile = "Work".into();
        editor.submit(next, &mut p);
        assert!(matches!(&p.cmds[..], [Do::Rules(doc)] if !doc.enabled && doc.rules.len()==1));
        assert!(!editor.editing());
    }

    #[test]
    fn live_preview_does_not_discard_an_edit_but_a_database_change_invalidates_it() {
        let mut e = Editor::default();
        let mut v = View {
            names: vec!["Desk".into(), "Play".into()],
            active: Some("Desk".into()),
            ..Default::default()
        };
        e.sync(&v);
        e.draft = Some((None, Rule::default()));
        v.app = "Code.exe".into();
        assert!(e.sync(&v) && e.editing());
        v.names.remove(1);
        assert!(e.sync(&v) && !e.editing());
        assert!(!e.sync(&v));
        assert_eq!(next(&v.names, Some("Desk"), true), None);
        assert_eq!(next(&v.names, Some("Desk"), false).as_deref(), Some("Desk"));
    }
}

fn row(area: Rect, y: f32) -> Rect {
    [area[0], area[1] + y, area[2], PILL_H]
}

fn cell(ui: &Ui, area: Rect, pos: usize, count: usize) -> Rect {
    let width = (area[2] + 6.0) / count as f32 - 6.0;
    [ui.at(area, (width + 6.0) * pos as f32, width), area[1], width, area[3]]
}

fn line(ui: &mut Ui, area: Rect, y: f32, label: &str, strong: bool) {
    let ink = if strong { ui.t().text } else { ui.t().muted };
    ui.label(
        label,
        if strong { 13.0 } else { 12.0 },
        if strong { 600 } else { 400 },
        area[0],
        area[2],
        area[1] + y,
        Align::Start,
        ink,
    );
}

fn button(ui: &mut Ui, b: Rect, label: &str, active: bool) -> bool {
    let t = ui.t();
    let fill = if active {
        t.accent
    } else if ui.hovered(b) {
        t.card_hover
    } else {
        t.track
    };
    let ink = if active { theme::ink_on(fill) } else { t.text };
    ui.quad(Quad::new(b[0], b[1], b[2], b[3], fill).radius(9.0));
    ui.label(label, 12.0, 500, b[0] + 3.0, b[2] - 6.0, b[1] + b[3] / 2.0, Align::Center, ink);
    if ui.clicked(b) {
        ui.moving = true;
        return true;
    }
    false
}

fn choices(ui: &mut Ui, area: Rect, labels: &[&str], active: Option<usize>) -> Option<usize> {
    let mut hit = None;
    for (i, label) in labels.iter().enumerate() {
        if button(ui, cell(ui, area, i, labels.len()), label, active == Some(i)) {
            hit = Some(i);
        }
    }
    hit
}

impl State {
    fn workspace_field(&mut self, ui: &mut Ui, mut b: Rect, input: (Focus, &str, &str), s: &mut Settings, p: &mut Pending) {
        let (focus, contents, hint) = input;
        b[3] = FIELD_H;
        let focused = self.focus == Some(focus);
        ui.text_field(b, contents, hint, focused.then_some(&mut self.caret), 12.5);
        if focused {
            self.zone = Some(b);
        }
        if ui.clicked(b) {
            self.focus_on(focus, String::new(), s, p);
        }
    }

    pub(super) fn workspace_block(&mut self, ui: &mut Ui, area: Rect, s: &mut Settings, lang: Lang, p: &mut Pending) {
        let mut e = std::mem::take(&mut self.workspaces);
        let tr = |fr, en| bi(lang, fr, en);
        let cancel = tr("Annuler", "Cancel");
        let save = tr("Enregistrer", "Save");
        if e.draft.is_some() {
            self.rule_form(ui, area, &mut e, s, lang, p);
        } else if let Some(doc) = e.incoming.as_ref() {
            let title = format!(
                "{} · {} → {}",
                tr("Importer en pause", "Import paused"),
                e.view.rules.rules.len(),
                doc.rules.len()
            );
            line(ui, area, 12.0, &title, true);
            let fallback = doc.fallback.as_deref().unwrap_or("—");
            line(ui, area, 34.0, &format!("{} · {fallback}", tr("Par défaut", "Fallback")), false);
            let action = choices(
                ui,
                row(area, 51.0),
                &[tr("Remplacer", "Replace"), tr("Ajouter", "Append"), cancel],
                None,
            );
            let mut incoming = doc.clone();
            e.rule_list(ui, area, 106.0, lang, p);
            match action {
                Some(0) => e.submit(incoming, p),
                Some(1) => {
                    let mut combined = e.view.rules.clone();
                    combined.enabled = false;
                    combined.rules.append(&mut incoming.rules);
                    e.submit(combined, p);
                }
                Some(_) => {
                    e.incoming = None;
                    e.error.clear();
                    e.page = 0;
                }
                _ => {}
            }
            line(ui, area, 93.0, &e.error, true);
        } else {
            let active = e.view.active.as_deref().unwrap_or("—");
            line(
                ui,
                area,
                11.0,
                &format!("{} · {active}", tr("Profil actif", "Active profile")),
                true,
            );
            let profiles = row(area, 29.0);
            let actions = row(area, 64.0);
            if let Some(name) = e.rename.as_ref() {
                self.workspace_field(
                    ui,
                    profiles,
                    (Focus::WorkspaceName, name, tr("Nom du profil", "Profile name")),
                    s,
                    p,
                );
                match choices(ui, actions, &[save, cancel], Some(0)) {
                    Some(0) => {
                        let new = name.trim();
                        if new.is_empty() || e.view.names.iter().any(|n| n != &e.selected && n.eq_ignore_ascii_case(new)) {
                            e.error = tr("Nom vide ou déjà pris", "Name empty or already in use").into();
                        } else {
                            p.cmds.push(Do::Workspace(ProfileOp::Rename(e.selected.clone(), new.to_owned())));
                            e.rename = None;
                            e.error.clear();
                        }
                    }
                    Some(_) => {
                        e.rename = None;
                        e.error.clear();
                    }
                    None => {}
                }
            } else if e.delete_profile {
                line(
                    ui,
                    profiles,
                    14.0,
                    &format!(
                        "{} {} ?",
                        tr("Supprimer le profil et ses règles", "Delete profile and its rules"),
                        e.selected
                    ),
                    true,
                );
                if let Some(i) = choices(ui, actions, &[tr("Supprimer", "Delete"), cancel], None) {
                    if i == 0 {
                        p.cmds.push(Do::Workspace(ProfileOp::Delete(e.selected.clone())));
                    }
                    e.delete_profile = false;
                }
            } else if e.view.names.is_empty() {
                line(
                    ui,
                    profiles,
                    14.0,
                    tr("Sauvegardez votre barre pour commencer.", "Save your current bar to get started."),
                    false,
                );
                if button(ui, actions, tr("+ Créer un profil", "+ Create profile"), true) {
                    p.cmds.push(Do::Workspace(ProfileOp::New));
                }
            } else {
                let selector = format!("{}  ›", e.selected);
                match choices(
                    ui,
                    profiles,
                    &[&selector, tr("Activer", "Activate"), tr("Précédent", "Previous")],
                    Some(1),
                ) {
                    Some(0) => e.selected = next(&e.view.names, Some(&e.selected), false).unwrap_or_default(),
                    Some(1) => p.cmds.push(Do::Workspace(ProfileOp::Switch(e.selected.clone()))),
                    Some(2) if e.view.previous.is_some() => p.cmds.push(Do::Workspace(ProfileOp::Previous)),
                    _ => {}
                }
                match choices(
                    ui,
                    actions,
                    &[
                        tr("+ Profil", "+ Profile"),
                        tr("Copier", "Copy"),
                        tr("Renommer", "Rename"),
                        tr("Supprimer", "Delete"),
                    ],
                    None,
                ) {
                    Some(0) => p.cmds.push(Do::Workspace(ProfileOp::New)),
                    Some(1) => p.cmds.push(Do::Workspace(ProfileOp::Duplicate(e.selected.clone()))),
                    Some(2) => e.rename = Some(e.selected.clone()),
                    Some(3) => e.delete_profile = true,
                    _ => {}
                }
            }
            if !e.delete_profile && e.rename.is_none() {
                e.routing(ui, area, lang, p);
                e.rule_list(ui, area, LIST, lang, p);
            } else {
                line(ui, area, 116.0, &e.error, true);
            }
        }
        self.workspaces = e;
    }

    fn rule_form(&mut self, ui: &mut Ui, area: Rect, e: &mut Editor, s: &mut Settings, lang: Lang, p: &mut Pending) {
        let tr = |fr, en| bi(lang, fr, en);
        let Some((index, rule)) = e.draft.as_mut() else { return };
        let title = match *index {
            Some(i) => format!("{} {}", tr("Règle", "Rule"), i + 1),
            None => tr("Nouvelle règle", "New rule").to_owned(),
        };
        line(ui, area, 12.0, &title, true);
        let dest = format!("{}   →   {}  ›", tr("Activer le profil", "Activate profile"), rule.profile);
        if button(ui, row(area, 31.0), &dest, true) {
            rule.profile = next(&e.view.names, Some(&rule.profile), false).unwrap_or_default();
        }
        line(
            ui,
            area,
            78.0,
            tr("Toutes les conditions doivent être remplies", "All conditions must match"),
            false,
        );
        let filters = row(area, 95.0);
        let screens = if rule.screens == 0 {
            tr("Tous écrans", "Any screens").into()
        } else {
            format!("{} × {}", rule.screens, tr("écran", "screen"))
        };
        match choices(ui, filters, &[window(lang, rule.window), power(lang, rule.power), &screens], None) {
            Some(0) => {
                rule.window = match rule.window {
                    Window::Any => Window::Game,
                    Window::Game => Window::Fullscreen,
                    Window::Fullscreen => Window::Maximized,
                    Window::Maximized => Window::Desktop,
                    Window::Desktop => Window::Any,
                }
            }
            Some(1) => {
                rule.power = match rule.power {
                    Power::Any => Power::Battery,
                    Power::Battery => Power::Plugged,
                    Power::Plugged => Power::Saver,
                    Power::Saver => Power::Any,
                }
            }
            Some(2) => rule.screens = if rule.screens >= 12 { 0 } else { rule.screens + 1 },
            _ => {}
        }
        let app = row(area, 134.0);
        self.workspace_field(
            ui,
            cell(ui, app, 0, 2),
            (Focus::WorkspaceApp, &rule.app, tr("Application · Code.exe", "App · Code.exe")),
            s,
            p,
        );
        let last = &e.view.app;
        let use_last = format!("{} {last}", tr("Utiliser", "Use"));
        if !last.is_empty() && button(ui, cell(ui, app, 1, 2), &use_last, false) {
            rule.app.clone_from(last);
        }
        let hours = row(area, 177.0);
        self.workspace_field(ui, cell(ui, hours, 0, 2), (Focus::WorkspaceHours, &rule.hours, "HH:MM-HH:MM"), s, p);
        match choices(ui, cell(ui, hours, 1, 2), &["09–17", "22–06", "×"], None) {
            Some(0) => rule.hours = "09:00-17:00".into(),
            Some(1) => rule.hours = "22:00-06:00".into(),
            Some(_) => rule.hours.clear(),
            None => {}
        }
        line(
            ui,
            area,
            229.0,
            tr(
                "Heure locale · aucun jour coché = tous les jours",
                "Local time · no days selected means every day",
            ),
            false,
        );
        let days = row(area, 247.0);
        for (i, name) in weekdays(lang).iter().enumerate() {
            let day = i as u8 + 1;
            let selected = rule.days.contains(&day);
            if button(ui, cell(ui, days, i, 7), name, selected) {
                if selected {
                    rule.days.retain(|d| *d != day);
                } else {
                    rule.days.push(day);
                    rule.days.sort_unstable();
                }
            }
        }
        match choices(
            ui,
            row(area, 282.0),
            &[tr("Semaine", "Weekdays"), tr("Week-end", "Weekend"), tr("Tous", "Every day")],
            None,
        ) {
            Some(0) => rule.days = vec![1, 2, 3, 4, 5],
            Some(1) => rule.days = vec![6, 7],
            Some(_) => rule.days.clear(),
            None => {}
        }
        line(ui, area, 334.0, &describe(lang, rule), false);
        line(ui, area, 354.0, &e.error, true);
        match choices(ui, row(area, 375.0), &[tr("Enregistrer", "Save"), tr("Annuler", "Cancel")], Some(0)) {
            Some(0) => {
                let mut doc = e.view.rules.clone();
                rule.app = rule.app.trim().to_owned();
                rule.hours = rule.hours.trim().to_owned();
                if let Some(i) = *index {
                    doc.rules[i] = rule.clone();
                } else {
                    e.page = doc.rules.len() / PAGE;
                    doc.rules.push(rule.clone());
                }
                e.submit(doc, p);
            }
            Some(_) => {
                e.draft = None;
                e.error.clear();
            }
            None => {}
        }
    }
}

impl Editor {
    fn routing(&mut self, ui: &mut Ui, area: Rect, lang: Lang, p: &mut Pending) {
        let tr = |fr, en| bi(lang, fr, en);
        let mut doc = self.view.rules.clone();
        let mut title = row(area, 109.0);
        title[2] -= 58.0;
        title[0] = ui.at(area, 0.0, title[2]);
        line(ui, title, 11.0, tr("Changement automatique", "Automatic switching"), true);
        if ui.toggle_large(ui.at(area, area[2] - 46.0, 46.0), area[1] + 120.0, doc.enabled) {
            if doc.rules.is_empty() && !doc.enabled {
                self.error = tr("Ajoutez une règle", "Add a rule first").into();
            } else {
                doc.enabled = !doc.enabled;
                self.submit(doc, p);
                return;
            }
        }
        let keep = tr("Garder le profil", "Keep current");
        let fallback = format!("{} · {}  ›", tr("Sinon", "If no match"), doc.fallback.as_deref().unwrap_or(keep));
        if button(ui, row(area, 143.0), &fallback, false) {
            doc.fallback = next(&self.view.names, doc.fallback.as_deref(), true);
            self.submit(doc, p);
            return;
        }
        let result = match &self.view.preview {
            Some((name, Some(i))) => format!("#{} → {name}", i + 1),
            Some((name, None)) => format!("→ {name}"),
            None => keep.to_owned(),
        };
        let preview = format!("{} · {}  {result}", tr("Aperçu", "Preview"), self.view.app);
        line(ui, area, 191.0, &preview, true);
        let hint = if !self.error.is_empty() {
            self.error.as_str()
        } else if !self.view.message.is_empty() {
            &self.view.message
        } else {
            tr(
                "La première règle correspondante gagne. Un choix manuel met en pause.",
                "First match wins. A manual switch pauses automation.",
            )
        };
        line(ui, area, 213.0, hint, false);
        if self.view.busy {
            line(ui, area, 244.0, tr("Sélection du fichier…", "Choosing file…"), false);
            return;
        }
        match choices(
            ui,
            row(area, 235.0),
            &[
                tr("+ Règle", "+ Rule"),
                tr("Importer JSON", "Import JSON"),
                tr("Exporter JSON", "Export JSON"),
            ],
            Some(0),
        ) {
            Some(0) if self.selected.is_empty() => self.error = tr("Créez un profil", "Create a profile first").into(),
            Some(0) if doc.rules.len() >= MAX_RULES => self.error = format!("Maximum {MAX_RULES}"),
            Some(0) => {
                self.error.clear();
                self.deleting = None;
                self.draft = Some((
                    None,
                    Rule {
                        profile: self.selected.clone(),
                        ..Rule::default()
                    },
                ));
            }
            Some(i) => {
                self.error.clear();
                p.cmds.push(Do::WorkspaceFile(i == 2));
            }
            None => {}
        }
    }

    fn rule_list(&mut self, ui: &mut Ui, area: Rect, y: f32, lang: Lang, p: &mut Pending) {
        let tr = |fr, en| bi(lang, fr, en);
        let mut doc = self.incoming.as_ref().unwrap_or(&self.view.rules).clone();
        let pages = doc.rules.len().div_ceil(PAGE);
        self.page = self.page.min(pages.saturating_sub(1));
        let mut y = y;
        if pages > 1 {
            let counter = format!("{} / {pages}", self.page + 1);
            match choices(ui, row(area, y), &["‹", &counter, "›"], None) {
                Some(0) => self.page = self.page.saturating_sub(1),
                Some(2) => self.page = (self.page + 1).min(pages - 1),
                _ => {}
            }
            y += 38.0;
        }
        for i in (0..doc.rules.len()).skip(self.page * PAGE).take(PAGE) {
            let rule = &doc.rules[i];
            let enabled = !rule.disabled;
            let title = format!("#{}   {}   →   {}", i + 1, describe(lang, rule), rule.profile);
            line(ui, area, y + 10.0, &title, enabled);
            let action = row(area, y + 28.0);
            y += ROW;
            if self.incoming.is_some() {
                let state = if enabled { tr("Active", "On") } else { tr("Inactive", "Off") };
                line(ui, action, 11.0, &format!("{state} · {}", rule.profile), false);
                continue;
            }
            if self.deleting == Some(i) {
                if let Some(answer) = choices(
                    ui,
                    action,
                    &[tr("Supprimer la règle", "Delete rule"), tr("Annuler", "Cancel")],
                    None,
                ) {
                    self.deleting = None;
                    if answer == 0 {
                        doc.rules.remove(i);
                        self.submit(doc, p);
                        return;
                    }
                }
                continue;
            }
            let state = if enabled { tr("Oui", "On") } else { tr("Non", "Off") };
            let labels = [state, tr("Éditer", "Edit"), "↑", "↓", tr("Copier", "Copy"), tr("Effacer", "Delete")];
            match choices(ui, action, &labels, enabled.then_some(0)) {
                Some(0) => doc.rules[i].disabled = enabled,
                Some(1) => {
                    self.error.clear();
                    self.deleting = None;
                    self.draft = Some((Some(i), rule.clone()));
                    return;
                }
                Some(2) if i > 0 => {
                    doc.rules.swap(i, i - 1);
                    self.page = (i - 1) / PAGE;
                }
                Some(3) if i + 1 < doc.rules.len() => {
                    doc.rules.swap(i, i + 1);
                    self.page = (i + 1) / PAGE;
                }
                Some(4) => {
                    self.error.clear();
                    self.deleting = None;
                    self.draft = Some((None, rule.clone()));
                    return;
                }
                Some(5) => {
                    self.deleting = Some(i);
                    return;
                }
                _ => continue,
            }
            self.submit(doc, p);
            return;
        }
    }
}
