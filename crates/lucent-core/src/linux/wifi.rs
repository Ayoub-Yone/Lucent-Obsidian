//! Wi-Fi networks, through NetworkManager's command line tool: it asks the desktop for a password when one is missing.

use serde::Serialize;

use super::proc;

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct WifiNetwork {
    pub ssid: String,
    /// 0..=100 (Windows' link quality).
    pub signal: u32,
    pub secured: bool,
    pub connected: bool,
    /// Windows has a saved profile: one click connects.
    pub saved: bool,
}

/// One row per SSID (Windows lists a network once per profile plus once bare): the connected / saved
/// entry wins, then the best signal. Hidden networks (empty SSID) are dropped. Connected first, then signal.
pub fn merge(raw: Vec<WifiNetwork>) -> Vec<WifiNetwork> {
    let mut out: Vec<WifiNetwork> = Vec::new();
    for n in raw.into_iter().filter(|n| !n.ssid.is_empty()) {
        match out.iter_mut().find(|o| o.ssid == n.ssid) {
            Some(o) => {
                o.connected |= n.connected;
                o.saved |= n.saved;
                o.signal = o.signal.max(n.signal);
            }
            None => out.push(n),
        }
    }
    out.sort_by(|a, b| b.connected.cmp(&a.connected).then(b.signal.cmp(&a.signal)).then(a.ssid.cmp(&b.ssid)));
    out
}

/// A new adapter scan is due: none yet, or the last one is 20 s old. Windows only refreshes its list on its own
/// schedule, so a menu that never asked showed the connected network alone until Wi-Fi was turned off and on.
pub fn scan_due() -> bool {
    static LAST: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    let due = last.is_none_or(|t| t.elapsed() >= std::time::Duration::from_secs(20));
    if due {
        *last = Some(std::time::Instant::now());
    }
    due
}

/// The fields of a `nmcli -t` line (`\:` is a colon in a name). Pure.
fn fields(line: &str) -> Vec<String> {
    let (mut out, mut it) = (vec![String::new()], line.chars());
    while let Some(c) = it.next() {
        match c {
            '\\' => out.last_mut().expect("never empty").extend(it.next()),
            ':' => out.push(String::new()),
            c => out.last_mut().expect("never empty").push(c),
        }
    }
    out
}

fn nmcli(args: &[&str]) -> Result<String, String> {
    let o = std::process::Command::new("nmcli").args(args).env("LC_ALL", "C.UTF-8").stdin(std::process::Stdio::null()).output().map_err(|_| "NetworkManager is not installed")?;
    if o.status.success() { Ok(String::from_utf8_lossy(&o.stdout).into_owned()) } else { Err(String::from_utf8_lossy(&o.stderr).trim().trim_start_matches("Error: ").to_string()) }
}

pub fn list(rescan: bool) -> Result<Vec<WifiNetwork>, String> {
    if proc::output("nmcli", &["-t", "-f", "TYPE", "device"]).is_none_or(|t| !t.lines().any(|l| l == "wifi")) {
        return Err("no Wi-Fi adapter".into());
    }
    let saved: Vec<String> = nmcli(&["-t", "-f", "TYPE,NAME", "connection", "show"])?.lines().map(fields).filter(|f| f[0].contains("wireless")).filter_map(|f| f.into_iter().nth(1)).collect();
    let raw = nmcli(&["-t", "-f", "IN-USE,SIGNAL,SECURITY,SSID", "device", "wifi", "list", "--rescan", if rescan { "yes" } else { "no" }])?
        .lines()
        .map(fields)
        .filter(|f| f.len() >= 4 && !f[3].is_empty())
        .map(|f| WifiNetwork { connected: f[0] == "*", signal: f[1].parse().unwrap_or(0), secured: !f[2].is_empty() && f[2] != "--", saved: saved.contains(&f[3]), ssid: f[3].clone() })
        .collect();
    Ok(merge(raw))
}

pub fn connect(ssid: &str) -> Result<(), String> {
    let known = nmcli(&["-t", "-f", "TYPE,NAME", "connection", "show"])?.lines().map(fields).any(|f| f[0].contains("wireless") && f.get(1).is_some_and(|n| n == ssid));
    if known {
        return nmcli(&["connection", "up", "id", ssid]).map(drop);
    }
    // The desktop's own network agent asks for the password.
    nmcli(&["device", "wifi", "connect", ssid]).map(drop)
}

pub fn disconnect() -> Result<(), String> {
    let device = nmcli(&["-t", "-f", "TYPE,STATE,DEVICE", "device"])?.lines().map(fields).find(|f| f[0] == "wifi" && f[1] == "connected").and_then(|f| f.into_iter().nth(2)).ok_or("not connected")?;
    nmcli(&["device", "disconnect", &device]).map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_colon_in_a_network_name_stays_in_it() {
        assert_eq!(fields(r"*:80:WPA2:Caf\:é \\ 5G"), ["*", "80", "WPA2", r"Café \ 5G".replace("Café", "Caf:é").as_str()]);
    }
}
