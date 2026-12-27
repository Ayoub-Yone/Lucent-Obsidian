//! « Micro » widget: the default communications microphone, its mute switch, its live level, and
//! which apps are using it right now.
//!
//! * Level: `IAudioMeterInformation` peak, non-zero only while some app is capturing (Lucent opens a capture stream of
//!   its own only for a dictation, `crate::dictation`: it is left out of the apps in use, it is not a call).
//! * In use: the apps with a live capture session (`capturing_apps`), plus the registry Windows' privacy indicator reads,
//!   `HKCU\…\CapabilityAccessManager\ConsentStore\microphone` (packaged apps by family name, desktop apps
//!   under `NonPackaged` with `#` for `\`): an app is capturing while `LastUsedTimeStop` is 0.
//! * Mute: the Windows switch of the default microphones, plus the capture session of every app listening. Some USB
//!   microphones ignore the first (a friend stayed audible on Discord while it showed muted); the second is applied by
//!   Windows' own mixer, whatever the hardware (`live_session_mute`).
//! * Every call initialises COM on its own blocking thread (invariant 5) and holds nothing afterwards.

use parking_lot::Mutex;
use serde::Serialize;
use windows::Win32::Media::Audio::Endpoints::{IAudioEndpointVolume, IAudioMeterInformation};
use windows::Win32::Media::Audio::{DEVICE_STATE_ACTIVE, IMMDevice, IMMDeviceEnumerator, ISimpleAudioVolume, MMDeviceEnumerator, eCapture, eCommunications, eConsole};
use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, RRF_RT_REG_QWORD, RegCloseKey, RegEnumKeyExW, RegGetValueW, RegOpenKeyExW,
};
use windows::core::{GUID, PCWSTR, PWSTR};

use super::{from_wide, wide};

/// Event context so our own mute changes are recognisable in endpoint callbacks.
const LUCENT_MIC_CONTEXT: GUID = GUID::from_u128(0x4c554d41_4241_5200_0000_6d6963726f70);
const CONSENT_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\CapabilityAccessManager\\ConsentStore\\microphone";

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

// ---------------------------------------------------------------------------------------------
// Pure helpers (unit tested)
// ---------------------------------------------------------------------------------------------

/// Readable name for a consent-store key: `C:#Program Files#Discord#Discord.exe` -> "Discord",
/// `Microsoft.WindowsSoundRecorder_8wekyb3d8bbwe` -> "WindowsSoundRecorder".
fn app_label(key: &str, packaged: bool) -> String {
    if packaged {
        let family = key.split('_').next().unwrap_or(key);
        return family.rsplit('.').next().unwrap_or(family).to_string();
    }
    let file = key.rsplit(['#', '\\']).next().unwrap_or(key);
    file.strip_suffix(".exe").or_else(|| file.strip_suffix(".EXE")).unwrap_or(file).to_string()
}

/// Capturing: started at some point and not stopped since.
fn capturing(start: Option<u64>, stop: Option<u64>) -> bool {
    start.is_some_and(|s| s > 0) && stop == Some(0)
}

// ---------------------------------------------------------------------------------------------
// Registry: who is using the microphone
// ---------------------------------------------------------------------------------------------

fn qword(key: HKEY, subkey: &[u16], value: &str) -> Option<u64> {
    let wvalue = wide(value);
    let mut data = 0u64;
    let mut size = 8u32;
    let err = unsafe {
        RegGetValueW(
            key,
            PCWSTR(subkey.as_ptr()),
            PCWSTR(wvalue.as_ptr()),
            RRF_RT_REG_QWORD,
            None,
            Some(&mut data as *mut u64 as *mut core::ffi::c_void),
            Some(&mut size),
        )
    };
    err.is_ok().then_some(data)
}

