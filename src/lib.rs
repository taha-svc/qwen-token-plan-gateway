//! qwen-token-plan-gateway: OpenAI-native routes (speech, transcriptions, images, videos, decisions,
//! plus text passthrough) in front of QwenCloud Token Plan.

pub mod admin;
pub mod auth;
pub mod config;
pub mod db;
pub mod error;
pub mod media;
pub mod models;
pub mod realtime;
pub mod routes;
pub mod secrets;
pub mod sse;
pub mod state;
pub mod translate;
pub mod upstream;
pub mod videos;

use std::sync::Arc;

use auth::KeySet;
use config::Config;
use state::AppState;

#[derive(Debug, thiserror::Error)]
pub enum StartError {
    #[error(transparent)]
    Secret(#[from] secrets::SecretError),
    #[error(transparent)]
    Db(#[from] db::DbError),
    #[error(transparent)]
    Admin(#[from] admin::AdminError),
    #[error("creating {path}: {source}")]
    Dir { path: String, source: std::io::Error },
}

/// Resolves secrets, opens the data dir, starts the background tasks and returns the router.
pub async fn build(cfg: Config) -> Result<(axum::Router, AppState), StartError> {
    let media_dir = cfg.data_dir.join("media");
    std::fs::create_dir_all(&media_dir).map_err(|source| StartError::Dir {
        path: media_dir.display().to_string(),
        source,
    })?;

    let secrets = secrets::Secrets::new(&cfg);
    let upstream_key = secrets::upstream_key(&secrets, &cfg.upstream_key, cfg.secret_refresh).await?;
    let keys = client_keys(&cfg, &secrets).await?;
    let upstream = upstream::Upstream::new(
        cfg.upstream_base_url.clone(),
        upstream_key,
        cfg.upstream_timeout,
        cfg.result_hosts.clone(),
    );
    let db = db::Db::open(&cfg.data_dir.join("gateway.sqlite3"))?;
    let videos = videos::VideoService::new(db.clone(), upstream.clone(), media_dir);
    videos.clone().spawn_poller(cfg.video_poll_interval);

    let cfg_admin = cfg.admin.clone();
    let state = AppState {
        resolver: models::Resolver::new(cfg.model_aliases.clone()),
        media: media::Media::new(cfg.ffmpeg.clone()),
        cfg: Arc::new(cfg),
        upstream,
        keys,
        db,
        videos,
        models_cache: Default::default(),
        realtime: Default::default(),
        admin: Arc::new(admin::Admin::new(&cfg_admin).await?),
    };
    admin::reload_managed_keys(&state).await?;
    admin::announce_setup(&state.admin, &state.db).await?;
    Ok((routes::router(state.clone()), state))
}

/// Client keys from the config and env, plus an optional refreshed source (a file, command or
/// Vault field holding comma- or newline-separated keys), so keys can be added or revoked there
/// without a restart.
async fn client_keys(cfg: &Config, secrets: &secrets::Secrets) -> Result<KeySet, StartError> {
    let ck = &cfg.client_keys;
    let digests = |dynamic: Option<&str>| {
        let extra: Vec<String> = dynamic
            .map(|v| secrets::split_keys(v).map(String::from).collect())
            .unwrap_or_default();
        KeySet::digests(&[ck.plain.clone(), extra].concat(), &ck.sha256_hex)
    };
    let Some(source) = &ck.source else {
        return Ok(KeySet::new(digests(None)));
    };
    let value = secrets.resolve(source).await?;
    let set = KeySet::new(digests(Some(&value)));
    let (target, plain, hex) = (set.clone(), ck.plain.clone(), ck.sha256_hex.clone());
    secrets.spawn_refresher(source.clone(), cfg.secret_refresh, value, move |v| {
        let extra: Vec<String> = secrets::split_keys(&v).map(String::from).collect();
        target.set_external(KeySet::digests(&[plain.clone(), extra].concat(), &hex));
    });
    Ok(set)
}
