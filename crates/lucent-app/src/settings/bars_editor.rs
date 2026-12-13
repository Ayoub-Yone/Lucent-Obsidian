use super::*;
use crate::bar_layouts::{self as bars, Document, Edge, Spec, Widget};
use crate::dock::Button;
use crate::window_layouts::{Action, SLOTS};
use lucent_core::i18n::bi;
use lucent_core::storage::settings::ScreenHide;

#[derive(Clone, Default, PartialEq)]
pub struct View {
    pub document: Document,
    pub primary: Vec<Item>,
    pub primary_key: String,
    pub displays: Vec<String>,
    pub counts: [usize; SLOTS],
    pub can_undo: bool,
    pub message: String,
    pub busy: bool,
}

#[derive(Default)]
pub(super) struct Editor {
    view: View,
    draft: Option<Document>,
    selected: usize,
    pub(super) query: String,
    /// Identified by index while the draft is exclusively edited here.
    grab: Option<usize>,
    primary: Vec<Item>,
    original_primary: Vec<Item>,
    primary_key: String,
    primary_grab: Option<usize>,
    replace: bool,
    scene: usize,
    confirm_scene: bool,
}

impl Editor {
    pub(super) fn height(&self) -> f32 {
        self.draft.as_ref().map_or(154.0, |draft| {
            433.0 + 33.0 * draft.bars.get(self.selected).map_or(0, |s| s.widgets.len()) as f32
        })
    }

    fn change_order(&mut self, from: usize, to: usize) {
        let Some(spec) = self.draft.as_mut().and_then(|doc| doc.bars.get_mut(self.selected)) else {
            return;
        };
        if from < spec.widgets.len() && to < spec.widgets.len() && from != to {
            let widget = spec.widgets.remove(from);
            spec.widgets.insert(to, widget);
        }
    }

    fn start(&mut self, doc: Document, import: bool) {
        self.draft = Some(doc);
        self.selected = 0;
        self.replace = import;
        self.query.clear();
        self.grab = None;
        self.primary_grab = None;
        self.primary.clone_from(&self.view.primary);
        self.original_primary.clone_from(&self.view.primary);
        self.primary_key.clone_from(&self.view.primary_key);
    }
}

impl SettingsPanel {
    pub fn show_bar_layouts(&mut self, view: View) {
        if self.st.bar_editor.view != view {
            self.st.bar_editor.view = view;
            self.panel.redraw();
        }
    }

    pub fn preview_bar_layouts(&mut self, draft: Document) {
        let e = &mut self.st.bar_editor;
        e.start(draft, true);
        self.panel.redraw();
    }

    pub fn editing_bar_layouts(&self) -> bool {
        self.st.tab == Tab::Automations && self.st.bar_editor.draft.is_some()
    }
}

fn row(area: [f32; 4], y: f32) -> [f32; 4] {
    [area[0], area[1] + y, area[2], 28.0]
}

fn cell(ui: &Ui, r: [f32; 4], i: usize, count: usize) -> [f32; 4] {
    let w = (r[2] + 6.0) / count as f32 - 6.0;
    [ui.at(r, i as f32 * (w + 6.0), w), r[1], w, r[3]]
}

fn button(ui: &mut Ui, r: [f32; 4], text: &str, selected: bool) -> bool {
    let t = ui.t();
    let fill = if selected {
        t.accent
    } else if ui.hovered(r) {
        t.card_hover
    } else {
        t.track
    };
    let ink = if selected { theme::ink_on(fill) } else { t.text };
    ui.quad(Quad::new(r[0], r[1], r[2], r[3], fill).radius(7.0));
    ui.label(text, 12.0, 500, r[0] + 4.0, r[2] - 8.0, r[1] + r[3] / 2.0, Align::Center, ink);
    let clicked = ui.clicked(r);
    ui.moving |= clicked;
    clicked
}

fn actions(ui: &mut Ui, area: [f32; 4], text: &[&str]) -> Option<usize> {
    let mut result = None;
    for (i, name) in text.iter().enumerate() {
        if button(ui, cell(ui, area, i, text.len()), name, false) {
            result = Some(i);
        }
    }
    result
}

fn label(ui: &mut Ui, area: [f32; 4], y: f32, text: &str) {
    ui.label(text, 12.0, 500, area[0], area[2], area[1] + y, Align::Start, ui.t().text);
}

