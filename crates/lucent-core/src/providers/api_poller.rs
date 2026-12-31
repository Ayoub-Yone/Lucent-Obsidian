//! HTTPS providers: AI usage limits, revenue, mail/social counters, developer stats, weather and
//! calendar. Every provider returns a `ProviderResult` with status
//! `unconfigured | ok | error | simulated`, so widgets always have a clean state to render.
//!
//! Secrets are read through DPAPI only inside this process; nothing but the parsed metrics is
//! sent to the webviews.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use chrono::{DateTime, Datelike, Duration as ChronoDuration, Local, NaiveDate, TimeZone, Timelike, Utc};
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use reqwest::{Client, RequestBuilder};
use serde::Serialize;
use serde_json::{Value, json};

use super::{accounts, ical_parser, prayer_times};
use crate::host::HostRef;
use super::openrouter_keys;
use super::openrouter_spend::{self, Spend};
use crate::storage::secrets;
use crate::storage::settings::Settings;

pub const PROVIDERS: &[&str] = &[
    "claude", "chatgpt", "gemini", "antigravity", "openrouter", "grok", "deepseek", "glm", "minimax", "kimi", "stripe", "polar", "dodo", "datafast", "gmail", "x",
    "youtube", "instagram", "tiktok", "github", "leetcode", "api_counter", "weather", "calendar", "prayer",
];

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderResult {
    pub id: String,
    pub status: String,
    pub data: Option<Value>,
    pub error: Option<String>,
    pub fetched_at: i64,
}

impl ProviderResult {
    fn new(id: &str, status: &str, data: Option<Value>, error: Option<String>) -> Self {
        Self { id: id.into(), status: status.into(), data, error, fetched_at: Utc::now().timestamp_millis() }
    }
}

enum Outcome {
    Unconfigured(String),
    Data(Value),
}

type R<T> = Result<T, String>;

static CACHE: Lazy<Mutex<HashMap<String, ProviderResult>>> = Lazy::new(|| Mutex::new(HashMap::new()));
pub static CLIENT: Lazy<Client> = Lazy::new(|| {
    Client::builder()
        .timeout(Duration::from_secs(20))
        .user_agent(concat!("Lucent/", env!("CARGO_PKG_VERSION"), " (Windows)"))
        .build()
        .expect("build HTTP client")
});

pub fn snapshot() -> Vec<ProviderResult> {
    CACHE.lock().values().cloned().collect()
}

struct Ctx {
    app: HostRef,
    settings: Settings,
}

impl Ctx {
    fn secret(&self, name: &str) -> Option<String> {
        secrets::get(self.app.db(), name)
    }
    fn kv_get(&self, key: &str) -> Option<String> {
        self.app.db().kv_get(key)
    }
    fn kv_set(&self, key: &str, value: &str) {
        let _ = self.app.db().kv_set(key, value);
    }
}

// ---------------------------------------------------------------------------------------------
// HTTP helpers
// ---------------------------------------------------------------------------------------------

pub(super) async fn send_json(req: RequestBuilder) -> R<Value> {
    let resp = req.send().await.map_err(|e| format!("network error: {e}"))?;
    let status = resp.status();
    let text = resp.text().await.map_err(|e| e.to_string())?;
    if !status.is_success() {
        let snippet: String = text.chars().take(160).collect();
        return Err(format!("HTTP {}: {}", status.as_u16(), snippet.trim()));
    }
    serde_json::from_str(&text).map_err(|e| format!("invalid JSON: {e}"))
}

fn num(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn path<'a>(v: &'a Value, p: &str) -> Option<&'a Value> {
    let mut cur = v;
    for seg in p.trim_start_matches('/').split(['.', '/']).filter(|s| !s.is_empty()) {
        cur = match cur {
            Value::Array(arr) => arr.get(seg.parse::<usize>().ok()?)?,
            Value::Object(map) => map.get(seg)?,
            _ => return None,
        };
    }
    Some(cur)
}

fn home_file(rel: &str) -> Option<Value> {
    let home = std::env::var_os("USERPROFILE")?;
    let text = std::fs::read_to_string(std::path::PathBuf::from(home).join(rel)).ok()?;
    serde_json::from_str(&text).ok()
}

fn tier(key: &str, label: &str, percent: f64, resets_at: Option<String>, window_seconds: Option<f64>) -> Value {
    json!({
        "key": key,
        "label": label,
        "percent": percent.clamp(0.0, 100.0),
        "resetsAt": resets_at,
        "windowSeconds": window_seconds,
    })
}

fn epoch_to_iso(secs: f64) -> Option<String> {
    Utc.timestamp_opt(secs as i64, 0).single().map(|d| d.to_rfc3339())
}

// ---------------------------------------------------------------------------------------------
// AI usage
// ---------------------------------------------------------------------------------------------

// Preserve the widget's existing fallback, but never use it as proof of a reset.
fn usage_tier(key: &str, label: &str, used: Option<f64>, reset: Option<String>, window: Option<f64>) -> Value {
    let mut data = tier(key, label, used.unwrap_or(0.0), reset, window);
    if !used.is_some_and(|p| (0.0..=100.0).contains(&p)) {
        data["usageMissing"] = json!(true);
    }
    data
}

fn parse_claude_usage(v: &Value) -> Value {
    const WEEK: f64 = 7.0 * 86400.0;
    let mut tiers = Vec::new();
    for (key, label) in [("five_hour", "Session"), ("seven_day", "Weekly"), ("seven_day_opus", "Opus")] {
        if let Some(t) = v.get(key).filter(|t| !t.is_null()) {
            let pct = t.get("utilization").and_then(num);
            let resets = t.get("resets_at").and_then(|r| r.as_str()).map(String::from);
            let window = if key == "five_hour" { 5.0 * 3600.0 } else { WEEK };
            tiers.push(usage_tier(key, label, pct, resets, Some(window)));
        }
    }
    // The weekly limit of one model is an entry of `limits` that names the model.
    for limit in v.get("limits").and_then(Value::as_array).into_iter().flatten() {
        if limit.get("kind").and_then(Value::as_str) != Some("weekly_scoped") {
            continue;
        }
        let Some(model) = path(limit, "scope.model.display_name").and_then(Value::as_str) else { continue };
        let resets = limit.get("resets_at").and_then(Value::as_str).map(String::from);
        tiers.push(usage_tier(&format!("weekly_scoped:{}", model.to_lowercase()), model, limit.get("percent").and_then(num), resets, Some(WEEK)));
    }
    json!({ "provider": "Claude", "plan": home_file(".claude/.credentials.json").and_then(|c| claude_plan(&c)), "tiers": tiers })
}

/// The plan named in Claude Code's sign-in (`claudeAiOauth.subscriptionType`: « pro », « max »…), with Max's 5x / 20x
/// from its rate-limit tier. Pure.
fn claude_plan(credentials: &Value) -> Option<String> {
    let o = credentials.get("claudeAiOauth")?;
    let mut name = match o.get("subscriptionType")?.as_str()? {
        "pro" => "Pro".to_string(),
        "max" => "Max".to_string(),
        "team" => "Team".to_string(),
        "enterprise" => "Enterprise".to_string(),
        other => other.to_string(),
    };
    match o.get("rateLimitTier").and_then(Value::as_str) {
        Some(t) if t.ends_with("_20x") => name.push_str(" 20x"),
        Some(t) if t.ends_with("_5x") => name.push_str(" 5x"),
        _ => {}
    }
    Some(name)
}

async fn claude_oauth_usage(token: &str) -> R<Value> {
    send_json(
        CLIENT
            .get("https://api.anthropic.com/api/oauth/usage")
            .bearer_auth(token)
            .header("anthropic-beta", "oauth-2025-04-20"),
    )
    .await
}

async fn fetch_claude(ctx: &Ctx) -> R<Outcome> {
    if let Some(token) = ctx.secret("claude_oauth_token") {
        return Ok(Outcome::Data(parse_claude_usage(&claude_oauth_usage(&token).await?)));
    }
    if ctx.settings.providers.use_local_cli_credentials {
        // Claude Code's own sign-in (~/.claude/.credentials.json), refreshed when expired.
        if let Some(token) = accounts::claude_cli_token(&CLIENT, false).await? {
            let usage = match claude_oauth_usage(&token).await {
                // Revoked early (e.g. signed in elsewhere): rotate once and retry.
                Err(err) if err.starts_with("HTTP 401") => {
                    let fresh = accounts::claude_cli_token(&CLIENT, true).await?.ok_or(err)?;
                    claude_oauth_usage(&fresh).await?
                }
                other => other?,
            };
            return Ok(Outcome::Data(parse_claude_usage(&usage)));
        }
    }
    let Some(session) = ctx.secret("claude_session_key") else {
        return Ok(Outcome::Unconfigured("Sign in with Claude (or add a session key / OAuth token) in Settings › Accounts".into()));
    };
    let cookie = format!("sessionKey={session}");
    let orgs = send_json(CLIENT.get("https://claude.ai/api/organizations").header("Cookie", &cookie)).await?;
    let list = orgs.as_array().ok_or("unexpected organizations response")?;
    let org = list
        .iter()
        .find(|o| {
            o.get("capabilities")
                .and_then(|c| c.as_array())
                .map(|caps| caps.iter().any(|c| c.as_str() == Some("chat")))
                .unwrap_or(false)
        })
        .or_else(|| list.first())
        .and_then(|o| o.get("uuid"))
        .and_then(|u| u.as_str())
        .ok_or("no Claude organization found for this session")?;
    let usage = send_json(
        CLIENT.get(format!("https://claude.ai/api/organizations/{org}/usage")).header("Cookie", &cookie),
    )
    .await?;
    Ok(Outcome::Data(parse_claude_usage(&usage)))
}

async fn fetch_chatgpt(ctx: &Ctx) -> R<Outcome> {
    let mut token = ctx.secret("chatgpt_access_token");
    let mut account = ctx.secret("chatgpt_account_id");
    if token.is_none() && ctx.settings.providers.use_local_cli_credentials {
        if let Some(auth) = home_file(".codex\\auth.json") {
            token = path(&auth, "tokens.access_token").and_then(|v| v.as_str()).map(String::from);
            account = account.or_else(|| path(&auth, "tokens.account_id").and_then(|v| v.as_str()).map(String::from));
        }
    }
    let Some(token) = token else {
        return Ok(Outcome::Unconfigured("Sign in with ChatGPT (or add an access token) in Settings › Accounts".into()));
    };
    let mut req = CLIENT.get("https://chatgpt.com/backend-api/wham/usage").bearer_auth(token);
    if let Some(account) = account {
        req = req.header("ChatGPT-Account-Id", account);
    }
    let v = send_json(req).await?;
    let tiers = chatgpt_tiers(&v);
    if tiers.is_empty() {
        return Err("usage response contained no rate-limit windows".into());
    }
    let plan = v.get("plan_type").and_then(|p| p.as_str()).map(capitalized);
    Ok(Outcome::Data(json!({ "provider": "ChatGPT", "plan": plan, "tiers": tiers })))
}

/// A plan's id as a name: `prolite` -> « Prolite », `free_workspace` -> « Free workspace ».
fn capitalized(id: &str) -> String {
    let mut chars = id.chars();
    chars.next().map_or_else(String::new, |c| c.to_uppercase().chain(chars).collect::<String>().replace('_', " "))
}

fn chatgpt_tiers(v: &Value) -> Vec<Value> {
    let mut tiers = Vec::new();
    for field in ["primary_window", "secondary_window"] {
        let Some(w) = path(v, &format!("rate_limit.{field}")).filter(|w| !w.is_null()) else { continue };
        let pct = w.get("used_percent").and_then(num);
        let window = w.get("limit_window_seconds").and_then(num);
        let reset = w
            .get("reset_at")
            .and_then(num)
            .and_then(epoch_to_iso)
            .or_else(|| {
                w.get("reset_after_seconds")
                    .and_then(num)
                    .map(|s| (Utc::now() + ChronoDuration::seconds(s as i64)).to_rfc3339())
            });
        // Widgets and alerts name a tier by its key, so the key goes by the window's length: some plans have only a
        // weekly limit, sent as the primary window.
        let weekly = match window {
            Some(s) if s >= 6.0 * 86400.0 => true,
            Some(s) if s <= 6.0 * 3600.0 => false,
            _ => field == "secondary_window",
        };
        let (key, label) = if weekly { ("secondary_window", "Weekly") } else { ("primary_window", "5h") };
        tiers.push(usage_tier(key, label, pct, reset, window));
    }
    tiers
}

const GEMINI_NO_PROJECT: &str = "Google has not set up Gemini Code Assist for this account yet: run `gemini` once and send it a message, then refresh. Work or school accounts also need a Google Cloud project id (paste it below).";

/// `cloudaicompanionProject` from loadCodeAssist: a plain id, or `{ "id": ... }` in newer answers.
fn code_assist_project(load: &Value) -> Option<String> {
    let p = load.get("cloudaicompanionProject")?;
    p.as_str().or_else(|| p.get("id").and_then(|i| i.as_str())).filter(|s| !s.is_empty()).map(String::from)
}

/// Google's raw 403 ("You do not have a valid license of this product") as something a user can act on.
fn gemini_error(e: String) -> String {
    if e.starts_with("HTTP 403") && (e.contains("license") || e.contains("PERMISSION_DENIED") || e.contains("project")) {
        GEMINI_NO_PROJECT.into()
    } else if e.starts_with("HTTP 401") {
        "Gemini sign-in expired: click « Sign in with Gemini » again".into()
    } else {
        e
    }
}

