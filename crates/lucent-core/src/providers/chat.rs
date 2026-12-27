//! The dock's AI chat: one reply at a time from an AI's own official CLI (`claude -p`, `codex exec`, `agy -p`), signed in with the
//! user's own account. Lucent keeps the conversation and hands the whole of it to whichever AI is picked, so the AI can
//! change between two messages. Never Lucent's own OAuth client: the CLIs sign in and talk to their servers.
//!
//! Gemini, DeepSeek and MiniMax keys are pasted in Settings › Accounts (Google AI Studio / OpenRouter, DeepSeek,
//! MiniMax M Plan) and stored with DPAPI like every other secret. MiniMax uses its China or international endpoint
//! according to Settings › Accounts › MiniMax region.
//!
//! Each run is read-only, in an empty folder of its own: `claude --tools ""`, `codex --sandbox read-only`, `agy` with every
//! file, command and page rule denied (`AGY_SETTINGS`; its web search has no rule).

use std::path::PathBuf;
use std::time::Duration;

use serde_json::Value;

use super::accounts;

/// The AIs the chat can use, best first (`ARENA`).
pub const CHAT_AIS: &[&str] = &["antigravity", "gemini", "glm", "chatgpt", "claude", "minimax", "gemma", "deepseek", "nemotron"];

/// Day the `ARENA` scores were read.
pub const ARENA_DATE: &str = "2026-12-17";

/// LMArena's text leaderboard (arena.ai/leaderboard/text, read on `ARENA_DATE`): the model each AI answers with here and
/// its score. The CLIs answer with the account's own model: Claude and ChatGPT are scored on the free plans' chat models.
// shortcut: a snapshot typed in by hand; read arena.ai's table at run time if the order has to follow it day by day.
pub const ARENA: &[(&str, &str, u16)] = &[
    ("antigravity", "Gemini 4 Neon", 1514),
    ("gemini", "Gemini 3.8 Flash", 1496),
    ("glm", "GLM-5.3", 1482),
    ("chatgpt", "GPT-5.5 Instant", 1474),
    ("claude", "Claude Sonnet 5.5", 1473),
    ("minimax", "MiniMax-M4", 1458),
    ("gemma", "Gemma 4 31B", 1453),
    ("deepseek", "DeepSeek-V4-Flash", 1436),
    ("nemotron", "Nemotron 3 Ultra", 1427),
    ("local:gpt-oss:20b", "gpt-oss-20b", 1317),
    ("local:gemma3:4b", "Gemma 3 4B", 1303),
    ("local:llama3.2:3b", "Llama 3.2 3B", 1167),
];

/// The model an AI answers with and its Arena score, if it is ranked.
pub fn arena(id: &str) -> Option<(&'static str, u16)> {
    ARENA.iter().find(|a| a.0 == id).map(|a| (a.1, a.2))
}

/// Best first; an AI with no score goes after the ranked ones, in the order it came.
pub fn rank(ids: &mut [String]) {
    ids.sort_by_key(|id| std::cmp::Reverse(arena(id).map_or(0, |a| a.1)));
}

/// An AI's name: a provider's, an OpenRouter-only AI's, or a local model's own.
pub fn chat_name(who: &str) -> &str {
    match who {
        "gemma" => "Gemma",
        "nemotron" => "Nemotron",
        _ => accounts::ai(who).map_or(who.strip_prefix(super::local_ai::PREFIX).unwrap_or(who), |p| p.name),
    }
}

/// The effort levels a user can pick, lightest first (« auto » = nothing is sent).
pub const EFFORTS: &[&str] = &["low", "medium", "high", "max"];

/// The levels an AI takes, lightest first; empty when it has none, or none we could check (Gemma, DeepSeek).
/// Read on 2026-12-23: `claude --help`, the Codex and Antigravity CLI docs, Gemini's ThinkingConfig, OpenRouter's model list.
pub fn efforts(provider: &str) -> &'static [&'static str] {
    match provider {
        "claude" | "chatgpt" => EFFORTS,
        "antigravity" | "gemini" => &["low", "medium", "high"],
        "glm" => &["low", "high", "max"],
        "nemotron" => &["medium", "high"],
        // Of the local models, only gpt-oss has levels.
        p if p.strip_prefix(super::local_ai::PREFIX).is_some_and(|m| m.starts_with("gpt-oss")) => &["low", "medium", "high"],
        _ => &[],
    }
}

