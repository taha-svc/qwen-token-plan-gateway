//! `/v1/realtime` end to end: an OpenAI-style WebSocket client against the real gateway,
//! bridged to a fake Token Plan realtime model that replays the B0 recording.

mod common;

use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use common::*;
use futures_util::{SinkExt, StreamExt};
use qwen_token_plan_gateway::state::kind;
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{self, Message};

type Ws = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// Connects with the given query and headers; a refused handshake returns its status and body.
async fn connect(
    g: &Gateway,
    query: &str,
    headers: &[(&str, &str)],
) -> Result<(Ws, tungstenite::http::Response<Option<Vec<u8>>>), (u16, Value)> {
    let url = format!("{}/v1/realtime{query}", g.url.replacen("http://", "ws://", 1));
    let mut req = url.into_client_request().unwrap();
    for (k, v) in headers {
        req.headers_mut().insert(
            tungstenite::http::HeaderName::from_bytes(k.as_bytes()).unwrap(),
            v.parse().unwrap(),
        );
    }
    match tokio_tungstenite::connect_async(req).await {
        Ok(pair) => Ok(pair),
        Err(tungstenite::Error::Http(resp)) => {
            let body = resp.body().clone().unwrap_or_default();
            Err((
                resp.status().as_u16(),
                serde_json::from_slice(&body).unwrap_or(Value::Null),
            ))
        }
        Err(e) => panic!("connect failed: {e}"),
    }
}

const BEARER: &str = "Bearer client-key-0123456789";

async fn open(g: &Gateway, query: &str) -> Ws {
    connect(g, query, &[("authorization", BEARER)]).await.unwrap().0
}

async fn send(ws: &mut Ws, v: Value) {
    ws.send(Message::Text(v.to_string().into())).await.unwrap();
}

/// Events until one of type `last` (inclusive), failing after 5 s.
async fn until(ws: &mut Ws, last: &str) -> Vec<Value> {
    let mut seen = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let msg = tokio::time::timeout_at(deadline, ws.next())
            .await
            .unwrap_or_else(|_| panic!("no {last} within 5 s; saw {:?}", types(&seen)));
        match msg {
            Some(Ok(Message::Text(t))) => {
                let v: Value = serde_json::from_str(t.as_str()).unwrap();
                let done = v["type"] == last;
                seen.push(v);
                if done {
                    return seen;
                }
            }
            Some(Ok(Message::Close(_))) | None => panic!("closed before {last}; saw {:?}", types(&seen)),
            Some(Ok(_)) => {}
            Some(Err(e)) => panic!("socket error before {last}: {e}"),
        }
    }
}

fn types(events: &[Value]) -> Vec<String> {
    events
        .iter()
        .map(|e| e["type"].as_str().unwrap_or("?").to_owned())
        .collect()
}

fn find<'a>(events: &'a [Value], ty: &str) -> &'a Value {
    events
        .iter()
        .find(|e| e["type"] == ty)
        .unwrap_or_else(|| panic!("no {ty} in {:?}", types(events)))
}

/// `secs` of a 24 kHz PCM16 tone, base64, in 40 ms chunks.
fn speech_chunks(rate: usize, secs: f64) -> Vec<String> {
    let samples: Vec<i16> = (0..(rate as f64 * secs) as usize)
        .map(|i| (8000.0 * (i as f64 * 0.05).sin()) as i16)
        .collect();
    let bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
    bytes.chunks(rate * 2 / 25).map(|c| B64.encode(c)).collect()
}

async fn speak(ws: &mut Ws, chunks: Vec<String>) {
    for c in chunks {
        send(ws, json!({"type": "input_audio_buffer.append", "audio": c})).await;
    }
}

async fn wait_for<F: Fn() -> bool>(what: &str, f: F) {
    for _ in 0..100 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    panic!("timed out waiting for {what}");
}

