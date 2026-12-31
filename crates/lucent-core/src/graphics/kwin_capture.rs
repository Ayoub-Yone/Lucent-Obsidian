//! What is behind Lucent's glass, on Linux: KWin takes a picture of the screen without Lucent's own windows
//! (`win32::shot`). It tells nothing of what changed, so each picture is compared to the one before: a desktop at rest is
//! looked at a few times a second, a moving one at most `FPS` times. Same functions as `dxgi_capture`.

use std::sync::OnceLock;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use windows::Win32::Foundation::RECT;

use super::FrameBuffer;
use crate::events::Sink;
use crate::win32::shot;

/// Pictures a second of a moving desktop, and of one that has not changed for `STILL_AFTER`.
const FPS: u64 = 20;
const ECO_FPS: u64 = 10;
const STILL_FPS: u64 = 5;
const STILL_AFTER: Duration = Duration::from_secs(1);
/// Read around a glass, px: the blur takes colour from outside it.
const MARGIN: i32 = 64;
/// More around a card that is dragged about.
const CARD_MARGIN: i32 = 160;

struct Region {
    /// "dock" is the main bar's.
    label: String,
    rect: RECT,
    frame: FrameBuffer,
    /// Must be read whatever the pace.
    force: bool,
    changed: Instant,
    looked: Option<Instant>,
}

struct State {
    regions: Vec<Region>,
    enabled: bool,
    extras: bool,
    snapshot: bool,
    paused: bool,
    seq: u64,
    status: String,
}

static STATE: Mutex<State> = Mutex::new(State { regions: Vec::new(), enabled: false, extras: false, snapshot: false, paused: false, seq: 0, status: String::new() });
static SINK: OnceLock<Sink> = OnceLock::new();
static THREAD: OnceLock<std::thread::Thread> = OnceLock::new();
const MAIN: &str = "dock";

fn wake() {
    if let Some(t) = THREAD.get() {
        t.unpark();
    }
}

fn with<T>(label: &str, f: impl FnOnce(&FrameBuffer) -> T) -> Option<T> {
    let s = STATE.lock();
    s.regions.iter().find(|r| r.label == label && r.frame.seq != 0).map(|r| f(&r.frame))
}

/// Run `f` on the latest frame, if there is one.
pub fn with_latest<T>(f: impl FnOnce(&FrameBuffer) -> T) -> Option<T> {
    with(MAIN, f)
}

pub fn with_extra<T>(label: &str, f: impl FnOnce(&FrameBuffer) -> T) -> Option<T> {
    with(label, f)
}

pub fn status() -> String {
    let s = STATE.lock();
    if s.status.is_empty() { "idle".into() } else { s.status.clone() }
}

/// KWin refuses to show the screen.
pub fn failed() -> bool {
    STATE.lock().status.starts_with("error")
}

pub fn wants_new_start() -> bool {
    false
}

pub fn live_supported() -> bool {
    true
}

pub fn backdrop_moves() {}
pub fn verify_affinity() {}
/// Lucent hides itself from its own pictures only: it is in the user's screenshots anyway.
pub fn set_screenshots(_on: bool) {}
pub fn screenshot_key() {}

pub fn adapter_ids_for(_rect: &RECT) -> Option<(u32, u32)> {
    None
}

pub fn intersects(a: &RECT, b: &RECT) -> bool {
    a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom
}

fn place(label: &str, rect: RECT) {
    let mut s = STATE.lock();
    match s.regions.iter_mut().find(|r| r.label == label) {
        Some(r) if r.rect == rect => return,
        Some(r) => (r.rect, r.force) = (rect, true),
        None => s.regions.push(Region { label: label.into(), rect, frame: FrameBuffer::empty(), force: true, changed: Instant::now(), looked: None }),
    }
    drop(s);
    wake();
}

pub fn set_rect(rect: RECT) {
    place(MAIN, rect);
}

