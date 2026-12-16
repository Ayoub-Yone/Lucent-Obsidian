//! Dock groups live in the regular pin list, so undo, profiles and pin edits use the same snapshot.

use super::{APPS_FOLDER_PREFIX, AppEntry, Pin, is_shortcut};

const PREFIX: &str = "lucent:group:";

impl Pin {
    pub fn is_group(&self) -> bool {
        !self.children.is_empty() || self.target.starts_with(PREFIX)
    }

    /// Two spellings of a target, or a program and a shortcut already pinned for it.
    pub fn matches(&self, other: &Self) -> bool {
        if self.target.eq_ignore_ascii_case(&other.target) {
            return true;
        }
        // Distinct shortcuts can open different profiles or documents with the same executable.
        matches!((&self.exe, &other.exe), (Some(a), Some(b)) if a.eq_ignore_ascii_case(b))
            && !(is_shortcut(&self.target) && is_shortcut(&other.target))
    }
}

impl AppEntry {
    pub fn is_group(&self) -> bool {
        !self.children.is_empty() || self.id.starts_with(PREFIX)
    }

    /// Flatten a dock entry for consumers interested in individual applications, such as Alt+Tab.
    pub fn members(&self) -> &[Self] {
        if self.is_group() { &self.children } else { std::slice::from_ref(self) }
    }

    pub fn into_members(self) -> impl Iterator<Item = Self> {
        let (single, children) = if self.is_group() { (None, self.children) } else { (Some(self), Vec::new()) };
        single.into_iter().chain(children)
    }
}

/// Turn a dock item into a persistent pin without resolving shortcuts on the UI thread.
/// A web app's process is its browser. Only its AppsFolder target identifies the app.
pub fn pin_for_app(app: &AppEntry) -> Option<Pin> {
    let launch = app.pinned_path.as_ref().or(app.launch_path.as_ref())?;
    // Store app executables may be inaccessible or replaced on each update.
    // Their shell icon key is also the stable AppsFolder launch target.
    let packaged = app.pinned_path.is_none() && app.icon_key.starts_with(APPS_FOLDER_PREFIX);
    let target = if packaged { &app.icon_key } else { launch };
    let exe = if app.pinned_path.is_none() && launch.starts_with(APPS_FOLDER_PREFIX) { None } else { app.exe_path.clone() };
    Some(Pin {
        target: target.clone(),
        name: app.name.clone(),
        icon_key: app.icon_key.clone(),
        exe,
        folder: app.is_folder,
        children: app.children.iter().map(pin_for_app).collect::<Option<_>>()?,
    })
}

/// Prefer the persisted shortcut, including its arguments and icon, over a drop of the matching exe.
/// A stale group or an app that has already moved into a group cannot be claimed by a new drop.
fn resolve(pins: &[Pin], pin: Pin) -> Option<Pin> {
    if let Some(saved) = pins.iter().find(|p| p.target.eq_ignore_ascii_case(&pin.target)) {
        return Some(saved.clone());
    }
    if pin.is_group() || pin.target.trim().is_empty() || pins.iter().any(|p| p.children.iter().any(|c| c.matches(&pin))) {
        return None;
    }
    Some(pins.iter().find(|p| p.matches(&pin)).cloned().unwrap_or(pin))
}

/// Drop apps onto an app or a group. The anchor keeps its position and precedes new members.
/// Inputs may also be launchable running apps or resolved Explorer pins. A no-op changes nothing.
pub fn group_pins(pins: &mut Vec<Pin>, anchor: Pin, incoming: Vec<Pin>, name: &str) -> Option<String> {
    let anchor = resolve(pins, anchor)?;
    let replaced = anchor.target.clone();
    let mut group = if anchor.is_group() {
        anchor
    } else {
        let name = name.trim();
        if name.is_empty() {
            return None;
        }
        let target = format!("{PREFIX}{:032x}", windows::core::GUID::new().ok()?.to_u128());
        Pin { icon_key: target.clone(), target, name: name.into(), exe: None, folder: false, children: vec![anchor] }
    };
    let start = group.children.len();
    for candidate in incoming {
        let Some(pin) = resolve(pins, candidate) else { continue };
        if pin.is_group() || group.children.iter().any(|c| c.matches(&pin)) {
            continue;
        }
        group.children.push(pin);
    }
    if group.children.len() == start {
        return None;
    }
    // Remove only the resolved targets. A second shortcut for the same program may carry different arguments.
    let added = &group.children[start..];
    pins.retain(|p| !added.iter().any(|child| child.target == p.target));
    let id = group.target.clone();
    if let Some(i) = pins.iter().position(|p| p.target == replaced) {
        pins[i] = group;
    } else {
        pins.push(group);
    }
    Some(id)
}

