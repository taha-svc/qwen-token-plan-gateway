//! Secrets held in memory only: the upstream Token Plan key and (optionally) extra client keys.
//!
//! Built-in sources are a value, a file and a command; Vault/OpenBao is an add-on (the `vault`
//! Cargo feature, on by default). Every source but a plain value is read again periodically,
//! so a rotation needs no restart; a failed refresh keeps the last good value.

#[cfg(feature = "vault")]
mod vault;

use std::process::Stdio;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use crate::config::{Config, SecretSource};

#[derive(Debug, thiserror::Error)]
pub enum SecretError {
    #[error("reading {path}: {source}")]
    File { path: String, source: std::io::Error },
    #[error("running `{command}`: {message}")]
    Command { command: String, message: String },
    #[error("Vault/OpenBao: {0}")]
    Vault(String),
    #[error("{0} is empty")]
    Empty(String),
}

const COMMAND_TIMEOUT: Duration = Duration::from_secs(15);

/// Resolves secret sources; holds the Vault client when the add-on is configured.
#[derive(Clone)]
pub struct Secrets {
    #[cfg(feature = "vault")]
    vault: Option<vault::Client>,
}

impl Secrets {
    pub fn new(cfg: &Config) -> Self {
        #[cfg(feature = "vault")]
        {
            Self {
                vault: cfg.vault.as_ref().map(vault::Client::new),
            }
        }
        #[cfg(not(feature = "vault"))]
        {
            let _ = cfg;
            Self {}
        }
    }

    /// The source's current value, trimmed of surrounding whitespace.
    pub async fn resolve(&self, source: &SecretSource) -> Result<String, SecretError> {
        let value = match source {
            SecretSource::Value(v) => v.clone(),
            SecretSource::File(path) => read_file(path).await?,
            SecretSource::Command(argv) => run(argv).await?,
            SecretSource::Vault(r) => {
                #[cfg(feature = "vault")]
                {
                    let client = self
                        .vault
                        .as_ref()
                        .ok_or_else(|| SecretError::Vault("no address configured (TPG_VAULT_ADDR)".into()))?;
                    client.read(r, self).await?
                }
                #[cfg(not(feature = "vault"))]
                {
                    let _ = r;
                    return Err(SecretError::Vault("this build has no Vault add-on".into()));
                }
            }
        };
        let value = value.trim().to_owned();
        if value.is_empty() {
            return Err(SecretError::Empty(describe(source)));
        }
        Ok(value)
    }

    /// Re-reads `source` every `every`, calling `apply` only when the value changed. A plain
    /// value never changes, so it gets no refresher.
    pub fn spawn_refresher(
        &self,
        source: SecretSource,
        every: Duration,
        initial: String,
        apply: impl Fn(String) + Send + 'static,
    ) -> Option<tokio::task::JoinHandle<()>> {
        if matches!(source, SecretSource::Value(_)) {
            return None;
        }
        let secrets = self.clone();
        Some(tokio::spawn(async move {
            let mut last = initial;
            let mut tick = tokio::time::interval(every);
            tick.tick().await;
            loop {
                tick.tick().await;
                match secrets.resolve(&source).await {
                    Ok(v) if v != last => {
                        tracing::info!(source = %describe(&source), "secret rotated");
                        apply(v.clone());
                        last = v;
                    }
                    Ok(_) => {}
                    Err(e) => tracing::warn!(error = %e, "secret refresh failed; keeping the last value"),
                }
            }
        }))
    }
}

/// Where a secret comes from, for logs and the admin overview. Never includes the value.
pub fn describe(source: &SecretSource) -> String {
    match source {
        SecretSource::Value(_) => "configuration or environment".into(),
        SecretSource::File(p) => format!("file {}", p.display()),
        SecretSource::Command(argv) => format!("command `{}`", argv.first().map(String::as_str).unwrap_or("")),
        SecretSource::Vault(r) => format!("Vault/OpenBao {}#{}", r.path, r.field),
    }
}

async fn read_file(path: &std::path::Path) -> Result<String, SecretError> {
    tokio::fs::read_to_string(path)
        .await
        .map_err(|source| SecretError::File {
            path: path.display().to_string(),
            source,
        })
}

