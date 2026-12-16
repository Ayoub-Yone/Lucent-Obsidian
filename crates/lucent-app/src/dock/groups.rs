//! App groups share the dock's glass. The strip stays in its normal coordinate system;
//! the expanding area and its hit targets use final screen coordinates, even on a side bar.
use super::*;
use crate::group_pins::MemberTarget;
use widgets::{caret::Caret, ui::{Input, Ui}};

struct Rename {
    name: String,
    caret: Caret,
    input: Input,
    save: [f32; 4],
}

struct MemberPress {
    button: Button,
    app: Option<String>,
    start: (f32, f32),
    dragging: bool,
}

impl MemberPress {
    fn update(&mut self, p: (f32, f32)) {
        if self.button == Button::Left && self.app.is_some() {
            // Pulling towards the strip is perpendicular to an ordinary dock drag.
            self.dragging |= (p.0 - self.start.0).hypot(p.1 - self.start.1) > drag::START_PX;
        }
    }
}

#[derive(Default)]
pub(super) struct Groups {
    pub(super) cursor: (f32, f32),
    pub(super) drop_on: Option<String>,
    pub(super) select: Option<String>,
    pub(super) panel: Option<[f32; 4]>,
    capture: Option<[f32; 4]>,
    open: Option<String>,
    closing: bool,
    progress: f32,
    tiles: Vec<(String, [f32; 4])>,
    press: Option<MemberPress>,
    edit: Option<Rename>,
    row: usize,
    max_row: usize,
}

impl Groups {
    pub(super) fn busy(&self) -> bool {
        self.open.is_some() || self.select.is_some() || self.drop_on.is_some()
    }

    pub(super) fn contains(&self, p: (f32, f32)) -> bool {
        !self.closing && self.panel.is_some_and(|r| inside(r, p))
    }

    pub(super) fn pressed(&self) -> bool {
        self.press.is_some()
    }

    pub(super) fn dragged(&self) -> Option<&str> {
        self.press.as_ref().filter(|press| press.dragging)?.app.as_deref()
    }

    pub(super) fn renaming(&self) -> bool {
        self.edit.is_some()
    }

    pub(super) fn close(&mut self) -> bool {
        let had = self.select.take().is_some() || self.open.is_some();
        self.closing = self.open.is_some();
        self.press = None;
        self.edit = None;
        self.tiles.clear();
        had
    }

    pub(super) fn reset_panel(&mut self) {
        self.close();
        self.open = None;
        self.panel = None;
        self.capture = None;
        self.progress = 0.0;
        self.closing = false;
        self.row = 0;
        self.max_row = 0;
    }

    pub(super) fn refresh(&mut self, apps: &[AppEntry]) {
        if self.open.as_ref().is_some_and(|id| !apps.iter().any(|a| a.is_group() && &a.id == id)) {
            self.reset_panel();
        }
        for state in [&mut self.select, &mut self.drop_on] {
            if state.as_ref().is_some_and(|id| !apps.iter().any(|a| &a.id == id)) {
                *state = None;
            }
        }
    }

    pub(super) fn toggle(&mut self, id: String) {
        if self.open.as_ref() == Some(&id) && !self.closing {
            self.close();
        } else {
            self.reset_panel();
            self.open = Some(id);
        }
    }

    pub(super) fn scroll(&mut self, lines: f32) -> bool {
        if !self.contains(self.cursor) {
            return false;
        }
        if lines != 0.0 {
            self.row = self.row.saturating_add_signed(if lines > 0.0 { -1 } else { 1 }).min(self.max_row);
        }
        true
    }

    pub(super) fn rename(&mut self, app: &AppEntry) {
        self.reset_panel();
        self.open = Some(app.id.clone());
        let mut name = app.name.clone();
        let mut caret = Caret::default();
        caret.key(&mut name, &KeyIn::SelectAll);
        self.edit = Some(Rename { name, caret, input: Input::default(), save: [0.0; 4] });
    }

    pub(super) fn move_editor(&mut self, p: (f32, f32)) {
        if let Some(edit) = &mut self.edit {
            edit.input.cursor = p;
        }
    }

