//! Event translation between OpenAI Realtime clients and Token Plan's realtime model.
//!
//! Token Plan speaks a dialect close to OpenAI's **beta** Realtime API (flat `session.update`,
//! `response.audio.*`), with 16 kHz input, nested Chat-style tools and an ASR delta that carries
//! `text` plus a tentative `stash`. OpenAI's current **GA** API nests audio settings under
//! `session.audio`, renames output events (`response.output_audio.delta`, ...) and reports items
//! with `conversation.item.added`/`done`. A [`Translator`] holds one session's state and maps
//! each event both ways; it does no I/O, so the whole table is unit-tested.

use std::collections::{BTreeMap, HashMap};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use serde_json::{Map, Value, json};

use super::audio::{AudioFormat, Transcoder, UPSTREAM_IN_RATE, UPSTREAM_OUT_RATE};

/// Which OpenAI Realtime API the client speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialect {
    /// The GA API (the default for current SDKs).
    Ga,
    /// The beta API, chosen with `OpenAI-Beta: realtime=v1`.
    Beta,
}

/// Events for each side, produced by one incoming event.
#[derive(Debug, Default)]
pub struct Out {
    pub upstream: Vec<Value>,
    pub client: Vec<Value>,
    /// `response.done` usage (already in OpenAI's shape), for the ledger.
    pub usage: Option<Value>,
}

impl Out {
    fn client(event: Value) -> Self {
        Self {
            client: vec![event],
            ..Self::default()
        }
    }

    fn upstream(event: Value) -> Self {
        Self {
            upstream: vec![event],
            ..Self::default()
        }
    }
}

/// Upstream-native session fields passed through unchanged, so clients can use Token Plan
/// features OpenAI has no name for (web search, history length, emotion, hotwords).
const NATIVE_SESSION_FIELDS: &[&str] = &[
    "enable_search",
    "search_options",
    "max_history_turns",
    "enable_speech_emotion",
    "speech_rate",
];

/// OpenAI's speed range is 0.25–1.5; Token Plan's `speech_rate` is 0.5–2.0.
const SPEECH_RATE: (f64, f64) = (0.5, 2.0);
/// Token Plan's `silence_duration_ms` range.
const SILENCE_MS: (u64, u64) = (200, 6000);

pub struct Translator {
    dialect: Dialect,
    /// The model name the client asked for, reported back in session objects.
    client_model: String,
    voices: BTreeMap<String, String>,
    /// The voice the client asked for (before mapping), reported back.
    requested_voice: Option<String>,
    input_format: AudioFormat,
    output_format: AudioFormat,
    input: Transcoder,
    output: Transcoder,
    /// Finalised ASR text already sent per item, so `delta` carries only what is new.
    transcribed: HashMap<String, String>,
    /// Audio bytes sent to and received from Token Plan, in its formats.
    pub upstream_audio_in_bytes: u64,
    pub upstream_audio_out_bytes: u64,
}

fn upstream_in() -> AudioFormat {
    AudioFormat::Pcm16 { rate: UPSTREAM_IN_RATE }
}

fn upstream_out() -> AudioFormat {
    AudioFormat::Pcm16 {
        rate: UPSTREAM_OUT_RATE,
    }
}

impl Translator {
    pub fn new(dialect: Dialect, client_model: String, voices: BTreeMap<String, String>) -> Self {
        let format = AudioFormat::OPENAI_DEFAULT;
        Self {
            dialect,
            client_model,
            voices,
            requested_voice: None,
            input_format: format,
            output_format: format,
            input: Transcoder::new(format, upstream_in()),
            output: Transcoder::new(upstream_out(), format),
            transcribed: HashMap::new(),
            upstream_audio_in_bytes: 0,
            upstream_audio_out_bytes: 0,
        }
    }

    pub fn dialect(&self) -> Dialect {
        self.dialect
    }

    /// Seconds of audio sent to and received from Token Plan so far.
    pub fn audio_seconds(&self) -> (f64, f64) {
        (
            self.upstream_audio_in_bytes as f64 / upstream_in().bytes_per_second() as f64,
            self.upstream_audio_out_bytes as f64 / upstream_out().bytes_per_second() as f64,
        )
    }

    // ---- client → upstream -------------------------------------------------------------

    pub fn client_event(&mut self, text: &str) -> Out {
        let event: Value = match serde_json::from_str(text) {
            Ok(v @ Value::Object(_)) => v,
            Ok(_) => return Out::client(error("invalid_event", "events must be JSON objects", None, None)),
            Err(e) => return Out::client(error("invalid_json", &format!("invalid JSON: {e}"), None, None)),
        };
        let event_id = event.get("event_id").and_then(Value::as_str).map(String::from);
        let Some(kind) = event.get("type").and_then(Value::as_str).map(String::from) else {
            return Out::client(error(
                "invalid_event",
                "the event has no 'type'",
                Some("type"),
                event_id,
            ));
        };
        let result = match kind.as_str() {
            "session.update" => self.session_update(&event),
            "input_audio_buffer.append" => self.append_audio(&event),
            "input_audio_buffer.commit" => Ok(self.commit(event)),
            "conversation.item.create" => self.create_item(event),
            "response.create" => self.create_response(event),
            // Token Plan keeps the full assistant text when a reply is interrupted and has no
            // truncate; acknowledging keeps SDKs that truncate on barge-in happy.
            "conversation.item.truncate" => Ok(Out::client(json!({
                "type": "conversation.item.truncated",
                "event_id": new_event_id(),
                "item_id": event.get("item_id"),
                "content_index": event.get("content_index").cloned().unwrap_or(json!(0)),
                "audio_end_ms": event.get("audio_end_ms").cloned().unwrap_or(json!(0)),
            }))),
            // A WebRTC-only event; over WebSocket the client owns its playback buffer.
            "output_audio_buffer.clear" => Ok(Out::client(json!({
                "type": "output_audio_buffer.cleared",
                "event_id": new_event_id(),
            }))),
            "transcription_session.update" => Err(unsupported(
                "transcription sessions are not supported; use /v1/audio/transcriptions",
                "type",
            )),
            _ => Ok(Out::upstream(event)),
        };
        result.unwrap_or_else(|e| Out::client(e.into_event(event_id)))
    }

