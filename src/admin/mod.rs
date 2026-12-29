//! The web admin UI at `/admin` and its JSON API at `/admin/api/*`.
//!
//! Account: when `[admin] password`/`password_hash` (or `TPG_ADMIN_PASSWORD[_HASH]`) is set,
//! that account is the only login. Otherwise the first visit creates one, which needs a
//! one-time setup token from the logs (or `qwen-token-plan-gateway setup-token`), so whoever reaches
//! the page first can't claim the gateway.

pub mod auth;
pub mod catalog;
pub mod store;

use std::path::Path;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Extension, Path as UrlPath, Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use bytes::Bytes;
use serde::Deserialize;
use serde_json::{Value, json};

use self::auth::{CSRF_HEADER, Lockout};
use self::store::{Account, ManagedKey, Session};
use crate::auth::{digest, generate_key, label_of};
use crate::config::MIN_ADMIN_PASSWORD_LEN;
use crate::db::{Db, DbError, VideoRow, now};
use crate::error::ApiError;
use crate::state::AppState;
use crate::videos::{status, to_openai};

/// The UI's files, embedded in the binary: (path, content type, body, immutable). Vendored
/// files (scripts/vendor-ui.sh) carry their version in the name, so browsers may keep them.
const ASSETS: &[(&str, &str, &str, bool)] = &[
    ("/admin/app.js", JS, include_str!("ui/app.js"), false),
    ("/admin/lib.js", JS, include_str!("ui/lib.js"), false),
    ("/admin/models.js", JS, include_str!("ui/models.js"), false),
    ("/admin/playground.js", JS, include_str!("ui/playground.js"), false),
    ("/admin/controls.js", JS, include_str!("ui/controls.js"), false),
    ("/admin/voice.js", JS, include_str!("ui/voice.js"), false),
    (
        "/admin/realtime-worklet.js",
        JS,
        include_str!("ui/realtime-worklet.js"),
        false,
    ),
    ("/admin/app.css", CSS, include_str!("ui/app.css"), false),
    (
        "/admin/vendor/deep-chat-2.5.1.js",
        JS,
        include_str!("ui/vendor/deep-chat-2.5.1.js"),
        true,
    ),
    (
        "/admin/vendor/shoelace-2.20.1.js",
        JS,
        include_str!("ui/vendor/shoelace-2.20.1.js"),
        true,
    ),
    (
        "/admin/vendor/shoelace-2.20.1.css",
        CSS,
        include_str!("ui/vendor/shoelace-2.20.1.css"),
        true,
    ),
    (
        "/admin/vendor/LICENSES.txt",
        "text/plain; charset=utf-8",
        include_str!("ui/vendor/LICENSES.txt"),
        false,
    ),
    (
        "/admin/icon.svg",
        "image/svg+xml",
        include_str!("ui/brand/icon.svg"),
        false,
    ),
    (
        "/admin/manifest.webmanifest",
        "application/manifest+json",
        include_str!("ui/brand/manifest.webmanifest"),
        false,
    ),
];
/// PNG icons (home screen, manifest), rendered from ui/brand/icon.svg by scripts/render-icons.py.
const IMAGES: &[(&str, &[u8])] = &[
    (
        "/admin/apple-touch-icon.png",
        include_bytes!("ui/brand/apple-touch-icon.png"),
    ),
    ("/admin/icon-192.png", include_bytes!("ui/brand/icon-192.png")),
    ("/admin/icon-512.png", include_bytes!("ui/brand/icon-512.png")),
    (
        "/admin/icon-maskable-512.png",
        include_bytes!("ui/brand/icon-maskable-512.png"),
    ),
];
const JS: &str = "text/javascript; charset=utf-8";
const CSS: &str = "text/css; charset=utf-8";
const INDEX_HTML: &str = include_str!("ui/index.html");
/// The key label playground calls are recorded under (usage, caps, video ownership). Client
/// key labels are `key-<hex>`, so it can't collide with one.
pub const PLAYGROUND_LABEL: &str = "admin-playground";

/// The `/v1` routes (without the client-key check), for the playground to call in-process.
#[derive(Clone)]
struct Playground(axum::Router);
const MAX_KEY_NAME: usize = 64;

