//! Advanced theme customization: built-in presets plus `%APPDATA%\lucent-obsidian\theme.json` hot-reload overrides.
//!
//! Every optical parameter loaded from disk is finite-checked and strictly clamped so an out-of-range JSON edit
//! can never break a WGSL shader or turn the dock completely invisible.

use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0};
use windows::Win32::Storage::FileSystem::{
    FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE, FindCloseChangeNotification,
    FindFirstChangeNotificationW, FindNextChangeNotification,
};
use windows::Win32::System::Threading::{INFINITE, WaitForSingleObject};
use windows::core::PCWSTR;

use super::db::data_dir;
use crate::win32::{exit_log, wide};

/// Supported built-in Liquid Glass customization preset IDs.
pub const PRESET_IDS: [&str; 4] = ["obsidian-default", "frosted-light", "crystal-clear", "midnight"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemePreset {
    ObsidianDefault,
    FrostedLight,
    CrystalClear,
    Midnight,
}

impl ThemePreset {
    /// Parses a preset string identifier, defaulting unknown strings to `ObsidianDefault`.
    pub fn from_id(id: &str) -> Self {
        match id.trim().to_ascii_lowercase().as_str() {
            "frosted-light" => Self::FrostedLight,
            "crystal-clear" => Self::CrystalClear,
            "midnight" => Self::Midnight,
            _ => Self::ObsidianDefault,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::ObsidianDefault => "obsidian-default",
            Self::FrostedLight => "frosted-light",
            Self::CrystalClear => "crystal-clear",
            Self::Midnight => "midnight",
        }
    }
}

/// Optional JSON override structure loaded from `%APPDATA%\lucent-obsidian\theme.json`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ThemeOverride {
    pub preset: Option<String>,
    pub blur_intensity: Option<f32>,
    pub glass_opacity: Option<f32>,
    pub tint_rgb: Option<[f32; 3]>,
    pub tint_alpha: Option<f32>,
    pub rim_brightness: Option<f32>,
    pub rim_width: Option<f32>,
    pub corner_radius: Option<f32>,
    pub spacing_scale: Option<f32>,
}

/// Sanitized optical and geometry parameters ready for `lucent-render` and dock layout.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResolvedTheme {
    pub preset: ThemePreset,
    pub blur_intensity: f32,
    pub glass_opacity: f32,
    pub tint_rgb: Option<[f32; 3]>,
    pub tint_alpha: Option<f32>,
    pub rim_brightness: f32,
    pub rim_width: f32,
    pub corner_radius: Option<f32>,
    pub spacing_scale: f32,
}

fn clamp_f(v: f32, lo: f32, hi: f32, fallback: f32) -> f32 {
    if v.is_finite() { v.clamp(lo, hi) } else { fallback }
}

fn clamp_rgb(rgb: [f32; 3]) -> [f32; 3] {
    // Support both normalized `0.0..=1.0` channels and standard `0..=255` byte-scaled triplets.
    let byte_scaled = rgb.iter().any(|c| c.is_finite() && *c > 1.0);
    rgb.map(|c| {
        if !c.is_finite() {
            return 0.0;
        }
        let n = if byte_scaled { c / 255.0 } else { c };
        n.clamp(0.0, 1.0)
    })
}

