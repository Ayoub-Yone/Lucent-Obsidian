//! Lucent's own sounds (`win32/sfx.rs`), played through PulseAudio.

use std::process::Child;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{OnceLock, mpsc};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sfx {
    Hover,
    /// The Alt+Tab card moved to another window.
    Step,
    /// A bar icon pressed.
    Press,
    /// A button or row clicked in a card or window.
    Tap,
    /// A volume or slider, 0..=100: the note follows it.
    Level(u8),
    /// A switch turned on / off.
    On,
    Off,
    /// A menu, card or window opened / closed.
    Open,
    Close,
    /// An app that was not open at all is started. It has its own switch: heard with « Sons de Lucent » off too.
    Launch,
    /// A notification card.
    Notify,
}

impl Sfx {
    /// Of two sounds at once the higher is heard.
    pub fn rank(self) -> u8 {
        match self {
            Sfx::Hover => 0,
            Sfx::Step | Sfx::Press | Sfx::Tap => 1,
            Sfx::Level(_) => 2,
            Sfx::On | Sfx::Off => 3,
            Sfx::Open | Sfx::Close => 4,
            Sfx::Launch | Sfx::Notify => 5,
        }
    }

    /// Too soon after the last sound: fast sweeps and spins must not rattle, and a click is one sound (press, then tap).
    fn crowds(self, last: Sfx, since: Duration) -> bool {
        let ms = match (last, self) {
            (Sfx::Press, Sfx::Tap) => 400,
            // A mode opens several apps in a row: one click.
            (Sfx::Launch, Sfx::Launch) => 400,
            (_, Sfx::Hover | Sfx::Step | Sfx::Level(_)) => 70,
            _ => 0,
        };
        since < Duration::from_millis(ms)
    }

    /// Its notes: Hz, start (s), peak, decay (s).
    fn notes(self) -> Vec<(f64, f64, f64, f64)> {
        const SCALE: [i32; 11] = [0, 2, 4, 7, 9, 12, 14, 16, 19, 21, 24];
        match self {
            Sfx::Hover => vec![(440.0, 0.0, 0.017, 0.022)],
            Sfx::Step => vec![(493.88, 0.0, 0.022, 0.028)],
            Sfx::Press => vec![(293.66, 0.0, 0.039, 0.03)],
            Sfx::Tap => vec![(369.99, 0.0, 0.031, 0.03)],
            Sfx::Level(v) => vec![(220.0 * 2f64.powf(SCALE[(v.min(100) / 10) as usize] as f64 / 12.0), 0.0, 0.028, 0.032)],
            Sfx::On => vec![(369.99, 0.0, 0.025, 0.04), (493.88, 0.06, 0.031, 0.06)],
            Sfx::Off => vec![(493.88, 0.0, 0.022, 0.04), (369.99, 0.06, 0.028, 0.05)],
            Sfx::Open => vec![(293.66, 0.0, 0.025, 0.07), (440.0, 0.06, 0.028, 0.09)],
            Sfx::Close => vec![(440.0, 0.0, 0.02, 0.05), (293.66, 0.06, 0.025, 0.07)],
            // The tap, then the body under it.
            Sfx::Launch => vec![(1174.66, 0.0, 0.035, 0.005), (587.33, 0.002, 0.06, 0.013)],
            Sfx::Notify => vec![(440.0, 0.0, 0.031, 0.12), (587.33, 0.11, 0.034, 0.16)],
        }
    }
}