/// Put a child back beside its group. The last member becomes a regular pin in the group's slot.
pub fn detach_pin(pins: &mut Vec<Pin>, group: &str, target: &str) -> bool {
    let Some(i) = pins.iter().position(|p| p.target == group && p.is_group()) else { return false };
    let Some(child) = pins[i].children.iter().position(|p| p.target == target) else { return false };
    let pin = pins[i].children.remove(child);
    pins.insert(i + 1, pin);
    if pins[i].children.len() < 2 {
        ungroup_pins(pins, group);
    }
    true
}

pub fn ungroup_pins(pins: &mut Vec<Pin>, group: &str) -> bool {
    let Some(i) = pins.iter().position(|p| p.target == group && p.is_group()) else { return false };
    let children = std::mem::take(&mut pins[i].children);
    pins.splice(i..=i, children);
    true
}

pub fn rename_group(pins: &mut [Pin], group: &str, name: &str) -> bool {
    let name = name.trim();
    let Some(pin) = pins.iter_mut().find(|p| p.target == group && p.is_group()) else { return false };
    if name.is_empty() || name == pin.name {
        return false;
    }
    pin.name = name.to_string();
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{AppWindow, RawWindow, pinned_app, with_pin, without_pin};

    fn pin(target: &str) -> Pin {
        Pin {
            target: target.into(), name: target.into(), icon_key: target.into(),
            exe: target.ends_with(".exe").then(|| target.into()), folder: false, children: Vec::new(),
        }
    }

    #[test]
    fn legacy_pins_round_trip_and_grouping_preserves_the_original_launcher() {
        let old = r#"{"target":"Launch.lnk","name":"Work","iconKey":"Custom","exe":"Browser.exe"}"#;
        let shortcut: Pin = serde_json::from_str(old).unwrap();
        assert_eq!(serde_json::to_string(&shortcut).unwrap(), old);
        let mut pins = vec![shortcut.clone(), pin("X"), pin("Missing.lnk"), pin("Y")];
        let id = group_pins(&mut pins, pin("Missing.lnk"), vec![pin("browser.exe"), pin("Tools"), pin("TOOLS")], " Work ").unwrap();
        assert_eq!((pins[0].target.as_str(), pins[1].target.as_str(), pins[2].target.as_str()), ("X", id.as_str(), "Y"));
        assert_eq!(pins[1].name, "Work");
        assert_eq!(pins[1].children, [pin("Missing.lnk"), shortcut.clone(), pin("Tools")]);
        let mut restored: Vec<Pin> = serde_json::from_str(&serde_json::to_string(&pins).unwrap()).unwrap();
        assert_eq!(restored, pins);
        assert!(!rename_group(&mut restored, &id, "   "));
        assert!(rename_group(&mut restored, &id, " New name "));
        assert_eq!(restored[1].name, "New name");
        assert!(ungroup_pins(&mut restored, &id));
        assert_eq!(restored, [pin("X"), pin("Missing.lnk"), shortcut, pin("Tools"), pin("Y")]);
        assert_eq!(without_pin(pins, &id), restored);
    }

    #[test]
    fn distinct_links_to_one_program_keep_their_own_targets_and_icons() {
        let link = |file: &str| Pin { exe: Some("Browser.exe".into()), ..pin(file) };
        let personal = link("Personal.lnk");
        let work = link("Work.LNK");
        let school = link("School.lnk");
        let mut pins = vec![personal.clone(), pin("Tools")];
        let incoming = vec![work.clone(), school.clone(), link("work.lnk")];
        let id = group_pins(&mut pins, pin("Tools"), incoming, "Profiles").unwrap();
        assert_eq!(pins[0], personal);
        assert_eq!(pins[1].children, [pin("Tools"), work.clone(), school.clone()]);
        assert!(work.matches(&pin("browser.exe")));
        assert_eq!(with_pin(pins.clone(), "browser.exe".into(), "Browser".into(), "icon".into(), Some("browser.exe".into())), pins);
        assert!(ungroup_pins(&mut pins, &id));
        assert_eq!(pins, [personal, pin("Tools"), work, school]);
    }

    #[test]
    fn adding_and_detaching_members_preserves_order_and_collapses_a_singleton() {
        let mut pins = Vec::new();
        let id = group_pins(&mut pins, pin("a.exe"), vec![pin("b.exe")], "Apps").unwrap();
        let anchor = pins[0].clone();
        let incoming = ["c.exe", "d.exe", "e.exe", "f.exe"].map(pin);
        assert_eq!(group_pins(&mut pins, anchor, incoming.into(), "New").as_ref(), Some(&id));
        assert_eq!(pins[0].children.len(), 6);
        assert_eq!(pins[0].name, "Apps");
        assert!(!detach_pin(&mut pins, &id, "absent"));
        for item in ["f.exe", "e.exe", "d.exe", "c.exe", "b.exe"] {
            assert!(detach_pin(&mut pins, &id, item));
        }
        assert_eq!(pins, ["a.exe", "b.exe", "c.exe", "d.exe", "e.exe", "f.exe"].map(pin));
        assert!(!ungroup_pins(&mut pins, &id));
    }

    #[test]
    fn duplicate_stale_and_nested_drops_leave_stored_pins_alone() {
        let mut pins = vec![pin("a.exe"), pin("b.exe")];
        let initial = pins.clone();
        assert!(group_pins(&mut pins, pin("a.exe"), vec![pin("A.exe")], "Apps").is_none());
        assert_eq!(pins, initial);
        let id = group_pins(&mut pins, pin("a.exe"), vec![pin("b.exe")], "Apps").unwrap();
        let grouped = pins.clone();
        let anchor = pins[0].clone();
        assert!(group_pins(&mut pins, anchor.clone(), vec![pin("a.exe")], "Other").is_none());
        assert!(group_pins(&mut pins, pin("c.exe"), vec![anchor.clone()], "Other").is_none());
        assert!(group_pins(&mut pins, pin("c.exe"), vec![pin("b.exe")], "Other").is_none());
        assert_eq!(with_pin(pins.clone(), "A.exe".into(), "A".into(), "a".into(), None), grouped);
        assert_eq!(pins, grouped);
        assert!(ungroup_pins(&mut pins, &id));
        assert!(group_pins(&mut pins, anchor, vec![pin("c.exe")], "Other").is_none());
        assert_eq!(pins, initial);
    }

    #[test]
    fn grouped_apps_keep_their_own_windows_and_launch_paths() {
        let mut pins = vec![];
        let web = pin(r"shell:AppsFolder\WebApp");
        group_pins(&mut pins, pin("browser.exe"), vec![web.clone()], "Apps").unwrap();
        let raw = [RawWindow {
            hwnd: Default::default(), title: "Website".into(), exe: "Browser.exe".into(),
            app_id: Some("WebApp".into()), aumid: None,
        }];
        let mut used = [false];
        let group = pinned_app(pins[0].clone(), &raw, &mut used, &|w| AppWindow {
            hwnd: 42, title: w.title.clone(), is_minimized: false, is_active: true,
        });
        assert!(used[0] && group.is_active && group.is_group());
        assert!(group.launch_path.is_none() && group.windows.is_empty());
        assert_eq!(pin_for_app(&group).as_ref(), Some(&pins[0]));
        assert!(group.members()[0].windows.is_empty());
        let mut app = group.into_members().nth(1).unwrap();
        assert_eq!(app.windows[0].hwnd, 42);
        assert_eq!(app.launch_path, Some(web.target.clone()));
        app.pinned_path = None;
        app.exe_path = Some("browser.exe".into());
        assert_eq!(pin_for_app(&app), Some(web));
        app.icon_key = r"shell:AppsFolder\StoreApp".into();
        app.launch_path = Some(r"C:\WindowsApps\Package_1.2\app.exe".into());
        app.exe_path = app.launch_path.clone();
        let packaged = pin_for_app(&app).unwrap();
        assert_eq!(packaged.target, app.icon_key);
        assert_eq!(packaged.exe, app.exe_path);
        app.launch_path = None;
        assert!(pin_for_app(&app).is_none());
    }
}
