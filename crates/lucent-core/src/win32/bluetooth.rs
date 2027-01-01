//! « Bluetooth … » list (Start menu quick settings, Quick Toggles flyout): paired Bluetooth Classic and LE devices with
//! their connection state and kind (from their device nodes, instant), then the unpaired ones Windows sees nearby
//! (association-endpoint watcher, a few seconds). A nearby device can be paired from Lucent (`pair`, no-PIN pairing; one that
//! needs a PIN fails and the UI opens Windows' page). Windows has no public API to connect / disconnect a paired
//! device for another app: a click opens Windows' Bluetooth page. Battery: the level Windows' own Bluetooth page shows
//! (`DEVPKEY_Bluetooth_Battery`, undocumented), read off any Bluetooth device node of the same address.

use serde::Serialize;
use windows::Devices::Enumeration::{DeviceInformation, DeviceInformationKind};
use windows_collections::{IIterable, IMapView};
use windows::Foundation::IReference;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::core::{HSTRING, IInspectable, Interface};

/// Unpaired Bluetooth Classic and LE association endpoints (nearby devices).
const NEARBY_AQS: &str = "(System.Devices.Aep.ProtocolId:=\"{e0cbf06c-cd8b-4647-bb8a-263b43f0f974}\" OR System.Devices.Aep.ProtocolId:=\"{bb7bb05e-5972-42b5-94fc-76eaa7084d49}\") AND System.Devices.Aep.IsPaired:=System.StructuredQueryType.Boolean#False";
/// Paired devices' own device nodes (Classic \`BTHENUM\Dev_…\`, LE \`BTHLE\Dev_…\`; their service children are excluded).
/// The association-endpoint query for the same list waited 30 s on a test PC with the radio on.
const PAIRED_AQS: &str = r#"System.Devices.DeviceInstanceId:~<"BTHENUM\DEV_" OR System.Devices.DeviceInstanceId:~<"BTHLE\DEV_""#;
/// DEVPKEY_Bluetooth device-node properties: connected now, and the Classic class of device.
const NODE_CONNECTED: &str = "{83DA6326-97A6-4088-9453-A1923F573B29} 15";
const NODE_COD: &str = "{2BD67D8B-8BEB-48D5-87E0-6CDA3428040A} 10";
const COD_MAJOR: &str = "System.Devices.Aep.Bluetooth.Cod.Major";
/// `DEVPKEY_Bluetooth_Battery` (a byte, 0..100): set by Windows on the device or one of its service nodes.
const NODE_BATTERY: &str = "{104EA319-6EE2-4701-BD47-8DDBF425BBE5} 2";
/// Every Bluetooth node, service children included (Classic hands-free, LE GATT): where the battery lives.
const ALL_BT_AQS: &str = r#"System.Devices.DeviceInstanceId:~<"BTH""#;
const CONTAINER_ID: &str = "System.Devices.ContainerId";
const LE_CATEGORY: &str = "System.Devices.Aep.Bluetooth.Le.Appearance.Category";
/// How long a positive GATT battery reading stays fresh before polling the device again.
const GATT_REFRESH: std::time::Duration = std::time::Duration::from_secs(60);
/// Backoff when a BLE device has no GATT Battery Service so it isn't probed repeatedly (#349).
const GATT_MISS_REFRESH: std::time::Duration = std::time::Duration::from_secs(15 * 60);