    fn session_update(&mut self, event: &Value) -> Result<Out, ClientError> {
        let session = match event.get("session") {
            Some(Value::Object(s)) => s,
            None => return Ok(Out::upstream(event.clone())),
            Some(_) => return Err(invalid("'session' must be an object", "session")),
        };
        let patch = match self.dialect {
            Dialect::Ga => ga_session_patch(session)?,
            Dialect::Beta => beta_session_patch(session)?,
        };
        let mut upstream = patch.upstream;
        if let Some(voice) = patch.voice {
            upstream.insert("voice".into(), json!(self.map_voice(&voice)));
            self.requested_voice = Some(voice);
        }
        if let Some(f) = patch.input_format {
            self.input_format = f;
            self.input = Transcoder::new(f, upstream_in());
        }
        if let Some(f) = patch.output_format {
            self.output_format = f;
            self.output = Transcoder::new(upstream_out(), f);
        }
        let mut out = json!({ "type": "session.update", "session": upstream });
        copy_event_id(event, &mut out);
        Ok(Out::upstream(out))
    }

    fn map_voice(&self, voice: &str) -> String {
        self.voices.get(voice).cloned().unwrap_or_else(|| voice.to_owned())
    }

    fn append_audio(&mut self, event: &Value) -> Result<Out, ClientError> {
        let audio = event
            .get("audio")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid("'audio' must be a base64 string", "audio"))?;
        let bytes = B64
            .decode(audio)
            .map_err(|_| invalid("'audio' is not valid base64", "audio"))?;
        let converted = self.input.process(&bytes);
        Ok(match self.append_event(converted) {
            Some(e) => Out::upstream(e),
            None => Out::default(),
        })
    }

    fn append_event(&mut self, pcm: Vec<u8>) -> Option<Value> {
        if pcm.is_empty() {
            return None;
        }
        self.upstream_audio_in_bytes += pcm.len() as u64;
        Some(json!({ "type": "input_audio_buffer.append", "audio": B64.encode(pcm) }))
    }

    fn commit(&mut self, event: Value) -> Out {
        let tail = self.input.flush();
        let mut out = Out::default();
        out.upstream.extend(self.append_event(tail));
        out.upstream.push(event);
        out
    }

    fn create_item(&mut self, mut event: Value) -> Result<Out, ClientError> {
        let Some(Value::Array(content)) = event.pointer_mut("/item/content") else {
            return Ok(Out::upstream(event));
        };
        for part in content.iter_mut() {
            match part.get("type").and_then(Value::as_str) {
                // The beta API calls assistant text "text"; Token Plan uses "output_text".
                Some("text") => part["type"] = json!("output_text"),
                Some("input_audio") => {
                    if let Some(audio) = part.get("audio").and_then(Value::as_str) {
                        let bytes = B64
                            .decode(audio)
                            .map_err(|_| invalid("input_audio 'audio' is not valid base64", "item.content"))?;
                        let mut once = Transcoder::new(self.input_format, upstream_in());
                        let mut pcm = once.process(&bytes);
                        pcm.extend(once.flush());
                        self.upstream_audio_in_bytes += pcm.len() as u64;
                        part["audio"] = json!(B64.encode(pcm));
                    }
                }
                _ => {}
            }
        }
        Ok(Out::upstream(event))
    }

    fn create_response(&mut self, mut event: Value) -> Result<Out, ClientError> {
        let Some(Value::Object(response)) = event.get_mut("response") else {
            return Ok(Out::upstream(event));
        };
        let modalities = match self.dialect {
            Dialect::Ga => response.remove("output_modalities").map(|m| upstream_modalities(&m)),
            Dialect::Beta => response.remove("modalities").map(|m| upstream_modalities(&m)),
        };
        let voice = match self.dialect {
            Dialect::Ga => response
                .remove("audio")
                .and_then(|a| a.pointer("/output/voice").and_then(Value::as_str).map(String::from)),
            Dialect::Beta => response.remove("voice").and_then(|v| v.as_str().map(String::from)),
        };
        let mut mapped = Map::new();
        if let Some(m) = modalities {
            mapped.insert("modalities".into(), m);
        }
        if let Some(v) = voice {
            mapped.insert("voice".into(), json!(self.map_voice(&v)));
        }
        // Per-response instructions and tools are passed on; the rest (conversation, input,
        // metadata, tool_choice, token limits) has no Token Plan equivalent.
        if let Some(v) = response.remove("instructions") {
            mapped.insert("instructions".into(), v);
        }
        if let Some(tools) = response.remove("tools") {
            mapped.insert("tools".into(), nested_tools(&tools)?);
        }
        *response = mapped;
        Ok(Out::upstream(event))
    }

    // ---- upstream → client -------------------------------------------------------------

    pub fn upstream_event(&mut self, text: &str) -> Out {
        let mut event: Value = match serde_json::from_str(text) {
            Ok(v @ Value::Object(_)) => v,
            _ => {
                tracing::warn!(len = text.len(), "realtime: Token Plan sent a non-JSON event");
                return Out::default();
            }
        };
        let Some(kind) = event.get("type").and_then(Value::as_str).map(String::from) else {
            // Token Plan reports some failures (an unknown model) as a bare {code, message}.
            return Out::client(upstream_bare_error(&event));
        };
        match kind.as_str() {
            "session.created" | "session.updated" => {
                let session = event.get("session").cloned().unwrap_or_else(|| json!({}));
                event["session"] = self.client_session(&session);
                Out::client(event)
            }
            "response.audio.delta" => self.audio_delta(event),
            "response.audio.done" => self.audio_done(event),
            "conversation.item.input_audio_transcription.delta" => self.transcription_delta(event),
            "conversation.item.input_audio_transcription.completed" => {
                if let Some(id) = event.get("item_id").and_then(Value::as_str) {
                    self.transcribed.remove(id);
                }
                Out::client(event)
            }
            "response.created" | "response.done" => {
                let usage = event.pointer_mut("/response/usage").map(|u| {
                    rename_usage(u);
                    u.clone()
                });
                if let Some(r) = event.get_mut("response") {
                    self.map_response(r);
                }
                Out {
                    client: vec![event],
                    usage: usage.filter(|_| kind == "response.done"),
                    ..Out::default()
                }
            }
            _ if self.dialect == Dialect::Beta => Out::client(event),
            "conversation.item.created" => {
                let mut item = event.get("item").cloned().unwrap_or_else(|| json!({}));
                ga_item(&mut item);
                let completed = item.get("status").and_then(Value::as_str) == Some("completed");
                let mut added = json!({
                    "type": "conversation.item.added",
                    "event_id": event.get("event_id"),
                    "previous_item_id": event.get("previous_item_id"),
                    "item": item,
                });
                let mut out = Vec::new();
                if completed {
                    let mut done = added.clone();
                    done["type"] = json!("conversation.item.done");
                    done["event_id"] = json!(new_event_id());
                    out.push(std::mem::take(&mut added));
                    out.push(done);
                } else {
                    out.push(added);
                }
                Out {
                    client: out,
                    ..Out::default()
                }
            }
            "response.output_item.added" | "response.output_item.done" => {
                if let Some(item) = event.get_mut("item") {
                    ga_item(item);
                }
                let mut out = vec![event.clone()];
                // GA reports an assistant item's completion as conversation.item.done too.
                if kind == "response.output_item.done" {
                    out.push(json!({
                        "type": "conversation.item.done",
                        "event_id": new_event_id(),
                        "item": event.get("item"),
                    }));
                }
                Out {
                    client: out,
                    ..Out::default()
                }
            }
            "response.content_part.added" | "response.content_part.done" => {
                if let Some(part) = event.get_mut("part") {
                    ga_part(part);
                }
                Out::client(event)
            }
            "response.text.delta" | "response.text.done" => {
                event["type"] = json!(kind.replace("response.text.", "response.output_text."));
                Out::client(event)
            }
            "response.audio_transcript.delta" | "response.audio_transcript.done" => {
                event["type"] = json!(kind.replace("response.audio_transcript.", "response.output_audio_transcript."));
                Out::client(event)
            }
            _ => Out::client(event),
        }
    }

    fn audio_event_type(&self, beta: &'static str, ga: &'static str) -> &'static str {
        match self.dialect {
            Dialect::Beta => beta,
            Dialect::Ga => ga,
        }
    }

    fn audio_delta(&mut self, mut event: Value) -> Out {
        let Some(delta) = event.get("delta").and_then(Value::as_str).map(String::from) else {
            return Out::default();
        };
        let delta = delta.as_str();
        event["type"] = json!(self.audio_event_type("response.audio.delta", "response.output_audio.delta"));
        if self.output.is_passthrough() {
            self.upstream_audio_out_bytes += base64_decoded_len(delta) as u64;
            return Out::client(event);
        }
        let Ok(pcm) = B64.decode(delta) else {
            tracing::warn!("realtime: Token Plan sent audio that is not base64");
            return Out::default();
        };
        self.upstream_audio_out_bytes += pcm.len() as u64;
        let converted = self.output.process(&pcm);
        if converted.is_empty() {
            return Out::default();
        }
        event["delta"] = json!(B64.encode(converted));
        Out::client(event)
    }

    fn audio_done(&mut self, mut event: Value) -> Out {
        let mut out = Out::default();
        let tail = self.output.flush();
        if !tail.is_empty() {
            let mut delta = event.clone();
            delta["type"] = json!(self.audio_event_type("response.audio.delta", "response.output_audio.delta"));
            delta["event_id"] = json!(new_event_id());
            delta["delta"] = json!(B64.encode(tail));
            out.client.push(delta);
        }
        event["type"] = json!(self.audio_event_type("response.audio.done", "response.output_audio.done"));
        out.client.push(event);
        out
    }

    /// Token Plan sends the finalised `text` so far plus a tentative `stash`; OpenAI sends
    /// only new text as `delta`. Upstream `text` may be cumulative or incremental, so both are
    /// handled; `stash` is kept as an extra field for clients that show live captions.
    fn transcription_delta(&mut self, mut event: Value) -> Out {
        let item = event
            .get("item_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let text = event.get("text").and_then(Value::as_str).unwrap_or_default().to_owned();
        let sent = self.transcribed.entry(item).or_default();
        let cumulative = !sent.is_empty() && text.starts_with(sent.as_str());
        let delta = if cumulative {
            text[sent.len()..].to_owned()
        } else {
            text.clone()
        };
        if cumulative {
            *sent = text;
        } else {
            sent.push_str(&delta);
        }
        let stash = event.get("stash").cloned();
        let map = event.as_object_mut().expect("checked to be an object");
        map.remove("text");
        map.remove("obfuscation");
        map.insert("delta".into(), json!(delta));
        if delta.is_empty() && stash.as_ref().and_then(Value::as_str).is_none_or(str::is_empty) {
            return Out::default();
        }
        Out::client(event)
    }

    fn map_response(&self, response: &mut Value) {
        let Some(r) = response.as_object_mut() else { return };
        if let Some(Value::Array(items)) = r.get_mut("output") {
            for item in items.iter_mut() {
                match self.dialect {
                    Dialect::Ga => ga_item(item),
                    Dialect::Beta => beta_item(item),
                }
            }
        }
        let voice = r.remove("voice");
        let voice = self.requested_voice.clone().map(Value::from).or(voice);
        if self.dialect == Dialect::Beta {
            if let Some(v) = voice {
                r.insert("voice".into(), v);
            }
            r.insert("output_audio_format".into(), json!(self.output_format.to_beta()));
            return;
        }
        let modalities = r.remove("modalities").unwrap_or_else(|| json!(["text", "audio"]));
        r.insert("output_modalities".into(), client_modalities(&modalities));
        r.insert(
            "audio".into(),
            json!({ "output": { "format": self.output_format.to_ga(), "voice": voice } }),
        );
    }

    /// Token Plan's session object in the client's dialect, with the client's formats, voice
    /// and model name.
    fn client_session(&self, up: &Value) -> Value {
        let get = |k: &str| up.get(k).cloned().unwrap_or(Value::Null);
        let voice = self
            .requested_voice
            .clone()
            .map(Value::from)
            .unwrap_or_else(|| get("voice"));
        let tools = up.get("tools").map(flat_tools).unwrap_or_else(|| json!([]));
        let turn_detection = openai_turn_detection(&get("turn_detection"));
        let transcription = up
            .get("input_audio_transcription")
            .cloned()
            .unwrap_or_else(|| json!(null));
        let speed = up.get("speech_rate").cloned().unwrap_or(json!(1.0));
        let modalities = up
            .get("modalities")
            .cloned()
            .unwrap_or_else(|| json!(["text", "audio"]));
        let mut s = match self.dialect {
            Dialect::Ga => json!({
                "type": "realtime",
                "object": "realtime.session",
                "id": get("id"),
                "model": self.client_model,
                "output_modalities": client_modalities(&modalities),
                "instructions": up.get("instructions").cloned().unwrap_or(json!("")),
                "audio": {
                    "input": {
                        "format": self.input_format.to_ga(),
                        "transcription": transcription,
                        "noise_reduction": null,
                        "turn_detection": turn_detection,
                    },
                    "output": { "format": self.output_format.to_ga(), "voice": voice, "speed": speed },
                },
                "tools": tools,
                "tool_choice": "auto",
                "max_output_tokens": "inf",
            }),
            Dialect::Beta => json!({
                "id": get("id"),
                "object": "realtime.session",
                "model": self.client_model,
                "modalities": modalities,
                "instructions": up.get("instructions").cloned().unwrap_or(json!("")),
                "voice": voice,
                "input_audio_format": self.input_format.to_beta(),
                "output_audio_format": self.output_format.to_beta(),
                "input_audio_transcription": transcription,
                "turn_detection": turn_detection,
                "tools": tools,
                "tool_choice": "auto",
                "temperature": 0.8,
                "max_response_output_tokens": "inf",
                "speed": speed,
            }),
        };
        // Token Plan extras the client set stay visible.
        for key in NATIVE_SESSION_FIELDS {
            if let Some(v) = up.get(*key) {
                s[*key] = v.clone();
            }
        }
        s
    }
}

