//! Native Windows toasts and the prayer chime, with no UI toolkit (the Tauri app shows its native toasts through
//! tauri-plugin-notification and its chime through WebAudio; this is the same pair for the native app).

use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};

use crate::dock_sounds::{EXTERNAL_VOICES_PER_THEME, ORIGINAL_VOICE_COUNT, VOICE_COUNT, Voice};

use windows::core::{HSTRING, PCWSTR};
use windows::Data::Xml::Dom::XmlDocument;
use windows::UI::Notifications::{ToastNotification, ToastNotificationManager};
use windows::Win32::Media::Audio::{
    CALLBACK_NULL, HWAVEOUT, PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT, SND_NOSTOP,
    WAVE_FORMAT_PCM, WAVE_MAPPER, WAVEFORMATEX, WAVEHDR, waveOutClose, waveOutOpen,
    waveOutPrepareHeader, waveOutReset, waveOutUnprepareHeader, waveOutWrite,
};
use windows::core::PSTR;
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};

/// The app identifier the installer gives the Start menu shortcut.
const APP_ID: &str = "com.ayoubyone.lucent";
/// What tauri-plugin-notification falls back to for a build run from cargo's `target\`: Windows shows a toast only
/// for an AUMID some shortcut carries, and a dev build has none.
const POWERSHELL_APP_ID: &str = r"{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\WindowsPowerShell\v1.0\powershell.exe";

fn app_id() -> &'static str {
    let dev = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(|d| d.to_string_lossy().to_lowercase()))
        .is_some_and(|d| d.ends_with(r"target\debug") || d.ends_with(r"target\release"));
    if dev { POWERSHELL_APP_ID } else { APP_ID }
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&apos;")
}

/// The toast document: title + body, silent (the chime, when asked, is ours).
pub fn toast_xml(title: &str, body: &str) -> String {
    format!(
        r#"<toast><visual><binding template="ToastGeneric"><text>{}</text><text>{}</text></binding></visual><audio silent="true"/></toast>"#,
        escape(title),
        escape(body)
    )
}

/// Show a Windows notification (Action Center). Runs on its own short thread: WinRT wants an initialised apartment
/// and the caller may be the UI thread. Failures are logged, never fatal.
pub fn toast(title: &str, body: &str) {
    let xml = toast_xml(title, body);
    let _ = std::thread::Builder::new().name("lucent-toast".into()).spawn(move || {
        let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let shown = (|| -> windows::core::Result<()> {
            let doc = XmlDocument::new()?;
            doc.LoadXml(&HSTRING::from(xml))?;
            let notifier = ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(app_id()))?;
            notifier.Show(&ToastNotification::CreateToastNotification(&doc)?)
        })();
        if let Err(e) = shown {
            eprintln!("lucent: native toast failed: {e}");
        }
        if com.is_ok() {
            unsafe { CoUninitialize() };
        }
    });
}

const RATE: u32 = 22_050;

/// PrayerScheduler's chime as a 16-bit mono WAV: two sine tones (E5 then B5, 0.38 s apart), each rising to 0.1 in
/// 50 ms then decaying exponentially to 0.0001 at 1.8 s, cut at 1.9 s.
pub fn chime_wav() -> Vec<u8> {
    let tones = [(659.25f64, 0.0f64), (987.77, 0.38)];
    let n = ((0.38 + 1.9) * RATE as f64) as usize;
    let gain = |t: f64| {
        if !(0.0..1.9).contains(&t) {
            0.0
        } else if t < 0.05 {
            0.1 * t / 0.05
        } else if t < 1.8 {
            0.1 * 0.001f64.powf((t - 0.05) / 1.75)
        } else {
            0.0001
        }
    };
    mono_wav(n, |t| tones.iter().map(|(f, start)| gain(t - start) * (std::f64::consts::TAU * f * (t - start)).sin()).sum())
}

fn mono_wav(n: usize, mut sample: impl FnMut(f64) -> f64) -> Vec<u8> {
    let data_len = (n * 2) as u32;
    let mut wav = Vec::with_capacity(44 + n * 2);
    for part in [&b"RIFF"[..], &(36 + data_len).to_le_bytes(), b"WAVEfmt ", &16u32.to_le_bytes(), &1u16.to_le_bytes(), &1u16.to_le_bytes()] {
        wav.extend_from_slice(part);
    }
    wav.extend_from_slice(&RATE.to_le_bytes());
    wav.extend_from_slice(&(RATE * 2).to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_len.to_le_bytes());
    for i in 0..n {
        let t = i as f64 / RATE as f64;
        let v = sample(t);
        wav.extend_from_slice(&((v.clamp(-1.0, 1.0) * i16::MAX as f64) as i16).to_le_bytes());
    }
    wav
}

