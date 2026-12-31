//! Notifications sent by Lucent, and the prayer chime.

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
    wav_16(RATE, (0..n).map(|i| {
        let t = i as f64 / RATE as f64;
        tones.iter().map(|(f, start)| gain(t - start) * (std::f64::consts::TAU * f * (t - start)).sin()).sum()
    }))
}

/// A notification of the desktop.
pub fn toast(title: &str, body: &str) {
    let (title, body) = (title.to_string(), body.replace('&', "&amp;").replace('<', "&lt;"));
    std::thread::spawn(move || {
        let hints = std::collections::HashMap::from([("desktop-entry", zbus::zvariant::Value::from("lucent-obsidian"))]);
        let _ = super::bus::call(
            super::bus::session(),
            ("org.freedesktop.Notifications", "/org/freedesktop/Notifications", "org.freedesktop.Notifications"),
            "Notify",
            &("Lucent Obsidian", 0u32, "lucent-obsidian", title, body, Vec::<String>::new(), hints, -1i32),
        );
    });
}

pub fn chime() {
    let wav = chime_wav();
    // Past the 44 bytes of the header: 16-bit mono.
    let samples: Vec<i16> = wav[44..].chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect();
    super::sfx::hush(std::time::Duration::from_millis(samples.len() as u64 * 1000 / u64::from(RATE)));
    if let Some(mut c) = super::sound::play(&samples, RATE) {
        std::thread::spawn(move || c.wait());
    }
}

/// A 16-bit mono WAV file of `samples` (-1..1).
pub(super) fn wav_16(rate: u32, samples: impl ExactSizeIterator<Item = f64>) -> Vec<u8> {
    let n = samples.len();
    let data_len = (n * 2) as u32;
    let mut wav = Vec::with_capacity(44 + n * 2);
    for part in [&b"RIFF"[..], &(36 + data_len).to_le_bytes(), b"WAVEfmt ", &16u32.to_le_bytes(), &1u16.to_le_bytes(), &1u16.to_le_bytes()] {
        wav.extend_from_slice(part);
    }
    wav.extend_from_slice(&rate.to_le_bytes());
    wav.extend_from_slice(&(rate * 2).to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_len.to_le_bytes());
    for v in samples {
        wav.extend_from_slice(&((v.clamp(-1.0, 1.0) * i16::MAX as f64) as i16).to_le_bytes());
    }
    wav
}
