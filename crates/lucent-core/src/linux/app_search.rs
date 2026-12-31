//! The launcher's index of apps: the menu entries of this session, and the ranking of what is typed (`win32/app_search.rs`).

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use once_cell::sync::Lazy;
use parking_lot::Mutex;
use pinyin::{ToPinyin, ToPinyinMulti};
use serde::{Deserialize, Serialize};

pub use super::apps_enum::APPS_FOLDER_PREFIX;

const INDEX_TTL: Duration = Duration::from_secs(60);
pub const MAX_RESULTS: usize = 8;
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AppKind {
    Shortcut,
    /// MSIX / Store app from the shell AppsFolder.
    Packaged,
    App,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppHit {
    pub name: String,
    /// Launch target (.lnk / .url / .exe / `shell:AppsFolder\<AUMID>`), also the icon key.
    pub path: String,
    pub kind: AppKind,
    /// Start Menu sub-folder ("Riot Games"), if any.
    pub folder: Option<String>,
}

#[derive(Debug, Clone)]
struct Entry {
    hit: AppHit,
    name_f: String,
    folder_f: String,
    initials: String,
    /// Every reading of each character (empty when the name has no Chinese characters).
    py: Vec<Vec<String>>,
}

impl Entry {
    fn new(name: String, path: String, kind: AppKind, folder: Option<String>) -> Self {
        let name_f = fold(&name);
        let folder_f = folder.as_deref().map(fold).unwrap_or_default();
        let initials = words(&name_f).filter_map(|w| w.chars().next()).collect();
        let py = readings(&name_f);
        Entry { hit: AppHit { name, path, kind, folder }, name_f, folder_f, initials, py }
    }
}

/// Lowercase and strip the accents found in French / European app names ("Éditeur" ~ "editeur").
pub fn fold(text: &str) -> String {
    text.chars()
        .flat_map(|c| c.to_lowercase())
        .map(|c| match c {
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' => 'a',
            'ç' => 'c',
            'è' | 'é' | 'ê' | 'ë' => 'e',
            'ì' | 'í' | 'î' | 'ï' => 'i',
            'ñ' => 'n',
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' => 'o',
            'ù' | 'ú' | 'û' | 'ü' => 'u',
            'ý' | 'ÿ' => 'y',
            c => c,
        })
        .collect()
}

/// Usual reading of polyphonic words, for A-Z grouping and sorting only (search accepts every reading).
const POLYPHONES: &[(&str, &[&str])] = &[
    ("音乐", &["yin", "yue"]),
    ("重庆", &["chong", "qing"]),
    ("银行", &["yin", "hang"]),
    ("长城", &["chang", "cheng"]),
    ("行情", &["hang", "qing"]),
];
/// A syllable as typed on a keyboard: "lü" -> "lv", "ê" -> "e".
fn typed(syllable: &str) -> String {
    syllable.replace('ü', "v").replace('ê', "e")
}

/// The readings of each Chinese character or ASCII letter / digit: "qq长" -> [[q], [q], [zhang, chang]].
fn readings(name_f: &str) -> Vec<Vec<String>> {
    let mut han = false;
    let mut out = Vec::new();
    for c in name_f.chars() {
        if let Some(all) = c.to_pinyin_multi() {
            han = true;
            let mut r: Vec<String> = all.into_iter().map(|p| typed(p.plain())).collect();
            r.sort();
            r.dedup();
            out.push(r);
        } else if c.is_ascii_alphanumeric() {
            out.push(vec![c.to_string()]);
        }
    }
    if han { out } else { Vec::new() }
}

/// Whether `q` spells the characters from the start of `py`, each by its initial or by any full reading
/// (the last one may be cut short): "cc", "changc" and "chcheng" all spell "长城".
fn spells(py: &[Vec<String>], q: &str) -> bool {
    // at[i]: the characters seen so far can spell q[..i].
    let mut at = vec![false; q.len() + 1];
    at[0] = true;
    for readings in py {
        let mut next = vec![false; q.len() + 1];
        for i in (0..q.len()).filter(|&i| at[i]) {
            let rest = &q[i..];
            for r in readings {
                if r.starts_with(rest) {
                    return true;
                }
                if rest.starts_with(r.as_str()) {
                    next[i + r.len()] = true;
                }
                if r.chars().next().is_some_and(|first| rest.starts_with(first)) {
                    next[i + 1] = true;
                }
            }
        }
        if next[q.len()] {
            return true;
        }
        if !next.contains(&true) {
            return false;
        }
        at = next;
    }
    false
}

/// Pinyin of the whole name for sorting; empty when it has no Chinese characters.
fn sort_pinyin(name_f: &str) -> String {
    let (mut out, mut han, mut rest) = (String::new(), false, name_f);
    while let Some(c) = rest.chars().next() {
        if let Some((word, syllables)) = POLYPHONES.iter().find(|(w, _)| rest.starts_with(w)) {
            han = true;
            out.extend(syllables.iter().copied());
            rest = &rest[word.len()..];
            continue;
        }
        if let Some(p) = c.to_pinyin() {
            han = true;
            out.push_str(&typed(p.plain()));
        } else if c.is_ascii_alphanumeric() {
            out.push(c);
        }
        rest = &rest[c.len_utf8()..];
    }
    if han { out } else { String::new() }
}

/// A-Z group letter: Chinese characters use their pinyin initial; digits and symbols go under '#'.
pub fn index_letter(name: &str) -> char {
    let name_f = fold(name.trim());
    let Some(first) = name_f.chars().next() else { return '#' };
    let c = if first.to_pinyin().is_some() { sort_pinyin(&name_f).chars().next().unwrap_or(first) } else { first };
    if c.is_alphabetic() { c.to_uppercase().next().unwrap_or(c) } else { '#' }
}

/// Sort key of the All apps list: group letter first, then pinyin / name within the group.
pub fn sort_key(name: &str) -> (char, String) {
    let name_f = fold(name.trim());
    let py = sort_pinyin(&name_f);
    (index_letter(name), if py.is_empty() { name_f } else { py })
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty())
}

