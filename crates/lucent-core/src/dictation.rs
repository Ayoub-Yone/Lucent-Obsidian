//! Dictation: a shortcut records the microphone, a speech server turns it into text, and the text goes to the clipboard
//! and into the app in front. Off by default.
//!
//! * The server is one with OpenAI's `POST /v1/audio/transcriptions`: Ollama or a Whisper server on this PC, or an
//!   online API the user typed in. Nothing is downloaded and no address is contacted but that one.
//! * The sound stays in memory (never a file) and the microphone is open only while `dictation` says `recording`.
//! * One thread per dictation; `press` starts it, a second press stops it, Escape (taken only while it records) cancels.

use std::net::IpAddr;
use std::sync::atomic::{AtomicU8, AtomicU32, Ordering::SeqCst};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use windows::Win32::Foundation::HWND;
#[cfg(windows)]
use windows::Win32::Media::Audio::{AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, IAudioCaptureClient, IAudioClient, WAVE_FORMAT_PCM, WAVEFORMATEX};
#[cfg(windows)]
use windows::Win32::System::Com::CLSCTX_ALL;
#[cfg(windows)]
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey, VK_CONTROL, VK_ESCAPE, VK_F8, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT, VK_SPACE};
#[cfg(windows)]
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId, MSG, PM_REMOVE, PeekMessageW, WM_HOTKEY};

use crate::host::HostRef;
use crate::storage::settings::{DictationSettings, Settings};
use crate::win32::clipboard;
#[cfg(windows)]
use crate::win32::microphone;

/// The shortcuts offered: id, modifiers, key. The first is the default.
#[cfg(windows)]
pub const HOTKEYS: [(&str, HOT_KEY_MODIFIERS, u16); 3] = [
    ("ctrl-alt-d", HOT_KEY_MODIFIERS(MOD_CONTROL.0 | MOD_ALT.0), b'D' as u16),
    ("ctrl-alt-space", HOT_KEY_MODIFIERS(MOD_CONTROL.0 | MOD_ALT.0), VK_SPACE.0),
    ("f8", HOT_KEY_MODIFIERS(0), VK_F8.0),
];
/// On Linux KDE holds the keys (`sentinel`).
#[cfg(not(windows))]
pub const HOTKEYS: [(&str, u32, u16); 3] = [("ctrl-alt-d", 3, 0x44), ("ctrl-alt-space", 3, 0x20), ("f8", 0, 0x77)];
/// The saved DPAPI secret of the online API.
pub const SECRET: &str = "dictation_api_key";

const RATE: u32 = 16_000;
/// A shortcut held this long is « hold to talk »: letting it go stops. Shorter, it is a tap and a second one stops.
const HOLD: Duration = Duration::from_millis(300);
const MAX_LENGTH: Duration = Duration::from_secs(600);
const MIN_SAMPLES: usize = RATE as usize * 3 / 10;
/// Loudest sample under this (about -46 dB): nobody spoke, or the microphone is muted.
const SILENCE: u16 = 160;
const MAX_REPLY: usize = 1024 * 1024;

const IDLE: u8 = 0;
const RECORDING: u8 = 1;
const TRANSCRIBING: u8 = 2;
static PHASE: AtomicU8 = AtomicU8::new(IDLE);
const STOP: u8 = 1;
const CANCEL: u8 = 2;
static SIGNAL: AtomicU8 = AtomicU8::new(0);
/// The voice's level now, 0..1 (f32 bits).
static LEVEL: AtomicU32 = AtomicU32::new(0);

pub fn level() -> f32 {
    f32::from_bits(LEVEL.load(SeqCst))
}

#[cfg(windows)]
type Mods = HOT_KEY_MODIFIERS;
#[cfg(not(windows))]
type Mods = u32;

pub fn hotkey(id: &str) -> (Mods, u16) {
    let h = HOTKEYS.iter().find(|h| h.0 == id).unwrap_or(&HOTKEYS[0]);
    (h.1, h.2)
}

/// Why a dictation gave no text: the end of its `dictation.err.*` string.
type Fail = &'static str;

/// Where the voice goes.
#[derive(Debug, PartialEq)]
struct Server {
    url: reqwest::Url,
    model: String,
    key: Option<String>,
    timeout: Duration,
}

