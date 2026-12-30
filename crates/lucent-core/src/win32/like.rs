//! « Like » for the playing song. Windows' media session has no such thing, so the player's own like button is read and
//! pressed through UI Automation, like a screen reader does: no account to link. A button is known by its exact name.
//!
//! Known: Kernl, YouTube Music and YouTube (the tab in front of a browser window), Spotify (app and web).

use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use once_cell::sync::OnceCell;
use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::{
    CUIAutomation8, IUIAutomation, IUIAutomation2, IUIAutomationElement, IUIAutomationInvokePattern, IUIAutomationTogglePattern, ToggleState_On, TreeScope_Descendants, UIA_BoundingRectanglePropertyId,
    UIA_ButtonControlTypeId, UIA_ControlTypePropertyId, UIA_DocumentControlTypeId, UIA_InvokePatternId, UIA_NamePropertyId, UIA_TogglePatternId,
};
use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GetWindowRect, IsIconic, IsWindowVisible};
use windows::core::{BOOL, Interface};

use super::apps_enum::{process_image_path, window_pid, window_title};
use super::media_smtc::MediaState;
use crate::providers::queue;

/// The song a like is about: title, artist, player.
type Song = (String, String, String);

enum Msg {
    /// What plays now, and whether it plays.
    Now(Song, bool),
    Press(Sender<Result<bool, String>>),
}

static SENDER: OnceCell<parking_lot::Mutex<Sender<Msg>>> = OnceCell::new();
static LIKED: parking_lot::Mutex<Option<(Song, bool)>> = parking_lot::Mutex::new(None);

/// While it plays, a like made in the player itself shows this soon.
const LOOK: Duration = Duration::from_secs(2);
/// A new song: looked for this long after its title, then again (pages settle slowly), then every `AGAIN` while it
/// plays: its tab may come in front, its window may open.
const TRIES: [Duration; 3] = [Duration::from_millis(700), Duration::from_secs(3), Duration::from_secs(8)];
const AGAIN: Duration = Duration::from_secs(10);

fn song(m: &MediaState) -> Song {
    (m.title.clone(), m.artist.clone(), m.source_app.clone())
}

/// Whether the song of `m` is liked; None: its player shows no like button.
pub fn of(m: &MediaState) -> Option<bool> {
    LIKED.lock().as_ref().filter(|(s, _)| *s == song(m)).map(|l| l.1)
}

/// Another song, or another status.
pub fn now(m: &MediaState) {
    if let Some(tx) = SENDER.get() {
        let _ = tx.lock().send(Msg::Now(song(m), m.status == "Playing"));
    }
}

/// Like the playing song, or take the like back. Ok(false): only the player can take it back (Spotify asks from which list).
pub fn press() -> Result<bool, String> {
    let sender = SENDER.get().ok_or("media service not running")?.lock().clone();
    let (tx, rx) = mpsc::channel();
    sender.send(Msg::Press(tx)).map_err(|e| e.to_string())?;
    rx.recv_timeout(Duration::from_secs(10)).map_err(|_| "the player did not answer".to_string())?
}

