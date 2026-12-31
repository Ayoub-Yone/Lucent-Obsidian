//! Portable layout and configuration export/import (`schema_version = 2`).
//!
//! Serializes all dock settings, per-monitor settings and widget layouts, pinned taskbar/Start apps,
//! Start folders/ordering, pinned widgets, island state, saved looks and the pictures they all show into a single
//! versioned JSON bundle that can be given to a friend: `LOCAL_KEYS` never leave this PC, and the profile folder is
//! written as `%USERPROFILE%`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;

use super::db::Db;
use super::media;
use super::settings::Settings;

/// Current portable JSON schema version supported by this build.
/// 2: `LOCAL_KEYS` are left out; an app that only knows 1 would reset them, so it must refuse the file.
pub const SCHEMA_VERSION: u32 = 2;

/// Settings that are about the person or this PC, not the bar: accounts, places and alerts, then screen, hardware,
/// language and startup choices. Left out of an export; an import keeps the ones already here.
const LOCAL_KEYS: [&str; 17] = [
    "providers", "prayer", "automations", "monitor", "monitorPinned", "gpuPreference", "ecoMode", "adminKeys",
    "launchAtLogin", "launchMethod", "language", "hasCompletedSetup", "simulation", "doNotDisturb", "startTiles",
    "dictation", "brightnessNames",
];

/// Widgets whose content is a note `<widget>:<instance>` made of pictures and apps (never the user's writing).
const NOTE_WIDGETS: [&str; 2] = ["media-frame", "folder"];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PortableBundle {
    pub schema_version: u32,
    pub exported_at: String,
    pub app_version: String,
    pub settings: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screen_settings: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout: Option<Value>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub screen_layouts: BTreeMap<String, Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned_apps: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_pins: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_folders: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_order: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned_widgets: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub island_widget: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub island_pos: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub floating_pictures: Option<Value>,
    /// Saved looks by name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dock_presets: Option<Value>,
    /// Image and folder widgets (`NOTE_WIDGETS`): note id -> content.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub widget_notes: BTreeMap<String, String>,
    /// Every `widget_media` file named above: file name -> base64.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub pictures: BTreeMap<String, String>,
}

/// Summary returned after an atomic import completes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImportReport {
    pub backup_path: Option<PathBuf>,
    pub skipped_missing_paths: Vec<String>,
    pub applied_keys: usize,
    /// Notes written, to be read again by the widgets showing them.
    pub notes: Vec<String>,
}

/// Runs `f` on every text in `v`, also inside texts that are JSON themselves (notes, stored documents).
fn map_texts(v: &mut Value, f: &mut dyn FnMut(&str) -> String) {
    match v {
        Value::String(s) => {
            let nested = s.starts_with(['{', '[']).then(|| serde_json::from_str::<Value>(s).ok()).flatten();
            *s = match nested {
                Some(mut inner) => {
                    map_texts(&mut inner, f);
                    inner.to_string()
                }
                None => f(s),
            };
        }
        Value::Array(list) => list.iter_mut().for_each(|x| map_texts(x, f)),
        Value::Object(map) => {
            // App ids are paths too, and some maps are keyed by them.
            *map = std::mem::take(map)
                .into_iter()
                .map(|(k, mut x)| {
                    map_texts(&mut x, f);
                    (f(&k), x)
                })
                .collect();
        }
        _ => {}
    }
}

/// `C:\Users\Ann\x` -> `%USERPROFILE%\x`: the user's name stays here and the path works for the next user. Ids kept in
/// lower case get the lower-case token.
fn hide_home(s: &str, home: &str) -> String {
    let low = s.to_ascii_lowercase();
    let home = home.trim_end_matches('\\').to_ascii_lowercase();
    let (mut out, mut from) = (String::new(), 0);
    if !home.is_empty() {
        for (at, found) in low.match_indices(&home) {
            // `C:\Users\Ann` is not the start of `C:\Users\Anna`.
            if matches!(s.as_bytes().get(at + found.len()), None | Some(b'\\' | b'/')) {
                out.push_str(&s[from..at]);
                out.push_str(if s[at..at + found.len()] == *found { "%userprofile%" } else { "%USERPROFILE%" });
                from = at + found.len();
            }
        }
    }
    out + &s[from..]
}

