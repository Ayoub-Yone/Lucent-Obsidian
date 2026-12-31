//! One-click AI account sign-in and local CLI credential auto-detection.
//!
//! lucent never runs its own OAuth client. "Se connecter avec …" opens the provider's official
//! CLI login (`claude auth login`, `codex login`, `gemini`) in a console, after installing that CLI there when the PC
//! has none (winget, else npm); the browser flow writes the CLI's credential file, which lucent watches and then reads:
//!
//! * Claude Code: `%USERPROFILE%\.claude\.credentials.json` (`claudeAiOauth.accessToken`). When the
//!   access token is expired it is refreshed with the stored `refreshToken` exactly as Claude Code
//!   does, and the rotated tokens are written back atomically so Claude Code keeps working.
//! * Codex CLI: `%USERPROFILE%\.codex\auth.json` (`tokens.access_token`).
//! * Gemini CLI: `%USERPROFILE%\.gemini\oauth_creds.json` (`access_token`).
//! * Antigravity CLI (`agy login`): credentials in the OS keyring, never read by lucent; `agy login --status`
//!   says whether it is signed in and `agy usage --json` prints the quota.
//!
//! Tokens stay in their files (owned by the CLIs) and in this process; only metrics leave it.
//!
//! Every AI usage provider is one [`AiProvider`] in [`AI_PROVIDERS`]: adding one = a descriptor, its icon in the
//! dock's `brand.rs`, a catalog row and its strings (see the `antigravity` entry).

use std::ffi::OsString;
#[cfg(windows)]
use std::os::windows::ffi::OsStringExt;
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant, SystemTime};

use chrono::Utc;
use once_cell::sync::Lazy;
use serde::Serialize;
use serde_json::{Value, json};
#[cfg(windows)]
use windows::Win32::System::Registry::{HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
#[cfg(windows)]
use windows::Win32::System::Threading::{CREATE_NEW_CONSOLE, CREATE_NO_WINDOW};
#[cfg(windows)]
use windows::core::{PCWSTR, w};

use crate::host::HostRef;
use crate::storage::secrets;

/// Claude Code's public OAuth client (from the CLI itself) and token endpoint.
const CLAUDE_CLIENT_ID: &str = "9d1c250a-e61b-44d9-88ed-5944d1962f5e";
const CLAUDE_TOKEN_URL: &str = "https://platform.claude.com/v1/oauth/token";
/// Refresh this long before the access token actually expires.
const EXPIRY_SKEW_MS: i64 = 60_000;
/// How long a launched CLI login is watched for new credentials.
const LOGIN_WATCH: Duration = Duration::from_secs(10 * 60);

/// An AI usage provider: identity, how its official CLI signs in, and where its usage comes from.
pub struct AiProvider {
    pub id: &'static str,
    /// Display name (tile, flyout, alerts).
    pub name: &'static str,
    /// One-click sign-in through the provider's official CLI; None = keys pasted in Settings › Accounts only.
    pub login: Option<Login>,
    /// Secrets a user can paste instead of signing in (Settings › Accounts).
    pub manual_secrets: &'static [&'static str],
    pub usage: Usage,
}

pub struct Login {
    /// Executables looked up on PATH and the per-user install dirs.
    pub exe: &'static [&'static str],
    /// Arguments of the sign-in command ("" = it signs in on first launch).
    pub args: &'static str,
    /// Exits 0 when signed in, wherever the CLI keeps its sign-in (file, keyring, environment).
    pub status: Option<&'static [&'static str]>,
    /// Official winget package, installed when the CLI is missing (needs no Node.js).
    pub winget: Option<&'static str>,
    /// Official npm package, for a PC without winget or a CLI that is not in it.
    pub npm: Option<&'static str>,
    /// Official page that explains the install by hand.
    pub page: &'static str,
    pub creds: Creds,
    /// Plan hint shown next to « Connecté »: JSON pointer in the credential file and a prefix.
    pub detail: Option<(&'static str, &'static str)>,
}

pub enum Creds {
    /// A JSON file under %USERPROFILE%; signed in once any of the pointers holds a non-empty string.
    File { path: &'static str, signed_in: &'static [&'static str] },
    /// Kept in the OS keyring by the CLI: only its `status` command knows.
    Keyring,
}

pub enum Usage {
    /// The provider's own flow in `api_poller` (token refresh, project lookup, pasted keys…).
    Builtin,
    /// The official CLI prints its usage as JSON: run it with `args`, turn stdout into `{ provider, plan, tiers }`.
    CliJson { args: &'static [&'static str], parse: fn(&Value) -> Result<Value, String> },
}

pub const AI_PROVIDERS: &[AiProvider] = &[
    AiProvider {
        id: "claude",
        name: "Claude",
        login: Some(Login {
            exe: &["claude.exe", "claude.cmd"],
            args: "auth login",
            status: Some(&["auth", "status"]),
            winget: Some("Anthropic.ClaudeCode"),
            npm: Some("@anthropic-ai/claude-code"),
            page: "https://code.claude.com/docs/en/setup",
            creds: Creds::File { path: ".claude\\.credentials.json", signed_in: &["/claudeAiOauth/refreshToken", "/claudeAiOauth/accessToken"] },
            detail: Some(("/claudeAiOauth/subscriptionType", "Claude ")),
        }),
        manual_secrets: &["claude_oauth_token", "claude_session_key"],
        usage: Usage::Builtin,
    },
    AiProvider {
        id: "chatgpt",
        name: "ChatGPT",
        login: Some(Login {
            exe: &["codex.exe", "codex.cmd"],
            args: "login",
            status: Some(&["login", "status"]),
            winget: Some("OpenAI.Codex"),
            npm: Some("@openai/codex"),
            page: "https://github.com/openai/codex",
            creds: Creds::File { path: ".codex\\auth.json", signed_in: &["/tokens/access_token"] },
            detail: Some(("/auth_mode", "")),
        }),
        manual_secrets: &["chatgpt_access_token"],
        usage: Usage::Builtin,
    },
    AiProvider {
        id: "gemini",
        name: "Gemini",
        login: Some(Login {
            exe: &["gemini.exe", "gemini.cmd"],
            // The Gemini CLI signs in on first launch ("Login with Google").
            args: "",
            status: None,
            winget: None,
            npm: Some("@google/gemini-cli"),
            page: "https://github.com/google-gemini/gemini-cli",
            creds: Creds::File { path: ".gemini\\oauth_creds.json", signed_in: &["/refresh_token", "/access_token"] },
            detail: None,
        }),
        manual_secrets: &["gemini_oauth_token"],
        usage: Usage::Builtin,
    },
    AiProvider {
        id: "antigravity",
        name: "Antigravity",
        login: Some(Login {
            exe: &["agy.exe", "agy.cmd"],
            args: "login",
            status: Some(&["login", "--status"]),
            winget: Some("Google.AntigravityCLI"),
            // Google has no npm package for it.
            npm: None,
            page: "https://antigravity.google/docs/cli",
            creds: Creds::Keyring,
            detail: None,
        }),
        manual_secrets: &[],
        // Documented in agy v1.5.22+ (antigravity.google/docs/cli/commands/usage); the internal language-server
        // RPCs and Google's cloud quota endpoints are off limits for third-party apps under Antigravity's terms.
        usage: Usage::CliJson { args: &["usage", "--json"], parse: parse_agy_usage },
    },
    AiProvider { id: "grok", name: "Grok", login: None, manual_secrets: &["xai_management_key"], usage: Usage::Builtin },
    AiProvider { id: "deepseek", name: "DeepSeek", login: None, manual_secrets: &["deepseek_api_key"], usage: Usage::Builtin },
    AiProvider { id: "glm", name: "GLM", login: None, manual_secrets: &["glm_api_key"], usage: Usage::Builtin },
    AiProvider { id: "minimax", name: "MiniMax", login: None, manual_secrets: &["minimax_api_key"], usage: Usage::Builtin },
    AiProvider { id: "kimi", name: "Kimi", login: None, manual_secrets: &["kimi_api_key"], usage: Usage::Builtin },
];

pub fn ai(id: &str) -> Option<&'static AiProvider> {
    AI_PROVIDERS.iter().find(|p| p.id == id)
}