/// `changed`: the media state is to be read again.
pub fn start(changed: impl Fn() + Send + 'static) {
    let (tx, rx) = mpsc::channel();
    if SENDER.set(parking_lot::Mutex::new(tx)).is_err() {
        return;
    }
    let run = move || {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let Ok(uia) = automation() else { return };
        let (mut at, mut playing) = (Song::default(), false);
        let mut button: Option<Button> = None;
        let mut asked: Option<(bool, bool)> = None;
        let mut tries = 0;
        let mut next: Option<Instant> = None;
        loop {
            let msg = match next {
                Some(t) => rx.recv_timeout(t.saturating_duration_since(Instant::now())),
                None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            match msg {
                Ok(Msg::Now(to, plays)) => {
                    if to != at {
                        (at, tries, asked) = (to, 0, None);
                        next = (!at.0.is_empty()).then(|| Instant::now() + TRIES[0]);
                    } else if plays && !playing && next.is_none() {
                        next = Some(Instant::now());
                    }
                    playing = plays;
                }
                Ok(Msg::Press(reply)) => {
                    let done = read(&uia, &at, &mut button).ok_or_else(|| "this player has no like button".to_string()).and_then(|(b, says)| b.press(settled(says, &mut asked, b.minimized())).map(|to| (says, to)));
                    if let Ok((says, Some(to))) = &done {
                        asked = Some((*says, *to));
                        publish(&at, Some(*to), &changed);
                        next = Some(Instant::now() + LOOK);
                    }
                    let _ = reply.send(done.map(|(_, to)| to.is_some()));
                }
                Err(RecvTimeoutError::Timeout) => {
                    let liked = read(&uia, &at, &mut button).map(|(b, says)| settled(says, &mut asked, b.minimized()));
                    publish(&at, liked, &changed);
                    next = if liked.is_some() {
                        tries = 0;
                        playing.then(|| Instant::now() + LOOK)
                    } else {
                        tries += 1;
                        TRIES.get(tries).copied().or(playing.then_some(AGAIN)).map(|d| Instant::now() + d)
                    };
                }
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    };
    if let Err(e) = std::thread::Builder::new().name("lucent-like".into()).spawn(run) {
        super::exit_log(&format!("[lucent] spawn like thread failed: {e}"));
    }
}

/// The page of a minimized browser takes the press but stands still until it is seen again: while it says what it said
/// before, `asked` (what it said, what was asked of it) is the truth.
fn settled(says: bool, asked: &mut Option<(bool, bool)>, minimized: bool) -> bool {
    *asked = asked.filter(|a| minimized && a.0 == says);
    asked.map_or(says, |a| a.1)
}

fn publish(at: &Song, liked: Option<bool>, changed: &impl Fn()) {
    let new = liked.map(|l| (at.clone(), l));
    let mut old = LIKED.lock();
    if *old != new {
        *old = new;
        drop(old);
        changed();
    }
}

fn automation() -> windows::core::Result<IUIAutomation> {
    unsafe {
        let uia: IUIAutomation = CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)?;
        // A hung player does not hold this thread for long.
        if let Ok(u) = uia.cast::<IUIAutomation2>() {
            let _ = u.SetConnectionTimeout(2000);
            let _ = u.SetTransactionTimeout(3000);
        }
        Ok(uia)
    }
}

// ---------------------------------------------------------------------------------------------
// Names (tested)
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    /// A heart or a thumb with a pressed state.
    Like,
    /// The same button of a liked song, for players that rename it.
    Unlike,
    /// YouTube's sentence with its count, for the video of the page.
    Video,
    /// Spotify: « Add to Liked Songs », which becomes « Add to playlist » once liked.
    Add,
    Added,
}

/// YouTube's own names, in the languages of the app (its page's LIKE_LABEL), then Kernl's.
const LIKE: &[&str] = &[
    "Like", "J'aime", "Me gusta", "Mag ich", "Beğen", "أعجبني", "高評価", "Gostei", "Mi piace", "Нравится", "좋아요", "赞", "Podoba mi się", "Liken", "Подобається", "Thích", "Suka", "पसंद करें",
];
const UNLIKE: &[&str] = &["Unlike", "Je n'aime plus"];
/// Digits do not count (`plain`).
const VIDEO: &[&str] = &[
    "like this video along with 1 other people",
    "J'aime cette vidéo, comme 1 autres personnes avant moi",
    "haz clic en Me gusta en este vídeo junto con otras 1 personas",
    "Dieses Video liken (bisher 1 positive Bewertungen)",
    "Diğer 1 kişiyle birlikte bu videoyu beğen",
    "إبداء الإعجاب بهذا الفيديو إضافةً إلى 1 شخصًا آخر",
    "他 1 人もこの動画を高く評価しました",
    "fai clic su Mi piace su questo video come hanno fatto 1 altre persone",
    "다른 사용자 1명과 함께 이 동영상에 좋아요 표시",
    "与另外 1 人一起顶此视频",
    "ten film podoba się mnie i jeszcze 1 osobom",
    "Deze video delen met 1 andere personen",
    "cùng 1 người khác thích video này",
    "suka video ini bersama 1 orang lainnya",
    "इस वीडियो को पसंद करें. इसे 1 और लोगों ने पसंद किया है",
];
/// Spotify's (its own language files; the second French one as the page shows it).
const ADD: &[&str] = &[
    "Add to Liked Songs", "Ajouter aux Titres likés", "Ajouter à la playlist « Titres likés »", "Añadir a Canciones que te gustan", "Zu Lieblingssongs hinzufügen", "Beğenilen Şarkılar'a ekle", "الإضافة إلى \"أغانٍ أعجبتني\"",
    "お気に入りの曲に追加", "Adicionar a Músicas Curtidas", "Aggiungi a Brani che ti piacciono", "Добавить в любимые треки", "좋아요 표시한 곡에 추가", "添加至已点赞的歌曲", "Dodaj do Polubionych utworów",
    "Toevoegen aan nummers die je leuk vindt", "Додати до пісень, що сподобалися", "Thêm vào Bài hát đã thích", "Tambahkan ke Lagu yang Disukai", "अपने लाइक किए गए गानों में जोड़ें",
];
const ADDED: &[&str] = &[
    "Add to playlist", "Ajouter à la playlist", "Añadir a lista", "Zur Playlist hinzufügen", "Çalma listesine ekle", "أضف إلى قائمة أغانٍ", "プレイリストに追加", "Adicionar à playlist", "Aggiungi alla playlist", "Добавить в плейлист",
    "플레이리스트에 추가", "加入歌单", "Dodaj do playlisty", "Toevoegen aan playlist", "Додати до плейліста", "Thêm vào danh sách phát", "Tambahkan ke playlist", "प्लेलिस्ट में जोड़ें",
];

/// Letters only, small: counts, their separators and quotes change from one song to the next.
fn plain(name: &str) -> String {
    name.chars().filter(|c| c.is_alphabetic()).flat_map(char::to_lowercase).collect()
}

/// Whole names only: « I like this » is often one word away from « I dislike this ».
fn kind(name: &str, spotify: bool) -> Option<Kind> {
    static ALL: OnceCell<Vec<(String, Kind)>> = OnceCell::new();
    let all = ALL.get_or_init(|| [(LIKE, Kind::Like), (UNLIKE, Kind::Unlike), (VIDEO, Kind::Video), (ADD, Kind::Add), (ADDED, Kind::Added)].iter().flat_map(|(l, k)| l.iter().map(|n| (plain(n), *k))).collect());
    // A whole page of text is not a button's name.
    let name = (name.len() < 400).then(|| plain(name)).filter(|n| !n.is_empty())?;
    all.iter().find(|(n, k)| *n == name && spotify == matches!(k, Kind::Add | Kind::Added)).map(|a| a.1)
}

/// Which button is the playing song's: the songs of a list have one each, the player's bar is at the foot of the window.
/// `buttons`: kind, top and bottom.
fn pick(buttons: &[(Kind, i32, i32)], window: (i32, i32)) -> Option<usize> {
    if let Some(i) = buttons.iter().position(|b| b.0 == Kind::Video) {
        return Some(i);
    }
    let foot = window.1 - (window.1 - window.0) / 4;
    buttons.iter().enumerate().filter(|(_, b)| b.1 >= foot && b.2 <= window.1 && b.2 > b.1).max_by_key(|(_, b)| b.2).map(|b| b.0)
}

// ---------------------------------------------------------------------------------------------
// The button
// ---------------------------------------------------------------------------------------------

struct Button {
    window: isize,
    spotify: bool,
    element: IUIAutomationElement,
}

impl Button {
    fn minimized(&self) -> bool {
        unsafe { IsIconic(HWND(self.window as *mut _)).as_bool() }
    }

    /// Liked or not, as the button says it now.
    fn liked(&self) -> Option<bool> {
        unsafe {
            let on = || self.element.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId).and_then(|t| t.CurrentToggleState()).ok().map(|s| s == ToggleState_On);
            match kind(&self.element.CurrentName().ok()?.to_string(), self.spotify)? {
                Kind::Like | Kind::Video => on(),
                Kind::Unlike | Kind::Added => Some(true),
                Kind::Add => Some(false),
            }
        }
    }

    /// The new state, or None when the player has to be used for that.
    fn press(&self, liked: bool) -> Result<Option<bool>, String> {
        if self.spotify && liked {
            return Ok(None);
        }
        unsafe {
            match self.element.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId) {
                Ok(t) => t.Toggle(),
                Err(_) => self.element.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId).and_then(|i| i.Invoke()),
            }
        }
        .map_err(|e| e.message())?;
        Ok(Some(!liked))
    }
}