fn server(s: &DictationSettings, key: impl FnOnce() -> Option<String>) -> Result<Server, Fail> {
    let api = s.source == "api";
    let (url, model) = if api { (&s.api_url, &s.api_model) } else { (&s.local_url, &s.local_model) };
    let model = model.trim();
    if model.is_empty() || model.chars().any(char::is_control) {
        return Err("setup");
    }
    let url = endpoint(url, api).ok_or("setup")?;
    // A model on this PC may have to be loaded into memory first.
    Ok(Server { url, model: model.into(), key: if api { key() } else { None }, timeout: Duration::from_secs(if api { 120 } else { 300 }) })
}

/// `http://127.0.0.1:11434/v1` -> its transcription address. « This PC » is only this PC; an online API needs https,
/// but for a server on the home network.
fn endpoint(base: &str, api: bool) -> Option<reqwest::Url> {
    const PATH: &str = "/audio/transcriptions";
    let base = base.trim().trim_end_matches('/');
    let url = reqwest::Url::parse(&format!("{}{PATH}", base.strip_suffix(PATH).unwrap_or(base))).ok()?;
    let host = url.host_str()?.trim_matches(['[', ']']);
    let ip = host.parse::<IpAddr>().ok();
    let here = host == "localhost" || ip.is_some_and(|ip| ip.is_loopback());
    let home = matches!(ip, Some(IpAddr::V4(ip)) if ip.is_private());
    let allowed = match url.scheme() {
        "https" => api || here,
        "http" => here || api && home,
        _ => false,
    };
    (allowed && url.query().is_none() && url.fragment().is_none()).then_some(url)
}

/// 16 kHz mono 16-bit samples as a WAV file.
fn wav(samples: &[i16]) -> Vec<u8> {
    let bytes = (samples.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + bytes as usize);
    out.extend(b"RIFF");
    out.extend((36 + bytes).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16u32.to_le_bytes());
    out.extend(1u16.to_le_bytes());
    out.extend(1u16.to_le_bytes());
    out.extend(RATE.to_le_bytes());
    out.extend((RATE * 2).to_le_bytes());
    out.extend(2u16.to_le_bytes());
    out.extend(16u16.to_le_bytes());
    out.extend(b"data");
    out.extend(bytes.to_le_bytes());
    out.extend(samples.iter().flat_map(|s| s.to_le_bytes()));
    out
}

/// The request's `multipart/form-data` body.
fn form(boundary: &str, model: &str, wav: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(wav.len() + 512);
    for (name, value) in [("model", model), ("response_format", "json")] {
        out.extend(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n").bytes());
    }
    out.extend(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"dictation.wav\"\r\nContent-Type: audio/wav\r\n\r\n").bytes());
    out.extend(wav);
    out.extend(format!("\r\n--{boundary}--\r\n").bytes());
    out
}

