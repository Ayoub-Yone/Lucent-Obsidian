//! CPU temperature from HWiNFO or MSI Afterburner, while the user has one open: HWiNFO writes the readings ticked
//! « Report value in Gadget » to the registry, Afterburner shares all of its own in memory. HWiNFO's shared memory is
//! left out because its free version stops it after 12 hours.

use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, FILETIME};
use windows::Win32::System::Memory::{
    FILE_MAP_READ, MEM_COMMIT, MEMORY_BASIC_INFORMATION, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, OpenFileMappingW,
    UnmapViewOfFile, VirtualQuery,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, RRF_RT_REG_SZ, RegCloseKey, RegGetValueW, RegOpenKeyExW, RegQueryInfoKeyW,
};
use windows::core::{PCWSTR, w};

use super::{from_wide, wide};

/// Older readings are a program that closed or stopped: no temperature.
const MAX_AGE_SECS: u64 = 30;
/// Pause between two searches of HWiNFO's registry list that find no CPU temperature.
const SEARCH_EVERY: Duration = Duration::from_secs(30);

/// Owned by the telemetry thread.
#[derive(Default)]
pub(super) struct CpuSensors {
    gadget: Gadget,
}

impl CpuSensors {
    /// °C, from the first program that answers. With none open: a registry lookup and a failed open.
    pub(super) fn cpu_temp(&mut self) -> Option<f64> {
        let now = chrono::Utc::now().timestamp();
        let mut hwinfo = || {
            let key = GadgetKey::open()?;
            fresh(key.written()?, now).then(|| self.gadget.temp(Instant::now(), |name, n| key.text(name, n)))?
        };
        hwinfo().or_else(|| Some(afterburner_temp(&afterburner_memory()?, now)?.0))
    }
}

// ---------------------------------------------------------------------------------------------
// What counts as a CPU temperature
// ---------------------------------------------------------------------------------------------

/// `time`: Unix seconds of the program's last update.
fn fresh(time: i64, now: i64) -> bool {
    now.abs_diff(time) <= MAX_AGE_SECS
}

/// HWiNFO's own CPU sensors, « CPU [#0]: AMD Ryzen 7 9800X3D: Enhanced ». A mainboard has a « CPU Package » too.
fn is_cpu(sensor: &str) -> bool {
    sensor.starts_with("CPU [#")
}

/// How well a temperature of a CPU sensor stands for the whole chip, best first. Tdie before Tctl: HWiNFO lists them
/// apart only on a Ryzen whose Tctl has an offset (+10 to +27 °C) for the fan curve.
fn rank(label: &str) -> Option<usize> {
    const WHOLE: [&str; 5] = ["CPU (Tctl/Tdie)", "CPU Package", "CPU (Tdie)", "CPU (Tctl)", "CPU Die (average)"];
    WHOLE.iter().position(|w| *w == label).or_else(|| {
        // « Core0 (CCD1) », « Core Max », « P-core 3 », « CPU CCD1 (Tdie) », not « Core 0 Distance to TjMAX ».
        let core = label.starts_with("Core") || label.contains("-core ") || label.starts_with("CPU CCD");
        (core && !label.contains("Distance")).then_some(WHOLE.len())
    })
}

/// The reading in °C. The degree sign comes in the PC's code page, so anything but ASCII may stand before C or F.
/// 0 is a sensor the program could not read, other values outside -20..150 °C are garbage (`FLT_MAX` too).
fn celsius(value: f64, unit: &str) -> Option<f64> {
    let (degree, c) = match unit.strip_suffix('C') {
        Some(degree) => (degree, value),
        None => (unit.strip_suffix('F')?, (value - 32.0) / 1.8),
    };
    let known = degree.chars().all(|d| !d.is_ascii() || d == '?');
    (known && value != 0.0 && c != 0.0 && (-20.0..150.0).contains(&c)).then_some(c)
}

// ---------------------------------------------------------------------------------------------
// MSI Afterburner's shared memory, laid out in `MAHMSharedMemory.h` (its SDK folder)
// ---------------------------------------------------------------------------------------------

// MAHM_SHARED_MEMORY_HEADER: signature, version, header size, entry count, entry size, time (32-bit), GPU entries.
const MAHM_HEADER: usize = 32;
/// Five texts of MAX_PATH, then value, limits, flags, core and source id.
const MAHM_ENTRY: u32 = 5 * 260 + 24;
const MAHM_CPU_TEMPERATURE: u32 = 0x80;