/// Play the chime without blocking (the WAV lives for the whole run: `SND_ASYNC` reads it while playing).
pub fn chime() {
    static WAV: OnceLock<Vec<u8>> = OnceLock::new();
    let wav = WAV.get_or_init(chime_wav);
    // No audio device: PlaySound fails quietly and the toasts are enough.
    let _ = unsafe { PlaySoundW(PCWSTR(wav.as_ptr().cast()), None, SND_MEMORY | SND_ASYNC | SND_NODEFAULT) };
}

#[derive(Clone, Copy)]
struct Tone {
    ms: f64,
    hz: f64,
    glide: f64,
    knock: f64,
    peak: f64,
}

const fn tone(ms: f64, hz: f64, glide: f64, knock: f64, peak: f64) -> Tone {
    Tone { ms, hz, glide, knock, peak }
}

const TONES: [Tone; ORIGINAL_VOICE_COUNT] = [
    // Glass, with a short bright overtone.
    tone(28., 1480., -420., 0.14, 0.23), tone(38., 1150., -540., 0.20, 0.43),
    tone(43., 980., -490., 0.06, 0.38), tone(66., 1450., 130., 0.04, 0.35),
    // Key switches and a dry spring.
    tone(22., 720., -210., 0.61, 0.29), tone(32., 920., -580., 0.68, 0.50),
    tone(35., 540., -180., 0.50, 0.45), tone(37., 850., 490., 0.57, 0.42),
    // Wood and bamboo, low body with a grainy attack.
    tone(26., 580., -140., 0.32, 0.27), tone(39., 500., -190., 0.32, 0.51),
    tone(48., 325., -140., 0.35, 0.48), tone(41., 715., -230., 0.33, 0.46),
    // Electronic chirps.
    tone(24., 1680., -520., 0.02, 0.25), tone(32., 1090., 230., 0.04, 0.41),
    tone(57., 1200., -780., 0.01, 0.37), tone(56., 670., 810., 0.01, 0.37),
    // Rounded, deliberately softer feedback.
    tone(32., 657., -160., 0.13, 0.23), tone(42., 820., 350., 0.0, 0.36),
    tone(60., 847., -270., 0.0, 0.33), tone(72., 1150., 155., 0.0, 0.31),
    // Short single pulses.
    tone(19., 1120., -60., 0.26, 0.25), tone(29., 890., -210., 0.19, 0.35),
    tone(43., 420., -95., 0.0, 0.35), tone(43., 1280., 25., 0.0, 0.32),
];