#[tokio::test]
async fn ga_client_talks_calls_a_tool_and_hears_the_answer() {
    let g = gateway().await;
    let mut ws = open(&g, "?model=gpt-realtime").await;

    let created = until(&mut ws, "session.created").await;
    let s = &created[0]["session"];
    assert_eq!(
        (s["type"].as_str(), s["model"].as_str()),
        (Some("realtime"), Some("gpt-realtime"))
    );
    assert_eq!(
        s["audio"]["input"]["format"],
        json!({"type": "audio/pcm", "rate": 24000})
    );

    send(&mut ws, json!({"type": "session.update", "event_id": "client_1", "session": {
        "type": "realtime", "instructions": "Be brief.",
        "audio": {"output": {"voice": "alloy"}, "input": {"turn_detection": {"type": "server_vad", "silence_duration_ms": 500}}},
        "tools": [{"type": "function", "name": "get_weather", "description": "Weather", "parameters": {"type": "object", "properties": {"city": {"type": "string"}}}}]
    }})).await;
    let updated = until(&mut ws, "session.updated").await;
    let s = &updated[0]["session"];
    assert_eq!(
        s["audio"]["output"]["voice"], "alloy",
        "the client's voice name is reported back"
    );
    assert_eq!(s["tools"][0]["name"], "get_weather", "tools come back flat");
    let sent = g
        .fake
        .realtime_events()
        .into_iter()
        .find(|e| e["type"] == "session.update")
        .unwrap();
    assert_eq!(sent["session"]["voice"], "longanqian");
    assert_eq!(sent["session"]["tools"][0]["function"]["name"], "get_weather");
    assert_eq!(sent["event_id"], "client_1");
    assert!(sent["session"].get("audio").is_none() && sent["session"].get("type").is_none());

    // 1.2 s at 24 kHz reaches Token Plan as 1.2 s at 16 kHz.
    speak(&mut ws, speech_chunks(24_000, 1.2)).await;
    let turn = until(&mut ws, "response.done").await;
    for ty in [
        "input_audio_buffer.speech_started",
        "conversation.item.added",
        "conversation.item.done",
        "response.output_item.added",
    ] {
        find(&turn, ty);
    }
    let call = find(&turn, "response.function_call_arguments.done");
    assert_eq!(call["arguments"], "{\"city\": \"Paris\"}");
    wait_for("all audio upstream", || g.fake.realtime_audio_bytes() >= 38_000).await;
    let bytes = g.fake.realtime_audio_bytes();
    assert!((38_000..=38_400).contains(&bytes), "{bytes} bytes of 16 kHz PCM");

    send(&mut ws, json!({"type": "conversation.item.create", "item": {"type": "function_call_output", "call_id": call["call_id"], "output": "{\"temperature_c\": 18}"}})).await;
    let ack = until(&mut ws, "conversation.item.added").await;
    assert_eq!(
        find(&ack, "conversation.item.input_audio_transcription.completed")["transcript"],
        "What is the weather like in Paris right now. "
    );
    send(&mut ws, json!({"type": "response.create"})).await;
    let answer = until(&mut ws, "response.done").await;
    let audio: usize = answer
        .iter()
        .filter(|e| e["type"] == "response.output_audio.delta")
        .map(|e| B64.decode(e["delta"].as_str().unwrap()).unwrap().len())
        .sum();
    assert_eq!(audio, 222_720, "24 kHz PCM passes through byte for byte");
    assert!(
        answer.iter().all(|e| e["type"] != "response.audio.delta"),
        "beta names never reach a GA client"
    );
    assert_eq!(
        find(&answer, "response.output_audio_transcript.done")["transcript"],
        "The weather in Paris is currently sunny with a temperature of 18\u{b0}C."
    );
    let done = find(&answer, "response.done");
    assert_eq!(done["response"]["output_modalities"], json!(["audio"]));
    assert_eq!(done["response"]["usage"]["input_token_details"]["audio_tokens"], 28);

    ws.close(None).await.unwrap();
    wait_for("the session to end", || g.state.realtime.live().is_empty()).await;
    let label = qwen_token_plan_gateway::auth::label_of(&qwen_token_plan_gateway::auth::digest(CLIENT_KEY));
    assert_eq!(
        g.state.db.usage_since(&label, kind::REALTIME_TOKENS, 0).await.unwrap(),
        362.0 + 469.0
    );
    assert!(g.state.db.usage_since(&label, kind::REALTIME_SECONDS, 0).await.unwrap() > 0.0);
}

