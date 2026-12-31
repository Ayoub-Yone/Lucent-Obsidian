//! Screen brightness, laptop panels and DDC/CI monitors alike, through KDE's own service.

use serde::Serialize;

use super::bus::{self, get};

/// One screen whose brightness can be set.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Display {
    pub id: String,
    pub name: String,
    pub internal: bool,
    pub percent: u32,
}

const SERVICE: &str = "org.kde.ScreenBrightness";

/// Raw DDC value -> percent of the monitor's own range.
pub fn to_percent(min: u32, cur: u32, max: u32) -> u32 {
    if max <= min {
        return 0;
    }
    (((cur.clamp(min, max) - min) as f64 / (max - min) as f64) * 100.0).round() as u32
}

/// Percent -> raw DDC value in the monitor's range.
pub fn from_percent(min: u32, max: u32, percent: u32) -> u32 {
    if max <= min {
        return min;
    }
    min + ((max - min) as f64 * percent.min(100) as f64 / 100.0).round() as u32
}

fn read(id: &str) -> Option<(Display, u32)> {
    let path = format!("/org/kde/ScreenBrightness/{id}");
    let at = (SERVICE, path.as_str(), "org.kde.ScreenBrightness.Display");
    let (now, max): (i32, i32) = (get(bus::session(), at, "Brightness")?, get(bus::session(), at, "MaxBrightness")?);
    let name = get::<String>(bus::session(), at, "Label").unwrap_or_else(|| id.into());
    Some((Display { id: id.into(), name, internal: get(bus::session(), at, "IsInternal").unwrap_or(false), percent: to_percent(0, now.max(0) as u32, max.max(0) as u32) }, max.max(0) as u32))
}

pub fn list() -> Vec<Display> {
    let ids: Vec<String> = bus::value(bus::session(), (SERVICE, "/org/kde/ScreenBrightness", SERVICE), "DisplaysDBusNames").ok().and_then(|v| v.try_into().ok()).unwrap_or_default();
    ids.iter().filter_map(|i| read(i)).map(|d| d.0).collect()
}

pub fn set(id: &str, percent: u32) -> Result<Display, String> {
    let (mut d, max) = read(id).ok_or("this screen is gone")?;
    let path = format!("/org/kde/ScreenBrightness/{id}");
    // 1: without the desktop's own brightness popup.
    bus::call(bus::session(), (SERVICE, &path, "org.kde.ScreenBrightness.Display"), "SetBrightness", &(from_percent(0, max, percent) as i32, 1u32))?;
    d.percent = percent.min(100);
    Ok(d)
}