    pub(super) fn key(&mut self, k: KeyIn) -> Option<Command> {
        let edit = self.edit.as_mut()?;
        match k {
            KeyIn::Escape => self.reset_panel(),
            KeyIn::Enter => {
                let name = edit.name.trim().to_owned();
                if !name.is_empty() {
                    let id = self.open.clone()?;
                    self.reset_panel();
                    return Some(Command::Group(Edit::Rename(id, name)));
                }
            }
            _ => { edit.caret.key(&mut edit.name, &k); }
        }
        None
    }

    fn hit(&self, p: (f32, f32)) -> Option<&str> {
        self.tiles.iter().find(|(_, r)| inside(*r, p)).map(|(id, _)| id.as_str())
    }
}

impl Dock {
    pub fn can_cancel_app_gesture(&self) -> bool {
        self.groups.select.is_some() || self.drag.is_some() || self.groups.dragged().is_some()
            || self.pulled_group(self.groups.cursor).is_some()
    }

    pub fn group_capture(&self) -> Option<[f32; 4]> {
        self.groups.capture
    }

    /// Pulling toward the desktop opens a floating view. A drag along the strip
    /// still reorders the pin. Use the actual window axes even on folded bars.
    fn pulled_group(&self, p: (f32, f32)) -> Option<(&AppEntry, f32)> {
        let Press { key: Some(Key::App(id)), button: Button::Left, .. } = self.press.as_ref()? else { return None };
        if self.groups.select.is_some() || self.menu.is_some() {
            return None;
        }
        let axis = usize::from(!self.side());
        let r = self.screen_pill();
        let at = if self.side() { p.0 } else { p.1 };
        let away = if self.top() { at - r[axis] - r[axis + 2] } else { r[axis] - at };
        if away <= 0.0 { return None }
        Some((self.apps.iter().find(|a| a.id == *id && a.is_group())?, away))
    }

    /// Show which group is following the pointer until the native window takes over.
    pub(super) fn paint_group_pull(&self, p: &mut Painter) {
        let (x, y) = self.groups.cursor;
        let Some((group, away)) = self.pulled_group((x, y)) else { return };
        let k = (away / PULL_OUT).min(1.0);
        let size = self.size.icon * (1.0 + k * 0.18);
        let half = size * 0.5 + 6.0;
        p.quad(Quad::new(x - half, y - half, half * 2.0, half * 2.0, self.theme.menu)
            .radius(12.0).border(1.5, self.theme.accent).opacity(0.9));
        for (i, app) in group.children.iter().take(4).enumerate() {
            let dx = (i % 2) as f32 - 0.5;
            let dy = (i / 2) as f32 - 0.5;
            p.quad(self.app_icon(app, x + dx * size * 0.54, y + dy * size * 0.54, size * 0.46, 1.0));
        }
    }

    pub(super) fn tear_off_group(&mut self, p: (f32, f32)) -> Option<Command> {
        let (group, _) = self.pulled_group(p).filter(|(_, away)| *away > PULL_OUT)?;
        let id = group.id.clone();
        self.press = None;
        self.drag = None;
        self.finish_app_drag();
        self.groups.reset_panel();
        self.widgets.input.cancel_press();
        self.widgets.close();
        self.close_preview();
        Some(Command::FloatGroup(id, p))
    }

    /// Two shortcuts can point at the same executable with different profiles.
    pub(crate) fn member_command(app: &AppEntry) -> Option<Command> {
        match Self::launch_or_activate(app) {
            Some(Command::Launch(path)) if app.is_folder || path.to_ascii_lowercase().ends_with(".lnk") => Some(Command::LaunchDirect(path)),
            other => other,
        }
    }