/// Subkeys of `path` whose app is capturing, as labels.
fn scan(path: &str, packaged: bool, out: &mut Vec<String>) {
    let wpath = wide(path);
    let mut key = HKEY::default();
    if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(wpath.as_ptr()), None, KEY_READ, &mut key) }.is_err() {
        return;
    }
    let mut index = 0u32;
    loop {
        let mut name = [0u16; 512];
        let mut len = name.len() as u32;
        if unsafe { RegEnumKeyExW(key, index, Some(PWSTR(name.as_mut_ptr())), &mut len, None, None, None, None) }.is_err() {
            break;
        }
        index += 1;
        let sub = &name[..=len as usize]; // NUL-terminated for PCWSTR
        let label = from_wide(&name[..len as usize]);
        if packaged && label == "NonPackaged" {
            continue;
        }
        if capturing(qword(key, sub, "LastUsedTimeStart"), qword(key, sub, "LastUsedTimeStop")) && (if packaged { package_running(&label, &super::tray_icons::processes()) } else { running(&label) }) {
            let app = app_label(&label, packaged);
            if !app.is_empty() && !out.contains(&app) {
                out.push(app);
            }
        }
    }
    unsafe {
        let _ = RegCloseKey(key);
    }
}

/// A desktop app's entry (`C:#…#Discord.exe`) counts only while that exe runs: Windows leaves `LastUsedTimeStop` at 0
/// when an app dies mid-capture, and an updated app's old folder (Discord's `app-1.0.9238`) kept it « in use » for months.
fn running(label: &str) -> bool {
    let path = label.replace('#', "\\").to_ascii_lowercase();
    if !std::path::Path::new(&path).exists() {
        return false;
    }
    let name = path.rsplit('\\').next().unwrap_or(&path).to_string();
    super::tray_icons::processes().iter().any(|(_, p)| *p == path || *p == name)
}

/// The same for a packaged app (`Microsoft.WindowsSoundRecorder_8wekyb3d8bbwe`): one of its programs runs, in
/// the folder `<name>_<version>_<arch>_<resource>_<publisher>` or, for Windows' own, `<name>_<publisher>`.
fn package_running(family: &str, processes: &[(u32, String)]) -> bool {
    let family = family.to_ascii_lowercase();
    let Some((name, publisher)) = family.rsplit_once('_') else { return false };
    let is_folder = |dir: &str| dir.strip_prefix(name).and_then(|rest| rest.strip_suffix(publisher)).is_some_and(|mid| mid.starts_with('_') && mid.ends_with('_'));
    processes.iter().any(|(_, path)| path.to_ascii_lowercase().split('\\').any(is_folder))
}

/// Apps with a live capture session on any microphone (the sessions Windows' volume mixer lists), by exe name.
fn capturing_apps(sessions: &[Session]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for s in sessions.iter().filter(|s| s.active) {
        let app = std::path::Path::new(&s.exe).file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if !app.is_empty() && !out.contains(&app) {
            out.push(app);
        }
    }
    out
}

/// Live capture sessions first; the registry adds exclusive-mode captures where Windows still writes it (Windows 11 build
/// 26300 stopped updating it in October 2026).
fn apps_in_use(sessions: &[Session]) -> Vec<String> {
    let mut out = capturing_apps(sessions);
    scan(CONSENT_KEY, true, &mut out);
    scan(&format!("{CONSENT_KEY}\\NonPackaged"), false, &mut out);
    let me = std::env::current_exe().ok().and_then(|p| Some(p.file_stem()?.to_string_lossy().into_owned())).unwrap_or_default();
    out.retain(|app| !app.eq_ignore_ascii_case(&me));
    out
}

// ---------------------------------------------------------------------------------------------
// WASAPI: default capture device
// ---------------------------------------------------------------------------------------------

fn enumerator() -> Option<IMMDeviceEnumerator> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()
    }
}

pub(crate) fn default_mic() -> Option<IMMDevice> {
    unsafe { enumerator()?.GetDefaultAudioEndpoint(eCapture, eCommunications).ok() }
}