/// The level an AI gets for the picked one: the same, else its nearest (the higher of two). None on « auto » or when it
/// has no levels. Pure.
pub fn effort(provider: &str, picked: &str) -> Option<&'static str> {
    let at = |l: &str| EFFORTS.iter().position(|e| *e == l);
    let want = at(picked)?;
    efforts(provider).iter().rev().min_by_key(|l| at(l).map_or(usize::MAX, |i| i.abs_diff(want))).copied()
}

/// MiniMax's default chat model (API model id).
pub const MINIMAX_MODEL: &str = "MiniMax-M4";

/// A reply that takes longer is given up.
const TIMEOUT: Duration = Duration::from_secs(240);

/// `agy` takes the conversation as an argument: Windows caps a command line at 32 767 chars, so the oldest turns go
/// first past this.
const ARG_BUDGET: usize = 24_000;

/// Denied up front: a tool `agy -p` has to ask about cancels the whole turn (SUCCESS, no text), a denied one lets it answer.
const AGY_SETTINGS: &str =
    r#"{"permissions":{"deny":["command(*)","read_file(*)","write_file(*)","read_url(*)","execute_url(*)","mcp(*)"]}}"#;

#[derive(Clone, Debug, PartialEq)]
pub struct Turn {
    /// `user`, or the id of the AI that wrote it.
    pub who: String,
    pub text: String,
}

fn name(who: &str) -> &str {
    if who == "user" { "User" } else { chat_name(who) }
}

/// The conversation as one prompt, newest turns kept when it is longer than `budget` chars. Pure.
pub fn transcript(turns: &[Turn], budget: usize) -> String {
    const HEAD: &str = "This is a chat in a desktop app. Earlier replies may come from other AI assistants; each line says who \
wrote it. Answer the last User message, in plain text (short Markdown lists are fine), and do not start with your name. \
You have no tools here (no files, commands or web): answer from this conversation and what you know.\n\n";
    let mut kept: Vec<String> = Vec::new();
    let mut len = HEAD.len();
    for t in turns.iter().rev() {
        let line = format!("{}: {}\n\n", name(&t.who), t.text.trim());
        if len + line.len() > budget && !kept.is_empty() {
            break;
        }
        len += line.len();
        kept.push(line);
    }
    kept.reverse();
    let mut s = String::from(HEAD);
    for l in kept {
        s.push_str(&l);
    }
    // One huge message alone: keep its end, never a cut UTF-8 char.
    if s.len() > budget {
        let mut cut = s.len() - budget;
        while !s.is_char_boundary(cut) {
            cut += 1;
        }
        s = s[cut..].to_string();
    }
    s.trim_end().to_string()
}

/// Colour codes and other terminal escapes out of a CLI message. Pure.
fn plain(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            if chars.peek() == Some(&'[') {
                chars.next();
                // CSI: parameters, then one final byte in @..~.
                for d in chars.by_ref() {
                    if ('@'..='~').contains(&d) {
                        break;
                    }
                }
            }
            continue;
        }
        out.push(c);
    }
    out.trim().to_string()
}

/// The reply in a CLI's `--output-format json` answer (Claude: `result` / `is_error`; agy: `response` / `status` /
/// `error`). Pure.
pub fn parse_reply(provider: &str, stdout: &[u8]) -> Result<String, String> {
    let text = String::from_utf8_lossy(stdout);
    if provider == "chatgpt" {
        return parse_codex(&text);
    }
    // Some CLIs print a notice line before the JSON: read from its first brace.
    let json = text.find('{').map(|i| &text[i..]).unwrap_or("");
    let v: Value = serde_json::from_str(json.trim()).map_err(|_| {
        let p = plain(&text);
        if p.is_empty() { "no answer".to_string() } else { first_lines(&p) }
    })?;
    let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").trim().to_string();
    let (reply, failed) = match provider {
        "claude" => (s("result"), v.get("is_error").and_then(Value::as_bool).unwrap_or(false)),
        _ => (s("response"), !matches!(s("status").as_str(), "" | "SUCCESS")),
    };
    if failed || reply.is_empty() {
        let why = [s("error"), reply, s("status")].into_iter().find(|e| !e.is_empty() && e != "SUCCESS").unwrap_or_else(|| "empty answer".into());
        return Err(first_lines(&plain(&why)));
    }
    Ok(reply)
}