    /// The central half of the icon in both axes is the only merge target.
    /// Use the same resting centres as insertion, independent of hover zoom and marker animation.
    pub fn group_destination(&self, p: (f32, f32), from: Option<usize>) -> Option<String> {
        let [x, y, w, h] = self.screen_pill();
        let (along, across) = if self.side() { (p.1, p.0 - x - w / 2.0) } else { (p.0, p.1 - y - h / 2.0) };
        let limit = self.size.icon * 0.25;
        if across.abs() > limit || self.on_shelf(p) || !in_capsule([x, y, w, h], self.radius(), p) {
            return None;
        }
        if let Some(source) = from.and_then(|i| self.apps.get(i)) {
            if source.is_group() || source.launch_path.is_none() {
                return None;
            }
        }
        if !self.side() && self.strip_window(0).is_some_and(|(left, width)| along < left || along > left + width) {
            return None;
        }
        self.layout.items.iter().find_map(|slot| {
            let Node::App(index) = slot.node else { return None };
            if Some(index) == from || (self.pin_center(slot)? - along).abs() > limit {
                return None;
            }
            let app = self.apps.get(index)?;
            (app.is_group() || app.launch_path.is_some()).then(|| app.id.clone())
        })
    }

    pub(super) fn group_member_at(&self, p: (f32, f32)) -> Option<&AppEntry> {
        let group = self.groups.open.as_ref()?;
        let id = self.groups.hit(p)?;
        self.apps.iter().find(|a| &a.id == group)?.children.iter().find(|a| a.id == id)
    }

    pub(super) fn dragged_member(&self) -> Option<(&AppEntry, &AppEntry)> {
        let id = self.groups.dragged()?;
        let group = self.groups.open.as_ref()?;
        let source = self.apps.iter().find(|a| &a.id == group)?;
        Some((source, source.children.iter().find(|a| a.id == id)?))
    }

    // Both the preview and the final drop use the same screen coordinates. In particular,
    // a drop on the source group itself returns the icon without extracting it.
    fn member_target(&self, p: (f32, f32)) -> Option<MemberTarget> {
        let group = self.groups.open.as_ref()?;
        if self.groups.contains(p) {
            let nearest = self.groups.tiles.iter().min_by(|(_, a), (_, b)| {
                let distance = |r: &[f32; 4]| (p.0 - r[0] - r[2] * 0.5).powi(2) + (p.1 - r[1] - r[3] * 0.5).powi(2);
                distance(a).total_cmp(&distance(b))
            })?;
            let source = self.apps.iter().find(|a| &a.id == group)?;
            return source.children.iter().position(|a| a.id == nearest.0).map(MemberTarget::Reorder);
        }
        let slot = self.pin_destination(p)?;
        match self.group_destination(p, None) {
            Some(id) if &id == group => None,
            Some(id) => Some(MemberTarget::Merge(id)),
            None => Some(MemberTarget::Slot(slot)),
        }
    }

    pub(super) fn move_member(&mut self, p: (f32, f32)) {
        let Some(press) = &mut self.groups.press else { return };
        press.update(p);
        if press.dragging {
            let (slot, anchor) = match self.member_target(p) {
                Some(MemberTarget::Slot(slot)) => (Some(slot), None),
                Some(MemberTarget::Merge(id)) => (None, Some(id)),
                _ => (None, None),
            };
            self.preview_drop(slot, anchor);
        }
    }

    fn drop_member(&mut self, p: (f32, f32), app: String) -> Option<Command> {
        let group = self.groups.open.clone()?;
        let target = self.member_target(p);
        self.finish_app_drag();
        let to = target?;
        if let MemberTarget::Reorder(index) = to {
            let source = self.apps.iter().find(|a| a.id == group)?;
            if source.children.get(index)?.id == app {
                return None;
            }
        } else {
            self.groups.close();
        }
        Some(Command::Group(Edit::MoveMember { group, app, to }))
    }

    pub(super) fn group_press(&mut self, button: Button, p: (f32, f32)) -> bool {
        if !self.groups.busy() {
            return false;
        }
        if self.groups.contains(p) {
            self.groups.press = Some(MemberPress { button, app: self.groups.hit(p).map(str::to_owned), start: p, dragging: false });
            if let Some(edit) = &mut self.groups.edit {
                edit.input.pointer_down(button, p);
            }
            return true;
        }
        if self.groups.renaming() {
            self.groups.reset_panel();
            self.swallow = true;
            return true;
        }
        let target = match self.key_at(self.unfold(p)) {
            Some(Key::App(id)) if button == Button::Left => Some(id),
            _ => None,
        };
        let keep = target.is_some() && (self.groups.open == target || self.groups.select.is_some());
        if !keep {
            self.groups.close();
        }
        false
    }

