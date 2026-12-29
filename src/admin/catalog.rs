//! The admin "Models" page: every model the gateway serves, grouped by API, with what each API
//! does, how to call it, and what the plan used on it. Pure functions over the upstream catalog
//! and config, so the grouping is unit-tested.

use std::collections::{BTreeMap, HashMap};

use serde_json::{Value, json};

use crate::models::{Family, image_min_pixels, video_spec};
use crate::routes::models::endpoint;

/// One API the gateway offers. Examples use `{base}` (the gateway's `/v1` URL) and `{model}`.
pub struct ApiDoc {
    pub family: Family,
    pub id: &'static str,
    pub title: &'static str,
    pub method: &'static str,
    pub summary: &'static str,
    pub notes: &'static [&'static str],
    /// The usage kind this API records (`state::kind`), if any.
    pub usage_kind: Option<&'static str>,
    pub unit: &'static str,
    pub playground: bool,
    pub curl: &'static str,
    pub python: &'static str,
}

const CLIENT: &str = "from openai import OpenAI\nclient = OpenAI(base_url=\"{base}\", api_key=KEY)\n";

pub const APIS: &[ApiDoc] = &[
    ApiDoc {
        family: Family::Text,
        id: "chat",
        title: "Chat and Responses",
        method: "POST",
        summary: "Text models, passed through unchanged to Token Plan's OpenAI-compatible API, streaming \
                  included. /v1/responses works the same way.",
        notes: &[
            "Token Plan bills text by tokens; the gateway doesn't count them, so they don't appear under Usage.",
            "The model \"auto\" lets Token Plan pick one for each request.",
            "Any /v1 path the gateway doesn't translate is forwarded as-is.",
        ],
        usage_kind: None,
        unit: "",
        playground: true,
        curl: "curl {base}/chat/completions \\\n  -H \"Authorization: Bearer $KEY\" -H 'content-type: application/json' \\\n  -d '{\"model\": \"{model}\", \"messages\": [{\"role\": \"user\", \"content\": \"Hello\"}]}'",
        python: "r = client.chat.completions.create(\n    model=\"{model}\",\n    messages=[{\"role\": \"user\", \"content\": \"Hello\"}],\n)\nprint(r.choices[0].message.content)",
    },
    ApiDoc {
        family: Family::Speech,
        id: "speech",
        title: "Speech (text to speech)",
        method: "POST",
        summary: "Turns text into audio and returns the audio bytes. mp3 and pcm stream while they're synthesized.",
        notes: &[
            "response_format: mp3 (default), opus, aac, flac, wav or pcm.",
            "speed 0.5–2.0 sets the speaking rate; instructions set tone or emotion.",
            "stream_format: \"sse\" sends speech.audio.delta events with base64 audio.",
            "Up to 4096 characters per request.",
        ],
        usage_kind: Some("speech_characters"),
        unit: "characters",
        playground: true,
        curl: "curl {base}/audio/speech \\\n  -H \"Authorization: Bearer $KEY\" -H 'content-type: application/json' \\\n  -d '{\"model\": \"{model}\", \"voice\": \"alloy\", \"input\": \"Hello there\"}' -o speech.mp3",
        python: "with client.audio.speech.with_streaming_response.create(\n    model=\"{model}\", voice=\"alloy\", input=\"Hello there\",\n) as r:\n    r.stream_to_file(\"speech.mp3\")",
    },
    ApiDoc {
        family: Family::Transcription,
        id: "transcription",
        title: "Transcription (speech to text)",
        method: "POST",
        summary: "Turns an uploaded audio file into text (multipart upload, like OpenAI's Whisper API).",
        notes: &[
            "response_format: json, text, verbose_json (segments and word timestamps), srt or vtt.",
            "language and prompt (domain terms, up to 400 characters) improve accuracy.",
            "Audio longer than about 5 minutes is split at pauses and stitched back together.",
        ],
        usage_kind: Some("transcription_seconds"),
        unit: "seconds",
        playground: true,
        curl: "curl {base}/audio/transcriptions \\\n  -H \"Authorization: Bearer $KEY\" \\\n  -F model={model} -F file=@speech.mp3",
        python: "with open(\"speech.mp3\", \"rb\") as f:\n    t = client.audio.transcriptions.create(model=\"{model}\", file=f)\nprint(t.text)",
    },
    ApiDoc {
        family: Family::Image,
        id: "image",
        title: "Images",
        method: "POST",
        summary: "Generates images from a prompt (/v1/images/generations) or edits source images (/v1/images/edits).",
        notes: &[
            "Returns b64_json by default, because Token Plan's image links expire after a day; response_format: \"url\" returns the link.",
            "size is WxH or auto; output_format png, jpeg or webp.",
            "Edits take the source images as multipart image[] parts. mask and transparent backgrounds aren't supported.",
        ],
        usage_kind: Some("images"),
        unit: "images",
        playground: true,
        curl: "curl {base}/images/generations \\\n  -H \"Authorization: Bearer $KEY\" -H 'content-type: application/json' \\\n  -d '{\"model\": \"{model}\", \"prompt\": \"A red paper lantern\", \"size\": \"1024x1024\"}'",
        python: "import base64\nimg = client.images.generate(model=\"{model}\", prompt=\"A red paper lantern\", size=\"1024x1024\")\nopen(\"lantern.png\", \"wb\").write(base64.b64decode(img.data[0].b64_json))",
    },
    ApiDoc {
        family: Family::Video,
        id: "video",
        title: "Videos",
        method: "POST",
        summary: "Generates video asynchronously: create a job, poll it, then download the MP4.",
        notes: &[
            "POST /v1/videos returns a queued job; poll GET /v1/videos/{id}; download GET /v1/videos/{id}/content (also variant=thumbnail or spritesheet).",
            "The most expensive API. Parameters are checked here first because Token Plan bills a job even when it later rejects it, and can't cancel one.",
            "Remixes, edits and extensions work on videos made through the gateway, within 24 hours.",
        ],
        usage_kind: Some("videos"),
        unit: "videos",
        playground: true,
        curl: "curl {base}/videos \\\n  -H \"Authorization: Bearer $KEY\" -H 'content-type: application/json' \\\n  -d '{\"model\": \"{model}\", \"prompt\": \"A paper lantern over a lake\", \"seconds\": \"4\", \"size\": \"1280x720\"}'",
        python: "video = client.videos.create(\n    model=\"{model}\", prompt=\"A paper lantern over a lake\", seconds=\"4\", size=\"1280x720\",\n)\n# poll client.videos.retrieve(video.id) until video.status == \"completed\", then:\nclient.videos.download_content(video.id).write_to_file(\"lantern.mp4\")",
    },
    ApiDoc {
        family: Family::Decision,
        id: "decision",
        title: "Decisions",
        method: "POST",
        summary: "Typed answers about some input: how likely a statement is (predicate), a pick from fixed options (choice), or a score on ordered levels (score).",
        notes: &[
            "Input is text, a list of messages, JSON parts or images (up to 16).",
            "1–400 questions per request; answers come back in question order.",
            "Images inside a question's instructions are refused, because Token Plan ignores them.",
        ],
        usage_kind: Some("decision_input_tokens"),
        unit: "input tokens",
        playground: true,
        curl: "curl {base}/decisions \\\n  -H \"Authorization: Bearer $KEY\" -H 'content-type: application/json' \\\n  -d '{\"model\": \"{model}\", \"input\": \"It arrived broken.\", \"questions\": [{\"type\": \"predicate\", \"instructions\": \"Is the item damaged?\"}]}'",
        python: "d = client.decisions.create(\n    model=\"{model}\",\n    input=\"It arrived broken.\",\n    questions=[{\"type\": \"predicate\", \"instructions\": \"Is the item damaged?\"}],\n)\nprint(d.answers[0].probability)",
    },
    ApiDoc {
        family: Family::Realtime,
        id: "realtime",
        title: "Realtime voice",
        method: "WS",
        summary: "Live speech-to-speech over WebSocket, as OpenAI's Realtime API (GA, or beta with OpenAI-Beta: realtime=v1). Audio, transcripts, tool calls and server VAD.",
        notes: &[
            "Audio is PCM16 at 24 kHz (OpenAI's default), PCM at 8, 16, 44.1 or 48 kHz, or G.711 µ-law/A-law; the gateway converts it to Token Plan's 16 kHz input.",
            "Browsers can't send headers on a WebSocket: mint a one-use secret with POST /v1/realtime/client_secrets and pass it as the subprotocol openai-insecure-api-key.<secret>.",
            "semantic_vad maps to Token Plan's smart_turn_v2. The voice is fixed by the first session.update.",
            "Usage counts session time; the daily realtime cap is in minutes per key.",
        ],
        usage_kind: Some("realtime_seconds"),
        unit: "session seconds",
        playground: true,
        curl: "# Mint a one-use secret for a browser (it then connects to {ws}/realtime).\ncurl {base}/realtime/client_secrets \\\n  -H \"Authorization: Bearer $KEY\" -H 'content-type: application/json' \\\n  -d '{\"session\": {\"type\": \"realtime\", \"model\": \"{model}\", \"audio\": {\"output\": {\"voice\": \"marin\"}}}}'",
        python: "",
    },
];

