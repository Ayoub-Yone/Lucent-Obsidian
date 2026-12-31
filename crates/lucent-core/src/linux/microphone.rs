//! The microphone: its switch, its level and the programs that listen.

use serde::Serialize;

use super::sound::{self, pactl, prop};

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MicState {
    pub available: bool,
    pub name: String,
    pub muted: bool,
    /// Input volume 0..100.
    pub volume: u32,
    /// Peak 0..1 (0 unless an app is capturing).
    pub level: f32,
    /// Apps capturing right now ("Discord", "WindowsSoundRecorder").
    pub in_use: Vec<String>,
}

/// Lucent quits. Nothing is held here: the switch is the sound server's own.
pub fn release_apps() {}

/// The source the user speaks into; None without a microphone.
pub fn default_mic() -> Option<serde_json::Value> {
    let name = sound::info()["default_source_name"].as_str()?.to_string();
    sound::list("sources").into_iter().find(|s| s["name"] == name.as_str() && prop(s, "device.class") != "monitor")
}

fn listening() -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for v in sound::list("source-outputs") {
        let name = prop(&v, "application.name");
        // Meters (Lucent's, the volume applet's) are not listeners.
        if name.is_empty() || name == "Lucent Obsidian" || prop(&v, "media.role") == "Level" || prop(&v, "stream.monitor") == "true" || name.contains("plasmashell") {
            continue;
        }
        if !out.iter().any(|o| o == name) {
            out.push(name.into());
        }
    }
    out
}

/// The peak of the last moment. Only while a program listens already: opening the microphone lights the desktop's
/// « microphone in use » sign.
fn level(device: &str) -> f32 {
    let Ok(mut r) = sound::Recorder::start(Some(device), None, 8000, 30) else { return 0.0 };
    let mut buf = Vec::new();
    let mut peak = 0;
    for _ in 0..3 {
        if r.read(&mut buf, 400).is_none() {
            break;
        }
        peak = peak.max(buf.iter().map(|s| s.unsigned_abs()).max().unwrap_or(0));
    }
    f32::from(peak) / 32768.0
}

pub fn state() -> MicState {
    let in_use = listening();
    let Some(d) = default_mic() else { return MicState { in_use, ..Default::default() } };
    let name = d["name"].as_str().unwrap_or_default();
    let muted = d["mute"].as_bool().unwrap_or(false);
    MicState {
        available: true,
        name: d["description"].as_str().unwrap_or(name).into(),
        muted,
        volume: super::audio::scalar_to_percent(sound::volume_of(&d)),
        level: if muted || in_use.is_empty() { 0.0 } else { level(name) },
        in_use,
    }
}

pub fn set_mute(muted: bool) -> Result<MicState, String> {
    default_mic().ok_or("no microphone found")?;
    pactl(&["set-source-mute", "@DEFAULT_SOURCE@", if muted { "1" } else { "0" }])?;
    Ok(state())
}