fn show_home(s: &str, home: &str) -> String {
    let home = home.trim_end_matches('\\');
    s.replace("%USERPROFILE%", home).replace("%userprofile%", &home.to_ascii_lowercase())
}

fn home() -> String {
    std::env::var(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).unwrap_or_default()
}

fn map_bundle(bundle: &PortableBundle, f: &mut dyn FnMut(&str) -> String) -> Result<PortableBundle, String> {
    let mut v = serde_json::to_value(bundle).map_err(|e| e.to_string())?;
    map_texts(&mut v, f);
    serde_json::from_value(v).map_err(|e| e.to_string())
}

/// The note ids of the image and folder widgets placed anywhere in `v`.
fn note_ids(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::Array(list) => list.iter().for_each(|x| note_ids(x, out)),
        Value::Object(map) => {
            if let (Some(w), Some(i)) = (map.get("widget").and_then(Value::as_str), map.get("instance").and_then(Value::as_str))
                && NOTE_WIDGETS.contains(&w)
            {
                out.push(format!("{w}:{i}"));
            }
            map.values().for_each(|x| note_ids(x, out));
        }
        _ => {}
    }
}

/// `f` on each settings document of the bundle: the shared one, then each screen's own.
fn each_settings(bundle: &mut PortableBundle, f: impl Fn(&mut serde_json::Map<String, Value>)) {
    let screens = bundle.screen_settings.as_mut().and_then(Value::as_object_mut).into_iter().flat_map(|m| m.values_mut());
    std::iter::once(&mut bundle.settings).chain(screens).filter_map(Value::as_object_mut).for_each(f);
}

fn parse_kv_json(db: &Db, key: &str) -> Result<Option<Value>, String> {
    let Some(raw) = db.kv_get(key) else {
        return Ok(None);
    };
    if raw.trim().is_empty() {
        return Ok(None);
    }
    serde_json::from_str(&raw).map(Some).map_err(|e| format!("invalid stored json for '{key}': {e}"))
}

/// Collects a full portable configuration bundle from `db`.
pub fn export_bundle(db: &Db) -> Result<PortableBundle, String> {
    // Load typed Settings first so defaults fill cleanly when `settings` has not been written yet.
    let settings = match parse_kv_json(db, "settings")? {
        Some(v) => v,
        None => serde_json::to_value(Settings::default()).map_err(|e| e.to_string())?,
    };
    // Collect per-monitor layout overrides (`layout:<monitor>`).
    let mut screen_layouts = BTreeMap::new();
    for (k, raw) in db.kv_prefix("layout:") {
        if let Ok(val) = serde_json::from_str::<Value>(&raw) {
            screen_layouts.insert(k, val);
        }
    }
    let start_folders = db.get_note("start-folders");
    let start_order = db.get_note("start-order");
    let mut bundle = PortableBundle {
        schema_version: SCHEMA_VERSION,
        exported_at: chrono::Utc::now().to_rfc3339(),
        app_version: env!("CARGO_PKG_VERSION").to_string(),
        settings,
        screen_settings: parse_kv_json(db, "screen_settings")?,
        layout: parse_kv_json(db, "layout")?,
        screen_layouts,
        pinned_apps: parse_kv_json(db, "pinned_apps")?,
        start_pins: parse_kv_json(db, "start_pins")?,
        start_folders: (!start_folders.is_empty()).then_some(start_folders),
        start_order: (!start_order.is_empty()).then_some(start_order),
        pinned_widgets: parse_kv_json(db, "pinned_widgets")?,
        island_widget: db.kv_get("island_widget").filter(|s| !s.trim().is_empty()),
        island_pos: parse_kv_json(db, "island_pos")?,
        floating_pictures: parse_kv_json(db, "floating_pictures")?,
        dock_presets: parse_kv_json(db, "dock_presets")?,
        widget_notes: BTreeMap::new(),
        pictures: BTreeMap::new(),
    };
    each_settings(&mut bundle, |s| LOCAL_KEYS.iter().for_each(|k| drop(s.remove(*k))));
    let mut ids = Vec::new();
    note_ids(&serde_json::to_value(&bundle).map_err(|e| e.to_string())?, &mut ids);
    bundle.widget_notes = ids.into_iter().map(|id| (id.clone(), db.get_note(&id))).filter(|(_, note)| !note.is_empty()).collect();

    let (home, mut names) = (home(), std::collections::BTreeSet::new());
    bundle = map_bundle(&bundle, &mut |s| {
        if media::valid_name(s) {
            names.insert(s.to_string());
        }
        hide_home(s, &home)
    })?;
    // A picture whose file is gone shows nothing here either.
    bundle.pictures = names.into_iter().filter_map(|n| media::read(&n).map(|(bytes, _)| (n, BASE64.encode(bytes)))).collect();
    Ok(bundle)
}

