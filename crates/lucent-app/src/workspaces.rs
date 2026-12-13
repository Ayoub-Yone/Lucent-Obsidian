//! Workspace automation on the visibility watcher's existing tick. No timer or file polling.
use std::io::{Read, Write};
use std::path::Path;
use std::time::{Duration, Instant};

use chrono::{Datelike, Timelike};
use lucent_core::i18n::{Lang, bi};
use lucent_core::storage::profiles::{Profile, Profiles};
use lucent_core::storage::settings::Settings;
use lucent_core::storage::workspaces::{Context, Rules};
use lucent_core::win32::apps_enum::process_image_path;

use crate::{overlay, watch};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct View {
    pub names: Vec<String>,
    pub active: Option<String>,
    pub previous: Option<String>,
    pub rules: Rules,
    pub preview: Option<(String, Option<usize>)>,
    pub app: String,
    pub message: String,
    pub busy: bool,
}

#[derive(Default)]
pub struct Router {
    pub view: View,
    pub last_front: Option<watch::Front>,
    pid: Option<u32>,
    pending: Option<(String, Instant)>,
}

impl Router {
    pub fn update(&mut self, profiles: &Profiles) {
        self.view.names = profiles.names();
        self.view.active.clone_from(&profiles.active);
        self.view.previous.clone_from(&profiles.previous);
        self.view.rules.clone_from(&profiles.routing);
        self.view.message.clear();
        self.view.preview = None;
        self.pending = None;
    }

    pub fn sample(&mut self, screens: usize, front: Option<watch::Front>, blocked: bool) -> Option<String> {
        let blocked = blocked || front.is_none();
        let Some(f) = front.or(self.last_front) else {
            self.pending = None;
            return None;
        };
        if self.pid != Some(f.pid) {
            self.pid = Some(f.pid);
            self.view.app = process_image_path(f.pid)
                .and_then(|path| Path::new(&path).file_name().map(|s| s.to_string_lossy().into_owned()))
                .unwrap_or_default();
        }
        let now = chrono::Local::now();
        let mut context = Context {
            screens,
            game: f.game,
            fullscreen: f.fullscreen,
            desktop: f.desktop,
            maximized: f.maximized,
            app: self.view.app.clone(),
            weekday: now.weekday().number_from_monday() as u8,
            minute: (now.hour() * 60 + now.minute()) as u16,
            ..Context::default()
        };
        if self
            .view
            .rules
            .rules
            .iter()
            .any(|r| r.power != lucent_core::storage::workspaces::Power::Any)
        {
            use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
            let mut ps = SYSTEM_POWER_STATUS::default();
            if unsafe { GetSystemPowerStatus(&mut ps) }.is_ok() {
                context.battery = match ps.ACLineStatus {
                    0 => Some(true),
                    1 => Some(false),
                    _ => None,
                };
                context.saver = ps.SystemStatusFlag == 1;
            }
        }
        self.decide(&context, blocked, Instant::now())
    }

    fn decide(&mut self, context: &Context, blocked: bool, now: Instant) -> Option<String> {
        self.view.preview = self.view.rules.resolve(context).map(|(name, i)| (name.to_owned(), i));
        let target = self.view.preview.as_ref().map(|p| &p.0);
        if !self.view.rules.enabled || blocked || self.view.active.is_none() || self.view.active.as_ref() == target {
            self.pending = None;
            return None;
        }
        let Some(target) = target else {
            self.pending = None;
            return None;
        };
        if let Some((name, since)) = &self.pending {
            if name == target {
                if now.duration_since(*since) >= Duration::from_millis(700) {
                    return self.pending.take().map(|(name, _)| name);
                }
                return None;
            }
        }
        self.pending = Some((target.clone(), now));
        None
    }
}