async fn fetch_gemini(ctx: &Ctx) -> R<Outcome> {
    let mut token = ctx.secret("gemini_oauth_token");
    if token.is_none() && ctx.settings.providers.use_local_cli_credentials {
        if let Some(creds) = home_file(".gemini\\oauth_creds.json") {
            let expiry_ms = creds.get("expiry_date").and_then(num).unwrap_or(f64::MAX);
            if expiry_ms < Utc::now().timestamp_millis() as f64 {
                return Err("Gemini CLI token expired. Run `gemini` once to refresh it".into());
            }
            token = creds.get("access_token").and_then(|t| t.as_str()).map(String::from);
        }
    }
    let Some(token) = token else {
        return Ok(Outcome::Unconfigured("Sign in with Gemini (or add an OAuth token) in Settings › Accounts".into()));
    };
    // Same project lookup as the Gemini CLI: the pasted id, then GOOGLE_CLOUD_PROJECT (work / school
    // accounts need one), then the project Google set up for the account (loadCodeAssist).
    let mut project = ctx
        .secret("gemini_project_id")
        .or_else(|| std::env::var("GOOGLE_CLOUD_PROJECT").ok())
        .or_else(|| std::env::var("GOOGLE_CLOUD_PROJECT_ID").ok())
        .filter(|p| !p.trim().is_empty());
    let mut metadata = json!({ "ideType": "IDE_UNSPECIFIED", "platform": "PLATFORM_UNSPECIFIED", "pluginType": "GEMINI" });
    let mut load_body = json!({ "metadata": metadata });
    if let Some(p) = &project {
        metadata["duetProject"] = json!(p);
        load_body = json!({ "cloudaicompanionProject": p, "metadata": metadata });
    }
    let load = send_json(CLIENT.post("https://cloudcode-pa.googleapis.com/v1internal:loadCodeAssist").bearer_auth(&token).json(&load_body))
        .await
        .map_err(gemini_error)?;
    if project.is_none() {
        project = code_assist_project(&load);
    }
    // Without a project the quota call answers 403 "no valid license": say what to do instead.
    let Some(project) = project else {
        return Err(GEMINI_NO_PROJECT.into());
    };
    let v = send_json(
        CLIENT.post("https://cloudcode-pa.googleapis.com/v1internal:retrieveUserQuota").bearer_auth(&token).json(&json!({ "project": project })),
    )
    .await
    .map_err(gemini_error)?;
    let buckets = v.get("buckets").and_then(|b| b.as_array()).cloned().unwrap_or_default();
    let mut best: HashMap<&str, (f64, Option<String>)> = HashMap::new();
    let mut incomplete = std::collections::HashSet::new();
    for b in &buckets {
        let model = b.get("modelId").and_then(|m| m.as_str()).unwrap_or("").to_ascii_lowercase();
        let family = if model.contains("pro") {
            "pro"
        } else if model.contains("flash") {
            "flash"
        } else {
            continue;
        };
        let fraction = b.get("remainingFraction").and_then(num);
        // A missing bucket could have been the most used model in the family.
        if !fraction.is_some_and(|f| (0.0..=1.0).contains(&f)) {
            incomplete.insert(family);
        }
        let remaining = fraction.unwrap_or(1.0);
        let used = (1.0 - remaining) * 100.0;
        let reset = b.get("resetTime").and_then(|r| r.as_str()).map(String::from);
        let entry = best.entry(family).or_insert((used, reset.clone()));
        if used > entry.0 {
            *entry = (used, reset);
        }
    }
    if best.is_empty() {
        return Err("quota response contained no Pro/Flash buckets".into());
    }
    let mut tiers = Vec::new();
    for (key, label) in [("pro", "Pro"), ("flash", "Flash")] {
        if let Some((used, reset)) = best.get(key) {
            let mut data = tier(key, label, *used, reset.clone(), Some(86400.0));
            if incomplete.contains(key) {
                data["usageMissing"] = json!(true);
            }
            tiers.push(data);
        }
    }
    Ok(Outcome::Data(json!({ "provider": "Gemini", "plan": Value::Null, "tiers": tiers })))
}

/// Balance-style providers: usage% = spent / budget, where spent = budget - remaining balance.
fn balance_tiers(provider: &str, remaining: f64, budget: f64, currency: &str) -> Value {
    let used_pct = if budget > 0.0 { ((budget - remaining) / budget * 100.0).clamp(0.0, 100.0) } else { 0.0 };
    json!({
        "provider": provider,
        "plan": Value::Null,
        "tiers": [ tier("credits", "Credits", used_pct, None, None) ],
        "balance": remaining,
        "budget": budget,
        "currency": currency,
    })
}

async fn fetch_grok(ctx: &Ctx) -> R<Outcome> {
    let (Some(key), Some(team)) = (ctx.secret("xai_management_key"), ctx.secret("xai_team_id")) else {
        return Ok(Outcome::Unconfigured("Add an xAI management key and team id".into()));
    };
    let v = send_json(
        CLIENT.get(format!("https://management-api.x.ai/v1/billing/teams/{team}/prepaid/balance")).bearer_auth(key),
    )
    .await?;
    // Balance is reported in cents; prepaid credit appears as a negative running total.
    let cents = path(&v, "total.val").and_then(num).or_else(|| v.get("total").and_then(num)).ok_or("no balance in response")?;
    let remaining = cents.abs() / 100.0;
    Ok(Outcome::Data(balance_tiers("Grok", remaining, ctx.settings.providers.grok_budget, "USD")))
}

async fn fetch_deepseek(ctx: &Ctx) -> R<Outcome> {
    let Some(key) = ctx.secret("deepseek_api_key") else {
        return Ok(Outcome::Unconfigured("Add a DeepSeek API key".into()));
    };
    let v = send_json(CLIENT.get("https://api.deepseek.com/user/balance").bearer_auth(key)).await?;
    let info = path(&v, "balance_infos.0").ok_or("no balance info")?;
    let remaining = info.get("total_balance").and_then(num).unwrap_or(0.0);
    let currency = info.get("currency").and_then(|c| c.as_str()).unwrap_or("USD").to_string();
    Ok(Outcome::Data(balance_tiers("DeepSeek", remaining, ctx.settings.providers.deepseek_budget, &currency)))
}

async fn fetch_glm(ctx: &Ctx) -> R<Outcome> {
    let Some(key) = ctx.secret("glm_api_key") else {
        return Ok(Outcome::Unconfigured("Add a Z.ai (GLM Coding Plan) API key".into()));
    };
    let url = "https://api.z.ai/api/monitor/usage/quota/limit";
    // The monitor endpoint accepts the raw key; fall back to Bearer for accounts that require it.
    let v = match send_json(CLIENT.get(url).header("Authorization", &key)).await {
        Ok(v) => v,
        Err(_) => send_json(CLIENT.get(url).bearer_auth(&key)).await?,
    };
    let limits = path(&v, "data.limits").and_then(|l| l.as_array()).cloned().unwrap_or_default();
    let mut tiers = Vec::new();
    for l in &limits {
        let kind = l.get("type").and_then(|t| t.as_str()).unwrap_or("");
        let pct = l.get("percentage").and_then(num);
        let reset = l.get("nextResetTime").and_then(num).filter(|ms| *ms > 0.0).and_then(|ms| epoch_to_iso(ms / 1000.0));
        match kind {
            "TOKENS_LIMIT" => tiers.push(usage_tier("tokens", "5h", pct, reset, Some(5.0 * 3600.0))),
            "TIME_LIMIT" => tiers.push(usage_tier("mcp", "MCP", pct, reset, None)),
            _ => {}
        }
    }
    if tiers.is_empty() {
        return Err(v.get("msg").and_then(|m| m.as_str()).unwrap_or("no quota limits in response").to_string());
    }
    let plan = path(&v, "data.level").and_then(|l| l.as_str()).map(String::from);
    Ok(Outcome::Data(json!({ "provider": "GLM", "plan": plan, "tiers": tiers })))
}

fn minimax_percent(v: Option<&Value>) -> Option<f64> {
    let p = match v? {
        Value::Number(n) => n.as_f64()?,
        Value::String(s) => s.trim().trim_end_matches('%').trim().parse::<f64>().ok()?,
        _ => return None,
    };
    p.is_finite().then_some(p)
}

fn epoch_ms_to_iso(ms: Option<f64>) -> Option<String> {
    let ms = ms.filter(|v| v.is_finite() && *v > 0.0)?;
    Utc.timestamp_millis_opt(ms as i64).single().map(|d| d.to_rfc3339())
}

/// MiniMax M Plan / Token Plan quota (`remains_percent`: percentages are what was used, `status == 3` means the
/// window does not apply to this plan). Pure.
fn parse_minimax_usage(v: &Value) -> R<Value> {
    let base = v.get("base_resp").ok_or("MiniMax response missing base_resp")?;
    let code = base.get("status_code").and_then(num).ok_or("MiniMax response missing base_resp.status_code")? as i64;
    if code != 0 {
        return Err(accounts::minimax_error(code));
    }
    let rows = v.get("model_remains").and_then(Value::as_array).ok_or("MiniMax response has no model_remains")?;
    let row = rows
        .iter()
        .find(|r| r.get("model_name").and_then(Value::as_str) == Some("general"))
        .or_else(|| rows.first())
        .ok_or("MiniMax response has no quota row")?;
    let present = |key: &str| row.get(key).is_some_and(|x| !x.is_null());
    let status = |key: &str| row.get(key).and_then(num).map(|n| n as i64);
    let mut tiers = Vec::new();
    let interval_status = status("current_interval_status");
    if interval_status != Some(3) && (interval_status.is_some() || present("current_interval_used_percent") || present("end_time")) {
        tiers.push(usage_tier(
            "tokens",
            "5h",
            minimax_percent(row.get("current_interval_used_percent")),
            epoch_ms_to_iso(row.get("end_time").and_then(num)),
            Some(5.0 * 3600.0),
        ));
    }
    let weekly_status = status("current_weekly_status");
    if weekly_status != Some(3) && (weekly_status.is_some() || present("current_weekly_used_percent") || present("weekly_end_time")) {
        tiers.push(usage_tier(
            "weekly",
            "Weekly",
            minimax_percent(row.get("current_weekly_used_percent")),
            epoch_ms_to_iso(row.get("weekly_end_time").and_then(num)),
            Some(7.0 * 86400.0),
        ));
    }
    if tiers.is_empty() {
        return Err("MiniMax response has no active quota window".into());
    }
    Ok(json!({ "provider": "MiniMax", "plan": Value::Null, "tiers": tiers }))
}

async fn fetch_minimax(ctx: &Ctx) -> R<Outcome> {
    let Some(key) = ctx.secret("minimax_api_key") else {
        return Ok(Outcome::Unconfigured("Add a MiniMax M Plan subscription key in Settings › Accounts".into()));
    };
    let base = accounts::minimax_base(&ctx.settings.providers.minimax_region);
    let url = format!("{base}/backend/account/token_plan/remains_percent");
    let resp = CLIENT.get(&url).bearer_auth(key).send().await.map_err(|e| format!("network error: {e}"))?;
    let status = resp.status().as_u16();
    let text = resp.text().await.map_err(|e| e.to_string())?;
    let v: Value = serde_json::from_str(&text).map_err(|_| format!("HTTP {status}: invalid MiniMax response"))?;
    match parse_minimax_usage(&v) {
        Ok(data) if (200..300).contains(&status) => Ok(Outcome::Data(data)),
        Ok(_) => Err(format!("HTTP {status}")),
        Err(e) => Err(e),
    }
}

fn kimi_num(v: Option<&Value>) -> Option<f64> {
    match v? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
    .filter(|n| n.is_finite())
}

fn kimi_reset_iso(v: Option<&Value>) -> Option<String> {
    match v? {
        Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
        Value::Number(n) => {
            let n = n.as_f64().filter(|x| x.is_finite() && *x > 0.0)?;
            if n > 1e12 { epoch_ms_to_iso(Some(n)) } else { epoch_to_iso(n) }
        }
        _ => None,
    }
}

fn kimi_window_secs(window: &Value) -> Option<f64> {
    let dur = kimi_num(window.get("duration")).filter(|d| *d > 0.0)?;
    let mult = match window.get("timeUnit").and_then(Value::as_str).unwrap_or("") {
        "TIME_UNIT_MINUTE" => 60.0,
        "TIME_UNIT_HOUR" => 3600.0,
        "TIME_UNIT_DAY" => 86400.0,
        _ => return None,
    };
    Some(dur * mult)
}

fn kimi_detail_percent(detail: &Value) -> Option<f64> {
    let limit = kimi_num(detail.get("limit")).filter(|l| *l > 0.0)?;
    let used = kimi_num(detail.get("used")).or_else(|| kimi_num(detail.get("remaining")).map(|r| limit - r))?;
    Some((used / limit * 100.0).clamp(0.0, 100.0))
}

fn kimi_plan_name(v: &Value) -> Option<String> {
    let raw = path(v, "user.membership.level").and_then(Value::as_str)?.trim();
    let trimmed = raw.strip_prefix("LEVEL_").unwrap_or(raw).to_lowercase();
    let mut chars = trimmed.chars();
    let first = chars.next()?;
    Some(format!("{}{}", first.to_uppercase(), chars.as_str()))
}

/// Parses Kimi Code `/coding/v1/usages` responses: current `usages.{limit_5h, limit_7d, ...}` schema first,
/// falling back to the legacy `{ usage, limits: [{ window, detail }] }` shape. Pure.
fn parse_kimi_usage(v: &Value) -> R<Value> {
    let mut tiers = Vec::new();
    if let Some(u) = v.get("usages").and_then(Value::as_object) {
        for (field, key, label, window) in [
            ("limit_5h", "tokens", "5h", Some(5.0 * 3600.0)),
            ("limit_7d", "weekly", "Weekly", Some(7.0 * 86400.0)),
            ("limit_month_code", "month_code", "Monthly Code", None),
            ("limit_month_total", "monthly", "Monthly", None),
        ] {
            if let Some(entry) = u.get(field) {
                if let Some(ratio) = kimi_num(entry.get("used_ratio")) {
                    let pct = if ratio <= 1.0 { ratio * 100.0 } else { ratio }.clamp(0.0, 100.0);
                    tiers.push(usage_tier(key, label, Some(pct), kimi_reset_iso(entry.get("reset_time")), window));
                }
            }
        }
    }
    if tiers.is_empty() {
        for (idx, item) in v.get("limits").and_then(Value::as_array).into_iter().flatten().enumerate() {
            let Some(detail) = item.get("detail") else { continue };
            let Some(pct) = kimi_detail_percent(detail) else { continue };
            let window = item.get("window").and_then(kimi_window_secs);
            let (key, label) = match window.map(|w| w.round() as i64) {
                Some(18000) => ("tokens".to_string(), "5h".to_string()),
                Some(604800) => ("weekly".to_string(), "Weekly".to_string()),
                Some(s) if s >= 86400 => (format!("limit_{idx}"), format!("{}d", s / 86400)),
                Some(s) if s >= 3600 => (format!("limit_{idx}"), format!("{}h", s / 3600)),
                _ => (format!("limit_{idx}"), "Limit".to_string()),
            };
            tiers.push(usage_tier(&key, &label, Some(pct), kimi_reset_iso(detail.get("resetTime")), window));
        }
        if let Some(usage) = v.get("usage") {
            if let Some(pct) = kimi_detail_percent(usage) {
                tiers.push(usage_tier("monthly", "Monthly", Some(pct), kimi_reset_iso(usage.get("resetTime")), None));
            }
        }
    }
    if tiers.is_empty() {
        return Err("Kimi response has no active quota window".into());
    }
    Ok(json!({ "provider": "Kimi", "plan": kimi_plan_name(v), "tiers": tiers }))
}

