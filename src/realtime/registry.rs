//! Process-wide realtime state: which sessions are open (for per-key limits and the admin
//! page) and the short-lived client secrets browsers connect with.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::translate::Dialect;
use crate::auth::KeyLabel;
use crate::db::now;
use crate::error::ApiError;

/// Client secrets outstanding at once, across all keys; minting beyond this is refused.
const MAX_SECRETS: usize = 10_000;

#[derive(Clone, Default)]
pub struct Registry(Arc<Mutex<Inner>>);

#[derive(Default)]
struct Inner {
    next_id: u64,
    open: HashMap<u64, LiveSession>,
    /// By SHA-256 of the secret, so a memory dump doesn't hold usable secrets.
    secrets: HashMap<[u8; 32], ClientSecret>,
}

/// An open session, as listed on the admin page.
#[derive(Clone, Debug, Serialize)]
pub struct LiveSession {
    pub key: String,
    pub model: String,
    pub started_at: i64,
}

/// A secret minted by `POST /v1/realtime/client_secrets` (or the beta `/v1/realtime/sessions`):
/// one connection, before `expires_at`, as the key that minted it.
#[derive(Clone, Debug)]
pub struct ClientSecret {
    pub label: KeyLabel,
    pub expires_at: i64,
    pub model: String,
    /// The session settings to apply first, in `dialect`'s shape.
    pub session: Option<Value>,
    pub dialect: Dialect,
}

/// Holds a slot in the open-session table; dropping it frees the slot.
pub struct OpenSession {
    registry: Registry,
    id: u64,
}

impl Drop for OpenSession {
    fn drop(&mut self) {
        self.registry.lock().open.remove(&self.id);
    }
}

/// Client secrets look like OpenAI's ephemeral keys.
pub const SECRET_PREFIX: &str = "ek_";

impl Registry {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.0.lock().expect("realtime registry lock poisoned")
    }

    /// Takes a session slot for `label`, refusing past `per_key` open sessions (0 = no limit).
    pub fn open(&self, label: &KeyLabel, per_key: u64, model: &str) -> Result<OpenSession, ApiError> {
        let mut inner = self.lock();
        let held = inner.open.values().filter(|s| s.key == label.0).count() as u64;
        if per_key > 0 && held >= per_key {
            return Err(ApiError::rate_limited(format!(
                "this key already has {held} realtime session(s) open (the limit is {per_key})"
            ))
            .with_code("concurrent_sessions_exceeded"));
        }
        inner.next_id += 1;
        let id = inner.next_id;
        inner.open.insert(
            id,
            LiveSession {
                key: label.0.clone(),
                model: model.to_owned(),
                started_at: now(),
            },
        );
        Ok(OpenSession {
            registry: self.clone(),
            id,
        })
    }

    pub fn live(&self) -> Vec<LiveSession> {
        let mut list: Vec<LiveSession> = self.lock().open.values().cloned().collect();
        list.sort_by_key(|s| s.started_at);
        list
    }

    pub fn mint(&self, secret: ClientSecret) -> Result<String, ApiError> {
        let token = format!(
            "{SECRET_PREFIX}{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        let mut inner = self.lock();
        let t = now();
        inner.secrets.retain(|_, s| s.expires_at > t);
        if inner.secrets.len() >= MAX_SECRETS {
            return Err(ApiError::rate_limited(
                "too many unused realtime client secrets; try again shortly",
            ));
        }
        inner.secrets.insert(Sha256::digest(&token).into(), secret);
        Ok(token)
    }

    /// Uses up a secret: valid once, and only before it expires.
    pub fn redeem(&self, token: &str) -> Option<ClientSecret> {
        let secret = self.lock().secrets.remove(&<[u8; 32]>::from(Sha256::digest(token)))?;
        (secret.expires_at > now()).then_some(secret)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secret(expires_in: i64) -> ClientSecret {
        ClientSecret {
            label: KeyLabel("key-1".into()),
            expires_at: now() + expires_in,
            model: "gpt-realtime".into(),
            session: None,
            dialect: Dialect::Ga,
        }
    }

    #[test]
    fn secrets_work_once_and_not_after_expiry() {
        let r = Registry::default();
        let token = r.mint(secret(60)).unwrap();
        assert!(token.starts_with(SECRET_PREFIX) && token.len() == 67);
        assert_eq!(r.redeem(&token).unwrap().label.0, "key-1");
        assert!(r.redeem(&token).is_none(), "single use");
        let expired = r.mint(secret(-1)).unwrap();
        assert!(r.redeem(&expired).is_none());
        assert!(r.redeem("ek_guess").is_none());
    }

    #[test]
    fn per_key_limit_frees_on_drop() {
        let r = Registry::default();
        let a = KeyLabel("key-a".into());
        let first = r.open(&a, 2, "m").unwrap();
        let _second = r.open(&a, 2, "m").unwrap();
        assert!(r.open(&a, 2, "m").is_err());
        assert!(r.open(&KeyLabel("key-b".into()), 2, "m").is_ok(), "limits are per key");
        drop(first);
        assert!(r.open(&a, 2, "m").is_ok());
        assert_eq!(r.live().len(), 1, "only `_second` is still held");
        assert!(r.open(&a, 0, "m").is_ok(), "0 means no limit");
    }
}