/// True only for Bluetooth LE device nodes (`BTHLE\...`). Probing `BluetoothLEDevice` GATT on
/// Classic Bluetooth audio devices (`BTHENUM\...`) opens/closes a radio handle periodically and
/// can drop active A2DP audio links on Intel Bluetooth adapters (#349).
fn is_le_node(id: &str) -> bool {
    id.get(..6).is_some_and(|p| p.eq_ignore_ascii_case(r"BTHLE\"))
}

type ContainerKey = (u32, u16, u16, [u8; 8]);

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

/// The Bluetooth address in a device instance id (`BTHLE\DEV_A0B1C2D3E4F5`, `…&0&A0B1C2D3E4F5_C00000000`): the last
/// run of exactly 12 hex digits that is not the Bluetooth base UUID's tail.
pub fn address(id: &str) -> Option<String> {
    let mut found = None;
    for run in id.split(|c: char| !c.is_ascii_hexdigit()) {
        if run.len() == 12 && !run.eq_ignore_ascii_case("00805f9b34fb") {
            found = Some(run.to_ascii_uppercase());
        }
    }
    found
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

fn prop<T: windows::core::RuntimeType + 'static>(map: &IMapView<HSTRING, IInspectable>, key: &str) -> Option<T> {
    let value = map.Lookup(&HSTRING::from(key)).ok()?;
    value.cast::<IReference<T>>().ok()?.Value().ok()
}

fn container_key(map: &IMapView<HSTRING, IInspectable>) -> Option<ContainerKey> {
    let g = prop::<windows::core::GUID>(map, CONTAINER_ID)?;
    let key = (g.data1, g.data2, g.data3, g.data4);
    (key != (0, 0, 0, [0; 8])).then_some(key)
}

/// Only 0..=100 are real percentages; values like `0xFF` mean unknown and stay hidden.
fn valid_battery(raw: u8) -> Option<u8> {
    (raw <= 100).then_some(raw)
}

fn keys(keys: &[&str]) -> IIterable<HSTRING> {
    IIterable::<HSTRING>::from(keys.iter().map(|k| HSTRING::from(*k)).collect::<Vec<_>>())
}

/// Connected first, then by name; the same device is often listed twice (Classic + LE): one row per name, the
/// connected one, else the one whose kind is known (keeping a known battery level when both are connected).
fn tidy(mut out: Vec<BtDevice>) -> Vec<BtDevice> {
    out.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| b.connected.cmp(&a.connected))
            .then((a.kind == "other").cmp(&(b.kind == "other")))
            .then(b.battery.is_some().cmp(&a.battery.is_some()))
    });
    out.dedup_by(|b, a| {
        if a.name.eq_ignore_ascii_case(&b.name) {
            if a.connected && b.connected && a.battery.is_none() && b.battery.is_some() {
                a.battery = b.battery;
            }
            true
        } else {
            false
        }
    });
    out.sort_by(|a, b| b.connected.cmp(&a.connected).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    out
}

pub(crate) fn with_com<T>(f: impl FnOnce() -> windows::core::Result<T>) -> Result<T, String> {
    let init = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
    let out = f().map_err(|e| e.message().to_string());
    if init {
        unsafe { CoUninitialize() };
    }
    out
}

/// Paired devices, from their device nodes (milliseconds, radio on or off).
pub fn devices() -> Result<Vec<BtDevice>, String> {
    with_com(|| {
        let found = DeviceInformation::FindAllAsyncWithKindAqsFilterAndAdditionalProperties(&HSTRING::from(PAIRED_AQS), &keys(&[NODE_CONNECTED, NODE_COD, CONTAINER_ID]), DeviceInformationKind::Device)?.join()?;
        let mut out: Vec<(BtDevice, Option<ContainerKey>)> = Vec::new();
        for info in found {
            let name = info.Name()?.to_string();
            if name.is_empty() {
                continue;
            }
            let map = info.Properties()?;
            let connected = prop::<bool>(&map, NODE_CONNECTED).unwrap_or(false);
            // Class of device: major class in bits 8..12 (LE nodes carry none: the name decides).
            let major = prop::<u32>(&map, NODE_COD).map(|cod| ((cod >> 8) & 0x1f) as u16);
            let container = container_key(&map);
            out.push((BtDevice { id: info.Id()?.to_string(), kind: kind_of(major, None, &name), name, connected, paired: true, battery: None }, container));
        }
        // Battery levels by address or container id, from whichever node of the device carries one (e.g. Classic HFP).
        if out.iter().any(|(d, _)| d.connected) {
            let nodes = DeviceInformation::FindAllAsyncWithKindAqsFilterAndAdditionalProperties(&HSTRING::from(ALL_BT_AQS), &keys(&[NODE_BATTERY, CONTAINER_ID]), DeviceInformationKind::Device)?.join()?;
            let mut by_addr = std::collections::HashMap::new();
            let mut by_container = std::collections::HashMap::new();
            for info in nodes {
                let map = info.Properties()?;
                let Some(b) = prop::<u8>(&map, NODE_BATTERY).and_then(valid_battery) else { continue };
                if let Some(a) = address(&info.Id()?.to_string()) {
                    by_addr.insert(a, b);
                }
                if let Some(c) = container_key(&map) {
                    by_container.insert(c, b);
                }
            }
            for (d, container) in &mut out {
                if d.connected {
                    d.battery = address(&d.id).and_then(|a| by_addr.get(&a).copied()).or_else(|| container.and_then(|c| by_container.get(&c).copied()));
                }
            }
        }
        Ok(tidy(out.into_iter().map(|(d, _)| d).collect()))
    })
}

