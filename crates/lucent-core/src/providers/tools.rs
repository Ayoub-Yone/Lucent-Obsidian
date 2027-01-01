//! Programs on this PC a widget looks into (Tailscale, Docker, local AI apps, GitHub): read only while the widget is on
//! screen, through each one's own command-line tool or local API. A tool's state is
//! `{ status: ok | off | missing | setup | error, data, error }`: `off` = installed but not running.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};

use super::{accounts, docker, local_ai, pull_requests, tailscale};
use crate::host::HostRef;

/// The state of `tool`. Blocks (a program or a request answers): never call it from the UI thread.
pub fn read(host: &HostRef, tool: &str) -> Value {
    let state = match tool {
        "tailscale" => tailscale::read(),
        "docker" => docker::read(),
        "local-ai" => local_ai::tool_state(),
        "pull-requests" => pull_requests::read(host),
        _ => Err(format!("unknown tool '{tool}'")),
    };
    state.unwrap_or_else(|e| json!({ "status": "error", "error": e }))
}

/// Do `verb` to `target` (a container, a model…) with `tool`. Blocks until it is done.
pub fn act(tool: &str, verb: &str, target: &str) -> Result<(), String> {
    match tool {
        "tailscale" => tailscale::act(verb),
        "docker" => docker::act(verb, target),
        "local-ai" => local_ai::tool_act(verb, target),
        _ => Err(format!("{tool} cannot {verb}")),
    }
}

/// What a command-line tool answered: `(it succeeded, stdout, stderr)`.
pub(super) fn cli(exe: &Path, args: &[&str], secs: u64) -> Result<(bool, String, String), String> {
    // A working folder makes the runner keep stderr too.
    let dir = std::env::temp_dir();
    let (ok, out, err) = accounts::run_cli_io(exe, args, None, Some(&dir), Duration::from_secs(secs))?;
    let text = |b: Vec<u8>| String::from_utf8_lossy(&b).trim().to_string();
    Ok((ok, text(out), text(err)))
}

/// `cli` for a change: its last line says what went wrong.
pub(super) fn run(exe: Option<PathBuf>, args: &[&str], secs: u64) -> Result<(), String> {
    let exe = exe.ok_or("not installed")?;
    let (ok, out, err) = cli(&exe, args, secs)?;
    if ok {
        return Ok(());
    }
    let said = if err.is_empty() { out } else { err };
    Err(said.lines().rfind(|l| !l.trim().is_empty()).unwrap_or("it failed").trim().chars().take(200).collect())
}

/// Run a request from a thread of its own.
pub(super) fn wait<T>(f: impl Future<Output = T>) -> Result<T, String> {
    Ok(tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?.block_on(f))
}
