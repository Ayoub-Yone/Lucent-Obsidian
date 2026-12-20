//! « Onde sonore »: beat-reactive level for the playing media app, sampled on its own MTA thread while the dock asks
//! for it. Captures PCM from the player's output device via WASAPI loopback for 3-band adaptive onset detection
//! (gated by the player's session meters when matched) and falls back to `IAudioMeterInformation` if loopback fails.

use std::f64::consts::{FRAC_1_SQRT_2, TAU};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use once_cell::sync::Lazy;
use parking_lot::Mutex;
use windows::Win32::Media::Audio::Endpoints::IAudioMeterInformation;
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK,
    AudioSessionStateActive, AudioSessionStateExpired, DEVICE_STATE_ACTIVE, IAudioCaptureClient,
    IAudioClient, IAudioSessionControl2, IAudioSessionManager2, IMMDevice, IMMDeviceEnumerator,
    MMDeviceEnumerator, WAVE_FORMAT_PCM, WAVEFORMATEX, WAVEFORMATEXTENSIBLE, eConsole, eMultimedia,
    eRender,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
};
use windows::core::{GUID, Interface, PWSTR};

use super::apps_enum;

const WAVE_FORMAT_IEEE_FLOAT: u16 = 0x0003;
const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;
const SUBTYPE_PCM: GUID = GUID::from_u128(0x00000001_0000_0010_8000_00aa00389b71);
const SUBTYPE_IEEE_FLOAT: GUID = GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);

/// Latest beat energy (squared envelope), `f32` bits, 0..1.
static LEVEL: AtomicU32 = AtomicU32::new(0);
/// The playing app (`exe_key` of the SMTC source); empty = nothing plays.
static SOURCE: Lazy<Mutex<String>> = Lazy::new(|| Mutex::new(String::new()));
static STARTED: AtomicBool = AtomicBool::new(false);
/// Last time the dock asked (ms since start); the thread stops loopback and idles once nobody asks for a second.
static ASKED: AtomicU64 = AtomicU64::new(0);
static T0: Lazy<Instant> = Lazy::new(Instant::now);

fn now_ms() -> u64 {
    T0.elapsed().as_millis() as u64
}

/// An app path, AUMID or exe name -> lower-case exe name without `.exe`.
pub fn exe_key(name: &str) -> String {
    let base = name.rsplit('!').next().unwrap_or(name);
    let base = base.rsplit(['\\', '/']).next().unwrap_or(base).to_lowercase();
    base.strip_suffix(".exe").map(str::to_string).unwrap_or(base)
}

/// The SMTC source and a mixer exe are the same app: equal keys, reverse-domain AUMID ending in the exe's name
/// (Liner reports « com.hkamori.liner », its session is « liner.exe »), Chromium PWAs (`msedge._crx_...`),
/// Store Media Player (`microsoft.zunemusic` -> `microsoft.media.player`), or Firefox 16-hex AUMIDs.
pub fn same_app(source: &str, exe: &str) -> bool {
    if exe.is_empty() || source.is_empty() {
        return false;
    }
    source == exe
        || source.rsplit('.').next() == Some(exe)
        || source.split('.').next() == Some(exe)
        || (source.contains("zunemusic") && exe == "microsoft.media.player")
        || (source.len() == 16 && source.bytes().all(|b| b.is_ascii_hexdigit()) && exe == "firefox")
}

/// The playing app's beat energy now, 0..1 (`source`: its `exe_key`, empty = silent). Starts the sampler on first use.
pub fn level(source: &str) -> f32 {
    ASKED.store(now_ms(), Ordering::Relaxed);
    {
        let mut s = SOURCE.lock();
        if *s != source {
            *s = source.to_string();
        }
    }
    if !STARTED.swap(true, Ordering::Relaxed) {
        let _ = std::thread::Builder::new().name("lucent-meter".into()).spawn(run);
    }
    if source.is_empty() { 0.0 } else { f32::from_bits(LEVEL.load(Ordering::Relaxed)) }
}

// ---------------------------------------------------------------------------------------------
// Beat / onset DSP (pure, unit-tested without COM)
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SampleKind {
    F32,
    I16,
    I24,
    I32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CaptureFormat {
    sample_rate: u32,
    channels: usize,
    frame_stride: usize,
    kind: SampleKind,
}

#[derive(Clone, Copy)]
struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1: f64,
    z2: f64,
}

impl Biquad {
    fn lowpass(fs: f64, cutoff: f64) -> Self {
        let fc = cutoff.clamp(10.0, fs * 0.45);
        let (s, c) = (TAU * fc / fs).sin_cos();
        let alpha = s / (2.0 * FRAC_1_SQRT_2);
        let a0 = 1.0 + alpha;
        let b1 = (1.0 - c) / a0;
        let b0 = b1 * 0.5;
        Self { b0, b1, b2: b0, a1: (-2.0 * c) / a0, a2: (1.0 - alpha) / a0, z1: 0.0, z2: 0.0 }
    }

    fn highpass(fs: f64, cutoff: f64) -> Self {
        let fc = cutoff.clamp(10.0, fs * 0.45);
        let (s, c) = (TAU * fc / fs).sin_cos();
        let alpha = s / (2.0 * FRAC_1_SQRT_2);
        let a0 = 1.0 + alpha;
        let b0 = ((1.0 + c) * 0.5) / a0;
        Self { b0, b1: -(1.0 + c) / a0, b2: b0, a1: (-2.0 * c) / a0, a2: (1.0 - alpha) / a0, z1: 0.0, z2: 0.0 }
    }

    #[inline]
    fn process(&mut self, x: f64) -> f64 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }

    fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }
}

