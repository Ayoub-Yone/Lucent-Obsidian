use super::*;
use crate::group_pins::MemberTarget;

const GROUP: &str = "lucent:group:1";

fn opened(position: &str, members: usize) -> Dock {
    let mut d = grouped_dock(position, members);
    let at = midpoint(d.icon_rect(GROUP).unwrap());
    click(&mut d, Button::Left, at);
    assert!(d.frame(1.0, &mut Fixed, 1.0).group.is_some());
    d
}

fn tile(d: &mut Dock, member: usize) -> (f32, f32) {
    let layer = d.icons.peek(&format!("pin{member}.exe")).unwrap();
    let frame = d.frame(1.0, &mut Fixed, 1.0);
    let q = frame.quads.iter().find(|q| q.tex[0] == 1.0 && q.tex[1] == layer as f32 && q.rect[2] == d.size.icon).unwrap();
    midpoint(q.rect)
}

fn expected(app: &str, to: MemberTarget) -> Option<Command> {
    Some(Command::Group(Edit::MoveMember { group: GROUP.into(), app: app.into(), to }))
}

fn gap(d: &Dock, left: &str, right: &str) -> (f32, f32) {
    let a = midpoint(d.icon_rect(left).unwrap());
    let b = midpoint(d.icon_rect(right).unwrap());
    ((a.0 + b.0) * 0.5, (a.1 + b.1) * 0.5)
}

#[test]
fn drag_to_gap_previews_the_single_remaining_app_on_every_edge() {
    for edge in ["bottom", "top", "left", "right"] {
        let mut d = opened(edge, 2);
        let source = tile(&mut d, 0);
        let dest = gap(&d, GROUP, "c");
        d.pointer_down(Button::Left, source);
        d.pointer_move(dest);
        let frame = d.frame(1.0, &mut Fixed, 1.0);
        assert_eq!(d.pin_slot, Some(2), "{edge}");
        assert!(d.holds_pointer() && d.pin_marker().is_some() && d.groups.drop_on.is_none());
        assert!(frame.quads.iter().any(|q| q.tex[0] == 1.0 && q.tex[1] == 1.0 &&
            q.rect[2] == d.size.icon && inside(frame.pill, midpoint(q.rect))), "{edge}");
        assert_eq!(d.apps[1].children.len(), 2);
        assert_eq!(d.pointer_up(Button::Left, dest, &mut Fixed, 1.0), expected("pin0", MemberTarget::Slot(2)));
        assert!(d.frame(1.0, &mut Fixed, 1.0).group.is_none());
        assert!(!d.holds_pointer() && d.pin_marker().is_none());
    }
}

#[test]
fn precise_drop_can_create_or_extend_a_different_group_and_uses_the_release_point() {
    for existing in [false, true] {
        let mut d = opened("bottom", 4);
        if existing {
            d.apps[2].children = vec![app("x", &[]), app("y", &[])];
            d.apps[2].launch_path = None;
        }
        let source = tile(&mut d, 1);
        let dest = midpoint(d.icon_rect("c").unwrap());
        let between = gap(&d, "a", GROUP);
        d.pointer_down(Button::Left, source);
        d.pointer_move(dest);
        let f = d.frame(1.0, &mut Fixed, 1.0);
        assert!(d.pin_marker().is_none());
        assert_eq!(d.groups.drop_on.as_deref(), Some("c"));
        let key = if existing { "groups.add" } else { "groups.create" };
        assert!(f.texts.iter().any(|t| t.text == i18n::ui(d.lang, key)));
        d.pointer_move(between);
        assert!(d.pin_marker().is_some() && d.groups.drop_on.is_none());
        assert_eq!(d.pointer_up(Button::Left, dest, &mut Fixed, 1.0), expected("pin1", MemberTarget::Merge("c".into())));
    }
}

#[test]
fn inside_the_group_preview_is_stable_and_the_group_stays_open() {
    let mut d = opened("bottom", 5);
    let source = tile(&mut d, 0);
    let dest = tile(&mut d, 4);
    d.pointer_down(Button::Left, source);
    d.pointer_move(dest);
    for _ in 0..3 {
        assert_eq!(tile(&mut d, 1), source);
        assert_eq!(d.apps[1].children[0].id, "pin0");
        assert!(d.pin_marker().is_none() && d.groups.drop_on.is_none());
    }
    assert_eq!(d.pointer_up(Button::Left, dest, &mut Fixed, 1.0), expected("pin0", MemberTarget::Reorder(4)));
    assert!(d.frame(1.0, &mut Fixed, 1.0).group.is_some());
}

#[test]
fn aborts_never_launch_remove_or_duplicate_a_member_and_refresh_after_drag() {
    let mut d = opened("bottom", 2);
    let source = tile(&mut d, 1);
    let parent = midpoint(d.icon_rect(GROUP).unwrap());
    let dest = gap(&d, "a", GROUP);
    for back in [source, parent, (1.0, 1.0)] {
        d.pointer_down(Button::Left, source);
        d.pointer_move(dest);
        d.pointer_move(back);
        assert!(d.groups.drop_on.is_none() && d.pin_marker().is_none());
        assert_eq!(d.pointer_up(Button::Left, back, &mut Fixed, 1.0), None);
        assert!(d.frame(1.0, &mut Fixed, 1.0).group.is_some());
    }
    d.pointer_down(Button::Left, source);
    d.pointer_move(dest);
    let mut updated = d.apps.clone();
    updated.push(app("new", &[]));
    d.set_apps(updated);
    assert_eq!(d.apps.len(), 3);
    assert!(d.dismiss());
    assert_eq!(d.pointer_up(Button::Left, dest, &mut Fixed, 1.0), None);
    assert!(d.pin_marker().is_none() && !d.holds_pointer());
    assert_eq!(d.apps.len(), 4);
    assert_eq!(d.apps[1].children.len(), 2);
}

#[test]
fn small_motion_still_clicks_but_fast_drag_without_a_move_event_detaches() {
    let mut d = opened("bottom", 2);
    let source = tile(&mut d, 1);
    d.pointer_down(Button::Left, source);
    let near = (source.0 + 1.0, source.1 - 2.0);
    d.pointer_move(near);
    assert_eq!(d.pointer_up(Button::Left, near, &mut Fixed, 1.0), Some(Command::Activate(42)));
    let mut d = opened("bottom", 2);
    let dest = gap(&d, "a", GROUP);
    d.pointer_down(Button::Left, source);
    assert_eq!(d.pointer_up(Button::Left, dest, &mut Fixed, 1.0), expected("pin1", MemberTarget::Slot(1)));
}