struct View(MEMORY_MAPPED_VIEW_ADDRESS);

impl Drop for View {
    fn drop(&mut self) {
        unsafe {
            let _ = UnmapViewOfFile(self.0);
        }
    }
}

/// Copy of the memory, up to the end of its last entry. No lock is taken: a copy during which the header changed is
/// dropped.
fn afterburner_memory() -> Option<Vec<u8>> {
    let view = unsafe {
        let mapping = OpenFileMappingW(FILE_MAP_READ.0, false, w!("MAHMSharedMemory")).ok()?;
        // The view keeps the memory alive without the handle.
        let view = View(MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, 0));
        let _ = CloseHandle(mapping);
        view
    };
    let start = view.0.Value as *const u8;
    if start.is_null() {
        return None;
    }
    let mut info = MEMORY_BASIC_INFORMATION::default();
    let known = unsafe { VirtualQuery(Some(start.cast()), &mut info, std::mem::size_of::<MEMORY_BASIC_INFORMATION>()) };
    let mapped = if known != 0 && info.State == MEM_COMMIT { info.RegionSize } else { 0 };
    // Copied through the pointer: Afterburner writes there, so no slice may point into it.
    let copy = |len: usize| {
        (len <= mapped).then(|| {
            let mut bytes = vec![0u8; len];
            unsafe { std::ptr::copy_nonoverlapping(start, bytes.as_mut_ptr(), len) };
            bytes
        })
    };
    let bytes = copy(afterburner_length(&copy(MAHM_HEADER)?)?)?;
    (bytes.get(..MAHM_HEADER)? == copy(MAHM_HEADER)?).then_some(bytes)
}

/// The memory is packed, so every field is copied out of the bytes.
fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    bytes.get(at..)?.first_chunk().copied().map(u32::from_le_bytes)
}

/// Text field of MAX_PATH bytes, up to its NUL.
fn text_at(bytes: &[u8], at: usize) -> Option<&[u8]> {
    bytes.get(at..)?.get(..260)?.split(|b| *b == 0).next()
}

/// End of the last entry, from the header.
fn afterburner_length(mem: &[u8]) -> Option<usize> {
    let at = |at| u32_at(mem, at);
    // 'MAHM' as a number; 0xDEAD while Afterburner closes. Major version 2 has this layout.
    if at(0)? != 0x4D41_484D || at(4)? >> 16 != 2 || (at(8)? as usize) < MAHM_HEADER || at(16)? < MAHM_ENTRY {
        return None;
    }
    usize::try_from(at(8)? as u64 + at(16)? as u64 * at(12)? as u64).ok()
}

/// (°C, source name) from a copy of Afterburner's shared memory: the whole CPU, else its hottest core.
fn afterburner_temp(mem: &[u8], now: i64) -> Option<(f64, &str)> {
    if afterburner_length(mem)? > mem.len() || !fresh(u32_at(mem, 20)?.into(), now) {
        return None;
    }
    let at = |at| u32_at(mem, at).map(|v| v as usize);
    let (header, count, size) = (at(8)?, at(12)?, at(16)?);
    let readings = (0..count).filter_map(|i| {
        let entry = mem.get(header + i * size..)?;
        let name = std::str::from_utf8(text_at(entry, 0)?).ok()?;
        let cpu = u32_at(entry, 1320)? == MAHM_CPU_TEMPERATURE;
        // The core is u32::MAX for the whole CPU.
        let rank = if name == "CPU temperature" || cpu && u32_at(entry, 1316)? == u32::MAX { 0 } else if cpu { 1 } else { return None };
        let c = celsius(f32::from_bits(u32_at(entry, 1300)?).into(), &String::from_utf8_lossy(text_at(entry, 260)?))?;
        Some((rank, c, name))
    });
    readings.min_by(|a, b| a.0.cmp(&b.0).then(b.1.total_cmp(&a.1))).map(|(_, c, name)| (c, name))
}

// ---------------------------------------------------------------------------------------------
// HWiNFO's registry list (« Gadget »): Sensor0, Label0, Value0, Sensor1…, for the readings the user ticked there
// ---------------------------------------------------------------------------------------------

/// Where the CPU temperature is in the list: several hundred values, too many to read each time.
#[derive(Default)]
struct Gadget {
    /// (number, label); several for two CPUs, or for cores without a reading for the whole chip.
    picked: Vec<(u32, String)>,
    search_after: Option<Instant>,
}

