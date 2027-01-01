//! AI models that run on this PC, through Ollama (ollama.com). Lucent installs Ollama with its own official installer,
//! asks Ollama to download a model, and sends the chat to Ollama's local API (`127.0.0.1:11434`): once a model is
//! downloaded, its replies never leave the PC.
//!
//! One download at a time (the installer or a model), kept in `JOB` so every status answer can show its progress.

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use serde_json::{Value, json};

use super::chat::Turn;

/// What a local model's id starts with in the chat (`local:gemma3:1b`).
pub const PREFIX: &str = "local:";
const API: &str = "http://127.0.0.1:11434";
#[cfg(windows)]
const INSTALLER_URL: &str = "https://ollama.com/download/OllamaSetup.exe";
/// A first reply loads the model into memory first, which takes a while on a slow disk.
const REPLY_TIMEOUT: Duration = Duration::from_secs(300);

/// Models offered in Settings: (Ollama name, download size in bytes, note key, share of the weights read per token).
/// Sizes from ollama.com/library, 2026-12-19; gpt-oss:20b is a mixture of experts (3.6 B of 21 B parameters active).
pub const SUGGESTED: [(&str, f64, &str, f64); 8] = [
    ("gemma3:1b", 806e6, "local.note.tiny", 1.0),
    ("llama3.2:3b", 2.0e9, "local.note.small", 1.0),
    ("qwen3:4b", 2.5e9, "local.note.small", 1.0),
    ("gemma3:4b", 3.4e9, "local.note.allround", 1.0),
    ("mistral:7b", 4.4e9, "local.note.medium", 1.0),
    ("deepseek-r1:7b", 4.7e9, "local.note.reason", 1.0),
    ("qwen3:8b", 5.2e9, "local.note.medium", 1.0),
    ("gpt-oss:20b", 14e9, "local.note.large", 3.6 / 21.0),
];

/// The download in progress: `what` is a model name, or `ollama` for the installer.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Job {
    pub what: String,
    pub status: String,
    pub done: u64,
    pub total: u64,
    pub error: Option<String>,
    pub running: bool,
}

static JOB: Mutex<Option<Job>> = Mutex::new(None);

fn set_job(j: &Job) {
    *JOB.lock().unwrap() = Some(j.clone());
}

/// True while another download runs (one at a time).
fn busy() -> bool {
    JOB.lock().unwrap().as_ref().is_some_and(|j| j.running)
}

/// A model name as Ollama writes it (`gemma3:1b`, `user/model:tag`): checked before it reaches a request. Pure.
pub fn valid_model(name: &str) -> bool {
    !name.is_empty() && name.len() <= 120 && !name.starts_with(['-', '.', '/', ':']) && name.chars().all(|c| c.is_ascii_alphanumeric() || "._:-/".contains(c))
}

/// Ollama's own exe, where its installer puts it, else on PATH.
#[cfg(windows)]
pub fn exe() -> Option<PathBuf> {
    let installed = std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Programs").join("Ollama").join("ollama.exe"));
    installed.filter(|p| p.is_file()).or_else(|| {
        std::env::var_os("PATH").and_then(|path| std::env::split_paths(&path).map(|d| d.join("ollama.exe")).find(|p| p.is_file()))
    })
}

#[cfg(not(windows))]
pub fn exe() -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join("ollama")).find(|p| p.is_file())
}

fn client(timeout: Duration) -> Result<reqwest::Client, String> {
    // No proxy: the API is on this PC.
    reqwest::Client::builder().timeout(timeout).no_proxy().build().map_err(|e| e.to_string())
}

/// The models Ollama has, name and size on disk; Err when Ollama does not answer.
async fn models() -> Result<Vec<(String, u64)>, String> {
    let v: Value = client(Duration::from_secs(2))?.get(format!("{API}/api/tags")).send().await.map_err(|e| e.to_string())?.json().await.map_err(|e| e.to_string())?;
    Ok(parse_models(&v))
}

/// `{ models: [{ name, size }] }`, sorted by name. Pure.
pub fn parse_models(v: &Value) -> Vec<(String, u64)> {
    let mut out: Vec<(String, u64)> = v
        .get("models")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|m| Some((m.get("name")?.as_str()?.to_string(), m.get("size").and_then(Value::as_u64).unwrap_or(0))))
        .collect();
    out.sort();
    out
}

/// The local models the chat can use, as chat ids (`local:<name>`); empty while Ollama does not answer.
pub async fn chat_ids() -> Vec<String> {
    models().await.map(|m| m.into_iter().map(|(n, _)| format!("{PREFIX}{n}")).collect()).unwrap_or_default()
}

/// Everything Settings shows: `{ installed, running, models: [{ name, size }], job, pc, speed: { <model>: { fit, tps } } }`.
pub async fn status() -> Value {
    let listed = models().await;
    let job = JOB.lock().unwrap().clone();
    let pc = pc();
    let mut speed = serde_json::Map::new();
    for (name, bytes, _, active) in SUGGESTED {
        speed.insert(name.into(), speed_json(pc, bytes, active));
    }
    // A model downloaded by name is taken as dense: the slower, safer guess.
    for (name, bytes) in listed.as_deref().unwrap_or_default() {
        let active = SUGGESTED.iter().find(|s| s.0 == name).map_or(1.0, |s| s.3);
        speed.insert(name.clone(), speed_json(pc, *bytes as f64, active));
    }
    json!({
        "pc": { "gpu": pc.gpu, "vram": pc.vram, "ram": pc.ram, "ramMts": pc.ram_mts },
        "speed": speed,
        "installed": exe().is_some(),
        "running": listed.is_ok(),
        "models": listed.unwrap_or_default().into_iter().map(|(name, size)| json!({ "name": name, "size": size })).collect::<Vec<_>>(),
        "job": job.map(|j| json!({ "what": j.what, "status": j.status, "done": j.done, "total": j.total, "error": j.error, "running": j.running })),
    })
}

