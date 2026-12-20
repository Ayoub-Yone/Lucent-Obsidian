//! Files and folders in the search (« holiday » finds `Holiday 2025.mp4`): a name index of the user's own folders
//! (Desktop, Documents, Downloads, Pictures, Videos, Music, their OneDrive copies), built on a background thread at
//! the first search and rebuilt when older than 10 minutes. Names only: no file is opened or read.
//
// shortcut: a walk of the profile folders, not the Windows Search index (no other drives, no file contents);
// switch to `Search.CollatorDSO` over OLE DB if people ask for whole-disk or content search.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;

use super::app_search::fold;

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct FileHit {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
}

struct Entry {
    folded: String,
    hit: FileHit,
}

struct Index {
    built: Option<Instant>,
    building: bool,
    entries: Option<Arc<Vec<Entry>>>,
}

static INDEX: Mutex<Index> = Mutex::new(Index { built: None, building: false, entries: None });

const MAX_ENTRIES: usize = 200_000;
const MAX_DEPTH: usize = 8;
const FRESH: Duration = Duration::from_secs(600);

fn known_dir(id: &windows::core::GUID) -> Option<PathBuf> {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{KF_FLAG_DEFAULT, SHGetKnownFolderPath};
    unsafe {
        let p = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const core::ffi::c_void));
        s.map(PathBuf::from).filter(|p| p.is_dir())
    }
}

fn roots() -> Vec<PathBuf> {
    use windows::Win32::UI::Shell::{FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_PublicDesktop};
    let mut out = Vec::new();
    let mut push_unique = |p: PathBuf| {
        if p.is_dir() && !out.iter().any(|existing: &PathBuf| existing.to_string_lossy().eq_ignore_ascii_case(&p.to_string_lossy())) {
            out.push(p);
        }
    };
    for id in [&FOLDERID_Desktop, &FOLDERID_PublicDesktop, &FOLDERID_Downloads, &FOLDERID_Documents] {
        if let Some(p) = known_dir(id) {
            push_unique(p);
        }
    }
    if let Some(home) = std::env::var_os("USERPROFILE").map(PathBuf::from) {
        for base in [home.clone(), home.join("OneDrive")] {
            for d in ["Desktop", "Documents", "Downloads", "Pictures", "Videos", "Music", "Bureau", "Images", "Vidéos", "Musique"] {
                push_unique(base.join(d));
            }
        }
    }
    out
}

/// Folders never worth listing: dependencies, build output, VCS and caches.
fn skipped(name: &str) -> bool {
    name.starts_with('.')
        || ["node_modules", "target", "__pycache__", "venv", ".venv", "dist", "build", "obj", "bin", "$recycle.bin"]
            .iter()
            .any(|s| name.eq_ignore_ascii_case(s))
}

fn walk(dir: &Path, depth: usize, out: &mut Vec<Entry>) {
    if depth > MAX_DEPTH || out.len() >= MAX_ENTRIES {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        if out.len() >= MAX_ENTRIES {
            return;
        }
        let name = e.file_name().to_string_lossy().into_owned();
        let Ok(ft) = e.file_type() else { continue };
        // Junctions / symlinks are not followed (loops, other drives).
        if ft.is_symlink() {
            continue;
        }
        let is_dir = ft.is_dir();
        if is_dir && skipped(&name) {
            continue;
        }
        let path = e.path();
        out.push(Entry { folded: fold(&name), hit: FileHit { name: name.clone(), path: path.to_string_lossy().into_owned(), is_dir } });
        if is_dir {
            walk(&path, depth + 1, out);
        }
    }
}

fn build() {
    struct ClearBuilding;
    impl Drop for ClearBuilding {
        fn drop(&mut self) {
            if let Ok(mut i) = INDEX.lock() {
                i.building = false;
            }
        }
    }
    let _guard = ClearBuilding;
    let mut entries = Vec::new();
    for r in roots() {
        walk(&r, 0, &mut entries);
    }
    if let Ok(mut i) = INDEX.lock() {
        i.entries = Some(Arc::new(entries));
        i.built = Some(Instant::now());
        i.building = false;
    }
}

/// Rank: whole name, then name start, then a word start, then anywhere; shorter names first within a rank.
fn rank(name: &str, q: &str) -> Option<(u8, usize)> {
    let pos = name.find(q)?;
    let stem = name.rsplit_once('.').map_or(name, |(s, _)| s);
    let r = if stem == q || name == q {
        0
    } else if pos == 0 {
        1
    } else if !name.as_bytes()[pos - 1].is_ascii_alphanumeric()
        || name[pos + 1..].match_indices(q).any(|(i, _)| !name.as_bytes()[pos + i].is_ascii_alphanumeric())
    {
        2
    } else {
        3
    };
    Some((r, name.len()))
}

