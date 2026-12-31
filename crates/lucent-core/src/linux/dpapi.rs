//! Secrets (API keys, tokens) sealed with a key that the desktop's wallet keeps (KWallet, through the Secret Service), as
//! DPAPI does with the Windows account: what is on the disk is of no use without the user's session.

use std::collections::HashMap;
use std::sync::OnceLock;

use sha2::{Digest, Sha256};
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

use super::bus;

const SERVICE: &str = "org.freedesktop.secrets";
const ROOT: bus::At = (SERVICE, "/org/freedesktop/secrets", "org.freedesktop.Secret.Service");

fn random<const N: usize>() -> Result<[u8; N], String> {
    use std::io::Read;
    let mut b = [0u8; N];
    std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut b)).map_err(|e| e.to_string())?;
    Ok(b)
}

type Secret = (OwnedObjectPath, Vec<u8>, Vec<u8>, String);

/// The key kept in the wallet, made on first use.
fn from_wallet() -> Result<[u8; 32], String> {
    let s = || bus::session();
    let (_, session): (OwnedValue, OwnedObjectPath) = bus::ask(s(), ROOT, "OpenSession", &("plain", Value::from("")))?;
    let attributes = HashMap::from([("application", "lucent-obsidian"), ("kind", "secret-key")]);
    let find = || bus::ask::<_, (Vec<OwnedObjectPath>, Vec<OwnedObjectPath>)>(s(), ROOT, "SearchItems", &(&attributes,));
    let (open, locked) = find()?;
    if open.is_empty() && !locked.is_empty() {
        return Err("the wallet is locked".into());
    }
    if let Some(item) = open.first() {
        let (secret,): (Secret,) = bus::ask(s(), (SERVICE, item.as_str(), "org.freedesktop.Secret.Item"), "GetSecret", &(&session,)).map(|x: Secret| (x,))?;
        return secret.2.try_into().map_err(|_| "the wallet holds something else".into());
    }
    let key = random::<32>()?;
    let properties = HashMap::from([
        ("org.freedesktop.Secret.Item.Label", Value::from("Lucent Obsidian")),
        ("org.freedesktop.Secret.Item.Attributes", Value::from(attributes.clone())),
    ]);
    let (item, prompt): (OwnedObjectPath, OwnedObjectPath) = bus::ask(
        s(),
        (SERVICE, "/org/freedesktop/secrets/aliases/default", "org.freedesktop.Secret.Collection"),
        "CreateItem",
        &(properties, (&session, Vec::<u8>::new(), key.to_vec(), "application/octet-stream"), true),
    )?;
    if item.as_str() == "/" {
        return Err(format!("the wallet asks first ({})", prompt.as_str()));
    }
    Ok(key)
}

fn key() -> Result<[u8; 32], String> {
    static KEY: OnceLock<[u8; 32]> = OnceLock::new();
    if let Some(k) = KEY.get() {
        return Ok(*k);
    }
    let k = from_wallet().map_err(|e| format!("no access to the wallet: {e}"))?;
    Ok(*KEY.get_or_init(|| k))
}

/// The keystream: SHA-256 of the key, the nonce and a counter.
fn stream(key: &[u8; 32], nonce: &[u8], data: &mut [u8]) {
    for (i, block) in data.chunks_mut(32).enumerate() {
        let pad = Sha256::new().chain_update(b"lucent stream").chain_update(key).chain_update(nonce).chain_update((i as u64).to_le_bytes()).finalize();
        block.iter_mut().zip(pad).for_each(|(b, p)| *b ^= p);
    }
}

/// HMAC-SHA-256 (RFC 2104) of the nonce and the sealed bytes.
fn tag(key: &[u8; 32], sealed: &[u8]) -> [u8; 32] {
    let pad = |x: u8| {
        let mut p = [x; 64];
        p.iter_mut().zip(key).for_each(|(p, k)| *p ^= k);
        p
    };
    let inner = Sha256::new().chain_update(pad(0x36)).chain_update(b"lucent tag").chain_update(sealed).finalize();
    Sha256::new().chain_update(pad(0x5C)).chain_update(inner).finalize().into()
}

fn seal(key: &[u8; 32], nonce: [u8; 16], plain: &[u8]) -> Vec<u8> {
    let mut out = nonce.to_vec();
    out.extend(plain);
    stream(key, &nonce, &mut out[16..]);
    let t = tag(key, &out);
    out.extend(t);
    out
}

fn unseal(key: &[u8; 32], sealed: &[u8]) -> Option<Vec<u8>> {
    let (body, t) = sealed.split_at_checked(sealed.len().checked_sub(32)?)?;
    let differs = tag(key, body).iter().zip(t).fold(0, |d, (a, b)| d | (a ^ b));
    let (nonce, data) = body.split_at_checked(16)?;
    if differs != 0 {
        return None;
    }
    let mut out = data.to_vec();
    stream(key, nonce, &mut out);
    Some(out)
}

pub fn protect(plaintext: &[u8]) -> Result<Vec<u8>, String> {
    Ok(seal(&key()?, random()?, plaintext))
}

pub fn unprotect(ciphertext: &[u8]) -> Result<Vec<u8>, String> {
    unseal(&key()?, ciphertext).ok_or_else(|| "sealed by another session".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_same_key_opens_an_untouched_secret() {
        let (k, plain) = ([7; 32], b"a secret longer than one block of thirty-two bytes");
        let s = seal(&k, [1; 16], plain);
        assert_eq!(unseal(&k, &s).as_deref(), Some(&plain[..]));
        assert_ne!(&s[16..16 + plain.len()], &plain[..]);
        assert!(unseal(&[8; 32], &s).is_none());
        let mut bad = s.clone();
        bad[20] ^= 1;
        assert!(unseal(&k, &bad).is_none() && unseal(&k, &[0; 10]).is_none());
    }
}
