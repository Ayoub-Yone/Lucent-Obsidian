//! Pictures of the screen and of windows, taken by KWin (`org.kde.KWin.ScreenShot2`). KWin only answers a program whose
//! menu entry asks for it (`X-KDE-DBUS-Restricted-Interfaces`).

use std::collections::HashMap;
use std::io::Read;

use lucent_win::Win32::Foundation::RECT;
use zbus::zvariant::{OwnedValue, Value};

use super::bus;

const AT: bus::At = ("org.kde.KWin", "/org/kde/KWin/ScreenShot2", "org.kde.KWin.ScreenShot2");

pub struct Shot {
    pub width: u32,
    pub height: u32,
    /// Premultiplied, 4 bytes per pixel, no padding.
    pub bgra: Vec<u8>,
}

impl Shot {
    /// The mean of the pixels each one stands for.
    pub fn scaled(&self, w: u32, h: u32) -> Shot {
        if w >= self.width && h >= self.height {
            return Shot { width: self.width, height: self.height, bgra: self.bgra.clone() };
        }
        let (sw, sh) = (self.width as usize, self.height as usize);
        let mut out = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h as usize {
            let (y0, y1) = (y * sh / h as usize, ((y + 1) * sh / h as usize).max(y * sh / h as usize + 1).min(sh));
            for x in 0..w as usize {
                let (x0, x1) = (x * sw / w as usize, ((x + 1) * sw / w as usize).max(x * sw / w as usize + 1).min(sw));
                let mut sum = [0u32; 4];
                // Four samples a side are enough to look smooth.
                let (dy, dx) = ((y1 - y0).div_ceil(4), (x1 - x0).div_ceil(4));
                let mut n = 0;
                for sy in (y0..y1).step_by(dy) {
                    for sx in (x0..x1).step_by(dx) {
                        let p = (sy * sw + sx) * 4;
                        sum.iter_mut().zip(&self.bgra[p..p + 4]).for_each(|(s, v)| *s += u32::from(*v));
                        n += 1;
                    }
                }
                out.extend(sum.map(|s| (s / n) as u8));
            }
        }
        Shot { width: w, height: h, bgra: out }
    }
}

type Options<'a> = HashMap<&'a str, Value<'a>>;

fn take<B: serde::Serialize + zbus::zvariant::DynamicType>(method: &str, body: impl FnOnce(zbus::zvariant::OwnedFd) -> B) -> Result<Shot, String> {
    let (r, w) = rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC).map_err(|e| e.to_string())?;
    // Large pipes save hundreds of switches a picture.
    let _ = rustix::pipe::fcntl_setpipe_size(&w, 1 << 20);
    let reply: HashMap<String, OwnedValue> = bus::ask(bus::session(), AT, method, &body(w.into()))?;
    let n = |k: &str| reply.get(k).and_then(|v| u32::try_from(v).ok()).unwrap_or(0) as usize;
    let (width, height, stride, format) = (n("width"), n("height"), n("stride"), n("format"));
    if width == 0 || height == 0 || stride < width * 4 {
        return Err("an empty picture".into());
    }
    let mut raw = vec![0u8; stride * height];
    std::fs::File::from(r).read_exact(&mut raw).map_err(|e| e.to_string())?;
    let mut bgra = if stride == width * 4 { raw } else { raw.chunks_exact(stride).flat_map(|l| &l[..width * 4]).copied().collect() };
    // QImage: 4 = RGB32, 5 = ARGB32, 6 = premultiplied ARGB32; 16 to 18 the same with red first.
    if (16..=18).contains(&format) {
        bgra.chunks_exact_mut(4).for_each(|p| p.swap(0, 2));
    }
    if matches!(format, 4 | 16) {
        bgra.chunks_exact_mut(4).for_each(|p| p[3] = 255);
    }
    Ok(Shot { width: width as u32, height: height as u32, bgra })
}

/// The window with KWin's id `uuid`, its frame included.
pub fn window(uuid: &str) -> Option<Shot> {
    let options: Options = HashMap::from([("include-decoration", Value::from(true)), ("include-shadow", Value::from(false)), ("native-resolution", Value::from(true))]);
    take("CaptureWindow", |fd| (uuid.to_string(), options, fd)).ok()
}

/// `r` in logical px of the whole desktop. `without_us`: as if Lucent's windows were not there.
pub fn area(r: RECT, without_us: bool) -> Result<Shot, String> {
    let options: Options = HashMap::from([("native-resolution", Value::from(true)), ("include-cursor", Value::from(false)), ("hide-caller-windows", Value::from(without_us))]);
    take("CaptureArea", |fd| (r.left, r.top, (r.right - r.left) as u32, (r.bottom - r.top) as u32, options, fd))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_is_scaled_down_to_its_mean() {
        let s = Shot { width: 4, height: 2, bgra: [[0u8; 4], [200; 4], [100; 4], [100; 4]].concat().repeat(2) };
        let t = s.scaled(2, 1);
        assert_eq!((t.width, t.height, t.bgra), (2, 1, [[100u8; 4], [100; 4]].concat()));
    }
}