impl Gadget {
    /// °C. `text` reads one value of the list, `("Label", 127)` for « Label127 ».
    fn temp(&mut self, now: Instant, text: impl Fn(&str, u32) -> Option<String>) -> Option<f64> {
        let value = |n| parse(&text("Value", n)?);
        // The numbers move when the user ticks other readings: each one is checked, sensor included.
        let same = |n, label: &str| text("Sensor", n).is_some_and(|s| is_cpu(&s)) && text("Label", n).is_some_and(|l| l == label);
        let known: Option<Vec<f64>> = self.picked.iter().map(|(n, label)| value(*n).filter(|_| same(*n, label))).collect();
        if let Some(c) = known.and_then(|k| k.into_iter().reduce(f64::max)) {
            return Some(c);
        }
        if self.search_after.is_some_and(|t| now < t) {
            return None;
        }
        let mut found = Vec::new();
        for n in 0.. {
            let Some(sensor) = text("Sensor", n) else { break };
            if !is_cpu(&sensor) {
                continue;
            }
            let Some(label) = text("Label", n) else { continue };
            if let (Some(rank), Some(c)) = (rank(&label), value(n)) {
                found.push((rank, c, n, label));
            }
        }
        let top = found.iter().map(|f| f.0).min();
        found.retain(|f| Some(f.0) == top);
        self.search_after = found.is_empty().then(|| now + SEARCH_EVERY);
        let c = found.iter().map(|f| f.1).reduce(f64::max);
        self.picked = found.into_iter().map(|(_, _, n, label)| (n, label)).collect();
        c
    }
}

/// « 60.1 °C » or « 60,1 °C » in °C.
fn parse(text: &str) -> Option<f64> {
    let (number, unit) = text.trim().split_once(' ')?;
    celsius(number.replace(',', ".").parse().ok()?, unit)
}

struct GadgetKey(HKEY);

impl GadgetKey {
    fn open() -> Option<GadgetKey> {
        let mut key = HKEY::default();
        unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, w!("SOFTWARE\\HWiNFO64\\VSB"), None, KEY_READ, &mut key) }.is_ok().then(|| GadgetKey(key))
    }

    /// Unix seconds of the last write: the key stays when HWiNFO closes.
    fn written(&self) -> Option<i64> {
        let mut ft = FILETIME::default();
        unsafe { RegQueryInfoKeyW(self.0, None, None, None, None, None, None, None, None, None, None, Some(&mut ft)) }.ok().ok()?;
        let ticks = ((ft.dwHighDateTime as u64) << 32) | ft.dwLowDateTime as u64;
        // 100 ns since 1601.
        Some((ticks / 10_000_000) as i64 - 11_644_473_600)
    }

    fn text(&self, name: &str, n: u32) -> Option<String> {
        let name = wide(&format!("{name}{n}"));
        let mut buf = [0u16; 512];
        let mut size = std::mem::size_of_val(&buf) as u32;
        unsafe { RegGetValueW(self.0, None, PCWSTR(name.as_ptr()), RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr().cast()), Some(&mut size)) }.is_ok().then(|| from_wide(&buf))
    }
}