impl State {
    pub(super) fn bar_layout_editor(&mut self, ui: &mut Ui, area: [f32; 4], s: &mut Settings, lang: Lang, p: &mut Pending) {
        let mut e = std::mem::take(&mut self.bar_editor);
        let tr = |fr, en| bi(lang, fr, en);
        if e.draft.is_none() {
            let count = format!("{} · {}", tr("Barres supplémentaires", "Extra bars"), e.view.document.bars.len());
            label(ui, area, 9.0, &count);
            if !e.view.busy {
                match actions(
                    ui,
                    row(area, 23.0),
                    &[
                        tr("Modifier les barres", "Edit bars"),
                        tr("Importer JSON", "Import JSON"),
                        tr("Exporter JSON", "Export JSON"),
                    ],
                ) {
                    Some(0) => {
                        e.start(e.view.document.clone(), false);
                    }
                    Some(i) => p.cmds.push(Do::CompanionFile(i == 2)),
                    None => {}
                }
            }
            let selected = format!(
                "{} {} · {} {}",
                tr("Disposition", "Layout"),
                e.scene + 1,
                e.view.counts[e.scene],
                tr("fenêtres", "windows")
            );
            label(ui, area, 68.0, &selected);
            let save = if e.confirm_scene {
                tr("Confirmer", "Confirm save")
            } else {
                tr("Capturer", "Capture")
            };
            match actions(
                ui,
                row(area, 84.0),
                &["‹", "›", save, tr("Restaurer", "Restore"), tr("Annuler", "Undo")],
            ) {
                Some(0) => {
                    e.scene = (e.scene + SLOTS - 1) % SLOTS;
                    e.confirm_scene = false;
                }
                Some(1) => {
                    e.scene = (e.scene + 1) % SLOTS;
                    e.confirm_scene = false;
                }
                Some(2) if e.view.counts[e.scene] == 0 || e.confirm_scene => {
                    e.confirm_scene = false;
                    p.cmds.push(Do::Windows(Action::Save(e.scene)));
                }
                Some(2) => e.confirm_scene = true,
                Some(3) if e.view.counts[e.scene] > 0 => p.cmds.push(Do::Windows(Action::Restore(e.scene))),
                Some(4) if e.view.can_undo => p.cmds.push(Do::Windows(Action::Undo)),
                _ => {}
            }
            label(ui, area, 132.0, &e.view.message);
        } else {
            self.bar_form(ui, area, &mut e, s, lang, p);
        }
        self.bar_editor = e;
    }