/// `codex exec --json` prints one JSON event per line: the reply is the last `item.completed` agent message, a
/// failure an `error` or `turn.failed` event. Pure.
fn parse_codex(text: &str) -> Result<String, String> {
    let (mut reply, mut error) = (String::new(), String::new());
    for v in text.lines().filter_map(|l| serde_json::from_str::<Value>(l.trim()).ok()) {
        let s = |p: &str| v.pointer(p).and_then(Value::as_str).unwrap_or("").trim().to_string();
        match s("/type").as_str() {
            "item.completed" if s("/item/type") == "agent_message" => reply = s("/item/text"),
            "error" => error = s("/message"),
            "turn.failed" => error = s("/error/message"),
            _ => {}
        }
    }
    if !reply.is_empty() {
        return Ok(reply);
    }
    let p = plain(text);
    Err(first_lines(&plain(if !error.is_empty() { &error } else if p.is_empty() { "no answer" } else { &p })))
}

/// A CLI error short enough for the chat: its first lines, at most 300 chars.
fn first_lines(s: &str) -> String {
    let mut out: String = s.lines().filter(|l| !l.trim().is_empty()).take(3).collect::<Vec<_>>().join(" ");
    if out.chars().count() > 300 {
        out = out.chars().take(299).collect::<String>() + "…";
    }
    out
}

/// The empty folder the CLIs run in (they read the folder they start in: never the user's files).
fn sandbox_dir() -> Result<PathBuf, String> {
    let dir = std::env::temp_dir().join("lucent-chat");
    std::fs::create_dir_all(&dir).map_err(|e| format!("could not create {}: {e}", dir.display()))?;
    Ok(dir)
}

/// The secrets an AI answers through, first found wins; empty for an AI that answers through its CLI.
pub fn keys(provider: &str) -> &'static [&'static str] {
    match provider {
        "gemini" => &["gemini_api_key"],
        // OpenRouter had DeepSeek for free until December 2026: a DeepSeek key first, then OpenRouter in case they come back.
        "deepseek" => &["deepseek_api_key", "openrouter_api_key"],
        "glm" | "gemma" | "nemotron" => &["openrouter_api_key"],
        "minimax" => &["minimax_api_key"],
        _ => &[],
    }
}

/// Can this AI answer (its CLI installed and signed in, or one of its keys saved)? `secret` reads a stored secret. Blocking.
pub fn available(provider: &str, secret: impl Fn(&str) -> Option<String>) -> bool {
    if !CHAT_AIS.contains(&provider) {
        return false;
    }
    match keys(provider) {
        [] => accounts::cli_ready(provider),
        names => names.iter().any(|n| secret(n).is_some()),
    }
}

/// An AI's free OpenRouter models, tried in order (free models come and go; listed on 2026-12-19).
fn openrouter_free(provider: &str) -> &'static [&'static str] {
    match provider {
        "glm" => &["z-ai/glm-5.3:free", "~z-ai/glm-latest:free"],
        "gemma" => &["google/gemma-4-31b-it:free", "google/gemma-4-26b-a4b-it:free"],
        "nemotron" => &["nvidia/nemotron-3-ultra-550b-a55b:free", "nvidia/nemotron-3.5-super-vl:free"],
        _ => &["deepseek/deepseek-v4-flash:free", "deepseek/deepseek-chat-v3.1:free"],
    }
}

/// The request sent with a stored key. Pure.
fn key_body(key_name: &str, provider: &str, prompt: String, effort: Option<&str>) -> Value {
    use serde_json::json;
    let messages = json!([{ "role": "user", "content": prompt }]);
    match key_name {
        "gemini_api_key" => {
            let mut b = json!({ "contents": [{ "role": "user", "parts": [{ "text": prompt }] }] });
            if let Some(e) = effort {
                b["generationConfig"] = json!({ "thinkingConfig": { "thinkingLevel": e.to_uppercase() } });
            }
            b
        }
        "openrouter_api_key" => {
            let mut b = json!({ "models": openrouter_free(provider), "messages": messages });
            if let Some(e) = effort {
                b["reasoning"] = json!({ "effort": e });
            }
            b
        }
        "minimax_api_key" => json!({ "model": MINIMAX_MODEL, "messages": messages }),
        _ => json!({ "model": "deepseek-chat", "messages": messages }),
    }
}

/// The endpoint a stored key posts to; MiniMax follows the Settings › Accounts region.
fn key_url(key_name: &str, minimax_region: &str) -> String {
    match key_name {
        "gemini_api_key" => "https://generativelanguage.googleapis.com/v1beta/models/gemini-flash-latest:generateContent".into(),
        "openrouter_api_key" => "https://openrouter.ai/api/v1/chat/completions".into(),
        "minimax_api_key" => format!("{}/v1/chat/completions", accounts::minimax_base(minimax_region)),
        _ => "https://api.deepseek.com/chat/completions".into(),
    }
}