/// Returns baseline optical tuning for each built-in preset before `theme.json` field overrides.
pub fn preset_resolved(preset: ThemePreset) -> ResolvedTheme {
    match preset {
        ThemePreset::ObsidianDefault => ResolvedTheme {
            preset,
            blur_intensity: 1.0,
            glass_opacity: 1.0,
            tint_rgb: None,
            tint_alpha: None,
            rim_brightness: 1.0,
            rim_width: 1.0,
            corner_radius: None,
            spacing_scale: 1.0,
        },
        ThemePreset::FrostedLight => ResolvedTheme {
            preset,
            blur_intensity: 1.45,
            glass_opacity: 0.88,
            tint_rgb: Some([0.92, 0.94, 0.98]),
            tint_alpha: Some(0.24),
            rim_brightness: 1.25,
            rim_width: 1.3,
            corner_radius: Some(22.0),
            spacing_scale: 1.0,
        },
        ThemePreset::CrystalClear => ResolvedTheme {
            preset,
            blur_intensity: 0.45,
            glass_opacity: 0.72,
            tint_rgb: Some([0.85, 0.93, 1.0]),
            tint_alpha: Some(0.06),
            rim_brightness: 1.65,
            rim_width: 1.5,
            corner_radius: Some(24.0),
            spacing_scale: 1.05,
        },
        ThemePreset::Midnight => ResolvedTheme {
            preset,
            blur_intensity: 1.30,
            glass_opacity: 0.95,
            tint_rgb: Some([0.04, 0.06, 0.12]),
            tint_alpha: Some(0.46),
            rim_brightness: 0.85,
            rim_width: 1.0,
            corner_radius: Some(20.0),
            spacing_scale: 1.0,
        },
    }
}

impl ThemeOverride {
    /// Resolves `preset_id` plus any explicit JSON overrides, clamping every value to safe shader limits.
    pub fn resolve(&self, settings_preset: &str) -> ResolvedTheme {
        let preset_name = self.preset.as_deref().filter(|s| !s.trim().is_empty()).unwrap_or(settings_preset);
        let preset = ThemePreset::from_id(preset_name);
        let mut r = preset_resolved(preset);

        if let Some(v) = self.blur_intensity {
            r.blur_intensity = clamp_f(v, 0.0, 2.0, r.blur_intensity);
        }
        if let Some(v) = self.glass_opacity {
            r.glass_opacity = clamp_f(v, 0.15, 1.0, r.glass_opacity);
        }
        if let Some(rgb) = self.tint_rgb {
            r.tint_rgb = Some(clamp_rgb(rgb));
        }
        if let Some(v) = self.tint_alpha {
            r.tint_alpha = Some(clamp_f(v, 0.0, 0.85, 0.15));
        }
        if let Some(v) = self.rim_brightness {
            r.rim_brightness = clamp_f(v, 0.0, 2.5, r.rim_brightness);
        }
        if let Some(v) = self.rim_width {
            r.rim_width = clamp_f(v, 0.5, 4.0, r.rim_width);
        }
        if let Some(v) = self.corner_radius {
            r.corner_radius = Some(clamp_f(v, 0.0, 36.0, 22.0));
        }
        if let Some(v) = self.spacing_scale {
            r.spacing_scale = clamp_f(v, 0.5, 2.0, r.spacing_scale);
        }
        r
    }
}

/// Returns `%APPDATA%\lucent-obsidian\theme.json`.
pub fn theme_file_path() -> PathBuf {
    data_dir().join("theme.json")
}

/// Loads `theme.json` from `path`, returning `Default` when missing or invalid JSON.
pub fn load_from_path(path: &Path) -> ThemeOverride {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return ThemeOverride::default();
    };
    match serde_json::from_str::<ThemeOverride>(&raw) {
        Ok(ov) => ov,
        Err(err) => {
            exit_log(&format!("lucent-obsidian: ignoring invalid theme.json ({err})"));
            ThemeOverride::default()
        }
    }
}

/// Convenience loader reading `%APPDATA%\lucent-obsidian\theme.json`.
pub fn load_override() -> ThemeOverride {
    load_from_path(&theme_file_path())
}

