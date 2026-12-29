//! `POST /v1/images/generations` and `POST /v1/images/edits`.

use axum::Json;
use axum::extract::{Extension, FromRequest, Multipart, Request, State};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use bytes::Bytes;
use futures_util::future::try_join_all;
use serde_json::{Value, json};

use super::{FormField, is_multipart, json_body, present, read_form, with_ignored};
use crate::auth::KeyLabel;
use crate::db::now;
use crate::error::ApiError;
use crate::models::Family;
use crate::state::{AppState, kind};
use crate::translate::images::{self, Delivery, ImageOptions, OutputFormat};
use crate::upstream::{UpstreamError, paths};

const DEFAULT_MODEL: &str = "qwen-image-3.0-pro";
/// Accepted for SDK compatibility; Token Plan image models have no equivalent.
const IGNORED: &[&str] = &[
    "quality",
    "style",
    "moderation",
    "output_compression",
    "input_fidelity",
    "user",
];

pub async fn generations(
    State(state): State<AppState>,
    Extension(key): Extension<KeyLabel>,
    body: Bytes,
) -> Result<Response, ApiError> {
    let req = json_body(&body)?;
    reject_streaming(&req)?;
    let opts = ImageOptions::from_json(&req);
    let model = req.get("model").and_then(Value::as_str).unwrap_or(DEFAULT_MODEL);
    let resp = run(&state, &key, model, &opts, &[]).await?;
    Ok(with_ignored(resp, &present(&req, IGNORED)))
}

pub async fn edits(
    State(state): State<AppState>,
    Extension(key): Extension<KeyLabel>,
    req: Request,
) -> Result<Response, ApiError> {
    let (model, opts, sources, ignored) = if is_multipart(req.headers()) {
        let form = Multipart::from_request(req, &state)
            .await
            .map_err(|e| ApiError::invalid(e.to_string()))?;
        edit_from_form(read_form(form).await?)?
    } else {
        let body = axum::body::to_bytes(req.into_body(), super::BODY_LIMIT)
            .await
            .map_err(|e| ApiError::invalid(e.to_string()))?;
        edit_from_json(&json_body(&body)?)?
    };
    if sources.is_empty() {
        return Err(ApiError::invalid_param("image", "an edit needs at least one 'image'"));
    }
    let resp = run(&state, &key, model.as_deref().unwrap_or(DEFAULT_MODEL), &opts, &sources).await?;
    Ok(with_ignored(resp, &ignored))
}

pub async fn variations() -> ApiError {
    ApiError::invalid("/v1/images/variations is not available on Token Plan; use /v1/images/edits with a prompt")
        .with_code("unsupported_endpoint")
}

fn reject_streaming(req: &Value) -> Result<(), ApiError> {
    if req.get("stream").and_then(Value::as_bool) == Some(true) {
        return Err(ApiError::unsupported(
            "stream",
            "streaming partial images is not supported",
        ));
    }
    Ok(())
}

type Edit = (Option<String>, ImageOptions, Vec<String>, Vec<String>);

fn edit_from_json(req: &Value) -> Result<Edit, ApiError> {
    reject_streaming(req)?;
    if req.get("mask").is_some_and(|m| !m.is_null()) {
        return Err(mask_unsupported());
    }
    let sources = req
        .get("images")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|i| {
            i.get("image_url")
                .and_then(Value::as_str)
                .map(String::from)
                .ok_or_else(|| {
                    ApiError::unsupported("images", "each image needs 'image_url' (file IDs are not supported)")
                })
        })
        .collect::<Result<Vec<_>, _>>()?;
    let model = req.get("model").and_then(Value::as_str).map(String::from);
    Ok((model, ImageOptions::from_json(req), sources, present(req, IGNORED)))
}