async fn run(argv: &[String]) -> Result<String, SecretError> {
    let command = argv.first().cloned().unwrap_or_default();
    let fail = |message: String| SecretError::Command {
        command: command.clone(),
        message,
    };
    let child = tokio::process::Command::new(&argv[0])
        .args(&argv[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .output();
    let out = tokio::time::timeout(COMMAND_TIMEOUT, child)
        .await
        .map_err(|_| fail(format!("timed out after {} s", COMMAND_TIMEOUT.as_secs())))?
        .map_err(|e| fail(e.to_string()))?;
    if !out.status.success() {
        // stderr only: stdout may hold a partial secret.
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(fail(format!(
            "{}: {}",
            out.status,
            stderr.lines().last().unwrap_or("").trim()
        )));
    }
    String::from_utf8(out.stdout).map_err(|_| fail("output is not UTF-8".into()))
}

/// A secret value that can be swapped atomically by a refresher.
#[derive(Clone)]
pub struct SecretCell(Arc<RwLock<Arc<str>>>);

impl SecretCell {
    pub fn new(value: String) -> Self {
        Self(Arc::new(RwLock::new(value.into())))
    }

    pub fn get(&self) -> Arc<str> {
        self.0.read().expect("secret lock poisoned").clone()
    }

    fn set(&self, value: String) {
        *self.0.write().expect("secret lock poisoned") = value.into();
    }
}

/// Builds the upstream key cell and its refresher. Startup fails if the key is unavailable.
pub async fn upstream_key(
    secrets: &Secrets,
    source: &SecretSource,
    refresh: Duration,
) -> Result<SecretCell, SecretError> {
    let value = secrets.resolve(source).await?;
    let cell = SecretCell::new(value.clone());
    let target = cell.clone();
    secrets.spawn_refresher(source.clone(), refresh, value, move |v| target.set(v));
    Ok(cell)
}

/// Splits a client-keys secret: comma- or newline-separated, blanks and `#` comments ignored.
pub fn split_keys(value: &str) -> impl Iterator<Item = &str> {
    value
        .lines()
        .map(|l| l.split('#').next().unwrap_or(""))
        .flat_map(|l| l.split(','))
        .map(str::trim)
        .filter(|k| !k.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    fn secrets() -> Secrets {
        Secrets::new(&Config::from_toml("[upstream]\napi_key = \"x\"").unwrap())
    }

    #[tokio::test]
    async fn reads_values_files_and_commands() {
        let s = secrets();
        assert_eq!(s.resolve(&SecretSource::Value(" v ".into())).await.unwrap(), "v");
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("key");
        std::fs::write(&path, "from-file\n").unwrap();
        assert_eq!(s.resolve(&SecretSource::File(path.clone())).await.unwrap(), "from-file");
        let echo = SecretSource::Command(vec!["echo".into(), "from-command".into()]);
        assert_eq!(s.resolve(&echo).await.unwrap(), "from-command");

        let missing = s
            .resolve(&SecretSource::File(dir.path().join("nope")))
            .await
            .unwrap_err();
        assert!(matches!(missing, SecretError::File { .. }));
        let failing = SecretSource::Command(vec![
            "sh".into(),
            "-c".into(),
            "echo secret; echo boom >&2; exit 3".into(),
        ]);
        let err = s.resolve(&failing).await.unwrap_err().to_string();
        assert!(
            err.contains("boom") && !err.contains("secret"),
            "stderr only, never stdout: {err}"
        );
        std::fs::write(&path, "  \n").unwrap();
        assert!(matches!(
            s.resolve(&SecretSource::File(path)).await,
            Err(SecretError::Empty(_))
        ));
    }

    #[tokio::test]
    async fn file_sources_rotate() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("key");
        std::fs::write(&path, "one").unwrap();
        let cell = upstream_key(&secrets(), &SecretSource::File(path.clone()), Duration::from_millis(50))
            .await
            .unwrap();
        assert_eq!(&*cell.get(), "one");
        std::fs::write(&path, "two").unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(&*cell.get(), "two");
        std::fs::remove_file(&path).unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(&*cell.get(), "two", "a failed refresh keeps the last value");
    }

    #[test]
    fn splits_key_lists() {
        let keys: Vec<&str> = split_keys("a-key-1, a-key-2\n# a comment\n\na-key-3 # trailing\n").collect();
        assert_eq!(keys, ["a-key-1", "a-key-2", "a-key-3"]);
    }
}