/// Starts Ollama in the background: its tray app when installed, else `ollama serve` with no window.
#[cfg(windows)]
pub fn start() -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    let exe = exe().ok_or("Ollama is not installed")?;
    let app = exe.with_file_name("ollama app.exe");
    let mut cmd = std::process::Command::new(if app.is_file() { &app } else { &exe });
    if !app.is_file() {
        cmd.arg("serve");
    }
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    cmd.creation_flags(CREATE_NO_WINDOW).spawn().map(drop).map_err(|e| format!("could not start Ollama: {e}"))
}

#[cfg(not(windows))]
pub fn start() -> Result<(), String> {
    use std::process::{Command, Stdio};
    let exe = exe().ok_or("Ollama is not installed")?;
    // The distribution's own service when it is set up; it may ask for a password, then the user's own one is started.
    let service = Command::new("systemctl").args(["--no-ask-password", "start", "ollama.service"]).stdout(Stdio::null()).stderr(Stdio::null()).status();
    if service.is_ok_and(|s| s.success()) {
        return Ok(());
    }
    Command::new(exe).arg("serve").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().map(drop).map_err(|e| format!("could not start Ollama: {e}"))
}

/// Downloads Ollama's official installer and opens it (its own window asks before installing). `progress` gets the
/// job after each piece.
pub async fn install(progress: impl Fn(&Job)) -> Result<(), String> {
    if busy() {
        return Err("a download is already running".into());
    }
    let mut job = Job { what: "ollama".into(), status: "downloading".into(), running: true, ..Job::default() };
    set_job(&job);
    let r = download_installer(&mut job, &progress).await;
    job.running = false;
    match &r {
        Ok(()) => job.status = "installer".into(),
        Err(e) => job.error = Some(e.clone()),
    }
    set_job(&job);
    progress(&job);
    r
}

#[cfg(windows)]
async fn download_installer(job: &mut Job, progress: &impl Fn(&Job)) -> Result<(), String> {
    use std::io::Write;
    let mut resp = client(Duration::from_secs(1800))?.get(INSTALLER_URL).send().await.map_err(|e| e.to_string())?.error_for_status().map_err(|e| e.to_string())?;
    job.total = resp.content_length().unwrap_or(0);
    let path = std::env::temp_dir().join("OllamaSetup.exe");
    let mut file = std::fs::File::create(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut last = std::time::Instant::now();
    while let Some(chunk) = resp.chunk().await.map_err(|e| e.to_string())? {
        file.write_all(&chunk).map_err(|e| e.to_string())?;
        job.done += chunk.len() as u64;
        if last.elapsed() > Duration::from_millis(250) {
            last = std::time::Instant::now();
            set_job(job);
            progress(job);
        }
    }
    drop(file);
    if job.total > 0 && job.done != job.total {
        return Err("the download stopped before the end".into());
    }
    // Through the shell: an installer that asks for admin rights gets its UAC prompt.
    crate::win32::apps_enum::shell_open(&path.to_string_lossy(), None).map_err(|e| format!("could not open the installer: {e}"))
}

#[cfg(not(windows))]
async fn download_installer(_job: &mut Job, _progress: &impl Fn(&Job)) -> Result<(), String> {
    // A package of the distribution, which asks for the administrator's password: the page says how.
    crate::win32::apps_enum::shell_open("https://ollama.com/download/linux", None)
}

/// Has Ollama download `model`, reporting its progress; Ollama keeps a stopped download and resumes it.
pub async fn pull(model: &str, progress: impl Fn(&Job)) -> Result<(), String> {
    if !valid_model(model) {
        return Err(format!("« {model} » is not a model name"));
    }
    if busy() {
        return Err("a download is already running".into());
    }
    let mut job = Job { what: model.into(), status: "starting".into(), running: true, ..Job::default() };
    set_job(&job);
    progress(&job);
    let r = pull_stream(model, &mut job, &progress).await;
    job.running = false;
    if let Err(e) = &r {
        job.error = Some(e.clone());
    }
    set_job(&job);
    progress(&job);
    r
}

async fn pull_stream(model: &str, job: &mut Job, progress: &impl Fn(&Job)) -> Result<(), String> {
    // No overall timeout: a big model takes as long as the connection needs.
    let client = reqwest::Client::builder().no_proxy().connect_timeout(Duration::from_secs(5)).build().map_err(|e| e.to_string())?;
    let mut resp = client.post(format!("{API}/api/pull")).json(&json!({ "model": model, "stream": true })).send().await.map_err(|_| "Ollama is not running".to_string())?;
    let mut buf: Vec<u8> = Vec::new();
    let mut last = std::time::Instant::now();
    while let Some(chunk) = resp.chunk().await.map_err(|e| e.to_string())? {
        buf.extend_from_slice(&chunk);
        while let Some(end) = buf.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = buf.drain(..=end).collect();
            match parse_pull_line(&line) {
                PullLine::Progress(status, done, total) => {
                    job.status = status;
                    if total > 0 {
                        (job.done, job.total) = (done, total);
                    }
                }
                PullLine::Done => {
                    job.status = "success".into();
                    return Ok(());
                }
                PullLine::Failed(e) => return Err(e),
                PullLine::Skip => {}
            }
            if last.elapsed() > Duration::from_millis(250) {
                last = std::time::Instant::now();
                set_job(job);
                progress(job);
            }
        }
    }
    Err("Ollama stopped before the end of the download".into())
}

#[derive(Debug, PartialEq)]
pub enum PullLine {
    Progress(String, u64, u64),
    Done,
    Failed(String),
    Skip,
}

/// One line of `/api/pull`'s stream: `{status, completed?, total?}`, `{status: "success"}` or `{error}`. Pure.
pub fn parse_pull_line(line: &[u8]) -> PullLine {
    let Ok(v) = serde_json::from_slice::<Value>(line) else { return PullLine::Skip };
    if let Some(e) = v.get("error").and_then(Value::as_str) {
        return PullLine::Failed(e.to_string());
    }
    let status = v.get("status").and_then(Value::as_str).unwrap_or("").to_string();
    if status == "success" {
        return PullLine::Done;
    }
    let n = |k: &str| v.get(k).and_then(Value::as_u64).unwrap_or(0);
    PullLine::Progress(status, n("completed"), n("total"))
}