    pub(super) fn group_release(&mut self, button: Button, p: (f32, f32), m: &mut dyn Measure, s: f32) -> Option<Command> {
        let mut press = self.groups.press.take()?;
        if let Some(edit) = &mut self.groups.edit {
            edit.input.pointer_up(button, p);
            if button == Button::Left && inside(edit.save, p)
                && edit.input.press_at.is_some_and(|(x, y, b)| b == button && inside(edit.save, (x, y))) {
                return self.groups.key(KeyIn::Enter);
            }
            return None;
        }
        if press.button != button {
            self.groups.press = Some(press);
            return None;
        }
        // A release can arrive without a last mouse-move event. Never turn a drag back
        // to the original tile into a launch, even when it finishes where it started.
        press.update(p);
        if press.dragging {
            return self.drop_member(p, press.app?);
        }
        let app = self.group_member_at(p)?;
        if press.app.as_ref() != Some(&app.id) {
            return None;
        }
        match button {
            Button::Left => {
                let cmd = Self::member_command(app);
                self.groups.close();
                cmd
            }
            Button::Right => {
                let group = self.groups.open.clone()?;
                let at = if self.side() {
                    let r = self.rect_of(&Key::App(group.clone()), layout::slot_width(&self.size));
                    (r[0] + r[2] / 2.0, r[1])
                } else { p };
                let target = Target::Member { group, app: app.id.clone() };
                self.show_menu(target, menu::member_entries(self.lang), at, m, s);
                None
            }
            Button::Middle => None,
        }
    }

    pub(super) fn app_icon(&self, app: &AppEntry, cx: f32, cy: f32, size: f32, alpha: f32) -> Quad {
        let (x, y) = (cx - size * 0.5, cy - size * 0.5);
        let minimized = !app.windows.is_empty() && app.windows.iter().all(|w| w.is_minimized);
        match self.icons.peek(&app.icon_key) {
            Some(layer) => Quad::new(x, y, size, size, [0.0; 4]).icon(layer).opacity(alpha * if minimized && self.settings.dim_minimized { self.settings.minimized_opacity as f32 } else { 1.0 }),
            None => Quad::new(x, y, size, size, self.theme.track).radius(size * 0.22).opacity(alpha),
        }
    }

    pub(super) fn group_tooltip(&self, p: &mut Painter, m: &mut dyn Measure) -> Option<[f32; 4]> {
        let (name, r, bounds) = if let Some(id) = self.groups.drop_on.as_ref().or(self.groups.select.as_ref()) {
            let app = self.apps.iter().find(|a| &a.id == id)?;
            let key = if self.groups.select.is_some() { "groups.selectSecond" } else if app.is_group() { "groups.add" } else { "groups.create" };
            (i18n::ui(self.lang, key), self.icon_rect(id)?, self.screen_pill())
        } else if self.groups.dragged().is_some() {
            return None;
        } else {
            let app = self.group_member_at(self.groups.cursor)?;
            let r = self.groups.tiles.iter().find(|(id, _)| id == &app.id)?.1;
            (app.name.as_str(), r, self.groups.panel?)
        };
        let above = if self.side() { r[1] > 45.0 } else { !self.top() };
        let edge = if self.side() { r } else { bounds };
        let y = if above { edge[1] - 8.0 } else { edge[1] + edge[3] + 8.0 };
        self.paint_tooltip(p, m, name, (r[0] + r[2] * 0.5, y), above, 1.0)
    }

