//! Runs a mode of the Start menu (`lucent_core::storage::modes`): sound first, then the bar and Windows' switches, then
//! the apps, then the music. A step that fails never stops the next ones; the toast at the end names what failed.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use lucent_core::host::HostRef;
use lucent_core::i18n::{Lang, bi, ui};
use lucent_core::storage::modes::{self, Device, Mode};
use lucent_core::storage::profiles::Profiles;
use lucent_core::win32::media_smtc::{self, MediaCommand};
use lucent_core::win32::{apps_enum, audio, brightness, color_mode, microphone, os};

use crate::widgets::act::edit_settings;

/// `kv`: the Windows session a startup mode was last looked for in.
const KV_SESSION: &str = "modes_session";
/// How long a player gets to show up after its app opened, and a link to start playing by itself.
const PLAYER_WAIT: Duration = Duration::from_secs(20);
const LINK_WAIT: Duration = Duration::from_secs(8);
/// Windows' media service answers a moment after Lucent first asks it.
const MEDIA_WAIT: Duration = Duration::from_secs(2);

/// Polls `ok` until it holds or `max` passed.
fn wait(max: Duration, ok: impl Fn() -> bool) -> bool {
    let end = Instant::now() + max;
    while !ok() {
        if Instant::now() >= end {
            return false;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    true
}

/// Blocking (up to half a minute with music): its own thread.
pub fn run(host: &HostRef, id: u64) {
    static BUSY: AtomicBool = AtomicBool::new(false);
    let Some(m) = modes::parse(&host.db().get_note(modes::NOTE)).into_iter().find(|m| m.id == id) else { return };
    // A second click while it still starts would open and toggle everything twice.
    if BUSY.swap(true, Ordering::AcqRel) {
        return;
    }
    let lang = Lang::parse(&host.settings().language);
    let errors = apply(host, &m, lang);
    BUSY.store(false, Ordering::Release);
    for e in &errors {
        lucent_core::diagnostics::note("mode", "error", e);
    }
    host.emit("mode:done", serde_json::json!({ "name": m.name, "errors": errors }));
}

/// The mode marked « at startup », once per Windows session: an update or a crash that restarts Lucent runs nothing.
pub fn run_startup(host: &HostRef) {
    let Some(session) = os::logon_time().map(|t| t.to_string()) else { return };
    if host.db().kv_get(KV_SESSION).as_deref() == Some(&session) {
        return;
    }
    // Not written down = it would run again at the next restart: leave it.
    if host.db().kv_set(KV_SESSION, &session).is_err() {
        return;
    }
    if let Some(m) = modes::parse(&host.db().get_note(modes::NOTE)).into_iter().find(|m| m.at_startup) {
        run(host, m.id);
    }
}

fn use_device(d: &Device, inputs: bool, lang: Lang) -> Result<(), String> {
    let there = || {
        let s = audio::latest();
        (if inputs { s.inputs } else { s.devices }).iter().any(|x| x.id == d.id)
    };
    // At sign-in the sound service and Bluetooth headsets come a little after Lucent.
    if !wait(Duration::from_secs(8), there) {
        return Err(bi(lang, "{name} n'est pas connecté", "{name} is not connected").replace("{name}", &d.name));
    }
    audio::set_default_device(d.id.clone()).map(drop)
}

fn apply(host: &HostRef, m: &Mode, lang: Lang) -> Vec<String> {
    // The widgets start these when they need them: a bar without them, or a sign-in, has not yet.
    audio::start(host.clone());
    if m.play.is_some() {
        media_smtc::start(host.clone());
    }
    let mut errors = Vec::new();
    let mut step = |what: &str, r: Result<(), String>| {
        if let Err(e) = r {
            errors.push(if what.is_empty() { e } else { format!("{what}: {e}") });
        }
    };
    // The bar profile first: it brings its own settings, which the switches below then change.
    if let Some(p) = &m.profile {
        let ps = Profiles::load(host.db());
        if !ps.list.iter().any(|q| q.name == *p) {
            step(bi(lang, "Profil", "Profile"), Err(p.clone()));
        } else if ps.active.as_ref() != Some(p) {
            host.emit("mode:profile", p.as_str().into());
            wait(Duration::from_secs(3), || Profiles::load(host.db()).active.as_ref() == Some(p));
        }
    }
    let mut output_ok = true;
    if let Some(d) = &m.output {
        let r = use_device(d, false, lang);
        output_ok = r.is_ok();
        step("", r);
    }
    // The volume is meant for that output: never on the speakers in place of a missing headset.
    if let Some(v) = m.volume.filter(|_| output_ok) {
        wait(Duration::from_secs(8), || audio::latest().available);
        step(ui(lang, "volume.title"), audio::set_volume(v).map(drop));
    }
    if let Some(d) = &m.input {
        step("", use_device(d, true, lang));
    }
    if let Some(on) = m.mic_muted {
        match microphone::set_mute(on) {
            Ok(s) => host.emit("mic", serde_json::to_value(s).unwrap_or_default()),
            Err(e) => step(ui(lang, "widget.mic.name"), Err(e)),
        }
    }
    if let Some(v) = m.brightness {
        for d in brightness::list() {
            step(&d.name, brightness::set(&d.id, v).map(drop));
        }
    }
    if let Some(on) = m.dnd {
        edit_settings(host, |s| s.do_not_disturb = on);
    }
    if let Some(on) = m.dark {
        step(bi(lang, "Mode sombre", "Dark mode"), color_mode::set_dark(on));
    }
    // Quiet before anything opens.
    if m.play == Some(false) && wait(MEDIA_WAIT, playing) {
        step(ui(lang, "common.pause"), media_smtc::send(MediaCommand::Pause));
    }
    for a in &m.apps {
        if a.path == crate::widgets::act::GAMES_APP {
            host.emit("open:games", serde_json::Value::Null);
        } else {
            step(&a.name, apps_enum::launch(&a.path));
        }
    }
    let linked = !m.link.trim().is_empty();
    if linked {
        step("", open_link(&m.link, lang));
    }
    if m.play == Some(true) {
        step(ui(lang, "common.play"), play(linked, !m.apps.is_empty()));
    }
    errors
}

fn open_link(raw: &str, lang: Lang) -> Result<(), String> {
    let bad = || bi(lang, "Lien non reconnu : une page web ou une adresse Spotify", "Unknown link: a web page or a Spotify address").to_string();
    let target = modes::link_target(raw).ok_or_else(bad)?;
    // No Spotify app: the page it came from.
    apps_enum::shell_open(&target, None).or_else(|e| if target.starts_with("spotify:") && raw.trim().starts_with("https://") { apps_enum::shell_open(raw.trim(), None) } else { Err(e) })
}

fn playing() -> bool {
    media_smtc::latest().status == "Playing"
}

/// shortcut: the player Windows puts first gets « play » (a paused browser tab can beat a music app just opened), pick a
/// player per mode if users ask.
fn play(linked: bool, opened: bool) -> Result<(), String> {
    // The link's own page or player starts by itself most of the time: pressing play then would resume something else.
    if wait(if linked { LINK_WAIT } else { Duration::ZERO }, playing) {
        return Ok(());
    }
    let wait_for = if linked || opened { PLAYER_WAIT } else { MEDIA_WAIT };
    let known = wait(wait_for, || media_smtc::latest().available);
    if playing() || (known && media_smtc::send(MediaCommand::Play).is_ok()) {
        return Ok(());
    }
    // A player that tells Windows nothing before its first song (Spotify just opened) still hears the keyboard's key.
    media_smtc::press_play_key()
}