// ---- session.update parsing -------------------------------------------------------------

/// A client `session.update` reduced to what Token Plan takes plus what the gateway handles.
#[derive(Default)]
struct Patch {
    upstream: Map<String, Value>,
    voice: Option<String>,
    input_format: Option<AudioFormat>,
    output_format: Option<AudioFormat>,
}

fn ga_session_patch(s: &Map<String, Value>) -> Result<Patch, ClientError> {
    let mut p = Patch::default();
    if let Some(t) = s.get("type").and_then(Value::as_str)
        && t != "realtime"
    {
        return Err(unsupported(
            "only realtime sessions are supported (session.type 'realtime')",
            "session.type",
        ));
    }
    if let Some(m) = s.get("output_modalities") {
        p.upstream
            .insert("modalities".into(), checked_modalities(m, "session.output_modalities")?);
    }
    if let Some(i) = s.get("instructions") {
        p.upstream.insert("instructions".into(), i.clone());
    }
    if let Some(input) = s.get("audio").and_then(|a| a.get("input")) {
        if let Some(f) = input.get("format") {
            p.input_format = Some(AudioFormat::from_ga(f).map_err(|m| invalid(&m, "session.audio.input.format"))?);
        }
        if let Some(t) = input.get("transcription") {
            add_transcription(&mut p, t);
        }
        if let Some(td) = input.get("turn_detection") {
            p.upstream.insert(
                "turn_detection".into(),
                upstream_turn_detection(td, "session.audio.input.turn_detection")?,
            );
        }
    }
    if let Some(output) = s.get("audio").and_then(|a| a.get("output")) {
        if let Some(f) = output.get("format") {
            p.output_format = Some(AudioFormat::from_ga(f).map_err(|m| invalid(&m, "session.audio.output.format"))?);
        }
        if let Some(v) = output.get("voice") {
            p.voice = Some(voice_name(v, "session.audio.output.voice")?);
        }
        if let Some(speed) = output.get("speed").and_then(Value::as_f64) {
            p.upstream
                .insert("speech_rate".into(), json!(speed.clamp(SPEECH_RATE.0, SPEECH_RATE.1)));
        }
    }
    common_fields(&mut p, s)?;
    Ok(p)
}