    fn bar_form(&mut self, ui: &mut Ui, area: [f32; 4], e: &mut Editor, s: &mut Settings, lang: Lang, p: &mut Pending) {
        let tr = |fr, en| bi(lang, fr, en);
        let Some(draft) = e.draft.as_mut() else { return };
        label(
            ui,
            area,
            10.0,
            if e.replace {
                tr("Aperçu du fichier JSON", "JSON import preview")
            } else {
                tr("Modifier les barres supplémentaires", "Edit extra bars")
            },
        );
        let title = draft.bars.get(e.selected).map(|b| b.id.as_str()).unwrap_or("—");
        match actions(ui, row(area, 26.0), &["‹", title, "›", tr("+ Barre", "+ Bar")]) {
            Some(0) => e.selected = e.selected.saturating_sub(1),
            Some(2) => e.selected = (e.selected + 1).min(draft.bars.len().saturating_sub(1)),
            Some(3) if draft.bars.len() < bars::MAX_BARS => {
                let Some(display) = std::iter::once(bars::PRIMARY)
                    .chain(e.view.displays.iter().map(String::as_str))
                    .find(|display| !draft.bars.iter().any(|b| b.display == *display))
                else {
                    return;
                };
                let id = format!("bar-{}", draft.bars.len() + 1);
                let id = if draft.bars.iter().any(|b| b.id == id) {
                    bars::next_id("bar")
                } else {
                    id
                };
                draft.bars.push(Spec {
                    id,
                    display: display.into(),
                    edge: Edge::Top,
                    size: "medium".into(),
                    liquid_glass: true,
                    full_width: false,
                    hide: ScreenHide::Follow,
                    widgets: vec![Widget::new("clock", bars::next_id("clock"))],
                });
                e.selected = draft.bars.len() - 1;
            }
            _ => {}
        }
        let mut edit = None;
        if let Some(bar) = draft.bars.get_mut(e.selected) {
            let display = if bar.display == bars::PRIMARY {
                tr("Écran principal", "Primary display")
            } else {
                &bar.display
            };
            let edge = match bar.edge {
                Edge::Top => tr("Haut", "Top"),
                Edge::Bottom => tr("Bas", "Bottom"),
            };
            let glass = if bar.liquid_glass {
                "Liquid Glass"
            } else {
                tr("Transparent", "Transparent")
            };
            match actions(ui, row(area, 61.0), &[display, edge, &bar.size, glass]) {
                Some(0) => {
                    let available = std::iter::once(bars::PRIMARY)
                        .chain(e.view.displays.iter().map(String::as_str))
                        .collect::<Vec<_>>();
                    let from = available.iter().position(|a| *a == bar.display).unwrap_or(available.len() - 1);
                    bar.display = available[(from + 1) % available.len()].into();
                }
                Some(1) => bar.edge = if bar.edge == Edge::Top { Edge::Bottom } else { Edge::Top },
                Some(2) => {
                    bar.size = match bar.size.as_str() {
                        "xs" => "compact",
                        "compact" => "medium",
                        "medium" => "large",
                        _ => "xs",
                    }
                    .into()
                }
                Some(3) => bar.liquid_glass = !bar.liquid_glass,
                None => {}
                _ => {}
            }
            let policy = match bar.hide {
                ScreenHide::Follow => tr("Suivre l’écran", "Follow display"),
                ScreenHide::Never => tr("Toujours visible", "Keep visible"),
                ScreenHide::Fullscreen => tr("Masquer en plein écran", "Hide in fullscreen"),
                ScreenHide::Game => tr("Masquer en jeu", "Hide in games"),
                ScreenHide::Immersive => tr("Jeu ou plein écran", "Game or fullscreen"),
                ScreenHide::Maximized => tr("Fenêtre agrandie", "Maximized"),
            };
            let width = if bar.full_width {
                tr("Pleine largeur", "Full width")
            } else {
                tr("Flottante", "Floating")
            };
            let remove = actions(ui, row(area, 96.0), &[width, policy, tr("Supprimer la barre", "Remove bar")]);
            match remove {
                Some(0) => bar.full_width = !bar.full_width,
                Some(1) => {
                    bar.hide = match bar.hide {
                        ScreenHide::Follow => ScreenHide::Never,
                        ScreenHide::Never => ScreenHide::Fullscreen,
                        ScreenHide::Fullscreen => ScreenHide::Game,
                        ScreenHide::Game => ScreenHide::Immersive,
                        ScreenHide::Immersive => ScreenHide::Maximized,
                        ScreenHide::Maximized => ScreenHide::Follow,
                    }
                }
                _ => {}
            }
            let mut input = row(area, 133.0);
            input[3] = FIELD_H;
            let focused = self.focus == Some(Focus::BarWidget);
            ui.text_field(
                input,
                &e.query,
                tr("Rechercher un widget", "Find a widget"),
                focused.then_some(&mut self.caret),
                12.5,
            );
            if focused {
                self.zone = Some(input);
            }
            if ui.clicked(input) {
                self.focus_on(Focus::BarWidget, String::new(), s, p);
            }
            let found: Vec<_> = picker::search(&e.query, None, lang, &[])
                .into_iter()
                .filter(|d| bars::allowed(d.id))
                .take(3)
                .collect();
            let names: Vec<_> = found.iter().map(|d| picker::name(lang, d)).collect();
            if bar.widgets.len() < bars::MAX_WIDGETS {
                if let Some(i) = actions(ui, row(area, 172.0), &names) {
                    bar.widgets.push(Widget::new(found[i].id, bars::next_id("widget")));
                    e.query.clear();
                }
            }
            label(
                ui,
                area,
                216.0,
                tr("Glisser les widgets pour les réordonner", "Drag widgets to reorder"),
            );
            for (i, widget) in bar.widgets.iter().enumerate() {
                let r = row(area, 230.0 + i as f32 * 33.0);
                let name = format!("≡   {}", picker::widget_name(lang, &widget.widget_id));
                let w = r[2] - 100.0;
                let handle = [ui.at(r, 0.0, w), r[1], w, r[3]];
                let held = ui.enabled && ui.input.press.is_some_and(|(x, y, b)| b == Button::Left && inside(handle, (x, y)));
                if held {
                    e.grab = Some(i);
                }
                let drop_here = ui.enabled
                    && ui
                        .input
                        .release
                        .is_some_and(|(x, y, b)| b == Button::Left && inside(handle, (x, y)));
                if drop_here {
                    if let Some(from) = e.grab.take() {
                        edit = Some((from, i));
                    }
                }
                button(ui, handle, &name, e.grab == Some(i) || (e.grab.is_some() && ui.hovered(handle)));
                let controls = [ui.at(r, r[2] - 94.0, 94.0), r[1], 94.0, r[3]];
                match actions(ui, controls, &["↑", "↓", "×"]) {
                    Some(0) if i != 0 => edit = Some((i, i - 1)),
                    Some(1) if i + 1 < bar.widgets.len() => edit = Some((i, i + 1)),
                    Some(2) => edit = Some((i, usize::MAX)),
                    _ => {}
                }
            }
            if remove == Some(2) {
                draft.bars.remove(e.selected);
                e.selected = e.selected.min(draft.bars.len().saturating_sub(1));
                edit = None;
            }
        }
        let current = draft.bars.get_mut(e.selected);
        let mut transfer_y = 239.0 + 33.0 * current.as_ref().map_or(0, |s| s.widgets.len()) as f32;
        if let Some(bar) = current {
            let extra_target = row(area, transfer_y);
            button(
                ui,
                extra_target,
                tr("Déposer sur la barre supplémentaire", "Drop on extra bar"),
                e.primary_grab.is_some(),
            );
            if let Some(from) = e.primary_grab.filter(|_| released(ui, extra_target)) {
                if bar.widgets.len() < bars::MAX_WIDGETS {
                    let item = &e.primary[from];
                    if !bar.widgets.iter().any(|w| w.instance_id == item.instance) {
                        let item = e.primary.remove(from);
                        bar.widgets.push(Widget {
                            instance_id: item.instance,
                            widget_id: item.widget,
                            span: item.span.as_str().into(),
                        });
                    }
                }
            }
            transfer_y += 34.0;
            let primary_target = row(area, transfer_y);
            button(
                ui,
                primary_target,
                tr("Déposer sur la barre principale", "Drop on primary bar"),
                e.grab.is_some(),
            );
            if let Some(from) = e.grab.filter(|_| released(ui, primary_target)) {
                if let Some(item) = bar.widgets.get(from).and_then(Widget::item) {
                    if !e.primary.iter().any(|w| w.instance == item.instance) {
                        bar.widgets.remove(from);
                        e.primary.push(item);
                    }
                }
            }
            transfer_y += 35.0;
            let source = [area[0], area[1] + transfer_y, area[2], 50.0];
            let candidates: Vec<_> = e
                .primary
                .iter()
                .enumerate()
                .filter(|(_, w)| bars::allowed(&w.widget) && w.widget != "apps")
                .collect();
            ui.scroll(701, source, (candidates.len().div_ceil(3) as f32 * 26.0).max(50.0), |ui, offset| {
                for (n, &(i, item)) in candidates.iter().enumerate() {
                    let r = [source[0], source[1] + (n / 3) as f32 * 26.0 - offset, source[2], 23.0];
                    let tile = cell(ui, r, n % 3, 3);
                    if r[1] + r[3] <= source[1] || r[1] >= source[1] + source[3] {
                        continue;
                    }
                    let title = format!("≡   {}", picker::widget_name(lang, &item.widget));
                    button(ui, tile, &title, e.primary_grab == Some(i));
                    if ui.enabled
                        && ui
                            .input
                            .press
                            .is_some_and(|(x, y, b)| b == Button::Left && inside(tile, (x, y)) && inside(source, (x, y)))
                    {
                        e.primary_grab = Some(i);
                    }
                }
            });
        }
        if ui.input.release.is_some() {
            e.grab = None;
            e.primary_grab = None;
        }
        let count = draft.bars.get(e.selected).map_or(0, |s| s.widgets.len());
        let errors = draft.validate().err().unwrap_or_default();
        let bottom = 364.0 + 33.0 * count as f32;
        label(ui, area, bottom + 5.0, &errors);
        match actions(ui, row(area, bottom + 20.0), &[tr("Appliquer", "Apply"), tr("Annuler", "Cancel")]) {
            Some(0) if errors.is_empty() => {
                let draft = e.draft.take().unwrap();
                e.query.clear();
                e.replace = false;
                self.focus = None;
                let primary = (e.primary != e.original_primary).then(|| bars::PrimaryChange {
                    key: e.primary_key.clone(),
                    before: e.original_primary.clone(),
                    after: e.primary.clone(),
                });
                p.cmds.push(Do::CompanionBars(draft, primary));
            }
            Some(1) => {
                e.draft = None;
                e.query.clear();
                e.replace = false;
                self.focus = None;
            }
            _ => match edit {
                Some((from, usize::MAX)) => {
                    if let Some(bar) = e.draft.as_mut().and_then(|d| d.bars.get_mut(e.selected)) {
                        bar.widgets.remove(from);
                    }
                }
                Some((from, to)) => e.change_order(from, to),
                None => {}
            },
        }
    }
}

fn released(ui: &Ui, rect: [f32; 4]) -> bool {
    ui.enabled && ui.input.release.is_some_and(|(x, y, b)| b == Button::Left && inside(rect, (x, y)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reordering_keeps_instance_ids_and_only_changes_the_draft() {
        let doc = Document::parse(include_str!("../../../../docs/independent-bars.example.json")).unwrap();
        let mut editor = Editor::default();
        editor.view.document = doc.clone();
        editor.start(doc, false);
        let before = editor.view.document.bars[0].widgets.clone();
        editor.change_order(0, 1);
        editor.change_order(99, 1);
        let after = &editor.draft.as_ref().unwrap().bars[0].widgets;
        assert_eq!(after, &[before[1].clone(), before[0].clone()]);
        assert_eq!(editor.view.document.bars[0].widgets, before);
    }
}
