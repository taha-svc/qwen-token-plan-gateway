//! `POST /v1/decisions` → `decision-model`.

use axum::Json;
use axum::extract::{Extension, State};
use axum::response::{IntoResponse, Response};
use bytes::Bytes;
use serde_json::Value;

use super::{json_body, present, with_ignored};
use crate::auth::KeyLabel;
use crate::error::ApiError;
use crate::models::Family;
use crate::state::{AppState, kind};
use crate::translate::decisions;
use crate::upstream::paths;

/// Accepted for SDK compatibility; Token Plan has no equivalent.
const IGNORED: &[&str] = &["prompt_cache_key", "prompt_cache_options", "safety_identifier"];

pub async fn create(
    State(state): State<AppState>,
    Extension(key): Extension<KeyLabel>,
    body: Bytes,
) -> Result<Response, ApiError> {
    let req = json_body(&body)?;
    let model = req
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or("decision-model")
        .to_owned();
    let upstream_model = state.resolver.resolve(&model, Family::Decision)?;
    let (upstream_body, plan) = decisions::to_upstream(&req, &upstream_model)?;
    let resp = state.upstream.post_json(paths::DECISIONS, &upstream_body, &[]).await?;
    let out = decisions::from_upstream(&plan, &resp, &model);
    let tokens = out
        .pointer("/usage/input_tokens")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    state.record(&key, kind::DECISION_TOKENS, tokens).await;
    Ok(with_ignored(Json(out).into_response(), &present(&req, IGNORED)))
}
