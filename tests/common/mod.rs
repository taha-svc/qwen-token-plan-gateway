//! Test harness: a fake Token Plan (native + compatible-mode routes) and a fake OSS result host,
//! answering with the shapes recorded live in P0 (`tests/fixtures/p0_*.json`), plus the real
//! gateway on an ephemeral port.

#![allow(dead_code)]

mod scripted_chat;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use serde_json::{Value, json};

pub const UPSTREAM_KEY: &str = "sk-sp-test-upstream-key";
pub const CLIENT_KEY: &str = "client-key-0123456789";
pub const OTHER_KEY: &str = "client-key-other-9876543210";

pub fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name),
    )
    .expect("fixture")
}

#[derive(Clone, Debug)]
pub struct Seen {
    pub path: String,
    pub auth: String,
    pub headers: HeaderMap,
    pub body: Value,
}

#[derive(Default)]
pub struct FakeState {
    pub seen: Mutex<Vec<Seen>>,
    /// Task polls answered so far, per task id; the fake moves PENDING → RUNNING → SUCCEEDED.
    pub polls: Mutex<std::collections::HashMap<String, u32>>,
    pub base: Mutex<String>,
    /// Status code for the next video download from OSS (simulates an expired link).
    pub fail_video_download: Mutex<bool>,
    /// Client events the fake realtime model received; appends are reduced to `{type, bytes}`.
    pub realtime: Mutex<Vec<Value>>,
}

#[derive(Clone)]
pub struct Fake(pub Arc<FakeState>);

impl Fake {
    pub fn seen(&self) -> Vec<Seen> {
        self.0.seen.lock().unwrap().clone()
    }

    pub fn seen_at(&self, path: &str) -> Vec<Seen> {
        self.seen().into_iter().filter(|s| s.path == path).collect()
    }

    fn record(&self, path: &str, headers: &HeaderMap, body: &Bytes) -> Value {
        let body: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
        let auth = headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        self.0.seen.lock().unwrap().push(Seen {
            path: path.into(),
            auth,
            headers: headers.clone(),
            body: body.clone(),
        });
        body
    }

    pub fn realtime_events(&self) -> Vec<Value> {
        self.0.realtime.lock().unwrap().clone()
    }

    /// PCM bytes appended to the fake realtime model's input buffer.
    pub fn realtime_audio_bytes(&self) -> u64 {
        self.realtime_events()
            .iter()
            .filter(|e| e["type"] == "input_audio_buffer.append")
            .map(|e| e["bytes"].as_u64().unwrap())
            .sum()
    }

    fn oss(&self, name: &str) -> String {
        format!(
            "{}/oss/{name}?Expires=4102444800&Signature=x",
            self.0.base.lock().unwrap()
        )
    }
}

fn native_error(status: StatusCode, code: &str, message: &str) -> Response {
    (
        status,
        axum::Json(json!({ "code": code, "message": message, "request_id": "req-fake" })),
    )
        .into_response()
}

fn authorized(headers: &HeaderMap) -> bool {
    headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()) == Some(&format!("Bearer {UPSTREAM_KEY}"))
}

async fn models(State(f): State<Fake>, headers: HeaderMap) -> Response {
    f.record("/compatible-mode/v1/models", &headers, &Bytes::new());
    axum::Json(json!({ "object": "list", "data": [
        { "id": "qwen3.8-max", "object": "model", "owned_by": "system" },
        { "id": "qwen-audio-3.0-tts-plus", "object": "model", "owned_by": "system" },
        { "id": "wan3.0-video", "object": "model", "owned_by": "system" }
    ]}))
    .into_response()
}

async fn chat(State(f): State<Fake>, headers: HeaderMap, body: Bytes) -> Response {
    let req = f.record("/compatible-mode/v1/chat/completions", &headers, &body);
    if !authorized(&headers) {
        return (
            StatusCode::UNAUTHORIZED,
            axum::Json(json!({ "error": { "message": "bad key" } })),
        )
            .into_response();
    }
    scripted_chat::chat_completion(&req)
}

async fn responses(State(f): State<Fake>, headers: HeaderMap, body: Bytes) -> Response {
    let req = f.record("/compatible-mode/v1/responses", &headers, &body);
    if !authorized(&headers) {
        return (
            StatusCode::UNAUTHORIZED,
            axum::Json(json!({ "error": { "message": "bad key" } })),
        )
            .into_response();
    }
    scripted_chat::response(&req)
}