const RATE: u32 = 44_100;
/// The attack (s): the note swells in instead of striking.
const ATTACK: f64 = 0.01;
/// The click's: short enough to be felt as one, still no jump.
const CLICK_ATTACK: f64 = 0.0025;
fn samples(s: Sfx) -> Vec<i16> {
    let notes = s.notes();
    let attack = if s == Sfx::Launch { CLICK_ATTACK } else { ATTACK };
    // Six decays: -52 dB, then a short fade to exact silence.
    let len = notes.iter().map(|n| n.1 + attack + 6.0 * n.3).fold(0.0, f64::max);
    (0..(len * RATE as f64) as usize)
        .map(|i| {
            let t = i as f64 / RATE as f64;
            let v: f64 = notes
                .iter()
                .filter(|n| t >= n.1)
                .map(|&(f, start, peak, tau)| {
                    let t = t - start;
                    // Almost a pure tone: one faint octave that dies first.
                    let ring: f64 = [(1.0, 1.0, 1.0), (2.0, 0.1, 0.4)].iter().map(|(r, a, d)| a * (-t / (tau * d)).exp() * (std::f64::consts::TAU * f * r * t).sin()).sum();
                    let rise = if t < attack { 0.5 - 0.5 * (std::f64::consts::PI * t / attack).cos() } else { 1.0 };
                    peak * rise * ring
                })
                .sum();
            (v * ((len - t) / 0.01).clamp(0.0, 1.0) * i16::MAX as f64) as i16
        })
        .collect()
}

fn now_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

static HUSH_UNTIL: AtomicU64 = AtomicU64::new(0);
static ON: AtomicBool = AtomicBool::new(false);
static LAUNCH_ON: AtomicBool = AtomicBool::new(false);
/// Lucent's own sounds stay out of the prayer chime.
pub fn hush(d: Duration) {
    HUSH_UNTIL.store(now_ms() + d.as_millis() as u64, Ordering::Relaxed);
}

/// The « Sons de Lucent » switch.
pub fn set_on(on: bool) {
    ON.store(on, Ordering::Relaxed);
}

/// The « Clic à l'ouverture d'une app » switch.
pub fn set_launch_on(on: bool) {
    LAUNCH_ON.store(on, Ordering::Relaxed);
}

fn heard(s: Sfx) -> bool {
    if s == Sfx::Launch { &LAUNCH_ON } else { &ON }.load(Ordering::Relaxed)
}

/// Play, if its switch is on, without ever holding the caller's thread (opening an audio device can take tens of ms).
pub fn play(s: Sfx) {
    if !heard(s) {
        return;
    }
    static TX: OnceLock<mpsc::Sender<Sfx>> = OnceLock::new();
    let tx = TX.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Sfx>();
        let _ = std::thread::Builder::new().name("lucent-sfx".into()).spawn(move || {
            let mut voices: Vec<Voice> = Vec::new();
            let mut last = (Sfx::Hover, Instant::now());
            loop {
                // Asleep when silent; while something rings, it is closed soon after it ends.
                let next = if voices.is_empty() { rx.recv().map_err(|_| mpsc::RecvTimeoutError::Disconnected) } else { rx.recv_timeout(Duration::from_millis(250)) };
                voices.retain(|v| !v.done());
                let mut s = match next {
                    Ok(s) => s,
                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                };
                // One gesture is one sound: a click that flips a switch or closes a window sends several.
                let until = Instant::now() + Duration::from_millis(15);
                while let Ok(n) = rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
                    if n.rank() >= s.rank() {
                        s = n;
                    }
                }
                if now_ms() < HUSH_UNTIL.load(Ordering::Relaxed) || s.crowds(last.0, last.1.elapsed()) || voices.len() >= 6 {
                    continue;
                }
                last = (s, Instant::now());
                voices.extend(Voice::start(s));
            }
        });
        tx
    });
    let _ = tx.send(s);
}

struct Voice(Child);

impl Voice {
    fn start(s: Sfx) -> Option<Voice> {
        super::sound::play(&samples(s), RATE).map(Voice)
    }

    fn done(&self) -> bool {
        // `Child::try_wait` wants it mutable; its process entry says the same.
        super::proc::stat(self.0.id()).is_none_or(|_| std::fs::read_to_string(format!("/proc/{}/stat", self.0.id())).is_ok_and(|s| s.contains(") Z ")))
    }
}

impl Drop for Voice {
    fn drop(&mut self) {
        let _ = self.0.wait();
    }
}
