//! Shared Focus / Pomodoro timer state synchronized live between the Pomodoro widget and the Todos widget.
//!
//! Starting a focus round or quick countdown on a task inside Todos immediately drives the Pomodoro dock tile
//! (and vice-versa). Completion is claimed atomically so only one toast fires even when both tiles are visible.

use std::time::{Duration, Instant};

use lucent_core::i18n::bi;
use parking_lot::Mutex;

use super::Cx;
use crate::toast::{Toast, ToastAction};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Phase {
    Focus,
    Break,
}

pub(crate) fn next_phase(phase: Phase, round: u32) -> (Phase, u32) {
    match phase {
        Phase::Focus => (Phase::Break, round),
        Phase::Break => (Phase::Focus, if round >= 4 { 1 } else { round + 1 }),
    }
}

#[derive(Debug)]
struct FocusInner {
    phase: Phase,
    round: u32,
    ends: Option<Instant>,
    remaining: Option<Duration>,
    custom_total: Option<Duration>,
    task_id: Option<i64>,
    task_list: Option<String>,
    task_title: Option<String>,
}

impl FocusInner {
    const fn initial() -> Self {
        Self {
            phase: Phase::Focus,
            round: 1,
            ends: None,
            remaining: None,
            custom_total: None,
            task_id: None,
            task_list: None,
            task_title: None,
        }
    }

    fn total(&self, cx: &Cx) -> Duration {
        if let Some(d) = self.custom_total {
            return d;
        }
        let m = if self.phase == Phase::Focus { cx.settings.pomodoro_focus_minutes } else { cx.settings.pomodoro_break_minutes };
        Duration::from_secs(m.max(1) as u64 * 60)
    }

    fn left(&self, cx: &Cx) -> Duration {
        match self.ends {
            Some(e) => e.saturating_duration_since(Instant::now()),
            None => self.remaining.unwrap_or_else(|| self.total(cx)),
        }
    }
}

static STATE: Mutex<FocusInner> = Mutex::new(FocusInner::initial());

#[derive(Clone, Debug)]
pub(crate) struct FocusSnapshot {
    pub phase: Phase,
    pub round: u32,
    pub running: bool,
    pub left: Duration,
    pub total: Duration,
    pub task_id: Option<i64>,
    pub task_list: Option<String>,
    pub task_title: Option<String>,
}

pub(crate) fn snapshot(cx: &Cx) -> FocusSnapshot {
    let s = STATE.lock();
    FocusSnapshot {
        phase: s.phase,
        round: s.round,
        running: s.ends.is_some(),
        left: s.left(cx),
        total: s.total(cx),
        task_id: s.task_id,
        task_list: s.task_list.clone(),
        task_title: s.task_title.clone(),
    }
}

pub(crate) fn toggle(cx: &Cx) {
    let mut s = STATE.lock();
    if s.ends.is_some() {
        let left = s.left(cx);
        s.remaining = Some(left);
        s.ends = None;
    } else {
        let left = s.left(cx);
        s.ends = Some(Instant::now() + left);
    }
}

pub(crate) fn reset() {
    *STATE.lock() = FocusInner::initial();
}

/// Bind and start a focus timer on `task_id`. `custom_minutes = None` uses Settings' Pomodoro focus duration.
pub(crate) fn start_for_task(task_id: i64, list_id: String, title: String, custom_minutes: Option<u32>, cx: &Cx) {
    let mut s = STATE.lock();
    s.phase = Phase::Focus;
    s.custom_total = custom_minutes.map(|m| Duration::from_secs(m.max(1) as u64 * 60));
    let total = s.total(cx);
    s.remaining = Some(total);
    s.ends = Some(Instant::now() + total);
    s.task_id = Some(task_id);
    s.task_list = Some(list_id);
    s.task_title = Some(title);
}

/// Snapshot of a task-bound focus timer captured when deleting that task so Undo can restore it seamlessly.
#[derive(Clone, Debug)]
pub(crate) struct SavedTaskFocus {
    task_id: i64,
    list_id: String,
    title: String,
    remaining: Duration,
    custom_total: Option<Duration>,
    phase: Phase,
    round: u32,
    was_running: bool,
}

