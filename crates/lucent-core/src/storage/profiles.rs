//! Profiles (« Travail », « Jeu », « Cours »…): whole dock setups saved under a name and switched in one click.
//! A profile saves the dock settings, global and per-screen layouts, dock pins, and the Start menu setup.
//! Profiles and the active/previous pair are kept together in `kv.profiles`.
//! Switching saves the current setup into the active profile first, so nothing changed since is lost.

use serde::{Deserialize, Serialize};

use super::db::Db;

/// The kv keys a profile copies.
pub const KV_KEYS: [&str; 5] = ["settings", "layout", "pinned_apps", "start_pins", "companion_bars"];
/// The notes a profile copies (Start menu folders and order).
pub const NOTE_KEYS: [&str; 2] = ["start-folders", "start-order"];

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Profile {
    pub name: String,
    /// Raw stored text by key (kv keys and note ids); a key missing here is left as it is on switch.
    pub data: std::collections::BTreeMap<String, String>,
    /// None for older profiles, which leave screen-specific overrides alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screen_layouts: Option<std::collections::BTreeMap<String, String>>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Profiles {
    // A newer rules document must not make old profiles disappear.
    #[serde(default, deserialize_with = "read_routing")]
    pub routing: super::workspaces::Rules,
    #[serde(default)]
    pub automatic_active: bool,
    #[serde(default)]
    pub active: Option<String>,
    #[serde(default)]
    pub previous: Option<String>,
    #[serde(default)]
    pub list: Vec<Profile>,
}

fn read_routing<'de, D: serde::Deserializer<'de>>(input: D) -> Result<super::workspaces::Rules, D::Error> {
    let value = serde_json::Value::deserialize(input)?;
    Ok(serde_json::from_value(value).unwrap_or_default())
}

impl Profiles {
    pub fn load(db: &Db) -> Profiles {
        let mut profiles: Profiles = db.kv_get("profiles").and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default();
        if profiles.routing.validate(&profiles.names()).is_err() {
            profiles.routing = Default::default();
        }
        profiles
    }

    pub fn save(&self, db: &Db) -> Result<(), String> {
        let json = serde_json::to_string(self).map_err(|e| e.to_string())?;
        db.kv_set("profiles", &json).map_err(|e| e.to_string())
    }

    pub fn names(&self) -> Vec<String> {
        self.list.iter().map(|p| p.name.clone()).collect()
    }

    /// `p` replaces the profile of the same name (case-insensitive), else joins the end.
    pub fn upsert(&mut self, p: Profile) {
        match self.list.iter_mut().find(|q| q.name.eq_ignore_ascii_case(&p.name)) {
            Some(q) => *q = p,
            None => self.list.push(p),
        }
    }

    pub fn remove(&mut self, name: &str) {
        self.routing.remove(name);
        self.list.retain(|p| !p.name.eq_ignore_ascii_case(name));
        if self.active.as_deref().is_some_and(|a| a.eq_ignore_ascii_case(name)) {
            self.active = None;
            self.automatic_active = false;
            self.routing.enabled = false;
        }
        if self.previous.as_deref().is_some_and(|a| a.eq_ignore_ascii_case(name)) {
            self.previous = None;
        }
    }

    /// Renames `old` to `new` (trimmed, not blank, not taken by another profile). False when refused.
    pub fn rename(&mut self, old: &str, new: &str) -> bool {
        let new = new.trim();
        if new.is_empty() || self.list.iter().any(|p| p.name.eq_ignore_ascii_case(new) && !p.name.eq_ignore_ascii_case(old)) {
            return false;
        }
        let Some(p) = self.list.iter_mut().find(|p| p.name.eq_ignore_ascii_case(old)) else { return false };
        p.name = new.to_string();
        self.routing.rename(old, new);
        if self.active.as_deref().is_some_and(|a| a.eq_ignore_ascii_case(old)) {
            self.active = Some(new.to_string());
        }
        if self.previous.as_deref().is_some_and(|a| a.eq_ignore_ascii_case(old)) {
            self.previous = Some(new.to_string());
        }
        true
    }

    /// A free name `<base> N` (N from 1).
    pub fn free_name(&self, base: &str) -> String {
        (1..).map(|n| format!("{base} {n}")).find(|n| !self.list.iter().any(|p| p.name.eq_ignore_ascii_case(n))).unwrap_or_default()
    }
}

