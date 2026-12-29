//! OpenAI `POST /v1/audio/transcriptions` ⇄ Token Plan `qwen-audio-*-asr` on the
//! multimodal-generation route: request bodies, transcript stitching, and every response format.

use serde_json::{Value, json};

use crate::error::ApiError;

/// Upstream limit on context text per turn (OpenAI `prompt` maps to an `input_text` part).
const MAX_PROMPT_CHARS: usize = 400;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResponseFormat {
    Json,
    Text,
    VerboseJson,
    Srt,
    Vtt,
}

impl ResponseFormat {
    pub fn parse(s: Option<&str>) -> Result<Self, ApiError> {
        Ok(match s.unwrap_or("json") {
            "json" => Self::Json,
            "text" => Self::Text,
            "verbose_json" => Self::VerboseJson,
            "srt" => Self::Srt,
            "vtt" => Self::Vtt,
            other => {
                return Err(ApiError::invalid_param(
                    "response_format",
                    format!("unsupported response_format {other:?}"),
                ));
            }
        })
    }
}

/// Builds one upstream request for a single audio chunk.
pub fn upstream_body(model: &str, audio: &str, format: &str, language: Option<&str>, prompt: Option<&str>) -> Value {
    let mut content = Vec::new();
    if let Some(p) = prompt.filter(|p| !p.trim().is_empty()) {
        let clipped: String = p
            .chars()
            .rev()
            .take(MAX_PROMPT_CHARS)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        content.push(json!({ "type": "input_text", "text": clipped }));
    }
    content.push(json!({ "type": "input_audio", "input_audio": { "data": audio } }));
    let mut parameters = json!({ "format": format });
    if let Some(lang) = language.filter(|l| !l.is_empty()) {
        parameters["language_hints"] = json!([lang]);
    }
    json!({
        "model": model,
        "input": { "messages": [{ "role": "user", "content": content }] },
        "parameters": parameters,
    })
}

