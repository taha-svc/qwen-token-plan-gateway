//! OpenAI Decisions (`POST /v1/decisions`) ⇄ Token Plan `decision-model`
//! (`/compatible-mode/v1/systemone`).
//!
//! OpenAI asks an ordered list of questions; Qwen takes a keyed map. Questions are keyed by
//! position (`q0`, `q1`, …) so names may repeat or be absent, and answers are rebuilt in order.

use serde_json::{Map, Value, json};

use crate::error::ApiError;

const MAX_QUESTIONS: usize = 400;
/// Upstream limit: 16 images per request.
const MAX_IMAGES: usize = 16;

/// How to turn each upstream answer back into OpenAI's shape.
#[derive(Debug, Clone, PartialEq)]
pub struct AnswerPlan {
    questions: Vec<Planned>,
}

#[derive(Debug, Clone, PartialEq)]
enum Planned {
    Predicate {
        name: Value,
    },
    /// Upstream criteria key → the typed OpenAI choice value (strings and booleans are distinct).
    Choice {
        name: Value,
        keys: Vec<(String, Value)>,
    },
    Score {
        name: Value,
        labels: Vec<String>,
    },
}

pub fn to_upstream(req: &Value, upstream_model: &str) -> Result<(Value, AnswerPlan), ApiError> {
    let obj = req
        .as_object()
        .ok_or_else(|| ApiError::invalid("request body must be a JSON object"))?;
    let input = obj
        .get("input")
        .ok_or_else(|| ApiError::invalid_param("input", "missing required parameter 'input'"))?;
    let (state, images) = state_of(input)?;
    let questions = obj
        .get("questions")
        .and_then(Value::as_array)
        .ok_or_else(|| ApiError::invalid_param("questions", "'questions' must be an array"))?;
    if questions.is_empty() || questions.len() > MAX_QUESTIONS {
        return Err(ApiError::invalid_param(
            "questions",
            format!("ask between 1 and {MAX_QUESTIONS} questions"),
        ));
    }
    let mut map = Map::new();
    let mut plan = Vec::with_capacity(questions.len());
    for (i, q) in questions.iter().enumerate() {
        let (upstream, planned) = question(q, i)?;
        map.insert(format!("q{i}"), upstream);
        plan.push(planned);
    }
    let mut body = json!({ "model": upstream_model, "state": state, "questions": map });
    if !images.is_empty() {
        body["images"] = Value::Array(images);
    }
    Ok((body, AnswerPlan { questions: plan }))
}

fn question(q: &Value, i: usize) -> Result<(Value, Planned), ApiError> {
    let param = |field: &str| format!("questions[{i}].{field}");
    let name = q.get("name").cloned().unwrap_or(Value::Null);
    let instructions = instructions(q.get("instructions"), &param("instructions"))?;
    match q.get("type").and_then(Value::as_str).unwrap_or("predicate") {
        "predicate" => Ok((
            json!({ "type": "noul", "instructions": instructions }),
            Planned::Predicate { name },
        )),
        "choice" => {
            let choices = q
                .get("choices")
                .and_then(Value::as_array)
                .ok_or_else(|| ApiError::invalid_param(&param("choices"), "'choices' must be an array"))?;
            if !(2..=255).contains(&choices.len()) {
                return Err(ApiError::invalid_param(
                    &param("choices"),
                    "provide between 2 and 255 choices",
                ));
            }
            let mut criteria = Map::new();
            let mut keys = Vec::with_capacity(choices.len());
            for (j, c) in choices.iter().enumerate() {
                let value = c.get("value").cloned().unwrap_or(Value::Null);
                let text = match &value {
                    Value::String(s) => s.clone(),
                    Value::Bool(b) => b.to_string(),
                    _ => {
                        return Err(ApiError::invalid_param(
                            &param(&format!("choices[{j}].value")),
                            "a choice value must be a string or boolean",
                        ));
                    }
                };
                if keys.iter().any(|(_, v)| v == &value) {
                    return Err(ApiError::invalid_param(&param("choices"), "each choice must be unique"));
                }
                // The criteria key is what the model picks, so it stays readable; a string that
                // collides with a boolean's text gets a positional suffix.
                let key = if criteria.contains_key(&text) {
                    format!("{text}#{j}")
                } else {
                    text.clone()
                };
                let description = c.get("description").and_then(Value::as_str).unwrap_or(&text);
                criteria.insert(key.clone(), Value::String(description.to_owned()));
                keys.push((key, value));
            }
            Ok((
                json!({ "type": "choice", "instructions": instructions, "criteria": criteria }),
                Planned::Choice { name, keys },
            ))
        }
        "score" => {
            let levels = q
                .get("levels")
                .and_then(Value::as_array)
                .ok_or_else(|| ApiError::invalid_param(&param("levels"), "'levels' must be an array"))?;
            if !(2..=10).contains(&levels.len()) {
                return Err(ApiError::invalid_param(
                    &param("levels"),
                    "provide between 2 and 10 levels",
                ));
            }
            let mut labels = Vec::with_capacity(levels.len());
            let mut criteria = Vec::with_capacity(levels.len());
            for (j, l) in levels.iter().enumerate() {
                let label = l.get("label").and_then(Value::as_str).ok_or_else(|| {
                    ApiError::invalid_param(&param(&format!("levels[{j}].label")), "each level needs a 'label'")
                })?;
                // Upstream takes ordered level descriptions only (P0: the object form is rejected).
                criteria.push(match l.get("description").and_then(Value::as_str) {
                    Some(d) if !d.is_empty() => Value::String(format!("{label}: {d}")),
                    _ => Value::String(label.to_owned()),
                });
                labels.push(label.to_owned());
            }
            Ok((
                json!({ "type": "score", "instructions": instructions, "criteria": criteria }),
                Planned::Score { name, labels },
            ))
        }
        other => Err(ApiError::invalid_param(
            &param("type"),
            format!("unknown question type {other:?}"),
        )),
    }
}