#[inline]
fn decode_mono(frame: &[u8], channels: usize, kind: SampleKind) -> f64 {
    let mut sum = 0.0f64;
    match kind {
        SampleKind::F32 => {
            for c in 0..channels {
                let off = c * 4;
                let s = f32::from_le_bytes([frame[off], frame[off + 1], frame[off + 2], frame[off + 3]]);
                if s.is_finite() {
                    sum += s as f64;
                }
            }
        }
        SampleKind::I16 => {
            for c in 0..channels {
                let off = c * 2;
                sum += i16::from_le_bytes([frame[off], frame[off + 1]]) as f64 / 32768.0;
            }
        }
        SampleKind::I24 => {
            for c in 0..channels {
                let off = c * 3;
                let raw = (frame[off] as i32) | ((frame[off + 1] as i32) << 8) | ((frame[off + 2] as i8 as i32) << 16);
                sum += raw as f64 / 8_388_608.0;
            }
        }
        SampleKind::I32 => {
            for c in 0..channels {
                let off = c * 4;
                sum += i32::from_le_bytes([frame[off], frame[off + 1], frame[off + 2], frame[off + 3]]) as f64 / 2_147_483_648.0;
            }
        }
    }
    (sum / channels as f64).clamp(-4.0, 4.0)
}

/// 3-band adaptive log-energy onset detector (30–150 Hz bass/kick, 150–650 Hz snare/punch, 650–3200 Hz attack).
/// Returns squared beat envelope (`0..1`) so callers taking `.sqrt()` see linear beat strength.
struct BeatDetector {
    sample_rate: u32,
    hop_samples: usize,
    hop_s: f32,
    hpf_30: Biquad,
    lpf_150_a: Biquad,
    lpf_150_b: Biquad,
    hpf_150: Biquad,
    lpf_650: Biquad,
    hpf_650: Biquad,
    lpf_3200: Biquad,
    a_pwr: [f64; 3],
    // Two-stage bass power smooth suppresses <60 Hz half-cycle RMS ripple without blurring kick attacks.
    bass_stage: f64,
    pwr: [f64; 3],
    total_sq: f64,
    hop_count: usize,
    primed: bool,
    ref_rms: f32,
    short_log: [f32; 3],
    slow_log: [f32; 3],
    onset_mean: [f32; 3],
    onset_dev: [f32; 3],
    onset_peak: [f32; 3],
    body_env: f32,
    beat_env: f32,
    env: f32,
}

impl BeatDetector {
    fn new(sample_rate: u32) -> Self {
        let fs = (sample_rate.clamp(8_000, 384_000)) as f64;
        let hop_samples = ((fs / 100.0).round() as usize).clamp(64, 4096);
        let ema = |tau_s: f64| 1.0 - (-1.0 / (fs * tau_s)).exp();
        Self {
            sample_rate: fs as u32,
            hop_samples,
            hop_s: (hop_samples as f64 / fs) as f32,
            hpf_30: Biquad::highpass(fs, 30.0),
            lpf_150_a: Biquad::lowpass(fs, 150.0),
            lpf_150_b: Biquad::lowpass(fs, 150.0),
            hpf_150: Biquad::highpass(fs, 150.0),
            lpf_650: Biquad::lowpass(fs, 650.0),
            hpf_650: Biquad::highpass(fs, 650.0),
            lpf_3200: Biquad::lowpass(fs, 3200.0),
            a_pwr: [ema(0.014), ema(0.012), ema(0.010)],
            bass_stage: 0.0,
            pwr: [0.0; 3],
            total_sq: 0.0,
            hop_count: 0,
            primed: false,
            ref_rms: 0.01,
            short_log: [0.0; 3],
            slow_log: [0.0; 3],
            onset_mean: [0.0; 3],
            onset_dev: [0.0; 3],
            onset_peak: [0.35; 3],
            body_env: 0.0,
            beat_env: 0.0,
            env: 0.0,
        }
    }

    fn reset(&mut self) {
        self.hpf_30.reset();
        self.lpf_150_a.reset();
        self.lpf_150_b.reset();
        self.hpf_150.reset();
        self.lpf_650.reset();
        self.hpf_650.reset();
        self.lpf_3200.reset();
        self.bass_stage = 0.0;
        self.pwr = [0.0; 3];
        self.total_sq = 0.0;
        self.hop_count = 0;
        self.primed = false;
        self.ref_rms = 0.01;
        self.short_log = [0.0; 3];
        self.slow_log = [0.0; 3];
        self.onset_mean = [0.0; 3];
        self.onset_dev = [0.0; 3];
        self.onset_peak = [0.35; 3];
        self.body_env = 0.0;
        self.beat_env = 0.0;
        self.env = 0.0;
    }

    fn level(&self) -> f32 {
        (self.env * self.env).clamp(0.0, 1.0)
    }

    #[inline]
    fn push_sample(&mut self, x: f64) {
        let hp = self.hpf_30.process(x);
        let b0 = self.lpf_150_b.process(self.lpf_150_a.process(hp));
        let b1 = self.lpf_650.process(self.hpf_150.process(hp));
        let b2 = self.lpf_3200.process(self.hpf_650.process(hp));

        self.bass_stage += (b0 * b0 - self.bass_stage) * self.a_pwr[0];
        self.pwr[0] += (self.bass_stage - self.pwr[0]) * self.a_pwr[0];
        self.pwr[1] += (b1 * b1 - self.pwr[1]) * self.a_pwr[1];
        self.pwr[2] += (b2 * b2 - self.pwr[2]) * self.a_pwr[2];
        self.total_sq += hp * hp;
        self.hop_count += 1;

        if self.hop_count >= self.hop_samples {
            self.step_hop();
        }
    }

    fn push_bytes(&mut self, bytes: &[u8], frames: usize, fmt: CaptureFormat) {
        let count = frames.min(bytes.len() / fmt.frame_stride);
        for i in 0..count {
            let frame = &bytes[i * fmt.frame_stride..(i + 1) * fmt.frame_stride];
            self.push_sample(decode_mono(frame, fmt.channels, fmt.kind));
        }
    }

    fn push_silence(&mut self, frames: usize) {
        if self.env < 1e-4 && self.pwr.iter().all(|&p| p < 1e-10) && self.total_sq < 1e-10 {
            self.env = 0.0;
            return;
        }
        for _ in 0..frames {
            self.push_sample(0.0);
        }
    }

