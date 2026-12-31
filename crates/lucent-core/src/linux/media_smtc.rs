//! What plays, from the players themselves (MPRIS over D-Bus): the one to show, its cover, and its buttons.
//! The choice between several players is `win32/media_smtc.rs`'s.

use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use once_cell::sync::OnceCell;
use serde::Serialize;
use zbus::zvariant::{OwnedValue, Value};

use super::{bus, liner};
use crate::events::Sink;

const CROSSFADE_HOLD: Duration = Duration::from_secs(6);
const COVER_REFRESH: Duration = Duration::from_secs(4);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaCommand {
    TogglePlayPause,
    Pause,
    Play,
    Next,
    Previous,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Status {
    Playing,
    Paused,
    Stopped,
    Closed,
    Opened,
    Changing,
    #[default]
    Unknown,
}

impl Status {
    pub fn name(self) -> &'static str {
        match self {
            Status::Playing => "Playing",
            Status::Paused => "Paused",
            Status::Stopped => "Stopped",
            Status::Closed => "Closed",
            Status::Opened => "Opened",
            Status::Changing => "Changing",
            Status::Unknown => "Unknown",
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct MediaState {
    pub available: bool,
    pub title: String,
    pub artist: String,
    pub album: String,
    /// "Playing" | "Paused" | "Stopped" | "Closed" | "Opened" | "Changing" | "Unknown"
    pub status: String,
    pub source_app: String,
    /// The source is the Liner desktop player (drives the badge and artwork click).
    pub is_liner: bool,
    pub thumbnail: Option<String>,
    pub can_next: bool,
    pub can_previous: bool,
    /// Seek bar: track length and position at `position_at` (Unix ms); 0 when the player reports no timeline.
    pub duration_ms: i64,
    pub position_ms: i64,
    pub position_at: i64,
    pub can_seek: bool,
    /// Shuffle on / off and repeat (0 off, 1 the track, 2 the list); None = the player has no such switch.
    pub shuffle: Option<bool>,
    pub repeat: Option<i32>,
    /// In the likes of the player (`like`); None = it shows no like button.
    pub liked: Option<bool>,
}

struct Request {
    command: MediaCommand,
    reply: Sender<Result<(), String>>,
}

enum Msg {
    Command(Request),
    Wake,
    Timeline,
}

static SENDER: OnceCell<parking_lot::Mutex<Sender<Msg>>> = OnceCell::new();
static LATEST: OnceCell<parking_lot::Mutex<MediaState>> = OnceCell::new();
pub fn latest() -> MediaState {
    LATEST.get().map(|m| m.lock().clone()).unwrap_or_default()
}

pub fn send(command: MediaCommand) -> Result<(), String> {
    let sender = SENDER.get().ok_or("media service not running")?.lock().clone();
    let (tx, rx) = mpsc::channel();
    sender.send(Msg::Command(Request { command, reply: tx })).map_err(|e| e.to_string())?;
    rx.recv_timeout(Duration::from_secs(5)).map_err(|_| "media command timed out".to_string())?
}

/// Lower is better. What plays comes before what is paused; Liner first within each.
pub fn session_rank(aumid: &str, status: Status) -> u8 {
    match (liner::is_liner_aumid(aumid), status) {
        (true, Status::Playing) => 0,
        (false, Status::Playing) => 1,
        (true, Status::Paused) => 2,
        (false, Status::Paused) => 3,
        (true, _) => 4,
        (false, _) => 5,
    }
}

#[derive(Debug, Clone)]
pub struct Candidate {
    pub aumid: String,
    pub status: Status,
    /// This is the session Windows itself reports as current (tie-breaker within a rank).
    pub is_current: bool,
    /// It names a track. A player without one would leave the widget empty, so it comes after those that do.
    pub titled: bool,
    /// The player heard last (`Heard::holds`).
    pub heard: bool,
}

/// The player heard last, and when it was last seen playing.
struct Heard {
    aumid: String,
    at: Instant,
}

static HEARD: parking_lot::Mutex<Option<Heard>> = parking_lot::Mutex::new(None);
/// A paused browser keeps its place this long (its music may go on), then a music app comes first again.
const BROWSER_HOLD: Duration = Duration::from_secs(60);
impl Heard {
    /// Still the one to show, though it does not play? Between two songs a player may say it stopped.
    fn holds(&self, aumid: &str, status: Status, now: Instant) -> bool {
        let since = now.saturating_duration_since(self.at);
        self.aumid == aumid && (!is_browser(aumid) || since < BROWSER_HOLD) && (!matches!(status, Status::Stopped | Status::Closed) || since < CROSSFADE_HOLD)
    }
}

/// A browser's own session; a site installed as an app (YouTube Music) is a player like another.
fn is_browser(aumid: &str) -> bool {
    let key = super::meter::exe_key(aumid);
    // Firefox signs with a number; a WebView2 app (Kernl) is no browser.
    let named = ["chrome", "msedge", "brave", "firefox", "308046b0af4a39cb", "opera", "vivaldi", "chromium"].iter().any(|b| key.starts_with(b));
    (named || key == "arc" || key == "zen") && !key.starts_with("msedgewebview2") && !key.contains("_crx_")
}

/// Lucent Stage opens: a paused video in a browser gives way to the music app, which its play button then starts.
pub fn music_first() {
    HEARD.lock().take_if(|h| is_browser(&h.aumid));
    if let Some(sender) = SENDER.get() {
        let _ = sender.lock().send(Msg::Wake);
    }
}

/// Index of the session to present, or `None` when there are no sessions.
pub fn pick_session(candidates: &[Candidate]) -> Option<usize> {
    candidates
        .iter()
        .enumerate()
        .min_by_key(|(index, c)| (!c.titled, c.status != Status::Playing, !c.heard, session_rank(&c.aumid, c.status), is_browser(&c.aumid), !c.is_current, *index))
        .map(|(index, _)| index)
}

/// Largest cover read from a media session.
const MAX_COVER_BYTES: usize = 8 * 1024 * 1024;
/// Image type from the first bytes: players often leave the stream's content type empty or wrong.
pub fn image_mime(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [0x89, b'P', b'N', b'G', ..] => Some("image/png"),
        [0xFF, 0xD8, 0xFF, ..] => Some("image/jpeg"),
        [b'G', b'I', b'F', b'8', ..] => Some("image/gif"),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Some("image/webp"),
        [b'B', b'M', ..] => Some("image/bmp"),
        _ => None,
    }
}

struct Cover {
    source: String,
    key: String,
    data: Option<String>,
    /// Re-read until this instant even when `data` is set (title often precedes the cover).
    refresh_until: Instant,
    /// Previous track's cover, shown until the new one arrives or the hold expires.
    carried: Option<(String, Instant)>,
}

struct HeldMetadata {
    source: String,
    title: String,
    artist: String,
    album: String,
    duration_ms: i64,
    at: Instant,
}

/// Whether a player that says no title any more still has the song `h`: some (Kernl) take it back on pause.
fn still(h: &HeldMetadata, state: &MediaState) -> bool {
    h.source == state.source_app && (state.status != "Playing" || h.at.elapsed() < CROSSFADE_HOLD || h.duration_ms > 0 && h.duration_ms == state.duration_ms)
}

/// `media:state` payload: the state, its cover left out when `cover_kept`.
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct MediaEvent<'a> {
    #[serde(flatten)]
    state: &'a MediaState,
    cover_kept: bool,
}

/// A player: its name on the bus, without the prefix (`spotify`, `firefox.instance_1_23`).
#[derive(Clone, Debug, PartialEq)]
pub struct Session {
    name: String,
    /// `spotify`, what the rest of Lucent knows it by.
    pub source: String,
}

const PREFIX: &str = "org.mpris.MediaPlayer2.";
const PATH: &str = "/org/mpris/MediaPlayer2";
const PLAYER: &str = "org.mpris.MediaPlayer2.Player";

/// `firefox.instance_1_23` -> `firefox`. Pure.
fn source_of(name: &str) -> String {
    let cut = name.split(".instance").next().unwrap_or(name);
    cut.to_string()
}

/// Every player on the bus.
pub fn sessions() -> Vec<Session> {
    let names: Vec<String> = bus::names().into_iter().filter_map(|n| n.strip_prefix(PREFIX).map(String::from)).collect();
    names.iter()
        // playerctld repeats the others; Plasma's browser add-on speaks for a browser that is there itself.
        .filter(|n| *n != "playerctld")
        .map(|n| Session { source: source_of(n), name: n.clone() })
        .collect()
}

pub fn session_aumid(s: &Session) -> String {
    s.source.clone()
}

/// What a player can do and does.
#[derive(Clone, Debug, Default)]
pub struct Playback {
    pub status: Status,
    pub toggle: bool,
    pub play: bool,
    pub pause: bool,
    pub next: bool,
    pub previous: bool,
    seek: bool,
    shuffle: Option<bool>,
    repeat: Option<i32>,
}

type Props = HashMap<String, OwnedValue>;

fn props(s: &Session) -> Option<Props> {
    bus::all(bus::session(), (&format!("{PREFIX}{}", s.name), PATH, PLAYER)).ok()
}

fn text(p: &Props, k: &str) -> String {
    p.get(k).and_then(|v| <&str>::try_from(v).ok()).unwrap_or_default().to_string()
}

fn playback_of(p: &Props) -> Playback {
    let yes = |k: &str| p.get(k).and_then(|v| bool::try_from(v).ok()).unwrap_or(false);
    let control = p.get("CanControl").is_none_or(|v| bool::try_from(v).unwrap_or(true));
    Playback {
        status: match text(p, "PlaybackStatus").as_str() {
            "Playing" => Status::Playing,
            "Paused" => Status::Paused,
            "Stopped" => Status::Stopped,
            _ => Status::Unknown,
        },
        toggle: control && (yes("CanPause") || yes("CanPlay")),
        play: control && yes("CanPlay"),
        pause: control && yes("CanPause"),
        next: control && yes("CanGoNext"),
        previous: control && yes("CanGoPrevious"),
        seek: control && yes("CanSeek"),
        shuffle: p.get("Shuffle").and_then(|v| bool::try_from(v).ok()),
        // As Windows numbers them: off, the track, the list.
        repeat: p.contains_key("LoopStatus").then(|| match text(p, "LoopStatus").as_str() {
            "Track" => 1,
            "Playlist" => 2,
            _ => 0,
        }),
    }
}

pub fn playback(s: &Session) -> Option<Playback> {
    props(s).map(|p| playback_of(&p))
}

/// What a player says of its track.
#[derive(Default, Debug)]
struct Track {
    id: String,
    title: String,
    artist: String,
    album: String,
    art: String,
    length_us: i64,
}

fn track(p: &Props) -> Track {
    let Some(m) = p.get("Metadata").and_then(|m| Props::try_from(m.clone()).ok()) else { return Track::default() };
    let number = |k: &str| m.get(k).and_then(|v| i64::try_from(v).ok().or_else(|| u64::try_from(v).ok().map(|n| n as i64)).or_else(|| f64::try_from(v).ok().map(|n| n as i64))).unwrap_or(0);
    let artist = m.get("xesam:artist").and_then(|v| Vec::<String>::try_from(v.clone()).ok()).map(|a| a.join(", ")).unwrap_or_else(|| text(&m, "xesam:artist"));
    let id = m.get("mpris:trackid").map(|v| match &**v {
        Value::ObjectPath(p) => p.to_string(),
        Value::Str(s) => s.to_string(),
        _ => String::new(),
    });
    Track { id: id.unwrap_or_default(), title: text(&m, "xesam:title"), artist, album: text(&m, "xesam:album"), art: text(&m, "mpris:artUrl"), length_us: number("mpris:length") }
}

/// The cover as a data URL. A web address is fetched once, off this thread, and there at the next look.
fn cover(url: &str) -> Option<String> {
    static WEB: parking_lot::Mutex<Vec<(String, Option<Vec<u8>>)>> = parking_lot::Mutex::new(Vec::new());
    let bytes = if let Some(path) = super::recent::from_uri(url) {
        std::fs::metadata(&path).ok().filter(|m| m.len() <= MAX_COVER_BYTES as u64)?;
        std::fs::read(path).ok()?
    } else if url.starts_with("data:") {
        return Some(url.to_string());
    } else if url.starts_with("https://") || url.starts_with("http://") {
        let mut web = WEB.lock();
        match web.iter().find(|w| w.0 == url) {
            Some(w) => w.1.clone()?,
            None => {
                if web.len() >= 8 {
                    web.remove(0);
                }
                web.push((url.to_string(), None));
                let url = url.to_string();
                std::thread::spawn(move || {
                    let get = async {
                        let r = reqwest::Client::builder().timeout(Duration::from_secs(10)).build().ok()?.get(&url).send().await.ok()?.error_for_status().ok()?;
                        r.bytes().await.ok().filter(|b| b.len() <= MAX_COVER_BYTES as usize).map(|b| b.to_vec())
                    };
                    let bytes = tokio::runtime::Builder::new_current_thread().enable_all().build().ok().and_then(|rt| rt.block_on(get));
                    if let Some(w) = WEB.lock().iter_mut().find(|w| w.0 == url) {
                        w.1 = bytes;
                    }
                    wake();
                });
                return None;
            }
        }
    } else {
        return None;
    };
    image_mime(&bytes).map(|m| format!("data:{m};base64,{}", STANDARD.encode(bytes)))
}

fn wake() {
    if let Some(s) = SENDER.get() {
        let _ = s.lock().send(Msg::Timeline);
    }
}

struct Seen {
    session: Session,
    props: Props,
    track: Track,
    playback: Playback,
}

fn look() -> Vec<Seen> {
    let mut all: Vec<Seen> = sessions().into_iter().filter_map(|s| props(&s).map(|p| Seen { track: track(&p), playback: playback_of(&p), props: p, session: s })).collect();
    // Plasma's browser add-on names the site, the browser itself often does not: one of the two.
    if all.iter().any(|s| s.session.source == "plasma-browser-integration" && !s.track.title.is_empty()) {
        all.retain(|s| s.session.source == "plasma-browser-integration" || !is_browser(&s.session.source));
    }
    all
}

fn choose(all: &mut Vec<Seen>) -> Option<Seen> {
    let several = all.len() > 1;
    let shown = latest();
    let mut last = HEARD.lock();
    let now = Instant::now();
    let candidates: Vec<Candidate> = all
        .iter()
        .map(|s| {
            let (aumid, status) = (s.session.source.clone(), s.playback.status);
            let titled = !several || !shown.title.is_empty() && shown.source_app == aumid || !s.track.title.trim().is_empty();
            let heard = status != Status::Playing && last.as_ref().is_some_and(|h| h.holds(&aumid, status, now));
            Candidate { status, is_current: false, titled, heard, aumid }
        })
        .collect();
    let i = pick_session(&candidates)?;
    if candidates[i].status == Status::Playing {
        *last = Some(Heard { aumid: candidates[i].aumid.clone(), at: now });
    }
    Some(all.swap_remove(i))
}

/// What the bus lists, for the diagnostic file: the player, its state and whether it names a track (never the title).
pub fn players() -> serde_json::Value {
    look().iter().map(|s| serde_json::json!({ "app": s.session.source, "status": s.playback.status.name(), "title": if s.track.title.is_empty() { "empty" } else { "yes" } })).collect::<Vec<_>>().into()
}

fn call(s: &Session, method: &str) -> bool {
    bus::call(bus::session(), (&format!("{PREFIX}{}", s.name), PATH, PLAYER), method, &()).is_ok()
}

pub fn try_transport(s: &Session, command: MediaCommand) -> bool {
    call(
        s,
        match command {
            MediaCommand::TogglePlayPause => "PlayPause",
            MediaCommand::Pause => "Pause",
            MediaCommand::Play => "Play",
            MediaCommand::Next => "Next",
            MediaCommand::Previous => "Previous",
        },
    )
}

/// Shows the window of the player `key` (a player in the tray).
pub(super) fn raise(key: &str) -> Result<(), String> {
    match sessions().into_iter().find(|s| super::meter::same_app(&s.source.to_lowercase(), key) || super::meter::same_app(key, &s.source.to_lowercase())) {
        Some(s) => bus::call(bus::session(), (&format!("{PREFIX}{}", s.name), PATH, "org.mpris.MediaPlayer2"), "Raise", &()).map(drop),
        None => Ok(()),
    }
}

/// Play the player that is there, though nothing is shown.
pub fn press_play_key() -> Result<(), String> {
    match choose(&mut look()) {
        Some(s) if s.playback.status == Status::Playing || call(&s.session, "Play") => Ok(()),
        _ => Err("nothing is playing".into()),
    }
}

pub fn seek(position_ms: i64) -> Result<(), String> {
    let s = choose(&mut look()).ok_or("nothing is playing")?;
    let name = format!("{PREFIX}{}", s.session.name);
    let to = position_ms.max(0) * 1000;
    let id = zbus::zvariant::ObjectPath::try_from(s.track.id.as_str());
    let set = id.map_err(|e| e.to_string()).and_then(|id| bus::call(bus::session(), (&name, PATH, PLAYER), "SetPosition", &(id, to)));
    set.or_else(|_| {
        let now: i64 = bus::get(bus::session(), (&name, PATH, PLAYER), "Position").unwrap_or(0);
        bus::call(bus::session(), (&name, PATH, PLAYER), "Seek", &(to - now,))
    })
    .map(|_| wake())
    .map_err(|_| "the media app does not support seeking".into())
}

pub fn switch(shuffle: bool) -> Result<(), String> {
    let s = choose(&mut look()).ok_or("nothing is playing")?;
    let name = format!("{PREFIX}{}", s.session.name);
    let (prop, v) = if shuffle {
        ("Shuffle", Value::from(!s.playback.shuffle.unwrap_or(false)))
    } else {
        ("LoopStatus", Value::from(match s.playback.repeat.unwrap_or(0) {
            0 => "Playlist",
            2 => "Track",
            _ => "None",
        }))
    };
    bus::set(bus::session(), (&name, PATH, PLAYER), prop, v).map(|_| wake()).map_err(|_| "the media app rejected the command".into())
}

#[derive(Default)]
struct Poller {
    cover: Option<Cover>,
    held: Option<HeldMetadata>,
}

impl Poller {
    fn cover_for(&mut self, art: &str, state: &MediaState) -> Option<String> {
        let now = Instant::now();
        let key = format!("{}|{}|{}|{}", state.source_app, state.title, state.artist, state.album);
        if self.cover.as_ref().is_none_or(|c| c.key != key) {
            // The outgoing cover stays on screen until the incoming one is there.
            let carried = self.cover.take().filter(|p| p.source == state.source_app).and_then(|p| p.data.or(p.carried.filter(|(_, until)| *until > now).map(|(data, _)| data))).map(|data| (data, now + CROSSFADE_HOLD));
            self.cover = Some(Cover { source: state.source_app.clone(), key, data: None, refresh_until: now + COVER_REFRESH, carried });
        }
        let c = self.cover.as_mut()?;
        if c.data.is_none() || now < c.refresh_until {
            if let Some(fresh) = cover(art) {
                let stale = c.carried.as_ref().is_some_and(|(old, _)| *old == fresh) && now < c.refresh_until;
                if !stale {
                    c.data = Some(fresh);
                    c.carried = None;
                }
            }
        }
        c.data.clone().or_else(|| c.carried.as_ref().filter(|(_, until)| *until > now).map(|(data, _)| data.clone()))
    }

    fn snapshot(&mut self) -> MediaState {
        let mut all = look();
        let Some(s) = choose(&mut all) else {
            self.cover = None;
            return MediaState::default();
        };
        let (p, t) = (&s.playback, &s.track);
        // Some players leave the bus between two songs: the last picture stays meanwhile, not a paused video.
        if p.status != Status::Playing {
            let shown = latest();
            let gone = |h: &Heard| h.aumid != s.session.source && h.aumid == shown.source_app && h.at.elapsed() < CROSSFADE_HOLD && !all.iter().any(|o| o.session.source == h.aumid);
            if HEARD.lock().as_ref().is_some_and(gone) {
                return shown;
            }
        }
        let position = s.props.get("Position").and_then(|v| i64::try_from(v).ok()).unwrap_or(0);
        let duration_ms = (t.length_us / 1000).max(0);
        let mut state = MediaState {
            available: true,
            is_liner: liner::is_liner_aumid(&s.session.source),
            source_app: s.session.source.clone(),
            title: t.title.clone(),
            artist: t.artist.clone(),
            album: t.album.clone(),
            status: p.status.name().to_string(),
            can_next: p.next,
            can_previous: p.previous,
            can_seek: p.seek && duration_ms > 0,
            shuffle: p.shuffle,
            repeat: p.repeat,
            duration_ms,
            position_ms: if duration_ms > 0 { (position / 1000).clamp(0, duration_ms) } else { 0 },
            position_at: chrono::Utc::now().timestamp_millis(),
            ..Default::default()
        };
        if !state.title.trim().is_empty() {
            self.held = Some(HeldMetadata { source: state.source_app.clone(), title: state.title.clone(), artist: state.artist.clone(), album: state.album.clone(), duration_ms, at: Instant::now() });
        } else if let Some(h) = self.held.as_ref().filter(|h| still(h, &state)) {
            (state.title, state.artist, state.album) = (h.title.clone(), h.artist.clone(), h.album.clone());
        }
        state.thumbnail = self.cover_for(&t.art, &state);
        state
    }
}

/// The same moment of the same song: only the clock moved. Pure.
fn same(a: &MediaState, b: &MediaState) -> bool {
    let expected = if a.status == "Playing" { a.position_ms + (b.position_at - a.position_at) } else { a.position_ms };
    let plain = |s: &MediaState| MediaState { position_ms: 0, position_at: 0, ..s.clone() };
    // Within 1.5 s: players round their position. At the end of a song it stands still.
    ((expected - b.position_ms).abs() < 1500 || b.duration_ms > 0 && expected > b.duration_ms) && plain(a) == plain(b)
}

fn run(app: Sink, rx: Receiver<Msg>) {
    let mut last: Option<MediaState> = None;
    let mut poller = Poller::default();
    let mut quick = false;
    loop {
        let mut state = poller.snapshot();
        state.liked = super::like::of(&state);
        if !last.as_ref().is_some_and(|l| same(l, &state)) {
            *LATEST.get_or_init(Default::default).lock() = state.clone();
            super::like::now(&state);
            // An unchanged cover stays out of the event: it is large.
            let cover_kept = state.thumbnail.is_some() && last.as_ref().is_some_and(|l| l.thumbnail == state.thumbnail);
            let cover = if cover_kept { state.thumbnail.take() } else { None };
            app.emit("media:state", serde_json::to_value(MediaEvent { state: &state, cover_kept }).unwrap_or_default());
            state.thumbnail = state.thumbnail.take().or(cover);
            last = Some(state);
        }
        let mut controls = false;
        let mut handle = |msg: Msg, quick: &mut bool| match msg {
            Msg::Command(r) => {
                let done = choose(&mut look()).ok_or_else(|| "nothing is playing".to_string()).and_then(|s| if try_transport(&s.session, r.command) { Ok(()) } else { Err("the media app rejected the command".into()) });
                *quick |= done.is_ok();
                let _ = r.reply.send(done);
            }
            Msg::Wake => controls = true,
            Msg::Timeline => {}
        };
        let wait = Duration::from_millis(if std::mem::take(&mut quick) { 120 } else { 1000 });
        match rx.recv_timeout(wait) {
            Ok(m) => {
                handle(m, &mut quick);
                // A player tells its changes one by one.
                std::thread::sleep(Duration::from_millis(30));
                while let Ok(m) = rx.try_recv() {
                    handle(m, &mut quick);
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        if controls {
            app.emit("media:controls", serde_json::Value::Null);
        }
    }
}

pub fn start(app: Sink) {
    let (tx, rx) = mpsc::channel::<Msg>();
    let wake = parking_lot::Mutex::new(tx.clone());
    if SENDER.set(parking_lot::Mutex::new(tx)).is_err() {
        return;
    }
    let rules = [
        "type='signal',interface='org.freedesktop.DBus.Properties',member='PropertiesChanged',path='/org/mpris/MediaPlayer2'",
        "type='signal',interface='org.mpris.MediaPlayer2.Player',member='Seeked'",
        "type='signal',sender='org.freedesktop.DBus',member='NameOwnerChanged',arg0namespace='org.mpris.MediaPlayer2'",
    ];
    bus::listen("lucent-mpris", false, &rules, move |_| drop(wake.lock().send(Msg::Wake)));
    if let Err(err) = std::thread::Builder::new().name("lucent-media".into()).spawn(move || run(app, rx)) {
        super::exit_log(&format!("[lucent] spawn media thread failed: {err}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_running_clock_is_no_news() {
        let a = MediaState { status: "Playing".into(), title: "x".into(), duration_ms: 100_000, position_ms: 1000, position_at: 5000, ..Default::default() };
        assert!(same(&a, &MediaState { position_ms: 3100, position_at: 7000, ..a.clone() }));
        assert!(!same(&a, &MediaState { position_ms: 50_000, position_at: 7000, ..a.clone() }));
        assert!(!same(&a, &MediaState { title: "y".into(), ..a.clone() }));
        assert_eq!(source_of("firefox.instance_1_2"), "firefox");
    }
}