fn parse_kimi_balance(v: &Value, budget: f64, currency: &str) -> R<Value> {
    if v.get("status").and_then(Value::as_bool) == Some(false) {
        return Err(v.get("scode").or_else(|| v.get("error")).and_then(Value::as_str).unwrap_or("Moonshot balance request failed").to_string());
    }
    if let Some(code) = v.get("code").and_then(num) {
        if code as i64 != 0 {
            return Err(format!("Moonshot API error ({})", code as i64));
        }
    }
    let remaining = kimi_num(path(v, "data.available_balance")).ok_or("no balance in Moonshot response")?;
    Ok(balance_tiers("Kimi", remaining, budget, currency))
}

fn kimi_cli_token() -> Option<String> {
    let mut dirs = Vec::new();
    if let Some(custom) = std::env::var_os("KIMI_CODE_HOME") {
        dirs.push(std::path::PathBuf::from(custom).join("credentials"));
    }
    if let Some(home) = std::env::var_os("USERPROFILE") {
        let h = std::path::PathBuf::from(home);
        dirs.push(h.join(".kimi-code").join("credentials"));
        dirs.push(h.join(".kimi").join("credentials"));
    }
    let now_s = Utc::now().timestamp() as f64;
    let now_ms = Utc::now().timestamp_millis() as f64;
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else { continue };
        for entry in entries.flatten() {
            if entry.path().extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(entry.path()) else { continue };
            let Ok(v) = serde_json::from_str::<Value>(&text) else { continue };
            if let Some(exp) = kimi_num(v.get("expires_at")) {
                let expired = if exp > 1e12 { exp < now_ms } else { exp < now_s };
                if expired {
                    continue;
                }
            }
            if let Some(tok) = v.get("access_token").and_then(Value::as_str).map(str::trim).filter(|t| !t.is_empty()) {
                return Some(tok.to_string());
            }
        }
    }
    None
}

async fn fetch_kimi(ctx: &Ctx) -> R<Outcome> {
    let mut key = ctx.secret("kimi_api_key");
    if key.is_none() && ctx.settings.providers.use_local_cli_credentials {
        key = kimi_cli_token();
    }
    let Some(key) = key else {
        return Ok(Outcome::Unconfigured("Add a Kimi (Moonshot) API key in Settings › Accounts".into()));
    };
    let mut last_err = "Kimi quota unavailable".to_string();
    for url in ["https://api.kimi.com/coding/v1/usages", "https://api.kimi.ai/coding/v1/usages"] {
        match send_json(CLIENT.get(url).bearer_auth(&key).header("Accept", "application/json")).await {
            Ok(v) => match parse_kimi_usage(&v) {
                Ok(data) => return Ok(Outcome::Data(data)),
                Err(e) => last_err = e,
            },
            Err(e) => last_err = e,
        }
    }
    let budget = ctx.settings.providers.kimi_budget;
    for (url, currency) in [("https://api.moonshot.ai/v1/users/me/balance", "USD"), ("https://api.moonshot.cn/v1/users/me/balance", "CNY")] {
        match send_json(CLIENT.get(url).bearer_auth(&key).header("Accept", "application/json")).await {
            Ok(v) => match parse_kimi_balance(&v, budget, currency) {
                Ok(data) => return Ok(Outcome::Data(data)),
                Err(e) => last_err = e,
            },
            Err(e) => last_err = e,
        }
    }
    Err(last_err)
}

/// OpenRouter's reports as one widget's data. `credits`: the account's (`/credits`). `key`: what the pasted key itself
/// spent and may spend (`/key`). `activity`: the account's last 30 completed UTC days (`/activity`, management key only).
fn parse_openrouter(credits: Option<&Value>, key: Option<&Value>, activity: Option<&Value>, spend: Option<&Spend>, today: chrono::NaiveDate) -> R<Value> {
    let get = |v: Option<&Value>, p: &str| v.and_then(|v| path(v, p)).and_then(num);
    let days: Option<Vec<(chrono::NaiveDate, &Value)>> = activity.and_then(|a| a["data"].as_array()).map(|days| {
        days.iter().filter_map(|d| Some((d["date"].as_str()?.get(..10)?.parse().ok()?, d))).collect()
    });
    // `field` over the days from `first` on.
    let sum = |days: &[(chrono::NaiveDate, &Value)], first: chrono::NaiveDate, field: &str| days.iter().filter(|(d, _)| *d >= first).filter_map(|(_, v)| v.get(field).and_then(num)).sum::<f64>();
    let month = today - ChronoDuration::days(i64::from(today.day0()));
    let (key_day, key_month) = (get(key, "data.usage_daily"), get(key, "data.usage_monthly"));
    let account = get(credits, "data.total_credits").zip(get(credits, "data.total_usage"));
    let mut data = if let Some((bought, used)) = account {
        let left = bought - used;
        // This month's spending: the account's days before today where they can be read, never less than the key's own.
        let spent = days.as_ref().map(|d| sum(d, month, "usage") + key_day.unwrap_or(0.0)).into_iter().chain(key_month);
        let read = spend.filter(|s| s.whole).map(|s| s.from(month.and_time(chrono::NaiveTime::MIN).and_utc().timestamp()));
        let spent = spent.chain(read).reduce(f64::max);
        // Credits have no limit but themselves: full = all there was to spend this month (or ever, without the month).
        let mut data = balance_tiers("OpenRouter", left, spent.map_or(bought, |s| left + s), "USD");
        if spent.is_some() {
            let next = month + chrono::Months::new(1);
            data["tiers"][0]["resetsAt"] = json!(next.and_time(chrono::NaiveTime::MIN).and_utc().to_rfc3339());
            data["tiers"][0]["windowSeconds"] = json!((next - month).num_seconds());
        }
        data
    } else {
        // Without the account's credits, a key with a limit of its own still says what it has left.
        let (left, limit) = get(key, "data.limit_remaining").zip(get(key, "data.limit")).ok_or("OpenRouter gives this key no balance: add a management key in Settings › Accounts")?;
        balance_tiers("OpenRouter", left, limit, "USD")
    };
    data["spend"] = json!(spend.map(Spend::json));
    data["keyDay"] = json!(key_day);
    data["keyMonth"] = json!(key_month);
    // No subscriptions: an account is on the free tier until it buys credits, then pays as it goes.
    let free = key.and_then(|k| path(k, "data.is_free_tier")).and_then(Value::as_bool);
    match free.or_else(|| account.filter(|(bought, _)| *bought > 0.0).map(|_| false)) {
        Some(true) => data["plan"] = json!("Free"),
        Some(false) => data["payAsYouGo"] = json!(true),
        None => {}
    }
    if let Some(days) = &days {
        data["periods"] = [("week", 7), ("month", 30)]
            .into_iter()
            .map(|(key, n)| {
                let of = |field: &str| sum(days, today - ChronoDuration::days(n), field);
                json!({ "key": key, "cost": of("usage"), "requests": of("requests"), "tokens": of("prompt_tokens") + of("completion_tokens") })
            })
            .collect();
    }
    Ok(data)
}

async fn fetch_openrouter(ctx: &Ctx) -> R<Outcome> {
    let (mut key, mut management) = (ctx.secret(openrouter_keys::API), ctx.secret(openrouter_keys::MANAGEMENT));
    if key.is_none() && management.is_none() {
        return Ok(Outcome::Unconfigured("Add an OpenRouter API key".into()));
    }
    let get = |what: &str, key: &str| send_json(CLIENT.get(format!("https://openrouter.ai/api/v1/{what}")).bearer_auth(key));
    let mut own = match &key {
        Some(k) => get("key", k).await.ok(),
        None => None,
    };
    let mut activity = match &management {
        Some(k) => get("activity", k).await,
        None => Err(String::new()),
    };
    // A key saved while OpenRouter could not be asked may be the other kind.
    if management.is_none() && own.as_ref().and_then(openrouter_keys::is_management) == Some(true) {
        (management, own) = (key.take(), None);
        if let Some(k) = &management {
            openrouter_keys::settle(ctx.app.db(), k, openrouter_keys::MANAGEMENT);
            activity = get("activity", k).await;
        }
    } else if let (Some(k), true) = (&management, activity.as_ref().is_err_and(|e| e.starts_with("HTTP 4"))) {
        if let Some(says) = get("key", k).await.ok().filter(|v| openrouter_keys::is_management(v) == Some(false)) {
            openrouter_keys::settle(ctx.app.db(), k, openrouter_keys::API);
            (key, own) = (management.take(), Some(says));
        }
    }
    let activity = activity.ok();
    let mut credits = Err(String::new());
    for k in [&management, &key].into_iter().flatten() {
        credits = get("credits", k).await;
        if credits.is_ok() {
            break;
        }
    }
    let now = Utc::now().timestamp();
    let hourly = match &management {
        Some(k) => send_json(CLIENT.post("https://openrouter.ai/api/v1/analytics/query").bearer_auth(k).json(&openrouter_spend::query(now))).await.ok(),
        None => None,
    };
    let kept: Option<openrouter_spend::Tracked> = ctx.kv_get(openrouter_spend::KV).and_then(|s| serde_json::from_str(&s).ok());
    let whose = {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut h = DefaultHasher::new();
        key.as_ref().or(management.as_ref()).hash(&mut h);
        h.finish()
    };
    let total = |v: Option<&Value>, p: &str| v.and_then(|v| path(v, p)).and_then(num);
    let account = total(credits.as_ref().ok(), "data.total_usage").map(|t| (true, t));
    let tracked = match account.or_else(|| total(own.as_ref(), "data.usage").map(|t| (false, t))) {
        Some((account, total)) => Some(openrouter_spend::track(kept.clone(), whose, account, total, now)),
        None => kept.clone(),
    };
    if tracked != kept {
        if let Some(s) = tracked.as_ref().and_then(|t| serde_json::to_string(t).ok()) {
            ctx.kv_set(openrouter_spend::KV, &s);
        }
    }
    let spend = openrouter_spend::spend(hourly.as_ref(), activity.as_ref(), tracked.as_ref(), now);
    let refused = credits.as_ref().err().filter(|e| !e.starts_with("HTTP 403")).cloned();
    parse_openrouter(credits.as_ref().ok(), own.as_ref(), activity.as_ref(), spend.as_ref(), Utc::now().date_naive())
        .map(Outcome::Data)
        .map_err(|e| refused.unwrap_or(e))
}