    /// WASAPI loopback emits no packets while the output is completely idle; decay across that gap.
    fn advance_silence(&mut self, dt_s: f32) {
        let frames = ((dt_s.clamp(0.0, 0.25) * self.sample_rate as f32).round() as usize).min(self.sample_rate as usize / 4);
        self.push_silence(frames);
    }

    fn step_hop(&mut self) {
        let rms_total = (self.total_sq / self.hop_count.max(1) as f64).sqrt() as f32;
        self.total_sq = 0.0;
        self.hop_count = 0;

        let dt = self.hop_s;
        let a_ref = if rms_total > self.ref_rms { 1.0 - (-dt / 0.12).exp() } else { 1.0 - (-dt / 4.0).exp() };
        self.ref_rms = (self.ref_rms + (rms_total - self.ref_rms) * a_ref).max(0.002);
        // Tie each band's floor to the track's loudness so an empty band's noise never spikes its log-ratio.
        let floor = (self.ref_rms * 0.06).max(0.0005);

        let a_short = 1.0 - (-dt / 0.040).exp();
        let a_slow = 1.0 - (-dt / 0.45).exp();
        let a_mean = 1.0 - (-dt / 1.2).exp();
        let a_peak_up = 1.0 - (-dt / 0.18).exp();
        let a_peak_dn = 1.0 - (-dt / 2.0).exp();

        if rms_total < 0.0008 {
            if self.primed {
                for k in 0..3 {
                    let log_e = (self.pwr[k].max(0.0).sqrt() as f32 + floor).ln();
                    self.short_log[k] += (log_e - self.short_log[k]) * a_short;
                    self.slow_log[k] += (log_e - self.slow_log[k]) * a_slow;
                    self.onset_mean[k] *= 1.0 - a_mean;
                    self.onset_dev[k] *= 1.0 - a_mean;
                }
            }
            self.body_env *= (-dt / 0.16).exp();
            self.beat_env *= (-dt / 0.24).exp();
            self.env = (0.52 * self.body_env + 0.62 * self.beat_env).clamp(0.0, 1.0);
            if self.env < 1e-4 {
                self.body_env = 0.0;
                self.beat_env = 0.0;
                self.env = 0.0;
            }
            return;
        }

        let mut norm = [0.0f32; 3];
        for k in 0..3 {
            let rms_k = self.pwr[k].max(0.0).sqrt() as f32;
            let log_e = (rms_k + floor).ln();
            if !self.primed {
                self.short_log[k] = log_e;
                self.slow_log[k] = log_e;
                continue;
            }
            let flux = (log_e - self.short_log[k]).max(0.0);
            let excess = (log_e - self.slow_log[k]).max(0.0);
            self.short_log[k] += (log_e - self.short_log[k]) * a_short;
            self.slow_log[k] += (log_e - self.slow_log[k]) * a_slow;

            let raw = flux + 0.30 * excess;
            let threshold = self.onset_mean[k] + 2.0 * self.onset_dev[k];
            let clean = (raw - threshold).max(0.0);
            let dev = (raw - self.onset_mean[k]).abs();
            self.onset_mean[k] += (raw - self.onset_mean[k]) * a_mean;
            self.onset_dev[k] += (dev - self.onset_dev[k]) * a_mean;
            let a_peak = if clean > self.onset_peak[k] { a_peak_up } else { a_peak_dn };
            self.onset_peak[k] = (self.onset_peak[k] + (clean - self.onset_peak[k]) * a_peak).max(0.30);
            norm[k] = (clean / self.onset_peak[k]).clamp(0.0, 1.25);
        }
        if !self.primed {
            self.primed = true;
            return;
        }

        let b0 = norm[0];
        let b1 = norm[1] * 0.85;
        let b2 = norm[2] * 0.65;
        let combined = (b0.max(b1).max(b2) + 0.15 * (b0 * b1).sqrt()).min(1.0);
        let loud_gate = ((rms_total - 0.0008) / 0.0032).clamp(0.0, 1.0);
        let hit = (((combined - 0.10) / 0.90).clamp(0.0, 1.0)) * loud_gate;

        let body_target = (rms_total / self.ref_rms).clamp(0.0, 1.0) * loud_gate;
        let a_body = 1.0 - (-dt / 0.06).exp();
        self.body_env += (body_target - self.body_env) * a_body;

        if hit > self.beat_env {
            self.beat_env += (hit - self.beat_env) * 0.90;
        } else {
            self.beat_env *= (-dt / 0.24).exp();
        }
        self.env = (0.52 * self.body_env + 0.62 * self.beat_env).clamp(0.0, 1.0);
    }
}

/// Fallback onset detector when WASAPI loopback cannot open (exclusive mode or unsupported format).
struct PeakBeatDetector {
    primed: bool,
    ref_peak: f32,
    short_log: f32,
    slow_log: f32,
    onset_mean: f32,
    onset_peak: f32,
    body_env: f32,
    beat_env: f32,
    env: f32,
}

impl PeakBeatDetector {
    fn new() -> Self {
        Self { primed: false, ref_peak: 0.02, short_log: 0.0, slow_log: 0.0, onset_mean: 0.0, onset_peak: 0.25, body_env: 0.0, beat_env: 0.0, env: 0.0 }
    }

    fn reset(&mut self) {
        *self = Self::new();
    }