/// Per-model facts the gateway enforces: video length and shape limits, image minimum size.
fn model_notes(family: Family, id: &str) -> Vec<String> {
    match family {
        Family::Video => video_spec(id)
            .map(|spec| {
                let auto = if spec.smart_duration { " or automatic" } else { "" };
                let mut notes = vec![
                    format!("{}–{} s{auto}", spec.min_seconds, spec.max_seconds),
                    format!("ratios {}", spec.ratios.join(", ")),
                ];
                notes.push(
                    if spec.first_frame {
                        "first-frame image: yes"
                    } else {
                        "text only"
                    }
                    .into(),
                );
                if spec.remix.is_some() {
                    notes.push("edit, extend and remix: yes".into());
                }
                notes
            })
            .unwrap_or_else(|| vec!["not supported for generation".into()]),
        Family::Image => match image_min_pixels(id) {
            0 => Vec::new(),
            px => vec![format!("at least {px} pixels (e.g. 768x768)")],
        },
        _ => Vec::new(),
    }
}

/// `upstream`: model ids in the plan's live catalog (empty if it couldn't be read).
/// `usage`: kind → (requests, units) over the period shown.
/// OpenAI voice names and the Token Plan voices they map to, per API.
pub struct VoiceMaps<'a> {
    pub speech: &'a BTreeMap<String, String>,
    pub realtime: &'a BTreeMap<String, String>,
}

