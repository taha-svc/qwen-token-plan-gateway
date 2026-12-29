//! End-to-end: OpenAI-shaped HTTP requests (as the OpenAI SDKs send them) through the real
//! gateway to a fake Token Plan.

mod common;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use common::*;
use reqwest::multipart::{Form, Part};
use serde_json::{Value, json};

const DECISIONS: &str = "/compatible-mode/v1/systemone";
const TTS: &str = "/api/v1/services/audio/tts/SpeechSynthesizer";
const MULTIMODAL: &str = "/api/v1/services/aigc/multimodal-generation/generation";
const VIDEO: &str = "/api/v1/services/aigc/video-generation/video-synthesis";

#[tokio::test]
async fn rejects_missing_and_wrong_keys_but_serves_health() {
    let g = gateway().await;
    let (status, body) = error_of(g.client.get(format!("{}/v1/models", g.url)).send().await.unwrap()).await;
    assert_eq!(status, 401);
    assert_eq!(body["error"]["type"], "authentication_error");
    let wrong = g
        .client
        .get(format!("{}/v1/models", g.url))
        .bearer_auth("not-a-real-key-at-all")
        .send()
        .await
        .unwrap();
    assert_eq!(wrong.status(), 401);
    let x_api_key = g
        .client
        .get(format!("{}/v1/models", g.url))
        .header("x-api-key", CLIENT_KEY)
        .send()
        .await
        .unwrap();
    assert_eq!(x_api_key.status(), 200);
    assert_eq!(
        g.client.get(format!("{}/health", g.url)).send().await.unwrap().status(),
        200
    );
    assert!(g.fake.seen().iter().all(|s| s.auth == format!("Bearer {UPSTREAM_KEY}")));
}

#[tokio::test]
async fn models_lists_upstream_and_aliases_with_their_routes() {
    let g = gateway().await;
    let body: Value = g.get("/v1/models").send().await.unwrap().json().await.unwrap();
    let find = |id: &str| {
        body["data"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["id"] == id)
            .cloned()
            .unwrap()
    };
    assert_eq!(find("qwen3.8-max")["x_gateway_endpoint"], "/v1/chat/completions");
    assert_eq!(find("wan3.0-video")["x_gateway_endpoint"], "/v1/videos");
    assert_eq!(find("whisper-1")["x_token_plan_model"], "qwen-audio-3.0-asr-flash");
    let one: Value = g.get("/v1/models/tts-1").send().await.unwrap().json().await.unwrap();
    assert_eq!(one["x_gateway_endpoint"], "/v1/audio/speech");
    assert_eq!(g.get("/v1/models/nope").send().await.unwrap().status(), 404);
    g.get("/v1/models").send().await.unwrap();
    assert_eq!(
        g.fake.seen_at("/compatible-mode/v1/models").len(),
        1,
        "catalog is cached"
    );
}