/// Per-process admin state, built at startup.
pub struct Admin {
    /// The config/env account; when set, setup is disabled and the DB account is ignored.
    env_account: Option<Account>,
    secure_cookie: bool,
    session_ttl_secs: i64,
    lockout: Lockout,
}

#[derive(Debug, thiserror::Error)]
pub enum AdminError {
    #[error(transparent)]
    Password(#[from] auth::PasswordError),
    #[error(transparent)]
    Db(#[from] DbError),
}

impl Admin {
    pub async fn new(cfg: &crate::config::AdminConfig) -> Result<Self, AdminError> {
        Ok(Self {
            env_account: auth::env_account(cfg).await?,
            secure_cookie: cfg.secure_cookie,
            session_ttl_secs: (cfg.session_hours * 3600) as i64,
            lockout: Lockout::default(),
        })
    }

    async fn account(&self, db: &Db) -> Result<Option<(Account, &'static str)>, DbError> {
        if let Some(account) = &self.env_account {
            return Ok(Some((account.clone(), "config")));
        }
        Ok(db.admin_account().await?.map(|a| (a, "setup")))
    }
}

/// Issues a setup token when no account exists yet and logs where to use it. Returns it so a
/// caller (the CLI) can print it.
pub async fn issue_setup_token(db: &Db) -> Result<String, DbError> {
    let token = auth::random_token();
    db.add_setup_token(auth::sha256_hex(&token)).await?;
    Ok(token)
}

/// Called at startup: with no account configured or created, log a setup token.
pub async fn announce_setup(admin: &Admin, db: &Db) -> Result<(), DbError> {
    if admin.env_account.is_some() || db.admin_account().await?.is_some() {
        return Ok(());
    }
    let token = issue_setup_token(db).await?;
    tracing::warn!(
        setup_token = %token,
        "no admin account yet: open /admin and create one with this setup token (valid 1 hour; \
         `qwen-token-plan-gateway setup-token` prints a new one)"
    );
    Ok(())
}

/// Loads the UI-created keys into the live key set.
pub async fn reload_managed_keys(state: &AppState) -> Result<(), DbError> {
    let digests = state
        .db
        .managed_keys()
        .await?
        .into_iter()
        .filter(|k| k.revoked_at.is_none())
        .filter_map(|k| hex::decode(&k.sha256).ok()?.try_into().ok())
        .collect();
    state.keys.set_managed(digests);
    Ok(())
}

pub fn router(state: AppState, playground: axum::Router) -> Router<AppState> {
    let signed_in = Router::new()
        .route("/admin/api/logout", post(logout))
        .route("/admin/api/password", post(change_password))
        .route("/admin/api/overview", get(overview))
        .route("/admin/api/keys", get(list_keys).post(create_key))
        .route("/admin/api/keys/{id}", patch(rename_key).delete(revoke_key))
        .route("/admin/api/usage", get(usage))
        .route("/admin/api/videos", get(list_videos))
        .route("/admin/api/videos/{id}", axum::routing::delete(delete_video))
        .route("/admin/api/videos/{id}/content", get(video_content))
        .route("/admin/api/models", get(models))
        .route(
            "/admin/api/playground/{*path}",
            get(playground_call)
                .post(playground_call)
                .layer(Extension(Playground(playground))),
        )
        .layer(middleware::from_fn_with_state(state.clone(), require_session));
    let mut public = Router::new();
    for (path, content_type, body, immutable) in ASSETS {
        public = public.route(
            path,
            get(move || async move {
                let mut resp = asset(body, content_type);
                if *immutable {
                    resp.headers_mut().insert(
                        header::CACHE_CONTROL,
                        HeaderValue::from_static("public, max-age=31536000, immutable"),
                    );
                }
                resp
            }),
        );
    }
    for (path, body) in IMAGES {
        public = public.route(path, get(move || async move { png(body) }));
    }
    public
        .route("/", get(|| async { Redirect::to("/admin") }))
        // Browsers ask for it on every page; without this it falls through to the key check.
        .route("/favicon.ico", get(|| async { png(IMAGES[1].1) }))
        .route(
            "/admin",
            get(|| async { asset(INDEX_HTML, "text/html; charset=utf-8") }),
        )
        .route("/admin/", get(|| async { Redirect::permanent("/admin") }))
        .route("/admin/api/state", get(session_state))
        .route("/admin/api/setup", post(setup))
        .route("/admin/api/login", post(login))
        .merge(signed_in)
        .layer(middleware::from_fn(security_headers))
}

fn png(body: &'static [u8]) -> Response {
    ([(header::CONTENT_TYPE, "image/png")], body).into_response()
}

fn asset(body: &'static str, content_type: &'static str) -> Response {
    ([(header::CONTENT_TYPE, content_type)], body).into_response()
}

/// Same-origin scripts and styles only, no framing, no referrer, nothing cached. `connect-src
/// data:` is for Shoelace, which fetches its built-in icons from data: URLs (they never leave
/// the browser).
async fn security_headers(req: Request, next: Next) -> Response {
    let mut resp = next.run(req).await;
    let h = resp.headers_mut();
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data: blob:; \
             connect-src 'self' data:; media-src 'self' blob:; manifest-src 'self'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'",
        ),
    );
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    h.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    // Admin pages and API answers are never cached; versioned vendor files set their own.
    h.entry(header::CACHE_CONTROL)
        .or_insert(HeaderValue::from_static("no-store"));
    resp
}