    fn step(&mut self, peak: f32, dt: f32) -> f32 {
        let dt = dt.clamp(0.002, 0.1);
        let peak = if peak.is_finite() { peak.clamp(0.0, 1.0) } else { 0.0 };
        let a_ref = if peak > self.ref_peak { 1.0 - (-dt / 0.12).exp() } else { 1.0 - (-dt / 4.0).exp() };
        self.ref_peak = (self.ref_peak + (peak - self.ref_peak) * a_ref).max(0.003);
        let floor = (self.ref_peak * 0.03).max(0.001);
        let a_short = 1.0 - (-dt / 0.045).exp();
        let a_slow = 1.0 - (-dt / 0.45).exp();
        let a_mean = 1.0 - (-dt / 1.2).exp();

        if peak < 0.001 {
            if self.primed {
                let log_e = floor.ln();
                self.short_log += (log_e - self.short_log) * a_short;
                self.slow_log += (log_e - self.slow_log) * a_slow;
                self.onset_mean *= 1.0 - a_mean;
            }
            self.body_env *= (-dt / 0.16).exp();
            self.beat_env *= (-dt / 0.24).exp();
            self.env = (0.52 * self.body_env + 0.62 * self.beat_env).clamp(0.0, 1.0);
            if self.env < 1e-4 {
                self.body_env = 0.0;
                self.beat_env = 0.0;
                self.env = 0.0;
            }
            return (self.env * self.env).clamp(0.0, 1.0);
        }

        let log_e = (peak + floor).ln();
        if !self.primed {
            self.short_log = log_e;
            self.slow_log = log_e;
            self.primed = true;
            return 0.0;
        }

        let flux = (log_e - self.short_log).max(0.0);
        let excess = (log_e - self.slow_log).max(0.0);
        self.short_log += (log_e - self.short_log) * a_short;
        self.slow_log += (log_e - self.slow_log) * a_slow;

        let raw = flux + 0.35 * excess;
        let clean = (raw - 0.85 * self.onset_mean).max(0.0);
        self.onset_mean += (raw - self.onset_mean) * a_mean;
        let a_peak = if clean > self.onset_peak { 1.0 - (-dt / 0.18).exp() } else { 1.0 - (-dt / 2.0).exp() };
        self.onset_peak = (self.onset_peak + (clean - self.onset_peak) * a_peak).max(0.12);
        let hit = (((clean / self.onset_peak).clamp(0.0, 1.0) - 0.04) / 0.96).clamp(0.0, 1.0);

        let body_target = (peak / self.ref_peak).clamp(0.0, 1.0);
        self.body_env += (body_target - self.body_env) * (1.0 - (-dt / 0.06).exp());
        if hit > self.beat_env {
            self.beat_env += (hit - self.beat_env) * 0.90;
        } else {
            self.beat_env *= (-dt / 0.24).exp();
        }
        self.env = (0.52 * self.body_env + 0.62 * self.beat_env).clamp(0.0, 1.0);
        (self.env * self.env).clamp(0.0, 1.0)
    }
}

// ---------------------------------------------------------------------------------------------
// WASAPI endpoint resolution & loopback capture (worker thread only)
// ---------------------------------------------------------------------------------------------

fn take_pwstr(p: PWSTR) -> String {
    if p.is_null() {
        return String::new();
    }
    let s = unsafe { p.to_string().unwrap_or_default() };
    unsafe { CoTaskMemFree(Some(p.0 as *const core::ffi::c_void)) };
    s
}

fn device_id(device: &IMMDevice) -> String {
    unsafe { device.GetId().map(take_pwstr).unwrap_or_default() }
}

fn peak_of(meters: &[IAudioMeterInformation]) -> f32 {
    meters.iter().filter_map(|m| unsafe { m.GetPeakValue() }.ok()).fold(0.0f32, f32::max).clamp(0.0, 1.0)
}

fn endpoint_peak(device: &IMMDevice) -> f32 {
    unsafe {
        device
            .Activate::<IAudioMeterInformation>(CLSCTX_ALL, None)
            .ok()
            .and_then(|m| m.GetPeakValue().ok())
            .unwrap_or(0.0)
            .clamp(0.0, 1.0)
    }
}

/// Non-expired sessions of `source` on `device`, plus whether any of them is currently active.
fn device_app_sessions(device: &IMMDevice, source: &str) -> (Vec<IAudioMeterInformation>, bool) {
    let mut out = Vec::new();
    let mut any_active = false;
    unsafe {
        let Ok(manager) = device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else { return (out, false) };
        let Ok(list) = manager.GetSessionEnumerator() else { return (out, false) };
        let count = list.GetCount().unwrap_or(0).min(256);
        for i in 0..count {
            let Ok(control) = list.GetSession(i) else { continue };
            let state = control.GetState().unwrap_or(AudioSessionStateExpired);
            if state == AudioSessionStateExpired {
                continue;
            }
            let Ok(c2) = control.cast::<IAudioSessionControl2>() else { continue };
            let pid = c2.GetProcessId().unwrap_or(0);
            let exe = exe_key(&apps_enum::process_image_path(pid).unwrap_or_default());
            if same_app(source, &exe) {
                if let Ok(m) = control.cast::<IAudioMeterInformation>() {
                    any_active |= state == AudioSessionStateActive || m.GetPeakValue().unwrap_or(0.0) > 0.0005;
                    out.push(m);
                }
            }
        }
    }
    (out, any_active)
}

struct TargetDevice {
    id: String,
    device: IMMDevice,
    /// Player's own session meters when matched; empty means whole-output fallback.
    sessions: Vec<IAudioMeterInformation>,
    /// Endpoint meter for peak fallback when loopback is unavailable and `sessions` is empty.
    endpoint_meter: Option<IAudioMeterInformation>,
}

fn push_unique_device(out: &mut Vec<(String, IMMDevice)>, dev: IMMDevice) {
    let id = device_id(&dev);
    if !id.is_empty() && !out.iter().any(|(existing, _)| *existing == id) {
        out.push((id, dev));
    }
}