// SND and UI SFX files, ordered to match PRESETS. See assets/interaction-sounds/SOURCES.md.
// Motion themes use 44.1 kHz PCM, with four alternatives after each primary cue.
struct AudioTheme {
    cues: [&'static [u8]; EXTERNAL_VOICES_PER_THEME],
    motion: Option<[[&'static [u8]; 4]; 2]>,
}

macro_rules! clip {
    ($id:literal, $name:literal) => {
        include_bytes!(concat!("../../assets/interaction-sounds/", $id, "/", $name, ".wav"))
    };
}

macro_rules! sound_theme {
    ($id:literal) => {
        AudioTheme {
            cues: [
                clip!($id, "press"), clip!($id, "snap"), clip!($id, "hover"),
                clip!($id, "open"), clip!($id, "close"), clip!($id, "toggle-on"),
            ],
            motion: None,
        }
    };
    ($id:literal, motion) => {
        AudioTheme {
            motion: Some([
                [clip!($id, "snap-02"), clip!($id, "snap-03"), clip!($id, "snap-04"), clip!($id, "snap-05")],
                [clip!($id, "hover-02"), clip!($id, "hover-03"), clip!($id, "hover-04"), clip!($id, "hover-05")],
            ]),
            ..sound_theme!($id)
        }
    };
}

const AUDIO_THEMES: [AudioTheme; (VOICE_COUNT - ORIGINAL_VOICE_COUNT) / EXTERNAL_VOICES_PER_THEME] = [
    sound_theme!("uisfx-glass"),
    sound_theme!("uisfx-minimal"),
    sound_theme!("uisfx-studio"),
    sound_theme!("uisfx-soft"),
    sound_theme!("uisfx-mechanical"),
    sound_theme!("uisfx-organic"),
    sound_theme!("uisfx-arcade"),
    sound_theme!("uisfx-dreamy"),
    sound_theme!("uisfx-scifi"),
    sound_theme!("uisfx-rubber"),
    sound_theme!("uisfx-cinematic"),
    sound_theme!("uisfx-zen"),
    sound_theme!("lucent-air", motion),
    sound_theme!("lucent-liquid", motion),
    sound_theme!("lucent-haptic", motion),
    sound_theme!("lucent-crystal", motion),
    sound_theme!("lucent-orbit", motion),
];

const MOTION_RATE: u32 = 44_100;

fn external_cue(voice: Voice) -> Option<(usize, usize)> {
    let i = voice.index().checked_sub(ORIGINAL_VOICE_COUNT)?;
    Some((i / EXTERNAL_VOICES_PER_THEME, i % EXTERNAL_VOICES_PER_THEME))
}

fn scale_sample(sample: i16, volume: u8) -> i16 {
    (i32::from(sample) * i32::from(volume.min(100)) / 100) as i16
}

#[derive(Default)]
struct MotionOutput {
    lanes: Vec<MotionLane>,
    // Scroll and hover progress independently, even when switching themes.
    positions: [[usize; 2]; AUDIO_THEMES.len()],
}

impl MotionOutput {
    fn next_source(&mut self, theme: usize, cue: usize) -> &'static [u8] {
        let audio = &AUDIO_THEMES[theme];
        if let Some(motion) = &audio.motion && matches!(cue, 1 | 2) {
            let index = &mut self.positions[theme][cue - 1];
            let variants = &motion[cue - 1];
            let current = *index;
            *index = (current + 1) % (variants.len() + 1);
            if current != 0 {
                return variants[current - 1];
            }
        }
        audio.cues[cue]
    }

    fn play(&mut self, theme: usize, cue: usize, volume: u8) -> bool {
        let index = if let Some(index) = self.lanes.iter_mut().position(MotionLane::reclaim) {
            index
        } else {
            // Each lane plays one full clip. A scroll can start before the previous swipe has faded.
            if self.lanes.len() == 6 {
                return false;
            }
            let Some(lane) = MotionLane::open() else { return false };
            self.lanes.push(lane);
            self.lanes.len() - 1
        };
        let source = self.next_source(theme, cue);
        self.lanes[index].queue(&source[44..], volume)
    }
}

struct QueuedWave {
    header: Box<std::cell::UnsafeCell<WAVEHDR>>,
    _samples: Box<[i16]>,
}

struct MotionLane {
    device: HWAVEOUT,
    wave: Option<QueuedWave>,
}

impl MotionLane {
    const HEADER_SIZE: u32 = std::mem::size_of::<WAVEHDR>() as u32;

    fn open() -> Option<Self> {
        let format = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: 1,
            nSamplesPerSec: MOTION_RATE,
            nAvgBytesPerSec: MOTION_RATE * 2,
            nBlockAlign: 2,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        let mut device = HWAVEOUT::default();
        let status = unsafe { waveOutOpen(Some(&mut device), WAVE_MAPPER, &format, None, None, CALLBACK_NULL) };
        (status == 0).then(|| Self { device, wave: None })
    }

    fn reclaim(&mut self) -> bool {
        let Some(wave) = &self.wave else { return true };
        // WinMM refuses to unprepare a header while it is still in the playback queue.
        let status = unsafe { waveOutUnprepareHeader(self.device, wave.header.get(), Self::HEADER_SIZE) };
        if status == 0 {
            self.wave = None;
        }
        status == 0
    }

    fn queue(&mut self, pcm: &[u8], volume: u8) -> bool {
        let mut samples: Box<[i16]> = pcm.chunks_exact(2)
            .map(|bytes| scale_sample(i16::from_le_bytes([bytes[0], bytes[1]]), volume))
            .collect();
        let header = Box::new(std::cell::UnsafeCell::new(WAVEHDR {
            lpData: PSTR(samples.as_mut_ptr().cast()),
            dwBufferLength: pcm.len() as u32,
            ..WAVEHDR::default()
        }));
        let status = unsafe { waveOutPrepareHeader(self.device, header.get(), Self::HEADER_SIZE) };
        if status != 0 {
            return false;
        }
        let status = unsafe { waveOutWrite(self.device, header.get(), Self::HEADER_SIZE) };
        self.wave = Some(QueuedWave { header, _samples: samples });
        status == 0
    }
}

impl Drop for MotionLane {
    fn drop(&mut self) {
        let _ = unsafe { waveOutReset(self.device) };
        if !self.reclaim() {
            // If the driver still owns the buffer, keep its address valid until process exit.
            std::mem::forget(self.wave.take());
        }
        let _ = unsafe { waveOutClose(self.device) };
    }
}

thread_local! {
    static MOTION_OUTPUT: std::cell::RefCell<MotionOutput> = std::cell::RefCell::default();
}

fn dock_wav(voice: Voice, volume: u8) -> Vec<u8> {
    let i = voice.index();
    if let Some((theme, cue)) = external_cue(voice) {
        let source = AUDIO_THEMES[theme].cues[cue];
        let mut wave = source.to_vec();
        for sample in wave[44..].chunks_exact_mut(2) {
            let value = i16::from_le_bytes([sample[0], sample[1]]);
            let scaled = scale_sample(value, volume);
            sample.copy_from_slice(&scaled.to_le_bytes());
        }
        return wave;
    }
    let Tone { ms, hz, glide, knock, peak } = TONES[i];
    let seconds = ms / 1000.0;
    let amplitude = peak * f64::from(volume) / 100.0;
    let mut seed = (i as u32 + 1) * 37;
    mono_wav((RATE as f64 * seconds) as usize, |t| {
        let position = t / seconds;
        let phase = std::f64::consts::TAU * t * (hz + 0.5 * position * glide);
        let attack = (t / if i / 4 == 4 { 0.004 } else { 0.001 }).min(1.0);
        let decay = (1.0 - position).powi(3);
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let noise = f64::from(seed >> 16) / 32767.5 - 1.0;
        let transient = knock * (1.0 - position).powi(7);
        let overtone = match i / 4 {
            0 => 0.27 * (phase * 2.8).sin(),
            1 => 0.16 * (phase * 3.1).sin(),
            2 => 0.23 * (phase * 1.58).sin(),
            3 => 0.20 * (phase * 3.0).sin(),
            4 => 0.12 * (phase * 1.5).sin(),
            _ => 0.0,
        };
        amplitude * attack * decay * ((1.0 - knock * 0.45) * phase.sin() + overtone + transient * noise)
    })
}

/// Each lazily generated buffer lives for the process, as required for async PlaySound.
/// Motion themes can overlap full-length cues. Other themes leave sounds already playing untouched.
pub fn dock_sound(voice: Voice, volume: u8) {
    if volume == 0 || Voice::from_index(voice.index()).is_none() {
        return;
    }
    if let Some((theme, cue)) = external_cue(voice)
        && AUDIO_THEMES[theme].motion.is_some()
        && MOTION_OUTPUT.with_borrow_mut(|output| output.play(theme, cue, volume))
    {
        return;
    }
    type Waves = BTreeMap<(Voice, u8), Vec<u8>>;
    static WAVES: OnceLock<Mutex<Waves>> = OnceLock::new();
    let Ok(mut waves) = WAVES.get_or_init(Mutex::default).lock() else { return };
    let volume = volume.min(100);
    let wav = waves.entry((voice, volume)).or_insert_with(|| dock_wav(voice, volume));
    let _ = unsafe { PlaySoundW(PCWSTR(wav.as_ptr().cast()), None, SND_MEMORY | SND_ASYNC | SND_NODEFAULT | SND_NOSTOP) };
}

fn theme_preview_wav(cues: [(Voice, u8); 3]) -> Vec<u8> {
    let [(click, gain), rest @ ..] = cues;
    let mut wav = dock_wav(click, gain);
    let rate = u32::from_le_bytes(wav[24..28].try_into().unwrap()) as usize;
    let pause_bytes = rate * 18 / 100 * 2;
    for (voice, gain) in rest {
        wav.resize(wav.len() + pause_bytes, 0);
        wav.extend_from_slice(&dock_wav(voice, gain)[44..]);
    }
    let len = wav.len() as u32;
    wav[4..8].copy_from_slice(&(len - 8).to_le_bytes());
    wav[40..44].copy_from_slice(&(len - 44).to_le_bytes());
    wav
}

/// Keep the current preview alive until PlaySound accepts a new one.
pub fn preview_dock_theme(cues: [(Voice, u8); 3]) {
    if cues.iter().all(|&(_, gain)| gain == 0) {
        return;
    }
    static PREVIEW: Mutex<Option<Vec<u8>>> = Mutex::new(None);
    let Ok(mut current) = PREVIEW.lock() else { return };
    let next = theme_preview_wav(cues);
    let played = unsafe { PlaySoundW(PCWSTR(next.as_ptr().cast()), None, SND_MEMORY | SND_ASYNC | SND_NODEFAULT | SND_NOSTOP) };
    if played.as_bool() {
        *current = Some(next);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dock_library_has_distinct_samples_and_a_shared_gain() {
        let mut forms = std::collections::HashSet::new();
        for i in 0..VOICE_COUNT {
            let voice = Voice::from_index(i).unwrap();
            let loud = dock_wav(voice, 100);
            let quiet = dock_wav(voice, 40);
            let mute = dock_wav(voice, 0);
            assert_eq!(&loud[..4], b"RIFF");
            assert_eq!(loud.len(), quiet.len());
            let peak = |wave: &[u8]| wave[44..].chunks_exact(2)
                .map(|s| i16::from_le_bytes([s[0], s[1]]).unsigned_abs() as f64)
                .fold(0.0, f64::max);
            assert!(peak(&loud) > 1000.0);
            assert!((peak(&quiet) / peak(&loud) - 0.4).abs() < 0.001);
            assert_eq!(peak(&mute), 0.0);
            assert!(forms.insert(loud[44..].to_vec()));
        }
        assert_eq!(forms.len(), VOICE_COUNT);
    }

    #[test]
    fn motion_sound_themes_rotate_independently_and_keep_pcm_format() {
        let mut output = MotionOutput::default();
        let mut all = std::collections::HashSet::new();
        let mut count = 0;
        for (theme, audio) in AUDIO_THEMES.iter().enumerate() {
            if audio.motion.is_none() {
                continue;
            }
            count += 1;
            for cue in [0, 3, 4, 5] {
                assert!(all.insert(output.next_source(theme, cue)));
            }
            for cue in [1, 2] {
                for _ in 0..5 {
                    let sample = output.next_source(theme, cue);
                    assert!(all.insert(sample));
                }
                assert_eq!(output.next_source(theme, cue), audio.cues[cue]);
            }
        }
        assert_eq!(count, 5);
        assert_eq!(all.len(), 14 * count);
        for sample in all {
            assert_eq!(&sample[..4], b"RIFF");
            assert_eq!(&sample[20..24], &[1, 0, 1, 0]);
            assert_eq!(u32::from_le_bytes(sample[24..28].try_into().unwrap()), MOTION_RATE);
            assert_eq!(&sample[34..40], b"\x10\0data");
            assert_eq!(u32::from_le_bytes(sample[40..44].try_into().unwrap()) as usize + 44, sample.len());
        }
        let settings = crate::dock_sounds::DockSounds::default();
        let voice = settings.voice(crate::dock_sounds::Action::Click);
        assert_eq!(dock_wav(voice, 100), AUDIO_THEMES[0].cues[0]);
    }

    #[test]
    fn sound_theme_preview_plays_the_three_cues_in_order_with_pauses() {
        let mut settings = crate::dock_sounds::DockSounds::default();
        for (id, _, _) in crate::dock_sounds::PRESETS {
            settings.apply_preset(id);
            let cues = settings.preview();
            let wav = theme_preview_wav(cues);
            let rate = u32::from_le_bytes(wav[24..28].try_into().unwrap());
            let gap = rate as usize * 18 / 100 * 2;
            assert!(matches!(rate, RATE | MOTION_RATE));
            let mut start = 44;
            for (index, (voice, gain)) in cues.into_iter().enumerate() {
                if index > 0 {
                    assert!(wav[start..start + gap].iter().all(|&byte| byte == 0));
                    start += gap;
                }
                let part = dock_wav(voice, gain);
                assert_eq!(part[24..28], wav[24..28]);
                assert_eq!(&wav[start..start + part.len() - 44], &part[44..]);
                start += part.len() - 44;
            }
            assert_eq!(start, wav.len());
            assert_eq!(u32::from_le_bytes(wav[40..44].try_into().unwrap()) as usize, wav.len() - 44);
        }
    }

    #[test]
    fn the_toast_escapes_its_text() {
        let x = toast_xml("Fajr <5 min>", "Tom & \"Jerry\"");
        assert!(x.contains("<text>Fajr &lt;5 min&gt;</text>") && x.contains("Tom &amp; &quot;Jerry&quot;"));
    }

    #[test]
    fn the_chime_is_a_valid_two_tone_wav() {
        let w = chime_wav();
        assert_eq!(&w[..4], b"RIFF");
        assert_eq!(u32::from_le_bytes(w[4..8].try_into().unwrap()) as usize, w.len() - 8);
        let sample = |t: f64| i16::from_le_bytes(w[44 + 2 * (t * RATE as f64) as usize..][..2].try_into().unwrap());
        let peak = |from: f64, to: f64| ((from * RATE as f64) as usize..(to * RATE as f64) as usize).map(|i| sample(i as f64 / RATE as f64).unsigned_abs()).max().unwrap();
        assert!(peak(0.05, 0.1) > 2500, "first tone at full gain");
        assert!(peak(2.2, 2.27) < 50, "both tones decayed");
        assert_eq!(sample(0.0), 0);
    }
}