/// Answers each question by type with the field shapes recorded in P0.
async fn decisions(State(f): State<Fake>, headers: HeaderMap, body: Bytes) -> Response {
    let req = f.record("/compatible-mode/v1/systemone", &headers, &body);
    if req["model"] != "decision-model" {
        return (StatusCode::NOT_FOUND, axum::Json(json!({ "error": { "message": "Model not exist.", "type": "invalid_request_error", "code": "model_not_found", "id": "r" } }))).into_response();
    }
    let mut answers = serde_json::Map::new();
    for (k, q) in req["questions"].as_object().unwrap() {
        let a = match q["type"].as_str().unwrap() {
            "noul" => json!({ "type": "noul", "noul": 0.97 }),
            "choice" => {
                let keys: Vec<&String> = q["criteria"].as_object().unwrap().keys().collect();
                let mut probs = serde_json::Map::new();
                for (i, key) in keys.iter().enumerate() {
                    probs.insert(
                        (*key).clone(),
                        json!(if i == 0 { 0.9 } else { 0.1 / (keys.len() - 1) as f64 }),
                    );
                }
                json!({ "type": "choice", "choice": keys[0], "confidence": 0.8, "probabilities": probs })
            }
            "score" => {
                let n = q["criteria"].as_array().unwrap().len();
                let probs: serde_json::Map<String, Value> = (0..n)
                    .map(|i| (i.to_string(), json!(if i == n - 1 { 1.0 } else { 0.0 })))
                    .collect();
                json!({ "type": "score", "score": (n - 1) as f64, "confidence": 0.7, "probabilities": probs })
            }
            _ => continue,
        };
        answers.insert(k.clone(), a);
    }
    axum::Json(json!({ "model": "decision-model", "answers": answers, "usage": { "input_tokens": 96, "total_tokens": 96 }, "latency_ms": 80.0 })).into_response()
}

async fn tts(State(f): State<Fake>, headers: HeaderMap, body: Bytes) -> Response {
    let req = f.record("/api/v1/services/audio/tts/SpeechSynthesizer", &headers, &body);
    if req["model"] != "qwen-audio-3.0-tts-plus" {
        return native_error(StatusCode::NOT_FOUND, "InvalidParameter", "Model not exist.");
    }
    if req["input"]["voice"] == "loongjohn" {
        return native_error(
            StatusCode::BAD_REQUEST,
            "InvalidParameter",
            "[cosyvoice:]Engine error [411]: TTS speak operation failed",
        );
    }
    let format = req["input"]["format"].as_str().unwrap_or("wav").to_owned();
    if headers.get("x-dashscope-sse").is_some() {
        let audio = if format == "mp3" {
            fixture("tts_sample.mp3")
        } else {
            fixture("tone.wav")[44..].to_vec()
        };
        let mut out = String::from(
            "id:1\nevent:result\n:HTTP_STATUS/200\ndata:{\"output\":{\"type\":\"sentence-begin\",\"audio\":{\"data\":\"\"},\"finish_reason\":\"null\"}}\n\n",
        );
        for chunk in audio.chunks(20_000) {
            out.push_str(&format!("data:{}\n\n", json!({ "output": { "type": "sentence-synthesis", "audio": { "data": B64.encode(chunk) }, "finish_reason": "null" } })));
        }
        out.push_str(&format!("data:{}\n\n", json!({ "output": { "audio": { "data": "", "url": f.oss(&format!("speech.{format}")) }, "finish_reason": "stop" }, "usage": { "input_tokens": 15, "output_tokens": 54, "total_tokens": 69, "characters": 63 } })));
        return ([(header::CONTENT_TYPE, "text/event-stream;charset=utf-8")], out).into_response();
    }
    axum::Json(json!({ "output": { "audio": { "data": "", "id": "audio_1", "expires_at": 4102444800u64, "url": f.oss(&format!("speech.{format}")) }, "finish_reason": "stop" },
        "usage": { "input_tokens": 15, "output_tokens": 54, "total_tokens": 69, "characters": 63 }, "request_id": "r" }))
    .into_response()
}

