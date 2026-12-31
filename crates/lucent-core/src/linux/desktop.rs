//! Menu entries (`.desktop` files): what an app is on Linux. Its path is what Lucent pins and launches, as a shortcut's
//! path on Windows.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;

use super::proc;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Entry {
    /// `org.kde.dolphin`
    pub id: String,
    pub path: String,
    pub name: String,
    pub exec: String,
    pub icon: String,
    /// Not in the menu (NoDisplay, Hidden, another desktop's).
    pub hidden: bool,
    pub terminal: bool,
    pub wm_class: String,
    pub dir: String,
    pub categories: Vec<String>,
    /// (id, name, exec): « New window »…
    pub actions: Vec<(String, String, String)>,
}

/// `fr_FR`, `fr`: the languages names are read in, best first.
fn languages() -> Vec<String> {
    let l = ["LC_ALL", "LC_MESSAGES", "LANG"].iter().find_map(|v| std::env::var(v).ok().filter(|s| !s.is_empty())).unwrap_or_default();
    let full = l.split(['.', '@']).next().unwrap_or_default().to_string();
    let short = full.split('_').next().unwrap_or_default().to_string();
    vec![full, short]
}

fn unescape(v: &str) -> String {
    let mut out = String::new();
    let mut it = v.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('s') => out.push(' '),
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('\\') => out.push('\\'),
            Some(c) => out.extend(['\\', c]),
            None => out.push('\\'),
        }
    }
    out
}

/// A `.desktop` file's text. None: not a program. Pure.
pub fn parse(text: &str, id: &str, path: &str, langs: &[String], desktops: &[String]) -> Option<Entry> {
    let mut groups: HashMap<&str, HashMap<&str, &str>> = HashMap::new();
    let mut group = "";
    for l in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        if let Some(g) = l.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            group = g;
        } else if let Some((k, v)) = l.split_once('=') {
            groups.entry(group).or_default().entry(k.trim()).or_insert(v.trim());
        }
    }
    let main = groups.get("Desktop Entry")?;
    let get = |g: &HashMap<&str, &str>, k: &str| g.get(k).map(|v| unescape(v)).unwrap_or_default();
    let local = |g: &HashMap<&str, &str>, k: &str| langs.iter().find_map(|l| g.get(format!("{k}[{l}]").as_str()).map(|v| unescape(v))).unwrap_or_else(|| get(g, k));
    let yes = |k: &str| main.get(k).is_some_and(|v| *v == "true");
    let list = |k: &str| get(main, k).split(';').filter(|s| !s.is_empty()).map(String::from).collect::<Vec<_>>();
    if main.get("Type").is_some_and(|t| *t != "Application") || !main.contains_key("Exec") && !yes("DBusActivatable") {
        return None;
    }
    let (only, not) = (list("OnlyShowIn"), list("NotShowIn"));
    let elsewhere = !only.is_empty() && !only.iter().any(|d| desktops.contains(d)) || not.iter().any(|d| desktops.contains(d));
    let actions = list("Actions").into_iter().filter_map(|a| groups.get(format!("Desktop Action {a}").as_str()).map(|g| (local(g, "Name"), get(g, "Exec"), a))).filter(|a| !a.1.is_empty()).map(|(n, e, a)| (a, n, e)).collect();
    Some(Entry {
        id: id.into(),
        path: path.into(),
        name: local(main, "Name"),
        exec: get(main, "Exec"),
        icon: local(main, "Icon"),
        hidden: yes("NoDisplay") || yes("Hidden") || elsewhere,
        terminal: yes("Terminal"),
        wm_class: get(main, "StartupWMClass"),
        dir: get(main, "Path"),
        categories: list("Categories"),
        actions,
    })
}

pub fn read(path: &Path, id: &str) -> Option<Entry> {
    let desktops: Vec<String> = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_else(|_| "KDE".into()).split(':').map(String::from).collect();
    parse(&std::fs::read_to_string(path).ok()?, id, &path.to_string_lossy(), &languages(), &desktops)
}

/// Where menu entries are, the user's own first: it hides the system's one of the same name.
pub fn folders() -> Vec<PathBuf> {
    let system = std::env::var("XDG_DATA_DIRS").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    let mut out: Vec<PathBuf> = Vec::new();
    for d in std::iter::once(proc::data()).chain(system.split(':').map(PathBuf::from)).chain([proc::data().join("flatpak/exports/share"), "/var/lib/flatpak/exports/share".into()]) {
        let d = d.join("applications");
        if d.is_dir() && !out.contains(&d) {
            out.push(d);
        }
    }
    out
}

