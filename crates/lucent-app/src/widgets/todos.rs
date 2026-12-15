//! Liquid Glass Todos widget (`todos`): spatially stable bottom-anchored popover following Apple HIG
//! Liquid Glass & Things 3 / Apple Reminders ergonomics:
//! - Rock-steady popover frame so controls and clicked tasks never run away from the cursor.
//! - Bottom-anchored Categories button (`[● Задачи ▴]`) that glides the Categories sheet UPWARD, with
//!   inline category renaming that keeps the Categories sheet open.
//! - Direct 1-click tri-state Liquid Glass priority indicator (color + 3 ascending bars inside the button).
//! - Real interactive Month Calendar + Time Picker (`HH : MM` steppers + mouse wheel + quick shortcuts).
//! - Smooth 240 Hz spring accordions, two-pass lifted drag-and-drop with live spring row displacement,
//!   persistent draft, floating 5-second Undo capsule, reminders, and live Pomodoro/Focus sync.
//!
//! Built on the shared Liquid Glass UI toolkit (`widgets/glass.rs`).

use std::time::{Duration, Instant};

use chrono::{Datelike, Local, NaiveDate, TimeZone, Timelike};
use lucent_core::i18n::{Lang, bi};
use lucent_core::storage::db::{DEFAULT_TODO_LIST, Todo};
use lucent_render::{Quad, Rgba};
use serde_json::Value;

use super::caret::Caret;
use super::data::{flag, list, num, text};
use super::focus;
use super::format;
use super::glass::{
    GlassBank, GlassTrack, SpringBank, glass_capsule_bar, glass_drop_slot, glass_light, glass_reveal, glass_row,
    glass_sheet, glass_undo_bar, glass_well,
};
use super::ui::{AMBER, KeyIn, RED, Ui, glyph, inside};
use super::{Act, Cx, DockWidget, Span};
use crate::dock::Button;
use crate::ui::paint::Align;
use crate::ui::theme::{ink_on, with_alpha};

const UNDO_SECS: f32 = 5.0;
const DRAFT_DEBOUNCE: Duration = Duration::from_millis(450);
const REMINDER_POLL: Duration = Duration::from_secs(15);
const DOUBLE_CLICK_MS: u128 = 360;
const LIST_PALETTE: [&str; 5] = ["#0A84FF", "#BF5AF2", "#30D158", "#FFB340", "#FF453A"];

/// Fixed calm popover content height so expanding tasks or opening bottom sheets never shifts the window
/// out from under the pointer on a bottom-anchored dock.
const FLYOUT_W: f32 = 356.0;
const FLYOUT_H: f32 = 398.0;

// Stable spring keys for SpringBank.
const K_CAT_SHEET: u64 = 0x5001;
const K_DUE_SHEET: u64 = 0x5002;
const K_UNDO_REVEAL: u64 = 0x5005;
const K_DRAG_LIFT: u64 = 0x5006;
const K_EXP_BASE: u64 = 0xA000_0000;
const K_FOCUS_BASE: u64 = 0xB000_0000;
const K_ROW_Y_BASE: u64 = 0xC000_0000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum FocusField {
    Draft,
    EditTask,
    RenameList,
    NewList,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum DueTarget {
    Draft,
    Task(i64),
}

#[derive(Clone, Debug)]
struct DuePickerState {
    target: DueTarget,
    view_year: i32,
    view_month: u32,
    selected_date: NaiveDate,
    hour: u32,
    minute: u32,
}

impl DuePickerState {
    fn open(target: DueTarget, current: Option<i64>, now: chrono::DateTime<Local>) -> Self {
        let dt = current
            .and_then(|ts| Local.timestamp_opt(ts, 0).single())
            .unwrap_or_else(|| {
                // Default to next round hour (or 18:00 today if before 17:00).
                let next_h = (now.hour() + 1).min(23);
                let d = now.date_naive();
                let target_h = if now.hour() < 17 { 18 } else { next_h };
                d.and_hms_opt(target_h, 0, 0)
                    .and_then(|ndt| Local.from_local_datetime(&ndt).earliest())
                    .unwrap_or(now)
            });
        let date = dt.date_naive();
        Self {
            target,
            view_year: date.year(),
            view_month: date.month(),
            selected_date: date,
            hour: dt.hour(),
            minute: (dt.minute() / 5) * 5,
        }
    }

    fn timestamp(&self) -> Option<i64> {
        let ndt = self.selected_date.and_hms_opt(self.hour % 24, self.minute % 60, 0)?;
        Local.from_local_datetime(&ndt).earliest().map(|dt| dt.timestamp())
    }

    fn step_month(&mut self, delta: i32) {
        let total = self.view_year * 12 + (self.view_month as i32 - 1) + delta;
        self.view_year = total.div_euclid(12);
        self.view_month = (total.rem_euclid(12) + 1) as u32;
    }
}

#[derive(Clone, Debug)]
struct UndoEntry {
    list_id: String,
    label: String,
    items: Vec<Todo>,
    saved_focus: Option<focus::SavedTaskFocus>,
    created: Instant,
}

#[derive(Clone, Debug)]
struct DragState {
    id: i64,
    start_cursor_y: f32,
    grab_offset_y: f32,
    active: bool,
    target_idx: usize,
}

#[derive(Clone, Debug)]
struct ListMeta {
    id: String,
    name: String,
    color: String,
    open: usize,
}

struct RowPlan {
    collapsed_lines: Vec<String>,
    expanded_lines: Vec<String>,
    text_w: f32,
    exp_p: f32,
    focus_p: f32,
    height: f32,
}

pub(super) struct Todos {
    asked: bool,
    active_list: String,
    draft_loaded_for: Option<String>,
    draft: String,
    draft_dirty: Option<Instant>,
    draft_priority: i64,
    draft_pinned: bool,
    draft_due: Option<i64>,
    filter_important: bool,

    // Bottom-anchored upward Categories sheet state
    list_menu_open: bool,
    renaming_list_id: Option<String>,
    rename_buf: String,
    adding_list: bool,
    new_list_buf: String,
    new_list_color_idx: usize,

    // Bottom-anchored upward Calendar + Time picker sheet state
    due_picker: Option<DuePickerState>,
    last_due_picker: Option<DuePickerState>,

    // Task interaction state
    expanded_id: Option<i64>,
    editing_id: Option<i64>,
    edit_buf: String,
    focus_picker_for: Option<i64>,

    focus_field: FocusField,
    caret: Caret,

    last_click: Option<(i64, Instant)>,
    drag: Option<DragState>,
    undo: Option<UndoEntry>,
    last_undo_label: String,
    last_reminder_check: Option<Instant>,

    // Shared Liquid Glass primitives (reused from widgets/glass.rs).
    filter_track: GlassTrack,
    glass: GlassBank,
    springs: SpringBank,
}

impl Default for Todos {
    fn default() -> Self {
        Self {
            asked: false,
            active_list: DEFAULT_TODO_LIST.to_string(),
            draft_loaded_for: None,
            draft: String::new(),
            draft_dirty: None,
            draft_priority: 0,
            draft_pinned: false,
            draft_due: None,
            filter_important: false,
            list_menu_open: false,
            renaming_list_id: None,
            rename_buf: String::new(),
            adding_list: false,
            new_list_buf: String::new(),
            new_list_color_idx: 1,
            due_picker: None,
            last_due_picker: None,
            expanded_id: None,
            editing_id: None,
            edit_buf: String::new(),
            focus_picker_for: None,
            focus_field: FocusField::Draft,
            caret: Caret::default(),
            last_click: None,
            drag: None,
            undo: None,
            last_undo_label: String::new(),
            last_reminder_check: None,
            filter_track: GlassTrack::default(),
            glass: GlassBank::default(),
            springs: SpringBank::default(),
        }
    }
}

fn parse_todo(v: &Value) -> Todo {
    Todo {
        id: num(v, "id").unwrap_or(0.0) as i64,
        list_id: text(v, "listId").to_string(),
        text: text(v, "text").to_string(),
        done: flag(v, "done"),
        position: num(v, "position").unwrap_or(0.0) as i64,
        created_at: num(v, "createdAt").unwrap_or(0.0) as i64,
        priority: num(v, "priority").unwrap_or(0.0) as i64,
        pinned: flag(v, "pinned"),
        due_at: v.get("dueAt").and_then(Value::as_i64),
        reminded: flag(v, "reminded"),
    }
}

fn parse_lists(cx: &Cx) -> Vec<ListMeta> {
    let raw = list(cx.data.get("todos:lists"), "lists");
    let mut out: Vec<ListMeta> = raw
        .iter()
        .map(|v| ListMeta {
            id: text(v, "id").to_string(),
            name: text(v, "name").to_string(),
            color: text(v, "color").to_string(),
            open: num(v, "open").unwrap_or(0.0) as usize,
        })
        .collect();
    if out.is_empty() {
        out.push(ListMeta { id: DEFAULT_TODO_LIST.to_string(), name: String::new(), color: "#0A84FF".into(), open: 0 });
    }
    out
}

fn display_list_name<'a>(lang: Lang, l: &'a ListMeta) -> &'a str {
    if l.name.is_empty() {
        lucent_core::i18n::ui(lang, "widget.todos.name")
    } else {
        &l.name
    }
}

fn prio_color(priority: i64, muted: Rgba) -> Rgba {
    match priority {
        2 => RED,
        1 => AMBER,
        _ => muted,
    }
}

fn list_dot_color(hex: &str, fallback: Rgba) -> Rgba {
    crate::ui::theme::hex(hex).unwrap_or(fallback)
}

/// Format a task's due timestamp compactly for badges ("Today 18:00", "Tomorrow 10:00", "25 min", or overdue).
fn format_due(cx: &Cx, due_ts: i64) -> (String, bool) {
    let now_ts = cx.now.timestamp();
    let overdue = due_ts <= now_ts;
    let Some(dt) = Local.timestamp_opt(due_ts, 0).single() else {
        return (String::new(), overdue);
    };
    let time = format::time(cx.lang, &cx.settings.time_format, &dt);
    let today = cx.now.date_naive();
    let date = dt.date_naive();
    let diff_min = (due_ts - now_ts) as f64 / 60.0;
    let text = if overdue {
        let overdue_lbl = bi(cx.lang, "En retard", "Overdue");
        if date == today {
            format!("{overdue_lbl} · {time}")
        } else {
            format!("{overdue_lbl} · {}", format::month_day(cx.lang, date))
        }
    } else if diff_min > 0.0 && diff_min <= 90.0 {
        format::countdown(cx.lang, diff_min, false)
    } else if date == today {
        format!("{} {time}", cx.t("fmt.today"))
    } else if today.succ_opt() == Some(date) {
        format!("{} {time}", cx.t("fmt.tomorrow"))
    } else {
        format!("{} {time}", format::month_day(cx.lang, date))
    };
    (text, overdue)
}

/// Locale-aware first day of week as days from Monday (`0 = Mon .. 6 = Sun`, matching `format::weekday_short`).
fn calendar_first_weekday(lang: Lang) -> u32 {
    match lang {
        Lang::En | Lang::Pt | Lang::Ja | Lang::Ko | Lang::Zh => 6, // Sunday
        Lang::Ar | Lang::Fa => 5,                                  // Saturday
        _ => 0,                                                    // Monday (Ru, Fr, De, Es, It, Uk, Pl, Nl, Tr)
    }
}

/// Build the 42-day (6×7) calendar grid for `(year, month)` starting on `first_weekday` (`0 = Mon .. 6 = Sun`).
fn month_grid(year: i32, month: u32, first_weekday: u32) -> [NaiveDate; 42] {
    let first = NaiveDate::from_ymd_opt(year, month, 1).unwrap_or_else(|| NaiveDate::from_ymd_opt(2026, 1, 1).unwrap());
    let dow = first.weekday().num_days_from_monday();
    let back = (dow + 7 - (first_weekday % 7)) % 7;
    let start = first - chrono::Duration::days(back as i64);
    std::array::from_fn(|i| start + chrono::Duration::days(i as i64))
}

