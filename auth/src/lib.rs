//! Password and opaque session primitives for MagicMtn hosts.
use anyhow::{ensure, Result};
use argon2::{
    password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString},
    Argon2,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use http::{header, HeaderMap, HeaderValue};
use rand::{rngs::OsRng, RngCore};
use sha2::{Digest, Sha256};

pub fn hash_password(password: &str) -> Result<String> {
    ensure!(
        (15..=1024).contains(&password.chars().count()) && password.len() <= 4096,
        "password must contain 15 to 1024 characters"
    );
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| anyhow::anyhow!("password hashing failed: {e}"))
}
pub fn verify_password(password: &str, hash: &str) -> bool {
    if password.len() > 4096 {
        return false;
    }
    PasswordHash::new(hash).ok().is_some_and(|hash| {
        Argon2::default()
            .verify_password(password.as_bytes(), &hash)
            .is_ok()
    })
}

pub fn secret() -> String {
    let mut bytes = [0u8; 32];
    OsRng.fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}
pub fn digest(value: &str) -> String {
    hex::encode(Sha256::digest(value.as_bytes()))
}
pub fn cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(header::COOKIE)?
        .to_str()
        .ok()?
        .split(';')
        .find_map(|c| {
            let (key, value) = c.trim().split_once('=')?;
            (key == name).then(|| value.to_owned())
        })
}
pub fn bearer(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")
}
pub fn session_token(headers: &HeaderMap) -> Option<String> {
    bearer(headers)
        .map(str::to_owned)
        .or_else(|| cookie(headers, "magicmtn_session"))
}
pub fn session_cookie(name: &str, value: &str, age: u32, secure: bool) -> HeaderValue {
    let value = format!(
        "{name}={value}; Path=/; HttpOnly; SameSite=Lax; Max-Age={age}{}",
        if secure { "; Secure" } else { "" }
    );

    HeaderValue::from_str(&value).expect("safe cookie")
}

#[cfg(feature = "postgres")]
pub mod desktop;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passwords_and_tokens_are_compatible() {
        assert!(hash_password(&secret()[..14]).is_err());
        let pass = secret();
        let hash = hash_password(&pass).unwrap();
        assert!(verify_password(&pass, &hash));
        assert!(!verify_password(&secret(), &hash));
        assert_eq!(
            digest("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let mut headers = HeaderMap::new();
        headers.insert(
            header::COOKIE,
            HeaderValue::from_static("other=a; magicmtn_session=b"),
        );
        assert_eq!(session_token(&headers).as_deref(), Some("b"));
        headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer cli"),
        );
        assert_eq!(session_token(&headers).as_deref(), Some("cli"));
        assert_eq!(
            session_cookie("magicmtn_session", "b", 604800, true),
            "magicmtn_session=b; Path=/; HttpOnly; SameSite=Lax; Max-Age=604800; Secure"
        );
    }
}

/// Browser and approved CLI sessions have the same lifetime on every host.
pub const SESSION_SECONDS: u32 = 7 * 24 * 60 * 60;

#[cfg(feature = "postgres")]
pub mod challenge;
#[cfg(feature = "passkeys")]
pub mod passkeys;
#[cfg(feature = "postgres")]
pub mod sessions;
