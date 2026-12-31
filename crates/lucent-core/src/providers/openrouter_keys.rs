//! OpenRouter's two kinds of key, pasted in one box. An API key chats and reads the credits; a management key reads what
//! the account spent, but cannot chat. OpenRouter says which one it is, and each is kept apart from the other.

use serde_json::Value;

use super::api_poller::{CLIENT, send_json};
use crate::host::HostRef;
use crate::storage::db::Db;
use crate::storage::secrets;

/// The secret the box stands for.
pub const API: &str = "openrouter_api_key";
pub const MANAGEMENT: &str = "openrouter_management_key";

/// What `/key` says of the key that asked; None when it does not say.
pub fn is_management(answer: &Value) -> Option<bool> {
    ["is_management_key", "is_provisioning_key"].into_iter().filter_map(|k| answer["data"][k].as_bool()).reduce(|a, b| a || b)
}

/// Where a pasted key goes. `management`: None when OpenRouter could not be asked. It then never takes the place of an
/// API key that works; the next poll that can ask puts it right (`settle`).
fn place(management: Option<bool>, has_api: bool) -> &'static str {
    if management.unwrap_or(has_api) { MANAGEMENT } else { API }
}

async fn ask(key: &str) -> Option<bool> {
    let get = |what: &str| send_json(CLIENT.get(format!("https://openrouter.ai/api/v1/{what}")).bearer_auth(key));
    let refused = |e: &String| e.starts_with("HTTP 4") && !e.starts_with("HTTP 429");
    match get("key").await {
        Ok(v) if is_management(&v).is_some() => is_management(&v),
        Err(e) if !refused(&e) => None,
        // Only a management key may read the account's activity.
        _ => match get("activity").await {
            Ok(_) => Some(true),
            Err(e) => refused(&e).then_some(false),
        },
    }
}

/// Store a pasted key as what it is.
pub async fn save(app: &HostRef, key: &str) -> Result<(), String> {
    let kind = ask(key.trim()).await;
    let name = place(kind, secrets::get(app.db(), API).is_some());
    secrets::set(app.db(), name, key)
}

/// Forget one key: the management key first, so the chat's stays until it is the only one left.
pub fn forget(db: &Db) -> Result<(), String> {
    let name = if secrets::get(db, MANAGEMENT).is_some() { MANAGEMENT } else { API };
    secrets::set(db, name, "")
}

/// A key stored under the wrong name moves to the right one, `to`.
pub fn settle(db: &Db, key: &str, to: &str) {
    let from = if to == API { MANAGEMENT } else { API };
    if secrets::set(db, to, key).is_ok() {
        let _ = secrets::set(db, from, "");
    }
}

/// The dictionary key of what the box says it holds; None when it is empty.
pub fn stored(names: &[String]) -> Option<&'static str> {
    let has = |name: &str| names.iter().any(|n| n == name);
    match (has(API), has(MANAGEMENT)) {
        (true, true) => Some("account.openrouter.both"),
        (true, false) => Some("account.openrouter.api"),
        (false, true) => Some("account.openrouter.management"),
        (false, false) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn each_kind_of_key_has_its_own_place() {
        assert_eq!(is_management(&json!({ "data": { "is_management_key": true, "is_provisioning_key": true } })), Some(true));
        assert_eq!(is_management(&json!({ "data": { "is_management_key": false } })), Some(false));
        assert_eq!(is_management(&json!({ "data": { "usage": 1 } })), None);
        assert_eq!((place(Some(true), false), place(Some(true), true)), (MANAGEMENT, MANAGEMENT));
        assert_eq!((place(Some(false), false), place(Some(false), true)), (API, API));
        assert_eq!((place(None, false), place(None, true)), (API, MANAGEMENT), "a key it knows nothing of replaces no API key");
    }

    #[test]
    fn the_box_says_what_it_holds() {
        let names = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(stored(&names(&["ics_urls"])), None);
        assert_eq!(stored(&names(&[API])), Some("account.openrouter.api"));
        assert_eq!(stored(&names(&[MANAGEMENT])), Some("account.openrouter.management"));
        assert_eq!(stored(&names(&[MANAGEMENT, API])), Some("account.openrouter.both"));
    }

    #[test]
    fn forgetting_and_settling_never_lose_the_other_key() {
        let db = Db::open_file(":memory:".as_ref()).unwrap();
        let both = |db: &Db| (secrets::get(db, API), secrets::get(db, MANAGEMENT));
        let some = |s: &str| Some(s.to_string());
        secrets::set(&db, API, "a").unwrap();
        secrets::set(&db, MANAGEMENT, "m").unwrap();
        forget(&db).unwrap();
        assert_eq!(both(&db), (some("a"), None));
        settle(&db, "a", MANAGEMENT);
        assert_eq!(both(&db), (None, some("a")));
        settle(&db, "a", API);
        assert_eq!(both(&db), (some("a"), None));
        forget(&db).unwrap();
        assert_eq!(both(&db), (None, None));
    }
}