/// Capitalize the first Unicode character of a short standalone chip label (e.g. `"сегодня"` -> `"Сегодня"`).
fn title_case_first(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) => c.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// Word-wrap `text` to width `w`, breaking overlong words safely and clamping to `max_lines` with `…`.
fn wrap_lines(ui: &mut Ui, text: &str, size: f32, weight: u16, w: f32, max_lines: Option<usize>) -> Vec<String> {
    let w = w.max(24.0);
    let mut lines: Vec<String> = Vec::new();
    let mut overflowed = false;

    for raw_word in text.split_whitespace() {
        let mut word = raw_word.to_string();
        loop {
            if let Some(last) = lines.last_mut() {
                let cand = format!("{last} {word}");
                if ui.measure(&cand, size, weight) <= w {
                    *last = cand;
                    break;
                }
            }
            if max_lines.is_some_and(|m| lines.len() >= m) {
                overflowed = true;
                break;
            }
            if ui.measure(&word, size, weight) <= w {
                lines.push(word);
                break;
            }
            let mut split = 0usize;
            for (bi, ch) in word.char_indices() {
                let end = bi + ch.len_utf8();
                if ui.measure(&word[..end], size, weight) > w && split > 0 {
                    break;
                }
                split = end;
            }
            let (head, tail) = word.split_at(split.max(1));
            lines.push(head.to_string());
            if tail.is_empty() {
                break;
            }
            word = tail.to_string();
        }
        if overflowed {
            break;
        }
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    if overflowed {
        if let Some(last) = lines.last_mut() {
            while !last.is_empty() && ui.measure(&format!("{last}…"), size, weight) > w {
                last.pop();
            }
            last.push('…');
        }
    }
    lines
}

impl Todos {
    fn ensure_loaded(&mut self, ui: &mut Ui) {
        if !self.asked {
            self.asked = true;
            ui.act(Act::LoadTodoLists(ui.cx.instance.to_string()));
        }
    }

    fn sync_selected(&mut self, cx: &Cx) {
        if let Some(sel) = cx.data.get(&format!("todos:selected:{}", cx.instance)).as_str() {
            if !sel.is_empty() && sel != self.active_list {
                self.active_list = sel.to_string();
                self.expanded_id = None;
                self.editing_id = None;
                self.focus_picker_for = None;
                self.springs.clear();
            }
        }
        let topic = format!("todos:{}", self.active_list);
        if self.draft_loaded_for.as_deref() != Some(&self.active_list) {
            let d = cx.data.get(&topic);
            if !d.is_null() {
                self.draft = text(d, "draft").to_string();
                self.draft_loaded_for = Some(self.active_list.clone());
            }
        }
    }

    fn flush_draft(&mut self, ui: &mut Ui) {
        if self.draft_dirty.is_some_and(|at| at.elapsed() >= DRAFT_DEBOUNCE) {
            self.draft_dirty = None;
            ui.act(Act::TodoSaveDraft(self.active_list.clone(), self.draft.clone()));
        }
    }

    fn check_reminders(&mut self, ui: &mut Ui, items: &[Todo]) {
        let now_ts = ui.cx.now.timestamp();
        let any_due = items.iter().any(|t| !t.done && t.due_at.is_some_and(|d| d <= now_ts) && !t.reminded);
        if any_due && self.last_reminder_check.is_none_or(|t| t.elapsed() >= REMINDER_POLL) {
            self.last_reminder_check = Some(Instant::now());
            ui.act(Act::TodoCheckReminders);
        }
    }

    fn expire_undo(&mut self) -> Option<f32> {
        let u = self.undo.as_ref()?;
        let elapsed = u.created.elapsed().as_secs_f32();
        if elapsed >= UNDO_SECS {
            self.undo = None;
            None
        } else {
            Some(1.0 - elapsed / UNDO_SECS)
        }
    }

    fn open_due_picker(&mut self, target: DueTarget, current: Option<i64>, now: chrono::DateTime<Local>) {
        self.list_menu_open = false;
        self.renaming_list_id = None;
        self.adding_list = false;
        let state = DuePickerState::open(target, current, now);
        self.last_due_picker = Some(state.clone());
        self.due_picker = Some(state);
    }

    fn apply_due_timestamp(&mut self, ui: &mut Ui, target: DueTarget, due: Option<i64>, all_items: &[Todo]) {
        match target {
            DueTarget::Draft => {
                self.draft_due = due;
            }
            DueTarget::Task(id) => {
                if let Some(item) = all_items.iter().find(|t| t.id == id) {
                    ui.act(Act::TodoUpdate(
                        self.active_list.clone(),
                        item.id,
                        item.text.clone(),
                        item.priority,
                        item.pinned,
                        due,
                    ));
                }
            }
        }
        self.due_picker = None;
    }

    fn submit_draft(&mut self, ui: &mut Ui) {
        let trimmed = self.draft.trim();
        if trimmed.is_empty() {
            return;
        }
        // Switch back to "All" if the newly added task wouldn't match "Important", so it's immediately visible.
        if self.filter_important && !self.draft_pinned && self.draft_priority == 0 {
            self.filter_important = false;
        }
        ui.act(Act::TodoAdd(
            self.active_list.clone(),
            trimmed.to_string(),
            self.draft_priority,
            self.draft_pinned,
            self.draft_due,
        ));
        self.draft.clear();
        self.draft_dirty = None;
        self.draft_priority = 0;
        self.draft_pinned = false;
        self.draft_due = None;
        if self.due_picker.as_ref().is_some_and(|p| p.target == DueTarget::Draft) {
            self.due_picker = None;
        }
    }

    fn commit_edit(&mut self, ui: &mut Ui, item: &Todo) {
        let trimmed = self.edit_buf.trim();
        if !trimmed.is_empty() {
            ui.act(Act::TodoUpdate(
                self.active_list.clone(),
                item.id,
                trimmed.to_string(),
                item.priority,
                item.pinned,
                item.due_at,
            ));
            focus::update_task_title(item.id, trimmed);
        }
        self.editing_id = None;
        self.focus_field = FocusField::Draft;
    }

    fn commit_list_rename(&mut self, ui: &mut Ui) {
        let name = self.rename_buf.trim().to_string();
        if !name.is_empty() {
            if let Some(id) = self.renaming_list_id.clone() {
                ui.act(Act::TodoListRename(id, name));
            }
        }
        // Keep the Categories sheet OPEN after finishing an inline rename!
        self.renaming_list_id = None;
        self.focus_field = FocusField::Draft;
    }

    fn commit_new_list(&mut self, ui: &mut Ui) {
        let name = self.new_list_buf.trim().to_string();
        if !name.is_empty() {
            let color = LIST_PALETTE[self.new_list_color_idx % LIST_PALETTE.len()].to_string();
            ui.act(Act::TodoListCreate(ui.cx.instance.to_string(), name, color));
            self.new_list_buf.clear();
            self.adding_list = false;
        }
        self.focus_field = FocusField::Draft;
    }

    fn delete_one(&mut self, ui: &mut Ui, item: &Todo) {
        // Save any active/paused focus timer on this task so clicking Undo restores both the task and its timer!
        let saved_focus = focus::take_task(item.id, ui.cx);
        if self.expanded_id == Some(item.id) {
            self.expanded_id = None;
        }
        if self.editing_id == Some(item.id) {
            self.editing_id = None;
            self.focus_field = FocusField::Draft;
        }
        if self.focus_picker_for == Some(item.id) {
            self.focus_picker_for = None;
        }
        if self.due_picker.as_ref().is_some_and(|p| p.target == DueTarget::Task(item.id)) {
            self.due_picker = None;
        }
        let label = bi(ui.cx.lang, "Tâche supprimée", "Task deleted").to_string();
        self.last_undo_label = label.clone();
        self.undo = Some(UndoEntry {
            list_id: self.active_list.clone(),
            label,
            items: vec![item.clone()],
            saved_focus,
            created: Instant::now(),
        });
        ui.act(Act::TodoDelete(self.active_list.clone(), item.id));
    }

    fn clear_done(&mut self, ui: &mut Ui, items: &[Todo]) {
        let done_items: Vec<Todo> = items.iter().filter(|t| t.done).cloned().collect();
        if done_items.is_empty() {
            return;
        }
        let n = done_items.len();
        let label = bi(ui.cx.lang, "{n} terminées effacées", "Cleared {n} completed").replace("{n}", &n.to_string());
        self.last_undo_label = label.clone();
        self.undo = Some(UndoEntry {
            list_id: self.active_list.clone(),
            label,
            items: done_items,
            saved_focus: None,
            created: Instant::now(),
        });
        ui.act(Act::TodoClearDone(self.active_list.clone()));
    }

    fn handle_keys(&mut self, ui: &mut Ui, items: &[Todo]) {
        for k in ui.keys() {
            match self.focus_field {
                FocusField::Draft => match k {
                    KeyIn::Text(t) if self.draft.chars().count() + t.chars().count() > 500 => {}
                    KeyIn::Enter if self.due_picker.is_some() => {
                        if let Some(p) = self.due_picker.clone() {
                            self.apply_due_timestamp(ui, p.target, p.timestamp(), items);
                        }
                    }
                    KeyIn::Enter if !self.draft.trim().is_empty() => self.submit_draft(ui),
                    KeyIn::Escape => {
                        if self.due_picker.is_some() {
                            self.due_picker = None;
                        } else if self.list_menu_open {
                            self.list_menu_open = false;
                            self.renaming_list_id = None;
                            self.adding_list = false;
                        } else {
                            ui.close_flyout = true;
                        }
                    }
                    k if self.due_picker.is_none() && !self.list_menu_open => {
                        let before = self.draft.clone();
                        self.caret.key(&mut self.draft, &k);
                        if self.draft != before {
                            self.draft_dirty = Some(Instant::now());
                        }
                    }
                    _ => {}
                },
                FocusField::EditTask => match k {
                    KeyIn::Text(t) if self.edit_buf.chars().count() + t.chars().count() > 500 => {}
                    KeyIn::Enter => {
                        if let Some(item) = self.editing_id.and_then(|id| items.iter().find(|t| t.id == id)) {
                            self.commit_edit(ui, item);
                        } else {
                            self.editing_id = None;
                            self.focus_field = FocusField::Draft;
                        }
                    }
                    KeyIn::Escape => {
                        self.editing_id = None;
                        self.focus_field = FocusField::Draft;
                    }
                    k => {
                        self.caret.key(&mut self.edit_buf, &k);
                    }
                },
                FocusField::RenameList => match k {
                    KeyIn::Text(t) if self.rename_buf.chars().count() + t.chars().count() > 36 => {}
                    KeyIn::Enter => self.commit_list_rename(ui),
                    KeyIn::Escape => {
                        // Cancel only the inline rename; keep the Categories sheet open.
                        self.renaming_list_id = None;
                        self.focus_field = FocusField::Draft;
                    }
                    k => {
                        self.caret.key(&mut self.rename_buf, &k);
                    }
                },
                FocusField::NewList => match k {
                    KeyIn::Text(t) if self.new_list_buf.chars().count() + t.chars().count() > 36 => {}
                    KeyIn::Enter => self.commit_new_list(ui),
                    KeyIn::Escape => {
                        self.new_list_buf.clear();
                        self.adding_list = false;
                        self.focus_field = FocusField::Draft;
                    }
                    k => {
                        self.caret.key(&mut self.new_list_buf, &k);
                    }
                },
            }
        }
    }

    /// Paint a single task row (Pass 1 for resting/sliding rows, Pass 2 for lifted dragged row on top).
    #[allow(clippy::too_many_arguments)]
    fn paint_row(
        &mut self,
        ui: &mut Ui,
        item: &Todo,
        plan: &RowPlan,
        row: [f32; 4],
        content_y: f32,
        text_col_w: f32,
        line_h: f32,
        slot_index: usize,
        lift: f32,
        is_dragged: bool,
        snap: &focus::FocusSnapshot,
        cursor_content_y: f32,
    ) {
        let cx = ui.cx;
        let lang = cx.lang;
        let (text_c, muted, faint, accent) = (cx.theme.text, cx.theme.muted, cx.theme.faint, cx.theme.accent);
        let expanded = self.expanded_id == Some(item.id);
        let editing = self.editing_id == Some(item.id);
        let is_focus = snap.task_id == Some(item.id) && (snap.running || snap.left < snap.total);
        let hot = ui.hovered(row) || expanded || plan.exp_p > 0.05;

        glass_row(ui, row, 11.0, hot, lift);

        // Generous full-height drag handle (`⋮⋮`) on open tasks.
        let handle_r = [ui.at(row, 1.0, 15.0), row[1], 15.0, row[3].min(44.0)];
        if !item.done && !editing {
            let h_alpha = if is_dragged { 0.90 } else if hot { 0.56 } else { 0.16 };
            let hc = with_alpha(if is_dragged { accent } else { muted }, h_alpha);
            let hx = handle_r[0] + 4.0;
            let hy = row[1] + 10.0;
            for dy in [0.0, 4.5, 9.0] {
                ui.quad(Quad::new(hx, hy + dy, 2.0, 2.0, hc).radius(1.0));
                ui.quad(Quad::new(hx + 4.0, hy + dy, 2.0, 2.0, hc).radius(1.0));
            }
            if ui.enabled
                && self.drag.is_none()
                && ui.input.press.is_some_and(|(px, py, b)| b == Button::Left && inside(handle_r, (px, py)))
            {
                self.expanded_id = None;
                self.focus_picker_for = None;
                self.drag = Some(DragState {
                    id: item.id,
                    start_cursor_y: ui.input.cursor.1,
                    grab_offset_y: (cursor_content_y - content_y).clamp(6.0, (row[3] - 6.0).max(6.0)),
                    active: false,
                    target_idx: slot_index,
                });
            }
        }

        // Generous 28x28 Liquid Glass Checkbox droplet.
        let check_hit = [ui.at(row, 16.0, 28.0), row[1] + 2.0, 28.0, 28.0];
        let ring_c = prio_color(item.priority, muted);
        let fill_c = prio_color(item.priority, accent);
        if !is_dragged && self.glass.checkbox(ui, 0x3000_0000 ^ (item.id as u64), check_hit, 17.0, item.done, ring_c, fill_c) {
            let new_done = !item.done;
            if new_done {
                focus::clear_task(item.id);
                if self.expanded_id == Some(item.id) {
                    self.expanded_id = None;
                    self.focus_picker_for = None;
                }
            }
            ui.act(Act::TodoDone(self.active_list.clone(), item.id, new_done));
        } else if is_dragged {
            let prev = ui.enabled;
            ui.enabled = false;
            let _ = self.glass.checkbox(ui, 0x3000_0000 ^ (item.id as u64), check_hit, 17.0, item.done, ring_c, fill_c);
            ui.enabled = prev;
        }

        // Text + Meta column
        let tx = ui.at(row, 46.0, text_col_w);
        if editing {
            let ef = [tx, row[1] + 5.0, (row[2] - 54.0).max(80.0), 28.0];
            glass_well(ui, ef, 8.0, true);
            ui.edit_line([ef[0] + 8.0, ef[1], ef[2] - 16.0, ef[3]], &self.edit_buf, cx.t("todos.placeholder"), Some(&mut self.caret), 12.5);
            let by = ef[1] + ef[3] + 5.0;
            let sw = (ui.measure(cx.t("common.save"), 11.0, 600) + 18.0).min(88.0);
            let cw = (ui.measure(cx.t("sysmenu.cancel"), 11.0, 500) + 16.0).min(82.0);
            let sr = [ui.at(row, row[2] - 6.0 - sw, sw), by, sw, 22.0];
            let cr = [ui.at(row, row[2] - 6.0 - sw - 5.0 - cw, cw), by, cw, 22.0];
            if self.glass.pill(ui, 0x4001, sr, None, cx.t("common.save"), 11.0, ink_on(accent), Some(accent), true) {
                self.commit_edit(ui, item);
            }
            if self.glass.pill(ui, 0x4002, cr, None, cx.t("sysmenu.cancel"), 11.0, muted, None, false) {
                self.editing_id = None;
                self.focus_field = FocusField::Draft;
            }
            return;
        }

        let lines = if plan.exp_p > 0.15 { &plan.expanded_lines } else { &plan.collapsed_lines };
        let collapsed_h = plan.collapsed_lines.len() as f32 * line_h;
        let expanded_h = plan.expanded_lines.len() as f32 * line_h;
        let text_block_h = collapsed_h + (expanded_h - collapsed_h) * plan.exp_p;
        let text_top = row[1] + 6.0;
        let col = if item.done { faint } else { text_c };

        ui.clipped([tx, text_top - 1.0, text_col_w, text_block_h + 2.0], |ui| {
            for (li, line) in lines.iter().enumerate() {
                let lcy = text_top + line_h * (li as f32 + 0.5);
                let lw = ui.label(line, 12.5, 400, tx, text_col_w, lcy, Align::Start, col);
                if item.done && lw > 0.0 {
                    let lx = if cx.rtl { tx + text_col_w - lw } else { tx };
                    ui.quad(Quad::new(lx, lcy, lw, 1.0, faint));
                }
            }
        });

        // Quiet, scannable metadata row (checkbox ring already carries priority color; avoid noisy badge clutter).
        let mut meta_y = text_top + text_block_h + 2.0;
        let has_meta = !item.done && (item.pinned || item.due_at.is_some() || is_focus);
        if has_meta {
            let mut mx = 46.0;
            if item.pinned {
                ui.glyph(glyph::PIN, 9.5, (ui.at(row, mx, 10.0) + 5.0).round(), (meta_y + 6.5).round(), with_alpha(accent, 0.90));
                mx += 14.0;
            }
            if let Some(due_ts) = item.due_at {
                let (dl, overdue) = format_due(cx, due_ts);
                let weight = if overdue { 600 } else { 400 };
                let dw = (ui.measure(&dl, 10.5, weight) + 4.0).min(180.0);
                ui.label(&dl, 10.5, weight, ui.at(row, mx, dw), dw, meta_y + 6.5, Align::Start, if overdue { RED } else { muted });
                mx += dw + 8.0;
            }
            if is_focus {
                let clock = format::clock(snap.left.as_secs_f64().ceil());
                let fw = ui.measure(&clock, 10.5, 600) + 14.0;
                let fr = [ui.at(row, mx, fw), meta_y - 1.0, fw, 15.0];
                ui.quad(Quad::new(fr[0], fr[1], fr[2], fr[3], with_alpha(RED, if snap.running { 0.22 } else { 0.13 })).radius(7.5));
                ui.label_ltr(&clock, 10.5, 600, fr[0], fr[2], meta_y + 6.5, Align::Center, RED);
            }
            meta_y += 16.0;
        }

        // Right quick controls: for active focus -> Play/Pause + 1-click Cancel (×); for done -> delete; else chevron.
        if is_focus && !item.done && !is_dragged {
            let stop_r = [ui.at(row, row[2] - 24.0, 20.0), row[1] + 6.0, 20.0, 20.0];
            if self.glass.icon_button(ui, 0x5200_0000 ^ (item.id as u64), stop_r, glyph::CLOSE, 9.0, muted, None) {
                focus::clear_task(item.id);
                self.focus_picker_for = None;
            }
            let pb = [ui.at(row, row[2] - 48.0, 22.0), row[1] + 5.0, 22.0, 22.0];
            if self.glass.icon_button(ui, 0x5000_0000 ^ (item.id as u64), pb, if snap.running { glyph::PAUSE } else { glyph::PLAY }, 9.5, [1.0; 4], Some(RED)) {
                focus::toggle(cx);
            }
        } else if item.done && hot && !is_dragged {
            let db = [ui.at(row, row[2] - 24.0, 20.0), row[1] + 6.0, 20.0, 20.0];
            if self.glass.icon_button(ui, 0x5100_0000 ^ (item.id as u64), db, glyph::CLOSE, 9.5, muted, None) {
                self.delete_one(ui, item);
            }
        } else if !item.done && hot && !is_dragged {
            let chev = if expanded { glyph::UP } else { glyph::DOWN };
            let cx_chev = (ui.at(row, row[2] - 20.0, 14.0) + 7.0).round();
            ui.glyph(chev, 9.0, cx_chev, (row[1] + 16.0).round(), with_alpha(muted, 0.65));
        }

        // Click text -> smooth spring accordion expand/collapse (window stays rock-steady!); double-click -> inline edit.
        let right_reserve = if is_focus { 52.0 } else { 4.0 };
        let text_hit = [tx, row[1] + 2.0, (row[2] - 46.0 - right_reserve).max(40.0), (meta_y - row[1]).max(26.0)];
        if !is_dragged && ui.clicked(text_hit) {
            let now = Instant::now();
            let is_dbl = !item.done && self.last_click.is_some_and(|(lid, at)| lid == item.id && now.duration_since(at).as_millis() <= DOUBLE_CLICK_MS);
            if is_dbl {
                self.last_click = None;
                self.expanded_id = Some(item.id);
                self.editing_id = Some(item.id);
                self.edit_buf = item.text.clone();
                self.focus_field = FocusField::EditTask;
                self.focus_picker_for = None;
            } else {
                self.last_click = Some((item.id, now));
                self.expanded_id = if expanded { None } else { Some(item.id) };
                self.focus_picker_for = None;
            }
        }

        // Smooth spring-revealed Unified Liquid Glass Action Capsule inside the expanded task row.
        if !item.done && plan.exp_p > 0.005 {
            let drawer_h = 36.0 * plan.exp_p + 28.0 * plan.focus_p;
            let drawer_r = [row[0], meta_y, row[2], drawer_h];
            glass_reveal(ui, drawer_r, plan.exp_p, |ui, top_y| {
                let cap_r = [row[0] + 44.0, top_y + 3.0, (row[2] - 50.0).max(180.0), 28.0];
                glass_capsule_bar(ui, cap_r);

                let bar_y = cap_r[1] + 2.0;
                let bsz = 24.0;
                let mut ax = 4.0;
                let base_k = 0x6000_0000 ^ ((item.id as u64) << 8);

                // Edit (Pencil)
                if self.glass.icon_button(ui, base_k | 1, [ui.at(cap_r, ax, bsz), bar_y, bsz, bsz], glyph::EDIT, 11.5, text_c, None) {
                    self.editing_id = Some(item.id);
                    self.edit_buf = item.text.clone();
                    self.focus_field = FocusField::EditTask;
                    self.focus_picker_for = None;
                }
                ax += bsz + 2.0;

                // Pin
                if self.glass.icon_button(ui, base_k | 2, [ui.at(cap_r, ax, bsz), bar_y, bsz, bsz], if item.pinned { glyph::PIN } else { glyph::UNPIN }, 11.5, if item.pinned { accent } else { muted }, item.pinned.then_some(with_alpha(accent, 0.28))) {
                    ui.act(Act::TodoUpdate(self.active_list.clone(), item.id, item.text.clone(), item.priority, !item.pinned, item.due_at));
                }
                ax += bsz + 2.0;

                // Direct 1-click Tri-State Priority button (bare inside unified glass capsule — no mismatched border!)
                let prio_w = 38.0;
                if self.glass.priority_button(ui, base_k | 3, [ui.at(cap_r, ax, prio_w), bar_y, prio_w, bsz], item.priority, true) {
                    let next_p = (item.priority + 1) % 3;
                    ui.act(Act::TodoUpdate(self.active_list.clone(), item.id, item.text.clone(), next_p, item.pinned, item.due_at));
                }
                ax += prio_w + 2.0;

                // Due date button -> opens real interactive Calendar + Time picker sheet upward!
                let due_active = item.due_at.is_some();
                if self.glass.icon_button(ui, base_k | 4, [ui.at(cap_r, ax, bsz), bar_y, bsz, bsz], glyph::CALENDAR, 11.5, if due_active { accent } else { muted }, due_active.then_some(with_alpha(accent, 0.28))) {
                    self.open_due_picker(DueTarget::Task(item.id), item.due_at, cx.now);
                }
                ax += bsz + 4.0;

                // Focus / Stop button: 1-click Stop when this task is currently focused, else duration picker!
                if is_focus {
                    let stop_lbl = bi(lang, "Arrêter", "Stop");
                    let sw = (ui.measure(stop_lbl, 11.0, 600) + 28.0).min(86.0);
                    if self.glass.pill(ui, base_k | 5, [ui.at(cap_r, ax, sw), bar_y, sw, bsz], Some(glyph::CLOSE), stop_lbl, 11.0, RED, Some(RED), true) {
                        focus::clear_task(item.id);
                        self.focus_picker_for = None;
                    }
                } else {
                    let focus_lbl = bi(lang, "Focus", "Focus");
                    let fw = (ui.measure(focus_lbl, 11.0, 600) + 28.0).min(86.0);
                    let focus_open = self.focus_picker_for == Some(item.id);
                    if self.glass.pill(ui, base_k | 5, [ui.at(cap_r, ax, fw), bar_y, fw, bsz], Some(glyph::TIMER), focus_lbl, 11.0, RED, Some(RED), focus_open) {
                        self.focus_picker_for = if focus_open { None } else { Some(item.id) };
                    }
                }

                // Delete button at trailing end of the unified glass capsule
                let del_r = [ui.at(cap_r, cap_r[2] - 4.0 - bsz, bsz), bar_y, bsz, bsz];
                if self.glass.icon_button(ui, base_k | 6, del_r, glyph::DELETE, 11.5, RED, None) {
                    self.delete_one(ui, item);
                }

                // Compact Focus duration presets (smooth spring reveal below the glass capsule)
                if plan.focus_p > 0.005 {
                    let sub_r = [row[0], cap_r[1] + cap_r[3] + 2.0, row[2], 26.0 * plan.focus_p];
                    glass_reveal(ui, sub_r, plan.focus_p, |ui, sy| {
                        let sy = sy + 2.0;
                        let pomo_m = cx.settings.pomodoro_focus_minutes.max(1);
                        let pomo_lbl = format!("{} {}", cx.t("widget.pomodoro.name"), format::minutes_short(lang, pomo_m as i64));
                        let opts: [(Option<u32>, String, Option<Rgba>); 3] = [
                            (None, pomo_lbl, Some(RED)),
                            (Some(15), format::minutes_short(lang, 15), None),
                            (Some(5), format::minutes_short(lang, 5), None),
                        ];
                        let mut sx = 46.0;
                        for (oi, (mins, lbl, tint)) in opts.iter().enumerate() {
                            let sw = (ui.measure(lbl, 10.5, 600) + 14.0).min(124.0);
                            if sx + sw > row[2] - 4.0 {
                                break;
                            }
                            if self.glass.pill(ui, base_k | (20 + oi as u64), [ui.at(row, sx, sw), sy, sw, 22.0], None, lbl, 10.5, tint.unwrap_or(text_c), *tint, false) {
                                focus::start_for_task(item.id, self.active_list.clone(), item.text.clone(), *mins, cx);
                                self.focus_picker_for = None;
                            }
                            sx += sw + 4.0;
                        }
                    });
                }
            });
        }
    }

    /// Paint the bottom-anchored Categories sheet rising smoothly UPWARD directly above the bottom bar.
    /// Editing a category happens inline right inside its row and keeps the Categories sheet open.
    fn paint_categories_sheet(&mut self, ui: &mut Ui, bounds: [f32; 4], bottom_y: f32, lists: &[ListMeta], p: f32) {
        let cx = ui.cx;
        let lang = cx.lang;
        let (text_c, muted, accent) = (cx.theme.text, cx.theme.muted, cx.theme.accent);

        let row_h = 32.0;
        let visible_rows = lists.len().clamp(1, 5) as f32;
        let sheet_h = (34.0 + visible_rows * row_h + 40.0 + 10.0).min(bounds[3] - 12.0);
        let sheet_r = [bounds[0], bottom_y - sheet_h, bounds[2], sheet_h];

        let (dismissed, _) = glass_sheet(ui, bounds, sheet_r, p, |ui, sr| {
            let mut y = sr[1] + 10.0;
            // Sheet header
            ui.label(bi(lang, "Listes", "Lists"), 13.0, 700, ui.at(sr, 12.0, sr[2] - 48.0), sr[2] - 48.0, y + 10.0, Align::Start, text_c);
            let close_r = [ui.at(sr, sr[2] - 30.0, 22.0), y - 1.0, 22.0, 22.0];
            if self.glass.icon_button(ui, 0x1099, close_r, glyph::CLOSE, 10.0, muted, None) {
                self.list_menu_open = false;
                self.renaming_list_id = None;
                self.adding_list = false;
                self.focus_field = FocusField::Draft;
            }
            y += 26.0;
            ui.hairline(sr[0] + 10.0, y, sr[2] - 20.0);
            y += 6.0;

            let list_view_h = visible_rows * row_h;
            let list_content_h = lists.len() as f32 * row_h;
            let list_box = [sr[0] + 6.0, y, sr[2] - 12.0, list_view_h];

            ui.scroll(2, list_box, list_content_h, |ui, off| {
                let mut ly = list_box[1] - off;
                for (li, l) in lists.iter().enumerate() {
                    let lr = [list_box[0], ly + 1.0, list_box[2], row_h - 3.0];
                    if lr[1] + lr[3] < list_box[1] - 4.0 || lr[1] > list_box[1] + list_box[3] + 4.0 {
                        ly += row_h;
                        continue;
                    }
                    let is_renaming = self.renaming_list_id.as_deref() == Some(l.id.as_str());
                    let selected = l.id == self.active_list;
                    let cy = lr[1] + lr[3] * 0.5;
                    let dot = list_dot_color(&l.color, accent);

                    if is_renaming {
                        // Inline rename right inside the category row — sheet stays open!
                        let ok_w = 26.0;
                        let ef = [ui.at(lr, 2.0, lr[2] - ok_w - 8.0), lr[1] + 1.0, lr[2] - ok_w - 8.0, lr[3] - 2.0];
                        glass_well(ui, ef, 8.0, true);
                        ui.quad(Quad::new(ui.at(ef, 8.0, 7.0), cy - 3.5, 7.0, 7.0, dot).radius(3.5));
                        ui.edit_line(
                            [ui.at(ef, 20.0, ef[2] - 26.0), ef[1], (ef[2] - 26.0).max(20.0), ef[3]],
                            &self.rename_buf,
                            bi(lang, "Nom de la liste…", "List name…"),
                            Some(&mut self.caret),
                            12.0,
                        );
                        let ok_r = [ui.at(lr, lr[2] - ok_w - 2.0, ok_w), lr[1] + 1.0, ok_w, lr[3] - 2.0];
                        if self.glass.icon_button(ui, 0x1300 + li as u64, ok_r, glyph::CHECK, 11.0, ink_on(accent), Some(accent)) {
                            self.commit_list_rename(ui);
                        }
                    } else {
                        let l_hot = ui.hovered(lr);
                        if selected || l_hot {
                            let fill = if selected { with_alpha(accent, 0.18) } else { cx.theme.card_hover };
                            ui.quad(Quad::new(lr[0], lr[1], lr[2], lr[3], fill).radius(9.0));
                        }
                        ui.quad(Quad::new(ui.at(lr, 10.0, 8.0), cy - 4.0, 8.0, 8.0, dot).radius(4.0));

                        let can_del = l.id != DEFAULT_TODO_LIST;
                        let actions_w = if l_hot { if can_del { 48.0 } else { 24.0 } } else { 0.0 };
                        let cnt = l.open.to_string();
                        let cw = ui.measure(&cnt, 11.5, 500) + 10.0;
                        let nw = (lr[2] - 26.0 - cw - actions_w).max(0.0);
                        ui.label(display_list_name(lang, l), 12.5, if selected { 600 } else { 400 }, ui.at(lr, 24.0, nw), nw, cy, Align::Start, text_c);
                        ui.label_ltr(&cnt, 11.5, 500, ui.at(lr, lr[2] - actions_w - cw - 4.0, cw), cw, cy, Align::End, muted);

                        let mut action_taken = false;
                        if l_hot {
                            let edit_off = if can_del { lr[2] - 46.0 } else { lr[2] - 24.0 };
                            let er = [ui.at(lr, edit_off, 21.0), cy - 10.5, 21.0, 21.0];
                            if self.glass.icon_button(ui, 0x1200 + li as u64, er, glyph::EDIT, 10.5, text_c, None) {
                                self.renaming_list_id = Some(l.id.clone());
                                self.rename_buf = display_list_name(lang, l).to_string();
                                self.adding_list = false;
                                self.focus_field = FocusField::RenameList;
                                action_taken = true;
                            }
                            if can_del {
                                let dr = [ui.at(lr, lr[2] - 23.0, 21.0), cy - 10.5, 21.0, 21.0];
                                if self.glass.icon_button(ui, 0x1100 + li as u64, dr, glyph::CLOSE, 9.5, RED, None) {
                                    ui.act(Act::TodoListDelete(l.id.clone()));
                                    if self.active_list == l.id {
                                        self.active_list = DEFAULT_TODO_LIST.to_string();
                                        ui.act(Act::TodoSelectList(cx.instance.to_string(), DEFAULT_TODO_LIST.to_string()));
                                    }
                                    action_taken = true;
                                }
                            }
                        }
                        if !action_taken && ui.clicked([lr[0], lr[1], lr[2] - actions_w, lr[3]]) {
                            self.active_list = l.id.clone();
                            self.draft_loaded_for = None;
                            self.list_menu_open = false;
                            self.renaming_list_id = None;
                            self.adding_list = false;
                            self.expanded_id = None;
                            self.editing_id = None;
                            self.focus_picker_for = None;
                            self.springs.clear();
                            ui.act(Act::TodoSelectList(cx.instance.to_string(), l.id.clone()));
                        }
                    }
                    ly += row_h;
                }
            });

            // Bottom row of Categories sheet: New List button or inline creation input + color swatch.
            let footer_y = y + list_view_h + 6.0;
            ui.hairline(sr[0] + 10.0, footer_y - 3.0, sr[2] - 20.0);
            if self.adding_list {
                let add_w = 26.0;
                let col_w = 24.0;
                let dot_hex = LIST_PALETTE[self.new_list_color_idx % LIST_PALETTE.len()];
                let dot_col = list_dot_color(dot_hex, accent);
                let cr = [ui.at(sr, 8.0, col_w), footer_y + 2.0, col_w, 26.0];
                if self.glass.icon_button(ui, 0x1012, cr, glyph::LIST, 11.0, ink_on(dot_col), Some(dot_col)) {
                    self.new_list_color_idx = (self.new_list_color_idx + 1) % LIST_PALETTE.len();
                }
                let nf = [ui.at(sr, 8.0 + col_w + 5.0, sr[2] - 16.0 - col_w - add_w - 10.0), footer_y + 2.0, sr[2] - 16.0 - col_w - add_w - 10.0, 26.0];
                glass_well(ui, nf, 8.0, true);
                ui.edit_line([nf[0] + 8.0, nf[1], (nf[2] - 16.0).max(20.0), nf[3]], &self.new_list_buf, bi(lang, "Nom de la liste…", "List name…"), Some(&mut self.caret), 12.0);
                let ab = [ui.at(sr, sr[2] - 8.0 - add_w, add_w), footer_y + 2.0, add_w, 26.0];
                if self.glass.icon_button(ui, 0x1010, ab, glyph::ADD, 12.0, ink_on(accent), Some(accent)) {
                    self.commit_new_list(ui);
                }
            } else {
                let nb = [sr[0] + 8.0, footer_y + 2.0, sr[2] - 16.0, 26.0];
                if self.glass.pill(ui, 0x1011, nb, Some(glyph::ADD), bi(lang, "Nouvelle liste", "New list"), 12.0, accent, None, false) {
                    self.new_list_buf.clear();
                    self.renaming_list_id = None;
                    self.adding_list = true;
                    self.new_list_color_idx = lists.len() % LIST_PALETTE.len();
                    self.focus_field = FocusField::NewList;
                }
            }
        });
        if dismissed {
            self.list_menu_open = false;
            self.renaming_list_id = None;
            self.adding_list = false;
            self.focus_field = FocusField::Draft;
        }
    }

    /// Paint the real interactive Month Calendar + Time Picker Liquid Glass sheet gliding UPWARD.
    fn paint_due_sheet(&mut self, ui: &mut Ui, bounds: [f32; 4], bottom_y: f32, all_items: &[Todo], p: f32) {
        let Some(mut st) = self.due_picker.clone().or_else(|| self.last_due_picker.clone()) else {
            return;
        };
        let cx = ui.cx;
        let lang = cx.lang;
        let (text_c, muted, faint, accent) = (cx.theme.text, cx.theme.muted, cx.theme.faint, cx.theme.accent);
        let today = cx.now.date_naive();

        let sheet_h = 342.0f32.min(bounds[3] - 4.0);
        let sheet_r = [bounds[0], bottom_y - sheet_h, bounds[2], sheet_h];

        let mut commit: Option<Option<i64>> = None;
        let mut close_req = false;

        let (dismissed, _) = glass_sheet(ui, bounds, sheet_r, p, |ui, sr| {
            let mut y = sr[1] + 10.0;

            // 1. Header: Title + Clear + Close
            let title = bi(lang, "Échéance", "Due date");
            ui.label(title, 13.0, 700, ui.at(sr, 12.0, 140.0), 140.0, y + 10.0, Align::Start, text_c);
            let close_r = [ui.at(sr, sr[2] - 30.0, 22.0), y - 1.0, 22.0, 22.0];
            if self.glass.icon_button(ui, 0x9001, close_r, glyph::CLOSE, 10.0, muted, None) {
                close_req = true;
            }
            let clr_lbl = bi(lang, "Aucune", "None");
            let clr_w = (ui.measure(clr_lbl, 11.0, 500) + 16.0).min(86.0);
            let clr_r = [ui.at(sr, sr[2] - 34.0 - clr_w, clr_w), y - 1.0, clr_w, 22.0];
            if self.glass.pill(ui, 0x9002, clr_r, None, clr_lbl, 11.0, muted, None, false) {
                commit = Some(None);
            }
            y += 26.0;

            // 2. Quick smart chips (Today, Tomorrow, +1h, 18:00)
            let chips = [
                (0u8, title_case_first(cx.t("fmt.today"))),
                (1u8, title_case_first(cx.t("fmt.tomorrow"))),
                (2u8, format!("+{}", bi(lang, "1 h", "1h"))),
                (3u8, "18:00".to_string()),
            ];
            let mut qx = 10.0;
            for (code, lbl) in &chips {
                let qw = (ui.measure(lbl, 11.0, 500) + 16.0).min(88.0);
                if qx + qw > sr[2] - 10.0 {
                    break;
                }
                let qr = [ui.at(sr, qx, qw), y, qw, 22.0];
                let selected = (*code == 0 && st.selected_date == today)
                    || (*code == 1 && today.succ_opt() == Some(st.selected_date));
                if self.glass.pill(ui, 0x9010 + *code as u64, qr, None, lbl, 11.0, if selected { accent } else { text_c }, selected.then_some(accent), false) {
                    match code {
                        0 => {
                            st.selected_date = today;
                            st.view_year = today.year();
                            st.view_month = today.month();
                        }
                        1 => {
                            if let Some(tmr) = today.succ_opt() {
                                st.selected_date = tmr;
                                st.view_year = tmr.year();
                                st.view_month = tmr.month();
                            }
                        }
                        2 => {
                            let target_dt = cx.now + chrono::Duration::hours(1);
                            st.selected_date = target_dt.date_naive();
                            st.view_year = st.selected_date.year();
                            st.view_month = st.selected_date.month();
                            st.hour = target_dt.hour();
                            st.minute = (target_dt.minute() / 5) * 5;
                        }
                        _ => {
                            st.hour = 18;
                            st.minute = 0;
                        }
                    }
                }
                qx += qw + 5.0;
            }
            y += 28.0;

            // 3. Interactive Month Calendar Header (`‹  Декабрь 2026  ›`)
            let prev_r = [ui.at(sr, 10.0, 24.0), y, 24.0, 22.0];
            let next_r = [ui.at(sr, sr[2] - 34.0, 24.0), y, 24.0, 22.0];
            if self.glass.icon_button(ui, 0x9020, prev_r, glyph::CHEVRON_LEFT, 10.5, text_c, None) {
                st.step_month(-1);
            }
            if self.glass.icon_button(ui, 0x9021, next_r, glyph::CHEVRON_RIGHT, 10.5, text_c, None) {
                st.step_month(1);
            }
            let m_title = format::month_year(lang, st.view_year, st.view_month);
            ui.label(&m_title, 12.5, 600, sr[0] + 36.0, sr[2] - 72.0, y + 11.0, Align::Center, text_c);
            y += 24.0;

            // 4. Weekday Headers (locale-aware first day of week, 0 = Mon .. 6 = Sun)
            let first_wd = calendar_first_weekday(lang);
            let grid_x = sr[0] + 10.0;
            let grid_w = sr[2] - 20.0;
            let cell_w = grid_w / 7.0;
            for col in 0..7 {
                let d_idx = (first_wd + col) % 7;
                let wd = format::weekday_short(lang, d_idx);
                let cx_col = if cx.rtl { grid_x + (6 - col) as f32 * cell_w } else { grid_x + col as f32 * cell_w };
                ui.label(&wd, 10.0, 600, cx_col, cell_w, y + 8.0, Align::Center, faint);
            }
            y += 17.0;

            // 5. 6x7 Interactive Day Grid
            let days = month_grid(st.view_year, st.view_month, first_wd);
            let cell_h = 22.0;
            for (idx, d) in days.iter().enumerate() {
                let row_i = idx / 7;
                let col_i = idx % 7;
                let cx_cell = if cx.rtl { grid_x + (6 - col_i) as f32 * cell_w } else { grid_x + col_i as f32 * cell_w };
                let cy_cell = y + row_i as f32 * cell_h;
                let pill_w = (cell_w - 6.0).clamp(24.0, 34.0);
                let pill_r = [cx_cell + (cell_w - pill_w) * 0.5, cy_cell + 1.0, pill_w, cell_h - 2.0];
                let in_month = d.month() == st.view_month && d.year() == st.view_year;
                let is_sel = *d == st.selected_date;
                let is_today = *d == today;
                let hot = ui.hovered(pill_r);

                if is_sel {
                    let params = lucent_render::LensParams {
                        presence: 1.0,
                        press: 0.0,
                        vel: 0.0,
                        flash: if hot { 0.25 } else { 0.08 },
                        ripple: 1.0,
                        touch: [0.0, 0.0],
                        light: glass_light(pill_r, ui.input.cursor, hot),
                        cover_alpha: 0.0,
                    };
                    ui.quad(Quad::new(pill_r[0], pill_r[1], pill_r[2], pill_r[3], with_alpha(accent, 0.92)).liquid_lens(params, None));
                } else if hot {
                    ui.quad(Quad::new(pill_r[0], pill_r[1], pill_r[2], pill_r[3], cx.theme.card_hover).radius(pill_r[3] * 0.5));
                }
                if is_today && !is_sel {
                    ui.quad(Quad::new(pill_r[0], pill_r[1], pill_r[2], pill_r[3], [0.0; 4]).radius(pill_r[3] * 0.5).border(1.1, with_alpha(accent, 0.78)));
                }
                let day_col = if is_sel {
                    ink_on(accent)
                } else if is_today {
                    accent
                } else if in_month {
                    text_c
                } else {
                    with_alpha(faint, 0.55)
                };
                let d_txt = d.day().to_string();
                ui.label_ltr(&d_txt, 11.5, if is_sel || is_today { 600 } else { 400 }, pill_r[0], pill_r[2], pill_r[1] + pill_r[3] * 0.5, Align::Center, day_col);
                if ui.clicked(pill_r) {
                    st.selected_date = *d;
                    st.view_year = d.year();
                    st.view_month = d.month();
                }
            }
            y += 6.0 * cell_h + 6.0;

            // 6. Interactive Time Picker (`HH : MM` with −/+ steppers + mouse wheel!)
            let time_r = [sr[0] + 10.0, y, sr[2] - 20.0, 32.0];
            glass_well(ui, time_r, 10.0, false);
            let tcy = time_r[1] + time_r[3] * 0.5;
            ui.glyph(glyph::TIMER, 12.0, (ui.at(time_r, 10.0, 14.0) + 7.0).round(), tcy.round(), muted);
            let time_lbl = bi(lang, "Heure", "Time");
            ui.label(time_lbl, 12.0, 500, ui.at(time_r, 28.0, 88.0), 88.0, tcy, Align::Start, text_c);

            // Right-aligned LTR `[- 18 +] : [- 00 +]` stepper cluster
            let cluster_w = 166.0;
            let cx0 = time_r[0] + time_r[2] - cluster_w - 6.0;
            let bh = 22.0;
            let by = time_r[1] + (time_r[3] - bh) * 0.5;

            let h_zone = [cx0, time_r[1], 76.0, time_r[3]];
            let hw = ui.wheel(h_zone);
            if hw != 0.0 {
                st.hour = (st.hour as i32 + hw.signum() as i32).rem_euclid(24) as u32;
            }
            if self.glass.pill(ui, 0x9030, [cx0, by, 22.0, bh], None, "−", 13.0, text_c, None, false) {
                st.hour = (st.hour + 23) % 24;
            }
            ui.label_ltr(&format!("{:02}", st.hour), 13.0, 700, cx0 + 22.0, 32.0, tcy, Align::Center, text_c);
            if self.glass.pill(ui, 0x9031, [cx0 + 54.0, by, 22.0, bh], None, "+", 13.0, text_c, None, false) {
                st.hour = (st.hour + 1) % 24;
            }

            ui.label_ltr(":", 13.0, 700, cx0 + 76.0, 14.0, tcy, Align::Center, muted);

            let mx0 = cx0 + 90.0;
            let m_zone = [mx0, time_r[1], 76.0, time_r[3]];
            let mw = ui.wheel(m_zone);
            if mw != 0.0 {
                st.minute = (st.minute as i32 + mw.signum() as i32 * 5).rem_euclid(60) as u32;
            }
            if self.glass.pill(ui, 0x9032, [mx0, by, 22.0, bh], None, "−", 13.0, text_c, None, false) {
                st.minute = (st.minute + 55) % 60;
            }
            ui.label_ltr(&format!("{:02}", st.minute), 13.0, 700, mx0 + 22.0, 32.0, tcy, Align::Center, text_c);
            if self.glass.pill(ui, 0x9033, [mx0 + 54.0, by, 22.0, bh], None, "+", 13.0, text_c, None, false) {
                st.minute = (st.minute + 5) % 60;
            }
            y += 38.0;

            // 7. Footer: Live formatted preview + Confirm (`Done`) button
            let done_lbl = bi(lang, "Terminé", "Done");
            let done_w = (ui.measure(done_lbl, 12.0, 600) + 28.0).clamp(72.0, 112.0);
            let done_r = [ui.at(sr, sr[2] - 10.0 - done_w, done_w), y, done_w, 26.0];
            if self.glass.pill(ui, 0x9040, done_r, None, done_lbl, 12.0, ink_on(accent), Some(accent), true) {
                commit = Some(st.timestamp());
            }
            let preview = st
                .timestamp()
                .map(|ts| title_case_first(&format_due(cx, ts).0))
                .unwrap_or_default();
            let pw = (sr[2] - done_w - 28.0).max(40.0);
            ui.label(&preview, 12.0, 600, ui.at(sr, 12.0, pw), pw, y + 13.0, Align::Start, accent);
        });

        // Write back updated state while open.
        if self.due_picker.is_some() {
            self.due_picker = Some(st.clone());
            self.last_due_picker = Some(st.clone());
        }
        if let Some(due_opt) = commit {
            self.apply_due_timestamp(ui, st.target, due_opt, all_items);
        } else if dismissed || close_req {
            self.due_picker = None;
        }
    }
}

impl DockWidget for Todos {
    fn tile(&mut self, ui: &mut Ui, r: [f32; 4], span: Span) {
        self.ensure_loaded(ui);
        let cx = ui.cx;
        self.sync_selected(cx);
        self.flush_draft(ui);
        if let Some(toast) = focus::poll_finish(cx) {
            ui.act(Act::Toast(toast));
        }

        let topic = format!("todos:{}", self.active_list);
        let d = cx.data.get(&topic);
        let items: Vec<Todo> = list(d, "items").iter().map(parse_todo).collect();
        self.check_reminders(ui, &items);

        let pending: Vec<&Todo> = items.iter().filter(|t| !t.done).collect();
        let snap = focus::snapshot(cx);
        let focus_task = snap
            .task_id
            .filter(|_| snap.running && snap.task_list.as_deref() == Some(self.active_list.as_str()))
            .and_then(|id| pending.iter().copied().find(|t| t.id == id));
        let now_ts = cx.now.timestamp();
        let has_overdue = pending.iter().any(|t| t.due_at.is_some_and(|due| due <= now_ts));

        if ui.card(r, true) {
            ui.toggle_flyout = true;
        }

        let cy = r[1] + r[3] * 0.5;
        let accent = cx.theme.accent;
        let icon_color = if focus_task.is_some() { RED } else { accent };
        let icon_x = ui.at(r, 10.0, 17.0) + 8.5;
        ui.glyph(glyph::LIST, 17.0, icon_x.round(), cy.round(), icon_color);
        if has_overdue && focus_task.is_none() {
            ui.quad(Quad::new(icon_x + 5.0, cy - 9.0, 5.5, 5.5, RED).radius(2.75));
        }

        let x = 10.0 + 17.0 + 8.0;
        let w = (r[2] - x - 10.0).max(0.0);
        let title = if pending.is_empty() {
            cx.t("todos.allDone").to_string()
        } else {
            cx.tf("todos.count", &[("count", &pending.len().to_string())])
        };

        if span == Span::One {
            if focus_task.is_some() {
                let clock = format::clock(snap.left.as_secs_f64().ceil());
                ui.label_ltr(&clock, cx.size.font, 600, ui.at(r, x, w), w, cy, if cx.rtl { Align::End } else { Align::Start }, RED);
            } else {
                ui.label(&title, cx.size.font, 600, ui.at(r, x, w), w, cy, Align::Start, cx.theme.text);
            }
            return;
        }

        let shown = focus_task.or_else(|| pending.first().copied());
        match shown {
            Some(first) => {
                let badge = if focus_task.is_some() {
                    Some((format::clock(snap.left.as_secs_f64().ceil()), RED))
                } else if let Some(due_ts) = first.due_at {
                    let (lbl, overdue) = format_due(cx, due_ts);
                    Some((lbl, if overdue { RED } else { cx.theme.muted }))
                } else {
                    None
                };
                let badge_w = badge.as_ref().map_or(0.0, |(s, _)| (ui.measure(s, cx.size.small, 600) + 6.0).min(w * 0.45));
                let title_w = (w - badge_w).max(0.0);
                ui.label(&title, cx.size.font, 600, ui.at(r, x, title_w), title_w, cy - crate::widgets::ls(7.0), Align::Start, cx.theme.text);
                if let Some((btxt, bcol)) = badge {
                    ui.label(&btxt, cx.size.small, 600, ui.at(r, x + title_w, badge_w), badge_w, cy - crate::widgets::ls(7.0), Align::End, bcol);
                }

                let line = [ui.at(r, x, w), cy + crate::widgets::ls(0.5), w, 16.0];
                let hit = [ui.at(line, -2.0, 16.0), cy + crate::widgets::ls(0.5), 16.0, 16.0];
                let ring_c = prio_color(first.priority, cx.theme.muted);
                let fill_c = prio_color(first.priority, accent);
                let checked = self.glass.checkbox(ui, 0x70d0_0001 ^ (first.id as u64), hit, 11.0, false, ring_c, fill_c);
                let prefix = if first.pinned { "· " } else { "" };
                let label_txt = if prefix.is_empty() { first.text.clone() } else { format!("{prefix}{}", first.text) };
                ui.label(&label_txt, cx.size.small, 400, ui.at(line, 16.0, (w - 16.0).max(0.0)), (w - 16.0).max(0.0), cy + crate::widgets::ls(8.5), Align::Start, cx.theme.muted);
                if checked {
                    ui.toggle_flyout = false;
                    focus::clear_task(first.id);
                    ui.act(Act::TodoDone(self.active_list.clone(), first.id, true));
                }
            }
            None => {
                ui.label(&title, cx.size.font, 600, ui.at(r, x, w), w, cy, Align::Start, cx.theme.text);
            }
        }

        if focus_task.is_some() {
            let frac = 1.0 - snap.left.as_secs_f32() / snap.total.as_secs_f32().max(1.0);
            ui.progress_ltr([r[0] + 10.0, r[1] + r[3] - 4.0, (r[2] - 20.0).max(0.0), 2.5], frac, RED);
        }
    }

    fn flyout_width(&self, _cx: &Cx) -> Option<f32> {
        Some(FLYOUT_W)
    }

    fn opened(&mut self, acts: &mut Vec<Act>) {
        // Keep draft intact across closes/reopens! Only reset transient sheets.
        self.list_menu_open = false;
        self.renaming_list_id = None;
        self.adding_list = false;
        self.due_picker = None;
        self.focus_picker_for = None;
        self.editing_id = None;
        self.focus_field = FocusField::Draft;
        self.drag = None;
        acts.push(Act::LoadTodos(self.active_list.clone()));
    }

    fn wants_focus(&self) -> bool {
        true
    }

    fn flyout(&mut self, ui: &mut Ui, r: [f32; 4]) -> f32 {
        self.ensure_loaded(ui);
        let cx = ui.cx;
        self.sync_selected(cx);
        self.flush_draft(ui);
        if let Some(toast) = focus::poll_finish(cx) {
            ui.act(Act::Toast(toast));
        }

        let topic = format!("todos:{}", self.active_list);
        let d = cx.data.get(&topic);
        let all_items: Vec<Todo> = list(d, "items").iter().map(parse_todo).collect();
        self.check_reminders(ui, &all_items);
        self.handle_keys(ui, &all_items);
        self.flush_draft(ui);

        let lists = parse_lists(cx);
        let active_meta = lists.iter().find(|l| l.id == self.active_list).unwrap_or(&lists[0]);
        let (text_c, muted, faint, accent) = (cx.theme.text, cx.theme.muted, cx.theme.faint, cx.theme.accent);
        let lang = cx.lang;

        // Compute sheet & undo reveal springs up front so background interactivity and clip bounds
        // prevent ANY background text from ever bleeding through rising sheets or the Undo capsule.
        let cat_p = self.springs.reveal(ui, K_CAT_SHEET, self.list_menu_open);
        let due_p = self.springs.reveal(ui, K_DUE_SHEET, self.due_picker.is_some());
        let undo_frac = self.expire_undo();
        let undo_p = self.springs.reveal(ui, K_UNDO_REVEAL, undo_frac.is_some());
        let sheet_blocks_bg = cat_p > 0.20 || due_p > 0.20;
        let orig_enabled = ui.enabled;
        let orig_alpha = ui.alpha;

        // Fixed rock-steady 3-zone vertical geometry inside FLYOUT_H (398 px):
        //   Zone 1 (Header):     0 .. 28   (28 px)
        //   Zone 2 (Task list): 36 .. 310  (274 px, scrollable; yields bottom smoothly to Undo or draft due chip)
        //   Zone 3A (Composer):318 .. 358  (40 px sleek iOS 26 single-capsule Liquid Glass pill)
        //   Zone 3B (Bottom):  366 .. 396  (30 px anchored Categories button + clear/count)
        let top_y = r[1];
        let list_y = top_y + 36.0;
        let list_h = 274.0;
        let composer_y = top_y + 318.0;
        let bottom_y = top_y + 366.0;
        let sheet_bottom = bottom_y - 4.0;
        let sheet_bounds = [r[0], top_y, r[2], sheet_bottom - top_y];

        // Exact top edge of whichever bottom sheet is rising, used to clip background quads + text cleanly.
        let mut bg_clip_bottom = bottom_y;
        if cat_p > 0.005 {
            let cat_h = (34.0 + lists.len().clamp(1, 5) as f32 * 32.0 + 40.0 + 10.0).min(sheet_bounds[3] - 12.0);
            let cat_top = sheet_bottom - cat_h + (1.0 - cat_p.min(1.0)) * (cat_h * 0.32).min(48.0);
            bg_clip_bottom = bg_clip_bottom.min(cat_top + 1.0);
        }
        if due_p > 0.005 {
            let due_h = 342.0f32.min(sheet_bounds[3] - 4.0);
            let due_top = sheet_bottom - due_h + (1.0 - due_p.min(1.0)) * (due_h * 0.32).min(48.0);
            bg_clip_bottom = bg_clip_bottom.min(due_top + 1.0);
        }

        let done_count = all_items.iter().filter(|t| t.done).count();
        let open_count = all_items.len().saturating_sub(done_count);
        let list_name = display_list_name(lang, active_meta);
        let list_dot = list_dot_color(&active_meta.color, accent);
        let on_dark = text_c[0] > 0.5;
        let overlay_p = cat_p.max(due_p);

        // Clip Zones 1, 2, 3A cleanly above any rising bottom sheet so Painter's text-after-quads pass
        // can NEVER draw background task/composer text on top of an open sheet.
        let bg_clip = [r[0] - 4.0, top_y - 4.0, r[2] + 8.0, (bg_clip_bottom - (top_y - 4.0)).max(0.0)];
        ui.enabled = orig_enabled && !sheet_blocks_bg;
        ui.alpha = orig_alpha * (1.0 - 0.45 * overlay_p);
        ui.clipped(bg_clip, |ui| {
            // -------------------------------- ZONE 1: Calm Typographic Header + Segmented View Filter
            let filter_all = bi(lang, "Toutes", "All");
            let filter_imp = bi(lang, "Importantes", "Important");
            let filter_w = (ui.measure(filter_all, 11.5, 600) + ui.measure(filter_imp, 11.5, 600) + 34.0).clamp(112.0, 156.0);
            let filter_r = [ui.at(r, r[2] - filter_w, filter_w), top_y + 1.0, filter_w, 26.0];
            if let Some(idx) = self.filter_track.segmented(ui, filter_r, &[filter_all, filter_imp], self.filter_important as usize, 11.5) {
                self.filter_important = idx == 1;
            }

            let header_cy = top_y + 14.0;
            ui.quad(Quad::new(ui.at(r, 2.0, 8.0), header_cy - 4.0, 8.0, 8.0, list_dot).radius(4.0));
            let count_txt = open_count.to_string();
            let badge_w = (ui.measure(&count_txt, 11.0, 600) + 12.0).max(20.0);
            let max_title_w = (r[2] - filter_w - 22.0 - badge_w).max(60.0);
            let title_w = ui.label(list_name, 14.5, 700, ui.at(r, 15.0, max_title_w), max_title_w, header_cy, Align::Start, text_c);
            let badge_x = ui.at(r, 15.0 + title_w.min(max_title_w) + 6.0, badge_w);
            let badge_bg = if on_dark { [1.0, 1.0, 1.0, 0.09] } else { [0.0, 0.0, 0.0, 0.07] };
            ui.quad(Quad::new(badge_x, header_cy - 9.0, badge_w, 18.0, badge_bg).radius(9.0));
            ui.label_ltr(&count_txt, 11.0, 600, badge_x, badge_w, header_cy, Align::Center, muted);

            // -------------------------------- ZONE 2: Rock-Steady Scrollable Task List Viewport
            let mut body_y = list_y;
            let mut body_h = list_h;
            if let Some(e) = d.get("error").and_then(Value::as_str) {
                ui.label(e, 11.0, 400, r[0], r[2], body_y + 6.0, Align::Start, RED);
                body_y += 16.0;
                body_h -= 16.0;
            }
            // Yield the bottom of Zone 2 smoothly to Undo capsule or optional draft-due chip so text never collides.
            let draft_chip_h = if self.draft_due.is_some() && undo_p <= 0.005 { 26.0 } else { 0.0 };
            let undo_reserve = (44.0 * undo_p).max(draft_chip_h);
            let body = [r[0], body_y, r[2], (body_h - undo_reserve).max(40.0)];

            let visible: Vec<Todo> = all_items
                .iter()
                .filter(|t| !self.filter_important || t.pinned || t.priority > 0 || t.done)
                .cloned()
                .collect();
            let snap = focus::snapshot(cx);

            if visible.is_empty() {
                let cy = body[1] + body[3] * 0.46;
                let icon_r = [body[0] + (body[2] - 38.0) * 0.5, cy - 34.0, 38.0, 38.0];
                let icon_bg = if on_dark { [1.0, 1.0, 1.0, 0.06] } else { [0.0, 0.0, 0.0, 0.05] };
                ui.quad(Quad::new(icon_r[0], icon_r[1], icon_r[2], icon_r[3], icon_bg).radius(19.0));
                ui.glyph(if all_items.is_empty() { glyph::CHECK } else { glyph::FLAG }, 16.0, (icon_r[0] + 19.0).round(), (icon_r[1] + 19.0).round(), muted);
                if all_items.is_empty() {
                    ui.label(cx.t("todos.empty"), 12.5, 500, body[0], body[2], cy + 16.0, Align::Center, muted);
                } else {
                    let msg = bi(lang, "Aucune tâche importante", "No important tasks");
                    ui.label(msg, 12.5, 500, body[0], body[2], cy + 14.0, Align::Center, muted);
                    let show_lbl = bi(lang, "Tout afficher", "Show all");
                    let sw = (ui.measure(show_lbl, 11.5, 600) + 24.0).min(150.0);
                    let sr = [body[0] + (body[2] - sw) * 0.5, cy + 28.0, sw, 24.0];
                    if self.glass.pill(ui, 0x1999, sr, None, show_lbl, 11.5, accent, Some(accent), false) {
                        self.filter_important = false;
                    }
                }
            } else {
                let text_col_w = (r[2] - 46.0 - 24.0).max(80.0);
                let focus_text_w = (r[2] - 46.0 - 58.0).max(80.0);
                let line_h = 16.5;

                let mut plans: Vec<RowPlan> = Vec::with_capacity(visible.len());
                for item in &visible {
                    let expanded = self.expanded_id == Some(item.id);
                    let editing = self.editing_id == Some(item.id);
                    let is_focus = snap.task_id == Some(item.id) && (snap.running || snap.left < snap.total);
                    let row_text_w = if is_focus && !item.done { focus_text_w } else { text_col_w };
                    let exp_p = if editing || item.done {
                        self.springs.snap(K_EXP_BASE ^ (item.id as u64), 0.0);
                        0.0
                    } else {
                        self.springs.reveal(ui, K_EXP_BASE ^ (item.id as u64), expanded)
                    };
                    let focus_open = expanded && !editing && !item.done && self.focus_picker_for == Some(item.id);
                    let focus_p = if editing || item.done {
                        self.springs.snap(K_FOCUS_BASE ^ (item.id as u64), 0.0);
                        0.0
                    } else {
                        self.springs.reveal(ui, K_FOCUS_BASE ^ (item.id as u64), focus_open)
                    };

                    let (collapsed_lines, expanded_lines, h) = if editing {
                        (vec![String::new()], vec![String::new()], 62.0)
                    } else {
                        let c_lines = wrap_lines(ui, &item.text, 12.5, 400, row_text_w, Some(2));
                        let e_lines = if expanded || exp_p > 0.01 {
                            wrap_lines(ui, &item.text, 12.5, 400, row_text_w, None)
                        } else {
                            c_lines.clone()
                        };
                        let c_h = (c_lines.len() as f32 * line_h + 12.0).max(32.0);
                        let e_h = (e_lines.len() as f32 * line_h + 12.0).max(32.0);
                        let mut h = c_h + (e_h - c_h) * exp_p;
                        let has_meta = !item.done && (item.pinned || item.due_at.is_some() || is_focus);
                        if has_meta {
                            h += 16.0;
                        }
                        h += 36.0 * exp_p + 28.0 * focus_p;
                        (c_lines, e_lines, h)
                    };
                    plans.push(RowPlan { collapsed_lines, expanded_lines, text_w: row_text_w, exp_p, focus_p, height: h + 4.0 });
                }

                let total_h: f32 = plans.iter().map(|p| p.height).sum();
                let open_count_vis = visible.iter().filter(|t| !t.done).count();
                let mut drop_commit: Option<(usize, usize, bool)> = None;

                ui.scroll(1, body, total_h, |ui, off| {
                    let cursor_content_y = ui.input.cursor.1 - body[1] + off;

                    let mut natural_tops: Vec<f32> = Vec::with_capacity(visible.len());
                    let mut cur_y = 0.0;
                    for p in &plans {
                        natural_tops.push(cur_y);
                        cur_y += p.height;
                    }

                    let mut drop_release: Option<(usize, f32)> = None;
                    if let Some(drag) = self.drag.as_mut() {
                        if !drag.active && (ui.input.cursor.1 - drag.start_cursor_y).abs() > 4.0 {
                            drag.active = true;
                        }
                        if drag.active && open_count_vis > 0 {
                            let from = visible.iter().position(|t| t.id == drag.id).unwrap_or(0);
                            let drag_h = plans.get(from).map_or(36.0, |p| p.height);
                            let drag_mid = (cursor_content_y - drag.grab_offset_y + drag_h * 0.5).clamp(0.0, total_h);
                            let mut best = open_count_vis - 1;
                            for idx in 0..open_count_vis {
                                let mid = natural_tops[idx] + plans[idx].height * 0.5;
                                if drag_mid < mid {
                                    best = idx;
                                    break;
                                }
                            }
                            drag.target_idx = best;
                            ui.moving = true;
                        }
                        if !ui.input.down {
                            if drag.active {
                                if let Some(from) = visible.iter().position(|t| t.id == drag.id) {
                                    let to = drag.target_idx.min(open_count_vis.saturating_sub(1));
                                    let drag_h = plans[from].height;
                                    let release_y = (cursor_content_y - drag.grab_offset_y).clamp(0.0, (total_h - drag_h).max(0.0));
                                    drop_release = Some((from, release_y));
                                    if from != to {
                                        drop_commit = Some((from, to, visible[to].pinned));
                                    }
                                }
                            }
                            self.drag = None;
                        }
                    }

                    let active_drag = self.drag.as_ref().filter(|d| d.active).cloned();
                    let lift_p = self.springs.step(ui, K_DRAG_LIFT, if active_drag.is_some() { 1.0 } else { 0.0 }, 36.0, 0.84, 0.0).clamp(0.0, 1.0);

                    let mut target_ys = natural_tops.clone();
                    let mut drop_slot_rect: Option<[f32; 4]> = None;
                    let permute = active_drag
                        .as_ref()
                        .and_then(|d| visible.iter().position(|t| t.id == d.id).map(|from| (from, d.target_idx.min(open_count_vis.saturating_sub(1)), true)))
                        .or_else(|| drop_commit.map(|(from, to, _)| (from, to, false)));
                    if let Some((from, to, show_slot)) = permute {
                        let mut order: Vec<usize> = (0..open_count_vis).collect();
                        if from < order.len() && to < order.len() {
                            let moved = order.remove(from);
                            order.insert(to, moved);
                            let mut y_acc = 0.0;
                            for idx in order {
                                target_ys[idx] = y_acc;
                                if show_slot && idx == from {
                                    drop_slot_rect = Some([r[0], body[1] - off + y_acc, r[2] - 4.0, plans[idx].height - 4.0]);
                                }
                                y_acc += plans[idx].height;
                            }
                        }
                    }

                    // On drop release, re-anchor every row's relative offset to its post-drop base (`target_ys`)
                    // so neighbors stay rock-steady and the dropped card glides smoothly into its landing slot.
                    if let Some((from, release_y)) = drop_release {
                        for (idx, item) in visible.iter().enumerate() {
                            let key = K_ROW_Y_BASE ^ (item.id as u64);
                            if idx == from {
                                self.springs.snap(key, release_y - target_ys[idx]);
                            } else if drop_commit.is_some() {
                                let old_vis_y = natural_tops[idx] + self.springs.value(key, 0.0);
                                self.springs.snap(key, old_vis_y - target_ys[idx]);
                            }
                        }
                    }

                    if let Some(sr) = drop_slot_rect {
                        glass_drop_slot(ui, sr, 11.0);
                    }

                    // Precompute lifted dragged row rect so non-dragged rows tucked behind it clip cleanly
                    // (prevents Painter's text-after-quads pass from bleeding background row text over the lifted card).
                    let dragged_pass: Option<(usize, f32, [f32; 4])> = active_drag.as_ref().and_then(|drag| {
                        let di = visible.iter().position(|t| t.id == drag.id)?;
                        let drag_h = plans[di].height;
                        let cy = (cursor_content_y - drag.grab_offset_y).clamp(0.0, (total_h - drag_h).max(0.0));
                        let ry = body[1] - off + cy;
                        Some((di, cy, [r[0], ry, r[2] - 4.0, drag_h - 4.0]))
                    });

                    // Pass 1: Non-dragged rows. Spring ONLY the relative drag-displacement offset (`0` outside drag)
                    // so rows below an expanding/collapsing task stay in 100% lockstep with `exp_p` (zero overlap!).
                    let saved_a = ui.alpha;
                    if active_drag.is_some() {
                        ui.alpha *= 0.72;
                    }
                    for (i, item) in visible.iter().enumerate() {
                        if dragged_pass.as_ref().is_some_and(|(di, _, _)| *di == i) {
                            continue;
                        }
                        let (base_y, target_delta) = if drop_commit.is_some() {
                            (target_ys[i], 0.0)
                        } else {
                            (natural_tops[i], target_ys[i] - natural_tops[i])
                        };
                        let drag_offset = self.springs.step(ui, K_ROW_Y_BASE ^ (item.id as u64), target_delta, 34.0, 0.84, 0.0);
                        let vis_content_y = base_y + drag_offset;
                        let ry = body[1] - off + vis_content_y;
                        let rh = plans[i].height - 4.0;
                        if ry + rh < body[1] - 6.0 || ry > body[1] + body[3] + 6.0 {
                            continue;
                        }
                        let row = [r[0], ry, r[2] - 4.0, rh];
                        if let Some((_, _, dr)) = dragged_pass {
                            let d_top = dr[1] + 2.0;
                            let d_bot = dr[1] + dr[3] - 2.0;
                            if ry < d_bot && ry + rh > d_top {
                                let row_mid = ry + rh * 0.5;
                                let drag_mid = dr[1] + dr[3] * 0.5;
                                let (clip_top, clip_bot) = if row_mid < drag_mid {
                                    (ry - 2.0, d_top.min(ry + rh + 2.0))
                                } else {
                                    (d_bot.max(ry - 2.0), ry + rh + 2.0)
                                };
                                let ch = clip_bot - clip_top;
                                if ch > 2.0 {
                                    ui.clipped([r[0] - 4.0, clip_top, r[2] + 8.0, ch], |ui| {
                                        self.paint_row(ui, item, &plans[i], row, vis_content_y, plans[i].text_w, line_h, i, 0.0, false, &snap, cursor_content_y);
                                    });
                                }
                                continue;
                            }
                        }
                        self.paint_row(ui, item, &plans[i], row, vis_content_y, plans[i].text_w, line_h, i, 0.0, false, &snap, cursor_content_y);
                    }
                    ui.alpha = saved_a;

                    // Pass 2: Lifted dragged row painted LAST at full brightness on top of everything.
                    if let Some((di, drag_content_y, row)) = dragged_pass {
                        let item = &visible[di];
                        self.paint_row(ui, item, &plans[di], row, drag_content_y, plans[di].text_w, line_h, di, lift_p.max(0.25), true, &snap, cursor_content_y);
                    }
                });

                if let Some((from, to, target_pinned)) = drop_commit {
                    let mut open_ids: Vec<i64> = visible.iter().filter(|t| !t.done).map(|t| t.id).collect();
                    if from < open_ids.len() && to < open_ids.len() {
                        let moved = open_ids.remove(from);
                        open_ids.insert(to, moved);
                        let moved_item = &visible[from];
                        if moved_item.pinned != target_pinned {
                            ui.act(Act::TodoUpdate(
                                self.active_list.clone(),
                                moved_item.id,
                                moved_item.text.clone(),
                                moved_item.priority,
                                target_pinned,
                                moved_item.due_at,
                            ));
                        }
                        ui.act(Act::TodoReorder(self.active_list.clone(), open_ids));
                    }
                }
            }

            // Floating 5s Liquid Glass Undo Capsule nestled cleanly below the shrunk Zone 2 viewport (zero overlap!)
            if undo_p > 0.005 {
                if undo_frac.is_some() {
                    ui.moving = true;
                }
                let uh = 38.0;
                let slide = (1.0 - undo_p) * 14.0;
                let ur = [r[0] + 1.0, body_y + body_h - uh - 2.0 + slide, r[2] - 2.0, uh];
                let msg = self.undo.as_ref().map(|u| u.label.clone()).unwrap_or_else(|| self.last_undo_label.clone());
                let frac = undo_frac.unwrap_or(0.0);
                let mut restore_req = None;
                let prev_a = ui.alpha;
                let prev_e = ui.enabled;
                ui.alpha *= undo_p;
                ui.enabled = prev_e && undo_p > 0.40;
                if glass_undo_bar(ui, &mut self.glass, 0x7001, ur, &msg, bi(lang, "Annuler", "Undo"), frac) {
                    if let Some(u) = self.undo.take() {
                        restore_req = Some((u.list_id, u.items, u.saved_focus));
                    }
                }
                ui.alpha = prev_a;
                ui.enabled = prev_e;
                if let Some((undo_list, undo_items, saved_focus)) = restore_req {
                    if let Some(f) = saved_focus {
                        focus::restore_task(f);
                    }
                    ui.act(Act::TodoRestore(undo_list, undo_items));
                }
            } else if let Some(due_ts) = self.draft_due {
                // Compact removable due-date chip right above the sleek single-capsule composer (only when set!).
                let dl = title_case_first(&format_due(cx, due_ts).0);
                let cw = (ui.measure(&dl, 11.0, 600) + 48.0).clamp(96.0, 196.0);
                let cr = [ui.at(r, 0.0, cw), composer_y - 26.0, cw, 22.0];
                if self.glass.pill(ui, 0x2009, cr, Some(glyph::CALENDAR), &dl, 11.0, accent, Some(accent), false) {
                    self.open_due_picker(DueTarget::Draft, self.draft_due, cx.now);
                }
                let xr = [ui.at(r, cw + 4.0, 22.0), composer_y - 26.0, 22.0, 22.0];
                if self.glass.icon_button(ui, 0x200a, xr, glyph::CLOSE, 9.0, muted, None) {
                    self.draft_due = None;
                }
            }

            // -------------------------------- ZONE 3A: Sleek Single-Capsule Liquid Glass Composer Pill (iOS 26 style)
            let pill_h = 40.0;
            let card_r = [r[0], composer_y, r[2], pill_h];
            let draft_focused = self.focus_field == FocusField::Draft && !sheet_blocks_bg;
            glass_well(ui, card_r, pill_h * 0.5, draft_focused);

            let add_sz = 28.0;
            let ctrl_h = 26.0;
            let ctrl_y = card_r[1] + (pill_h - ctrl_h) * 0.5;
            let prio_w = 38.0;
            let due_w = 26.0;
            let pin_w = 24.0;
            let right_cluster = prio_w + due_w + pin_w + add_sz + 18.0;

            let input_w = (card_r[2] - right_cluster - 8.0).max(80.0);
            let input_r = [ui.at(card_r, 6.0, input_w), card_r[1], input_w, pill_h];
            if ui.clicked(input_r) {
                self.focus_field = FocusField::Draft;
                self.editing_id = None;
            }
            ui.edit_line(
                [input_r[0] + 10.0, input_r[1], (input_r[2] - 12.0).max(20.0), input_r[3]],
                &self.draft,
                cx.t("todos.placeholder"),
                draft_focused.then_some(&mut self.caret),
                12.5,
            );

            // Inline nested Liquid Glass controls inside the right half of the capsule (zero boxy form!)
            let mut rx = card_r[2] - 6.0 - add_sz;
            let can_add = !self.draft.trim().is_empty();
            let add_r = [ui.at(card_r, rx, add_sz), card_r[1] + (pill_h - add_sz) * 0.5, add_sz, add_sz];
            if self.glass.icon_button(ui, 0x2001, add_r, glyph::ADD, 13.0, if can_add { ink_on(accent) } else { muted }, can_add.then_some(accent)) && can_add {
                self.submit_draft(ui);
            }

            rx -= pin_w + 3.0;
            let pin_r = [ui.at(card_r, rx, pin_w), ctrl_y, pin_w, ctrl_h];
            if self.glass.icon_button(ui, 0x2004, pin_r, if self.draft_pinned { glyph::PIN } else { glyph::UNPIN }, 11.0, if self.draft_pinned { accent } else { muted }, self.draft_pinned.then_some(with_alpha(accent, 0.28))) {
                self.draft_pinned = !self.draft_pinned;
            }

            rx -= due_w + 3.0;
            let d_active = self.draft_due.is_some() || self.due_picker.as_ref().is_some_and(|p| p.target == DueTarget::Draft);
            let due_r = [ui.at(card_r, rx, due_w), ctrl_y, due_w, ctrl_h];
            if self.glass.icon_button(ui, 0x2003, due_r, glyph::CALENDAR, 11.5, if d_active { accent } else { muted }, d_active.then_some(with_alpha(accent, 0.28))) {
                self.open_due_picker(DueTarget::Draft, self.draft_due, cx.now);
            }

            rx -= prio_w + 3.0;
            if self.glass.priority_button(ui, 0x2002, [ui.at(card_r, rx, prio_w), ctrl_y, prio_w, ctrl_h], self.draft_priority, true) {
                self.draft_priority = (self.draft_priority + 1) % 3;
            }
        });

        // -------------------------------- OVERLAY SHEETS (Rising bottom-to-top above the bottom anchor bar!)
        ui.enabled = orig_enabled;
        ui.alpha = orig_alpha;
        if cat_p > 0.005 {
            self.paint_categories_sheet(ui, sheet_bounds, sheet_bottom, &lists, cat_p);
        }
        if due_p > 0.005 {
            self.paint_due_sheet(ui, sheet_bounds, sheet_bottom, &all_items, due_p);
        }

        // -------------------------------- ZONE 3B: Rock-Steady Bottom Anchor Bar (Categories button NEVER moves!)
        ui.enabled = orig_enabled;
        ui.alpha = orig_alpha;
        ui.hairline(r[0], bottom_y - 2.0, r[2]);

        let cat_w = (ui.measure(list_name, 12.0, 600) + 32.0).clamp(80.0, 168.0);
        let cat_r = [ui.at(r, 0.0, cat_w), bottom_y + 2.0, cat_w, 26.0];
        let cat_icon = if self.list_menu_open { glyph::DOWN } else { glyph::UP };
        if self.glass.pill(ui, 0x1001, cat_r, Some(cat_icon), list_name, 12.0, text_c, Some(list_dot), self.list_menu_open) {
            self.list_menu_open = !self.list_menu_open;
            if self.list_menu_open {
                self.due_picker = None;
            } else {
                self.renaming_list_id = None;
                self.adding_list = false;
                self.focus_field = FocusField::Draft;
            }
        }

        if done_count > 0 {
            let clear_lbl = format!("{} ({done_count})", bi(lang, "Effacer", "Clear"));
            let cw = (ui.measure(&clear_lbl, cx.size.small, 500) + 30.0).min((r[2] - cat_w - 8.0).max(60.0));
            let cb = [ui.at(r, r[2] - cw, cw), bottom_y + 3.0, cw, 24.0];
            if self.glass.pill(ui, 0x8001, cb, Some(glyph::DELETE), &clear_lbl, cx.size.small, muted, None, false) {
                self.clear_done(ui, &all_items);
            }
        } else {
            let open_lbl = if open_count == 0 {
                cx.t("todos.allDone").to_string()
            } else {
                cx.tf("todos.count", &[("count", &open_count.to_string())])
            };
            let ow = (ui.measure(&open_lbl, cx.size.small, 400) + 4.0).min((r[2] - cat_w - 8.0).max(40.0));
            ui.label(&open_lbl, cx.size.small, 400, ui.at(r, r[2] - ow, ow), ow, bottom_y + 15.0, Align::End, faint);
        }

        FLYOUT_H
    }

    fn tick(&self, cx: &Cx, open: bool) -> Option<f32> {
        let mut next: Option<f32> = focus::next_tick();
        let pick = |a: Option<f32>, b: f32| Some(a.map_or(b, |x| x.min(b)));
        if open && self.undo.is_some() {
            next = pick(next, 0.05);
        }
        if open && self.draft_dirty.is_some() {
            next = pick(next, 0.2);
        }
        let d = cx.data.get(&format!("todos:{}", self.active_list));
        let has_due = list(d, "items").iter().any(|t| !flag(t, "done") && t.get("dueAt").and_then(Value::as_i64).is_some() && !flag(t, "reminded"));
        if has_due {
            next = pick(next, 15.0);
        }
        next
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::icons::{Layers, Pictures};
    use crate::ui::theme;
    use crate::widgets::data::Data;
    use lucent_core::storage::settings::Settings;

    #[test]
    fn calendar_grid_aligns_tuesday_on_monday_first_and_sunday_first() {
        let dec15 = NaiveDate::from_ymd_opt(2026, 12, 15).unwrap(); // Tuesday
        let ru_grid = month_grid(2026, 12, calendar_first_weekday(Lang::Ru));
        let ru_col = ru_grid.iter().position(|&d| d == dec15).unwrap() % 7;
        assert_eq!(ru_col, 1, "Dec 15, 2026 (Tue) must sit in column 1 (Вт) on Monday-first Russian calendar");

        let en_grid = month_grid(2026, 12, calendar_first_weekday(Lang::En));
        let en_col = en_grid.iter().position(|&d| d == dec15).unwrap() % 7;
        assert_eq!(en_col, 2, "Dec 15, 2026 (Tue) must sit in column 2 (Tue) on Sunday-first English calendar");
    }

    #[test]
    fn delete_and_undo_restores_bound_focus_timer() {
        let data = Data::default();
        let settings = Settings::default();
        let theme = theme::theme("obsidian", &settings.accent);
        let size = theme::size(&settings.size);
        let icons = Layers::default();
        let pictures = Pictures::default();
        let cx = Cx { data: &data, settings: &settings, theme: &theme, size: &size, lang: Lang::Ru, rtl: false, now: Local::now(), icons: &icons, pictures: &pictures, card_radius: 14.0, instance: "todos-1" };

        focus::reset();
        focus::start_for_task(77, "default".into(), "Focus task".into(), Some(15), &cx);
        assert_eq!(focus::snapshot(&cx).task_id, Some(77));
        assert!(focus::snapshot(&cx).running);

        // Simulate deleting task 77 -> takes & stops its focus timer cleanly.
        let saved = focus::take_task(77, &cx).expect("saved focus");
        assert_eq!(focus::snapshot(&cx).task_id, None);
        assert!(!focus::snapshot(&cx).running);

        // Simulate Undo -> restores and resumes the exact focus timer on task 77!
        focus::restore_task(saved);
        let restored = focus::snapshot(&cx);
        assert_eq!(restored.task_id, Some(77));
        assert!(restored.running);
        assert!(restored.left.as_secs() > 14 * 60);
        focus::reset();
    }
}