/// Settings draws no glass of the desktop in the native app.
pub fn set_panel(_hwnd: isize, _rect: Option<RECT>) {}

pub fn set_extra_rect(label: &str, hwnd: isize, rect: RECT) {
    if STATE.lock().extras {
        set_overlay_rect(label, hwnd, rect);
    }
}

pub fn set_overlay_rect(label: &str, _hwnd: isize, rect: RECT) {
    place(label, rect);
}

pub fn clear_overlay(label: &str) {
    STATE.lock().regions.retain(|r| r.label != label);
}

pub fn set_extra_enabled(on: bool) {
    let mut s = STATE.lock();
    s.extras = on;
    if !on {
        s.regions.retain(|r| r.label == MAIN || !r.label.starts_with(MAIN));
    }
}

pub fn set_paused(paused: bool) {
    let mut s = STATE.lock();
    s.paused = paused;
    if !paused {
        s.regions.iter_mut().for_each(|r| r.force = true);
    }
    drop(s);
    wake();
}

pub fn set_snapshot(on: bool) {
    let mut s = STATE.lock();
    if s.snapshot != on {
        s.snapshot = on;
        s.regions.iter_mut().for_each(|r| r.force = true);
    }
    drop(s);
    wake();
}

/// What a still shows has changed: taken again once that has settled.
pub fn retake_snapshot_soon() {
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_millis(700));
        STATE.lock().regions.iter_mut().for_each(|r| r.force = true);
        wake();
    });
}

pub fn set_enabled(_dock: Option<isize>, enabled: bool) {
    let mut s = STATE.lock();
    s.enabled = enabled;
    if !enabled {
        s.regions.retain(|r| !r.label.starts_with(MAIN));
    }
    drop(s);
    wake();
}

/// How long until the region is read again; None = not before something changes.
fn due(r: &Region, still_only: bool, paused: bool, eco: bool, now: Instant) -> Option<Duration> {
    if paused && r.label.starts_with(MAIN) {
        return None;
    }
    if r.force {
        return Some(Duration::ZERO);
    }
    if still_only {
        return None;
    }
    let fps = if now.duration_since(r.changed) >= STILL_AFTER { STILL_FPS } else if eco { ECO_FPS } else { FPS };
    Some(r.looked.map_or(Duration::ZERO, |l| Duration::from_millis(1000 / fps).saturating_sub(now.duration_since(l))))
}

/// What to read for a glass at `rect`: more around it, inside its screen.
fn around(rect: &RECT, margin: i32, screen: &RECT) -> RECT {
    RECT { left: (rect.left - margin).max(screen.left), top: (rect.top - margin).max(screen.top), right: (rect.right + margin).min(screen.right), bottom: (rect.bottom + margin).min(screen.bottom) }
}

fn look(rect: RECT, margin: i32) -> Result<(RECT, shot::Shot), String> {
    use lucent_win::desk;
    let all = desk::monitors();
    let m = all.iter().max_by_key(|m| desk::overlap(&m.rect, &rect)).ok_or("no screen")?;
    let read = around(&rect, margin, &m.rect);
    if read.right <= read.left || read.bottom <= read.top {
        return Err("off".into());
    }
    // KWin counts in logical px, whole ones.
    let (x0, y0) = (m.logical.0, m.logical.1);
    let lo = |v: i32, from: i32, at: i32| (f64::from(v - from) / m.scale).floor() as i32 + at;
    let hi = |v: i32, from: i32, at: i32| (f64::from(v - from) / m.scale).ceil() as i32 + at;
    let l = RECT { left: lo(read.left, m.rect.left, x0), top: lo(read.top, m.rect.top, y0), right: hi(read.right, m.rect.left, x0), bottom: hi(read.bottom, m.rect.top, y0) };
    let got = shot::area(l, true)?;
    let px = |v: i32, from: i32, at: i32| (f64::from(v - from) * m.scale).round() as i32 + at;
    let (left, top) = (px(l.left, x0, m.rect.left), px(l.top, y0, m.rect.top));
    Ok((RECT { left, top, right: left + got.width as i32, bottom: top + got.height as i32 }, got))
}

