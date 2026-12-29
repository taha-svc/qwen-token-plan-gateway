//! Gateway configuration: an optional TOML file, overridden by `TPG_*` environment variables.
//!
//! Secrets never need to be in the file. Each one (the upstream key, extra client keys) can come
//! from a value, a file, a command, or the Vault/OpenBao add-on; see [`SecretSource`].

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("reading {path}: {source}")]
    Read { path: PathBuf, source: std::io::Error },
    #[error("parsing {path}: {source}")]
    Parse { path: PathBuf, source: toml::de::Error },
    #[error("invalid {name}: {message}")]
    Invalid { name: &'static str, message: String },
}

/// Where a secret comes from. Every source except `Value` is read again every
/// `secret_refresh`, so rotating it needs no restart.
#[derive(Debug, Clone, PartialEq)]
pub enum SecretSource {
    /// Given directly (config file or env var).
    Value(String),
    /// A file holding the value (Docker/Kubernetes secrets, a tmpfs written by an agent).
    File(PathBuf),
    /// A command whose stdout is the value: `op read …`, `pass show …`, `bao kv get …`.
    Command(Vec<String>),
    /// A field of a KV v2 secret in Vault or OpenBao (the `vault` add-on).
    Vault(VaultRef),
}

/// `kv/data/<path>#<field>`: a KV v2 data path and the field to read.
#[derive(Debug, Clone, PartialEq)]
pub struct VaultRef {
    pub path: String,
    pub field: String,
}

impl std::str::FromStr for VaultRef {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        let (path, field) = s
            .rsplit_once('#')
            .ok_or_else(|| format!("{s:?}: write it as <kv v2 data path>#<field>, e.g. kv/data/app#api_key"))?;
        let path = path.trim().trim_start_matches('/');
        if path.is_empty() || field.trim().is_empty() {
            return Err(format!("{s:?}: both the path and the field are required"));
        }
        Ok(Self {
            path: path.to_owned(),
            field: field.trim().to_owned(),
        })
    }
}

/// How to reach Vault/OpenBao (the `vault` add-on).
#[derive(Debug, Clone, PartialEq)]
pub struct VaultConfig {
    pub address: VaultAddress,
    /// Sent as `X-Vault-Token`. Unset for a Vault/OpenBao agent, which adds its own.
    pub token: Option<SecretSource>,
    pub namespace: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum VaultAddress {
    /// An agent's API listener on a unix socket (`unix:///run/vault/agent.sock`).
    Unix(PathBuf),
    /// `http(s)://host:port` of a server or agent.
    Http(String),
}

impl std::str::FromStr for VaultAddress {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        if let Some(path) = s.strip_prefix("unix://") {
            return Ok(Self::Unix(PathBuf::from(path)));
        }
        if s.starts_with("https://") || s.starts_with("http://") {
            return Ok(Self::Http(s.trim_end_matches('/').to_owned()));
        }
        Err(format!("{s:?}: use unix:///path/to/agent.sock or https://host:8200"))
    }
}

#[derive(Debug, Clone)]
pub struct Config {
    pub listen: SocketAddr,
    pub upstream_base_url: String,
    pub upstream_timeout: Duration,
    pub upstream_key: SecretSource,
    pub client_keys: ClientKeys,
    /// Where Vault/OpenBao is, when any secret uses the `vault` add-on.
    pub vault: Option<VaultConfig>,
    /// How often file, command and Vault secrets are read again.
    pub secret_refresh: Duration,
    pub data_dir: PathBuf,
    pub ffmpeg: String,
    /// Host suffixes the gateway may download result files from (signed OSS links).
    pub result_hosts: Vec<String>,
    pub model_aliases: BTreeMap<String, String>,
    pub voices: BTreeMap<String, String>,
    pub default_voice: String,
    /// OpenAI voice names mapped to `/v1/realtime` voices (a different set from TTS).
    pub realtime_voices: BTreeMap<String, String>,
    pub limits: Limits,
    pub video_poll_interval: Duration,
    pub admin: AdminConfig,
}

