//! The user's Tailscale network, as `tailscale status --json` tells it: this PC, their other devices, the exit node.

use serde_json::{Value, json};

use super::{accounts, tools};

fn exe() -> Option<std::path::PathBuf> {
    accounts::find_exe(&["tailscale.exe"])
}

pub fn read() -> Result<Value, String> {
    let Some(exe) = exe() else { return Ok(json!({ "status": "missing" })) };
    let (ok, out, err) = tools::cli(&exe, &["status", "--json"], 10)?;
    match serde_json::from_str::<Value>(&out) {
        Ok(v) if v.get("BackendState").is_some() => Ok(parse(&v)),
        // Its service is stopped: there is nobody to ask.
        _ if !ok => Ok(json!({ "status": "off", "error": err.lines().next() })),
        _ => Err("tailscale printed no status".into()),
    }
}

pub fn act(verb: &str) -> Result<(), String> {
    match verb {
        // Without flags `up` keeps every preference; the timeout covers a sign-in it would wait for.
        "up" => tools::run(exe(), &["up", "--timeout=15s"], 20),
        "down" => tools::run(exe(), &["down"], 20),
        _ => Err(format!("tailscale cannot {verb}")),
    }
}

/// `status --json` as the widget reads it. Pure.
fn parse(v: &Value) -> Value {
    let state = v["BackendState"].as_str().unwrap_or("");
    if state == "NeedsLogin" {
        return json!({ "status": "ok", "data": { "signedOut": true, "devices": [] } });
    }
    let on = state == "Running";
    let device = |d: &Value, this: bool| {
        // « laptop.tail1234.ts.net. »: the name the user gave it on Tailscale; the host name can be another.
        let dns = d["DNSName"].as_str().unwrap_or("").split('.').next().unwrap_or("");
        let name = if dns.is_empty() { d["HostName"].as_str().unwrap_or("") } else { dns };
        // Go's zero time (year 1) = connected now, or never seen.
        let seen = d["LastSeen"].as_str().filter(|s| !s.starts_with("0001"));
        json!({
            "name": name,
            "os": d["OS"],
            "ip": d["TailscaleIPs"].get(0),
            "online": on && (this || d["Online"] == true),
            "seen": seen,
            "this": this,
            "exit": d["ExitNode"] == true,
        })
    };
    let mut devices: Vec<Value> = Vec::new();
    if v["Self"].is_object() {
        devices.push(device(&v["Self"], true));
    }
    let mut peers: Vec<Value> = v["Peer"]
        .as_object()
        .into_iter()
        .flat_map(|m| m.values())
        // Somebody else's device this network is only shared with: Tailscale's own list leaves it out too.
        .filter(|d| d["ShareeNode"] != true)
        .map(|d| device(d, false))
        .filter(|d| d["name"] != "")
        .collect();
    // Online first, then the last seen, then by name: a device keeps its place from one read to the next.
    peers.sort_by_key(|d| (d["online"] != true, std::cmp::Reverse(d["seen"].as_str().unwrap_or("").to_string()), d["name"].as_str().unwrap_or("").to_string()));
    devices.extend(peers);
    let exit = devices.iter().find(|d| d["exit"] == true).map(|d| d["name"].clone());
    json!({ "status": "ok", "data": { "on": on, "exit": exit, "devices": devices } })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn peer(name: &str, online: bool, seen: &str) -> Value {
        json!({ "HostName": "HOST", "DNSName": format!("{name}.tail0.ts.net."), "OS": "linux", "Online": online, "LastSeen": seen, "TailscaleIPs": ["100.64.0.9", "fd7a::9"], "ExitNode": name == "gate" })
    }

    fn status() -> Value {
        let mut shared = peer("theirs", true, "0001-01-01T00:00:00Z");
        shared["ShareeNode"] = json!(true);
        json!({ "BackendState": "Running", "Self": peer("desk", false, "0001-01-01T00:00:00Z"),
            "Peer": { "a": peer("old", false, "2026-12-01T10:00:00Z"), "b": peer("gate", true, "0001-01-01T00:00:00Z"), "c": shared, "d": peer("late", false, "2026-12-20T10:00:00Z") } })
    }

    #[test]
    fn this_pc_comes_first_and_only_the_user_s_devices_are_listed() {
        let d = parse(&status())["data"].clone();
        let names: Vec<&str> = d["devices"].as_array().unwrap().iter().map(|x| x["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["desk", "gate", "late", "old"]);
        assert_eq!((&d["on"], &d["exit"]), (&json!(true), &json!("gate")));
        let pc = &d["devices"][0];
        assert_eq!((&pc["this"], &pc["online"], &pc["ip"], &pc["seen"]), (&json!(true), &json!(true), &json!("100.64.0.9"), &Value::Null));
        assert_eq!(d["devices"][3]["seen"], "2026-12-01T10:00:00Z");
    }

    #[test]
    fn a_stopped_network_has_nobody_online() {
        let mut v = status();
        v["BackendState"] = json!("Stopped");
        let d = parse(&v)["data"].clone();
        assert_eq!(d["on"], false);
        assert!(d["devices"].as_array().unwrap().iter().all(|x| x["online"] == false));
        v["BackendState"] = json!("NeedsLogin");
        assert_eq!(parse(&v)["data"]["signedOut"], true);
    }

    /// Live check: this PC's Tailscale. Counts only, no name is printed.
    #[test]
    #[ignore]
    fn live_tailscale() {
        let v = read().unwrap();
        let devices = v["data"]["devices"].as_array().unwrap();
        println!("{} on={} devices={} online={}", v["status"], v["data"]["on"], devices.len(), devices.iter().filter(|d| d["online"] == true).count());
        assert_eq!(v["status"], "ok");
    }
}