/// If `task_id` currently owns the focus timer, stop it and return a snapshot that [`restore_task`] can resume.
pub(crate) fn take_task(task_id: i64, cx: &Cx) -> Option<SavedTaskFocus> {
    let mut s = STATE.lock();
    if s.task_id != Some(task_id) {
        return None;
    }
    let was_running = s.ends.is_some();
    let remaining = s.left(cx);
    let saved = SavedTaskFocus {
        task_id,
        list_id: s.task_list.take().unwrap_or_default(),
        title: s.task_title.take().unwrap_or_default(),
        remaining,
        custom_total: s.custom_total.take(),
        phase: s.phase,
        round: s.round,
        was_running,
    };
    s.ends = None;
    s.remaining = None;
    s.task_id = None;
    Some(saved)
}

/// Restore a previously taken task-bound focus timer (used by Undo after task deletion).
pub(crate) fn restore_task(saved: SavedTaskFocus) {
    if saved.remaining.is_zero() {
        return;
    }
    let mut s = STATE.lock();
    s.phase = saved.phase;
    s.round = saved.round;
    s.custom_total = saved.custom_total;
    s.remaining = Some(saved.remaining);
    s.ends = if saved.was_running { Some(Instant::now() + saved.remaining) } else { None };
    s.task_id = Some(saved.task_id);
    s.task_list = Some(saved.list_id);
    s.task_title = Some(saved.title);
}

/// If the bound task is completed, canceled, or deleted, stop and unbind it cleanly.
pub(crate) fn clear_task(task_id: i64) {
    let mut s = STATE.lock();
    if s.task_id == Some(task_id) {
        s.ends = None;
        s.remaining = None;
        s.custom_total = None;
        s.task_id = None;
        s.task_list = None;
        s.task_title = None;
    }
}

/// Update the displayed title if the bound task was renamed inline.
pub(crate) fn update_task_title(task_id: i64, title: &str) {
    let mut s = STATE.lock();
    if s.task_id == Some(task_id) {
        s.task_title = Some(title.to_string());
    }
}

/// Atomically finish an expired timer once and return the resulting toast.
pub(crate) fn poll_finish(cx: &Cx) -> Option<Toast> {
    let mut s = STATE.lock();
    let ends = s.ends?;
    if Instant::now() < ends {
        return None;
    }
    let was_custom = s.custom_total.is_some();
    let bound_id = s.task_id;
    let bound_list = s.task_list.clone();
    let bound_title = s.task_title.clone();
    let focus_done = s.phase == Phase::Focus;
    let round = s.round;

    s.ends = None;
    s.remaining = None;
    s.custom_total = None;
    if was_custom {
        s.task_id = None;
        s.task_list = None;
        s.task_title = None;
    } else {
        (s.phase, s.round) = next_phase(s.phase, s.round);
    }

    if let (Some(id), Some(list_id), Some(task_title)) = (bound_id, bound_list, bound_title) {
        let title = if was_custom {
            bi(cx.lang, "Minuteur de tâche terminé", "Task timer finished").to_string()
        } else {
            cx.tf("pomodoro.focusDone", &[("round", &round.to_string())])
        };
        return Some(Toast {
            action_label: Some(bi(cx.lang, "Marquer terminée", "Mark done").into()),
            action: Some(ToastAction::TodoDone { list_id, id }),
            ..Toast::new(format!("focus-task-{}-{}", id, cx.now.timestamp_millis()), "todo", title, Some(task_title)).lasting(15_000)
        });
    }

    let title = if focus_done {
        cx.tf("pomodoro.focusDone", &[("round", &round.to_string())])
    } else {
        cx.t("pomodoro.breakDone").to_string()
    };
    let subtitle = if focus_done {
        cx.tf("pomodoro.takeBreak", &[("minutes", &cx.settings.pomodoro_break_minutes.to_string())])
    } else {
        cx.tf("pomodoro.ready", &[("round", &s.round.to_string())])
    };
    Some(Toast::new(format!("pomodoro-{}", cx.now.timestamp_millis()), "system", title, Some(subtitle)))
}

pub(crate) fn next_tick() -> Option<f32> {
    STATE.lock().ends.map(|e| e.saturating_duration_since(Instant::now()).as_secs_f32().fract().max(0.02) + 0.01)
}