/// Removes a downloaded model from the PC.
pub async fn delete(model: &str) -> Result<(), String> {
    if !valid_model(model) {
        return Err(format!("« {model} » is not a model name"));
    }
    let resp = client(Duration::from_secs(30))?.delete(format!("{API}/api/delete")).json(&json!({ "model": model })).send().await.map_err(|_| "Ollama is not running".to_string())?;
    if resp.status().is_success() { Ok(()) } else { Err(format!("Ollama refused (HTTP {})", resp.status().as_u16())) }
}

/// The conversation as chat messages: the user's turns as `user`, every AI's as `assistant`. Pure.
pub fn messages(turns: &[Turn]) -> Vec<Value> {
    let mut out = vec![json!({ "role": "system", "content": "You are a helpful assistant in a desktop app. Answer in plain text; short Markdown lists are fine. You cannot change the app's settings in this answer: never say that you did." })];
    out.extend(turns.iter().map(|t| json!({ "role": if t.who == "user" { "user" } else { "assistant" }, "content": t.text.trim() })));
    out
}

/// The reply without a reasoning model's `<think>…</think>` part. Pure.
pub fn without_thinking(text: &str) -> String {
    let mut s = text.to_string();
    while let (Some(a), Some(b)) = (s.find("<think>"), s.find("</think>")) {
        if b < a {
            break;
        }
        s.replace_range(a..b + "</think>".len(), "");
    }
    s.trim().to_string()
}

/// Which of `changes` the message asks for, None when it asks for something else. The answer is forced to one of them
/// (Ollama's structured output), so the model cannot invent a change. `sure`: the message does ask for one, « none » is not an answer.
pub async fn pick(model: &str, message: &str, changes: &[String], sure: bool) -> Option<usize> {
    const NONE: &str = "none";
    if !valid_model(model) || changes.is_empty() {
        return None;
    }
    if sure && changes.len() == 1 {
        return Some(0);
    }
    let list: String = changes.iter().map(|c| format!("- {c}\n")).collect();
    let prompt = format!(
        "A user of a desktop dock app wrote a message. Which change to the app's settings do they ask for?\n\nPossible changes, likeliest first:\n{list}{}\nMessage: {}",
        if sure { String::new() } else { format!("- {NONE}\n\nPick \"{NONE}\" if the message asks for something else than these settings, like a text, a translation, a recipe or information.\n") },
        message.trim()
    );
    let allowed: Vec<&str> = changes.iter().map(String::as_str).chain((!sure).then_some(NONE)).collect();
    let body = json!({
        "model": model, "stream": false, "think": false, "options": { "temperature": 0 },
        "messages": [{ "role": "user", "content": prompt }],
        "format": { "type": "object", "properties": { "change": { "type": "string", "enum": allowed } }, "required": ["change"] },
    });
    let ask = |body: Value| async move { client(REPLY_TIMEOUT).ok()?.post(format!("{API}/api/chat")).json(&body).send().await.ok()?.json::<Value>().await.ok() };
    let v = ask(body).await?;
    let v: Value = serde_json::from_str(v.pointer("/message/content")?.as_str()?).ok()?;
    let said = v.get("change")?.as_str()?;
    changes.iter().position(|c| c == said)
}

/// Models from this download size may read every setting and change several (`act`). Smaller ones change things nobody
/// asked for: they keep `pick`. Measured with gpt-oss:20b (14 GB) and gemma3:1b, 2026-12-22.
const ACT_BYTES: u64 = 8_000_000_000;
/// Room for the settings list and the conversation (Ollama's default 4096 holds little more than the list).
const ACT_CONTEXT: u32 = 12_288;

/// The context a conversation needs, in tokens: None while it fits Ollama's default (4096 on most PCs), which past that
/// forgets the oldest messages without a word. In steps, since each new size loads the model again. Pure.
// shortcut: 16384 at most, some 10 000 words, the oldest messages are forgotten past it (a bigger one takes gigabytes
// more memory); sum up the oldest messages if longer conversations should be remembered whole.
fn context_for(messages: &[Value]) -> Option<u32> {
    // A token is about 3 bytes, and the reply needs its room too.
    let bytes: usize = messages.iter().filter_map(|m| m["content"].as_str()).map(str::len).sum();
    match bytes / 3 + 2048 {
        0..=4096 => None,
        4097..=8192 => Some(8192),
        _ => Some(16_384),
    }
}

/// Whether `model` is big enough for `act` and can call tools, from Ollama's `/api/tags`. Pure.
fn can_act(tags: &Value, model: &str) -> bool {
    tags.get("models").and_then(Value::as_array).into_iter().flatten().filter(|m| m["name"] == model).any(|m| {
        m["size"].as_u64().unwrap_or(0) >= ACT_BYTES && m["capabilities"].as_array().is_some_and(|c| c.iter().any(|c| c == "tools"))
    })
}

/// What a big model answers.
#[derive(Clone, Debug, PartialEq)]
pub enum Answer {
    Text(String),
    /// (setting number in the list, value), as the model wrote them: checked by whoever applies them.
    Changes(Vec<(usize, String)>),
}

/// The tool calls of an answer, else its text. None: neither. Pure.
fn parse_answer(message: &Value) -> Option<Answer> {
    let calls = message.get("tool_calls").and_then(Value::as_array).into_iter().flatten().filter(|c| c.pointer("/function/name").is_some_and(|n| n == "change_settings"));
    let changes: Vec<(usize, String)> = calls
        .filter_map(|c| c.pointer("/function/arguments/changes")?.as_str())
        .flat_map(|list| list.split([';', '\n']))
        .filter_map(|one| one.split_once('=').and_then(|(n, v)| Some((n.trim().parse().ok()?, v.trim().to_string()))))
        .collect();
    if !changes.is_empty() {
        return Some(Answer::Changes(changes));
    }
    let text = without_thinking(message.get("content").and_then(Value::as_str).unwrap_or(""));
    (!text.is_empty()).then_some(Answer::Text(text))
}

