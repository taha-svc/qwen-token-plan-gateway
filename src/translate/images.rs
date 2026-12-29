//! OpenAI Images (`/v1/images/generations`, `/v1/images/edits`) → Token Plan image models on the
//! multimodal-generation route.

use serde_json::{Map, Value, json};

use crate::error::ApiError;
use crate::models::image_min_pixels;

const MAX_N: u64 = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery {
    B64,
    Url,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputFormat {
    Png,
    Jpeg,
    Webp,
}

impl OutputFormat {
    pub fn name(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpeg",
            Self::Webp => "webp",
        }
    }
}

/// OpenAI image options shared by generations and edits, independent of how they arrived
/// (JSON or multipart).
#[derive(Debug, Clone, Default)]
pub struct ImageOptions {
    pub prompt: Option<String>,
    pub n: Option<u64>,
    pub size: Option<String>,
    pub response_format: Option<String>,
    pub output_format: Option<String>,
    pub background: Option<String>,
    /// Token Plan parameters a caller may set directly (`negative_prompt`, `seed`,
    /// `prompt_extend`, `watermark`).
    pub native: Map<String, Value>,
}

impl ImageOptions {
    pub fn from_json(v: &Value) -> Self {
        let s = |k: &str| v.get(k).and_then(Value::as_str).map(String::from);
        let native = ["negative_prompt", "seed", "prompt_extend", "watermark"]
            .iter()
            .filter_map(|k| v.get(*k).map(|x| (k.to_string(), x.clone())))
            .collect();
        Self {
            prompt: s("prompt"),
            n: v.get("n").and_then(Value::as_u64),
            size: s("size"),
            response_format: s("response_format"),
            output_format: s("output_format"),
            background: s("background"),
            native,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ImagePlan {
    pub body: Value,
    pub delivery: Delivery,
    pub output_format: OutputFormat,
    pub n: u64,
}

/// `images` are URLs or data URIs of the source images for an edit; empty for a generation.
pub fn to_upstream(opts: &ImageOptions, upstream_model: &str, images: &[String]) -> Result<ImagePlan, ApiError> {
    let prompt = opts
        .prompt
        .as_deref()
        .filter(|p| !p.trim().is_empty())
        .ok_or_else(|| ApiError::invalid_param("prompt", "'prompt' must be a non-empty string"))?;
    let n = opts.n.unwrap_or(1);
    if !(1..=MAX_N).contains(&n) {
        return Err(ApiError::invalid_param(
            "n",
            format!("'n' must be between 1 and {MAX_N}"),
        ));
    }
    let delivery = match opts.response_format.as_deref() {
        None | Some("b64_json") => Delivery::B64,
        Some("url") => Delivery::Url,
        Some(f) => {
            return Err(ApiError::invalid_param(
                "response_format",
                format!("unknown response_format {f:?}"),
            ));
        }
    };
    let output_format = match opts.output_format.as_deref() {
        None | Some("png") => OutputFormat::Png,
        Some("jpeg" | "jpg") => OutputFormat::Jpeg,
        Some("webp") => OutputFormat::Webp,
        Some(f) => {
            return Err(ApiError::invalid_param(
                "output_format",
                format!("unknown output_format {f:?}"),
            ));
        }
    };
    if delivery == Delivery::Url && output_format != OutputFormat::Png {
        return Err(ApiError::unsupported(
            "output_format",
            "url delivery returns the original PNG; use b64_json to convert",
        ));
    }
    if opts.background.as_deref() == Some("transparent") {
        return Err(ApiError::unsupported(
            "background",
            "transparent backgrounds are not supported by Token Plan image models",
        ));
    }

    let mut content: Vec<Value> = images.iter().map(|i| json!({ "image": i })).collect();
    content.push(json!({ "text": prompt }));
    let mut parameters = Map::new();
    parameters.insert("n".into(), json!(n));
    // OpenAI images carry no watermark; Token Plan's default may.
    parameters.insert("watermark".into(), json!(false));
    if let Some(size) = upstream_size(opts.size.as_deref(), upstream_model)? {
        parameters.insert("size".into(), json!(size));
    }
    parameters.extend(opts.native.clone());
    Ok(ImagePlan {
        body: json!({
            "model": upstream_model,
            "input": { "messages": [{ "role": "user", "content": content }] },
            "parameters": parameters,
        }),
        delivery,
        output_format,
        n,
    })
}

/// `1536x1024` → `1536*1024`; `auto` or absent lets the model choose.
fn upstream_size(size: Option<&str>, model: &str) -> Result<Option<String>, ApiError> {
    let Some(size) = size.filter(|s| *s != "auto") else {
        return Ok(None);
    };
    let (w, h) = size
        .split_once(['x', '*'])
        .and_then(|(w, h)| Some((w.trim().parse::<u64>().ok()?, h.trim().parse::<u64>().ok()?)))
        .filter(|(w, h)| *w > 0 && *h > 0)
        .ok_or_else(|| ApiError::invalid_param("size", format!("size {size:?} must look like 1024x1024")))?;
    let min = image_min_pixels(model);
    if w * h < min {
        return Err(ApiError::invalid_param(
            "size",
            format!("{model} needs at least {min} pixels; {size} has {}", w * h),
        ));
    }
    Ok(Some(format!("{w}*{h}")))
}

/// Image URLs from an upstream result, in order.
pub fn result_urls(resp: &Value) -> Vec<String> {
    resp.pointer("/output/choices")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .flat_map(|c| {
            c.pointer("/message/content")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
        })
        .filter_map(|part| part.get("image").and_then(Value::as_str).map(String::from))
        .collect()
}

/// The `WxH` actually produced, from upstream usage.
pub fn result_size(resp: &Value) -> Option<String> {
    let w = resp
        .pointer("/usage/output_width")
        .or_else(|| resp.pointer("/usage/width"))?
        .as_u64()?;
    let h = resp
        .pointer("/usage/output_height")
        .or_else(|| resp.pointer("/usage/height"))?
        .as_u64()?;
    Some(format!("{w}x{h}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generation_and_edit_bodies() {
        let opts = ImageOptions::from_json(&json!({"prompt": "cat", "size": "1536x1024", "n": 2, "seed": 7}));
        let p = to_upstream(&opts, "qwen-image-3.0-pro", &[]).unwrap();
        assert_eq!(
            p.body["parameters"],
            json!({"n": 2, "watermark": false, "size": "1536*1024", "seed": 7})
        );
        assert_eq!(p.body["input"]["messages"][0]["content"], json!([{"text": "cat"}]));
        assert_eq!(p.delivery, Delivery::B64);

        let edit = to_upstream(&opts, "qwen-image-3.0-pro", &["data:image/png;base64,AA".into()]).unwrap();
        assert_eq!(
            edit.body["input"]["messages"][0]["content"][0],
            json!({"image": "data:image/png;base64,AA"})
        );
    }

    #[test]
    fn validates_before_calling_upstream() {
        let small = ImageOptions::from_json(&json!({"prompt": "cat", "size": "512x512"}));
        assert_eq!(
            to_upstream(&small, "wan2.7-image", &[]).unwrap_err().param.as_deref(),
            Some("size")
        );
        assert!(to_upstream(&small, "qwen-image-3.0-pro", &[]).is_ok());
        let transparent = ImageOptions::from_json(&json!({"prompt": "cat", "background": "transparent"}));
        assert!(to_upstream(&transparent, "qwen-image-3.0-pro", &[]).is_err());
        let bad_n = ImageOptions::from_json(&json!({"prompt": "cat", "n": 11}));
        assert!(to_upstream(&bad_n, "qwen-image-3.0-pro", &[]).is_err());
    }

    #[test]
    fn reads_result_urls_and_size() {
        let resp = json!({"output": {"choices": [{"message": {"content": [{"type": "image", "image": "https://a/1.png"}]}}]},
                          "usage": {"output_width": 1024, "output_height": 768}});
        assert_eq!(result_urls(&resp), vec!["https://a/1.png"]);
        assert_eq!(result_size(&resp).as_deref(), Some("1024x768"));
    }
}