fn db_err(e: DbError) -> ApiError {
    tracing::error!(error = %e, "admin database error");
    ApiError::internal("database error")
}

fn forbidden(message: &str) -> ApiError {
    ApiError::new(StatusCode::FORBIDDEN, "permission_error", message)
}

async fn current_session(state: &AppState, headers: &HeaderMap) -> Result<Option<Session>, ApiError> {
    let Some(token) = auth::session_cookie(headers) else {
        return Ok(None);
    };
    state.db.session(&auth::sha256_hex(&token)).await.map_err(db_err)
}

/// Every signed-in route: a live session, plus its CSRF token on anything that changes state.
async fn require_session(State(state): State<AppState>, mut req: Request, next: Next) -> Result<Response, ApiError> {
    let session = current_session(&state, req.headers())
        .await?
        .ok_or_else(|| ApiError::authentication("sign in to the admin UI first").with_code("not_signed_in"))?;
    if req.method() != Method::GET && req.method() != Method::HEAD {
        let presented = req
            .headers()
            .get(CSRF_HEADER)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default();
        let ok: bool = subtle::ConstantTimeEq::ct_eq(presented.as_bytes(), session.csrf.as_bytes()).into();
        if !ok {
            return Err(forbidden("missing or wrong CSRF token").with_code("csrf"));
        }
    }
    req.extensions_mut().insert(session);
    Ok(next.run(req).await)
}

async fn session_state(State(state): State<AppState>, headers: HeaderMap) -> Result<Response, ApiError> {
    let account = state.admin.account(&state.db).await.map_err(db_err)?;
    let session = current_session(&state, &headers).await?;
    let body = match (&account, session) {
        (None, _) => json!({ "mode": "setup" }),
        (Some((a, source)), Some(s)) => json!({
            "mode": "signed_in", "username": a.username, "account_source": source, "csrf": s.csrf,
        }),
        (Some((_, source)), None) => json!({ "mode": "login", "account_source": source }),
    };
    Ok(Json(body).into_response())
}

/// Parses a JSON body; requiring the JSON content type also forces a CORS preflight on any
/// cross-site attempt, which this server never answers.
fn json_request(headers: &HeaderMap, body: &Bytes) -> Result<Value, ApiError> {
    let is_json = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.starts_with("application/json"));
    if !is_json {
        return Err(ApiError::invalid("send application/json"));
    }
    crate::routes::json_body(body)
}

fn text_field<'a>(body: &'a Value, name: &str) -> Result<&'a str, ApiError> {
    body.get(name)
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::invalid_param(name, format!("'{name}' is required")))
}