fn beta_session_patch(s: &Map<String, Value>) -> Result<Patch, ClientError> {
    let mut p = Patch::default();
    if let Some(m) = s.get("modalities") {
        p.upstream
            .insert("modalities".into(), checked_modalities(m, "session.modalities")?);
    }
    if let Some(i) = s.get("instructions") {
        p.upstream.insert("instructions".into(), i.clone());
    }
    if let Some(v) = s.get("voice") {
        p.voice = Some(voice_name(v, "session.voice")?);
    }
    for (key, slot) in [
        ("input_audio_format", &mut p.input_format),
        ("output_audio_format", &mut p.output_format),
    ] {
        if let Some(f) = s.get(key) {
            let name = f.as_str().ok_or_else(|| invalid("must be a string", key))?;
            *slot = Some(AudioFormat::from_beta(name).map_err(|m| invalid(&m, key))?);
        }
    }
    if let Some(t) = s.get("input_audio_transcription") {
        add_transcription(&mut p, t);
    }
    if let Some(td) = s.get("turn_detection") {
        p.upstream.insert(
            "turn_detection".into(),
            upstream_turn_detection(td, "session.turn_detection")?,
        );
    }
    if let Some(speed) = s.get("speed").and_then(Value::as_f64) {
        p.upstream
            .insert("speech_rate".into(), json!(speed.clamp(SPEECH_RATE.0, SPEECH_RATE.1)));
    }
    common_fields(&mut p, s)?;
    Ok(p)
}

/// Tools, tool choice and Token Plan's own fields, the same in both dialects.
fn common_fields(p: &mut Patch, s: &Map<String, Value>) -> Result<(), ClientError> {
    if let Some(tools) = s.get("tools") {
        p.upstream.insert("tools".into(), nested_tools(tools)?);
    }
    match s.get("tool_choice") {
        None | Some(Value::Null) => {}
        Some(Value::String(c)) if c == "auto" => {}
        Some(_) => {
            return Err(unsupported(
                "Token Plan decides when to call tools; only tool_choice 'auto' is supported",
                "session.tool_choice",
            ));
        }
    }
    for key in NATIVE_SESSION_FIELDS {
        if let Some(v) = s.get(*key) {
            p.upstream.insert((*key).into(), v.clone());
        }
    }
    Ok(())
}