/// The like button of the playing song and its state. The one of the last look serves again while it stands.
fn read<'a>(uia: &IUIAutomation, song: &Song, button: &'a mut Option<Button>) -> Option<(&'a Button, bool)> {
    let windows = windows_of(song);
    let kept = button.take().filter(|b| windows.iter().any(|w| w.0 == b.window)).and_then(|b| b.liked().map(|l| (b, l)));
    let (b, liked) = kept.or_else(|| windows.into_iter().find_map(|(w, spotify)| find(uia, w, spotify)).and_then(|b| b.liked().map(|l| (b, l))))?;
    Some((button.insert(b), liked))
}

fn find(uia: &IUIAutomation, window: isize, spotify: bool) -> Option<Button> {
    let hwnd = HWND(window as *mut _);
    unsafe {
        let root = uia.ElementFromHandle(hwnd).ok()?;
        let mut r = RECT::default();
        GetWindowRect(hwnd, &mut r).ok()?;
        // Minimized, a window is a stub, but its page keeps its size and its buttons their place in it.
        if IsIconic(hwnd).as_bool() {
            let page = uia.CreatePropertyCondition(UIA_ControlTypePropertyId, &VARIANT::from(UIA_DocumentControlTypeId.0)).ok()?;
            r = root.FindFirst(TreeScope_Descendants, &page).ok()?.CurrentBoundingRectangle().ok()?;
        }
        let cache = uia.CreateCacheRequest().ok()?;
        cache.AddProperty(UIA_NamePropertyId).ok()?;
        cache.AddProperty(UIA_BoundingRectanglePropertyId).ok()?;
        let buttons = uia.CreatePropertyCondition(UIA_ControlTypePropertyId, &VARIANT::from(UIA_ButtonControlTypeId.0)).ok()?;
        let all = root.FindAllBuildCache(TreeScope_Descendants, &buttons, &cache).ok()?;
        let (mut found, mut places) = (Vec::new(), Vec::new());
        for i in 0..all.Length().ok()? {
            let Ok(e) = all.GetElement(i) else { continue };
            let Some(k) = e.CachedName().ok().and_then(|n| kind(&n.to_string(), spotify)) else { continue };
            let at = e.CachedBoundingRectangle().unwrap_or_default();
            places.push((k, at.top, at.bottom));
            found.push(e);
        }
        let i = pick(&places, (r.top, r.bottom))?;
        Some(Button { window, spotify, element: found.swap_remove(i) })
    }
}