/// Subsequence match ("vlrnt" in "valorant"): returns the number of skipped characters.
fn subsequence_gaps(hay: &str, needle: &str) -> Option<usize> {
    let mut gaps = 0;
    let mut chars = hay.chars();
    let mut started = false;
    for n in needle.chars() {
        loop {
            let c = chars.next()?;
            if c == n {
                started = true;
                break;
            }
            if started {
                gaps += 1;
            }
        }
    }
    Some(gaps)
}

/// How many typing mistakes apart two folded words are (a letter wrong, missing, extra, or two swapped), when few
/// enough for their length: none under 4 letters, 1 up to 7, then 2. Short words must also start alike.
pub fn near(a: &str, b: &str) -> Option<usize> {
    if a == b {
        return Some(0);
    }
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let (short, long) = (a.len().min(b.len()), a.len().max(b.len()));
    let max = match long {
        0..=3 => return None,
        4..=7 => 1,
        _ => 2,
    };
    if short < 3 || long - short > max || (long < 6 && a[0] != b[0]) {
        return None;
    }
    let mut rows = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for (i, r) in rows.iter_mut().enumerate() {
        r[0] = i;
    }
    for j in 0..=b.len() {
        rows[0][j] = j;
    }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let same = usize::from(a[i - 1] != b[j - 1]);
            let mut d = (rows[i - 1][j] + 1).min(rows[i][j - 1] + 1).min(rows[i - 1][j - 1] + same);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                d = d.min(rows[i - 2][j - 2] + 1);
            }
            rows[i][j] = d;
        }
    }
    let d = rows[a.len()][b.len()];
    (d <= max).then_some(d)
}

/// Score one query token against one entry. Higher is better; `None` = no match.
fn token_score(e: &Entry, q: &str) -> Option<u32> {
    if e.name_f == q {
        return Some(1000);
    }
    if e.name_f.starts_with(q) {
        return Some(900 - (e.name_f.len() - q.len()).min(100) as u32);
    }
    if words(&e.name_f).any(|w| w.starts_with(q)) {
        return Some(760);
    }
    // Pinyin: "wx" or "weix" -> "微信".
    if !e.py.is_empty() {
        if spells(&e.py, q) {
            return Some(750 - e.py.len().min(50) as u32);
        }
        // From a later character: "anquan" -> "360安全卫士".
        if q.len() >= 2 && (1..e.py.len()).any(|i| spells(&e.py[i..], q)) {
            return Some(590);
        }
    }
    if e.name_f.contains(q) {
        return Some(620);
    }
    if q.len() >= 2 && e.initials.starts_with(q) {
        return Some(580);
    }
    if !e.folder_f.is_empty() {
        if e.folder_f.starts_with(q) || words(&e.folder_f).any(|w| w.starts_with(q)) {
            return Some(500);
        }
    }
    if q.len() >= 3 {
        if let Some(gaps) = subsequence_gaps(&e.name_f, q) {
            if gaps <= q.len() * 2 {
                return Some(300u32.saturating_sub(gaps as u32 * 20).max(100));
            }
        }
    }
    // A misspelt name (« spotifi », « chorme »).
    words(&e.name_f).filter_map(|w| near(w, q)).min().map(|d| 95 - d as u32 * 10)
}

