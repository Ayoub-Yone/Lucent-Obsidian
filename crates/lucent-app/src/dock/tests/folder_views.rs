use super::*;

const GROUP: &str = "lucent:group:1";

#[test]
fn context_menus_offer_a_folder_picker_and_explorer() {
    let mut d = grouped_dock("bottom", 2);
    let choose = |d: &mut Dock, action: Action| {
        let menu = d.menu.as_ref().unwrap();
        let at = midpoint(menu.rows[menu.entries.iter().position(|e| e.action == action).unwrap()]);
        click(d, Button::Left, at)
    };
    d.open_menu(None, (500.0, 210.0), &mut Fixed, 1.0);
    assert_eq!(choose(&mut d, Action::PickFolder), Some(Command::PickFolder));
    let path = r"C:\Projects";
    let mut folder = app(path, &[]);
    folder.pinned_path = Some(path.into());
    folder.launch_path = Some(path.into());
    folder.is_folder = true;
    d.set_apps(vec![folder]);
    d.frame(1.0, &mut Fixed, 1.0);
    let icon = centre(&d, path);
    click(&mut d, Button::Right, icon);
    let entries = &d.menu.as_ref().unwrap().entries;
    assert_eq!(entries[0].label, "Im Explorer öffnen");
    assert!(entries.iter().all(|e| e.action != Action::Uninstall));
    assert_eq!(choose(&mut d, Action::Open), Some(Command::LaunchDirect(path.into())));
}

#[test]
fn folder_inside_a_group_takes_over_its_glass_and_closes_with_the_pin() {
    let mut d = grouped_dock("bottom", 2);
    let folder = &mut d.apps[1].children[0];
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/dock/tests");
    folder.pinned_path = Some(path.to_string_lossy().into_owned());
    folder.launch_path = folder.pinned_path.clone();
    folder.is_folder = true;
    let icon = centre(&d, GROUP);
    click(&mut d, Button::Left, icon);
    let frame = d.frame(1.0, &mut Fixed, 1.0);
    let tile = frame.quads.iter().find(|q| q.tex[0] == 1.0 && q.rect[2] == d.size.icon).unwrap();
    assert_eq!(click(&mut d, Button::Left, midpoint(tile.rect)), None);
    let frame = d.frame(1.0, &mut Fixed, 1.0);
    assert!(!d.groups.busy() && d.folders.busy());
    assert_eq!(frame.group, d.folders.panel);
    assert!(frame.group.is_some() && d.holds());
    // Both the animation and the subsequent idle timer drive the directory reader.
    let mut frame = frame;
    for _ in 0..60 {
        if !frame.moving { break }
        frame = d.frame(1.0 / 30.0, &mut Fixed, 1.0);
    }
    assert!(frame.wake.is_some());
    d.set_apps(vec![app("a", &[])]);
    d.frame(1.0, &mut Fixed, 1.0);
    assert!(!d.folders.busy() && d.group_capture().is_none());
}
