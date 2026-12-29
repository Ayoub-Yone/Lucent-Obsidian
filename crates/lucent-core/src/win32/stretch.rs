//! Stretched resolutions: a 4:3 mode filling a 16:9 screen (common in shooters) widens everything on it. `at` gives the
//! horizontal factor that cancels it, so what Lucent draws keeps its real shape.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use windows::Win32::Devices::Display::{
    DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_PREFERRED_MODE, DISPLAYCONFIG_DEVICE_INFO_HEADER, DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_SCALING,
    DISPLAYCONFIG_SCALING_ASPECTRATIOCENTEREDMAX, DISPLAYCONFIG_SCALING_CENTERED, DISPLAYCONFIG_TARGET_PREFERRED_MODE, DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes,
    QDC_ONLY_ACTIVE_PATHS, QueryDisplayConfig,
};
use windows::Win32::Foundation::{ERROR_SUCCESS, POINT, RECT};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint};

static ENABLED: AtomicBool = AtomicBool::new(true);
/// Every screen's native size and scaling by its top-left corner, and when they were read.
static SCREENS: Mutex<Option<(Instant, Vec<Screen>)>> = Mutex::new(None);
/// The scaling mode can change without the resolution changing.
const FRESH: Duration = Duration::from_secs(5);

#[derive(Clone, Copy)]
struct Screen {
    corner: (i32, i32),
    native: (u32, u32),
    scaling: DISPLAYCONFIG_SCALING,
}

/// « Correct stretched resolutions ».
pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
}

/// Width to draw per unit of height on the screen at `(x, y)`: 0.75 on 4:3 stretched over 16:9, 1 when nothing is stretched.
pub fn at(x: i32, y: i32) -> f64 {
    if !ENABLED.load(Ordering::Relaxed) {
        return 1.0;
    }
    // Debug builds: LUCENT_SQUEEZE=0.75 draws for a stretched screen without switching this one.
    if cfg!(debug_assertions) {
        static FORCED: std::sync::OnceLock<Option<f64>> = std::sync::OnceLock::new();
        if let Some(v) = FORCED.get_or_init(|| std::env::var("LUCENT_SQUEEZE").ok()?.parse().ok()) {
            return *v;
        }
    }
    let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    let monitor = unsafe { MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST) };
    if !unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
        return 1.0;
    }
    let r = info.rcMonitor;
    let mut screens = SCREENS.lock();
    match screens.as_mut() {
        None => *screens = Some((Instant::now(), read_screens())),
        // Off this thread: the query takes some 5 ms, a dropped frame when a card moves.
        Some((read, _)) if read.elapsed() > FRESH => {
            *read = Instant::now();
            std::thread::spawn(|| {
                let list = read_screens();
                *SCREENS.lock() = Some((Instant::now(), list));
            });
        }
        _ => {}
    }
    let found = screens.as_ref().and_then(|(_, list)| list.iter().find(|s| s.corner == (r.left, r.top)));
    found.map_or(1.0, |s| squeeze(((r.right - r.left) as u32, (r.bottom - r.top) as u32), s.native, s.scaling))
}

/// `at` for the middle of `r`.
pub fn over(r: &RECT) -> f64 {
    at((r.left + r.right) / 2, (r.top + r.bottom) / 2)
}

fn squeeze(current: (u32, u32), native: (u32, u32), scaling: DISPLAYCONFIG_SCALING) -> f64 {
    // Black bars: the graphics card keeps the picture's shape.
    if scaling == DISPLAYCONFIG_SCALING_CENTERED || scaling == DISPLAYCONFIG_SCALING_ASPECTRATIOCENTEREDMAX {
        return 1.0;
    }
    if [current.0, current.1, native.0, native.1].contains(&0) {
        return 1.0;
    }
    // The native size is the panel's own, whichever way the screen is turned.
    let native = if (current.0 > current.1) != (native.0 > native.1) { (native.1, native.0) } else { native };
    let ratio = (current.0 as f64 / current.1 as f64) / (native.0 as f64 / native.1 as f64);
    // 1366x768 or 2560x1080 on a 3440x1440 screen are not exactly the same shape, and nobody sees it.
    if (ratio - 1.0).abs() < 0.03 { 1.0 } else { ratio.clamp(0.5, 2.0) }
}

/// The panel's size: the mode it prefers, unless it is being sent more pixels than that. Some ultrawides name a wrong
/// preferred mode, and Lucent came out squashed on them (#312).
fn panel(preferred: (u32, u32), sent: Option<(u32, u32)>) -> (u32, u32) {
    sent.filter(|s| s.0 > preferred.0 || s.1 > preferred.1).unwrap_or(preferred)
}