#[derive(Debug, Clone, PartialEq)]
pub struct Word {
    /// Spoken text without surrounding space (OpenAI `words[].word`).
    pub word: String,
    /// Text as it appears in the transcript, with leading space and trailing punctuation.
    pub display: String,
    pub start: f64,
    pub end: f64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Transcript {
    pub text: String,
    pub words: Vec<Word>,
    pub duration: f64,
}

/// Parses one upstream result whose audio starts `offset` seconds into the original file.
pub fn parse_upstream(resp: &Value, offset: f64) -> Transcript {
    let text = resp
        .pointer("/output/text")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let ms = |w: &Value, k: &str| w.get(k).and_then(Value::as_f64).unwrap_or(0.0) / 1000.0 + offset;
    let sentences: Vec<&Value> = match resp.pointer("/output/sentences").and_then(Value::as_array) {
        Some(all) => all.iter().collect(),
        None => resp.pointer("/output/sentence").into_iter().collect(),
    };
    let words = sentences
        .iter()
        .flat_map(|s| s.get("words").and_then(Value::as_array).into_iter().flatten())
        .filter_map(|w| {
            let raw = w.get("text").and_then(Value::as_str)?;
            let punct = w.get("punctuation").and_then(Value::as_str).unwrap_or_default();
            let word = raw.trim();
            (!word.is_empty()).then(|| Word {
                word: word.to_owned(),
                display: format!("{raw}{}", punct.trim_end()),
                start: ms(w, "begin_time"),
                end: ms(w, "end_time"),
            })
        })
        .collect();
    let duration = resp.pointer("/usage/duration").and_then(Value::as_f64).unwrap_or(0.0);
    Transcript { text, words, duration }
}

/// Joins chunk transcripts in order.
pub fn merge(parts: Vec<Transcript>) -> Transcript {
    let mut out = Transcript::default();
    for p in parts {
        let t = p.text.trim();
        if !t.is_empty() {
            if !out.text.is_empty() {
                out.text.push(' ');
            }
            out.text.push_str(t);
        }
        out.words.extend(p.words);
        out.duration += p.duration;
    }
    out
}

#[derive(Debug, Clone, PartialEq)]
pub struct Segment {
    pub start: f64,
    pub end: f64,
    pub text: String,
}

fn ends_sentence(display: &str) -> bool {
    display.trim_end().ends_with(['.', '?', '!', '。', '？', '！', '…'])
}

/// Sentence-level segments from word timings; falls back to one segment for the whole text.
pub fn segments(t: &Transcript) -> Vec<Segment> {
    if t.words.is_empty() {
        return if t.text.trim().is_empty() {
            Vec::new()
        } else {
            vec![Segment {
                start: 0.0,
                end: t.duration,
                text: t.text.trim().to_owned(),
            }]
        };
    }
    let mut out = Vec::new();
    let mut current: Vec<&Word> = Vec::new();
    for w in &t.words {
        current.push(w);
        if ends_sentence(&w.display) {
            out.push(segment_of(&current));
            current.clear();
        }
    }
    if !current.is_empty() {
        out.push(segment_of(&current));
    }
    out
}

fn segment_of(words: &[&Word]) -> Segment {
    Segment {
        start: words[0].start,
        end: words[words.len() - 1].end,
        text: words
            .iter()
            .map(|w| w.display.as_str())
            .collect::<String>()
            .trim()
            .to_owned(),
    }
}

/// Renders a transcript; returns the content type and body.
pub fn render(
    t: &Transcript,
    format: ResponseFormat,
    language: Option<&str>,
    want_words: bool,
) -> (&'static str, String) {
    let usage = json!({ "type": "duration", "seconds": t.duration.ceil() as u64 });
    let text = t.text.trim();
    match format {
        ResponseFormat::Json => ("application/json", json!({ "text": text, "usage": usage }).to_string()),
        ResponseFormat::Text => ("text/plain; charset=utf-8", format!("{text}\n")),
        ResponseFormat::VerboseJson => {
            let segments: Vec<Value> = segments(t)
                .iter()
                .enumerate()
                .map(|(id, s)| {
                    json!({
                        "id": id, "seek": 0, "start": s.start, "end": s.end, "text": s.text,
                        "tokens": [], "temperature": 0.0, "avg_logprob": 0.0,
                        "compression_ratio": 0.0, "no_speech_prob": 0.0,
                    })
                })
                .collect();
            let mut body = json!({
                "task": "transcribe",
                "language": language.unwrap_or("unknown"),
                "duration": t.duration,
                "text": text,
                "segments": segments,
                "usage": usage,
            });
            if want_words {
                body["words"] = t
                    .words
                    .iter()
                    .map(|w| json!({ "word": w.word, "start": w.start, "end": w.end }))
                    .collect();
            }
            ("application/json", body.to_string())
        }
        ResponseFormat::Srt => ("text/plain; charset=utf-8", cues(t, ',', true)),
        ResponseFormat::Vtt => ("text/vtt; charset=utf-8", format!("WEBVTT\n\n{}", cues(t, '.', false))),
    }
}

fn cues(t: &Transcript, sep: char, numbered: bool) -> String {
    segments(t)
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let n = if numbered {
                format!("{}\n", i + 1)
            } else {
                String::new()
            };
            format!(
                "{n}{} --> {}\n{}\n\n",
                timestamp(s.start, sep),
                timestamp(s.end, sep),
                s.text
            )
        })
        .collect()
}

fn timestamp(secs: f64, sep: char) -> String {
    let ms = (secs.max(0.0) * 1000.0).round() as u64;
    format!(
        "{:02}:{:02}:{:02}{sep}{:03}",
        ms / 3_600_000,
        ms / 60_000 % 60,
        ms / 1000 % 60,
        ms % 1000
    )
}

