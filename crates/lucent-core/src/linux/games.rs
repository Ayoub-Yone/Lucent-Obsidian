//! « Gaming Hub »: the games installed on this PC, read from the launchers' own files (Steam, Heroic, Lutris) and from the
//! menu's Games category. Nothing is launched or written here.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde::Serialize;

use super::app_search::{self, fold};
use super::{desktop, proc};
use crate::storage::db::Db;

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Game {
    pub name: String,
    /// `steam`, `epic`, `riot`, `other`, or `app` (added by the user).
    pub source: &'static str,
    /// What to open: a URI (`steam://rungameid/…`), a `.lnk` or an `.exe`.
    pub launch: String,
    /// Arguments for `launch` (Riot's client), empty otherwise.
    pub args: String,
    /// Icon: `file:<path>` for an image / .ico read as is, else a path for the shell's icon; empty = none.
    pub icon: String,
}

/// Steam tools that are not games.
const STEAM_SKIP: &[&str] = &["228980", "431960", "250820", "1070560", "1391110", "1628350"];
const SKIP_WORDS: &[&str] = &["redistributable", "proton", "steam linux runtime", "steamvr", "uninstall", "launcher", "support", "readme", "manual", "website", "sdk", "settings", "server"];
static CACHE: Mutex<Option<(Instant, Vec<Game>)>> = Mutex::new(None);
/// Every installed game, A to Z (re-read at most once a minute).
pub fn list() -> Vec<Game> {
    if let Some((at, games)) = CACHE.lock().as_ref() {
        if at.elapsed() < Duration::from_secs(60) {
            return games.clone();
        }
    }
    let mut games = Vec::new();
    steam(&mut games);
    heroic(&mut games);
    lutris(&mut games);
    others(&mut games);
    games.sort_by_key(|g| fold(&g.name));
    *CACHE.lock() = Some((Instant::now(), games.clone()));
    games
}

const ADDED: &str = "launcher_apps";
const HIDDEN: &str = "launcher_hidden";
/// What tells two games apart: Riot's share one program, only the arguments differ.
fn key(launch: &str, args: &str) -> String {
    format!("{launch} {args}").trim_end().to_lowercase()
}

fn hidden(db: &Db) -> Vec<String> {
    db.kv_get(HIDDEN).and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default()
}

/// How many games found on this PC the user took out of the launcher.
pub fn hidden_count(db: &Db) -> usize {
    hidden(db).len()
}

/// Shows the games taken out again.
pub fn restore(db: &Db) -> Result<(), String> {
    db.kv_set(HIDDEN, "[]").map_err(|e| e.to_string())
}

/// The apps the user added to the launcher, as (name, target).
fn added(db: &Db) -> Vec<(String, String)> {
    db.kv_get(ADDED).and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default()
}

fn save(db: &Db, apps: &[(String, String)]) -> Result<(), String> {
    let json = serde_json::to_string(apps).map_err(|e| e.to_string())?;
    db.kv_set(ADDED, &json).map_err(|e| e.to_string())
}

/// The launcher: the games found, then what the user added, A to Z together.
pub fn launcher(db: &Db) -> Vec<Game> {
    let out = hidden(db);
    with_added(list().into_iter().filter(|g| !out.contains(&key(&g.launch, &g.args))).collect(), added(db))
}

fn with_added(mut games: Vec<Game>, added: Vec<(String, String)>) -> Vec<Game> {
    for (name, path) in added {
        if !games.iter().any(|g| g.launch.eq_ignore_ascii_case(&path)) {
            games.push(Game { name, source: "app", icon: path.clone(), launch: path, args: String::new() });
        }
    }
    games.sort_by_key(|g| fold(&g.name));
    games
}

/// Takes a game or an added app out of the launcher; nothing is uninstalled. A game found again stays out.
pub fn remove(db: &Db, launch: &str, args: &str) -> Result<(), String> {
    let mut apps = added(db);
    let n = apps.len();
    apps.retain(|(_, p)| !p.eq_ignore_ascii_case(launch));
    if apps.len() < n {
        return save(db, &apps);
    }
    let (mut out, key) = (hidden(db), key(launch, args));
    if !out.contains(&key) {
        out.push(key);
    }
    let json = serde_json::to_string(&out).map_err(|e| e.to_string())?;
    db.kv_set(HIDDEN, &json).map_err(|e| e.to_string())
}

fn skipped(name: &str) -> bool {
    let n = name.to_lowercase();
    SKIP_WORDS.iter().any(|w| n.contains(w))
}

fn known(games: &[Game], name: &str) -> bool {
    let f = fold(name);
    games.iter().any(|g| fold(&g.name) == f)
}

/// `"key"  "value"` from a Valve KeyValues text (.acf / .vdf), the first one found. Pure.
pub fn vdf_value(text: &str, key: &str) -> Option<String> {
    let want = format!("\"{}\"", key.to_lowercase());
    text.lines().find_map(|l| {
        let l = l.trim();
        if !l.to_lowercase().starts_with(&want) {
            return None;
        }
        let rest = l[want.len()..].trim();
        let v = rest.strip_prefix('"')?.strip_suffix('"')?;
        Some(v.replace("\\\\", "\\"))
    })
}

/// Every `"path"` of a `libraryfolders.vdf`. Pure.
pub fn vdf_paths(text: &str) -> Vec<String> {
    text.lines().filter(|l| l.trim().to_lowercase().starts_with("\"path\"")).filter_map(|l| vdf_value(l, "path")).collect()
}

