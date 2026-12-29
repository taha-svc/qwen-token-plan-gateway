//! SQLite state in the data dir: the video ledger and per-key usage events.
//!
//! Token Plan can neither list nor cancel video tasks, and an accepted task is billed, so the
//! ledger is the only record of what was submitted. Rows are written before the create call
//! returns to the client.

use std::path::Path;
use std::sync::{Arc, Mutex};

use rusqlite::{Connection, OptionalExtension, params};

#[derive(Debug, thiserror::Error)]
#[error("database: {0}")]
pub struct DbError(String);

impl From<rusqlite::Error> for DbError {
    fn from(e: rusqlite::Error) -> Self {
        Self(e.to_string())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct VideoRow {
    pub id: String,
    pub key_label: String,
    pub task_id: String,
    /// The model name the client asked for (alias or Qwen id).
    pub model: String,
    pub upstream_model: String,
    pub prompt: String,
    pub size: String,
    pub seconds: String,
    pub status: String,
    pub created_at: i64,
    pub completed_at: Option<i64>,
    /// When the upstream result link stops working (remix needs it).
    pub expires_at: Option<i64>,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
    pub remixed_from: Option<String>,
    pub upstream_url: Option<String>,
}

#[derive(Clone)]
pub struct Db(Arc<Mutex<Connection>>);

const SCHEMA: &str = "
PRAGMA journal_mode = WAL;
CREATE TABLE IF NOT EXISTS videos (
    id TEXT PRIMARY KEY,
    key_label TEXT NOT NULL,
    task_id TEXT NOT NULL,
    model TEXT NOT NULL,
    upstream_model TEXT NOT NULL,
    prompt TEXT NOT NULL,
    size TEXT NOT NULL,
    seconds TEXT NOT NULL,
    status TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    completed_at INTEGER,
    expires_at INTEGER,
    error_code TEXT,
    error_message TEXT,
    remixed_from TEXT,
    upstream_url TEXT,
    deleted INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS videos_key_created ON videos (key_label, created_at);
CREATE TABLE IF NOT EXISTS usage (
    key_label TEXT NOT NULL,
    kind TEXT NOT NULL,
    units REAL NOT NULL,
    at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS usage_key_kind_at ON usage (key_label, kind, at);
";

pub(crate) const VIDEO_COLUMNS: &str = "id, key_label, task_id, model, upstream_model, prompt, size, seconds, status, created_at, \
                       completed_at, expires_at, error_code, error_message, remixed_from, upstream_url";

pub(crate) fn video_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<VideoRow> {
    Ok(VideoRow {
        id: r.get(0)?,
        key_label: r.get(1)?,
        task_id: r.get(2)?,
        model: r.get(3)?,
        upstream_model: r.get(4)?,
        prompt: r.get(5)?,
        size: r.get(6)?,
        seconds: r.get(7)?,
        status: r.get(8)?,
        created_at: r.get(9)?,
        completed_at: r.get(10)?,
        expires_at: r.get(11)?,
        error_code: r.get(12)?,
        error_message: r.get(13)?,
        remixed_from: r.get(14)?,
        upstream_url: r.get(15)?,
    })
}

pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

impl Db {
    pub fn open(path: &Path) -> Result<Self, DbError> {
        let conn = Connection::open(path)?;
        conn.execute_batch(SCHEMA)?;
        conn.execute_batch(crate::admin::store::SCHEMA)?;
        Ok(Self(Arc::new(Mutex::new(conn))))
    }

    /// Runs a query on the blocking pool; SQLite calls are short but synchronous.
    pub(crate) async fn with<T: Send + 'static>(
        &self,
        f: impl FnOnce(&Connection) -> rusqlite::Result<T> + Send + 'static,
    ) -> Result<T, DbError> {
        let db = self.0.clone();
        tokio::task::spawn_blocking(move || f(&db.lock().expect("db lock poisoned")))
            .await
            .map_err(|e| DbError(e.to_string()))?
            .map_err(DbError::from)
    }

    pub async fn insert_video(&self, v: VideoRow) -> Result<(), DbError> {
        self.with(move |c| {
            c.execute(
                &format!(
                    "INSERT INTO videos ({VIDEO_COLUMNS}) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16)"
                ),
                params![
                    v.id,
                    v.key_label,
                    v.task_id,
                    v.model,
                    v.upstream_model,
                    v.prompt,
                    v.size,
                    v.seconds,
                    v.status,
                    v.created_at,
                    v.completed_at,
                    v.expires_at,
                    v.error_code,
                    v.error_message,
                    v.remixed_from,
                    v.upstream_url
                ],
            )
            .map(|_| ())
        })
        .await
    }

    pub async fn update_video(&self, v: VideoRow) -> Result<(), DbError> {
        self.with(move |c| {
            c.execute(
                "UPDATE videos SET status=?2, completed_at=?3, expires_at=?4, error_code=?5, error_message=?6, upstream_url=?7 WHERE id=?1",
                params![v.id, v.status, v.completed_at, v.expires_at, v.error_code, v.error_message, v.upstream_url],
            )
            .map(|_| ())
        })
        .await
    }

    /// A video owned by `key`, unless deleted. Other keys' videos are invisible.
    pub async fn video(&self, id: &str, key: &str) -> Result<Option<VideoRow>, DbError> {
        let (id, key) = (id.to_owned(), key.to_owned());
        self.with(move |c| {
            c.query_row(
                &format!("SELECT {VIDEO_COLUMNS} FROM videos WHERE id=?1 AND key_label=?2 AND deleted=0"),
                params![id, key],
                video_row,
            )
            .optional()
        })
        .await
    }

    pub async fn list_videos(
        &self,
        key: &str,
        after: Option<String>,
        limit: u32,
        ascending: bool,
    ) -> Result<Vec<VideoRow>, DbError> {
        let key = key.to_owned();
        self.with(move |c| {
            let (cmp, order) = if ascending { (">", "ASC") } else { ("<", "DESC") };
            let sql = format!(
                "SELECT {VIDEO_COLUMNS} FROM videos WHERE key_label=?1 AND deleted=0 AND \
                 (?2 IS NULL OR (created_at, id) {cmp} (SELECT created_at, id FROM videos WHERE id=?2)) \
                 ORDER BY created_at {order}, id {order} LIMIT ?3"
            );
            let mut stmt = c.prepare(&sql)?;
            stmt.query_map(params![key, after, limit], video_row)?.collect()
        })
        .await
    }

    /// Videos still being generated, across all keys (the poller's work list). Deleted videos
    /// are skipped: their task cannot be cancelled upstream, but nobody will download it.
    pub async fn in_flight(&self) -> Result<Vec<VideoRow>, DbError> {
        self.with(|c| {
            let mut stmt = c.prepare(&format!(
                "SELECT {VIDEO_COLUMNS} FROM videos WHERE status IN ('queued','in_progress') AND deleted=0 ORDER BY created_at"
            ))?;
            stmt.query_map([], video_row)?.collect()
        })
        .await
    }

    pub async fn mark_deleted(&self, id: &str) -> Result<(), DbError> {
        let id = id.to_owned();
        self.with(move |c| {
            c.execute("UPDATE videos SET deleted=1 WHERE id=?1", params![id])
                .map(|_| ())
        })
        .await
    }

    pub async fn record_usage(&self, key: &str, kind: &'static str, units: f64) -> Result<(), DbError> {
        let key = key.to_owned();
        self.with(move |c| {
            c.execute(
                "INSERT INTO usage (key_label, kind, units, at) VALUES (?1,?2,?3,?4)",
                params![key, kind, units, now()],
            )
            .map(|_| ())
        })
        .await
    }

    /// Units of `kind` used by `key` since `since` (unix seconds).
    pub async fn usage_since(&self, key: &str, kind: &'static str, since: i64) -> Result<f64, DbError> {
        let key = key.to_owned();
        self.with(move |c| {
            c.query_row(
                "SELECT COALESCE(SUM(units), 0) FROM usage WHERE key_label=?1 AND kind=?2 AND at>=?3",
                params![key, kind, since],
                |r| r.get(0),
            )
        })
        .await
    }

    /// `(kind, requests, units)` per kind for `key` since `since`.
    pub async fn usage_summary(&self, key: &str, since: i64) -> Result<Vec<(String, i64, f64)>, DbError> {
        let key = key.to_owned();
        self.with(move |c| {
            let mut stmt = c.prepare(
                "SELECT kind, COUNT(*), SUM(units) FROM usage WHERE key_label=?1 AND at>=?2 GROUP BY kind ORDER BY kind",
            )?;
            stmt.query_map(params![key, since], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect()
        })
        .await
    }
}
