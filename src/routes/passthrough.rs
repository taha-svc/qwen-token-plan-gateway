//! Every other `/v1/*` request (chat completions, responses, …) goes to Token Plan's
//! OpenAI-compatible surface unchanged, streaming the response back as it arrives.

use axum::body::{Body, to_bytes};
use axum::extract::{Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;

use crate::error::ApiError;
use crate::state::AppState;

/// Response headers worth relaying; hop-by-hop and upstream-internal ones are dropped.
const RELAYED: &[&str] = &["content-type", "cache-control", "x-request-id", "openai-processing-ms"];

pub async fn forward(State(state): State<AppState>, req: Request) -> Result<Response, ApiError> {
    let Some(rest) = req.uri().path().strip_prefix("/v1/").map(str::to_owned) else {
        return Err(ApiError::not_found(format!("no route for {}", req.uri().path())));
    };
    let method = req.method().clone();
    let query = req.uri().query().map(str::to_owned);
    let content_type = req.headers().get(header::CONTENT_TYPE).cloned();
    let accept = req.headers().get(header::ACCEPT).cloned();
    let body = to_bytes(req.into_body(), super::BODY_LIMIT)
        .await
        .map_err(|e| ApiError::invalid(format!("reading request body: {e}")))?;

    let upstream = state
        .upstream
        .forward(
            method,
            &rest,
            query.as_deref(),
            content_type.as_ref(),
            accept.as_ref(),
            body,
        )
        .await?;

    let status = StatusCode::from_u16(upstream.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    let mut builder = Response::builder().status(status);
    for name in RELAYED {
        if let Some(v) = upstream.headers().get(*name)
            && let Ok(v) = HeaderValue::from_bytes(v.as_bytes())
        {
            builder = builder.header(*name, v);
        }
    }
    builder
        .body(Body::from_stream(upstream.bytes_stream()))
        .map_err(|e| ApiError::internal(format!("building response: {e}")))
}
