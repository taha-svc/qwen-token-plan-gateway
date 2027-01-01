//! `/v1/realtime`: OpenAI's Realtime API over WebSocket, served by Token Plan's realtime voice
//! model. Clients speaking the GA API or the beta one (`OpenAI-Beta: realtime=v1`) connect as
//! they would to OpenAI; the gateway authenticates them, opens a Token Plan session and bridges
//! the two, translating events and audio (see [`translate`] and [`audio`]).
//!
//! Browsers can't set headers on a WebSocket, so they authenticate with a subprotocol
//! (`openai-insecure-api-key.<key>`), ideally with a short-lived client secret from
//! `POST /v1/realtime/client_secrets` instead of a real key.

pub mod audio;
pub mod bridge;
pub mod registry;
pub mod translate;

use std::time::Duration;

use axum::extract::ws::{WebSocketUpgrade, rejection::WebSocketUpgradeRejection};
use axum::extract::{Extension, Query, State};
use axum::http::HeaderMap;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use bytes::Bytes;
use futures_util::StreamExt;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message as UpMessage;

pub use registry::Registry;
use registry::{ClientSecret, SECRET_PREFIX};
use translate::{Dialect, Translator};

use crate::auth::KeyLabel;
use crate::db::now;
use crate::error::ApiError;
use crate::models::Family;
use crate::routes::json_body;
use crate::state::{AppState, kind};

/// The model used when a client names none (OpenAI requires one; this is lenient).
const DEFAULT_MODEL: &str = "gpt-realtime";
/// How long to wait for Token Plan's `session.created` before giving up.
const STARTUP_TIMEOUT: Duration = Duration::from_secs(15);
/// Client secret lifetimes, as OpenAI allows them (GA), and the fixed beta one.
const SECRET_TTL: (u64, u64, u64) = (10, 600, 7200);
const BETA_SECRET_TTL: i64 = 60;

const KEY_SUBPROTOCOL: &str = "openai-insecure-api-key.";
const BETA_SUBPROTOCOL: &str = "openai-beta.realtime-v1";

#[derive(Deserialize)]
pub struct ConnectQuery {
    model: Option<String>,
}

/// Subprotocols the client offered (`Sec-WebSocket-Protocol`, comma-separated).
fn offered_protocols(headers: &HeaderMap) -> Vec<String> {
    headers
        .get_all(axum::http::header::SEC_WEBSOCKET_PROTOCOL)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(|p| p.trim().to_owned())
        .collect()
}

fn presented_key(headers: &HeaderMap, protocols: &[String]) -> Option<String> {
    if let Some(k) = crate::auth::presented_key(headers) {
        return Some(k.to_owned());
    }
    protocols
        .iter()
        .find_map(|p| p.strip_prefix(KEY_SUBPROTOCOL))
        .map(String::from)
}

fn asks_for_beta(headers: &HeaderMap, protocols: &[String]) -> bool {
    let header = headers
        .get_all("openai-beta")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .any(|v| v.split(',').any(|p| p.trim() == "realtime=v1"));
    header || protocols.iter().any(|p| p == BETA_SUBPROTOCOL)
}