/// One reply from a big model that sees the whole conversation and every setting (`catalog`, one numbered line each) and
/// may ask for changes. None: this model may not, or gave nothing usable (the caller then goes the small models' way).
pub async fn act(model: &str, turns: &[Turn], catalog: &str, effort: Option<&str>) -> Option<Answer> {
    if !valid_model(model) {
        return None;
    }
    let tags: Value = client(Duration::from_secs(5)).ok()?.get(format!("{API}/api/tags")).send().await.ok()?.json().await.ok()?;
    if !can_act(&tags, model) {
        return None;
    }
    let system = format!(
        "You are a helpful assistant inside Lucent, a dock and taskbar app for Windows. Answer in the user's language, in plain text; short lists are fine, never a table or bold.\n\
        You can change everything in the list below: the look and theme, every switch, which widgets are on the bar, their size and order, and the pinned apps. You do it with the change_settings tool, and only with it: never say a setting was changed without calling it.\n\
        Call it when the user asks for a change to Lucent, in an order, a polite question, a complaint about how Lucent behaves, or a yes to a change you proposed. Change only what was asked, nothing extra, and never what already has that value; several changes go in one call. When the user leaves the choice to you (surprise me, make it minimalist, take everything off but the music), choose and make all the changes at once, without asking back.\n\
        Do not call it for general talk, questions about what a setting does, texts to write or translate, or requests about other things (a TV, a lamp, a reminder). If you are not sure which setting is meant, ask.\n\
        Accounts and keys, administrator rights and Windows' own taskbar are the only things you cannot change: say so.\n\n\
        Settings, as number. name [section]: values (now: current value)\n{catalog}"
    );
    let mut all = messages(turns);
    all[0] = json!({ "role": "system", "content": system });
    let context = context_for(&all).unwrap_or(0).max(ACT_CONTEXT);
    let mut body = json!({
        "model": model, "stream": false, "messages": all, "options": { "temperature": 0, "num_ctx": context },
        "tools": [{ "type": "function", "function": {
            "name": "change_settings",
            "description": "Change one or more of Lucent's settings.",
            // One flat text: gpt-oss forgets the closing brackets of a nested list, and Ollama then refuses the answer.
            "parameters": { "type": "object", "required": ["changes"], "properties": { "changes": {
                "type": "string",
                "description": "number=value for each change, separated by ;  The value is one of the setting's listed values, exactly as written, or for a range: a number in it, or more / less when the user gives no amount. Example: 12=on; 40=0.5; 41=more"
            } } }
        } }],
    });
    // Only gpt-oss has levels; at its default one it thinks for 20 s before moving a slider.
    if model.starts_with("gpt-oss") {
        body["think"] = effort.unwrap_or("low").into();
    }
    for again in [false, true] {
        if again {
            // The same words would come out the same.
            body["options"]["temperature"] = 0.6.into();
        }
        let v: Value = client(REPLY_TIMEOUT).ok()?.post(format!("{API}/api/chat")).json(&body).send().await.ok()?.json().await.ok()?;
        if let Some(answer) = v.get("message").and_then(parse_answer) {
            return Some(answer);
        }
    }
    None
}

/// One reply from a downloaded model (`model` without `PREFIX`). `effort`: `chat::effort`.
pub async fn reply(model: &str, turns: &[Turn], effort: Option<&str>) -> Result<String, String> {
    if !valid_model(model) {
        return Err(format!("« {model} » is not a model name"));
    }
    let messages = messages(turns);
    let mut body = json!({ "model": model, "messages": messages, "stream": false });
    if let Some(n) = context_for(&messages) {
        body["options"] = json!({ "num_ctx": n });
    }
    if let Some(e) = effort {
        body["think"] = e.into();
    }
    let resp = client(REPLY_TIMEOUT)?
        .post(format!("{API}/api/chat"))
        .json(&body)
        .send()
        .await
        .map_err(|e| if e.is_timeout() { "no answer in 5 minutes".to_string() } else { "Ollama is not running: start it in Settings › AI Chat".to_string() })?;
    let status = resp.status().as_u16();
    let v: Value = resp.json().await.map_err(|_| format!("HTTP {status}"))?;
    let reply = without_thinking(v.pointer("/message/content").and_then(Value::as_str).unwrap_or(""));
    if (200..300).contains(&status) && !reply.is_empty() {
        return Ok(reply);
    }
    Err(v.get("error").and_then(Value::as_str).map_or_else(|| format!("empty answer (HTTP {status})"), str::to_string))
}


// ---------------------------------------------------------------------------------------------
// Will a model run well on this PC?
// ---------------------------------------------------------------------------------------------
//
// The free « can I run this LLM » sites estimate speed as memory bandwidth / bytes read per token, at 65 % of the
// bandwidth. That overestimates small models, which also pay a fixed cost per token: measured here 2026-12-19 with
// gemma3:1b on a Radeon RX 6700 XT (170 tokens/s) and a Ryzen 7 7800X3D with DDR5-6000 (32 tokens/s, GPU off).
// Nothing leaves the PC: the parts are read locally.

const EFFICIENCY: f64 = 0.65;
const GPU_COST_S: f64 = 0.0026;
const CPU_COST_S: f64 = 0.018;
/// Context and runtime on top of the weights (Ollama's default 4096-token context).
const RUNTIME_BYTES: f64 = 0.8e9;
/// Video memory Windows keeps for the desktop, and RAM left to Windows and the open apps.
const DESKTOP_VRAM: f64 = 0.6e9;
const SYSTEM_RAM: f64 = 6e9;

/// The parts that decide how fast a model runs. Bandwidths in GB/s; `gpu_bw` 0 = no graphics card used.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Pc {
    pub gpu: Option<String>,
    pub vram: f64,
    pub gpu_bw: f64,
    pub ram: f64,
    /// Memory speed in MT/s (DDR5-6000 = 6000) and module count, 0 when Windows does not say.
    pub ram_mts: u32,
    pub sticks: u32,
    pub ram_bw: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Fit {
    /// Entirely in video memory.
    Gpu,
    /// Part in video memory, the rest in RAM.
    Split,
    /// In RAM, run by the processor.
    Cpu,
    TooBig,
}

