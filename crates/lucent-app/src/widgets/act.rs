//! Widget side effects and data polls, run off the UI thread through lucent-core. Results come back as the same
//! events the core emits (`audio:state`…) or as poll topics (`usb`, `mic`…), through the app's event sink.

use std::collections::HashMap;
use std::sync::OnceLock;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use lucent_core::host::HostRef;
use lucent_core::providers::{api_poller, prayer_times, site_icon};
use lucent_core::storage::{media, secrets, shelf};
use lucent_core::win32::file_drag::Dropped;
use lucent_core::win32::games;
use lucent_core::win32::like;
use lucent_core::win32::media_smtc::{self, MediaCommand};
use lucent_core::win32::power::{self, PowerAction};
use lucent_core::win32::{app_search, apps_enum, audio, bluetooth, brightness, clipboard, desktops, microphone, notifications, recent, telemetry, tray_icons, usb, wifi, working_set};
use serde::Serialize;
use serde_json::Value;

use super::Need;

/// A profile change from the Start menu (run by main.rs, which applies the switched setup live).
#[derive(Clone, Debug, PartialEq)]
pub enum ProfileOp {
    /// Save the current setup as a new profile (and make it the active one).
    New,
    Switch(String),
    Delete(String),
    Rename(String, String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum PrayerPlace {
    Mosque { slug: String, name: String },
    City { name: String, lat: f64, lon: f64 },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    Volume(u32),
    /// Louder / quieter by that many percent.
    VolumeStep(i32),
    Mute(bool),
    AudioDevice(String),
    AppVolume(u32, u32),
    AppOutput(u32, String),
    AppMute(u32, bool),
    Media(MediaCommand),
    /// The playing song in or out of its player's likes.
    Like,
    Seek(i64),
    Brightness(String, u32),
    /// Every display: a level, or (true) a step up or down.
    BrightnessAll(i32, bool),
    /// Name a display (its id); an empty name brings the default label back.
    BrightnessName(String, String),
    Radio(&'static str, bool),
    Hotspot(bool),
    KeyboardLayout(i64),
    Eject(String),
    Tray(String, tray_icons::Action),
    /// A row of a background app's own menu, by the app's number for it.
    #[cfg(not(windows))]
    TrayRow(String, i32),
    /// Keep an app out of the launcher and search, or an icon out of the hidden icons (`Settings::hidden_apps`): key, name.
    HideApp(String, String),
    /// Keep a hidden icon on the bar, or not (`tray_pinned` name).
    TrayPin(String, bool),
    /// Not run: the dock opens its glass menu for this hidden icon, at the cursor (id, pin name, pinned, own menu).
    TrayMenu(String, String, bool, bool),
    /// Not run: the dock opens its glass menu with the power choices, at the cursor.
    PowerMenu,
    /// A Start menu quick tile slot gets this switch ("" empties it).
    StartTile(usize, String),
    /// A website tile has no icon yet: fetch it from the site (`siteicon` once saved, so the tile is drawn again).
    SiteIcon(String),
    /// « Open a folder » tile: Windows' folder dialog (title), the pick goes into this slot.
    PickStartFolder(usize, String),
    /// Edit mode's « Reset layout ».
    StartReset,
    /// Two Start menu tiles (or footer icons, `true`) trade places.
    StartSwap(bool, &'static str, &'static str),
    /// Windows' notification center: one gone, all gone.
    NoteDismiss(u32),
    NotesClear,
    ClipPaste(u64),
    ClipPin(u64, bool),
    ClipDelete(u64),
    ClipClear,
    /// An app / shortcut / AppsFolder target (`apps_enum::launch`).
    Launch(String),
    /// A URI or folder through the shell.
    Open(String),
    /// A typed local path (folder -> Explorer, file -> revealed).
    OpenPath(String),
    /// « Exécuter en tant qu'administrateur » (Windows asks through its UAC prompt).
    RunAsAdmin(String),
    OpenRecent(String),
    Desktop(usize),
    NewDesktop,
    /// Windows' Task View, to drag a window to another desktop.
    TaskView,
    MicMute(bool),
    /// Refetch one provider now.
    Refresh(String),
    /// A provider's « Set up » tile: open Settings on the row that configures it (answered as `open:setup`).
    Setup(String),
    /// Replace the administrator key helper set up by an older Lucent (answered as `admin:update`).
    UpdateAdminKeys,
    /// Open an AI provider's official CLI sign-in and watch for its credentials (`accounts::sign_in`).
    SignIn(&'static str),
    /// AI chat: which AIs can answer, the models downloaded through Ollama included as `local:<name>` (answered as
    /// `chat:ais`, a list of ids).
    ChatAis,
    /// AI chat: one reply (request id, AI id, the conversation as `(who, text)`), answered as `chat:reply`
    /// `{ id, who, text }` or `{ id, who, error }`. Last: the effort level (`chat::effort`).
    Chat(u64, String, Vec<(String, String)>, Option<&'static str>),
    /// The AI chat's effort level (`Settings::chat_effort`).
    ChatEffort(&'static str),
    /// The same to a local model, which may change Lucent's settings: answered as `chat:set` `{ id, who, changes: [{ row,
    /// value }] }` if it asks for some (main.rs makes them), else like `Chat`. The changes the last message may ask for, and
    /// whether it surely does (small models); every setting (`ask::catalog`, big models); the effort level.
    ChatLocal(u64, String, Vec<(String, String)>, Vec<crate::settings::ask::Change>, bool, String, Option<&'static str>),
    /// Take back the last change (answered as `settings:undo`).
    UndoSettings,
    /// Settings › AI Chat, local models (`providers::local_ai`): every one answers `local-ai` with the whole status.
    LocalStatus,
    LocalInstall,
    LocalStart,
    LocalPull(String),
    LocalDelete(String),
    ClearRam,
    Power(PowerAction),
    /// The same in this many minutes (`power::plan`), and dropping that plan.
    PowerIn(PowerAction, u32),
    PowerCancel,
    /// Windows' battery saver on / off.
    BatterySaver(bool),
    Search(String),
    /// Search answers: copy a value, change a dock setting, fetch the day's currency rates (answered as `rates`).
    CopyText(String),
    Tweak(super::answer::Tweak),
    Rates,
    /// Windows' dark mode on / off (Quick Toggles).
    DarkMode(bool),
    /// The media tile's corner button: the playing app's window (its SMTC source id).
    ShowPlayer(String),
    /// The launcher: an app of the index added (path, name), Windows' Open dialog for a program or shortcut (owner,
    /// title), an added app taken out.
    GameAdd(String, String),
    GamePick(isize, String),
    /// A game (target, arguments) taken out, the games taken out shown again, and their count (`games:hidden`).
    GameRemove(String, String),
    GameRestore,
    GameHidden,
    /// A game starts: memory is freed for it first (`game:boosted`), then it opens.
    PlayGame(String, String),
    /// The same for a game started elsewhere.
    GameBoost,
    /// Dock app « Changer l'icône… » (owner window, app id, dialog title) / « Icône d'origine » (app id).
    AppIcon(isize, String, String),
    AppIconReset(String),
    /// Put one more widget of this kind at the end of the dock (main.rs, topic `widget:add`).
    AddWidget(&'static str),
    /// Synced lyrics of a track (artist, title, album, duration in ms, sourceApp): answers `lyrics` with `{ key, lines }`.
    Lyrics(String, String, String, i64, String),
    /// Todos of one list (the widget instance); every change answers with `todos:<list>`.
    LoadTodos(String),
    TodoAdd(String, String),
    TodoDone(String, i64, bool),
    TodoDelete(String, i64),
    TodoClearDone(String),
    NoteSave(String, String),
    /// A quick folder, an https link or an allowed Windows URI (`apps_enum::open_target`).
    OpenTarget(String),
    /// Move `n` desktops (wheel over the tile).
    DesktopStep(i32),
    /// Calendar quick-add (title, RFC 3339 start, end) and delete of a local event; the feed refetches.
    EventAdd(String, String, String),
    EventDelete(String),
    /// The file shelf: read, drop, remove one / all (None), open, copy to the clipboard (one / all).
    LoadShelf,
    ShelfAdd(Dropped),
    /// The clipboard's files or text.
    ShelfPaste,
    ShelfRemove(Option<String>),
    ShelfOpen(String),
    ShelfCopy(Option<String>),
    /// The real file: renamed in its folder (path, new name), sent to the Recycle Bin, or dragged out as a copy (path,
    /// the UI thread).
    ShelfRename(String, String),
    ShelfDelete(String),
    ShelfDrag(String, u32),
    /// Fetch a polled topic now.
    Poke(Need),
    /// « Focus » (Lucent's own do-not-disturb), saved to the settings.
    Dnd(bool),
    /// A Start menu switch: `clear`, `ambiance`, `bulge` or `capture`.
    Flag(&'static str, bool),
    /// Join a Wi-Fi network with its saved profile (or an open one).
    WifiConnect(String),
    /// Leave the connected Wi-Fi network.
    WifiDisconnect,
    /// Prayer bells (`prayer.alerts`) and the reminder lead time, saved to the settings.
    PrayerAlerts(Vec<String>),
    PrayerReminder(u32),
    /// The prayer place picked in the widget's flyout.
    PrayerPlace(PrayerPlace),
    /// Bring Liner forward, or start it.
    OpenLiner,
    /// The full-screen player, opened or closed (`stage`).
    Stage,
    /// Read a note; answered as the topic `note:<id>` (a string).
    LoadNote(String),
    /// Every indexed app, A to Z (`apps:all`, the Start menu list).
    AllApps,
    /// Pin (target, name) an app on the dock. main.rs runs it: the app list refreshes after.
    Pin(String, String),
    /// Pin (target, name) / unpin on the Start menu's « Pinned » grid only (any app, file or folder). main.rs runs these.
    PinStart(String, String),
    UnpinStart(String),
    /// A Start pin's tile colour (target, `#rrggbb`, or "" for none). main.rs saves it in the pin list.
    StartPinColor(String, String),
    /// Run an app's uninstaller (launch target, name); a Store app is removed.
    Uninstall(String, String),
    /// Profiles: an operation (main.rs), or a read into the data key `profiles` ({ active, names }).
    Profile(ProfileOp),
    LoadProfiles,
    /// Run a Start menu mode (its id), and the one marked for startup.
    RunMode(u64),
    StartupMode,
    /// Lucent's own settings (the Step 4 hook; main.rs runs it).
    LucentSettings,
    /// A card on the toast overlay (main.rs shows it).
    Toast(crate::toast::Toast),
    /// Settings: store (or with "" remove) a DPAPI secret, answered as `secrets` (the stored names).
    Secret(&'static str, String),
    /// Settings: city search (target "weather" | "prayer", query, language), answered as `geocode`.
    Geocode(&'static str, String, &'static str),
    /// Settings: Mawaqit mosque search (or a pasted mosque link), answered as `mosques`.
    Mosques(String),
    /// Settings: Windows' Open dialog over the Settings window (its HWND, the dialog title); the picture is copied
    /// into `widget_media` and becomes the Start button's.
    StartImage(isize, String),
    /// Image widget right-click: Windows' Open dialog (owner, widget instance, title); the picture replaces its own.
    FrameImage(isize, String, String),
    /// Folder flyout « Picture or GIF… »: same dialog (owner, widget instance, title); the file becomes the folder face.
    FolderImage(isize, String, String),
    /// Import a local `.exe` / `.bat` / `.cmd` / `.lnk` / `.ps1` into custom apps (Start Menu, Search, Folders).
    CustomAppImport(isize, String),
    /// Folder flyout « Import file… »: import a local program/script into custom apps AND append it to this folder.
    FolderImportApp(isize, String, String),
    /// Start right-click « Faire flotter une image… »: pick one, copy it into `widget_media`, answer `float:add`.
    FloatPick(isize, String),
    /// Float a copy of this `widget_media` file (an Image widget's), answered as `float:add`.
    FloatCopy(String),
    /// The desktop widgets menu: show or remove this widget's desktop card (answered as `desk:toggle`).
    DeskWidget(String),
    /// « Paramètres du widget »: (instance, key, value) saved in `widget_options`.
    WidgetOption(String, &'static str, String),
    /// Image files dropped on the dock (outside the shelf): each one floats.
    FloatFiles(Vec<String>),
    /// The Trending widget's list (answered as `trends`).
    Trends,
    /// Settings › Wallpaper: show this picture (`wallpaper::drawn_id` or a file) on one screen, or on every one.
    WallpaperSet(String, Option<usize>),
    /// Pick a picture (owner HWND, title), copied to the user's folder and shown on that screen.
    WallpaperAdd(isize, String, Option<usize>),
    /// Put back what each screen showed before Lucent changed it.
    WallpaperBack,
    /// Open the user's wallpaper folder.
    WallpaperFolder,
    /// Refetch every configured provider (accounts, places or handles changed).
    RefreshAll,
    /// Settings › About: read the update manifest (answered as `update`).
    UpdateCheck,
    /// Download and verify the release the last check found (progress and result as `update`).
    UpdateDownload,
    /// Download, then install at once (the Start menu's « Update now »).
    UpdateNow,
    /// Settings › About: Windows' Save dialog over Settings (its HWND), then the sanitized diagnostics written there.
    DiagExport(isize, &'static str),
}

fn value<T: Serialize>(v: &T) -> Value {
    serde_json::to_value(v).unwrap_or_default()
}

/// One polled topic: its name and how often it is read while wanted (None = once per demand, then on `Poke`).
fn poll_of(need: Need) -> Option<(&'static str, Option<Duration>)> {
    let s = Duration::from_secs;
    Some(match need {
        // Re-listed every 5 s while wanted as a backstop; WM_DEVICECHANGE also triggers an immediate refresh.
        Need::Usb => ("usb", Some(s(5))),
        // Fn keys and monitor buttons change it too: re-read now and then (the WebView tile: every 60 s).
        Need::Brightness => ("brightness", Some(s(60))),
        // The worker pushes only on change: the first state is read once.
        Need::Audio => ("audio:state", None),
        Need::Mic => ("mic", Some(s(1))),
        // One check asks every microphone for its sessions (~10 ms): a call shows within 3 s, then `Need::Mic` follows it.
        Need::MicCall => ("mic", Some(s(3))),
        Need::TopProcesses => ("top", Some(s(3))),
        Need::Details => ("details", Some(s(2))),
        Need::Desktops => ("desktops", Some(s(1))),
        Need::ScreenTime => ("screen-time", Some(s(60))),
        Need::Tray => ("tray", Some(s(3))),
        // The icons themselves are pushed as they change (`tray_host`); this only notices apps that start or end.
        Need::TrayPinned => ("tray", Some(s(15))),
        Need::Notifications => ("notifications", Some(s(4))),
        Need::Recent => ("recent", Some(s(30))),
        Need::Games => ("games", Some(s(120))),
        Need::Wallpapers => ("wallpapers", None),
        // A few registry values, or one COM call and a cached picture.
        Need::BarColor => ("bar:color", Some(s(2))),
        Need::KeyboardLayouts => ("keyboards", None),
        Need::Wifi => ("wifi", Some(s(8))),
        Need::Bluetooth => ("bluetooth", Some(s(8))),
        // Charge moves slowly; each read asks every Logitech device over HID++.
        Need::Batteries => ("batteries", Some(s(60))),
        Need::Mixer => ("mixer", Some(s(1))),
        Need::Clipboard => ("clipboard:changed", None),
        // Local maths from the weather location, which Settings can change.
        Need::Sun => ("sun", Some(s(15 * 60))),
        Need::Telemetry | Need::Media | Need::Providers | Need::Weather | Need::AppIndex => return None,
    })
}

fn fetch(need: Need, host: &HostRef, tx: &Sender<Msg>) -> Value {
    match need {
        Need::Usb => value(&usb::list()),
        Need::Audio => value(&audio::latest()),
        Need::Brightness => value(&brightness::list()),
        Need::Mic | Need::MicCall => value(&microphone::state()),
        Need::TopProcesses => value(&telemetry::top_processes(6)),
        Need::Details => value(&telemetry::details()),
        Need::Desktops => value(&desktops::list()),
        Need::ScreenTime => {
            let day = chrono::Local::now().format("%Y-%m-%d").to_string();
            host.db().screen_time_day(&day).map(|d| value(&d)).unwrap_or_default()
        }
        Need::Tray | Need::TrayPinned => value(&tray_icons::list()),
        Need::Notifications => value(&notifications::list()),
        Need::Recent => value(&recent::list(12)),
        Need::Games => value(&games::launcher(host.db())),
        Need::Wallpapers => wallpapers(),
        Need::BarColor => value(&crate::follow::read(&host.settings().bar_follow)),
        Need::KeyboardLayouts => value(&telemetry::keyboard_layouts()),
        // The list is read while someone looks at it: a fresh scan at most every 20 s (results land a few seconds later).
        Need::Wifi => wifi::list(wifi::scan_due()).map(|l| value(&l)).unwrap_or_else(|e| serde_json::json!({ "error": e })),
        Need::Bluetooth => {
            let tx = tx.clone();
            bluetooth::devices_with_battery(move || {
                let _ = tx.send(Msg::RefreshIfWanted(Need::Bluetooth));
            })
            .map(|l| value(&l))
            .unwrap_or_else(|e| serde_json::json!({ "error": e }))
        }
        Need::Batteries => {
            // A device that tells no charge is listed too (`battery` null): the flyout says so.
            let mut l: Vec<Value> = bluetooth::connected_with_battery().into_iter().map(|d| serde_json::json!({ "name": d.name, "kind": d.kind, "battery": d.battery, "charging": false })).collect();
            l.extend(lucent_core::win32::hidpp::batteries().iter().map(value));
            // An Xbox pad over Bluetooth is already there, with its exact charge.
            if !l.iter().any(|d| d["kind"] == "controller" && d["battery"].is_number()) {
                l.retain(|d| d["kind"] != "controller" || !d["name"].as_str().is_some_and(|n| n.to_lowercase().contains("xbox")));
                l.extend(bluetooth::xbox_pads().into_iter().map(|b| serde_json::json!({ "name": "Controller", "kind": "controller", "battery": b, "charging": false, "about": true })));
            }
            // Known charges first: the tile shows the first ones.
            l.sort_by_key(|d| d["battery"].is_null());
            Value::Array(l)
        }
        Need::Mixer => audio::sessions().map(|l| value(&l)).unwrap_or_default(),
        Need::Clipboard => value(&clipboard::list()),
        Need::Sun => {
            let p = host.settings().providers;
            value(&lucent_core::providers::sun::sun_times(p.weather_latitude, p.weather_longitude, chrono::Local::now().date_naive()))
        }
        _ => Value::Null,
    }
}

enum Msg {
    Demand(Vec<Need>),
    Now(Need),
    RefreshIfWanted(Need),
}

/// Reads the polled topics the dock wants, each at its own pace, and emits a topic only when its value changed.
/// Nothing is read while nothing is wanted (a hidden dock wants nothing).
#[derive(Clone)]
pub struct Poller(Sender<Msg>);

impl Poller {
    pub fn start(host: HostRef) -> Poller {
        let (tx, rx) = mpsc::channel();
        let loop_tx = tx.clone();
        let _ = std::thread::Builder::new().name("lucent-poll".into()).spawn(move || poll_loop(host, loop_tx, rx));
        Poller(tx)
    }

    pub fn demand(&self, needs: Vec<Need>) {
        let _ = self.0.send(Msg::Demand(needs));
    }

    pub fn now(&self, need: Need) {
        let _ = self.0.send(Msg::Now(need));
    }

    /// Refresh `need` immediately only if a visible widget currently demands it (push notifications).
    pub fn refresh_if_wanted(&self, need: Need) {
        let _ = self.0.send(Msg::RefreshIfWanted(need));
    }
}

fn poll_loop(host: HostRef, tx: Sender<Msg>, rx: Receiver<Msg>) {
    let mut due: HashMap<Need, Option<Instant>> = HashMap::new();
    let mut last: HashMap<&'static str, Value> = HashMap::new();
    let read = |need: Need, last: &mut HashMap<&'static str, Value>| {
        let Some((topic, _)) = poll_of(need) else { return };
        let v = fetch(need, &host, &tx);
        if last.get(topic) != Some(&v) {
            last.insert(topic, v.clone());
            host.emit(topic, v);
        }
    };
    loop {
        let now = Instant::now();
        let next = due.values().flatten().min().copied();
        let wait = next.map_or(Duration::from_secs(3600), |n| n.saturating_duration_since(now));
        match rx.recv_timeout(wait) {
            Ok(Msg::Demand(needs)) => {
                let wanted: Vec<Need> = needs.into_iter().filter(|n| poll_of(*n).is_some()).collect();
                due.retain(|n, _| wanted.contains(n));
                for n in wanted {
                    if let std::collections::hash_map::Entry::Vacant(e) = due.entry(n) {
                        // New demand: read now (a flyout that just opened shows fresh data).
                        read(n, &mut last);
                        e.insert(poll_of(n).and_then(|(_, every)| every).map(|d| Instant::now() + d));
                    }
                }
            }
            Ok(Msg::Now(n)) => {
                // Forget the last value so the answer always reaches the widget (it may be waiting on it).
                if let Some((topic, _)) = poll_of(n) {
                    last.remove(topic);
                }
                read(n, &mut last);
            }
            Ok(Msg::RefreshIfWanted(n)) => {
                if due.contains_key(&n) {
                    read(n, &mut last);
                    due.insert(n, poll_of(n).and_then(|(_, every)| every).map(|d| Instant::now() + d));
                }
            }
            Err(RecvTimeoutError::Timeout) => {
                let now = Instant::now();
                let ready: Vec<Need> = due.iter().filter(|(_, d)| d.is_some_and(|d| d <= now)).map(|(n, _)| *n).collect();
                for n in ready {
                    read(n, &mut last);
                    due.insert(n, poll_of(n).and_then(|(_, every)| every).map(|d| Instant::now() + d));
                }
            }
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

/// Runs acts in order on one worker; slow ones (shell, devices, network) get a thread of their own so a stuck eject
/// never delays a volume change. Repeated volume / brightness / seek intents collapse into the latest.
pub struct Runner {
    tx: Sender<Act>,
}

impl Runner {
    pub fn start(host: HostRef, rt: tokio::runtime::Handle, poller: Poller) -> Runner {
        let (tx, rx) = mpsc::channel::<Act>();
        let _ = FAILURES.set(host.clone());
        let _ = std::thread::Builder::new().name("lucent-act".into()).spawn(move || {
            while let Ok(mut act) = rx.recv() {
                // Latest intent wins: a drag queues many.
                while let Ok(next) = rx.try_recv() {
                    let same = matches!((&act, &next), (Act::Volume(_), Act::Volume(_)) | (Act::Seek(_), Act::Seek(_)))
                        || matches!((&act, &next), (Act::Brightness(a, _), Act::Brightness(b, _)) if a == b)
                        || matches!((&act, &next), (Act::AppVolume(a, _), Act::AppVolume(b, _)) if a == b);
                    if !same {
                        run(act, &host, &rt, &poller);
                    }
                    act = next;
                }
                run(act, &host, &rt, &poller);
            }
        });
        Runner { tx }
    }

    pub fn send(&self, act: Act) {
        let _ = self.tx.send(act);
    }
}

/// Uninstall off the UI thread; a failure shows as a warning toast.
pub fn uninstall(target: String, name: String) {
    slow("uninstall", move || report("uninstall", lucent_core::win32::uninstall::uninstall(&target, &name).map(|_| ())));
}

/// What Settings › Wallpaper lists: the picture each screen shows, the user's folder, Windows' own.
pub fn wallpapers() -> Value {
    use lucent_core::win32::wallpaper;
    let own = wallpaper::folder().map(|d| wallpaper::pictures(&d)).unwrap_or_default();
    let screens = wallpaper::screens().unwrap_or_default();
    let mut windows = wallpaper::pictures(&wallpaper::windows_folder());
    // Windows keeps a 280 px preview of Spotlight among its wallpapers.
    windows.retain(|p| image::image_dimensions(p).is_ok_and(|(w, _)| w >= 1280));
    serde_json::json!({ "before": !crate::ui::wallpaper::before(&screens).is_empty(), "shown": screens.iter().map(|s| &s.picture).collect::<Vec<_>>(), "own": own, "windows": windows })
}

/// One change of the wallpaper at a time: quick clicks would lose the first picture.
static WALLS: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

/// `src` on screen number `screen` (the bars' numbers, from 1), or on every screen, each at its own size.
fn show_wallpaper(src: &str, screen: Option<usize>) -> Result<(), String> {
    use lucent_core::win32::wallpaper;
    let _one = WALLS.lock();
    let screens = wallpaper::screens()?;
    for s in screens.iter().enumerate().filter(|(i, _)| screen.is_none_or(|n| n == i + 1)).map(|(_, s)| s) {
        let file = crate::ui::wallpaper::file_for(src, s.size)?;
        if file.is_file() {
            // Read again: the screen before this one was just changed.
            crate::ui::wallpaper::remember(&wallpaper::screens()?, s, &file)?;
        }
        wallpaper::set(Some(&s.id), &file)?;
    }
    Ok(())
}

fn wallpaper_back() -> Result<(), String> {
    use lucent_core::win32::wallpaper;
    let _one = WALLS.lock();
    let before = crate::ui::wallpaper::before(&wallpaper::screens()?);
    // The plain colour is for every screen at once: first.
    if before.values().any(|(first, _)| first.is_empty()) {
        wallpaper::clear()?;
    }
    for (id, (first, _)) in before.iter().filter(|(_, (first, _))| !first.is_empty()) {
        wallpaper::set(Some(id), first.as_ref())?;
    }
    Ok(())
}

/// Like the playing song, or take it back; a player that asks from which list comes to the front.
pub(crate) fn like() -> Result<(), String> {
    if like::press()? { Ok(()) } else { apps_enum::show_player(&media_smtc::latest().source_app) }
}

fn slow(name: &str, f: impl FnOnce() + Send + 'static) {
    let _ = std::thread::Builder::new().name(format!("lucent-act-{name}")).spawn(f);
}

/// Lyrics already fetched this session, by `lyrics_key` and length. Never an empty list: a new song can come with the old
/// one's length for a moment, or the services be slow, and it would stay without words until Lucent restarts.
static LYRICS: std::sync::LazyLock<std::sync::Mutex<HashMap<(String, i64), Value>>> = std::sync::LazyLock::new(Default::default);

/// A track's timed lines as JSON, fetched once per session.
pub(crate) async fn track_lyrics(source: &str, artist: &str, title: &str, album: &str, dur_ms: i64, early: lucent_core::providers::lyrics::Early<'_>) -> Result<Value, String> {
    let key = (lyrics_key(artist, title), dur_ms / 1000);
    if let Some(lines) = LYRICS.lock().ok().and_then(|c| c.get(&key).cloned()) {
        return Ok(lines);
    }
    let ask = || lucent_core::providers::lyrics::fetch_for(source, artist, title, album, dur_ms, early);
    let lines = match ask().await {
        Ok(lines) => lines,
        // The services are now and then too busy to answer: a song is worth asking twice.
        Err(_) => {
            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
            ask().await?
        }
    };
    let cacheable = !lines.is_empty();
    let lines = value(&lines);
    if cacheable {
        if let Ok(mut c) = LYRICS.lock() {
            // A small cache: the same tracks come back, the rest is cheap to ask again.
            if c.len() >= 64 {
                c.clear();
            }
            c.insert(key, lines.clone());
        }
    }
    Ok(lines)
}

/// The track a `lyrics` answer belongs to.
pub fn lyrics_key(artist: &str, title: &str) -> String {
    format!("{}\u{1f}{}", artist.to_lowercase(), title.to_lowercase())
}

/// « Jeux »: Lucent's own entry among the apps (Start menu, search, folders), which opens the launcher. It is also the
/// key of its icon.
pub const GAMES_APP: &str = "settings:gaming";

fn games_app(host: &HostRef) -> app_search::AppHit {
    let name = lucent_core::i18n::ui(lucent_core::i18n::Lang::parse(&host.settings().language), "widget.launcher.name");
    app_search::AppHit { name: name.into(), path: GAMES_APP.into(), kind: app_search::AppKind::App, folder: None }
}

/// The apps, « Jeux » at its place.
fn all_apps(host: &HostRef) -> Vec<app_search::AppHit> {
    let (mut all, own) = (app_search::all(), games_app(host));
    let key = app_search::sort_key(&own.name);
    let at = all.partition_point(|a| app_search::sort_key(&a.name) < key);
    all.insert(at, own);
    let hidden = host.settings().hidden_apps;
    all.retain(|a| !hidden.contains_key(&a.path));
    all
}

/// The query is the start of a word for it.
fn means_games(q: &str, name: &str) -> bool {
    let q = app_search::fold(q.trim());
    q.chars().count() >= 2 && [name, "jeux", "games", "gaming", "launcher"].iter().any(|w| app_search::fold(w).starts_with(&q))
}

fn boost(host: &HostRef) {
    host.emit("game:boosted", serde_json::json!(working_set::trim_all_working_sets()));
}

/// Where failures go: the runner's host, set once it starts.
static FAILURES: OnceLock<HostRef> = OnceLock::new();

/// A failed act: stderr and `act:failed` (a warning toast).
pub(crate) fn report(what: &str, r: Result<(), String>) {
    if let Err(e) = r {
        eprintln!("lucent-obsidian: {what} failed: {e}");
        lucent_core::diagnostics::note(what, "error", &e);
        if let Some(host) = FAILURES.get() {
            host.emit("act:failed", serde_json::json!({ "what": what, "error": e }));
        }
    }
}

/// Change one setting: re-read first (only this key changes, whatever the Tauri app saved meanwhile), save, and
/// hand the result to the docks (`settings`).
pub(crate) fn edit_settings(host: &HostRef, f: impl FnOnce(&mut lucent_core::storage::settings::Settings)) {
    let mut s = lucent_core::storage::settings::Settings::load(host.db());
    f(&mut s);
    report("settings", s.save(host.db()));
    host.emit("settings", value(&s));
    host.set_settings(s);
}

fn refresh_all(host: &HostRef, rt: &tokio::runtime::Handle) {
    let host = host.clone();
    rt.spawn(async move { api_poller::refresh_all(&host).await });
}

/// The Start button picture: picked in Windows' dialog, checked and copied by `storage::media` (the previous one
/// goes), then saved like any setting.
/// Windows' Open dialog, then the file's extension and bytes (size-checked); None when cancelled.
fn pick_bytes(owner: isize, title: &str) -> Result<Option<(String, Vec<u8>)>, String> {
    let Some(path) = crate::overlay::pick_image(owner, title)? else { return Ok(None) };
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
    let size = std::fs::metadata(&path).map_err(|e| e.to_string())?.len();
    if size > media::MAX_BYTES as u64 {
        return Err(format!("the image is larger than {} MB", media::MAX_BYTES / 1024 / 1024));
    }
    Ok(Some((ext, std::fs::read(&path).map_err(|e| e.to_string())?)))
}

fn frame_image(host: &HostRef, owner: isize, instance: &str, title: &str) -> Result<(), String> {
    let Some((ext, bytes)) = pick_bytes(owner, title)? else { return Ok(()) };
    let id = format!("media-frame:{instance}");
    let mut v = serde_json::from_str::<Value>(&host.db().get_note(&id)).ok().filter(Value::is_object).unwrap_or_else(|| serde_json::json!({}));
    let old = (v.pointer("/source/kind").and_then(Value::as_str) == Some("file")).then(|| v.pointer("/source/name").and_then(Value::as_str).map(String::from)).flatten();
    let name = media::save(&ext, &bytes, old.as_deref())?;
    v["source"] = serde_json::json!({ "kind": "file", "name": name });
    let text = v.to_string();
    host.db().save_note(&id, &text).map_err(|e| e.to_string())?;
    host.emit(&format!("note:{id}"), Value::String(text));
    Ok(())
}

fn folder_image(host: &HostRef, owner: isize, instance: &str, title: &str) -> Result<(), String> {
    let Some((ext, bytes)) = pick_bytes(owner, title)? else { return Ok(()) };
    let id = format!("folder:{instance}");
    let mut v = serde_json::from_str::<Value>(&host.db().get_note(&id)).ok().filter(Value::is_object).unwrap_or_else(|| serde_json::json!({}));
    let old = v.get("picture").and_then(Value::as_str).map(String::from);
    v["picture"] = Value::String(media::save(&ext, &bytes, old.as_deref())?);
    let text = v.to_string();
    host.db().save_note(&id, &text).map_err(|e| e.to_string())?;
    host.emit(&format!("note:{id}"), Value::String(text));
    Ok(())
}

fn import_custom_app(host: &HostRef, owner: isize, title: &str) -> Result<Option<(String, String)>, String> {
    let Some(picked) = crate::overlay::pick_custom_app(owner, title)? else { return Ok(None) };
    let path = picked.to_string_lossy().into_owned();
    let name = picked
        .file_stem()
        .or_else(|| picked.file_name())
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| path.clone());
    edit_settings(host, |s| {
        s.custom_apps.insert(path.clone(), name.clone());
    });
    let all_custom: Vec<(String, String)> = host.settings().custom_apps.into_iter().collect();
    app_search::set_custom_apps(all_custom);
    host.emit("apps:all", value(&all_apps(host)));
    Ok(Some((path, name)))
}

fn folder_import_app(host: &HostRef, owner: isize, instance: &str, title: &str) -> Result<(), String> {
    let Some((path, name)) = import_custom_app(host, owner, title)? else { return Ok(()) };
    let id = format!("folder:{instance}");
    let mut v = serde_json::from_str::<Value>(&host.db().get_note(&id)).ok().filter(Value::is_object).unwrap_or_else(|| serde_json::json!({}));
    let mut apps = v.get("apps").and_then(Value::as_array).cloned().unwrap_or_default();
    let exists = apps.iter().any(|a| a.get("path").and_then(Value::as_str).is_some_and(|p| p.eq_ignore_ascii_case(&path)));
    if !exists && apps.len() < 24 {
        apps.push(serde_json::json!({ "name": name, "path": path }));
        v["apps"] = Value::Array(apps);
        let text = v.to_string();
        host.db().save_note(&id, &text).map_err(|e| e.to_string())?;
        host.emit(&format!("note:{id}"), Value::String(text));
    }
    Ok(())
}

fn float_add(host: &HostRef, ext: &str, bytes: &[u8]) -> Result<(), String> {
    let name = media::save(ext, bytes, None)?;
    host.emit("float:add", Value::String(name));
    Ok(())
}

fn start_image(host: &HostRef, owner: isize, title: &str) -> Result<(), String> {
    let Some((ext, bytes)) = pick_bytes(owner, title)? else { return Ok(()) };
    let old = lucent_core::storage::settings::Settings::load(host.db()).start_button_image_path;
    let name = media::save(&ext, &bytes, old.as_deref())?;
    edit_settings(host, |s| {
        s.start_button_windows_logo = false;
        s.start_button_image_path = Some(name);
    });
    Ok(())
}

fn refresh(host: &HostRef, rt: &tokio::runtime::Handle, id: &str) {
    let (host, id) = (host.clone(), id.to_string());
    rt.spawn(async move {
        api_poller::retry(&host, &id).await;
    });
}

/// The list after a change (`todos:<list>`), with the change's error if it failed.
fn todos(host: &HostRef, list: &str, r: Result<(), String>) {
    let items = host.db().list_todos(list).map(|l| value(&l)).unwrap_or_default();
    host.emit(&format!("todos:{list}"), serde_json::json!({ "items": items, "error": r.err() }));
}

/// A shelf change: the new list (`shelf`) when it returned one, and its note (`shelf:note`: done key or error).
fn shelf_answer(host: &HostRef, r: Result<Value, String>, done: Option<&str>) {
    match r {
        Ok(list) => {
            if !list.is_null() {
                host.emit("shelf", list);
            }
            host.emit("shelf:note", serde_json::json!({ "done": done, "at": chrono::Local::now().timestamp_millis() }));
        }
        Err(e) => host.emit("shelf:note", serde_json::json!({ "error": e, "at": chrono::Local::now().timestamp_millis() })),
    }
}

fn open_game(target: &str, args: &str) -> Result<(), String> {
    if args.is_empty() && !target.contains("://") {
        return apps_enum::launch(target);
    }
    apps_enum::launch_sound(target);
    apps_enum::shell_open(target, Some(args).filter(|a| !a.is_empty()))
}

fn run(act: Act, host: &HostRef, rt: &tokio::runtime::Handle, poller: &Poller) {
    let emit = |topic: &str, v: Value| host.emit(topic, v);
    match act {
        // Audio and media answer through their own push events.
        Act::Volume(v) => report("volume", audio::set_volume(v).map(drop)),
        Act::VolumeStep(d) => report("volume", audio::step(d).map(drop)),
        Act::Mute(m) => report("mute", audio::set_mute(Some(m)).map(drop)),
        Act::AudioDevice(id) => report("output device", audio::set_default_device(id).map(drop)),
        Act::AppVolume(pid, v) => match audio::set_app_volume(pid, v) {
            Ok(l) => emit("mixer", value(&l)),
            Err(e) => report("app volume", Err(e)),
        },
        Act::AppOutput(pid, id) => match audio::set_app_output(pid, id) {
            Ok(l) => emit("mixer", value(&l)),
            Err(e) => report("app output", Err(e)),
        },
        Act::AppMute(pid, m) => match audio::set_app_mute(pid, m) {
            Ok(l) => emit("mixer", value(&l)),
            Err(e) => report("app mute", Err(e)),
        },
        Act::Media(c) => report("media", media_smtc::send(c)),
        Act::Like => slow("like", || report("like", like())),
        Act::Seek(ms) => report("seek", media_smtc::seek(ms)),
        Act::Brightness(id, p) => {
            report("brightness", brightness::set(&id, p).map(drop));
            poller.now(Need::Brightness);
        }
        Act::BrightnessAll(v, step) => {
            for d in brightness::list() {
                let p = if step { d.percent as i32 + v } else { v };
                report("brightness", brightness::set(&d.id, p.clamp(0, 100) as u32).map(drop));
            }
            poller.now(Need::Brightness);
        }
        Act::BrightnessName(id, name) => edit_settings(host, |s| s.set_brightness_name(&id, &name)),
        Act::MicMute(m) => match microphone::set_mute(m) {
            Ok(s) => emit("mic", value(&s)),
            Err(e) => report("microphone", Err(e)),
        },
        Act::ClipPaste(id) => report("paste", clipboard::paste(id).map(drop)),
        Act::ClipPin(id, p) => emit("clipboard:changed", value(&clipboard::set_pinned(id, p))),
        Act::DeskWidget(id) => emit("desk:toggle", Value::String(id)),
        Act::ClipDelete(id) => emit("clipboard:changed", value(&clipboard::delete(id))),
        Act::ClipClear => emit("clipboard:changed", value(&clipboard::clear())),
        Act::Lyrics(artist, title, album, dur_ms, source) => {
            let key = lyrics_key(&artist, &title);
            let host = host.clone();
            rt.spawn(async move {
                match track_lyrics(&source, &artist, &title, &album, dur_ms, &|_| ()).await {
                    Ok(lines) => host.emit("lyrics", serde_json::json!({ "key": key, "lines": lines })),
                    // Offline or the services down: no line, retried on the next track.
                    Err(e) => eprintln!("lucent-obsidian: lyrics: {e}"),
                }
            });
        }
        Act::CopyText(t) => report("copy", clipboard::copy_text(&t)),
        Act::Tweak(t) => {
            use super::answer::Tweak;
            edit_settings(host, |s| match t {
                Tweak::Size(v) => s.size = v.into(),
                Tweak::Radius(v) => s.dock_radius = v,
                Tweak::Accent(v) => s.accent = v,
                Tweak::Theme(v) => s.theme = v.into(),
                Tweak::Frost(v) => s.glass_frost_level = v,
                Tweak::Refraction(v) => s.glass_refraction = v,
                Tweak::Flag(id, on) => match id {
                    "autohide" => s.auto_hide_dock = on,
                    "wave" => s.sound_wave = on,
                    "lyrics" => s.show_lyrics = on,
                    "bulge" => s.glass_bulge = on,
                    "ambiance" => s.music_ambiance = on,
                    "game" => s.game_mode = on,
                    _ => {}
                },
            })
        }
        Act::WidgetOption(inst, key, v) => edit_settings(host, |s| {
            s.widget_options.entry(inst).or_default().insert(key.into(), v);
        }),
        Act::AddWidget(id) => emit("widget:add", Value::String(id.into())),
        Act::Rates => {
            let host = host.clone();
            rt.spawn(async move {
                match lucent_core::providers::rates::fetch().await {
                    Ok(r) => host.emit("rates", value(&r)),
                    Err(e) => eprintln!("lucent-obsidian: rates: {e}"),
                }
            });
        }
        Act::Trends => {
            // One request for the bars of every screen.
            static LAST: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);
            let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
            if last.is_some_and(|t| t.elapsed() < Duration::from_secs(60)) {
                return;
            }
            *last = Some(Instant::now());
            let host = host.clone();
            rt.spawn(async move {
                let r = lucent_core::providers::trends::fetch(&lucent_core::providers::trends::country()).await;
                host.emit("trends", r.map_or_else(|e| serde_json::json!({ "error": e }), |l| value(&l)));
            });
        }
        Act::Search(q) => {
            let (hits, files) = if app_search::looks_like_path(&q) {
                (value(&app_search::complete_path(&q)), Value::Array(Vec::new()))
            } else {
                let mut hits = app_search::search(&q);
                let own = games_app(host);
                if means_games(&q, &own.name) {
                    hits.insert(0, own);
                }
                let mut files = lucent_core::win32::file_search::search(&q, 5);
                // « ouvre spotify stp »: what the sentence is about, after what matches it whole.
                if let Some((what, _)) = super::say::subject(&q) {
                    hits.extend(app_search::search(&what));
                    files.extend(lucent_core::win32::file_search::search(&what, 5));
                    let mut seen = std::collections::HashSet::new();
                    hits.retain(|h| seen.insert(h.path.clone()));
                    files.retain(|f| seen.insert(f.path.clone()));
                    files.truncate(5);
                }
                let hidden = host.settings().hidden_apps;
                hits.retain(|h| !hidden.contains_key(&h.path));
                (value(&hits), value(&files))
            };
            emit("search", serde_json::json!({ "query": q, "hits": hits, "files": files, "paths": app_search::looks_like_path(&q) }));
        }
        Act::LoadTodos(list) => todos(host, &list, Ok(())),
        Act::TodoAdd(list, text) => {
            let text = text.trim().to_string();
            let r = if text.is_empty() { Err("todo text is empty".into()) } else { host.db().add_todo(&list, &text).map(drop).map_err(|e| e.to_string()) };
            todos(host, &list, r);
        }
        Act::TodoDone(list, id, done) => todos(host, &list, host.db().set_todo_done(id, done).map_err(|e| e.to_string())),
        Act::TodoDelete(list, id) => todos(host, &list, host.db().delete_todo(id).map_err(|e| e.to_string())),
        Act::TodoClearDone(list) => todos(host, &list, host.db().clear_done_todos(&list).map_err(|e| e.to_string())),
        Act::OpenTarget(t) => slow("open", move || report("open", apps_enum::open_target(&t))),
        Act::DesktopStep(d) => {
            let host = host.clone();
            slow("desktop", move || match desktops::step(d) {
                Ok(d) => host.emit("desktops", value(&d)),
                Err(e) => report("desktop", Err(e)),
            })
        }
        Act::EventAdd(title, start, end) => {
            let r = api_poller::add_local_event(host.db(), &title, &start, &end);
            emit("calendar:added", serde_json::json!({ "error": r.as_ref().err(), "at": chrono::Local::now().timestamp_millis() }));
            refresh(host, rt, "calendar");
        }
        Act::EventDelete(uid) => {
            report("event", api_poller::delete_local_event(host.db(), &uid));
            refresh(host, rt, "calendar");
        }
        Act::LoadShelf => emit("shelf", value(&shelf::list(host.db()))),
        Act::ShelfAdd(what) => shelf_answer(host, shelf::take(host.db(), what).map(|l| value(&l)), None),
        Act::ShelfPaste => {
            let host = host.clone();
            slow("paste", move || shelf_answer(&host, shelf::paste(host.db()).map(|l| value(&l)), None))
        }
        Act::ShelfRemove(p) => shelf_answer(host, shelf::remove(host.db(), p.as_deref()).map(|l| value(&l)), None),
        Act::ShelfCopy(p) => shelf_answer(host, shelf::copy(host.db(), p.as_deref()).map(|_| Value::Null), Some("copied")),
        Act::ShelfRename(p, name) => shelf_answer(host, shelf::rename(host.db(), &p, &name).map(|l| value(&l)), None),
        Act::ShelfDelete(p) => {
            let host = host.clone();
            slow("recycle", move || shelf_answer(&host, shelf::recycle(host.db(), &p).map(|l| value(&l)), None))
        }
        Act::ShelfDrag(p, ui) => {
            let host = host.clone();
            slow("drag", move || {
                let r = shelf::drag_out(host.db(), &p, ui);
                // The release went to the drag, not to the dock's window.
                host.emit("shelf:dragged", Value::Null);
                if let Err(e) = r {
                    shelf_answer(&host, Err(e), None);
                }
            })
        }
        Act::ShelfOpen(p) => {
            let host = host.clone();
            slow("shelf", move || shelf_answer(&host, shelf::open(host.db(), &p).map(|_| Value::Null), None))
        }
        Act::NoteSave(id, text) => {
            report("note", host.db().save_note(&id, &text).map_err(|e| e.to_string()));
            // Every dock showing the note follows.
            emit(&format!("note:{id}"), Value::String(text));
        }
        Act::LoadNote(id) => emit(&format!("note:{id}"), Value::String(host.db().get_note(&id))),
        Act::Stage => crate::stage::toggle(host, rt),
        Act::OpenLiner => slow("liner", || report("liner", lucent_core::win32::liner::focus_or_launch().map(drop))),
        Act::Poke(n) => poller.now(n),
        Act::Refresh(id) => refresh(host, rt, &id),
        Act::Setup(id) => emit("open:setup", Value::String(id)),
        Act::UpdateAdminKeys => emit("admin:update", Value::Null),
        Act::SignIn(id) => drop(rt.spawn(lucent_core::providers::accounts::sign_in(host.clone(), id))),
        Act::ChatAis => {
            let (host, rt) = (host.clone(), rt.clone());
            slow("chat-ais", move || {
                use lucent_core::{providers::chat, providers::local_ai, storage::secrets};
                let mut ids: Vec<String> = chat::CHAT_AIS.iter().filter(|p| chat::available(p, |n| secrets::get(host.db(), n))).map(|p| p.to_string()).collect();
                ids.extend(rt.block_on(local_ai::chat_ids()));
                chat::rank(&mut ids);
                host.emit("chat:ais", serde_json::json!(ids));
            });
        }
        Act::ChatEffort(level) => edit_settings(host, |s| s.chat_effort = level.into()),
        Act::UndoSettings => emit("settings:undo", Value::Null),
        Act::ChatLocal(id, who, turns, changes, sure, catalog, effort) => {
            let (host, model) = (host.clone(), who[lucent_core::providers::local_ai::PREFIX.len()..].to_string());
            rt.spawn(async move {
                use crate::settings::ask;
                use lucent_core::providers::{chat, local_ai};
                let turns: Vec<chat::Turn> = turns.into_iter().map(|(who, text)| chat::Turn { who, text }).collect();
                let set = |list: Vec<Value>| host.emit("chat:set", serde_json::json!({ "id": id, "who": who, "changes": list }));
                // The bar as it is now: the shared layout, plus what only one screen's own bar shows.
                let mut items = super::layout(host.db().kv_get("layout").as_deref(), &[]);
                let set_up = host.settings();
                if set_up.bars_per_screen {
                    for (_, own) in host.db().kv_prefix("layout:") {
                        let more: Vec<_> = super::layout(Some(&own), &[]).into_iter().filter(|o| !items.iter().any(|it| it.widget == o.widget)).collect();
                        items.extend(more);
                    }
                }
                let pins = lucent_core::win32::apps_enum::pins();
                let catalog = catalog + &ask::bar_catalog(&items, &set_up.disabled_modules, &pins);
                let text = match local_ai::act(&model, &turns, &catalog, effort).await {
                    Some(local_ai::Answer::Changes(list)) => return set(list.into_iter().map(|(row, value)| serde_json::json!({ "row": row, "value": value, "app": ask::pin_of(row, &pins) })).collect()),
                    Some(local_ai::Answer::Text(text)) => Ok(text),
                    None => {
                        let texts: Vec<String> = changes.iter().map(|c| c.text.clone()).collect();
                        let asked = turns.last().map_or("", |t| t.text.as_str());
                        if let Some(c) = local_ai::pick(&model, asked, &texts, sure).await.map(|i| &changes[i]) {
                            return set(vec![serde_json::json!({ "row": c.row, "value": c.value })]);
                        }
                        local_ai::reply(&model, &turns, effort).await
                    }
                };
                let mut answer = match text {
                    Ok(text) => serde_json::json!({ "id": id, "who": who, "text": text }),
                    Err(error) => serde_json::json!({ "id": id, "who": who, "error": error }),
                };
                // A model may claim it changed something: Lucent says what is true.
                if !changes.is_empty() {
                    answer["unchanged"] = true.into();
                }
                host.emit("chat:reply", answer);
            });
        }
        Act::LocalStatus => {
            let host = host.clone();
            rt.spawn(async move { host.emit("local-ai", lucent_core::providers::local_ai::status().await) });
        }
        Act::LocalStart => {
            report("start Ollama", lucent_core::providers::local_ai::start());
            // Ollama takes a few seconds to answer once started.
            let host = host.clone();
            rt.spawn(async move {
                for _ in 0..10 {
                    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                    let s = lucent_core::providers::local_ai::status().await;
                    let up = s["running"].as_bool() == Some(true);
                    host.emit("local-ai", s);
                    if up {
                        break;
                    }
                }
            });
        }
        Act::LocalInstall | Act::LocalPull(_) | Act::LocalDelete(_) => {
            let host = host.clone();
            rt.spawn(async move {
                use lucent_core::providers::local_ai;
                let tick = |_: &local_ai::Job| {
                    let host = host.clone();
                    // The status reads the job the download just stored.
                    tokio::spawn(async move { host.emit("local-ai", local_ai::status().await) });
                };
                let r = match &act {
                    Act::LocalInstall => local_ai::install(tick).await,
                    Act::LocalPull(m) => local_ai::pull(m, tick).await,
                    Act::LocalDelete(m) => local_ai::delete(m).await,
                    _ => Ok(()),
                };
                report("local AI", r);
                host.emit("local-ai", local_ai::status().await);
            });
        }
        Act::Chat(id, who, turns, effort) if !lucent_core::providers::chat::keys(&who).is_empty() => {
            let host = host.clone();
            let region = host.settings().providers.minimax_region;
            rt.spawn(async move {
                use lucent_core::{providers::chat, storage::secrets};
                let turns: Vec<chat::Turn> = turns.into_iter().map(|(who, text)| chat::Turn { who, text }).collect();
                let answer = match chat::reply_with_key(&who, &turns, effort, &region, |n| secrets::get(host.db(), n)).await {
                    Ok(text) => serde_json::json!({ "id": id, "who": who, "text": text }),
                    Err(error) => serde_json::json!({ "id": id, "who": who, "error": error }),
                };
                host.emit("chat:reply", answer);
            });
        }
        Act::Chat(id, who, turns, effort) => {
            let host = host.clone();
            // Up to 4 minutes: its own thread, never the act queue.
            slow("chat", move || {
                use lucent_core::providers::chat;
                let turns: Vec<chat::Turn> = turns.into_iter().map(|(who, text)| chat::Turn { who, text }).collect();
                let answer = match chat::reply(&who, &turns, effort) {
                    Ok(text) => serde_json::json!({ "id": id, "who": who, "text": text }),
                    Err(error) => serde_json::json!({ "id": id, "who": who, "error": error }),
                };
                host.emit("chat:reply", answer);
            });
        }
        // Slow or blocking: shell, devices, radios, the whole process list.
        Act::Radio(kind, on) => slow("radio", move || report("radio", telemetry::set_radio(kind, on))),
        Act::Hotspot(on) => slow("hotspot", move || report("hotspot", telemetry::set_hotspot(on))),
        Act::KeyboardLayout(hkl) => slow("keyboard", move || report("keyboard layout", telemetry::set_keyboard_layout(hkl))),
        Act::Eject(id) => {
            let (host, poller) = (host.clone(), poller.clone());
            slow("eject", move || {
                let r = usb::eject(&id);
                host.emit("usb:ejected", serde_json::json!({ "id": id, "error": r.as_ref().err() }));
                poller.now(Need::Usb);
            })
        }
        Act::TrayMenu(..) | Act::PowerMenu => {}
        #[cfg(not(windows))]
        Act::TrayRow(id, row) => {
            let poller = poller.clone();
            slow("tray", move || {
                report("tray menu", tray_icons::menu_click(&id, row));
                poller.now(Need::Tray);
            })
        }
        Act::Tray(id, action) => {
            let poller = poller.clone();
            slow("tray", move || {
                match tray_icons::act(&id, action).map(drop) {
                    Ok(()) => {}
                    // An app whose icon never answers a message has no menu we could open (Bloody, NVIDIA's
                    // container): a plain right click leaves nothing behind, as on Windows' bar — no toast.
                    Err(_) if action == tray_icons::Action::Menu => {}
                    Err(e) => report("tray icon", Err(e)),
                }
                poller.now(Need::Tray);
            })
        }
        Act::TrayPin(name, on) => edit_settings(host, |s| {
            s.tray_pinned.retain(|n| *n != name);
            if on {
                s.tray_pinned.push(name);
            }
        }),
        Act::HideApp(key, name) => {
            edit_settings(host, |s| drop(s.hidden_apps.insert(key, name)));
            let host = host.clone();
            slow("apps", move || host.emit("apps:all", value(&all_apps(&host))))
        }
        Act::NoteDismiss(id) => {
            report("notification", notifications::dismiss(id));
            poller.now(Need::Notifications);
        }
        Act::NotesClear => {
            report("notifications", notifications::clear());
            poller.now(Need::Notifications);
        }
        Act::Launch(t) if t == GAMES_APP => emit("open:games", Value::Null),
        Act::Launch(t) => slow("launch", move || report("launch", apps_enum::launch(&t))),
        Act::BatterySaver(on) => slow("saver", move || report("battery saver", lucent_core::win32::power::set_battery_saver(on))),
        Act::Open(t) => slow("open", move || report("open", apps_enum::shell_open(&t, None))),
        Act::RunAsAdmin(t) => slow("launch", move || report("run as administrator", apps_enum::launch_elevated(&t))),
        Act::OpenPath(p) => slow("open", move || report("open path", app_search::open_path(&p))),
        Act::OpenRecent(p) => slow("recent", move || report("recent", recent::open(&p))),
        Act::Desktop(i) => {
            let host = host.clone();
            slow("desktop", move || match desktops::switch_to(i) {
                Ok(d) => host.emit("desktops", value(&d)),
                Err(e) => report("desktop", Err(e)),
            })
        }
        Act::TaskView => slow("taskview", move || report("task view", desktops::task_view())),
        Act::NewDesktop => {
            let poller = poller.clone();
            slow("desktop", move || {
                report("new desktop", desktops::create());
                poller.now(Need::Desktops);
            })
        }
        Act::ClearRam => {
            let host = host.clone();
            slow("ram", move || host.emit("ram:cleared", serde_json::json!(working_set::trim_all_working_sets())))
        }
        Act::PowerIn(a, minutes) => {
            power::plan(a, minutes);
            emit("power:plan", Value::Bool(true));
        }
        Act::PowerCancel => {
            power::cancel_plan();
            emit("power:plan", Value::Bool(false));
        }
        Act::Power(a) => slow("power", move || report("power", power::run(a))),
        Act::AllApps => {
            let host = host.clone();
            slow("apps", move || host.emit("apps:all", value(&all_apps(&host))))
        }
        Act::Uninstall(target, name) => uninstall(target, name),
        Act::LoadProfiles => {
            let ps = lucent_core::storage::profiles::Profiles::load(host.db());
            emit("profiles", serde_json::json!({ "active": ps.active, "names": ps.names() }));
        }
        Act::RunMode(id) => {
            let host = host.clone();
            slow("mode", move || crate::modes::run(&host, id))
        }
        Act::StartupMode => {
            let host = host.clone();
            slow("mode", move || crate::modes::run_startup(&host))
        }
        Act::Profile(_) => {}
        Act::Pin(..) | Act::PinStart(..) | Act::UnpinStart(_) | Act::StartPinColor(..) | Act::LucentSettings | Act::Toast(_) => {}
        Act::Secret(name, mut v) => {
            if name == "ics_urls" && !v.is_empty() {
                v = lucent_core::providers::ical_parser::add_feeds(&secrets::get(host.db(), name).unwrap_or_default(), &v);
            }
            report("secret", secrets::set(host.db(), name, &v));
            emit("secrets", value(&secrets::names(host.db())));
            refresh_all(host, rt);
        }
        Act::Geocode(target, q, lang) => {
            let host = host.clone();
            rt.spawn(async move {
                let r = api_poller::geocode(&q, lang).await;
                host.emit("geocode", serde_json::json!({ "target": target, "query": q, "places": r.as_ref().ok(), "error": r.as_ref().err() }));
            });
        }
        Act::Mosques(q) => {
            let host = host.clone();
            rt.spawn(async move {
                let r = prayer_times::search(&api_poller::CLIENT, &q).await;
                host.emit("mosques", serde_json::json!({ "query": q, "list": r.as_ref().ok().map(value), "error": r.as_ref().err() }));
            });
        }
        Act::StartImage(owner, title) => {
            let host = host.clone();
            slow("start-image", move || report("start image", start_image(&host, owner, &title)));
        }
        Act::FrameImage(owner, instance, title) => {
            let host = host.clone();
            slow("frame-image", move || report("image frame", frame_image(&host, owner, &instance, &title)));
        }
        Act::AppIcon(owner, id, title) => {
            let host = host.clone();
            slow("app-icon", move || {
                let r = pick_bytes(owner, &title).and_then(|p| {
                    let Some((ext, bytes)) = p else { return Ok(()) };
                    let old = host.settings().app_icons.get(&id).cloned();
                    let name = media::save(&ext, &bytes, old.as_deref())?;
                    edit_settings(&host, |s| {
                        s.app_icons.insert(id, name);
                    });
                    Ok(())
                });
                report("app icon", r)
            });
        }
        Act::GameAdd(path, name) => {
            report("launcher", games::add(host.db(), &path, Some(&name)));
            poller.now(Need::Games);
        }
        Act::GamePick(owner, title) => {
            let (host, poller) = (host.clone(), poller.clone());
            slow("game-pick", move || {
                let r = crate::overlay::pick_program(owner, &title).and_then(|p| p.map_or(Ok(()), |p| games::add(host.db(), &p.to_string_lossy(), None)));
                report("launcher", r);
                poller.now(Need::Games);
            })
        }
        Act::WallpaperSet(src, screen) => {
            let poller = poller.clone();
            slow("wallpaper", move || {
                report("wallpaper", show_wallpaper(&src, screen));
                poller.now(Need::Wallpapers);
            })
        }
        Act::WallpaperAdd(owner, title, screen) => {
            let poller = poller.clone();
            slow("wallpaper-pick", move || {
                let r = crate::overlay::pick_image(owner, &title).and_then(|p| p.map_or(Ok(()), |p| show_wallpaper(&crate::ui::wallpaper::add(&p)?.to_string_lossy(), screen)));
                report("wallpaper", r);
                poller.now(Need::Wallpapers);
            })
        }
        Act::WallpaperBack => {
            let poller = poller.clone();
            slow("wallpaper-back", move || {
                report("wallpaper", wallpaper_back());
                poller.now(Need::Wallpapers);
            })
        }
        Act::WallpaperFolder => slow("wallpaper-folder", move || {
            let r = lucent_core::win32::wallpaper::folder().ok_or("no Pictures folder".to_string()).and_then(|d| {
                std::fs::create_dir_all(&d).map_err(|e| e.to_string())?;
                app_search::open_path(&d.to_string_lossy())
            });
            report("wallpaper", r);
        }),
        Act::GameRemove(launch, args) => {
            report("launcher", games::remove(host.db(), &launch, &args));
            emit("games:hidden", value(&games::hidden_count(host.db())));
            poller.now(Need::Games);
        }
        Act::GameRestore => {
            report("launcher", games::restore(host.db()));
            emit("games:hidden", value(&0));
            poller.now(Need::Games);
        }
        Act::GameHidden => emit("games:hidden", value(&games::hidden_count(host.db()))),
        Act::GameBoost => {
            let host = host.clone();
            slow("boost", move || boost(&host))
        }
        Act::PlayGame(target, args) => {
            let host = host.clone();
            slow("play", move || {
                boost(&host);
                report("launch game", open_game(&target, &args));
            })
        }
        Act::ShowPlayer(source) => slow("player", move || report("show player", apps_enum::show_player(&source))),
        Act::DarkMode(on) => slow("dark mode", move || report("dark mode", lucent_core::win32::color_mode::set_dark(on))),
        Act::AppIconReset(id) => {
            if let Some(name) = host.settings().app_icons.get(&id).cloned() {
                media::delete(&name);
            }
            edit_settings(host, |s| {
                s.app_icons.remove(&id);
            });
        }
        Act::FolderImage(owner, instance, title) => {
            let host = host.clone();
            slow("folder-image", move || report("folder picture", folder_image(&host, owner, &instance, &title)));
        }
        Act::CustomAppImport(owner, title) => {
            let host = host.clone();
            slow("custom-app-import", move || report("import custom app", import_custom_app(&host, owner, &title).map(|_| ())));
        }
        Act::FolderImportApp(owner, instance, title) => {
            let host = host.clone();
            slow("folder-import-app", move || report("folder import app", folder_import_app(&host, owner, &instance, &title)));
        }
        Act::FloatPick(owner, title) => {
            let host = host.clone();
            slow("float-pick", move || report("floating picture", pick_bytes(owner, &title).and_then(|p| p.map_or(Ok(()), |(ext, b)| float_add(&host, &ext, &b)))));
        }
        Act::FloatFiles(paths) => {
            let host = host.clone();
            slow("float-files", move || {
                for p in paths.iter().take(8) {
                    let path = std::path::Path::new(p);
                    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
                    let ok = std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() <= media::MAX_BYTES as u64);
                    if ok {
                        report("floating picture", std::fs::read(path).map_err(|e| e.to_string()).and_then(|b| float_add(&host, &ext, &b)));
                    }
                }
            });
        }
        Act::FloatCopy(name) => {
            let host = host.clone();
            slow("float-copy", move || {
                let r = media::read(&name).ok_or_else(|| "picture unreadable".to_string());
                report("floating picture", r.and_then(|(b, _)| float_add(&host, name.rsplit('.').next().unwrap_or("png"), &b)))
            });
        }
        Act::RefreshAll => refresh_all(host, rt),
        Act::UpdateCheck => {
            rt.spawn(crate::update::check(host.clone()));
        }
        Act::UpdateNow => {
            rt.spawn(crate::update::update_now(host.clone()));
        }
        Act::UpdateDownload => {
            rt.spawn(crate::update::download(host.clone()));
        }
        Act::DiagExport(owner, lang) => {
            let host = host.clone();
            let lang = lucent_core::i18n::Lang::parse(lang);
            slow("diagnostics", move || report("diagnostics export", crate::diag::export(&host, owner, lang)));
        }
        Act::StartTile(slot, id) => edit_settings(host, |s| s.set_start_tile(slot, &id)),
        Act::SiteIcon(url) => {
            let host = host.clone();
            rt.spawn(async move {
                match site_icon::fetch(&url).await {
                    Ok(()) => host.emit("siteicon", Value::String(url)),
                    // Not the address: it is the user's own, and this goes to the log.
                    Err(e) => report("site icon", Err(e)),
                }
            });
        }
        Act::PickStartFolder(slot, title) => {
            let host = host.clone();
            slow("start-folder", move || {
                let r = crate::overlay::pick_folder(0, &title).map(|p| {
                    let Some(p) = p else { return };
                    let path = p.to_string_lossy();
                    let name = p.file_name().map_or_else(|| path.clone(), |n| n.to_string_lossy());
                    edit_settings(&host, |s| s.set_start_tile(slot, &format!("folder\t{path}\t{name}")));
                });
                report("start folder", r)
            });
        }
        Act::StartReset => edit_settings(host, |s| s.reset_start_layout()),
        Act::StartSwap(footer, a, b) => edit_settings(host, |s| s.swap_start(footer, a, b)),
        Act::Dnd(on) => edit_settings(host, |s| s.do_not_disturb = on),
        Act::Flag(name, on) => edit_settings(host, |s| match name {
            "clear" => s.clear_mode = on,
            "ambiance" => s.music_ambiance = on,
            "bulge" => s.glass_bulge = on,
            "capture" => s.capture_visible = on,
            "autohide" => s.auto_hide_dock = on,
            "eco" => s.eco_mode = on,
            "winsettings" => s.start_show_windows_settings = on,
            "discord" => s.start_show_discord = on,
            _ => {}
        }),
        Act::PrayerAlerts(keys) => edit_settings(host, |s| s.prayer.alerts = keys),
        Act::PrayerReminder(m) => edit_settings(host, |s| s.prayer.reminder_minutes = m),
        Act::PrayerPlace(p) => edit_settings(host, |s| match p {
            PrayerPlace::Mosque { slug, name } => {
                s.prayer.source = "mawaqit".into();
                s.prayer.mosque_slug = slug;
                s.prayer.mosque_name = name;
            }
            PrayerPlace::City { name, lat, lon } => {
                s.prayer.source = "city".into();
                s.prayer.city = name;
                (s.prayer.latitude, s.prayer.longitude) = (lat, lon);
            }
        }),
        Act::WifiDisconnect => {
            let poller = poller.clone();
            slow("wifi", move || {
                report("wifi", wifi::disconnect());
                poller.now(Need::Wifi);
            })
        }
        Act::WifiConnect(ssid) => {
            let poller = poller.clone();
            slow("wifi", move || {
                if let Err(e) = wifi::connect(&ssid) {
                    // A secured network without a profile: Windows' page asks for the password.
                    if e == "password" {
                        report("wifi page", apps_enum::shell_open("ms-settings:network-wifi", None));
                    } else {
                        report("wifi", Err(e));
                    }
                }
                poller.now(Need::Wifi);
            })
        }
    }
}