/// Charge of connected devices Windows shows none for, asked of the device itself: the standard GATT Battery Service
/// (most Bluetooth LE mice, keyboards, pads, earbuds). `(address, percent)`.
fn gatt_level(address: &str) -> windows::core::Result<u8> {
    use windows::Devices::Bluetooth::GenericAttributeProfile::{GattCharacteristicUuids, GattServiceUuids};
    use windows::Devices::Bluetooth::{BluetoothCacheMode, BluetoothLEDevice};
    use windows::Storage::Streams::DataReader;
    let none = || windows::core::Error::from_hresult(windows::Win32::Foundation::E_FAIL);
    let addr = u64::from_str_radix(address, 16).map_err(|_| none())?;
    let device = BluetoothLEDevice::FromBluetoothAddressAsync(addr)?.join()?;
    let service = device.GetGattServicesForUuidAsync(GattServiceUuids::Battery()?)?.join()?.Services()?.into_iter().next().ok_or_else(none)?;
    let level = (|| {
        let c = service.GetCharacteristicsForUuidAsync(GattCharacteristicUuids::BatteryLevel()?)?.join()?.Characteristics()?.into_iter().next().ok_or_else(none)?;
        DataReader::FromBuffer(&c.ReadValueWithCacheModeAsync(BluetoothCacheMode::Uncached)?.join()?.Value()?)?.ReadByte()
    })();
    // Closed at once: a held service keeps the device's radio link up.
    let _ = service.Close();
    let _ = device.Close();
    level.and_then(|b| valid_battery(b).ok_or_else(none))
}

static GATT_BUSY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static GATT_CACHE: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<String, (Option<u8>, std::time::Instant)>>> = std::sync::LazyLock::new(Default::default);

fn stale_addresses(
    ask: Vec<String>,
    cache: &std::collections::HashMap<String, (Option<u8>, std::time::Instant)>,
    now: std::time::Instant,
) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for a in ask {
        if !seen.insert(a.clone()) {
            continue;
        }
        let stale = cache.get(&a).is_none_or(|&(level, at)| {
            let ttl = if level.is_some() { GATT_REFRESH } else { GATT_MISS_REFRESH };
            now.saturating_duration_since(at) >= ttl
        });
        if stale {
            out.push(a);
        }
    }
    out
}

fn apply_cached_levels(out: &mut [BtDevice], cache: &std::collections::HashMap<String, (Option<u8>, std::time::Instant)>) {
    for d in out.iter_mut().filter(|d| d.connected && d.battery.is_none()) {
        if let Some(&(level, _)) = address(&d.id).and_then(|a| cache.get(&a)) {
            d.battery = level;
        }
    }
}

fn refresh_gatt(ask: Vec<String>, wait: Option<std::time::Duration>, on_change: Option<Box<dyn FnOnce() + Send>>) {
    use std::sync::atomic::Ordering;
    let stale = {
        let cache = GATT_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        stale_addresses(ask, &cache, std::time::Instant::now())
    };
    if stale.is_empty() || GATT_BUSY.swap(true, Ordering::SeqCst) {
        return;
    }
    let (tx, rx) = wait.map(|_| std::sync::mpsc::channel()).unzip();
    let spawned = std::thread::Builder::new().name("lucent-bt-battery".into()).spawn(move || {
        let mut changed = false;
        let _ = with_com(|| {
            let now = std::time::Instant::now();
            let updates: Vec<(String, Option<u8>)> = stale.into_iter().map(|a| {
                let level = gatt_level(&a).ok();
                (a, level)
            }).collect();
            let mut cache = GATT_CACHE.lock().unwrap_or_else(|e| e.into_inner());
            for (a, level) in updates {
                let prev = cache.insert(a, (level, now)).and_then(|(p, _)| p);
                if prev != level {
                    changed = true;
                }
            }
            Ok(())
        });
        GATT_BUSY.store(false, Ordering::SeqCst);
        if let Some(tx) = tx {
            let _ = tx.send(());
        }
        if changed {
            if let Some(cb) = on_change {
                cb();
            }
        }
    });
    if spawned.is_err() {
        GATT_BUSY.store(false, Ordering::SeqCst);
        return;
    }
    if let (Some(timeout), Some(rx)) = (wait, rx) {
        let _ = rx.recv_timeout(timeout);
    }
}

