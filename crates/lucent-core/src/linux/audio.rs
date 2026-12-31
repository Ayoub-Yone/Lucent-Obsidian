//! Sound output: the volume, the devices and each program's own volume, through PulseAudio (PipeWire).

use std::sync::OnceLock;
use std::time::Duration;

use parking_lot::Mutex;
use serde::Serialize;
use serde_json::Value;

use super::sound::{self, pactl, prop};
use crate::events::Sink;

/// One output or input device.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioDevice {
    pub id: String,
    pub name: String,
    pub is_default: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AudioState {
    pub available: bool,
    /// Master volume, 0–100 (what the Windows flyout shows).
    pub volume: u32,
    pub muted: bool,
    pub device_id: String,
    pub device_name: String,
    pub devices: Vec<AudioDevice>,
    /// Active microphones, Windows' default one flagged (`set_default_device` switches it too).
    pub inputs: Vec<AudioDevice>,
}

impl AudioState {
    const fn unavailable() -> Self {
        AudioState { available: false, volume: 0, muted: false, device_id: String::new(), device_name: String::new(), devices: Vec::new(), inputs: Vec::new() }
    }
}

/// One app in the per-app mixer (sessions across active render devices).
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AppAudio {
    /// Representative process id (commands address the whole group through it).
    pub pid: u32,
    /// None when routing is unsupported, empty for the system default.
    pub output: Option<String>,
    pub pids: Vec<u32>,
    pub exe: String,
    /// Product name; empty for the system-sounds session (the UI labels it « Sons système »).
    pub name: String,
    pub icon_key: String,
    pub is_system: bool,
    /// Some session of the app is currently playing.
    pub active: bool,
    pub volume: u32,
    pub muted: bool,
}

/// One WASAPI session as read from the device.
#[derive(Debug, Clone, PartialEq)]
pub struct RawSession {
    pub pid: u32,
    pub exe: String,
    pub is_system: bool,
    pub active: bool,
    pub expired: bool,
    pub volume: f32,
    pub muted: bool,
}

fn group_key(r: &RawSession) -> String {
    if r.is_system {
        "::system".into()
    } else if r.exe.is_empty() {
        format!("::pid:{}", r.pid)
    } else {
        r.exe.to_ascii_lowercase()
    }
}

