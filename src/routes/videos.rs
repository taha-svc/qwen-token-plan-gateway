//! The OpenAI Videos API over Token Plan's async video tasks.

use axum::Json;
use axum::body::Body;
use axum::extract::{Extension, FromRequest, Multipart, Path, Query, Request, State};
use axum::http::header;
use axum::response::{IntoResponse, Response};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::{is_multipart, json_body, read_form};
use crate::auth::KeyLabel;
use crate::db::{VideoRow, now};
use crate::error::ApiError;
use crate::models::{Family, video_spec};
use crate::state::{AppState, kind};
use crate::translate::videos::{self as tv, Derive, NATIVE_KEYS, VideoRequest};
use crate::upstream::{UpstreamError, paths};
use crate::videos::{exists, status, to_openai};

const DEFAULT_MODEL: &str = "sora-2";

pub async fn create(
    State(state): State<AppState>,
    Extension(key): Extension<KeyLabel>,
    req: Request,
) -> Result<Response, ApiError> {
    let (model, video) = if is_multipart(req.headers()) {
        let form = Multipart::from_request(req, &state)
            .await
            .map_err(|e| ApiError::invalid(e.to_string()))?;
        from_form(read_form(form).await?)?
    } else {
        let body = axum::body::to_bytes(req.into_body(), super::BODY_LIMIT)
            .await
            .map_err(|e| ApiError::invalid(e.to_string()))?;
        from_json(&json_body(&body)?)?
    };
    let model = model.unwrap_or_else(|| DEFAULT_MODEL.to_owned());
    let upstream_model = state.resolver.resolve(&model, Family::Video)?;
    let spec = video_spec(&upstream_model).ok_or_else(|| {
        ApiError::invalid_param(
            "model",
            format!("{upstream_model} is not supported for video generation"),
        )
    })?;
    let task = tv::create_body(&video, &upstream_model, &spec)?;
    state
        .check_cap(&key, kind::VIDEOS, state.cfg.limits.videos_per_day, 1)
        .await?;

    let row = VideoRow {
        model,
        upstream_model,
        prompt: video.prompt.unwrap_or_default(),
        size: task.size,
        seconds: task.seconds,
        ..queued(&key)
    };
    let row = submit(&state, &key, task.body, row).await?;
    Ok(Json(to_openai(&row)).into_response())
}

/// A new ledger row; `submit` fills in the ids.
fn queued(key: &KeyLabel) -> VideoRow {
    VideoRow {
        id: String::new(),
        key_label: key.0.clone(),
        task_id: String::new(),
        model: String::new(),
        upstream_model: String::new(),
        prompt: String::new(),
        size: String::new(),
        seconds: String::new(),
        status: status::QUEUED.into(),
        created_at: now(),
        completed_at: None,
        expires_at: None,
        error_code: None,
        error_message: None,
        remixed_from: None,
        upstream_url: None,
    }
}

/// Submits a billed task and records it. The ledger row is written before the client hears back
/// because an accepted task can't be listed or cancelled upstream.
async fn submit(state: &AppState, key: &KeyLabel, body: Value, mut row: VideoRow) -> Result<VideoRow, ApiError> {
    let resp = state
        .upstream
        .post_json(paths::VIDEO, &body, &[("X-DashScope-Async", "enable")])
        .await?;
    let task_id = resp
        .pointer("/output/task_id")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::from(UpstreamError::Decode("video submit returned no task_id".into())))?;
    row.id = format!("video_{}", uuid::Uuid::now_v7().simple());
    row.task_id = task_id.to_owned();
    tracing::info!(video = %row.id, task_id, model = %row.upstream_model, key = %key.0, "video task submitted");
    state.record(key, kind::VIDEOS, 1.0).await;
    state.db.insert_video(row.clone()).await.map_err(|e| {
        tracing::error!(task_id, error = %e, "video task accepted (and billed) but not recorded");
        ApiError::internal(format!(
            "video task {task_id} was accepted but could not be recorded: {e}"
        ))
    })?;
    Ok(row)
}

