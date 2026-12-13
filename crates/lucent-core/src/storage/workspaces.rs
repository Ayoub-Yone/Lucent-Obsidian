//! Rules are ordered. Every condition of a rule must match, and the first match wins.
//! Only this document is portable. Paths, notes and account settings stay in the profiles database.

use serde::{Deserialize, Serialize};

pub const MAX_RULES: usize = 64;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Window {
    #[default]
    Any,
    Game,
    Fullscreen,
    Maximized,
    Desktop,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Power {
    #[default]
    Any,
    Battery,
    Plugged,
    Saver,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Rule {
    pub profile: String,
    pub disabled: bool,
    pub app: String,
    pub window: Window,
    pub power: Power,
    /// Zero means any screen count.
    pub screens: u8,
    /// Local time interval, e.g. 22:00-06:00. Empty means all day.
    pub hours: String,
    /// Empty means every day, otherwise ISO weekdays, Monday = 1.
    pub days: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Rules {
    pub version: u8,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub fallback: Option<String>,
    pub rules: Vec<Rule>,
}

impl Default for Rules {
    fn default() -> Self {
        Self {
            version: 1,
            enabled: false,
            fallback: None,
            rules: Vec::new(),
        }
    }
}

#[derive(Default, Debug)]
pub struct Context {
    pub app: String,
    pub screens: usize,
    pub game: bool,
    pub fullscreen: bool,
    pub maximized: bool,
    pub desktop: bool,
    pub battery: Option<bool>,
    pub saver: bool,
    pub minute: u16,
    pub weekday: u8,
}

fn interval(hours: &str) -> Option<(u16, u16)> {
    fn minute(value: &str) -> Option<u16> {
        let (h, m) = value.split_once(':')?;
        if h.len() != 2 || m.len() != 2 || !h.bytes().chain(m.bytes()).all(|v| v.is_ascii_digit()) {
            return None;
        }
        let (h, m) = (h.parse::<u16>().ok()?, m.parse::<u16>().ok()?);
        (h < 24 && m < 60).then_some(h * 60 + m)
    }
    let (start, end) = hours.split_once('-')?;
    let (start, end) = (minute(start)?, minute(end)?);
    (start != end).then_some((start, end))
}

impl Rule {
    pub fn matches(&self, c: &Context) -> bool {
        if self.disabled
            || (!self.app.is_empty() && !self.app.eq_ignore_ascii_case(&c.app))
            || (self.screens != 0 && self.screens as usize != c.screens)
        {
            return false;
        }
        let window_matches = match self.window {
            Window::Any => true,
            Window::Game => c.game,
            Window::Fullscreen => c.fullscreen,
            Window::Maximized => c.maximized,
            Window::Desktop => c.desktop,
        };
        let power_matches = match self.power {
            Power::Any => true,
            Power::Battery => c.battery == Some(true),
            Power::Plugged => c.battery == Some(false),
            Power::Saver => c.saver,
        };
        if !window_matches || !power_matches {
            return false;
        }
        let mut day = c.weekday;
        if !self.hours.is_empty() {
            let Some((from, to)) = interval(&self.hours) else { return false };
            if from < to {
                if !(from..to).contains(&c.minute) {
                    return false;
                }
            } else if c.minute < to {
                // The part past midnight belongs to yesterday's interval.
                day = if day == 1 { 7 } else { day.saturating_sub(1) };
            } else if c.minute < from {
                return false;
            }
        }
        self.days.is_empty() || self.days.contains(&day)
    }
}

impl Rules {
    pub fn validate(&self, names: &[String]) -> Result<(), String> {
        if self.version != 1 {
            return Err(format!("Unsupported rules version {}", self.version));
        }
        if self.rules.len() > MAX_RULES {
            return Err(format!("Maximum {MAX_RULES} rules"));
        }
        if let Some(name) = &self.fallback {
            if !names.contains(name) {
                return Err(format!("Unknown fallback profile “{name}”"));
            }
        }
        for (index, rule) in self.rules.iter().enumerate() {
            let n = index + 1;
            if !names.contains(&rule.profile) {
                return Err(format!("Rule {n} · Unknown profile “{}”", rule.profile));
            }
            if !rule.app.is_empty()
                && (rule.app.len() > 255
                    || rule.app.trim() != rule.app
                    || rule.app.contains(['/', '\\', ':', '*', '?'])
                    || !rule.app.to_ascii_lowercase().ends_with(".exe"))
            {
                return Err(format!("Rule {n} · Use a file name such as Code.exe"));
            }
            if !rule.hours.is_empty() && interval(&rule.hours).is_none() {
                return Err(format!("Rule {n} · Use HH:MM-HH:MM with different endpoints"));
            }
            if rule.days.len() > 7
                || rule
                    .days
                    .iter()
                    .enumerate()
                    .any(|(i, d)| !(1..=7).contains(d) || rule.days[..i].contains(d))
            {
                return Err(format!("Rule {n} · Days must be unique numbers from 1 to 7"));
            }
            if rule.app.is_empty()
                && rule.window == Window::Any
                && rule.power == Power::Any
                && rule.screens == 0
                && rule.days.is_empty()
                && rule.hours.is_empty()
            {
                return Err(format!("Rule {n} · Choose at least one condition"));
            }
        }
        Ok(())
    }

    /// Also used by the editor to preview the outcome while automation is paused.
    pub fn resolve(&self, c: &Context) -> Option<(&str, Option<usize>)> {
        if let Some(i) = self.rules.iter().position(|r| r.matches(c)) {
            Some((&self.rules[i].profile, Some(i)))
        } else {
            self.fallback.as_deref().map(|name| (name, None))
        }
    }

    pub fn rename(&mut self, old: &str, new: &str) {
        for name in self.fallback.iter_mut().chain(self.rules.iter_mut().map(|rule| &mut rule.profile)) {
            if name.eq_ignore_ascii_case(old) {
                *name = new.to_string();
            }
        }
    }

    pub fn remove(&mut self, name: &str) {
        self.rules.retain(|rule| !rule.profile.eq_ignore_ascii_case(name));
        if self.fallback.as_ref().is_some_and(|f| f.eq_ignore_ascii_case(name)) {
            self.fallback = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_weekend_game_takes_priority_over_a_power_rule() {
        let mut rules: Rules = serde_json::from_str(
            r#"{
            "version":1, "enabled":true, "fallback":"Work",
            "rules":[
                {"profile":"Game","window":"game","app":"Racing.exe","days":[6,7],"screens":2},
                {"profile":"Travel","power":"battery"}
            ]
        }"#,
        )
        .unwrap();
        let mut c = Context {
            app: "RACING.EXE".into(),
            screens: 2,
            weekday: 6,
            battery: Some(true),
            game: true,
            ..Default::default()
        };
        assert_eq!(rules.resolve(&c), Some(("Game", Some(0))));
        rules.rules[0].disabled = true;
        assert_eq!(rules.resolve(&c), Some(("Travel", Some(1))));
        rules.rules[0].disabled = false;
        c.screens = 1;
        c.battery = None;
        assert_eq!(rules.resolve(&c), Some(("Work", None)));
        rules.rename("Work", "Office");
        assert_eq!(rules.resolve(&c), Some(("Office", None)));
        rules.remove("Office");
        assert_eq!(rules.resolve(&c), None);
    }

    #[test]
    fn overnight_hours_follow_the_start_day_and_exclude_the_end() {
        let r = Rule {
            hours: "22:00-06:00".into(),
            days: vec![7],
            ..Default::default()
        };
        let on = |day, minute| {
            r.matches(&Context {
                weekday: day,
                minute,
                ..Default::default()
            })
        };
        assert!(!on(7, 21 * 60 + 59));
        assert!(on(7, 22 * 60));
        assert!(on(1, 359));
        assert!(!on(1, 360));
        assert!(!on(7, 300));
    }

    #[test]
    fn imported_rules_are_checked_before_activation() {
        let mut doc = Rules::default();
        let names = ["Focus".into()];
        doc.rules.push(Rule {
            profile: "Focus".into(),
            app: "Code.exe".into(),
            ..Default::default()
        });
        assert!(doc.validate(&names).is_ok());
        assert!(doc.validate(&[]).is_err());
        for hours in ["24:00-05:00", "10:15-10:15", "12:60-13:30", "10:00-"] {
            doc.rules[0].hours = hours.into();
            assert!(doc.validate(&names).is_err());
        }
        assert!(serde_json::from_str::<Rules>(r#"{"version":1,"rules":[],"run":"anything"}"#).is_err());
    }
}