/// A CLI that prints its own quota (`Usage::CliJson`): run it signed in as the user, parse stdout. No token is read.
async fn fetch_cli_json(ctx: &Ctx, p: &'static accounts::AiProvider, args: &'static [&'static str], parse: fn(&Value) -> R<Value>) -> R<Outcome> {
    if !ctx.settings.providers.use_local_cli_credentials {
        return Ok(Outcome::Unconfigured(format!("Turn on « Use local CLI credentials » in Settings › Accounts to read {}'s quota", p.name)));
    }
    let Some(exe) = accounts::find_cli(p.id) else {
        return Ok(Outcome::Unconfigured(format!("Sign in with {} in Settings › Accounts", p.name)));
    };
    let (ok, out) = tokio::task::spawn_blocking(move || accounts::run_cli(&exe, args, Duration::from_secs(90)))
        .await
        .map_err(|e| e.to_string())??;
    let json: Option<Value> = serde_json::from_slice(&out).ok();
    match json {
        // A failed run may still print a report that says why.
        Some(v) => parse(&v).map(Outcome::Data).map_err(|e| if ok { e } else { format!("{e} (sign in again from the CLI)") }),
        None if ok => Err(format!("{} printed no JSON usage report (update the CLI)", p.name)),
        None => Err(format!("{} usage failed: sign in from its CLI, or update it", p.name)),
    }
}

// ---------------------------------------------------------------------------------------------
// Revenue
// ---------------------------------------------------------------------------------------------

const ZERO_DECIMAL: &[&str] = &["bif", "clp", "djf", "gnf", "jpy", "kmf", "krw", "mga", "pyg", "rwf", "ugx", "vnd", "vuv", "xaf", "xof", "xpf"];

/// 60 daily buckets ending today (index 59 = today), in major units.
struct Buckets {
    daily: [f64; 60],
    today: NaiveDate,
}

impl Buckets {
    fn new() -> Self {
        Self { daily: [0.0; 60], today: Local::now().date_naive() }
    }
    fn add(&mut self, at: DateTime<Utc>, amount: f64) {
        let day = at.with_timezone(&Local).date_naive();
        let age = (self.today - day).num_days();
        if (0..60).contains(&age) {
            self.daily[(59 - age) as usize] += amount;
        }
    }
    fn into_value(self, provider: &str, currency: &str, net30: Option<f64>, goal: f64) -> Value {
        let current: f64 = self.daily[30..].iter().sum();
        let previous: f64 = self.daily[..30].iter().sum();
        let delta = if previous.abs() > f64::EPSILON { (current - previous) / previous.abs() * 100.0 } else { 0.0 };
        json!({
            "provider": provider,
            "currency": currency.to_uppercase(),
            "total30d": current,
            "previous30d": previous,
            "net30d": net30.unwrap_or(current),
            "deltaPercent": delta,
            "daily": self.daily[30..].to_vec(),
            "goal": goal,
        })
    }
}

fn since_60d() -> DateTime<Utc> {
    let start = Local::now().date_naive() - ChronoDuration::days(59);
    Local
        .from_local_datetime(&start.and_hms_opt(0, 0, 0).unwrap_or_default())
        .earliest()
        .map(|d| d.with_timezone(&Utc))
        .unwrap_or_else(|| Utc::now() - ChronoDuration::days(60))
}

async fn fetch_stripe(ctx: &Ctx) -> R<Outcome> {
    let Some(key) = ctx.secret("stripe_api_key") else {
        return Ok(Outcome::Unconfigured("Add a Stripe restricted (read-only) key".into()));
    };
    let since = since_60d();
    let cutoff_30 = Utc::now() - ChronoDuration::days(30);
    let mut buckets = Buckets::new();
    let mut currency: Option<String> = None;
    let mut net30 = 0.0;
    let mut starting_after: Option<String> = None;
    for _ in 0..50 {
        let mut query: Vec<(&str, String)> = vec![("limit", "100".into()), ("created[gte]", since.timestamp().to_string())];
        if let Some(cursor) = &starting_after {
            query.push(("starting_after", cursor.clone()));
        }
        let page = send_json(CLIENT.get("https://api.stripe.com/v1/balance_transactions").bearer_auth(&key).query(&query)).await?;
        let items = page.get("data").and_then(|d| d.as_array()).cloned().unwrap_or_default();
        for tx in &items {
            let kind = tx.get("type").and_then(|t| t.as_str()).unwrap_or("");
            if !matches!(kind, "charge" | "payment" | "refund" | "payment_refund") {
                continue;
            }
            let cur = tx.get("currency").and_then(|c| c.as_str()).unwrap_or("usd").to_string();
            if currency.is_none() {
                currency = Some(cur.clone());
            }
            if currency.as_deref() != Some(cur.as_str()) {
                continue;
            }
            let divisor = if ZERO_DECIMAL.contains(&cur.as_str()) { 1.0 } else { 100.0 };
            let amount = tx.get("amount").and_then(num).unwrap_or(0.0) / divisor;
            let net = tx.get("net").and_then(num).unwrap_or(0.0) / divisor;
            let created = tx.get("created").and_then(num).unwrap_or(0.0) as i64;
            if let Some(at) = Utc.timestamp_opt(created, 0).single() {
                buckets.add(at, amount);
                if at >= cutoff_30 {
                    net30 += net;
                }
            }
        }
        let has_more = page.get("has_more").and_then(|h| h.as_bool()).unwrap_or(false);
        starting_after = items.last().and_then(|t| t.get("id")).and_then(|i| i.as_str()).map(String::from);
        if !has_more || starting_after.is_none() {
            break;
        }
    }
    Ok(Outcome::Data(buckets.into_value("Stripe", currency.as_deref().unwrap_or("usd"), Some(net30), ctx.settings.providers.revenue_goal)))
}

async fn fetch_polar(ctx: &Ctx) -> R<Outcome> {
    let Some(token) = ctx.secret("polar_access_token") else {
        return Ok(Outcome::Unconfigured("Add a Polar organization access token".into()));
    };
    let today = Local::now().date_naive();
    let start = today - ChronoDuration::days(59);
    let v = send_json(CLIENT.get("https://api.polar.sh/v1/metrics/").bearer_auth(token).query(&[
        ("start_date", start.format("%Y-%m-%d").to_string()),
        ("end_date", today.format("%Y-%m-%d").to_string()),
        ("interval", "day".to_string()),
        ("timezone", local_iana_zone()),
    ]))
    .await?;
    let periods = v.get("periods").and_then(|p| p.as_array()).cloned().unwrap_or_default();
    let mut buckets = Buckets::new();
    let mut net30 = 0.0;
    let cutoff = today - ChronoDuration::days(29);
    for p in &periods {
        let Some(ts) = p.get("timestamp").and_then(|t| t.as_str()).and_then(|t| DateTime::parse_from_rfc3339(t).ok()) else {
            continue;
        };
        // Polar reports currency amounts in cents.
        let revenue = p.get("revenue").and_then(num).unwrap_or(0.0) / 100.0;
        let net = p.get("net_revenue").and_then(num).map(|n| n / 100.0).unwrap_or(revenue);
        let day = ts.date_naive();
        let age = (today - day).num_days();
        if (0..60).contains(&age) {
            buckets.daily[(59 - age) as usize] += revenue;
        }
        if day >= cutoff {
            net30 += net;
        }
    }
    Ok(Outcome::Data(buckets.into_value("Polar", "usd", Some(net30), ctx.settings.providers.revenue_goal)))
}

async fn fetch_dodo(ctx: &Ctx) -> R<Outcome> {
    let Some(key) = ctx.secret("dodo_api_key") else {
        return Ok(Outcome::Unconfigured("Add a Dodo Payments API key".into()));
    };
    let since = since_60d().to_rfc3339();
    let mut buckets = Buckets::new();
    let mut currency: Option<String> = None;
    for page_number in 0..40 {
        let v = send_json(CLIENT.get("https://live.dodopayments.com/payments").bearer_auth(&key).query(&[
            ("created_at_gte", since.clone()),
            ("page_size", "100".to_string()),
            ("page_number", page_number.to_string()),
            ("status", "succeeded".to_string()),
        ]))
        .await?;
        let items = v.get("items").and_then(|i| i.as_array()).cloned().unwrap_or_default();
        for p in &items {
            let cur = p.get("currency").and_then(|c| c.as_str()).unwrap_or("USD").to_ascii_lowercase();
            if currency.is_none() {
                currency = Some(cur.clone());
            }
            if currency.as_deref() != Some(cur.as_str()) {
                continue;
            }
            let divisor = if ZERO_DECIMAL.contains(&cur.as_str()) { 1.0 } else { 100.0 };
            let amount = p.get("total_amount").and_then(num).unwrap_or(0.0) / divisor;
            if let Some(at) = p.get("created_at").and_then(|c| c.as_str()).and_then(|c| DateTime::parse_from_rfc3339(c).ok()) {
                buckets.add(at.with_timezone(&Utc), amount);
            }
        }
        if items.len() < 100 {
            break;
        }
    }
    Ok(Outcome::Data(buckets.into_value("Dodo Payments", currency.as_deref().unwrap_or("usd"), None, ctx.settings.providers.revenue_goal)))
}

async fn fetch_datafast(ctx: &Ctx) -> R<Outcome> {
    let Some(key) = ctx.secret("datafast_api_key") else {
        return Ok(Outcome::Unconfigured("Add a DataFast website API key (df_…)".into()));
    };
    let today = Local::now().date_naive();
    let start = today - ChronoDuration::days(59);
    let v = send_json(CLIENT.get("https://datafa.st/api/v1/analytics/timeseries").bearer_auth(key).query(&[
        ("fields", "revenue".to_string()),
        ("interval", "day".to_string()),
        ("startAt", start.format("%Y-%m-%d").to_string()),
        ("endAt", today.format("%Y-%m-%d").to_string()),
        ("limit", "100".to_string()),
        ("timezone", local_iana_zone()),
    ]))
    .await?;
    let currency = v.get("currency").and_then(|c| c.as_str()).unwrap_or("USD").to_string();
    let rows = v.get("data").and_then(|d| d.as_array()).cloned().unwrap_or_default();
    let mut buckets = Buckets::new();
    for row in &rows {
        let revenue = row.get("revenue").and_then(num).unwrap_or(0.0);
        let Some(ts) = row.get("timestamp").and_then(|t| t.as_str()) else { continue };
        let day = DateTime::parse_from_rfc3339(ts)
            .map(|d| d.date_naive())
            .or_else(|_| NaiveDate::parse_from_str(&ts[..10.min(ts.len())], "%Y-%m-%d"));
        if let Ok(day) = day {
            let age = (today - day).num_days();
            if (0..60).contains(&age) {
                buckets.daily[(59 - age) as usize] += revenue;
            }
        }
    }
    Ok(Outcome::Data(buckets.into_value("DataFast", &currency, None, ctx.settings.providers.revenue_goal)))
}

/// Best-effort IANA name for the local zone (chrono only knows the offset); falls back to UTC.
fn local_iana_zone() -> String {
    std::env::var("TZ").ok().filter(|z| z.parse::<chrono_tz::Tz>().is_ok()).unwrap_or_else(|| {
        let offset = Local::now().offset().local_minus_utc();
        if offset == 0 { "UTC".into() } else {
            // Etc/GMT zones have inverted signs and only whole hours.
            if offset % 3600 == 0 { format!("Etc/GMT{:+}", -offset / 3600) } else { "UTC".into() }
        }
    })
}

// ---------------------------------------------------------------------------------------------
// Mail & social
// ---------------------------------------------------------------------------------------------

/// Track the first value seen each local day to compute "+N today".
fn daily_delta(ctx: &Ctx, id: &str, value: f64) -> f64 {
    let key = format!("daily-first:{id}:{}", Local::now().format("%Y-%m-%d"));
    match ctx.kv_get(&key).and_then(|v| v.parse::<f64>().ok()) {
        Some(first) => value - first,
        None => {
            ctx.kv_set(&key, &value.to_string());
            0.0
        }
    }
}

fn local_midnight_epoch() -> i64 {
    let today = Local::now().date_naive();
    Local
        .from_local_datetime(&today.and_hms_opt(0, 0, 0).unwrap_or_default())
        .earliest()
        .map(|d| d.timestamp())
        .unwrap_or_else(|| Utc::now().timestamp() - 86400)
}

fn xml_tag<'a>(text: &'a str, tag: &str) -> Option<&'a str> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = text.find(&open)? + open.len();
    let end = text[start..].find(&close)? + start;
    Some(&text[start..end])
}