/// What Lucent muted, so that it can be given back.
#[derive(Default)]
struct Held {
    /// Muted from Lucent, and whether the Windows switch reported it.
    on: Option<bool>,
    /// Apps whose capture session was muted: Windows remembers it per app, even after the call ended.
    apps: Vec<String>,
}
static HELD: Mutex<Held> = Mutex::new(Held { on: None, apps: Vec::new() });

/// A recorder on another input than the default microphone (a capture card) is not the user's voice.
fn is_recorder(exe: &str) -> bool {
    let exe = exe.to_ascii_lowercase();
    ["obs64.exe", "obs32.exe", "streamlabs obs.exe", "streamlabs desktop.exe"].iter().any(|r| exe.ends_with(r))
}

/// An app's capture session on any microphone.
struct Session {
    exe: String,
    /// Listening now.
    active: bool,
    muted: bool,
    /// The user's voice (see `is_recorder`): what the mute switch acts on.
    voice: bool,
    switch: ISimpleAudioVolume,
}

fn app_sessions() -> Vec<Session> {
    let mut out = Vec::new();
    let Some(enumerator) = enumerator() else { return out };
    unsafe {
        let id = |d: &IMMDevice| d.GetId().ok().map(|p| {
            let s = p.to_string().unwrap_or_default();
            CoTaskMemFree(Some(p.0 as *const _));
            s
        });
        let main = enumerator.GetDefaultAudioEndpoint(eCapture, eCommunications).ok().and_then(|d| id(&d));
        let Ok(devices) = enumerator.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE) else { return out };
        for i in 0..devices.GetCount().unwrap_or(0) {
            let Ok(device) = devices.Item(i) else { continue };
            let is_main = main.is_some() && id(&device) == main;
            for (s, volume) in super::audio::device_sessions(&device).unwrap_or_default() {
                if !s.is_system && !s.expired && !s.exe.is_empty() {
                    let voice = is_main || !is_recorder(&s.exe);
                    out.push(Session { exe: s.exe, active: s.active, muted: s.muted, voice, switch: volume });
                }
            }
        }
    }
    out
}

fn mute_session(volume: &ISimpleAudioVolume, muted: bool) {
    let _ = unsafe { volume.SetMute(muted, &LUCENT_MIC_CONTEXT) };
}

/// Keeps the apps in step with the switch, and says whether the user is muted. `endpoint` = the Windows switch.
fn sync_apps(held: &mut Held, endpoint: bool, sessions: &[Session]) -> bool {
    // Unmuted from Windows or the microphone's own button: the apps are given back too.
    if held.on == Some(true) && !endpoint {
        held.on = None;
    }
    let voices = || sessions.iter().filter(|s| s.voice);
    if held.on.is_some() {
        for s in voices().filter(|s| s.active && !s.muted) {
            mute_session(&s.switch, true);
            if !held.apps.contains(&s.exe) {
                held.apps.push(s.exe.clone());
            }
        }
        return true;
    }
    let mut freed = Vec::new();
    for s in voices().filter(|s| s.muted && held.apps.contains(&s.exe)) {
        mute_session(&s.switch, false);
        freed.push(&s.exe);
    }
    held.apps.retain(|a| !freed.contains(&a));
    // Muted by a Lucent that crashed: shown as muted, so a click gives the voice back.
    endpoint || all_silent(voices().filter(|s| s.active && !freed.contains(&&s.exe)).map(|s| s.muted))
}

/// Someone listens, and nobody hears.
fn all_silent(mut muted: impl Iterator<Item = bool>) -> bool {
    muted.next().is_some_and(|first| first && muted.all(|m| m))
}

/// Lucent quits: the apps get the microphone back (the Windows switch stays as it is).
pub fn release_apps() {
    let mut held = HELD.lock();
    held.on = None;
    if !held.apps.is_empty() {
        sync_apps(&mut held, false, &app_sessions());
    }
}