/// Where a model of `bytes` lands and its tokens per second (0 when it does not fit). `active` is the share of the
/// weights read per token (1 for a dense model, less for a mixture of experts). Pure.
pub fn estimate(pc: &Pc, bytes: f64, active: f64) -> (Fit, f64) {
    let need = bytes + RUNTIME_BYTES;
    let gpu = pc.gpu_bw > 0.0 && pc.vram >= 2e9;
    let vram = if gpu { (pc.vram - DESKTOP_VRAM).max(0.0) } else { 0.0 };
    let ram = (pc.ram - SYSTEM_RAM).max(0.0);
    let (fit, seconds) = if gpu && need <= vram {
        (Fit::Gpu, bytes * active / (pc.gpu_bw * 1e9 * EFFICIENCY) + GPU_COST_S)
    } else if need <= vram + ram {
        let on_gpu = (vram - RUNTIME_BYTES).clamp(0.0, bytes);
        let read = on_gpu / (pc.gpu_bw.max(1.0) * 1e9) + (bytes - on_gpu) / (pc.ram_bw * 1e9);
        (if on_gpu > 0.0 { Fit::Split } else { Fit::Cpu }, read * active / EFFICIENCY + CPU_COST_S)
    } else {
        return (Fit::TooBig, 0.0);
    };
    (fit, 1.0 / seconds)
}

/// Memory bandwidth of a graphics card by its name, GB/s (makers' figures). Pure.
// shortcut: a table of common desktop cards, others get 200 GB/s; read the memory clock and bus width from the driver
// if users report odd speeds.
pub fn gpu_bandwidth(name: &str) -> f64 {
    const CARDS: &[(&str, f64)] = &[
        ("5090", 1792.0), ("5080", 960.0), ("5070 ti", 896.0), ("5070", 672.0), ("5060 ti", 448.0), ("5060", 448.0),
        ("4090", 1008.0), ("4080 super", 736.0), ("4080", 717.0), ("4070 ti super", 672.0), ("4070 ti", 504.0),
        ("4070", 504.0), ("4060 ti", 288.0), ("4060", 272.0),
        ("3090 ti", 1008.0), ("3090", 936.0), ("3080 ti", 912.0), ("3080", 760.0), ("3070 ti", 608.0), ("3070", 448.0),
        ("3060 ti", 448.0), ("3060", 360.0), ("3050", 224.0),
        ("2080 ti", 616.0), ("2080 super", 496.0), ("2080", 448.0), ("2070", 448.0), ("2060 super", 448.0), ("2060", 336.0),
        ("1660 ti", 288.0), ("1660 super", 336.0), ("1660", 192.0), ("1650", 128.0),
        ("1080 ti", 484.0), ("1080", 320.0), ("1070", 256.0), ("1060", 192.0),
        ("9070", 640.0), ("7900 xtx", 960.0), ("7900 xt", 800.0), ("7900 gre", 576.0), ("7800 xt", 624.0),
        ("7700 xt", 432.0), ("7600", 288.0), ("6950 xt", 576.0), ("6900 xt", 512.0), ("6800", 512.0),
        ("6750 xt", 432.0), ("6700 xt", 384.0), ("6700", 320.0), ("6650 xt", 280.0), ("6600 xt", 256.0), ("6600", 224.0),
        ("6500 xt", 144.0), ("5700", 448.0), ("5600 xt", 288.0),
        ("b580", 456.0), ("b570", 380.0), ("a770", 560.0), ("a750", 512.0), ("a580", 512.0), ("a380", 186.0),
    ];
    let n = name.to_ascii_lowercase();
    // Longest name first: « 4070 Ti Super » before « 4070 Ti » before « 4070 ».
    let mut cards = CARDS.to_vec();
    cards.sort_by_key(|(k, _)| std::cmp::Reverse(k.len()));
    let desktop = cards.iter().find(|(k, _)| n.contains(k)).map_or(200.0, |(_, bw)| *bw);
    // Laptop chips of the same name run slower memory.
    if n.contains("laptop") { desktop * 0.7 } else { desktop }
}

/// RAM bandwidth, GB/s: 8 bytes per transfer per channel, two channels at most on a desktop board. Pure.
pub fn ram_bandwidth(mts: u32, sticks: u32) -> f64 {
    if mts == 0 { 50.0 } else { mts as f64 * 8.0 * sticks.clamp(1, 2) as f64 / 1000.0 }
}

static PC: std::sync::OnceLock<Pc> = std::sync::OnceLock::new();

/// This PC's parts, read once (a WMI query on its own COM thread, ~0.2 s the first time).
pub fn pc() -> &'static Pc {
    PC.get_or_init(|| std::thread::spawn(scan).join().unwrap_or_default())
}