async fn fetch_gmail(ctx: &Ctx) -> R<Outcome> {
    if let Some(token) = ctx.secret("gmail_oauth_token") {
        let label = send_json(CLIENT.get("https://gmail.googleapis.com/gmail/v1/users/me/labels/INBOX").bearer_auth(&token)).await?;
        let unread = label.get("messagesUnread").and_then(num).unwrap_or(0.0);
        let today = send_json(
            CLIENT
                .get("https://gmail.googleapis.com/gmail/v1/users/me/messages")
                .bearer_auth(&token)
                .query(&[("q", format!("in:inbox after:{}", local_midnight_epoch())), ("maxResults", "500".into())]),
        )
        .await?;
        let today_count = today
            .get("messages")
            .and_then(|m| m.as_array())
            .map(|m| m.len() as f64)
            .or_else(|| today.get("resultSizeEstimate").and_then(num))
            .unwrap_or(0.0);
        return Ok(Outcome::Data(json!({ "unread": unread, "today": today_count, "account": ctx.settings.providers.gmail_address })));
    }
    let address = ctx.settings.providers.gmail_address.trim().to_string();
    let (Some(password), false) = (ctx.secret("gmail_app_password"), address.is_empty()) else {
        return Ok(Outcome::Unconfigured("Add a Gmail OAuth token, or your address + an app password".into()));
    };
    let resp = CLIENT
        .get("https://mail.google.com/mail/feed/atom")
        .basic_auth(&address, Some(password.replace(' ', "")))
        .send()
        .await
        .map_err(|e| format!("network error: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("Gmail Atom feed returned HTTP {}", resp.status().as_u16()));
    }
    let text = resp.text().await.map_err(|e| e.to_string())?;
    let unread = xml_tag(&text, "fullcount").and_then(|c| c.trim().parse::<f64>().ok()).unwrap_or(0.0);
    let midnight = local_midnight_epoch();
    let today_count = text
        .split("<entry>")
        .skip(1)
        .filter(|entry| {
            xml_tag(entry, "issued")
                .and_then(|d| DateTime::parse_from_rfc3339(d.trim()).ok())
                .map(|d| d.timestamp() >= midnight)
                .unwrap_or(false)
        })
        .count() as f64;
    Ok(Outcome::Data(json!({ "unread": unread, "today": today_count, "account": address })))
}

async fn fetch_x(ctx: &Ctx) -> R<Outcome> {
    let user = ctx.settings.providers.x_username.trim().trim_start_matches('@').to_string();
    let (Some(token), false) = (ctx.secret("x_bearer_token"), user.is_empty()) else {
        return Ok(Outcome::Unconfigured("Add an X API bearer token and your @handle".into()));
    };
    let v = send_json(
        CLIENT
            .get(format!("https://api.x.com/2/users/by/username/{user}"))
            .bearer_auth(token)
            .query(&[("user.fields", "public_metrics")]),
    )
    .await?;
    let followers = path(&v, "data.public_metrics.followers_count").and_then(num).ok_or("no follower count in response")?;
    let delta = daily_delta(ctx, "x", followers);
    Ok(Outcome::Data(json!({ "followers": followers, "deltaToday": delta, "handle": format!("@{user}"), "metric": "followers" })))
}

async fn fetch_youtube(ctx: &Ctx) -> R<Outcome> {
    let channel = ctx.settings.providers.youtube_channel_id.trim().to_string();
    let (Some(key), false) = (ctx.secret("youtube_api_key"), channel.is_empty()) else {
        return Ok(Outcome::Unconfigured("Add a YouTube Data API key and channel id / @handle".into()));
    };
    let (param, value) = if channel.starts_with('@') { ("forHandle", channel.clone()) } else { ("id", channel.clone()) };
    let v = send_json(
        CLIENT
            .get("https://www.googleapis.com/youtube/v3/channels")
            .query(&[("part", "statistics,snippet"), (param, value.as_str()), ("key", key.as_str())]),
    )
    .await?;
    let item = path(&v, "items.0").ok_or("channel not found")?;
    let subs = path(item, "statistics.subscriberCount").and_then(num).unwrap_or(0.0);
    let title = path(item, "snippet.title").and_then(|t| t.as_str()).unwrap_or(&channel).to_string();
    let delta = daily_delta(ctx, "youtube", subs);
    Ok(Outcome::Data(json!({ "followers": subs, "deltaToday": delta, "handle": title, "metric": "subscribers" })))
}

async fn fetch_instagram(ctx: &Ctx) -> R<Outcome> {
    let user = ctx.settings.providers.instagram_user_id.trim().to_string();
    let (Some(token), false) = (ctx.secret("instagram_access_token"), user.is_empty()) else {
        return Ok(Outcome::Unconfigured("Add an Instagram Graph API token and IG user id".into()));
    };
    let v = send_json(
        CLIENT
            .get(format!("https://graph.facebook.com/v21.0/{user}"))
            .query(&[("fields", "followers_count,username"), ("access_token", token.as_str())]),
    )
    .await?;
    let followers = v.get("followers_count").and_then(num).ok_or("no followers_count in response")?;
    let handle = v.get("username").and_then(|u| u.as_str()).map(|u| format!("@{u}")).unwrap_or(user);
    let delta = daily_delta(ctx, "instagram", followers);
    Ok(Outcome::Data(json!({ "followers": followers, "deltaToday": delta, "handle": handle, "metric": "followers" })))
}

/// TikTok has no keyless follower API: read the count the public profile page embeds.
/// shortcut: breaks if TikTok changes its page JSON; switch to the Display API (OAuth, user.info.stats) then.
async fn fetch_tiktok(ctx: &Ctx) -> R<Outcome> {
    let user = ctx.settings.providers.tiktok_username.trim().trim_start_matches('@').to_string();
    if user.is_empty() {
        return Ok(Outcome::Unconfigured("Add your TikTok @handle".into()));
    }
    let resp = CLIENT
        .get(format!("https://www.tiktok.com/@{user}"))
        .header("Accept-Language", "en-US,en;q=0.8")
        .send()
        .await
        .map_err(|e| format!("network error: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("TikTok returned HTTP {}", resp.status().as_u16()));
    }
    let html = resp.text().await.map_err(|e| e.to_string())?;
    let followers = tiktok_followers(&html).ok_or("TikTok profile not found or page format changed")?;
    let delta = daily_delta(ctx, "tiktok", followers);
    Ok(Outcome::Data(json!({ "followers": followers, "deltaToday": delta, "handle": format!("@{user}"), "metric": "followers" })))
}

/// Exact count from `statsV2` (a string), else the rounded `stats` number.
fn tiktok_followers(html: &str) -> Option<f64> {
    ["\"statsV2\":{\"followerCount\":\"", "\"stats\":{\"followerCount\":"].iter().find_map(|key| {
        let rest = &html[html.find(key)? + key.len()..];
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        digits.parse().ok()
    })
}

// ---------------------------------------------------------------------------------------------
// Developer
// ---------------------------------------------------------------------------------------------

async fn fetch_github(ctx: &Ctx) -> R<Outcome> {
    let Some(token) = ctx.secret("github_token") else {
        return Ok(Outcome::Unconfigured("Add a GitHub token (read:user, notifications)".into()));
    };
    let username = ctx.settings.providers.github_username.trim().to_string();
    let query = if username.is_empty() {
        "query { viewer { login contributionsCollection { contributionCalendar { totalContributions weeks { contributionDays { date contributionCount } } } } } }".to_string()
    } else {
        format!(
            "query {{ user(login: \"{}\") {{ login contributionsCollection {{ contributionCalendar {{ totalContributions weeks {{ contributionDays {{ date contributionCount }} }} }} }} }} }}",
            username.replace('"', "")
        )
    };
    let v = send_json(CLIENT.post("https://api.github.com/graphql").bearer_auth(&token).json(&json!({ "query": query }))).await?;
    if let Some(err) = path(&v, "errors.0.message").and_then(|m| m.as_str()) {
        return Err(err.to_string());
    }
    let root = path(&v, "data.viewer").or_else(|| path(&v, "data.user")).ok_or("no GitHub user in response")?;
    let calendar = path(root, "contributionsCollection.contributionCalendar").ok_or("no contribution calendar")?;
    let weeks: Vec<Vec<f64>> = calendar
        .get("weeks")
        .and_then(|w| w.as_array())
        .map(|weeks| {
            weeks
                .iter()
                .map(|w| {
                    w.get("contributionDays")
                        .and_then(|d| d.as_array())
                        .map(|days| days.iter().map(|d| d.get("contributionCount").and_then(num).unwrap_or(0.0)).collect())
                        .unwrap_or_default()
                })
                .collect()
        })
        .unwrap_or_default();
    let weeks: Vec<Vec<f64>> = weeks.into_iter().rev().take(52).collect::<Vec<_>>().into_iter().rev().collect();
    let total = calendar.get("totalContributions").and_then(num).unwrap_or(0.0);

    let resp = CLIENT
        .get("https://api.github.com/notifications")
        .bearer_auth(&token)
        .header("Accept", "application/vnd.github+json")
        .query(&[("per_page", "50")])
        .send()
        .await
        .map_err(|e| format!("network error: {e}"))?;
    let more = resp.headers().get("link").and_then(|l| l.to_str().ok()).map(|l| l.contains("rel=\"next\"")).unwrap_or(false);
    let notifications = if resp.status().is_success() {
        resp.json::<Value>().await.ok().and_then(|n| n.as_array().map(|a| a.len())).unwrap_or(0)
    } else {
        0
    };
    let login = root.get("login").and_then(|l| l.as_str()).unwrap_or("");
    Ok(Outcome::Data(json!({ "login": login, "weeks": weeks, "total": total, "notifications": notifications, "notificationsMore": more })))
}

fn current_streak(calendar: &Value) -> u32 {
    let map: HashMap<String, f64> = match calendar {
        Value::String(s) => serde_json::from_str::<HashMap<String, Value>>(s)
            .map(|m| m.into_iter().filter_map(|(k, v)| num(&v).map(|n| (k, n))).collect())
            .unwrap_or_default(),
        Value::Object(o) => o.iter().filter_map(|(k, v)| num(v).map(|n| (k.clone(), n))).collect(),
        _ => HashMap::new(),
    };
    let active: std::collections::HashSet<NaiveDate> = map
        .iter()
        .filter(|(_, c)| **c > 0.0)
        .filter_map(|(k, _)| k.parse::<i64>().ok())
        .filter_map(|ts| Utc.timestamp_opt(ts, 0).single().map(|d| d.date_naive()))
        .collect();
    let mut day = Utc::now().date_naive();
    if !active.contains(&day) {
        day -= ChronoDuration::days(1);
    }
    let mut streak = 0;
    while active.contains(&day) {
        streak += 1;
        day -= ChronoDuration::days(1);
    }
    streak
}

async fn fetch_leetcode(ctx: &Ctx) -> R<Outcome> {
    let user = ctx.settings.providers.leetcode_username.trim().to_string();
    if user.is_empty() {
        return Ok(Outcome::Unconfigured("Set your LeetCode username".into()));
    }
    let query = "query userStats($username: String!) { matchedUser(username: $username) { submitStatsGlobal { acSubmissionNum { difficulty count } } userCalendar { streak totalActiveDays submissionCalendar } } }";
    let v = send_json(
        CLIENT
            .post("https://leetcode.com/graphql")
            .header("Referer", "https://leetcode.com")
            .json(&json!({ "query": query, "variables": { "username": user } })),
    )
    .await?;
    let matched = path(&v, "data.matchedUser").filter(|m| !m.is_null()).ok_or("LeetCode user not found")?;
    let mut counts: HashMap<String, f64> = HashMap::new();
    for item in path(matched, "submitStatsGlobal.acSubmissionNum").and_then(|a| a.as_array()).cloned().unwrap_or_default() {
        if let (Some(d), Some(c)) = (item.get("difficulty").and_then(|d| d.as_str()), item.get("count").and_then(num)) {
            counts.insert(d.to_string(), c);
        }
    }
    let streak = path(matched, "userCalendar.submissionCalendar").map(current_streak).unwrap_or(0);
    let max_streak = path(matched, "userCalendar.streak").and_then(num).unwrap_or(0.0);
    Ok(Outcome::Data(json!({
        "username": user,
        "solved": counts.get("All").copied().unwrap_or(0.0),
        "easy": counts.get("Easy").copied().unwrap_or(0.0),
        "medium": counts.get("Medium").copied().unwrap_or(0.0),
        "hard": counts.get("Hard").copied().unwrap_or(0.0),
        "streak": streak,
        "maxStreak": max_streak,
    })))
}

async fn fetch_api_counter(ctx: &Ctx) -> R<Outcome> {
    let url = ctx.settings.providers.api_counter_url.trim().to_string();
    if url.is_empty() {
        return Ok(Outcome::Unconfigured("Set a JSON endpoint URL for the API counter".into()));
    }
    if !url.starts_with("https://") && !url.starts_with("http://localhost") && !url.starts_with("http://127.0.0.1") {
        return Err("the API counter URL must be https:// (or localhost)".into());
    }
    let mut req = CLIENT.get(&url);
    if let Some(token) = ctx.secret("api_counter_token") {
        req = req.bearer_auth(token);
    }
    let resp = req.send().await.map_err(|e| format!("network error: {e}"))?;
    let status = resp.status();
    let text = resp.text().await.map_err(|e| e.to_string())?;
    if !status.is_success() {
        return Err(format!("HTTP {}", status.as_u16()));
    }
    let value = match serde_json::from_str::<Value>(&text) {
        Ok(json) => {
            let p = ctx.settings.providers.api_counter_json_path.trim();
            let target = if p.is_empty() { Some(&json) } else { path(&json, p) };
            target.and_then(num).ok_or_else(|| format!("no number at path '{p}'"))?
        }
        Err(_) => text.trim().parse::<f64>().map_err(|_| "response is neither JSON nor a number".to_string())?,
    };
    let delta = daily_delta(ctx, "api_counter", value);
    Ok(Outcome::Data(json!({ "value": value, "deltaToday": delta, "label": ctx.settings.providers.api_counter_label })))
}

// ---------------------------------------------------------------------------------------------
// Weather (Open-Meteo, no key) & calendar
// ---------------------------------------------------------------------------------------------

async fn fetch_weather(ctx: &Ctx) -> R<Outcome> {
    let p = &ctx.settings.providers;
    let unit = if p.weather_fahrenheit { "fahrenheit" } else { "celsius" };
    let v = send_json(CLIENT.get("https://api.open-meteo.com/v1/forecast").query(&[
        ("latitude", p.weather_latitude.to_string()),
        ("longitude", p.weather_longitude.to_string()),
        ("hourly", "temperature_2m,weather_code,precipitation_probability".to_string()),
        ("current", "temperature_2m,weather_code,is_day".to_string()),
        ("daily", "weather_code,temperature_2m_max,temperature_2m_min".to_string()),
        ("temperature_unit", unit.to_string()),
        ("timezone", "auto".to_string()),
        ("forecast_days", "7".to_string()),
    ]))
    .await?;
    let times = path(&v, "hourly.time").and_then(|t| t.as_array()).cloned().unwrap_or_default();
    let temps = path(&v, "hourly.temperature_2m").and_then(|t| t.as_array()).cloned().unwrap_or_default();
    let codes = path(&v, "hourly.weather_code").and_then(|t| t.as_array()).cloned().unwrap_or_default();
    let precip = path(&v, "hourly.precipitation_probability").and_then(|t| t.as_array()).cloned().unwrap_or_default();
    let now_local = path(&v, "current.time").and_then(|t| t.as_str()).unwrap_or("").to_string();
    let now_hour = now_local.get(..13).unwrap_or("");
    let start = times.iter().position(|t| t.as_str().map(|s| s.get(..13).unwrap_or("") >= now_hour).unwrap_or(false)).unwrap_or(0);
    let hourly: Vec<Value> = (start..(start + 12).min(times.len()))
        .map(|i| {
            json!({
                "time": times[i],
                "temp": temps.get(i).and_then(num),
                "code": codes.get(i).and_then(num),
                "precip": precip.get(i).and_then(num),
            })
        })
        .collect();
    let daily_times = path(&v, "daily.time").and_then(|t| t.as_array()).cloned().unwrap_or_default();
    let daily: Vec<Value> = daily_times
        .iter()
        .enumerate()
        .map(|(i, date)| {
            json!({
                "date": date,
                "code": path(&v, &format!("daily.weather_code.{i}")).and_then(num),
                "high": path(&v, &format!("daily.temperature_2m_max.{i}")).and_then(num),
                "low": path(&v, &format!("daily.temperature_2m_min.{i}")).and_then(num),
            })
        })
        .collect();
    Ok(Outcome::Data(json!({
        "city": p.weather_city,
        "unit": if p.weather_fahrenheit { "F" } else { "C" },
        "current": path(&v, "current.temperature_2m").and_then(num),
        "code": path(&v, "current.weather_code").and_then(num),
        "isDay": path(&v, "current.is_day").and_then(num).map(|d| d > 0.0).unwrap_or(true),
        "high": path(&v, "daily.temperature_2m_max.0").and_then(num),
        "low": path(&v, "daily.temperature_2m_min.0").and_then(num),
        "hourly": hourly,
        "daily": daily,
    })))
}

/// The language codes Open-Meteo geocoding answers in; anything else falls back to English, because the
/// geocoder matches the script of the language asked for — a Cyrillic name sent as `fr` comes back empty.
fn geo_language(language: &str) -> &'static str {
    match language {
        "de" => "de",
        "fr" => "fr",
        "es" => "es",
        "it" => "it",
        "pt" => "pt",
        "ru" => "ru",
        "tr" => "tr",
        "hi" => "hi",
        "ja" => "ja",
        "zh" => "zh",
        _ => "en",
    }
}

/// Open-Meteo geocoding (free, no key): city auto-complete for weather and prayer times.
pub async fn geocode(query: &str, language: &str) -> R<Vec<Value>> {
    let q = query.trim();
    if q.chars().count() < 2 {
        return Ok(Vec::new());
    }
    let lang = geo_language(language);
    let v = send_json(CLIENT.get("https://geocoding-api.open-meteo.com/v1/search").query(&[
        ("name", q),
        ("count", "8"),
        ("language", lang),
        ("format", "json"),
    ]))
    .await?;
    Ok(v["results"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| {
            Some(json!({
                "name": r["name"].as_str()?,
                "country": r["country"].as_str().unwrap_or(""),
                "admin": r["admin1"].as_str().unwrap_or(""),
                "latitude": r["latitude"].as_f64()?,
                "longitude": r["longitude"].as_f64()?,
            }))
        })
        .collect())
}

const LOCAL_EVENTS_KEY: &str = "calendar_local_events";

/// Events added from the calendar flyout's quick-add bar (kept in SQLite, merged into every feed).
pub fn local_events(db: &crate::storage::db::Db) -> Vec<Value> {
    db.kv_get(LOCAL_EVENTS_KEY).and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

pub fn save_local_events(db: &crate::storage::db::Db, events: &[Value]) -> R<()> {
    let json = serde_json::to_string(events).map_err(|e| e.to_string())?;
    db.kv_set(LOCAL_EVENTS_KEY, &json).map_err(|e| e.to_string())
}

/// Quick-add from the calendar flyout: validates and stores a local event (refresh the `calendar` provider after).
pub fn add_local_event(db: &crate::storage::db::Db, title: &str, start: &str, end: &str) -> R<()> {
    let title = title.trim();
    if title.is_empty() || title.chars().count() > 200 {
        return Err("invalid event title".into());
    }
    let parse = |s: &str| chrono::DateTime::parse_from_rfc3339(s).map_err(|_| format!("invalid date '{s}'"));
    let (from, to) = (parse(start)?, parse(end)?);
    if to <= from {
        return Err("the event must end after it starts".into());
    }
    let mut events = local_events(db);
    events.push(json!({
        "uid": format!("local-{}", chrono::Utc::now().timestamp_millis()),
        "title": title,
        "start": from.to_rfc3339(),
        "end": to.to_rfc3339(),
        "allDay": false,
        "location": null,
        "url": null,
        "calendar": "Lucent",
    }));
    // Past events are pruned so the list stays small.
    let cutoff = chrono::Utc::now() - chrono::Duration::days(30);
    events.retain(|e| e["end"].as_str().and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok()).is_some_and(|d| d > cutoff));
    save_local_events(db, &events)
}

pub fn delete_local_event(db: &crate::storage::db::Db, uid: &str) -> R<()> {
    let mut events = local_events(db);
    events.retain(|e| e["uid"].as_str() != Some(uid));
    save_local_events(db, &events)
}

async fn fetch_calendar(ctx: &Ctx) -> R<Outcome> {
    let local = local_events(ctx.app.db());
    let Some(urls) = ctx.secret("ics_urls") else {
        if !local.is_empty() {
            return Ok(Outcome::Data(json!({ "events": local })));
        }
        return Ok(Outcome::Unconfigured("Add a private ICS / iCal feed URL in Settings › Calendar".into()));
    };
    let events = ical_parser::fetch_all(&CLIENT, &urls).await?;
    let mut events = serde_json::to_value(events).map_err(|e| e.to_string())?;
    if let Some(list) = events.as_array_mut() {
        list.extend(local);
    }
    Ok(Outcome::Data(json!({ "events": events })))
}

async fn fetch_prayer(ctx: &Ctx) -> R<Outcome> {
    let db = ctx.app.db();
    match prayer_times::load(&CLIENT, db, &ctx.settings.prayer).await? {
        Some(data) => Ok(Outcome::Data(data)),
        None => Ok(Outcome::Unconfigured("Choose a Mawaqit mosque or a city".into())),
    }
}

// ---------------------------------------------------------------------------------------------
// Simulation (offline testing). Values drift with time so automations can be exercised.
// ---------------------------------------------------------------------------------------------

fn wave(period_secs: f64, phase: f64) -> f64 {
    let t = Utc::now().timestamp() as f64;
    ((t / period_secs) * std::f64::consts::TAU + phase).sin()
}

fn sim_reset(hours: i64) -> Option<String> {
    Some((Utc::now() + ChronoDuration::hours(hours)).with_minute(0).unwrap_or_else(Utc::now).to_rfc3339())
}

fn sim_revenue(provider: &str, base: f64, goal: f64) -> Value {
    let mut b = Buckets::new();
    let today = b.today;
    for i in 0..60 {
        let day = today - ChronoDuration::days(59 - i);
        let weekday_boost = if day.weekday().number_from_monday() <= 5 { 1.15 } else { 0.75 };
        let trend = if i >= 30 { 1.31 } else { 1.0 };
        let noise = ((i as f64 * 1.7).sin() + 1.2) / 2.2;
        b.daily[i as usize] = (base / 30.0) * weekday_boost * trend * (0.7 + 0.6 * noise) / 1.31;
    }
    // Nudge the 30-day total so it straddles the $3,000 milestone over time (rule 3 testing).
    let total: f64 = b.daily[30..].iter().sum();
    let target = base + 60.0 * wave(1800.0, 0.0);
    let scale = if total > 0.0 { target / total } else { 1.0 };
    for v in b.daily[30..].iter_mut() {
        *v *= scale;
    }
    b.into_value(provider, "usd", Some(target * 0.97), goal)
}

fn simulate(id: &str, settings: &Settings) -> Option<Value> {
    let goal = settings.providers.revenue_goal;
    Some(match id {
        "claude" => json!({ "provider": "Claude", "plan": "Max", "tiers": [
            tier("five_hour", "Session", 46.0 + 20.0 * wave(3600.0, 0.3), sim_reset(2), Some(18000.0)),
            tier("seven_day", "Weekly", 86.0 + 3.0 * wave(7200.0, 1.0), Some((Utc::now() + ChronoDuration::days(2)).to_rfc3339()), Some(604800.0)),
            tier("seven_day_opus", "Opus", 31.0 + 6.0 * wave(5400.0, 2.0), Some((Utc::now() + ChronoDuration::days(2)).to_rfc3339()), Some(604800.0)),
        ]}),
        "chatgpt" => json!({ "provider": "ChatGPT", "plan": "Plus", "tiers": [
            tier("primary_window", "5h", 38.0 + 15.0 * wave(2400.0, 0.0), sim_reset(3), Some(18000.0)),
            tier("secondary_window", "Weekly", 54.0, Some((Utc::now() + ChronoDuration::days(4)).to_rfc3339()), Some(604800.0)),
        ]}),
        "gemini" => json!({ "provider": "Gemini", "plan": Value::Null, "tiers": [
            tier("pro", "Pro", 62.0 + 8.0 * wave(3000.0, 0.5), sim_reset(9), Some(86400.0)),
            tier("flash", "Flash", 18.0 + 5.0 * wave(3000.0, 1.5), sim_reset(9), Some(86400.0)),
        ]}),
        "openrouter" => {
            let day = |n: i64, usage: f64| json!({ "date": (Utc::now() - ChronoDuration::days(n)).format("%Y-%m-%d").to_string(), "usage": usage, "requests": usage * 90.0, "prompt_tokens": usage * 4e5, "completion_tokens": usage * 3e4 });
            let now = Utc::now().timestamp();
            // A few busy hours a day, more some days than others.
            let hours = (0..30 * 24).filter(|h| (h * 7) % 24 < 9).map(|h| (now - h * 3600, 0.02 + 0.09 * f64::from((h * 31 % 17) as i32 * (h / 24 % 5) as i32) / 17.0)).collect();
            return parse_openrouter(
                Some(&json!({ "data": { "total_credits": 60.0, "total_usage": 32.15 } })),
                Some(&json!({ "data": { "usage_daily": 0.42, "usage_monthly": 9.8, "is_free_tier": false } })),
                Some(&json!({ "data": [day(1, 1.9), day(3, 4.2), day(12, 7.5)] })),
                Some(&Spend { hours, since: now - 32 * 86_400, whole: true }),
                Utc::now().date_naive(),
            )
            .ok();
        }
        "grok" => balance_tiers("Grok", 21.4, settings.providers.grok_budget, "USD"),
        "deepseek" => balance_tiers("DeepSeek", 37.9, settings.providers.deepseek_budget, "USD"),
        "antigravity" => json!({ "provider": "Antigravity", "plan": Value::Null, "tiers": [
            tier("gemini-5h", "Gemini 5h", 34.0 + 12.0 * wave(2800.0, 0.4), sim_reset(3), Some(18000.0)),
            tier("gemini-weekly", "Gemini 7d", 58.0, Some((Utc::now() + ChronoDuration::days(3)).to_rfc3339()), Some(604800.0)),
            tier("3p-5h", "Claude/GPT 5h", 71.0 + 9.0 * wave(3300.0, 1.1), sim_reset(2), Some(18000.0)),
            tier("3p-weekly", "Claude/GPT 7d", 40.0, Some((Utc::now() + ChronoDuration::days(3)).to_rfc3339()), Some(604800.0)),
        ]}),
        "glm" => json!({ "provider": "GLM", "plan": "pro", "tiers": [
            tier("tokens", "5h", 24.0 + 10.0 * wave(2000.0, 0.0), sim_reset(4), Some(18000.0)),
            tier("mcp", "MCP", 12.0, Some((Utc::now() + ChronoDuration::days(12)).to_rfc3339()), None),
        ]}),
        "minimax" => json!({ "provider": "MiniMax", "plan": Value::Null, "tiers": [
            tier("tokens", "5h", 28.0 + 11.0 * wave(2200.0, 0.0), sim_reset(3), Some(18000.0)),
            tier("weekly", "Weekly", 44.0, Some((Utc::now() + ChronoDuration::days(4)).to_rfc3339()), Some(604800.0)),
        ]}),
        "kimi" => json!({ "provider": "Kimi", "plan": Value::Null, "tiers": [
            tier("tokens", "5h", 26.0 + 10.0 * wave(2100.0, 0.0), sim_reset(4), Some(18000.0)),
            tier("weekly", "Weekly", 41.0, Some((Utc::now() + ChronoDuration::days(4)).to_rfc3339()), Some(604800.0)),
        ]}),
        "stripe" => sim_revenue("Stripe", 3012.0, goal),
        "polar" => sim_revenue("Polar", 8551.0, goal),
        "dodo" => sim_revenue("Dodo Payments", 1180.0, goal),
        "datafast" => sim_revenue("DataFast", 2980.0, goal),
        "gmail" => json!({ "unread": 4, "today": 9, "account": "you@example.com" }),
        "x" => json!({ "followers": 12480 + (wave(900.0, 0.0) * 8.0) as i64, "deltaToday": 37, "handle": "@lucent", "metric": "followers" }),
        "youtube" => json!({ "followers": 48210, "deltaToday": 112, "handle": "lucent", "metric": "subscribers" }),
        "instagram" => json!({ "followers": 9031, "deltaToday": 14, "handle": "@lucent", "metric": "followers" }),
        "tiktok" => json!({ "followers": 23640, "deltaToday": 85, "handle": "@lucent", "metric": "followers" }),
        "github" => {
            let weeks: Vec<Vec<f64>> = (0..52)
                .map(|w| (0..7).map(|d| {
                    let x = ((w * 7 + d) as f64 * 12.9898).sin() * 43758.5453;
                    let r = x - x.floor();
                    if r < 0.28 { 0.0 } else { (r * 14.0).floor() }
                }).collect())
                .collect();
            let total: f64 = weeks.iter().flatten().sum();
            json!({ "login": "octocat", "weeks": weeks, "total": total, "notifications": 7, "notificationsMore": false })
        }
        "leetcode" => json!({ "username": "lucent", "solved": 412, "easy": 160, "medium": 210, "hard": 42, "streak": 14, "maxStreak": 61 }),
        "api_counter" => json!({ "value": 128400 + (Utc::now().timestamp() % 3600), "deltaToday": 2314, "label": settings.providers.api_counter_label }),
        "weather" => {
            let now = Local::now();
            let hourly: Vec<Value> = (0..12).map(|i| {
                let t = now + ChronoDuration::hours(i);
                json!({ "time": t.format("%Y-%m-%dT%H:00").to_string(), "temp": 36.0 - (i as f64 * 0.3).round(), "code": if i < 4 { 1 } else { 3 }, "precip": i * 5 })
            }).collect();
            let daily: Vec<Value> = (0..7).map(|i| {
                let d = now + ChronoDuration::days(i);
                let code = [1, 2, 3, 61, 1, 0, 2][i as usize];
                json!({ "date": d.format("%Y-%m-%d").to_string(), "code": code, "high": 38 - i % 3, "low": 29 - i % 2 })
            }).collect();
            json!({ "city": settings.providers.weather_city, "unit": if settings.providers.weather_fahrenheit { "F" } else { "C" }, "current": 36, "code": 1, "isDay": true, "high": 38, "low": 29, "hourly": hourly, "daily": daily })
        }
        "calendar" => {
            // Anchor the meeting to the current 20-minute block so it is always 0-20 minutes away.
            let now = Utc::now();
            let block = now.timestamp() / 1200;
            let meeting = Utc.timestamp_opt((block + 1) * 1200 - 120, 0).single().unwrap_or(now);
            let meeting = if meeting <= now { meeting + ChronoDuration::minutes(20) } else { meeting };
            let renewal = now + ChronoDuration::hours(20);
            let lunch = now + ChronoDuration::hours(3);
            json!({ "events": [
                { "uid": format!("sim-design-{block}"), "title": "Design review", "start": meeting.to_rfc3339(), "end": (meeting + ChronoDuration::minutes(30)).to_rfc3339(), "allDay": false, "location": "Zoom", "url": "https://calendar.google.com", "calendar": "Work" },
                { "uid": "sim-lunch", "title": "Lunch with Sam", "start": lunch.to_rfc3339(), "end": (lunch + ChronoDuration::hours(1)).to_rfc3339(), "allDay": false, "location": Value::Null, "url": Value::Null, "calendar": "Personal" },
                { "uid": "sim-renewal", "title": "Figma subscription renewal", "start": renewal.to_rfc3339(), "end": (renewal + ChronoDuration::minutes(15)).to_rfc3339(), "allDay": false, "location": Value::Null, "url": "https://www.figma.com/settings", "calendar": "Billing", "recurring": true },
            ]})
        }
        "prayer" => prayer_times::simulate(&settings.prayer),
        _ => return None,
    })
}

// ---------------------------------------------------------------------------------------------
// Dispatch & polling
// ---------------------------------------------------------------------------------------------

async fn fetch_one(ctx: &Ctx, id: &str) -> R<Outcome> {
    if let Some(p) = accounts::ai(id) {
        return match p.usage {
            accounts::Usage::CliJson { args, parse } => fetch_cli_json(ctx, p, args, parse).await,
            accounts::Usage::Builtin => match id {
                "claude" => fetch_claude(ctx).await,
                "chatgpt" => fetch_chatgpt(ctx).await,
                "gemini" => fetch_gemini(ctx).await,
                "openrouter" => fetch_openrouter(ctx).await,
                "grok" => fetch_grok(ctx).await,
                "deepseek" => fetch_deepseek(ctx).await,
                "glm" => fetch_glm(ctx).await,
                "minimax" => fetch_minimax(ctx).await,
                "kimi" => fetch_kimi(ctx).await,
                other => Err(format!("no usage flow for '{other}'")),
            },
        };
    }
    match id {
        "stripe" => fetch_stripe(ctx).await,
        "polar" => fetch_polar(ctx).await,
        "dodo" => fetch_dodo(ctx).await,
        "datafast" => fetch_datafast(ctx).await,
        "gmail" => fetch_gmail(ctx).await,
        "x" => fetch_x(ctx).await,
        "youtube" => fetch_youtube(ctx).await,
        "instagram" => fetch_instagram(ctx).await,
        "tiktok" => fetch_tiktok(ctx).await,
        "github" => fetch_github(ctx).await,
        "leetcode" => fetch_leetcode(ctx).await,
        "api_counter" => fetch_api_counter(ctx).await,
        "weather" => fetch_weather(ctx).await,
        "calendar" => fetch_calendar(ctx).await,
        "prayer" => fetch_prayer(ctx).await,
        other => Err(format!("unknown provider '{other}'")),
    }
}

const WEATHER_CACHE_KEY: &str = "weather_cache";

// Automatic and manual reads share one in-flight slot per AI provider.
static IN_FLIGHT: Lazy<Mutex<std::collections::HashSet<String>>> = Lazy::new(Default::default);

struct Flight<'a>(&'a str);

