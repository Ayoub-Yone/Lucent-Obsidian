//! An app's own menu: the actions of its menu entry, and the files it opened last.

use super::{apps_enum, desktop, recent};

/// One row: what it is called and what it runs. `recent`: a file, opened with the app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub title: String,
    pub file: String,
    pub args: String,
    pub recent: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    /// A list the app named itself.
    Named(String),
    /// Files it opened last.
    Recent,
    Tasks,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub kind: Kind,
    pub items: Vec<Item>,
}

/// Run a row, as a click on it in the taskbar's own list does. `target`: what the app's icon launches.
pub fn open(target: &str, item: &Item) -> Result<(), String> {
    if item.recent {
        return apps_enum::open_files_with(target, vec![item.file.clone()]).or_else(|_| apps_enum::shell_open(&item.file, None));
    }
    apps_enum::launch_with(target, &item.file, &item.args)
}

pub fn read(target: &str, exe: Option<&str>, _window: Option<isize>) -> Vec<Group> {
    let Some(e) = desktop::of_target(target).or_else(|| desktop::of_window("", exe)) else { return Vec::new() };
    let mut out = Vec::new();
    let program = desktop::program(&e.exec).unwrap_or_default();
    let name = program.rsplit('/').next().unwrap_or_default();
    let mut files = Vec::new();
    for (path, _, apps) in recent::read() {
        let its = apps.iter().any(|a| desktop::program(a).is_some_and(|p| p.rsplit('/').next() == Some(name)));
        if its && files.len() < 8 && std::path::Path::new(&path).exists() {
            files.push(Item { title: path.rsplit('/').next().unwrap_or(&path).to_string(), file: path, args: String::new(), recent: true });
        }
    }
    if !files.is_empty() {
        out.push(Group { kind: Kind::Recent, items: files });
    }
    let tasks: Vec<Item> = e.actions.iter().map(|(id, name, _)| Item { title: name.clone(), file: e.path.clone(), args: id.clone(), recent: false }).collect();
    if !tasks.is_empty() {
        out.push(Group { kind: Kind::Tasks, items: tasks });
    }
    out
}