#[tokio::test]
async fn chat_completions_pass_through_with_the_upstream_key_and_stream() {
    let g = gateway().await;
    let resp: Value = g
        .post("/v1/chat/completions")
        .json(&json!({"model": "qwen3.8-max", "messages": [{"role": "user", "content": "hi"}]}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(resp["choices"][0]["message"]["content"], "Hello");
    let seen = &g.fake.seen_at("/compatible-mode/v1/chat/completions")[0];
    assert_eq!(seen.auth, format!("Bearer {UPSTREAM_KEY}"));
    assert_eq!(seen.body["messages"][0]["content"], "hi");

    let stream = g
        .post("/v1/chat/completions")
        .json(&json!({"model": "qwen3.8-max", "stream": true, "messages": []}))
        .send()
        .await
        .unwrap();
    assert!(
        stream.headers()["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/event-stream")
    );
    let text = stream.text().await.unwrap();
    assert!(text.contains("\"Hel\"") && text.ends_with("data: [DONE]\n\n"));
}

#[tokio::test]
async fn decisions_round_trip_in_question_order() {
    let g = gateway().await;
    let resp = g.post("/v1/decisions").json(&json!({
        "model": "gpt-6-luna",
        "input": [{"role": "user", "content": [
            {"type": "input_text", "text": "My order arrived cracked."},
            {"type": "input_image", "image_url": "https://example.com/photo.jpg"}
        ]}],
        "questions": [
            {"type": "predicate", "name": "damaged", "instructions": "Damaged item?"},
            {"type": "choice", "name": "refund", "instructions": "Refund?", "choices": [{"value": true}, {"value": false}]},
            {"type": "score", "name": "urgency", "instructions": "Urgency", "levels": [{"label": "low"}, {"label": "high", "description": "today"}]}
        ],
        "safety_identifier": "user-1"
    })).send().await.unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(resp.headers()["x-gateway-ignored-params"], "safety_identifier");
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["model"], "gpt-6-luna");
    assert_eq!(
        body["answers"][0],
        json!({"type": "predicate", "name": "damaged", "probability": 0.97})
    );
    assert_eq!(body["answers"][1]["choice"], json!(true));
    assert_eq!(
        body["answers"][1]["probabilities"][0],
        json!({"value": true, "probability": 0.9})
    );
    assert_eq!(body["answers"][2]["score"], 1.0);
    assert_eq!(body["answers"][2]["probabilities"][1]["label"], "high");
    assert_eq!(body["usage"]["input_tokens"], 96);

    let sent = &g.fake.seen_at(DECISIONS)[0].body;
    assert_eq!(sent["model"], "decision-model");
    assert_eq!(sent["images"], json!([{"url": "https://example.com/photo.jpg"}]));
    assert_eq!(sent["questions"]["q2"]["criteria"], json!(["low", "high: today"]));
}

#[tokio::test]
async fn decisions_refuse_question_images_without_calling_upstream() {
    let g = gateway().await;
    let (status, body) = error_of(
        g.post("/v1/decisions")
            .json(&json!({
                "model": "gpt-6-luna", "input": "x",
                "questions": [{"instructions": [{"type": "input_image", "image_url": "https://x/y.png"}]}]
            }))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, 400);
    assert_eq!(body["error"]["code"], "unsupported_parameter");
    assert_eq!(body["error"]["param"], "questions[0].instructions");
    let (status, _) = error_of(
        g.post("/v1/decisions")
            .json(&json!({"model": "tts-1", "input": "x", "questions": [{"instructions": "x"}]}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, 400);
    assert!(g.fake.seen_at(DECISIONS).is_empty());
}

#[tokio::test]
async fn speech_streams_mp3_from_upstream_chunks() {
    let g = gateway().await;
    let resp = g
        .post("/v1/audio/speech")
        .json(&json!({"model": "tts-1", "input": "Hello", "voice": "onyx", "speed": 1.2}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(resp.headers()["content-type"], "audio/mpeg");
    assert_eq!(resp.bytes().await.unwrap().to_vec(), fixture("tts_sample.mp3"));
    let sent = &g.fake.seen_at(TTS)[0];
    assert!(sent.headers.get("x-dashscope-sse").is_some());
    assert_eq!(
        sent.body["input"],
        json!({"text": "Hello", "voice": "longanlufeng", "format": "mp3", "sample_rate": 24000, "rate": 1.2})
    );
}

#[tokio::test]
async fn speech_wav_and_flac_come_from_the_result_file() {
    let g = gateway().await;
    let wav = g.post("/v1/audio/speech").json(&json!({"model": "gpt-4o-mini-tts", "input": "Hi", "voice": "coral", "response_format": "wav", "instructions": "Cheerful"}))
        .send().await.unwrap();
    assert_eq!(wav.headers()["content-type"], "audio/wav");
    assert_eq!(wav.bytes().await.unwrap().to_vec(), fixture("tone.wav"));
    let flac = g
        .post("/v1/audio/speech")
        .json(&json!({"model": "tts-1", "input": "Hi", "response_format": "flac"}))
        .send()
        .await
        .unwrap();
    assert_eq!(flac.headers()["content-type"], "audio/flac");
    assert!(flac.bytes().await.unwrap().starts_with(b"fLaC"));
    let sent = g.fake.seen_at(TTS);
    assert_eq!(sent[0].body["input"]["instruction"], "Cheerful");
    assert!(
        sent.iter()
            .all(|s| s.headers.get("x-dashscope-sse").is_none() && s.body["input"]["format"] == "wav")
    );
}

#[tokio::test]
async fn speech_sse_emits_openai_events() {
    let g = gateway().await;
    let text = g
        .post("/v1/audio/speech")
        .json(&json!({"model": "tts-1", "input": "Hi", "response_format": "pcm", "stream_format": "sse"}))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let events: Vec<Value> = text
        .split("\n\n")
        .filter_map(|e| e.strip_prefix("data: "))
        .map(|d| serde_json::from_str(d).unwrap())
        .collect();
    let audio: Vec<u8> = events
        .iter()
        .filter(|e| e["type"] == "speech.audio.delta")
        .flat_map(|e| B64.decode(e["audio"].as_str().unwrap()).unwrap())
        .collect();
    assert_eq!(audio, fixture("tone.wav")[44..].to_vec());
    assert_eq!(
        events.last().unwrap(),
        &json!({"type": "speech.audio.done", "usage": {"input_tokens": 15, "output_tokens": 54, "total_tokens": 69}})
    );
}

#[tokio::test]
async fn speech_errors_are_openai_shaped() {
    let g = gateway().await;
    let (status, body) = error_of(
        g.post("/v1/audio/speech")
            .json(&json!({"model": "tts-1", "input": "Hi", "voice": "loongjohn", "response_format": "wav"}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, 400);
    assert!(body["error"]["message"].as_str().unwrap().contains("Engine error"));
    let (status, body) = error_of(
        g.post("/v1/audio/speech")
            .json(&json!({"model": "qwen-audio-9.9-tts-x", "input": "Hi", "response_format": "wav"}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!((status, body["error"]["code"].as_str()), (404, Some("model_not_found")));
    let (status, body) = error_of(
        g.post("/v1/audio/speech")
            .json(&json!({"model": "tts-1", "input": "Hi", "speed": 4.0}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!((status, body["error"]["param"].as_str()), (400, Some("speed")));
}

fn audio_form(bytes: Vec<u8>, name: &str, fields: &[(&str, &str)]) -> Form {
    let mut form = Form::new().part("file", Part::bytes(bytes).file_name(name.to_owned()));
    for (k, v) in fields {
        form = form.text(k.to_string(), v.to_string());
    }
    form
}

#[tokio::test]
async fn transcriptions_in_every_format() {
    let g = gateway().await;
    let fields = [("model", "whisper-1"), ("language", "en"), ("prompt", "fox, dog")];
    let json: Value = g
        .post("/v1/audio/transcriptions")
        .multipart(audio_form(fixture("tts_sample.mp3"), "a.mp3", &fields))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        json["text"],
        "The quick brown fox jumps over the lazy dog. Then it runs away."
    );

    let sent = &g.fake.seen_at(MULTIMODAL)[0].body;
    assert_eq!(sent["model"], "qwen-audio-3.0-asr-flash");
    assert_eq!(sent["parameters"], json!({"format": "mp3", "language_hints": ["en"]}));
    assert_eq!(
        sent["input"]["messages"][0]["content"][0],
        json!({"type": "input_text", "text": "fox, dog"})
    );
    assert!(
        sent["input"]["messages"][0]["content"][1]["input_audio"]["data"]
            .as_str()
            .unwrap()
            .starts_with("data:audio/mpeg;base64,")
    );

    let verbose: Value = g
        .post("/v1/audio/transcriptions")
        .multipart(audio_form(
            fixture("tts_sample.mp3"),
            "a.mp3",
            &[
                ("model", "whisper-1"),
                ("response_format", "verbose_json"),
                ("timestamp_granularities[]", "word"),
            ],
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(verbose["segments"].as_array().unwrap().len(), 2);
    assert_eq!(verbose["segments"][1]["text"], "Then it runs away.");
    assert_eq!(verbose["words"][3], json!({"word": "fox", "start": 0.76, "end": 1.2}));

    let srt = g
        .post("/v1/audio/transcriptions")
        .multipart(audio_form(
            fixture("tts_sample.mp3"),
            "a.mp3",
            &[("model", "whisper-1"), ("response_format", "srt")],
        ))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(srt.starts_with("1\n00:00:00,160 --> 00:00:02,360\nThe quick brown fox jumps over the lazy dog.\n\n2\n"));

    let events = g
        .post("/v1/audio/transcriptions")
        .multipart(audio_form(
            fixture("tts_sample.mp3"),
            "a.mp3",
            &[("model", "gpt-4o-transcribe"), ("stream", "true")],
        ))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(
        events.contains("\"type\":\"transcript.text.delta\"") && events.contains("\"type\":\"transcript.text.done\"")
    );
}

/// Ten minutes of audio exceeds one upstream request, so the gateway splits it at silences and
/// stitches the parts with their time offsets.
#[tokio::test]
async fn long_audio_is_chunked_and_stitched() {
    let g = gateway().await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("long.wav");
    let status = std::process::Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "sine=f=300:d=600",
            "-af",
            "volume='if(lt(mod(t,60),58),1,0)':eval=frame",
            "-ar",
            "8000",
            "-ac",
            "1",
        ])
        .arg(&path)
        .status()
        .unwrap();
    assert!(status.success());
    let resp = g
        .post("/v1/audio/transcriptions")
        .multipart(audio_form(
            std::fs::read(&path).unwrap(),
            "long.wav",
            &[("model", "whisper-1")],
        ))
        .send()
        .await
        .unwrap();
    let status = resp.status();
    let json: Value = resp.json().await.unwrap();
    assert_eq!(status, 200, "{json}");
    let calls = g.fake.seen_at(MULTIMODAL);
    assert_eq!(calls.len(), 3, "600 s in chunks of at most 270 s");
    assert!(calls.iter().all(|c| c.body["parameters"]["format"] == "mp3"));
    assert_eq!(json["text"].as_str().unwrap().matches("chunk").count(), 3);
}

#[tokio::test]
async fn image_generation_delivers_b64_url_and_converted_formats() {
    let g = gateway().await;
    let b64: Value = g
        .post("/v1/images/generations")
        .json(&json!({"model": "gpt-image-1", "prompt": "a red square", "size": "1024x1536", "quality": "high"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        B64.decode(b64["data"][0]["b64_json"].as_str().unwrap()).unwrap(),
        fixture("tiny.png")
    );
    assert_eq!(b64["size"], "64x64");
    let sent = &g.fake.seen_at(MULTIMODAL)[0].body;
    assert_eq!(
        sent["parameters"],
        json!({"n": 1, "watermark": false, "size": "1024*1536"})
    );

    let url: Value = g
        .post("/v1/images/generations")
        .json(&json!({"prompt": "x", "n": 2, "response_format": "url"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(url["data"].as_array().unwrap().len(), 2);
    assert!(url["data"][0]["url"].as_str().unwrap().contains("/oss/image.png"));

    let webp: Value = g
        .post("/v1/images/generations")
        .json(&json!({"prompt": "x", "output_format": "webp"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let bytes = B64.decode(webp["data"][0]["b64_json"].as_str().unwrap()).unwrap();
    assert!(bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP");
}

#[tokio::test]
async fn image_validation_and_caps_happen_before_billing() {
    let g = gateway_with("[limits]\nimages_per_day = 2").await;
    let (status, body) = error_of(
        g.post("/v1/images/generations")
            .json(&json!({"model": "wan2.7-image", "prompt": "x", "size": "512x512"}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!((status, body["error"]["param"].as_str()), (400, Some("size")));
    assert!(g.fake.seen_at(MULTIMODAL).is_empty());
    assert_eq!(
        g.post("/v1/images/generations")
            .json(&json!({"prompt": "x", "n": 2, "response_format": "url"}))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    let (status, body) = error_of(
        g.post("/v1/images/generations")
            .json(&json!({"prompt": "x"}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(
        (status, body["error"]["code"].as_str()),
        (429, Some("daily_cap_exceeded"))
    );
    assert_eq!(g.fake.seen_at(MULTIMODAL).len(), 1);
    let usage: Value = g.get("/v1/gateway/usage").send().await.unwrap().json().await.unwrap();
    assert_eq!(usage["today_utc"]["images"]["units"], 2.0);
}

#[tokio::test]
async fn image_edits_from_multipart_and_json() {
    let g = gateway().await;
    let form = Form::new()
        .part("image[]", Part::bytes(fixture("tiny.png")).file_name("a.png"))
        .text("prompt", "make it blue")
        .text("model", "gpt-image-1")
        .text("response_format", "url");
    let resp = g.post("/v1/images/edits").multipart(form).send().await.unwrap();
    assert_eq!(resp.status(), 200);
    let sent = &g.fake.seen_at(MULTIMODAL)[0].body;
    let content = &sent["input"]["messages"][0]["content"];
    assert!(
        content[0]["image"]
            .as_str()
            .unwrap()
            .starts_with("data:image/png;base64,")
    );
    assert_eq!(content[1], json!({"text": "make it blue"}));

    let json_edit = g
        .post("/v1/images/edits")
        .json(&json!({"prompt": "blue", "images": [{"image_url": "https://x/a.png"}], "response_format": "url"}))
        .send()
        .await
        .unwrap();
    assert_eq!(json_edit.status(), 200);
    let mask = Form::new()
        .part("image", Part::bytes(fixture("tiny.png")).file_name("a.png"))
        .part("mask", Part::bytes(fixture("tiny.png")).file_name("m.png"))
        .text("prompt", "x");
    let (status, body) = error_of(g.post("/v1/images/edits").multipart(mask).send().await.unwrap()).await;
    assert_eq!((status, body["error"]["param"].as_str()), (400, Some("mask")));
    assert_eq!(g.post("/v1/images/variations").send().await.unwrap().status(), 400);
}

async fn create_video(g: &Gateway, body: Value) -> Value {
    let resp = g.post("/v1/videos").json(&body).send().await.unwrap();
    assert_eq!(resp.status(), 200);
    resp.json().await.unwrap()
}

#[tokio::test]
async fn video_lifecycle_create_poll_download_list_delete() {
    let g = gateway().await;
    let v = create_video(
        &g,
        json!({"model": "sora-2", "prompt": "a lantern", "size": "1280x720", "seconds": "8"}),
    )
    .await;
    assert_eq!(
        (v["status"].as_str(), v["seconds"].as_str(), v["size"].as_str()),
        (Some("queued"), Some("8"), Some("1280x720"))
    );
    let id = v["id"].as_str().unwrap().to_owned();
    let sent = &g.fake.seen_at(VIDEO)[0];
    assert_eq!(
        sent.body["parameters"],
        json!({"resolution": "720P", "ratio": "16:9", "duration": 8, "watermark": false})
    );

    let early = g.get(&format!("/v1/videos/{id}/content")).send().await.unwrap();
    assert_eq!(early.status(), 400, "first poll reports RUNNING");
    let done: Value = g
        .get(&format!("/v1/videos/{id}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        (done["status"].as_str(), done["progress"].as_u64()),
        (Some("completed"), Some(100))
    );

    let mp4 = g.get(&format!("/v1/videos/{id}/content")).send().await.unwrap();
    assert_eq!(mp4.headers()["content-type"], "video/mp4");
    assert_eq!(mp4.bytes().await.unwrap().to_vec(), fixture("clip.mp4"));
    let thumb = g
        .get(&format!("/v1/videos/{id}/content?variant=thumbnail"))
        .send()
        .await
        .unwrap();
    assert_eq!(thumb.headers()["content-type"], "image/webp");
    assert!(thumb.bytes().await.unwrap().starts_with(b"RIFF"));
    let sprite = g
        .get(&format!("/v1/videos/{id}/content?variant=spritesheet"))
        .send()
        .await
        .unwrap();
    assert!(sprite.bytes().await.unwrap().starts_with(&[0xFF, 0xD8]));

    create_video(&g, json!({"prompt": "second", "seconds": "4"})).await;
    let list: Value = g.get("/v1/videos?limit=1").send().await.unwrap().json().await.unwrap();
    assert_eq!(
        (list["data"].as_array().unwrap().len(), list["has_more"].as_bool()),
        (1, Some(true))
    );
    let after: Value = g
        .get(&format!("/v1/videos?after={}", list["last_id"].as_str().unwrap()))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(after["data"][0]["id"], id.as_str());

    let other = g
        .client
        .get(format!("{}/v1/videos/{id}", g.url))
        .bearer_auth(OTHER_KEY)
        .send()
        .await
        .unwrap();
    assert_eq!(other.status(), 404, "videos are private to the key that made them");

    let deleted: Value = g
        .delete(&format!("/v1/videos/{id}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(deleted["deleted"], true);
    assert_eq!(g.get(&format!("/v1/videos/{id}")).send().await.unwrap().status(), 404);
    assert!(!g.data.path().join(format!("media/{id}.mp4")).exists());
}

#[tokio::test]
async fn video_parameters_are_checked_before_a_billed_submit() {
    let g = gateway_with("[limits]\nvideos_per_day = 1").await;
    for bad in [
        json!({"prompt": "x", "seconds": "31"}),
        json!({"prompt": "x", "size": "1000x300"}),
        json!({"model": "happyhorse-1.1-t2v", "prompt": "x", "input_reference": {"image_url": "https://x/a.png"}}),
        json!({"model": "qwen3.8-max", "prompt": "x"}),
        json!({"prompt": "x", "fps": 60, "duration": 99}),
    ] {
        let (status, body) = error_of(g.post("/v1/videos").json(&bad).send().await.unwrap()).await;
        assert_eq!(status, 400, "{bad} -> {body}");
    }
    assert!(g.fake.seen_at(VIDEO).is_empty());
    create_video(&g, json!({"prompt": "ok"})).await;
    assert_eq!(
        g.post("/v1/videos")
            .json(&json!({"prompt": "again"}))
            .send()
            .await
            .unwrap()
            .status(),
        429
    );
    assert_eq!(g.fake.seen_at(VIDEO).len(), 1);
}

#[tokio::test]
async fn multipart_video_with_first_frame_and_remix() {
    let g = gateway().await;
    let form = Form::new()
        .text("model", "sora-2-pro")
        .text("prompt", "walks forward")
        .text("seconds", "5")
        .text("audio", "false")
        .part(
            "input_reference",
            Part::bytes(fixture("tiny.png"))
                .file_name("frame.png")
                .mime_str("image/png")
                .unwrap(),
        );
    let v: Value = g
        .post("/v1/videos")
        .multipart(form)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let id = v["id"].as_str().unwrap().to_owned();
    let sent = &g.fake.seen_at(VIDEO)[0].body;
    assert_eq!(sent["model"], "happywan");
    assert_eq!(sent["parameters"]["audio"], false);
    assert!(
        sent["input"]["media"][0]["url"]
            .as_str()
            .unwrap()
            .starts_with("data:image/png;base64,")
    );

    let not_ready = g
        .post(&format!("/v1/videos/{id}/remix"))
        .json(&json!({"prompt": "at night"}))
        .send()
        .await
        .unwrap();
    assert_eq!(not_ready.status(), 400);
    let _ = g.get(&format!("/v1/videos/{id}")).send().await.unwrap();
    let remix: Value = g
        .post(&format!("/v1/videos/{id}/remix"))
        .json(&json!({"prompt": "at night"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(remix["remixed_from_video_id"], id.as_str());
    let sent = &g.fake.seen_at(VIDEO)[1].body;
    assert_eq!(sent["parameters"]["reference_task_type"], "edit");
    assert_eq!(sent["input"]["media"][0]["type"], "reference_video");
}

#[tokio::test]
async fn poller_downloads_finished_videos_without_client_polling() {
    let g = gateway_cfg("video_poll_interval_secs = 1", "").await;
    let v = create_video(&g, json!({"prompt": "lantern"})).await;
    let file = g.data.path().join(format!("media/{}.mp4", v["id"].as_str().unwrap()));
    for _ in 0..50 {
        if file.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(file.exists(), "the poller cached the video");
}

#[tokio::test]
async fn expired_result_links_keep_the_video_in_progress_for_a_retry() {
    let g = gateway().await;
    *g.fake.0.fail_video_download.lock().unwrap() = true;
    let v = create_video(&g, json!({"prompt": "lantern"})).await;
    let id = v["id"].as_str().unwrap();
    g.get(&format!("/v1/videos/{id}")).send().await.unwrap();
    let still: Value = g
        .get(&format!("/v1/videos/{id}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(still["status"], "in_progress");
    *g.fake.0.fail_video_download.lock().unwrap() = false;
    let done: Value = g
        .get(&format!("/v1/videos/{id}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(done["status"], "completed");
}

#[tokio::test]
async fn video_edits_and_extensions_reference_earlier_videos() {
    let g = gateway().await;
    let v = create_video(
        &g,
        json!({"model": "wan3.0-video", "prompt": "a lantern", "seconds": "4"}),
    )
    .await;
    let id = v["id"].as_str().unwrap().to_owned();
    g.get(&format!("/v1/videos/{id}")).send().await.unwrap();
    g.get(&format!("/v1/videos/{id}")).send().await.unwrap();

    let edit = Form::new().text("prompt", "make it rain").text("video[id]", id.clone());
    let edited: Value = g
        .post("/v1/videos/edits")
        .multipart(edit)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        (edited["remixed_from_video_id"].as_str(), edited["seconds"].as_str()),
        (Some(id.as_str()), Some("4"))
    );
    let sent = &g.fake.seen_at(VIDEO)[1].body;
    assert_eq!(sent["input"]["prompt"], "Edit Video 1: make it rain");
    assert!(
        sent["input"]["media"][0]["url"]
            .as_str()
            .unwrap()
            .contains("/oss/video.mp4")
    );

    let ext = Form::new()
        .text("prompt", "keep floating")
        .text("seconds", "8")
        .text("video[id]", id.clone());
    let extended: Value = g
        .post("/v1/videos/extensions")
        .multipart(ext)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(extended["seconds"], "12");
    assert_eq!(g.fake.seen_at(VIDEO)[2].body["parameters"]["duration"], 8);

    let upload = Form::new()
        .text("prompt", "x")
        .part("video", Part::bytes(fixture("clip.mp4")).file_name("c.mp4"));
    let (status, body) = error_of(g.post("/v1/videos/edits").multipart(upload).send().await.unwrap()).await;
    assert_eq!((status, body["error"]["param"].as_str()), (400, Some("video")));
    assert_eq!(g.post("/v1/videos/characters").send().await.unwrap().status(), 400);
    assert_eq!(g.fake.seen_at(VIDEO).len(), 3);
}