impl<'a> Flight<'a> {
    fn start(id: &'a str) -> Option<Self> {
        IN_FLIGHT.lock().insert(id.to_owned()).then(|| Self(id))
    }
}

impl Drop for Flight<'_> {
    fn drop(&mut self) {
        IN_FLIGHT.lock().remove(self.0);
    }
}

fn is_ai(id: &str) -> bool {
    accounts::ai(id).is_some()
}

pub async fn refresh(app: &HostRef, id: &str) -> ProviderResult {
    refresh_impl(app, id, false).await
}

pub async fn retry(app: &HostRef, id: &str) {
    refresh_impl(app, id, true).await;
}

async fn refresh_impl(app: &HostRef, id: &str, manual: bool) -> ProviderResult {
    let ai = is_ai(id);
    let _flight = if ai {
        let guard = Flight::start(id);
        let previous = CACHE.lock().get(id).and_then(|p| p.data.clone());
        if manual || previous.is_none() {
            let progress = ProviderResult::new(id, "refreshing", previous, None);
            app.emit("provider:update", serde_json::to_value(&progress).unwrap_or_default());
            if guard.is_none() { return progress; }
        } else if guard.is_none() {
            return ProviderResult::new(id, "refreshing", previous, None);
        }
        guard
    } else { None };
    let settings = app.settings();
    let result = if settings.simulation {
        match simulate(id, &settings) {
            Some(mut data) => {
                // Quick-added events show in simulation too.
                if let (true, Some(list)) = (id == "calendar", data["events"].as_array_mut()) {
                    list.extend(local_events(app.db()));
                }
                ProviderResult::new(id, "simulated", Some(data), None)
            }
            None => ProviderResult::new(id, "error", None, Some(format!("unknown provider '{id}'"))),
        }
    } else {
        let ctx = Ctx { app: app.clone(), settings };
        let fetched = if ai {
            tokio::time::timeout(Duration::from_secs(45), fetch_one(&ctx, id))
                .await.unwrap_or_else(|_| Err("quota timeout".into()))
        } else {
            fetch_one(&ctx, id).await
        };
        match fetched {
            Ok(Outcome::Data(data)) => ProviderResult::new(id, "ok", Some(data), None),
            Ok(Outcome::Unconfigured(hint)) => ProviderResult::new(id, "unconfigured", None, Some(hint)),
            Err(err) => {
                // Keep showing the last good data alongside the error (weather: even after a
                // restart while offline, from SQLite).
                let previous = CACHE.lock().get(id).and_then(|p| p.data.clone()).or_else(|| {
                    (id == "weather").then(|| ctx.kv_get(WEATHER_CACHE_KEY)).flatten().and_then(|s| serde_json::from_str(&s).ok())
                });
                ProviderResult::new(id, "error", previous, Some(err))
            }
        }
    };
    if id == "weather" && result.status == "ok" {
        if let Some(data) = result.data.as_ref().and_then(|d| serde_json::to_string(d).ok()) {
            let _ = app.db().kv_set(WEATHER_CACHE_KEY, &data);
        }
    }
    CACHE.lock().insert(id.to_string(), result.clone());
    app.emit("provider:update", serde_json::to_value(&result).unwrap_or_default());
    result
}

