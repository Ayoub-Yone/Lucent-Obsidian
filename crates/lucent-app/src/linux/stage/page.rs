//! The page of Lucent Stage on Linux: a program apart (`qml6`, with Qt's own browser), so that its engine is only there
//! while the player is open. The two talk over a local address with a secret word in it.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use lucent_core::win32::proc;
use lucent_win::desk;
use parking_lot::{Condvar, Mutex};
use serde_json::{Value, json};
use windows::Win32::Foundation::RECT;

const WINDOW: &str = include_str!("player.qml");
/// An answer waits this long for something to say.
const HOLD: Duration = Duration::from_secs(15);

pub enum Heard {
    /// A button of the page.
    Said(String),
    /// The bar's button: the page plays its way out.
    Close,
    /// Its program ended.
    Gone,
}

/// The way to the players that are open, for the other threads.
type Ways = Mutex<Vec<(bool, Sender<Heard>)>>;
static WAYS: LazyLock<Ways> = LazyLock::new(Default::default);

pub fn ask_close(wall: bool) {
    for (_, to) in WAYS.lock().iter().filter(|w| w.0 == wall) {
        let _ = to.send(Heard::Close);
    }
}

/// The program of the open player, 0 = none.
static PLAYER: AtomicU32 = AtomicU32::new(0);

/// It has a window over the whole of `m`.
pub fn covers(m: RECT) -> bool {
    let pid = PLAYER.load(Ordering::SeqCst);
    pid != 0 && desk::windows().iter().any(|(_, w)| {
        w.pid == pid && !w.minimized && w.rect.left <= m.left && w.rect.top <= m.top && w.rect.right >= m.right && w.rect.bottom >= m.bottom
    })
}

#[derive(Default)]
struct Line {
    news: Mutex<VecDeque<Value>>,
    some: Condvar,
    over: AtomicBool,
}

pub struct Page {
    line: Arc<Line>,
    child: Arc<Mutex<Child>>,
    pid: u32,
    port: u16,
    wall: bool,
    awake: Option<u32>,
}

