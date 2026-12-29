//! The only module that knows Token Plan's hosts, paths and headers.

use std::path::Path;
use std::time::Duration;

use bytes::Bytes;
use futures_util::{Stream, StreamExt};
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderValue};
use serde_json::Value;
use tokio::io::AsyncWriteExt;

use crate::secrets::SecretCell;
use crate::sse::SseParser;

pub mod paths {
    pub const TTS: &str = "/api/v1/services/audio/tts/SpeechSynthesizer";
    /// Shared by ASR and image generation/editing.
    pub const MULTIMODAL: &str = "/api/v1/services/aigc/multimodal-generation/generation";
    pub const VIDEO: &str = "/api/v1/services/aigc/video-generation/video-synthesis";
    pub const TASKS: &str = "/api/v1/tasks/";
    pub const DECISIONS: &str = "/compatible-mode/v1/systemone";
    pub const COMPATIBLE: &str = "/compatible-mode/v1/";
    /// WebSocket; the model goes in the `model` query parameter.
    pub const REALTIME: &str = "/api-ws/v1/realtime";
}

/// An open upstream realtime WebSocket.
pub type RealtimeSocket = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// Largest upstream realtime message accepted (audio deltas are well under 1 MB).
const REALTIME_MAX_MESSAGE: usize = 16 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum UpstreamError {
    #[error("Token Plan request failed: {0}")]
    Transport(String),
    #[error("Token Plan timed out")]
    Timeout,
    #[error("Token Plan returned {status}: {message}")]
    Status {
        status: u16,
        code: Option<String>,
        message: String,
        request_id: Option<String>,
        retry_after: Option<String>,
    },
    #[error("unexpected Token Plan response: {0}")]
    Decode(String),
    #[error("refusing to download from {0}: not an allowed result host")]
    ResultHost(String),
}

impl From<reqwest::Error> for UpstreamError {
    fn from(e: reqwest::Error) -> Self {
        if e.is_timeout() {
            Self::Timeout
        } else {
            Self::Transport(e.to_string())
        }
    }
}

#[derive(Clone)]
pub struct Upstream {
    http: reqwest::Client,
    downloads: reqwest::Client,
    base: String,
    key: SecretCell,
    result_hosts: Vec<String>,
}

