use std::io::Read;
use std::path::PathBuf;

use qwen_token_plan_gateway::admin::{self, auth::hash_password};
use qwen_token_plan_gateway::config::{Config, MIN_ADMIN_PASSWORD_LEN};
use qwen_token_plan_gateway::db::Db;
use qwen_token_plan_gateway::{auth, build};

const USAGE: &str = "usage:
  qwen-token-plan-gateway [config.toml]     run the server (file optional; TPG_* env vars override it)
  qwen-token-plan-gateway gen-key           print a new client API key and its SHA-256 digest
  qwen-token-plan-gateway hash-key          read a key on stdin, print its SHA-256 digest
  qwen-token-plan-gateway hash-password     read an admin password on stdin, print its argon2 hash
                                       (for TPG_ADMIN_PASSWORD_HASH)
  qwen-token-plan-gateway setup-token [cfg] print a one-time token for first-run setup at /admin
  qwen-token-plan-gateway reset-admin [cfg] delete the admin account set up in the UI (and its
                                       sessions) and print a setup token for a new one
  qwen-token-plan-gateway healthcheck [url] exit 0 if /health answers 200 (container HEALTHCHECK)";

fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("-h" | "--help") => {
            println!("{USAGE}");
            Ok(())
        }
        Some("gen-key") => {
            let key = auth::generate_key();
            println!("key:    {key}\nsha256: {}", hex::encode(auth::digest(&key)));
            Ok(())
        }
        Some("hash-key") => {
            let mut key = String::new();
            std::io::stdin()
                .read_to_string(&mut key)
                .map_err(|e| e.to_string())
                .map(|_| println!("{}", hex::encode(auth::digest(&key))))
        }
        Some("hash-password") => {
            let mut password = String::new();
            std::io::stdin()
                .read_to_string(&mut password)
                .map_err(|e| e.to_string())
                .and_then(|_| {
                    let password = password.trim_end_matches(['\r', '\n']);
                    if password.chars().count() < MIN_ADMIN_PASSWORD_LEN {
                        return Err(format!("use at least {MIN_ADMIN_PASSWORD_LEN} characters"));
                    }
                    hash_password(password)
                        .map(|h| println!("{h}"))
                        .map_err(|e| e.to_string())
                })
        }
        Some("setup-token") => runtime().block_on(setup_token(config_path(args.get(1)), false)),
        Some("reset-admin") => runtime().block_on(setup_token(config_path(args.get(1)), true)),
        Some("healthcheck") => runtime().block_on(healthcheck(args.get(1).cloned())),
        path => runtime().block_on(serve(PathBuf::from(path.unwrap_or("config.toml")))),
    };
    match result {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            std::process::ExitCode::FAILURE
        }
    }
}

fn config_path(arg: Option<&String>) -> PathBuf {
    PathBuf::from(arg.map(String::as_str).unwrap_or("/config/config.toml"))
}

/// Works while the server runs: both share the SQLite file in the data dir.
async fn setup_token(config: PathBuf, reset: bool) -> Result<(), String> {
    let cfg = Config::load(&config).map_err(|e| e.to_string())?;
    if cfg.admin.password.is_some() {
        return Err(
            "the admin account is set in the configuration (TPG_ADMIN_PASSWORD[_HASH]); \
                    setup is disabled"
                .into(),
        );
    }
    let db = Db::open(&cfg.data_dir.join("gateway.sqlite3")).map_err(|e| e.to_string())?;
    if reset {
        db.reset_admin().await.map_err(|e| e.to_string())?;
        eprintln!("admin account deleted; every admin session is signed out");
    } else if admin::has_account(&db).await.map_err(|e| e.to_string())? {
        return Err("an admin account already exists; `reset-admin` deletes it first".into());
    }
    let token = admin::issue_setup_token(&db).await.map_err(|e| e.to_string())?;
    println!("{token}");
    eprintln!("valid for 1 hour: open /admin and enter it on the setup page");
    Ok(())
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("building the tokio runtime")
}

async fn serve(config: PathBuf) -> Result<(), String> {
    // Colour only on a terminal, so `docker logs` and journald get plain text.
    tracing_subscriber::fmt()
        .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stdout()))
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();
    let cfg = Config::load(&config).map_err(|e| e.to_string())?;
    let listen = cfg.listen;
    let (router, _) = build(cfg).await.map_err(|e| e.to_string())?;
    let listener = tokio::net::TcpListener::bind(listen)
        .await
        .map_err(|e| format!("binding {listen}: {e}"))?;
    tracing::info!(%listen, version = env!("CARGO_PKG_VERSION"), "qwen-token-plan-gateway listening");
    axum::serve(listener, router)
        .with_graceful_shutdown(shutdown())
        .await
        .map_err(|e| e.to_string())
}

async fn shutdown() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    let term = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut s) => {
                s.recv().await;
            }
            Err(_) => std::future::pending().await,
        }
    };
    tokio::select! { _ = ctrl_c => {}, _ = term => {} }
    tracing::info!("shutting down");
}

async fn healthcheck(url: Option<String>) -> Result<(), String> {
    let url = url.unwrap_or_else(|| {
        let listen = std::env::var("TPG_LISTEN").unwrap_or_else(|_| "127.0.0.1:8790".into());
        format!("http://{}/health", listen.replace("0.0.0.0", "127.0.0.1"))
    });
    let status = reqwest::Client::new()
        .get(&url)
        .send()
        .await
        .map_err(|e| e.to_string())?
        .status();
    if status.is_success() {
        Ok(())
    } else {
        Err(format!("{url} returned {status}"))
    }
}