fn entry_score(e: &Entry, tokens: &[String]) -> Option<u32> {
    let mut total = 0;
    for t in tokens {
        total += token_score(e, t)?;
    }
    // Shortcuts and packaged apps are what the Start Menu shows; App Paths entries are a fallback.
    if matches!(e.hit.kind, AppKind::Shortcut | AppKind::Packaged) {
        total += 5;
    }
    Some(total)
}

/// A token score from here up is a real match (the name, its initials or its folder), below it is a guess.
const STRONG: u32 = 500;
fn rank(entries: &[Entry], query: &str, limit: usize) -> Vec<AppHit> {
    let tokens: Vec<String> = words(&fold(query.trim())).map(String::from).collect();
    if tokens.is_empty() {
        return Vec::new();
    }
    let mut scored: Vec<(u32, &Entry)> = entries.iter().filter_map(|e| entry_score(e, &tokens).map(|s| (s, e))).collect();
    // Names that really have what was typed hide the loose matches (letters apart, typing mistakes).
    let strong = STRONG * tokens.len() as u32;
    if scored.iter().any(|(s, _)| *s >= strong) {
        scored.retain(|(s, _)| *s >= strong);
    }
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.hit.name.len().cmp(&b.1.hit.name.len())).then_with(|| a.1.name_f.cmp(&b.1.name_f)));
    scored.into_iter().take(limit).map(|(_, e)| e.hit.clone()).collect()
}

static INDEX: Lazy<Mutex<Option<(Instant, Arc<Vec<Entry>>)>>> = Lazy::new(|| Mutex::new(None));
static CUSTOM_APPS: Lazy<Mutex<Vec<(String, String)>>> = Lazy::new(|| Mutex::new(Vec::new()));
static REFRESHING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Updates user-imported custom executables/scripts (`(path, display_name)`) and refreshes the live index.
pub fn set_custom_apps(apps: impl IntoIterator<Item = (String, String)>) {
    let next: Vec<(String, String)> = apps
        .into_iter()
        .filter(|(p, n)| !p.trim().is_empty() && !n.trim().is_empty())
        .collect();
    let mut slot = CUSTOM_APPS.lock();
    if *slot == next {
        return;
    }
    let old = std::mem::replace(&mut *slot, next.clone());
    drop(slot);
    let mut idx = INDEX.lock();
    if let Some((at, current)) = idx.as_mut() {
        let mut merged: Vec<Entry> = current
            .iter()
            .filter(|e| !old.iter().any(|(p, _)| e.hit.path == *p))
            .cloned()
            .collect();
        for (path, name) in next {
            if !merged.iter().any(|e| e.hit.path == path) {
                merged.push(Entry::new(name, path, AppKind::App, None));
            }
        }
        *current = Arc::new(merged);
        *at = Instant::now();
    }
}
fn rebuild() -> Arc<Vec<Entry>> {
    // Build outside the lock: a slow disk must not block concurrent searches on the old index.
    let fresh = Arc::new(build_index());
    *INDEX.lock() = Some((Instant::now(), fresh.clone()));
    fresh
}

/// Stale-while-revalidate: an expired index is still answered at once while a background thread
/// rescans, so newly installed apps show up without ever making a keystroke wait.
fn index() -> Arc<Vec<Entry>> {
    let cached = INDEX.lock().clone();
    match cached {
        Some((at, entries)) => {
            if at.elapsed() >= INDEX_TTL && !REFRESHING.swap(true, std::sync::atomic::Ordering::SeqCst) {
                let _ = std::thread::Builder::new().name("lucent-app-index".into()).spawn(|| {
                    rebuild();
                    REFRESHING.store(false, std::sync::atomic::Ordering::SeqCst);
                    super::request_trim(Duration::from_secs(2));
                });
            }
            entries
        }
        None => rebuild(),
    }
}

type IndexListener = Box<dyn Fn(&[AppHit]) + Send + Sync>;

static LISTENER: once_cell::sync::OnceCell<IndexListener> = once_cell::sync::OnceCell::new();
fn keys(entries: &[Entry]) -> Vec<(&str, &str)> {
    let mut k: Vec<_> = entries.iter().map(|e| (e.hit.path.as_str(), e.hit.name.as_str())).collect();
    k.sort_unstable();
    k
}