/// Base URL of MiniMax's API for the Settings › Accounts region (`cn` default, `global` for api.minimax.io).
pub fn minimax_base(region: &str) -> &'static str {
    if region.eq_ignore_ascii_case("global") { "https://api.minimax.io" } else { "https://api.minimaxi.com" }
}

/// A readable error for MiniMax's in-band `base_resp.status_code` (never exposes upstream text).
pub fn minimax_error(code: i64) -> String {
    match code {
        1003 => "MiniMax key is not allowed for this region (check Settings › Accounts › MiniMax region)".into(),
        1004 | 1016 | 2049 => "MiniMax subscription key is invalid or expired (use an M Plan key)".into(),
        other => format!("MiniMax API error {other}"),
    }
}

/// Serializes refreshes: two concurrent refreshes would burn the single-use refresh token.
static REFRESH_LOCK: Lazy<tokio::sync::Mutex<()>> = Lazy::new(|| tokio::sync::Mutex::new(()));

fn home() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE").map(PathBuf::from)
}

/// The CLI's credential file, for providers that keep one.
pub fn credentials_path(provider: &str) -> Option<PathBuf> {
    match ai(provider)?.login.as_ref()?.creds {
        Creds::File { path, .. } => home().map(|h| h.join(path)),
        Creds::Keyring => None,
    }
}

fn read_json(path: &PathBuf) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

fn str_at<'a>(v: &'a Value, pointer: &str) -> Option<&'a str> {
    v.pointer(pointer).and_then(|x| x.as_str()).filter(|s| !s.is_empty())
}

/// Write next to the original, then rename over it: a crash never leaves a half-written file.
fn write_atomic(path: &PathBuf, value: &Value) -> Result<(), String> {
    let text = serde_json::to_string_pretty(value).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("json.lucent-tmp");
    std::fs::write(&tmp, text).map_err(|e| format!("could not write {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("could not replace {}: {e}", path.display())
    })
}

// ---------------------------------------------------------------------------------------------
// Claude Code credentials
// ---------------------------------------------------------------------------------------------

/// Usable access token from a parsed credentials file, if not (nearly) expired.
pub fn claude_valid_token(creds: &Value, now_ms: i64) -> Option<String> {
    let token = str_at(creds, "/claudeAiOauth/accessToken")?;
    let expires = creds.pointer("/claudeAiOauth/expiresAt").and_then(|v| v.as_i64()).unwrap_or(i64::MAX);
    (expires - EXPIRY_SKEW_MS > now_ms).then(|| token.to_string())
}

/// Merge a token-endpoint response into the credentials file, keeping every other field.
pub fn apply_claude_refresh(creds: &mut Value, response: &Value, now_ms: i64) -> Result<String, String> {
    let access = response.get("access_token").and_then(|v| v.as_str()).ok_or("token response has no access_token")?.to_string();
    let oauth = creds
        .get_mut("claudeAiOauth")
        .and_then(|o| o.as_object_mut())
        .ok_or("credentials file has no claudeAiOauth section")?;
    oauth.insert("accessToken".into(), json!(access));
    if let Some(refresh) = response.get("refresh_token").and_then(|v| v.as_str()) {
        oauth.insert("refreshToken".into(), json!(refresh));
    }
    if let Some(secs) = response.get("expires_in").and_then(|v| v.as_i64()) {
        oauth.insert("expiresAt".into(), json!(now_ms + secs * 1000));
    }
    Ok(access)
}