/// An automatic switch only applies dock appearance, placement, widgets and pins.
/// System integration, accounts and user preferences stay under manual control.
pub fn automatic_settings(current: &Settings, target: &mut Profile) -> Result<(), String> {
    let Some(raw) = target.data.get_mut("settings") else {
        return Ok(());
    };
    let _: Settings = serde_json::from_str(raw).map_err(|e| e.to_string())?;
    let (saved, _) = Settings::parse(raw);
    let mut next = current.clone();
    crate::copy_look(&mut next, &saved);
    next.bars_per_screen = saved.bars_per_screen;
    next.dock_all_monitors = saved.dock_all_monitors;
    next.glass_all_monitors = saved.glass_all_monitors;
    next.auto_hide_dock = saved.auto_hide_dock;
    next.full_width = saved.full_width;
    next.adaptive_bar = saved.adaptive_bar;
    next.keep_other_screens = saved.keep_other_screens;
    next.hide_on_fullscreen = saved.hide_on_fullscreen;
    next.hide_on_maximized = saved.hide_on_maximized;
    next.fullscreen_dwell_reveal = saved.fullscreen_dwell_reveal;
    next.desktop_only = saved.desktop_only;
    next.disabled_modules = saved.disabled_modules;
    next.custom_css = saved.custom_css;
    next.start_button_image_path = saved.start_button_image_path;
    next.start_button_fit = saved.start_button_fit;
    next.app_order = saved.app_order;
    next.app_icons = saved.app_icons;
    next.tray_pinned = saved.tray_pinned;
    next.quick_toggles = saved.quick_toggles;
    *raw = serde_json::to_string(&next).map_err(|e| e.to_string())?;
    Ok(())
}

/// Do not save inherited system preferences over the manual copy of a workspace.
pub fn departing(profiles: &Profiles, mut leaving: Profile) -> Result<Profile, String> {
    if profiles.automatic_active {
        if let Some(raw) = profiles
            .list
            .iter()
            .find(|p| p.name == leaving.name)
            .and_then(|p| p.data.get("settings"))
        {
            let saved: Settings = serde_json::from_str(raw).map_err(|e| e.to_string())?;
            automatic_settings(&saved, &mut leaving)?;
        }
    }
    Ok(leaving)
}

#[derive(Debug)]
pub enum FileResult {
    Cancelled,
    Exported,
    Imported(Rules),
}

const FILE_LIMIT: u64 = 256 * 1024;

fn read_rules(path: &Path) -> Result<Rules, String> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    file.take(FILE_LIMIT + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    if bytes.len() as u64 > FILE_LIMIT {
        return Err("JSON > 256 KiB".into());
    }
    serde_json::from_slice(bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes)).map_err(|e| e.to_string())
}

pub(crate) fn write_rules(path: &Path, rules: &impl serde::Serialize) -> Result<(), String> {
    let data = serde_json::to_vec_pretty(rules).map_err(|e| e.to_string())?;
    if data.len() as u64 > FILE_LIMIT {
        return Err("JSON > 256 KiB".into());
    }
    let temp = path.with_extension(format!("{}.tmp", std::process::id()));
    let mut file = std::fs::File::create_new(&temp).map_err(|e| e.to_string())?;
    let result = file.write_all(&data).and_then(|_| file.sync_all());
    drop(file);
    if let Err(e) = result.and_then(|_| std::fs::rename(&temp, path)) {
        let _ = std::fs::remove_file(&temp);
        return Err(e.to_string());
    }
    Ok(())
}

