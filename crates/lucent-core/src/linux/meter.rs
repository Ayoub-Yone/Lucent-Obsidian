//! How loud the playing app is now, for the visualizer: its own stream, listened to only while somebody asks.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use parking_lot::Mutex;

static LEVEL: AtomicU32 = AtomicU32::new(0);
static SOURCE: Mutex<String> = Mutex::new(String::new());
static STARTED: AtomicBool = AtomicBool::new(false);
static ASKED: AtomicU64 = AtomicU64::new(0);

fn now_ms() -> u64 {
    static T0: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    T0.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// An app path, AUMID or exe name -> lower-case exe name without `.exe`.
pub fn exe_key(name: &str) -> String {
    let base = name.rsplit('!').next().unwrap_or(name);
    let base = base.rsplit(['\\', '/']).next().unwrap_or(base).to_lowercase();
    base.strip_suffix(".exe").map(str::to_string).unwrap_or(base)
}

/// The SMTC source and a mixer exe are the same app: equal keys, or a reverse-domain AUMID ending in the exe's name
/// (Liner reports « com.hkamori.liner », its session is « liner.exe »).
pub fn same_app(source: &str, exe: &str) -> bool {
    !exe.is_empty() && (source == exe || source.rsplit('.').next() == Some(exe))
}

/// The playing app's peak level now, 0..1 (`source`: its `exe_key`, empty = silent). Starts the sampler on first use.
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

fn run() {
    loop {
        let source = SOURCE.lock().clone();
        let wanted = || now_ms().saturating_sub(ASKED.load(Ordering::Relaxed)) < 1000 && *SOURCE.lock() == source;
        let quiet = || LEVEL.store(0, Ordering::Relaxed);
        if source.is_empty() || !wanted() {
            quiet();
            std::thread::sleep(Duration::from_millis(100));
            continue;
        }
        let stream = super::audio::streams().into_iter().find(|s| !s.3["corked"].as_bool().unwrap_or(false) && (same_app(&source, &exe_key(&s.2)) || same_app(&source, &exe_key(super::sound::prop(&s.3, "application.name")))));
        let Some(mut r) = stream.and_then(|s| super::sound::Recorder::start(None, Some(s.0), 8000, 20).ok()) else {
            quiet();
            std::thread::sleep(Duration::from_millis(1000));
            continue;
        };
        let mut buf = Vec::new();
        let mut looked = Instant::now();
        while wanted() && r.read(&mut buf, 160).is_some() {
            let peak = buf.iter().map(|s| s.unsigned_abs()).max().unwrap_or(0);
            LEVEL.store((f32::from(peak) / 32768.0).to_bits(), Ordering::Relaxed);
            // A player that opens a new stream leaves this one silent.
            if peak > 0 {
                looked = Instant::now();
            } else if looked.elapsed() > Duration::from_secs(3) {
                break;
            }
        }
        quiet();
    }
}