/// Creates a documented starter `theme.json` at `path` when the user asks to customize it and none exists yet.
pub fn write_template_if_missing(path: &Path, preset_id: &str) -> Result<(), String> {
    if path.exists() {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let template = ThemeOverride {
        preset: Some(ThemePreset::from_id(preset_id).id().to_string()),
        blur_intensity: Some(1.0),
        glass_opacity: Some(1.0),
        tint_rgb: None,
        tint_alpha: None,
        rim_brightness: Some(1.0),
        rim_width: Some(1.0),
        corner_radius: None,
        spacing_scale: Some(1.0),
    };
    let json = serde_json::to_string_pretty(&template).map_err(|e| e.to_string())?;
    std::fs::write(path, json).map_err(|e| e.to_string())
}

/// Watches `%APPDATA%\lucent-obsidian` via Win32 `FindFirstChangeNotificationW` for live `theme.json` edits.
pub fn watch_theme_file(on_change: impl Fn() + Send + 'static) {
    let dir = data_dir();
    let _ = std::fs::create_dir_all(&dir);
    let spawned = std::thread::Builder::new().name("lucent-theme-watch".into()).spawn(move || {
        struct NotifyGuard(HANDLE);
        impl Drop for NotifyGuard {
            fn drop(&mut self) {
                unsafe {
                    let _ = FindCloseChangeNotification(self.0);
                }
            }
        }
        let wdir = wide(&dir.to_string_lossy());
        let flags = FILE_NOTIFY_CHANGE_LAST_WRITE | FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_SIZE;
        let Ok(handle) = (unsafe { FindFirstChangeNotificationW(PCWSTR(wdir.as_ptr()), false, flags) }) else {
            exit_log("lucent-obsidian: theme.json file watcher unavailable");
            return;
        };
        if handle == INVALID_HANDLE_VALUE || handle == HANDLE(std::ptr::null_mut::<c_void>()) {
            return;
        }
        let _guard = NotifyGuard(handle);
        let mut last_fire = Instant::now() - Duration::from_secs(1);
        loop {
            let wait = unsafe { WaitForSingleObject(handle, INFINITE) };
            if wait != WAIT_OBJECT_0 {
                break;
            }
            // Coalesce rapid two-step writes from editors (truncate + write) into one reload signal.
            std::thread::sleep(Duration::from_millis(120));
            if last_fire.elapsed() >= Duration::from_millis(120) {
                last_fire = Instant::now();
                on_change();
            }
            if unsafe { FindNextChangeNotification(handle) }.is_err() {
                break;
            }
        }
    });
    if let Err(err) = spawned {
        exit_log(&format!("lucent-obsidian: could not start theme.json watcher: {err}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_and_clamping_keep_shader_values_safe() {
        for id in PRESET_IDS {
            assert_eq!(ThemePreset::from_id(id).id(), id);
        }
        let extreme = ThemeOverride {
            preset: Some("crystal-clear".into()),
            blur_intensity: Some(999.0),
            glass_opacity: Some(-10.0),
            tint_rgb: Some([300.0, -5.0, 128.0]),
            tint_alpha: Some(4.0),
            rim_brightness: Some(f32::NAN),
            rim_width: Some(0.01),
            corner_radius: Some(500.0),
            spacing_scale: Some(0.05),
        };
        let r = extreme.resolve("obsidian-default");
        assert_eq!(r.preset, ThemePreset::CrystalClear);
        assert_eq!(r.blur_intensity, 2.0);
        assert_eq!(r.glass_opacity, 0.15, "opacity must never drop below visibility floor");
        assert_eq!(r.tint_rgb.unwrap()[0], 1.0);
        assert_eq!(r.tint_rgb.unwrap()[1], 0.0);
        assert!((r.tint_rgb.unwrap()[2] - 128.0 / 255.0).abs() < 1e-4);
        assert_eq!(r.tint_alpha, Some(0.85));
        assert_eq!(r.rim_brightness, preset_resolved(ThemePreset::CrystalClear).rim_brightness);
        assert_eq!(r.rim_width, 0.5);
        assert_eq!(r.corner_radius, Some(36.0));
        assert_eq!(r.spacing_scale, 0.5);
    }

    #[test]
    fn template_round_trips_from_disk() {
        let root = std::env::temp_dir().join(format!("lucent-theme-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let file = root.join("theme.json");
        write_template_if_missing(&file, "midnight").unwrap();
        let loaded = load_from_path(&file);
        assert_eq!(loaded.preset.as_deref(), Some("midnight"));
        assert_eq!(loaded.resolve("obsidian-default").preset, ThemePreset::Midnight);
        let _ = std::fs::remove_dir_all(&root);
    }
}
