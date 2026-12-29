//! Shared per-process state handed to every handler.

use std::sync::Arc;

use crate::auth::{KeyLabel, KeySet};
use crate::config::Config;
use crate::db::{Db, now};
use crate::error::ApiError;
use crate::media::Media;
use crate::models::Resolver;
use crate::upstream::Upstream;
use crate::videos::VideoService;

#[derive(Clone)]
pub struct AppState {
    pub cfg: Arc<Config>,
    pub upstream: Upstream,
    pub keys: KeySet,
    pub resolver: Resolver,
    pub db: Db,
    pub media: Media,
    pub videos: VideoService,
    pub models_cache: crate::routes::models::Cache,
    pub admin: crate::admin::AdminHandle,
    pub realtime: crate::realtime::Registry,
}

/// Usage kinds recorded per key; `GET /v1/gateway/usage` reports them.
pub mod kind {
    pub const SPEECH_CHARS: &str = "speech_characters";
    pub const TRANSCRIPTION_SECONDS: &str = "transcription_seconds";
    pub const IMAGES: &str = "images";
    pub const VIDEOS: &str = "videos";
    pub const DECISION_TOKENS: &str = "decision_input_tokens";
    /// Wall-clock time of `/v1/realtime` sessions (the daily realtime cap counts this).
    pub const REALTIME_SECONDS: &str = "realtime_seconds";
    /// Tokens Token Plan reports per realtime response.
    pub const REALTIME_TOKENS: &str = "realtime_tokens";
}

fn start_of_utc_day() -> i64 {
    let t = now();
    t - t.rem_euclid(86_400)
}

impl AppState {
    /// Refuses a request that would push `key` past today's cap for `kind` (0 = no cap).
    pub async fn check_cap(&self, key: &KeyLabel, kind: &'static str, cap: u64, adding: u64) -> Result<(), ApiError> {
        if cap == 0 {
            return Ok(());
        }
        let used = self
            .db
            .usage_since(&key.0, kind, start_of_utc_day())
            .await
            .map_err(|e| ApiError::internal(e.to_string()))?;
        if used as u64 + adding > cap {
            return Err(ApiError::rate_limited(format!(
                "daily {kind} cap reached for this key ({used} of {cap} used today, UTC)"
            ))
            .with_code("daily_cap_exceeded"));
        }
        Ok(())
    }

    /// Records usage; a failure is logged, never surfaced, because the billed call already ran.
    pub async fn record(&self, key: &KeyLabel, kind: &'static str, units: f64) {
        if let Err(e) = self.db.record_usage(&key.0, kind, units).await {
            tracing::error!(error = %e, kind, "recording usage failed");
        }
    }
}