/// The web admin UI at `/admin`. With no password in the config or env, the first visit
/// creates the account (guarded by a one-time setup token from the logs).
#[derive(Debug, Clone, PartialEq)]
pub struct AdminConfig {
    pub username: String,
    /// Set from the config/env: that account is the only login and setup is disabled.
    pub password: Option<AdminPassword>,
    /// `Secure` on the session cookie. Turn off only for plain-http localhost.
    pub secure_cookie: bool,
    pub session_hours: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum AdminPassword {
    Plain(String),
    /// An argon2 PHC string, from `qwen-token-plan-gateway hash-password`.
    Hash(String),
}

pub const MIN_ADMIN_PASSWORD_LEN: usize = 12;

#[derive(Debug, Clone, Default)]
pub struct ClientKeys {
    pub plain: Vec<String>,
    pub sha256_hex: Vec<String>,
    /// More keys, comma- or newline-separated, from a refreshed source.
    pub source: Option<SecretSource>,
}

/// Per-key daily caps for the billed modalities that cost the most credits. 0 disables a cap.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    #[serde(default = "default_videos_per_day")]
    pub videos_per_day: u64,
    #[serde(default = "default_images_per_day")]
    pub images_per_day: u64,
    /// Minutes of `/v1/realtime` session time per key per UTC day.
    #[serde(default = "default_realtime_minutes_per_day")]
    pub realtime_minutes_per_day: u64,
    /// Realtime sessions one key may hold open at once.
    #[serde(default = "default_realtime_sessions_per_key")]
    pub realtime_sessions_per_key: u64,
    /// Longest single realtime session; OpenAI's own limit is 60.
    #[serde(default = "default_realtime_max_session_minutes")]
    pub realtime_max_session_minutes: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            videos_per_day: default_videos_per_day(),
            images_per_day: default_images_per_day(),
            realtime_minutes_per_day: default_realtime_minutes_per_day(),
            realtime_sessions_per_key: default_realtime_sessions_per_key(),
            realtime_max_session_minutes: default_realtime_max_session_minutes(),
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileConfig {
    listen: Option<String>,
    data_dir: Option<PathBuf>,
    ffmpeg: Option<String>,
    result_hosts: Option<Vec<String>>,
    secret_refresh_secs: Option<u64>,
    video_poll_interval_secs: Option<u64>,
    #[serde(default)]
    upstream: FileUpstream,
    #[serde(default)]
    auth: FileAuth,
    #[serde(default)]
    model_aliases: BTreeMap<String, String>,
    #[serde(default)]
    voices: BTreeMap<String, String>,
    default_voice: Option<String>,
    #[serde(default)]
    realtime_voices: BTreeMap<String, String>,
    #[serde(default)]
    limits: Limits,
    #[serde(default)]
    admin: FileAdmin,
    vault: Option<FileVault>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileVault {
    address: Option<String>,
    token: Option<String>,
    token_file: Option<PathBuf>,
    namespace: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileAdmin {
    username: Option<String>,
    password: Option<String>,
    password_hash: Option<String>,
    secure_cookie: Option<bool>,
    session_hours: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileUpstream {
    base_url: Option<String>,
    timeout_secs: Option<u64>,
    api_key: Option<String>,
    api_key_file: Option<PathBuf>,
    api_key_command: Option<Vec<String>>,
    api_key_vault: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileAuth {
    #[serde(default)]
    api_keys: Vec<String>,
    #[serde(default)]
    api_key_sha256: Vec<String>,
    api_keys_file: Option<PathBuf>,
    api_keys_command: Option<Vec<String>>,
    api_keys_vault: Option<String>,
}

pub const DEFAULT_UPSTREAM: &str = "https://token-plan.maas.qwencloudapi.com";
const MIN_CLIENT_KEY_LEN: usize = 16;

fn default_videos_per_day() -> u64 {
    20
}
fn default_images_per_day() -> u64 {
    200
}
fn default_realtime_minutes_per_day() -> u64 {
    120
}
fn default_realtime_sessions_per_key() -> u64 {
    2
}
fn default_realtime_max_session_minutes() -> u64 {
    30
}

/// OpenAI model names mapped to the Token Plan model that serves them. Qwen ids pass through.
pub fn default_model_aliases() -> BTreeMap<String, String> {
    [
        ("tts-1", "qwen-audio-3.0-tts-plus"),
        ("tts-1-hd", "qwen-audio-3.0-tts-plus"),
        ("gpt-4o-mini-tts", "qwen-audio-3.0-tts-plus"),
        ("whisper-1", "qwen-audio-3.0-asr-flash"),
        ("gpt-4o-transcribe", "qwen-audio-3.0-asr-flash"),
        ("gpt-4o-mini-transcribe", "qwen-audio-3.0-asr-flash"),
        ("gpt-image-1", "qwen-image-3.0-pro"),
        ("gpt-image-1-mini", "qwen-image-3.0-pro"),
        ("dall-e-3", "qwen-image-3.0-pro"),
        ("dall-e-2", "qwen-image-3.0-pro"),
        ("sora-2", "wan3.0-video"),
        ("sora-2-pro", "happywan"),
        ("gpt-6-luna", "decision-model"),
        ("gpt-realtime", "qwen-audio-3.0-realtime-plus"),
        ("gpt-realtime-mini", "qwen-audio-3.0-realtime-plus"),
        ("gpt-4o-realtime-preview", "qwen-audio-3.0-realtime-plus"),
        ("gpt-4o-mini-realtime-preview", "qwen-audio-3.0-realtime-plus"),
    ]
    .into_iter()
    .map(|(a, b)| (a.to_owned(), b.to_owned()))
    .collect()
}

/// OpenAI's built-in voices mapped by gender to the two `qwen-audio-3.0-tts-plus` system voices
/// (P0: `loong*` English voices belong to the flash model and fail on plus with Engine error 411).
pub fn default_voices() -> BTreeMap<String, String> {
    let female = ["alloy", "coral", "nova", "sage", "shimmer", "marin"];
    let male = ["ash", "ballad", "echo", "fable", "onyx", "verse", "cedar"];
    female
        .iter()
        .map(|v| (v.to_string(), "longanlingxin".to_owned()))
        .chain(male.iter().map(|v| (v.to_string(), "longanlufeng".to_owned())))
        .collect()
}

/// OpenAI's voices mapped by gender to `qwen-audio-3.0-realtime-plus` system voices. Its own
/// names (`longanqian`, `echo`, `daniel`, ...; an unknown voice's error lists them) pass through,
/// except OpenAI's `echo`, which maps like the other OpenAI voices.
pub fn default_realtime_voices() -> BTreeMap<String, String> {
    let female = ["alloy", "coral", "nova", "sage", "shimmer", "marin"];
    let male = ["ash", "ballad", "echo", "fable", "onyx", "verse", "cedar"];
    female
        .iter()
        .map(|v| (v.to_string(), "longanqian".to_owned()))
        .chain(male.iter().map(|v| (v.to_string(), "longanlufeng".to_owned())))
        .collect()
}

impl Config {
    /// Loads `path` if it exists (a missing file counts as empty), then applies env overrides.
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let file = match std::fs::read_to_string(path) {
            Ok(text) => toml::from_str(&text).map_err(|source| ConfigError::Parse {
                path: path.to_owned(),
                source,
            })?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => FileConfig::default(),
            Err(source) => {
                return Err(ConfigError::Read {
                    path: path.to_owned(),
                    source,
                });
            }
        };
        Self::build(file, &|name| std::env::var(name).ok().filter(|v| !v.is_empty()))
    }

    /// Parses TOML without consulting the environment (tests, tooling).
    pub fn from_toml(text: &str) -> Result<Self, ConfigError> {
        let file = toml::from_str(text).map_err(|source| ConfigError::Parse {
            path: "<inline>".into(),
            source,
        })?;
        Self::build(file, &|_| None)
    }

    fn build(file: FileConfig, env: &dyn Fn(&str) -> Option<String>) -> Result<Self, ConfigError> {
        let listen = env("TPG_LISTEN")
            .or(file.listen)
            .unwrap_or_else(|| "127.0.0.1:8790".into());
        let listen = listen
            .parse()
            .map_err(|e| invalid("listen", format!("{listen}: {e}")))?;

        let upstream_base_url = env("TPG_UPSTREAM_BASE_URL")
            .or(file.upstream.base_url)
            .unwrap_or_else(|| DEFAULT_UPSTREAM.into())
            .trim_end_matches('/')
            .to_owned();

        let upstream_key = secret_source(
            "upstream key",
            "TPG_UPSTREAM_API_KEY",
            SourceFields {
                value: file.upstream.api_key,
                file: file.upstream.api_key_file,
                command: file.upstream.api_key_command,
                vault: file.upstream.api_key_vault,
            },
            env,
        )?
        .ok_or_else(|| {
            invalid(
                "upstream key",
                "set one of TPG_UPSTREAM_API_KEY, TPG_UPSTREAM_API_KEY_FILE, \
                 TPG_UPSTREAM_API_KEY_COMMAND or TPG_UPSTREAM_API_KEY_VAULT (or the [upstream] keys)",
            )
        })?;
        let client_keys = client_keys(file.auth, env)?;
        let vault = vault_config(file.vault, env)?;
        let uses_vault = matches!(upstream_key, SecretSource::Vault(_))
            || matches!(client_keys.source, Some(SecretSource::Vault(_)));
        if uses_vault && !cfg!(feature = "vault") {
            return Err(invalid(
                "vault",
                "this build has no Vault add-on; rebuild with the `vault` feature or use a file or command",
            ));
        }
        if uses_vault && vault.is_none() {
            return Err(invalid(
                "vault",
                "a secret uses Vault: set TPG_VAULT_ADDR or [vault] address",
            ));
        }

        let mut model_aliases = default_model_aliases();
        model_aliases.extend(file.model_aliases);
        let mut voices = default_voices();
        voices.extend(file.voices);
        let mut realtime_voices = default_realtime_voices();
        realtime_voices.extend(file.realtime_voices);

        let result_hosts = file.result_hosts.unwrap_or_else(|| vec!["aliyuncs.com".into()]);
        let mut result_hosts = result_hosts;
        if let Some(extra) = env("TPG_RESULT_HOSTS") {
            result_hosts.extend(extra.split(',').map(|h| h.trim().to_owned()));
        }

        Ok(Self {
            listen,
            upstream_base_url,
            upstream_timeout: Duration::from_secs(file.upstream.timeout_secs.unwrap_or(600)),
            upstream_key,
            client_keys,
            vault,
            secret_refresh: Duration::from_secs(file.secret_refresh_secs.unwrap_or(300)),
            data_dir: env("TPG_DATA_DIR")
                .map(PathBuf::from)
                .or(file.data_dir)
                .unwrap_or_else(|| "data".into()),
            ffmpeg: env("TPG_FFMPEG").or(file.ffmpeg).unwrap_or_else(|| "ffmpeg".into()),
            result_hosts,
            model_aliases,
            voices,
            default_voice: file.default_voice.unwrap_or_else(|| "longanlingxin".into()),
            realtime_voices,
            limits: file.limits,
            video_poll_interval: Duration::from_secs(file.video_poll_interval_secs.unwrap_or(10)),
            admin: admin_config(file.admin, env)?,
        })
    }
}

fn invalid(name: &'static str, message: impl Into<String>) -> ConfigError {
    ConfigError::Invalid {
        name,
        message: message.into(),
    }
}

/// The ways one secret may be given, from the config file; env vars override them.
struct SourceFields {
    value: Option<String>,
    file: Option<PathBuf>,
    command: Option<Vec<String>>,
    vault: Option<String>,
}

/// Picks the single source configured for a secret, from `{prefix}`, `{prefix}_FILE`,
/// `{prefix}_COMMAND` and `{prefix}_VAULT` (env) or the matching config keys. More than one is
/// an error rather than a silent precedence rule.
fn secret_source(
    name: &'static str,
    prefix: &str,
    file: SourceFields,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<Option<SecretSource>, ConfigError> {
    let command = match env(&format!("{prefix}_COMMAND")) {
        // Split on whitespace: the container has no shell. Use the config's array form for
        // arguments that contain spaces.
        Some(c) => Some(c.split_whitespace().map(String::from).collect::<Vec<_>>()),
        None => file.command,
    };
    let mut found = Vec::new();
    if let Some(v) = env(prefix).or(file.value) {
        found.push(SecretSource::Value(v));
    }
    if let Some(p) = env(&format!("{prefix}_FILE")).map(PathBuf::from).or(file.file) {
        found.push(SecretSource::File(p));
    }
    if let Some(c) = command {
        if c.is_empty() {
            return Err(invalid(name, "the command is empty"));
        }
        found.push(SecretSource::Command(c));
    }
    if let Some(v) = env(&format!("{prefix}_VAULT")).or(file.vault) {
        found.push(SecretSource::Vault(v.parse().map_err(|e: String| invalid(name, e))?));
    }
    match found.len() {
        0 => Ok(None),
        1 => Ok(found.pop()),
        _ => Err(invalid(
            name,
            "set only one of the value, _FILE, _COMMAND and _VAULT forms",
        )),
    }
}

fn vault_config(
    file: Option<FileVault>,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<Option<VaultConfig>, ConfigError> {
    let file = file.unwrap_or_default();
    let Some(address) = env("TPG_VAULT_ADDR").or(file.address) else {
        return Ok(None);
    };
    let token = match (
        env("TPG_VAULT_TOKEN").or(file.token),
        env("TPG_VAULT_TOKEN_FILE").map(PathBuf::from).or(file.token_file),
    ) {
        (Some(_), Some(_)) => return Err(invalid("vault token", "set the token or its file, not both")),
        (Some(t), None) => Some(SecretSource::Value(t)),
        (None, Some(p)) => Some(SecretSource::File(p)),
        (None, None) => None,
    };
    Ok(Some(VaultConfig {
        address: address.parse().map_err(|e: String| invalid("vault address", e))?,
        token,
        namespace: env("TPG_VAULT_NAMESPACE").or(file.namespace),
    }))
}

fn admin_config(file: FileAdmin, env: &dyn Fn(&str) -> Option<String>) -> Result<AdminConfig, ConfigError> {
    let plain = env("TPG_ADMIN_PASSWORD").or(file.password);
    let hash = env("TPG_ADMIN_PASSWORD_HASH").or(file.password_hash);
    let password = match (plain, hash) {
        (Some(_), Some(_)) => {
            return Err(invalid(
                "admin password",
                "set the admin password or its hash, not both",
            ));
        }
        (Some(p), None) if p.chars().count() < MIN_ADMIN_PASSWORD_LEN => {
            return Err(invalid(
                "admin password",
                format!("use at least {MIN_ADMIN_PASSWORD_LEN} characters"),
            ));
        }
        (Some(p), None) => Some(AdminPassword::Plain(p)),
        (None, Some(h)) if argon2::PasswordHash::new(&h).is_err() => {
            return Err(invalid(
                "admin password_hash",
                "not an argon2 PHC string (see `hash-password`)",
            ));
        }
        (None, Some(h)) => Some(AdminPassword::Hash(h)),
        (None, None) => None,
    };
    let secure_cookie = match env("TPG_ADMIN_SECURE_COOKIE") {
        Some(v) => v
            .parse()
            .map_err(|_| invalid("TPG_ADMIN_SECURE_COOKIE", "use true or false"))?,
        None => file.secure_cookie.unwrap_or(true),
    };
    let username = env("TPG_ADMIN_USERNAME")
        .or(file.username)
        .unwrap_or_else(|| "admin".into());
    if username.trim().is_empty() || username.len() > 64 {
        return Err(invalid("admin username", "1 to 64 characters"));
    }
    Ok(AdminConfig {
        username: username.trim().to_owned(),
        password,
        secure_cookie,
        session_hours: file.session_hours.unwrap_or(12).clamp(1, 24 * 30),
    })
}

fn client_keys(file: FileAuth, env: &dyn Fn(&str) -> Option<String>) -> Result<ClientKeys, ConfigError> {
    // TPG_API_KEYS itself is the list form below, so the dynamic source only takes the other three.
    let source = secret_source(
        "api_keys",
        "TPG_API_KEYS",
        SourceFields {
            value: None,
            file: file.api_keys_file,
            command: file.api_keys_command,
            vault: file.api_keys_vault,
        },
        &|name| if name == "TPG_API_KEYS" { None } else { env(name) },
    )?;
    let mut plain = file.api_keys;
    if let Some(keys) = env("TPG_API_KEYS") {
        plain.extend(
            keys.split(',')
                .map(str::trim)
                .filter(|k| !k.is_empty())
                .map(String::from),
        );
    }
    if let Some(short) = plain.iter().find(|k| k.len() < MIN_CLIENT_KEY_LEN) {
        return Err(invalid(
            "api_keys",
            format!("a key is {} chars; use at least {MIN_CLIENT_KEY_LEN}", short.len()),
        ));
    }
    let mut sha256_hex = file.api_key_sha256;
    if let Some(digests) = env("TPG_API_KEY_SHA256") {
        sha256_hex.extend(digests.split(',').map(|d| d.trim().to_owned()));
    }
    for d in &sha256_hex {
        if d.len() != 64 || hex::decode(d).is_err() {
            return Err(invalid("api_key_sha256", format!("{d:?} is not a 64-char hex SHA-256")));
        }
    }
    // Zero configured keys is valid: keys can be created in the admin UI.
    Ok(ClientKeys {
        plain,
        sha256_hex,
        source,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_of(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
        move |k| pairs.iter().find(|(n, _)| *n == k).map(|(_, v)| v.to_string())
    }

    #[test]
    fn each_secret_takes_exactly_one_source() {
        let file = Config::build(
            FileConfig::default(),
            &env_of(&[("TPG_UPSTREAM_API_KEY_FILE", "/run/secrets/token_plan")]),
        )
        .unwrap();
        assert_eq!(file.upstream_key, SecretSource::File("/run/secrets/token_plan".into()));
        assert_eq!(file.upstream_base_url, DEFAULT_UPSTREAM);
        assert_eq!(file.model_aliases["whisper-1"], "qwen-audio-3.0-asr-flash");

        let command = Config::build(
            FileConfig::default(),
            &env_of(&[("TPG_UPSTREAM_API_KEY_COMMAND", "op read op://vault/token-plan/key")]),
        )
        .unwrap();
        assert_eq!(
            command.upstream_key,
            SecretSource::Command(vec!["op".into(), "read".into(), "op://vault/token-plan/key".into()])
        );

        let two = Config::build(
            FileConfig::default(),
            &env_of(&[("TPG_UPSTREAM_API_KEY", "sk-sp-x"), ("TPG_UPSTREAM_API_KEY_FILE", "/k")]),
        );
        assert!(matches!(
            two,
            Err(ConfigError::Invalid {
                name: "upstream key",
                ..
            })
        ));

        let keys = Config::build(
            FileConfig::default(),
            &env_of(&[
                ("TPG_UPSTREAM_API_KEY", "sk-sp-x"),
                ("TPG_API_KEYS", "a-client-key-of-length"),
                ("TPG_API_KEYS_FILE", "/keys"),
            ]),
        )
        .unwrap();
        assert_eq!(keys.client_keys.plain, vec!["a-client-key-of-length"]);
        assert_eq!(
            keys.client_keys.source,
            Some(SecretSource::File("/keys".into())),
            "the list and a source combine"
        );
    }

    #[test]
    fn vault_refs_need_an_address() {
        let no_addr = Config::build(
            FileConfig::default(),
            &env_of(&[("TPG_UPSTREAM_API_KEY_VAULT", "kv/data/app#key")]),
        );
        let expected = if cfg!(feature = "vault") {
            "a secret uses Vault"
        } else {
            "no Vault add-on"
        };
        assert!(
            matches!(&no_addr, Err(ConfigError::Invalid { name: "vault", message }) if message.contains(expected)),
            "{no_addr:?}"
        );
        assert!("kv/data/app".parse::<VaultRef>().is_err(), "the field is required");
        assert!("ftp://x".parse::<VaultAddress>().is_err());
        if !cfg!(feature = "vault") {
            return;
        }
        let cfg = Config::build(
            FileConfig::default(),
            &env_of(&[
                ("TPG_UPSTREAM_API_KEY_VAULT", "/kv/data/app#key"),
                ("TPG_VAULT_ADDR", "unix:///run/vault/agent.sock"),
                ("TPG_API_KEYS_VAULT", "kv/data/app#client_keys"),
            ]),
        )
        .unwrap();
        assert_eq!(
            cfg.upstream_key,
            SecretSource::Vault(VaultRef {
                path: "kv/data/app".into(),
                field: "key".into()
            })
        );
        assert_eq!(
            cfg.vault.unwrap().address,
            VaultAddress::Unix("/run/vault/agent.sock".into())
        );
    }

    #[test]
    fn example_config_parses() {
        let file: FileConfig = toml::from_str(include_str!("../config.example.toml")).unwrap();
        assert_eq!(file.limits.videos_per_day, 20);
    }

    #[test]
    fn rejects_short_keys_and_a_missing_upstream_key() {
        let no_client = Config::build(FileConfig::default(), &env_of(&[("TPG_UPSTREAM_API_KEY", "sk-sp-x")]));
        assert!(
            no_client.unwrap().client_keys.plain.is_empty(),
            "keys may come from the admin UI"
        );
        let short = Config::build(
            FileConfig::default(),
            &env_of(&[("TPG_UPSTREAM_API_KEY", "sk-sp-x"), ("TPG_API_KEYS", "short")]),
        );
        assert!(matches!(short, Err(ConfigError::Invalid { name: "api_keys", .. })));
        let no_upstream = Config::build(
            FileConfig::default(),
            &env_of(&[("TPG_API_KEYS", "a-client-key-of-length")]),
        );
        assert!(matches!(
            no_upstream,
            Err(ConfigError::Invalid {
                name: "upstream key",
                ..
            })
        ));
    }

    #[test]
    fn admin_password_from_env_is_validated() {
        let none = Config::build(FileConfig::default(), &env_of(&[("TPG_UPSTREAM_API_KEY", "sk-sp-x")])).unwrap();
        assert_eq!(none.admin.password, None);
        assert_eq!(
            (none.admin.username.as_str(), none.admin.secure_cookie),
            ("admin", true)
        );

        let plain = Config::build(
            FileConfig::default(),
            &env_of(&[
                ("TPG_UPSTREAM_API_KEY", "sk-sp-x"),
                ("TPG_ADMIN_PASSWORD", "a-long-password"),
                ("TPG_ADMIN_USERNAME", "ops"),
            ]),
        )
        .unwrap();
        assert_eq!(
            plain.admin.password,
            Some(AdminPassword::Plain("a-long-password".into()))
        );
        assert_eq!(plain.admin.username, "ops");

        let short = Config::build(
            FileConfig::default(),
            &env_of(&[("TPG_UPSTREAM_API_KEY", "sk-sp-x"), ("TPG_ADMIN_PASSWORD", "short")]),
        );
        assert!(matches!(
            short,
            Err(ConfigError::Invalid {
                name: "admin password",
                ..
            })
        ));
        let bad_hash = Config::build(
            FileConfig::default(),
            &env_of(&[
                ("TPG_UPSTREAM_API_KEY", "sk-sp-x"),
                ("TPG_ADMIN_PASSWORD_HASH", "plaintext"),
            ]),
        );
        assert!(matches!(
            bad_hash,
            Err(ConfigError::Invalid {
                name: "admin password_hash",
                ..
            })
        ));
    }
}