/// Native modal dialogs run on their own STA. An import always starts paused.
pub fn file_dialog(owner: isize, lang: Lang, export: Option<Rules>) -> Result<FileResult, String> {
    if let Some(rules) = export {
        let title = bi(lang, "Exporter les règles", "Export rules");
        let Some(path) = overlay::pick_save(owner, title, "lucent-rules.json")? else {
            return Ok(FileResult::Cancelled);
        };
        write_rules(&path, &rules)?;
        Ok(FileResult::Exported)
    } else {
        let title = bi(lang, "Importer les règles", "Import rules");
        let Some(path) = overlay::pick_rules(owner, title)? else {
            return Ok(FileResult::Cancelled);
        };
        let mut rules = read_rules(&path)?;
        rules.enabled = false;
        Ok(FileResult::Imported(rules))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lucent_core::storage::workspaces::{Rule, Window};

    #[test]
    fn transient_focus_and_interaction_cannot_switch_workspaces() {
        let mut router = Router::default();
        router.view.active = Some("Work".into());
        router.view.rules.enabled = true;
        router.view.rules.rules.push(Rule {
            profile: "Game".into(),
            window: Window::Game,
            ..Rule::default()
        });
        let c = Context {
            game: true,
            ..Context::default()
        };
        let now = Instant::now();
        assert_eq!(router.decide(&c, false, now), None);
        assert_eq!(router.decide(&c, true, now + Duration::from_secs(1)), None);
        assert_eq!(router.decide(&c, false, now + Duration::from_secs(2)), None);
        assert_eq!(router.decide(&c, false, now + Duration::from_secs(3)).as_deref(), Some("Game"));
        router.view.rules.enabled = false;
        assert_eq!(router.decide(&c, false, now + Duration::from_secs(5)), None);
        assert_eq!(router.view.preview, Some(("Game".into(), Some(0))));
    }

    #[test]
    fn json_roundtrip_obeys_size_limit_and_does_not_clobber_an_existing_temp_file() {
        let path = std::env::temp_dir().join(format!(
            "lucent-rules-test-{}-{}.json",
            std::process::id(),
            chrono::Utc::now().timestamp_micros()
        ));
        let temp = path.with_extension(format!("{}.tmp", std::process::id()));
        let original = Rules {
            enabled: true,
            ..Default::default()
        };
        write_rules(&path, &original).unwrap();
        assert_eq!(read_rules(&path).unwrap(), original);
        std::fs::write(&temp, "existing").unwrap();
        assert!(write_rules(&path, &Rules::default()).is_err());
        assert_eq!(std::fs::read_to_string(&temp).unwrap(), "existing");
        assert_eq!(read_rules(&path).unwrap(), original);
        std::fs::remove_file(temp).unwrap();
        write_rules(&path, &Rules::default()).unwrap();
        assert!(!read_rules(&path).unwrap().enabled);
        std::fs::write(
            &path,
            [b"\xef\xbb\xbf".as_slice(), serde_json::to_vec(&original).unwrap().as_slice()].concat(),
        )
        .unwrap();
        assert_eq!(read_rules(&path).unwrap(), original);
        std::fs::write(&path, vec![b' '; FILE_LIMIT as usize + 1]).unwrap();
        assert!(read_rules(&path).unwrap_err().contains("256"));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn switching_focus_restarts_the_grace_period_instead_of_activating_a_stale_target() {
        let mut router = Router::default();
        router.view.active = Some("Desk".into());
        router.view.rules.enabled = true;
        router.view.rules.fallback = Some("Default".into());
        router.view.rules.rules.push(Rule {
            profile: "Editor".into(),
            app: "Code.exe".into(),
            ..Default::default()
        });
        let editor = Context {
            app: "code.exe".into(),
            ..Default::default()
        };
        let base = Context::default();
        let now = Instant::now();
        assert_eq!(router.decide(&editor, false, now), None);
        assert_eq!(router.decide(&base, false, now + Duration::from_millis(800)), None);
        assert_eq!(router.decide(&base, false, now + Duration::from_millis(1499)), None);
        assert_eq!(
            router.decide(&base, false, now + Duration::from_millis(1500)).as_deref(),
            Some("Default")
        );
    }

    #[test]
    fn automatic_switch_keeps_system_preferences() {
        let current = Settings {
            admin_keys: false,
            launch_at_login: false,
            ..Settings::default()
        };
        let saved = Settings {
            admin_keys: true,
            launch_at_login: true,
            size: "58".into(),
            ..Settings::default()
        };
        let mut profile = Profile::default();
        profile.data.insert("settings".into(), serde_json::to_string(&saved).unwrap());
        let ps = Profiles {
            automatic_active: true,
            list: vec![profile.clone()],
            ..Default::default()
        };
        automatic_settings(&current, &mut profile).unwrap();
        let restored: Settings = serde_json::from_str(&profile.data["settings"]).unwrap();
        assert!(!restored.admin_keys && !restored.launch_at_login);
        assert_eq!(restored.size, "58");
        let mut edited = restored;
        edited.theme = "liquid-glass".into();
        profile.data.insert("settings".into(), serde_json::to_string(&edited).unwrap());
        let snapshot = departing(&ps, profile).unwrap();
        let manual: Settings = serde_json::from_str(&snapshot.data["settings"]).unwrap();
        assert!(manual.admin_keys && manual.launch_at_login);
        assert_eq!(manual.theme, "liquid-glass");
    }
}
