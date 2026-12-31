//! Processor, memory, network, battery, graphics card and keyboard, from the kernel's files and the desktop's services.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use once_cell::sync::Lazy;
use parking_lot::Mutex;
use serde::Serialize;
use zbus::zvariant::OwnedObjectPath;

use super::{bus, proc};
use crate::events::Sink;

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RadioStatus {
    pub wifi: Option<bool>,
    pub bluetooth: Option<bool>,
    pub hotspot: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TelemetrySample {
    pub ts: i64,
    pub cpu_percent: f64,
    pub ram_used_gb: f64,
    pub ram_total_gb: f64,
    pub ram_percent: f64,
    pub cpu_temp_c: Option<f64>,
    pub net_up_bps: f64,
    pub net_down_bps: f64,
    pub has_battery: bool,
    pub battery_percent: Option<u8>,
    pub charging: bool,
    pub disk_free_gb: f64,
    pub disk_total_gb: f64,
    pub keyboard_layout: String,
    pub radios: RadioStatus,
    /// "ethernet" | "wifi" | "disconnected", the interface carrying the default route.
    pub network_type: &'static str,
    /// Friendly adapter name ("Ethernet", "Wi-Fi 2"…) when connected.
    pub network_adapter: Option<String>,
    /// Busiest GPU engine, like Task Manager's GPU column (None without GPU counters).
    pub gpu_percent: Option<f64>,
    pub vram_used_gb: Option<f64>,
    pub vram_total_gb: Option<f64>,
}

/// One installed keyboard in the Keyboard tile's list.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyboardLayoutEntry {
    /// The HKL, handed back as is to `set_keyboard_layout`.
    pub hkl: i64,
    /// ISO 639-2 code, uppercased ("FRA"), as on the tile.
    pub code: String,
    /// The language in its own words ("Français (France)", "English (South Africa)").
    pub name: String,
    /// The foreground app types with it.
    pub active: bool,
}

/// Dock slid away (fullscreen app or auto-hide): nobody sees the hardware tiles.
static DOCK_HIDDEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static THREAD: once_cell::sync::OnceCell<std::thread::Thread> = once_cell::sync::OnceCell::new();
const VISIBLE_EVERY: Duration = Duration::from_secs(1);
const HIDDEN_EVERY: Duration = Duration::from_secs(5);
/// « Mode économie »: one sample every 2 s while the dock is shown.
const ECO_EVERY: Duration = Duration::from_secs(2);
/// Windows whose page shows live telemetry right now (`set_demand`). Nobody: the thread sleeps.
static DEMAND: Lazy<Mutex<Vec<String>>> = Lazy::new(|| Mutex::new(Vec::new()));
/// A window started or stopped showing telemetry (hardware tile, Quick Toggles, Windows menu,
/// system monitor). With no window left the telemetry thread parks: no PDH, WMI or radio queries.
pub fn set_demand(label: &str, wanted: bool) {
    let wake = {
        let mut demand = DEMAND.lock();
        let was_idle = demand.is_empty();
        demand.retain(|l| l != label);
        if wanted {
            demand.push(label.to_string());
        }
        was_idle && wanted
    };
    if wake {
        if let Some(thread) = THREAD.get() {
            thread.unpark();
        }
    }
}

/// One sample every 5 s instead of every second while the dock is away, and a fresh one the moment
/// it comes back (the PDH GPU query, WMI and the radios are the costly parts of a sample).
pub fn set_dock_hidden(hidden: bool) {
    use std::sync::atomic::Ordering;
    if DOCK_HIDDEN.swap(hidden, Ordering::SeqCst) && !hidden {
        if let Some(thread) = THREAD.get() {
            thread.unpark();
        }
    }
}