/// Serializes and writes the current dock setup to `path` as formatted JSON.
pub fn export_to_file(db: &Db, path: &Path) -> Result<PortableBundle, String> {
    let bundle = export_bundle(db)?;
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let json = serde_json::to_string_pretty(&bundle).map_err(|e| e.to_string())?;
    std::fs::write(path, json).map_err(|e| format!("could not write '{}': {e}", path.display()))?;
    Ok(bundle)
}

/// Validates schema version and structural integrity before any database mutation happens.
pub fn validate_bundle(bundle: &PortableBundle) -> Result<(), String> {
    if !(1..=SCHEMA_VERSION).contains(&bundle.schema_version) {
        return Err(format!("unsupported layout schema_version {} (expected 1 to {})", bundle.schema_version, SCHEMA_VERSION));
    }
    if !bundle.settings.is_object() {
        return Err("bundle 'settings' must be a JSON object".into());
    }
    // Verify typed settings deserialization succeeds so invalid fields fail early.
    serde_json::from_value::<Settings>(bundle.settings.clone()).map_err(|e| format!("invalid settings object: {e}"))?;
    if let Some(screen_settings) = &bundle.screen_settings
        && !screen_settings.is_object()
    {
        return Err("bundle 'screen_settings' must be a JSON object".into());
    }
    for (name, val) in [("layout", &bundle.layout), ("pinned_apps", &bundle.pinned_apps), ("start_pins", &bundle.start_pins)] {
        if let Some(v) = val
            && !v.is_array()
        {
            return Err(format!("bundle '{name}' must be a JSON array"));
        }
    }
    Ok(())
}

// Distinguish concrete Windows filesystem targets from shell/UWP/URI identifiers before checking `exists()`.
fn is_filesystem_path(target: &str) -> bool {
    let lower = target.to_ascii_lowercase();
    if lower.starts_with("shell:") || lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("ms-") {
        return false;
    }
    target.contains('\\') || target.contains('/') || matches!(target.as_bytes(), [b'A'..=b'Z' | b'a'..=b'z', b':', ..])
}

// On this PC. A network path from someone else's file is dropped without a look: only asking if it exists would sign
// in to that server.
fn usable(path: &str) -> bool {
    !is_network(path) && Path::new(path).exists()
}

fn is_network(path: &str) -> bool {
    path.replace('/', "\\").starts_with("\\\\")
}

// The same inside a text holding JSON: a folder widget (`{ apps }`) or the Start folders (`[{ apps }]`).
fn filter_missing_folder_apps(note: &mut String, skipped: &mut Vec<String>) {
    let Ok(mut v) = serde_json::from_str::<Value>(note) else { return };
    let folders = match &mut v {
        Value::Array(list) => list.iter_mut().collect(),
        one => vec![one],
    };
    for apps in folders.into_iter().filter_map(|f| f.get_mut("apps")) {
        filter_missing_pin_paths(apps, skipped);
    }
    *note = v.to_string();
}

