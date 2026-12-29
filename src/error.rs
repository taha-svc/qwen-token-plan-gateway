//! OpenAI-shaped errors: `{"error": {"message", "type", "param", "code"}}`.

use axum::Json;
use axum::http::{HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::json;

use crate::upstream::UpstreamError;

#[derive(Debug)]
pub struct ApiError {
    pub status: StatusCode,
    pub kind: &'static str,
    pub code: Option<String>,
    pub param: Option<String>,
    pub message: String,
    headers: Vec<(HeaderName, String)>,
}

impl ApiError {
    pub fn new(status: StatusCode, kind: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            kind,
            code: None,
            param: None,
            message: message.into(),
            headers: Vec::new(),
        }
    }

    pub fn authentication(message: &str) -> Self {
        Self::new(StatusCode::UNAUTHORIZED, "authentication_error", message).with_code("invalid_api_key")
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "invalid_request_error", message)
    }

    /// A 400 naming the offending request field, as OpenAI does.
    pub fn invalid_param(param: &str, message: impl Into<String>) -> Self {
        let mut e = Self::invalid(message);
        e.param = Some(param.to_owned());
        e
    }

    pub fn unsupported(param: &str, message: impl Into<String>) -> Self {
        Self::invalid_param(param, message).with_code("unsupported_parameter")
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, "invalid_request_error", message).with_code("not_found")
    }

    pub fn rate_limited(message: impl Into<String>) -> Self {
        Self::new(StatusCode::TOO_MANY_REQUESTS, "rate_limit_error", message).with_code("rate_limit_exceeded")
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, "server_error", message)
    }

    pub fn with_code(mut self, code: &str) -> Self {
        self.code = Some(code.to_owned());
        self
    }

    fn with_header(mut self, name: &'static str, value: String) -> Self {
        self.headers.push((HeaderName::from_static(name), value));
        self
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let body = json!({
            "error": { "message": self.message, "type": self.kind, "param": self.param, "code": self.code }
        });
        let mut resp = (self.status, Json(body)).into_response();
        for (name, value) in self.headers {
            if let Ok(v) = HeaderValue::from_str(&value) {
                resp.headers_mut().insert(name, v);
            }
        }
        resp
    }
}

impl From<UpstreamError> for ApiError {
    fn from(e: UpstreamError) -> Self {
        match e {
            UpstreamError::Status {
                status,
                code,
                message,
                request_id,
                retry_after,
            } => {
                let mut err = match status {
                    // The gateway's own Token Plan key was refused: not the client's fault.
                    401 | 403 if code.as_deref() != Some("AccessDenied.Unpurchased") => ApiError::new(
                        StatusCode::BAD_GATEWAY,
                        "api_error",
                        format!("Token Plan rejected the gateway's upstream key: {message}"),
                    ),
                    403 => ApiError::new(StatusCode::FORBIDDEN, "permission_error", message),
                    404 => ApiError::new(StatusCode::NOT_FOUND, "invalid_request_error", message),
                    429 | 529 => ApiError::rate_limited(message),
                    400..=499 => ApiError::invalid(message),
                    _ => ApiError::new(
                        StatusCode::BAD_GATEWAY,
                        "api_error",
                        format!("Token Plan error: {message}"),
                    ),
                };
                err.code = Some(match (status, code) {
                    (404, Some(c)) if c == "InvalidParameter" || c == "model_not_found" => "model_not_found".into(),
                    (_, Some(c)) => c,
                    (_, None) => "upstream_error".into(),
                });
                if let Some(id) = request_id {
                    err = err.with_header("x-upstream-request-id", id);
                }
                if let Some(r) = retry_after {
                    err = err.with_header("retry-after", r);
                }
                err
            }
            UpstreamError::Timeout => ApiError::new(StatusCode::GATEWAY_TIMEOUT, "api_error", "Token Plan timed out"),
            other => ApiError::new(StatusCode::BAD_GATEWAY, "api_error", other.to_string()),
        }
    }
}
