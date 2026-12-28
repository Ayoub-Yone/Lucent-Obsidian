//! Small widget state that outlives Lucent (running timers): JSON in the notes table, like the folder's and the image
//! frame's. Every dock showing the widget hears of a change through its note.
//!
//! Times are Unix milliseconds, not `Instant`s: they mean the same after a restart or a reboot.

use serde::{Serialize, de::DeserializeOwned};

use super::{Act, Cx};

/// The link between a widget's state and its note `<kind>:<instance>`.
#[derive(Default, Debug)]
pub struct Kept {
    asked: bool,
    /// The note as last received, and as last written here.
    seen: Option<String>,
    own: Option<String>,
}

impl Kept {
    /// Once per frame (or `unseen`), before the state is used: asks for the note the first time, then gives the stored state each
    /// time it changed elsewhere. The answer to a `save` comes frames later: until then the older note is not news.
    pub fn sync<T: DeserializeOwned + Default>(&mut self, cx: &Cx, acts: &mut Vec<Act>, kind: &str) -> Option<T> {
        self.sync_note(cx, acts, &format!("{kind}:{}", cx.instance))
    }

    /// `sync` for a note that every instance of the widget shares.
    pub fn sync_note<T: DeserializeOwned + Default>(&mut self, cx: &Cx, acts: &mut Vec<Act>, id: &str) -> Option<T> {
        if !self.asked {
            self.asked = true;
            acts.push(Act::LoadNote(id.into()));
        }
        let raw = cx.data.get(&format!("note:{id}")).as_str()?;
        if self.seen.as_deref() == Some(raw) {
            return None;
        }
        self.seen = Some(raw.to_string());
        if self.own.as_deref() == Some(raw) {
            return None;
        }
        self.own = Some(raw.to_string());
        // Nothing stored yet, or a note this version cannot read: a fresh widget.
        Some(serde_json::from_str(raw).unwrap_or_default())
    }

    pub fn save<T: Serialize>(&mut self, cx: &Cx, acts: &mut Vec<Act>, kind: &str, state: &T) {
        self.save_note(acts, &format!("{kind}:{}", cx.instance), state);
    }

    pub fn save_note<T: Serialize>(&mut self, acts: &mut Vec<Act>, id: &str, state: &T) {
        let Ok(raw) = serde_json::to_string(state) else { return };
        acts.push(Act::NoteSave(id.into(), raw.clone()));
        self.own = Some(raw);
    }
}

#[cfg(test)]
mod tests {
    use lucent_core::i18n::Lang;
    use serde_json::Value;

    use super::super::ui::{Input, pointer::with_data};
    use super::super::{Act, Data, DockWidget, Span, make};
    use crate::dock::Button;

    const TILE: [f32; 4] = [0.0, 0.0, 206.0, 38.0];

    /// One frame of `w`'s tile (a click at `at` first), then what the notes table answers reaches `data`.
    fn frame(w: &mut Box<dyn DockWidget>, data: &mut Data, at: Option<(f32, f32)>) -> Vec<Act> {
        let mut input = Input::default();
        if let Some((x, y)) = at {
            input.cursor = (x, y);
            input.press_at = Some((x, y, Button::Left));
            input.release = Some((x, y, Button::Left));
        }
        let mut acts = Vec::new();
        with_data(&mut input, Lang::En, &data.clone(), &mut acts, |ui| w.tile(ui, TILE, Span::Two));
        for a in &acts {
            if let Act::NoteSave(id, text) = a {
                data.apply(&format!("note:{id}"), Value::String(text.clone()));
            }
        }
        acts
    }

    fn note(data: &Data, id: &str) -> Value {
        data.get(&format!("note:{id}")).as_str().and_then(|s| serde_json::from_str(s).ok()).unwrap_or_default()
    }

    fn toasts(acts: &[Act]) -> Vec<String> {
        acts.iter().filter_map(|a| if let Act::Toast(t) = a { Some(t.id.clone()) } else { None }).collect()
    }

    fn saves(acts: &[Act]) -> usize {
        acts.iter().filter(|a| matches!(a, Act::NoteSave(..))).count()
    }

    #[test]
    fn a_timer_started_before_a_restart_still_runs_after_it() {
        // Play is left of reset: centre at 206 - 8 - 24 - 4 - 14 (Pomodoro), 206 - 8 - 24 - 6 - 12 (Stopwatch).
        for (id, field, play) in [("pomodoro", "ends", 156.0), ("stopwatch", "started", 156.0)] {
            let mut data = Data::default();
            let mut w = make(id).unwrap();
            assert!(matches!(&frame(&mut w, &mut data, None)[..], [Act::LoadNote(n)] if *n == format!("{id}:media")));
            assert_eq!(saves(&frame(&mut w, &mut data, Some((play, 19.0)))), 1, "{id}: play is stored");
            let at = note(&data, &format!("{id}:media"))[field].as_i64().expect("running");
            // Lucent starts again: a new widget reads the same note, and a click pauses what was running.
            let mut again = make(id).unwrap();
            assert_eq!(saves(&frame(&mut again, &mut data, None)), 0, "{id}: reading changes nothing");
            assert_eq!(note(&data, &format!("{id}:media"))[field].as_i64(), Some(at));
            frame(&mut again, &mut data, Some((play, 19.0)));
            assert!(note(&data, &format!("{id}:media"))[field].is_null(), "{id}: it was running");
        }
    }