pub fn catalog_json(
    upstream: &[String],
    aliases: &BTreeMap<String, String>,
    voices: VoiceMaps<'_>,
    usage: &HashMap<String, (i64, f64)>,
) -> Value {
    let families: Vec<Value> = APIS
        .iter()
        .map(|api| {
            let mut models: BTreeMap<String, (bool, Vec<String>)> = upstream
                .iter()
                .filter(|id| Family::of(id) == api.family)
                .map(|id| (id.clone(), (true, Vec::new())))
                .collect();
            for (alias, target) in aliases {
                if Family::of(target) == api.family {
                    // A target missing from the live catalog is marked, not hidden: requests to it
                    // will fail upstream, which is worth seeing.
                    let entry = models
                        .entry(target.clone())
                        .or_insert((upstream.is_empty(), Vec::new()));
                    entry.1.push(alias.clone());
                }
            }
            let models: Vec<Value> = models
                .into_iter()
                .map(|(id, (in_plan, aliases))| {
                    json!({ "id": id, "in_plan": in_plan, "aliases": aliases, "notes": model_notes(api.family, &id) })
                })
                .collect();
            let mut notes: Vec<String> = api.notes.iter().map(|n| n.to_string()).collect();
            let voice_map = match api.family {
                Family::Speech => Some(voices.speech),
                Family::Realtime => Some(voices.realtime),
                _ => None,
            };
            if let Some(map) = voice_map {
                let mut by_voice: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
                for (openai, qwen) in map {
                    by_voice.entry(qwen).or_default().push(openai);
                }
                for (qwen, names) in by_voice {
                    notes.push(format!(
                        "Voices {} speak as {qwen}; any other name is sent as a Qwen voice id.",
                        names.join(", ")
                    ));
                }
            }
            let used = api.usage_kind.and_then(|k| usage.get(k)).copied();
            json!({
                "id": api.id,
                "title": api.title,
                "method": api.method,
                "endpoint": endpoint(api.family),
                "summary": api.summary,
                "notes": notes,
                "usage": api.usage_kind.map(|kind| json!({
                    "kind": kind,
                    "unit": api.unit,
                    "requests": used.map_or(0, |u| u.0),
                    "units": used.map_or(0.0, |u| u.1),
                })),
                "playground": api.playground,
                "examples": examples(api),
                "models": models,
            })
        })
        .collect();
    json!({ "families": families })
}