async fn multimodal(State(f): State<Fake>, headers: HeaderMap, body: Bytes) -> Response {
    let req = f.record(
        "/api/v1/services/aigc/multimodal-generation/generation",
        &headers,
        &body,
    );
    let model = req["model"].as_str().unwrap_or_default();
    if model.contains("-asr") {
        let content = &req["input"]["messages"][0]["content"];
        let audio = content
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["type"] == "input_audio")
            .unwrap();
        let n = f
            .seen_at("/api/v1/services/aigc/multimodal-generation/generation")
            .len();
        let mut resp: Value =
            serde_json::from_slice::<Value>(&fixture("p0_asr.json")).unwrap()["asr_mp3"]["body"].clone();
        // The recorded fixture answers for the recorded audio; anything else is a chunk of a
        // long file, answered with its arrival number.
        if !audio["input_audio"]["data"]
            .as_str()
            .unwrap()
            .ends_with(&B64.encode(fixture("tts_sample.mp3")))
        {
            resp["output"] = json!({ "text": format!("chunk {n}. ") });
        }
        return axum::Json(resp).into_response();
    }
    if model.starts_with("qwen-image") || model.starts_with("wan2.7-image") {
        let n = req["parameters"]["n"].as_u64().unwrap_or(1);
        let content: Vec<Value> = (0..n)
            .map(|_| json!({ "type": "image", "image": f.oss("image.png") }))
            .collect();
        return axum::Json(json!({ "request_id": "r", "output": { "choices": [{ "message": { "content": content, "role": "assistant" }, "finish_reason": "stop" }] },
            "usage": { "output_height": 64, "output_width": 64, "output_image_count": n } }))
        .into_response();
    }
    native_error(StatusCode::NOT_FOUND, "InvalidParameter", "Model not exist.")
}

async fn video_submit(State(f): State<Fake>, headers: HeaderMap, body: Bytes) -> Response {
    f.record(
        "/api/v1/services/aigc/video-generation/video-synthesis",
        &headers,
        &body,
    );
    if headers.get("x-dashscope-async").and_then(|v| v.to_str().ok()) != Some("enable") {
        return native_error(StatusCode::BAD_REQUEST, "InvalidParameter", "async header required");
    }
    let id = uuid::Uuid::new_v4().to_string();
    axum::Json(json!({ "request_id": "r", "output": { "task_id": id, "task_status": "PENDING" } })).into_response()
}

async fn task(State(f): State<Fake>, Path(id): Path<String>) -> Response {
    let n = {
        let mut polls = f.0.polls.lock().unwrap();
        let n = polls.entry(id.clone()).or_insert(0);
        *n += 1;
        *n
    };
    let status = match n {
        1 => "RUNNING",
        _ => "SUCCEEDED",
    };
    let mut out = json!({ "task_id": id, "task_status": status });
    if status == "SUCCEEDED" {
        out["video_url"] = json!(f.oss("video.mp4"));
    }
    axum::Json(json!({ "request_id": "r", "output": out })).into_response()
}