fn check_new_password(password: &str, param: &str) -> Result<(), ApiError> {
    if password.chars().count() < MIN_ADMIN_PASSWORD_LEN {
        return Err(ApiError::invalid_param(
            param,
            format!("use at least {MIN_ADMIN_PASSWORD_LEN} characters"),
        ));
    }
    if password.len() > 1024 {
        return Err(ApiError::invalid_param(param, "that password is too long"));
    }
    Ok(())
}

/// Starts a session and returns the response carrying its cookie.
async fn start_session(state: &AppState, username: &str, source: &str) -> Result<Response, ApiError> {
    let token = auth::random_token();
    let csrf = auth::random_token();
    let ttl = state.admin.session_ttl_secs;
    state
        .db
        .create_session(Session {
            token_sha256: auth::sha256_hex(&token),
            csrf: csrf.clone(),
            expires_at: now() + ttl,
        })
        .await
        .map_err(db_err)?;
    let mut resp = Json(json!({ "mode": "signed_in", "username": username, "account_source": source, "csrf": csrf }))
        .into_response();
    resp.headers_mut().insert(
        header::SET_COOKIE,
        auth::set_cookie(&token, ttl, state.admin.secure_cookie),
    );
    Ok(resp)
}

async fn setup(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Result<Response, ApiError> {
    if !auth::same_origin(&headers) {
        return Err(forbidden("cross-site request refused"));
    }
    if state.admin.env_account.is_some() {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "invalid_request_error",
            "the admin account is set in the gateway's configuration",
        ));
    }
    let req = json_request(&headers, &body)?;
    let token = text_field(&req, "setup_token")?.trim();
    let username = text_field(&req, "username")?.trim();
    let password = text_field(&req, "password")?;
    if username.is_empty() || username.len() > 64 {
        return Err(ApiError::invalid_param("username", "1 to 64 characters"));
    }
    check_new_password(password, "password")?;
    if state.admin.lockout.locked_for().is_some() {
        return Err(ApiError::rate_limited("too many failed attempts; try again later"));
    }
    let password_hash = auth::hash_password_async(password.to_owned())
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?;
    let account = Account {
        username: username.to_owned(),
        password_hash,
    };
    if state.db.admin_account().await.map_err(db_err)?.is_some() {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "invalid_request_error",
            "an admin account already exists",
        ));
    }
    if !state
        .db
        .create_admin_account(&auth::sha256_hex(token), account)
        .await
        .map_err(db_err)?
    {
        // Setup tokens are guessable only by brute force; count misses like wrong passwords.
        state.admin.lockout.record_failure();
        return Err(forbidden("that setup token is wrong or has expired").with_code("bad_setup_token"));
    }
    tracing::info!(username, "admin account created");
    start_session(&state, username, "setup").await
}

async fn login(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Result<Response, ApiError> {
    if !auth::same_origin(&headers) {
        return Err(forbidden("cross-site request refused"));
    }
    let req = json_request(&headers, &body)?;
    let username = text_field(&req, "username")?.trim().to_owned();
    let password = text_field(&req, "password")?.to_owned();
    if let Some(secs) = state.admin.lockout.locked_for() {
        return Err(ApiError::rate_limited(format!(
            "too many wrong passwords; try again in {} minutes",
            secs.div_ceil(60)
        )));
    }
    let Some((account, source)) = state.admin.account(&state.db).await.map_err(db_err)? else {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "invalid_request_error",
            "no admin account yet; run setup",
        ));
    };
    // Verify even on a wrong username so both mistakes take the same time.
    let password_ok = auth::verify_password_async(password, account.password_hash.clone()).await;
    let user_ok: bool = subtle::ConstantTimeEq::ct_eq(username.as_bytes(), account.username.as_bytes()).into();
    if !(password_ok && user_ok) {
        state.admin.lockout.record_failure();
        return Err(ApiError::authentication("wrong username or password"));
    }
    state.admin.lockout.record_success();
    start_session(&state, &account.username, source).await
}

async fn logout(State(state): State<AppState>, Extension(session): Extension<Session>) -> Result<Response, ApiError> {
    state.db.delete_session(&session.token_sha256).await.map_err(db_err)?;
    let mut resp = Json(json!({ "mode": "login" })).into_response();
    resp.headers_mut()
        .insert(header::SET_COOKIE, auth::clear_cookie(state.admin.secure_cookie));
    Ok(resp)
}

