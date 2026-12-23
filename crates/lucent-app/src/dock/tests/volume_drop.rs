use super::*;
use crate::dock::volume::{LEVEL_EXT, Of};

const DT: f32 = 1.0 / 60.0;

/// Steps until the drop rests or is gone; returns its highest point.
fn settle(d: &mut Dock, now: &mut Instant) -> f32 {
    let mut top = 0.0f32;
    for _ in 0..240 {
        *now += Duration::from_secs_f32(DT);
        let (moving, _) = d.step_volume(DT, *now, false);
        top = top.max(d.volume.as_ref().map_or(0.0, |v| v.out));
        if !moving {
            return top;
        }
    }
    panic!("the drop never rests");
}

fn glass_dock() -> Dock {
    let mut d = dock(Lang::En);
    d.settings.volume_drop = true;
    d.widgets.data.apply("mixer", serde_json::json!([{ "pid": 42, "exe": "b.exe", "volume": 50.0, "isSystem": false }]));
    d
}

#[test]
fn the_drop_comes_out_rests_and_sinks_back() {
    let mut d = glass_dock();
    assert!(d.app_volume("b", 1.0) && d.dropping());
    let mut now = Instant::now();
    let top = settle(&mut d, &mut now);
    assert!(top > 1.02 && top < 1.2, "a little overshoot: {top}");
    let (b, _) = d.volume_blob().unwrap();
    let pill = d.pill();
    assert!((pill[0] + pill[2] / 2.0 + b[0] - centre(&d, "b").0).abs() < 0.5 && b[1] < -d.size.height / 2.0, "over its icon, off the bar: {b:?}");
    // Another notch keeps it out, where it is; at rest nothing is drawn until it goes.
    d.show_volume(Of::App("b".into()), 60.0, false, now);
    settle(&mut d, &mut now);
    assert!(d.volume.as_ref().unwrap().out > 0.95);
    assert!(d.step_volume(DT, now, false).1.is_some_and(|t| t > 0.5));
    now += Duration::from_secs_f32(VOL_SHOWN);
    settle(&mut d, &mut now);
    assert!(d.volume.is_none() && !d.dropping() && d.volume_blob().is_none());
}

#[test]
fn without_animations_it_shows_and_goes_at_once() {
    let mut d = glass_dock();
    let now = Instant::now();
    d.show_volume(Of::App("b".into()), 30.0, false, now);
    let (moving, wake) = d.step_volume(DT, now, true);
    assert!(!moving && wake.is_some_and(|t| t > 1.0) && d.volume.as_ref().unwrap().out == 1.0);
    d.step_volume(DT, now + Duration::from_secs_f32(VOL_SHOWN), true);
    assert!(d.volume.is_none());
}

#[test]
fn another_volume_waits_for_the_drop_to_sink() {
    let mut d = glass_dock();
    let mut now = Instant::now();
    d.show_volume(Of::App("a".into()), 30.0, false, now);
    settle(&mut d, &mut now);
    let from = d.volume.as_ref().unwrap().x;
    d.show_volume(Of::App("c".into()), 70.0, false, now);
    let mut low = 1.0f32;
    for _ in 0..60 {
        now += Duration::from_secs_f32(DT);
        d.step_volume(DT, now, false);
        let v = d.volume.as_ref().unwrap();
        if v.now.of == Of::App("a".into()) {
            assert_eq!(v.x, from, "it does not slide along the bar");
        }
        low = low.min(v.out);
    }
    let v = d.volume.as_ref().unwrap();
    assert!(v.now.of == Of::App("c".into()) && v.now.value == 70.0 && v.out > 0.95 && v.x > from + 10.0 && low < 0.05);
}

#[test]
fn an_icon_that_goes_away_takes_its_drop_with_it() {
    let mut d = glass_dock();
    let mut now = Instant::now();
    d.show_volume(Of::App("b".into()), 30.0, false, now);
    settle(&mut d, &mut now);
    d.set_apps(Vec::new());
    d.frame(DT, &mut Fixed, 1.0);
    settle(&mut d, &mut now);
    assert!(d.volume.is_none());
}

#[test]
fn the_volume_keys_get_the_longer_drop_in_the_middle() {
    let mut d = glass_dock();
    assert!(d.show_master_volume(40, false));
    let mut now = Instant::now();
    settle(&mut d, &mut now);
    let (b, ext) = d.volume_blob().unwrap();
    assert!(b[0].abs() < 0.5 && (ext - LEVEL_EXT).abs() < 0.5);
    assert!((d.volume.as_ref().unwrap().fill - 0.4).abs() < 0.01);
    // Muted: the level empties.
    d.show_volume(Of::Master, 40.0, true, now);
    settle(&mut d, &mut now);
    assert!(d.volume.as_ref().unwrap().fill < 0.01);
}

#[test]
fn off_or_without_a_bar_to_come_out_of_the_old_badge_stays() {
    let set: [fn(&mut Settings); 4] = [|s| s.volume_drop = false, |s| s.position = "left".into(), |s| s.clear_mode = true, |s| s.theme = "transparent".into()];
    for set in set {
        let mut d = glass_dock();
        d.settings.volume_keys = true;
        d.settings.auto_hide_dock = false;
        assert!(d.settings.takes_volume_keys());
        set(&mut d.settings);
        assert!(d.app_volume("b", 1.0) && d.app_vol.is_some() && d.volume.is_none());
        assert!(!d.show_master_volume(40, false) && !d.settings.takes_volume_keys());
    }
    // A hidden bar would change the volume without showing it.
    let s = Settings { volume_drop: true, volume_keys: true, auto_hide_dock: true, ..Settings::default() };
    assert!(s.glass_volume() && !s.takes_volume_keys());
}

#[test]
fn the_wheel_over_the_music_shows_its_volume_over_the_tile() {
    let mut d = glass_dock();
    d.set_layout(vec![Item { instance: "song".into(), widget: "media".into(), span: Span::Two }]);
    d.widgets.data.apply("mixer", serde_json::json!([{ "pid": 7, "exe": "spotify.exe", "volume": 50.0, "isSystem": false }]));
    d.widgets.data.apply("media:state", serde_json::json!({ "available": true, "sourceApp": "spotify.exe", "artist": "Artist", "title": "Title", "status": "Paused", "durationMs": 10000 }));
    for _ in 0..5 {
        d.frame(1.0, &mut Fixed, 1.0);
    }
    let r = d.rect_of(&Key::Widget(0), d.widgets.widths[0]);
    d.pointer_move((r[0] + 6.0, r[1] + r[3] / 2.0));
    d.frame(DT, &mut Fixed, 1.0);
    d.wheel(0.0, 1.0);
    let f = d.frame(DT, &mut Fixed, 1.0);
    assert!(f.acts.iter().any(|a| matches!(a, Act::AppVolume(7, _))) && f.moving);
    assert_eq!(d.volume.as_ref().map(|v| v.now.of.clone()), Some(Of::Tile("song".into())));
    d.frame(DT, &mut Fixed, 1.0);
    assert!((d.volume.as_ref().unwrap().x - (r[0] + r[2] / 2.0)).abs() < 1.0);
}