fn from_json(req: &Value) -> Result<(Option<String>, VideoRequest), ApiError> {
    let s = |k: &str| req.get(k).and_then(Value::as_str).map(String::from);
    let first_frame = match req.get("input_reference") {
        None | Some(Value::Null) => None,
        Some(Value::String(u)) => Some(u.clone()),
        Some(r) => Some(
            r.get("image_url")
                .and_then(Value::as_str)
                .map(String::from)
                .ok_or_else(|| {
                    ApiError::unsupported("input_reference", "give 'image_url' (file IDs are not supported)")
                })?,
        ),
    };
    let native: Map<String, Value> = NATIVE_KEYS
        .iter()
        .filter_map(|k| req.get(*k).map(|v| (k.to_string(), v.clone())))
        .collect();
    let seconds = match req.get("seconds") {
        Some(Value::Number(n)) => Some(n.to_string()),
        _ => s("seconds"),
    };
    Ok((
        s("model"),
        VideoRequest {
            prompt: s("prompt"),
            seconds,
            size: s("size"),
            first_frame,
            native,
        },
    ))
}

fn from_form(fields: Vec<super::FormField>) -> Result<(Option<String>, VideoRequest), ApiError> {
    let mut model = None;
    let mut v = VideoRequest::default();
    for f in fields {
        match f.name.as_str() {
            "model" => model = Some(f.text()?),
            "prompt" => v.prompt = Some(f.text()?),
            "seconds" => v.seconds = Some(f.text()?),
            "size" => v.size = Some(f.text()?),
            "input_reference" if f.file_name.is_some() => {
                let mime = f.content_type.clone().unwrap_or_else(|| "image/png".into());
                v.first_frame = Some(format!("data:{mime};base64,{}", B64.encode(&f.data)));
            }
            "input_reference" | "input_reference[image_url]" => v.first_frame = Some(f.text()?),
            name if NATIVE_KEYS.contains(&name) => {
                let text = f.text()?;
                let value = serde_json::from_str(&text).unwrap_or(Value::String(text));
                v.native.insert(name.to_owned(), value);
            }
            other => return Err(ApiError::invalid_param(other, format!("unknown parameter {other:?}"))),
        }
    }
    Ok((model, v))
}

async fn owned(state: &AppState, key: &KeyLabel, id: &str) -> Result<VideoRow, ApiError> {
    state
        .db
        .video(id, &key.0)
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?
        .ok_or_else(|| ApiError::not_found(format!("no video {id:?}")))
}

pub async fn retrieve(
    State(state): State<AppState>,
    Extension(key): Extension<KeyLabel>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let row = state.videos.refresh(owned(&state, &key, &id).await?).await;
    Ok(Json(to_openai(&row)).into_response())
}

#[derive(Deserialize)]
pub struct ListQuery {
    after: Option<String>,
    limit: Option<u32>,
    order: Option<String>,
}

pub async fn list(
    State(state): State<AppState>,
    Extension(key): Extension<KeyLabel>,
    Query(q): Query<ListQuery>,
) -> Result<Response, ApiError> {
    let limit = q.limit.unwrap_or(20).clamp(1, 100);
    let ascending = match q.order.as_deref() {
        None | Some("desc") => false,
        Some("asc") => true,
        Some(_) => return Err(ApiError::invalid_param("order", "'order' must be 'asc' or 'desc'")),
    };
    let mut rows = state
        .db
        .list_videos(&key.0, q.after, limit + 1, ascending)
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?;
    let has_more = rows.len() > limit as usize;
    rows.truncate(limit as usize);
    let data: Vec<Value> = rows.iter().map(to_openai).collect();
    Ok(Json(json!({
        "object": "list",
        "data": data,
        "first_id": rows.first().map(|r| r.id.clone()),
        "last_id": rows.last().map(|r| r.id.clone()),
        "has_more": has_more,
    }))
    .into_response())
}

/// Deletes the gateway's copy. A task still running upstream can't be cancelled (and is billed);
/// the poller simply stops tracking it.
pub async fn delete(
    State(state): State<AppState>,
    Extension(key): Extension<KeyLabel>,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let row = owned(&state, &key, &id).await?;
    state
        .db
        .mark_deleted(&row.id)
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?;
    state.videos.remove_files(&row.id);
    Ok(Json(json!({ "id": row.id, "object": "video.deleted", "deleted": true })).into_response())
}