fn checked_modalities(m: &Value, param: &str) -> Result<Value, ClientError> {
    let list = m.as_array().ok_or_else(|| invalid("must be an array", param))?;
    if list.iter().any(|x| !matches!(x.as_str(), Some("text" | "audio"))) {
        return Err(invalid("modalities are 'text' and 'audio'", param));
    }
    Ok(upstream_modalities(m))
}

/// Token Plan always sends a transcript with audio, so any request with audio is both.
fn upstream_modalities(m: &Value) -> Value {
    let audio = m.as_array().is_some_and(|l| l.iter().any(|x| x == "audio"));
    if audio {
        json!(["text", "audio"])
    } else {
        json!(["text"])
    }
}

/// GA has one output modality: audio (with a transcript) or text.
fn client_modalities(m: &Value) -> Value {
    let audio = m.as_array().is_some_and(|l| l.iter().any(|x| x == "audio"));
    if audio { json!(["audio"]) } else { json!(["text"]) }
}

fn voice_name(v: &Value, param: &str) -> Result<String, ClientError> {
    match v {
        Value::String(s) if !s.is_empty() => Ok(s.clone()),
        // GA custom voices: {"id": "..."}; Token Plan takes a cloned voice's id as the name.
        Value::Object(o) => o
            .get("id")
            .and_then(Value::as_str)
            .map(String::from)
            .ok_or_else(|| invalid("a custom voice needs an 'id'", param)),
        _ => Err(invalid("voice must be a name or {id}", param)),
    }
}

/// `{model, language, prompt}` → Token Plan's `{language}` (its ASR model is fixed). Hotwords
/// (`corpus`) pass through. `null` (no transcription) has no upstream switch and is ignored.
fn add_transcription(p: &mut Patch, t: &Value) {
    let Value::Object(t) = t else { return };
    let mut up = Map::new();
    for key in ["language", "corpus"] {
        if let Some(v) = t.get(key).filter(|v| !v.is_null()) {
            up.insert(key.into(), v.clone());
        }
    }
    if !up.is_empty() {
        p.upstream.insert("input_audio_transcription".into(), Value::Object(up));
    }
}

fn upstream_turn_detection(td: &Value, param: &str) -> Result<Value, ClientError> {
    let Value::Object(o) = td else {
        return if td.is_null() {
            Ok(Value::Null)
        } else {
            Err(invalid("turn_detection must be an object or null", param))
        };
    };
    let mut up = Map::new();
    match o.get("type").and_then(Value::as_str).unwrap_or("server_vad") {
        "server_vad" => {
            up.insert("type".into(), json!("server_vad"));
            if let Some(t) = o.get("threshold").and_then(Value::as_f64) {
                up.insert("threshold".into(), json!(t.clamp(-1.0, 1.0)));
            }
            if let Some(ms) = o.get("silence_duration_ms").and_then(Value::as_u64) {
                up.insert(
                    "silence_duration_ms".into(),
                    json!(ms.clamp(SILENCE_MS.0, SILENCE_MS.1)),
                );
            }
        }
        // OpenAI's semantic VAD and Token Plan's smart turn both judge the end of a turn by
        // meaning; smart_turn_v2 is Token Plan's recommended one.
        "semantic_vad" => {
            up.insert("type".into(), json!("smart_turn_v2"));
        }
        native @ ("smart_turn" | "smart_turn_v2") => {
            up.insert("type".into(), json!(native));
            for key in ["threshold", "voiceprint_audio_urls"] {
                if let Some(v) = o.get(key) {
                    up.insert(key.into(), v.clone());
                }
            }
        }
        other => {
            return Err(invalid(
                &format!("unknown turn_detection type {other:?}; use server_vad or semantic_vad"),
                param,
            ));
        }
    }
    Ok(Value::Object(up))
}

fn openai_turn_detection(td: &Value) -> Value {
    match td.get("type").and_then(Value::as_str) {
        None => Value::Null,
        Some("server_vad") => json!({
            "type": "server_vad",
            "threshold": td.get("threshold").cloned().unwrap_or(json!(0.5)),
            "silence_duration_ms": td.get("silence_duration_ms").cloned().unwrap_or(json!(800)),
            "prefix_padding_ms": 300,
            "create_response": true,
            "interrupt_response": true,
        }),
        Some(_) => json!({
            "type": "semantic_vad",
            "eagerness": "auto",
            "create_response": true,
            "interrupt_response": true,
        }),
    }
}

/// OpenAI's flat tools (`{type, name, description, parameters}`) → Token Plan's Chat-style
/// `{type, function: {...}}`. Tools already nested pass through.
fn nested_tools(tools: &Value) -> Result<Value, ClientError> {
    let list = tools
        .as_array()
        .ok_or_else(|| invalid("tools must be an array", "session.tools"))?;
    list.iter()
        .map(|t| {
            if t.get("type").and_then(Value::as_str) != Some("function") {
                return Err(unsupported("only function tools are supported", "session.tools"));
            }
            if t.get("function").is_some() {
                return Ok(t.clone());
            }
            let name = t
                .get("name")
                .and_then(Value::as_str)
                .ok_or_else(|| invalid("a function tool needs a 'name'", "session.tools"))?;
            let mut function = json!({ "name": name });
            for key in ["description", "parameters"] {
                if let Some(v) = t.get(key) {
                    function[key] = v.clone();
                }
            }
            Ok(json!({ "type": "function", "function": function }))
        })
        .collect::<Result<Vec<_>, _>>()
        .map(Value::Array)
}

fn flat_tools(tools: &Value) -> Value {
    let Some(list) = tools.as_array() else { return json!([]) };
    list.iter()
        .map(|t| match t.get("function") {
            Some(f) => {
                let mut flat = f.clone();
                flat["type"] = json!("function");
                flat
            }
            None => t.clone(),
        })
        .collect()
}

// ---- items and parts --------------------------------------------------------------------

fn ga_item(item: &mut Value) {
    if let Some(Value::Array(content)) = item.get_mut("content") {
        for part in content.iter_mut() {
            ga_part(part);
        }
    }
}