impl Page {
    pub fn open(html: &str, origin: &str, lang: &str, wall: bool, to: Sender<Heard>) -> Result<Page, String> {
        let qml = ["qml6", "/usr/lib/qt6/bin/qml"].into_iter().find_map(proc::which);
        let there = ["/usr/lib/qt6/qml", "/usr/lib64/qt6/qml", "/usr/lib/x86_64-linux-gnu/qt6/qml"].iter().any(|d| std::path::Path::new(d).join("QtWebEngine").is_dir());
        let Some(qml) = qml.filter(|_| there) else {
            return Err("Lucent Stage: qt6-declarative, qt6-webengine, layer-shell-qt ?".into());
        };
        let dir = lucent_core::storage::db::data_dir().join("stage");
        let err = |e: std::io::Error| e.to_string();
        std::fs::create_dir_all(dir.join("web")).map_err(err)?;
        let listener = TcpListener::bind(("127.0.0.1", 0)).map_err(err)?;
        let port = listener.local_addr().map_err(err)?.port();
        let mut key = [0u8; 16];
        std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut key)).map_err(err)?;
        let key: String = key.iter().map(|b| format!("{b:02x}")).collect();

        let screen = screen(wall).ok_or("no screen")?;
        let store = dir.join("web").to_string_lossy().replace('\\', "\\\\").replace('"', "\\\"");
        let said = [("PORT", port.to_string()), ("KEY", key.clone()), ("WALL", wall.to_string()), ("STORE", store), ("ORIGIN", origin.to_string()), ("SCREEN", screen.name), ("LANG", lang.to_string())];
        let file = dir.join(if wall { "wall.qml" } else { "player.qml" });
        write_private(&file, &said.iter().fold(WINDOW.to_string(), |t, (k, v)| t.replace(&format!("@{k}@"), v))).map_err(err)?;

        // What the page believes to be WebView2 (`stage/index.html` is the same on both systems).
        let bridge = format!(
            "<script>(() => {{ const to = [], log = console.log.bind(console); window.lucentTells = data => to.forEach(f => f({{ data }})); \
             (window.chrome ??= {{}}).webview = {{ postMessage: m => log({:?} + \" \" + m), addEventListener: (_, f) => to.push(f) }}; }})()</script>",
            key
        );
        let html = html.replacen("<head>", &format!("<head>{bridge}"), 1);

        let line = Arc::new(Line::default());
        {
            let (line, to) = (line.clone(), to.clone());
            std::thread::Builder::new().name("lucent-stage-line".into()).spawn(move || serve(listener, &key, &html, &line, &to)).map_err(err)?;
        }
        let mut cmd = Command::new(qml);
        cmd.args(["-a", "gui", "--transparent", "-f"]).arg(&file);
        // The video must not show up as a player of its own among the media, which Lucent follows.
        cmd.env("QTWEBENGINE_CHROMIUM_FLAGS", "--autoplay-policy=no-user-gesture-required --disable-features=HardwareMediaKeyHandling,MediaSessionService");
        cmd.env("QT_QPA_PLATFORM", "wayland");
        if !cfg!(debug_assertions) {
            cmd.stdout(Stdio::null()).stderr(Stdio::null());
        }
        let child = match cmd.stdin(Stdio::null()).spawn() {
            Ok(c) => c,
            Err(e) => {
                hang_up(&line, port);
                return Err(e.to_string());
            }
        };
        let pid = child.id();
        proc::HELPERS.lock().push(pid);
        if !wall {
            PLAYER.store(pid, Ordering::SeqCst);
        }
        let child = Arc::new(Mutex::new(child));
        WAYS.lock().push((wall, to.clone()));
        let watched = child.clone();
        let _ = std::thread::Builder::new().name("lucent-stage-end".into()).spawn(move || {
            while matches!(watched.lock().try_wait(), Ok(None)) {
                std::thread::sleep(Duration::from_millis(250));
            }
            proc::HELPERS.lock().retain(|p| *p != pid);
            let _ = to.send(Heard::Gone);
        });
        Ok(Page { line, child, pid, port, wall, awake: None })
    }

    fn put(&self, v: Value) {
        self.line.news.lock().push_back(v);
        self.line.some.notify_all();
    }

    pub fn tell(&self, v: &Value) {
        self.put(json!({ "tell": v }));
    }

    pub fn show(&self) {
        self.put(json!({ "show": true }));
    }

    /// One of its windows, once they are on screen (those behind the windows are none for KWin).
    pub fn window(&self) -> Option<isize> {
        desk::windows().into_iter().find(|(_, w)| w.pid == self.pid).map(|w| w.0)
    }

    /// A program cannot choose its screens on Wayland: KWin opens all the windows on one. Those too many there are sent
    /// to the screens that have none; the one with the keyboard stays. True once each screen has its own.
    pub fn spread(&self) -> bool {
        let screens = desk::monitors();
        let mut own: Vec<_> = desk::windows().into_iter().filter(|(_, w)| w.pid == self.pid).collect();
        if own.len() < screens.len() {
            return false;
        }
        own.sort_by_key(|(_, w)| !w.active);
        let (mut empty, mut spare) = (Vec::new(), own);
        for s in &screens {
            let on = |w: &desk::Window| {
                let (x, y) = ((w.rect.left + w.rect.right) / 2, (w.rect.top + w.rect.bottom) / 2);
                (s.rect.left..s.rect.right).contains(&x) && (s.rect.top..s.rect.bottom).contains(&y)
            };
            match spare.iter().position(|(_, w)| on(w)) {
                Some(i) => drop(spare.remove(i)),
                None => empty.push(s.id),
            }
        }
        for (screen, (id, _)) in empty.iter().zip(&spare) {
            desk::ask(desk::Op::Screen(*id, *screen));
        }
        empty.is_empty()
    }

    /// The screen does not go to sleep while a video plays.
    pub fn keep_awake(&mut self, on: bool) {
        use lucent_core::win32::bus;
        const AT: bus::At = ("org.freedesktop.ScreenSaver", "/org/freedesktop/ScreenSaver", "org.freedesktop.ScreenSaver");
        match (on, self.awake) {
            (true, None) => self.awake = bus::ask(bus::session(), AT, "Inhibit", &("Lucent Obsidian", "Lucent Stage")).ok(),
            (false, Some(cookie)) => {
                let _ = bus::call(bus::session(), AT, "UnInhibit", &(cookie,));
                self.awake = None;
            }
            _ => {}
        }
    }
}