/// Find the render endpoint playing `source`: check default multimedia/console first, then any active endpoint
/// (covers per-app Windows output routing), falling back to the active default output.
fn resolve_target(enumerator: &IMMDeviceEnumerator, source: &str) -> Option<TargetDevice> {
    if source.is_empty() {
        return None;
    }
    let mut candidates: Vec<(String, IMMDevice)> = Vec::new();
    unsafe {
        if let Ok(d) = enumerator.GetDefaultAudioEndpoint(eRender, eMultimedia) {
            push_unique_device(&mut candidates, d);
        }
        if let Ok(d) = enumerator.GetDefaultAudioEndpoint(eRender, eConsole) {
            push_unique_device(&mut candidates, d);
        }
    }

    // Fast path: most players sit on the default endpoint, avoiding full device enumeration.
    let mut inactive_match: Option<(String, IMMDevice, Vec<IAudioMeterInformation>)> = None;
    for (id, dev) in &candidates {
        let (sessions, active) = device_app_sessions(dev, source);
        if active {
            return Some(TargetDevice { id: id.clone(), device: dev.clone(), sessions, endpoint_meter: None });
        }
        if !sessions.is_empty() && inactive_match.is_none() {
            inactive_match = Some((id.clone(), dev.clone(), sessions));
        }
    }

    let default_count = candidates.len();
    unsafe {
        if let Ok(list) = enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) {
            let count = list.GetCount().unwrap_or(0).min(64);
            for i in 0..count {
                if let Ok(dev) = list.Item(i) {
                    push_unique_device(&mut candidates, dev);
                }
            }
        }
    }

    for (id, dev) in candidates.iter().skip(default_count) {
        let (sessions, active) = device_app_sessions(dev, source);
        if active {
            return Some(TargetDevice { id: id.clone(), device: dev.clone(), sessions, endpoint_meter: None });
        }
        if !sessions.is_empty() && inactive_match.is_none() {
            inactive_match = Some((id.clone(), dev.clone(), sessions));
        }
    }

    // No active session matched by exe: prefer a non-default device that is actually playing over a silent default,
    // else keep an inactive matched session or the default render output.
    if let Some((id, dev)) = candidates.first() {
        if endpoint_peak(dev) > 0.001 {
            let endpoint_meter = unsafe { dev.Activate::<IAudioMeterInformation>(CLSCTX_ALL, None).ok() };
            return Some(TargetDevice { id: id.clone(), device: dev.clone(), sessions: Vec::new(), endpoint_meter });
        }
    }
    for (id, dev) in candidates.iter().skip(1) {
        if endpoint_peak(dev) > 0.001 {
            let endpoint_meter = unsafe { dev.Activate::<IAudioMeterInformation>(CLSCTX_ALL, None).ok() };
            return Some(TargetDevice { id: id.clone(), device: dev.clone(), sessions: Vec::new(), endpoint_meter });
        }
    }
    if let Some((id, dev, sessions)) = inactive_match {
        return Some(TargetDevice { id, device: dev, sessions, endpoint_meter: None });
    }
    let (id, dev) = candidates.into_iter().next()?;
    let endpoint_meter = unsafe { dev.Activate::<IAudioMeterInformation>(CLSCTX_ALL, None).ok() };
    Some(TargetDevice { id, device: dev, sessions: Vec::new(), endpoint_meter })
}

struct MixFormat(*mut WAVEFORMATEX);

impl Drop for MixFormat {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CoTaskMemFree(Some(self.0 as *const core::ffi::c_void)) };
        }
    }
}

fn parse_mix_format(pwfx: *const WAVEFORMATEX) -> Option<CaptureFormat> {
    if pwfx.is_null() {
        return None;
    }
    let wf = unsafe { ptr::read_unaligned(pwfx) };
    let sample_rate = wf.nSamplesPerSec;
    let channels = wf.nChannels as usize;
    let tag = wf.wFormatTag;
    let bits = wf.wBitsPerSample;
    let cb_size = wf.cbSize;
    if !(8_000..=384_000).contains(&sample_rate) || channels == 0 || channels > 32 {
        return None;
    }
    let kind = match tag {
        t if t == WAVE_FORMAT_PCM as u16 => match bits {
            16 => SampleKind::I16,
            24 => SampleKind::I24,
            32 => SampleKind::I32,
            _ => return None,
        },
        WAVE_FORMAT_IEEE_FLOAT if bits == 32 => SampleKind::F32,
        WAVE_FORMAT_EXTENSIBLE if cb_size >= 22 => {
            let ext = unsafe { ptr::read_unaligned(pwfx as *const WAVEFORMATEXTENSIBLE) };
            let sub = ext.SubFormat;
            if sub == SUBTYPE_IEEE_FLOAT && bits == 32 {
                SampleKind::F32
            } else if sub == SUBTYPE_PCM {
                match bits {
                    16 => SampleKind::I16,
                    24 => SampleKind::I24,
                    32 => SampleKind::I32,
                    _ => return None,
                }
            } else {
                return None;
            }
        }
        _ => return None,
    };
    let bytes_per_sample = (bits / 8) as usize;
    let frame_stride = wf.nBlockAlign as usize;
    if bytes_per_sample == 0 || frame_stride < channels.checked_mul(bytes_per_sample)? {
        return None;
    }
    Some(CaptureFormat { sample_rate, channels, frame_stride, kind })
}

struct Loopback {
    device_id: String,
    client: IAudioClient,
    capture: IAudioCaptureClient,
    format: CaptureFormat,
}

impl Drop for Loopback {
    fn drop(&mut self) {
        unsafe {
            let _ = self.client.Stop();
        }
    }
}

impl Loopback {
    fn open(device: &IMMDevice, device_id: String) -> Option<Self> {
        unsafe {
            let client: IAudioClient = device.Activate(CLSCTX_ALL, None).ok()?;
            let mix = MixFormat(client.GetMixFormat().ok()?);
            let format = parse_mix_format(mix.0)?;
            // 100 ms shared-mode loopback buffer (100-ns units); periodicity must be 0 in shared mode.
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK, 1_000_000, 0, mix.0, None).ok()?;
            let capture: IAudioCaptureClient = client.GetService().ok()?;
            client.Start().ok()?;
            Some(Self { device_id, client, capture, format })
        }
    }

    /// Drain queued loopback packets into `detector`. When `gated_silent`, drains without feeding other apps' audio.
    fn drain(&self, detector: &mut BeatDetector, gated_silent: bool) -> Result<bool, ()> {
        let mut got_frames = false;
        for _ in 0..32 {
            let next = unsafe { self.capture.GetNextPacketSize() }.map_err(|_| ())?;
            if next == 0 {
                break;
            }
            let mut data = ptr::null_mut();
            let mut frames = 0u32;
            let mut flags = 0u32;
            unsafe { self.capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None) }.map_err(|_| ())?;
            if frames > 0 {
                got_frames = true;
                let silent = gated_silent || data.is_null() || (flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0;
                if silent {
                    detector.push_silence(frames as usize);
                } else if let Some(len) = (frames as usize).checked_mul(self.format.frame_stride) {
                    let bytes = unsafe { std::slice::from_raw_parts(data, len) };
                    detector.push_bytes(bytes, frames as usize, self.format);
                }
            }
            unsafe { self.capture.ReleaseBuffer(frames) }.map_err(|_| ())?;
            if frames == 0 {
                break;
            }
        }
        Ok(got_frames)
    }
}