    pub(super) fn paint_group(&mut self, p: &mut Painter, m: &mut dyn Measure, dt: f32) -> bool {
        let Some(id) = self.groups.open.as_ref() else { return false };
        let Some((app, pin)) = self.apps.iter().find(|a| &a.id == id && a.is_group()).zip(self.icon_rect(id)) else {
            self.groups.reset_panel();
            return false;
        };
        let side = self.side();
        let top = self.top();
        let rtl = self.rtl();
        let pill = self.screen_pill();
        let cell = layout::slot_width(&self.size);
        let step = cell + layout::SLOT_GAP;
        let space = if side { self.screen.1 } else { self.screen.0 };
        let axis = usize::from(!side);
        let across = if side { self.screen.0 } else { self.screen.1 };
        let seam = if top { pill[axis] + pill[axis + 2] } else { pill[axis] };
        let room = if top { across - seam } else { seam };
        let count = app.children.len();
        let columns = ((space - 28.0) / step).floor().clamp(1.0, 4.0) as usize;
        let columns = columns.min(count).max(1);
        let total = count.div_ceil(columns);
        let rows = total.min(((room - 50.0) / step).floor().max(1.0) as usize);
        self.groups.max_row = total.saturating_sub(rows);
        self.groups.row = self.groups.row.min(self.groups.max_row);
        let editing = self.groups.renaming();
        let (width, height) = if editing {
            (282.0_f32.min(self.screen.0 - 20.0), 62.0)
        } else {
            let span = columns as f32 * step + 18.0;
            let depth = rows as f32 * step + 14.0;
            if side { (depth, span) } else { (span, depth) }
        };
        // Keep hit-testing the original grid while the other icons make room. The
        // preview must never move its own target or mutate the saved member list.
        let picked = self.groups.dragged().and_then(|id| app.children.iter().position(|a| a.id == id));
        let preview = picked.and_then(|from| {
            let MemberTarget::Reorder(to) = self.member_target(self.groups.cursor)? else { return None };
            if from == to {
                return None;
            }
            let mut list: Vec<_> = app.children.iter().collect();
            let child = list.remove(from);
            list.insert(to, child);
            Some(list)
        });
        let target = if self.groups.closing { 0.0 } else { 1.0 };
        let delta = if crate::motion::reduced() || editing { 1.0 } else { dt / 0.21 };
        let t = &mut self.groups.progress;
        *t += (target - *t).clamp(-delta, delta);
        let moving = *t != target;
        if *t <= 0.0 && self.groups.closing {
            self.groups.reset_panel();
            return false;
        }
        let k = smoothstep01(*t);
        let alpha = smoothstep01((k - 0.28) / 0.72);
        let center = |axis: usize| pin[axis] + pin[axis + 2] * 0.5;
        let along = usize::from(side);
        let mut r = [0.0, 0.0, width, height];
        let length = r[along + 2];
        let extent = self.size.icon + (length - self.size.icon) * k;
        let depth = (r[axis + 2] * k).max(0.1);
        let start = (center(along) - length * 0.5).clamp(6.0, (space - length - 6.0).max(6.0));
        // Request the whole backdrop once instead of reallocating the capture at every animation step.
        let mut capture = r;
        capture[along] = start;
        capture[axis] = if top { seam - 1.0 } else { seam - capture[axis + 2] + 1.0 };
        self.groups.capture = Some(capture);
        r[along] = center(along) + (start + length * 0.5 - center(along)) * k - extent * 0.5;
        r[along + 2] = extent;
        r[axis] = if top { seam - 1.0 } else { seam - depth + 1.0 };
        r[axis + 2] = depth;
        self.groups.panel = Some(r);
        self.groups.tiles.clear();
        if let Some(edit) = &mut self.groups.edit {
            let [x, y, w, h] = r;
            edit.save = [x + w - 47.0, y + (h - 34.0) / 2.0, 34.0, 34.0];
            let [sx, sy, sw, sh] = edit.save;
            let over = inside(edit.save, self.groups.cursor);
            p.quad(Quad::new(sx, sy, sw, sh, with_alpha(self.theme.accent, if over { 0.45 } else { 0.24 })).radius(10.0));
            p.label(m, "✓", 18.0, 600, sx, sw, sy + sh * 0.5, Align::Center, self.theme.text);
            let cx = widgets::Cx {
                settings: &self.settings, theme: &self.theme, size: &self.size, lang: self.lang,
                rtl, now: chrono::Local::now(), card_radius: 10.0, icons: &self.icons,
                pictures: &self.pictures, data: &self.widgets.data, instance: "group-name",
            };
            Ui::new(p, m, &mut edit.input, &mut Vec::new(), &cx, 1.0)
                .text_field([x + 13.0, sy, w - 67.0, sh], &edit.name, i18n::ui(self.lang, "groups.name"), Some(&mut edit.caret), 14.0);
            edit.input.end_frame();
            return moving;
        }
        let offset = self.groups.row * columns;
        let clip = p.push_clip(r);
        for (i, original) in app.children.iter().skip(offset).take(rows * columns).enumerate() {
            let child = preview.as_ref().map_or(original, |list| list[offset + i]);
            if self.icons.get(&child.icon_key).is_none() {
                self.widgets.want_icons.push(child.icon_key.clone());
            }
            let row = i / columns;
            let in_row = columns.min(count - offset - row * columns);
            let col = if rtl { in_row - 1 - i % columns } else { i % columns };
            let mid = |n: usize, total: usize| (n as f32 + 0.5 - total as f32 * 0.5) * step * k;
            let mut c = [r[0] + r[2] * 0.5, r[1] + r[3] * 0.5];
            c[along] += mid(col, in_row);
            c[axis] += mid(row, rows);
            let tile = [c[0] - cell * 0.5, c[1] - cell * 0.5, cell, cell];
            let hot = picked.is_none() && inside(tile, self.groups.cursor) && self.menu.is_none() && !self.groups.closing;
            let down = hot && self.groups.press.as_ref().is_some_and(|press|
                press.button == Button::Left && press.app.as_ref() == Some(&child.id));
            let press = if down { 0.92 } else { 1.0 };
            if k > 0.85 && !self.groups.closing {
                self.groups.tiles.push((original.id.clone(), tile));
            }
            if self.groups.dragged() == Some(child.id.as_str()) {
                if self.groups.contains(self.groups.cursor) {
                    p.quad(Quad::new(tile[0], tile[1], cell, cell, with_alpha(self.theme.accent, 0.16))
                        .radius(12.0).border(1.5, self.theme.accent).opacity(alpha));
                } else {
                    p.quad(self.app_icon(child, c[0], c[1], self.size.icon, 0.23 * alpha));
                }
                continue;
            } else if hot {
                p.quad(Quad::new(tile[0], tile[1], cell, cell, self.theme.card_hover).radius(12.0).scaled(press).opacity(alpha));
            }
            p.quad(self.app_icon(child, c[0], c[1], self.size.icon * (0.5 + 0.5 * k) * press, alpha));
            if !child.windows.is_empty() {
                let (w, color) = if child.is_active { (14.0, self.theme.accent) } else { (4.0, self.theme.muted) };
                p.quad(Quad::new(c[0] - w * 0.5, c[1] + cell * 0.5 - 4.0, w, 3.0, color).radius(1.5).opacity(alpha));
            }
        }
        if self.groups.max_row > 0 {
            let span = r[axis + 2] - 28.0;
            let len = (span * rows as f32 / total as f32).max(8.0);
            let start = r[axis] + 14.0 + (span - len) * self.groups.row as f32 / self.groups.max_row as f32;
            let end = r[along] + r[along + 2] - 7.0;
            let [x, y, w, h] = if side { [start, end, len, 2.5] } else { [end, start, 2.5, len] };
            p.quad(Quad::new(x, y, w, h, self.theme.muted).radius(1.25).opacity(alpha));
        }
        p.pop_clip(clip);
        if let Some(from) = picked.filter(|_| self.groups.drop_on.is_none()) {
            // Draw the lifted icon outside the panel's clip. Leave the insertion line visible.
            let size = self.size.icon;
            let (x, y) = self.groups.cursor;
            let lift = if self.pin_slot.is_some() { size * 0.64 } else { 0.0 };
            let lift = if top { lift } else { -lift };
            let (x, y) = if side { (x + lift, y) } else { (x, y + lift) };
            let icon = &app.children[from];
            self.icons.get(&icon.icon_key);
            p.quad(self.app_icon(icon, x, y, size * 1.06, 0.94));
        }
        moving
    }
}