fn instructions(v: Option<&Value>, param: &str) -> Result<String, ApiError> {
    match v {
        Some(Value::String(s)) => Ok(s.clone()),
        Some(Value::Array(parts)) => {
            let mut out = Vec::with_capacity(parts.len());
            for p in parts {
                match p.get("type").and_then(Value::as_str).unwrap_or("input_text") {
                    "input_text" => out.push(p.get("text").and_then(Value::as_str).unwrap_or_default().to_owned()),
                    "input_json" => out.push(p.get("data").map(Value::to_string).unwrap_or_default()),
                    // P0: upstream silently ignores per-question images, which would give wrong
                    // answers with no error. Refuse instead.
                    "input_image" => {
                        return Err(ApiError::unsupported(
                            param,
                            "images in question instructions are not supported; put them in 'input'",
                        ));
                    }
                    other => {
                        return Err(ApiError::invalid_param(
                            param,
                            format!("unknown instruction part {other:?}"),
                        ));
                    }
                }
            }
            Ok(out.join("\n"))
        }
        _ => Err(ApiError::invalid_param(
            param,
            "'instructions' must be a string or an array of parts",
        )),
    }
}

/// The upstream `state` and request-level images. A lone user message holding only text becomes
/// a plain string, matching what a string `input` would send.
fn state_of(input: &Value) -> Result<(Value, Vec<Value>), ApiError> {
    let items = match input {
        Value::String(s) => return Ok((Value::String(s.clone()), Vec::new())),
        Value::Array(items) => items,
        _ => return Err(ApiError::invalid_param("input", "'input' must be a string or an array")),
    };
    let mut images = Vec::new();
    let mut messages = Vec::with_capacity(items.len());
    for (i, item) in items.iter().enumerate() {
        messages.push(transcript_entry(item, i, &mut images)?);
    }
    if images.len() > MAX_IMAGES {
        return Err(ApiError::invalid_param(
            "input",
            format!("at most {MAX_IMAGES} images per request"),
        ));
    }
    if let [only] = messages.as_slice()
        && only.get("role").and_then(Value::as_str) == Some("user")
        && images.is_empty()
        && only.as_object().is_some_and(|o| o.len() == 2)
        && let Some(text) = only.get("content").and_then(Value::as_str)
    {
        return Ok((Value::String(text.to_owned()), images));
    }
    Ok((json!({ "messages": messages }), images))
}