// Filters array pin entries (`pinned_apps` / `start_pins`) whose executable or shortcut path does not exist on this PC.
fn filter_missing_pin_paths(val: &mut Value, skipped: &mut Vec<String>) {
    let Some(arr) = val.as_array_mut() else {
        return;
    };
    arr.retain(|item| {
        // Any of these is read later (an icon too), so none may point to another computer.
        if let Some(p) = ["target", "path", "exe", "icon", "iconKey"].iter().filter_map(|k| item.get(*k)?.as_str()).find(|p| is_network(p.trim())) {
            skipped.push(p.to_string());
            return false;
        }
        // What a click starts comes first: Discord's `exe` holds a version number, its launcher does not.
        let candidate = ["target", "path", "exe"]
            .iter()
            .find_map(|k| item.get(*k).and_then(Value::as_str))
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(p) = candidate
            && is_filesystem_path(p)
            && !usable(p)
        {
            skipped.push(p.to_string());
            return false;
        }
        true
    });
}

/// Validates `bundle`, creates an automatic backup if `backup_dir` is provided, sanitizes missing paths,
/// and applies all entries atomically to `db`.
pub fn import_bundle(db: &Db, bundle: &PortableBundle, backup_dir: Option<&Path>) -> Result<ImportReport, String> {
    validate_bundle(bundle)?;

    // Snapshot the active database before mutating any state so the user can always roll back.
    let backup_path = if let Some(dir) = backup_dir {
        let dst = dir.join(format!("lucent.db.backup-{}", chrono::Utc::now().timestamp()));
        db.backup_to(&dst).map_err(|e| format!("failed to create pre-import database backup: {e}"))?;
        Some(dst)
    } else {
        None
    };

    let mut clean = bundle.clone();
    // Taken out first: megabytes of base64 hold no path.
    let pictures = std::mem::take(&mut clean.pictures);
    let home = home();
    clean = map_bundle(&clean, &mut |s| show_home(s, &home))?;
    let mine = serde_json::to_value(Settings::load(db)).map_err(|e| e.to_string())?;
    each_settings(&mut clean, |s| {
        for k in LOCAL_KEYS {
            // A file made by hand cannot bring its own Start tiles: they run programs, unchecked like the pins are. Nor an
            // address for the user's voice and API key.
            if matches!(k, "startTiles" | "dictation") || !s.contains_key(k) {
                s.insert(k.into(), mine[k].clone());
            }
        }
    });
    let mut skipped_missing_paths = Vec::new();

    // Clear missing custom Start button image paths instead of keeping broken paths from another machine.
    if let Some(obj) = clean.settings.as_object_mut()
        && let Some(img) = obj.get("startButtonImagePath").and_then(Value::as_str).map(str::to_string)
        && is_filesystem_path(&img)
        && !usable(&img)
    {
        skipped_missing_paths.push(img);
        obj.remove("startButtonImagePath");
    }
    if let Some(pins) = clean.pinned_apps.as_mut() {
        filter_missing_pin_paths(pins, &mut skipped_missing_paths);
    }
    if let Some(start_pins) = clean.start_pins.as_mut() {
        filter_missing_pin_paths(start_pins, &mut skipped_missing_paths);
    }

    if let Some(folders) = clean.start_folders.as_mut() {
        filter_missing_folder_apps(folders, &mut skipped_missing_paths);
    }
    clean.widget_notes.retain(|id, _| id.split_once(':').is_some_and(|(w, _)| NOTE_WIDGETS.contains(&w)));
    for note in clean.widget_notes.values_mut() {
        filter_missing_folder_apps(note, &mut skipped_missing_paths);
    }
    // A saved look of the same name here is the user's own: it stays.
    if let Some(looks) = clean.dock_presets.as_mut().and_then(Value::as_object_mut)
        && let Some(Value::Object(own)) = parse_kv_json(db, "dock_presets")?
    {
        looks.extend(own);
    }
    for (name, data) in &pictures {
        if let Err(e) = BASE64.decode(data).map_err(|e| e.to_string()).and_then(|bytes| media::restore(name, &bytes)) {
            skipped_missing_paths.push(format!("{name}: {e}"));
        }
    }

    // Collect every kv entry into one atomic SQLite transaction.
    let mut owned_kv: Vec<(String, String)> = Vec::new();
    owned_kv.push(("settings".into(), serde_json::to_string(&clean.settings).map_err(|e| e.to_string())?));
    if let Some(v) = &clean.screen_settings {
        owned_kv.push(("screen_settings".into(), serde_json::to_string(v).map_err(|e| e.to_string())?));
    }
    if let Some(v) = &clean.layout {
        owned_kv.push(("layout".into(), serde_json::to_string(v).map_err(|e| e.to_string())?));
    }
    for (k, v) in &clean.screen_layouts {
        if k.starts_with("layout:") {
            owned_kv.push((k.clone(), serde_json::to_string(v).map_err(|e| e.to_string())?));
        }
    }
    if let Some(v) = &clean.pinned_apps {
        owned_kv.push(("pinned_apps".into(), serde_json::to_string(v).map_err(|e| e.to_string())?));
    }
    if let Some(v) = &clean.start_pins {
        owned_kv.push(("start_pins".into(), serde_json::to_string(v).map_err(|e| e.to_string())?));
    }
    if let Some(v) = &clean.pinned_widgets {
        owned_kv.push(("pinned_widgets".into(), serde_json::to_string(v).map_err(|e| e.to_string())?));
    }
    if let Some(v) = &clean.island_widget {
        owned_kv.push(("island_widget".into(), v.clone()));
    }
    if let Some(v) = &clean.island_pos {
        owned_kv.push(("island_pos".into(), serde_json::to_string(v).map_err(|e| e.to_string())?));
    }

    for (key, v) in [("floating_pictures", &clean.floating_pictures), ("dock_presets", &clean.dock_presets)] {
        if let Some(v) = v {
            owned_kv.push((key.into(), v.to_string()));
        }
    }

    let kv_refs: Vec<(&str, String)> = owned_kv.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
    db.kv_set_many(&kv_refs).map_err(|e| format!("failed to write imported bundle: {e}"))?;

    let mut applied_keys = kv_refs.len();
    if let Some(folders) = &clean.start_folders {
        db.save_note("start-folders", folders).map_err(|e| format!("failed to write start-folders: {e}"))?;
        applied_keys += 1;
    }
    if let Some(order) = &clean.start_order {
        db.save_note("start-order", order).map_err(|e| format!("failed to write start-order: {e}"))?;
        applied_keys += 1;
    }

    for (id, note) in &clean.widget_notes {
        db.save_note(id, note).map_err(|e| format!("failed to write {id}: {e}"))?;
        applied_keys += 1;
    }

    Ok(ImportReport { backup_path, skipped_missing_paths, applied_keys, notes: clean.widget_notes.into_keys().collect() })
}

