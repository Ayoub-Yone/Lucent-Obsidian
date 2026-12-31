//! Start at login: an entry in `~/.config/autostart`, as any program of the desktop. The desktop's own settings page lists
//! it, and turning it off there is respected.

use std::path::{Path, PathBuf};

use lucent_core::storage::settings::{LaunchMethod, Settings};

type Method = Option<LaunchMethod>;

pub type Startup = std::thread::JoinHandle<Result<bool, String>>;

/// Nothing starts at login before the user asks for it.
pub fn load(db: &lucent_core::storage::db::Db) -> Result<(Settings, bool), String> {
    if let Some(s) = Settings::try_load(db)? {
        return Ok((s, false));
    }
    let settings = Settings { launch_at_login: false, ..Settings::fresh() };
    settings.save(db)?;
    Ok((settings, true))
}

pub fn selected(s: &Settings) -> Method {
    s.launch_at_login.then_some(s.launch_method)
}

fn entry() -> PathBuf {
    lucent_core::win32::proc::config().join("autostart/lucent-obsidian.desktop")
}

/// The menu entry's command quotes the program as this one does.
fn text(exe: &Path) -> String {
    let exe = exe.to_string_lossy().replace('\\', "\\\\").replace('"', "\\\"").replace('$', "\\$").replace('`', "\\`").replace('%', "%%");
    format!("[Desktop Entry]\nType=Application\nName=Lucent Obsidian\nIcon=lucent-obsidian\nExec=\"{exe}\"\nX-KDE-autostart-phase=2\n")
}

fn write(file: &Path, on: bool, keep: bool) -> Result<(), String> {
    if !on {
        return match std::fs::remove_file(file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
            _ => Ok(()),
        };
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let new = text(&exe);
    // At start: an entry that starts this program is left as the user may have changed it (`Hidden=true`).
    if keep && std::fs::read_to_string(file).is_ok_and(|t| new.lines().filter(|l| l.starts_with("Exec=")).all(|l| t.lines().any(|x| x == l))) {
        return Ok(());
    }
    std::fs::create_dir_all(file.parent().ok_or("no folder")?).and_then(|()| std::fs::write(file, new)).map_err(|e| e.to_string())
}

pub fn apply(_old: Method, new: Method) -> Result<(), String> {
    write(&entry(), new.is_some(), false)
}

pub fn start(s: &Settings, _fresh: bool) -> Startup {
    let on = selected(s).is_some();
    std::thread::spawn(move || write(&entry(), on, true).map(|()| false))
}

pub fn remove_task() -> Result<(), String> {
    write(&entry(), false, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_entry_comes_and_goes_and_keeps_what_the_user_changed() {
        let dir = std::env::temp_dir().join(format!("lucent-autostart-{}", std::process::id()));
        let file = dir.join("a/lucent-obsidian.desktop");
        write(&file, false, false).unwrap();
        write(&file, true, true).unwrap();
        let first = std::fs::read_to_string(&file).unwrap();
        assert!(first.contains("Exec=\""));
        let off = format!("{first}Hidden=true\n");
        std::fs::write(&file, &off).unwrap();
        write(&file, true, true).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), off);
        write(&file, true, false).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), first);
        write(&file, false, false).unwrap();
        assert!(!file.exists());
        std::fs::remove_dir_all(dir).unwrap();
        assert!(text(Path::new("/a b/50%/$x")).contains("Exec=\"/a b/50%%/\\$x\""));
    }
}
