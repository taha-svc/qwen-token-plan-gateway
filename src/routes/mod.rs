//! HTTP edge: OpenAI request parsing and response shaping. Translation lives in `translate`.

pub mod audio;
pub mod decisions;
pub mod images;
pub mod models;
pub mod passthrough;
pub mod videos;

use std::time::Instant;

use axum::Router;
use axum::extract::{DefaultBodyLimit, Extension, Multipart, Request, State};
use axum::http::HeaderValue;
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get, post};
use bytes::Bytes;
use serde_json::{Value, json};

use crate::auth::{self, KeyLabel};
use crate::db::now;
use crate::error::ApiError;
use crate::state::AppState;

/// Large enough for OpenAI's 25 MB audio limit and several base64 images in one JSON body.
pub(crate) const BODY_LIMIT: usize = 64 * 1024 * 1024;

pub fn router(state: AppState) -> Router {
    let v1 = v1_routes();
    let api = v1
        .clone()
        .layer(middleware::from_fn_with_state(state.clone(), auth::require_key));
    // The admin playground calls the same handlers in-process as its own key label, so a
    // session never needs (or gets) a client key.
    let playground = v1.with_state(state.clone());
    Router::new()
        .route("/health", get(|| async { axum::Json(json!({ "status": "ok" })) }))
        // Authenticates itself: browsers present keys as a WebSocket subprotocol. POST is
        // OpenAI's older WebRTC offer, refused like /v1/realtime/calls.
        .route(
            "/v1/realtime",
            get(crate::realtime::connect).post(crate::realtime::webrtc_unsupported),
        )
        .route("/v1/realtime/calls", any(crate::realtime::webrtc_unsupported))
        .route("/v1/realtime/calls/{*rest}", any(crate::realtime::webrtc_unsupported))
        .merge(crate::admin::router(state.clone(), playground))
        .merge(api)
        .layer(middleware::from_fn(log_request))
        .with_state(state)
}

/// Every `/v1` route, without the client-key check (which `router` adds).
fn v1_routes() -> Router<AppState> {
    Router::new()
        .route("/v1/models", get(models::list))
        .route("/v1/models/{*id}", get(models::retrieve))
        .route("/v1/decisions", post(decisions::create))
        .route("/v1/audio/speech", post(audio::speech))
        .route("/v1/audio/transcriptions", post(audio::transcriptions))
        .route("/v1/audio/translations", post(audio::translations))
        .route("/v1/images/generations", post(images::generations))
        .route("/v1/images/edits", post(images::edits))
        .route("/v1/images/variations", post(images::variations))
        .route("/v1/videos", post(videos::create).get(videos::list))
        .route("/v1/videos/edits", post(videos::edits))
        .route("/v1/videos/extensions", post(videos::extensions))
        .route("/v1/videos/characters", post(videos::characters))
        .route("/v1/videos/characters/{id}", get(videos::characters))
        .route("/v1/videos/{id}", get(videos::retrieve).delete(videos::delete))
        .route("/v1/videos/{id}/content", get(videos::content))
        .route("/v1/videos/{id}/remix", post(videos::remix))
        .route("/v1/realtime/client_secrets", post(crate::realtime::client_secret))
        .route("/v1/realtime/sessions", post(crate::realtime::beta_session))
        .route("/v1/gateway/usage", get(usage))
        .fallback(passthrough::forward)
        .layer(DefaultBodyLimit::max(BODY_LIMIT))
}

async fn log_request(req: Request, next: Next) -> Response {
    let (method, path) = (req.method().clone(), req.uri().path().to_owned());
    let started = Instant::now();
    let resp = next.run(req).await;
    let key = resp
        .extensions()
        .get::<KeyLabel>()
        .map(|k| k.0.as_str())
        .unwrap_or("-")
        .to_owned();
    tracing::info!(%method, %path, status = resp.status().as_u16(), ms = started.elapsed().as_millis() as u64, key, "request");
    resp
}

/// Parses a JSON object body with OpenAI-style errors (axum's `Json` rejection has its own).
pub fn json_body(body: &Bytes) -> Result<Value, ApiError> {
    let v: Value = serde_json::from_slice(body).map_err(|e| ApiError::invalid(format!("invalid JSON body: {e}")))?;
    if !v.is_object() {
        return Err(ApiError::invalid("request body must be a JSON object"));
    }
    Ok(v)
}

pub fn is_multipart(headers: &axum::http::HeaderMap) -> bool {
    headers
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.starts_with("multipart/form-data"))
}

/// One multipart field: text, or a file with its name and content type.
pub struct FormField {
    pub name: String,
    pub file_name: Option<String>,
    pub content_type: Option<String>,
    pub data: Bytes,
}

impl FormField {
    pub fn text(&self) -> Result<String, ApiError> {
        String::from_utf8(self.data.to_vec())
            .map_err(|_| ApiError::invalid_param(&self.name, "field is not UTF-8 text"))
    }
}

pub async fn read_form(mut form: Multipart) -> Result<Vec<FormField>, ApiError> {
    let mut fields = Vec::new();
    while let Some(field) = form
        .next_field()
        .await
        .map_err(|e| ApiError::invalid(format!("multipart body: {e}")))?
    {
        let name = field.name().unwrap_or_default().to_owned();
        let file_name = field.file_name().map(String::from);
        let content_type = field.content_type().map(String::from);
        let data = field
            .bytes()
            .await
            .map_err(|e| ApiError::invalid(format!("multipart field {name:?}: {e}")))?;
        fields.push(FormField {
            name,
            file_name,
            content_type,
            data,
        });
    }
    Ok(fields)
}

/// Lists request parameters that were accepted but have no Token Plan equivalent.
pub fn with_ignored(mut resp: Response, ignored: &[String]) -> Response {
    if !ignored.is_empty()
        && let Ok(v) = HeaderValue::from_str(&ignored.join(","))
    {
        resp.headers_mut().insert("x-gateway-ignored-params", v);
    }
    resp
}

/// Names from `candidates` present in a JSON body.
pub fn present(body: &Value, candidates: &[&str]) -> Vec<String> {
    candidates
        .iter()
        .filter(|k| body.get(**k).is_some_and(|v| !v.is_null()))
        .map(|k| k.to_string())
        .collect()
}

async fn usage(State(state): State<AppState>, Extension(key): Extension<KeyLabel>) -> Result<Response, ApiError> {
    let t = now();
    let day = t - t.rem_euclid(86_400);
    let summarize = |rows: Vec<(String, i64, f64)>| -> Value {
        rows.into_iter()
            .map(|(kind, requests, units)| (kind, json!({ "requests": requests, "units": units })))
            .collect()
    };
    let today = state
        .db
        .usage_summary(&key.0, day)
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?;
    let month = state
        .db
        .usage_summary(&key.0, t - 30 * 86_400)
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?;
    let limits = &state.cfg.limits;
    let body = json!({
        "key": key.0,
        "today_utc": summarize(today),
        "last_30_days": summarize(month),
        "daily_caps": {
            "videos": limits.videos_per_day,
            "images": limits.images_per_day,
            "realtime_minutes": limits.realtime_minutes_per_day,
        },
    });
    Ok(axum::Json(body).into_response())
}