async fn refresh_claude(path: &PathBuf, client: &reqwest::Client, force: bool) -> Result<String, String> {
    let _guard = REFRESH_LOCK.lock().await;
    // Re-read under the lock: Claude Code (or a previous call) may have refreshed meanwhile.
    let mut creds = read_json(path).ok_or("Claude Code credentials are missing. Sign in again")?;
    let now = Utc::now().timestamp_millis();
    if !force {
        if let Some(token) = claude_valid_token(&creds, now) {
            return Ok(token);
        }
    }
    let refresh = str_at(&creds, "/claudeAiOauth/refreshToken").ok_or("Claude Code session expired. Use « Sign in with Claude »")?;
    let scopes = creds
        .pointer("/claudeAiOauth/scopes")
        .and_then(|s| s.as_array())
        .map(|a| a.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join(" "))
        .unwrap_or_else(|| "user:inference user:profile".into());
    let resp = client
        .post(CLAUDE_TOKEN_URL)
        .json(&json!({ "grant_type": "refresh_token", "refresh_token": refresh, "client_id": CLAUDE_CLIENT_ID, "scope": scopes }))
        .send()
        .await
        .map_err(|e| format!("network error: {e}"))?;
    let status = resp.status();
    let body: Value = resp.json().await.map_err(|e| format!("invalid token response: {e}"))?;
    if !status.is_success() {
        return Err(format!("Claude token refresh failed (HTTP {}). Use « Sign in with Claude »", status.as_u16()));
    }
    let token = apply_claude_refresh(&mut creds, &body, Utc::now().timestamp_millis())?;
    write_atomic(path, &creds)?;
    Ok(token)
}

/// Claude Code's OAuth access token, refreshed when expired. `Ok(None)` = not signed in.
pub async fn claude_cli_token(client: &reqwest::Client, force_refresh: bool) -> Result<Option<String>, String> {
    let Some(path) = credentials_path("claude") else { return Ok(None) };
    let Some(creds) = read_json(&path) else { return Ok(None) };
    if !force_refresh {
        if let Some(token) = claude_valid_token(&creds, Utc::now().timestamp_millis()) {
            return Ok(Some(token));
        }
    }
    refresh_claude(&path, client, force_refresh).await.map(Some)
}

// ---------------------------------------------------------------------------------------------
// Antigravity (agy usage --json)
// ---------------------------------------------------------------------------------------------

/// The first of `names` present (agy prints snake_case; camelCase is accepted too).
fn field<'a>(o: &'a Value, names: &[&str]) -> Option<&'a Value> {
    names.iter().find_map(|n| o.get(*n)).filter(|v| !v.is_null())
}

/// `agy usage --json` as `{ provider, plan, tiers }`. The report wraps the quota as
/// `{ status: "SUCCESS", command: { name: "usage", data: { groups } } }` (a bare `{ groups }` is read too). Each group
/// (Gemini models, Claude and GPT models) has buckets with the fraction left: a five-hour and a weekly limit.
pub fn parse_agy_usage(v: &Value) -> Result<Value, String> {
    if let Some(status) = v.get("status").and_then(|s| s.as_str()).filter(|s| *s != "SUCCESS") {
        return Err(format!("agy usage answered {status}"));
    }
    let data = match v.get("command") {
        Some(c) if c.get("name").and_then(|n| n.as_str()) == Some("usage") => c.get("data").ok_or("agy usage printed no data")?,
        Some(_) => return Err("agy printed another command's report".into()),
        None => v,
    };
    let groups = data.get("groups").and_then(|g| g.as_array()).ok_or("agy usage printed no quota groups")?;
    let mut tiers = Vec::new();
    for g in groups {
        let name = field(g, &["display_name", "displayName", "name"]).and_then(|n| n.as_str()).unwrap_or("").to_ascii_lowercase();
        let family = if name.contains("gemini") {
            "Gemini"
        } else if name.contains("claude") || name.contains("gpt") {
            "Claude/GPT"
        } else {
            "Quota"
        };
        for b in field(g, &["buckets"]).and_then(|b| b.as_array()).into_iter().flatten() {
            if field(b, &["disabled"]).and_then(|d| d.as_bool()) == Some(true) {
                continue;
            }
            let Some(id) = field(b, &["bucket_id", "bucketId", "id"]).and_then(|i| i.as_str()).filter(|i| !i.trim().is_empty()) else { continue };
            let fraction = |o: &Value| field(o, &["remaining_fraction", "remainingFraction"]).and_then(|f| f.as_f64());
            // `remaining` may be a proto oneof: { case: "remainingFraction", value }.
            let left = fraction(b).or_else(|| {
                let r = field(b, &["remaining"])?;
                fraction(r).or_else(|| (r.get("case")?.as_str()? == "remainingFraction").then(|| r.get("value")?.as_f64()).flatten())
            });
            // A count-based limit has no fraction to draw.
            let Some(left) = left else { continue };
            let window = field(b, &["window"]).and_then(|w| w.as_str()).unwrap_or("").to_ascii_lowercase();
            let (span, secs) = if window.contains("week") || window == "7d" {
                ("7d", Some(7.0 * 86400.0))
            } else if window.starts_with('5') || window.contains("five") {
                ("5h", Some(5.0 * 3600.0))
            } else {
                (field(b, &["display_name", "displayName", "name"]).and_then(|n| n.as_str()).unwrap_or(id), None)
            };
            let resets = field(b, &["reset_time", "resetTime"]).and_then(|t| t.as_str()).filter(|t| chrono::DateTime::parse_from_rfc3339(t).is_ok());
            tiers.push(json!({
                "key": id,
                "label": format!("{family} {span}"),
                "percent": ((1.0 - left.clamp(0.0, 1.0)) * 100.0),
                "resetsAt": resets,
                "windowSeconds": secs,
            }));
        }
    }
    if tiers.is_empty() {
        return Err("agy usage reported no quota (a Gemini API-key sign-in has none)".into());
    }
    Ok(json!({ "provider": "Antigravity", "plan": Value::Null, "tiers": tiers }))
}

// ---------------------------------------------------------------------------------------------
// Status
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountStatus {
    pub provider: String,
    pub connected: bool,
    /// "cli" (local CLI credentials), "manual" (a pasted secret) or "none".
    pub source: &'static str,
    pub cli_installed: bool,
    /// Plan / account hint shown next to « Connecté » (never a token).
    pub detail: Option<String>,
}

/// Do the CLI credentials carry something that can authenticate (or be refreshed)? File-based CLIs only.
pub fn cli_signed_in(provider: &str, creds: &Value) -> bool {
    match ai(provider).and_then(|p| p.login.as_ref()).map(|l| &l.creds) {
        Some(Creds::File { signed_in, .. }) => signed_in.iter().any(|ptr| str_at(creds, ptr).is_some()),
        _ => false,
    }
}