#[derive(Deserialize)]
pub struct ContentQuery {
    variant: Option<String>,
}

pub async fn content(
    State(state): State<AppState>,
    Extension(key): Extension<KeyLabel>,
    Path(id): Path<String>,
    Query(q): Query<ContentQuery>,
) -> Result<Response, ApiError> {
    let row = state.videos.refresh(owned(&state, &key, &id).await?).await;
    if row.status != status::COMPLETED {
        return Err(ApiError::invalid(format!(
            "video {id} is {}; content is available once it is completed",
            row.status
        ))
        .with_code("video_not_ready"));
    }
    let video = state.videos.video_path(&row.id);
    let variant = q.variant.as_deref().unwrap_or("video");
    let (path, content_type) = match variant {
        "video" => (video.clone(), "video/mp4"),
        "thumbnail" | "spritesheet" => {
            let p = state.videos.variant_path(&row.id, variant);
            if !exists(&p) {
                let made = if variant == "thumbnail" {
                    state.media.thumbnail(&video, &p).await
                } else {
                    let seconds = state.media.duration(&video).await.unwrap_or(5.0);
                    state.media.spritesheet(&video, seconds, &p).await
                };
                made.map_err(|e| ApiError::internal(format!("rendering {variant} failed: {e}")))?;
            }
            (
                p,
                if variant == "thumbnail" {
                    "image/webp"
                } else {
                    "image/jpeg"
                },
            )
        }
        other => return Err(ApiError::invalid_param("variant", format!("unknown variant {other:?}"))),
    };
    let file = tokio::fs::File::open(&path)
        .await
        .map_err(|e| ApiError::internal(format!("opening {}: {e}", path.display())))?;
    let len = file.metadata().await.map(|m| m.len()).unwrap_or(0);
    let body = Body::from_stream(file_stream(file));
    Ok((
        [
            (header::CONTENT_TYPE, content_type.to_owned()),
            (header::CONTENT_LENGTH, len.to_string()),
        ],
        body,
    )
        .into_response())
}

/// Streams a file in 64 KiB chunks without loading it into memory.
pub(crate) fn file_stream(
    mut file: tokio::fs::File,
) -> impl futures_util::Stream<Item = std::io::Result<bytes::Bytes>> {
    use tokio::io::AsyncReadExt;
    async_stream::try_stream! {
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let n = file.read(&mut buf).await?;
            if n == 0 { break; }
            yield bytes::Bytes::copy_from_slice(&buf[..n]);
        }
    }
}

/// `POST /v1/videos/{id}/remix`: an edit of one of this key's completed videos.
pub async fn remix(
    State(state): State<AppState>,
    Extension(key): Extension<KeyLabel>,
    Path(id): Path<String>,
    body: bytes::Bytes,
) -> Result<Response, ApiError> {
    let req = json_body(&body)?;
    let prompt = req.get("prompt").and_then(Value::as_str).unwrap_or_default().to_owned();
    derive(&state, &key, &id, &prompt, Derive::Edit).await
}

/// `POST /v1/videos/edits` and `/v1/videos/extensions` (multipart, as the SDK sends them, or
/// JSON). The source must be a video made through this gateway (`video[id]`): Token Plan needs a
/// URL it can fetch, and uploaded clips have none.
pub async fn edits(
    State(state): State<AppState>,
    Extension(key): Extension<KeyLabel>,
    req: Request,
) -> Result<Response, ApiError> {
    let (source, prompt, _) = derive_request(&state, req).await?;
    derive(&state, &key, &source, &prompt, Derive::Edit).await
}

pub async fn extensions(
    State(state): State<AppState>,
    Extension(key): Extension<KeyLabel>,
    req: Request,
) -> Result<Response, ApiError> {
    let (source, prompt, seconds) = derive_request(&state, req).await?;
    let seconds = seconds
        .ok_or_else(|| ApiError::invalid_param("seconds", "missing required parameter 'seconds'"))?
        .trim()
        .parse()
        .map_err(|_| ApiError::invalid_param("seconds", "'seconds' must be a whole number"))?;
    derive(&state, &key, &source, &prompt, Derive::Extend { seconds }).await
}