/// The words of a reply on one line: a line break or a control character pasted into a terminal would run a command.
fn clean(text: &str) -> String {
    text.split(|c: char| c.is_whitespace() || c.is_control()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ")
}

fn status_fail(status: u16) -> Fail {
    match status {
        401 | 403 => "key",
        404 => "model",
        400 | 413 | 415 | 422 => "audio",
        _ => "reply",
    }
}

async fn transcribe(to: Server, wav: Vec<u8>) -> Result<String, Fail> {
    // No redirect: the voice and the key go to the address the user typed, nowhere else.
    let mut client = reqwest::Client::builder().timeout(to.timeout).connect_timeout(Duration::from_secs(10)).redirect(reqwest::redirect::Policy::none());
    if to.key.is_none() && to.url.scheme() == "http" {
        client = client.no_proxy();
    }
    let boundary = format!("lucent-{:032x}", chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default());
    let mut request = client.build().map_err(|_| "server")?.post(to.url).header("Content-Type", format!("multipart/form-data; boundary={boundary}")).body(form(&boundary, &to.model, &wav));
    if let Some(key) = &to.key {
        request = request.bearer_auth(key);
    }
    let mut reply = request.send().await.map_err(|_| "server")?;
    if !reply.status().is_success() {
        return Err(status_fail(reply.status().as_u16()));
    }
    let mut body = Vec::new();
    while let Some(chunk) = reply.chunk().await.map_err(|_| "server")? {
        if body.len() + chunk.len() > MAX_REPLY {
            return Err("reply");
        }
        body.extend(&chunk);
    }
    let reply: Value = serde_json::from_slice(&body).map_err(|_| "reply")?;
    let text = clean(reply["text"].as_str().ok_or("reply")?);
    if text.is_empty() { Err("silent") } else { Ok(text) }
}

/// The shortcut was pressed: start, stop, or give up on a transcription that takes too long. The microphone is open only
/// while `seen`: something on screen can say so (not behind a fullscreen game).
pub fn press(host: HostRef, rt: tokio::runtime::Handle, seen: fn() -> bool) {
    match PHASE.compare_exchange(IDLE, RECORDING, SeqCst, SeqCst) {
        Ok(_) => {
            SIGNAL.store(0, SeqCst);
            let pressed = Instant::now();
            if std::thread::Builder::new().name("lucent-dictation".into()).spawn(move || run(&host, &rt, pressed, seen)).is_err() {
                PHASE.store(IDLE, SeqCst);
            }
        }
        Err(RECORDING) => SIGNAL.store(STOP, SeqCst),
        Err(_) => SIGNAL.store(CANCEL, SeqCst),
    }
}

/// Drop the dictation in progress, if any.
pub fn cancel() {
    SIGNAL.store(CANCEL, SeqCst);
}

fn tell(host: &HostRef, phase: &str) {
    host.emit("dictation", json!({ "phase": phase, "since": chrono::Utc::now().timestamp_millis() }));
}

fn run(host: &HostRef, rt: &tokio::runtime::Handle, pressed: Instant, seen: fn() -> bool) {
    /// Idle again however the thread ends.
    struct Done<'a>(&'a HostRef);
    impl Drop for Done<'_> {
        fn drop(&mut self) {
            LEVEL.store(0, SeqCst);
            tell(self.0, "idle");
            PHASE.store(IDLE, SeqCst);
        }
    }
    let _done = Done(host);
    match session(host, rt, pressed, seen) {
        Ok(Some(false)) => host.emit("dictation:copied", Value::Null),
        Ok(_) => {}
        Err(why) => host.emit("dictation:failed", json!({ "why": why })),
    }
}