/// Rescan and tell the listener when the set of apps differs from what was indexed before.
fn reconcile() {
    let before = INDEX.lock().as_ref().map(|(_, entries)| entries.clone());
    let after = rebuild();
    if before.is_none_or(|b| keys(&b) != keys(&after)) {
        if let Some(listener) = LISTENER.get() {
            listener(&after.iter().map(|e| e.hit.clone()).collect::<Vec<_>>());
        }
    }
    // Walking thousands of shortcuts and registry keys leaves the working set inflated.
    super::request_trim(Duration::from_secs(2));
}

/// Seed the index from the last snapshot (the first search is instant), reconcile it against disk
/// in the background, then keep it live: shell notifications on both Start Menu `Programs` folders
/// (interrupt level, ReadDirectoryChangesW underneath) and on the AppsFolder (Store / winget MSIX
/// installs and removals), debounced 800 ms. `on_change` gets the new list only when it changed.
pub fn start(snapshot: Vec<AppHit>, on_change: impl Fn(&[AppHit]) + Send + Sync + 'static) {
    let _ = LISTENER.set(Box::new(on_change));
    if !snapshot.is_empty() {
        let mut seeded: Vec<Entry> = snapshot.into_iter().map(|h| Entry::new(h.name, h.path, h.kind, h.folder)).collect();
        for (path, name) in CUSTOM_APPS.lock().clone() {
            if !seeded.iter().any(|e| e.hit.path == path) {
                seeded.push(Entry::new(name, path, AppKind::App, None));
            }
        }
        *INDEX.lock() = Some((Instant::now(), Arc::new(seeded)));
    }
    let _ = std::thread::Builder::new().name("lucent-app-watch".into()).spawn(|| {
        reconcile();
        watch_loop();
    });
}

/// Every indexed app, A to Z by folded name (the Start menu's All apps list).
pub fn all() -> Vec<AppHit> {
    let index = index();
    let mut v: Vec<&Entry> = index.iter().collect();
    v.sort_by_cached_key(|e| sort_key(&e.hit.name));
    v.into_iter().map(|e| e.hit.clone()).collect()
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PathHit {
    pub path: String,
    pub name: String,
    pub is_dir: bool,
    /// The typed path itself (not a completion).
    pub exact: bool,
}

const MAX_PATH_HITS: usize = 6;
fn display_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.to_string_lossy().into_owned())
}

/// The group an entry sits in, shown under its name.
fn folder(categories: &[String]) -> Option<String> {
    let fr = crate::i18n::Lang::system() == Some(crate::i18n::Lang::Fr);
    let names = [("Game", "Games", "Jeux"), ("Development", "Development", "Développement"), ("Graphics", "Graphics", "Graphisme"), ("AudioVideo", "Multimedia", "Multimédia"), ("Network", "Internet", "Internet"), ("Office", "Office", "Bureautique"), ("Settings", "Settings", "Configuration"), ("System", "System", "Système"), ("Utility", "Utilities", "Utilitaires")];
    names.iter().find(|n| categories.iter().any(|c| c == n.0)).map(|n| if fr { n.2 } else { n.1 }.to_string())
}

fn build_index() -> Vec<Entry> {
    let mut out: Vec<Entry> = Vec::new();
    for (path, name) in CUSTOM_APPS.lock().clone() {
        if !path.is_empty() && !name.is_empty() && !out.iter().any(|o| o.hit.path == path) {
            out.push(Entry::new(name, path, AppKind::App, None));
        }
    }
    for e in super::desktop::all().iter().filter(|e| !e.hidden && !e.name.is_empty()) {
        // The same app from two sources (a package and a Flatpak) is listed once per name.
        if !out.iter().any(|o| o.hit.name == e.name) {
            out.push(Entry::new(e.name.clone(), e.path.clone(), AppKind::Shortcut, folder(&e.categories)));
        }
    }
    out
}

/// New and removed menu entries, a moment after the last change.
fn watch_loop() {
    use rustix::fs::inotify;
    let Ok(fd) = inotify::init(inotify::CreateFlags::CLOEXEC) else { return };
    use inotify::WatchFlags as W;
    for f in super::desktop::folders() {
        let _ = inotify::add_watch(&fd, &f, W::CREATE | W::DELETE | W::MOVED_FROM | W::MOVED_TO | W::CLOSE_WRITE);
    }
    let mut buf = [0u8; 4096];
    while rustix::io::read(&fd, &mut buf).is_ok_and(|n| n > 0) {
        // A package brings its files one by one; the index itself is kept for 3 s.
        std::thread::sleep(Duration::from_millis(3500));
        reconcile();
    }
}

pub fn search(query: &str) -> Vec<AppHit> {
    rank(&index(), query, MAX_RESULTS)
}