/// `GET /v1/realtime`: authenticates, opens the Token Plan session, then upgrades. Everything
/// that can fail (key, model, limits, Token Plan refusing) fails here as a normal HTTP error,
/// before the client has a socket.
pub async fn connect(
    State(state): State<AppState>,
    Query(query): Query<ConnectQuery>,
    headers: HeaderMap,
    upgrade: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Result<Response, ApiError> {
    let protocols = offered_protocols(&headers);
    let presented = presented_key(&headers, &protocols).ok_or_else(|| {
        ApiError::authentication(
            "missing API key (Authorization: Bearer, x-api-key, or the openai-insecure-api-key subprotocol)",
        )
    })?;
    let (label, secret) = if presented.starts_with(SECRET_PREFIX) {
        let secret = state
            .realtime
            .redeem(&presented)
            .ok_or_else(|| ApiError::authentication("the client secret is unknown, used or expired"))?;
        (secret.label.clone(), Some(secret))
    } else {
        let label = state
            .keys
            .identify(&presented)
            .ok_or_else(|| ApiError::authentication("invalid API key"))?;
        (label, None)
    };
    let upgrade = upgrade.map_err(|_| {
        ApiError::new(
            StatusCode::UPGRADE_REQUIRED,
            "invalid_request_error",
            "/v1/realtime is a WebSocket endpoint; connect with ws:// or wss://",
        )
        .with_code("websocket_required")
    })?;

    let dialect = match (&secret, asks_for_beta(&headers, &protocols)) {
        (Some(s), true) if s.dialect == Dialect::Ga => {
            return Err(ApiError::invalid(
                "this client secret is for the GA API; connect without OpenAI-Beta: realtime=v1",
            ));
        }
        (Some(s), _) => s.dialect,
        (None, true) => Dialect::Beta,
        (None, false) => Dialect::Ga,
    };
    let requested = query
        .model
        .or_else(|| secret.as_ref().map(|s| s.model.clone()))
        .unwrap_or_else(|| DEFAULT_MODEL.into());
    let model = state.resolver.resolve(&requested, Family::Realtime)?;

    let limits = &state.cfg.limits;
    let (max_duration, expiry_reason) = session_allowance(&state, &label).await?;
    let open = state
        .realtime
        .open(&label, limits.realtime_sessions_per_key, &requested)?;
    let mut upstream = state.upstream.connect_realtime(&model).await?;
    let first = match tokio::time::timeout(STARTUP_TIMEOUT, upstream.next()).await {
        Ok(Some(Ok(UpMessage::Text(t)))) => t.to_string(),
        Ok(Some(Ok(other))) => {
            return Err(ApiError::new(
                StatusCode::BAD_GATEWAY,
                "api_error",
                format!("Token Plan opened the session with an unexpected frame: {other:?}"),
            ));
        }
        Ok(Some(Err(e))) => return Err(bad_gateway(&format!("Token Plan realtime: {e}"))),
        Ok(None) => return Err(bad_gateway("Token Plan closed the realtime session at once")),
        Err(_) => {
            return Err(ApiError::new(
                StatusCode::GATEWAY_TIMEOUT,
                "api_error",
                "Token Plan didn't start the session in time",
            ));
        }
    };
    if let Some((code, message)) = translate::startup_failure(&first) {
        // Token Plan says "Model not exist." for a model the plan doesn't include.
        let unknown_model = message.contains("Model not exist");
        let (status, code) = if unknown_model {
            (StatusCode::NOT_FOUND, "model_not_found".to_owned())
        } else {
            (StatusCode::BAD_GATEWAY, code)
        };
        return Err(ApiError::new(status, "invalid_request_error", format!("Token Plan: {message}")).with_code(&code));
    }

    let bridge = bridge::Bridge {
        translator: Translator::new(dialect, requested, state.cfg.realtime_voices.clone()),
        state: state.clone(),
        label: label.clone(),
        first,
        initial_update: secret
            .and_then(|s| s.session)
            .map(|session| json!({ "type": "session.update", "session": session })),
        max_duration,
        expiry_reason,
        open,
    };
    let mut resp = upgrade
        .protocols(["realtime"])
        .on_upgrade(move |socket| bridge.run(socket, upstream))
        .into_response();
    resp.extensions_mut().insert(label);
    Ok(resp)
}

fn bad_gateway(message: &str) -> ApiError {
    ApiError::new(StatusCode::BAD_GATEWAY, "api_error", message)
}

/// How long this session may run: the per-session limit, or what is left of today's minutes.
async fn session_allowance(state: &AppState, label: &KeyLabel) -> Result<(Duration, String), ApiError> {
    let limits = &state.cfg.limits;
    let max_secs = limits.realtime_max_session_minutes.max(1) * 60;
    let per_session = (
        Duration::from_secs(max_secs),
        format!(
            "Your session hit the maximum duration of {} minutes.",
            limits.realtime_max_session_minutes.max(1)
        ),
    );
    if limits.realtime_minutes_per_day == 0 {
        return Ok(per_session);
    }
    let cap = limits.realtime_minutes_per_day * 60;
    let t = now();
    let used = state
        .db
        .usage_since(&label.0, kind::REALTIME_SECONDS, t - t.rem_euclid(86_400))
        .await
        .map_err(|e| ApiError::internal(e.to_string()))? as u64;
    let left = cap.saturating_sub(used);
    if left < 1 {
        return Err(ApiError::rate_limited(format!(
            "daily realtime cap reached for this key ({} of {} minutes used today, UTC)",
            used / 60,
            limits.realtime_minutes_per_day
        ))
        .with_code("daily_cap_exceeded"));
    }
    if left < max_secs {
        return Ok((
            Duration::from_secs(left),
            format!(
                "This key reached its daily realtime cap of {} minutes.",
                limits.realtime_minutes_per_day
            ),
        ));
    }
    Ok(per_session)
}

/// Validates session settings by running them through a translator, so a bad secret fails
/// when it is minted rather than when a browser connects.
fn check_session(dialect: Dialect, session: &Value) -> Result<(), ApiError> {
    let mut t = Translator::new(dialect, String::new(), Default::default());
    let out = t.client_event(&json!({ "type": "session.update", "session": session }).to_string());
    match out.client.first() {
        Some(err) => {
            let message = err["error"]["message"].as_str().unwrap_or("invalid session");
            let mut e = match err["error"]["param"].as_str() {
                Some(p) => ApiError::invalid_param(p, message),
                None => ApiError::invalid(message),
            };
            if let Some(code) = err["error"]["code"].as_str() {
                e = e.with_code(code);
            }
            Err(e)
        }
        None => Ok(()),
    }
}

fn model_of(state: &AppState, session: Option<&Value>) -> Result<String, ApiError> {
    let requested = session
        .and_then(|s| s.get("model"))
        .and_then(Value::as_str)
        .unwrap_or(DEFAULT_MODEL)
        .to_owned();
    state.resolver.resolve(&requested, Family::Realtime)?;
    Ok(requested)
}

/// OpenAI's WebRTC entry points (`POST /v1/realtime/calls`, the older `POST /v1/realtime`, and
/// the per-call routes): refused with a pointer to the WebSocket.
///
/// why: Token Plan's realtime model is WebSocket-only, so WebRTC would make the gateway a media
/// peer (ICE, DTLS, Opus, a published UDP range) for no upstream gain. Answered before the key
/// check, since a WebRTC browser presents an `ek_` secret that `require_key` doesn't take and a
/// 401 would send people looking in the wrong place; the answer reveals nothing.
pub async fn webrtc_unsupported() -> ApiError {
    ApiError::invalid(
        "WebRTC isn't supported: this gateway's /v1/realtime is WebSocket-only. Connect to \
         wss://<gateway>/v1/realtime?model=<model> instead; browsers mint a one-use secret with \
         POST /v1/realtime/client_secrets and pass it as the subprotocol \
         openai-insecure-api-key.<secret>.",
    )
    .with_code("unsupported_transport")
}

/// `POST /v1/realtime/client_secrets` (GA): a secret for one browser connection.
pub async fn client_secret(
    State(state): State<AppState>,
    Extension(label): Extension<KeyLabel>,
    body: Bytes,
) -> Result<Response, ApiError> {
    let req = if body.is_empty() { json!({}) } else { json_body(&body)? };
    let ttl = match req.pointer("/expires_after/seconds") {
        None | Some(Value::Null) => SECRET_TTL.1,
        Some(v) => v
            .as_u64()
            .filter(|s| (SECRET_TTL.0..=SECRET_TTL.2).contains(s))
            .ok_or_else(|| {
                ApiError::invalid_param(
                    "expires_after.seconds",
                    format!("expires_after.seconds must be {} to {}", SECRET_TTL.0, SECRET_TTL.2),
                )
            })?,
    };
    let session = match req.get("session") {
        None | Some(Value::Null) => None,
        Some(s @ Value::Object(_)) => Some(s.clone()),
        Some(_) => return Err(ApiError::invalid_param("session", "'session' must be an object")),
    };
    if let Some(s) = &session {
        check_session(Dialect::Ga, s)?;
    }
    let model = model_of(&state, session.as_ref())?;
    let expires_at = now() + ttl as i64;
    let value = state.realtime.mint(ClientSecret {
        label,
        expires_at,
        model: model.clone(),
        session: session.clone(),
        dialect: Dialect::Ga,
    })?;
    let mut shown = session.unwrap_or_else(|| json!({}));
    shown["type"] = json!("realtime");
    shown["object"] = json!("realtime.session");
    shown["model"] = json!(model);
    Ok(axum::Json(json!({ "value": value, "expires_at": expires_at, "session": shown })).into_response())
}

/// `POST /v1/realtime/sessions` (beta): the same, in the beta API's shape.
pub async fn beta_session(
    State(state): State<AppState>,
    Extension(label): Extension<KeyLabel>,
    body: Bytes,
) -> Result<Response, ApiError> {
    let session = if body.is_empty() { json!({}) } else { json_body(&body)? };
    check_session(Dialect::Beta, &session)?;
    let model = model_of(&state, Some(&session))?;
    let expires_at = now() + BETA_SECRET_TTL;
    let value = state.realtime.mint(ClientSecret {
        label,
        expires_at,
        model: model.clone(),
        session: Some(session.clone()),
        dialect: Dialect::Beta,
    })?;
    let mut shown = session;
    shown["id"] = json!(format!("sess_{}", &uuid::Uuid::new_v4().simple().to_string()[..20]));
    shown["object"] = json!("realtime.session");
    shown["model"] = json!(model);
    shown["client_secret"] = json!({ "value": value, "expires_at": expires_at });
    Ok(axum::Json(shown).into_response())
}