pub async fn characters() -> ApiError {
    ApiError::invalid("video characters are not available on Token Plan").with_code("unsupported_endpoint")
}

/// `(source video id, prompt, seconds)` from an edit/extension request.
async fn derive_request(state: &AppState, req: Request) -> Result<(String, String, Option<String>), ApiError> {
    let (mut source, mut prompt, mut seconds) = (None, None, None);
    if is_multipart(req.headers()) {
        let form = Multipart::from_request(req, state)
            .await
            .map_err(|e| ApiError::invalid(e.to_string()))?;
        for f in read_form(form).await? {
            match f.name.as_str() {
                "video[id]" => source = Some(f.text()?),
                "video" => return Err(uploaded_video_unsupported()),
                "prompt" => prompt = Some(f.text()?),
                "seconds" => seconds = Some(f.text()?),
                other => return Err(ApiError::invalid_param(other, format!("unknown parameter {other:?}"))),
            }
        }
    } else {
        let body = axum::body::to_bytes(req.into_body(), super::BODY_LIMIT)
            .await
            .map_err(|e| ApiError::invalid(e.to_string()))?;
        let v = json_body(&body)?;
        source = match v.get("video") {
            Some(Value::Object(o)) => o.get("id").and_then(Value::as_str).map(String::from),
            Some(Value::String(id)) => Some(id.clone()),
            Some(_) => return Err(uploaded_video_unsupported()),
            None => None,
        };
        prompt = v.get("prompt").and_then(Value::as_str).map(String::from);
        seconds = match v.get("seconds") {
            Some(Value::Number(n)) => Some(n.to_string()),
            other => other.and_then(Value::as_str).map(String::from),
        };
    }
    let source = source.ok_or_else(|| ApiError::invalid_param("video", "give the source as video[id]"))?;
    Ok((source, prompt.unwrap_or_default(), seconds))
}

fn uploaded_video_unsupported() -> ApiError {
    ApiError::unsupported(
        "video",
        "uploaded videos are not supported; pass video[id] of a video made through this gateway",
    )
}

async fn derive(
    state: &AppState,
    key: &KeyLabel,
    source_id: &str,
    prompt: &str,
    op: Derive,
) -> Result<Response, ApiError> {
    let source = state.videos.refresh(owned(state, key, source_id).await?).await;
    let url = match (&source.upstream_url, source.expires_at, source.status.as_str()) {
        (Some(url), Some(exp), status::COMPLETED) if exp > now() + 60 => url.clone(),
        (_, _, status::COMPLETED) => {
            return Err(ApiError::invalid_param(
                "video",
                "the source video is older than Token Plan's 24-hour retention, so Token Plan can no longer read it",
            ));
        }
        _ => {
            return Err(ApiError::invalid_param(
                "video",
                format!(
                    "video {source_id} is {}; only completed videos can be edited or extended",
                    source.status
                ),
            ));
        }
    };
    let spec = video_spec(&source.upstream_model)
        .ok_or_else(|| ApiError::invalid_param("video", format!("{} can't edit videos", source.upstream_model)))?;
    let body = tv::derived_body(op, prompt, &url, &source.upstream_model, &spec)?;
    state
        .check_cap(key, kind::VIDEOS, state.cfg.limits.videos_per_day, 1)
        .await?;
    let seconds = match (op, source.seconds.parse::<u32>()) {
        (Derive::Extend { seconds }, Ok(before)) => (before + seconds).to_string(),
        (Derive::Edit, Ok(_)) => source.seconds.clone(),
        _ => "auto".into(),
    };
    let row = VideoRow {
        model: source.model.clone(),
        upstream_model: source.upstream_model.clone(),
        prompt: prompt.to_owned(),
        size: source.size.clone(),
        seconds,
        remixed_from: Some(source.id.clone()),
        ..queued(key)
    };
    let row = submit(state, key, body, row).await?;
    Ok(Json(to_openai(&row)).into_response())
}
