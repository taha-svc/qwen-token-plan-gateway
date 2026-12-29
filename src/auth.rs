//! Client API keys: `Authorization: Bearer <key>` (OpenAI SDKs, LLM routers) or `x-api-key`.
//! Keys are held only as SHA-256 digests and compared in constant time.

use std::sync::{Arc, RwLock};

use axum::extract::{Request, State};
use axum::http::HeaderMap;
use axum::middleware::Next;
use axum::response::Response;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::error::ApiError;
use crate::state::AppState;

/// Which key authenticated a request, as `key-<first 8 hex of its digest>`. Used for usage
/// accounting, per-key caps and video ownership; the key itself is never stored.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyLabel(pub String);

/// Accepted keys from two sources that change independently: `external` (config, env and an
/// optional file/command/Vault source, refreshed in the background) and `managed` (created in the admin UI, stored in
/// SQLite). Each source is swapped whole, so a refresh of one never drops the other.
#[derive(Clone, Default)]
pub struct KeySet(Arc<RwLock<Sources>>);

#[derive(Default)]
struct Sources {
    external: Arc<Vec<[u8; 32]>>,
    managed: Arc<Vec<[u8; 32]>>,
}

pub fn digest(key: &str) -> [u8; 32] {
    Sha256::digest(key.trim().as_bytes()).into()
}

/// A new client key: `tpg_` plus 64 hex characters (256 random bits).
pub fn generate_key() -> String {
    format!("tpg_{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple())
}

pub fn label_of(d: &[u8; 32]) -> String {
    format!("key-{}", &hex::encode(d)[..8])
}

impl KeySet {
    pub fn new(external: Vec<[u8; 32]>) -> Self {
        let set = Self::default();
        set.set_external(external);
        set
    }

    /// Digests of plaintext keys followed by already-hex-encoded digests.
    pub fn digests(plain: &[String], hex_digests: &[String]) -> Vec<[u8; 32]> {
        let from_hex = hex_digests.iter().filter_map(|h| hex::decode(h).ok()?.try_into().ok());
        plain.iter().map(|k| digest(k)).chain(from_hex).collect()
    }

    pub fn set_external(&self, digests: Vec<[u8; 32]>) {
        self.0.write().expect("key lock poisoned").external = Arc::new(digests);
    }

    pub fn set_managed(&self, digests: Vec<[u8; 32]>) {
        self.0.write().expect("key lock poisoned").managed = Arc::new(digests);
    }

    /// Labels of the keys from the configuration, for the admin UI (which can't change them).
    pub fn external_labels(&self) -> Vec<String> {
        let external = self.0.read().expect("key lock poisoned").external.clone();
        let mut labels: Vec<String> = external.iter().map(label_of).collect();
        labels.sort();
        labels.dedup();
        labels
    }

    /// Compares against every key so timing reveals neither which key matched nor how close a
    /// guess was.
    pub fn identify(&self, presented: &str) -> Option<KeyLabel> {
        let d = digest(presented);
        let (external, managed) = {
            let sources = self.0.read().expect("key lock poisoned");
            (sources.external.clone(), sources.managed.clone())
        };
        let mut found = None;
        for k in external.iter().chain(managed.iter()) {
            if bool::from(k.ct_eq(&d)) {
                found = Some(KeyLabel(label_of(k)));
            }
        }
        found
    }
}

/// The key from `x-api-key` or `Authorization: Bearer`, trimmed.
pub fn presented_key(headers: &HeaderMap) -> Option<&str> {
    if let Some(k) = headers.get("x-api-key").and_then(|v| v.to_str().ok()) {
        return Some(k.trim());
    }
    let auth = headers.get(axum::http::header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, key) = auth.split_once(' ')?;
    scheme.eq_ignore_ascii_case("bearer").then_some(key.trim())
}

pub async fn require_key(State(state): State<AppState>, mut req: Request, next: Next) -> Result<Response, ApiError> {
    let presented = presented_key(req.headers())
        .ok_or_else(|| ApiError::authentication("missing API key (Authorization: Bearer or x-api-key)"))?;
    let label = state
        .keys
        .identify(presented)
        .ok_or_else(|| ApiError::authentication("invalid API key"))?;
    req.extensions_mut().insert(label.clone());
    let mut resp = next.run(req).await;
    // Read by the request log.
    resp.extensions_mut().insert(label);
    Ok(resp)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifies_plain_and_hex_keys() {
        let hex_key = hex::encode(digest("from-hex-digest-key"));
        let set = KeySet::new(KeySet::digests(&["plain-client-key-1".into()], &[hex_key]));
        for k in ["plain-client-key-1", "from-hex-digest-key"] {
            assert_eq!(set.identify(k), Some(KeyLabel(label_of(&digest(k)))));
        }
        assert_eq!(set.identify("nope"), None);
    }

    #[test]
    fn refreshing_one_source_keeps_the_other() {
        let set = KeySet::new(vec![digest("external-key-0001")]);
        set.set_managed(vec![digest("managed-key-00001")]);
        set.set_external(vec![digest("external-key-0002")]);
        assert!(set.identify("managed-key-00001").is_some());
        assert!(set.identify("external-key-0001").is_none());
        set.set_managed(Vec::new());
        assert!(set.identify("managed-key-00001").is_none());
        assert!(set.identify("external-key-0002").is_some());
        assert_eq!(set.external_labels(), vec![label_of(&digest("external-key-0002"))]);
    }
}
