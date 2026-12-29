//! Settings › About › Updates: one check or download at a time, checked at start and every 3 hours (`watch`) and on
//! demand, every state published as the `update` topic:
//! `checking` → `latest` | `no-release` | `error` | `available` → `downloading` → `verified` | `failed`.
//! Installing is the app's job (`Do::Install`): taskbar back, mutex released, installer started, exit.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use lucent_core::diagnostics;
use lucent_core::host::HostRef;
use lucent_core::updater::{self, CheckError, Release};
use parking_lot::Mutex;
use serde_json::{Value, json};

/// The release the last check found: what « Download » fetches.
static FOUND: Mutex<Option<Release>> = Mutex::new(None);
static BUSY: AtomicBool = AtomicBool::new(false);
/// « Update now » (Start menu): install as soon as the download is verified.
static INSTALL_WHEN_READY: AtomicBool = AtomicBool::new(false);

/// Guarantees `BUSY` is cleared even if a check or download unwinds on panic.
struct BusyGuard;

impl Drop for BusyGuard {
    fn drop(&mut self) {
        BUSY.store(false, Ordering::SeqCst);
    }
}

/// Checks at start, then every 3 hours, until an update is found (then it waits for the user).
pub async fn watch(host: HostRef) {
    loop {
        if FOUND.lock().is_none() {
            check(host.clone()).await;
        }
        tokio::time::sleep(Duration::from_secs(3 * 3600)).await;
    }
}

/// Download the found update and install it once verified.
pub async fn update_now(host: HostRef) {
    INSTALL_WHEN_READY.store(true, Ordering::SeqCst);
    download(host).await;
}

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The `update` payload of a check's outcome. Pure.
pub fn checked(r: &Result<Option<Release>, CheckError>) -> Value {
    match r {
        Ok(Some(rel)) => json!({ "state": "available", "release": rel }),
        Ok(None) => json!({ "state": "latest" }),
        Err(CheckError::NoRelease) => json!({ "state": "no-release" }),
        Err(CheckError::Failed(e)) => json!({ "state": "error", "error": e }),
    }
}

pub async fn check(host: HostRef) {
    if BUSY.swap(true, Ordering::SeqCst) {
        return;
    }
    let _busy = BusyGuard;
    host.emit("update", json!({ "state": "checking" }));
    let r = updater::check(VERSION).await;
    if let Ok(Some(rel)) = &r {
        *FOUND.lock() = Some(rel.clone());
    }
    if let Err(CheckError::Failed(e)) = &r {
        diagnostics::note("updater", "error", e);
    }
    host.emit("update", checked(&r));
}

pub async fn download(host: HostRef) {
    let Some(rel) = FOUND.lock().clone() else { return };
    if BUSY.swap(true, Ordering::SeqCst) {
        return;
    }
    let _busy = BusyGuard;
    let last = Mutex::new(Instant::now() - Duration::from_secs(1));
    let r = updater::download(&rel, |got, total| {
        // At most 10 repaints a second, and always the last chunk.
        let mut at = last.lock();
        if at.elapsed() >= Duration::from_millis(100) || Some(got) == total {
            *at = Instant::now();
            host.emit("update", json!({ "state": "downloading", "release": rel, "received": got, "total": total }));
        }
    }, verify_signature)
    .await;
    let v = match r {
        Ok(path) if INSTALL_WHEN_READY.swap(false, Ordering::SeqCst) => {
            host.emit("update", json!({ "state": "verified", "release": rel, "path": path }));
            host.emit("update:install", json!(path));
            return;
        }
        Ok(path) => json!({ "state": "verified", "release": rel, "path": path }),
        Err(e) => {
            INSTALL_WHEN_READY.store(false, Ordering::SeqCst);
            diagnostics::note("updater", "error", &e);
            json!({ "state": "failed", "release": rel, "error": e })
        }
    };
    host.emit("update", v);
}

/// The minisign signature (base64 of the `.sig` file, as Tauri writes it) of `bytes` against `updater::PUBKEY`.
pub fn verify_signature(bytes: &[u8], signature_b64: &str) -> Result<(), String> {
    use base64::Engine;
    let b64 = |s: &str| -> Result<String, String> {
        let raw = base64::engine::general_purpose::STANDARD.decode(s.trim()).map_err(|e| e.to_string())?;
        String::from_utf8(raw).map_err(|e| e.to_string())
    };
    let pk = minisign_verify::PublicKey::decode(&b64(updater::PUBKEY)?).map_err(|e| format!("public key: {e}"))?;
    let sig = minisign_verify::Signature::decode(&b64(signature_b64).map_err(|e| format!("signature: {e}"))?).map_err(|e| format!("signature: {e}"))?;
    pk.verify(bytes, &sig, false).map_err(|e| format!("signature check failed: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bad_signature_is_refused() {
        assert!(verify_signature(b"x", "bm90IGEgc2lnbmF0dXJl").unwrap_err().starts_with("signature"));
        assert!(verify_signature(b"x", "%%%").is_err());
    }

    /// A real Tauri release installer and its `.sig`, signed with the same key: the check accepts it and refuses it
    /// with one byte changed. `cargo test -p lucent-app live_signature -- --ignored`.
    #[test]
    #[ignore]
    fn live_signature_of_a_signed_tauri_installer() {
        let exe = std::env::var("LUCENT_SIGNED_EXE").unwrap_or_else(|_| "C:/BuildCache/wingloss/release/bundle/nsis/WinGlass_1.0.1_x64-setup.exe".into());
        let mut bytes = std::fs::read(&exe).expect("signed installer");
        let sig = std::fs::read_to_string(format!("{exe}.sig")).expect(".sig");
        verify_signature(&bytes, &sig).expect("a genuine signature passes");
        let n = bytes.len() / 2;
        bytes[n] ^= 1;
        assert!(verify_signature(&bytes, &sig).is_err(), "a changed byte fails");
    }

    #[test]
    fn every_check_outcome_has_its_state() {
        let rel = Release { version: "9.9.9".into(), notes: "n".into(), pub_date: String::new(), url: "u".into(), signature: "s".into(), sha256: "0".repeat(64) };
        assert_eq!(checked(&Ok(Some(rel)))["release"]["version"], "9.9.9");
        assert_eq!(checked(&Ok(None))["state"], "latest");
        assert_eq!(checked(&Err(CheckError::NoRelease))["state"], "no-release");
        assert_eq!(checked(&Err(CheckError::Failed("offline".into())))["error"], "offline");
    }
}
