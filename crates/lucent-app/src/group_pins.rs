//! Edit the pin tree and its separate display order together, in one existing dock undo step.

use super::*;
use apps_enum::Pin;

#[derive(Clone, Debug, PartialEq)]
pub enum MemberTarget {
    /// Insertion gap in the displayed strip before detaching the member.
    Slot(usize),
    /// Another launcher or group on the strip.
    Merge(String),
    /// Final member index inside the current group.
    Reorder(usize),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Edit {
    Combine { anchor: String, incoming: String },
    Drop { anchor: String, incoming: Vec<Pin> },
    Detach { group: String, app: String },
    MoveMember { group: String, app: String, to: MemberTarget },
    Ungroup(String),
    Rename(String, String),
}

impl App {
    pub(super) fn edit_group(&mut self, edit: Edit) -> Result<(), String> {
        let mut pins = apps_enum::pins();
        let name = i18n::ui(self.lang, "groups.name");
        let Some(order) = apply(&mut pins, &self.apps, &self.settings.app_order, edit, name) else {
            return Ok(());
        };
        self.persist_pins(pins, order)
    }
}

/// Substitute the anchor in the displayed order, which can differ from the pin list.
/// Keep saved positions of closed apps and leave the unranked tail alone.
fn replace_slot(apps: &[AppEntry], saved: &[String], anchor: &str, replacement: &[Pin]) -> Vec<String> {
    let mut order = saved.to_vec();
    let at = order.iter().position(|id| id == anchor).unwrap_or_else(|| {
        for app in apps.iter().take_while(|a| a.id != anchor) {
            if !order.contains(&app.id) {
                order.push(app.id.clone());
            }
        }
        order.len()
    });
    let mut removed = HashSet::from([anchor.to_ascii_lowercase()]);
    for pin in replacement.iter().flat_map(|p| std::iter::once(p).chain(&p.children)) {
        removed.insert(pin.target.to_ascii_lowercase());
        // A dropped shortcut can absorb an unpinned running app ranked by its exe.
        // Other pinned shortcuts to the same exe have their own launch arguments and slots.
        if let Some(exe) = &pin.exe {
            if apps.iter().any(|a| a.pinned_path.is_none() && a.id.eq_ignore_ascii_case(exe)) {
                removed.insert(exe.to_ascii_lowercase());
            }
        }
    }
    let mut tail = order.split_off(at);
    let keep = |id: &String| !removed.contains(&id.to_ascii_lowercase());
    order.retain(keep);
    tail.retain(keep);
    order.extend(replacement.iter().map(|p| p.target.clone()));
    order.append(&mut tail);
    order
}

fn move_member(pins: &mut Vec<Pin>, apps: &[AppEntry], saved: &[String], group: &str, app: &str, to: MemberTarget, name: &str) -> Option<Vec<String>> {
    let source = pins.iter().position(|p| p.target == group)?;
    let members = &mut pins[source].children;
    let from = members.iter().position(|p| p.target == app)?;
    if members.len() < 2 || members[from].is_group() {
        return None;
    }
    if let MemberTarget::Reorder(index) = to {
        if index >= members.len() || index == from {
            return None;
        }
        let pin = members.remove(from);
        members.insert(index, pin);
        return Some(saved.to_vec());
    }

    // Work on a copy until the destination accepts the member. A stale target or duplicate
    // must not detach a shortcut, dissolve the source group or produce an undo step.
    let mut next = pins.clone();
    apps_enum::detach_pin(&mut next, group, app).then_some(())?;
    let member = next.remove(source + 1);
    let survivor = (!next[source].is_group()).then(|| next[source].target.clone());
    let mut order = match to {
        MemberTarget::Slot(slot) => {
            if slot > apps.len() {
                return None;
            }
            let visible = ui::drag::order_by(apps.to_vec(), |a| &a.id, saved, 0);
            let (updated, order) = insert_pins(next, vec![member], saved, &visible, slot)?;
            next = updated;
            order
        }
        MemberTarget::Merge(id) => {
            if id == group || id == app {
                return None;
            }
            let target = apps.iter().find(|a| a.id == id)?;
            let anchor = apps_enum::pin_for_app(target)?;
            if target.pinned_path.is_some() && !pins.iter().any(|p| p.target == anchor.target) {
                return None;
            }
            // A stale running entry may now be a member of the source. Never let shortcut
            // resolution redirect this edit to the surviving pin or consume a duplicate.
            if pins[source].children.iter().any(|p| p.matches(&anchor))
                || next.iter().any(|p| p.matches(&member) || p.children.iter().any(|c| c.matches(&member)))
            {
                return None;
            }
            let dest = apps_enum::group_pins(&mut next, anchor, vec![member], name)?;
            let merged = next.iter().find(|p| p.target == dest)?;
            replace_slot(apps, saved, &id, std::slice::from_ref(merged))
        }
        MemberTarget::Reorder(_) => unreachable!(),
    };
    // The slot calculation used the original strip, where a pair still occupied one place.
    // Its last member inherits that place even when an older saved rank exists for it.
    if let Some(last) = survivor {
        let mut replaced = false;
        order.retain_mut(|id| {
            if id.eq_ignore_ascii_case(group) && !replaced {
                id.clone_from(&last);
                replaced = true;
                true
            } else {
                !id.eq_ignore_ascii_case(group) && !id.eq_ignore_ascii_case(&last)
            }
        });
    }
    *pins = next;
    Some(order)
}

fn apply(pins: &mut Vec<Pin>, apps: &[AppEntry], saved: &[String], edit: Edit, name: &str) -> Option<Vec<String>> {
    let pin = |id: &str| apps.iter().find(|app| app.id == id).and_then(apps_enum::pin_for_app);
    let combine = |pins: &mut Vec<Pin>, anchor: &str, incoming| {
        let id = apps_enum::group_pins(pins, pin(anchor)?, incoming, name)?;
        let group = pins.iter().find(|p| p.target == id)?;
        Some(replace_slot(apps, saved, anchor, std::slice::from_ref(group)))
    };
    match edit {
        Edit::Combine { anchor, incoming } => combine(pins, &anchor, vec![pin(&incoming)?]),
        Edit::Drop { anchor, incoming } => combine(pins, &anchor, incoming),
        Edit::MoveMember { group, app, to } => move_member(pins, apps, saved, &group, &app, to, name),
        Edit::Rename(group, name) => apps_enum::rename_group(pins, &group, &name).then(|| saved.to_vec()),
        Edit::Detach { group, app } => {
            let i = pins.iter().position(|p| p.target == group)?;
            // The core leaves the group (or its last member), then the detached pin.
            let count = pins[i].children.len().min(2);
            apps_enum::detach_pin(pins, &group, &app).then(|| replace_slot(apps, saved, &group, &pins[i..i + count]))
        }
        Edit::Ungroup(group) => {
            let i = pins.iter().position(|p| p.target == group)?;
            let count = pins[i].children.len();
            apps_enum::ungroup_pins(pins, &group).then(|| replace_slot(apps, saved, &group, &pins[i..i + count]))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pin(id: &str) -> Pin {
        Pin { target: id.into(), name: id.into(), icon_key: id.into(), exe: None, folder: false, children: Vec::new() }
    }

    fn app(id: &str) -> AppEntry {
        AppEntry {
            is_folder: false,
            id: id.into(), name: id.into(), icon_key: id.into(), pinned_path: Some(id.into()),
            exe_path: None, launch_path: Some(id.into()), windows: vec![], is_active: false, children: vec![],
        }
    }

    fn group(members: &[&str]) -> Pin {
        Pin { children: members.iter().map(|s| pin(s)).collect(), ..pin("lucent:group:one") }
    }

    fn move_app(app: &str, to: MemberTarget) -> Edit {
        Edit::MoveMember { group: "lucent:group:one".into(), app: app.into(), to }
    }

    #[test]
    fn reorder_moves_the_original_member_to_its_final_index_only() {
        let mut source = group(&["a", "b", "c"]);
        source.children[0].icon_key = "custom".into();
        let member = source.children[0].clone();
        let saved = ["closed", source.target.as_str()].map(String::from);
        let mut pins = vec![source.clone()];
        let order = apply(&mut pins, &[], &saved, move_app("a", MemberTarget::Reorder(2)), "").unwrap();
        assert_eq!(order, saved);
        assert_eq!(pins[0].children, [pin("b"), pin("c"), member]);
        apply(&mut pins, &[], &order, move_app("a", MemberTarget::Reorder(0)), "").unwrap();
        assert_eq!(pins, [source]);
    }

    #[test]
    fn slot_is_measured_before_a_pair_dissolves_in_display_order() {
        let g = "lucent:group:one";
        let apps = ["a", g, "b", "c"].map(app);
        // The visible order is c, group, b, a. Both members have an old saved rank.
        let saved = ["closed", "c", "X", "y", g, "b"].map(String::from);
        for (slot, expected) in [(0, ["x", "c", "y", "b", "a"]), (2, ["c", "y", "x", "b", "a"]), (4, ["c", "y", "b", "a", "x"])] {
            let mut pins = vec![pin("a"), group(&["x", "y"]), pin("b"), pin("c")];
            let order = apply(&mut pins, &apps, &saved, move_app("x", MemberTarget::Slot(slot)), "").unwrap();
            assert_eq!(order[0], "closed");
            assert!(!order.iter().any(|id| id == g));
            let shown = ui::drag::order_by(pins, |pin| &pin.target, &order, 0);
            assert_eq!(shown.into_iter().map(|p| p.target).collect::<Vec<_>>(), expected);
        }
    }

    #[test]
    fn slot_with_no_saved_order_keeps_remaining_members_and_unranked_tail() {
        let g = "lucent:group:one";
        let apps = ["a", g, "b"].map(app);
        let mut pins = vec![pin("a"), group(&["x", "y", "z"]), pin("b")];
        let order = apply(&mut pins, &apps, &[], move_app("y", MemberTarget::Slot(1)), "").unwrap();
        assert_eq!(order, ["a", "y"]);
        assert_eq!(pins[1].children, [pin("x"), pin("z")]);
        assert_eq!(pins[3], pin("y"));
    }

    #[test]
    fn merging_into_an_unranked_group_replaces_the_source_pair_in_place() {
        let source = group(&["x", "y"]);
        let dest = "lucent:group:two";
        let other = Pin { name: "Tools".into(), children: vec![pin("d"), pin("e")], ..pin(dest) };
        let apps = ["a", source.target.as_str(), "b", dest].map(app);
        let mut pins = vec![pin("a"), source, pin("b"), other];
        let saved = ["closed", "b"].map(String::from);
        let edit = move_app("x", MemberTarget::Merge(dest.into()));
        let order = apply(&mut pins, &apps, &saved, edit, "App group").unwrap();
        assert_eq!(order, ["closed", "b", "a", "y", dest]);
        assert_eq!(pins[1], pin("y"));
        assert_eq!(pins[3].name, "Tools");
        assert_eq!(pins[3].children, [pin("d"), pin("e"), pin("x")]);
    }

    #[test]
    fn merging_onto_a_running_app_groups_it_in_its_displayed_slot() {
        let source = group(&["x", "y", "z"]);
        let id = source.target.clone();
        let running = AppEntry { pinned_path: None, exe_path: Some("new.exe".into()), ..app("new.exe") };
        let apps = [app(&id), app("a"), running];
        let mut pins = vec![source, pin("a")];
        let saved = ["new.exe", "closed", id.as_str()].map(String::from);
        let edit = move_app("y", MemberTarget::Merge("new.exe".into()));
        let order = apply(&mut pins, &apps, &saved, edit, "App group").unwrap();
        assert_eq!(order, [pins[2].target.as_str(), "closed", id.as_str()]);
        assert_eq!(pins[0].children, [pin("x"), pin("z")]);
        assert_eq!(pins[2].name, "App group");
        assert_eq!(pins[2].children[0].target, "new.exe");
        assert_eq!(pins[2].children[1], pin("y"));
    }

    #[test]
    fn rejected_member_moves_leave_the_source_pair_intact() {
        let source = group(&["x", "y"]);
        let id = source.target.clone();
        let dest = "lucent:group:two";
        let apps = [app(&id), app("stale"), app(dest), AppEntry { pinned_path: None, launch_path: None, ..app("window") }];
        let original = vec![source, Pin { children: vec![pin("d"), pin("X")], ..pin(dest) }];
        for edit in [
            move_app("gone", MemberTarget::Slot(0)),
            move_app("y", MemberTarget::Slot(apps.len() + 1)),
            move_app("y", MemberTarget::Reorder(1)),
            move_app("x", MemberTarget::Reorder(2)),
            move_app("y", MemberTarget::Merge(id.clone())),
            move_app("y", MemberTarget::Merge("y".into())),
            move_app("y", MemberTarget::Merge("missing".into())),
            move_app("y", MemberTarget::Merge("stale".into())),
            move_app("y", MemberTarget::Merge("window".into())),
            move_app("x", MemberTarget::Merge(dest.into())),
            move_app("x", MemberTarget::Slot(0)),
        ] {
            let mut pins = original.clone();
            assert!(apply(&mut pins, &apps, &[], edit.clone(), "App group").is_none(), "{edit:?}");
            assert_eq!(pins, original);
        }
    }

    #[test]
    fn combine_uses_the_anchor_slot_and_ungroup_expands_it_in_place() {
        let mut pins = vec![pin("a"), pin("b"), pin("c")];
        let apps = ["a", "b", "c"].map(app);
        let saved = ["c", "closed", "a", "b"].map(String::from);
        let edit = Edit::Combine { anchor: "b".into(), incoming: "c".into() };
        let order = apply(&mut pins, &apps, &saved, edit, "App-Gruppe").unwrap();
        let id = pins[1].target.clone();
        assert_eq!(pins[1].name, "App-Gruppe");
        assert_eq!(order, ["closed", "a", id.as_str()]);
        let expanded = apply(&mut pins, &[], &order, Edit::Ungroup(id), "").unwrap();
        assert_eq!(expanded, ["closed", "a", "b", "c"]);
    }

    #[test]
    fn adding_to_an_existing_group_keeps_its_rank_name_and_identity() {
        let mut pins = vec![group(&["b", "c"]), pin("a"), pin("d")];
        let id = pins[0].target.clone();
        pins[0].name = "Tools".into();
        let apps = [AppEntry { children: vec![app("b"), app("c")], launch_path: None, ..app(&id) }, app("a"), app("d")];
        let saved = ["a", id.as_str(), "closed", "d"].map(String::from);
        let edit = Edit::Combine { anchor: id.clone(), incoming: "d".into() };
        let order = apply(&mut pins, &apps, &saved, edit.clone(), "App group").unwrap();
        assert_eq!(order, ["a", id.as_str(), "closed"]);
        assert_eq!(pins[0].name, "Tools");
        assert_eq!(pins[0].children, [pin("b"), pin("c"), pin("d")]);
        assert!(apply(&mut pins, &apps, &order, edit, "App group").is_none());
    }

    #[test]
    fn explorer_drop_ranks_only_the_prefix_before_an_unranked_running_anchor() {
        let mut pins = vec![pin("a")];
        let running = |id: &str| AppEntry { pinned_path: None, exe_path: Some(id.into()), ..app(id) };
        let apps = [app("a"), running("x.exe"), running("y.exe"), running("z.exe")];
        let saved = ["closed", "x.exe"].map(String::from);
        let shortcut = Pin { exe: Some("X.EXE".into()), ..pin("x.lnk") };
        let edit = Edit::Drop { anchor: "y.exe".into(), incoming: vec![shortcut.clone(), pin("d")] };
        let order = apply(&mut pins, &apps, &saved, edit, "App group").unwrap();
        assert_eq!(order, ["closed", "a", pins[1].target.as_str()]);
        assert_eq!(pins[1].children[1..], [shortcut, pin("d")]);
    }

    #[test]
    fn detaching_returns_a_pin_to_the_dock_and_dissolves_a_pair() {
        let mut pins = vec![pin("a"), group(&["b", "c", "d"])];
        let id = pins[1].target.clone();
        let saved = [id.as_str(), "a"].map(String::from);
        let detach = |app: &str| Edit::Detach { group: id.clone(), app: app.into() };
        let order = apply(&mut pins, &[], &saved, detach("c"), "").unwrap();
        assert_eq!(order, [id.as_str(), "c", "a"]);
        let order = apply(&mut pins, &[], &order, detach("b"), "").unwrap();
        assert_eq!(order, ["d", "b", "c", "a"]);
    }

    #[test]
    fn rename_preserves_identity_and_ignores_stale_or_repeated_edits() {
        let mut pins = vec![group(&["b", "c"])];
        let id = pins[0].target.clone();
        let saved = ["closed", id.as_str()].map(String::from);
        let rename = Edit::Rename(id.clone(), " Tools ".into());
        assert_eq!(apply(&mut pins, &[], &saved, rename.clone(), "").unwrap(), saved);
        assert_eq!(pins[0].name, "Tools");
        assert_eq!(pins[0].target, id);
        assert!(apply(&mut pins, &[], &saved, rename, "").is_none());
        assert!(apply(&mut pins, &[], &saved, Edit::Ungroup("gone".into()), "").is_none());
    }
}