/// Paired devices with PnP and cached GATT battery levels immediately; refreshes stale GATT readings in the background
/// and invokes `on_ready` when any level changes.
pub fn devices_with_battery(on_ready: impl FnOnce() + Send + 'static) -> Result<Vec<BtDevice>, String> {
    let mut out = devices()?;
    let ask: Vec<String> = out.iter().filter(|d| d.connected && d.battery.is_none() && is_le_node(&d.id)).filter_map(|d| address(&d.id)).collect();
    {
        let cache = GATT_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        apply_cached_levels(&mut out, &cache);
    }
    refresh_gatt(ask, None, Some(Box::new(on_ready)));
    Ok(out)
}

/// The connected devices, with every charge that can be had. A device that answers nothing never holds the caller: the
/// readings are waited for 5 s, and no second round starts while one is stuck.
pub fn connected_with_battery() -> Vec<BtDevice> {
    let mut out: Vec<BtDevice> = devices().unwrap_or_default().into_iter().filter(|d| d.connected).collect();
    let ask: Vec<String> = out.iter().filter(|d| d.battery.is_none() && is_le_node(&d.id)).filter_map(|d| address(&d.id)).collect();
    refresh_gatt(ask, Some(std::time::Duration::from_secs(5)), None);
    let cache = GATT_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    apply_cached_levels(&mut out, &cache);
    out
}

/// Wireless XInput pads (Xbox, and third-party pads on their own 2.4 GHz dongle such as GameSir, which report an
/// "unknown" battery type): Windows only tells empty / low / medium / full.
pub fn xbox_pads() -> Vec<u8> {
    use windows::Win32::UI::Input::XboxController::{BATTERY_DEVTYPE_GAMEPAD, BATTERY_TYPE_DISCONNECTED, BATTERY_TYPE_WIRED, XINPUT_BATTERY_INFORMATION, XInputGetBatteryInformation};
    (0..4)
        .filter_map(|i| {
            let mut b = XINPUT_BATTERY_INFORMATION::default();
            let ok = unsafe { XInputGetBatteryInformation(i, BATTERY_DEVTYPE_GAMEPAD, &mut b) } == 0;
            (ok && b.BatteryType != BATTERY_TYPE_DISCONNECTED && b.BatteryType != BATTERY_TYPE_WIRED).then(|| [5, 35, 70, 100][b.BatteryLevel.0.min(3) as usize])
        })
        .collect()
}

/// How long a nearby scan listens at most. A `FindAll` over the same query waits for the whole Bluetooth inquiry
/// and never returned on a test PC (60 s+): a watcher collects what shows up in this window instead.
const NEARBY_SCAN: std::time::Duration = std::time::Duration::from_secs(6);

/// Unpaired devices seen nearby within `NEARBY_SCAN` (sooner if Windows ends its enumeration first).
pub fn nearby() -> Result<Vec<BtDevice>, String> {
    use std::sync::{Arc, Mutex, mpsc};
    use windows::Devices::Enumeration::DeviceWatcher;
    use windows::Foundation::TypedEventHandler;
    with_com(|| {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let watcher = DeviceInformation::CreateWatcherWithKindAqsFilterAndAdditionalProperties(&HSTRING::from(NEARBY_AQS), &keys(&[COD_MAJOR, LE_CATEGORY]), DeviceInformationKind::AssociationEndpoint)?;
        let sink = seen.clone();
        watcher.Added(&TypedEventHandler::<DeviceWatcher, DeviceInformation>::new(move |_, info| {
            let Some(info) = info.as_ref() else { return Ok(()) };
            let name = info.Name()?.to_string();
            if !name.is_empty() {
                let map = info.Properties()?;
                let kind = kind_of(prop::<u16>(&map, COD_MAJOR), prop::<u16>(&map, LE_CATEGORY), &name);
                sink.lock().unwrap_or_else(|e| e.into_inner()).push(BtDevice { id: info.Id()?.to_string(), name, kind, connected: false, paired: false, battery: None });
            }
            Ok(())
        }))?;
        let (done, wait) = mpsc::channel();
        watcher.EnumerationCompleted(&TypedEventHandler::<DeviceWatcher, IInspectable>::new(move |_, _| {
            let _ = done.send(());
            Ok(())
        }))?;
        watcher.Start()?;
        let _ = wait.recv_timeout(NEARBY_SCAN);
        let _ = watcher.Stop();
        let out = std::mem::take(&mut *seen.lock().unwrap_or_else(|e| e.into_inner()));
        Ok(tidy(out))
    })
}

