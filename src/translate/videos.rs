//! OpenAI Videos (`/v1/videos`) → Token Plan `video-synthesis` task bodies, and task status
//! mapping. Every value is checked against the model's [`VideoSpec`] because Token Plan
//! validates video parameters only after queueing (and billing) the job.

use serde_json::{Map, Value, json};

use crate::error::ApiError;
use crate::models::{RESOLUTIONS, RemixMode, VideoSpec};

/// OpenAI's defaults for `seconds` and `size`.
pub const DEFAULT_SECONDS: &str = "4";
pub const DEFAULT_SIZE: &str = "720x1280";
const MAX_PROMPT_CHARS: usize = 25_000;
/// How far a requested aspect ratio may be from the nearest supported one (1024x1792 is 1.6% off
/// 9:16).
const RATIO_TOLERANCE: f64 = 0.03;

#[derive(Debug, Clone, Default)]
pub struct VideoRequest {
    pub prompt: Option<String>,
    pub seconds: Option<String>,
    pub size: Option<String>,
    /// First-frame image as a URL or data URI (`input_reference`).
    pub first_frame: Option<String>,
    /// Token Plan parameters a caller may set directly.
    pub native: Map<String, Value>,
}

pub const NATIVE_KEYS: &[&str] = &[
    "resolution",
    "ratio",
    "duration",
    "audio",
    "negative_prompt",
    "seed",
    "prompt_extend",
    "watermark",
];

#[derive(Debug, Clone, PartialEq)]
pub struct VideoTask {
    pub body: Value,
    /// Echoed to the client in OpenAI's `seconds` / `size` fields.
    pub seconds: String,
    pub size: String,
}

pub fn create_body(req: &VideoRequest, upstream_model: &str, spec: &VideoSpec) -> Result<VideoTask, ApiError> {
    let prompt = req
        .prompt
        .as_deref()
        .filter(|p| !p.trim().is_empty())
        .ok_or_else(|| ApiError::invalid_param("prompt", "'prompt' must be a non-empty string"))?;
    if prompt.chars().count() > MAX_PROMPT_CHARS {
        return Err(ApiError::invalid_param(
            "prompt",
            format!("'prompt' is limited to {MAX_PROMPT_CHARS} characters"),
        ));
    }
    if req.first_frame.is_some() && !spec.first_frame {
        return Err(ApiError::unsupported(
            "input_reference",
            format!("{upstream_model} is text-to-video only"),
        ));
    }
    let size = req.size.clone().unwrap_or_else(|| DEFAULT_SIZE.to_owned());
    let (mut resolution, mut ratio) = map_size(&size, spec)?;
    if let Some(r) = native_str(&req.native, "resolution")? {
        if !RESOLUTIONS.contains(&r) {
            return Err(ApiError::invalid_param(
                "resolution",
                format!("resolution must be one of {RESOLUTIONS:?}"),
            ));
        }
        resolution = r.to_owned();
    }
    if let Some(r) = native_str(&req.native, "ratio")? {
        let adaptive_ok = r == "adaptive" && (req.first_frame.is_some() || upstream_model.starts_with("happywan"));
        if !spec.ratios.contains(&r) && !adaptive_ok {
            return Err(ApiError::invalid_param(
                "ratio",
                format!("{upstream_model} accepts ratios {:?}", spec.ratios),
            ));
        }
        ratio = r.to_owned();
    }
    let (duration, seconds) = duration(req, spec)?;

    let mut parameters = json!({ "resolution": resolution, "ratio": ratio, "duration": duration, "watermark": false });
    copy_native(&req.native, &mut parameters, upstream_model)?;
    let mut input = json!({ "prompt": prompt });
    if let Some(frame) = &req.first_frame {
        input["media"] = json!([{ "type": "first_frame", "url": frame }]);
    }
    Ok(VideoTask {
        body: json!({ "model": upstream_model, "input": input, "parameters": parameters }),
        seconds,
        size,
    })
}

/// A new video made from an earlier one (OpenAI remix/edit, or extension).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Derive {
    Edit,
    Extend { seconds: u32 },
}