async fn change_password(
    State(state): State<AppState>,
    Extension(session): Extension<Session>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ApiError> {
    if state.admin.env_account.is_some() {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "invalid_request_error",
            "this password is set in the gateway's configuration; change it there",
        ));
    }
    let req = json_request(&headers, &body)?;
    let current = text_field(&req, "current_password")?.to_owned();
    let new = text_field(&req, "new_password")?.to_owned();
    check_new_password(&new, "new_password")?;
    let account = state
        .db
        .admin_account()
        .await
        .map_err(db_err)?
        .ok_or_else(|| ApiError::internal("the admin account is missing"))?;
    if !auth::verify_password_async(current, account.password_hash).await {
        state.admin.lockout.record_failure();
        return Err(ApiError::invalid_param(
            "current_password",
            "the current password is wrong",
        ));
    }
    let hash = auth::hash_password_async(new)
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?;
    state.db.set_admin_password(hash).await.map_err(db_err)?;
    state
        .db
        .delete_other_sessions(&session.token_sha256)
        .await
        .map_err(db_err)?;
    tracing::info!("admin password changed; other sessions signed out");
    Ok(Json(json!({ "changed": true })).into_response())
}

fn dir_size(path: &Path) -> u64 {
    std::fs::read_dir(path)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| match entry.metadata() {
            Ok(m) if m.is_dir() => dir_size(&entry.path()),
            Ok(m) => m.len(),
            Err(_) => 0,
        })
        .sum()
}

async fn ffmpeg_version(bin: &str) -> Result<String, String> {
    let run = tokio::process::Command::new(bin)
        .arg("-version")
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .output();
    match tokio::time::timeout(std::time::Duration::from_secs(5), run).await {
        Ok(Ok(out)) if out.status.success() => Ok(String::from_utf8_lossy(&out.stdout)
            .lines()
            .next()
            .unwrap_or_default()
            .to_owned()),
        Ok(Ok(out)) => Err(format!("exited with {}", out.status)),
        Ok(Err(e)) => Err(e.to_string()),
        Err(_) => Err("timed out".into()),
    }
}

async fn overview(State(state): State<AppState>) -> Result<Response, ApiError> {
    let cfg = &state.cfg;
    let key_source = crate::secrets::describe(&cfg.upstream_key);
    let catalog = match crate::routes::models::catalog(&state).await {
        Ok(models) => json!({ "ok": true, "models": models.len() }),
        Err(e) => json!({ "ok": false, "error": e.message }),
    };
    let ffmpeg = match ffmpeg_version(&cfg.ffmpeg).await {
        Ok(v) => json!({ "ok": true, "version": v }),
        Err(e) => json!({ "ok": false, "error": e }),
    };
    let data_dir = cfg.data_dir.clone();
    let data_bytes = tokio::task::spawn_blocking(move || dir_size(&data_dir))
        .await
        .unwrap_or(0);
    let in_flight = state.db.in_flight().await.map_err(db_err)?.len();
    let managed = state.db.managed_keys().await.map_err(db_err)?;
    let names = key_names(&state).await?;
    let live: Vec<Value> = state
        .realtime
        .live()
        .into_iter()
        .map(|s| {
            let name = names.get(&s.key).cloned().unwrap_or_else(|| json!(s.key));
            json!({ "key": s.key, "name": name, "model": s.model, "started_at": s.started_at })
        })
        .collect();
    Ok(Json(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "upstream": { "base_url": cfg.upstream_base_url, "key_source": key_source, "catalog": catalog },
        "ffmpeg": ffmpeg,
        "data": { "dir": cfg.data_dir.display().to_string(), "bytes": data_bytes },
        "videos_in_flight": in_flight,
        "keys": {
            "external": state.keys.external_labels().len(),
            "managed_active": managed.iter().filter(|k| k.revoked_at.is_none()).count(),
        },
        "limits": {
            "videos_per_day": cfg.limits.videos_per_day,
            "images_per_day": cfg.limits.images_per_day,
            "realtime_minutes_per_day": cfg.limits.realtime_minutes_per_day,
            "realtime_sessions_per_key": cfg.limits.realtime_sessions_per_key,
        },
        "realtime_sessions": live,
    }))
    .into_response())
}