/// The current setup as a profile named `name`.
pub fn snapshot(db: &Db, name: &str) -> Profile {
    let mut data = std::collections::BTreeMap::new();
    for k in KV_KEYS {
        if let Some(v) = db.kv_get(k) {
            data.insert(k.to_string(), v);
        }
    }
    data.entry("companion_bars".into()).or_insert_with(|| r#"{"version":1,"bars":[]}"#.into());
    for k in NOTE_KEYS {
        data.insert(format!("note:{k}"), db.get_note(k));
    }
    let screen_layouts = db.screen_layouts().ok();
    if screen_layouts.is_some() {
        data.insert("screen_settings".into(), db.kv_get("screen_settings").unwrap_or_else(|| "{}".into()));
    }
    Profile { name: name.to_string(), data, screen_layouts }
}

/// Commit the new active profile, setup and notes together before applying it live.
pub fn restore(db: &Db, profiles: &Profiles, p: &Profile) -> Result<(), String> {
    let mut entries = vec![("profiles", serde_json::to_string(profiles).map_err(|e| e.to_string())?)];
    let mut notes = Vec::new();
    for (k, v) in &p.data {
        match k.strip_prefix("note:") {
            Some(note) if NOTE_KEYS.contains(&note) => notes.push((note, v.as_str())),
            None if KV_KEYS.contains(&k.as_str()) => entries.push((k.as_str(), v.clone())),
            None if k == "screen_settings" && p.screen_layouts.is_some() => entries.push((k.as_str(), v.clone())),
            // Unknown keys (a later version's) are skipped, never written blind.
            _ => {}
        }
    }
    if let Some(layouts) = &p.screen_layouts {
        entries.extend(layouts.iter().filter(|(key, _)| key.starts_with("layout:")).map(|(key, value)| (key.as_str(), value.clone())));
    }
    db.set_setup(&entries, &notes, p.screen_layouts.is_some()).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(n: &str) -> Profile {
        Profile { name: n.into(), ..Profile::default() }
    }

    #[test]
    fn an_incompatible_rules_document_cannot_erase_profiles() {
        let db = Db::open_file(std::path::Path::new(":memory:")).unwrap();
        for doc in [r#"{"version":1,"unknown":true,"rules":[]}"#, r#"{"version":2,"enabled":true,"rules":[]}"#] {
            let json = format!(r#"{{"active":"Desk","list":[{{"name":"Desk","data":{{}}}}],"routing":{doc}}}"#);
            db.kv_set("profiles", &json).unwrap();
            let ps = Profiles::load(&db);
            assert_eq!(ps.names(), ["Desk"]);
            assert_eq!(ps.active.as_deref(), Some("Desk"));
            assert_eq!(ps.routing, Default::default());
        }
    }

    #[test]
    fn profile_changes_follow_rules_across_restarts() {
        let db = Db::open_file(std::path::Path::new(":memory:")).unwrap();
        let mut ps = Profiles::default();
        ps.upsert(p("Desk"));
        ps.active = Some("Desk".into());
        ps.routing.enabled = true;
        ps.routing.fallback = ps.active.clone();
        ps.routing.rules.push(crate::storage::workspaces::Rule { profile:"Desk".into(), screens:2, ..Default::default() });
        assert!(ps.rename("Desk", "Bureau"));
        ps.save(&db).unwrap();
        let mut ps = Profiles::load(&db);
        assert_eq!(ps.routing.fallback.as_deref(), Some("Bureau"));
        assert_eq!(ps.routing.rules[0].profile,"Bureau");
        ps.remove("bureau");
        assert_eq!(ps.routing, Default::default());
    }

    #[test]
    fn names_stay_unique_and_follow_renames() {
        let mut ps = Profiles::default();
        ps.upsert(p("Travail"));
        ps.upsert(p("travail"));
        assert_eq!(ps.list.len(), 1, "same name, any case, replaces");
        ps.upsert(p("Jeu"));
        ps.active = Some("Jeu".into());
        ps.previous = Some("travail".into());
        assert!(!ps.rename("Jeu", "TRAVAIL"), "taken");
        assert!(!ps.rename("Jeu", "  "), "blank");
        assert!(ps.rename("Jeu", "Gaming"));
        assert_eq!(ps.active.as_deref(), Some("Gaming"));
        assert_eq!(ps.free_name("Profil"), "Profil 1");
        ps.upsert(p("Profil 1"));
        assert_eq!(ps.free_name("Profil"), "Profil 2");
        ps.remove("gaming");
        assert_eq!(ps.names(), ["travail", "Profil 1"]);
        assert_eq!(ps.active, None);
        assert!(ps.rename("travail", "Bureau"));
        assert_eq!(ps.previous.as_deref(), Some("Bureau"));
        ps.remove("bureau");
        assert_eq!(ps.previous, None);
    }

    #[test]
    fn restore_replaces_screen_layouts_and_persists_profile_and_notes() {
        let db = Db::open_file(std::path::Path::new(":memory:")).unwrap();
        db.kv_set("layout:Display A", "[]").unwrap();
        db.save_note("start-order", "before").unwrap();
        let old = snapshot(&db, "Work");
        db.kv_set("layout:Display B", "[]").unwrap();
        db.save_note("start-order", "after").unwrap();
        let mut profiles = Profiles::default();
        profiles.active = Some("Work".into());
        profiles.upsert(old.clone());

        restore(&db, &profiles, &old).unwrap();
        assert_eq!(db.kv_get("layout:Display A").as_deref(), Some("[]"));
        assert_eq!(db.kv_get("layout:Display B"), None);
        assert_eq!(db.get_note("start-order"), "before");
        assert_eq!(Profiles::load(&db), profiles);

        db.kv_set("layout:Display B", "[]").unwrap();
        restore(&db, &profiles, &p("Legacy")).unwrap();
        assert_eq!(db.kv_get("layout:Display B").as_deref(), Some("[]"));
    }
}
