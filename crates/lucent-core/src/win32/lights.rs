//! The PC's lights (keyboard, case, strips): the colours they show, read from SignalRGB or Windows' own « Dynamic
//! Lighting », and the bar's colours sent to them through a SignalRGB effect Lucent installs when the user asks.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::time::Duration;

use windows::Win32::System::Registry::{HKEY_CURRENT_USER, REG_VALUE_TYPE, RRF_RT_REG_BINARY, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegGetValueW};
use windows::core::HSTRING;

const SIGNAL: &str = r"Software\WhirlwindFX\SignalRgb";
/// SignalRGB's local address for effects that listen (`onCanvasApiEvent`).
const EVENTS: ([u8; 4], u16) = ([127, 0, 0, 1], 16034);
pub const EFFECT: &str = "Lucent";
const EFFECT_PAGE: &str = include_str!("../../assets/lucent-lights.html");

pub type Rgb = [u8; 3];

fn read(key: &str, name: &str, kinds: windows::Win32::System::Registry::REG_ROUTINE_FLAGS) -> Option<Vec<u8>> {
    let (key, name) = (HSTRING::from(key), HSTRING::from(name));
    let mut buf = vec![0u8; 2048];
    let mut size = buf.len() as u32;
    let r = unsafe { RegGetValueW(HKEY_CURRENT_USER, &key, &name, kinds, None::<*mut REG_VALUE_TYPE>, Some(buf.as_mut_ptr() as *mut _), Some(&mut size)) };
    r.is_ok().then(|| {
        buf.truncate(size as usize);
        buf
    })
}

fn utf16(bytes: &[u8]) -> Vec<u16> {
    bytes.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect()
}

fn text(key: &str, name: &str) -> Option<String> {
    let s = String::from_utf16_lossy(&utf16(&read(key, name, RRF_RT_REG_SZ)?));
    let s = s.trim_end_matches('\0');
    (!s.is_empty()).then(|| s.to_string())
}

fn number(key: &str, name: &str) -> Option<u32> {
    read(key, name, RRF_RT_REG_DWORD).and_then(|b| Some(u32::from_le_bytes(b.get(..4)?.try_into().ok()?)))
}

/// A Qt colour as SignalRGB saves it: `@Variant(` + type 0x43 + spec, alpha and three 16-bit parts (Rgb, Hsv or Hsl). Pure.
fn qt_color(bytes: &[u8]) -> Option<Rgb> {
    let chars: Vec<u8> = utf16(bytes).into_iter().map(|c| c as u8).collect();
    let v = chars.strip_prefix(b"@Variant(")?;
    let part = |i: usize| Some(f32::from(u16::from_be_bytes([*v.get(5 + i * 2)?, *v.get(6 + i * 2)?])));
    if v.get(..4)? != [0, 0, 0, 0x43] {
        return None;
    }
    let (a, b, c) = (part(1)?, part(2)? / 65535.0, part(3)? / 65535.0);
    let rgb = match v.get(4)? {
        1 => [a / 65535.0, b, c],
        kind @ (2 | 4) => {
            let h = if a >= 36000.0 { 0.0 } else { a / 6000.0 };
            // (chroma, darkest part) of the hue at this saturation and value or lightness.
            let (chroma, low) = if *kind == 2 { (b * c, c - b * c) } else { let k = (1.0 - (2.0 * c - 1.0).abs()) * b; (k, c - k / 2.0) };
            [0.0, 4.0, 2.0].map(|n: f32| low + chroma * (((h + n).rem_euclid(6.0) - 3.0).abs() - 1.0).clamp(0.0, 1.0))
        }
        _ => return None,
    };
    Some(rgb.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8))
}

/// The colours the lights show now: those of SignalRGB's current effect (Lucent's own is not a source), else Windows' one.
pub fn colors() -> Vec<Rgb> {
    let selected = format!(r"{SIGNAL}\effects\selected");
    if let Some(id) = text(&selected, "id").filter(|_| effect().as_deref() != Some(EFFECT)) {
        let key = format!(r"{SIGNAL}\effects\{id}");
        let names = ["color", "color1", "color2", "color3", "frontColor", "mainColor", "primaryColor", "secondaryColor", "backColor", "backgroundColor"];
        let found: Vec<Rgb> = names.iter().filter_map(|n| qt_color(&read(&key, n, RRF_RT_REG_BINARY)?)).filter(|c| c.iter().any(|v| *v > 24)).take(2).collect();
        if !found.is_empty() {
            return found;
        }
    }
    let windows = r"Software\Microsoft\Lighting";
    match number(windows, "AmbientLightingEnabled") {
        Some(1) => ["Color", "Color2"].iter().filter_map(|n| number(windows, n)).map(|v| [v as u8, (v >> 8) as u8, (v >> 16) as u8]).take(1).collect(),
        _ => Vec::new(),
    }
}

/// The name of the effect SignalRGB shows (None: SignalRGB was never used here).
pub fn effect() -> Option<String> {
    text(&format!(r"{SIGNAL}\effects\selected"), "name")
}