/// Group sessions by executable (expired ones dropped). Order: system sounds first, then playing
/// apps, then the rest by name. `name_of` resolves product names (version info in production).
pub fn group_sessions(raw: &[RawSession], name_of: impl Fn(&str) -> String) -> Vec<AppAudio> {
    let mut groups: Vec<(String, AppAudio)> = Vec::new();
    for r in raw.iter().filter(|r| !r.expired) {
        let key = group_key(r);
        if let Some((_, g)) = groups.iter_mut().find(|(k, _)| *k == key) {
            if !g.pids.contains(&r.pid) {
                g.pids.push(r.pid);
            }
            g.active |= r.active;
            // The group is muted only when every session is; its level is the loudest session's.
            g.muted &= r.muted;
            g.volume = g.volume.max(scalar_to_percent(r.volume));
            continue;
        }
        let name = if r.is_system { String::new() } else if r.exe.is_empty() { format!("PID {}", r.pid) } else { name_of(&r.exe) };
        groups.push((
            key,
            AppAudio {
                pid: r.pid,
                output: None,
                pids: vec![r.pid],
                exe: r.exe.clone(),
                name,
                icon_key: r.exe.clone(),
                is_system: r.is_system,
                active: r.active,
                volume: scalar_to_percent(r.volume),
                muted: r.muted,
            },
        ));
    }
    let mut out: Vec<AppAudio> = groups.into_iter().map(|(_, g)| g).collect();
    out.sort_by(|a, b| {
        b.is_system.cmp(&a.is_system).then(b.active.cmp(&a.active)).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    out
}

/// `scalar` (0.0–1.0) -> percentage as Windows rounds it.
pub fn scalar_to_percent(scalar: f32) -> u32 {
    (scalar.clamp(0.0, 1.0) * 100.0).round() as u32
}

/// Relative step (mouse wheel), clamped to 0–100.
pub fn stepped(current: u32, delta: i32) -> u32 {
    (current as i64 + delta as i64).clamp(0, 100) as u32
}

static LATEST: Mutex<Option<AudioState>> = Mutex::new(None);
static APP: OnceLock<Sink> = OnceLock::new();

pub fn latest() -> AudioState {
    LATEST.lock().clone().unwrap_or(AudioState::unavailable())
}

fn devices(kind: &str, default: &str) -> Vec<AudioDevice> {
    sound::list(kind)
        .iter()
        // The « monitor » of an output is not a microphone.
        .filter(|d| prop(d, "device.class") != "monitor")
        .map(|d| {
            let id = d["name"].as_str().unwrap_or_default().to_string();
            AudioDevice { name: d["description"].as_str().unwrap_or(&id).to_string(), is_default: id == default, id }
        })
        .collect()
}

fn read() -> AudioState {
    let info = sound::info();
    let (sink, source) = (info["default_sink_name"].as_str().unwrap_or_default(), info["default_source_name"].as_str().unwrap_or_default());
    let sinks = sound::list("sinks");
    let Some(now) = sinks.iter().find(|s| s["name"] == sink) else { return AudioState { inputs: devices("sources", source), ..AudioState::unavailable() } };
    AudioState {
        available: true,
        volume: scalar_to_percent(sound::volume_of(now)),
        muted: now["mute"].as_bool().unwrap_or(false),
        device_id: sink.into(),
        device_name: now["description"].as_str().unwrap_or(sink).into(),
        devices: devices("sinks", sink),
        inputs: devices("sources", source),
    }
}

fn publish() -> AudioState {
    let state = read();
    let changed = LATEST.lock().replace(state.clone()).as_ref() != Some(&state);
    if let Some(app) = APP.get().filter(|_| changed) {
        app.emit("audio:state", serde_json::to_value(&state).unwrap_or_default());
    }
    state
}

pub fn set_volume(volume: u32) -> Result<AudioState, String> {
    pactl(&["set-sink-volume", "@DEFAULT_SINK@", &format!("{}%", volume.min(100))])?;
    if volume > 0 {
        let _ = pactl(&["set-sink-mute", "@DEFAULT_SINK@", "0"]);
    }
    Ok(publish())
}

pub fn step(delta: i32) -> Result<AudioState, String> {
    set_volume(stepped(read().volume, delta))
}

pub fn set_mute(muted: Option<bool>) -> Result<AudioState, String> {
    pactl(&["set-sink-mute", "@DEFAULT_SINK@", muted.map_or("toggle", |m| if m { "1" } else { "0" })])?;
    Ok(publish())
}

/// An output, or a microphone.
pub fn set_default_device(id: String) -> Result<AudioState, String> {
    let input = sound::list("sources").iter().any(|s| s["name"] == id.as_str());
    pactl(&[if input { "set-default-source" } else { "set-default-sink" }, &id])?;
    Ok(publish())
}

// Programs.

/// The process a stream belongs to (0: the system's own sounds). A sandboxed program tells its number in its sandbox.
fn pid(v: &Value) -> u32 {
    ["pipewire.sec.pid", "application.process.id"].iter().find_map(|k| prop(v, k).parse().ok()).unwrap_or(0)
}

pub(super) fn streams() -> Vec<(u64, u32, String, Value)> {
    sound::list("sink-inputs")
        .into_iter()
        .filter(|v| prop(v, "application.name") != "Lucent Obsidian")
        .filter_map(|v| {
            let p = pid(&v);
            let exe = super::proc::exe(p).filter(|e| !e.contains("/bwrap")).or_else(|| Some(prop(&v, "application.process.binary").to_string()).filter(|b| !b.is_empty())).unwrap_or_else(|| prop(&v, "application.name").to_string());
            Some((v["index"].as_u64()?, p, exe, v))
        })
        .collect()
}

pub fn sessions() -> Result<Vec<AppAudio>, String> {
    let all = streams();
    let raw: Vec<RawSession> = all
        .iter()
        .map(|(_, pid, exe, v)| RawSession { pid: *pid, exe: exe.clone(), is_system: *pid == 0, active: !v["corked"].as_bool().unwrap_or(false), expired: false, volume: sound::volume_of(v), muted: v["mute"].as_bool().unwrap_or(false) })
        .collect();
    let mut out = group_sessions(&raw, super::apps_enum::friendly_name);
    let sinks = sound::list("sinks");
    let default = sound::info()["default_sink_name"].as_str().unwrap_or_default().to_string();
    for a in &mut out {
        // The picture of its menu entry, not of its program file.
        if let Some(e) = super::desktop::of_window("", Some(&a.exe)) {
            (a.name, a.icon_key) = (e.name, e.path);
        }
        a.output = all.iter().find(|s| s.1 == a.pid).and_then(|s| sinks.iter().find(|k| k["index"] == s.3["sink"])).and_then(|k| k["name"].as_str()).filter(|n| *n != default).map(String::from);
    }
    Ok(out)
}

/// Every stream of the program `pid` belongs to.
fn each(pid: u32, f: impl Fn(&str) -> Result<(), String>) -> Result<Vec<AppAudio>, String> {
    let all = streams();
    let exe = all.iter().find(|s| s.1 == pid).map(|s| s.2.clone()).ok_or("this app plays nothing any more")?;
    for s in all.iter().filter(|s| s.2 == exe) {
        f(&s.0.to_string())?;
    }
    sessions()
}

pub fn set_app_volume(pid: u32, volume: u32) -> Result<Vec<AppAudio>, String> {
    each(pid, |i| pactl(&["set-sink-input-volume", i, &format!("{}%", volume.min(100))]))
}

pub fn set_app_mute(pid: u32, muted: bool) -> Result<Vec<AppAudio>, String> {
    each(pid, |i| pactl(&["set-sink-input-mute", i, if muted { "1" } else { "0" }]))
}

/// The output a program plays on; empty = the default one.
pub fn set_app_output(pid: u32, id: String) -> Result<Vec<AppAudio>, String> {
    let to = if id.is_empty() { "@DEFAULT_SINK@".to_string() } else { id };
    each(pid, |i| pactl(&["move-sink-input", i, &to]))
}

/// Follows the volume and the devices. Safe to call once.
pub fn start(sink: Sink) {
    if APP.set(sink).is_err() {
        return;
    }
    let _ = std::thread::Builder::new().name("lucent-audio".into()).spawn(|| {
        use std::io::BufRead;
        use std::process::{Command, Stdio};
        loop {
            publish();
            let Ok(mut c) = Command::new("pactl").arg("subscribe").env("LC_ALL", "C").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn() else { return };
            let _ = super::guardian::die_with_us(c.id());
            for l in std::io::BufReader::new(c.stdout.take().expect("piped")).lines().map_while(Result::ok) {
                if ["sink #", "source #", "server", "card"].iter().any(|k| l.contains(k)) {
                    publish();
                }
            }
            let _ = c.wait();
            // The sound server restarted.
            std::thread::sleep(Duration::from_secs(2));
        }
    });
}
