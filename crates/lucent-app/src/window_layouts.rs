//! Layouts move already open windows. No programs are started or brought to the foreground.
use lucent_core::win32::apps_enum::{self, RawWindow};
use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromWindow};
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowPlacement, IsIconic, IsWindow, IsZoomed, SW_SHOWMAXIMIZED, SW_SHOWNOACTIVATE, SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE,
    SWP_NOOWNERZORDER, SWP_NOZORDER, SetWindowPlacement, SetWindowPos, WINDOWPLACEMENT,
};

pub const KEY: &str = "window_layouts";
pub const SLOTS: usize = 4;
const LIMIT: usize = 32;

#[derive(Clone, Copy)]
pub enum Action {
    Save(usize),
    Restore(usize),
    Undo,
}

pub struct Display {
    pub key: String,
    pub handle: isize,
    pub work: RECT,
    pub full: RECT,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Window {
    app: String,
    title: String,
    display: String,
    /// Normal bounds in fractions of the display work area, in screen coordinates.
    bounds: [f64; 4],
    maximized: bool,
}

#[derive(Default, Serialize, Deserialize)]
pub struct Scenes {
    pub slots: [Vec<Window>; SLOTS],
}

fn identity(w: &RawWindow) -> String {
    w.app_id.as_ref().or(w.aumid.as_ref()).unwrap_or(&w.exe).to_lowercase()
}

fn windows() -> Vec<RawWindow> {
    apps_enum::enumerate_windows()
        .into_iter()
        .filter(|w| {
            !w.title.trim().is_empty()
                && !identity(w).is_empty()
                && apps_enum::window_pid(w.hwnd) != std::process::id()
                && !unsafe { IsIconic(w.hwnd) }.as_bool()
        })
        .take(LIMIT * 2)
        .collect()
}

fn normalize(rect: RECT, work: RECT) -> [f64; 4] {
    let w = f64::from((work.right - work.left).max(1));
    let h = f64::from((work.bottom - work.top).max(1));
    [
        f64::from(rect.left - work.left) / w,
        f64::from(rect.top - work.top) / h,
        f64::from(rect.right - rect.left) / w,
        f64::from(rect.bottom - rect.top) / h,
    ]
}

fn fit(bounds: [f64; 4], work: RECT) -> RECT {
    let w = (work.right - work.left).max(1);
    let h = (work.bottom - work.top).max(1);
    let px = |v: f64, size: i32| (v.clamp(0.0, 1.0) * f64::from(size)).round() as i32;
    let width = px(bounds[2], w).clamp(96.min(w), w);
    let height = px(bounds[3], h).clamp(72.min(h), h);
    let x = work.left + px(bounds[0], w).min(w - width);
    let y = work.top + px(bounds[1], h).min(h - height);
    RECT {
        left: x,
        top: y,
        right: x + width,
        bottom: y + height,
    }
}

fn placement(hwnd: HWND) -> Option<WINDOWPLACEMENT> {
    let mut placement = WINDOWPLACEMENT {
        length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
        ..Default::default()
    };
    unsafe { GetWindowPlacement(hwnd, &mut placement) }.ok()?;
    Some(placement)
}

fn snapshot(w: &RawWindow, displays: &[Display]) -> Option<Window> {
    let monitor = unsafe { MonitorFromWindow(w.hwnd, MONITOR_DEFAULTTONEAREST) }.0 as isize;
    let display = displays.iter().find(|d| d.handle == monitor)?;
    let mut rect = placement(w.hwnd)?.rcNormalPosition;
    // WINDOWPLACEMENT for ordinary app windows uses workspace coordinates.
    let x = display.work.left - display.full.left;
    let y = display.work.top - display.full.top;
    rect.left += x;
    rect.right += x;
    rect.top += y;
    rect.bottom += y;
    Some(Window {
        app: identity(w),
        title: w.title.chars().take(256).collect(),
        display: display.key.clone(),
        bounds: normalize(rect, display.work),
        maximized: unsafe { IsZoomed(w.hwnd) }.as_bool(),
    })
}

pub fn capture(displays: &[Display]) -> Vec<Window> {
    windows().iter().filter_map(|w| snapshot(w, displays)).take(LIMIT).collect()
}

fn match_windows(saved: &[Window], live: &[RawWindow]) -> Vec<Option<usize>> {
    let ids: Vec<_> = live.iter().map(identity).collect();
    let mut pairs = vec![None; saved.len()];
    let mut taken = vec![false; live.len()];
    for (i, window) in saved.iter().enumerate() {
        if let Some(k) = (0..live.len()).find(|&k| !taken[k] && ids[k] == window.app && live[k].title == window.title) {
            pairs[i] = Some(k);
            taken[k] = true;
        }
    }
    // If a title changed, place it only when there is a unique match left on both sides.
    for (i, window) in saved.iter().enumerate() {
        if pairs[i].is_some() {
            continue;
        }
        if saved
            .iter()
            .enumerate()
            .any(|(j, w)| j != i && pairs[j].is_none() && w.app == window.app)
        {
            continue;
        }
        let mut matching = (0..live.len()).filter(|&k| !taken[k] && ids[k] == window.app);
        if let Some(k) = matching.next().filter(|_| matching.next().is_none()) {
            pairs[i] = Some(k);
            taken[k] = true;
        }
    }
    pairs
}

pub struct ResultSet {
    pub moved: usize,
    pub skipped: usize,
    pub undo: Vec<Window>,
}

pub fn restore(saved: &[Window], displays: &[Display]) -> ResultSet {
    let mut result = ResultSet {
        moved: 0,
        skipped: 0,
        undo: Vec::new(),
    };
    let live = windows();
    let matches = match_windows(saved, &live);
    for (w, found) in saved.iter().zip(matches).take(LIMIT) {
        let Some(target) = found.and_then(|k| live.get(k)) else {
            result.skipped += 1;
            continue;
        };
        let Some(d) = displays.iter().find(|d| d.key == w.display).or_else(|| displays.first()) else {
            result.skipped += 1;
            continue;
        };
        let hwnd = target.hwnd;
        let Some(before) = snapshot(target, displays).filter(|_| unsafe { IsWindow(Some(hwnd)) }.as_bool()) else {
            result.skipped += 1;
            continue;
        };
        let rect = fit(w.bounds, d.work);
        let result_win32 = unsafe {
            if before.maximized || w.maximized {
                let mut placement = placement(hwnd).unwrap_or(WINDOWPLACEMENT {
                    length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
                    ..Default::default()
                });
                let dx = d.work.left - d.full.left;
                let dy = d.work.top - d.full.top;
                placement.rcNormalPosition = RECT {
                    left: rect.left - dx,
                    top: rect.top - dy,
                    right: rect.right - dx,
                    bottom: rect.bottom - dy,
                };
                placement.showCmd = if w.maximized { SW_SHOWMAXIMIZED } else { SW_SHOWNOACTIVATE }.0 as u32;
                SetWindowPlacement(hwnd, &placement)
            } else {
                SetWindowPos(
                    hwnd,
                    None,
                    rect.left,
                    rect.top,
                    rect.right - rect.left,
                    rect.bottom - rect.top,
                    SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_ASYNCWINDOWPOS,
                )
            }
        };
        if result_win32.is_ok() {
            result.undo.push(before);
            result.moved += 1;
        } else {
            result.skipped += 1;
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires the disposable LucentWindowLayoutFixture window"]
    fn restores_and_undoes_a_native_window_move() {
        use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITORINFO};
        use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;
        let pid = std::env::var("LUCENT_WINDOW_FIXTURE_PID").unwrap().parse::<u32>().unwrap();
        let live = windows()
            .into_iter()
            .find(|w| w.title == "LucentWindowLayoutFixture" && apps_enum::window_pid(w.hwnd) == pid)
            .unwrap();
        let hwnd = live.hwnd;
        let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        assert!(unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool());
        let displays = [Display {
            key: "fixture".into(),
            handle: monitor.0 as isize,
            work: info.rcWork,
            full: info.rcMonitor,
        }];
        let saved = snapshot(&live, &displays).unwrap();
        let mut moved = saved.clone();
        moved.bounds = [0.47, 0.37, 0.35, 0.33];
        let assert_geometry = |expected| {
            for _ in 0..40 {
                let mut actual = RECT::default();
                unsafe { GetWindowRect(hwnd, &mut actual) }.unwrap();
                if actual == expected {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            panic!("Window did not reach {expected:?}");
        };
        let applied = restore(&[moved.clone()], &displays);
        assert_eq!((applied.moved, applied.skipped), (1, 0));
        assert_geometry(fit(moved.bounds, info.rcWork));
        assert_eq!(restore(&applied.undo, &displays).moved, 1);
        assert_geometry(fit(saved.bounds, info.rcWork));
    }
    #[test]
    fn bounds_fit_a_smaller_display_with_a_negative_origin() {
        let work = RECT {
            left: -1000,
            right: 0,
            top: -40,
            bottom: 460,
        };
        let r = fit([0.7, 0.8, 0.6, 0.6], work);
        assert_eq!(
            r,
            RECT {
                left: -600,
                right: 0,
                top: 160,
                bottom: 460
            }
        );
        assert_eq!(fit(normalize(r, work), work), r);
    }

    #[test]
    fn titles_are_matched_first_and_ambiguous_windows_are_skipped() {
        let app = |title: &str| RawWindow {
            hwnd: HWND::default(),
            exe: "Code.exe".into(),
            title: title.into(),
            aumid: None,
            app_id: None,
        };
        let saved = |title: &str| Window {
            app: "code.exe".into(),
            title: title.into(),
            display: "test".into(),
            bounds: [0.0, 0.0, 0.5, 0.5],
            maximized: false,
        };
        let live = [app("B"), app("A"), app("Other")];
        assert_eq!(
            match_windows(&[saved("A"), saved("B"), saved("C")], &live),
            [Some(1), Some(0), Some(2)]
        );
        assert_eq!(match_windows(&[saved("A"), saved("C")], &live), [Some(1), None]);
    }
}
