//! « Thème jour et nuit » and « Couleur d'accent de Windows »: which of the two themes shows now, and keeping the
//! theme, its two slots and the accent in step whenever the settings change.

use chrono::{Local, Utc};

use crate::providers::sun::{SunDay, sun_day};
use crate::storage::settings::Settings;

/// Whether it is night for `s.auto_theme` (None while it is off).
pub fn night_now(s: &Settings) -> Option<bool> {
    match s.auto_theme.as_str() {
        "windows" => Some(crate::win32::color_mode::dark().unwrap_or(false)),
        "sun" => Some(is_night(&sun_day(s.providers.weather_latitude, s.providers.weather_longitude, Local::now().date_naive()), Utc::now().timestamp_millis())),
        _ => None,
    }
}

/// Before sunrise or after sunset (polar night: always; midnight sun: never). Pure.
pub fn is_night(day: &SunDay, now_ms: i64) -> bool {
    match (day.polar, day.sunrise, day.sunset) {
        ("night", ..) => true,
        (_, Some(rise), Some(set)) => now_ms < rise || now_ms >= set,
        _ => false,
    }
}

/// After `old` became `new`, with `night` the part of the day now (None: day and night themes off). Pure.
/// - Just turned on: the theme shown is the day one, Obsidian the night one (Pure Black when the day is Obsidian).
/// - A theme picked by hand becomes the one for this part of the day.
/// - Otherwise the theme for this part of the day shows (its slot was changed, or day turned to night).
pub fn sync_day_night(old: &Settings, new: &mut Settings, night: Option<bool>) {
    let Some(night) = night else { return };
    if new.day_theme.is_empty() {
        new.day_theme = new.theme.clone();
    }
    if new.night_theme.is_empty() {
        new.night_theme = if new.day_theme == "obsidian" { "black" } else { "obsidian" }.into();
    }
    let turned_on = old.auto_theme != new.auto_theme;
    if new.theme != old.theme && !turned_on {
        let slot = if night { &mut new.night_theme } else { &mut new.day_theme };
        slot.clone_from(&new.theme);
    } else {
        new.theme = if night { new.night_theme.clone() } else { new.day_theme.clone() };
    }
}

/// The accent follows Windows' while « Couleur d'accent de Windows » is on; picking a swatch turns it off. Windows'
/// own colour arriving is not a pick (the look is synced once more when it is applied).
pub fn sync_accent(old: &Settings, new: &mut Settings, windows: Option<String>) {
    if !new.accent_windows {
        return;
    }
    let picked = new.accent != old.accent && old.accent_windows && windows.as_deref().is_none_or(|a| !new.accent.eq_ignore_ascii_case(a));
    if picked {
        new.accent_windows = false;
    } else if let Some(a) = windows {
        new.accent = a;
    }
}