fn transcript_entry(item: &Value, i: usize, images: &mut Vec<Value>) -> Result<Value, ApiError> {
    let param = format!("input[{i}]");
    let kind = item.get("type").and_then(Value::as_str).unwrap_or("message");
    let field = |k: &str| item.get(k).cloned().unwrap_or(Value::Null);
    match kind {
        "message" => {
            let role = item.get("role").and_then(Value::as_str).unwrap_or("user");
            let mut entry = content_entry(item.get("content"), &param, images)?;
            entry.insert("role".into(), Value::String(role.to_owned()));
            Ok(Value::Object(entry))
        }
        "function_call" | "custom_tool_call" => Ok(json!({
            "role": "assistant",
            "tool_call": {
                "call_id": field("call_id"),
                "name": field("name"),
                "arguments": item.get("arguments").or_else(|| item.get("input")).cloned().unwrap_or(Value::Null),
            }
        })),
        "function_call_output" | "custom_tool_call_output" => {
            let mut entry = content_entry(item.get("output"), &param, images)?;
            entry.insert("role".into(), Value::String("tool".into()));
            entry.insert("call_id".into(), field("call_id"));
            Ok(Value::Object(entry))
        }
        other => Err(ApiError::invalid_param(
            &param,
            format!("unsupported input item type {other:?}"),
        )),
    }
}

fn content_entry(
    content: Option<&Value>,
    param: &str,
    images: &mut Vec<Value>,
) -> Result<Map<String, Value>, ApiError> {
    let mut entry = Map::new();
    let parts = match content {
        Some(Value::String(s)) => {
            entry.insert("content".into(), Value::String(s.clone()));
            return Ok(entry);
        }
        Some(Value::Array(parts)) => parts,
        _ => {
            return Err(ApiError::invalid_param(
                param,
                "content must be a string or an array of parts",
            ));
        }
    };
    let mut text = Vec::new();
    let mut data = Vec::new();
    for p in parts {
        match p.get("type").and_then(Value::as_str).unwrap_or("input_text") {
            "input_text" | "output_text" => {
                text.push(p.get("text").and_then(Value::as_str).unwrap_or_default().to_owned())
            }
            "refusal" => text.push(p.get("refusal").and_then(Value::as_str).unwrap_or_default().to_owned()),
            "input_json" => data.push(p.get("data").cloned().unwrap_or(Value::Null)),
            "input_image" => {
                let url = p.get("image_url").and_then(Value::as_str).ok_or_else(|| {
                    ApiError::invalid_param(param, "input_image needs 'image_url' (file IDs are not supported)")
                })?;
                images.push(json!({ "url": url }));
                text.push(format!("[image {}]", images.len()));
            }
            other => {
                return Err(ApiError::invalid_param(
                    param,
                    format!("unsupported content part {other:?}"),
                ));
            }
        }
    }
    entry.insert("content".into(), Value::String(text.join("\n")));
    if !data.is_empty() {
        entry.insert("json".into(), Value::Array(data));
    }
    Ok(entry)
}

pub fn from_upstream(plan: &AnswerPlan, resp: &Value, model: &str) -> Value {
    let answers: Vec<Value> = plan
        .questions
        .iter()
        .enumerate()
        .map(|(i, q)| answer(q, resp.pointer(&format!("/answers/q{i}"))))
        .collect();
    let input_tokens = resp.pointer("/usage/input_tokens").and_then(Value::as_i64).unwrap_or(0);
    json!({
        "model": model,
        "answers": answers,
        "usage": {
            "input_tokens": input_tokens,
            "input_tokens_details": { "cached_tokens": 0, "cache_write_tokens": 0 },
            "output_tokens": 0,
            "output_tokens_details": { "reasoning_tokens": 0 },
            "total_tokens": input_tokens,
        }
    })
}

