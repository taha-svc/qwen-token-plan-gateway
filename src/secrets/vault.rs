//! The Vault/OpenBao add-on: reads one field of a KV v2 secret, from a server or agent over
//! HTTP(S), or from an agent's unix-socket listener (which adds its own token).

use http_body_util::{BodyExt, Empty};
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use tokio::net::UnixStream;

use super::{SecretError, Secrets};
use crate::config::{VaultAddress, VaultConfig, VaultRef};

#[derive(Clone)]
pub struct Client {
    cfg: VaultConfig,
    http: reqwest::Client,
}

fn err(e: impl std::fmt::Display) -> SecretError {
    SecretError::Vault(e.to_string())
}

impl Client {
    pub fn new(cfg: &VaultConfig) -> Self {
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(15))
            .build()
            .expect("building the Vault HTTP client");
        Self { cfg: cfg.clone(), http }
    }

    pub async fn read(&self, r: &VaultRef, secrets: &Secrets) -> Result<String, SecretError> {
        let token = match &self.cfg.token {
            // Resolved per read, so a token file renewed by an agent is picked up.
            Some(source) => Some(Box::pin(secrets.resolve(source)).await?),
            None => None,
        };
        let path = format!("/v1/{}", r.path);
        let (status, body) = match &self.cfg.address {
            VaultAddress::Http(base) => self.get_http(&format!("{base}{path}"), token.as_deref()).await?,
            VaultAddress::Unix(socket) => {
                get_unix(socket, &path, token.as_deref(), self.cfg.namespace.as_deref()).await?
            }
        };
        if status != 200 {
            return Err(SecretError::Vault(format!("{} returned {status}", r.path)));
        }
        field(&body, r)
    }

    async fn get_http(&self, url: &str, token: Option<&str>) -> Result<(u16, Bytes), SecretError> {
        let mut req = self.http.get(url);
        if let Some(t) = token {
            req = req.header("X-Vault-Token", t);
        }
        if let Some(ns) = &self.cfg.namespace {
            req = req.header("X-Vault-Namespace", ns);
        }
        let resp = req.send().await.map_err(err)?;
        let status = resp.status().as_u16();
        Ok((status, resp.bytes().await.map_err(err)?))
    }
}

async fn get_unix(
    socket: &std::path::Path,
    path: &str,
    token: Option<&str>,
    namespace: Option<&str>,
) -> Result<(u16, Bytes), SecretError> {
    let stream = UnixStream::connect(socket)
        .await
        .map_err(|e| SecretError::Vault(format!("connecting to {}: {e}", socket.display())))?;
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(err)?;
    tokio::spawn(conn);
    let mut req = hyper::Request::get(path).header(hyper::header::HOST, "localhost");
    if let Some(t) = token {
        req = req.header("X-Vault-Token", t);
    }
    if let Some(ns) = namespace {
        req = req.header("X-Vault-Namespace", ns);
    }
    let resp = sender
        .send_request(req.body(Empty::<Bytes>::new()).map_err(err)?)
        .await
        .map_err(err)?;
    let status = resp.status().as_u16();
    Ok((status, resp.into_body().collect().await.map_err(err)?.to_bytes()))
}

/// `data.data.<field>` of a KV v2 read.
fn field(body: &[u8], r: &VaultRef) -> Result<String, SecretError> {
    let json: serde_json::Value = serde_json::from_slice(body).map_err(|e| err(format!("bad JSON: {e}")))?;
    json.pointer(&format!("/data/data/{}", r.field))
        .and_then(|v| v.as_str())
        .map(str::to_owned)
        .ok_or_else(|| SecretError::Vault(format!("field {:?} missing or not a string at {}", r.field, r.path)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::SecretSource;
    use axum::routing::get;

    /// A fake Vault: KV v2 at kv/data/app, requiring token "t0k" over TCP.
    async fn fake_vault() -> String {
        let app = axum::Router::new().route(
            "/v1/kv/data/app",
            get(|headers: axum::http::HeaderMap| async move {
                if headers.get("x-vault-token").and_then(|v| v.to_str().ok()) != Some("t0k") {
                    return (axum::http::StatusCode::FORBIDDEN, "{}".to_owned());
                }
                (
                    axum::http::StatusCode::OK,
                    r#"{"data":{"data":{"key":"sk-sp-from-vault"}}}"#.to_owned(),
                )
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        format!("http://{addr}")
    }

    #[tokio::test]
    async fn reads_a_kv_field_with_a_token_from_a_file() {
        let base = fake_vault().await;
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("token"), "t0k\n").unwrap();
        let toml = format!(
            "[upstream]\napi_key_vault = \"kv/data/app#key\"\n[vault]\naddress = \"{base}\"\ntoken_file = \"{}\"",
            dir.path().join("token").display()
        );
        let cfg = crate::config::Config::from_toml(&toml).unwrap();
        let secrets = Secrets::new(&cfg);
        assert_eq!(secrets.resolve(&cfg.upstream_key).await.unwrap(), "sk-sp-from-vault");

        let missing = SecretSource::Vault(VaultRef {
            path: "kv/data/app".into(),
            field: "nope".into(),
        });
        assert!(
            secrets
                .resolve(&missing)
                .await
                .unwrap_err()
                .to_string()
                .contains("\"nope\" missing")
        );
        std::fs::write(dir.path().join("token"), "wrong").unwrap();
        assert!(
            secrets
                .resolve(&cfg.upstream_key)
                .await
                .unwrap_err()
                .to_string()
                .contains("403")
        );
    }
}