/// `key-xxxxxxxx` → the name given in the UI, for the usage and video pages.
async fn key_names(state: &AppState) -> Result<serde_json::Map<String, Value>, ApiError> {
    let mut names = serde_json::Map::new();
    names.insert(PLAYGROUND_LABEL.into(), json!("Admin playground"));
    for label in state.keys.external_labels() {
        names.insert(label, json!("config key"));
    }
    for key in state.db.managed_keys().await.map_err(db_err)? {
        if let Some(d) = hex::decode(&key.sha256).ok().and_then(|d| <[u8; 32]>::try_from(d).ok()) {
            names.insert(label_of(&d), json!(key.name));
        }
    }
    Ok(names)
}

fn managed_json(k: &ManagedKey) -> Value {
    let label = hex::decode(&k.sha256)
        .ok()
        .and_then(|d| <[u8; 32]>::try_from(d).ok())
        .map(|d| label_of(&d))
        .unwrap_or_default();
    json!({
        "id": k.id, "name": k.name, "label": label,
        "created_at": k.created_at, "revoked_at": k.revoked_at,
    })
}

async fn list_keys(State(state): State<AppState>) -> Result<Response, ApiError> {
    let managed: Vec<Value> = state
        .db
        .managed_keys()
        .await
        .map_err(db_err)?
        .iter()
        .map(managed_json)
        .collect();
    let external: Vec<Value> = state
        .keys
        .external_labels()
        .into_iter()
        .map(|label| json!({ "label": label }))
        .collect();
    Ok(Json(json!({ "managed": managed, "external": external })).into_response())
}

fn key_name(req: &Value) -> Result<String, ApiError> {
    let name = text_field(req, "name")?.trim();
    if name.is_empty() || name.chars().count() > MAX_KEY_NAME {
        return Err(ApiError::invalid_param(
            "name",
            format!("1 to {MAX_KEY_NAME} characters"),
        ));
    }
    Ok(name.to_owned())
}

