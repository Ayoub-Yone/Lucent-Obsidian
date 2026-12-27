//! The monitors on the desktop, and taking one off it and back. Nothing here is saved to Windows' display database,
//! so `reattach` (or a reboot) always restores the user's own layout.

use windows::Win32::Devices::Display::{
    DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME, DISPLAYCONFIG_MODE_INFO,
    DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED, DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL, DISPLAYCONFIG_OUTPUT_TECHNOLOGY_LVDS,
    DISPLAYCONFIG_OUTPUT_TECHNOLOGY_UDI_EMBEDDED, DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_SOURCE_DEVICE_NAME,
    DISPLAYCONFIG_TARGET_DEVICE_NAME, DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes, QDC_ONLY_ACTIVE_PATHS, QueryDisplayConfig,
    SDC_ALLOW_CHANGES, SDC_APPLY, SDC_USE_DATABASE_CURRENT, SDC_USE_SUPPLIED_DISPLAY_CONFIG, SetDisplayConfig,
};
use windows::Win32::Foundation::{LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW};
use windows::core::BOOL;

use crate::win32::from_wide;

pub(super) struct Monitor {
    /// The monitor's device path: unlike `\\.\DISPLAY1`, it stays the same when others leave the desktop.
    pub id: String,
    /// GDI device name.
    pub device: String,
    pub internal: bool,
    pub rect: RECT,
    pub work: RECT,
}

type Config = (Vec<DISPLAYCONFIG_PATH_INFO>, Vec<DISPLAYCONFIG_MODE_INFO>);

fn active_config() -> Option<Config> {
    unsafe {
        let (mut np, mut nm) = (0u32, 0u32);
        if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut np, &mut nm).is_err() {
            return None;
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); np as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); nm as usize];
        if QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &mut np, paths.as_mut_ptr(), &mut nm, modes.as_mut_ptr(), None).is_err() {
            return None;
        }
        paths.truncate(np as usize);
        modes.truncate(nm as usize);
        Some((paths, modes))
    }
}

fn device_name(path: &DISPLAYCONFIG_PATH_INFO) -> String {
    let mut name = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
    name.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
    name.header.size = std::mem::size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32;
    name.header.adapterId = path.sourceInfo.adapterId;
    name.header.id = path.sourceInfo.id;
    if unsafe { DisplayConfigGetDeviceInfo(&mut name.header) } != 0 {
        return String::new();
    }
    from_wide(&name.viewGdiDeviceName)
}

fn monitor_id(path: &DISPLAYCONFIG_PATH_INFO) -> String {
    let mut name = DISPLAYCONFIG_TARGET_DEVICE_NAME::default();
    name.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME;
    name.header.size = std::mem::size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32;
    name.header.adapterId = path.targetInfo.adapterId;
    name.header.id = path.targetInfo.id;
    let id = if unsafe { DisplayConfigGetDeviceInfo(&mut name.header) } == 0 { from_wide(&name.monitorDevicePath) } else { String::new() };
    // Some virtual and very old screens have no path: the output number is the next best thing.
    if id.is_empty() { format!("target:{}", path.targetInfo.id) } else { id }
}

pub(super) fn monitor_info(hmon: HMONITOR) -> Option<(String, RECT, RECT)> {
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    unsafe { GetMonitorInfoW(hmon, &mut info as *mut _ as *mut _) }
        .as_bool()
        .then(|| (from_wide(&info.szDevice), info.monitorInfo.rcMonitor, info.monitorInfo.rcWork))
}

/// Every monitor on the desktop, in device order (`DISPLAY2` before `DISPLAY10`).
pub(super) fn active() -> Vec<Monitor> {
    unsafe extern "system" fn cb(hmon: HMONITOR, _: HDC, _: *mut RECT, lparam: LPARAM) -> BOOL {
        let out = unsafe { &mut *(lparam.0 as *mut Vec<(String, RECT, RECT)>) };
        out.extend(monitor_info(hmon));
        BOOL(1)
    }
    let mut areas: Vec<(String, RECT, RECT)> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(cb), LPARAM(&mut areas as *mut _ as isize));
    }
    let Some((paths, _)) = active_config() else { return Vec::new() };
    let mut out: Vec<Monitor> = paths
        .iter()
        .filter_map(|p| {
            let device = device_name(p);
            let (_, rect, work) = areas.iter().find(|a| a.0 == device)?;
            let t = p.targetInfo.outputTechnology;
            let internal = t == DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL
                || t == DISPLAYCONFIG_OUTPUT_TECHNOLOGY_LVDS
                || t == DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED
                || t == DISPLAYCONFIG_OUTPUT_TECHNOLOGY_UDI_EMBEDDED;
            Some(Monitor { id: monitor_id(p), device, internal, rect: *rect, work: *work })
        })
        .collect();
    out.sort_by_key(|m| (m.device.len(), m.device.clone()));
    out
}

/// The active config without the paths of `off`: modes re-indexed, and a remaining screen moved to (0, 0)
/// (Windows' primary must sit there).
fn without(off: &[String]) -> Option<Config> {
    let (paths, modes) = active_config()?;
    let mut kept: Vec<DISPLAYCONFIG_PATH_INFO> = paths.into_iter().filter(|p| !off.contains(&monitor_id(p))).collect();
    let mut out: Vec<DISPLAYCONFIG_MODE_INFO> = Vec::new();
    let mut moved: Vec<(u32, u32)> = Vec::new(); // old index -> new index
    let mut remap = |old: u32, out: &mut Vec<DISPLAYCONFIG_MODE_INFO>| -> u32 {
        let Some(mode) = modes.get(old as usize) else { return u32::MAX };
        if let Some((_, new)) = moved.iter().find(|m| m.0 == old) {
            return *new;
        }
        let new = out.len() as u32;
        out.push(*mode);
        moved.push((old, new));
        new
    };
    let mut sources = Vec::new();
    for p in &mut kept {
        unsafe {
            let source = remap(p.sourceInfo.Anonymous.modeInfoIdx, &mut out);
            let target = remap(p.targetInfo.Anonymous.modeInfoIdx, &mut out);
            p.sourceInfo.Anonymous.modeInfoIdx = source;
            p.targetInfo.Anonymous.modeInfoIdx = target;
            if source != u32::MAX && !sources.contains(&source) {
                sources.push(source);
            }
        }
    }
    let origin = sources
        .iter()
        .map(|&i| unsafe { out[i as usize].Anonymous.sourceMode.position })
        .min_by_key(|p| i64::from(p.x).abs() + i64::from(p.y).abs())?;
    for i in sources {
        unsafe {
            let position = &mut out[i as usize].Anonymous.sourceMode.position;
            position.x -= origin.x;
            position.y -= origin.y;
        }
    }
    Some((kept, out))
}

/// Takes the monitors in `off` off the desktop.
pub(super) fn detach(off: &[String]) -> bool {
    let Some((paths, modes)) = without(off) else { return false };
    !paths.is_empty() && unsafe { SetDisplayConfig(Some(&paths), Some(&modes), SDC_APPLY | SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_ALLOW_CHANGES) } == 0
}

/// Puts back the layout Windows has saved for the connected monitors.
pub(super) fn reattach() {
    let code = unsafe { SetDisplayConfig(None, None, SDC_APPLY | SDC_USE_DATABASE_CURRENT) };
    if code != 0 {
        crate::win32::exit_log(&format!("[lucent] screens not reattached ({code})"));
    }
}
