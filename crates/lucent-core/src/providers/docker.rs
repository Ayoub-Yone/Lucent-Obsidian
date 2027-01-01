//! The containers of this PC's Docker, through its own command-line tool.

use serde_json::{Value, json};

use super::{accounts, tools};

/// Containers read at most, the newest first.
const MAX: usize = 100;
/// One line of JSON a container: only what the widget shows (a whole `inspect` can be very long).
const FORMAT: &str = r#"{"id":{{json .Id}},"name":{{json .Name}},"image":{{json .Config.Image}},"state":{{json .State.Status}},"started":{{json .State.StartedAt}},"finished":{{json .State.FinishedAt}},"exit":{{json .State.ExitCode}},"health":{{if .State.Health}}{{json .State.Health.Status}}{{else}}null{{end}},"ports":{{json .NetworkSettings.Ports}}}"#;

fn exe() -> Option<std::path::PathBuf> {
    accounts::find_exe(&["docker.exe"])
}

/// Docker Desktop, which runs the engine on Windows.
#[cfg(windows)]
fn app() -> Option<std::path::PathBuf> {
    std::env::var_os("ProgramFiles").map(|d| std::path::PathBuf::from(d).join(r"Docker\Docker\Docker Desktop.exe")).filter(|p| p.is_file())
}

#[cfg(not(windows))]
fn app() -> Option<std::path::PathBuf> {
    None
}

pub fn read() -> Result<Value, String> {
    let Some(exe) = exe() else { return Ok(json!({ "status": "missing" })) };
    let (ok, out, err) = tools::cli(&exe, &["ps", "-aq"], 15)?;
    if !ok {
        return if not_running(&err) { Ok(json!({ "status": "off", "data": { "app": app() } })) } else { Err(err.lines().next().unwrap_or("docker failed").to_string()) };
    }
    let ids: Vec<&str> = out.lines().map(str::trim).filter(|l| !l.is_empty()).take(MAX).collect();
    if ids.is_empty() {
        return Ok(json!({ "status": "ok", "data": { "containers": [] } }));
    }
    let mut args = vec!["inspect", "--type", "container", "--format", FORMAT];
    args.extend(&ids);
    // A container removed since makes it fail, after it printed the others.
    let (_, out, _) = tools::cli(&exe, &args, 15)?;
    Ok(json!({ "status": "ok", "data": { "containers": parse(&out) } }))
}

pub fn act(verb: &str, target: &str) -> Result<(), String> {
    match verb {
        "app" => app().ok_or("Docker Desktop is not installed".to_string()).and_then(|p| crate::win32::apps_enum::launch(&p.to_string_lossy())),
        // An id Docker gave us: never an option.
        "start" | "stop" if !target.is_empty() && target.chars().all(|c| c.is_ascii_hexdigit()) => tools::run(exe(), &[verb, target], 60),
        _ => Err(format!("docker cannot {verb}")),
    }
}

/// Docker's tool is there but its engine is not answering.
fn not_running(err: &str) -> bool {
    let e = err.to_lowercase();
    ["cannot connect to the docker daemon", "failed to connect to the docker api", "error during connect", "docker desktop is"].iter().any(|s| e.contains(s))
}

/// The lines `FORMAT` printed, running ones first, then by name. Pure.
fn parse(out: &str) -> Vec<Value> {
    let mut all: Vec<Value> = out.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).map(container).collect();
    all.sort_by_key(|c| (c["running"] != true, c["name"].as_str().unwrap_or("").to_lowercase()));
    all
}

fn container(c: Value) -> Value {
    let state = c["state"].as_str().unwrap_or("");
    let running = matches!(state, "running" | "paused" | "restarting");
    // « 5432/tcp »: [{ HostIp, HostPort }], once for IPv4 and once for IPv6.
    let mut ports: Vec<u32> = c["ports"].as_object().into_iter().flat_map(|p| p.values()).filter_map(Value::as_array).flatten().filter_map(|b| b["HostPort"].as_str()?.parse().ok()).collect();
    ports.sort_unstable();
    ports.dedup();
    let since = c[if running { "started" } else { "finished" }].as_str().filter(|s| !s.starts_with("0001"));
    json!({
        "id": c["id"],
        "name": c["name"].as_str().unwrap_or("").trim_start_matches('/'),
        "image": c["image"],
        "state": state,
        "running": running,
        "unhealthy": running && c["health"] == "unhealthy",
        // 137 and 143: stopped on demand.
        "failed": !running && !matches!(c["exit"].as_i64(), None | Some(0 | 137 | 143)),
        "since": since,
        "ports": ports,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn containers_become_rows() {
        let line = |name: &str, state: &str, exit: i64, health: Value| {
            json!({ "id": "abc123", "name": format!("/{name}"), "image": "img:1", "state": state, "started": "2026-12-31T10:00:00Z", "finished": "0001-01-01T00:00:00Z", "exit": exit, "health": health,
                "ports": { "5432/tcp": [{ "HostIp": "0.0.0.0", "HostPort": "5432" }, { "HostIp": "::", "HostPort": "5432" }], "80/tcp": null } })
            .to_string()
        };
        let out = [line("worker", "exited", 1, Value::Null), line("web", "running", 0, json!("unhealthy")), line("db", "running", 0, json!("healthy")), line("old", "exited", 137, Value::Null), "not json".into()].join("\n");
        let all = parse(&out);
        let names: Vec<&str> = all.iter().map(|c| c["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["db", "web", "old", "worker"]);
        assert_eq!((&all[0]["ports"], &all[0]["since"], &all[0]["unhealthy"]), (&json!([5432]), &json!("2026-12-31T10:00:00Z"), &json!(false)));
        assert_eq!((&all[1]["unhealthy"], &all[2]["failed"], &all[3]["failed"]), (&json!(true), &json!(false), &json!(true)));
        assert!(all[2]["since"].is_null(), "never finished is no date");
    }

    #[test]
    fn a_stopped_engine_is_not_an_error() {
        assert!(not_running("failed to connect to the docker API at npipe:////./pipe/dockerDesktopLinuxEngine; check if the path is correct"));
        assert!(not_running("Cannot connect to the Docker daemon at unix:///var/run/docker.sock. Is the docker daemon running?"));
        assert!(!not_running("permission denied while trying to connect"));
    }

    #[test]
    fn only_a_container_id_reaches_docker() {
        for bad in ["", "--help", "abc; rm", "web"] {
            assert!(act("stop", bad).is_err());
        }
        assert!(act("rm", "abc123").is_err());
    }

    /// Live check: whatever state this PC's Docker is in. Counts only.
    #[test]
    #[ignore]
    fn live_docker() {
        let v = read().unwrap();
        println!("{} containers={:?}", v["status"], v["data"]["containers"].as_array().map(Vec::len));
        assert!(matches!(v["status"].as_str(), Some("ok" | "off")));
    }
}