async fn create_key(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Result<Response, ApiError> {
    let name = key_name(&json_request(&headers, &body)?)?;
    let key = generate_key();
    let record = ManagedKey {
        id: format!("ak_{}", uuid::Uuid::now_v7().simple()),
        name,
        sha256: hex::encode(digest(&key)),
        created_at: now(),
        revoked_at: None,
    };
    state.db.insert_managed_key(record.clone()).await.map_err(db_err)?;
    reload_managed_keys(&state).await.map_err(db_err)?;
    tracing::info!(id = %record.id, name = %record.name, "client key created");
    let mut out = managed_json(&record);
    // The only time the key itself is returned; only its digest is stored.
    out["key"] = json!(key);
    Ok((StatusCode::CREATED, Json(out)).into_response())
}

async fn rename_key(
    State(state): State<AppState>,
    UrlPath(id): UrlPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ApiError> {
    let name = key_name(&json_request(&headers, &body)?)?;
    if !state.db.rename_managed_key(&id, name).await.map_err(db_err)? {
        return Err(ApiError::not_found(format!("no key {id:?}")));
    }
    Ok(Json(json!({ "renamed": true })).into_response())
}

async fn revoke_key(State(state): State<AppState>, UrlPath(id): UrlPath<String>) -> Result<Response, ApiError> {
    if !state.db.revoke_managed_key(&id).await.map_err(db_err)? {
        return Err(ApiError::not_found(format!("no active key {id:?}")));
    }
    reload_managed_keys(&state).await.map_err(db_err)?;
    tracing::info!(%id, "client key revoked");
    Ok(Json(json!({ "revoked": true })).into_response())
}

#[derive(Deserialize)]
struct UsageQuery {
    days: Option<i64>,
}

async fn usage(State(state): State<AppState>, Query(q): Query<UsageQuery>) -> Result<Response, ApiError> {
    let days = q.days.unwrap_or(30).clamp(1, 365);
    let today = now() - now().rem_euclid(86_400);
    let rows = state
        .db
        .usage_by_day(today - (days - 1) * 86_400)
        .await
        .map_err(db_err)?;
    let rows: Vec<Value> = rows
        .into_iter()
        .map(|r| json!({ "day": r.day, "key": r.key_label, "kind": r.kind, "requests": r.requests, "units": r.units }))
        .collect();
    Ok(Json(json!({ "days": days, "rows": rows, "key_names": key_names(&state).await? })).into_response())
}

#[derive(Deserialize)]
struct VideoQuery {
    status: Option<String>,
    limit: Option<u32>,
}

fn admin_video(row: &VideoRow) -> Value {
    let mut v = to_openai(row);
    v["key"] = json!(row.key_label);
    v["upstream_model"] = json!(row.upstream_model);
    v["task_id"] = json!(row.task_id);
    v
}

async fn list_videos(State(state): State<AppState>, Query(q): Query<VideoQuery>) -> Result<Response, ApiError> {
    let status = q.status.filter(|s| !s.is_empty());
    if let Some(s) = &status
        && ![status::QUEUED, status::IN_PROGRESS, status::COMPLETED, status::FAILED].contains(&s.as_str())
    {
        return Err(ApiError::invalid_param(
            "status",
            "queued, in_progress, completed or failed",
        ));
    }
    let rows = state
        .db
        .all_videos(status, q.limit.unwrap_or(100).clamp(1, 500))
        .await
        .map_err(db_err)?;
    let data: Vec<Value> = rows.iter().map(admin_video).collect();
    Ok(Json(json!({ "data": data, "key_names": key_names(&state).await? })).into_response())
}

async fn delete_video(State(state): State<AppState>, UrlPath(id): UrlPath<String>) -> Result<Response, ApiError> {
    let row = state
        .db
        .any_video(&id)
        .await
        .map_err(db_err)?
        .ok_or_else(|| ApiError::not_found(format!("no video {id:?}")))?;
    state.db.mark_deleted(&row.id).await.map_err(db_err)?;
    state.videos.remove_files(&row.id);
    Ok(Json(json!({ "id": row.id, "deleted": true })).into_response())
}

async fn video_content(State(state): State<AppState>, UrlPath(id): UrlPath<String>) -> Result<Response, ApiError> {
    let row = state
        .db
        .any_video(&id)
        .await
        .map_err(db_err)?
        .ok_or_else(|| ApiError::not_found(format!("no video {id:?}")))?;
    if row.status != status::COMPLETED {
        return Err(ApiError::invalid(format!("video {id} is {}", row.status)));
    }
    let path = state.videos.video_path(&row.id);
    let file = tokio::fs::File::open(&path)
        .await
        .map_err(|e| ApiError::internal(format!("opening the video: {e}")))?;
    let len = file.metadata().await.map(|m| m.len()).unwrap_or(0);
    Ok((
        [
            (header::CONTENT_TYPE, "video/mp4".to_owned()),
            (header::CONTENT_LENGTH, len.to_string()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{}.mp4\"", row.id),
            ),
        ],
        Body::from_stream(crate::routes::videos::file_stream(file)),
    )
        .into_response())
}

async fn models(State(state): State<AppState>) -> Result<Response, ApiError> {
    let (upstream, catalog_error) = match crate::routes::models::catalog(&state).await {
        Ok(all) => (
            all.iter()
                .filter(|m| m.get("x_token_plan_model").is_none())
                .filter_map(|m| m.get("id").and_then(Value::as_str).map(String::from))
                .collect(),
            None,
        ),
        Err(e) => (Vec::new(), Some(e.message)),
    };
    let today = now() - now().rem_euclid(86_400);
    let mut usage = std::collections::HashMap::new();
    for row in state.db.usage_by_day(today - 29 * 86_400).await.map_err(db_err)? {
        let entry = usage.entry(row.kind).or_insert((0, 0.0));
        entry.0 += row.requests;
        entry.1 += row.units;
    }
    let mut body = catalog::catalog_json(
        &upstream,
        state.resolver.aliases(),
        catalog::VoiceMaps {
            speech: &state.cfg.voices,
            realtime: &state.cfg.realtime_voices,
        },
        &usage,
    );
    body["catalog_error"] = json!(catalog_error);
    body["usage_days"] = json!(30);
    body["default_voice"] = json!(state.cfg.default_voice);
    Ok(Json(body).into_response())
}

/// The `/v1` calls the playground may make: generating things and reading back its own videos.
/// Everything else (listing, deleting, other keys' data) stays on the admin API.
fn playground_allowed(method: &Method, path: &str) -> bool {
    let segments: Vec<&str> = path.split('/').collect();
    if segments.iter().any(|s| s.is_empty() || *s == "." || *s == "..") {
        return false;
    }
    let video_id = |s: &str| {
        s.strip_prefix("video_")
            .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_hexdigit()))
    };
    match (method.as_str(), segments.as_slice()) {
        ("POST", ["chat", "completions"] | ["responses"] | ["audio", "speech"] | ["audio", "transcriptions"]) => true,
        ("POST", ["images", "generations"] | ["images", "edits"] | ["decisions"] | ["videos"]) => true,
        ("POST", ["realtime", "client_secrets"]) => true,
        ("GET", ["models"]) => true,
        ("GET", ["videos", id]) | ("GET", ["videos", id, "content"]) => video_id(id),
        _ => false,
    }
}