/// Sequential on purpose: unconfigured providers return instantly, and serial requests keep
/// lucent a polite API citizen.
pub async fn refresh_all(app: &HostRef) {
    for id in PROVIDERS {
        if *id == "weather" {
            refresh_weather(app).await;
        } else {
            refresh(app, id).await;
        }
    }
}

/// A weather widget is on screen. The Tauri app never says, so there it always counts as shown.
static WEATHER_SHOWN: AtomicBool = AtomicBool::new(true);

/// The place last asked for and when to ask again. Held while asking, so two callers never ask twice.
static WEATHER_NEXT: tokio::sync::Mutex<Option<(String, Instant)>> = tokio::sync::Mutex::const_new(None);

/// Whether a weather widget is on screen: without one the poller never asks Open-Meteo.
pub fn set_weather_shown(shown: bool) {
    WEATHER_SHOWN.store(shown, Ordering::Relaxed);
}

/// A weather widget just came on screen: the last known weather at once, then a fresh one if it is due.
pub async fn show_weather(app: HostRef) {
    let known = CACHE.lock().get("weather").cloned().or_else(|| {
        let data = serde_json::from_str(&app.db().kv_get(WEATHER_CACHE_KEY)?).ok()?;
        Some(ProviderResult::new("weather", "refreshing", Some(data), None))
    });
    if let Some(known) = known {
        app.emit("provider:update", serde_json::to_value(&known).unwrap_or_default());
    }
    refresh_weather(&app).await;
}

/// Weather has a default city, so unlike the other providers it is always configured: it waits for a widget on screen,
/// then for a new place or a 30-minute-old answer.
async fn refresh_weather(app: &HostRef) {
    let mut last = WEATHER_NEXT.lock().await;
    let s = app.settings();
    let p = &s.providers;
    let place = format!("{:?}", (&p.weather_city, p.weather_latitude, p.weather_longitude, p.weather_fahrenheit, s.simulation));
    let fresh = last.as_ref().is_some_and(|(asked, next)| *asked == place && Instant::now() < *next);
    if fresh || !WEATHER_SHOWN.load(Ordering::Relaxed) {
        return;
    }
    // A failed ask (the PC started before its Wi-Fi) comes back at the pace of the other providers.
    let minutes = if refresh(app, "weather").await.status == "ok" { 30 } else { p.poll_minutes.clamp(1, 30) };
    *last = Some((place, Instant::now() + Duration::from_secs(60 * minutes as u64)));
}

/// The poll loop: every provider now, then each `pollMinutes` (weather every 30 min, while a widget shows it). Runs
/// forever on the caller's Tokio runtime (Tauri's async runtime, or the native app's own).
pub async fn run(app: HostRef) {
    {
        let mut minute: u64 = 0;
        refresh_all(&app).await;
        loop {
            tokio::time::sleep(Duration::from_secs(60)).await;
            minute += 1;
            let (poll, simulation) = {
                let s = app.settings();
                (s.providers.poll_minutes.max(1) as u64, s.simulation)
            };
            // Simulation refreshes every minute so drifting values exercise the automations.
            if simulation || minute % poll == 0 {
                refresh_all(&app).await;
            } else {
                refresh_weather(&app).await;
            }
        }
    }
}

#[cfg(test)]
mod weather_tests {
    use std::sync::Arc;

    use super::*;
    use crate::events::EventSink;
    use crate::host::SimpleHost;
    use crate::storage::db::Db;

    /// The status of every weather answer sent to the widgets.
    #[derive(Default)]
    struct Seen(Mutex<Vec<String>>);

    impl EventSink for Seen {
        fn emit(&self, _: &str, v: Value) {
            if v["id"] == "weather" {
                self.0.lock().push(v["status"].as_str().unwrap().into());
            }
        }
        fn emit_to(&self, _: &str, _: &str, _: Value) {}
    }

    /// Simulation takes the same decision and never touches the network.
    #[test]
    fn weather_is_asked_only_for_a_widget_on_screen() {
        let seen = Arc::new(Seen::default());
        let db = Db::open_file(":memory:".as_ref()).unwrap();
        db.kv_set(WEATHER_CACHE_KEY, "{}").unwrap();
        let settings = parking_lot::RwLock::new(Settings { simulation: true, ..Settings::default() });
        let host: HostRef = Arc::new(SimpleHost { db, settings, sink: seen.clone() });
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let poll = || {
            rt.block_on(refresh_all(&host));
            std::mem::take(&mut *seen.0.lock())
        };
        let age = || rt.block_on(WEATHER_NEXT.lock()).as_mut().unwrap().1 = Instant::now();

        set_weather_shown(false);
        assert!(poll().is_empty(), "no widget on screen");
        set_weather_shown(true);
        rt.block_on(show_weather(host.clone()));
        assert_eq!(poll(), ["refreshing", "simulated"], "the last known weather, then a single ask");
        age();
        assert_eq!(poll(), ["simulated"], "the answer is old");
        let mut s = host.settings();
        s.providers.weather_city = "Oslo".into();
        host.set_settings(s);
        assert_eq!(poll(), ["simulated"], "another place: at once");
        age();
        set_weather_shown(false);
        assert!(poll().is_empty(), "the widget left");
    }
}

#[cfg(test)]
mod minimax_tests {
    use super::*;

    fn sample() -> Value {
        json!({
            "model_remains": [{
                "model_name": "general",
                "current_interval_used_percent": "8%",
                "current_interval_total_percent": "100%",
                "current_interval_status": 1,
                "end_time": 1796731215319i64,
                "remains_time": 1553506,
                "current_weekly_used_percent": "19%",
                "current_weekly_total_percent": "100%",
                "current_weekly_status": 1,
                "weekly_end_time": 1797274352477i64,
                "weekly_remains_time": 544690664
            }],
            "base_resp": { "status_code": 0, "status_msg": "success" }
        })
    }

    #[test]
    fn parses_five_hour_and_weekly_used_percentages() {
        let data = parse_minimax_usage(&sample()).unwrap();
        assert_eq!(data["provider"], "MiniMax");
        assert!(data["plan"].is_null());
        let tiers = data["tiers"].as_array().unwrap();
        assert_eq!(tiers.len(), 2);
        assert_eq!((tiers[0]["key"].as_str(), tiers[0]["percent"].as_f64(), tiers[0]["windowSeconds"].as_f64()), (Some("tokens"), Some(8.0), Some(18000.0)));
        assert_eq!(tiers[0]["resetsAt"], Utc.timestamp_millis_opt(1796731215319).unwrap().to_rfc3339());
        assert!(tiers[0].get("usageMissing").is_none());
        assert_eq!((tiers[1]["key"].as_str(), tiers[1]["percent"].as_f64(), tiers[1]["windowSeconds"].as_f64()), (Some("weekly"), Some(19.0), Some(604800.0)));
        assert_eq!(tiers[1]["resetsAt"], Utc.timestamp_millis_opt(1797274352477).unwrap().to_rfc3339());
    }

    #[test]
    fn scale_plan_omits_the_five_hour_window_and_bad_values_are_missing() {
        let mut v = sample();
        v["model_remains"][0]["current_interval_status"] = json!(3);
        v["model_remains"][0]["current_weekly_used_percent"] = json!("not-a-number");
        let data = parse_minimax_usage(&v).unwrap();
        let tiers = data["tiers"].as_array().unwrap();
        assert_eq!(tiers.len(), 1);
        assert_eq!(tiers[0]["key"], "weekly");
        assert_eq!(tiers[0]["usageMissing"], true);
        // Without any usable window the error is explicit.
        v["model_remains"][0]["current_weekly_status"] = json!(3);
        assert!(parse_minimax_usage(&v).is_err());
    }

    #[test]
    fn api_errors_are_readable_and_do_not_echo_upstream_text() {
        for (code, needle) in [(1016, "invalid or expired"), (1003, "region"), (9999, "9999")] {
            let mut v = sample();
            v["base_resp"] = json!({ "status_code": code, "status_msg": "secret upstream detail" });
            let err = parse_minimax_usage(&v).unwrap_err();
            assert!(err.contains(needle), "{err}");
            assert!(!err.contains("secret upstream detail"));
        }
        assert!(parse_minimax_usage(&json!({ "model_remains": [] })).is_err());
    }
}

#[cfg(test)]
mod plan_tests {
    use super::*;

    #[test]
    fn a_plan_id_reads_as_a_name() {
        assert_eq!(["prolite", "plus", "free_workspace", ""].map(capitalized), ["Prolite", "Plus", "Free workspace", ""]);
    }
}

#[cfg(test)]
mod openrouter_tests {
    use super::*;

