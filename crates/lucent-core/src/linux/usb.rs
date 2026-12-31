//! USB drives, through UDisks: what is plugged in, and « eject ».

use std::collections::HashMap;

use serde::Serialize;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

use super::bus;

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct UsbDrive {
    /// Device instance id of the node to eject (the disk's parent: the USB device).
    pub id: String,
    /// "E:"
    pub letter: String,
    /// Volume label, else the disk's friendly name ("Kingston DataTraveler 3.0 USB Device").
    pub label: String,
    pub free_bytes: u64,
    pub total_bytes: u64,
}

type Objects = HashMap<OwnedObjectPath, HashMap<String, HashMap<String, OwnedValue>>>;
const SERVICE: &str = "org.freedesktop.UDisks2";

fn text(v: Option<&OwnedValue>) -> String {
    v.and_then(|v| <&str>::try_from(v).ok()).unwrap_or_default().to_string()
}

/// (drive object, block objects mounted, what the user sees)
fn scan() -> Vec<(String, Vec<String>, UsbDrive)> {
    let all: Objects = bus::ask(bus::system(), (SERVICE, "/org/freedesktop/UDisks2", "org.freedesktop.DBus.ObjectManager"), "GetManagedObjects", &()).unwrap_or_default();
    let mut out: Vec<(String, Vec<String>, UsbDrive)> = Vec::new();
    for (path, i) in &all {
        let (Some(block), Some(fs)) = (i.get("org.freedesktop.UDisks2.Block"), i.get("org.freedesktop.UDisks2.Filesystem")) else { continue };
        let drive = block.get("Drive").and_then(|d| OwnedObjectPath::try_from(d.clone()).ok()).map(|p| p.to_string()).unwrap_or_default();
        let Some(d) = all.iter().find(|(p, _)| p.as_str() == drive).and_then(|(_, i)| i.get("org.freedesktop.UDisks2.Drive")) else { continue };
        if text(d.get("ConnectionBus")) != "usb" {
            continue;
        }
        let mounts: Vec<Vec<u8>> = fs.get("MountPoints").and_then(|m| Value::from(m.clone()).downcast().ok()).unwrap_or_default();
        let Some(mount) = mounts.first().map(|m| String::from_utf8_lossy(m).trim_end_matches('\0').to_string()) else { continue };
        let (free, total) = rustix::fs::statvfs(mount.as_str()).map(|s| (s.f_bavail * s.f_frsize, s.f_blocks * s.f_frsize)).unwrap_or_default();
        let label = Some(text(block.get("IdLabel"))).filter(|l| !l.is_empty()).unwrap_or_else(|| format!("{} {}", text(d.get("Vendor")), text(d.get("Model"))).trim().to_string());
        out.push((drive.clone(), vec![path.to_string()], UsbDrive { id: drive, letter: mount, label, free_bytes: free, total_bytes: total }));
    }
    out.sort_by(|a, b| a.2.letter.cmp(&b.2.letter));
    out
}

pub fn list() -> Vec<UsbDrive> {
    scan().into_iter().map(|d| d.2).collect()
}

/// Unmounts every partition of the drive, then turns it off. A file open on it is reported, never forced.
pub fn eject(id: &str) -> Result<(), String> {
    let all: Vec<_> = scan().into_iter().filter(|d| d.0 == id).collect();
    if all.is_empty() {
        return Err("this drive is no longer connected".into());
    }
    let none: HashMap<&str, Value> = HashMap::new();
    for block in all.iter().flat_map(|d| &d.1) {
        bus::call(bus::system(), (SERVICE, block, "org.freedesktop.UDisks2.Filesystem"), "Unmount", &(&none,)).map_err(|_| "Device is currently in use")?;
    }
    bus::call(bus::system(), (SERVICE, id, "org.freedesktop.UDisks2.Drive"), "PowerOff", &(&none,)).or_else(|_| bus::call(bus::system(), (SERVICE, id, "org.freedesktop.UDisks2.Drive"), "Eject", &(&none,))).map(drop)
}
