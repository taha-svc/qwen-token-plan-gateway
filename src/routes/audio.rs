//! `POST /v1/audio/speech` and `POST /v1/audio/transcriptions`.

use axum::body::Body;
use axum::extract::{Extension, Multipart, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use bytes::Bytes;
use futures_util::{StreamExt, TryStreamExt, stream};
use serde_json::{Value, json};

use super::{FormField, json_body, present, read_form, with_ignored};
use crate::auth::KeyLabel;
use crate::error::ApiError;
use crate::media::temp_file;
use crate::models::Family;
use crate::sse;
use crate::state::{AppState, kind};
use crate::translate::speech::{self, SpeechPlan, StreamFormat};
use crate::translate::transcription::{self as tx, ResponseFormat, Transcript};
use crate::upstream::{Upstream, UpstreamError, paths};

pub async fn speech(
    State(state): State<AppState>,
    Extension(key): Extension<KeyLabel>,
    body: Bytes,
) -> Result<Response, ApiError> {
    let req = json_body(&body)?;
    let model = req
        .get("model")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::invalid_param("model", "missing required parameter 'model'"))?;
    let upstream_model = state.resolver.resolve(model, Family::Speech)?;
    let plan = speech::to_upstream(&req, &upstream_model, &state.cfg.voices, &state.cfg.default_voice)?;

    let resp = match (plan.stream, plan.format.streams_natively()) {
        (StreamFormat::Sse, _) => speech_sse(&state, &plan).await?,
        (StreamFormat::Audio, true) => speech_streamed_audio(&state, &plan).await?,
        (StreamFormat::Audio, false) => speech_file(&state, &plan).await?,
    };
    state.record(&key, kind::SPEECH_CHARS, plan.characters as f64).await;
    Ok(with_ignored(resp, &present(&req, &["voice_settings"])))
}

/// Pulls the first upstream event before answering, so an upstream refusal (bad voice, bad
/// text) becomes a proper HTTP error instead of a truncated 200 stream.
async fn upstream_events(
    state: &AppState,
    plan: &SpeechPlan,
) -> Result<impl futures_util::Stream<Item = Result<Value, UpstreamError>> + Send + 'static, ApiError> {
    let mut events = Box::pin(state.upstream.post_sse(paths::TTS, &plan.body).await?);
    let first = events
        .next()
        .await
        .ok_or_else(|| ApiError::from(UpstreamError::Decode("empty TTS stream".into())))??;
    Ok(stream::once(async move { Ok(first) }).chain(events))
}

fn audio_chunk(event: &Value) -> Option<Vec<u8>> {
    let data = event
        .pointer("/output/audio/data")
        .and_then(Value::as_str)
        .filter(|d| !d.is_empty())?;
    B64.decode(data).ok()
}

async fn speech_streamed_audio(state: &AppState, plan: &SpeechPlan) -> Result<Response, ApiError> {
    let events = upstream_events(state, plan).await?;
    let body = events.filter_map(|e| async move {
        match e {
            Ok(event) => audio_chunk(&event).map(|c| Ok::<_, std::io::Error>(Bytes::from(c))),
            Err(err) => {
                tracing::warn!(error = %err, "TTS stream ended early");
                Some(Err(std::io::Error::other(err.to_string())))
            }
        }
    });
    Ok((
        [(header::CONTENT_TYPE, plan.format.content_type())],
        Body::from_stream(body),
    )
        .into_response())
}

async fn speech_sse(state: &AppState, plan: &SpeechPlan) -> Result<Response, ApiError> {
    let mut events = Box::pin(upstream_events(state, plan).await?);
    let body = async_stream::stream! {
        let mut usage = json!({ "input_tokens": 0, "output_tokens": 0, "total_tokens": 0 });
        while let Some(e) = events.next().await {
            match e {
                Ok(event) => {
                    if event.get("usage").is_some() {
                        usage = speech::usage(&event);
                    }
                    if let Some(chunk) = audio_chunk(&event) {
                        yield Ok::<_, std::io::Error>(sse::event(&json!({ "type": "speech.audio.delta", "audio": B64.encode(chunk) })));
                    }
                }
                Err(err) => {
                    tracing::warn!(error = %err, "TTS stream ended early");
                    yield Ok(sse::event(&json!({ "type": "error", "error": { "message": err.to_string() } })));
                    return;
                }
            }
        }
        yield Ok(sse::event(&json!({ "type": "speech.audio.done", "usage": usage })));
    };
    Ok((
        [
            (header::CONTENT_TYPE, "text/event-stream"),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        Body::from_stream(body),
    )
        .into_response())
}

async fn speech_file(state: &AppState, plan: &SpeechPlan) -> Result<Response, ApiError> {
    let resp = state.upstream.post_json(paths::TTS, &plan.body, &[]).await?;
    let url = resp
        .pointer("/output/audio/url")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::from(UpstreamError::Decode("TTS result has no audio URL".into())))?;
    let audio = state.upstream.fetch_result(url).await?;
    let audio = match plan.format {
        speech::AudioFormat::Aac => state.media.wav_to_aac(&audio).await.map_err(media_error)?.into(),
        speech::AudioFormat::Flac => state.media.wav_to_flac(&audio).await.map_err(media_error)?.into(),
        _ => audio,
    };
    Ok(([(header::CONTENT_TYPE, plan.format.content_type())], audio).into_response())
}

