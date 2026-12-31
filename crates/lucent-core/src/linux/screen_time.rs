//! Time spent per app: the window in front, once a second, while somebody is there.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use chrono::{Local, Timelike};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, QueueHandle};
use wayland_protocols::ext::idle_notify::v1::client::{ext_idle_notification_v1::{self, ExtIdleNotificationV1}, ext_idle_notifier_v1::ExtIdleNotifierV1};

use super::apps_enum;
use crate::host::HostRef;

const IDLE_CUTOFF_MS: u32 = 5 * 60 * 1000;
const FLUSH_EVERY: Duration = Duration::from_secs(15);
static IDLE: AtomicBool = AtomicBool::new(false);

struct State;

impl Dispatch<ExtIdleNotificationV1, ()> for State {
    fn event(_: &mut Self, _: &ExtIdleNotificationV1, e: ext_idle_notification_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match e {
            ext_idle_notification_v1::Event::Idled => IDLE.store(true, Ordering::Relaxed),
            ext_idle_notification_v1::Event::Resumed => IDLE.store(false, Ordering::Relaxed),
            _ => {}
        }
    }
}
impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(_: &mut Self, _: &wl_registry::WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}
wayland_client::delegate_noop!(State: ExtIdleNotifierV1);
wayland_client::delegate_noop!(State: ignore wl_seat::WlSeat);

/// Nobody touches the mouse or the keyboard.
fn watch_idle() -> Option<()> {
    let c = Connection::connect_to_env().ok()?;
    let (globals, mut queue) = registry_queue_init::<State>(&c).ok()?;
    let qh = queue.handle();
    let notifier: ExtIdleNotifierV1 = globals.bind(&qh, 1..=1, ()).ok()?;
    let seat: wl_seat::WlSeat = globals.bind(&qh, 1..=1, ()).ok()?;
    let _watch = notifier.get_idle_notification(IDLE_CUTOFF_MS, &seat, &qh, ());
    while queue.blocking_dispatch(&mut State).is_ok() {}
    None
}

/// The address of a browser's tab is not shared on Linux.
pub(crate) fn youtube_music_url() -> Option<String> {
    None
}

pub fn start(app: HostRef) {
    let _ = std::thread::Builder::new().name("lucent-idle".into()).spawn(watch_idle);
    let _ = std::thread::Builder::new().name("lucent-screentime".into()).spawn(move || {
        let mut pending: HashMap<(String, u32, String, String), i64> = HashMap::new();
        let (mut last_flush, mut last_prune) = (Instant::now(), None::<Instant>);
        loop {
            std::thread::sleep(Duration::from_secs(1));
            let front = lucent_win::desk::active();
            if front != 0 && !IDLE.load(Ordering::Relaxed) {
                if let Some(w) = apps_enum::enumerate_windows().into_iter().find(|w| w.hwnd.0 as isize == front) {
                    let label = w.entry.map(|e| e.name).unwrap_or_else(|| apps_enum::display_name(&w.exe, &w.app_id));
                    let now = Local::now();
                    *pending.entry((now.format("%Y-%m-%d").to_string(), now.hour(), label, String::new())).or_insert(0) += 1;
                }
            }
            if last_flush.elapsed() >= FLUSH_EVERY && !pending.is_empty() {
                let entries: Vec<_> = pending.drain().map(|((d, h, a, dm), s)| (d, h, a, dm, s)).collect();
                if let Err(err) = app.db().add_screen_time(&entries) {
                    eprintln!("[lucent] screen time flush failed: {err}");
                }
                last_flush = Instant::now();
            }
            if last_prune.is_none_or(|p| p.elapsed() >= Duration::from_secs(3600)) {
                let _ = app.db().prune_screen_time(60);
                last_prune = Some(Instant::now());
            }
        }
    });
}
