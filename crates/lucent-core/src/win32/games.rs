//! « Gaming Hub »: the games installed on this PC, read from the launchers' own files (Steam app manifests, Epic
//! manifests, Riot metadata), then the Start menu shortcuts whose program lives in a game library (Battle.net, GOG, EA,
//! Ubisoft, Rockstar…) or is a known game (Roblox, Minecraft). Nothing is launched or written here.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde::Serialize;
use windows::Win32::System::Registry::{HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};

use super::app_search::{self, fold};
use crate::storage::db::Db;
use super::{apps_enum, dock::is_game_path, uninstall::reg_value};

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
/// Games whose program does not sit in a game library folder.
const KNOWN: &[&str] = &["roblox player", "minecraft", "lunar client", "osu!", "league of legends", "fortnite"];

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
    epic(&mut games);
    riot(&mut games);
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

/// A program or shortcut on this PC.
fn program(path: &str) -> bool {
    let p = Path::new(path);
    app_search::is_local_path(path) && p.extension().is_some_and(|e| ["exe", "lnk", "url"].iter().any(|x| e.eq_ignore_ascii_case(x))) && p.is_file()
}

/// Adds a program, a shortcut or an app of the index (Store apps). No name: the file's.
pub fn add(db: &Db, path: &str, name: Option<&str>) -> Result<(), String> {
    if !program(path) && !app_search::all().iter().any(|h| h.path.eq_ignore_ascii_case(path)) {
        return Err("only programs and shortcuts of this PC can be added".into());
    }
    let name = name.or_else(|| Path::new(path).file_stem()?.to_str()).unwrap_or(path).to_string();
    let mut apps = added(db);
    if !apps.iter().any(|(_, p)| p.eq_ignore_ascii_case(path)) {
        apps.push((name, path.to_string()));
    }
    save(db, &apps)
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

fn steam_root() -> Option<PathBuf> {
    reg_value(HKEY_CURRENT_USER, r"Software\Valve\Steam", "SteamPath").map(|p| PathBuf::from(p.replace('/', "\\")))
}

fn uninstall_icon(sub: &str) -> Option<String> {
    let keys: [(HKEY, &str); 2] =
        [(HKEY_LOCAL_MACHINE, r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall"), (HKEY_LOCAL_MACHINE, r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall")];
    keys.iter().find_map(|(hive, path)| reg_value(*hive, &format!(r"{path}\{sub}"), "DisplayIcon")).map(|i| i.trim_matches('"').to_string())
}

/// The one file of `dir` that `keep` accepts (a lower-case name); None when several fit.
fn only_file(dir: &Path, keep: impl Fn(&str) -> bool) -> Option<PathBuf> {
    let mut found = std::fs::read_dir(dir).ok()?.flatten().filter(|e| keep(&e.file_name().to_string_lossy().to_lowercase())).map(|e| e.path());
    found.next().filter(|_| found.next().is_none())
}

/// A program at the top of a game's folder that can be the game itself.
fn game_exe(name: &str) -> bool {
    name.ends_with(".exe") && !["crash", "unins", "setup", "install", "redist", "report", "helper"].iter().any(|w| name.contains(w))
}

/// Steam's small copy of a game's icon: `<40 hex digits>.jpg`.
fn steam_small_icon(name: &str) -> bool {
    name.strip_suffix(".jpg").is_some_and(|hash| hash.len() == 40 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Steam registers an icon for most games, not all: then the game's own program, then Steam's small copy.
fn steam_icon(root: &Path, library: &Path, id: &str, folder: Option<String>) -> String {
    if let Some(ico) = uninstall_icon(&format!("Steam App {id}")).filter(|i| Path::new(i).is_file()) {
        return format!("file:{ico}");
    }
    let exe = folder.and_then(|f| only_file(&library.join(r"steamapps\common").join(f), game_exe)).map(|p| p.to_string_lossy().into_owned());
    if let Some(exe) = exe.filter(|e| super::tray_icons::has_own_icon(e)) {
        return exe;
    }
    only_file(&root.join(r"appcache\librarycache").join(id), steam_small_icon).map(|p| format!("file:{}", p.display())).unwrap_or_default()
}

fn steam(out: &mut Vec<Game>) {
    let Some(root) = steam_root() else { return };
    let mut libraries = vec![root.clone()];
    if let Ok(text) = std::fs::read_to_string(root.join(r"steamapps\libraryfolders.vdf")) {
        for p in vdf_paths(&text) {
            let p = PathBuf::from(p);
            if !libraries.iter().any(|l| l.to_string_lossy().eq_ignore_ascii_case(&p.to_string_lossy())) {
                libraries.push(p);
            }
        }
    }
    for lib in libraries {
        let Ok(dir) = std::fs::read_dir(lib.join("steamapps")) else { continue };
        for entry in dir.flatten() {
            let file = entry.file_name().to_string_lossy().to_lowercase();
            if !(file.starts_with("appmanifest_") && file.ends_with(".acf")) {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(entry.path()) else { continue };
            let (Some(id), Some(name)) = (vdf_value(&text, "appid"), vdf_value(&text, "name")) else { continue };
            // StateFlags 4 = fully installed.
            let installed = vdf_value(&text, "StateFlags").and_then(|f| f.parse::<u32>().ok()).is_some_and(|f| f & 4 != 0);
            if !installed || STEAM_SKIP.contains(&id.as_str()) || skipped(&name) || known(out, &name) {
                continue;
            }
            let icon = steam_icon(&root, &lib, &id, vdf_value(&text, "installdir"));
            out.push(Game { name, source: "steam", launch: format!("steam://rungameid/{id}"), args: String::new(), icon });
        }
    }
}

fn epic(out: &mut Vec<Game>) {
    let dir = std::env::var("ProgramData").map(PathBuf::from).unwrap_or_else(|_| PathBuf::from(r"C:\ProgramData")).join(r"Epic\EpicGamesLauncher\Data\Manifests");
    let Ok(dir) = std::fs::read_dir(dir) else { return };
    for entry in dir.flatten() {
        if !entry.file_name().to_string_lossy().to_lowercase().ends_with(".item") {
            continue;
        }
        let Some(m) = std::fs::read_to_string(entry.path()).ok().and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok()) else { continue };
        let s = |k: &str| m.get(k).and_then(serde_json::Value::as_str).unwrap_or_default().to_string();
        let games = m.get("AppCategories").and_then(serde_json::Value::as_array).is_none_or(|c| c.iter().any(|v| v.as_str() == Some("games")));
        let (name, app) = (s("DisplayName"), s("AppName"));
        if name.is_empty() || app.is_empty() || !games || m.get("bIsIncompleteInstall").and_then(serde_json::Value::as_bool) == Some(true) || known(out, &name) {
            continue;
        }
        let (ns, item) = (s("CatalogNamespace"), s("CatalogItemId"));
        let launch = if ns.is_empty() || item.is_empty() {
            format!("com.epicgames.launcher://apps/{app}?action=launch&silent=true")
        } else {
            format!("com.epicgames.launcher://apps/{ns}%3A{item}%3A{app}?action=launch&silent=true")
        };
        let exe = Path::new(&s("InstallLocation")).join(s("LaunchExecutable"));
        let icon = if exe.is_file() { exe.to_string_lossy().into_owned() } else { String::new() };
        out.push(Game { name, source: "epic", launch, args: String::new(), icon });
    }
}

/// `product_install_full_path: "C:/Riot Games/VALORANT/live"` from a Riot product settings file. Pure.
pub fn yaml_value(text: &str, key: &str) -> Option<String> {
    text.lines().find_map(|l| {
        let (k, v) = l.trim().split_once(':')?;
        (k.trim() == key).then(|| v.trim().trim_matches('"').to_string()).filter(|v| !v.is_empty())
    })
}

fn riot(out: &mut Vec<Game>) {
    let data = std::env::var("ProgramData").map(PathBuf::from).unwrap_or_else(|_| PathBuf::from(r"C:\ProgramData")).join("Riot Games");
    let client = std::fs::read_to_string(data.join("RiotClientInstalls.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|j| j.get("rc_default").and_then(serde_json::Value::as_str).map(|p| p.replace('/', "\\")))
        .unwrap_or_else(|| r"C:\Riot Games\Riot Client\RiotClientServices.exe".into());
    if !Path::new(&client).is_file() {
        return;
    }
    let Ok(dir) = std::fs::read_dir(data.join("Metadata")) else { return };
    for entry in dir.flatten() {
        let folder = entry.file_name().to_string_lossy().into_owned();
        let Some(product) = folder.strip_suffix(".live") else { continue };
        let settings = entry.path().join(format!("{folder}.product_settings.yaml"));
        let Some(path) = std::fs::read_to_string(settings).ok().and_then(|t| yaml_value(&t, "product_install_full_path")) else { continue };
        if !Path::new(&path).is_dir() {
            continue;
        }
        let name = match product {
            "valorant" => "VALORANT",
            "league_of_legends" => "League of Legends",
            "teamfighttactics" => "Teamfight Tactics",
            "bacon" => "Legends of Runeterra",
            "lion" => "2XKO",
            other => other,
        }
        .to_string();
        if known(out, &name) {
            continue;
        }
        let ico = entry.path().join(format!("{folder}.ico"));
        let icon = if ico.is_file() { format!("file:{}", ico.display()) } else { String::new() };
        out.push(Game { name, source: "riot", launch: client.clone(), args: format!("--launch-product={product} --launch-patchline=live"), icon });
    }
}

fn others(out: &mut Vec<Game>) {
    for hit in app_search::all() {
        if skipped(&hit.name) || known(out, &hit.name) {
            continue;
        }
        let lower = hit.name.to_lowercase();
        let is_known = KNOWN.iter().any(|k| lower.starts_with(k));
        let lnk = hit.path.to_lowercase().ends_with(".lnk");
        if !is_known && !lnk {
            continue;
        }
        if !is_known && !apps_enum::target_exe(&hit.path).is_some_and(|t| is_game_path(&t)) {
            continue;
        }
        // Desktop shortcuts named « Jouer à X » / « Play X ».
        let name = ["Jouer à ", "Jouer a ", "Play "].iter().find_map(|p| hit.name.strip_prefix(p)).unwrap_or(&hit.name).to_string();
        if known(out, &name) {
            continue;
        }
        out.push(Game { name, source: "other", launch: hit.path.clone(), args: String::new(), icon: hit.path });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valve_and_riot_files_parse() {
        let acf = "\"AppState\"\n{\n\t\"appid\"\t\t\"714010\"\n\t\"name\"\t\t\"Aimlabs\"\n\t\"StateFlags\"\t\t\"4\"\n}";
        assert_eq!(vdf_value(acf, "appid").as_deref(), Some("714010"));
        assert_eq!(vdf_value(acf, "name").as_deref(), Some("Aimlabs"));
        assert_eq!(vdf_value(acf, "stateflags").as_deref(), Some("4"));
        let vdf = "\"libraryfolders\"\n{\n\t\"0\"\n\t{\n\t\t\"path\"\t\t\"C:\\\\Program Files (x86)\\\\Steam\"\n\t}\n\t\"1\"\n\t{\n\t\t\"path\"\t\t\"D:\\\\SteamLibrary\"\n\t}\n}";
        assert_eq!(vdf_paths(vdf), vec![r"C:\Program Files (x86)\Steam".to_string(), r"D:\SteamLibrary".to_string()]);
        let yaml = "product_install_full_path: \"C:/Riot Games/VALORANT/live\"\nproduct_install_root: \"C:/Riot Games\"";
        assert_eq!(yaml_value(yaml, "product_install_full_path").as_deref(), Some("C:/Riot Games/VALORANT/live"));
        assert!(game_exe("faar.exe") && !game_exe("unitycrashhandler64.exe") && !game_exe("readme.txt"));
        assert!(steam_small_icon("7807d6dcd71d8161465619b4f041794b0353a6d0.jpg") && !steam_small_icon("header.jpg") && !steam_small_icon("library_600x900.jpg"));
        assert!(skipped("Steamworks Common Redistributables") && skipped("Rockstar Games Launcher") && !skipped("VALORANT"));
    }

    #[test]
    fn added_apps_join_the_games_once() {
        let dir = std::env::temp_dir().join(format!("lucent-games-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = Db::open_file(&dir.join("t.db")).unwrap();
        let exe = r"C:\Windows\explorer.exe";
        add(&db, exe, None).unwrap();
        assert_eq!(added(&db), [("explorer".to_string(), exe.to_string())]);
        remove(&db, exe, "").unwrap();
        assert!(added(&db).is_empty() && hidden_count(&db) == 0);
        remove(&db, "riot.exe", "--launch-product=valorant").unwrap();
        assert!(hidden(&db).contains(&key("Riot.exe", "--launch-product=valorant")) && !hidden(&db).contains(&key("riot.exe", "--launch-product=lol")));
        restore(&db).unwrap();
        assert_eq!(hidden_count(&db), 0);
        drop(db);
        let _ = std::fs::remove_dir_all(&dir);
        let g = |n: &str, l: &str| Game { name: n.into(), source: "other", launch: l.into(), args: String::new(), icon: String::new() };
        let all = with_added(vec![g("Zelda", "C:\\z.lnk")], vec![("Blender".into(), "C:\\b.exe".into()), ("Z".into(), "c:\\Z.LNK".into())]);
        let got: Vec<(&str, &str)> = all.iter().map(|g| (g.name.as_str(), g.source)).collect();
        assert_eq!(got, [("Blender", "app"), ("Zelda", "other")]);
        assert!(program(r"C:\Windows\explorer.exe"));
        for bad in [r"C:\Windows\win.ini", r"C:\no\such.exe", r"\\server\share\x.exe", "calc.exe"] {
            assert!(!program(bad), "{bad}");
        }
    }

    /// The games on this PC. `cargo test --release -p lucent-core live_games -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_games() {
        let t = Instant::now();
        let games = list();
        for g in &games {
            println!("{:6} {} | {} {} | {}", g.source, g.name, g.launch, g.args, g.icon);
        }
        println!("{} games in {:?}", games.len(), t.elapsed());
    }
}
