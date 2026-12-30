//! Scripted text replies for the fake's chat completions and responses routes.
//!
//! A marker in the last user message picks the reply, so the browser suite can drive the chat
//! UI through each case without a real model:
//!
//! - `[think]`: separate reasoning (`reasoning_content` / `response.reasoning_text.delta`), then
//!   the answer.
//! - `[inline]`: reasoning inline as a leading `<think>…</think>` block, with the tags split across
//!   stream chunks.
//! - `[html]`: an answer full of HTML, which the UI must show as text.
//! - `[slow]`: a long answer streamed a word every 200 ms, to stop halfway.
//! - anything else: "Hello" (streamed as "Hel", "lo"), which the Rust tests rely on.
//!
//! Responses requests with a `web_search` tool also get a `web_search_call` item with sources.

use std::time::Duration;

use axum::body::Body;
use axum::http::header;
use axum::response::{IntoResponse, Response};
use futures_util::stream::{self, StreamExt};
use serde_json::{Value, json};

pub struct Script {
    pub reasoning: Vec<&'static str>,
    pub content: Vec<&'static str>,
    /// Pause before each chunk.
    pub pace: Duration,
}

impl Script {
    /// Picks the reply for a request's last user message.
    pub fn for_prompt(prompt: &str) -> Self {
        let quick = |reasoning: Vec<&'static str>, content: Vec<&'static str>| Script {
            reasoning,
            content,
            pace: Duration::ZERO,
        };
        if prompt.contains("[think]") {
            quick(vec!["Let me ", "work it out."], vec!["The answer ", "is 42."])
        } else if prompt.contains("[inline]") {
            quick(
                vec![],
                vec!["<thi", "nk>Pondering", " the question</th", "ink>The answer ", "is 42."],
            )
        } else if prompt.contains("[html]") {
            quick(
                vec![],
                vec!["<b>not bold</b> <img src=x onerror=alert(1)> and **bold**"],
            )
        } else if prompt.contains("[slow]") {
            Script {
                reasoning: vec![],
                content: vec!["word "; 50],
                pace: Duration::from_millis(200),
            }
        } else {
            quick(vec![], vec!["Hel", "lo"])
        }
    }

    fn reasoning_text(&self) -> String {
        self.reasoning.concat()
    }

    fn content_text(&self) -> String {
        self.content.concat()
    }
}

/// The text of the last user message, in Chat Completions or Responses shape.
pub fn last_user_text(req: &Value) -> String {
    let turns = req["messages"].as_array().or_else(|| req["input"].as_array());
    let Some(turns) = turns else {
        return req["input"].as_str().unwrap_or_default().to_owned();
    };
    let Some(last) = turns.iter().rev().find(|m| m["role"] == "user") else {
        return String::new();
    };
    match &last["content"] {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts.iter().filter_map(|p| p["text"].as_str()).collect(),
        _ => String::new(),
    }
}

fn sse(events: Vec<Value>, pace: Duration, done_marker: bool) -> Response {
    let mut frames: Vec<String> = events.into_iter().map(|e| format!("data: {e}\n\n")).collect();
    if done_marker {
        frames.push("data: [DONE]\n\n".into());
    }
    let body = stream::iter(frames).then(move |frame| async move {
        if !pace.is_zero() {
            tokio::time::sleep(pace).await;
        }
        Ok::<_, std::convert::Infallible>(frame)
    });
    ([(header::CONTENT_TYPE, "text/event-stream")], Body::from_stream(body)).into_response()
}

const PROMPT_TOKENS: u64 = 12;
const COMPLETION_TOKENS: u64 = 5;

pub fn chat_completion(req: &Value) -> Response {
    let script = Script::for_prompt(&last_user_text(req));
    if req["stream"] == json!(true) {
        let chunk =
            |delta: Value| json!({ "object": "chat.completion.chunk", "choices": [{ "index": 0, "delta": delta }] });
        let mut events: Vec<Value> = script
            .reasoning
            .iter()
            .map(|r| chunk(json!({ "reasoning_content": r })))
            .collect();
        events.extend(script.content.iter().map(|c| chunk(json!({ "content": c }))));
        if req["stream_options"]["include_usage"] == json!(true) {
            events.push(json!({ "object": "chat.completion.chunk", "choices": [],
                "usage": { "prompt_tokens": PROMPT_TOKENS, "completion_tokens": COMPLETION_TOKENS } }));
        }
        return sse(events, script.pace, true);
    }
    let mut message = json!({ "role": "assistant", "content": script.content_text() });
    if !script.reasoning.is_empty() {
        message["reasoning_content"] = json!(script.reasoning_text());
    }
    axum::Json(json!({
        "id": "chatcmpl-1", "object": "chat.completion", "model": req["model"],
        "choices": [{ "index": 0, "message": message, "finish_reason": "stop" }],
        "usage": { "prompt_tokens": PROMPT_TOKENS, "completion_tokens": COMPLETION_TOKENS },
    }))
    .into_response()
}

fn web_search_item() -> Value {
    json!({ "type": "web_search_call", "id": "ws_1", "status": "completed",
        "action": { "type": "search", "query": "fake search query",
            "sources": [{ "type": "url", "url": "https://example.com/one" }, { "type": "url", "url": "https://example.com/two" }] } })
}

pub fn response(req: &Value) -> Response {
    let script = Script::for_prompt(&last_user_text(req));
    let searched = req["tools"]
        .as_array()
        .is_some_and(|t| t.iter().any(|t| t["type"] == "web_search"));
    let mut output = Vec::new();
    if searched {
        output.push(web_search_item());
    }
    if !script.reasoning.is_empty() {
        output.push(json!({ "type": "reasoning", "id": "rs_1",
            "content": [{ "type": "reasoning_text", "text": script.reasoning_text() }], "summary": [] }));
    }
    output.push(
        json!({ "type": "message", "id": "msg_1", "role": "assistant", "status": "completed",
        "content": [{ "type": "output_text", "text": script.content_text(), "annotations": [] }] }),
    );
    let mut usage = json!({ "input_tokens": PROMPT_TOKENS, "output_tokens": COMPLETION_TOKENS });
    if searched {
        usage["x_tools"] = json!({ "web_search": { "count": 1 } });
    }
    let full = json!({ "id": "resp_1", "object": "response", "status": "completed", "model": req["model"],
        "output": output, "usage": usage });
    if req["stream"] != json!(true) {
        return axum::Json(full).into_response();
    }
    let mut events =
        vec![json!({ "type": "response.created", "response": { "id": "resp_1", "status": "in_progress" } })];
    if searched {
        events.push(json!({ "type": "response.output_item.done", "output_index": 0, "item": web_search_item() }));
    }
    events.extend(
        script
            .reasoning
            .iter()
            .map(|r| json!({ "type": "response.reasoning_text.delta", "delta": r })),
    );
    events.extend(
        script
            .content
            .iter()
            .map(|c| json!({ "type": "response.output_text.delta", "delta": c })),
    );
    events.push(json!({ "type": "response.completed", "response": full }));
    sse(events, script.pace, false)
}