/// Token Plan's assistant parts are `audio` (with `text` or `transcript`) and `text`.
fn ga_part(part: &mut Value) {
    let Some(p) = part.as_object_mut() else { return };
    match p.get("type").and_then(Value::as_str) {
        Some("audio") => {
            let transcript = p.remove("transcript").or_else(|| p.remove("text")).unwrap_or(json!(""));
            p.insert("type".into(), json!("output_audio"));
            p.insert("transcript".into(), transcript);
        }
        Some("text") => {
            p.insert("type".into(), json!("output_text"));
        }
        _ => {}
    }
}

fn beta_item(item: &mut Value) {
    if let Some(Value::Array(content)) = item.get_mut("content") {
        for part in content.iter_mut() {
            if part.get("type").and_then(Value::as_str) == Some("audio")
                && part.get("transcript").is_none()
                && let Some(text) = part.as_object_mut().and_then(|p| p.remove("text"))
            {
                part["transcript"] = text;
            }
        }
    }
}

/// Token Plan says `input_tokens_details`; OpenAI says `input_token_details`.
fn rename_usage(usage: &mut Value) {
    let Some(u) = usage.as_object_mut() else { return };
    for (from, to) in [
        ("input_tokens_details", "input_token_details"),
        ("output_tokens_details", "output_token_details"),
    ] {
        if let Some(v) = u.remove(from) {
            u.insert(to.into(), v);
        }
    }
    if let Some(Value::Object(d)) = u.get_mut("input_token_details") {
        d.entry("cached_tokens").or_insert(json!(0));
    }
}

// ---- errors -----------------------------------------------------------------------------

pub struct ClientError {
    code: &'static str,
    message: String,
    param: String,
}

impl ClientError {
    fn into_event(self, event_id: Option<String>) -> Value {
        error(self.code, &self.message, Some(&self.param), event_id)
    }
}

fn invalid(message: &str, param: &str) -> ClientError {
    ClientError {
        code: "invalid_value",
        message: message.to_owned(),
        param: param.to_owned(),
    }
}

fn unsupported(message: &str, param: &str) -> ClientError {
    ClientError {
        code: "unsupported_parameter",
        message: message.to_owned(),
        param: param.to_owned(),
    }
}

pub fn new_event_id() -> String {
    format!("event_{}", &uuid::Uuid::new_v4().simple().to_string()[..20])
}

/// An OpenAI `error` event. `event_id` names the client event that caused it.
pub fn error(code: &str, message: &str, param: Option<&str>, event_id: Option<String>) -> Value {
    json!({
        "type": "error",
        "event_id": new_event_id(),
        "error": {
            "type": "invalid_request_error",
            "code": code,
            "message": message,
            "param": param,
            "event_id": event_id,
        },
    })
}

/// A server-side error event (the session cannot continue).
pub fn server_error(code: &str, message: &str) -> Value {
    let mut e = error(code, message, None, None);
    e["error"]["type"] = json!("server_error");
    e
}

fn upstream_bare_error(v: &Value) -> Value {
    let code = v.get("code").and_then(Value::as_str).unwrap_or("upstream_error");
    let message = v
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("Token Plan sent an unrecognised message");
    server_error(code, &format!("Token Plan: {message}"))
}

/// Whether a first upstream message means the session failed to start, and why.
pub fn startup_failure(text: &str) -> Option<(String, String)> {
    let v: Value = serde_json::from_str(text).ok()?;
    let field = |k: &str| v.get(k).and_then(Value::as_str).map(String::from);
    match v.get("type").and_then(Value::as_str) {
        Some("session.created") => None,
        Some("error") => Some((
            v.pointer("/error/code")
                .and_then(Value::as_str)
                .unwrap_or("upstream_error")
                .to_owned(),
            v.pointer("/error/message")
                .and_then(Value::as_str)
                .unwrap_or("unknown error")
                .to_owned(),
        )),
        Some(other) => Some((
            "unexpected_event".into(),
            format!("expected session.created, got {other}"),
        )),
        None => Some((
            field("code").unwrap_or_else(|| "upstream_error".into()),
            field("message").unwrap_or_else(|| "unknown error".into()),
        )),
    }
}

/// Decoded size of padded base64, without decoding it.
fn base64_decoded_len(b64: &str) -> usize {
    let padding = b64.bytes().rev().take_while(|&b| b == b'=').count();
    (b64.len() / 4 * 3).saturating_sub(padding)
}