/// Pairs a nearby device (no-PIN pairing). `Err("pin")` when it needs a PIN or a confirmation Lucent cannot show:
/// the UI then opens Windows' Bluetooth page.
pub fn pair(id: &str) -> Result<(), String> {
    use windows::Devices::Enumeration::DevicePairingResultStatus as S;
    let status = with_com(|| DeviceInformation::CreateFromIdAsync(&HSTRING::from(id))?.join()?.Pairing()?.PairAsync()?.join()?.Status())?;
    match status {
        S::Paired | S::AlreadyPaired => Ok(()),
        S::AuthenticationFailure | S::AuthenticationNotAllowed | S::RejectedByHandler | S::PairingCanceled | S::NoSupportedProfiles => Err("pin".into()),
        other => Err(format!("pairing failed ({})", other.0)),
    }
}

#[cfg(test)]
mod tests {
    use super::{BtDevice, GATT_MISS_REFRESH, GATT_REFRESH, address, apply_cached_levels, is_le_node, kind_of, stale_addresses, tidy, valid_battery};

    #[test]
    fn classic_bt_nodes_skip_gatt_and_misses_use_long_backoff() {
        assert!(is_le_node(r"BTHLE\DEV_AABBCCDDEEFF"));
        assert!(is_le_node(r"bthle\dev_aabbccddeeff"));
        assert!(!is_le_node(r"BTHENUM\DEV_AABBCCDDEEFF"));
        assert!(!is_le_node(r"USB\VID_046D&PID_C539"));

        let now = Instant::now();
        let mut cache = HashMap::new();
        cache.insert("AABBCCDDEEFF".to_string(), (None, now - GATT_REFRESH - Duration::from_secs(5)));
        cache.insert("112233445566".to_string(), (None, now - GATT_MISS_REFRESH - Duration::from_secs(5)));
        let stale = stale_addresses(vec!["AABBCCDDEEFF".into(), "112233445566".into()], &cache, now);
        assert_eq!(stale, vec!["112233445566"]);
    }
    use std::collections::HashMap;
    use std::time::{Duration, Instant};

    #[test]
    fn valid_battery_rejects_unknown_sentinel() {
        assert_eq!(valid_battery(0), Some(0));
        assert_eq!(valid_battery(19), Some(19));
        assert_eq!(valid_battery(85), Some(85));
        assert_eq!(valid_battery(100), Some(100));
        assert_eq!(valid_battery(101), None);
        assert_eq!(valid_battery(255), None);
    }