#[tokio::test]
async fn beta_clients_get_beta_events() {
    let g = gateway().await;
    let (mut ws, _) = connect(
        &g,
        "?model=gpt-4o-realtime-preview",
        &[("authorization", BEARER), ("openai-beta", "realtime=v1")],
    )
    .await
    .unwrap();
    let s = &until(&mut ws, "session.created").await[0]["session"];
    assert_eq!(
        (s["input_audio_format"].as_str(), s["model"].as_str()),
        (Some("pcm16"), Some("gpt-4o-realtime-preview"))
    );
    send(
        &mut ws,
        json!({"type": "session.update", "session": {"voice": "ash", "modalities": ["audio", "text"]}}),
    )
    .await;
    assert_eq!(until(&mut ws, "session.updated").await[0]["session"]["voice"], "ash");
    speak(&mut ws, speech_chunks(24_000, 1.2)).await;
    let turn = until(&mut ws, "response.done").await;
    find(&turn, "response.audio.delta");
    find(&turn, "response.audio_transcript.done");
    find(&turn, "conversation.item.created");
    assert!(turn.iter().all(|e| e["type"] != "response.output_audio.delta"));
}

#[tokio::test]
async fn g711_audio_is_converted_both_ways() {
    let g = gateway().await;
    let mut ws = open(&g, "").await;
    until(&mut ws, "session.created").await;
    send(
        &mut ws,
        json!({"type": "session.update", "session": {"audio": {
            "input": {"format": {"type": "audio/pcmu"}}, "output": {"format": {"type": "audio/pcmu"}}
        }}}),
    )
    .await;
    let s = &until(&mut ws, "session.updated").await[0]["session"];
    assert_eq!(s["audio"]["output"]["format"], json!({"type": "audio/pcmu"}));
    // 1.2 s of 8 kHz µ-law (one byte per sample), 20 ms frames as telephony sends them.
    for frame in vec![0xFFu8; 9_600].chunks(160) {
        send(
            &mut ws,
            json!({"type": "input_audio_buffer.append", "audio": B64.encode(frame)}),
        )
        .await;
    }
    let turn = until(&mut ws, "response.done").await;
    let ulaw: usize = turn
        .iter()
        .filter(|e| e["type"] == "response.output_audio.delta")
        .map(|e| B64.decode(e["delta"].as_str().unwrap()).unwrap().len())
        .sum();
    // 222,720 bytes of 24 kHz PCM16 = 4.64 s = 37,120 µ-law bytes at 8 kHz.
    assert!((37_100..=37_140).contains(&ulaw), "{ulaw} µ-law bytes");
    wait_for("audio upstream", || g.fake.realtime_audio_bytes() >= 38_000).await;
    assert!((38_000..=38_400).contains(&g.fake.realtime_audio_bytes()));
}