fn best(entries: &[Entry], q: &str, limit: usize) -> Vec<FileHit> {
    if limit == 0 {
        return Vec::new();
    }
    let mut hits: Vec<((u8, usize), &FileHit)> = entries.iter().filter_map(|e| rank(&e.folded, q).map(|k| (k, &e.hit))).collect();
    if hits.len() > limit {
        hits.select_nth_unstable_by_key(limit, |(k, _)| *k);
        hits.truncate(limit);
    }
    hits.sort_by_key(|(k, _)| *k);
    hits.into_iter().map(|(_, h)| h.clone()).collect()
}

fn best_exes(entries: &[Entry], q: &str, limit: usize) -> Vec<FileHit> {
    if limit == 0 {
        return Vec::new();
    }
    let allow_uninst = q.starts_with("unins");
    let mut hits: Vec<((u8, usize), &FileHit)> = entries
        .iter()
        .filter(|e| !e.hit.is_dir && e.folded.ends_with(".exe") && (allow_uninst || !e.folded.contains("unins")))
        .filter_map(|e| rank(&e.folded, q).map(|k| (k, &e.hit)))
        .collect();
    if hits.len() > limit {
        hits.select_nth_unstable_by_key(limit, |(k, _)| *k);
        hits.truncate(limit);
    }
    hits.sort_by_key(|(k, _)| *k);
    hits.into_iter().map(|(_, h)| h.clone()).collect()
}

fn snapshot() -> Option<Arc<Vec<Entry>>> {
    let Ok(mut i) = INDEX.lock() else { return None };
    if !i.building && i.built.is_none_or(|t| t.elapsed() > FRESH) {
        i.building = true;
        if std::thread::Builder::new().name("lucent-files".into()).spawn(build).is_err() {
            i.building = false;
        }
    }
    i.entries.clone()
}

/// The best `limit` files and folders whose name contains the query (3 letters at least). Empty while the first
/// index is still being built.
pub fn search(query: &str, limit: usize) -> Vec<FileHit> {
    let q = fold(query.trim());
    if q.chars().count() < 3 {
        return Vec::new();
    }
    let Some(entries) = snapshot() else { return Vec::new() };
    best(&entries, &q, limit)
}

/// The best `limit` `.exe` files in user folders (from 2 letters on), without other file types crowding them out.
pub fn search_exes(query: &str, limit: usize) -> Vec<FileHit> {
    let q = fold(query.trim());
    if q.chars().count() < 2 {
        return Vec::new();
    }
    let Some(entries) = snapshot() else { return Vec::new() };
    best_exes(&entries, &q, limit)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(name: &str) -> Entry {
        Entry { folded: fold(name), hit: FileHit { name: name.into(), path: format!(r"C:\{name}"), is_dir: false } }
    }

    #[test]
    fn whole_names_and_starts_rank_first() {
        let entries = vec![e("old holiday notes.txt"), e("Holiday 2025.mp4"), e("holiday.png"), e("myholidays.zip"), e("work.docx")];
        let names: Vec<String> = best(&entries, "holiday", 10).into_iter().map(|h| h.name).collect();
        assert_eq!(names, ["holiday.png", "Holiday 2025.mp4", "old holiday notes.txt", "myholidays.zip"]);
        assert!(skipped("node_modules") && skipped(".git") && !skipped("Photos"));
    }

    #[test]
    fn exe_search_filters_and_ranks_executables() {
        let entries = vec![
            e("reclass.txt"),
            e("reclass.zip"),
            e("ReClass.NET.exe"),
            e("reclass.exe"),
            e("unins_reclass.exe"),
            Entry { folded: fold("reclass"), hit: FileHit { name: "reclass".into(), path: r"C:\reclass".into(), is_dir: true } },
        ];
        let names: Vec<String> = best_exes(&entries, "reclass", 5).into_iter().map(|h| h.name).collect();
        assert_eq!(names, ["reclass.exe", "ReClass.NET.exe"]);
    }
}

#[cfg(test)]
mod live {
    /// `cargo test -p lucent-core --lib live_files -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_files() {
        let t = std::time::Instant::now();
        let _ = super::search("ssstik", 5);
        while super::INDEX.lock().unwrap().built.is_none() {
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        println!("built in {:?}, {} entries", t.elapsed(), super::INDEX.lock().unwrap().entries.as_ref().map_or(0, |e| e.len()));
        for h in super::search("ssstik", 5) {
            println!("{}", h.path);
        }
    }
}
