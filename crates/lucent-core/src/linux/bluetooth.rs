//! Bluetooth devices and their batteries, from BlueZ.

use std::collections::HashMap;

use serde::Serialize;
use zbus::zvariant::{OwnedObjectPath, OwnedValue};

use super::bus;

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct BtDevice {
    pub id: String,
    pub name: String,
    /// "audio" | "mouse" | "keyboard" | "phone" | "controller" | "computer" | "other".
    pub kind: &'static str,
    pub connected: bool,
    /// false = seen nearby, not paired yet.
    pub paired: bool,
    /// Charge 0..100 when Windows knows it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub battery: Option<u8>,
}

/// Bluetooth Classic major device class (Cod bits 8..12) + LE appearance category -> icon kind; the
/// name separates keyboards / mice / gamepads, which share the peripheral class.
pub fn kind_of(cod_major: Option<u16>, le_category: Option<u16>, name: &str) -> &'static str {
    let lower = name.to_lowercase();
    let named = |words: &[&str]| words.iter().any(|w| lower.contains(w));
    match (cod_major, le_category) {
        (Some(4), _) => "audio",
        (Some(2), _) => "phone",
        (Some(1), _) => "computer",
        (Some(5), _) if named(&["keyboard", "clavier", "keys"]) => "keyboard",
        (Some(5), _) if named(&["controller", "gamepad", "manette", "xbox", "dualsense", "dualshock", "joy"]) => "controller",
        (Some(5), _) => "mouse",
        // LE appearance categories (Bluetooth Assigned Numbers): 15 HID, 1 phone, 2 computer, 33 audio sink, 37 earbud…
        (_, Some(15)) if named(&["keyboard", "clavier", "keys"]) => "keyboard",
        (_, Some(15)) if named(&["controller", "gamepad", "manette", "xbox"]) => "controller",
        (_, Some(15)) => "mouse",
        (_, Some(1)) => "phone",
        (_, Some(2)) => "computer",
        (_, Some(33..=37)) => "audio",
        _ if named(&["buds", "airpods", "headphone", "headset", "casque", "speaker", "enceinte", "earbuds", "wh-", "wf-"]) => "audio",
        _ if named(&["controller", "gamepad", "manette", "xbox", "dualsense"]) => "controller",
        _ => "other",
    }
}

type Objects = HashMap<OwnedObjectPath, HashMap<String, HashMap<String, OwnedValue>>>;

pub(super) fn objects() -> Result<Objects, String> {
    bus::ask(bus::system(), ("org.bluez", "/", "org.freedesktop.DBus.ObjectManager"), "GetManagedObjects", &())
}

fn text(m: &HashMap<String, OwnedValue>, k: &str) -> Option<String> {
    m.get(k).and_then(|v| <&str>::try_from(v).ok()).map(String::from)
}

pub fn devices() -> Result<Vec<BtDevice>, String> {
    let mut out = Vec::new();
    for (path, i) in objects()? {
        let Some(d) = i.get("org.bluez.Device1") else { continue };
        let yes = |k: &str| d.get(k).and_then(|v| bool::try_from(v).ok()).unwrap_or(false);
        if !yes("Paired") {
            continue;
        }
        let name = text(d, "Alias").or_else(|| text(d, "Name")).unwrap_or_default();
        let class = d.get("Class").and_then(|v| u32::try_from(v).ok()).map(|c| ((c >> 8) & 0x1F) as u16);
        let appearance = d.get("Appearance").and_then(|v| u16::try_from(v).ok()).map(|a| a >> 6);
        let battery = i.get("org.bluez.Battery1").and_then(|b| b.get("Percentage")).and_then(|v| u8::try_from(v).ok());
        out.push(BtDevice { id: path.to_string(), kind: kind_of(class, appearance, &name), name, connected: yes("Connected"), paired: true, battery });
    }
    out.sort_by_key(|d| (!d.connected, d.name.to_lowercase()));
    Ok(out)
}

/// BlueZ keeps the levels itself: nothing comes later.
pub fn devices_with_battery(_on_ready: impl FnOnce() + Send + 'static) -> Result<Vec<BtDevice>, String> {
    devices()
}

pub fn connected_with_battery() -> Vec<BtDevice> {
    devices().unwrap_or_default().into_iter().filter(|d| d.connected && d.battery.is_some()).collect()
}

/// Game pads on their own receiver: the kernel's battery of each.
pub fn xbox_pads() -> Vec<u8> {
    super::hidpp::supplies().into_iter().filter(|s| s.0.to_lowercase().contains("controller") || s.0.to_lowercase().contains("gamepad") || s.0.to_lowercase().contains("xbox")).map(|s| s.1).collect()
}