fn run() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let enumerator: Option<IMMDeviceEnumerator> = unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok() };
    let Some(enumerator) = enumerator else {
        return;
    };

    let mut key = String::new();
    let mut target: Option<TargetDevice> = None;
    let mut loopback: Option<Loopback> = None;
    let mut detector = BeatDetector::new(48_000);
    let mut fallback = PeakBeatDetector::new();
    let mut fresh = Instant::now();
    let mut last_tick = Instant::now();
    let mut last_app_sound = Instant::now();
    let mut next_loopback_retry = Instant::now();

    loop {
        let idle = now_ms().saturating_sub(ASKED.load(Ordering::Relaxed)) > 1000;
        if idle {
            if loopback.is_some() || target.is_some() {
                loopback = None;
                target = None;
                detector.reset();
                fallback.reset();
            }
            LEVEL.store(0, Ordering::Relaxed);
            std::thread::sleep(Duration::from_millis(250));
            last_tick = Instant::now();
            continue;
        }

        let source_changed = {
            let source = SOURCE.lock();
            if *source != key {
                key.clone_from(&source);
                true
            } else {
                false
            }
        };

        if key.is_empty() {
            if loopback.is_some() || target.is_some() {
                loopback = None;
                target = None;
                detector.reset();
                fallback.reset();
            }
            LEVEL.store(0, Ordering::Relaxed);
            std::thread::sleep(Duration::from_millis(120));
            last_tick = Instant::now();
            continue;
        }

        if source_changed {
            detector.reset();
            fallback.reset();
            last_app_sound = Instant::now();
        }

        let need_refresh = source_changed || fresh.elapsed() > Duration::from_secs(1);
        if need_refresh {
            let prev_id = target.as_ref().map(|t| t.id.clone());
            target = resolve_target(&enumerator, &key);
            fresh = Instant::now();
            if let Some(t) = &target {
                let same_dev = loopback.as_ref().is_some_and(|l| l.device_id == t.id);
                if !same_dev {
                    loopback = None;
                    if prev_id.as_deref() != Some(t.id.as_str()) {
                        next_loopback_retry = Instant::now();
                    }
                }
            } else {
                loopback = None;
            }
        }

        if loopback.is_none() && Instant::now() >= next_loopback_retry {
            if let Some(t) = &target {
                if let Some(lb) = Loopback::open(&t.device, t.id.clone()) {
                    if detector.sample_rate != lb.format.sample_rate {
                        detector = BeatDetector::new(lb.format.sample_rate);
                    } else {
                        detector.reset();
                    }
                    loopback = Some(lb);
                } else {
                    next_loopback_retry = Instant::now() + Duration::from_secs(3);
                }
            }
        }

        let dt = last_tick.elapsed().as_secs_f32();
        last_tick = Instant::now();

        let gated_silent = if let Some(t) = &target {
            if !t.sessions.is_empty() {
                if peak_of(&t.sessions) > 0.0005 {
                    last_app_sound = Instant::now();
                }
                last_app_sound.elapsed() > Duration::from_millis(180)
            } else {
                false
            }
        } else {
            true
        };

        let out = if let Some(lb) = &loopback {
            match lb.drain(&mut detector, gated_silent) {
                Ok(got_frames) => {
                    if !got_frames {
                        detector.advance_silence(dt);
                    }
                    if gated_silent { 0.0 } else { detector.level() }
                }
                Err(()) => {
                    loopback = None;
                    target = None;
                    next_loopback_retry = Instant::now();
                    0.0
                }
            }
        } else if let Some(t) = &target {
            let p = if !t.sessions.is_empty() {
                peak_of(&t.sessions)
            } else {
                t.endpoint_meter.as_ref().and_then(|m| unsafe { m.GetPeakValue() }.ok()).unwrap_or(0.0).clamp(0.0, 1.0)
            };
            fallback.step(p, dt)
        } else {
            0.0
        };

        LEVEL.store(out.to_bits(), Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_player_matches_its_own_sessions_only() {
        assert_eq!(exe_key(r"C:\Program Files\Spotify\Spotify.exe"), "spotify");
        assert_eq!(exe_key("Microsoft.ZuneMusic_8wekyb3d8bbwe!Microsoft.ZuneMusic"), "microsoft.zunemusic");
        assert!(same_app("com.hkamori.liner", "liner"));
        assert!(same_app("chrome", "chrome"));
        assert!(!same_app("spotify", "discord"));
        assert!(!same_app("spotify", ""));
    }

    fn run_track(fs: u32, seconds: f32, mut synth: impl FnMut(f64) -> f64) -> Vec<f32> {
        let mut d = BeatDetector::new(fs);
        let hop = (fs / 100) as usize;
        let total = (seconds * fs as f32) as usize;
        let mut levels = Vec::with_capacity(total / hop + 1);
        for i in 0..total {
            d.push_sample(synth(i as f64 / fs as f64));
            if (i + 1) % hop == 0 {
                levels.push(d.level());
            }
        }
        levels
    }

    #[test]
    fn compressed_loud_track_still_tracks_kick_beats() {
        // Brickwall-limited track: loud continuous synth + vocal bed with 120 BPM kicks (every 0.5 s).
        // Broadband peak stays pinned at ~0.95 everywhere, yet the bass band must clearly separate beats from valleys.
        let levels = run_track(48_000, 4.0, |t| {
            let bed = 0.52 * (TAU * 440.0 * t).sin() + 0.36 * (TAU * 1320.0 * t).sin() + 0.14 * (TAU * 2600.0 * t).sin();
            let bt = t % 0.5;
            let kick = if bt < 0.14 {
                let env = (-bt / 0.045).exp();
                let phase = TAU * (55.0 * bt + 65.0 * 0.03 * (1.0 - (-bt / 0.03).exp()));
                0.75 * env * phase.sin()
            } else {
                0.0
            };
            (bed + kick).clamp(-0.95, 0.95)
        });
        // Check settled beats at 2.0 s, 2.5 s, 3.0 s, 3.5 s (100 frames/s).
        for beat_idx in [200usize, 250, 300, 350] {
            let peak = levels[beat_idx..beat_idx + 14].iter().copied().fold(0.0f32, f32::max);
            let valley = levels[beat_idx + 38..beat_idx + 49].iter().copied().fold(f32::INFINITY, f32::min);
            assert!(peak > 0.75, "missed kick at {beat_idx}: peak={peak:.3}, valley={valley:.3}");
            assert!(peak - valley > 0.30, "no pulse contrast at {beat_idx}: peak={peak:.3}, valley={valley:.3}");
        }
    }

    #[test]
    fn compressed_track_with_sub_drone_and_fast_bpm_stays_synced() {
        // 174 BPM DnB-style kick (~345 ms period) layered over a continuous 55 Hz sub-bass + loud mids, brickwall-limited.
        let period = 60.0 / 174.0;
        let levels = run_track(48_000, 4.0, |t| {
            let drone = 0.22 * (TAU * 55.0 * t).sin() + 0.45 * (TAU * 660.0 * t).sin();
            let bt = t % period;
            let kick = if bt < 0.10 { 0.65 * (-bt / 0.035).exp() * (TAU * 85.0 * bt).sin() } else { 0.0 };
            (drone + kick).clamp(-0.95, 0.95)
        });
        for k in 6..10 {
            let beat_idx = (k as f64 * period * 100.0).round() as usize;
            let peak = levels[beat_idx..beat_idx + 12].iter().copied().fold(0.0f32, f32::max);
            let valley = levels[beat_idx + 24..beat_idx + 34].iter().copied().fold(f32::INFINITY, f32::min);
            assert!(peak > 0.70, "missed fast kick #{k}: peak={peak:.3}, valley={valley:.3}");
            assert!(peak - valley > 0.18, "no fast-bpm pulse contrast #{k}: peak={peak:.3}, valley={valley:.3}");
        }
    }

    #[test]
    fn quiet_track_reacts_like_a_loud_one() {
        let levels = run_track(48_000, 3.5, |t| {
            let bt = t % 0.5;
            let kick = if bt < 0.12 { 0.06 * (-bt / 0.04).exp() * (TAU * 65.0 * bt).sin() } else { 0.0 };
            let pad = 0.02 * (TAU * 330.0 * t).sin();
            kick + pad
        });
        let peak = levels[200..215].iter().copied().fold(0.0f32, f32::max);
        let valley = levels[238..249].iter().copied().fold(f32::INFINITY, f32::min);
        assert!(peak > 0.70 && peak - valley > 0.30, "quiet peak={peak:.3}, valley={valley:.3}");
    }

    #[test]
    fn bassless_acoustic_track_detects_mid_beats() {
        // No sub-150 Hz energy: rhythmic snare/chord hits at 280 Hz + 900 Hz over soft pad.
        let levels = run_track(48_000, 3.5, |t| {
            let bt = t % 0.5;
            let hit = if bt < 0.10 {
                (-bt / 0.03).exp() * (0.45 * (TAU * 280.0 * bt).sin() + 0.30 * (TAU * 900.0 * bt).sin())
            } else {
                0.0
            };
            hit + 0.08 * (TAU * 520.0 * t).sin()
        });
        let peak = levels[200..215].iter().copied().fold(0.0f32, f32::max);
        let valley = levels[238..249].iter().copied().fold(f32::INFINITY, f32::min);
        assert!(peak > 0.65 && peak - valley > 0.25, "mid peak={peak:.3}, valley={valley:.3}");
    }

    #[test]
    fn constant_tones_noise_and_silence_stay_calm() {
        // Steady 45 Hz bass sine (tests half-cycle ripple rejection) and steady 440 Hz tone hold a calm body without fake pulses.
        let low_tone = run_track(48_000, 3.0, |t| 0.7 * (TAU * 45.0 * t).sin());
        let mid_tone = run_track(48_000, 3.0, |t| 0.7 * (TAU * 440.0 * t).sin());
        let silent = run_track(48_000, 1.0, |_| 0.0);
        let mut seed = 0x1234_5678u32;
        let noise = run_track(48_000, 3.0, |_| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            ((seed as f64 / u32::MAX as f64) * 2.0 - 1.0) * 0.4
        });

        let tail_span = |xs: &[f32]| {
            let lo = xs[150..].iter().copied().fold(f32::INFINITY, f32::min);
            let hi = xs[150..].iter().copied().fold(0.0f32, f32::max);
            (lo, hi, hi - lo)
        };
        let (_, hi_low, span_low) = tail_span(&low_tone);
        let (_, hi_mid, span_mid) = tail_span(&mid_tone);
        let (_, hi_noise, span_noise) = tail_span(&noise);
        assert!(hi_low < 0.35 && span_low < 0.04, "45 Hz tone pumped: hi={hi_low:.3}, span={span_low:.3}");
        assert!(hi_mid < 0.35 && span_mid < 0.04, "440 Hz tone pumped: hi={hi_mid:.3}, span={span_mid:.3}");
        assert!(hi_noise < 0.45 && span_noise < 0.14, "steady noise pumped: hi={hi_noise:.3}, span={span_noise:.3}");
        assert_eq!(silent.iter().copied().fold(0.0f32, f32::max), 0.0);
    }

    #[test]
    fn silence_gap_decays_cleanly_to_zero() {
        let mut d = BeatDetector::new(48_000);
        for i in 0..96_000 {
            let t = i as f64 / 48_000.0;
            let bt = t % 0.5;
            let x = if bt < 0.1 { 0.8 * (-bt / 0.04).exp() * (TAU * 70.0 * bt).sin() } else { 0.0 };
            d.push_sample(x);
        }
        // Trigger a fresh beat, then simulate loopback emitting zero packets across 1 second.
        for i in 0..2400 {
            let t = i as f64 / 48_000.0;
            d.push_sample(0.85 * (-t / 0.04).exp() * (TAU * 70.0 * t).sin());
        }
        assert!(d.level() > 0.2, "expected active beat before silence: {}", d.level());
        for _ in 0..100 {
            d.advance_silence(0.01);
        }
        assert!(d.level() < 0.001, "expected decay to zero: {}", d.level());
    }

    #[test]
    fn pcm_decoders_handle_formats_and_non_finite_floats() {
        let f32_bytes: Vec<u8> = [0.5f32, -0.25f32].into_iter().flat_map(f32::to_le_bytes).collect();
        assert!((decode_mono(&f32_bytes, 2, SampleKind::F32) - 0.125).abs() < 1e-6);

        let nan_bytes: Vec<u8> = [f32::NAN, 0.5f32].into_iter().flat_map(f32::to_le_bytes).collect();
        assert!((decode_mono(&nan_bytes, 2, SampleKind::F32) - 0.25).abs() < 1e-6);

        let i16_bytes: Vec<u8> = [16384i16, 16384i16].into_iter().flat_map(i16::to_le_bytes).collect();
        assert!((decode_mono(&i16_bytes, 2, SampleKind::I16) - 0.5).abs() < 1e-4);

        // 24-bit signed +0x400000 = +0.5, -0x400000 = -0.5 -> mono 0.0
        let i24_bytes = [0x00u8, 0x00, 0x40, 0x00, 0x00, 0xC0];
        assert!(decode_mono(&i24_bytes, 2, SampleKind::I24).abs() < 1e-6);

        let i32_bytes: Vec<u8> = [1_073_741_824i32].into_iter().flat_map(i32::to_le_bytes).collect();
        assert!((decode_mono(&i32_bytes, 1, SampleKind::I32) - 0.5).abs() < 1e-6);
    }

    #[test]
    fn parse_mix_format_accepts_float_pcm_and_extensible_and_rejects_invalid() {
        assert!(parse_mix_format(ptr::null()).is_none());

        let pcm16 = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: 2,
            nSamplesPerSec: 44_100,
            nAvgBytesPerSec: 176_400,
            nBlockAlign: 4,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        assert_eq!(
            parse_mix_format(&pcm16),
            Some(CaptureFormat { sample_rate: 44_100, channels: 2, frame_stride: 4, kind: SampleKind::I16 })
        );

        let mut ext = WAVEFORMATEXTENSIBLE::default();
        ext.Format = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_EXTENSIBLE,
            nChannels: 6,
            nSamplesPerSec: 48_000,
            nAvgBytesPerSec: 1_152_000,
            nBlockAlign: 24,
            wBitsPerSample: 32,
            cbSize: 22,
        };
        ext.SubFormat = SUBTYPE_IEEE_FLOAT;
        assert_eq!(
            parse_mix_format(ptr::addr_of!(ext).cast()),
            Some(CaptureFormat { sample_rate: 48_000, channels: 6, frame_stride: 24, kind: SampleKind::F32 })
        );

        let bad_rate = WAVEFORMATEX { nSamplesPerSec: 0, ..pcm16 };
        assert!(parse_mix_format(&bad_rate).is_none());
        let bad_stride = WAVEFORMATEX { nBlockAlign: 2, ..pcm16 };
        assert!(parse_mix_format(&bad_stride).is_none());
    }

    #[test]
    fn peak_fallback_separates_beats_from_flat_level() {
        let mut p = PeakBeatDetector::new();
        let mut flat = 0.0f32;
        for i in 0..300 {
            let v = p.step(0.85, 0.01);
            if i > 100 {
                flat = flat.max(v);
            }
        }
        assert!(flat < 0.35, "flat peak should settle at calm body: {flat:.3}");

        p.reset();
        let mut beat_peak = 0.0f32;
        let mut beat_valley = f32::INFINITY;
        for i in 0..350 {
            let phase = i % 50;
            let raw = if phase < 6 { 0.95 } else { 0.55 };
            let v = p.step(raw, 0.01);
            if (200..212).contains(&i) {
                beat_peak = beat_peak.max(v);
            }
            if (238..249).contains(&i) {
                beat_valley = beat_valley.min(v);
            }
        }
        assert!(beat_peak > 0.70 && beat_peak - beat_valley > 0.25, "fallback peak={beat_peak:.3}, valley={beat_valley:.3}");
    }
}

#[cfg(test)]
mod live {
    /// Leak check: `cargo test -p lucent-core --lib live_meter_leak -- --ignored --nocapture`, memory watched outside.
    #[test]
    #[ignore]
    fn live_meter_leak() {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
        }
        let e: super::IMMDeviceEnumerator = unsafe { super::CoCreateInstance(&super::MMDeviceEnumerator, None, super::CLSCTX_ALL) }.expect("enumerator");
        let t = std::time::Instant::now();
        for i in 0..3000 {
            let n = super::resolve_target(&e, "liner").map_or(0, |t| t.sessions.len());
            if i % 500 == 0 {
                println!("{i} {n} {:?}", t.elapsed());
            }
        }
        std::thread::sleep(std::time::Duration::from_secs(3));
    }

    /// Hand check with music playing: `cargo test -p lucent-core --lib live_meter -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_meter() {
        for app in ["liner", "msedge", "chrome", "spotify"] {
            let mut peak = 0f32;
            for _ in 0..40 {
                peak = peak.max(super::level(app));
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            println!("{app}: peak {peak:.3}");
        }
    }
}