#[tokio::test]
async fn refused_connections_get_openai_errors_before_the_upgrade() {
    let g = gateway().await;
    let (status, body) = connect(&g, "", &[]).await.err().unwrap();
    assert_eq!((status, body["error"]["code"].as_str()), (401, Some("invalid_api_key")));
    let (status, _) = connect(&g, "", &[("authorization", "Bearer wrong-key-0000000000")])
        .await
        .err()
        .unwrap();
    assert_eq!(status, 401);
    let (status, body) = connect(&g, "?model=gpt-4o", &[("authorization", BEARER)])
        .await
        .err()
        .unwrap();
    assert_eq!(status, 400, "{body}");
    // A Qwen id the plan doesn't include: Token Plan answers with a bare {code, message}.
    let (status, body) = connect(&g, "?model=qwen-audio-3.0-realtime-flash", &[("authorization", BEARER)])
        .await
        .err()
        .unwrap();
    assert_eq!((status, body["error"]["code"].as_str()), (404, Some("model_not_found")));
    let plain = g.get("/v1/realtime").send().await.unwrap();
    assert_eq!(plain.status(), 426);
    assert!(
        g.state.realtime.live().is_empty(),
        "failed connections free their slots"
    );
}

#[tokio::test]
async fn a_bad_upstream_key_is_the_gateways_problem_not_the_clients() {
    let g = gateway_cfg("video_poll_interval_secs = 3600", "").await;
    // Point a second gateway at the same fake with the wrong upstream key.
    let toml = format!(
        "listen = \"127.0.0.1:0\"\ndata_dir = \"{}\"\n[upstream]\nbase_url = \"{}\"\napi_key = \"sk-sp-wrong\"\n[auth]\napi_keys = [\"{CLIENT_KEY}\"]\n",
        g.data.path().join("other").display(),
        g.fake.0.base.lock().unwrap()
    );
    let cfg = qwen_token_plan_gateway::config::Config::from_toml(&toml).unwrap();
    let (router, _) = qwen_token_plan_gateway::build(cfg).await.unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/v1/realtime", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let mut req = url.into_client_request().unwrap();
    req.headers_mut().insert("authorization", BEARER.parse().unwrap());
    match tokio_tungstenite::connect_async(req).await {
        Err(tungstenite::Error::Http(resp)) => assert_eq!(resp.status().as_u16(), 502),
        other => panic!("expected a 502, got {:?}", other.map(|_| ())),
    }
}

