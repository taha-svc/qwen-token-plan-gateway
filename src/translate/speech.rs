//! OpenAI `POST /v1/audio/speech` → Token Plan `SpeechSynthesizer`.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use crate::error::ApiError;

/// OpenAI's output rate for every format.
pub const SAMPLE_RATE: u32 = 24_000;
const MAX_INPUT_CHARS: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioFormat {
    Mp3,
    Opus,
    Aac,
    Flac,
    Wav,
    Pcm,
}

impl AudioFormat {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "mp3" => Self::Mp3,
            "opus" => Self::Opus,
            "aac" => Self::Aac,
            "flac" => Self::Flac,
            "wav" => Self::Wav,
            "pcm" => Self::Pcm,
            _ => return None,
        })
    }

    pub fn content_type(self) -> &'static str {
        match self {
            Self::Mp3 => "audio/mpeg",
            Self::Opus => "audio/ogg",
            Self::Aac => "audio/aac",
            Self::Flac => "audio/flac",
            Self::Wav => "audio/wav",
            Self::Pcm => "audio/pcm",
        }
    }

    /// What to ask upstream for. AAC and FLAC are not offered, so WAV is transcoded locally.
    pub fn upstream(self) -> &'static str {
        match self {
            Self::Mp3 => "mp3",
            Self::Opus => "opus",
            Self::Wav | Self::Aac | Self::Flac => "wav",
            Self::Pcm => "pcm",
        }
    }

    pub fn needs_transcode(self) -> bool {
        matches!(self, Self::Aac | Self::Flac)
    }

    /// Formats whose upstream SSE chunks concatenate into a valid file, so audio can be
    /// streamed to the client as it is synthesized.
    pub fn streams_natively(self) -> bool {
        matches!(self, Self::Mp3 | Self::Pcm)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamFormat {
    Audio,
    Sse,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SpeechPlan {
    pub body: Value,
    pub format: AudioFormat,
    pub stream: StreamFormat,
    pub characters: usize,
}

pub fn to_upstream(
    req: &Value,
    upstream_model: &str,
    voices: &BTreeMap<String, String>,
    default_voice: &str,
) -> Result<SpeechPlan, ApiError> {
    let input = req
        .get("input")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| ApiError::invalid_param("input", "'input' must be a non-empty string"))?;
    let characters = input.chars().count();
    if characters > MAX_INPUT_CHARS {
        return Err(ApiError::invalid_param(
            "input",
            format!("'input' is limited to {MAX_INPUT_CHARS} characters"),
        ));
    }
    let voice = match req.get("voice") {
        None | Some(Value::Null) => default_voice.to_owned(),
        Some(Value::String(v)) => voices
            .get(&v.to_ascii_lowercase())
            .cloned()
            .unwrap_or_else(|| v.clone()),
        Some(Value::Object(o)) => o
            .get("id")
            .and_then(Value::as_str)
            .map(String::from)
            .ok_or_else(|| ApiError::invalid_param("voice", "a custom voice needs an 'id'"))?,
        Some(_) => return Err(ApiError::invalid_param("voice", "'voice' must be a string or {id}")),
    };
    let format = match req.get("response_format").and_then(Value::as_str) {
        None => AudioFormat::Mp3,
        Some(f) => AudioFormat::parse(f)
            .ok_or_else(|| ApiError::invalid_param("response_format", format!("unsupported response_format {f:?}")))?,
    };
    let stream = match req.get("stream_format").and_then(Value::as_str) {
        None | Some("audio") => StreamFormat::Audio,
        Some("sse") => StreamFormat::Sse,
        Some(other) => {
            return Err(ApiError::invalid_param(
                "stream_format",
                format!("unknown stream_format {other:?}"),
            ));
        }
    };
    if stream == StreamFormat::Sse && format.needs_transcode() {
        return Err(ApiError::unsupported(
            "response_format",
            "SSE streaming supports mp3, opus, wav and pcm",
        ));
    }

    let mut input_obj = json!({
        "text": input,
        "voice": voice,
        "format": format.upstream(),
        "sample_rate": SAMPLE_RATE,
    });
    if let Some(speed) = req.get("speed").and_then(Value::as_f64) {
        // Token Plan's `rate` covers 0.5–2.0; OpenAI allows 0.25–4.0. Refuse what can't be honoured
        // rather than silently clamping.
        if !(0.5..=2.0).contains(&speed) {
            return Err(ApiError::invalid_param(
                "speed",
                "'speed' must be between 0.5 and 2.0 on this gateway",
            ));
        }
        input_obj["rate"] = json!(speed);
    }
    if let Some(instructions) = req
        .get("instructions")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        input_obj["instruction"] = json!(instructions);
    }
    Ok(SpeechPlan {
        body: json!({ "model": upstream_model, "input": input_obj }),
        format,
        stream,
        characters,
    })
}

/// OpenAI `usage` from an upstream TTS result.
pub fn usage(resp: &Value) -> Value {
    let n = |k: &str| {
        resp.pointer(&format!("/usage/{k}"))
            .and_then(Value::as_u64)
            .unwrap_or(0)
    };
    json!({ "input_tokens": n("input_tokens"), "output_tokens": n("output_tokens"), "total_tokens": n("total_tokens") })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::default_voices;

    fn plan(req: Value) -> Result<SpeechPlan, ApiError> {
        to_upstream(&req, "qwen-audio-3.0-tts-plus", &default_voices(), "longanlingxin")
    }

    #[test]
    fn maps_voice_speed_instructions_and_format() {
        let p = plan(
            json!({"input": "Hi", "voice": "onyx", "speed": 1.25, "instructions": "Calm", "response_format": "flac"}),
        )
        .unwrap();
        assert_eq!(
            p.body["input"],
            json!({"text": "Hi", "voice": "longanlufeng", "format": "wav", "sample_rate": 24000, "rate": 1.25, "instruction": "Calm"})
        );
        assert!(p.format.needs_transcode());
        let custom = plan(json!({"input": "Hi", "voice": {"id": "qwen-audio-3.0-tts-plus-abc"}})).unwrap();
        assert_eq!(custom.body["input"]["voice"], "qwen-audio-3.0-tts-plus-abc");
        assert_eq!(custom.format, AudioFormat::Mp3);
    }

    #[test]
    fn refuses_what_it_cannot_honour() {
        assert_eq!(
            plan(json!({"input": "Hi", "speed": 3.0})).unwrap_err().param.as_deref(),
            Some("speed")
        );
        assert!(plan(json!({"input": " "})).is_err());
        assert!(plan(json!({"input": "Hi", "stream_format": "sse", "response_format": "aac"})).is_err());
        assert!(plan(json!({"input": "Hi", "response_format": "ogg"})).is_err());
    }
}