fn copy_event_id(from: &Value, to: &mut Value) {
    if let Some(id) = from.get("event_id") {
        to["event_id"] = id.clone();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn voices() -> BTreeMap<String, String> {
        [("alloy", "longanqian"), ("ash", "longanlufeng")]
            .into_iter()
            .map(|(a, b)| (a.into(), b.into()))
            .collect()
    }

    fn ga() -> Translator {
        Translator::new(Dialect::Ga, "gpt-realtime".into(), voices())
    }

    fn beta() -> Translator {
        Translator::new(Dialect::Beta, "gpt-4o-realtime-preview".into(), voices())
    }

    fn up(t: &mut Translator, v: Value) -> Vec<Value> {
        t.upstream_event(&v.to_string()).client
    }

    fn client(t: &mut Translator, v: Value) -> Out {
        t.client_event(&v.to_string())
    }

    #[test]
    fn ga_session_update_is_flattened_for_token_plan() {
        let mut t = ga();
        let out = client(
            &mut t,
            json!({"type": "session.update", "event_id": "e1", "session": {
                "type": "realtime", "model": "gpt-realtime", "output_modalities": ["audio"],
                "instructions": "Be brief.",
                "audio": {
                    "input": {"format": {"type": "audio/pcm", "rate": 24000},
                              "transcription": {"model": "gpt-4o-transcribe", "language": "en"},
                              "turn_detection": {"type": "server_vad", "threshold": 0.6, "silence_duration_ms": 100, "prefix_padding_ms": 300}},
                    "output": {"format": {"type": "audio/pcmu"}, "voice": "alloy", "speed": 1.2}
                },
                "tools": [{"type": "function", "name": "get_weather", "description": "Weather", "parameters": {"type": "object"}}],
                "tool_choice": "auto", "max_output_tokens": 500, "enable_search": true
            }}),
        );
        assert!(out.client.is_empty(), "{:?}", out.client);
        assert_eq!(
            out.upstream,
            vec![json!({"type": "session.update", "event_id": "e1", "session": {
                "modalities": ["text", "audio"],
                "instructions": "Be brief.",
                "input_audio_transcription": {"language": "en"},
                "turn_detection": {"type": "server_vad", "threshold": 0.6, "silence_duration_ms": 200},
                "voice": "longanqian",
                "speech_rate": 1.2,
                "tools": [{"type": "function", "function": {"name": "get_weather", "description": "Weather", "parameters": {"type": "object"}}}],
                "enable_search": true
            }})]
        );
        assert_eq!(t.output_format, AudioFormat::Pcmu);
    }

    #[test]
    fn session_objects_come_back_in_the_clients_dialect() {
        let mut t = ga();
        client(
            &mut t,
            json!({"type": "session.update", "session": {"audio": {"output": {"voice": "alloy"}}}}),
        );
        let upstream_session = json!({"type": "session.updated", "event_id": "ev", "session": {
            "id": "sess_1", "object": "realtime.session", "model": "qwen-audio-3.0-realtime-plus",
            "modalities": ["text", "audio"], "voice": "longanqian",
            "input_audio_transcription": {"model": "fun-asr"},
            "turn_detection": {"type": "smart_turn_v2"},
            "tools": [{"type": "function", "function": {"name": "f", "parameters": {"type": "object"}}}]
        }});
        let s = &up(&mut t, upstream_session.clone())[0]["session"];
        assert_eq!(s["type"], "realtime");
        assert_eq!(s["model"], "gpt-realtime");
        assert_eq!(s["output_modalities"], json!(["audio"]));
        assert_eq!(s["audio"]["output"]["voice"], "alloy");
        assert_eq!(
            s["audio"]["input"]["format"],
            json!({"type": "audio/pcm", "rate": 24000})
        );
        assert_eq!(s["audio"]["input"]["turn_detection"]["type"], "semantic_vad");
        assert_eq!(
            s["tools"],
            json!([{"type": "function", "name": "f", "parameters": {"type": "object"}}])
        );

        let mut b = beta();
        let s = &up(&mut b, upstream_session)[0]["session"];
        assert_eq!(s["input_audio_format"], "pcm16");
        assert_eq!(s["modalities"], json!(["text", "audio"]));
        assert_eq!(s["voice"], "longanqian");
        assert_eq!(s["model"], "gpt-4o-realtime-preview");
    }

    #[test]
    fn rejects_what_token_plan_cannot_do_with_an_error_event() {
        let mut t = ga();
        for (session, param) in [
            (json!({"type": "transcription"}), "session.type"),
            (json!({"tool_choice": "required"}), "session.tool_choice"),
            (
                json!({"audio": {"input": {"format": {"type": "audio/opus"}}}}),
                "session.audio.input.format",
            ),
            (json!({"output_modalities": ["video"]}), "session.output_modalities"),
            (json!({"tools": [{"type": "mcp", "server_url": "x"}]}), "session.tools"),
        ] {
            let out = client(
                &mut t,
                json!({"type": "session.update", "event_id": "c9", "session": session}),
            );
            assert!(out.upstream.is_empty());
            assert_eq!(out.client[0]["type"], "error");
            assert_eq!(out.client[0]["error"]["param"], param);
            assert_eq!(out.client[0]["error"]["event_id"], "c9");
        }
        let out = t.client_event("not json");
        assert_eq!(out.client[0]["error"]["code"], "invalid_json");
    }

    #[test]
    fn beta_session_update_maps_formats_voice_and_vad() {
        let mut t = beta();
        let out = client(
            &mut t,
            json!({"type": "session.update", "session": {
                "modalities": ["text"], "voice": "ash", "input_audio_format": "g711_ulaw",
                "output_audio_format": "g711_alaw", "turn_detection": {"type": "semantic_vad", "eagerness": "high"},
                "temperature": 0.7
            }}),
        );
        assert_eq!(
            out.upstream[0]["session"],
            json!({"modalities": ["text"], "turn_detection": {"type": "smart_turn_v2"}, "voice": "longanlufeng"})
        );
        assert_eq!(
            (t.input_format, t.output_format),
            (AudioFormat::Pcmu, AudioFormat::Pcma)
        );
    }

    #[test]
    fn input_audio_is_resampled_to_16k_and_flushed_on_commit() {
        let mut t = ga();
        let pcm24: Vec<u8> = (0..2400i16).flat_map(|i| ((i % 100) * 100).to_le_bytes()).collect();
        let out = client(
            &mut t,
            json!({"type": "input_audio_buffer.append", "audio": B64.encode(&pcm24)}),
        );
        let sent = B64.decode(out.upstream[0]["audio"].as_str().unwrap()).unwrap();
        assert_eq!(sent.len(), 1600 * 2, "100 ms at 24 kHz becomes 100 ms at 16 kHz");
        let out = client(&mut t, json!({"type": "input_audio_buffer.commit"}));
        assert_eq!(out.upstream.len(), 2, "the resampler tail goes out before the commit");
        assert_eq!(out.upstream[1]["type"], "input_audio_buffer.commit");
        let out = client(&mut t, json!({"type": "input_audio_buffer.append", "audio": "%%%"}));
        assert_eq!(out.client[0]["error"]["param"], "audio");
    }

    #[test]
    fn output_events_are_renamed_for_ga_and_kept_for_beta() {
        let delta = json!({"type": "response.audio.delta", "response_id": "r", "item_id": "i", "output_index": 0, "content_index": 0, "delta": B64.encode([0u8; 4800])});
        let mut t = ga();
        let got = up(&mut t, delta.clone());
        assert_eq!(got[0]["type"], "response.output_audio.delta");
        assert_eq!(got[0]["delta"], delta["delta"], "24 kHz PCM passes through untouched");
        assert_eq!(
            up(
                &mut t,
                json!({"type": "response.audio_transcript.delta", "delta": "Hi"})
            )[0]["type"],
            "response.output_audio_transcript.delta"
        );
        assert_eq!(
            up(&mut t, json!({"type": "response.text.done", "text": "Hi"}))[0]["type"],
            "response.output_text.done"
        );
        assert_eq!(t.audio_seconds().1, 0.1);

        let mut b = beta();
        assert_eq!(up(&mut b, delta)[0]["type"], "response.audio.delta");
        assert_eq!(
            up(&mut b, json!({"type": "response.text.done", "text": "Hi"}))[0]["type"],
            "response.text.done"
        );
    }

    #[test]
    fn g711_output_is_transcoded_with_its_tail_flushed() {
        let mut t = ga();
        client(
            &mut t,
            json!({"type": "session.update", "session": {"audio": {"output": {"format": {"type": "audio/pcmu"}}}}}),
        );
        let pcm: Vec<u8> = (0..2400i16).flat_map(|i| ((i % 50) * 200).to_le_bytes()).collect();
        let got = up(
            &mut t,
            json!({"type": "response.audio.delta", "delta": B64.encode(&pcm)}),
        );
        let body = B64.decode(got[0]["delta"].as_str().unwrap()).unwrap().len();
        let done = up(&mut t, json!({"type": "response.audio.done", "item_id": "i"}));
        assert_eq!(done.len(), 2);
        assert_eq!(done[0]["type"], "response.output_audio.delta");
        assert_eq!(done[1]["type"], "response.output_audio.done");
        let tail = B64.decode(done[0]["delta"].as_str().unwrap()).unwrap().len();
        assert!(
            (body + tail) as i64 - 800 >= 0 && body + tail <= 820,
            "{body} + {tail} µ-law bytes for 100 ms"
        );
    }

    #[test]
    fn items_and_parts_follow_ga_names() {
        let mut t = ga();
        let got = up(
            &mut t,
            json!({"type": "conversation.item.created", "event_id": "e", "previous_item_id": null, "item": {
                "id": "item_u", "type": "message", "status": "completed", "role": "user", "content": [{"type": "input_audio"}]}}),
        );
        assert_eq!(
            got.iter().map(|e| e["type"].as_str().unwrap()).collect::<Vec<_>>(),
            ["conversation.item.added", "conversation.item.done"]
        );
        let got = up(
            &mut t,
            json!({"type": "response.output_item.done", "item": {"id": "a", "type": "message", "role": "assistant", "status": "completed",
                "content": [{"type": "audio", "text": "Hello"}]}}),
        );
        assert_eq!(
            got[0]["item"]["content"][0],
            json!({"type": "output_audio", "transcript": "Hello"})
        );
        assert_eq!(got[1]["type"], "conversation.item.done");
        let got = up(
            &mut t,
            json!({"type": "response.content_part.added", "part": {"type": "text", "text": ""}}),
        );
        assert_eq!(got[0]["part"]["type"], "output_text");
    }

    #[test]
    fn response_done_reports_ga_usage_and_modalities() {
        let mut t = ga();
        let out = t.upstream_event(
            &json!({"type": "response.done", "response": {"id": "r", "status": "completed", "modalities": ["text", "audio"], "voice": "longanqian",
                "output": [{"type": "message", "content": [{"type": "audio", "transcript": "Hi"}]}],
                "usage": {"total_tokens": 10, "input_tokens": 7, "output_tokens": 3, "input_tokens_details": {"text_tokens": 5, "audio_tokens": 2}, "output_tokens_details": {"audio_tokens": 3}}}})
            .to_string(),
        );
        let r = &out.client[0]["response"];
        assert_eq!(r["output_modalities"], json!(["audio"]));
        assert_eq!(r["audio"]["output"]["voice"], "longanqian");
        assert_eq!(r["output"][0]["content"][0]["type"], "output_audio");
        assert_eq!(
            r["usage"]["input_token_details"],
            json!({"text_tokens": 5, "audio_tokens": 2, "cached_tokens": 0})
        );
        assert_eq!(out.usage.unwrap()["total_tokens"], 10);
    }

    #[test]
    fn transcription_deltas_carry_only_new_text() {
        let mut t = ga();
        let ev = |text: &str, stash: &str| json!({"type": "conversation.item.input_audio_transcription.delta", "item_id": "u1", "content_index": 0, "text": text, "stash": stash, "obfuscation": "x"});
        let got = up(&mut t, ev("", "What"));
        assert_eq!(
            (got[0]["delta"].as_str(), got[0]["stash"].as_str()),
            (Some(""), Some("What"))
        );
        assert!(got[0].get("obfuscation").is_none());
        assert_eq!(up(&mut t, ev("What is", ""))[0]["delta"], "What is");
        // Cumulative upstream text: only the new part.
        assert_eq!(up(&mut t, ev("What is the weather", ""))[0]["delta"], " the weather");
        assert!(up(&mut t, ev("", "")).is_empty(), "nothing new, nothing sent");
    }

    #[test]
    fn local_acks_and_passthrough() {
        let mut t = ga();
        let out = client(
            &mut t,
            json!({"type": "conversation.item.truncate", "item_id": "a", "content_index": 0, "audio_end_ms": 1500}),
        );
        assert!(out.upstream.is_empty());
        assert_eq!(out.client[0]["type"], "conversation.item.truncated");
        assert_eq!(out.client[0]["audio_end_ms"], 1500);
        let out = client(&mut t, json!({"type": "response.cancel"}));
        assert_eq!(out.upstream[0], json!({"type": "response.cancel"}));
        let out = client(
            &mut t,
            json!({"type": "response.create", "response": {"output_modalities": ["text"], "audio": {"output": {"voice": "ash"}}, "conversation": "none", "instructions": "Short."}}),
        );
        assert_eq!(
            out.upstream[0]["response"],
            json!({"modalities": ["text"], "voice": "longanlufeng", "instructions": "Short."})
        );
        let out = client(
            &mut t,
            json!({"type": "conversation.item.create", "item": {"type": "message", "role": "assistant", "content": [{"type": "text", "text": "Earlier reply"}]}}),
        );
        assert_eq!(out.upstream[0]["item"]["content"][0]["type"], "output_text");
    }

    #[test]
    fn bare_upstream_errors_become_error_events() {
        let mut t = ga();
        let got = up(
            &mut t,
            json!({"code": "InvalidParameter", "message": "Model not exist.", "request_id": "r"}),
        );
        assert_eq!(got[0]["type"], "error");
        assert_eq!(got[0]["error"]["type"], "server_error");
        assert_eq!(got[0]["error"]["code"], "InvalidParameter");
        assert_eq!(
            startup_failure(r#"{"code":"InvalidParameter","message":"Model not exist."}"#),
            Some(("InvalidParameter".into(), "Model not exist.".into()))
        );
        assert_eq!(startup_failure(r#"{"type":"session.created","session":{}}"#), None);
    }
}