/// The realtime example needs the async client; the others share [`CLIENT`].
const REALTIME_PYTHON: &str = "import asyncio\nfrom openai import AsyncOpenAI\n\nasync def main():\n    client = AsyncOpenAI(base_url=\"{base}\", api_key=KEY)\n    async with client.realtime.connect(model=\"{model}\") as conn:\n        await conn.session.update(session={\"type\": \"realtime\", \"output_modalities\": [\"text\"]})\n        await conn.conversation.item.create(item={\"type\": \"message\", \"role\": \"user\",\n            \"content\": [{\"type\": \"input_text\", \"text\": \"Say hello!\"}]})\n        await conn.response.create()\n        async for event in conn:\n            if event.type == \"response.output_text.delta\":\n                print(event.delta, end=\"\")\n            elif event.type == \"response.done\":\n                break\n\nasyncio.run(main())";

fn examples(api: &ApiDoc) -> Value {
    match api.family {
        Family::Realtime => json!({ "curl": api.curl, "python": REALTIME_PYTHON }),
        _ if api.curl.is_empty() => Value::Null,
        _ => json!({ "curl": api.curl, "python": format!("{CLIENT}{}", api.python) }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{default_model_aliases, default_realtime_voices, default_voices};

    fn maps() -> VoiceMaps<'static> {
        static SPEECH: std::sync::LazyLock<BTreeMap<String, String>> = std::sync::LazyLock::new(default_voices);
        static REALTIME: std::sync::LazyLock<BTreeMap<String, String>> =
            std::sync::LazyLock::new(default_realtime_voices);
        VoiceMaps {
            speech: &SPEECH,
            realtime: &REALTIME,
        }
    }

    fn family<'a>(v: &'a Value, id: &str) -> &'a Value {
        v["families"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["id"] == id)
            .unwrap()
    }

    #[test]
    fn groups_models_by_api_with_aliases_and_limits() {
        let upstream: Vec<String> = [
            "qwen3.8-max",
            "qwen-audio-3.0-tts-plus",
            "wan3.0-video",
            "wan2.7-image",
            "qwen-audio-3.0-realtime-plus",
        ]
        .map(String::from)
        .into();
        let usage = HashMap::from([("speech_characters".to_owned(), (3, 120.0))]);
        let v = catalog_json(&upstream, &default_model_aliases(), maps(), &usage);

        let speech = family(&v, "speech");
        assert_eq!(speech["endpoint"], "/v1/audio/speech");
        assert_eq!(speech["models"][0]["id"], "qwen-audio-3.0-tts-plus");
        assert_eq!(
            speech["models"][0]["aliases"],
            json!(["gpt-4o-mini-tts", "tts-1", "tts-1-hd"])
        );
        assert_eq!(
            speech["usage"],
            json!({"kind": "speech_characters", "unit": "characters", "requests": 3, "units": 120.0})
        );
        assert!(
            speech["notes"]
                .as_array()
                .unwrap()
                .iter()
                .any(|n| n.as_str().unwrap().contains("speak as longanlufeng"))
        );

        let chat = family(&v, "chat");
        assert_eq!(
            chat["models"].as_array().unwrap().len(),
            1,
            "realtime is not a chat model"
        );
        assert_eq!(chat["usage"], Value::Null);
        assert_eq!(
            family(&v, "realtime")["models"][0]["id"],
            "qwen-audio-3.0-realtime-plus"
        );
        let realtime = family(&v, "realtime");
        assert!(
            realtime["examples"]["python"]
                .as_str()
                .unwrap()
                .contains("client.realtime.connect")
        );
        assert!(
            realtime["notes"]
                .as_array()
                .unwrap()
                .iter()
                .any(|n| n.as_str().unwrap().contains("speak as longanqian")),
            "realtime lists its own voice map"
        );

        let video = family(&v, "video");
        let wan = video["models"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["id"] == "wan3.0-video")
            .unwrap();
        assert_eq!(wan["aliases"], json!(["sora-2"]));
        assert_eq!(wan["notes"][0], "2–30 s or automatic");
        let happywan = video["models"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["id"] == "happywan")
            .unwrap();
        assert_eq!(
            happywan["in_plan"], false,
            "an alias target missing from the catalog is flagged"
        );

        let image = family(&v, "image");
        let wan_image = image["models"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["id"] == "wan2.7-image")
            .unwrap();
        assert!(wan_image["notes"][0].as_str().unwrap().contains("589824"));
        assert!(
            family(&v, "decision")["examples"]["python"]
                .as_str()
                .unwrap()
                .starts_with("from openai import OpenAI")
        );
    }

    #[test]
    fn without_a_catalog_alias_targets_are_assumed_present() {
        let v = catalog_json(&[], &default_model_aliases(), maps(), &HashMap::new());
        assert_eq!(family(&v, "transcription")["models"][0]["in_plan"], true);
    }
}