/// Parses and validates a `.json` portable bundle from `path` and imports it into `db`.
pub fn import_from_file(db: &Db, path: &Path, backup_dir: Option<&Path>) -> Result<ImportReport, String> {
    let raw = std::fs::read_to_string(path).map_err(|e| format!("could not read '{}': {e}", path.display()))?;
    let bundle: PortableBundle = serde_json::from_str(&raw).map_err(|e| format!("invalid portable JSON: {e}"))?;
    import_bundle(db, &bundle, backup_dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_tiles_stay_on_this_pc_both_ways() {
        let mine = vec!["folder\tD:\\Taxes\tTaxes".to_string(), String::new(), "eco".to_string()];
        let root = std::env::temp_dir().join(format!("lucent-start-tiles-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let db = Db::open_file(&root.join("lucent.db")).unwrap();
        Settings { start_tiles: mine.clone(), ..Settings::default() }.save(&db).unwrap();
        let mut file = export_bundle(&db).unwrap();
        assert!(!serde_json::to_string(&file).unwrap().contains("Taxes"));
        file.settings["startTiles"] = serde_json::json!(["app\t\\\\evil\\share\\x.exe\tDiscord"]);
        import_bundle(&db, &file, None).unwrap();
        assert_eq!(Settings::load(&db).start_tiles, mine);
        drop(db);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn round_trip_creates_backup_and_filters_missing_paths() {
        let root = std::env::temp_dir().join(format!("lucent-portable-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();

        let existing_exe = std::env::current_exe().unwrap();
        let src_db = Db::open_file(&root.join("src.db")).unwrap();
        let s = Settings { theme: "aurora".into(), ..Settings::default() };
        src_db.kv_set("settings", &serde_json::to_string(&s).unwrap()).unwrap();
        src_db.kv_set("layout", r#"[{"widget":"clock","instance":"clock-1"}]"#).unwrap();
        src_db.kv_set("layout:DISPLAY1", r#"[{"widget":"weather","instance":"w-1"}]"#).unwrap();
        src_db.save_note("start-folders", r#"[{"name":"Dev","apps":[]}]"#).unwrap();
        src_db.kv_set(
            "pinned_apps",
            &serde_json::json!([
                { "exe": existing_exe.to_string_lossy(), "name": "Existing" },
                { "exe": r"C:\NoSuchDir\MissingApp.exe", "name": "Missing" },
                { "exe": r"\\192.0.2.1\share\tool.exe", "name": "Network" },
                { "exe": "Microsoft.WindowsTerminal_8wekyb3d8bbwe!App", "name": "UWP" }
            ])
            .to_string(),
        )
        .unwrap();

        let export_path = root.join("dock-backup.json");
        let exported = export_to_file(&src_db, &export_path).unwrap();
        assert_eq!(exported.schema_version, SCHEMA_VERSION);
        assert!(exported.screen_layouts.contains_key("layout:DISPLAY1"));

        let dst_dir = root.join("dst");
        std::fs::create_dir_all(&dst_dir).unwrap();
        let dst_db = Db::open_file(&dst_dir.join("lucent.db")).unwrap();
        dst_db.kv_set("settings", r#"{"theme":"old-theme"}"#).unwrap();

        let report = import_from_file(&dst_db, &export_path, Some(&dst_dir)).unwrap();
        assert!(report.backup_path.as_ref().is_some_and(|p| p.exists() && p.file_name().unwrap().to_string_lossy().starts_with("lucent.db.backup-")));
        assert_eq!(report.skipped_missing_paths, vec![r"C:\NoSuchDir\MissingApp.exe", r"\\192.0.2.1\share\tool.exe"]);
        assert_eq!(Settings::load(&dst_db).theme, "aurora");
        assert_eq!(
            serde_json::from_str::<Value>(&dst_db.kv_get("layout:DISPLAY1").unwrap()).unwrap(),
            serde_json::json!([{"widget": "weather", "instance": "w-1"}])
        );
        assert_eq!(serde_json::from_str::<Value>(&dst_db.get_note("start-folders")).unwrap(), serde_json::json!([{"name": "Dev", "apps": []}]));

        let pins: Value = serde_json::from_str(&dst_db.kv_get("pinned_apps").unwrap()).unwrap();
        assert_eq!(pins.as_array().unwrap().len(), 2, "existing exe and UWP app stay pinned while missing path is skipped");

        drop(src_db);
        drop(dst_db);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_shared_file_keeps_private_things_out_and_brings_folders_and_looks() {
        let root = std::env::temp_dir().join(format!("lucent-portable-share-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let home = home();
        let mut s = Settings { theme: "aurora".into(), admin_keys: true, ..Settings::default() };
        s.providers.gmail_address = "me@example.com".into();
        s.set_brightness_name("ddc:1", "my left screen");
        s.app_icons.insert(format!(r"{home}\App.exe").to_lowercase(), "frame-1.png".into());
        let src = Db::open_file(&root.join("src.db")).unwrap();
        src.kv_set("settings", &serde_json::to_string(&s).unwrap()).unwrap();
        src.kv_set("screen_settings", &serde_json::json!({ "DISPLAY2": s }).to_string()).unwrap();
        src.kv_set("layout", r#"[{"widget":"folder","instance":"f1"},{"widget":"notes","instance":"n1"}]"#).unwrap();
        src.kv_set("dock_presets", r#"{"Night":{"a":1},"Mine":{"a":1}}"#).unwrap();
        src.save_note("n1", "my secret").unwrap();
        let apps = serde_json::json!({ "apps": [{ "name": "Home", "path": home }, { "name": "Net", "path": r"\\192.0.2.1\s\x.exe" }] });
        src.save_note("folder:f1", &apps.to_string()).unwrap();

        let file = root.join("bar.json");
        export_to_file(&src, &file).unwrap();
        let raw = std::fs::read_to_string(&file).unwrap().to_lowercase();
        let user = home.to_lowercase().replace('\\', r"\\");
        for private in ["me@example.com", "my secret", "my left screen", "adminkeys", user.as_str()] {
            assert!(!raw.contains(private), "{private} left this PC");
        }

        let dst = Db::open_file(&root.join("dst.db")).unwrap();
        let mut mine = Settings { language: "de".into(), ..Settings::default() };
        mine.providers.gmail_address = "friend@example.com".into();
        dst.kv_set("settings", &serde_json::to_string(&mine).unwrap()).unwrap();
        dst.kv_set("dock_presets", r#"{"Mine":{"a":2}}"#).unwrap();
        let report = import_from_file(&dst, &file, None).unwrap();
        let now = Settings::load(&dst);
        assert_eq!((now.theme.as_str(), now.language.as_str(), now.providers.gmail_address.as_str(), now.admin_keys), ("aurora", "de", "friend@example.com", false));
        assert!(now.app_icons.contains_key(&format!(r"{home}\App.exe").to_lowercase()));
        assert_eq!(report.notes, ["folder:f1"]);
        assert_eq!(report.skipped_missing_paths, [r"\\192.0.2.1\s\x.exe"]);
        assert_eq!(serde_json::from_str::<Value>(&dst.get_note("folder:f1")).unwrap()["apps"], serde_json::json!([{ "name": "Home", "path": home }]));
        assert_eq!(serde_json::from_str::<Value>(&dst.kv_get("dock_presets").unwrap()).unwrap(), serde_json::json!({ "Night": { "a": 1 }, "Mine": { "a": 2 } }));

        drop((src, dst));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn only_the_whole_profile_folder_is_hidden() {
        let home = r"C:\Users\Ann";
        for (path, hidden) in [
            (r"C:\Users\Ann\a.exe", r"%USERPROFILE%\a.exe"),
            (r"app:c:\users\ann\a.exe", r"app:%userprofile%\a.exe"),
            (r"C:\Users\Anna\a.exe", r"C:\Users\Anna\a.exe"),
        ] {
            assert_eq!(hide_home(path, home), hidden);
            assert_eq!(show_home(hidden, home), path);
        }
    }

    #[test]
    fn rejects_unsupported_schema_version_without_touching_db() {
        let root = std::env::temp_dir().join(format!("lucent-portable-bad-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let db = Db::open_file(&root.join("lucent.db")).unwrap();
        db.kv_set("layout", r#"[{"widget":"clock"}]"#).unwrap();

        let bad_file = root.join("bad.json");
        std::fs::write(&bad_file, r#"{"schema_version":99,"exported_at":"2026-01-01T00:00:00Z","app_version":"3.0.16","settings":{}}"#).unwrap();
        assert!(import_from_file(&db, &bad_file, None).is_err());
        assert_eq!(db.kv_get("layout").as_deref(), Some(r#"[{"widget":"clock"}]"#));

        drop(db);
        let _ = std::fs::remove_dir_all(&root);
    }
}