    // Shapes of OpenRouter's API reference, with made-up figures.
    #[test]
    fn the_account_its_days_and_the_key_become_one_widget() {
        let today = "2026-12-26".parse().unwrap();
        let day = |date: &str, usage: f64| json!({ "date": date, "usage": usage, "requests": 5, "prompt_tokens": 50, "completion_tokens": 125, "reasoning_tokens": 25 });
        let credits = json!({ "data": { "total_credits": 100.5, "total_usage": 72.5 } });
        let key = json!({ "data": { "usage_daily": 0.5, "usage_monthly": 2.5, "limit": null, "limit_remaining": null } });
        let activity = json!({ "data": [day("2026-12-25", 4.0), day("2026-12-19 00:00:00", 3.0), day("2026-12-18", 10.0)] });
        let d = parse_openrouter(Some(&credits), Some(&key), Some(&activity), None, today).unwrap();
        assert_eq!((d["balance"].as_f64(), d["tiers"][0]["percent"].as_f64()), (Some(28.0), Some(17.5 / 45.5 * 100.0)), "17 in the month's full days and 0.5 today, of what there was");
        assert_eq!((d["tiers"][0]["resetsAt"].as_str(), d["tiers"][0]["windowSeconds"].as_f64()), (Some("2027-01-01T00:00:00+00:00"), Some(31.0 * 86400.0)));
        assert_eq!((d["keyDay"].as_f64(), d["keyMonth"].as_f64()), (Some(0.5), Some(2.5)));
        let whole = |whole| Spend { hours: vec![(1_798_000_000, 20.0), (1_790_000_000, 50.0)], since: 0, whole };
        let spent = |s: &Spend| parse_openrouter(Some(&credits), Some(&key), None, Some(s), today).unwrap()["tiers"][0]["percent"].as_f64();
        assert_eq!(spent(&whole(true)), Some(20.0 / 48.0 * 100.0), "this month's hours");
        assert_eq!(spent(&whole(false)), Some(2.5 / 30.5 * 100.0), "what Lucent saw is not the whole month");
        let p = |i: usize, k: &str| d["periods"][i][k].as_f64().unwrap();
        assert_eq!((p(0, "cost"), p(0, "requests"), p(0, "tokens"), p(1, "cost")), (7.0, 10.0, 350.0, 17.0));
    }

    #[test]
    fn a_key_without_the_accounts_credits_shows_its_own_limit() {
        let today = "2026-12-26".parse().unwrap();
        let key = |limit: Value, left: Value| json!({ "data": { "usage_daily": 0.0, "usage_monthly": 5.0, "limit": limit, "limit_remaining": left } });
        let d = parse_openrouter(None, Some(&key(json!(20), json!(15))), None, None, today).unwrap();
        assert_eq!((d["balance"].as_f64(), d["budget"].as_f64(), d["tiers"][0]["percent"].as_f64()), (Some(15.0), Some(20.0), Some(25.0)));
        assert!(d["periods"].is_null() && d["tiers"][0]["resetsAt"].is_null());
        assert!(parse_openrouter(None, Some(&key(Value::Null, Value::Null)), None, None, today).is_err());
        let credits = json!({ "data": { "total_credits": 10, "total_usage": 4 } });
        let d = parse_openrouter(Some(&credits), None, None, None, today).unwrap();
        assert!(d["balance"].as_f64() == Some(6.0) && d["keyDay"].is_null() && d["tiers"][0]["resetsAt"].is_null());
        assert_eq!(d["tiers"][0]["percent"].as_f64(), Some(40.0), "of all it ever bought");
        let month = |spent: f64, used: f64| parse_openrouter(Some(&json!({ "data": { "total_credits": 300, "total_usage": used } })), Some(&json!({ "data": { "usage_monthly": spent } })), None, None, today).unwrap()["tiers"][0]["percent"].as_f64();
        assert_eq!((month(150.0, 250.0), month(0.0, 250.0), month(5.0, 301.0)), (Some(75.0), Some(0.0), Some(100.0)));
    }

    #[test]
    fn an_account_is_free_until_it_pays_as_it_goes() {
        let today = "2026-12-26".parse().unwrap();
        let plan = |bought: f64, free: Option<bool>| {
            let key = free.map(|f| json!({ "data": { "usage_daily": 0.0, "is_free_tier": f } }));
            let d = parse_openrouter(Some(&json!({ "data": { "total_credits": bought, "total_usage": 0 } })), key.as_ref(), None, None, today).unwrap();
            (d["plan"].as_str().map(String::from), d["payAsYouGo"] == true)
        };
        assert_eq!(plan(10.0, Some(false)), (None, true));
        assert_eq!(plan(0.0, Some(true)), (Some("Free".into()), false));
        assert_eq!(plan(10.0, None), (None, true), "a management key alone: it bought credits");
        assert_eq!(plan(0.0, None), (None, false), "unknown stays unknown");
    }
}

#[cfg(test)]
mod quota_reset_tests {
    use super::*;

    #[test]
    fn retry_is_single_flight_per_product_and_releases_on_cancel() {
        let flight = Flight::start("test-primary").unwrap();
        assert!(Flight::start("test-primary").is_none());
        assert!(Flight::start("test-other").is_some());
        assert!(Flight::start("test-primary").is_none());
        drop(flight);
        assert!(Flight::start("test-primary").is_some());
    }

    #[test]
    fn absent_usage_is_not_an_explicit_zero() {
        let data = parse_claude_usage(&json!({
            "five_hour": {"resets_at": "2026-12-14T00:00:00Z"},
            "seven_day": {"utilization": 0}
        }));
        let tiers = &data["tiers"];
        assert_eq!(tiers[0]["percent"], 0.0);
        assert_eq!(tiers[0]["usageMissing"], true);
        assert_eq!(tiers[1]["percent"], 0.0);
        assert!(tiers[1].get("usageMissing").is_none());
    }

    fn names(tiers: &[Value]) -> Vec<(&str, &str, f64)> {
        tiers.iter().map(|t| (t["key"].as_str().unwrap(), t["label"].as_str().unwrap(), t["percent"].as_f64().unwrap())).collect()
    }

    #[test]
    fn claude_shows_the_limits_the_plan_has() {
        let data = parse_claude_usage(&json!({
            "five_hour": null,
            "seven_day": {"utilization": 78, "resets_at": "2026-12-26T00:00:00Z"},
            "seven_day_opus": null,
            "limits": [
                {"kind": "weekly_all", "percent": 78, "scope": null},
                {"kind": "weekly_scoped", "percent": 55, "resets_at": "2026-12-26T00:00:00Z", "scope": {"model": {"display_name": "Fable"}}}
            ]
        }));
        let tiers = data["tiers"].as_array().unwrap();
        assert_eq!(names(tiers), [("seven_day", "Weekly", 78.0), ("weekly_scoped:fable", "Fable", 55.0)]);
        assert_eq!(tiers[1]["resetsAt"], "2026-12-26T00:00:00Z");

        let opus = parse_claude_usage(&json!({"seven_day_opus": {"utilization": 31}}));
        assert_eq!(names(opus["tiers"].as_array().unwrap()), [("seven_day_opus", "Opus", 31.0)]);
    }

    #[test]
    fn a_chatgpt_limit_is_named_by_its_length() {
        let window = |percent: f64, seconds: u32| json!({"used_percent": percent, "limit_window_seconds": seconds});
        let tiers = |primary: Value, secondary: Value| chatgpt_tiers(&json!({"rate_limit": {"primary_window": primary, "secondary_window": secondary}}));
        assert_eq!(names(&tiers(window(72.0, 604800), Value::Null)), [("secondary_window", "Weekly", 72.0)]);
        assert_eq!(names(&tiers(window(38.0, 18000), window(54.0, 604800))), [("primary_window", "5h", 38.0), ("secondary_window", "Weekly", 54.0)]);
        // No length given: by position, as before.
        assert_eq!(names(&tiers(json!({"used_percent": 1}), json!({"used_percent": 2}))), [("primary_window", "5h", 1.0), ("secondary_window", "Weekly", 2.0)]);
    }

    #[test]
    fn out_of_range_usage_cannot_confirm_recovery() {
        for value in [None, Some(-1.0), Some(101.0), Some(f64::NAN)] {
            assert_eq!(usage_tier("tokens", "5h", value, None, None)["usageMissing"], true);
        }
    }
}

#[cfg(test)]
mod tiktok_tests {
    use super::tiktok_followers;

    #[test]
    fn parses_exact_then_rounded_then_missing() {
        let page = r#""stats":{"followerCount":162900000,"heart":1},"statsV2":{"followerCount":"162924512""#;
        assert_eq!(tiktok_followers(page), Some(162924512.0));
        assert_eq!(tiktok_followers(r#""stats":{"followerCount":9031,"#), Some(9031.0));
        assert_eq!(tiktok_followers(r#""statusCode":10221"#), None);
    }
}

#[cfg(test)]
mod geo_tests {
    use super::*;

    #[test]
    fn the_geocoder_gets_a_language_it_can_match_the_query_against() {
        // A Cyrillic name with `fr` returns nothing, so a Russian UI must send `ru`, not a fallback.
        assert_eq!(geo_language("ru"), "ru");
        assert_eq!(geo_language("en"), "en");
        assert_eq!(geo_language("uk"), "en");
        assert_eq!(geo_language(""), "en");
    }
}

#[cfg(test)]
mod gemini_tests {
    use super::*;

    #[test]
    fn project_is_read_as_string_or_object() {
        assert_eq!(code_assist_project(&json!({ "cloudaicompanionProject": "p-1" })).as_deref(), Some("p-1"));
        assert_eq!(code_assist_project(&json!({ "cloudaicompanionProject": { "id": "p-2" } })).as_deref(), Some("p-2"));
        assert_eq!(code_assist_project(&json!({ "currentTier": { "id": "free-tier" } })), None);
        assert_eq!(code_assist_project(&json!({ "cloudaicompanionProject": "" })), None);
    }

    #[test]
    fn license_403_becomes_a_readable_message() {
        let raw = r#"HTTP 403: { "error": { "code": 403, "message": "You do not have a valid license of this product."#.to_string();
        assert_eq!(gemini_error(raw), GEMINI_NO_PROJECT);
        assert!(gemini_error("HTTP 401: x".into()).contains("Sign in"));
        assert_eq!(gemini_error("network error: x".into()), "network error: x");
    }
}

#[cfg(test)]
mod claude_plan_tests {
    use super::claude_plan;
    use serde_json::json;

    #[test]
    fn the_plan_comes_from_claude_codes_sign_in() {
        let c = |sub: &str, tier: &str| json!({ "claudeAiOauth": { "subscriptionType": sub, "rateLimitTier": tier } });
        assert_eq!(claude_plan(&c("pro", "default_claude_ai")).as_deref(), Some("Pro"));
        assert_eq!(claude_plan(&c("max", "default_claude_max_20x")).as_deref(), Some("Max 20x"));
        assert_eq!(claude_plan(&c("max", "default_claude_max_5x")).as_deref(), Some("Max 5x"));
        assert_eq!(claude_plan(&json!({})), None);
    }
}

#[cfg(test)]
mod kimi_tests {
    use super::*;

    #[test]
    fn parses_current_kimi_code_usages_payload() {
        let v = json!({
            "usages": {
                "limit_5h": { "used_ratio": 0.27, "reset_time": "2026-12-28T09:00:00Z" },
                "limit_7d": { "used_ratio": 0.41, "reset_time": "2027-01-01T00:00:00Z" }
            }
        });
        let data = parse_kimi_usage(&v).unwrap();
        assert_eq!(data["provider"], "Kimi");
        let tiers = data["tiers"].as_array().unwrap();
        assert_eq!(tiers.len(), 2);
        assert_eq!((tiers[0]["key"].as_str(), tiers[0]["label"].as_str(), tiers[0]["percent"].as_f64()), (Some("tokens"), Some("5h"), Some(27.0)));
        assert_eq!(tiers[0]["resetsAt"].as_str(), Some("2026-12-28T09:00:00Z"));
        assert_eq!((tiers[1]["key"].as_str(), tiers[1]["percent"].as_f64()), (Some("weekly"), Some(41.0)));
    }

    #[test]
    fn parses_legacy_limits_and_membership_plan() {
        let v = json!({
            "usage": { "limit": "100", "used": "26", "remaining": "74", "resetTime": "2026-12-28T07:15:12Z" },
            "limits": [{
                "window": { "duration": 300, "timeUnit": "TIME_UNIT_MINUTE" },
                "detail": { "limit": "100", "used": "30", "remaining": "70", "resetTime": "2026-12-28T09:00:00Z" }
            }],
            "user": { "membership": { "level": "LEVEL_ADVANCED" } }
        });
        let data = parse_kimi_usage(&v).unwrap();
        assert_eq!(data["plan"].as_str(), Some("Advanced"));
        let tiers = data["tiers"].as_array().unwrap();
        assert_eq!(tiers.len(), 2);
        assert_eq!((tiers[0]["key"].as_str(), tiers[0]["percent"].as_f64(), tiers[0]["windowSeconds"].as_f64()), (Some("tokens"), Some(30.0), Some(18000.0)));
        assert_eq!((tiers[1]["key"].as_str(), tiers[1]["percent"].as_f64()), (Some("monthly"), Some(26.0)));
    }

    #[test]
    fn parses_moonshot_balance_and_rejects_errors() {
        let ok = json!({ "code": 0, "status": true, "data": { "available_balance": 37.5 } });
        let data = parse_kimi_balance(&ok, 50.0, "USD").unwrap();
        assert_eq!(data["provider"], "Kimi");
        assert_eq!(data["currency"], "USD");
        assert_eq!(data["balance"], 37.5);
        assert_eq!(data["tiers"][0]["percent"], 25.0);

        let cn = json!({ "code": 0, "status": true, "data": { "available_balance": "40.0" } });
        assert_eq!(parse_kimi_balance(&cn, 50.0, "CNY").unwrap()["currency"], "CNY");

        assert!(parse_kimi_balance(&json!({ "code": 401, "status": false }), 50.0, "USD").is_err());
        assert!(parse_kimi_usage(&json!({})).is_err());
    }
}