fn scan() -> Vec<Entry> {
    fn walk(root: &Path, dir: &Path, seen: &mut std::collections::HashSet<String>, out: &mut Vec<Entry>) {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(root, &p, seen, out);
            } else if p.extension().is_some_and(|x| x == "desktop") {
                let id = p.strip_prefix(root).unwrap_or(&p).with_extension("").to_string_lossy().replace('/', "-");
                if seen.insert(id.clone()) {
                    out.extend(read(&p, &id));
                }
            }
        }
    }
    let (mut seen, mut out) = (Default::default(), Vec::new());
    for f in folders() {
        walk(&f, &f, &mut seen, &mut out);
    }
    out
}

type Cache = Option<(Instant, Vec<Option<std::time::SystemTime>>, Arc<Vec<Entry>>)>;

/// Every entry, hidden ones too. Read again when a folder changed.
pub fn all() -> Arc<Vec<Entry>> {
    static CACHE: Mutex<Cache> = Mutex::new(None);
    let mut c = CACHE.lock();
    let stamp = || folders().iter().map(|f| std::fs::metadata(f).and_then(|m| m.modified()).ok()).collect::<Vec<_>>();
    if let Some((at, old, list)) = c.as_mut() {
        if at.elapsed() < Duration::from_secs(3) {
            return list.clone();
        }
        // An entry edited in place does not touch its folder.
        if at.elapsed() < Duration::from_secs(300) && stamp() == *old {
            return list.clone();
        }
    }
    let list = Arc::new(scan());
    *c = Some((Instant::now(), stamp(), list.clone()));
    list
}

/// The entry of a pin or a hit: its path, or its id behind the shared code's « packaged app » prefix.
pub fn of_target(target: &str) -> Option<Entry> {
    if let Some(id) = target.strip_prefix(super::apps_enum::APPS_FOLDER_PREFIX) {
        return by_id(id);
    }
    if !target.ends_with(".desktop") {
        return None;
    }
    all().iter().find(|e| e.path == target).cloned().or_else(|| {
        let p = Path::new(target);
        read(p, &p.file_stem()?.to_string_lossy())
    })
}

pub fn by_id(id: &str) -> Option<Entry> {
    let id = id.strip_suffix(".desktop").unwrap_or(id);
    if id.is_empty() {
        return None;
    }
    let all = all();
    all.iter().find(|e| e.id == id).or_else(|| all.iter().find(|e| e.id.eq_ignore_ascii_case(id))).cloned()
}

/// The entry of a window: its app id, else its class, else its program.
pub fn of_window(app_id: &str, exe: Option<&str>) -> Option<Entry> {
    if let Some(e) = by_id(app_id) {
        return Some(e);
    }
    let all = all();
    let shown = |f: &dyn Fn(&Entry) -> bool| all.iter().filter(|e| f(e)).min_by_key(|e| e.hidden).cloned();
    if !app_id.is_empty() {
        let last = app_id.rsplit('.').next().unwrap_or(app_id);
        if let Some(e) = shown(&|e| e.wm_class.eq_ignore_ascii_case(app_id)).or_else(|| shown(&|e| e.id.rsplit('.').next().is_some_and(|l| l.eq_ignore_ascii_case(last)))) {
            return Some(e);
        }
    }
    let exe = exe?;
    let file = Path::new(exe).file_name()?.to_str()?;
    // An interpreter runs many apps.
    if ["python", "java", "electron", "node", "bash", "sh", "wine", "gjs", "perl"].iter().any(|i| file.starts_with(i)) {
        return None;
    }
    shown(&|e| program(&e.exec).is_some_and(|p| p == exe || Path::new(&p).file_name().is_some_and(|n| n == file)))
}

/// Splits a command line as the Desktop Entry spec says (double quotes, backslashes). Pure.
pub fn words(exec: &str) -> Vec<String> {
    let (mut out, mut word, mut quoted, mut any) = (Vec::new(), String::new(), false, false);
    let mut it = exec.chars();
    while let Some(c) = it.next() {
        match c {
            '"' => (quoted, any) = (!quoted, true),
            '\\' => word.extend(it.next()),
            c if c.is_whitespace() && !quoted => {
                if any || !word.is_empty() {
                    out.push(std::mem::take(&mut word));
                }
                any = false;
            }
            c => word.push(c),
        }
    }
    if any || !word.is_empty() {
        out.push(word);
    }
    out
}