fn read(device: &IMMDevice, held: &mut Held) -> MicState {
    unsafe {
        let endpoint: Option<IAudioEndpointVolume> = device.Activate(CLSCTX_ALL, None).ok();
        let meter: Option<IAudioMeterInformation> = device.Activate(CLSCTX_ALL, None).ok();
        let switch = endpoint.as_ref().and_then(|e| e.GetMute().ok()).is_some_and(|m| m.as_bool());
        // Listed once for both answers: it is most of what a check costs.
        let sessions = app_sessions();
        MicState {
            available: true,
            name: super::audio::device_name(device),
            muted: sync_apps(held, switch, &sessions),
            volume: endpoint.as_ref().and_then(|e| e.GetMasterVolumeLevelScalar().ok()).map_or(0, |v| (v.clamp(0.0, 1.0) * 100.0).round() as u32),
            level: meter.and_then(|m| m.GetPeakValue().ok()).unwrap_or(0.0).clamp(0.0, 1.0),
            in_use: apps_in_use(&sessions),
        }
    }
}

/// Polled by the widget while the dock is visible.
pub fn state() -> MicState {
    match default_mic() {
        Some(device) => read(&device, &mut HELD.lock()),
        None => MicState { in_use: apps_in_use(&app_sessions()), ..Default::default() },
    }
}