/// Adds a program or an app of the index. No name: the file's.
pub fn add(db: &Db, path: &str, name: Option<&str>) -> Result<(), String> {
    if !Path::new(path).is_file() && !app_search::is_indexed(path) {
        return Err("only programs and menu entries of this PC can be added".into());
    }
    let own = desktop::of_target(path).map(|e| e.name);
    let name = name.map(String::from).or(own).or_else(|| Some(Path::new(path).file_stem()?.to_str()?.to_string())).unwrap_or_else(|| path.to_string());
    let mut apps = added(db);
    if !apps.iter().any(|(_, p)| p == path) {
        apps.push((name, path.to_string()));
    }
    save(db, &apps)
}

fn steam(out: &mut Vec<Game>) {
    let roots = [proc::data().join("Steam"), proc::home().join(".steam/steam"), proc::home().join(".var/app/com.valvesoftware.Steam/.local/share/Steam")];
    let Some(root) = roots.into_iter().find(|r| r.join("steamapps").is_dir()) else { return };
    let mut libs = vec![root.clone()];
    libs.extend(std::fs::read_to_string(root.join("steamapps/libraryfolders.vdf")).map(|t| vdf_paths(&t)).unwrap_or_default().into_iter().map(PathBuf::from));
    let mut seen = Vec::new();
    for lib in libs {
        let Ok(lib) = lib.canonicalize() else { continue };
        if seen.contains(&lib) {
            continue;
        }
        for f in std::fs::read_dir(lib.join("steamapps")).into_iter().flatten().flatten() {
            if !f.file_name().to_string_lossy().starts_with("appmanifest_") {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(f.path()) else { continue };
            let (Some(id), Some(name)) = (vdf_value(&text, "appid"), vdf_value(&text, "name")) else { continue };
            if STEAM_SKIP.contains(&id.as_str()) || skipped(&name) || known(out, &name) {
                continue;
            }
            // Steam puts the game's icon in the user's icon theme with its shortcut, and keeps its own small one.
            let cache = root.join("appcache/librarycache").join(&id);
            let small = std::fs::read_dir(&cache).into_iter().flatten().flatten().map(|e| e.path()).find(|p| p.extension().is_some_and(|e| e == "jpg") && p.file_stem().is_some_and(|s| s.len() == 40));
            let icon = super::icons::find(&format!("steam_icon_{id}"), 128).or(small).map(|p| format!("file:{}", p.display())).unwrap_or_default();
            out.push(Game { name, source: "steam", launch: format!("steam://rungameid/{id}"), args: String::new(), icon });
        }
        seen.push(lib);
    }
}

fn heroic(out: &mut Vec<Game>) {
    for base in [proc::config().join("heroic"), proc::home().join(".var/app/com.heroicgameslauncher.hgl/config/heroic")] {
        for (file, runner) in [("store_cache/legendary_library.json", "legendary"), ("store_cache/gog_library.json", "gog"), ("store_cache/nile_library.json", "nile")] {
            let Some(j) = std::fs::read_to_string(base.join(file)).ok().and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok()) else { continue };
            for g in j["library"].as_array().or_else(|| j["games"].as_array()).into_iter().flatten() {
                let (name, app) = (g["title"].as_str().unwrap_or_default().to_string(), g["app_name"].as_str().unwrap_or_default());
                if g["is_installed"] != true || name.is_empty() || app.is_empty() || known(out, &name) {
                    continue;
                }
                let icon = ["png", "jpg"].iter().map(|x| base.join(format!("icons/{app}.{x}"))).find(|p| p.is_file()).map(|p| format!("file:{}", p.display())).unwrap_or_default();
                out.push(Game { name, source: "epic", launch: format!("heroic://launch/{runner}/{app}"), args: String::new(), icon });
            }
        }
    }
}

fn lutris(out: &mut Vec<Game>) {
    let Ok(db) = rusqlite::Connection::open_with_flags(proc::data().join("lutris/pga.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY) else { return };
    let Ok(mut q) = db.prepare("SELECT id, name, slug FROM games WHERE installed = 1") else { return };
    let rows = q.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)));
    for (id, name, slug) in rows.into_iter().flatten().flatten() {
        if known(out, &name) {
            continue;
        }
        let icon = super::icons::find(&format!("lutris_{slug}"), 128).map(|p| format!("file:{}", p.display())).unwrap_or_default();
        out.push(Game { name, source: "other", launch: format!("lutris:rungameid/{id}"), args: String::new(), icon });
    }
}

/// The menu's Games, less the launchers themselves.
fn others(out: &mut Vec<Game>) {
    const LAUNCHERS: &[&str] = &["steam", "lutris", "heroic", "bottles", "protonup", "gamemode", "mangohud", "goverlay", "retroarch"];
    for e in desktop::all().iter().filter(|e| !e.hidden && e.categories.iter().any(|c| c == "Game")) {
        let id = e.id.to_lowercase();
        if skipped(&e.name) || known(out, &e.name) || LAUNCHERS.iter().any(|l| id == *l || id.rsplit('.').next().is_some_and(|n| n.contains(l))) {
            continue;
        }
        out.push(Game { name: e.name.clone(), source: "other", launch: e.path.clone(), args: String::new(), icon: e.path.clone() });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_steam_manifest_is_read() {
        let t = "\"AppState\"\n{\n\t\"appid\"\t\t\"730\"\n\t\"name\"\t\t\"Counter-Strike 2\"\n}";
        assert_eq!((vdf_value(t, "appid").as_deref(), vdf_value(t, "name").as_deref()), (Some("730"), Some("Counter-Strike 2")));
    }
}