impl Drop for GadgetKey {
    fn drop(&mut self) {
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000;
    const RYZEN: &str = "CPU [#0]: AMD Ryzen 7 9800X3D: Enhanced";
    const INTEL: &str = "CPU [#0]: Intel Core i7-14700K: DTS";
    const BOARD: &str = "ASUS ROG STRIX B850-I GAMING WIFI (Nuvoton NCT6701D)";

    fn put(mem: &mut [u8], at: usize, bytes: &[u8]) {
        mem[at..at + bytes.len()].copy_from_slice(bytes);
    }

    /// Afterburner's shared memory with these (name, value, core, source id) entries.
    fn afterburner(entries: &[(&str, f32, u32, u32)]) -> Vec<u8> {
        let mut mem = vec![0u8; 32 + entries.len() * 1324];
        for (at, v) in [(0, 0x4D41_484D), (4, 0x2_0000), (8, 32), (12, entries.len() as u32), (16, 1324), (20, NOW as u32)] {
            put(&mut mem, at, &u32::to_le_bytes(v));
        }
        for (i, (name, value, core, source)) in entries.iter().enumerate() {
            let at = 32 + i * 1324;
            put(&mut mem, at, name.as_bytes());
            put(&mut mem, at + 260, b"\xB0C");
            put(&mut mem, at + 1300, &value.to_le_bytes());
            put(&mut mem, at + 1316, &core.to_le_bytes());
            put(&mut mem, at + 1320, &source.to_le_bytes());
        }
        mem
    }

    #[test]
    fn hwinfo_order_follows_the_chip() {
        let c = |rows: &[(&str, &str, &str)]| Gadget::default().temp(Instant::now(), list(rows, &std::cell::Cell::new(0)));
        assert_eq!(c(&[(INTEL, "Core Max", "71 °C"), (INTEL, "Core 0 Distance to TjMAX", "95 °C"), (INTEL, "CPU Package", "68 °C")]), Some(68.0));
        // Without the package: the hottest core, never the distance to the limit.
        assert_eq!(c(&[(INTEL, "P-core 0", "61 °C"), (INTEL, "P-core 0 Distance to TjMAX", "90 °C"), (INTEL, "E-core 8", "64 °C")]), Some(64.0));
        assert_eq!(c(&[(RYZEN, "CPU VDDCR_SOC VRM (SVI3 TFN)", "80 °C"), (RYZEN, "Core0 (CCD1)", "53 °C"), (RYZEN, "CPU CCD1 (Tdie)", "58 °C")]), Some(58.0));
        // Tctl with its offset, on a first Ryzen.
        assert_eq!(c(&[(RYZEN, "CPU (Tctl)", "80 °C"), (RYZEN, "CPU (Tdie)", "60 °C")]), Some(60.0));
        // Two CPUs: the hottest.
        assert_eq!(c(&[("CPU [#0]: Intel Xeon", "CPU Package", "50 °C"), ("CPU [#1]: Intel Xeon", "CPU Package", "55 °C")]), Some(55.0));
        // A reading without a value gives way to the next one.
        assert_eq!(c(&[(RYZEN, "CPU (Tctl/Tdie)", "0.0 °C"), (RYZEN, "CPU CCD1 (Tdie)", "58 °C")]), Some(58.0));
    }

    #[test]
    fn units_and_absurd_values() {
        for unit in ["°C", "\u{FFFD}C", "?C", "C"] {
            assert_eq!(celsius(60.5, unit), Some(60.5), "{unit}");
        }
        assert_eq!(celsius(149.0, "°F"), Some(65.0));
        for (value, unit) in [(60.0, ""), (60.0, "K"), (60.0, "°"), (60.0, "MHz"), (60.0, "VAC"), (0.0, "°C"), (0.0, "°F"), (32.0, "°F"), (150.0, "°C"), (-21.0, "°C"), (f64::NAN, "°C"), (f64::INFINITY, "°C")] {
            assert_eq!(celsius(value, unit), None, "{value} {unit}");
        }
        assert_eq!(parse("60,1 °C"), Some(60.1));
        assert_eq!(parse("60.1 °C"), Some(60.1));
        for text in ["", "60.1", " °C", "- °C", "NaN °C", "1,234.5 °C", "93.4 W"] {
            assert_eq!(parse(text), None, "{text}");
        }
    }

    #[test]
    fn afterburner_gives_the_whole_cpu_then_its_hottest_core() {
        let cores = [("GPU1 temperature", 80.0, 0, 0), ("CPU1 temperature", 61.0, 0, 0x80), ("CPU2 temperature", 64.0, 1, 0x80)];
        assert_eq!(afterburner_temp(&afterburner(&cores), NOW), Some((64.0, "CPU2 temperature")));
        for whole in [("CPU temperature", 60.5, u32::MAX, 0x80), ("Temp. CPU", 60.5, u32::MAX, 0x80), ("CPU temperature", 60.5, 0, 0xF1)] {
            assert_eq!(afterburner_temp(&afterburner(&[&cores[..], &[whole]].concat()), NOW).map(|t| t.0), Some(60.5), "{whole:?}");
        }
        assert_eq!(afterburner_temp(&afterburner(&[("CPU temperature", f32::MAX, u32::MAX, 0x80)]), NOW), None);
    }

    #[test]
    fn afterburner_closed_or_damaged_is_no_reading() {
        let good = afterburner(&[("CPU temperature", 60.5, u32::MAX, 0x80)]);
        assert!(afterburner_temp(&good, NOW + 30).is_some());
        assert_eq!(afterburner_temp(&good, NOW + 31), None);
        // Signature, version, then the sizes and the count, absurd and zero.
        for (at, v) in [(0, 0xDEAD), (4, 0x1_0000), (8, u32::MAX), (8, 0), (12, u32::MAX), (12, 0), (16, u32::MAX), (16, 0)] {
            let mut mem = good.clone();
            put(&mut mem, at, &u32::to_le_bytes(v));
            assert_eq!(afterburner_temp(&mem, NOW), None, "{at} {v}");
        }
        for len in 0..good.len() {
            assert_eq!(afterburner_temp(&good[..len], NOW), None, "{len}");
        }
    }

    /// The registry list of these (sensor, label, value), counting the values read.
    fn list<'a>(rows: &'a [(&str, &str, &str)], reads: &'a std::cell::Cell<usize>) -> impl Fn(&str, u32) -> Option<String> + 'a {
        move |name, n| {
            reads.set(reads.get() + 1);
            let row = rows.get(n as usize)?;
            Some(match name { "Sensor" => row.0, "Label" => row.1, _ => row.2 }.to_string())
        }
    }

    #[test]
    fn the_registry_list_is_searched_once_then_followed() {
        let reads = std::cell::Cell::new(0);
        let now = Instant::now();
        let mut gadget = Gadget::default();
        let mut rows = vec![("Memory Timings", "Tcas", "30 T"); 40];
        rows.extend([(RYZEN, "CPU Die (average)", "58.6 °C"), (BOARD, "CPU Package", "90 °C"), (RYZEN, "CPU (Tctl/Tdie)", "60.1 °C")]);
        assert_eq!(gadget.temp(now, list(&rows, &reads)), Some(60.1));
        rows[42].2 = "61,5 \u{FFFD}C";
        reads.set(0);
        assert_eq!(gadget.temp(now, list(&rows, &reads)), Some(61.5));
        assert_eq!(reads.get(), 3);
        // Another reading was ticked: the mainboard's now has the number, then the CPU's label on the mainboard.
        rows.insert(0, (RYZEN, "Core VIDs", "1.2 V"));
        assert_eq!(gadget.temp(now, list(&rows, &reads)), Some(61.5));
        rows[43].0 = BOARD;
        assert_eq!(gadget.temp(now, list(&rows, &reads)), Some(58.6));
    }

    #[test]
    fn a_registry_list_without_the_cpu_is_searched_every_30_s() {
        let reads = std::cell::Cell::new(0);
        let now = Instant::now();
        let mut gadget = Gadget::default();
        assert_eq!(gadget.temp(now, list(&[(BOARD, "CPU Package", "60 °C")], &reads)), None);
        reads.set(0);
        let rows = [(INTEL, "P-core 0", "61 °C"), (INTEL, "P-core 1", "64 °C")];
        assert_eq!(gadget.temp(now + Duration::from_secs(29), list(&rows, &reads)), None);
        assert_eq!(reads.get(), 0);
        assert_eq!(gadget.temp(now + SEARCH_EVERY, list(&rows, &reads)), Some(64.0));
        // Every core is followed, not only the hottest one of the search.
        let rows = [(INTEL, "P-core 0", "70 °C"), (INTEL, "P-core 1", "64 °C")];
        assert_eq!(gadget.temp(now + SEARCH_EVERY, list(&rows, &reads)), Some(70.0));
    }

    /// Hand check with HWiNFO or MSI Afterburner open: `cargo test --lib live_cpu_sensors -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_cpu_sensors() {
        let now = chrono::Utc::now().timestamp();
        let mut gadget = Gadget::default();
        for step in ["search", "follow"] {
            let began = Instant::now();
            let key = GadgetKey::open();
            let age = key.as_ref().and_then(GadgetKey::written).map(|t| now - t);
            let temp = key.as_ref().and_then(|k| gadget.temp(Instant::now(), |name, n| k.text(name, n)));
            println!("HWiNFO registry, {step}: {temp:?} {:?}, age {age:?} s, {:?}", gadget.picked, began.elapsed());
        }

        let began = Instant::now();
        let mem = afterburner_memory();
        let temp = mem.as_deref().and_then(|m| afterburner_temp(m, now));
        let took = began.elapsed();
        let age = mem.as_deref().and_then(|m| u32_at(m, 20)).map(|t| now - i64::from(t));
        println!("MSI Afterburner: {temp:?}, age {age:?} s, {took:?}");

        let mut sensors = CpuSensors::default();
        for step in ["first", "next"] {
            let began = Instant::now();
            println!("tile, {step}: {:?}, {:?}", sensors.cpu_temp(), began.elapsed());
        }
    }
}