fn read_screens() -> Vec<Screen> {
    let (mut n_paths, mut n_modes) = (0u32, 0u32);
    if unsafe { GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut n_paths, &mut n_modes) } != ERROR_SUCCESS {
        return Vec::new();
    }
    let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); n_paths as usize];
    let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); n_modes as usize];
    if unsafe { QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &mut n_paths, paths.as_mut_ptr(), &mut n_modes, modes.as_mut_ptr(), None) } != ERROR_SUCCESS {
        return Vec::new();
    }
    let screen = |p: &DISPLAYCONFIG_PATH_INFO| {
        // Without QDC_VIRTUAL_MODE_AWARE the union holds the plain index, of a source mode.
        let source = unsafe { modes.get(p.sourceInfo.Anonymous.modeInfoIdx as usize)?.Anonymous.sourceMode };
        let sent = unsafe { modes.get(p.targetInfo.Anonymous.modeInfoIdx as usize).map(|m| m.Anonymous.targetMode.targetVideoSignalInfo.activeSize) };
        let mut native = DISPLAYCONFIG_TARGET_PREFERRED_MODE {
            header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_PREFERRED_MODE,
                size: std::mem::size_of::<DISPLAYCONFIG_TARGET_PREFERRED_MODE>() as u32,
                adapterId: p.targetInfo.adapterId,
                id: p.targetInfo.id,
            },
            ..Default::default()
        };
        (unsafe { DisplayConfigGetDeviceInfo(&mut native.header) } == 0).then_some(Screen {
            corner: (source.position.x, source.position.y),
            native: panel((native.width, native.height), sent.map(|s| (s.cx, s.cy))),
            scaling: p.targetInfo.scaling,
        })
    };
    paths.iter().take(n_paths as usize).filter_map(screen).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Devices::Display::{DISPLAYCONFIG_SCALING_IDENTITY, DISPLAYCONFIG_SCALING_STRETCHED};

    #[test]
    fn a_stretched_mode_is_squeezed_back_to_the_screens_shape() {
        let s = |c, n| squeeze(c, n, DISPLAYCONFIG_SCALING_STRETCHED);
        assert!((s((1280, 960), (2560, 1440)) - 0.75).abs() < 1e-9);
        assert!((s((1280, 1024), (1920, 1080)) - 0.703125).abs() < 1e-9);
        assert!((s((1728, 1080), (1920, 1080)) - 0.9).abs() < 1e-9);
        // The screen itself does the scaling.
        assert!((squeeze((1440, 1080), (1920, 1080), DISPLAYCONFIG_SCALING_IDENTITY) - 0.75).abs() < 1e-9);
        // Turned on its side.
        assert!((s((960, 1280), (1920, 1080)) - 4.0 / 3.0).abs() < 1e-9);
    }

    #[test]
    fn nothing_changes_without_a_stretch() {
        let s = |c, n| squeeze(c, n, DISPLAYCONFIG_SCALING_STRETCHED);
        assert_eq!(s((1920, 1080), (2560, 1440)), 1.0);
        assert_eq!(s((1366, 768), (1920, 1080)), 1.0);
        assert_eq!(s((1080, 1920), (1920, 1080)), 1.0);
        assert_eq!(s((1280, 960), (0, 0)), 1.0);
        for black_bars in [DISPLAYCONFIG_SCALING_CENTERED, DISPLAYCONFIG_SCALING_ASPECTRATIOCENTEREDMAX] {
            assert_eq!(squeeze((1280, 960), (2560, 1440), black_bars), 1.0);
        }
    }

    #[test]
    fn a_wrong_preferred_mode_gives_way_to_the_signal() {
        for wrong in [(2560, 608), (1920, 1080)] {
            let native = panel(wrong, Some((2560, 1080)));
            assert_eq!(squeeze((2560, 1080), native, DISPLAYCONFIG_SCALING_IDENTITY), 1.0);
        }
        // The screen itself stretches a smaller signal; no signal known.
        assert_eq!(panel((1920, 1080), Some((1440, 1080))), (1920, 1080));
        assert_eq!(panel((1920, 1080), None), (1920, 1080));
    }

    /// Read-only: prints this PC's screens and how long the query takes.
    #[test]
    #[ignore]
    fn live_screens() {
        let t = Instant::now();
        let list = read_screens();
        println!("{:?}", t.elapsed());
        for s in list {
            println!("{:?} native {:?} scaling {} squeeze {}", s.corner, s.native, s.scaling.0, at(s.corner.0, s.corner.1));
        }
    }
}
