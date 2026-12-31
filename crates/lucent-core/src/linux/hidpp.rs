//! Batteries of wireless mice, keyboards and headsets: the kernel reads them (Logitech's HID++, HID batteries).

use serde::Serialize;

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct HidBattery {
    pub name: String,
    pub kind: &'static str,
    pub battery: u8,
    pub charging: bool,
}

/// (name, percent, charging) of every device battery.
pub(super) fn supplies() -> Vec<(String, u8, bool)> {
    let read = |p: &std::path::Path, f: &str| std::fs::read_to_string(p.join(f)).ok().map(|s| s.trim().to_string());
    std::fs::read_dir("/sys/class/power_supply")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            // `Device`: a battery that does not power the computer.
            if read(&p, "scope").as_deref() != Some("Device") || read(&p, "online").as_deref() == Some("0") {
                return None;
            }
            let percent = read(&p, "capacity").and_then(|c| c.parse().ok()).or_else(|| match read(&p, "capacity_level")?.as_str() {
                "Full" => Some(100),
                "High" => Some(80),
                "Normal" => Some(50),
                "Low" => Some(15),
                "Critical" => Some(5),
                _ => None,
            })?;
            Some((read(&p, "model_name").filter(|n| !n.is_empty()).unwrap_or_else(|| e.file_name().to_string_lossy().into_owned()), percent, read(&p, "status").as_deref() == Some("Charging")))
        })
        .collect()
}

pub fn batteries() -> Vec<HidBattery> {
    // BlueZ's own list has the Bluetooth ones.
    let known: Vec<String> = super::bluetooth::connected_with_battery().into_iter().map(|d| d.name).collect();
    supplies().into_iter().filter(|s| !known.contains(&s.0)).map(|(name, battery, charging)| HidBattery { kind: super::bluetooth::kind_of(None, Some(15), &name), name, battery, charging }).collect()
}
