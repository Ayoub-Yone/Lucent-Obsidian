//! « Sons de Lucent »: short, soft notes for the bar and the windows, computed (no audio file), all in one key (D pentatonic).

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{OnceLock, mpsc};
use std::time::{Duration, Instant};

use windows::Win32::Media::Audio::{CALLBACK_NULL, HWAVEOUT, WAVE_FORMAT_PCM, WAVE_MAPPER, WAVEFORMATEX, WAVEHDR, WHDR_DONE, waveOutClose, waveOutOpen, waveOutPrepareHeader, waveOutUnprepareHeader, waveOutWrite};
use windows::core::PSTR;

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

/// One sound on its own output, which Windows mixes with the others: no sound ever cuts another short (a cut is a click).
struct Voice {
    out: HWAVEOUT,
    head: Box<WAVEHDR>,
    /// Read by the driver until `WHDR_DONE`.
    _data: Vec<i16>,
}

const HEAD: u32 = size_of::<WAVEHDR>() as u32;

impl Voice {
    /// None without an audio device.
    fn start(s: Sfx) -> Option<Voice> {
        let mut data = samples(s);
        let format = WAVEFORMATEX { wFormatTag: WAVE_FORMAT_PCM as u16, nChannels: 1, nSamplesPerSec: RATE, nAvgBytesPerSec: RATE * 2, nBlockAlign: 2, wBitsPerSample: 16, cbSize: 0 };
        let mut out = HWAVEOUT::default();
        if unsafe { waveOutOpen(Some(&mut out), WAVE_MAPPER, &format, None, None, CALLBACK_NULL) } != 0 {
            return None;
        }
        let head = Box::new(WAVEHDR { lpData: PSTR(data.as_mut_ptr().cast()), dwBufferLength: (data.len() * 2) as u32, ..Default::default() });
        let mut v = Voice { out, head, _data: data };
        let ok = unsafe { waveOutPrepareHeader(out, &mut *v.head, HEAD) == 0 && waveOutWrite(out, &mut *v.head, HEAD) == 0 };
        if !ok {
            v.head.dwFlags |= WHDR_DONE;
        }
        Some(v)
    }

    fn done(&self) -> bool {
        // The driver writes the flag from its own thread.
        unsafe { std::ptr::read_volatile(&raw const self.head.dwFlags) & WHDR_DONE != 0 }
    }
}

impl Drop for Voice {
    fn drop(&mut self) {
        unsafe {
            waveOutUnprepareHeader(self.out, &mut *self.head, HEAD);
            waveOutClose(self.out);
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn all() -> impl Iterator<Item = Sfx> {
        [Sfx::Hover, Sfx::Step, Sfx::Press, Sfx::Tap, Sfx::On, Sfx::Off, Sfx::Open, Sfx::Close, Sfx::Launch, Sfx::Notify].into_iter().chain((0..=10).map(|v| Sfx::Level(v * 10)))
    }

    #[test]
    fn every_sound_is_short_soft_and_clickless() {
        for s in all() {
            let x: Vec<i32> = samples(s).into_iter().map(i32::from).collect();
            let peak = x.iter().map(|v| v.abs()).max().unwrap();
            // The click is over in 80 ms: at the same peak as the notes it would hardly be heard.
            let loudest = if s == Sfx::Launch { 3000 } else { 1500 };
            assert!((200..loudest).contains(&peak), "{s:?}: peak {peak}");
            assert!(x.len() < RATE as usize * 6 / 5, "{s:?}: short");
            assert!(x[0] == 0 && x.last().unwrap().abs() < 4, "{s:?}: silent at both ends");
            let step = x.windows(2).map(|p| (p[1] - p[0]).abs()).max().unwrap();
            assert!(step * 6 < peak, "{s:?}: no jump ({step} of {peak})");
            // It swells: a tenth of its strength at most in the first 1.5 ms (the first version, 3 ms attack, reached half).
            assert!(s == Sfx::Launch || x[..66].iter().all(|v| v.abs() * 10 <= peak), "{s:?}: no strike");
        }
    }

    #[test]
    fn a_click_is_one_sound_and_a_sweep_does_not_rattle() {
        let ms = Duration::from_millis;
        assert!(Sfx::Tap.crowds(Sfx::Press, ms(120)));
        assert!(!Sfx::Tap.crowds(Sfx::Tap, ms(120)), "two quick clicks are two sounds");
        assert!(Sfx::Hover.crowds(Sfx::Hover, ms(30)) && !Sfx::Hover.crowds(Sfx::Hover, ms(90)));
        assert!(!Sfx::Open.crowds(Sfx::Press, ms(5)));
        assert!(!Sfx::Launch.crowds(Sfx::Press, ms(5)) && Sfx::Launch.crowds(Sfx::Launch, ms(100)));
    }

    #[test]
    fn the_opening_click_has_its_own_switch() {
        for (sounds, click) in [(false, true), (true, false)] {
            set_on(sounds);
            set_launch_on(click);
            assert_eq!((heard(Sfx::Tap), heard(Sfx::Launch)), (sounds, click));
        }
        set_on(false);
    }

    /// By ear: `cargo test -p lucent-core --lib live_sfx -- --ignored`; with LUCENT_WAV=<file> it writes them instead.
    #[test]
    #[ignore]
    fn live_sfx() {
        if let Ok(path) = std::env::var("LUCENT_WAV") {
            let mut x: Vec<f64> = Vec::new();
            for s in all() {
                x.extend(samples(s).into_iter().map(|v| v as f64 / i16::MAX as f64));
                x.extend(std::iter::repeat_n(0.0, RATE as usize * 2 / 5));
            }
            return std::fs::write(path, super::super::notify::wav_16(RATE, x.into_iter())).unwrap();
        }
        set_on(true);
        for s in all() {
            play(s);
            std::thread::sleep(Duration::from_millis(600));
        }
    }
}