impl Upstream {
    pub fn new(base: String, key: SecretCell, timeout: Duration, result_hosts: Vec<String>) -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(timeout)
            .user_agent(concat!(env!("CARGO_PKG_NAME"), "/", env!("CARGO_PKG_VERSION")))
            .build()
            .expect("building the upstream HTTP client");
        // Result links are signed and single-host; a redirect elsewhere would bypass the
        // allowlist, so downloads never follow redirects.
        let downloads = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(600))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("building the download HTTP client");
        Self {
            http,
            downloads,
            base,
            key,
            result_hosts,
        }
    }

    /// Opens a realtime session for `model` (already resolved to a Token Plan id). A refused
    /// handshake (bad key, no subscription) comes back as `UpstreamError::Status`.
    pub async fn connect_realtime(&self, model: &str) -> Result<RealtimeSocket, UpstreamError> {
        use tokio_tungstenite::tungstenite::{self, client::IntoClientRequest};

        let ws_base = match self.base.split_once("://") {
            Some(("https", rest)) => format!("wss://{rest}"),
            Some(("http", rest)) => format!("ws://{rest}"),
            _ => {
                return Err(UpstreamError::Transport(format!(
                    "unsupported upstream URL {}",
                    self.base
                )));
            }
        };
        let url = reqwest::Url::parse_with_params(&format!("{ws_base}{}", paths::REALTIME), [("model", model)])
            .map_err(|e| UpstreamError::Transport(format!("realtime URL: {e}")))?;
        let mut req = url
            .as_str()
            .into_client_request()
            .map_err(|e| UpstreamError::Transport(e.to_string()))?;
        req.headers_mut().extend(self.auth_headers());
        req.headers_mut().insert(
            reqwest::header::USER_AGENT,
            HeaderValue::from_static(concat!(env!("CARGO_PKG_NAME"), "/", env!("CARGO_PKG_VERSION"))),
        );
        let config = tungstenite::protocol::WebSocketConfig::default()
            .max_message_size(Some(REALTIME_MAX_MESSAGE))
            .max_frame_size(Some(REALTIME_MAX_MESSAGE));
        let connect = tokio_tungstenite::connect_async_with_config(req, Some(config), false);
        match tokio::time::timeout(Duration::from_secs(15), connect).await {
            Err(_) => Err(UpstreamError::Timeout),
            Ok(Ok((socket, _))) => Ok(socket),
            Ok(Err(tungstenite::Error::Http(resp))) => {
                let header = |name: &str| resp.headers().get(name).and_then(|v| v.to_str().ok()).map(String::from);
                let (code, message, request_id) = error_fields(resp.body().as_deref().unwrap_or_default());
                Err(UpstreamError::Status {
                    status: resp.status().as_u16(),
                    code,
                    message,
                    request_id: request_id.or_else(|| header("x-request-id")),
                    retry_after: header("retry-after"),
                })
            }
            Ok(Err(e)) => Err(UpstreamError::Transport(format!("realtime connect: {e}"))),
        }
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base, path)
    }

    fn auth_headers(&self) -> HeaderMap {
        let mut h = HeaderMap::new();
        let bearer = format!("Bearer {}", self.key.get());
        h.insert(
            AUTHORIZATION,
            HeaderValue::from_str(&bearer).expect("upstream key is a valid header value"),
        );
        h
    }

    pub async fn post_json(
        &self,
        path: &str,
        body: &Value,
        extra: &[(&'static str, &'static str)],
    ) -> Result<Value, UpstreamError> {
        let mut req = self.http.post(self.url(path)).headers(self.auth_headers()).json(body);
        for (k, v) in extra {
            req = req.header(*k, *v);
        }
        decode(req.send().await?).await
    }

    pub async fn get_json(&self, path: &str) -> Result<Value, UpstreamError> {
        decode(
            self.http
                .get(self.url(path))
                .headers(self.auth_headers())
                .send()
                .await?,
        )
        .await
    }

    /// POSTs with `X-DashScope-SSE: enable` and yields each event's JSON `data`.
    pub async fn post_sse(
        &self,
        path: &str,
        body: &Value,
    ) -> Result<impl Stream<Item = Result<Value, UpstreamError>> + Send + 'static, UpstreamError> {
        let resp = self
            .http
            .post(self.url(path))
            .headers(self.auth_headers())
            .header("X-DashScope-SSE", "enable")
            .json(body)
            .send()
            .await?;
        if !resp.status().is_success() {
            return Err(status_error(resp).await);
        }
        let mut bytes = resp.bytes_stream();
        Ok(async_stream::stream! {
            let mut parser = SseParser::default();
            while let Some(chunk) = bytes.next().await {
                let chunk = match chunk {
                    Ok(c) => c,
                    Err(e) => { yield Err(UpstreamError::from(e)); return; }
                };
                for data in parser.push(&chunk) {
                    yield parse_event(&data);
                }
            }
            for data in parser.finish() {
                yield parse_event(&data);
            }
        })
    }

    /// Forwards an OpenAI-compatible request unchanged except for the credential.
    pub async fn forward(
        &self,
        method: reqwest::Method,
        compatible_path: &str,
        query: Option<&str>,
        content_type: Option<&HeaderValue>,
        accept: Option<&HeaderValue>,
        body: Bytes,
    ) -> Result<reqwest::Response, UpstreamError> {
        let mut url = self.url(&format!("{}{}", paths::COMPATIBLE, compatible_path));
        if let Some(q) = query {
            url.push('?');
            url.push_str(q);
        }
        let mut req = self.http.request(method, url).headers(self.auth_headers()).body(body);
        if let Some(ct) = content_type {
            req = req.header(CONTENT_TYPE, ct);
        }
        if let Some(a) = accept {
            req = req.header(reqwest::header::ACCEPT, a);
        }
        Ok(req.send().await?)
    }

    fn check_result_host(&self, url: &str) -> Result<reqwest::Url, UpstreamError> {
        let parsed = reqwest::Url::parse(url).map_err(|_| UpstreamError::ResultHost(url.to_owned()))?;
        let host = parsed.host_str().unwrap_or_default().to_ascii_lowercase();
        let allowed = self
            .result_hosts
            .iter()
            .any(|s| host == *s || host.ends_with(&format!(".{s}")));
        if !allowed || !matches!(parsed.scheme(), "http" | "https") {
            return Err(UpstreamError::ResultHost(host));
        }
        Ok(parsed)
    }

    /// Downloads a signed result link (audio, image) into memory.
    pub async fn fetch_result(&self, url: &str) -> Result<Bytes, UpstreamError> {
        let resp = self.downloads.get(self.check_result_host(url)?).send().await?;
        if !resp.status().is_success() {
            return Err(result_status(resp.status().as_u16()));
        }
        Ok(resp.bytes().await?)
    }

    /// Streams a signed result link (video) to `dest` via a temp file, then renames it into place.
    pub async fn fetch_result_to_file(&self, url: &str, dest: &Path) -> Result<u64, UpstreamError> {
        let resp = self.downloads.get(self.check_result_host(url)?).send().await?;
        if !resp.status().is_success() {
            return Err(result_status(resp.status().as_u16()));
        }
        let tmp = dest.with_extension("part");
        let io = |e: std::io::Error| UpstreamError::Transport(format!("writing {}: {e}", tmp.display()));
        let mut file = tokio::fs::File::create(&tmp).await.map_err(io)?;
        let mut written = 0u64;
        let mut body = resp.bytes_stream();
        while let Some(chunk) = body.next().await {
            let chunk = chunk?;
            written += chunk.len() as u64;
            file.write_all(&chunk).await.map_err(io)?;
        }
        file.sync_all().await.map_err(io)?;
        tokio::fs::rename(&tmp, dest).await.map_err(io)?;
        Ok(written)
    }
}

