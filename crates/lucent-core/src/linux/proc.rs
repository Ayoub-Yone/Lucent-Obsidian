//! /proc, and programs started from Lucent.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The program a process runs; for an interpreter (python…) the interpreter.
pub fn exe(pid: u32) -> Option<String> {
    let p = std::fs::read_link(format!("/proc/{pid}/exe")).ok()?;
    Some(p.to_string_lossy().trim_end_matches(" (deleted)").to_string())
}

pub fn pids() -> Vec<u32> {
    std::fs::read_dir("/proc").into_iter().flatten().flatten().filter_map(|e| e.file_name().to_str()?.parse().ok()).collect()
}

/// Its program's file name (`comm` is cut at 15 letters).
pub fn name(pid: u32) -> Option<String> {
    exe(pid).and_then(|e| Path::new(&e).file_name().map(|n| n.to_string_lossy().into_owned())).or_else(|| std::fs::read_to_string(format!("/proc/{pid}/comm")).ok().map(|s| s.trim().to_string()))
}

/// `(parent, start time in clock ticks)`
pub fn stat(pid: u32) -> Option<(u32, u64)> {
    let s = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The name, in brackets, may hold spaces and brackets.
    let f: Vec<&str> = s[s.rfind(')')? + 1..].split_whitespace().collect();
    Some((f.get(1)?.parse().ok()?, f.get(19)?.parse().ok()?))
}

pub fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| "/".into())
}

pub fn config() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()).map(PathBuf::from).unwrap_or_else(|| home().join(".config"))
}

pub fn data() -> PathBuf {
    std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()).map(PathBuf::from).unwrap_or_else(|| home().join(".local/share"))
}

/// The user's folder of a kind (`PICTURES`), in their language.
pub fn user_dir(kind: &str) -> Option<PathBuf> {
    let text = std::fs::read_to_string(config().join("user-dirs.dirs")).ok()?;
    let v = text.lines().find_map(|l| l.trim().strip_prefix(&format!("XDG_{kind}_DIR="))).map(|v| v.trim_matches('"'))?;
    Some(match v.strip_prefix("$HOME") {
        Some(rest) => home().join(rest.trim_start_matches('/')),
        None => PathBuf::from(v),
    })
}

pub fn which(program: &str) -> Option<PathBuf> {
    if program.contains('/') {
        return Some(PathBuf::from(program)).filter(|p| p.is_file());
    }
    std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(program)).find(|p| p.is_file())
}

/// Starts a program that outlives Lucent, with the user's own surroundings, not Lucent's stand-ins for Windows' ones.
pub fn start(cmd: &mut Command) -> Result<(), String> {
    use std::os::unix::process::CommandExt;
    for v in ["APPDATA", "LOCALAPPDATA", "USERPROFILE"] {
        cmd.env_remove(v);
    }
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).process_group(0);
    let what = cmd.get_program().to_string_lossy().into_owned();
    let mut child = cmd.spawn().map_err(|e| format!("{what}: {e}"))?;
    // Waited for, else it stays in the process list as a zombie.
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// The programs that are a part of Lucent: their windows are ours.
pub static HELPERS: parking_lot::Mutex<Vec<u32>> = parking_lot::Mutex::new(Vec::new());

pub fn kill(pid: u32) -> Result<(), String> {
    let p = rustix::process::Pid::from_raw(pid as i32).ok_or("no such program")?;
    rustix::process::kill_process(p, rustix::process::Signal::KILL).map_err(|e| e.to_string())
}

/// What a short command prints.
pub fn output(program: &str, args: &[&str]) -> Option<String> {
    let o = Command::new(program).args(args).stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    o.status.success().then(|| String::from_utf8_lossy(&o.stdout).into_owned())
}

/// A value of KDE's settings files (`kdeglobals`, group, key), the user's then the system's.
pub fn kde(file: &str, group: &str, key: &str) -> Option<String> {
    let dirs = std::iter::once(config()).chain([config().join("kdedefaults")]).chain(std::env::var("XDG_CONFIG_DIRS").unwrap_or_else(|_| "/etc/xdg".into()).split(':').map(PathBuf::from).collect::<Vec<_>>());
    dirs.into_iter().find_map(|d| ini(&std::fs::read_to_string(d.join(file)).ok()?, group, key))
}

/// `[group]` … `key=value`. Pure.
pub fn ini(text: &str, group: &str, key: &str) -> Option<String> {
    let head = format!("[{group}]");
    text.lines().map(str::trim).skip_while(|l| *l != head).skip(1).take_while(|l| !l.starts_with('[')).find_map(|l| {
        let (k, v) = l.split_once('=')?;
        // `Key[$e]`: KDE's flags.
        (k.trim().split('[').next()? == key).then(|| v.trim().to_string())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kde_settings_are_read_in_their_group() {
        let t = "[A]\nTheme=x\n\n[Icons]\nTheme[$e]=char-white\n[B]\nOther=1";
        assert_eq!(ini(t, "Icons", "Theme").as_deref(), Some("char-white"));
        assert_eq!(ini(t, "B", "Theme"), None);
    }

    #[test]
    fn this_very_process_is_read_from_proc() {
        let me = std::process::id();
        assert!(exe(me).is_some() && stat(me).is_some() && pids().contains(&me));
    }
}