/// Show the effect `name`, asking the running SignalRGB through its own launcher.
pub fn show(name: &str) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    let exe = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_default().join(r"VortxEngine\SignalRgbLauncher.exe");
    if !exe.is_file() {
        return Err("SignalRGB is not installed".into());
    }
    let url = format!("--url=effect/apply/{}?-silentlaunch-", percent(name));
    std::process::Command::new(exe).arg(url).creation_flags(0x0800_0000).spawn().map(drop).map_err(|e| e.to_string())
}

/// Put Lucent's effect where SignalRGB looks for the user's own.
pub fn install() -> Result<(), String> {
    let dir = PathBuf::from(text(SIGNAL, "UserDirectory").ok_or("SignalRGB is not installed")?).join("Effects");
    let file = dir.join(format!("{EFFECT}.html"));
    if std::fs::read_to_string(&file).is_ok_and(|now| now == EFFECT_PAGE) {
        return Ok(());
    }
    std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(&file, EFFECT_PAGE)).map_err(|e| e.to_string())
}

fn percent(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b == b'-' { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

/// `1F6F78-0B2B33-40`: the bar's two colours and how hard the music hits (0..100). Pure.
fn event(a: Rgb, b: Rgb, beat: u8) -> String {
    let hex = |c: Rgb| format!("{:02X}{:02X}{:02X}", c[0], c[1], c[2]);
    format!("{}-{}-{}", hex(a), hex(b), beat.min(100))
}

fn post(event: &str) -> std::io::Result<()> {
    let mut s = TcpStream::connect_timeout(&EVENTS.into(), Duration::from_millis(250))?;
    s.set_read_timeout(Some(Duration::from_millis(250)))?;
    s.set_write_timeout(Some(Duration::from_millis(250)))?;
    write!(s, "POST /canvas/event?sender={EFFECT}&event={event} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")?;
    let _ = s.read(&mut [0u8; 64])?;
    Ok(())
}

/// Sends the bar's colours to Lucent's effect, the newest only; again every 5 s for an effect that was just started.
/// Ends when dropped.
pub struct Lights {
    tx: Sender<String>,
    last: String,
}

impl Lights {
    pub fn start() -> Lights {
        let (tx, rx) = channel::<String>();
        let _ = std::thread::Builder::new().name("lucent-lights".into()).spawn(move || {
            let mut now = String::new();
            loop {
                match rx.recv_timeout(Duration::from_secs(5)) {
                    Ok(e) => now = rx.try_iter().last().unwrap_or(e),
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => return,
                }
                // SignalRGB closed: nothing to do, the next try is 5 s away.
                if !now.is_empty() && post(&now).is_ok() {
                    std::thread::sleep(Duration::from_millis(30));
                }
            }
        });
        Lights { tx, last: String::new() }
    }

    pub fn send(&mut self, a: Rgb, b: Rgb, beat: u8) {
        let e = event(a, b, beat);
        if e != self.last {
            let _ = self.tx.send(e.clone());
            self.last = e;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saved(spec: u8, parts: [u16; 4]) -> Vec<u8> {
        let mut v = b"@Variant(\0\0\0\x43".to_vec();
        v.push(spec);
        parts.iter().for_each(|p| v.extend(p.to_be_bytes()));
        v.extend(b"\0\0)");
        v.iter().flat_map(|b| u16::from(*b).to_le_bytes()).collect()
    }

    #[test]
    fn signalrgb_colours_are_read_in_the_three_ways_qt_saves_them() {
        assert_eq!(qt_color(&saved(1, [0xFFFF, 0xFFFF, 0x8080, 0])), Some([255, 128, 0]));
        assert_eq!(qt_color(&saved(2, [0xFFFF, 12000, 0xFFFF, 0xFFFF])), Some([0, 255, 0]));
        // This PC's own value: hsl(241.7, 100 %, 50 %).
        assert_eq!(qt_color(&saved(4, [0xFFFF, 0x5E65, 0xFFFF, 0x8000])), Some([7, 0, 255]));
        assert_eq!(qt_color(&saved(4, [0xFFFF, 0, 0, 0x8000])), Some([128; 3]), "a grey");
        for bad in [&b""[..], b"@Variant(", &saved(9, [0; 4]), &saved(1, [0; 4])[..30]] {
            assert_eq!(qt_color(bad), None);
        }
    }

    #[test]
    fn an_event_is_safe_in_an_address() {
        assert_eq!(event([0x1F, 0x6F, 0x78], [0, 0, 0], 140), "1F6F78-000000-100");
        assert_eq!(percent("Rainbow Rise & co"), "Rainbow%20Rise%20%26%20co");
        assert!(EFFECT_PAGE.contains("onCanvasApiEvent") && EFFECT_PAGE.contains(&format!("<title>{EFFECT}</title>")));
    }

    /// Reads the registry, changes nothing.
    #[test]
    #[ignore = "needs lights"]
    fn live_colors() {
        println!("{:?} {:02X?}", effect(), colors());
    }
}
