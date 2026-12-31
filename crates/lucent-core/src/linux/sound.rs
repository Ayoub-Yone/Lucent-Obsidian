//! PulseAudio's own tools (PipeWire answers them too): `pactl` for the settings, `pacat` / `parec` for the sound.

use std::io::{Read, Write};
use std::process::{Child, Command, Stdio};

use serde_json::Value;

pub fn pactl(args: &[&str]) -> Result<(), String> {
    let o = Command::new("pactl").args(args).stdin(Stdio::null()).output().map_err(|e| format!("pactl: {e}"))?;
    if o.status.success() { Ok(()) } else { Err(String::from_utf8_lossy(&o.stderr).trim().to_string()) }
}

/// `pactl list <kind>` as JSON.
pub fn list(kind: &str) -> Vec<Value> {
    let o = Command::new("pactl").args(["-f", "json", "list", kind]).stdin(Stdio::null()).stderr(Stdio::null()).output();
    o.ok().and_then(|o| serde_json::from_slice(&o.stdout).ok()).unwrap_or_default()
}

pub fn info() -> Value {
    let o = Command::new("pactl").args(["-f", "json", "info"]).stdin(Stdio::null()).stderr(Stdio::null()).output();
    o.ok().and_then(|o| serde_json::from_slice(&o.stdout).ok()).unwrap_or_default()
}

/// The mean of a stream's or device's channels, 0..1 (1 = 100 %).
pub fn volume_of(v: &Value) -> f32 {
    let all: Vec<f32> = v["volume"].as_object().into_iter().flatten().filter_map(|(_, c)| Some(c["value"].as_f64()? as f32 / 65536.0)).collect();
    if all.is_empty() { 0.0 } else { all.iter().sum::<f32>() / all.len() as f32 }
}

pub fn prop<'a>(v: &'a Value, key: &str) -> &'a str {
    v["properties"][key].as_str().unwrap_or_default()
}

/// Plays 16-bit mono samples, without waiting; the child ends with the sound.
pub fn play(samples: &[i16], rate: u32) -> Option<Child> {
    let mut c = Command::new("pacat")
        .args(["--playback", "--format=s16le", "--channels=1", "--latency-msec=30", "--client-name=Lucent Obsidian", "--property=media.role=event", &format!("--rate={rate}")])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
    let mut to = c.stdin.take()?;
    // A sound fits the pipe (64 KB) or not: never on the caller's thread.
    std::thread::spawn(move || to.write_all(&bytes));
    Some(c)
}

/// Records 16-bit mono samples until dropped.
pub struct Recorder {
    child: Child,
}

impl Recorder {
    /// `device`: a source, None = the default microphone. `stream`: one program's output instead.
    pub fn start(device: Option<&str>, stream: Option<u64>, rate: u32, latency_ms: u32) -> Result<Recorder, String> {
        let mut c = Command::new("parec");
        c.args(["--format=s16le", "--channels=1", "--client-name=Lucent Obsidian", &format!("--rate={rate}"), &format!("--latency-msec={latency_ms}")]);
        if let Some(d) = device {
            c.arg(format!("--device={d}"));
        }
        if let Some(s) = stream {
            c.arg(format!("--monitor-stream={s}"));
        }
        let child = c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().map_err(|e| format!("parec: {e}"))?;
        Ok(Recorder { child })
    }

    /// Waits for the next samples; None once the recording ended.
    pub fn read(&mut self, buf: &mut Vec<i16>, samples: usize) -> Option<()> {
        let mut raw = vec![0u8; samples * 2];
        self.child.stdout.as_mut()?.read_exact(&mut raw).ok()?;
        buf.clear();
        buf.extend(raw.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])));
        Some(())
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
