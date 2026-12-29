//! Admin authentication: argon2 passwords, a login lockout, session cookies with a per-session
//! CSRF token, and one-time setup tokens. Kept apart from client API keys: a key never opens
//! the UI and a session never calls `/v1/*`.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use argon2::Argon2;
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use axum::http::{HeaderMap, HeaderValue, header};
use rand_core::{OsRng, RngCore};
use sha2::{Digest, Sha256};

use super::store::Account;
use crate::config::{AdminConfig, AdminPassword};

pub const SESSION_COOKIE: &str = "tpg_admin";
pub const CSRF_HEADER: &str = "x-csrf-token";
const MAX_FAILURES: u32 = 5;
const LOCKOUT: Duration = Duration::from_secs(15 * 60);

#[derive(Debug, thiserror::Error)]
pub enum PasswordError {
    #[error("hashing the password failed: {0}")]
    Hash(String),
}

/// 32 random bytes as hex: session tokens, CSRF tokens, setup tokens.
pub fn random_token() -> String {
    let mut bytes = [0u8; 32];
    OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}

pub fn sha256_hex(value: &str) -> String {
    hex::encode(Sha256::digest(value.as_bytes()))
}

/// Argon2id with the crate's recommended parameters. CPU-heavy: call from a blocking task.
pub fn hash_password(password: &str) -> Result<String, PasswordError> {
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| PasswordError::Hash(e.to_string()))
}

pub fn verify_password(password: &str, hash: &str) -> bool {
    PasswordHash::new(hash)
        .map(|parsed| Argon2::default().verify_password(password.as_bytes(), &parsed).is_ok())
        .unwrap_or(false)
}

pub async fn hash_password_async(password: String) -> Result<String, PasswordError> {
    tokio::task::spawn_blocking(move || hash_password(&password))
        .await
        .map_err(|e| PasswordError::Hash(e.to_string()))?
}

pub async fn verify_password_async(password: String, hash: String) -> bool {
    tokio::task::spawn_blocking(move || verify_password(&password, &hash))
        .await
        .unwrap_or(false)
}

/// Process-wide login lockout: five wrong passwords lock logins for 15 minutes. One admin
/// account, so one counter; it is deliberately not keyed by IP (behind a proxy, every
/// request can share one).
#[derive(Default)]
pub struct Lockout(Mutex<LockoutState>);

#[derive(Default)]
struct LockoutState {
    failures: u32,
    locked_until: Option<Instant>,
}

impl Lockout {
    /// Seconds until logins open again, if they are locked now.
    pub fn locked_for(&self) -> Option<u64> {
        let mut state = self.0.lock().expect("lockout poisoned");
        match state.locked_until {
            Some(until) if until > Instant::now() => Some((until - Instant::now()).as_secs().max(1)),
            Some(_) => {
                *state = LockoutState::default();
                None
            }
            None => None,
        }
    }

    pub fn record_failure(&self) {
        let mut state = self.0.lock().expect("lockout poisoned");
        state.failures += 1;
        if state.failures >= MAX_FAILURES {
            state.locked_until = Some(Instant::now() + LOCKOUT);
            tracing::warn!("admin login locked for 15 minutes after {MAX_FAILURES} wrong passwords");
        }
    }

    pub fn record_success(&self) {
        *self.0.lock().expect("lockout poisoned") = LockoutState::default();
    }
}

/// The account named in the config/env, hashed once at startup when given in plain text.
pub async fn env_account(cfg: &AdminConfig) -> Result<Option<Account>, PasswordError> {
    let hash = match &cfg.password {
        None => return Ok(None),
        Some(AdminPassword::Hash(h)) => h.clone(),
        Some(AdminPassword::Plain(p)) => hash_password_async(p.clone()).await?,
    };
    Ok(Some(Account {
        username: cfg.username.clone(),
        password_hash: hash,
    }))
}

pub fn session_cookie(headers: &HeaderMap) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(name, _)| *name == SESSION_COOKIE)
        .map(|(_, value)| value.to_owned())
        .filter(|v| !v.is_empty())
}

/// `Path=/admin` keeps the cookie off `/v1/*`; `SameSite=Strict` keeps it off cross-site
/// requests altogether.
pub fn set_cookie(token: &str, max_age_secs: i64, secure: bool) -> HeaderValue {
    let secure = if secure { "; Secure" } else { "" };
    HeaderValue::from_str(&format!(
        "{SESSION_COOKIE}={token}; Path=/admin; HttpOnly; SameSite=Strict; Max-Age={max_age_secs}{secure}"
    ))
    .expect("cookie is ASCII")
}

pub fn clear_cookie(secure: bool) -> HeaderValue {
    set_cookie("", 0, secure)
}

/// For requests made before a session exists (setup, login), which have no CSRF token: refuse
/// a browser request from another site. Requests without `Origin` (curl, scripts) pass.
pub fn same_origin(headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) else {
        return true;
    };
    let host = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    origin
        .split_once("://")
        .map(|(_, rest)| rest.trim_end_matches('/'))
        .is_some_and(|origin_host| origin_host.eq_ignore_ascii_case(host))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_and_verifies() {
        let hash = hash_password("correct horse battery").unwrap();
        assert!(verify_password("correct horse battery", &hash));
        assert!(!verify_password("wrong horse battery", &hash));
        assert!(!verify_password("anything", "not-a-hash"));
    }

    #[test]
    fn locks_after_five_failures_and_resets_on_success() {
        let lockout = Lockout::default();
        for _ in 0..4 {
            lockout.record_failure();
        }
        assert_eq!(lockout.locked_for(), None);
        lockout.record_success();
        for _ in 0..5 {
            lockout.record_failure();
        }
        assert!(lockout.locked_for().is_some_and(|s| s > 800));
    }

    #[test]
    fn reads_cookie_and_checks_origin() {
        let mut h = HeaderMap::new();
        h.insert(header::COOKIE, HeaderValue::from_static("a=1; tpg_admin=abc; b=2"));
        assert_eq!(session_cookie(&h).as_deref(), Some("abc"));
        h.insert(header::HOST, HeaderValue::from_static("gw.example:443"));
        assert!(same_origin(&h));
        h.insert(header::ORIGIN, HeaderValue::from_static("https://gw.example:443"));
        assert!(same_origin(&h));
        h.insert(header::ORIGIN, HeaderValue::from_static("https://evil.example"));
        assert!(!same_origin(&h));
        let cookie = set_cookie("t", 60, true);
        assert_eq!(
            cookie.to_str().unwrap(),
            "tpg_admin=t; Path=/admin; HttpOnly; SameSite=Strict; Max-Age=60; Secure"
        );
    }
}
