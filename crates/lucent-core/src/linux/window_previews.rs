//! Pictures of windows, live, on Lucent's own panels: KWin takes them, the compositor scales them down.

use lucent_win::Win32::Foundation::{HWND, RECT};
use lucent_win::desk;
use parking_lot::Mutex;

use super::{apps_enum, shot};

pub use apps_enum::listed;

pub fn focus(hwnd: i64) -> Result<(), String> {
    if !listed(hwnd) {
        return Err("not an app window".into());
    }
    apps_enum::focus(HWND(hwnd as isize as *mut core::ffi::c_void));
    Ok(())
}

/// The largest rect of the source's shape inside `boxed`, centred.
pub fn fit_in(boxed: RECT, src_w: i32, src_h: i32) -> RECT {
    let (bw, bh) = (f64::from(boxed.right - boxed.left), f64::from(boxed.bottom - boxed.top));
    if src_w <= 0 || src_h <= 0 || bw <= 0.0 || bh <= 0.0 {
        return boxed;
    }
    let s = (bw / f64::from(src_w)).min(bh / f64::from(src_h));
    let (w, h) = ((f64::from(src_w) * s).round() as i32, (f64::from(src_h) * s).round() as i32);
    let (l, t) = (boxed.left + (bw as i32 - w) / 2, boxed.top + (bh as i32 - h) / 2);
    RECT { left: l, top: t, right: l + w, bottom: t + h }
}

/// (our window, [(window, its box in our window, px)])
type Live = Vec<(isize, Vec<(i64, RECT)>)>;
static LIVE: Mutex<Live> = Mutex::new(Vec::new());

/// Only windows the dock lists. `items`: (window, [x, y, w, h] in logical px of `dest`).
pub fn set_live(dest: isize, scale: (f64, f64), mut items: Vec<(i64, [f64; 4])>) -> Result<(), String> {
    items.retain(|i| listed(i.0));
    show_live(dest, scale, items)
}

pub fn show_live(dest: isize, scale: (f64, f64), items: Vec<(i64, [f64; 4])>) -> Result<(), String> {
    let px = |b: [f64; 4]| RECT { left: (b[0] * scale.0).round() as i32, top: (b[1] * scale.1).round() as i32, right: ((b[0] + b[2]) * scale.0).round() as i32, bottom: ((b[1] + b[3]) * scale.1).round() as i32 };
    let items: Vec<(i64, RECT)> = items.into_iter().map(|(h, b)| (h, px(b))).collect();
    let mut live = LIVE.lock();
    live.retain(|l| l.0 != dest);
    if items.is_empty() {
        desk::set_pictures(dest, Vec::new());
        return Ok(());
    }
    // Windows that left the panel go at once; the others keep their last picture.
    desk::keep_pictures(dest, &items.iter().map(|i| i.0 as isize).collect::<Vec<_>>());
    live.push((dest, items));
    drop(live);
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| drop(std::thread::Builder::new().name("lucent-previews".into()).spawn(run)));
    if let Some(t) = THREAD.get() {
        t.unpark();
    }
    Ok(())
}

static THREAD: std::sync::OnceLock<std::thread::Thread> = std::sync::OnceLock::new();

fn run() {
    let _ = THREAD.set(std::thread::current());
    loop {
        let live = LIVE.lock().clone();
        if live.is_empty() {
            std::thread::park();
            continue;
        }
        let start = std::time::Instant::now();
        for (dest, items) in &live {
            for (h, boxed) in items {
                let Some(w) = desk::window(*h as isize) else { continue };
                let Some(s) = shot::window(&w.uuid) else { continue };
                let r = fit_in(*boxed, s.width as i32, s.height as i32);
                let small = s.scaled((r.right - r.left).max(1) as u32, (r.bottom - r.top).max(1) as u32);
                // Moved or closed meanwhile.
                if LIVE.lock().iter().any(|l| l.0 == *dest && l.1.contains(&(*h, *boxed))) {
                    desk::set_picture(*dest, *h as isize, r, small.width, small.height, small.bgra);
                }
            }
        }
        // Eight times a second is alive enough, and light.
        std::thread::sleep(std::time::Duration::from_millis(125).saturating_sub(start.elapsed()).max(std::time::Duration::from_millis(20)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_keeps_its_shape_in_its_box() {
        let r = fit_in(RECT { left: 10, top: 10, right: 210, bottom: 110 }, 1000, 1000);
        assert_eq!((r.left, r.top, r.right, r.bottom), (60, 10, 160, 110));
    }
}