/// Signed in through the CLI: its credential file says so, or its own status command does. Blocking.
fn signed_in(p: &AiProvider, exe: Option<&Path>) -> bool {
    let Some(login) = &p.login else { return false };
    credentials_path(p.id).and_then(|f| read_json(&f)).is_some_and(|c| cli_signed_in(p.id, &c))
        || exe.zip(login.status).is_some_and(|(exe, args)| run_cli(exe, args, CLI_STATUS_TIMEOUT).is_ok_and(|(ok, _)| ok))
}

/// Can the CLI answer: installed and signed in? Blocking.
pub fn cli_ready(provider: &str) -> bool {
    ai(provider).zip(find_cli(provider)).is_some_and(|(p, exe)| signed_in(p, Some(&exe)))
}

const CLI_STATUS_TIMEOUT: Duration = Duration::from_secs(15);
/// Largest stdout accepted from a CLI.
const CLI_MAX_OUTPUT: usize = 1 << 20;

/// Run a provider CLI with no console window, stdin closed and a time limit. `(exit 0, stdout)`.
pub fn run_cli(exe: &Path, args: &[&str], timeout: Duration) -> Result<(bool, Vec<u8>), String> {
    run_cli_io(exe, args, None, None, timeout).map(|(ok, out, _)| (ok, out))
}

/// `run_cli` with text written to its stdin, a working folder, and its stderr kept too: `(exit 0, stdout, stderr)`.
pub fn run_cli_io(exe: &Path, args: &[&str], input: Option<&str>, cwd: Option<&Path>, timeout: Duration) -> Result<(bool, Vec<u8>, Vec<u8>), String> {
    use std::io::{Read, Write};
    use std::process::Stdio;
    let name = exe.file_name().map_or_else(|| exe.display().to_string(), |n| n.to_string_lossy().into_owned());
    let mut cmd = Command::new(exe);
    cmd.args(args)
        // An npm CLI is a .cmd that calls `node`: it has to be found too.
        .env("PATH", path_of(&search_dirs()))
        // agy: never self-update from a background poll.
        .env("AGY_CLI_DISABLE_AUTO_UPDATE", "true")
        .stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(if input.is_some() || cwd.is_some() { Stdio::piped() } else { Stdio::null() });
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW.0);
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    let mut child = cmd.spawn().map_err(|e| format!("could not start {name}: {e}"))?;
    if let (Some(text), Some(mut stdin)) = (input, child.stdin.take()) {
        let text = text.to_string();
        // Written on its own thread: a CLI that reads late never deadlocks us. Dropping it closes stdin.
        std::thread::spawn(move || {
            let _ = stdin.write_all(text.as_bytes());
        });
    }
    let drain = |pipe: Option<Box<dyn Read + Send>>| {
        // Drained on its own thread so a chatty CLI never blocks on a full pipe.
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut p) = pipe {
                let _ = (&mut p).take(CLI_MAX_OUTPUT as u64 + 1).read_to_end(&mut buf);
            }
            buf
        })
    };
    let reader = drain(child.stdout.take().map(|p| Box::new(p) as Box<dyn Read + Send>));
    let errors = drain(child.stderr.take().map(|p| Box::new(p) as Box<dyn Read + Send>));
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            break status;
        }
        if started.elapsed() > timeout {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("{name} did not answer within {} s", timeout.as_secs()));
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let buf = reader.join().unwrap_or_default();
    if buf.len() > CLI_MAX_OUTPUT {
        return Err(format!("{name} printed more than 1 MiB"));
    }
    Ok((status.success(), buf, errors.join().unwrap_or_default()))
}

pub fn status(app: &HostRef, provider: &str) -> AccountStatus {
    let use_cli = app.settings().providers.use_local_cli_credentials;
    let creds = credentials_path(provider).and_then(|p| read_json(&p));
    let exe = find_cli(provider);
    let cli = use_cli && ai(provider).is_some_and(|p| signed_in(p, exe.as_deref()));
    let names = secrets::names(app.db());
    let manual = ai(provider).is_some_and(|p| p.manual_secrets.iter().any(|k| names.iter().any(|n| n == k)));
    let detail = ai(provider)
        .and_then(|p| p.login.as_ref()?.detail)
        .zip(creds.as_ref())
        .and_then(|((ptr, prefix), c)| str_at(c, ptr).map(|s| format!("{prefix}{s}")));
    AccountStatus {
        provider: provider.to_string(),
        connected: cli || manual,
        source: if manual { "manual" } else if cli { "cli" } else { "none" },
        cli_installed: exe.is_some(),
        detail: if cli { detail } else { None },
    }
}

// ---------------------------------------------------------------------------------------------
// Login
// ---------------------------------------------------------------------------------------------

/// A PATH as Windows keeps it now (`%VARS%` expanded).
#[cfg(windows)]
fn registry_path(root: HKEY, key: PCWSTR) -> Option<OsString> {
    let get = |buf: Option<*mut core::ffi::c_void>, size: &mut u32| unsafe { RegGetValueW(root, key, w!("Path"), RRF_RT_REG_SZ, None, buf, Some(size)) };
    let mut size = 0u32;
    get(None, &mut size).ok().ok()?;
    let mut buf = vec![0u16; size as usize / 2 + 1];
    size = (buf.len() * 2) as u32;
    get(Some(buf.as_mut_ptr().cast()), &mut size).ok().ok()?;
    let end = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
    Some(OsString::from_wide(&buf[..end]))
}