/// « Take the color from »: `found` is the theme made from the source `old` was following (None: not read yet). A theme
/// picked by hand turns it off, and so do day and night themes; turning it on turns those off.
pub fn sync_follow(old: &Settings, new: &mut Settings, found: Option<&str>) {
    if new.bar_follow == "off" {
        return;
    }
    if new.auto_theme != "off" {
        if new.auto_theme != old.auto_theme {
            new.bar_follow = "off".into();
            return;
        }
        new.auto_theme = "off".into();
    }
    // Another source: what was read before is not its colour.
    let Some(found) = found.filter(|_| old.bar_follow == new.bar_follow) else { return };
    if new.theme != old.theme && new.theme != found {
        new.bar_follow = "off".into();
    } else {
        new.theme = found.into();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on(theme: &str) -> Settings {
        Settings { theme: theme.into(), ..Settings::default() }
    }

    #[test]
    fn turning_on_keeps_the_day_look_and_gives_a_dark_night() {
        let old = on("frost");
        let mut new = Settings { auto_theme: "windows".into(), ..old.clone() };
        sync_day_night(&old, &mut new, Some(false));
        assert_eq!((new.theme.as_str(), new.day_theme.as_str(), new.night_theme.as_str()), ("frost", "frost", "obsidian"));
        // At night it switches at once.
        let mut new = Settings { auto_theme: "windows".into(), ..on("obsidian") };
        sync_day_night(&on("obsidian"), &mut new, Some(true));
        assert_eq!((new.theme.as_str(), new.night_theme.as_str()), ("black", "black"));
    }

    #[test]
    fn a_hand_pick_becomes_this_part_of_the_day_and_the_other_comes_back_later() {
        let old = Settings { auto_theme: "sun".into(), day_theme: "frost".into(), night_theme: "obsidian".into(), ..on("obsidian") };
        let mut new = Settings { theme: "cobalt".into(), ..old.clone() };
        sync_day_night(&old, &mut new, Some(true));
        assert_eq!((new.theme.as_str(), new.night_theme.as_str(), new.day_theme.as_str()), ("cobalt", "cobalt", "frost"));
        // Morning: nothing changed by hand, the day theme shows.
        let mut morning = new.clone();
        sync_day_night(&new, &mut morning, Some(false));
        assert_eq!(morning.theme, "frost");
        // Applied, the change is synced once more against the old settings: nothing moves.
        let mut twice = morning.clone();
        sync_day_night(&new, &mut twice, Some(false));
        assert_eq!((twice.theme.as_str(), twice.day_theme.as_str(), twice.night_theme.as_str()), ("frost", "frost", "cobalt"));
        // The night slot changed by day: the theme shown stays the day one.
        let mut slot = Settings { night_theme: "rose".into(), ..morning.clone() };
        sync_day_night(&morning, &mut slot, Some(false));
        assert_eq!(slot.theme, "frost");
        // Off: nothing moves.
        let mut off = Settings { theme: "teal".into(), auto_theme: "off".into(), ..morning.clone() };
        sync_day_night(&morning, &mut off, None);
        assert_eq!((off.theme.as_str(), off.day_theme.as_str()), ("teal", "frost"));
    }

    #[test]
    fn the_bar_follows_a_source_until_a_theme_is_picked() {
        let off = on("black");
        // Just turned on: nothing read yet, day and night themes stop.
        let mut new = Settings { bar_follow: "wallpaper".into(), auto_theme: "off".into(), ..off.clone() };
        sync_follow(&off, &mut new, Some("custom/#111111"));
        assert_eq!((new.theme.as_str(), new.bar_follow.as_str()), ("black", "wallpaper"));
        // The colour arrives, then another one.
        for id in ["custom/#202A44/#33506B", "custom/#3A1010/#6B3030"] {
            let old = new.clone();
            sync_follow(&old, &mut new, Some(id));
            assert_eq!((new.theme.as_str(), new.bar_follow.as_str()), (id, "wallpaper"));
        }
        // A theme picked by hand wins.
        let old = new.clone();
        let mut picked = Settings { theme: "beige".into(), ..new.clone() };
        sync_follow(&old, &mut picked, Some(&old.theme));
        assert_eq!((picked.theme.as_str(), picked.bar_follow.as_str()), ("beige", "off"));
        // Day and night themes and a source never fight: the last one turned on stays.
        let mut night = Settings { auto_theme: "sun".into(), ..old.clone() };
        sync_follow(&old, &mut night, Some(&old.theme));
        assert_eq!((night.auto_theme.as_str(), night.bar_follow.as_str()), ("sun", "off"));
        let sun = Settings { auto_theme: "sun".into(), ..off.clone() };
        let mut source = Settings { bar_follow: "lights".into(), ..sun.clone() };
        sync_follow(&sun, &mut source, None);
        assert_eq!((source.auto_theme.as_str(), source.bar_follow.as_str()), ("off", "lights"));
    }

    #[test]
    fn night_is_outside_sunrise_to_sunset() {
        let day = SunDay { sunrise: Some(1_000), sunset: Some(5_000), solar_noon: 3_000, polar: "" };
        assert_eq!([500, 1_000, 4_999, 5_000].map(|t| is_night(&day, t)), [true, false, false, true]);
        assert!(is_night(&SunDay { sunrise: None, sunset: None, solar_noon: 0, polar: "night" }, 0));
        assert!(!is_night(&SunDay { sunrise: None, sunset: None, solar_noon: 0, polar: "day" }, 0));
    }

    #[test]
    fn the_windows_accent_follows_until_a_swatch_is_picked() {
        let old = Settings { accent_windows: true, accent: "#0078D7".into(), ..Settings::default() };
        let mut new = old.clone();
        sync_accent(&old, &mut new, Some("#E81123".into()));
        assert_eq!((new.accent.as_str(), new.accent_windows), ("#E81123", true));
        // Applying that change syncs once more against the old settings: still following.
        let mut again = new.clone();
        sync_accent(&old, &mut again, Some("#E81123".into()));
        assert_eq!((again.accent.as_str(), again.accent_windows), ("#E81123", true));
        let mut pick = Settings { accent: "#30D158".into(), ..new.clone() };
        sync_accent(&new, &mut pick, Some("#E81123".into()));
        assert_eq!((pick.accent.as_str(), pick.accent_windows), ("#30D158", false));
        // Turned on: Windows' colour at once.
        let off = Settings { accent_windows: false, ..pick.clone() };
        let mut turned = Settings { accent_windows: true, ..pick.clone() };
        sync_accent(&off, &mut turned, Some("#E81123".into()));
        assert_eq!(turned.accent, "#E81123");
    }
}