fn result_status(status: u16) -> UpstreamError {
    let message = if status == 403 {
        "the result link expired (Token Plan keeps results about 24 hours)".to_owned()
    } else {
        format!("downloading the result returned {status}")
    };
    UpstreamError::Status {
        status: 502,
        code: Some("result_unavailable".into()),
        message,
        request_id: None,
        retry_after: None,
    }
}

async fn decode(resp: reqwest::Response) -> Result<Value, UpstreamError> {
    if !resp.status().is_success() {
        return Err(status_error(resp).await);
    }
    let bytes = resp.bytes().await?;
    serde_json::from_slice(&bytes).map_err(|e| UpstreamError::Decode(format!("invalid JSON: {e}")))
}

async fn status_error(resp: reqwest::Response) -> UpstreamError {
    let status = resp.status().as_u16();
    let retry_after = resp
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .map(String::from);
    let header_id = resp
        .headers()
        .get("x-request-id")
        .and_then(|v| v.to_str().ok())
        .map(String::from);
    let body = resp.bytes().await.unwrap_or_default();
    let (code, message, request_id) = error_fields(&body);
    UpstreamError::Status {
        status,
        code,
        message,
        request_id: request_id.or(header_id),
        retry_after,
    }
}

/// Token Plan has two error shapes: DashScope `{code, message, request_id}` and, on
/// `compatible-mode` routes, OpenAI's `{error: {message, code, id}}`.
pub fn error_fields(body: &[u8]) -> (Option<String>, String, Option<String>) {
    let Ok(v) = serde_json::from_slice::<Value>(body) else {
        let text = String::from_utf8_lossy(body);
        return (
            None,
            if text.trim().is_empty() {
                "empty error body".into()
            } else {
                text.into_owned()
            },
            None,
        );
    };
    let s = |p: &str| v.pointer(p).and_then(Value::as_str).map(String::from);
    if v.get("error").is_some_and(Value::is_object) {
        return (
            s("/error/code"),
            s("/error/message").unwrap_or_default(),
            s("/error/id"),
        );
    }
    (
        s("/code"),
        s("/message").unwrap_or_else(|| v.to_string()),
        s("/request_id"),
    )
}

fn parse_event(data: &str) -> Result<Value, UpstreamError> {
    let v: Value = serde_json::from_str(data).map_err(|e| UpstreamError::Decode(format!("SSE event: {e}")))?;
    if v.get("output").is_none() && v.get("code").is_some() {
        let (code, message, request_id) = error_fields(data.as_bytes());
        return Err(UpstreamError::Status {
            status: 400,
            code,
            message,
            request_id,
            retry_after: None,
        });
    }
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_both_error_shapes() {
        let native = br#"{"code":"InvalidParameter","message":"Model not exist.","request_id":"r1"}"#;
        assert_eq!(
            error_fields(native),
            (
                Some("InvalidParameter".into()),
                "Model not exist.".into(),
                Some("r1".into())
            )
        );
        let compat =
            br#"{"error":{"message":"bad","id":"r2","type":"invalid_request_error","code":"invalid_parameter_error"}}"#;
        assert_eq!(
            error_fields(compat),
            (Some("invalid_parameter_error".into()), "bad".into(), Some("r2".into()))
        );
    }
}