/// `Some(pasted)`, or `None` when it was cancelled.
fn session(host: &HostRef, rt: &tokio::runtime::Handle, pressed: Instant, seen: fn() -> bool) -> Result<Option<bool>, Fail> {
    let settings: Settings = host.settings();
    if !settings.dictation.enabled || !seen() {
        return Ok(None);
    }
    // Before the microphone opens: nobody speaks for nothing.
    let to = server(&settings.dictation, || crate::storage::secrets::get(host.db(), SECRET))?;
    let Some(samples) = record(hotkey(&settings.dictation.hotkey).1, pressed, seen, || tell(host, "recording"))? else { return Ok(None) };
    if samples.len() < MIN_SAMPLES || peak(&samples) < SILENCE {
        return Err("silent");
    }
    #[cfg(windows)]
    let target = unsafe { GetForegroundWindow() };
    #[cfg(not(windows))]
    let target = HWND(windows::desk::foreground() as *mut _);
    PHASE.store(TRANSCRIBING, SeqCst);
    tell(host, "transcribing");
    let task = rt.spawn(transcribe(to, wav(&samples)));
    while !task.is_finished() {
        if SIGNAL.load(SeqCst) == CANCEL {
            task.abort();
            return Ok(None);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let text = rt.block_on(task).map_err(|_| "reply")??;
    if SIGNAL.load(SeqCst) == CANCEL {
        return Ok(None);
    }
    deliver(&text, target).map(Some)
}

fn peak(samples: &[i16]) -> u16 {
    samples.iter().map(|s| s.unsigned_abs()).max().unwrap_or(0)
}

#[cfg(windows)]
fn down(vk: u16) -> bool {
    unsafe { GetAsyncKeyState(i32::from(vk)) < 0 }
}

/// Letting the shortcut go: stop now (it was held), or go on until the next press (a tap).
#[derive(Debug, Default, PartialEq)]
enum Grip {
    #[default]
    Unknown,
    Held,
    Tap,
}

impl Grip {
    /// True when the recording ends here. A key already up at the first look was tapped while the microphone opened.
    fn step(&mut self, down: bool, since: Duration) -> bool {
        match (&*self, down) {
            (Grip::Unknown, true) => *self = Grip::Held,
            (Grip::Unknown, false) => *self = Grip::Tap,
            (Grip::Held, false) if since >= HOLD => return true,
            (Grip::Held, false) => *self = Grip::Tap,
            _ => {}
        }
        false
    }
}

/// Escape, taken from the other apps while this lives (the thread that made it gets the message).
#[cfg(windows)]
struct Escape;
#[cfg(windows)]
impl Escape {
    fn take() -> Escape {
        let _ = unsafe { RegisterHotKey(None, 1, MOD_NOREPEAT, u32::from(VK_ESCAPE.0)) };
        Escape
    }
    fn pressed(&self) -> bool {
        let mut msg = MSG::default();
        unsafe { PeekMessageW(&mut msg, None, WM_HOTKEY, WM_HOTKEY, PM_REMOVE) }.as_bool()
    }
}
#[cfg(windows)]
impl Drop for Escape {
    fn drop(&mut self) {
        let _ = unsafe { UnregisterHotKey(None, 1) };
    }
}

/// The default microphone until the shortcut says stop; None = cancelled. `started` runs once the microphone is open.
#[cfg(windows)]
fn record(vk: u16, pressed: Instant, seen: fn() -> bool, started: impl FnOnce()) -> Result<Option<Vec<i16>>, Fail> {
    let device = microphone::default_mic().ok_or("mic")?;
    let format = WAVEFORMATEX { wFormatTag: WAVE_FORMAT_PCM as u16, nChannels: 1, nSamplesPerSec: RATE, nAvgBytesPerSec: RATE * 2, nBlockAlign: 2, wBitsPerSample: 16, cbSize: 0 };
    let open = || unsafe {
        let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
        // Windows converts to 16 kHz mono, what speech models read.
        client.Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, 10_000_000, 0, &format, None)?;
        let capture: IAudioCaptureClient = client.GetService()?;
        client.Start()?;
        windows::core::Result::Ok((client, capture))
    };
    let (client, capture) = open().map_err(|_| "mic")?;
    started();
    let escape = Escape::take();
    let (mut samples, mut grip, start) = (Vec::<i16>::new(), Grip::default(), Instant::now());
    let mut looked = start;
    let kept = loop {
        std::thread::sleep(Duration::from_millis(10));
        let new = samples.len();
        // An unplugged microphone: what was said before is still transcribed.
        let Ok(()) = drain(&capture, &mut samples) else { break true };
        if samples.len() > new {
            let loud = f32::from(peak(&samples[new..])) / 32768.0;
            LEVEL.store(loud.max(level() * 0.8).to_bits(), SeqCst);
        }
        match SIGNAL.load(SeqCst) {
            STOP => break true,
            CANCEL => break false,
            _ if escape.pressed() => break false,
            // A game came over the indicator: what was said until then is kept.
            _ if looked.elapsed() > Duration::from_millis(200) && { looked = Instant::now(); !seen() } => break true,
            _ if grip.step(down(vk), pressed.elapsed()) || start.elapsed() >= MAX_LENGTH => break true,
            _ => {}
        }
    };
    let _ = unsafe { client.Stop() };
    let _ = drain(&capture, &mut samples);
    Ok(kept.then_some(samples))
}

#[cfg(not(windows))]
fn record(_vk: u16, pressed: Instant, seen: fn() -> bool, started: impl FnOnce()) -> Result<Option<Vec<i16>>, Fail> {
    use crate::win32::{sentinel, sound};
    let mut mic = sound::Recorder::start(None, None, RATE, 30).map_err(|_| "mic")?;
    started();
    let (mut samples, mut new, mut grip, start) = (Vec::<i16>::new(), Vec::new(), Grip::default(), Instant::now());
    let mut looked = start;
    let kept = loop {
        // About 20 ms of sound; None: the microphone is gone, what was said before is still transcribed.
        let Some(()) = mic.read(&mut new, RATE as usize / 50) else { break true };
        let loud = f32::from(peak(&new)) / 32768.0;
        LEVEL.store(loud.max(level() * 0.8).to_bits(), SeqCst);
        samples.extend(&new);
        match SIGNAL.load(SeqCst) {
            STOP => break true,
            CANCEL => break false,
            // A game came over the indicator: what was said until then is kept.
            _ if looked.elapsed() > Duration::from_millis(200) && { looked = Instant::now(); !seen() } => break true,
            _ if grip.step(sentinel::dictation_held(), pressed.elapsed()) || start.elapsed() >= MAX_LENGTH => break true,
            _ => {}
        }
    };
    Ok(kept.then_some(samples))
}

#[cfg(windows)]
fn drain(capture: &IAudioCaptureClient, out: &mut Vec<i16>) -> windows::core::Result<()> {
    unsafe {
        while capture.GetNextPacketSize()? > 0 {
            let (mut data, mut frames, mut flags) = (std::ptr::null_mut(), 0u32, 0u32);
            capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
            if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                out.resize(out.len() + frames as usize, 0);
            } else {
                out.extend_from_slice(std::slice::from_raw_parts(data.cast::<i16>(), frames as usize));
            }
            capture.ReleaseBuffer(frames)?;
        }
    }
    Ok(())
}