fn answer(q: &Planned, a: Option<&Value>) -> Value {
    let num = |k: &str| a.and_then(|a| a.get(k)).and_then(Value::as_f64);
    let refusal = |name: &Value| json!({ "type": "refusal", "name": name });
    match q {
        Planned::Predicate { name } => match num("noul") {
            Some(p) => json!({ "type": "predicate", "name": name, "probability": p }),
            None => refusal(name),
        },
        Planned::Choice { name, keys } => {
            let picked = a.and_then(|a| a.get("choice")).and_then(Value::as_str);
            let Some(value) = picked.and_then(|c| keys.iter().find(|(k, _)| k == c)).map(|(_, v)| v) else {
                return refusal(name);
            };
            let probs = a.and_then(|a| a.get("probabilities"));
            let probabilities: Vec<Value> = keys
                .iter()
                .map(|(k, v)| {
                    let p = probs.and_then(|p| p.get(k)).and_then(Value::as_f64).unwrap_or(0.0);
                    json!({ "value": v, "probability": p })
                })
                .collect();
            json!({
                "type": "choice", "name": name, "choice": value,
                "confidence": num("confidence").unwrap_or(0.0), "probabilities": probabilities,
            })
        }
        Planned::Score { name, labels } => {
            let Some(score) = num("score") else {
                return refusal(name);
            };
            let probs = a.and_then(|a| a.get("probabilities"));
            let probabilities: Vec<Value> = labels
                .iter()
                .enumerate()
                .map(|(j, label)| {
                    let p = probs
                        .and_then(|p| p.get(j.to_string()))
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0);
                    json!({ "label": label, "value": j, "probability": p })
                })
                .collect();
            json!({
                "type": "score", "name": name, "score": score,
                "confidence": num("confidence").unwrap_or(0.0), "probabilities": probabilities,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_all_question_types_and_restores_order_and_types() {
        let req = json!({
            "model": "gpt-6-luna",
            "input": [{"role": "user", "content": [
                {"type": "input_text", "text": "Order #123 arrived cracked."},
                {"type": "input_json", "data": {"order": 123}}
            ]}],
            "questions": [
                {"type": "choice", "name": "refund", "instructions": "Refund asked?",
                 "choices": [{"value": true}, {"value": false}, {"value": "true", "description": "literal"}]},
                {"instructions": "Damaged?"},
                {"type": "score", "name": "sev", "instructions": "Severity",
                 "levels": [{"label": "low"}, {"label": "high", "description": "urgent"}]}
            ]
        });
        let (body, plan) = to_upstream(&req, "decision-model").unwrap();
        assert_eq!(
            body["questions"]["q0"]["criteria"],
            json!({"true": "true", "false": "false", "true#2": "literal"})
        );
        assert_eq!(body["questions"]["q1"]["type"], "noul");
        assert_eq!(body["questions"]["q2"]["criteria"], json!(["low", "high: urgent"]));
        assert_eq!(body["state"]["messages"][0]["json"], json!([{"order": 123}]));

        let resp = json!({
            "answers": {
                "q0": {"type": "choice", "choice": "true", "confidence": 0.9, "probabilities": {"true": 0.95, "false": 0.04, "true#2": 0.01}},
                "q2": {"type": "score", "score": 0.8, "confidence": 0.5, "probabilities": {"0": 0.2, "1": 0.8}}
            },
            "usage": {"input_tokens": 42}
        });
        let out = from_upstream(&plan, &resp, "gpt-6-luna");
        assert_eq!(out["answers"][0]["choice"], json!(true));
        assert_eq!(
            out["answers"][0]["probabilities"][2],
            json!({"value": "true", "probability": 0.01})
        );
        assert_eq!(out["answers"][1], json!({"type": "refusal", "name": null}));
        assert_eq!(
            out["answers"][2]["probabilities"][1],
            json!({"label": "high", "value": 1, "probability": 0.8})
        );
        assert_eq!(out["usage"]["total_tokens"], 42);
    }

    #[test]
    fn lone_user_text_becomes_a_string_and_images_are_hoisted() {
        let q = json!([{"instructions": "x"}]);
        let (body, _) = to_upstream(
            &json!({"input": [{"role": "user", "content": "hi"}], "questions": q}),
            "m",
        )
        .unwrap();
        assert_eq!(body["state"], "hi");
        let img = json!({"input": [{"role": "user", "content": [{"type": "input_image", "image_url": "https://x/y.png"}]}], "questions": q});
        let (body, _) = to_upstream(&img, "m").unwrap();
        assert_eq!(body["images"], json!([{"url": "https://x/y.png"}]));
        assert_eq!(body["state"]["messages"][0]["content"], "[image 1]");
    }

    #[test]
    fn rejects_question_images_and_bad_counts() {
        let e = to_upstream(
            &json!({"input": "x", "questions": [{"instructions": [{"type": "input_image", "image_url": "u"}]}]}),
            "m",
        )
        .unwrap_err();
        assert_eq!(e.code.as_deref(), Some("unsupported_parameter"));
        let e = to_upstream(
            &json!({"input": "x", "questions": [{"type": "choice", "instructions": "x", "choices": [{"value": "a"}]}]}),
            "m",
        )
        .unwrap_err();
        assert_eq!(e.param.as_deref(), Some("questions[0].choices"));
        assert!(to_upstream(&json!({"input": "x", "questions": []}), "m").is_err());
    }
}
