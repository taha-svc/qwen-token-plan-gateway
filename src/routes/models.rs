//! `GET /v1/models`: Token Plan's live catalog plus the gateway's OpenAI aliases, each tagged
//! with the route that serves it.

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::Json;
use axum::extract::{Path, State};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::error::ApiError;
use crate::models::Family;
use crate::state::AppState;
use crate::upstream::paths;

const TTL: Duration = Duration::from_secs(300);

#[derive(Clone, Default)]
pub struct Cache(Arc<Mutex<Option<Snapshot>>>);

type Snapshot = (Instant, Vec<Value>);

pub(crate) fn endpoint(family: Family) -> &'static str {
    match family {
        Family::Text => "/v1/chat/completions",
        Family::Speech => "/v1/audio/speech",
        Family::Transcription => "/v1/audio/transcriptions",
        Family::Image => "/v1/images/generations",
        Family::Video => "/v1/videos",
        Family::Decision => "/v1/decisions",
        Family::Realtime => "/v1/realtime",
    }
}

pub(crate) async fn catalog(state: &AppState) -> Result<Vec<Value>, ApiError> {
    let mut cache = state.models_cache.0.lock().await;
    if let Some((at, models)) = cache.as_ref()
        && at.elapsed() < TTL
    {
        return Ok(models.clone());
    }
    let upstream = state.upstream.get_json(&format!("{}models", paths::COMPATIBLE)).await?;
    let mut models: Vec<Value> = upstream
        .get("data")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .map(|mut m| {
            let id = m.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
            m["x_gateway_endpoint"] = json!(endpoint(Family::of(&id)));
            m
        })
        .collect();
    for (alias, target) in state.resolver.aliases() {
        models.push(json!({
            "id": alias,
            "object": "model",
            "created": 0,
            "owned_by": "qwen-token-plan-gateway",
            "x_gateway_endpoint": endpoint(Family::of(target)),
            "x_token_plan_model": target,
        }));
    }
    *cache = Some((Instant::now(), models.clone()));
    Ok(models)
}

pub async fn list(State(state): State<AppState>) -> Result<Response, ApiError> {
    Ok(Json(json!({ "object": "list", "data": catalog(&state).await? })).into_response())
}

pub async fn retrieve(State(state): State<AppState>, Path(id): Path<String>) -> Result<Response, ApiError> {
    catalog(&state)
        .await?
        .into_iter()
        .find(|m| m.get("id").and_then(Value::as_str) == Some(id.as_str()))
        .map(|m| Json(m).into_response())
        .ok_or_else(|| ApiError::not_found(format!("model {id:?} not found")).with_code("model_not_found"))
}
