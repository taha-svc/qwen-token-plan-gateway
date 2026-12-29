//! SQLite tables behind the admin UI: the admin account, its sessions, one-time setup tokens
//! and the client keys created in the UI. Secrets are stored only as SHA-256 digests (tokens,
//! keys) or argon2 hashes (the password).

use rusqlite::{OptionalExtension, params};

use crate::db::{Db, DbError, VideoRow, now};

pub(crate) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS admin_account (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    username TEXT NOT NULL,
    password_hash TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS admin_sessions (
    token_sha256 TEXT PRIMARY KEY,
    csrf TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS admin_setup_tokens (
    token_sha256 TEXT PRIMARY KEY,
    expires_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS api_keys (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    sha256 TEXT NOT NULL UNIQUE,
    created_at INTEGER NOT NULL,
    revoked_at INTEGER
);
";

/// A setup token is valid this long after it is issued.
pub const SETUP_TOKEN_TTL_SECS: i64 = 3600;

#[derive(Debug, Clone, PartialEq)]
pub struct Account {
    pub username: String,
    pub password_hash: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Session {
    pub token_sha256: String,
    pub csrf: String,
    pub expires_at: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ManagedKey {
    pub id: String,
    pub name: String,
    pub sha256: String,
    pub created_at: i64,
    pub revoked_at: Option<i64>,
}

/// One usage bucket: a key's units of one kind on one UTC day.
#[derive(Debug, Clone, PartialEq)]
pub struct UsageDay {
    pub day: i64,
    pub key_label: String,
    pub kind: String,
    pub requests: i64,
    pub units: f64,
}

fn managed_key(r: &rusqlite::Row<'_>) -> rusqlite::Result<ManagedKey> {
    Ok(ManagedKey {
        id: r.get(0)?,
        name: r.get(1)?,
        sha256: r.get(2)?,
        created_at: r.get(3)?,
        revoked_at: r.get(4)?,
    })
}

impl Db {
    pub async fn admin_account(&self) -> Result<Option<Account>, DbError> {
        self.with(|c| {
            c.query_row(
                "SELECT username, password_hash FROM admin_account WHERE id = 1",
                [],
                |r| {
                    Ok(Account {
                        username: r.get(0)?,
                        password_hash: r.get(1)?,
                    })
                },
            )
            .optional()
        })
        .await
    }

    /// Creates the account and consumes the setup token in one transaction. Returns false
    /// (changing nothing) when the token is unknown or expired, or an account already exists.
    pub async fn create_admin_account(&self, token_sha256: &str, account: Account) -> Result<bool, DbError> {
        let token = token_sha256.to_owned();
        self.with(move |c| {
            let tx = c.unchecked_transaction()?;
            let exists: i64 = tx.query_row("SELECT COUNT(*) FROM admin_account", [], |r| r.get(0))?;
            let valid: i64 = tx.query_row(
                "SELECT COUNT(*) FROM admin_setup_tokens WHERE token_sha256 = ?1 AND expires_at > ?2",
                params![token, now()],
                |r| r.get(0),
            )?;
            if exists > 0 || valid == 0 {
                return Ok(false);
            }
            tx.execute(
                "INSERT INTO admin_account (id, username, password_hash, created_at, updated_at) VALUES (1, ?1, ?2, ?3, ?3)",
                params![account.username, account.password_hash, now()],
            )?;
            tx.execute("DELETE FROM admin_setup_tokens", [])?;
            tx.commit()?;
            Ok(true)
        })
        .await
    }

    pub async fn set_admin_password(&self, password_hash: String) -> Result<(), DbError> {
        self.with(move |c| {
            c.execute(
                "UPDATE admin_account SET password_hash = ?1, updated_at = ?2 WHERE id = 1",
                params![password_hash, now()],
            )
            .map(|_| ())
        })
        .await
    }

    /// Deletes the account and every session, so the next visit runs setup again.
    pub async fn reset_admin(&self) -> Result<(), DbError> {
        self.with(|c| c.execute_batch("DELETE FROM admin_account; DELETE FROM admin_sessions;"))
            .await
    }

    pub async fn add_setup_token(&self, token_sha256: String) -> Result<(), DbError> {
        self.with(move |c| {
            c.execute("DELETE FROM admin_setup_tokens WHERE expires_at <= ?1", params![now()])?;
            c.execute(
                "INSERT INTO admin_setup_tokens (token_sha256, expires_at) VALUES (?1, ?2)",
                params![token_sha256, now() + SETUP_TOKEN_TTL_SECS],
            )
            .map(|_| ())
        })
        .await
    }

    pub async fn create_session(&self, session: Session) -> Result<(), DbError> {
        self.with(move |c| {
            c.execute("DELETE FROM admin_sessions WHERE expires_at <= ?1", params![now()])?;
            c.execute(
                "INSERT INTO admin_sessions (token_sha256, csrf, created_at, expires_at) VALUES (?1, ?2, ?3, ?4)",
                params![session.token_sha256, session.csrf, now(), session.expires_at],
            )
            .map(|_| ())
        })
        .await
    }

    pub async fn session(&self, token_sha256: &str) -> Result<Option<Session>, DbError> {
        let token = token_sha256.to_owned();
        self.with(move |c| {
            c.query_row(
                "SELECT token_sha256, csrf, expires_at FROM admin_sessions WHERE token_sha256 = ?1 AND expires_at > ?2",
                params![token, now()],
                |r| {
                    Ok(Session {
                        token_sha256: r.get(0)?,
                        csrf: r.get(1)?,
                        expires_at: r.get(2)?,
                    })
                },
            )
            .optional()
        })
        .await
    }

    pub async fn delete_session(&self, token_sha256: &str) -> Result<(), DbError> {
        let token = token_sha256.to_owned();
        self.with(move |c| {
            c.execute("DELETE FROM admin_sessions WHERE token_sha256 = ?1", params![token])
                .map(|_| ())
        })
        .await
    }

    /// Signs out every session except `keep` (after a password change).
    pub async fn delete_other_sessions(&self, keep: &str) -> Result<(), DbError> {
        let keep = keep.to_owned();
        self.with(move |c| {
            c.execute("DELETE FROM admin_sessions WHERE token_sha256 != ?1", params![keep])
                .map(|_| ())
        })
        .await
    }

    pub async fn insert_managed_key(&self, key: ManagedKey) -> Result<(), DbError> {
        self.with(move |c| {
            c.execute(
                "INSERT INTO api_keys (id, name, sha256, created_at, revoked_at) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![key.id, key.name, key.sha256, key.created_at, key.revoked_at],
            )
            .map(|_| ())
        })
        .await
    }

    pub async fn managed_keys(&self) -> Result<Vec<ManagedKey>, DbError> {
        self.with(|c| {
            let mut stmt = c.prepare(
                "SELECT id, name, sha256, created_at, revoked_at FROM api_keys ORDER BY revoked_at IS NOT NULL, created_at DESC",
            )?;
            stmt.query_map([], managed_key)?.collect()
        })
        .await
    }

    /// Renames or revokes a key; returns whether it existed.
    pub async fn rename_managed_key(&self, id: &str, name: String) -> Result<bool, DbError> {
        let id = id.to_owned();
        self.with(move |c| {
            c.execute("UPDATE api_keys SET name = ?2 WHERE id = ?1", params![id, name])
                .map(|n| n > 0)
        })
        .await
    }

    pub async fn revoke_managed_key(&self, id: &str) -> Result<bool, DbError> {
        let id = id.to_owned();
        self.with(move |c| {
            c.execute(
                "UPDATE api_keys SET revoked_at = ?2 WHERE id = ?1 AND revoked_at IS NULL",
                params![id, now()],
            )
            .map(|n| n > 0)
        })
        .await
    }

    /// Usage per UTC day, key and kind since `since`.
    pub async fn usage_by_day(&self, since: i64) -> Result<Vec<UsageDay>, DbError> {
        self.with(move |c| {
            let mut stmt = c.prepare(
                "SELECT (at / 86400) * 86400 AS day, key_label, kind, COUNT(*), SUM(units) FROM usage \
                 WHERE at >= ?1 GROUP BY day, key_label, kind ORDER BY day DESC, key_label, kind",
            )?;
            stmt.query_map(params![since], |r| {
                Ok(UsageDay {
                    day: r.get(0)?,
                    key_label: r.get(1)?,
                    kind: r.get(2)?,
                    requests: r.get(3)?,
                    units: r.get(4)?,
                })
            })?
            .collect()
        })
        .await
    }

    /// The video ledger across every key, newest first.
    pub async fn all_videos(&self, status: Option<String>, limit: u32) -> Result<Vec<VideoRow>, DbError> {
        self.with(move |c| {
            let sql = format!(
                "SELECT {} FROM videos WHERE deleted = 0 AND (?1 IS NULL OR status = ?1) ORDER BY created_at DESC LIMIT ?2",
                crate::db::VIDEO_COLUMNS
            );
            let mut stmt = c.prepare(&sql)?;
            stmt.query_map(params![status, limit], crate::db::video_row)?.collect()
        })
        .await
    }

    /// A video by id regardless of its key, unless deleted.
    pub async fn any_video(&self, id: &str) -> Result<Option<VideoRow>, DbError> {
        let id = id.to_owned();
        self.with(move |c| {
            c.query_row(
                &format!(
                    "SELECT {} FROM videos WHERE id = ?1 AND deleted = 0",
                    crate::db::VIDEO_COLUMNS
                ),
                params![id],
                crate::db::video_row,
            )
            .optional()
        })
        .await
    }
}