/// Cut points for audio longer than one upstream request allows (5 minutes). Each chunk ends at
/// the last silence between `min_len` and `max_len` seconds after its start, so words are not
/// split, or at `max_len` when the speech never pauses.
pub fn plan_chunks(duration: f64, silences: &[(f64, f64)], min_len: f64, max_len: f64) -> Vec<(f64, f64)> {
    let mut chunks = Vec::new();
    let mut start = 0.0;
    while duration - start > max_len {
        let cut = silences
            .iter()
            .map(|(s, e)| (s + e) / 2.0)
            .rfind(|mid| *mid >= start + min_len && *mid <= start + max_len)
            .unwrap_or(start + max_len);
        chunks.push((start, cut));
        start = cut;
    }
    chunks.push((start, duration));
    chunks
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Value {
        json!({"output": {"text": "Hi there. Bye now. ", "sentence": {"words": [
            {"begin_time": 100, "end_time": 300, "text": "Hi", "punctuation": ""},
            {"begin_time": 300, "end_time": 600, "text": " there", "punctuation": "."},
            {"begin_time": 1000, "end_time": 1200, "text": " Bye", "punctuation": ""},
            {"begin_time": 1200, "end_time": 1500, "text": " now", "punctuation": ". "}
        ]}}, "usage": {"duration": 2}})
    }

    #[test]
    fn segments_and_subtitles_from_word_timings() {
        let t = parse_upstream(&fixture(), 60.0);
        assert_eq!(
            t.words[1],
            Word {
                word: "there".into(),
                display: " there.".into(),
                start: 60.3,
                end: 60.6
            }
        );
        let s = segments(&t);
        assert_eq!(
            s.iter().map(|s| s.text.as_str()).collect::<Vec<_>>(),
            ["Hi there.", "Bye now."]
        );
        let (_, srt) = render(&t, ResponseFormat::Srt, None, false);
        assert!(srt.starts_with("1\n00:01:00,100 --> 00:01:00,600\nHi there.\n\n2\n"));
        let (ct, vtt) = render(&t, ResponseFormat::Vtt, None, false);
        assert_eq!(ct, "text/vtt; charset=utf-8");
        assert!(vtt.starts_with("WEBVTT\n\n00:01:00.100 --> 00:01:00.600\n"));
        let (_, verbose) = render(&t, ResponseFormat::VerboseJson, Some("en"), true);
        let v: Value = serde_json::from_str(&verbose).unwrap();
        assert_eq!(v["words"][0], json!({"word": "Hi", "start": 60.1, "end": 60.3}));
        assert_eq!(v["segments"][1]["start"], 61.0);
    }

    #[test]
    fn merges_chunks_in_order() {
        let merged = merge(vec![parse_upstream(&fixture(), 0.0), parse_upstream(&fixture(), 270.0)]);
        assert_eq!(merged.text, "Hi there. Bye now. Hi there. Bye now.");
        assert_eq!(merged.words.len(), 8);
        assert_eq!(merged.duration, 4.0);
    }

    #[test]
    fn chunk_cuts_prefer_late_silences() {
        assert_eq!(plan_chunks(100.0, &[], 180.0, 285.0), vec![(0.0, 100.0)]);
        let cuts = plan_chunks(
            700.0,
            &[(100.0, 101.0), (250.0, 252.0), (260.0, 262.0), (500.0, 501.0)],
            180.0,
            285.0,
        );
        assert_eq!(cuts, vec![(0.0, 261.0), (261.0, 500.5), (500.5, 700.0)]);
        // No pause at all: hard cuts every max_len.
        assert_eq!(
            plan_chunks(600.0, &[], 180.0, 285.0),
            vec![(0.0, 285.0), (285.0, 570.0), (570.0, 600.0)]
        );
    }

    #[test]
    fn prompt_becomes_clipped_context() {
        let body = upstream_body(
            "asr",
            "data:audio/mpeg;base64,AA",
            "mp3",
            Some("en"),
            Some(&"x".repeat(500)),
        );
        let content = &body["input"]["messages"][0]["content"];
        assert_eq!(content[0]["text"].as_str().unwrap().len(), 400);
        assert_eq!(content[1]["type"], "input_audio");
        assert_eq!(body["parameters"], json!({"format": "mp3", "language_hints": ["en"]}));
    }
}