fn edit_from_form(fields: Vec<FormField>) -> Result<Edit, ApiError> {
    let mut opts = ImageOptions::default();
    let (mut model, mut sources, mut ignored) = (None, Vec::new(), Vec::new());
    for f in fields {
        match f.name.as_str() {
            "image" | "image[]" => sources.push(image_data_uri(&f)?),
            "mask" => return Err(mask_unsupported()),
            "prompt" => opts.prompt = Some(f.text()?),
            "model" => model = Some(f.text()?),
            "n" => {
                opts.n = Some(
                    f.text()?
                        .trim()
                        .parse()
                        .map_err(|_| ApiError::invalid_param("n", "'n' must be an integer"))?,
                )
            }
            "size" => opts.size = Some(f.text()?),
            "response_format" => opts.response_format = Some(f.text()?),
            "output_format" => opts.output_format = Some(f.text()?),
            "background" => opts.background = Some(f.text()?),
            "negative_prompt" => {
                opts.native.insert("negative_prompt".into(), json!(f.text()?));
            }
            "stream" => {
                if f.text()? == "true" {
                    return Err(ApiError::unsupported(
                        "stream",
                        "streaming partial images is not supported",
                    ));
                }
            }
            name if IGNORED.contains(&name) || name == "partial_images" => ignored.push(name.to_owned()),
            other => return Err(ApiError::invalid_param(other, format!("unknown parameter {other:?}"))),
        }
    }
    Ok((model, opts, sources, ignored))
}

fn mask_unsupported() -> ApiError {
    ApiError::unsupported(
        "mask",
        "masked inpainting is not supported; describe the change in the prompt instead",
    )
}

fn image_data_uri(f: &FormField) -> Result<String, ApiError> {
    let d = &f.data;
    let mime = match () {
        _ if d.starts_with(b"\x89PNG") => "image/png",
        _ if d.starts_with(&[0xFF, 0xD8, 0xFF]) => "image/jpeg",
        _ if d.len() > 12 && d.starts_with(b"RIFF") && &d[8..12] == b"WEBP" => "image/webp",
        _ => return Err(ApiError::invalid_param("image", "images must be PNG, JPEG or WebP")),
    };
    Ok(format!("data:{mime};base64,{}", B64.encode(d)))
}

async fn run(
    state: &AppState,
    key: &KeyLabel,
    model: &str,
    opts: &ImageOptions,
    sources: &[String],
) -> Result<Response, ApiError> {
    let upstream_model = state.resolver.resolve(model, Family::Image)?;
    let plan = images::to_upstream(opts, &upstream_model, sources)?;
    state
        .check_cap(key, kind::IMAGES, state.cfg.limits.images_per_day, plan.n)
        .await?;
    let resp = state.upstream.post_json(paths::MULTIMODAL, &plan.body, &[]).await?;
    let urls = images::result_urls(&resp);
    if urls.is_empty() {
        return Err(UpstreamError::Decode("image result has no image URL".into()).into());
    }
    state.record(key, kind::IMAGES, urls.len() as f64).await;

    let data: Vec<Value> = match plan.delivery {
        Delivery::Url => urls.iter().map(|u| json!({ "url": u })).collect(),
        Delivery::B64 => try_join_all(urls.iter().map(|u| encoded(state, u, plan.output_format))).await?,
    };
    let mut body = json!({ "created": now(), "data": data, "output_format": plan.output_format.name() });
    if let Some(size) = images::result_size(&resp) {
        body["size"] = json!(size);
    }
    Ok(Json(body).into_response())
}

async fn encoded(state: &AppState, url: &str, format: OutputFormat) -> Result<Value, ApiError> {
    let png = state.upstream.fetch_result(url).await?;
    let bytes = match format {
        OutputFormat::Png => png.to_vec(),
        other => state
            .media
            .png_to(&png, other.name())
            .await
            .map_err(|e| ApiError::internal(format!("image conversion failed: {e}")))?,
    };
    Ok(json!({ "b64_json": B64.encode(bytes) }))
}