/// The task body for a video derived from `source_url`, which must still be reachable by Token
/// Plan, so it is the upstream result link (valid ~24 h).
pub fn derived_body(
    op: Derive,
    prompt: &str,
    source_url: &str,
    upstream_model: &str,
    spec: &VideoSpec,
) -> Result<Value, ApiError> {
    let mode = spec
        .remix
        .ok_or_else(|| ApiError::unsupported("video", format!("{upstream_model} can't edit or extend videos")))?;
    if prompt.trim().is_empty() {
        return Err(ApiError::invalid_param("prompt", "'prompt' must be a non-empty string"));
    }
    let (duration, task_type, intent) = match op {
        // Editing keeps the source's length.
        Derive::Edit => (-1, "edit", "Edit Video 1"),
        Derive::Extend { seconds } => {
            if seconds < spec.min_seconds || seconds > spec.max_seconds {
                return Err(ApiError::invalid_param(
                    "seconds",
                    format!(
                        "an extension is {}–{} seconds on {upstream_model}",
                        spec.min_seconds, spec.max_seconds
                    ),
                ));
            }
            (i64::from(seconds), "extend", "Extend Video 1")
        }
    };
    let mut parameters = json!({ "ratio": "adaptive", "duration": duration, "watermark": false });
    // wan3.0 routes on the prompt's intent, so the operation is named explicitly; HappyWan takes a
    // task type instead.
    let prompt = match mode {
        RemixMode::PromptIntent => format!("{intent}: {prompt}"),
        RemixMode::ReferenceTaskType => {
            parameters["reference_task_type"] = json!(task_type);
            prompt.to_owned()
        }
    };
    Ok(json!({
        "model": upstream_model,
        "input": { "prompt": prompt, "media": [{ "type": "reference_video", "url": source_url }] },
        "parameters": parameters,
    }))
}

fn native_str<'a>(native: &'a Map<String, Value>, key: &str) -> Result<Option<&'a str>, ApiError> {
    match native.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s)),
        Some(_) => Err(ApiError::invalid_param(key, format!("'{key}' must be a string"))),
    }
}

fn duration(req: &VideoRequest, spec: &VideoSpec) -> Result<(i64, String), ApiError> {
    let (value, param) = match req.native.get("duration") {
        Some(Value::Number(n)) => (n.as_i64().unwrap_or(i64::MIN), "duration"),
        Some(_) => return Err(ApiError::invalid_param("duration", "'duration' must be an integer")),
        None => {
            let s = req.seconds.as_deref().unwrap_or(DEFAULT_SECONDS);
            (
                s.trim()
                    .parse::<i64>()
                    .map_err(|_| ApiError::invalid_param("seconds", "'seconds' must be a whole number"))?,
                "seconds",
            )
        }
    };
    if value == -1 && spec.smart_duration {
        return Ok((-1, "auto".into()));
    }
    if value < i64::from(spec.min_seconds) || value > i64::from(spec.max_seconds) {
        return Err(ApiError::invalid_param(
            param,
            format!("this model generates {}–{} seconds", spec.min_seconds, spec.max_seconds),
        ));
    }
    Ok((value, value.to_string()))
}

fn copy_native(native: &Map<String, Value>, parameters: &mut Value, model: &str) -> Result<(), ApiError> {
    for (key, value) in native {
        let ok = match key.as_str() {
            "resolution" | "ratio" | "duration" => continue,
            "audio" if model.starts_with("happywan") => value.is_boolean(),
            "audio" => return Err(ApiError::unsupported("audio", format!("{model} has no 'audio' switch"))),
            "prompt_extend" | "watermark" => value.is_boolean(),
            "negative_prompt" => value.is_string(),
            "seed" => value.as_u64().is_some_and(|s| s <= 2_147_483_647),
            _ => return Err(ApiError::unsupported(key, format!("unknown parameter {key:?}"))),
        };
        if !ok {
            return Err(ApiError::invalid_param(key, format!("invalid value for '{key}'")));
        }
        parameters[key.as_str()] = value.clone();
    }
    Ok(())
}

