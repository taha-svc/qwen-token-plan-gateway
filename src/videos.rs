//! Video task tracking: polls Token Plan, downloads finished videos before their 24-hour links
//! expire, and renders the OpenAI `video` object.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};

use crate::db::{Db, VideoRow, now};
use crate::translate::videos::{TaskState, task_state};
use crate::upstream::{Upstream, paths};

/// Token Plan keeps task ids and result links for about 24 hours.
pub const UPSTREAM_RETENTION_SECS: i64 = 24 * 3600;

pub mod status {
    pub const QUEUED: &str = "queued";
    pub const IN_PROGRESS: &str = "in_progress";
    pub const COMPLETED: &str = "completed";
    pub const FAILED: &str = "failed";
}

#[derive(Clone)]
pub struct VideoService {
    db: Db,
    upstream: Upstream,
    dir: PathBuf,
    refreshing: Arc<Mutex<HashSet<String>>>,
}

/// Marks a video as being refreshed; dropping it releases the mark.
struct RefreshGuard {
    set: Arc<Mutex<HashSet<String>>>,
    id: String,
}

impl Drop for RefreshGuard {
    fn drop(&mut self) {
        self.set.lock().expect("refresh set poisoned").remove(&self.id);
    }
}

impl VideoService {
    pub fn new(db: Db, upstream: Upstream, dir: PathBuf) -> Self {
        Self {
            db,
            upstream,
            dir,
            refreshing: Arc::default(),
        }
    }

    pub fn video_path(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.mp4"))
    }

    pub fn variant_path(&self, id: &str, variant: &str) -> PathBuf {
        match variant {
            "thumbnail" => self.dir.join(format!("{id}.thumbnail.webp")),
            _ => self.dir.join(format!("{id}.spritesheet.jpg")),
        }
    }

    pub fn remove_files(&self, id: &str) {
        for p in [
            self.video_path(id),
            self.variant_path(id, "thumbnail"),
            self.variant_path(id, "spritesheet"),
        ] {
            if let Err(e) = std::fs::remove_file(&p)
                && e.kind() != std::io::ErrorKind::NotFound
            {
                tracing::warn!(path = %p.display(), error = %e, "removing video file failed");
            }
        }
    }

    fn claim(&self, id: &str) -> Option<RefreshGuard> {
        let mut set = self.refreshing.lock().expect("refresh set poisoned");
        set.insert(id.to_owned()).then(|| RefreshGuard {
            set: self.refreshing.clone(),
            id: id.to_owned(),
        })
    }

    /// Brings an in-flight video up to date. Returns the row unchanged when it is already final
    /// or another refresh of it is running (so a video is never downloaded twice).
    pub async fn refresh(&self, row: VideoRow) -> VideoRow {
        if !matches!(row.status.as_str(), status::QUEUED | status::IN_PROGRESS) {
            return row;
        }
        let Some(_guard) = self.claim(&row.id) else { return row };
        let updated = match self
            .upstream
            .get_json(&format!("{}{}", paths::TASKS, row.task_id))
            .await
        {
            Ok(task) => self.apply(row.clone(), &task).await,
            Err(e) => {
                tracing::warn!(video = %row.id, error = %e, "polling video task failed");
                return row;
            }
        };
        if updated != row
            && let Err(e) = self.db.update_video(updated.clone()).await
        {
            tracing::error!(video = %row.id, task_id = %row.task_id, error = %e, "saving video status failed");
        }
        updated
    }

    async fn apply(&self, mut row: VideoRow, task: &Value) -> VideoRow {
        let age = now() - row.created_at;
        match task_state(task) {
            TaskState::Queued => row.status = status::QUEUED.into(),
            TaskState::Running => row.status = status::IN_PROGRESS.into(),
            TaskState::Succeeded => {
                let Some(url) = task.pointer("/output/video_url").and_then(Value::as_str) else {
                    return fail(row, "missing_result", "Token Plan reported success without a video URL");
                };
                match self.upstream.fetch_result_to_file(url, &self.video_path(&row.id)).await {
                    Ok(bytes) => {
                        tracing::info!(video = %row.id, bytes, "video downloaded");
                        row.status = status::COMPLETED.into();
                        row.completed_at = Some(now());
                        row.expires_at = Some(link_expiry(url).unwrap_or(row.created_at + UPSTREAM_RETENTION_SECS));
                        row.upstream_url = Some(url.to_owned());
                    }
                    // Kept in progress so the next poll retries, until the link has surely expired.
                    Err(e) if age < UPSTREAM_RETENTION_SECS => {
                        tracing::warn!(video = %row.id, error = %e, "video download failed; will retry");
                        row.status = status::IN_PROGRESS.into();
                    }
                    Err(e) => return fail(row, "download_failed", &e.to_string()),
                }
            }
            TaskState::Failed => {
                let code = task
                    .pointer("/output/code")
                    .and_then(Value::as_str)
                    .unwrap_or("generation_failed")
                    .to_owned();
                let message = task
                    .pointer("/output/message")
                    .and_then(Value::as_str)
                    .unwrap_or("video generation failed")
                    .to_owned();
                return fail(row, &code, &message);
            }
            TaskState::Unknown if age >= UPSTREAM_RETENTION_SECS => {
                return fail(
                    row,
                    "expired",
                    "Token Plan no longer knows this task (results are kept 24 hours)",
                );
            }
            TaskState::Unknown => {}
        }
        row
    }

    /// Polls every in-flight video forever, so results are cached even if no client asks.
    pub fn spawn_poller(self, every: Duration) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(every);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tick.tick().await;
                match self.db.in_flight().await {
                    Ok(rows) => {
                        for row in rows {
                            self.refresh(row).await;
                        }
                    }
                    Err(e) => tracing::error!(error = %e, "listing in-flight videos failed"),
                }
            }
        })
    }
}

fn fail(mut row: VideoRow, code: &str, message: &str) -> VideoRow {
    row.status = status::FAILED.into();
    row.completed_at = Some(now());
    row.error_code = Some(code.to_owned());
    row.error_message = Some(message.to_owned());
    row
}

/// `Expires=<unix>` from a signed OSS link.
fn link_expiry(url: &str) -> Option<i64> {
    reqwest::Url::parse(url)
        .ok()?
        .query_pairs()
        .find(|(k, _)| k == "Expires")?
        .1
        .parse()
        .ok()
}

/// The OpenAI `video` object. `expires_at` is null: the gateway keeps its copy until deleted.
pub fn to_openai(row: &VideoRow) -> Value {
    let progress = match row.status.as_str() {
        status::COMPLETED => 100,
        status::IN_PROGRESS => 50,
        _ => 0,
    };
    let error = match (&row.error_code, &row.error_message) {
        (Some(code), Some(message)) => json!({ "code": code, "message": message }),
        _ => Value::Null,
    };
    json!({
        "id": row.id,
        "object": "video",
        "model": row.model,
        "status": row.status,
        "progress": progress,
        "created_at": row.created_at,
        "completed_at": row.completed_at,
        "expires_at": Value::Null,
        "error": error,
        "prompt": row.prompt,
        "remixed_from_video_id": row.remixed_from,
        "seconds": row.seconds,
        "size": row.size,
    })
}

pub fn exists(p: &Path) -> bool {
    p.metadata().map(|m| m.len() > 0).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_expiry_from_signed_link() {
        assert_eq!(
            link_expiry("http://x.aliyuncs.com/v.mp4?Expires=1798323482&Signature=a"),
            Some(1798323482)
        );
        assert_eq!(link_expiry("http://x/v.mp4"), None);
    }
}
