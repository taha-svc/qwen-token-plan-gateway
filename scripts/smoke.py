#!/usr/bin/env python3
"""Live smoke test through the official OpenAI Python SDK. COSTS TOKEN PLAN CREDITS.

Default run (cheap): models, one chat call, a decision, TTS (mp3 streamed + wav), a TTS -> ASR
round trip, one 1024x1024 image. `--video` adds one 2-second 480P video (the expensive part).

    TPG_SMOKE_KEY=<client key> .venv/bin/python scripts/smoke.py https://your-gateway.example/v1 [--video]
"""

import argparse
import base64
import os
import sys
import time
from pathlib import Path

from openai import OpenAI

OUT = Path(os.environ.get("TPG_SMOKE_OUT", "/tmp/tpg-smoke"))
SENTENCE = "The quick brown fox jumps over the lazy dog."


def step(name):
    print(f"-- {name}", flush=True)


def check(cond, message):
    if not cond:
        sys.exit(f"FAIL: {message}")
    print(f"   ok: {message}")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("base_url")
    ap.add_argument("--video", action="store_true", help="also generate one short video (costs more)")
    args = ap.parse_args()
    OUT.mkdir(parents=True, exist_ok=True)
    client = OpenAI(base_url=args.base_url, api_key=os.environ["TPG_SMOKE_KEY"], timeout=600)

    step("models")
    ids = {m.id for m in client.models.list()}
    check({"decision-model", "whisper-1", "sora-2"} <= ids, "catalog has upstream models and aliases")

    step("chat passthrough")
    chat = client.chat.completions.create(
        model="qwen3.8-flash", messages=[{"role": "user", "content": "Reply with the word pong."}], max_tokens=20
    )
    check("pong" in (chat.choices[0].message.content or "").lower(), "chat answered")

    step("decision")
    d = client.decisions.create(
        model="gpt-6-luna",
        input="My order arrived with a cracked screen and I want my money back.",
        questions=[
            {"type": "predicate", "name": "damaged", "instructions": "Does the customer report a damaged item?"},
            {"type": "choice", "name": "refund", "instructions": "Does the customer ask for a refund?",
             "choices": [{"value": True}, {"value": False}]},
            {"type": "score", "name": "urgency", "instructions": "How urgent is this?",
             "levels": [{"label": "low"}, {"label": "medium"}, {"label": "high"}]},
        ],
    )
    answers = {a.name: a for a in d.answers}
    check(answers["damaged"].probability > 0.8, f"predicate probability {answers['damaged'].probability:.3f}")
    check(answers["refund"].choice is True, "boolean choice comes back typed")
    check(len(answers["urgency"].probabilities) == 3, f"score {answers['urgency'].score:.2f} with 3 levels")

    step("speech (mp3, streamed)")
    mp3 = OUT / "speech.mp3"
    with client.audio.speech.with_streaming_response.create(model="tts-1", voice="alloy", input=SENTENCE) as r:
        r.stream_to_file(mp3)
    check(mp3.read_bytes()[:3] in (b"ID3", b"\xff\xfb", b"\xff\xf3"), f"mp3 {mp3.stat().st_size} bytes")

    step("speech (wav, via result file)")
    wav = client.audio.speech.create(model="gpt-4o-mini-tts", voice="onyx", input="Hello.", response_format="wav")
    check(wav.content[:4] == b"RIFF", f"wav {len(wav.content)} bytes")

    step("transcription of the mp3")
    with mp3.open("rb") as f:
        t = client.audio.transcriptions.create(
            model="whisper-1", file=f, language="en", response_format="verbose_json", timestamp_granularities=["word"]
        )
    words = lambda s: [w.strip(".,").lower() for w in s.split()]
    check(words(t.text) == words(SENTENCE), f"round trip: {t.text!r}")
    check(len(t.words or []) >= 9, f"{len(t.words or [])} word timestamps")

    step("image")
    img = client.images.generate(model="gpt-image-1", prompt="A small red paper lantern, flat illustration", size="1024x1024")
    png = base64.b64decode(img.data[0].b64_json)
    (OUT / "image.png").write_bytes(png)
    check(png[:4] == b"\x89PNG", f"png {len(png)} bytes, size {img.size}")

    if args.video:
        step("video (2 s, 480P)")
        v = client.videos.create(model="sora-2", prompt="A red paper lantern drifting over a calm lake at dusk",
                                 seconds="2", size="854x480")
        print(f"   {v.id} {v.status}")
        deadline = time.time() + 900
        while v.status in ("queued", "in_progress") and time.time() < deadline:
            time.sleep(15)
            v = client.videos.retrieve(v.id)
            print(f"   {v.status}", flush=True)
        check(v.status == "completed", f"video {v.status} {v.error}")
        content = client.videos.download_content(v.id)
        (OUT / "video.mp4").write_bytes(content.content)
        check(content.content[4:8] == b"ftyp", f"mp4 {len(content.content)} bytes")
        thumb = client.videos.download_content(v.id, variant="thumbnail")
        check(thumb.content[:4] == b"RIFF", "thumbnail webp")

    print(f"PASS (outputs in {OUT})")


if __name__ == "__main__":
    main()