/// The windows that may show the player of `song`, and whether each is Spotify.
fn windows_of(song: &Song) -> Vec<(isize, bool)> {
    unsafe extern "system" fn each(hwnd: HWND, all: LPARAM) -> BOOL {
        unsafe {
            if IsWindowVisible(hwnd).as_bool() {
                (*(all.0 as *mut Vec<HWND>)).push(hwnd);
            }
        }
        BOOL(1)
    }
    let mut all: Vec<HWND> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut all as *mut _ as isize));
    }
    all.into_iter()
        .filter_map(|w| {
            let title = window_title(w);
            if title.is_empty() {
                return None;
            }
            let exe = process_image_path(window_pid(w))?;
            let exe = exe.rsplit('\\').next()?.to_ascii_lowercase();
            Some((w.0 as isize, shows(song, exe.trim_end_matches(".exe"), &title)?))
        })
        .collect()
}

/// Whether a window of `exe` shows the player of `song`; Some(true): Spotify's.
fn shows(song: &Song, exe: &str, title: &str) -> Option<bool> {
    let source = song.2.to_ascii_lowercase();
    if queue::by_kernl(&MediaState { source_app: song.2.clone(), ..Default::default() }) {
        return (exe == "kernl").then_some(false);
    }
    if source.starts_with("spotify") && !source.contains("spotifast") {
        return (exe == "spotify").then_some(true);
    }
    // A browser: the tab in front, when it is the one that plays. Spotify's web player writes « Song • Artist ».
    (super::screen_time::BROWSERS.contains(&exe) && !song.0.is_empty() && title.contains(&song.0)).then(|| title.contains(&format!("{} • ", song.0)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_like_is_never_taken_for_a_dislike() {
        assert_eq!(kind("J'aime cette vidéo, comme 19\u{202f}605\u{202f}662\u{a0}autres personnes avant moi", false), Some(Kind::Video));
        assert_eq!(kind("like this video along with 19,605,661 other people", false), Some(Kind::Video));
        assert_eq!(kind("Je n'aime plus", false), Some(Kind::Unlike));
        assert_eq!(kind("J’aime", false), Some(Kind::Like), "a curly apostrophe");
        for no in ["Je n'aime pas", "Je n'aime pas cette vidéo", "Dislike", "Dislike this video", "Mag ich nicht", "No me gusta", "Non mi piace", "Не нравится", "Beğenme", "لم يعجبني", "低評価", "싫어요", "不喜欢", "Moins de titres comme ça", "Ajouter à une playlist", "J'aime ce commentaire", "", "123"] {
            assert_eq!(kind(no, false), None, "{no}");
            assert_eq!(kind(no, true), None, "{no}");
        }
        // Spotify's words mean something else in another player.
        assert_eq!((kind("Add to playlist", true), kind("Add to playlist", false)), (Some(Kind::Added), None));
        assert_eq!(kind("Ajouter à la playlist « Titres likés »", true), Some(Kind::Add));
    }

    #[test]
    fn the_playing_song_is_the_one_at_the_foot() {
        let bar = (Kind::Like, 960, 994);
        assert_eq!(pick(&[(Kind::Unlike, 300, 330), bar, (Kind::Like, 3185, 3218)], (0, 1000)), Some(1), "a row of a list, the bar, a row below the window");
        assert_eq!(pick(&[(Kind::Add, 300, 330)], (0, 1000)), None, "another song of the page");
        assert_eq!(pick(&[bar, (Kind::Video, 400, 430)], (0, 1000)), Some(1), "YouTube's video has its own words");
        assert_eq!(pick(&[(Kind::Like, 0, 0)], (0, 1000)), None);
    }

    #[test]
    fn a_page_that_stands_still_does_not_take_the_like_back() {
        let mut asked = Some((false, true));
        assert!(settled(false, &mut asked, true), "minimized: still says what it said");
        asked = Some((false, false));
        assert!(!settled(false, &mut asked, true), "pressed again: taken back");
        asked = Some((false, true));
        assert!(settled(true, &mut asked, true), "it moved: believed again");
        assert!(!settled(false, &mut asked, true));
        asked = Some((false, true));
        assert!(!settled(false, &mut asked, false), "seen: the player is right");
    }

    #[test]
    fn only_the_window_that_plays_is_looked_at() {
        let song = |app: &str| ("Song".to_string(), "Band".to_string(), app.to_string());
        assert_eq!(shows(&song("msedgewebview2.exe"), "kernl", "Kernl"), Some(false));
        assert_eq!(shows(&song("Chrome"), "chrome", "Song | YouTube Music - Google Chrome"), Some(false));
        assert_eq!(shows(&song("Chrome"), "chrome", "Song • Band - Google Chrome"), Some(true));
        assert_eq!(shows(&song("Chrome"), "chrome", "Inbox"), None, "another tab");
        assert_eq!(shows(&song("Spotify.exe"), "spotify", "Band - Song"), Some(true));
        assert_eq!(shows(&song("Spotify.exe"), "chrome", "Song"), None);
    }

    /// Reads the like of whatever plays, and presses nothing.
    #[test]
    #[ignore = "needs a player open; LUCENT_SONG = title|player"]
    fn live_like() {
        let said = std::env::var("LUCENT_SONG").unwrap();
        let (title, app) = said.split_once('|').unwrap();
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let (uia, song) = (automation().unwrap(), (title.to_string(), String::new(), app.to_string()));
        println!("windows {:?}", windows_of(&song));
        let mut button = None;
        for _ in 0..3 {
            let t = Instant::now();
            println!("liked {:?} in {:?}", read(&uia, &song, &mut button).map(|r| r.1), t.elapsed());
        }
        if std::env::var("LUCENT_PRESS").is_ok() {
            let (b, was) = read(&uia, &song, &mut button).unwrap();
            println!("pressed {:?}", b.press(was));
            std::thread::sleep(Duration::from_millis(500));
            println!("liked {:?}", read(&uia, &song, &mut button).map(|r| r.1));
        }
    }
}