/// Pasted only where the user was when they stopped talking, and never into Lucent itself.
fn may_paste(target: isize, front: isize, own: bool) -> bool {
    target != 0 && target == front && !own
}

/// The text to the clipboard, then Ctrl+V in the app that was in front. False = on the clipboard only.
#[cfg(windows)]
fn deliver(text: &str, target: HWND) -> Result<bool, Fail> {
    clipboard::copy_text(text).map_err(|_| "clipboard")?;
    // A key still held would turn Ctrl+V into another shortcut.
    let until = Instant::now() + Duration::from_millis(1500);
    let held = || [VK_CONTROL, VK_MENU, VK_SHIFT, VK_LWIN, VK_RWIN].iter().any(|k| down(k.0));
    while held() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(15));
    }
    let mut pid = 0;
    let front = unsafe {
        GetWindowThreadProcessId(target, Some(&mut pid));
        GetForegroundWindow()
    };
    // shortcut: an app run as administrator ignores the Ctrl+V and nothing says so, check its rights if users report it.
    Ok(!held() && may_paste(target.0 as isize, front.0 as isize, pid == std::process::id()) && clipboard::send_ctrl_v().is_ok())
}

#[cfg(not(windows))]
fn deliver(text: &str, target: HWND) -> Result<bool, Fail> {
    use windows::desk;
    clipboard::copy_text(text).map_err(|_| "clipboard")?;
    let until = Instant::now() + Duration::from_millis(1500);
    while crate::win32::sentinel::dictation_held() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(15));
    }
    std::thread::sleep(Duration::from_millis(80));
    let target = target.0 as isize;
    Ok(may_paste(target, desk::foreground(), desk::pid_of(target) == std::process::id()) && clipboard::send_ctrl_v().is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    #[test]
    fn off_until_asked_and_on_this_pc() {
        let d = Settings::default().dictation;
        assert!(!d.enabled && d.source == "local" && d.api_url.is_empty() && d.api_model.is_empty());
        let s = server(&d, || panic!("the key is not read for a local server")).unwrap();
        assert_eq!((s.url.as_str(), s.key), ("http://127.0.0.1:11434/v1/audio/transcriptions", None));
        let api = DictationSettings { source: "api".into(), ..d };
        assert_eq!(server(&api, || None), Err("setup"), "no address is made up");
        assert_eq!(hotkey("nonsense"), hotkey("ctrl-alt-d"));
    }

    #[test]
    fn the_voice_goes_only_where_allowed() {
        let ok = |u: &str, api| endpoint(u, api).is_some();
        assert!(ok("http://localhost:8080/v1", false) && ok("http://[::1]:9000/v1/", false) && ok("https://127.0.0.1/v1", false));
        assert!(!ok("http://192.168.1.4:8080/v1", false) && !ok("https://api.example.com/v1", false), "« This PC » is this PC");
        assert!(!ok("http://localhost.example.com/v1", false) && !ok("http://127.0.0.1@example.com/v1", false));
        assert!(ok("https://api.example.com/v1", true) && ok("http://192.168.1.4:8080/v1", true));
        assert!(!ok("http://api.example.com/v1", true), "a key and a voice in clear on the internet");
        assert!(!ok("", true) && !ok("api.example.com", true) && !ok("file:///c:/x", true) && !ok("https://a.example/v1?x=1", true));
        let full = "https://a.example/v1/audio/transcriptions";
        assert_eq!(endpoint(full, true), endpoint("https://a.example/v1/", true));
    }

    #[test]
    fn a_tap_goes_on_and_a_hold_stops_on_release() {
        let ms = Duration::from_millis;
        let mut g = Grip::default();
        assert!(!g.step(true, ms(50)) && !g.step(true, ms(900)) && g.step(false, ms(910)));
        let mut g = Grip::default();
        assert!(!g.step(true, ms(50)) && !g.step(false, ms(120)) && !g.step(false, ms(5000)) && g == Grip::Tap);
        let mut g = Grip::default();
        assert!(!g.step(false, ms(800)) && g == Grip::Tap, "let go while a slow microphone opened");
    }

    #[test]
    fn the_wav_header_matches_its_sound() {
        let w = wav(&[1, -2, 300]);
        assert_eq!((w.len(), &w[..4], &w[8..16], &w[36..40]), (50, &b"RIFF"[..], &b"WAVEfmt "[..], &b"data"[..]));
        let n = |i: usize| u32::from_le_bytes(w[i..i + 4].try_into().unwrap());
        assert_eq!((n(4), n(24), n(28), n(40)), (42, 16_000, 32_000, 6));
        assert_eq!(w[44..], [1, 0, 0xFE, 0xFF, 0x2C, 1]);
        assert_eq!(peak(&[1, i16::MIN]), 32768);
    }

    #[test]
    fn text_is_one_line_and_pasted_only_where_it_was_said() {
        assert_eq!(clean(" Hello\r\nrm -rf\u{1b}[A \t you\0 "), "Hello rm -rf [A you");
        assert!(may_paste(5, 5, false));
        assert!(!may_paste(5, 6, false) && !may_paste(5, 5, true) && !may_paste(0, 0, false));
        assert_eq!([401, 404, 400, 500, 302].map(status_fail), ["key", "model", "audio", "reply", "reply"]);
    }

    /// One request to a server on this PC that answers `reply`: what it received, and what came of it.
    fn ask(reply: &'static str, key: Option<&str>) -> (String, Result<String, Fail>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = endpoint(&format!("http://{}/v1", listener.local_addr().unwrap()), true).unwrap();
        let served = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let (mut got, mut buf) = (Vec::new(), [0; 4096]);
            while !got.ends_with(b"--\r\n") {
                let n = s.read(&mut buf).unwrap();
                assert!(n > 0, "the request was cut");
                got.extend(&buf[..n]);
            }
            s.write_all(reply.as_bytes()).unwrap();
            String::from_utf8_lossy(&got).into_owned()
        });
        let to = Server { url, model: "speech:1".into(), key: key.map(Into::into), timeout: Duration::from_secs(10) };
        let out = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(transcribe(to, wav(&[7; 100])));
        (served.join().unwrap(), out)
    }

    #[test]
    fn a_server_gets_the_sound_and_its_words_come_back() {
        let (got, text) = ask("HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{\"text\":\" Bonjour\\n Lucent. \"}", Some("k-1"));
        assert_eq!(text.as_deref(), Ok("Bonjour Lucent."));
        assert!(got.starts_with("POST /v1/audio/transcriptions HTTP/1.1\r\n") && got.to_lowercase().contains("authorization: bearer k-1"));
        assert!(got.contains("name=\"model\"\r\n\r\nspeech:1\r\n") && got.contains("filename=\"dictation.wav\"") && got.contains("RIFF"));
        assert!(!ask("HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{\"text\":\"a\"}", None).0.to_lowercase().contains("authorization"));
    }

    #[test]
    fn a_refusal_says_why() {
        assert_eq!(ask("HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n", None).1, Err("model"));
        assert_eq!(ask("HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:1/x\r\nContent-Length: 0\r\n\r\n", Some("k")).1, Err("reply"), "not followed");
        assert_eq!(ask("HTTP/1.1 200 OK\r\nConnection: close\r\n\r\nhello", None).1, Err("reply"));
        assert_eq!(ask("HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{\"text\":\"  \"}", None).1, Err("silent"));
    }

    /// What Ollama on this PC answers for `LUCENT_SPEECH_MODEL` and `LUCENT_SPEECH_WAV` (16 kHz mono 16-bit).
    #[test]
    #[ignore = "needs Ollama"]
    fn live_ollama() {
        let sound = std::env::var("LUCENT_SPEECH_WAV").map_or_else(|_| wav(&[0; 16_000]), |p| std::fs::read(p).unwrap());
        let s = DictationSettings { local_model: std::env::var("LUCENT_SPEECH_MODEL").expect("LUCENT_SPEECH_MODEL"), ..Default::default() };
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        println!("{:?}", rt.block_on(transcribe(server(&s, || None).unwrap(), sound)));
    }
}