fn scan() -> Pc {
    let gpu = crate::win32::telemetry::gpu_adapter();
    #[cfg(not(windows))]
    let ram = crate::win32::telemetry::memory().1 * 1073741824.0;
    #[cfg(windows)]
    let ram = {
        use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        let mut m = MEMORYSTATUSEX { dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
        unsafe { GlobalMemoryStatusEx(&mut m) }.map(|_| m.ullTotalPhys as f64).unwrap_or(0.0)
    };
    let (ram_mts, sticks) = memory_modules();
    // An integrated GPU's few hundred MB of « dedicated » memory is RAM: the processor path is the honest one.
    let (gpu, vram, gpu_bw) = match gpu {
        Some((name, bytes)) if bytes >= 2e9 => (Some(name.clone()), bytes, gpu_bandwidth(&name)),
        _ => (None, 0.0, 0.0),
    };
    Pc { gpu, vram, gpu_bw, ram, ram_mts, sticks, ram_bw: ram_bandwidth(ram_mts, sticks) }
}

/// (MT/s, modules) from `Win32_PhysicalMemory`; (0, 0) when WMI does not answer.
#[cfg(windows)]
fn memory_modules() -> (u32, u32) {
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
    use windows::Win32::System::Variant::VARIANT;
    use windows::Win32::System::Wmi::{WBEM_FLAG_FORWARD_ONLY, WBEM_FLAG_RETURN_IMMEDIATELY, WBEM_INFINITE};
    use windows::core::{BSTR, w};
    let init = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
    let read = || -> Option<(u32, u32)> {
        let services = crate::win32::brightness::wmi_at("ROOT\\CIMV2")?;
        let query = BSTR::from("SELECT ConfiguredClockSpeed, Speed FROM Win32_PhysicalMemory");
        let rows = unsafe { services.ExecQuery(&BSTR::from("WQL"), &query, WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY, None) }.ok()?;
        let (mut mts, mut sticks) = (u32::MAX, 0);
        loop {
            let (mut objects, mut returned) = ([None], 0u32);
            if unsafe { rows.Next(WBEM_INFINITE, &mut objects, &mut returned) }.is_err() || returned == 0 {
                break;
            }
            let Some(obj) = objects[0].take() else { break };
            let num = |name| {
                let mut v = VARIANT::default();
                unsafe { obj.Get(name, 0, &mut v, None, None) }.ok().and_then(|()| u32::try_from(&v).ok()).filter(|n| *n > 0)
            };
            // The slowest module sets the pace; ConfiguredClockSpeed is what the board runs, Speed what the module allows.
            if let Some(s) = num(w!("ConfiguredClockSpeed")).or_else(|| num(w!("Speed"))) {
                mts = mts.min(s);
            }
            sticks += 1;
        }
        Some((if mts == u32::MAX { 0 } else { mts }, sticks))
    };
    let out = read().unwrap_or((0, 0));
    if init {
        unsafe { CoUninitialize() };
    }
    out
}

#[cfg(not(windows))]
fn memory_modules() -> (u32, u32) {
    // Only the administrator may read them: `ram_bandwidth` takes its cautious guess.
    (0, 0)
}

/// `{ fit, tps }` for a model of `bytes` on this PC: what Settings colours. Pure apart from the cached scan.
fn speed_json(pc: &Pc, bytes: f64, active: f64) -> Value {
    let (fit, tps) = estimate(pc, bytes, active);
    let fit = match fit {
        Fit::Gpu => "gpu",
        Fit::Split => "split",
        Fit::Cpu => "cpu",
        Fit::TooBig => "too-big",
    };
    json!({ "fit": fit, "tps": (tps * 10.0).round() / 10.0 })
}

// ---------------------------------------------------------------------------------------------
// The Local AI widget: the models of Ollama and LM Studio, and which are in memory
// ---------------------------------------------------------------------------------------------

const LM_STUDIO: &str = "http://127.0.0.1:1234";

/// LM Studio's own command-line tool, which starts its server.
fn lms() -> Option<PathBuf> {
    #[cfg(windows)]
    let home = std::env::var_os("USERPROFILE").map(PathBuf::from);
    #[cfg(not(windows))]
    let home = Some(crate::win32::home());
    let own = home.map(|h| h.join(".lmstudio").join("bin").join(if cfg!(windows) { "lms.exe" } else { "lms" }));
    own.filter(|p| p.is_file()).or_else(|| super::accounts::find_exe(&["lms.exe"]))
}

/// The widget's state (see `tools`): the apps found and every model, the loaded ones first.
pub fn tool_state() -> Result<Value, String> {
    let (tags, ps, lm) = super::tools::wait(async {
        let get = |url: String| async move {
            let r = client(Duration::from_millis(1500)).ok()?.get(url).send().await.ok()?;
            r.error_for_status().ok()?.json::<Value>().await.ok()
        };
        // Asked together: an app that is closed makes each request wait.
        let asked = [format!("{API}/api/tags"), format!("{API}/api/ps"), format!("{LM_STUDIO}/api/v1/models")].map(|url| tokio::spawn(get(url)));
        let mut answers = Vec::new();
        for a in asked {
            answers.push(a.await.ok().flatten());
        }
        let lm = answers.pop().flatten();
        let ps = answers.pop().flatten();
        (answers.pop().flatten(), ps, lm)
    })?;
    // Another program may answer on that port.
    let (tags, lm) = (tags.filter(|v| v["models"].is_array()), lm.filter(|v| v["models"].is_array()));
    let apps: Vec<Value> = [("ollama", "Ollama", tags.is_some(), exe().is_some()), ("lmstudio", "LM Studio", lm.is_some(), lms().is_some())]
        .into_iter()
        .filter(|a| a.2 || a.3)
        .map(|(id, name, running, _)| json!({ "id": id, "name": name, "running": running }))
        .collect();
    if apps.is_empty() {
        return Ok(json!({ "status": "missing" }));
    }
    let on = tags.is_some() || lm.is_some();
    let models = tool_models(&tags.unwrap_or_default(), &ps.unwrap_or_default(), &lm.unwrap_or_default());
    Ok(json!({ "status": if on { "ok" } else { "off" }, "data": { "apps": apps, "models": models } }))
}

/// Ollama's `/api/tags` and `/api/ps`, LM Studio's `/api/v1/models`, as one list: loaded first, then by name. Pure.
fn tool_models(tags: &Value, ps: &Value, lm: &Value) -> Vec<Value> {
    let models = |v: &Value| v["models"].as_array().cloned().unwrap_or_default();
    let loaded = models(ps);
    let mut out: Vec<Value> = models(tags)
        .iter()
        .filter_map(|m| {
            let name = m["name"].as_str()?;
            let live = loaded.iter().find(|l| l["name"] == name);
            Some(json!({
                "app": "ollama", "id": name, "name": name, "loaded": live.is_some(),
                "bytes": live.map_or(&m["size"], |l| &l["size"]), "vram": live.map(|l| &l["size_vram"]), "until": live.map(|l| &l["expires_at"]),
            }))
        })
        .collect();
    for m in models(lm).iter().filter(|m| m["type"] != "embedding") {
        let Some(key) = m["key"].as_str() else { continue };
        let name = m["display_name"].as_str().unwrap_or(key);
        // LM Studio tells the file's size, not where the model sits.
        let row = |id: &str, loaded: bool| json!({ "app": "lmstudio", "id": id, "name": name, "loaded": loaded, "bytes": m["size_bytes"], "vram": null, "until": null });
        // A model can be loaded twice: each copy is unloaded by its own id.
        let copies: Vec<&str> = m["loaded_instances"].as_array().into_iter().flatten().filter_map(|i| i["id"].as_str()).collect();
        if copies.is_empty() {
            out.push(row(key, false));
        } else {
            out.extend(copies.into_iter().map(|id| row(id, true)));
        }
    }
    out.sort_by_key(|m| (m["loaded"] != true, m["name"].as_str().unwrap_or("").to_lowercase()));
    out
}

/// `load` / `unload` a model (`<app>/<id>`), or `start` an app.
pub fn tool_act(verb: &str, target: &str) -> Result<(), String> {
    match (verb, target.split_once('/').unwrap_or((target, ""))) {
        ("start", ("ollama", _)) => {
            start()?;
            // It takes a few seconds to answer once started.
            super::tools::wait(async {
                for _ in 0..15 {
                    if models().await.is_ok() {
                        return Ok(());
                    }
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
                Err("Ollama did not answer".to_string())
            })?
        }
        ("start", ("lmstudio", _)) => super::tools::run(lms(), &["server", "start"], 60),
        ("load" | "unload", (app, id)) if !id.is_empty() => {
            let (url, body) = match (app, verb) {
                ("ollama", "load") => (format!("{API}/api/generate"), json!({ "model": id })),
                ("ollama", _) => (format!("{API}/api/generate"), json!({ "model": id, "keep_alive": 0 })),
                ("lmstudio", "load") => (format!("{LM_STUDIO}/api/v1/models/load"), json!({ "model": id })),
                ("lmstudio", _) => (format!("{LM_STUDIO}/api/v1/models/unload"), json!({ "instance_id": id })),
                _ => return Err(format!("unknown app '{app}'")),
            };
            super::tools::wait(async move {
                let r = client(REPLY_TIMEOUT)?.post(url).json(&body).send().await.map_err(|e| e.to_string())?;
                if r.status().is_success() {
                    return Ok(());
                }
                let (status, v) = (r.status().as_u16(), r.json::<Value>().await.unwrap_or_default());
                Err(v["error"]["message"].as_str().or(v["error"].as_str()).map_or_else(|| format!("HTTP {status}"), str::to_string))
            })?
        }
        _ => Err(format!("cannot {verb} {target}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_conversation_gets_a_longer_memory() {
        let context = |chars: usize| context_for(&messages(&[Turn { who: "user".into(), text: "a".repeat(chars) }]));
        assert_eq!([100, 4_000, 8_000, 18_000, 30_000, 900_000].map(context), [None, None, Some(8192), Some(8192), Some(16_384), Some(16_384)]);
    }

    /// Something said at the start of a long chat, asked at its end, with a model Ollama has:
    /// `LUCENT_MODEL=gemma3:1b cargo test -p lucent-core live_memory -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_memory() {
        let model = std::env::var("LUCENT_MODEL").unwrap_or("gemma3:1b".into());
        let turn = |who: &str, text: String| Turn { who: who.into(), text };
        let mut turns = vec![turn("user", "Remember this: my cat is called Milo.".into()), turn("local:x", "I will remember that your cat is called Milo.".into())];
        for n in 1..=20 {
            turns.push(turn("user", format!("Tell me about the garden, part {n}.")));
            turns.push(turn("local:x", format!("Part {n}. {}", "The garden has roses, tulips and a small pond with a wooden bench next to it. ".repeat(10))));
        }
        turns.push(turn("user", "What is my cat called? Answer with its name only.".into()));
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let sent = messages(&turns);
        println!("{} bytes, context {:?}", sent.iter().filter_map(|m| m["content"].as_str()).map(str::len).sum::<usize>(), context_for(&sent));
        // As before: Ollama's own default.
        let body = json!({ "model": model, "messages": sent, "stream": false, "options": { "num_ctx": 4096 } });
        let short: Value = rt.block_on(async { client(REPLY_TIMEOUT).unwrap().post(format!("{API}/api/chat")).json(&body).send().await.unwrap().json().await.unwrap() });
        println!("4096: {} ({} tokens read)", short["message"]["content"], short["prompt_eval_count"]);
        let at = std::time::Instant::now();
        let long = rt.block_on(reply(&model, &turns, None)).unwrap();
        println!("now: {long:?}, {:.1} s", at.elapsed().as_secs_f32());
        assert!(long.contains("Milo"), "{long}");
    }

    #[test]
    fn model_names_are_checked_before_any_request() {
        for ok in ["gemma3:1b", "llama3.2", "hf.co/user/model:Q4_K_M", "deepseek-r1:7b"] {
            assert!(valid_model(ok), "{ok}");
        }
        for bad in ["", "-rm", "a b", "../x", "x;y", "model\n", &"a".repeat(121)] {
            assert!(!valid_model(bad), "{bad}");
        }
        assert!(SUGGESTED.iter().all(|(m, ..)| valid_model(m)));
    }

    #[test]
    fn pull_progress_models_and_replies_are_read() {
        assert_eq!(parse_pull_line(br#"{"status":"pulling 6a0746a1ec1a","digest":"sha256:6a07","total":1000,"completed":250}"#), PullLine::Progress("pulling 6a0746a1ec1a".into(), 250, 1000));
        assert_eq!(parse_pull_line(br#"{"status":"success"}"#), PullLine::Done);
        assert_eq!(parse_pull_line(br#"{"error":"pull model manifest: file does not exist"}"#), PullLine::Failed("pull model manifest: file does not exist".into()));
        assert_eq!(parse_pull_line(b"garbage"), PullLine::Skip);
        let v: Value = serde_json::from_str(r#"{"models":[{"name":"qwen3:4b","size":2500},{"name":"gemma3:1b","size":806}]}"#).unwrap();
        assert_eq!(parse_models(&v), vec![("gemma3:1b".into(), 806), ("qwen3:4b".into(), 2500)]);
        assert_eq!(without_thinking("<think>\nhmm\n</think>\n\nHello"), "Hello");
        assert_eq!(without_thinking("no tags"), "no tags");
        let turns = [Turn { who: "user".into(), text: "hi ".into() }, Turn { who: "claude".into(), text: "Hello".into() }];
        let m = messages(&turns);
        assert_eq!((m[1]["role"].as_str(), m[1]["content"].as_str(), m[2]["role"].as_str()), (Some("user"), Some("hi"), Some("assistant")));
    }

    #[test]
    fn only_big_models_with_tools_act_and_their_calls_are_read() {
        let tags = json!({ "models": [
            { "name": "big", "size": 13_000_000_000u64, "capabilities": ["tools"] }, { "name": "mute", "size": 13_000_000_000u64, "capabilities": [] }, { "name": "small", "size": 800_000_000, "capabilities": ["tools"] }
        ] });
        assert_eq!(["big", "mute", "small", "gone"].map(|m| can_act(&tags, m)), [true, false, false, false]);
        let call = |name: &str| json!({ "content": "Done!", "tool_calls": [{ "function": { "name": name, "arguments": { "changes": "3=on; 7 = Pure black;nothing; x=1" } } }] });
        assert_eq!(parse_answer(&call("change_settings")), Some(Answer::Changes(vec![(3, "on".into()), (7, "Pure black".into())])));
        assert_eq!(parse_answer(&call("format_disk")), Some(Answer::Text("Done!".into())));
        assert_eq!(parse_answer(&json!({ "content": "" })), None);
    }

    #[test]
    fn speed_estimates_match_the_measured_pc() {
        // The PC the fixed costs were measured on: RX 6700 XT 12 GB, 32 GB DDR5-6000 in two modules.
        let pc = Pc { gpu: Some("AMD Radeon RX 6700 XT".into()), vram: 12.0e9, gpu_bw: gpu_bandwidth("AMD Radeon RX 6700 XT"), ram: 32.0e9, ram_mts: 6000, sticks: 2, ram_bw: ram_bandwidth(6000, 2) };
        assert_eq!((pc.gpu_bw, pc.ram_bw), (384.0, 96.0));
        let (fit, tps) = estimate(&pc, 806e6, 1.0);
        assert!(fit == Fit::Gpu && (160.0..185.0).contains(&tps), "gpu {tps}");
        let cpu = Pc { gpu: None, gpu_bw: 0.0, vram: 0.0, ..pc.clone() };
        let (fit, tps) = estimate(&cpu, 806e6, 1.0);
        assert!(fit == Fit::Cpu && (28.0..36.0).contains(&tps), "cpu {tps}");
        // gpt-oss:20b does not fit in 12 GB: split, still usable because few of its weights are read per token.
        assert_eq!(estimate(&pc, 14e9, 3.6 / 21.0).0, Fit::Split);
        // 70 B on 16 GB of RAM and no graphics card: too big.
        let small = Pc { ram: 16e9, ..cpu };
        assert_eq!(estimate(&small, 40e9, 1.0), (Fit::TooBig, 0.0));
        assert_eq!((gpu_bandwidth("NVIDIA GeForce RTX 4070 Ti SUPER"), gpu_bandwidth("NVIDIA GeForce RTX 4070")), (672.0, 504.0));
        assert_eq!(gpu_bandwidth("NVIDIA GeForce RTX 4060 Laptop GPU"), 272.0 * 0.7);
        assert_eq!(ram_bandwidth(3200, 4), 51.2);
    }

    /// Hand check: `cargo test -p lucent-core --lib live_pc_scan -- --ignored --nocapture` prints what this PC reports.
    #[test]
    #[ignore]
    fn live_pc_scan() {
        let pc = pc();
        println!("{pc:?}");
        for (name, bytes, _, active) in SUGGESTED {
            println!("{name}: {:?}", estimate(pc, bytes, active));
        }
    }
}

#[cfg(test)]
mod tool_tests {
    use super::*;

    #[test]
    fn both_apps_make_one_list() {
        let tags = json!({ "models": [{ "name": "qwen3:8b", "size": 5.2e9 }, { "name": "gemma3:1b", "size": 8e8 }] });
        let ps = json!({ "models": [{ "name": "qwen3:8b", "size": 6.6e9, "size_vram": 6.1e9, "expires_at": "2026-12-31T10:05:00Z" }] });
        let lm = json!({ "models": [
            { "type": "llm", "key": "google/gemma-12b", "display_name": "Gemma 12B", "size_bytes": 7e9, "loaded_instances": [] },
            { "type": "llm", "key": "a/b", "display_name": "B", "size_bytes": 1e9, "loaded_instances": [{ "id": "a/b" }, { "id": "a/b:2" }] },
            { "type": "embedding", "key": "nomic", "display_name": "Nomic", "size_bytes": 1e8, "loaded_instances": [] },
        ] });
        let all = tool_models(&tags, &ps, &lm);
        let seen: Vec<(&str, bool)> = all.iter().map(|m| (m["id"].as_str().unwrap(), m["loaded"] == true)).collect();
        assert_eq!(seen, [("a/b", true), ("a/b:2", true), ("qwen3:8b", true), ("google/gemma-12b", false), ("gemma3:1b", false)]);
        assert_eq!((all[2]["vram"].as_f64(), all[2]["bytes"].as_f64(), all[2]["until"].as_str()), (Some(6.1e9), Some(6.6e9), Some("2026-12-31T10:05:00Z")));
        assert!(all[0]["vram"].is_null(), "LM Studio does not tell it");
        assert!(tool_models(&Value::Null, &Value::Null, &Value::Null).is_empty());
    }

    #[test]
    fn a_wrong_target_does_nothing() {
        assert!(tool_act("load", "ollama").is_err());
        assert!(tool_act("load", "other/x").is_err());
        assert!(tool_act("delete", "ollama/x").is_err());
    }

    /// Live check: the apps of this PC, running or not. Counts only.
    #[test]
    #[ignore]
    fn live_local_ai() {
        let v = tool_state().unwrap();
        println!("{} apps={} models={:?}", v["status"], v["data"]["apps"], v["data"]["models"].as_array().map(Vec::len));
    }
}