pub fn start(sink: Sink) {
    if SINK.set(sink).is_err() {
        return;
    }
    let _ = std::thread::Builder::new().name("lucent-glass".into()).spawn(|| {
        let _ = THREAD.set(std::thread::current());
        let mut failures = 0u32;
        loop {
            let eco = crate::win32::os::eco();
            let now = Instant::now();
            let next = {
                let s = STATE.lock();
                let live = s.regions.iter().filter(|r| s.enabled || !r.label.starts_with(MAIN));
                live.filter_map(|r| Some((due(r, s.snapshot, s.paused, eco, now)?, r.label.clone(), r.rect))).min_by_key(|d| d.0)
            };
            let Some((wait, label, rect)) = next else {
                std::thread::park_timeout(Duration::from_secs(5));
                continue;
            };
            if !wait.is_zero() {
                std::thread::park_timeout(wait);
                continue;
            }
            let got = look(rect, if label.starts_with(MAIN) { MARGIN } else { CARD_MARGIN });
            let mut s = STATE.lock();
            s.seq += 1;
            let seq = s.seq;
            match got {
                Ok((read, shot)) => {
                    failures = 0;
                    s.status = "running".into();
                    let Some(r) = s.regions.iter_mut().find(|r| r.label == label) else { continue };
                    r.looked = Some(Instant::now());
                    // Moved while the picture was taken: it still shows what is there, the next one follows.
                    r.force = r.rect != rect;
                    let f = &mut r.frame;
                    let origin = [read.left, read.top];
                    if f.seq != 0 && f.origin == origin && f.width == shot.width && f.bgra == shot.bgra {
                        continue;
                    }
                    let at = |v: i32, from: i32| (v - from).max(0) as u32;
                    let inner = [at(rect.left, read.left), at(rect.top, read.top), at(rect.right.min(read.right), rect.left.max(read.left)).max(1), at(rect.bottom.min(read.bottom), rect.top.max(read.top)).max(1)];
                    *f = FrameBuffer { seq, width: shot.width, height: shot.height, inner, origin, bgra: shot.bgra, lum: 0.0 };
                    r.changed = Instant::now();
                    drop(s);
                    if let Some(sink) = SINK.get() {
                        sink.emit_to(&label, "glass:frame", seq.into());
                    }
                }
                Err(e) => {
                    if e != "off" {
                        s.status = format!("error: {e}");
                    }
                    drop(s);
                    failures += 1;
                    std::thread::park_timeout(Duration::from_millis(250u64 << failures.min(5)));
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_still_desktop_is_looked_at_less_often() {
        let now = Instant::now();
        let mut r = Region { label: "dock".into(), rect: RECT::default(), frame: FrameBuffer::empty(), force: false, changed: now, looked: Some(now), };
        assert_eq!(due(&r, false, false, false, now), Some(Duration::from_millis(50)));
        assert_eq!(due(&r, true, false, false, now), None);
        assert_eq!(due(&r, false, true, false, now), None);
        let later = now + Duration::from_secs(2);
        r.looked = Some(later);
        assert_eq!(due(&r, false, false, false, later), Some(Duration::from_millis(200)));
        r.force = true;
        assert_eq!(due(&r, true, false, false, later), Some(Duration::ZERO));
    }

    #[test]
    fn a_glass_is_read_with_its_surroundings() {
        let s = RECT { left: 0, top: 0, right: 1000, bottom: 800 };
        let r = around(&RECT { left: 300, top: 740, right: 700, bottom: 795 }, 64, &s);
        assert_eq!((r.left, r.top, r.right, r.bottom), (236, 676, 764, 800));
    }
}