/// One reply through a stored key (`keys`): Gemini, OpenRouter, DeepSeek or MiniMax (OpenAI-style chat endpoint).
pub async fn reply_with_key(provider: &str, turns: &[Turn], effort: Option<&str>, minimax_region: &str, secret: impl Fn(&str) -> Option<String>) -> Result<String, String> {
    let name = name(provider).to_string();
    let (key_name, key) = keys(provider)
        .iter()
        .find_map(|n| secret(n).map(|k| (*n, k)))
        .ok_or_else(|| format!("{name}: add its key in Settings › Accounts"))?;
    let prompt = transcript(turns, 400_000);
    let client = reqwest::Client::builder().timeout(TIMEOUT).build().map_err(|e| e.to_string())?;
    let body = key_body(key_name, provider, prompt, effort);
    let url = key_url(key_name, minimax_region);
    let req = match key_name {
        "gemini_api_key" => client
            .post(url.as_str())
            .header("x-goog-api-key", key)
            .json(&body),
        "openrouter_api_key" => client
            .post(url.as_str())
            .bearer_auth(key)
            .json(&body),
        _ => client
            .post(url.as_str())
            .bearer_auth(key)
            .json(&body),
    };
    let resp = req.send().await.map_err(|e| format!("{name}: {}", if e.is_timeout() { "no answer in 4 minutes".to_string() } else { e.to_string() }))?;
    let status = resp.status().as_u16();
    let body = resp.bytes().await.map_err(|e| format!("{name}: {e}"))?;
    parse_api(key_name, status, &body).map_err(|e| format!("{name}: {e}"))
}

/// The reply in a Gemini (`candidates[0].content.parts[].text`) or OpenAI-style (`choices[0].message.content`) answer,
/// else `error.message`. Pure.
pub fn parse_api(key_name: &str, status: u16, body: &[u8]) -> Result<String, String> {
    let ok = (200..300).contains(&status);
    let v: Value = serde_json::from_slice(body).map_err(|_| format!("HTTP {status}"))?;
    // MiniMax answers HTTP 200 even for auth errors: the real status is base_resp.status_code.
    if key_name == "minimax_api_key" {
        if let Some(code) = v.pointer("/base_resp/status_code").and_then(Value::as_i64).filter(|c| *c != 0) {
            return Err(accounts::minimax_error(code));
        }
    }
    let reply = if key_name == "gemini_api_key" {
        v.pointer("/candidates/0/content/parts")
            .and_then(Value::as_array)
            .map(|p| p.iter().filter_map(|x| x.get("text")?.as_str()).collect::<String>())
            .unwrap_or_default()
    } else {
        v.pointer("/choices/0/message/content").and_then(Value::as_str).unwrap_or("").to_string()
    };
    let reply = reply.trim();
    if ok && !reply.is_empty() {
        return Ok(reply.to_string());
    }
    let why = v.pointer("/error/message").and_then(Value::as_str).unwrap_or("");
    let why = first_lines(if !why.is_empty() { why } else if ok { "empty answer" } else { "request refused" });
    Err(if ok { why } else { format!("{why} (HTTP {status})") })
}

/// A CLI's arguments for an effort level. Pure.
fn effort_args(provider: &str, effort: Option<&str>) -> Vec<String> {
    let Some(e) = effort else { return Vec::new() };
    match provider {
        // Codex calls its top level common to every model « xhigh ». No quotes: a `.cmd` shim would mangle them, and
        // Codex takes a value that is not TOML as plain text.
        "chatgpt" => vec!["-c".into(), format!("model_reasoning_effort={}", if e == "max" { "xhigh" } else { e })],
        _ => vec!["--effort".into(), e.into()],
    }
}