impl Drop for Page {
    fn drop(&mut self) {
        self.keep_awake(false);
        let wall = self.wall;
        if !wall {
            PLAYER.store(0, Ordering::SeqCst);
        }
        WAYS.lock().retain(|w| w.0 != wall);
        // Told so, it leaves by itself, its files written; made to otherwise.
        hang_up(&self.line, self.port);
        for _ in 0..40 {
            if !matches!(self.child.lock().try_wait(), Ok(None)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = self.child.lock().kill();
    }
}

fn hang_up(line: &Line, port: u16) {
    line.over.store(true, Ordering::SeqCst);
    let _guard = line.news.lock();
    line.some.notify_all();
    // Wakes the thread that waits for a call.
    let _ = TcpStream::connect(("127.0.0.1", port));
}

/// The screen that gets the keyboard: the one the pointer is on (the wallpaper: the main one).
fn screen(wall: bool) -> Option<desk::Monitor> {
    let all = desk::monitors();
    let at = crate::overlay::cursor().filter(|_| !wall);
    let on = at.and_then(|(x, y)| all.iter().find(|m| (m.rect.left..m.rect.right).contains(&x) && (m.rect.top..m.rect.bottom).contains(&y)));
    on.or_else(|| all.iter().find(|m| m.primary)).or(all.first()).cloned()
}

/// Nobody else on this PC reads the secret word.
fn write_private(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let _ = std::fs::remove_file(path);
    std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)?.write_all(text.as_bytes())
}

fn serve(listener: TcpListener, key: &str, html: &str, line: &Arc<Line>, to: &Sender<Heard>) {
    for stream in listener.incoming().flatten() {
        if line.over.load(Ordering::SeqCst) {
            return;
        }
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let Some((path, body)) = request(&stream) else { continue };
        match path.strip_prefix(&format!("/{key}/")) {
            Some("page") => answer(&stream, "200 OK", html),
            Some("say") => {
                let _ = to.send(Heard::Said(body));
                answer(&stream, "200 OK", "");
            }
            Some("next") => {
                let line = line.clone();
                let _ = std::thread::Builder::new().name("lucent-stage-news".into()).spawn(move || {
                    let mut news = line.news.lock();
                    if news.is_empty() && !line.over.load(Ordering::SeqCst) {
                        line.some.wait_for(&mut news, HOLD);
                    }
                    if line.over.load(Ordering::SeqCst) {
                        return answer(&stream, "410 Gone", "");
                    }
                    let all: Vec<Value> = news.drain(..).collect();
                    drop(news);
                    answer(&stream, "200 OK", &Value::Array(all).to_string());
                });
            }
            _ => answer(&stream, "404 Not Found", ""),
        }
    }
}

/// The path and the body of a call.
fn request(stream: &TcpStream) -> Option<(String, String)> {
    let mut r = BufReader::new(stream).take(1 << 20);
    let mut first = String::new();
    r.read_line(&mut first).ok()?;
    let mut length = 0usize;
    loop {
        let mut l = String::new();
        if r.read_line(&mut l).ok()? == 0 || l.trim().is_empty() {
            break;
        }
        if let Some((k, v)) = l.split_once(':').filter(|(k, _)| k.eq_ignore_ascii_case("content-length")) {
            let _ = k;
            length = v.trim().parse().ok()?;
        }
    }
    let mut body = vec![0u8; length.min(1 << 20)];
    r.read_exact(&mut body).ok()?;
    Some((first.split_whitespace().nth(1)?.to_string(), String::from_utf8(body).ok()?))
}

fn answer(mut stream: &TcpStream, status: &str, body: &str) {
    let _ = write!(stream, "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_secret_word_is_answered() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, rx) = std::sync::mpsc::channel();
        let line = Arc::new(Line::default());
        let served = line.clone();
        let t = std::thread::spawn(move || serve(listener, "word", "<p>é</p>", &served, &tx));
        let ask = |what: &str| {
            let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
            s.write_all(what.as_bytes()).unwrap();
            let mut out = String::new();
            s.read_to_string(&mut out).unwrap();
            out
        };
        assert!(ask("GET /other/page HTTP/1.1\r\n\r\n").starts_with("HTTP/1.1 404"));
        assert!(ask("GET /word/page HTTP/1.1\r\n\r\n").ends_with("<p>é</p>"));
        ask("POST /word/say HTTP/1.1\r\nContent-Length: 6\r\n\r\ntoggle");
        assert!(matches!(rx.recv().unwrap(), Heard::Said(s) if s == "toggle"));
        line.news.lock().push_back(json!({ "tell": 1 }));
        assert!(ask("GET /word/next HTTP/1.1\r\n\r\n").ends_with(r#"[{"tell":1}]"#));
        hang_up(&line, port);
        t.join().unwrap();
    }
}
