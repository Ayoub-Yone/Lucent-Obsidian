use super::*;

const GROUP: &str = "lucent:group:1";

#[test]
fn pull_a_whole_group_from_any_edge_without_moving_or_duplicating_its_pin() {
    for edge in ["top", "bottom", "left", "right"] {
        let mut d = grouped_dock(edge, 5);
        let icon = midpoint(d.icon_rect(GROUP).unwrap());
        let away = |offset: f32| match edge {
            "left" => (icon.0 + offset, icon.1),
            "right" => (icon.0 - offset, icon.1),
            "top" => (icon.0, icon.1 + offset),
            _ => (icon.0, icon.1 - offset),
        };
        let dest = away(140.0);
        d.pointer_down(Button::Left, icon);
        d.pointer_move(away(12.0));
        assert_eq!(d.tear_off(), None);
        let halfway = away((if d.side() { d.screen_pill()[2] } else { d.screen_pill()[3] }) * 0.5 + PULL_OUT * 0.5);
        d.pointer_move(halfway);
        assert!(d.can_cancel_app_gesture() && d.tear_off().is_none());
        let preview = d.frame(1.0, &mut Fixed, 1.0);
        assert!(preview.quads[preview.over.0..].iter().any(|q| inside(q.rect, halfway)));
        d.pointer_move(dest);
        assert_eq!(d.tear_off(), Some(Command::FloatGroup(GROUP.into(), dest)), "{edge}");
        assert!(!d.holds_pointer() && !d.widgets.input.down);
        assert_eq!(d.tear_off(), None);
        assert_eq!(d.pointer_up(Button::Left, dest, &mut Fixed, 1.0), None);
        assert_eq!(d.apps[1].id, GROUP);
        assert_eq!(d.apps[1].children.len(), 5);
        assert!(d.pin_marker().is_none() && !d.groups.busy());

        // A release can be delivered before the last pointer move.
        d.pointer_down(Button::Left, icon);
        assert_eq!(d.pointer_up(Button::Left, dest, &mut Fixed, 1.0), Some(Command::FloatGroup(GROUP.into(), dest)));
        assert!(!d.holds_pointer() && !d.widgets.input.down);
    }
}

#[test]
fn moving_along_the_bar_reorders_and_only_group_pins_can_float() {
    let mut d = grouped_dock("bottom", 2);
    let icon = centre(&d, GROUP);
    let app = centre(&d, "a");
    let first = (app.0 - 4.0, app.1);
    d.pointer_down(Button::Left, icon);
    d.pointer_move(first);
    assert_eq!(d.tear_off(), None);
    assert_eq!(d.pointer_up(Button::Left, first, &mut Fixed, 1.0),
        Some(Command::SaveOrder(vec![GROUP.into(), "a".into(), "c".into()])));

    let mut d = grouped_dock("bottom", 2);
    d.pointer_down(Button::Left, app);
    d.pointer_move((app.0, app.1 - 135.0));
    assert_eq!(d.tear_off(), None);
    d.dismiss();
    d.pointer_down(Button::Left, icon);
    d.pointer_move(first);
    d.dismiss();
    d.pointer_move((icon.0, icon.1 - 135.0));
    assert_eq!(d.tear_off(), None);
    assert!(!d.holds_pointer());
}

#[test]
fn context_menu_offers_a_floating_group() {
    let mut d = grouped_dock("bottom", 2);
    let choose = |d: &mut Dock, action: Action| {
        let menu = d.menu.as_ref().unwrap();
        let at = midpoint(menu.rows[menu.entries.iter().position(|e| e.action == action).unwrap()]);
        click(d, Button::Left, at)
    };
    let icon = centre(&d, GROUP);
    click(&mut d, Button::Right, icon);
    assert!(matches!(choose(&mut d, Action::FloatGroup), Some(Command::FloatGroup(id, (_, y))) if id == GROUP && y < icon.1));
}