/// One reply from `provider` to the conversation. Blocking (up to 4 min): run it off the UI thread.
/// `effort`: a level of this AI (`effort`), None for its own default.
pub fn reply(provider: &str, turns: &[Turn], effort: Option<&str>) -> Result<String, String> {
    if !CHAT_AIS.contains(&provider) {
        return Err(format!("{provider} cannot chat here"));
    }
    let name = name(provider).to_string();
    let exe = accounts::find_cli(provider).ok_or_else(|| format!("{name}'s command-line tool is not installed"))?;
    let dir = sandbox_dir()?;
    let level = effort_args(provider, effort);
    let level = level.iter().map(String::as_str);
    let (ok, out, err) = match provider {
        "claude" => {
            let prompt = transcript(turns, 400_000);
            // The prompt goes through stdin, never the command line.
            let mut args = vec![
                "-p", "--output-format", "json", "--tools", "", "--no-session-persistence", "--strict-mcp-config",
                "--setting-sources", "", "--disable-slash-commands",
            ];
            args.extend(level);
            accounts::run_cli_io(&exe, &args, Some(&prompt), Some(&dir), TIMEOUT)?
        }
        "chatgpt" => {
            let prompt = transcript(turns, 400_000);
            // `-`: the prompt comes from stdin. No git folder, no saved session, nothing written.
            let mut args = vec!["exec", "--json", "--skip-git-repo-check", "--ephemeral", "--sandbox", "read-only"];
            args.extend(level);
            args.push("-");
            accounts::run_cli_io(&exe, &args, Some(&prompt), Some(&dir), TIMEOUT)?
        }
        _ => {
            let prompt = transcript(turns, ARG_BUDGET);
            let mut args = vec!["-p", &prompt, "--output-format", "json", "--settings", AGY_SETTINGS, "--disable-slash-commands", "--print-timeout", "4m"];
            args.extend(level);
            accounts::run_cli_io(&exe, &args, None, Some(&dir), TIMEOUT)?
        }
    };
    match parse_reply(provider, &out) {
        Ok(r) => Ok(r),
        Err(e) if ok || plain(&String::from_utf8_lossy(&err)).is_empty() => Err(format!("{name}: {e}")),
        Err(_) => Err(format!("{name}: {}", first_lines(&plain(&String::from_utf8_lossy(&err))))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turn(who: &str, text: &str) -> Turn {
        Turn { who: who.into(), text: text.into() }
    }

    #[test]
    fn ais_are_listed_best_first() {
        let scores: Vec<u16> = CHAT_AIS.iter().map(|a| arena(a).expect("every chat AI is ranked").1).collect();
        assert!(scores.windows(2).all(|w| w[0] >= w[1]), "{scores:?}");
        let mut ids: Vec<String> = ["local:qwen3:4b", "claude", "local:gemma3:4b", "antigravity"].map(String::from).to_vec();
        rank(&mut ids);
        assert_eq!(ids, ["antigravity", "claude", "local:gemma3:4b", "local:qwen3:4b"]);
        assert_eq!((chat_name("gemma"), chat_name("glm"), chat_name("local:qwen3:4b")), ("Gemma", "GLM", "qwen3:4b"));
    }

    #[test]
    fn effort_goes_out_the_way_each_ai_takes_it() {
        for p in CHAT_AIS {
            assert_eq!((effort(p, "auto"), effort(p, "bogus")), (None, None), "{p}");
            assert!(efforts(p).iter().all(|l| effort(p, l) == Some(*l)), "{p}");
        }
        // A level the AI does not have: its nearest, the higher of two.
        assert_eq!((effort("gemini", "max"), effort("glm", "medium"), effort("nemotron", "low")), (Some("high"), Some("high"), Some("medium")));
        assert_eq!((effort("gemma", "high"), effort("local:gemma3:4b", "high"), effort("local:gpt-oss:20b", "max")), (None, None, Some("high")));

        assert_eq!(effort_args("claude", Some("max")), ["--effort", "max"]);
        assert_eq!(effort_args("antigravity", Some("low")), ["--effort", "low"]);
        assert_eq!(effort_args("chatgpt", Some("max")), ["-c", "model_reasoning_effort=xhigh"]);
        assert!(effort_args("claude", None).is_empty());

        let body = |k, p, e| key_body(k, p, "hi".into(), e);
        assert_eq!(body("gemini_api_key", "gemini", Some("low")).pointer("/generationConfig/thinkingConfig/thinkingLevel"), Some(&"LOW".into()));
        assert_eq!(body("openrouter_api_key", "glm", Some("max")).pointer("/reasoning/effort"), Some(&"max".into()));
        assert!(body("gemini_api_key", "gemini", None).get("generationConfig").is_none() && body("openrouter_api_key", "glm", None).get("reasoning").is_none());
        assert_eq!(body("gemini_api_key", "gemini", None).pointer("/contents/0/parts/0/text"), Some(&"hi".into()));
    }

    #[test]
    fn transcript_names_each_speaker_and_drops_the_oldest_past_the_budget() {
        let turns = [turn("user", "hi"), turn("antigravity", "Hello!"), turn("user", "who are you?")];
        let t = transcript(&turns, 100_000);
        assert!(t.ends_with("User: hi\n\nAntigravity: Hello!\n\nUser: who are you?"), "{t}");
        let long = [turn("user", &"a".repeat(500)), turn("claude", "ok"), turn("user", "last")];
        let t = transcript(&long, 400);
        assert!(!t.contains("aaaa") && t.ends_with("Claude: ok\n\nUser: last"), "{t}");
        // A single message over the budget keeps its end, on a char boundary.
        let t = transcript(&[turn("user", &"é".repeat(400))], 300);
        assert!(t.len() <= 300 && t.ends_with('é'));
    }

    #[test]
    fn replies_and_errors_are_read_from_both_clis() {
        assert_eq!(parse_reply("claude", br#"{"type":"result","is_error":false,"result":" pong "}"#), Ok("pong".into()));
        assert_eq!(parse_reply("claude", br#"{"is_error":true,"result":"Not logged in"}"#), Err("Not logged in".into()));
        assert_eq!(parse_reply("antigravity", br#"note
{"status":"SUCCESS","response":"hi"}"#), Ok("hi".into()));
        assert_eq!(parse_reply("antigravity", br#"{"status":"ERROR","error":"authentication required"}"#), Err("authentication required".into()));
        assert_eq!(parse_reply("antigravity", br#"{"status":"SUCCESS","response":""}"#), Err("empty answer".into()));
        assert_eq!(parse_reply("antigravity", b"\x1b[31mFailed to authenticate\x1b[0m\n"), Err("Failed to authenticate".into()));
        assert_eq!(parse_reply("claude", b""), Err("no answer".into()));
        let codex = br#"{"type":"thread.started","thread_id":"t"}
{"type":"item.completed","item":{"id":"i0","type":"reasoning","text":"thinking"}}
{"type":"item.completed","item":{"id":"i1","type":"agent_message","text":" pong "}}
{"type":"turn.completed","usage":{}}"#;
        assert_eq!(parse_reply("chatgpt", codex), Ok("pong".into()));
        assert_eq!(parse_reply("chatgpt", br#"{"type":"error","message":"You are not signed in"}"#), Err("You are not signed in".into()));
        assert_eq!(parse_api("gemini_api_key", 200, br#"{"candidates":[{"content":{"parts":[{"text":"po"},{"text":"ng "}]}}]}"#), Ok("pong".into()));
        assert_eq!(parse_api("openrouter_api_key", 200, br#"{"choices":[{"message":{"content":"hi"}}]}"#), Ok("hi".into()));
        assert_eq!(parse_api("gemini_api_key", 400, br#"{"error":{"message":"API key not valid"}}"#), Err("API key not valid (HTTP 400)".into()));
        assert_eq!(parse_api("deepseek_api_key", 502, b"<html>"), Err("HTTP 502".into()));
        assert_eq!(
            parse_api("minimax_api_key", 200, br#"{"choices":[{"message":{"content":" pong "}}],"base_resp":{"status_code":0,"status_msg":"success"}}"#),
            Ok("pong".into())
        );
        assert!(parse_api("minimax_api_key", 200, br#"{"base_resp":{"status_code":1016,"status_msg":"bad key"}}"#).unwrap_err().contains("subscription key is invalid"));
        assert!(parse_api("minimax_api_key", 200, br#"{"base_resp":{"status_code":1003,"status_msg":"region"}}"#).unwrap_err().contains("region"));
        assert!(parse_api("minimax_api_key", 200, br#"{"base_resp":{"status_code":9999,"status_msg":"secret detail"}}"#).unwrap_err().contains("9999"));
        assert_eq!(key_url("minimax_api_key", "cn"), "https://api.minimaxi.com/v1/chat/completions");
        assert_eq!(key_url("minimax_api_key", "global"), "https://api.minimax.io/v1/chat/completions");
        assert!(available("gemini", |n| (n == "gemini_api_key").then(|| "k".to_string())) && !available("deepseek", |_| None));
        assert!(available("gemma", |n| (n == "openrouter_api_key").then(|| "k".to_string())));
        assert!(available("minimax", |n| (n == "minimax_api_key").then(|| "k".to_string())) && !available("minimax", |_| None));
        assert_eq!(keys("minimax"), &["minimax_api_key"]);
        assert_eq!(parse_reply("chatgpt", br#"{"type":"turn.failed","error":{"message":"usage limit reached"}}"#), Err("usage limit reached".into()));
    }
}