async fn oss(State(f): State<Fake>, Path(name): Path<String>) -> Response {
    let (bytes, ct) = match name.as_str() {
        "speech.mp3" => (fixture("tts_sample.mp3"), "audio/mpeg"),
        "speech.wav" => (fixture("tone.wav"), "audio/wav"),
        "speech.opus" => (fixture("tone.opus"), "audio/ogg"),
        "image.png" => (fixture("tiny.png"), "image/png"),
        "video.mp4" if *f.0.fail_video_download.lock().unwrap() => return StatusCode::FORBIDDEN.into_response(),
        "video.mp4" => (fixture("clip.mp4"), "video/mp4"),
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    ([(header::CONTENT_TYPE, ct)], bytes).into_response()
}

/// Events recorded live in B0 (`tests/fixtures/realtime_b0.jsonl`) for one probe step, with
/// each audio placeholder (`"<N bytes>"`) replaced by N bytes of PCM.
pub fn b0_events(tag: &str) -> Vec<Value> {
    String::from_utf8(fixture("realtime_b0.jsonl"))
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .filter(|row| row["tag"] == tag)
        .map(|row| {
            let mut ev = row["ev"].clone();
            if ev["type"] == "response.audio.delta" {
                let n: usize = ev["delta"]
                    .as_str()
                    .unwrap()
                    .trim_matches(|c| c == '<' || c == '>')
                    .trim_end_matches(" bytes")
                    .parse()
                    .unwrap();
                let pcm: Vec<u8> = (0..n).map(|i| (i % 251) as u8).collect();
                ev["delta"] = json!(B64.encode(pcm));
            }
            ev
        })
        .collect()
}

/// System voices the fake realtime model accepts (a few of the real list).
const REALTIME_VOICES: [&str; 4] = ["longanqian", "longanlufeng", "longanlingxin", "echo"];

async fn realtime(
    State(f): State<Fake>,
    axum::extract::Query(q): axum::extract::Query<std::collections::HashMap<String, String>>,
    headers: HeaderMap,
    ws: axum::extract::ws::WebSocketUpgrade,
) -> Response {
    if !authorized(&headers) {
        return native_error(StatusCode::UNAUTHORIZED, "InvalidApiKey", "Invalid API-key provided.");
    }
    let model = q.get("model").cloned().unwrap_or_default();
    ws.on_upgrade(move |socket| fake_realtime_session(f, model, socket))
}

/// Plays Token Plan's realtime model from the B0 recording: speech (≥ 1 s of input) gets the
/// recorded turn (a function call when tools are set, else a spoken answer), a function result
/// plus `response.create` gets the recorded follow-up, a typed message the recorded text reply,
/// and a push-to-talk commit is acknowledged.
/// `test.drop` drops the connection without a close frame; `test.close` closes it cleanly.
async fn fake_realtime_session(f: Fake, model: String, mut socket: axum::extract::ws::WebSocket) {
    use axum::extract::ws::Message;
    async fn send(socket: &mut axum::extract::ws::WebSocket, v: &Value) {
        let _ = socket.send(Message::Text(v.to_string().into())).await;
    }
    if model != "qwen-audio-3.0-realtime-plus" {
        send(
            &mut socket,
            &json!({"code": "InvalidParameter", "message": "Model not exist.", "request_id": "r"}),
        )
        .await;
        return;
    }
    let turn = b0_events("turn");
    let (turn2, turn3) = (b0_events("turn2"), b0_events("turn3"));
    let from = |events: &[Value], ty: &str| -> Vec<Value> {
        let i = events.iter().position(|e| e["type"] == ty).unwrap();
        events[i..].to_vec()
    };
    let mut session = turn[0]["session"].clone();
    send(&mut socket, &turn[0]).await;
    let (mut audio, mut spoke, mut last_item) = (0usize, false, String::new());
    while let Some(Ok(msg)) = socket.recv().await {
        let Message::Text(text) = msg else { continue };
        let ev: Value = serde_json::from_str(text.as_str()).unwrap();
        let kind = ev["type"].as_str().unwrap_or_default().to_owned();
        let logged = if kind == "input_audio_buffer.append" {
            let n = B64.decode(ev["audio"].as_str().unwrap()).unwrap().len();
            audio += n;
            json!({"type": kind, "bytes": n})
        } else {
            ev.clone()
        };
        f.0.realtime.lock().unwrap().push(logged);
        match kind.as_str() {
            "session.update" => {
                if let Some(v) = ev["session"]["voice"].as_str().filter(|v| !REALTIME_VOICES.contains(v)) {
                    send(&mut socket, &json!({"type": "error", "event_id": "event_v", "error": {"type": "invalid_request_error", "code": "invalid_value", "message": format!("Unsupported voice: '{v}'."), "param": "session.update"}})).await;
                    continue;
                }
                for (k, v) in ev["session"].as_object().unwrap() {
                    session[k] = v.clone();
                }
                send(
                    &mut socket,
                    &json!({"type": "session.updated", "event_id": "event_u", "session": session}),
                )
                .await;
            }
            "input_audio_buffer.append" if !spoke && audio >= 32_000 => {
                spoke = true;
                let start = turn
                    .iter()
                    .position(|e| e["type"] == "input_audio_buffer.speech_started")
                    .unwrap();
                let user_end = turn.iter().position(|e| e["type"] == "response.created").unwrap();
                let mut replay = turn[start..user_end].to_vec();
                if session.get("tools").is_some() {
                    replay.extend(from(&turn, "response.created"));
                } else {
                    replay.extend(from(&turn2, "response.created"));
                }
                for e in replay {
                    send(&mut socket, &e).await;
                }
            }
            "input_audio_buffer.append" => {}
            // Push to talk (turn_detection off): the recorded acknowledgement, then the client's
            // response.create gets a reply.
            "input_audio_buffer.commit" => {
                send(&mut socket, &json!({"type": "input_audio_buffer.committed", "event_id": "event_k", "previous_item_id": null, "item_id": "item_ptt"})).await;
            }
            "conversation.item.create" => {
                last_item = ev["item"]["type"].as_str().unwrap_or_default().to_owned();
                if last_item == "function_call_output" {
                    // Recorded: the user's transcript completed just before the result's ack.
                    for e in turn2.iter().take_while(|e| e["type"] != "conversation.item.created") {
                        send(&mut socket, e).await;
                    }
                }
                let mut item = ev["item"].clone();
                item["id"] = json!("item_created");
                item["status"] = json!("completed");
                send(&mut socket, &json!({"type": "conversation.item.created", "event_id": "event_c", "previous_item_id": null, "item": item})).await;
            }
            "response.create" => {
                let events = if last_item == "function_call_output" {
                    from(&turn2, "response.created")
                } else {
                    from(&turn3, "response.created")
                };
                for e in events {
                    send(&mut socket, &e).await;
                }
            }
            "test.drop" => return,
            "test.close" => {
                let _ = socket.send(Message::Close(None)).await;
                return;
            }
            other => {
                send(&mut socket, &json!({"type": "error", "event_id": "event_e", "error": {"type": "invalid_request_error", "code": "invalid_value", "message": format!("Unsupported or unknown event type: {other}"), "param": other}})).await;
            }
        }
    }
}

pub async fn spawn_fake() -> (Fake, SocketAddr) {
    spawn_fake_on("127.0.0.1:0").await
}

/// The fake on a given address (`examples/fake_token_plan.rs` uses a fixed port).
pub async fn spawn_fake_on(addr: &str) -> (Fake, SocketAddr) {
    let fake = Fake(Arc::default());
    let app = Router::new()
        .route("/compatible-mode/v1/models", get(models))
        .route("/compatible-mode/v1/chat/completions", post(chat))
        .route("/compatible-mode/v1/responses", post(responses))
        .route("/compatible-mode/v1/systemone", post(decisions))
        .route("/api/v1/services/audio/tts/SpeechSynthesizer", post(tts))
        .route(
            "/api/v1/services/aigc/multimodal-generation/generation",
            post(multimodal),
        )
        .route(
            "/api/v1/services/aigc/video-generation/video-synthesis",
            post(video_submit),
        )
        .route("/api/v1/tasks/{id}", get(task))
        .route("/oss/{name}", get(oss))
        .route("/api-ws/v1/realtime", get(realtime))
        .layer(axum::extract::DefaultBodyLimit::disable())
        .with_state(fake.clone());
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .unwrap_or_else(|e| panic!("binding the fake Token Plan to {addr}: {e}"));
    let addr = listener.local_addr().unwrap();
    *fake.0.base.lock().unwrap() = format!("http://{addr}");
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (fake, addr)
}

pub struct Gateway {
    pub url: String,
    pub fake: Fake,
    pub client: reqwest::Client,
    pub data: std::sync::Arc<tempfile::TempDir>,
    pub state: qwen_token_plan_gateway::state::AppState,
    /// The config this gateway was built from, so `restart` can build another on the same data.
    toml: String,
}

impl Gateway {
    pub fn post(&self, path: &str) -> reqwest::RequestBuilder {
        self.client.post(format!("{}{path}", self.url)).bearer_auth(CLIENT_KEY)
    }

    pub fn get(&self, path: &str) -> reqwest::RequestBuilder {
        self.client.get(format!("{}{path}", self.url)).bearer_auth(CLIENT_KEY)
    }

    pub fn delete(&self, path: &str) -> reqwest::RequestBuilder {
        self.client
            .delete(format!("{}{path}", self.url))
            .bearer_auth(CLIENT_KEY)
    }
}

/// A gateway wired to a fresh fake upstream; `tables` (e.g. `[limits]`) are appended to the config.
pub async fn gateway_with(tables: &str) -> Gateway {
    gateway_cfg("video_poll_interval_secs = 3600", tables).await
}

/// `top` holds top-level config keys, `tables` extra TOML tables.
pub async fn gateway_cfg(top: &str, tables: &str) -> Gateway {
    let (fake, addr) = spawn_fake().await;
    let data = std::sync::Arc::new(tempfile::tempdir().unwrap());
    let toml = format!(
        r#"
{top}
listen = "127.0.0.1:0"
data_dir = "{data}"
result_hosts = ["127.0.0.1"]
[upstream]
base_url = "http://{addr}"
api_key = "{UPSTREAM_KEY}"
[auth]
api_keys = ["{CLIENT_KEY}", "{OTHER_KEY}"]
{tables}
"#,
        data = data.path().display()
    );
    serve(fake, data, toml).await
}

async fn serve(fake: Fake, data: std::sync::Arc<tempfile::TempDir>, toml: String) -> Gateway {
    let cfg = qwen_token_plan_gateway::config::Config::from_toml(&toml).unwrap();
    let (router, state) = qwen_token_plan_gateway::build(cfg).await.unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    Gateway {
        url,
        fake,
        client: reqwest::Client::new(),
        data,
        state,
        toml,
    }
}

impl Gateway {
    /// A second gateway process on the same data directory and fake upstream (a restart).
    pub async fn restart(&self) -> Gateway {
        serve(self.fake.clone(), self.data.clone(), self.toml.clone()).await
    }
}

pub async fn gateway() -> Gateway {
    gateway_with("").await
}

pub async fn error_of(resp: reqwest::Response) -> (u16, Value) {
    let status = resp.status().as_u16();
    (status, resp.json::<Value>().await.unwrap())
}