#[tokio::test]
async fn browsers_connect_with_a_single_use_client_secret() {
    let g = gateway().await;
    let resp = g
        .post("/v1/realtime/client_secrets")
        .json(&json!({"expires_after": {"anchor": "created_at", "seconds": 60}, "session": {"type": "realtime", "model": "gpt-realtime", "audio": {"output": {"voice": "ash"}}}}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    let secret = body["value"].as_str().unwrap().to_owned();
    assert!(secret.starts_with("ek_"));
    assert_eq!(body["session"]["model"], "gpt-realtime");

    let protocols = format!("realtime, openai-insecure-api-key.{secret}");
    let (mut ws, resp) = connect(&g, "", &[("sec-websocket-protocol", &protocols)])
        .await
        .unwrap();
    assert_eq!(resp.headers()["sec-websocket-protocol"], "realtime");
    until(&mut ws, "session.created").await;
    // The secret's settings are applied first.
    assert_eq!(
        until(&mut ws, "session.updated").await[0]["session"]["audio"]["output"]["voice"],
        "ash"
    );
    let sent = g
        .fake
        .realtime_events()
        .into_iter()
        .find(|e| e["type"] == "session.update")
        .unwrap();
    assert_eq!(sent["session"]["voice"], "longanlufeng");

    let (status, _) = connect(&g, "", &[("sec-websocket-protocol", &protocols)])
        .await
        .err()
        .unwrap();
    assert_eq!(status, 401, "a secret works once");

    let (status, body) = error_of(
        g.post("/v1/realtime/client_secrets")
            .json(&json!({"session": {"tool_choice": "required"}}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(
        (status, body["error"]["param"].as_str()),
        (400, Some("session.tool_choice"))
    );
    let (status, _) = error_of(
        g.post("/v1/realtime/client_secrets")
            .json(&json!({"expires_after": {"seconds": 5}}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, 400);

    // The beta endpoint mints the same kind of secret, for beta clients.
    let body: Value = g
        .post("/v1/realtime/sessions")
        .json(&json!({"model": "gpt-4o-realtime-preview", "voice": "alloy"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let beta_secret = body["client_secret"]["value"].as_str().unwrap();
    let protocols = format!("realtime, openai-insecure-api-key.{beta_secret}, openai-beta.realtime-v1");
    let (mut ws, _) = connect(&g, "", &[("sec-websocket-protocol", &protocols)])
        .await
        .unwrap();
    assert_eq!(
        until(&mut ws, "session.created").await[0]["session"]["input_audio_format"],
        "pcm16"
    );
}

#[tokio::test]
async fn per_key_session_limit_and_daily_cap() {
    let g = gateway_with("[limits]\nrealtime_sessions_per_key = 1\nrealtime_minutes_per_day = 1\n").await;
    let mut first = open(&g, "").await;
    until(&mut first, "session.created").await;
    let (status, body) = connect(&g, "", &[("authorization", BEARER)]).await.err().unwrap();
    assert_eq!(
        (status, body["error"]["code"].as_str()),
        (429, Some("concurrent_sessions_exceeded"))
    );
    let other = connect(&g, "", &[("authorization", "Bearer client-key-other-9876543210")]).await;
    assert!(other.is_ok(), "the limit is per key");
    first.close(None).await.unwrap();
    wait_for("the slot to free", || g.state.realtime.live().len() == 1).await;

    // 58.5 s of today's minute used: the next session gets what is left, then ends.
    let label = qwen_token_plan_gateway::auth::KeyLabel(qwen_token_plan_gateway::auth::label_of(
        &qwen_token_plan_gateway::auth::digest(CLIENT_KEY),
    ));
    g.state.record(&label, kind::REALTIME_SECONDS, 58.5).await;
    let mut ws = open(&g, "").await;
    until(&mut ws, "session.created").await;
    let expired = until(&mut ws, "error").await;
    let err = &expired.last().unwrap()["error"];
    assert_eq!(
        (err["type"].as_str(), err["code"].as_str()),
        (Some("server_error"), Some("session_expired"))
    );
    assert!(matches!(ws.next().await, Some(Ok(Message::Close(_))) | None));

    wait_for("time recorded", || g.state.realtime.live().len() == 1).await;
    let (status, body) = connect(&g, "", &[("authorization", BEARER)]).await.err().unwrap();
    assert_eq!(
        (status, body["error"]["code"].as_str()),
        (429, Some("daily_cap_exceeded"))
    );
}

#[tokio::test]
async fn bad_client_events_get_error_events_and_the_session_continues() {
    let g = gateway().await;
    let mut ws = open(&g, "").await;
    until(&mut ws, "session.created").await;
    ws.send(Message::Text("{not json".into())).await.unwrap();
    assert_eq!(until(&mut ws, "error").await[0]["error"]["code"], "invalid_json");
    ws.send(Message::Binary(vec![1, 2, 3].into())).await.unwrap();
    assert_eq!(until(&mut ws, "error").await[0]["error"]["code"], "invalid_event");
    send(
        &mut ws,
        json!({"type": "session.update", "session": {"audio": {"input": {"format": {"type": "audio/opus"}}}}}),
    )
    .await;
    assert_eq!(
        until(&mut ws, "error").await[0]["error"]["param"],
        "session.audio.input.format"
    );
    // Unknown events reach Token Plan, whose error comes back.
    send(&mut ws, json!({"type": "bogus.event"})).await;
    assert!(
        until(&mut ws, "error").await[0]["error"]["message"]
            .as_str()
            .unwrap()
            .contains("bogus.event")
    );
    // Truncation is acknowledged locally; Token Plan has no such event.
    send(
        &mut ws,
        json!({"type": "conversation.item.truncate", "item_id": "item_a", "content_index": 0, "audio_end_ms": 900}),
    )
    .await;
    assert_eq!(
        until(&mut ws, "conversation.item.truncated").await[0]["audio_end_ms"],
        900
    );
    assert!(
        g.fake
            .realtime_events()
            .iter()
            .all(|e| e["type"] != "conversation.item.truncate")
    );
    // Still usable: a typed message gets a text reply.
    send(&mut ws, json!({"type": "conversation.item.create", "item": {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "Say thanks."}]}})).await;
    until(&mut ws, "conversation.item.added").await;
    send(
        &mut ws,
        json!({"type": "response.create", "response": {"output_modalities": ["text"]}}),
    )
    .await;
    let reply = until(&mut ws, "response.done").await;
    assert_eq!(
        find(&reply, "response.output_text.done")["text"],
        "Thank you very much."
    );
    let sent = g
        .fake
        .realtime_events()
        .into_iter()
        .find(|e| e["type"] == "response.create")
        .unwrap();
    assert_eq!(sent["response"], json!({"modalities": ["text"]}));
}

#[tokio::test]
async fn upstream_failures_reach_the_client_as_an_error_then_a_close() {
    let g = gateway().await;
    let mut ws = open(&g, "").await;
    until(&mut ws, "session.created").await;
    send(&mut ws, json!({"type": "test.drop"})).await;
    let err = until(&mut ws, "error").await;
    assert_eq!(err[0]["error"]["code"], "upstream_closed");
    match ws.next().await {
        Some(Ok(Message::Close(Some(frame)))) => assert_eq!(u16::from(frame.code), 1011),
        other => panic!("expected a close frame, got {other:?}"),
    }
    wait_for("the slot to free", || g.state.realtime.live().is_empty()).await;

    // A clean upstream close closes the client cleanly, without an error.
    let mut ws = open(&g, "").await;
    until(&mut ws, "session.created").await;
    send(&mut ws, json!({"type": "test.close"})).await;
    match ws.next().await {
        Some(Ok(Message::Close(Some(frame)))) => assert_eq!(u16::from(frame.code), 1000),
        other => panic!("expected a normal close, got {other:?}"),
    }
}

/// OpenAI's WebRTC flow posts an SDP offer; the gateway speaks WebSocket only, so every WebRTC
/// entry point gets an OpenAI-style error saying so, with or without a key (a browser would
/// present an `ek_` secret), and nothing reaches Token Plan.
#[tokio::test]
async fn webrtc_calls_get_a_clear_error_pointing_to_the_websocket() {
    let g = gateway().await;
    let offer = "v=0\r\no=- 0 0 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\n";
    let calls = [
        (reqwest::Method::POST, "/v1/realtime/calls", true),
        (reqwest::Method::POST, "/v1/realtime?model=gpt-realtime", true),
        (reqwest::Method::POST, "/v1/realtime/calls", false),
        (reqwest::Method::POST, "/v1/realtime/calls/rtc_123/hangup", true),
        (reqwest::Method::GET, "/v1/realtime/calls/rtc_123", true),
    ];
    for (method, path, with_key) in calls {
        let mut req = g
            .client
            .request(method.clone(), format!("{}{path}", g.url))
            .header("content-type", "application/sdp")
            .body(offer);
        if with_key {
            req = req.header("authorization", BEARER);
        }
        let resp = req.send().await.unwrap();
        assert_eq!(resp.status(), 400, "{method} {path}");
        let body: Value = resp.json().await.unwrap();
        assert_eq!(body["error"]["type"], "invalid_request_error", "{method} {path}");
        assert_eq!(body["error"]["code"], "unsupported_transport", "{method} {path}");
        let message = body["error"]["message"].as_str().unwrap();
        assert!(message.contains("WebRTC") && message.contains("WebSocket"), "{message}");
    }
    assert!(
        g.fake.seen().is_empty(),
        "nothing is forwarded: {:?}",
        g.fake.seen().len()
    );
    // The WebSocket itself is unchanged.
    assert_eq!(g.get("/v1/realtime").send().await.unwrap().status(), 426);
}