/// The program a command line starts, past `env VAR=x`.
pub fn program(exec: &str) -> Option<String> {
    words(exec).into_iter().find(|w| w != "env" && !w.contains('='))
}

/// `exec` with `files` in the place of its field codes. Pure.
fn argv(e: &Entry, exec: &str, files: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for w in words(exec) {
        match w.as_str() {
            "%f" | "%u" => out.extend(files.first().cloned()),
            "%F" | "%U" => out.extend(files.iter().cloned()),
            "%i" if !e.icon.is_empty() => out.extend(["--icon".into(), e.icon.clone()]),
            "%c" => out.push(e.name.clone()),
            "%k" => out.push(e.path.clone()),
            w if w.len() == 2 && w.starts_with('%') && w != "%%" => {}
            w => out.push(w.replace("%f", files.first().map_or("", |f| f)).replace("%u", files.first().map_or("", |f| f)).replace("%%", "%")),
        }
    }
    out
}

/// Starts an entry, or one of its actions.
pub fn launch(e: &Entry, action: Option<&str>, files: &[String], extra: &[&str]) -> Result<(), String> {
    let exec = match action {
        Some(a) => e.actions.iter().find(|x| x.0 == a).map(|x| x.2.as_str()).ok_or("this app has no such action")?,
        None => &e.exec,
    };
    let mut args = argv(e, exec, files);
    args.extend(extra.iter().map(|s| s.to_string()));
    if args.is_empty() {
        // D-Bus only.
        return proc::start(Command::new("gdbus").args(["call", "--session", "--dest", &e.id, "--object-path", &format!("/{}", e.id.replace('.', "/")), "--method", "org.freedesktop.Application.Activate", "{}"]));
    }
    if e.terminal {
        let term = ["konsole", "kitty", "alacritty", "foot", "xterm"].iter().find(|t| proc::which(t).is_some()).ok_or("no terminal is installed")?;
        args.splice(0..0, [term.to_string(), "-e".into()]);
    }
    let mut cmd = Command::new(&args[0]);
    cmd.args(&args[1..]);
    cmd.current_dir(if Path::new(&e.dir).is_dir() { PathBuf::from(&e.dir) } else { proc::home() });
    proc::start(&mut cmd)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = "[Desktop Entry]\nType=Application\nName=Files\nName[fr]=Fichiers\nExec=env A=1 \"/opt/my app/files\" %U --x\nIcon=folder\nActions=new;\nStartupWMClass=Files\n\n[Desktop Action new]\nName=New Window\nName[fr]=Nouvelle fenêtre\nExec=files --new\n";

    #[test]
    fn a_menu_entry_is_read_in_the_users_language() {
        let e = parse(FILE, "org.x.Files", "/a/org.x.Files.desktop", &["fr_FR".into(), "fr".into()], &["KDE".into()]).unwrap();
        assert_eq!((e.name.as_str(), e.icon.as_str(), e.hidden), ("Fichiers", "folder", false));
        assert_eq!(e.actions, [("new".to_string(), "Nouvelle fenêtre".to_string(), "files --new".to_string())]);
        assert_eq!(program(&e.exec).as_deref(), Some("/opt/my app/files"));
        assert_eq!(argv(&e, &e.exec, &["a b.txt".into()]), ["env", "A=1", "/opt/my app/files", "a b.txt", "--x"]);
        assert_eq!(argv(&e, &e.exec, &[]), ["env", "A=1", "/opt/my app/files", "--x"]);
    }

    #[test]
    fn another_desktops_entries_are_hidden() {
        let t = "[Desktop Entry]\nType=Application\nName=A\nExec=a\nOnlyShowIn=GNOME;\n";
        assert!(parse(t, "a", "/a", &[], &["KDE".into()]).unwrap().hidden);
        assert!(!parse(t, "a", "/a", &[], &["GNOME".into()]).unwrap().hidden);
        assert!(parse("[Desktop Entry]\nType=Link\nURL=x\n", "a", "/a", &[], &[]).is_none());
    }
}