/// Runs a `/v1` request through the real handlers as [`PLAYGROUND_LABEL`], after the session
/// and CSRF checks this route sits behind. Bodies (JSON or multipart) pass through untouched.
async fn playground_call(
    Extension(Playground(v1)): Extension<Playground>,
    UrlPath(path): UrlPath<String>,
    req: Request,
) -> Result<Response, ApiError> {
    if !playground_allowed(req.method(), &path) {
        return Err(ApiError::not_found(format!(
            "the playground can't call {} /v1/{path}",
            req.method()
        )));
    }
    let (parts, body) = req.into_parts();
    let uri = match parts.uri.query() {
        Some(q) => format!("/v1/{path}?{q}"),
        None => format!("/v1/{path}"),
    };
    let mut forwarded = axum::http::Request::builder().method(parts.method).uri(uri);
    for name in [header::CONTENT_TYPE, header::ACCEPT, header::CONTENT_LENGTH] {
        if let Some(value) = parts.headers.get(&name) {
            forwarded = forwarded.header(name, value);
        }
    }
    let mut forwarded = forwarded
        .body(body)
        .map_err(|e| ApiError::internal(format!("building the playground request: {e}")))?;
    forwarded
        .extensions_mut()
        .insert(crate::auth::KeyLabel(PLAYGROUND_LABEL.into()));
    Ok(tower::ServiceExt::oneshot(v1, forwarded).await.into_response())
}

/// For the CLI: whether an account exists, without starting the server.
pub async fn has_account(db: &Db) -> Result<bool, DbError> {
    Ok(db.admin_account().await?.is_some())
}

/// Shared handle stored in `AppState`.
pub type AdminHandle = Arc<Admin>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playground_only_reaches_generation_routes() {
        for ok in [
            "chat/completions",
            "responses",
            "audio/speech",
            "audio/transcriptions",
            "images/generations",
            "images/edits",
            "decisions",
            "videos",
        ] {
            assert!(playground_allowed(&Method::POST, ok), "POST {ok}");
        }
        assert!(playground_allowed(&Method::GET, "models"));
        assert!(playground_allowed(&Method::GET, "videos/video_0189abcdef"));
        assert!(playground_allowed(&Method::GET, "videos/video_0189abcdef/content"));
        for bad in [
            "gateway/usage",
            "videos",
            "videos/video_x",
            "videos/../gateway/usage",
            "audio//speech",
        ] {
            assert!(!playground_allowed(&Method::GET, bad), "GET {bad}");
        }
        assert!(!playground_allowed(&Method::POST, "embeddings"), "no blind passthrough");
        assert!(!playground_allowed(&Method::POST, "videos/video_0189abcdef/remix"));
        assert!(!playground_allowed(&Method::DELETE, "videos/video_0189abcdef"));
    }
}