fn media_error(e: crate::media::MediaError) -> ApiError {
    tracing::error!(error = %e, "media conversion failed");
    ApiError::internal(format!("audio conversion failed: {e}"))
}

/// Formats Token Plan ASR accepts directly (its audio spec MIME table).
const ASR_FORMATS: &[(&str, &str)] = &[
    ("aac", "audio/aac"),
    ("amr", "audio/amr"),
    ("flac", "audio/flac"),
    ("m4a", "audio/mp4"),
    ("mp3", "audio/mpeg"),
    ("ogg", "audio/ogg"),
    ("opus", "audio/opus"),
    ("wav", "audio/wav"),
    ("webm", "audio/webm"),
];
/// One upstream request holds at most 5 minutes; chunks stay under it with headroom.
const SINGLE_REQUEST_SECS: f64 = 290.0;
const CHUNK_MIN_SECS: f64 = 180.0;
const CHUNK_MAX_SECS: f64 = 270.0;
/// Above this, audio is re-encoded to compact 16 kHz mono MP3 before upload.
const MAX_UPLOAD_BYTES: usize = 7 * 1024 * 1024;
const PARALLEL_CHUNKS: usize = 3;

struct TranscriptionRequest {
    file: FormField,
    model: String,
    language: Option<String>,
    prompt: Option<String>,
    format: ResponseFormat,
    words: bool,
    stream: bool,
    ignored: Vec<String>,
}

fn parse_transcription(fields: Vec<FormField>) -> Result<TranscriptionRequest, ApiError> {
    let mut file = None;
    let (mut model, mut language, mut prompt, mut format, mut stream) = (None, None, None, None, false);
    let mut words = false;
    let mut ignored = Vec::new();
    for f in fields {
        match f.name.as_str() {
            "file" => file = Some(f),
            "model" => model = Some(f.text()?),
            "language" => language = Some(f.text()?).filter(|l| !l.is_empty()),
            "prompt" => prompt = Some(f.text()?),
            "response_format" => format = Some(f.text()?),
            "timestamp_granularities[]" | "timestamp_granularities" => words |= f.text()? == "word",
            "stream" => stream = f.text()? == "true",
            "temperature"
            | "include[]"
            | "chunking_strategy"
            | "known_speaker_names[]"
            | "known_speaker_references[]" => ignored.push(f.name.clone()),
            other => return Err(ApiError::invalid_param(other, format!("unknown parameter {other:?}"))),
        }
    }
    Ok(TranscriptionRequest {
        file: file.ok_or_else(|| ApiError::invalid_param("file", "missing required file 'file'"))?,
        model: model.ok_or_else(|| ApiError::invalid_param("model", "missing required parameter 'model'"))?,
        language,
        prompt,
        format: ResponseFormat::parse(format.as_deref())?,
        words,
        stream,
        ignored,
    })
}

/// The audio's format from its file name, falling back to its magic bytes.
fn audio_format(file: &FormField) -> Option<&'static str> {
    let by_name = file
        .file_name
        .as_deref()
        .and_then(|n| n.rsplit_once('.'))
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .and_then(|ext| {
            ASR_FORMATS
                .iter()
                .find(|(f, _)| *f == ext || (ext == "mpeg" && *f == "mp3"))
                .map(|(f, _)| *f)
        });
    by_name.or_else(|| {
        let d = &file.data;
        Some(match () {
            _ if d.starts_with(b"RIFF") => "wav",
            _ if d.starts_with(b"ID3") || d.starts_with(&[0xFF, 0xFB]) || d.starts_with(&[0xFF, 0xF3]) => "mp3",
            _ if d.starts_with(b"OggS") => "ogg",
            _ if d.starts_with(b"fLaC") => "flac",
            _ if d.len() > 8 && &d[4..8] == b"ftyp" => "m4a",
            _ if d.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) => "webm",
            _ if d.starts_with(b"#!AMR") => "amr",
            _ => return None,
        })
    })
}

fn mime(format: &str) -> &'static str {
    ASR_FORMATS
        .iter()
        .find(|(f, _)| *f == format)
        .map(|(_, m)| *m)
        .unwrap_or("audio/mpeg")
}