pub fn set_mute(muted: bool) -> Result<MicState, String> {
    let device = default_mic().ok_or("no microphone found")?;
    let mut held = HELD.lock();
    let switch = unsafe {
        // Apps set on « Default » may follow Windows' other default microphone.
        if let Some(other) = enumerator().and_then(|e| e.GetDefaultAudioEndpoint(eCapture, eConsole).ok()) {
            if let Ok(e) = other.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None) {
                let _ = e.SetMute(muted, &LUCENT_MIC_CONTEXT);
            }
        }
        let endpoint: IAudioEndpointVolume = device.Activate(CLSCTX_ALL, None).map_err(|e| e.to_string())?;
        // A microphone without a switch of its own: the apps are still muted below.
        let _ = endpoint.SetMute(muted, &LUCENT_MIC_CONTEXT);
        endpoint.GetMute().is_ok_and(|m| m.as_bool())
    };
    held.on = muted.then_some(switch);
    if !muted {
        // Whoever muted them (a Lucent that crashed): the user asked to be heard.
        for s in app_sessions().iter().filter(|s| s.voice && s.muted) {
            mute_session(&s.switch, false);
        }
    }
    Ok(read(&device, &mut held))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_from_consent_keys() {
        assert_eq!(app_label("C:#Program Files#Discord#Discord.exe", false), "Discord");
        assert_eq!(app_label("C:#Users#me#AppData#Local#Zoom#bin#Zoom.EXE", false), "Zoom");
        assert_eq!(app_label("Microsoft.WindowsSoundRecorder_8wekyb3d8bbwe", true), "WindowsSoundRecorder");
        assert_eq!(app_label("MSTeams_8wekyb3d8bbwe", true), "MSTeams");
    }

    #[test]
    fn muted_only_when_nobody_hears() {
        assert!(!all_silent([].into_iter()) && !all_silent([true, false].into_iter()) && !all_silent([false, true].into_iter()));
        assert!(all_silent([true, true].into_iter()));
        assert!(is_recorder("C:\\Program Files\\obs-studio\\bin\\64bit\\OBS64.exe") && !is_recorder("C:\\x\\Discord.exe"));
    }

    #[test]
    fn capturing_only_while_not_stopped() {
        assert!(capturing(Some(133_000_000_000_000_000), Some(0)));
        assert!(!capturing(Some(133_000_000_000_000_000), Some(133_000_000_100_000_000)));
        assert!(!capturing(None, Some(0)));
        assert!(!capturing(Some(0), Some(0)));
    }

    #[test]
    fn a_closed_store_app_no_longer_uses_the_microphone() {
        let run = |paths: &[&str]| paths.iter().map(|p| (1, p.to_string())).collect::<Vec<_>>();
        let family = "MSTeams_8wekyb3d8bbwe";
        assert!(package_running(family, &run(&[r"c:\program files\windowsapps\msteams_26300.1_x64__8wekyb3d8bbwe\ms-teams.exe"])));
        assert!(package_running("Microsoft.Windows.Search_cw5n1h2txyewy", &run(&[r"C:\Windows\SystemApps\Microsoft.Windows.Search_cw5n1h2txyewy\SearchApp.exe"])));
        assert!(!package_running(family, &run(&[r"c:\windows\explorer.exe", "ms-teams.exe"])));
        assert!(!package_running(family, &run(&[r"c:\program files\windowsapps\msteamsaddin_1.0_x64__8wekyb3d8bbwe\a.exe"])), "another package of the same publisher");
        assert!(!package_running(family, &[]));
    }

    #[test]
    #[ignore]
    fn live_capture_sessions() {
        println!("sessions: {:?}", capturing_apps(&app_sessions()));
        println!("with the registry: {:?}", apps_in_use(&app_sessions()));
    }

    /// What one check costs, part by part (read-only): `cargo test --release -p lucent-core cost_of_a_check -- --ignored --nocapture`.
    #[test]
    #[ignore = "timing"]
    fn cost_of_a_check() {
        let time = |name: &str, f: &dyn Fn()| {
            let at = std::time::Instant::now();
            (0..50).for_each(|_| f());
            println!("{name:28} {:.2} ms", at.elapsed().as_secs_f64() * 1e3 / 50.0);
        };
        time("whole check", &|| drop(state()));
        time("default microphone", &|| drop(default_mic()));
        time("capture sessions", &|| drop(app_sessions()));
        time("registry", &|| drop(apps_in_use(&[])));
    }

    /// Does muting an app's capture session silence what that app reads? On this process's own session only (levels, no
    /// sound kept): `cargo test --lib live_session_mute -- --ignored --nocapture`.
    #[test]
    #[ignore = "opens the microphone"]
    fn live_session_mute() {
        use windows::Win32::Media::Audio::{AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, IAudioCaptureClient, IAudioClient, ISimpleAudioVolume};
        let device = default_mic().expect("a microphone");
        unsafe {
            let client: IAudioClient = device.Activate(CLSCTX_ALL, None).unwrap();
            let format = client.GetMixFormat().unwrap();
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, 0, 10_000_000, 0, format, None).unwrap();
            let capture: IAudioCaptureClient = client.GetService().unwrap();
            let volume: ISimpleAudioVolume = client.GetService().unwrap();
            let bytes = (*format).nBlockAlign as usize;
            client.Start().unwrap();
            let sample = |label: &str| {
                let (mut heard, mut total) = (0usize, 0usize);
                for _ in 0..50 {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                    while capture.GetNextPacketSize().unwrap_or(0) > 0 {
                        let (mut data, mut frames, mut flags) = (std::ptr::null_mut(), 0u32, 0u32);
                        capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None).unwrap();
                        let n = frames as usize * bytes;
                        total += n;
                        if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 == 0 {
                            heard += std::slice::from_raw_parts(data, n).iter().filter(|b| **b != 0).count();
                        }
                        capture.ReleaseBuffer(frames).unwrap();
                    }
                }
                println!("{label}: {heard} non-zero bytes of {total}");
                heard
            };
            sample("warm-up");
            let open = sample("open");
            volume.SetMute(true, std::ptr::null()).unwrap();
            sample("settling");
            let muted = sample("session muted");
            volume.SetMute(false, std::ptr::null()).unwrap();
            sample("settling");
            sample("open again");
            let _ = client.Stop();
            println!("silenced: {}", open > 0 && muted == 0);
        }
    }

    #[test]
    fn a_deleted_or_closed_app_is_not_listening() {
        assert!(!running("C:#Users#me#AppData#Local#Discord#app-0.0.1#Discord.exe"));
        // The test runner itself is a running exe.
        let me = std::env::current_exe().unwrap().to_string_lossy().replace('\\', "#");
        assert!(running(&me));
    }
}