    #[test]
    fn a_timer_that_ended_while_lucent_was_closed_says_so_once() {
        for (id, raw) in [
            ("clock", r#"{"kind":"countdown","ends":1000,"minutes":5}"#),
            ("pomodoro", r#"{"phase":"focus","round":2,"ends":1000,"remaining":null}"#),
        ] {
            let mut data = Data::default();
            data.apply(&format!("note:{id}:media"), Value::String(raw.into()));
            // Two docks paint it before either hears of the other: the same toast, which replaces itself.
            let (mut a, mut b) = (make(id).unwrap(), make(id).unwrap());
            let mut other = data.clone();
            let first = toasts(&frame(&mut a, &mut data, None));
            assert_eq!(first.len(), 1, "{id}");
            assert_eq!(first, toasts(&frame(&mut b, &mut other, None)), "{id}");
            for w in [&mut a, &mut b, &mut make(id).unwrap()] {
                assert!(toasts(&frame(w, &mut data, None)).is_empty(), "{id}: said once");
            }
        }
    }

    /// What the widget does on time with its dock hidden (no tile drawn).
    fn unseen(w: &mut Box<dyn DockWidget>, data: &Data) -> (Option<f32>, Vec<Act>) {
        let mut acts = Vec::new();
        let left = with_data(&mut Input::default(), Lang::En, data, &mut acts, |ui| {
            let cx = ui.cx;
            w.unseen(cx, ui.acts)
        });
        (left, acts)
    }

    #[test]
    fn a_focus_round_of_the_study_card_is_counted_once_and_never_over_an_unread_log() {
        let ended = chrono::Local::now().timestamp_millis() - 1;
        let mut data = Data::default();
        data.apply("note:pomodoro:media", Value::String(format!(r#"{{"phase":"focus","round":1,"ends":{ended},"remaining":null}}"#)));
        let mut w = make("study").unwrap();
        let (left, acts) = unseen(&mut w, &data);
        assert!(left.is_some() && saves(&acts) == 0 && toasts(&acts).is_empty(), "the log is not read yet: it waits");
        data.apply("note:study-log:media", Value::String("[[1000,25]]".into()));
        let mut twin = make("study").unwrap();
        for w in [&mut w, &mut twin] {
            let (_, acts) = unseen(w, &data);
            assert_eq!(toasts(&acts).len(), 1);
            let log = acts.iter().find_map(|a| match a { Act::NoteSave(id, raw) if id == "study-log:media" => Some(raw.clone()), _ => None }).expect("saved");
            assert_eq!(log, format!("[[{ended},25]]"), "the round, and nothing older than sixty days");
        }
    }

    #[test]
    fn a_timer_ends_on_time_with_the_bar_hidden() {
        let now = chrono::Local::now().timestamp_millis();
        for (id, raw) in [
            ("clock", format!(r#"{{"kind":"countdown","ends":{},"minutes":1}}"#, now + 30_000)),
            ("pomodoro", format!(r#"{{"phase":"focus","round":1,"ends":{},"remaining":null}}"#, now + 30_000)),
        ] {
            let mut data = Data::default();
            data.apply(&format!("note:{id}:media"), Value::String(raw));
            let mut w = make(id).unwrap();
            // Never drawn: it still reads its note and says when it ends.
            let (left, acts) = unseen(&mut w, &data);
            assert!(left.is_some_and(|s| (29.0..=30.0).contains(&s)), "{id}: {left:?}");
            assert!(toasts(&acts).is_empty(), "{id}");
            // Its end comes while the bar is still hidden: the toast, and the note says it is over.
            let ended = format!(r#"{{"kind":"countdown","ends":{},"minutes":1}}"#, now - 1);
            let ended = if id == "clock" { ended } else { format!(r#"{{"phase":"focus","round":1,"ends":{},"remaining":null}}"#, now - 1) };
            data.apply(&format!("note:{id}:media"), Value::String(ended));
            let (left, acts) = unseen(&mut w, &data);
            assert_eq!((left, toasts(&acts).len(), saves(&acts)), (None, 1, 1), "{id}");
        }
        // A stopwatch has no end: nothing to wake for.
        let mut data = Data::default();
        data.apply("note:stopwatch:media", Value::String(format!(r#"{{"started":{now},"accumulated":0}}"#)));
        assert_eq!(unseen(&mut make("stopwatch").unwrap(), &data).0, None);
    }

    #[test]
    fn a_click_is_not_undone_by_the_older_note() {
        let mut data = Data::default();
        data.apply("note:stopwatch:media", Value::String(r#"{"started":null,"accumulated":5000}"#.into()));
        let mut w = make("stopwatch").unwrap();
        frame(&mut w, &mut data, None);
        // The save is not answered yet: this frame and the next still see the old note.
        let mut old = data.clone();
        frame(&mut w, &mut old, Some((156.0, 19.0)));
        assert_eq!(saves(&frame(&mut w, &mut data, Some((156.0, 19.0)))), 1);
        assert!(note(&data, "stopwatch:media")["started"].is_null(), "the second click paused it");
        // A note from a newer version is a fresh widget, not a crash.
        data.apply("note:stopwatch:media", Value::String("{bad".into()));
        frame(&mut w, &mut data, None);
    }
}