fn data_uri(format: &str, bytes: &[u8]) -> String {
    format!("data:{};base64,{}", mime(format), B64.encode(bytes))
}

/// Audio pieces to send, each as `(offset seconds, format, bytes)`.
async fn prepare_audio(state: &AppState, file: &FormField) -> Result<Vec<(f64, &'static str, Vec<u8>)>, ApiError> {
    let format = audio_format(file);
    let (_dir, path) = temp_file(&file.data, format.unwrap_or("bin"))
        .await
        .map_err(media_error)?;
    let duration = match state.media.duration(&path).await {
        Ok(d) => Some(d),
        // Without a readable duration the file can still be sent whole if upstream reads it.
        Err(e) if format.is_some() => {
            tracing::warn!(error = %e, "reading the audio duration failed; sending it unchunked");
            None
        }
        Err(e) => return Err(ApiError::invalid_param("file", format!("unrecognized audio file: {e}"))),
    };
    let fits = duration.is_none_or(|d| d <= SINGLE_REQUEST_SECS) && file.data.len() <= MAX_UPLOAD_BYTES;
    if let (Some(f), true) = (format, fits) {
        return Ok(vec![(0.0, f, file.data.to_vec())]);
    }
    let duration = duration.unwrap_or(0.0);
    let silences = if duration > SINGLE_REQUEST_SECS {
        state.media.silences(&path).await.map_err(media_error)?
    } else {
        Vec::new()
    };
    let mut pieces = Vec::new();
    for (i, (start, end)) in tx::plan_chunks(duration, &silences, CHUNK_MIN_SECS, CHUNK_MAX_SECS)
        .into_iter()
        .enumerate()
    {
        let out = path.with_file_name(format!("chunk{i}.mp3"));
        let len = (end > start).then_some(end - start);
        state
            .media
            .speech_mp3(&path, start, len, &out)
            .await
            .map_err(media_error)?;
        pieces.push((
            start,
            "mp3",
            tokio::fs::read(&out)
                .await
                .map_err(|e| ApiError::internal(e.to_string()))?,
        ));
    }
    Ok(pieces)
}

pub async fn transcriptions(
    State(state): State<AppState>,
    Extension(key): Extension<KeyLabel>,
    form: Multipart,
) -> Result<Response, ApiError> {
    let req = parse_transcription(read_form(form).await?)?;
    let upstream_model = state.resolver.resolve(&req.model, Family::Transcription)?;
    let pieces = prepare_audio(&state, &req.file).await?;

    let (language, prompt) = (req.language.as_deref(), req.prompt.as_deref());
    let requests: Vec<_> = pieces
        .into_iter()
        .map(|(offset, format, bytes)| {
            let body = tx::upstream_body(&upstream_model, &data_uri(format, &bytes), format, language, prompt);
            transcribe_piece(state.upstream.clone(), body, offset)
        })
        .collect();
    let parts: Vec<Transcript> = stream::iter(requests).buffered(PARALLEL_CHUNKS).try_collect().await?;
    let transcript = tx::merge(parts);
    state
        .record(&key, kind::TRANSCRIPTION_SECONDS, transcript.duration)
        .await;

    let resp = if req.stream {
        transcript_events(&transcript)
    } else {
        let (content_type, body) = tx::render(&transcript, req.format, language, req.words);
        (StatusCode::OK, [(header::CONTENT_TYPE, content_type)], body).into_response()
    };
    Ok(with_ignored(resp, &req.ignored))
}

async fn transcribe_piece(upstream: Upstream, body: Value, offset: f64) -> Result<Transcript, UpstreamError> {
    upstream
        .post_json(paths::MULTIMODAL, &body, &[])
        .await
        .map(|r| tx::parse_upstream(&r, offset))
}

/// `stream=true`: Token Plan answers short audio in one piece, so the whole text arrives as one
/// delta followed by `done`.
fn transcript_events(t: &Transcript) -> Response {
    let text = t.text.trim();
    let usage = json!({ "type": "duration", "seconds": t.duration.ceil() as u64 });
    let mut body = Vec::new();
    body.extend_from_slice(&sse::event(&json!({ "type": "transcript.text.delta", "delta": text })));
    body.extend_from_slice(&sse::event(
        &json!({ "type": "transcript.text.done", "text": text, "usage": usage }),
    ));
    ([(header::CONTENT_TYPE, "text/event-stream")], body).into_response()
}

pub async fn translations() -> ApiError {
    ApiError::invalid("/v1/audio/translations is not available: Token Plan has no speech translation model; transcribe, then translate with a chat model")
        .with_code("unsupported_endpoint")
}