/// Where the CLIs can be: Lucent's PATH, then the PATH of today (Lucent keeps the one of the moment it started, so a tool
/// installed since is only in the registry's), then the folders the official installers use.
#[cfg(windows)]
fn search_dirs() -> Vec<PathBuf> {
    let paths = [
        std::env::var_os("PATH"),
        registry_path(HKEY_CURRENT_USER, w!("Environment")),
        registry_path(HKEY_LOCAL_MACHINE, w!(r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment")),
    ];
    let mut dirs: Vec<PathBuf> = paths.iter().flatten().flat_map(std::env::split_paths).collect();
    let under = |var: &str, sub: &str| std::env::var_os(var).map(|d| PathBuf::from(d).join(sub));
    dirs.extend(under("USERPROFILE", r".local\bin"));
    dirs.extend(under("APPDATA", "npm"));
    dirs.extend(under("LOCALAPPDATA", r"agy\bin"));
    dirs.extend(under("LOCALAPPDATA", r"Microsoft\WinGet\Links"));
    dirs.extend(under("LOCALAPPDATA", r"Microsoft\WindowsApps"));
    let mut seen = std::collections::HashSet::new();
    dirs.retain(|d| !d.as_os_str().is_empty() && seen.insert(d.to_string_lossy().trim_end_matches('\\').to_lowercase()));
    dirs
}

#[cfg(not(windows))]
fn search_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH").iter().flat_map(std::env::split_paths).collect();
    // The desktop's PATH often lacks the folders a shell adds.
    let home = crate::win32::home();
    dirs.extend([".local/bin", ".npm-global/bin", ".bun/bin", ".volta/bin", ".cargo/bin"].map(|d| home.join(d)));
    dirs.extend(["/usr/local/bin", "/usr/bin"].map(PathBuf::from));
    let mut seen = std::collections::HashSet::new();
    dirs.retain(|d| !d.as_os_str().is_empty() && seen.insert(d.clone()));
    dirs
}

fn path_of(dirs: &[PathBuf]) -> OsString {
    std::env::join_paths(dirs).unwrap_or_else(|_| std::env::var_os("PATH").unwrap_or_default())
}

#[cfg(windows)]
fn which(names: &[&str], dirs: &[PathBuf]) -> Option<PathBuf> {
    dirs.iter().flat_map(|d| names.iter().map(move |n| d.join(n))).find(|p| p.is_file())
}

#[cfg(not(windows))]
fn which(names: &[&str], dirs: &[PathBuf]) -> Option<PathBuf> {
    // `claude.exe` and `claude.cmd` are `claude` here.
    let bare = |n: &str| n.trim_end_matches(".exe").trim_end_matches(".cmd").to_string();
    dirs.iter().flat_map(|d| names.iter().map(move |n| d.join(bare(n)))).find(|p| p.is_file())
}

/// A command-line tool by its exe names, wherever its installer put it.
pub fn find_exe(names: &[&str]) -> Option<PathBuf> {
    which(names, &search_dirs())
}

pub fn find_cli(provider: &str) -> Option<PathBuf> {
    which(ai(provider)?.login.as_ref()?.exe, &search_dirs())
}

fn login_command(login: &Login, cli: &Path) -> String {
    format!("\"{}\" {}", cli.display(), login.args).trim_end().to_string()
}

/// What installs the provider's official CLI on this PC; None when neither winget nor npm can. winget asks the user itself
/// to accept its terms.
#[cfg(windows)]
fn install_command(login: &Login, dirs: &[PathBuf]) -> Option<String> {
    if let Some((id, exe)) = login.winget.zip(which(&["winget.exe"], dirs)) {
        return Some(format!("\"{}\" install --id {id} --exact --source winget", exe.display()));
    }
    let (package, exe) = login.npm.zip(which(&["npm.cmd"], dirs))?;
    Some(format!("\"{}\" install -g {package}", exe.display()))
}

#[cfg(not(windows))]
fn install_command(login: &Login, dirs: &[PathBuf]) -> Option<String> {
    let (package, exe) = login.npm.zip(which(&["npm"], dirs))?;
    // Into the user's own folder: npm's default one belongs to the system.
    Some(format!("\"{}\" install -g --prefix \"{}\" {package}", exe.display(), crate::win32::home().join(".local").display()))
}

/// Run a command in a console the user sees. It closes by itself, and stays open on a failure so the reason can be read.
#[cfg(windows)]
fn open_console(name: &str, command: &str, dirs: &[PathBuf]) -> Result<Child, String> {
    // Tests run the same commands with no window.
    let flags = if cfg!(test) { CREATE_NO_WINDOW } else { CREATE_NEW_CONSOLE };
    Command::new("cmd.exe")
        .raw_arg(format!("/d /s /c \"title Lucent - {name} & {command} || pause\""))
        .env("PATH", path_of(dirs))
        .creation_flags(flags.0)
        .spawn()
        .map_err(|e| format!("could not open a console: {e}"))
}

#[cfg(not(windows))]
fn open_console(name: &str, command: &str, dirs: &[PathBuf]) -> Result<Child, String> {
    let script = format!("{command} || {{ echo; echo '(Enter)'; read -r _; }}");
    let sh = ["sh", "-c", &script];
    let title = format!("Lucent - {name}");
    let mut c = if cfg!(test) {
        // Tests run the same commands with no window.
        let mut c = Command::new("/bin/sh");
        c.args(["-c", command]).stdin(std::process::Stdio::null());
        c
    } else if let Some(k) = which(&["konsole"], dirs) {
        let mut c = Command::new(k);
        // One process of its own, which ends with the command.
        c.args(["--separate", "-p", &format!("tabtitle={title}"), "-e"]).args(sh);
        c
    } else {
        let t = which(&["foot", "alacritty", "kitty", "xterm"], dirs).ok_or("no terminal was found")?;
        let mut c = Command::new(&t);
        if !t.ends_with("foot") && !t.ends_with("kitty") {
            c.arg("-e");
        }
        c.args(sh);
        c
    };
    c.env("PATH", path_of(dirs)).spawn().map_err(|e| format!("could not open a terminal: {e}"))
}

fn modified(path: &PathBuf) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// Why a sign-in did not connect: a code the app words in the user's language.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum SignInError {
    /// The CLI is missing and was not installed.
    NoTool,
    /// The sign-in window closed, or ran out of time, with no sign-in.
    Unfinished,
}

