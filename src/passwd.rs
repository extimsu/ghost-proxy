//! Passwords stored as argon2id hashes instead of as given: `ghost-proxy -hash` makes one, and a
//! listener user whose password starts with `$argon2` is checked against it.

use crate::*;
use argon2::password_hash::phc::PasswordHash;
use argon2::{Argon2, PasswordHasher, PasswordVerifier};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::Read;

pub fn is_hash(p: &str) -> bool {
    p.starts_with("$argon2")
}

/// Why `p` is not a usable argon2 hash, if it is not.
pub fn check_hash(p: &str) -> Result<(), String> {
    let h = PasswordHash::new(p).map_err(|e| format!("not an argon2 hash ({e}): make one with ghost-proxy -hash"))?;
    argon2::Params::try_from(&h).map_err(|e| format!("bad argon2 parameters: {e}"))?;
    Ok(())
}

/// An argon2id hash of `pass` with a random salt and the recommended parameters (19 MiB, t=2).
pub fn hash(pass: &[u8]) -> io::Result<String> {
    let mut salt = [0u8; 16];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut salt)?;
    Argon2::default()
        .hash_password_with_salt(pass, &salt)
        .map(|h| h.to_string())
        .map_err(|e| err(format!("argon2: {e}")))
}

/// Each stored hash and the SHA-256 of the password that last matched it: a client that logs
/// in again costs a lookup, not another argon2 run. One entry per hashed user.
static VERIFIED: LazyLock<Mutex<HashMap<String, [u8; 32]>>> = LazyLock::new(Default::default);
/// argon2 runs at a time: each takes about 19 MiB and tens of milliseconds of one core.
static RUNS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);

pub async fn verify(hash: &str, pass: &[u8]) -> bool {
    let digest: [u8; 32] = Sha256::digest(pass).into();
    if lock(&VERIFIED).get(hash).is_some_and(|d| ct_eq(&digest, d)) {
        return true;
    }
    let Ok(_run) = RUNS.acquire().await else {
        return false;
    };
    let (h, p) = (hash.to_string(), pass.to_vec());
    let ok = tokio::task::spawn_blocking(move || {
        PasswordHash::new(&h).is_ok_and(|h| Argon2::default().verify_password(&p, &h).is_ok())
    })
    .await
    .unwrap_or(false);
    if ok {
        lock(&VERIFIED).insert(hash.to_string(), digest);
    }
    ok
}