const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
static CORES: Lazy<Mutex<Vec<f64>>> = Lazy::new(|| Mutex::new(Vec::new()));
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessMemory {
    /// Executable name without ".exe".
    pub name: String,
    /// Private working set, summed over every process of that name (Task Manager's "Memory").
    pub bytes: f64,
    pub processes: u32,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DriveSpace {
    pub root: String,
    pub free_gb: f64,
    pub total_gb: f64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SystemDetails {
    pub cores: Vec<f64>,
    pub top_memory: Vec<ProcessMemory>,
    pub drives: Vec<DriveSpace>,
    pub gpu_name: Option<String>,
}

/// `chrome`, `chrome#1`, … grouped; `_Total` and `Idle` dropped; biggest first.
fn group_processes(instances: Vec<(String, f64)>, top: usize) -> Vec<ProcessMemory> {
    let mut groups: Vec<ProcessMemory> = Vec::new();
    for (name, bytes) in instances {
        let base = name.split('#').next().unwrap_or_default();
        if base.is_empty() || base == "_Total" || base == "Idle" {
            continue;
        }
        match groups.iter_mut().find(|g| g.name.eq_ignore_ascii_case(base)) {
            Some(g) => {
                g.bytes += bytes;
                g.processes += 1;
            }
            None => groups.push(ProcessMemory { name: base.to_string(), bytes, processes: 1 }),
        }
    }
    groups.sort_by(|a, b| b.bytes.total_cmp(&a.bytes));
    groups.truncate(top);
    groups
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessCpu {
    pub name: String,
    /// Share of the whole CPU (all cores), 0..100.
    pub percent: f64,
    pub processes: u32,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TopProcesses {
    pub cpu: Vec<ProcessCpu>,
    pub memory: Vec<ProcessMemory>,
}

/// `\Process(*)\% Processor Time` is per core (8 cores at full load = 800): back to 0..100.
fn whole_cpu(per_core_sum: f64, cores: usize) -> f64 {
    (per_core_sum / cores.max(1) as f64).clamp(0.0, 100.0)
}

fn read(path: impl AsRef<std::path::Path>) -> Option<String> {
    std::fs::read_to_string(path).ok().map(|s| s.trim().to_string())
}

fn number(path: impl AsRef<std::path::Path>) -> Option<f64> {
    read(path)?.parse().ok()
}

/// (busy, all) ticks of the whole processor, then of each core. Pure.
fn cpu_ticks(stat: &str) -> Vec<(u64, u64)> {
    stat.lines()
        .take_while(|l| l.starts_with("cpu"))
        .map(|l| {
            // user nice system idle iowait irq softirq steal
            let n: Vec<u64> = l.split_whitespace().skip(1).take(8).filter_map(|v| v.parse().ok()).collect();
            let all: u64 = n.iter().sum();
            (all - n.get(3).unwrap_or(&0) - n.get(4).unwrap_or(&0), all)
        })
        .collect()
}

#[derive(Default)]
struct CpuMeter {
    last: Vec<(u64, u64)>,
}

impl CpuMeter {
    /// Whole processor, then each core, in percent.
    fn sample(&mut self) -> Vec<f64> {
        let now = cpu_ticks(&read("/proc/stat").unwrap_or_default());
        let out = now.iter().enumerate().map(|(i, n)| self.last.get(i).map_or(0.0, |l| n.0.saturating_sub(l.0) as f64 * 100.0 / n.1.saturating_sub(l.1).max(1) as f64)).collect();
        self.last = now;
        out
    }
}

/// The interface of the default route (lowest metric). Pure.
fn default_route(route: &str) -> Option<String> {
    let rows = route.lines().skip(1).map(|l| l.split_whitespace().collect::<Vec<_>>());
    rows.filter(|c| c.len() > 7 && c[1] == "00000000" && c[7] == "00000000").min_by_key(|c| c[6].parse::<u32>().unwrap_or(u32::MAX)).map(|c| c[0].to_string())
}

fn route() -> Option<String> {
    default_route(&read("/proc/net/route")?).or_else(|| {
        // Only IPv6: the last column names the interface.
        read("/proc/net/ipv6_route")?.lines().map(|l| l.split_whitespace().collect::<Vec<_>>()).find(|c| c.len() == 10 && c[0].bytes().all(|b| b == b'0') && c[1] == "00" && c[9] != "lo").map(|c| c[9].to_string())
    })
}

fn is_wifi(interface: &str) -> bool {
    std::path::Path::new(&format!("/sys/class/net/{interface}/wireless")).exists()
}

pub fn network_connection() -> (&'static str, Option<String>) {
    let Some(i) = route() else { return ("disconnected", None) };
    // A VPN carries the route: what is under it is what the tile shows.
    let physical = |i: &str| std::path::Path::new(&format!("/sys/class/net/{i}/device")).exists();
    let up = |i: &str| read(format!("/sys/class/net/{i}/operstate")).as_deref() == Some("up");
    let under = || std::fs::read_dir("/sys/class/net").ok()?.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| physical(n) && up(n)).min_by_key(|n| is_wifi(n));
    let i = if physical(&i) { i } else { under().unwrap_or(i) };
    (if is_wifi(&i) { "wifi" } else { "ethernet" }, Some(i))
}

#[derive(Default)]
struct NetMeter {
    last: Option<(Instant, String, f64, f64)>,
}

impl NetMeter {
    /// (up, down) bytes a second on the default route's interface.
    fn sample(&mut self) -> (f64, f64) {
        let Some(i) = route() else {
            self.last = None;
            return (0.0, 0.0);
        };
        let count = |k: &str| number(format!("/sys/class/net/{i}/statistics/{k}_bytes")).unwrap_or(0.0);
        let now = (Instant::now(), i.clone(), count("tx"), count("rx"));
        let out = self.last.as_ref().filter(|l| l.1 == i).map_or((0.0, 0.0), |l| {
            let s = now.0.duration_since(l.0).as_secs_f64().max(0.001);
            (((now.2 - l.2) / s).max(0.0), ((now.3 - l.3) / s).max(0.0))
        });
        self.last = Some(now);
        out
    }
}

/// (used, total, percent), in GB. Pure but for the file.
fn mem_of(info: &str) -> (f64, f64, f64) {
    let kb = |k: &str| info.lines().find_map(|l| l.strip_prefix(k)?.trim().strip_suffix("kB")?.trim().parse::<f64>().ok()).unwrap_or(0.0);
    let (total, free) = (kb("MemTotal:") / 1048576.0, kb("MemAvailable:") / 1048576.0);
    (total - free, total, if total > 0.0 { (total - free) * 100.0 / total } else { 0.0 })
}

pub fn memory() -> (f64, f64, f64) {
    mem_of(&read("/proc/meminfo").unwrap_or_default())
}

fn space(path: &str) -> Option<(f64, f64)> {
    let s = rustix::fs::statvfs(path).ok()?;
    (s.f_blocks > 0).then(|| (s.f_bavail as f64 * s.f_frsize as f64 / GIB, s.f_blocks as f64 * s.f_frsize as f64 / GIB))
}

/// (there is one, percent, plugged in)
fn battery() -> (bool, Option<u8>, bool) {
    let mut found = (false, None, false);
    for e in std::fs::read_dir("/sys/class/power_supply").into_iter().flatten().flatten() {
        let p = e.path();
        match read(p.join("type")).as_deref() {
            // A mouse or a gamepad has one too (scope: Device).
            Some("Battery") if read(p.join("scope")).as_deref() != Some("Device") => {
                found.0 = true;
                found.1 = number(p.join("capacity")).map(|c| c.clamp(0.0, 100.0) as u8);
                found.2 |= matches!(read(p.join("status")).as_deref(), Some("Charging" | "Full" | "Not charging"));
            }
            Some("Mains" | "USB") => found.2 |= number(p.join("online")) == Some(1.0),
            _ => {}
        }
    }
    found
}

// The processor's temperature.

fn cpu_temp() -> Option<f64> {
    static AT: Lazy<Option<std::path::PathBuf>> = Lazy::new(|| {
        let all: Vec<_> = std::fs::read_dir("/sys/class/hwmon").ok()?.flatten().map(|e| e.path()).collect();
        ["k10temp", "zenpower", "coretemp", "cpu_thermal"].iter().find_map(|n| all.iter().find(|p| read(p.join("name")).as_deref() == Some(n))).map(|p| p.join("temp1_input"))
    });
    number(AT.as_ref()?).map(|t| t / 1000.0).filter(|t| (1.0..=125.0).contains(t))
}

// The graphics card.

struct Card {
    device: std::path::PathBuf,
    vram: f64,
}

/// The card with the most memory of its own: a processor's own graphics has next to none.
fn card() -> Option<&'static Card> {
    static CARD: Lazy<Option<Card>> = Lazy::new(|| {
        let cards = std::fs::read_dir("/sys/class/drm").ok()?.flatten().filter(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            n.strip_prefix("card").is_some_and(|r| r.bytes().all(|b| b.is_ascii_digit()))
        });
        cards.map(|e| e.path().join("device")).map(|device| Card { vram: number(device.join("mem_info_vram_total")).unwrap_or(0.0), device }).max_by(|a, b| a.vram.total_cmp(&b.vram))
    });
    CARD.as_ref()
}

/// (busy percent, memory used in bytes). NVIDIA's own driver only tells them to its tool.
fn gpu() -> (Option<f64>, Option<f64>) {
    let Some(c) = card() else { return (None, None) };
    if let Some(busy) = number(c.device.join("gpu_busy_percent")) {
        return (Some(busy), number(c.device.join("mem_info_vram_used")));
    }
    let Some(v) = nvidia("utilization.gpu,memory.used") else { return (None, None) };
    (v.first().copied(), v.get(1).map(|m| m * 1048576.0))
}

fn nvidia(what: &str) -> Option<Vec<f64>> {
    static THERE: Lazy<bool> = Lazy::new(|| proc::which("nvidia-smi").is_some());
    let out = THERE.then(|| proc::output("nvidia-smi", &[&format!("--query-gpu={what}"), "--format=csv,noheader,nounits"]))??;
    Some(out.lines().next()?.split(',').filter_map(|v| v.trim().parse().ok()).collect())
}

/// wgpu chooses the card by itself.
pub fn graphics_cards() -> Vec<(i32, u32)> {
    Vec::new()
}

/// Name and memory (bytes) of the card.
pub fn gpu_adapter() -> Option<(String, f64)> {
    let c = card()?;
    let id = |f: &str| read(c.device.join(f)).map(|v| v.trim_start_matches("0x").to_lowercase());
    let (vendor, device) = (id("vendor")?, id("device")?);
    let named = || {
        let ids = read("/usr/share/hwdata/pci.ids").or_else(|| read("/usr/share/misc/pci.ids"))?;
        pci_name(&ids, &vendor, &device)
    };
    let brand = match vendor.as_str() {
        "1002" => "AMD",
        "10de" => "NVIDIA",
        "8086" => "Intel",
        _ => "GPU",
    };
    let vram = if c.vram > 0.0 { c.vram } else { nvidia("memory.total").and_then(|v| v.first().copied()).unwrap_or(0.0) * 1048576.0 };
    Some((named().map_or(brand.to_string(), |n| format!("{brand} {n}")), vram))
}

/// `Navi 48 [Radeon RX 9070/9070 XT/9070 GRE]` -> `Radeon RX 9070/9070 XT/9070 GRE`. Pure.
fn pci_name(ids: &str, vendor: &str, device: &str) -> Option<String> {
    let of = ids.lines().skip_while(|l| !l.starts_with(vendor)).skip(1).take_while(|l| l.starts_with('\t') || l.starts_with('#'));
    let line = of.into_iter().find_map(|l| l.strip_prefix('\t')?.strip_prefix(device))?.trim();
    Some(line.split_once('[').and_then(|(_, r)| r.split_once(']')).map_or(line, |(n, _)| n).to_string())
}

// The keyboard's languages.

const LAYOUTS: bus::At = ("org.kde.keyboard", "/Layouts", "org.kde.KeyboardLayouts");

fn installed_layouts() -> Vec<(String, String, String)> {
    if !bus::has(bus::session(), LAYOUTS.0) {
        return Vec::new();
    }
    bus::ask(bus::session(), LAYOUTS, "getLayoutsList", &()).unwrap_or_default()
}

/// "FR", "US": the user's own label when there is one.
fn code((short, label, _): &(String, String, String)) -> String {
    (if label.is_empty() { short } else { label }).to_uppercase()
}

pub fn keyboard_layout() -> String {
    let all = installed_layouts();
    let at: u32 = bus::ask(bus::session(), LAYOUTS, "getLayout", &()).unwrap_or(0);
    all.get(at as usize).or(all.first()).map(code).unwrap_or_default()
}

pub fn keyboard_layouts() -> Vec<KeyboardLayoutEntry> {
    let at: u32 = bus::ask(bus::session(), LAYOUTS, "getLayout", &()).unwrap_or(0);
    installed_layouts().iter().enumerate().map(|(i, l)| KeyboardLayoutEntry { hkl: i as i64, code: code(l), name: l.2.clone(), active: i as u32 == at }).collect()
}

pub fn set_keyboard_layout(hkl: i64) -> Result<(), String> {
    if hkl < 0 || hkl as usize >= installed_layouts().len() {
        return Err("this keyboard is not installed".into());
    }
    bus::call(bus::session(), LAYOUTS, "setLayout", &(hkl as u32,)).map(drop)
}

// Radios.

const NM: bus::At = ("org.freedesktop.NetworkManager", "/org/freedesktop/NetworkManager", "org.freedesktop.NetworkManager");

fn bluetooth_adapter() -> Option<String> {
    let all: HashMap<OwnedObjectPath, HashMap<String, HashMap<String, zbus::zvariant::OwnedValue>>> = bus::ask(bus::system(), ("org.bluez", "/", "org.freedesktop.DBus.ObjectManager"), "GetManagedObjects", &()).ok()?;
    all.into_iter().filter(|(_, i)| i.contains_key("org.bluez.Adapter1")).map(|(p, _)| p.to_string()).min()
}

fn radios() -> RadioStatus {
    let wifi = std::fs::read_dir("/sys/class/net").into_iter().flatten().flatten().any(|e| e.path().join("wireless").exists());
    RadioStatus {
        wifi: wifi.then(|| bus::get(bus::system(), NM, "WirelessEnabled")).flatten(),
        bluetooth: bluetooth_adapter().and_then(|p| bus::get(bus::system(), ("org.bluez", &p, "org.bluez.Adapter1"), "Powered")),
        hotspot: wifi.then(|| hotspot().is_some()),
    }
}

/// `kind`: "wifi" | "bluetooth".
pub fn set_radio(kind: &str, on: bool) -> Result<(), String> {
    match kind {
        "wifi" => bus::set(bus::system(), NM, "WirelessEnabled", on.into()),
        "bluetooth" => {
            let p = bluetooth_adapter().ok_or("no bluetooth radio found")?;
            bus::set(bus::system(), ("org.bluez", &p, "org.bluez.Adapter1"), "Powered", on.into())
        }
        _ => Err(format!("unknown radio '{kind}'")),
    }
}

/// The connection that shares the network, when it is on.
fn hotspot() -> Option<String> {
    let active = proc::output("nmcli", &["-t", "-f", "NAME,TYPE", "connection", "show", "--active"])?;
    active.lines().filter_map(|l| l.strip_suffix(":802-11-wireless")).find(|n| proc::output("nmcli", &["-g", "802-11-wireless.mode", "connection", "show", n]).is_some_and(|m| m.trim() == "ap")).map(String::from)
}

pub fn set_hotspot(on: bool) -> Result<(), String> {
    let run = |a: &[&str]| proc::output("nmcli", a).map(drop).ok_or_else(|| "NetworkManager refused the hotspot".to_string());
    match (on, hotspot()) {
        (true, None) => run(&["device", "wifi", "hotspot"]),
        (false, Some(name)) => run(&["connection", "down", &name]),
        _ => Ok(()),
    }
}

pub fn start(sink: Sink) {
    let run = move || {
        let _ = THREAD.set(std::thread::current());
        let (mut cpu, mut net) = (CpuMeter::default(), NetMeter::default());
        cpu.sample();
        let (mut radio, mut connection, mut disk) = (RadioStatus::default(), ("disconnected", None), (0.0, 0.0));
        let card = gpu_adapter();
        let mut tick: u64 = 0;
        loop {
            if tick % 5 == 0 {
                radio = radios();
            }
            if tick % 2 == 0 {
                connection = network_connection();
            }
            if tick % 30 == 0 {
                disk = space(&proc::home().to_string_lossy()).or_else(|| space("/")).unwrap_or_default();
            }
            let (ram_used_gb, ram_total_gb, ram_percent) = memory();
            let (net_up_bps, net_down_bps) = net.sample();
            let (has_battery, battery_percent, charging) = battery();
            let (gpu_percent, vram) = gpu();
            let mut cores = cpu.sample();
            let cpu_percent = if cores.is_empty() { 0.0 } else { cores.remove(0) };
            *CORES.lock() = cores;
            let sample = TelemetrySample {
                ts: chrono::Utc::now().timestamp_millis(),
                cpu_percent,
                ram_used_gb,
                ram_total_gb,
                ram_percent,
                cpu_temp_c: cpu_temp(),
                net_up_bps,
                net_down_bps,
                has_battery,
                battery_percent,
                charging,
                disk_free_gb: disk.0,
                disk_total_gb: disk.1,
                keyboard_layout: keyboard_layout(),
                radios: radio.clone(),
                network_type: connection.0,
                network_adapter: connection.1.clone(),
                gpu_percent,
                vram_used_gb: vram.map(|b| b / GIB),
                vram_total_gb: card.as_ref().filter(|c| c.1 > 0.0).map(|c| c.1 / GIB),
            };
            if let Ok(value) = serde_json::to_value(&sample) {
                sink.emit("telemetry:sample", value);
            }
            tick += 1;
            let hidden = DOCK_HIDDEN.load(std::sync::atomic::Ordering::SeqCst);
            std::thread::park_timeout(if hidden { HIDDEN_EVERY } else if super::os::eco() { ECO_EVERY } else { VISIBLE_EVERY });
            // No tile shows telemetry: sleep until one does (`set_demand` unparks).
            while DEMAND.lock().is_empty() {
                std::thread::park();
            }
        }
    };
    if let Err(err) = std::thread::Builder::new().name("lucent-telemetry".into()).spawn(run) {
        super::exit_log(&format!("[lucent] spawn telemetry thread failed: {err}"));
    }
}

/// The disks that hold files of the user's: real ones, each once.
fn drives() -> Vec<DriveSpace> {
    let mounts = read("/proc/self/mounts").unwrap_or_default();
    let mut seen: Vec<&str> = Vec::new();
    let mut out = Vec::new();
    for l in mounts.lines() {
        let c: Vec<&str> = l.split(' ').collect();
        let (Some(dev), Some(at)) = (c.first(), c.get(1)) else { continue };
        if !dev.starts_with("/dev/") || dev.starts_with("/dev/loop") || at.starts_with("/boot") || at.starts_with("/efi") || seen.contains(dev) {
            continue;
        }
        let at = at.replace("\\040", " ");
        if let Some((free_gb, total_gb)) = space(&at) {
            seen.push(dev);
            out.push(DriveSpace { root: at, free_gb, total_gb });
        }
    }
    out
}

/// (name, processor ticks, private memory in bytes) of each program.
fn processes() -> Vec<(u32, String, u64, f64)> {
    let page = rustix::param::page_size() as f64;
    proc::pids()
        .into_iter()
        .filter_map(|pid| {
            let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
            let rest: Vec<&str> = stat.rsplit_once(')')?.1.split_whitespace().collect();
            let ticks = rest.get(11)?.parse::<u64>().ok()? + rest.get(12)?.parse::<u64>().ok()?;
            let m: Vec<f64> = read(format!("/proc/{pid}/statm"))?.split_whitespace().filter_map(|v| v.parse().ok()).collect();
            // The kernel's threads have none.
            let own = (m.get(1)? - m.get(2)?).max(0.0) * page;
            (m[0] > 0.0).then(|| Some((pid, proc::name(pid)?, ticks, own)))?
        })
        .collect()
}

pub fn top_processes(top: usize) -> TopProcesses {
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
    let (start, before) = (Instant::now(), processes().into_iter().map(|p| (p.0, p.2)).collect::<HashMap<_, _>>());
    std::thread::sleep(Duration::from_millis(500));
    let now = processes();
    let s = start.elapsed().as_secs_f64();
    let hz = rustix::param::clock_ticks_per_second() as f64;
    let busy = now.iter().filter_map(|p| Some((p.1.clone(), p.2.saturating_sub(*before.get(&p.0)?) as f64 * 100.0 / hz / s))).collect();
    TopProcesses {
        cpu: group_processes(busy, top).into_iter().map(|p| ProcessCpu { name: p.name, percent: whole_cpu(p.bytes, cores), processes: p.processes }).collect(),
        memory: group_processes(now.into_iter().map(|p| (p.1, p.3)).collect(), top),
    }
}

/// Flyout snapshot: polled every 2 s while the system monitor flyout is open.
pub fn details() -> SystemDetails {
    static GPU_NAME: Lazy<Option<String>> = Lazy::new(|| gpu_adapter().map(|g| g.0));
    SystemDetails { cores: CORES.lock().clone(), top_memory: group_processes(processes().into_iter().map(|p| (p.1, p.3)).collect(), 5), drives: drives(), gpu_name: GPU_NAME.clone() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_kernels_files_are_read() {
        assert_eq!(cpu_ticks("cpu  10 0 10 70 10 0 0 0 0 0\ncpu0 1 1 1 1 1 0 0 0\nintr 5"), vec![(20, 100), (3, 5)]);
        let route = "Iface Destination Gateway Flags RefCnt Use Metric Mask MTU\nwlan0 00000000 01 3 0 0 600 00000000 0\neth0 00000000 01 3 0 0 100 00000000 0\neth0 0000A8C0 0 1 0 0 100 00FFFFFF 0";
        assert_eq!(default_route(route).as_deref(), Some("eth0"));
        assert_eq!(mem_of("MemTotal: 2097152 kB\nMemFree: 1 kB\nMemAvailable: 1048576 kB"), (1.0, 2.0, 50.0));
        assert_eq!(pci_name("1001  X\n\t7550  no\n1002  AMD\n\t7550  Navi 48 [Radeon RX 9070]\n\t\t1 2 x\n", "1002", "7550").as_deref(), Some("Radeon RX 9070"));
    }

    #[test]
    fn this_pc_is_measured() {
        assert!(memory().1 > 0.5);
        assert!(!drives().is_empty());
        assert!(!top_processes(3).memory.is_empty());
    }
}