/// Install the provider's CLI if `dirs` has none, run its login, and wait until it is signed in.
async fn connect(p: &'static AiProvider, dirs: fn() -> Vec<PathBuf>) -> Result<(), SignInError> {
    let login = p.login.as_ref().ok_or(SignInError::NoTool)?;
    let console = |command: &str| {
        open_console(p.name, command, &dirs()).map_err(|e| {
            crate::diagnostics::note("sign in", "error", &e);
            SignInError::NoTool
        })
    };
    if which(login.exe, &dirs()).is_none() {
        let mut install = console(&install_command(login, &dirs()).ok_or(SignInError::NoTool)?)?;
        while matches!(install.try_wait(), Ok(None)) {
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }
    let exe = which(login.exe, &dirs()).ok_or(SignInError::NoTool)?;
    let path = credentials_path(p.id);
    let baseline = path.as_ref().and_then(modified);
    let mut window = console(&login_command(login, &exe))?;
    let started = Instant::now();
    loop {
        tokio::time::sleep(Duration::from_secs(2)).await;
        // Read before the check: a sign-in that lands as the window closes still counts.
        let over = !matches!(window.try_wait(), Ok(None)) || started.elapsed() >= LOGIN_WATCH;
        // A CLI that stays open once signed in (Gemini) is known by its new credentials.
        let fresh = path.as_ref().is_some_and(|f| modified(f) != baseline);
        if over || fresh || path.is_none() {
            let exe = exe.clone();
            if tokio::task::spawn_blocking(move || signed_in(p, Some(&exe))).await.unwrap_or(false) {
                return Ok(());
            }
        }
        if over {
            return Err(SignInError::Unfinished);
        }
    }
}

/// Connect a provider through its official CLI, installed first if needed: `account:connected` (and a refresh of the
/// provider) once signed in, else `signin:failed`. Spawn it on a Tokio runtime.
pub async fn sign_in(app: HostRef, provider: &'static str) {
    let Some((p, login)) = ai(provider).and_then(|p| Some((p, p.login.as_ref()?))) else { return };
    match connect(p, search_dirs).await {
        Ok(()) => {
            enable_local_cli(&app);
            super::api_poller::refresh(&app, provider).await;
            app.emit("account:connected", serde_json::to_value(status(&app, provider)).unwrap_or_default());
        }
        Err(why) => app.emit("signin:failed", json!({ "id": p.id, "name": p.name, "why": why, "page": login.page })),
    }
}

/// Signing in through a CLI implies reading its credentials.
fn enable_local_cli(app: &HostRef) {
    let mut settings = app.settings();
    if settings.providers.use_local_cli_credentials {
        return;
    }
    settings.providers.use_local_cli_credentials = true;
    let _ = settings.save(app.db());
    app.set_settings(settings.clone());
    // The native docks and Settings listen on `settings`.
    app.emit("settings", serde_json::to_value(&settings).unwrap_or_default());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn creds(expires_at: i64) -> Value {
        json!({ "claudeAiOauth": {
            "accessToken": "old-access", "refreshToken": "old-refresh", "expiresAt": expires_at,
            "scopes": ["user:inference", "user:profile"], "subscriptionType": "max", "rateLimitTier": "default_claude_max_20x"
        }})
    }

    #[test]
    fn valid_tokens_are_used_until_shortly_before_expiry() {
        let now = 1_700_000_000_000;
        assert_eq!(claude_valid_token(&creds(now + 3_600_000), now).as_deref(), Some("old-access"));
        assert_eq!(claude_valid_token(&creds(now + 30_000), now), None, "inside the refresh skew");
        assert_eq!(claude_valid_token(&creds(now - 1), now), None);
        assert_eq!(claude_valid_token(&json!({}), now), None);
    }

    #[test]
    fn refresh_response_rotates_tokens_and_keeps_other_fields() {
        let now = 1_700_000_000_000;
        let mut c = creds(now - 1);
        let token = apply_claude_refresh(&mut c, &json!({ "access_token": "new-access", "refresh_token": "new-refresh", "expires_in": 28800 }), now).unwrap();
        assert_eq!(token, "new-access");
        assert_eq!(c.pointer("/claudeAiOauth/accessToken").unwrap(), "new-access");
        assert_eq!(c.pointer("/claudeAiOauth/refreshToken").unwrap(), "new-refresh");
        assert_eq!(c.pointer("/claudeAiOauth/expiresAt").unwrap().as_i64(), Some(now + 28_800_000));
        assert_eq!(c.pointer("/claudeAiOauth/subscriptionType").unwrap(), "max");
        assert_eq!(c.pointer("/claudeAiOauth/scopes/1").unwrap(), "user:profile");
        // A response without a rotated refresh token keeps the old one.
        let mut c2 = creds(now - 1);
        apply_claude_refresh(&mut c2, &json!({ "access_token": "a2", "expires_in": 60 }), now).unwrap();
        assert_eq!(c2.pointer("/claudeAiOauth/refreshToken").unwrap(), "old-refresh");
        assert!(apply_claude_refresh(&mut json!({}), &json!({ "access_token": "x" }), now).is_err());
        assert!(apply_claude_refresh(&mut creds(0), &json!({ "error": "invalid_grant" }), now).is_err());
    }

    #[test]
    fn atomic_write_replaces_the_file() {
        let dir = std::env::temp_dir().join(format!("lucent-accounts-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(".credentials.json");
        std::fs::write(&path, "{}").unwrap();
        write_atomic(&path, &creds(5)).unwrap();
        assert_eq!(read_json(&path).unwrap(), creds(5));
        assert!(!path.with_extension("json.lucent-tmp").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sign_in_detection_per_cli_format() {
        assert!(cli_signed_in("claude", &creds(0)));
        assert!(cli_signed_in("chatgpt", &json!({ "tokens": { "access_token": "a" } })));
        assert!(!cli_signed_in("chatgpt", &json!({ "OPENAI_API_KEY": null })));
        assert!(cli_signed_in("gemini", &json!({ "refresh_token": "r" })));
        assert!(!cli_signed_in("gemini", &json!({ "access_token": "" })));
        assert!(!cli_signed_in("grok", &json!({ "access_token": "a" })));
    }

    fn login(id: &str) -> &'static Login {
        ai(id).unwrap().login.as_ref().unwrap()
    }

    /// A new empty folder for one test.
    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lucent signin {name} {}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn login_commands_use_the_official_clis() {
        let exe = Path::new(r"C:\Users\me\.local\bin\claude.exe");
        assert_eq!(login_command(login("claude"), exe), r#""C:\Users\me\.local\bin\claude.exe" auth login"#);
        assert_eq!(login_command(login("gemini"), Path::new("gemini.cmd")), r#""gemini.cmd""#);
        assert!(["grok", "deepseek", "glm"].iter().all(|id| ai(id).unwrap().login.is_none()), "key-only providers");
    }

    #[cfg(windows)]
    #[test]
    fn a_missing_cli_is_installed_with_what_the_pc_has() {
        let (bare, node, both) = (temp("bare"), temp("node"), temp("both"));
        for f in [node.join("npm.cmd"), both.join("npm.cmd"), both.join("winget.exe")] {
            std::fs::write(f, "").unwrap();
        }
        let cmd = |id, dir: &PathBuf| install_command(login(id), std::slice::from_ref(dir));
        // winget first: no Node.js needed.
        assert!(cmd("claude", &both).unwrap().ends_with(r#"winget.exe" install --id Anthropic.ClaudeCode --exact --source winget"#));
        assert!(cmd("antigravity", &both).unwrap().contains("Google.AntigravityCLI"));
        assert!(cmd("chatgpt", &node).unwrap().ends_with(r#"npm.cmd" install -g @openai/codex"#));
        assert!(cmd("gemini", &both).unwrap().ends_with(r#"npm.cmd" install -g @google/gemini-cli"#));
        // Node.js never brings Antigravity's CLI.
        assert_eq!(cmd("antigravity", &node), None);
        assert_eq!(cmd("claude", &bare), None);
        for d in [bare, node, both] {
            let _ = std::fs::remove_dir_all(d);
        }
    }

    #[cfg(windows)]
    #[test]
    fn the_installers_folders_are_searched_outside_the_path() {
        let dirs = search_dirs();
        let local = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap());
        for d in [home().unwrap().join(r".local\bin"), local.join(r"agy\bin"), local.join(r"Microsoft\WinGet\Links")] {
            assert!(dirs.iter().any(|x| x.to_string_lossy().trim_end_matches('\\').eq_ignore_ascii_case(&d.to_string_lossy())), "{}", d.display());
        }
        assert!(registry_path(HKEY_LOCAL_MACHINE, w!(r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment")).is_some_and(|p| p.to_string_lossy().to_lowercase().contains("system32")));
        assert!(!path_of(&dirs).is_empty());
    }

    #[cfg(not(windows))]
    #[test]
    fn a_missing_cli_is_installed_with_npm_for_this_user() {
        let dir = temp("node");
        assert_eq!(install_command(login("chatgpt"), std::slice::from_ref(&dir)), None);
        std::fs::write(dir.join("npm"), "").unwrap();
        let cmd = install_command(login("chatgpt"), std::slice::from_ref(&dir)).unwrap();
        assert!(cmd.contains("/npm\" install -g --prefix \"") && cmd.ends_with(".local\" @openai/codex"), "{cmd}");
        std::fs::write(dir.join("claude"), "").unwrap();
        assert_eq!(which(login("claude").exe, std::slice::from_ref(&dir)), Some(dir.join("claude")));
        assert!(search_dirs().contains(&crate::win32::home().join(".local/bin")));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Stand-in CLI kept in a keyring-like way: `login` signs in, `login --status` tells.
    #[cfg(windows)]
    const FAKE_AGY: &str = "@echo off\r\nif \"%2\"==\"--status\" (if exist \"%~dp0signed\" (exit /b 0) else (exit /b 1))\r\necho x>\"%~dp0signed\"\r\nexit /b 0\r\n";

    #[cfg(not(windows))]
    const FAKE_AGY: &str = "#!/bin/sh\nPATH=/usr/bin:/bin\nd=$(dirname \"$0\")\nif [ \"$2\" = --status ]; then test -e \"$d/signed\"; exit $?; fi\ntouch \"$d/signed\"\n";

    /// A program in `dir`, as the system runs it: `name.cmd`, or `name`.
    fn program(dir: &Path, name: &str, windows: &str, unix: &str) {
        if cfg!(windows) {
            return std::fs::write(dir.join(format!("{name}.cmd")), windows).unwrap();
        }
        let path = dir.join(name);
        std::fs::write(&path, unix).unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    }

    static FAKE: AiProvider = AiProvider {
        id: "fake",
        name: "Fake",
        login: Some(Login {
            exe: &["agy.exe", "agy.cmd"],
            args: "login",
            status: Some(&["login", "--status"]),
            winget: None,
            npm: Some("fake-agy"),
            page: "",
            creds: Creds::Keyring,
            detail: None,
        }),
        manual_secrets: &[],
        usage: Usage::Builtin,
    };

    fn wait<T>(f: impl std::future::Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap().block_on(f)
    }

    fn dirs_absent() -> Vec<PathBuf> {
        vec![std::env::temp_dir().join(format!("lucent signin absent {}", std::process::id()))]
    }

    fn dirs_install() -> Vec<PathBuf> {
        vec![std::env::temp_dir().join(format!("lucent signin install {}", std::process::id()))]
    }

    fn dirs_unfinished() -> Vec<PathBuf> {
        vec![std::env::temp_dir().join(format!("lucent signin unfinished {}", std::process::id()))]
    }

    #[test]
    fn no_cli_and_no_installer_says_so_at_once() {
        temp("absent");
        for id in ["claude", "chatgpt", "gemini", "antigravity"] {
            assert_eq!(wait(connect(ai(id).unwrap(), dirs_absent)), Err(SignInError::NoTool), "{id}");
        }
        // An installer that ends without the CLI (cancelled, no network).
        program(&dirs_absent()[0], "npm", "@exit /b 0\r\n", "#!/bin/sh\n");
        assert_eq!(wait(connect(&FAKE, dirs_absent)), Err(SignInError::NoTool));
        let _ = std::fs::remove_dir_all(&dirs_absent()[0]);
    }

    #[test]
    fn a_missing_cli_is_installed_then_signed_in() {
        let dir = temp("install");
        // The stand-in npm puts the CLI down, in a folder that is not on the PATH.
        std::fs::write(dir.join("payload.txt"), FAKE_AGY).unwrap();
        program(
            &dir,
            "npm",
            "@if \"%3\"==\"fake-agy\" copy /y \"%~dp0payload.txt\" \"%~dp0agy.cmd\" >nul\r\n",
            "#!/bin/sh\nPATH=/usr/bin:/bin\nd=$(dirname \"$0\")\n[ \"$5\" = fake-agy ] && cp \"$d/payload.txt\" \"$d/agy\" && chmod +x \"$d/agy\"\n",
        );
        assert_eq!(wait(connect(&FAKE, dirs_install)), Ok(()));
        assert!(dir.join("signed").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_login_window_closed_early_is_told() {
        let dir = temp("unfinished");
        program(&dir, "agy", "@if \"%2\"==\"--status\" exit /b 1\r\n@exit /b 0\r\n", "#!/bin/sh\n[ \"$2\" != --status ]\n");
        assert_eq!(wait(connect(&FAKE, dirs_unfinished)), Err(SignInError::Unfinished));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "reads this PC: run it with a bare PATH to see what is still found"]
    fn live_cli_lookup() {
        for p in AI_PROVIDERS.iter().filter(|p| p.login.is_some()) {
            println!("{}: {:?} ready={} install={:?}", p.id, find_cli(p.id), cli_ready(p.id), install_command(p.login.as_ref().unwrap(), &search_dirs()));
        }
    }

    #[test]
    fn minimax_is_a_key_provider_with_regional_endpoints() {
        let p = ai("minimax").expect("MiniMax provider");
        assert_eq!((p.name, p.manual_secrets), ("MiniMax", &["minimax_api_key"][..]));
        assert!(p.login.is_none());
        assert_eq!(minimax_base("cn"), "https://api.minimaxi.com");
        assert_eq!(minimax_base("global"), "https://api.minimax.io");
        assert_eq!(minimax_base("GLOBAL"), "https://api.minimax.io");
        assert_eq!(minimax_base(""), "https://api.minimaxi.com");
        assert!(minimax_error(1016).contains("invalid or expired"));
        assert!(minimax_error(1003).contains("region"));
        assert!(minimax_error(4321).contains("4321"));
    }

    #[test]
    fn every_ai_provider_is_described_once() {
        let mut ids: Vec<_> = AI_PROVIDERS.iter().map(|p| p.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), AI_PROVIDERS.len());
        assert!(ai("antigravity").is_some_and(|p| matches!(p.usage, Usage::CliJson { .. })));
        assert!(credentials_path("antigravity").is_none(), "agy keeps its sign-in in the keyring");
        assert!(!cli_signed_in("antigravity", &json!({ "access_token": "a" })));
    }

    #[cfg(not(windows))]
    #[test]
    fn cli_runner_reads_stdout_and_stops_at_the_deadline_on_linux() {
        let sh = PathBuf::from("/bin/sh");
        assert_eq!(run_cli(&sh, &["-c", "echo '[1,2]'"], Duration::from_secs(10)), Ok((true, b"[1,2]\n".to_vec())));
        assert!(run_cli(&sh, &["-c", "exec sleep 5"], Duration::from_millis(200)).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn cli_runner_reads_stdout_and_stops_at_the_deadline() {
        let cmd = PathBuf::from(std::env::var("ComSpec").unwrap_or_else(|_| r"C:\Windows\System32\cmd.exe".into()));
        // cmd.exe reads Rust's \" escapes literally, so the probe prints JSON without quotes.
        let (ok, out) = run_cli(&cmd, &["/c", "echo [1,2]"], Duration::from_secs(10)).unwrap();
        assert!(ok);
        assert_eq!(serde_json::from_slice::<Value>(&out).unwrap(), json!([1, 2]));
        assert!(!run_cli(&cmd, &["/c", "exit 3"], Duration::from_secs(10)).unwrap().0);
        let started = Instant::now();
        assert!(run_cli(&cmd, &["/c", "ping -n 6 127.0.0.1 >nul"], Duration::from_secs(1)).is_err());
        assert!(started.elapsed() < Duration::from_secs(4));
    }

    #[test]
    fn agy_usage_report_becomes_tiers() {
        // Shape of `agy usage --json` (v1.5.22+), as read by CodexBar's parser tests.
        let report = json!({ "status": "SUCCESS", "command": { "name": "usage", "data": { "groups": [
            { "name": "Gemini Models", "buckets": [
                { "id": "gemini-weekly", "name": "Weekly Limit Remaining", "window": "weekly", "remaining_fraction": 0.86, "reset_time": "2026-09-17T18:40:27Z" },
                { "id": "gemini-5h", "window": "5h", "remaining_fraction": 0.95, "reset_time": "2026-09-13T03:48:04Z" },
            ]},
            { "displayName": "Claude and GPT models", "buckets": [
                { "bucketId": "3p-5h", "window": "5h", "remaining": { "case": "remainingFraction", "value": 0.25 }, "resetTime": "not a date" },
                { "id": "3p-off", "disabled": true, "remaining_fraction": 0.0 },
                { "id": "3p-count", "window": "weekly", "remaining": { "case": "remainingCount", "value": 12 } },
            ]},
        ]}}});
        let d = parse_agy_usage(&report).unwrap();
        let tiers = d["tiers"].as_array().unwrap();
        assert_eq!(tiers.len(), 3, "disabled and count-only buckets are skipped");
        assert_eq!((tiers[0]["key"].as_str(), tiers[0]["label"].as_str()), (Some("gemini-weekly"), Some("Gemini 7d")));
        assert!((tiers[0]["percent"].as_f64().unwrap() - 14.0).abs() < 1e-9);
        assert_eq!(tiers[0]["resetsAt"], "2026-09-17T18:40:27Z");
        assert_eq!(tiers[1]["windowSeconds"].as_f64(), Some(18000.0));
        assert_eq!(tiers[2]["label"], "Claude/GPT 5h");
        assert!((tiers[2]["percent"].as_f64().unwrap() - 75.0).abs() < 1e-9);
        assert!(tiers[2]["resetsAt"].is_null(), "an unreadable reset time is dropped");
        // A bare payload, a failed run and an empty answer.
        assert!(parse_agy_usage(&json!({ "groups": [{ "name": "Gemini", "buckets": [{ "id": "g", "remainingFraction": 1.0 }] }] })).is_ok());
        assert!(parse_agy_usage(&json!({ "status": "ERROR", "command": { "name": "usage", "data": {} } })).is_err());
        assert!(parse_agy_usage(&json!({ "status": "SUCCESS", "command": { "name": "login", "data": {} } })).is_err());
        assert!(parse_agy_usage(&json!({ "groups": [] })).is_err());
    }
}
