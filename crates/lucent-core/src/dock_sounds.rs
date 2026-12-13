//! Persistent interaction choices shared by the dock and its settings panel.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Action {
    Click,
    Scroll,
    Hover,
    StartOpen,
    StartClose,
    TrayOpen,
    TrayClose,
    ContextMenu,
    Toggle,
    Minimize,
    Restore,
    Theme,
}

impl Action {
    pub const ALL: [Self; 12] = [
        Self::Click, Self::Scroll, Self::Hover, Self::StartOpen, Self::StartClose,
        Self::TrayOpen, Self::TrayClose, Self::ContextMenu, Self::Toggle,
        Self::Minimize, Self::Restore, Self::Theme,
    ];

    fn in_preset(self, preset: usize) -> Voice {
        let index = if preset < ORIGINAL_THEME_COUNT {
            let variant = match self {
                Self::Hover => 0,
                Self::Click | Self::ContextMenu | Self::Toggle => 1,
                Self::Scroll | Self::StartClose | Self::TrayClose | Self::Minimize => 2,
                Self::StartOpen | Self::TrayOpen | Self::Restore | Self::Theme => 3,
            };
            preset * 4 + variant
        } else {
            let variant = match self {
                Self::Click => 0,
                Self::Scroll => 1,
                Self::Hover => 2,
                Self::StartOpen | Self::TrayOpen | Self::ContextMenu | Self::Restore => 3,
                Self::StartClose | Self::TrayClose | Self::Minimize => 4,
                Self::Toggle | Self::Theme => 5,
            };
            ORIGINAL_VOICE_COUNT + (preset - ORIGINAL_THEME_COUNT) * EXTERNAL_VOICES_PER_THEME + variant
        };
        Voice(index as u8)
    }

    /// Keep frequently repeated cues below the level of a click.
    pub fn gain(self) -> f64 {
        match self {
            Self::Hover => 0.55,
            Self::Scroll => 0.7,
            _ => 1.0,
        }
    }
}

pub const ORIGINAL_THEME_COUNT: usize = 6;
pub const ORIGINAL_VOICE_COUNT: usize = ORIGINAL_THEME_COUNT * 4;
pub const EXTERNAL_VOICES_PER_THEME: usize = 6;
pub const VOICE_COUNT: usize =
    ORIGINAL_VOICE_COUNT + (PRESETS.len() - ORIGINAL_THEME_COUNT) * EXTERNAL_VOICES_PER_THEME;
const DEFAULT_THEME: usize = ORIGINAL_THEME_COUNT;