/// `1280x720` → (`720P`, `16:9`): resolution from the short side, ratio the nearest supported one.
pub fn map_size(size: &str, spec: &VideoSpec) -> Result<(String, String), ApiError> {
    let (w, h) = size
        .split_once('x')
        .and_then(|(w, h)| Some((w.trim().parse::<f64>().ok()?, h.trim().parse::<f64>().ok()?)))
        .filter(|(w, h)| *w > 0.0 && *h > 0.0)
        .ok_or_else(|| ApiError::invalid_param("size", format!("size {size:?} must look like 1280x720")))?;
    let short = w.min(h);
    let resolution = if short <= 480.0 {
        "480P"
    } else if short <= 720.0 {
        "720P"
    } else {
        "1080P"
    };
    let wanted = (w / h).ln();
    let best = spec
        .ratios
        .iter()
        .filter_map(|r| {
            let (a, b) = r.split_once(':')?;
            Some((*r, (a.parse::<f64>().ok()? / b.parse::<f64>().ok()?).ln()))
        })
        .min_by(|x, y| (x.1 - wanted).abs().total_cmp(&(y.1 - wanted).abs()))
        .filter(|(_, r)| (r - wanted).abs() <= RATIO_TOLERANCE.ln_1p())
        .ok_or_else(|| {
            ApiError::invalid_param(
                "size",
                format!("no supported aspect ratio near {size}; use one of {:?}", spec.ratios),
            )
        })?;
    Ok((resolution.to_owned(), best.0.to_owned()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskState {
    Queued,
    Running,
    Succeeded,
    Failed,
    /// Token Plan's answer for an unknown or expired task id.
    Unknown,
}

pub fn task_state(resp: &Value) -> TaskState {
    match resp
        .pointer("/output/task_status")
        .and_then(Value::as_str)
        .unwrap_or("UNKNOWN")
    {
        "PENDING" => TaskState::Queued,
        "RUNNING" => TaskState::Running,
        "SUCCEEDED" => TaskState::Succeeded,
        "FAILED" | "CANCELED" => TaskState::Failed,
        _ => TaskState::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::video_spec;

    fn req(v: Value) -> VideoRequest {
        VideoRequest {
            prompt: v.get("prompt").and_then(Value::as_str).map(String::from),
            seconds: v.get("seconds").and_then(Value::as_str).map(String::from),
            size: v.get("size").and_then(Value::as_str).map(String::from),
            first_frame: v.get("first_frame").and_then(Value::as_str).map(String::from),
            native: v.get("native").and_then(Value::as_object).cloned().unwrap_or_default(),
        }
    }

    #[test]
    fn maps_sizes_to_resolution_and_ratio() {
        let spec = video_spec("wan3.0-video").unwrap();
        assert_eq!(map_size("1280x720", &spec).unwrap(), ("720P".into(), "16:9".into()));
        assert_eq!(map_size("1024x1792", &spec).unwrap(), ("1080P".into(), "9:16".into()));
        assert_eq!(map_size("480x480", &spec).unwrap(), ("480P".into(), "1:1".into()));
        assert!(map_size("1000x300", &spec).is_err());
    }

    #[test]
    fn builds_bodies_and_rejects_out_of_range_values() {
        let wan = video_spec("wan3.0-video").unwrap();
        let t = create_body(&req(json!({"prompt": "a cat", "size": "1280x720", "seconds": "8", "first_frame": "data:image/png;base64,AA"})), "wan3.0-video", &wan).unwrap();
        assert_eq!(
            t.body["parameters"],
            json!({"resolution": "720P", "ratio": "16:9", "duration": 8, "watermark": false})
        );
        assert_eq!(t.body["input"]["media"][0]["type"], "first_frame");
        assert_eq!((t.seconds.as_str(), t.size.as_str()), ("8", "1280x720"));

        assert_eq!(
            create_body(&req(json!({"prompt": "x", "seconds": "31"})), "wan3.0-video", &wan)
                .unwrap_err()
                .param
                .as_deref(),
            Some("seconds")
        );
        let smart = create_body(
            &req(json!({"prompt": "x", "native": {"duration": -1}})),
            "wan3.0-video",
            &wan,
        )
        .unwrap();
        assert_eq!(smart.seconds, "auto");

        let horse = video_spec("happyhorse-1.1-t2v").unwrap();
        assert!(
            create_body(
                &req(json!({"prompt": "x", "native": {"duration": -1}})),
                "happyhorse-1.1-t2v",
                &horse
            )
            .is_err()
        );
        assert!(
            create_body(
                &req(json!({"prompt": "x", "first_frame": "u"})),
                "happyhorse-1.1-t2v",
                &horse
            )
            .is_err()
        );
        assert!(
            create_body(
                &req(json!({"prompt": "x", "native": {"audio": false}})),
                "wan3.0-video",
                &wan
            )
            .is_err()
        );
        assert!(
            create_body(
                &req(json!({"prompt": "x", "native": {"fps": 60}})),
                "wan3.0-video",
                &wan
            )
            .is_err()
        );
    }

    #[test]
    fn derived_videos_use_each_models_mode() {
        let happy = video_spec("happywan").unwrap();
        let edit = derived_body(Derive::Edit, "make it night", "https://oss/v.mp4", "happywan", &happy).unwrap();
        assert_eq!(
            edit["parameters"],
            json!({"ratio": "adaptive", "duration": -1, "watermark": false, "reference_task_type": "edit"})
        );
        assert_eq!(edit["input"]["prompt"], "make it night");
        let ext = derived_body(
            Derive::Extend { seconds: 8 },
            "keep walking",
            "https://oss/v.mp4",
            "happywan",
            &happy,
        )
        .unwrap();
        assert_eq!(
            (
                ext["parameters"]["reference_task_type"].as_str(),
                ext["parameters"]["duration"].as_i64()
            ),
            (Some("extend"), Some(8))
        );

        let wan = video_spec("wan3.0-video").unwrap();
        let edit = derived_body(Derive::Edit, "make it night", "https://oss/v.mp4", "wan3.0-video", &wan).unwrap();
        assert!(edit["parameters"].get("reference_task_type").is_none());
        assert_eq!(edit["input"]["prompt"], "Edit Video 1: make it night");
        assert_eq!(
            edit["input"]["media"][0],
            json!({"type": "reference_video", "url": "https://oss/v.mp4"})
        );
        assert!(derived_body(Derive::Extend { seconds: 60 }, "x", "u", "wan3.0-video", &wan).is_err());
        assert!(
            derived_body(
                Derive::Edit,
                "x",
                "u",
                "happyhorse-1.1-t2v",
                &video_spec("happyhorse-1.1-t2v").unwrap()
            )
            .is_err()
        );
    }
}
