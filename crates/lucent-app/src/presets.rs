//! Named local looks use the same schema as portable export, but only the selected
//! bar's appearance and widget layout are captured or applied.
use std::collections::BTreeMap;
use lucent_core::storage::{db::Db, portable::{PortableBundle, SCHEMA_VERSION, validate_bundle}, settings::Settings};
use crate::{copy_look, widgets::{self, Item}};

const KEY: &str = "dock_presets";
pub type Presets = BTreeMap<String, PortableBundle>;

pub fn load(db: &Db) -> Result<Presets, String> {
    db.kv_get(KEY).map_or_else(|| Ok(Presets::new()), |s| serde_json::from_str(&s).map_err(|e| e.to_string()))
}

pub fn update(db: &Db, name: &str, save: Option<(&Settings, &[Item])>) -> Result<Presets, String> {
    let mut presets = load(db)?;
    if let Some((settings, items)) = save {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 64 || name.chars().any(char::is_control) || presets.contains_key(name) {
            return Err("Invalid or duplicate preset name".into());
        }
        presets.insert(name.into(), capture(settings, items)?);
    } else {
        presets.remove(name);
    }
    let raw = serde_json::to_string(&presets).map_err(|e| e.to_string())?;
    db.kv_set(KEY, &raw).map_err(|e| e.to_string())?;
    Ok(presets)
}

fn capture(settings: &Settings, items: &[Item]) -> Result<PortableBundle, String> {
    let mut look = Settings::default();
    copy_look(&mut look, settings);
    let layout: serde_json::Value = serde_json::from_str(&widgets::layout_json(items)).map_err(|e| e.to_string())?;
    serde_json::from_value(serde_json::json!({
        "schema_version": SCHEMA_VERSION,
        "app_version": env!("CARGO_PKG_VERSION"),
        "exported_at": chrono::Utc::now().to_rfc3339(),
        "settings": look,
        "layout": layout
    })).map_err(|e| e.to_string())
}

pub fn apply(bundle: &PortableBundle, settings: &mut Settings) -> Option<Vec<Item>> {
    validate_bundle(bundle).ok()?;
    let look: Settings = serde_json::from_value(bundle.settings.clone()).ok()?;
    let layout = bundle.layout.as_ref()?.as_array()?;
    let items = widgets::layout(Some(&serde_json::to_string(layout).ok()?), &[]);
    // Reject invalid or unavailable widgets before changing the current look.
    if serde_json::from_str::<serde_json::Value>(&widgets::layout_json(&items)).ok()? != *bundle.layout.as_ref()? {
        return None;
    }
    copy_look(settings, &look);
    Some(items)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_look_round_trips_as_a_portable_bundle_without_the_users_pins() {
        let original = Settings { size: "large".into(), tray_pinned: vec!["private-app".into()], ..Settings::default() };
        let mut items = widgets::layout(None, &[]);
        items.reverse();
        let saved = Presets::from([("Night".into(), capture(&original, &items).unwrap())]);
        let raw = serde_json::to_string(&saved).unwrap();
        assert!(!raw.contains("private-app"));
        let mut loaded: Presets = serde_json::from_str(&raw).unwrap();
        let bundle = loaded.get_mut("Night").unwrap();
        validate_bundle(bundle).unwrap();
        let mut current = Settings { size: "xs".into(), tray_pinned: vec!["keep".into()], ..Settings::default() };
        assert_eq!(widgets::layout_json(&apply(bundle, &mut current).unwrap()), widgets::layout_json(&items));
        assert_eq!(current.size, "large");
        assert_eq!(current.tray_pinned, ["keep"]);
        current.size = "xs".into();
        bundle.schema_version += 1;
        assert!(apply(bundle, &mut current).is_none());
        assert_eq!(current.size, "xs");
    }
}