// Keep the old indices so a saved preset can be recognized during migration.
pub const PRESETS: [(&str, &str, &str); 23] = [
    ("glass", "Glass", "玻璃"),
    ("mechanical", "Mechanical", "机械"),
    ("wood", "Wood", "木质"),
    ("electronic", "Electronic", "电子"),
    ("soft", "Soft", "柔和"),
    ("minimal", "Minimal", "极简"),
    ("uisfx-glass", "Crystal Glass", "水晶玻璃"),
    ("uisfx-minimal", "Minimal UI", "干净极简"),
    ("uisfx-studio", "Studio", "录音室"),
    ("uisfx-soft", "Soft Touch", "轻柔触感"),
    ("uisfx-mechanical", "Mechanical Switch", "机械开关"),
    ("uisfx-organic", "Organic", "自然"),
    ("uisfx-arcade", "Arcade", "街机"),
    ("uisfx-dreamy", "Dreamy", "梦幻"),
    ("uisfx-scifi", "Sci-fi", "科幻"),
    ("uisfx-rubber", "Rubber", "弹性"),
    ("uisfx-cinematic", "Cinematic", "电影"),
    ("uisfx-zen", "Zen", "禅意"),
    ("lucent-air", "Air", "空气"),
    ("lucent-liquid", "Liquid", "液态"),
    ("lucent-haptic", "Haptic", "触感"),
    ("lucent-crystal", "Crystal", "冰晶"),
    ("lucent-orbit", "Orbit", "星轨"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Voice(u8);

impl Voice {
    pub fn from_index(index: usize) -> Option<Self> {
        (index < VOICE_COUNT).then_some(Self(index as u8))
    }

    pub fn index(self) -> usize {
        self.0 as usize
    }

}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct Choice {
    voice: Voice,
}

impl Default for Choice {
    fn default() -> Self {
        Self { voice: Action::Click.in_preset(DEFAULT_THEME) }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DockSounds {
    pub volume: u8,
    choices: BTreeMap<Action, Choice>,
}

impl Default for DockSounds {
    fn default() -> Self {
        let mut settings = Self { volume: 40, choices: BTreeMap::new() };
        settings.apply_preset(PRESETS[DEFAULT_THEME].0);
        settings
    }
}

impl DockSounds {
    pub const PREVIEW_ACTIONS: [Action; 3] = [Action::Click, Action::Scroll, Action::Hover];

    pub fn playback_volume(&self, action: Action) -> u8 {
        let volume = self.volume.min(100);
        (f64::from(volume) * action.gain()).round() as u8
    }

    pub fn voice(&self, action: Action) -> Voice {
        self.choices.get(&action)
            .and_then(|choice| Voice::from_index(choice.voice.index()))
            .unwrap_or_else(|| action.in_preset(DEFAULT_THEME))
    }

    pub fn preset(&self) -> Option<&'static str> {
        PRESETS.iter().enumerate().find_map(|(index, (id, _, _))| {
            Action::ALL.iter().all(|&action| self.voice(action) == action.in_preset(index)).then_some(*id)
        })
    }

    pub fn preview(&self) -> [(Voice, u8); 3] {
        Self::PREVIEW_ACTIONS.map(|action| (self.voice(action), self.playback_volume(action)))
    }

    pub fn apply_preset(&mut self, id: &str) {
        if let Some(index) = PRESETS.iter().position(|(key, _, _)| *key == id) {
            for action in Action::ALL {
                self.choices.insert(action, Choice { voice: action.in_preset(index) });
            }
        }
    }

    /// Older builds shared the same voice for hover and scroll, and allowed mixed selections.
    pub fn migrate_preset(&mut self) -> bool {
        if self.preset().is_some() {
            return false;
        }
        let prior = PRESETS[..ORIGINAL_THEME_COUNT].iter().enumerate().find_map(|(index, (id, _, _))| {
            Action::ALL.iter().all(|&action| {
                let expected = if action == Action::Scroll { Action::Hover } else { action };
                self.voice(action) == expected.in_preset(index)
            }).then_some(*id)
        });
        self.apply_preset(prior.unwrap_or(PRESETS[DEFAULT_THEME].0));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switching_sound_themes_changes_all_three_primary_cues_and_keeps_master_volume() {
        let mut s = DockSounds::default();
        assert_eq!(s.preset(), Some("uisfx-glass"));
        assert_eq!(PRESETS.len(), 23);
        assert_eq!(s.volume, 40);
        assert!(s.preview().into_iter().all(|(_, volume)| volume > 0 && volume <= 40));
        s.volume = 55;
        let mut previous = None;
        for (id, _, _) in PRESETS {
            s.apply_preset(id);
            assert_eq!(s.preset(), Some(id));
            let [(click, _), (scroll, _), (hover, _)] = s.preview();
            assert!(click != scroll && scroll != hover && click != hover);
            let voices = s.preview().map(|(voice, _)| voice);
            if let Some(previous) = previous {
                assert!(voices.into_iter().zip(previous).all(|(voice, prior)| voice != prior));
            }
            previous = Some(voices);
        }
        assert_eq!(s.volume, 55);
        s.volume = 0;
        assert!(s.preview().into_iter().all(|(_, volume)| volume == 0));
    }
}