    #[test]
    fn tidy_preserves_battery_across_dual_mode_nodes() {
        let dev = |id: &str, name: &str, kind: &'static str, connected: bool, battery: Option<u8>| BtDevice {
            id: id.into(),
            name: name.into(),
            kind,
            connected,
            paired: true,
            battery,
        };
        let out = tidy(vec![
            dev(r"BTHENUM\DEV_AABBCCDDEEFF", "WH-1000XM4", "audio", true, None),
            dev(r"BTHLE\DEV_112233445566", "WH-1000XM4", "other", true, Some(75)),
            dev(r"BTHENUM\DEV_001122334455", "AirPods", "audio", true, None),
            dev(r"BTHLE\DEV_554433221100", "AirPods", "other", false, Some(40)),
        ]);
        assert_eq!(out.len(), 2);
        let sony = out.iter().find(|d| d.name == "WH-1000XM4").unwrap();
        assert_eq!(sony.kind, "audio");
        assert_eq!(sony.battery, Some(75));
        let airpods = out.iter().find(|d| d.name == "AirPods").unwrap();
        assert!(airpods.connected);
        assert_eq!(airpods.battery, None);
    }

    #[test]
    fn gatt_cache_refreshes_stale_and_skips_disconnected() {
        let now = Instant::now();
        let mut cache = HashMap::new();
        cache.insert("AABBCCDDEEFF".to_string(), (Some(82), now));
        cache.insert("112233445566".to_string(), (Some(15), now - GATT_REFRESH - Duration::from_secs(1)));

        let stale = stale_addresses(
            vec![
                "AABBCCDDEEFF".into(),
                "112233445566".into(),
                "112233445566".into(),
                "FFEEDDCCBBAA".into(),
            ],
            &cache,
            now,
        );
        assert_eq!(stale, vec!["112233445566", "FFEEDDCCBBAA"]);

        let mut list = vec![
            BtDevice { id: r"BTHLE\DEV_AABBCCDDEEFF".into(), name: "Mouse".into(), kind: "mouse", connected: true, paired: true, battery: None },
            BtDevice { id: r"BTHLE\DEV_AABBCCDDEEFF".into(), name: "Mouse Off".into(), kind: "mouse", connected: false, paired: true, battery: None },
            BtDevice { id: r"BTHLE\DEV_112233445566".into(), name: "Keyboard".into(), kind: "keyboard", connected: true, paired: true, battery: Some(60) },
        ];
        apply_cached_levels(&mut list, &cache);
        assert_eq!(list[0].battery, Some(82));
        assert_eq!(list[1].battery, None);
        assert_eq!(list[2].battery, Some(60));
    }

    #[test]
    fn the_address_is_read_from_any_node_id() {
        assert_eq!(address(r"BTHLE\DEV_A0B1C2D3E4F5\7&1A2B3C4D&0&A0B1C2D3E4F5").as_deref(), Some("A0B1C2D3E4F5"));
        assert_eq!(address(r"BTHENUM\{0000111e-0000-1000-8000-00805f9b34fb}_LOCALMFG&0002\7&2B&0&a0b1c2d3e4f5_C00000000").as_deref(), Some("A0B1C2D3E4F5"));
        assert_eq!(address(r"USB\VID_046D&PID_C539"), None);
    }

    /// Live: paired devices with the battery Windows shows.
    #[test]
    #[ignore]
    fn live_batteries() {
        println!("xbox pads: {:?}", super::xbox_pads());
        let t = std::time::Instant::now();
        let all = super::connected_with_battery();
        println!("{} connected in {:?}", all.len(), t.elapsed());
        for d in all {
            println!("{:<32} {:<10} connected={} battery={:?}  {}", d.name, d.kind, d.connected, d.battery, d.id);
        }
    }

    #[test]
    fn device_classes_map_to_icons() {
        assert_eq!(kind_of(Some(4), None, "WH-1000XM4"), "audio");
        assert_eq!(kind_of(Some(5), None, "MX Keys"), "keyboard");
        assert_eq!(kind_of(Some(5), None, "MX Master 3"), "mouse");
        assert_eq!(kind_of(Some(5), None, "Xbox Wireless Controller"), "controller");
        assert_eq!(kind_of(Some(2), None, "Pixel 8"), "phone");
        assert_eq!(kind_of(None, Some(15), "Logi POP Keys"), "keyboard");
        assert_eq!(kind_of(None, Some(15), "Pebble M350"), "mouse");
        assert_eq!(kind_of(None, None, "Galaxy Buds2"), "audio");
        assert_eq!(kind_of(None, None, "Thermostat"), "other");
    }

    /// Live: the nearby scan ends on its own (it used to hang) and lists only unpaired devices.
    #[test]
    #[ignore]
    fn nearby_scan_returns_in_time() {
        let t = std::time::Instant::now();
        let found = super::nearby().expect("scan");
        assert!(t.elapsed() < super::NEARBY_SCAN + std::time::Duration::from_secs(3));
        assert!(found.iter().all(|d| !d.paired));
        println!("{} nearby in {:?}: {:?}", found.len(), t.elapsed(), found.iter().map(|d| &d.name).collect::<Vec<_>>());
        let t = std::time::Instant::now();
        let paired = super::devices().expect("paired");
        println!("{} paired in {:?}", paired.len(), t.elapsed());
        assert!(paired.iter().all(|d| d.paired) && t.elapsed() < std::time::Duration::from_secs(2));
    }
}