/// Expand `$VAR` and a leading `~` with the given environment lookup.
pub fn expand_path(query: &str, env: impl Fn(&str) -> Option<String>) -> String {
    let q = query.trim().trim_matches('"');
    let q = match q.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => format!("{}{rest}", env("HOME").unwrap_or_else(|| "~".into())),
        _ => q.to_string(),
    };
    let Some(rest) = q.strip_prefix('$') else { return q };
    let end = rest.find(|c: char| !c.is_ascii_alphanumeric() && c != '_').unwrap_or(rest.len());
    env(&rest[..end]).map_or_else(|| q.clone(), |v| format!("{v}{}", &rest[end..]))
}

pub fn is_local_path(expanded: &str) -> bool {
    expanded.starts_with('/')
}

pub fn looks_like_path(query: &str) -> bool {
    let q = query.trim();
    q.starts_with('/') || q.starts_with("~/") || q == "~" || q.starts_with('$') && q[1..].starts_with(|c: char| c.is_ascii_uppercase())
}

/// The folder itself when it exists, then children of the folder being typed whose names start with the last segment
/// (folders first).
pub fn complete_path(query: &str) -> Vec<PathHit> {
    if !looks_like_path(query) {
        return Vec::new();
    }
    let full = expand_path(query, |k| std::env::var(k).ok());
    if !is_local_path(&full) {
        return Vec::new();
    }
    let as_path = Path::new(&full);
    let mut out = Vec::new();
    let (dir, prefix) = if full.ends_with('/') {
        if as_path.is_dir() {
            out.push(PathHit { path: full.clone(), name: full.clone(), is_dir: true, exact: true });
        }
        (as_path.to_path_buf(), String::new())
    } else {
        if as_path.exists() {
            out.push(PathHit { path: full.clone(), name: display_name(as_path), is_dir: as_path.is_dir(), exact: true });
        }
        (as_path.parent().map(Path::to_path_buf).unwrap_or_default(), as_path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default())
    };
    if as_path.is_dir() && !full.ends_with('/') {
        // An exact folder: its own entry is enough (children appear once a « / » is typed).
        return out;
    }
    let mut children: Vec<PathHit> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            // Hidden files only when asked for.
            if !name.to_lowercase().starts_with(&prefix) || name.starts_with('.') && !prefix.starts_with('.') {
                return None;
            }
            Some(PathHit { is_dir: e.path().is_dir(), path: e.path().to_string_lossy().into_owned(), name, exact: false })
        })
        .filter(|h| !out.iter().any(|o| o.path == h.path))
        .collect();
    children.sort_by_key(|h| (!h.is_dir, h.name.to_lowercase()));
    out.extend(children);
    out.truncate(MAX_PATH_HITS);
    out
}

/// Folder -> the file manager at that folder; file -> the file manager with the file selected (never executed).
pub fn open_path(path: &str) -> Result<(), String> {
    let full = expand_path(path, |k| std::env::var(k).ok());
    let p = Path::new(&full);
    if !is_local_path(&full) {
        Err("only local paths can be opened".into())
    } else if p.is_dir() {
        super::apps_enum::shell_open(&full, None)
    } else if p.exists() {
        super::recent::reveal(&full)
    } else {
        Err(format!("{full} does not exist"))
    }
}

/// True when `path` is something the index produced (the launcher only launches those).
pub fn is_indexed(path: &str) -> bool {
    index().iter().any(|e| e.hit.path == path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typing_finds_the_app() {
        let e: Vec<Entry> = ["Firefox", "Fichiers", "Éditeur de texte"].iter().map(|n| Entry::new(n.to_string(), format!("/{n}"), AppKind::Shortcut, None)).collect();
        assert_eq!(rank(&e, "firef", 8)[0].name, "Firefox");
        assert_eq!(rank(&e, "edit", 8)[0].name, "Éditeur de texte");
        assert_eq!(rank(&e, "fierfox", 8)[0].name, "Firefox");
        assert!(rank(&e, "zzz", 8).is_empty());
    }

    #[test]
    fn paths_are_expanded_and_recognized() {
        let env = |k: &str| (k == "HOME").then(|| "/home/a".to_string());
        assert_eq!(expand_path("~/x", env), "/home/a/x");
        assert_eq!(expand_path("$HOME/x", env), "/home/a/x");
        assert!(looks_like_path("/etc") && looks_like_path("~") && !looks_like_path("a/b") && !looks_like_path("$5"));
        assert!(complete_path("/usr/bi").iter().any(|h| h.path == "/usr/bin"));
    }
}
