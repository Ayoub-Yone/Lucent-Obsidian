//! The dock's AI chat: one reply at a time from an AI's own official CLI (`claude -p`, `codex exec`, `agy -p`), signed in with the
//! user's own account. Lucent keeps the conversation and hands the whole of it to whichever AI is picked, so the AI can
//! change between two messages. Never Lucent's own OAuth client: the CLIs sign in and talk to their servers.
//!
//! Gemini and DeepSeek have no CLI that signs in with a free account: they answer through a free key the user pastes in
//! Settings › Accounts (Google AI Studio, OpenRouter), stored with DPAPI like every other secret.
//!
//! Each run is read-only: no file, shell or web tools (`claude --tools ""`, `codex --sandbox read-only`, `agy --mode plan`), in an empty folder of
//! its own, no saved session.

use std::path::PathBuf;
use std::time::Duration;

use serde_json::Value;

use super::accounts;

/// The AIs the chat can use, in the order of its buttons.
pub const CHAT_AIS: &[&str] = &["claude", "chatgpt", "gemini", "deepseek", "antigravity"];

/// A reply that takes longer is given up.
const TIMEOUT: Duration = Duration::from_secs(240);

/// `agy` takes the conversation as an argument: Windows caps a command line at 32 767 chars, so the oldest turns go
/// first past this.
const ARG_BUDGET: usize = 24_000;

#[derive(Clone, Debug, PartialEq)]
pub struct Turn {
    /// `user`, or the id of the AI that wrote it.
    pub who: String,
    pub text: String,
}

fn name(who: &str) -> &str {
    if who == "user" { "User" } else { accounts::ai(who).map_or(who, |p| p.name) }
}

/// The conversation as one prompt, newest turns kept when it is longer than `budget` chars. Pure.
pub fn transcript(turns: &[Turn], budget: usize) -> String {
    const HEAD: &str = "This is a chat in a desktop app. Earlier replies may come from other AI assistants; each line says who \
wrote it. Answer the last User message, in plain text (short Markdown lists are fine), and do not start with your name.\n\n";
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
        let why = [s("error"), reply, s("status")].into_iter().find(|e| !e.is_empty()).unwrap_or_else(|| "empty answer".into());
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
        // OpenRouter's free DeepSeek models first; a paid DeepSeek key works too.
        "deepseek" => &["openrouter_api_key", "deepseek_api_key"],
        _ => &[],
    }
}

/// Can this AI answer (its CLI installed, or one of its keys saved)? `secret` reads a stored secret.
pub fn available(provider: &str, secret: impl Fn(&str) -> Option<String>) -> bool {
    if !CHAT_AIS.contains(&provider) {
        return false;
    }
    match keys(provider) {
        [] => accounts::find_cli(provider).is_some(),
        names => names.iter().any(|n| secret(n).is_some()),
    }
}

/// OpenRouter's free DeepSeek models, tried in order (free models come and go).
const OPENROUTER_FREE: [&str; 3] = ["deepseek/deepseek-v4-flash:free", "deepseek/deepseek-chat-v3.1:free", "deepseek/deepseek-r1-0528:free"];

/// One reply through a stored key (`keys`): the Gemini API or an OpenAI-style chat endpoint.
pub async fn reply_with_key(provider: &str, turns: &[Turn], secret: impl Fn(&str) -> Option<String>) -> Result<String, String> {
    let name = name(provider).to_string();
    let (key_name, key) = keys(provider)
        .iter()
        .find_map(|n| secret(n).map(|k| (*n, k)))
        .ok_or_else(|| format!("{name}: add its free key in Settings › Accounts"))?;
    let prompt = transcript(turns, 400_000);
    let client = reqwest::Client::builder().timeout(TIMEOUT).build().map_err(|e| e.to_string())?;
    let req = match key_name {
        "gemini_api_key" => client
            .post("https://generativelanguage.googleapis.com/v1beta/models/gemini-flash-latest:generateContent")
            .header("x-goog-api-key", key)
            .json(&serde_json::json!({ "contents": [{ "role": "user", "parts": [{ "text": prompt }] }] })),
        "openrouter_api_key" => client
            .post("https://openrouter.ai/api/v1/chat/completions")
            .bearer_auth(key)
            .json(&serde_json::json!({ "models": OPENROUTER_FREE, "messages": [{ "role": "user", "content": prompt }] })),
        _ => client
            .post("https://api.deepseek.com/chat/completions")
            .bearer_auth(key)
            .json(&serde_json::json!({ "model": "deepseek-chat", "messages": [{ "role": "user", "content": prompt }] })),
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

/// One reply from `provider` to the conversation. Blocking (up to 4 min): run it off the UI thread.
pub fn reply(provider: &str, turns: &[Turn]) -> Result<String, String> {
    if !CHAT_AIS.contains(&provider) {
        return Err(format!("{provider} cannot chat here"));
    }
    let name = name(provider).to_string();
    let exe = accounts::find_cli(provider).ok_or_else(|| format!("{name}'s command-line tool is not installed"))?;
    let dir = sandbox_dir()?;
    let (ok, out, err) = match provider {
        "claude" => {
            let prompt = transcript(turns, 400_000);
            // The prompt goes through stdin, never the command line.
            let args = [
                "-p", "--output-format", "json", "--tools", "", "--no-session-persistence", "--strict-mcp-config",
                "--setting-sources", "", "--disable-slash-commands",
            ];
            accounts::run_cli_io(&exe, &args, Some(&prompt), Some(&dir), TIMEOUT)?
        }
        "chatgpt" => {
            let prompt = transcript(turns, 400_000);
            // `-`: the prompt comes from stdin. No git folder, no saved session, nothing written.
            let args = ["exec", "--json", "--skip-git-repo-check", "--ephemeral", "--sandbox", "read-only", "-"];
            accounts::run_cli_io(&exe, &args, Some(&prompt), Some(&dir), TIMEOUT)?
        }
        _ => {
            let prompt = transcript(turns, ARG_BUDGET);
            let args = ["-p", &prompt, "--output-format", "json", "--mode", "plan", "--disable-slash-commands", "--print-timeout", "4m"];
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
        assert!(available("gemini", |n| (n == "gemini_api_key").then(|| "k".to_string())) && !available("deepseek", |_| None));
        assert_eq!(parse_reply("chatgpt", br#"{"type":"turn.failed","error":{"message":"usage limit reached"}}"#), Err("usage limit reached".into()));
    }
}
