//! Which Token Plan model serves which OpenAI route, plus the per-model limits the gateway
//! checks before a billed call.

use std::collections::BTreeMap;

use crate::error::ApiError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    Text,
    Speech,
    Transcription,
    Image,
    Video,
    Decision,
    /// Speech-to-speech over WebSocket; no route serves it yet (plan.md, Part B).
    Realtime,
}

impl Family {
    pub fn of(model: &str) -> Family {
        let m = model.to_ascii_lowercase();
        if m == "decision-model" {
            Family::Decision
        } else if m.starts_with("qwen-audio") && m.contains("realtime") {
            Family::Realtime
        } else if m.starts_with("qwen-audio") && m.contains("-tts") {
            Family::Speech
        } else if m.starts_with("qwen-audio") && m.contains("-asr") {
            Family::Transcription
        } else if m.starts_with("qwen-image") || (m.starts_with("wan") && m.contains("-image")) {
            Family::Image
        } else if m.starts_with("happywan")
            || m.starts_with("happyhorse")
            || (m.starts_with("wan") && m.contains("-video"))
        {
            Family::Video
        } else {
            Family::Text
        }
    }

    fn noun(self) -> &'static str {
        match self {
            Family::Text => "text",
            Family::Speech => "speech synthesis",
            Family::Transcription => "transcription",
            Family::Image => "image generation",
            Family::Video => "video generation",
            Family::Decision => "decision",
            Family::Realtime => "realtime voice",
        }
    }
}

#[derive(Clone)]
pub struct Resolver {
    aliases: BTreeMap<String, String>,
}

impl Resolver {
    pub fn new(aliases: BTreeMap<String, String>) -> Self {
        Self { aliases }
    }

    pub fn aliases(&self) -> &BTreeMap<String, String> {
        &self.aliases
    }

    /// The Token Plan model for `requested` (an alias or a Qwen id), which must belong to the
    /// route's family. A wrong family is rejected here, before any billed call.
    pub fn resolve(&self, requested: &str, family: Family) -> Result<String, ApiError> {
        let id = self.aliases.get(requested).map(String::as_str).unwrap_or(requested);
        if Family::of(id) != family {
            return Err(ApiError::invalid_param(
                "model",
                format!("model {requested:?} is not a {} model on this gateway", family.noun()),
            )
            .with_code("model_not_found"));
        }
        Ok(id.to_owned())
    }
}

/// Video parameters each model accepts. Async video jobs validate parameters only after the
/// task is queued and billed, so anything outside these ranges is refused locally.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VideoSpec {
    pub min_seconds: u32,
    pub max_seconds: u32,
    /// Whether `duration: -1` (model picks the length) is accepted.
    pub smart_duration: bool,
    pub ratios: &'static [&'static str],
    /// Whether an `input_reference` image can be sent as the first frame.
    pub first_frame: bool,
    /// How a remix (edit of an earlier video) is requested.
    pub remix: Option<RemixMode>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RemixMode {
    /// wan3.0 infers editing from the prompt when given a `reference_video`.
    PromptIntent,
    /// HappyWan needs `parameters.reference_task_type = "edit"`.
    ReferenceTaskType,
}

const WIDE_RATIOS: &[&str] = &["21:9", "16:9", "4:3", "1:1", "3:4", "9:16"];
const HAPPYHORSE_RATIOS: &[&str] = &["16:9", "9:16", "1:1", "4:3", "3:4"];
pub const RESOLUTIONS: &[&str] = &["480P", "720P", "1080P"];

/// Specs from the QwenCloud model docs (wan3.0: 2–30 s; HappyWan: 2–45 s; HappyHorse
/// text-to-video: 3–15 s). HappyHorse image-to-video uses a different media schema and is not
/// offered.
pub fn video_spec(model: &str) -> Option<VideoSpec> {
    let m = model.to_ascii_lowercase();
    if m.starts_with("wan3.0-video") {
        Some(VideoSpec {
            min_seconds: 2,
            max_seconds: 30,
            smart_duration: true,
            ratios: WIDE_RATIOS,
            first_frame: true,
            remix: Some(RemixMode::PromptIntent),
        })
    } else if m.starts_with("happywan") {
        Some(VideoSpec {
            min_seconds: 2,
            max_seconds: 45,
            smart_duration: true,
            ratios: WIDE_RATIOS,
            first_frame: true,
            remix: Some(RemixMode::ReferenceTaskType),
        })
    } else if m.starts_with("happyhorse") && m.ends_with("-t2v") {
        Some(VideoSpec {
            min_seconds: 3,
            max_seconds: 15,
            smart_duration: false,
            ratios: HAPPYHORSE_RATIOS,
            first_frame: false,
            remix: None,
        })
    } else {
        None
    }
}

/// Smallest total pixel count an image model accepts (P0: wan2.7 rejects 512*512).
pub fn image_min_pixels(model: &str) -> u64 {
    if model.to_ascii_lowercase().starts_with("wan2.7-image") {
        589_824
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::default_model_aliases;

    #[test]
    fn families_and_aliases() {
        let r = Resolver::new(default_model_aliases());
        assert_eq!(r.resolve("tts-1", Family::Speech).unwrap(), "qwen-audio-3.0-tts-plus");
        assert_eq!(
            r.resolve("wan2.7-image-pro", Family::Image).unwrap(),
            "wan2.7-image-pro"
        );
        assert_eq!(r.resolve("sora-2", Family::Video).unwrap(), "wan3.0-video");
        assert_eq!(Family::of("qwen3.8-max"), Family::Text);
        assert_eq!(Family::of("qwen-audio-3.0-realtime-plus"), Family::Realtime);
        assert_eq!(
            r.resolve("qwen3.8-max", Family::Image).unwrap_err().code.as_deref(),
            Some("model_not_found")
        );
    }
}
