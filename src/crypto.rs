//! Random identifiers, hashes of tokens and passwords.

use argon2::{
    Argon2,
    password_hash::{PasswordHasher, PasswordVerifier, phc::PasswordHash},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use sha2::{Digest, Sha256};
use std::sync::LazyLock;

/// A short id, safe in names of files and containers.
pub fn new_id() -> String {
    hex::encode(rand::random::<[u8; 8]>())
}

/// Impossible to guess.
pub fn new_secret() -> String {
    URL_SAFE_NO_PAD.encode(rand::random::<[u8; 32]>())
}

/// A code to copy by hand: 60 bits, without letters that look alike.
pub fn new_code() -> String {
    const LETTERS: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let code = rand::random::<[u8; 12]>().map(|byte| LETTERS[usize::from(byte) % LETTERS.len()] as char);
    let parts: Vec<String> = code.chunks(4).map(|part| part.iter().collect()).collect();
    parts.join("-")
}

/// How secrets that nobody can guess are kept: a slow hash adds nothing.
pub fn sha256_hex(data: impl AsRef<[u8]>) -> String {
    hex::encode(Sha256::digest(data.as_ref()))
}

pub async fn hash_password(password: String) -> anyhow::Result<String> {
    tokio::task::spawn_blocking(move || {
        let hash = Argon2::default().hash_password(password.as_bytes());
        hash.map(|hash| hash.to_string()).map_err(|error| anyhow::anyhow!("password hash: {error}"))
    })
    .await?
}

/// Compared when there is no user, so that the answer takes as long.
static NOBODY: LazyLock<String> =
    LazyLock::new(|| Argon2::default().hash_password(b"nobody").map(|hash| hash.to_string()).unwrap_or_default());

/// Whether a hash comes from Cubel 0.0.x, and should be written again.
pub fn is_old(hash: &str) -> bool {
    hash.starts_with("$2")
}

/// Whether the password is the one of `hash`. Never, without a hash.
pub async fn verify_password(password: String, hash: Option<String>) -> anyhow::Result<bool> {
    let known = hash.is_some();
    let matches = tokio::task::spawn_blocking(move || {
        let hash = hash.unwrap_or_else(|| NOBODY.clone());
        if is_old(&hash) {
            return bcrypt::verify(password, &hash).unwrap_or_default();
        }
        PasswordHash::new(&hash).is_ok_and(|hash| Argon2::default().verify_password(password.as_bytes(), &hash).is_ok())
    })
    .await?;
    Ok(known && matches)
}
