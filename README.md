# qwen-token-plan-gateway

An **OpenAI-compatible gateway for [QwenCloud Token Plan](https://docs.qwencloud.com/token-plan/personal/token-plan-personal-overview)**.
Token Plan's OpenAI-compatible surface covers text only. Its speech, transcription, image,
video and decision models are reachable only through native DashScope routes, which OpenAI
SDKs and tools can't call. This gateway translates the OpenAI API to those routes, so any
OpenAI client can use every Token Plan model by changing only its base URL.

```python
from openai import OpenAI

client = OpenAI(base_url="https://your-gateway.example/v1", api_key="<gateway client key>")

client.audio.speech.create(model="tts-1", voice="alloy", input="Hello!")
client.audio.transcriptions.create(model="whisper-1", file=open("talk.mp3", "rb"))
client.images.generate(model="gpt-image-1", prompt="a red paper lantern", size="1024x1024")
client.videos.create(model="sora-2", prompt="a lantern over a lake", seconds="4", size="1280x720")
client.decisions.create(model="gpt-6-luna", input="It arrived broken.",
                        questions=[{"type": "predicate", "instructions": "Is the item damaged?"}])
client.chat.completions.create(model="qwen3.8-max", messages=[...])  # passed through

async with async_client.realtime.connect(model="gpt-realtime") as conn:  # live voice
    ...
```

One static Rust binary plus ffmpeg. Results are returned as bytes, not as Token Plan's
24-hour links. Billed calls are validated first. Errors come back in OpenAI's format.

## What it supports

| OpenAI API | Token Plan model | Notes |
|---|---|---|
| `POST /v1/audio/speech` | `qwen-audio-3.0-tts-plus` | mp3, opus, aac, flac, wav, pcm; mp3/pcm stream as they are synthesized; `stream_format: "sse"`; `speed` (0.5–2.0), `instructions` |
| `POST /v1/audio/transcriptions` | `qwen-audio-3.0-asr-flash` | `json`, `text`, `verbose_json` (segments, word timestamps), `srt`, `vtt`; `language`, `prompt`; audio over 5 minutes is split at pauses and stitched; `stream: true` |
| `POST /v1/images/generations`, `/v1/images/edits` | `qwen-image-3.0-pro`, `wan2.7-image`, `wan2.7-image-pro` | `b64_json` (default) or `url`; png/jpeg/webp; `n`; edits from multipart or JSON |
| `POST /v1/videos`, `GET /v1/videos[/{id}]`, `DELETE`, `/content`, `/remix`, `/edits`, `/extensions` | `wan3.0-video`, `happywan`, `happyhorse-1.1-t2v` | async tasks tracked in a local ledger; finished videos cached; `thumbnail` and `spritesheet` variants |
| `GET /v1/realtime` (WebSocket) | `qwen-audio-3.0-realtime-plus` | OpenAI's Realtime API, GA or beta: speech in and out, transcripts, function calling, server or semantic VAD; PCM16 24 kHz (or 8–48 kHz) and G.711 µ-law/A-law; `POST /v1/realtime/client_secrets` for browsers; WebSocket only, no WebRTC |
| `POST /v1/decisions` | `decision-model` | predicate, choice (typed values) and score questions; text, JSON and image input |
| `POST /v1/chat/completions`, `/v1/responses`, any other `/v1/*` | Token Plan's compatible mode | byte-for-byte passthrough, streaming included |
| `GET /v1/models` | live catalog + aliases | each entry says which endpoint serves it (`x_gateway_endpoint`) |
| `GET /v1/gateway/usage` | — | the calling key's usage today and over 30 days, and its daily caps |

**Model names.** OpenAI names are aliases: `tts-1`, `tts-1-hd`, `gpt-4o-mini-tts` → TTS;
`whisper-1`, `gpt-4o-transcribe`, `gpt-4o-mini-transcribe` → ASR; `gpt-image-1`, `dall-e-3`,
`dall-e-2` → `qwen-image-3.0-pro`; `sora-2` → `wan3.0-video`, `sora-2-pro` → `happywan`;
`gpt-6-luna` → `decision-model`; `gpt-realtime`, `gpt-realtime-mini`, `gpt-4o-realtime-preview`,
`gpt-4o-mini-realtime-preview` → `qwen-audio-3.0-realtime-plus`. Qwen model ids work directly
too. Aliases are configurable.

**Voices.** OpenAI voices map to the two `qwen-audio-3.0-tts-plus` system voices
(`alloy`, `coral`, `nova`, `sage`, `shimmer`, `marin` → `longanlingxin`; `ash`, `ballad`, `echo`,
`fable`, `onyx`, `verse`, `cedar` → `longanlufeng`). Any other name, or `{"id": "..."}`, is sent
as a Qwen voice id. Realtime has its own voices, mapped the same way to `longanqian` and
`longanlufeng` (`[realtime_voices]`). You can configure both maps.

**Native parameters.** Token Plan parameters without an OpenAI equivalent can be sent as extra
body fields. Images take `negative_prompt`, `seed`, `prompt_extend` and `watermark`. Videos take
those plus `resolution`, `ratio`, `duration` and `audio` (HappyWan only). All are validated.

**Not supported.** Some requests are refused with `400 unsupported_parameter` instead of
returning something different from what was asked:

- image `mask` and transparent backgrounds
- `/v1/images/variations`
- `/v1/audio/translations`
- per-question images in decisions (Token Plan ignores them)
- uploaded source videos for edits (Token Plan needs a URL, so pass `video[id]` of a video made
  through the gateway)
- video characters

Parameters that only tune quality (`quality`, `style`, `temperature`, …) are accepted and listed
in the `x-gateway-ignored-params` response header.

### Realtime voice

`/v1/realtime` is a WebSocket that speaks OpenAI's Realtime API, so voice agents built for it
(the OpenAI SDKs, the Agents SDK, Pipecat or LiveKit pipelines, Twilio media streams) work by
changing the base URL. It speaks the GA API by default and the beta API with
`OpenAI-Beta: realtime=v1`. Each event and audio chunk is translated to Token Plan's realtime
model and back:

- **Audio.** OpenAI sends PCM16 at 24 kHz; Token Plan takes 16 kHz. The gateway resamples
  input with a streaming polyphase filter, and converts G.711 µ-law/A-law (telephony, 8 kHz)
  both ways. `audio/pcm` also accepts `rate` 8000, 16000, 44100 or 48000.
- **Turns.** `server_vad` (threshold, silence) and push-to-talk (`turn_detection: null`) map
  directly; `semantic_vad` maps to Token Plan's `smart_turn_v2`.
- **Tools.** Function tools work both ways: the model's calls arrive as
  `response.function_call_arguments.*`; send a `function_call_output` item and `response.create`.
- **Extras.** Token Plan's own session fields pass through: `enable_search`, `search_options`,
  `max_history_turns`, `enable_speech_emotion`, `speech_rate`.
- **Differences.** Token Plan sets the voice once, in the first `session.update`.
  `conversation.item.truncate` is acknowledged but the full assistant text stays in context.
  `tool_choice` other than `auto`, non-function tools and transcription-only sessions are
  refused with an `error` event.

**Browsers** can't send headers on a WebSocket. Mint a one-use secret on your server with
`POST /v1/realtime/client_secrets` (`expires_after.seconds` 10–7200, default 600; an optional
`session` is applied first) and connect with the subprotocols
`realtime, openai-insecure-api-key.<secret>`. The beta `POST /v1/realtime/sessions` works too.

**WebSocket only, no WebRTC.** OpenAI also offers WebRTC (`POST /v1/realtime/calls` with an SDP
offer). Token Plan's realtime model is WebSocket-only, and bridging WebRTC would need the
gateway to run a media peer on published UDP ports, so it isn't supported: those routes, and
the older `POST /v1/realtime`, answer `400` with code `unsupported_transport` and point to the
WebSocket. A browser app holds a WebSocket with a client secret instead, as the admin
playground's Voice tab does. In the OpenAI JS SDK that is `OpenAIRealtimeWebSocket`, not
`OpenAIRealtimeWebRTC`; the Agents SDK needs `transport: "websocket"`.

**Limits.** Per key: `realtime_sessions_per_key` open at once (default 2),
`realtime_max_session_minutes` per session (30) and `realtime_minutes_per_day` (120) under
`[limits]`. Connections that fail (key, model, limits, Token Plan refusing) fail before the
upgrade with an OpenAI error body. A session at its limit gets a `session_expired` error event.
Usage records session seconds and Token Plan's tokens per response.

## Quick start

You need a Token Plan subscription key (`sk-sp-…`) and Docker with Compose.

Prebuilt images for `linux/amd64` and `linux/arm64` are published to GitHub Container Registry
as `ghcr.io/taha-svc/qwen-token-plan-gateway`:

| Tag | What it is |
|---|---|
| `latest` | the current `main` |
| `sha-<commit>` | one exact build, for pinning |
| `1.2.3`, `1.2`, `1` | releases, once versions are tagged |

**1. Make a directory with a `compose.yaml`:**

```sh
mkdir qwen-token-plan-gateway && cd qwen-token-plan-gateway
```

```yaml
services:
  gateway:
    image: ghcr.io/taha-svc/qwen-token-plan-gateway:latest
    restart: unless-stopped
    env_file: .env
    ports:
      - "127.0.0.1:8790:8790"   # this machine only; see "Exposing it" below
    volumes:
      - data:/data              # SQLite ledger, usage, admin account, cached videos
    # Hardening; the image runs as a non-root user and only writes to /data and /tmp.
    read_only: true
    tmpfs: [/tmp]
    cap_drop: [ALL]
    security_opt: ["no-new-privileges:true"]

volumes:
  data:
```

**2. Put your Token Plan key in `.env`** (readable only by you):

```sh
(umask 077; echo 'TPG_UPSTREAM_API_KEY=sk-sp-...' > .env)
```

**3. Start it and check it:**

```sh
docker compose up -d
curl http://127.0.0.1:8790/health          # {"status":"ok"}
```

**4. Create the admin account.** Open http://127.0.0.1:8790/admin. It asks for a one-time
setup token, printed in the log at startup:

```sh
docker compose logs gateway | grep setup_token
docker compose exec gateway qwen-token-plan-gateway setup-token   # or a fresh one (1 hour)
```

**5. Create a client key** on the admin UI's **Keys** page. Then point any OpenAI client at
`http://127.0.0.1:8790/v1`:

```sh
curl http://127.0.0.1:8790/v1/audio/speech -H "Authorization: Bearer $CLIENT_KEY" \
  -H 'content-type: application/json' -o hello.mp3 \
  -d '{"model": "tts-1", "voice": "alloy", "input": "Hello from Token Plan!"}'
```

Keys can come from `.env` too, if you prefer configuration over the UI:
`docker run --rm ghcr.io/taha-svc/qwen-token-plan-gateway gen-key` prints a new one; add
`TPG_API_KEYS=<key>` (comma-separated for several) to `.env` and `docker compose up -d`.

**Upgrading:** `docker compose pull && docker compose up -d`. To stay on one build, use a
`sha-<commit>` tag instead of `latest`.

**Exposing it** beyond this machine: keep the port on `127.0.0.1` and put an HTTPS reverse proxy
in front (the admin session cookie is `Secure`, which browsers accept over plain HTTP only on
`localhost` and `127.0.0.1`). [`deploy/`](deploy/) has a hardened Compose file, file and
Vault/OpenBao secrets, and reverse-proxy settings for streaming and large uploads. Every setting
is in [Configuration](#configuration).

### From source

You need Rust, Node (the version in [`web/.nvmrc`](web/.nvmrc)) to build the admin UI, and
ffmpeg on `PATH` at run time.

```sh
make                                                 # builds the admin UI, then the binary
./target/release/qwen-token-plan-gateway gen-key     # prints a client key and its SHA-256
export TPG_UPSTREAM_API_KEY=sk-sp-...                # your Token Plan key
export TPG_API_KEYS=tpg_...                          # one or more client keys, comma-separated
./target/release/qwen-token-plan-gateway             # listens on 127.0.0.1:8790
```

To build the image yourself: `make image` (or `docker build -t qwen-token-plan-gateway .`).

## Admin UI

Open `/admin` (the root URL redirects there) to manage the gateway in a browser:

![Overview: catalog, ffmpeg, keys, caps and live realtime sessions](docs/screenshots/overview.png)

| Playground: chat with thinking and activity | Playground: a live voice conversation |
|---|---|
| ![Chat playground](docs/screenshots/playground-chat.png) | ![Voice playground](docs/screenshots/playground-voice.png) |
| **Models: every API, its models, aliases and examples** | **Keys: create, rename and revoke** |
| ![Models page](docs/screenshots/models.png) | ![Keys page](docs/screenshots/keys.png) |

<p align="center">
  <img src="docs/screenshots/mobile-overview.png" width="260" alt="Overview on a phone, dark mode">
  <img src="docs/screenshots/mobile-playground.png" width="260" alt="Voice playground on a phone, dark mode">
  <img src="docs/screenshots/usage.png" width="420" alt="Usage per key and day">
</p>

- **Overview:** Token Plan reachability and model count, ffmpeg, data size, videos in progress,
  and the realtime sessions open right now.
- **Models:** every model your plan offers, grouped by API (chat, speech, transcription, images,
  videos, decisions, realtime), with its aliases, the limits the gateway enforces, what each API
  does, the last 30 days' usage, and copy-paste curl and OpenAI Python examples.
- **Playground:** a multi-turn chat on either the Chat Completions or the Responses API, with
  Token Plan's native **web search** (the searches and their sources are listed beside each
  reply) and the model's **thinking** shown collapsed above each answer (thinking can be forced
  on or off); a **voice** conversation over `/v1/realtime` from the browser's microphone
  (automatic or smart turns, or push to talk; type mid-call too; every event is listed); plus
  speech, transcription (upload, record, or the last speech clip), image
  generation, decisions and video. Calls run the real
  handlers under their own `admin-playground` label, so they cost credits and show under Usage;
  video asks for confirmation first.
- **Keys:** create client keys (shown once), rename and revoke them; changes take effect on the
  next request, no restart. Keys from the config, env or OpenBao are listed read-only.
- **Usage:** each key's speech characters, transcription seconds, images, videos, decision
  tokens and realtime seconds and tokens per UTC day.
- **Videos:** every video task across all keys, with its upstream task id (the only record of a
  billed job); download or delete.
- **Account:** change the admin password.

**The admin account.** Set `TPG_ADMIN_PASSWORD` (or `TPG_ADMIN_PASSWORD_HASH` from
`qwen-token-plan-gateway hash-password`) and optionally `TPG_ADMIN_USERNAME` (default `admin`), and
that is the only login. Leave them unset and the first visit to `/admin` asks you to create the
account. That step needs a one-time **setup token**, so whoever reaches the page first can't
claim the gateway: it is printed in the log at startup, valid for an hour, and
`qwen-token-plan-gateway setup-token` prints a new one (it works while the server runs).
`qwen-token-plan-gateway reset-admin` deletes the UI-created account if you lose its password.

Sessions are `HttpOnly`, `Secure`, `SameSite=Strict` cookies scoped to `/admin`, with a CSRF
token on every change. Five wrong passwords lock logins for 15 minutes. An API key never opens
the admin UI and an admin session never calls `/v1`. Serve it over HTTPS; for plain-http
localhost set `TPG_ADMIN_SECURE_COOKIE=false`.

## Configuration

Settings come from an optional TOML file (`config.toml` by default, or the first argument).
`TPG_*` environment variables override it. [`config.example.toml`](config.example.toml)
documents every key.

| Variable | Meaning | Default |
|---|---|---|
| `TPG_LISTEN` | listen address | `127.0.0.1:8790` |
| `TPG_UPSTREAM_API_KEY` | Token Plan key; or `…_FILE`, `…_COMMAND`, `…_VAULT` (see [Secrets](#secrets)) | — |
| `TPG_UPSTREAM_BASE_URL` | Token Plan host | `https://token-plan.maas.qwencloudapi.com` |
| `TPG_API_KEYS` | client keys, comma-separated, ≥ 16 chars each (optional: keys can be created in the admin UI); more from `TPG_API_KEYS_FILE`, `…_COMMAND` or `…_VAULT` | — |
| `TPG_API_KEY_SHA256` | client key digests instead of plaintext (`hash-key`) | — |
| `TPG_DATA_DIR` | SQLite ledger and cached videos | `data` |
| `TPG_FFMPEG` | ffmpeg binary | `ffmpeg` |
| `TPG_RESULT_HOSTS` | extra host suffixes results may be downloaded from | `aliyuncs.com` |
| `TPG_VAULT_ADDR`, `TPG_VAULT_TOKEN[_FILE]`, `TPG_VAULT_NAMESPACE` | where the Vault/OpenBao add-on reads `…_VAULT` secrets | — |
| `TPG_ADMIN_USERNAME` | admin login name | `admin` |
| `TPG_ADMIN_PASSWORD` / `TPG_ADMIN_PASSWORD_HASH` | the admin password (≥ 12 chars) or its argon2 hash; unset = first-run setup | — |
| `TPG_ADMIN_SECURE_COOKIE` | `Secure` on the admin cookie | `true` |
| `RUST_LOG` | log filter | `info` |

### Secrets

Each secret (the Token Plan key, and optionally more client keys) takes exactly one form:

| Form | Upstream key | Client keys | Notes |
|---|---|---|---|
| value | `TPG_UPSTREAM_API_KEY` | `TPG_API_KEYS` | simplest; keep it in an env file with mode 0600 |
| file | `TPG_UPSTREAM_API_KEY_FILE` | `TPG_API_KEYS_FILE` | Docker/Kubernetes secrets, or a file an agent keeps up to date |
| command | `TPG_UPSTREAM_API_KEY_COMMAND` | `TPG_API_KEYS_COMMAND` | stdout is the value: `op read op://…`, `pass show …`, `aws secretsmanager …` |
| Vault/OpenBao (add-on) | `TPG_UPSTREAM_API_KEY_VAULT` | `TPG_API_KEYS_VAULT` | `kv/data/<path>#<field>` from KV v2; needs `TPG_VAULT_ADDR` |

Files, commands and Vault fields are read again every 5 minutes (`secret_refresh_secs`), so a
rotation takes effect without a restart; a failed read keeps the last good value. Client-key
sources hold comma- or newline-separated keys (`#` starts a comment). Env commands are split
on whitespace (there's no shell in the image); use the config file's array form for arguments
with spaces.

**The Vault/OpenBao add-on** is the Cargo feature `vault`, on by default. It reads KV v2 over
HTTP(S) with a token (`TPG_VAULT_TOKEN` or a token file, re-read each time, so an agent can
renew it) or through an agent's unix-socket listener (`TPG_VAULT_ADDR=unix:///…/agent.sock`),
which adds its own token. `cargo build --no-default-features` leaves it out.

**Daily caps.** `[limits] videos_per_day` (default 20), `images_per_day` (default 200) and
`realtime_minutes_per_day` (default 120) are per client key, per UTC day. They're checked
before the billed call. `0` turns a cap off.

## Using it behind an LLM router

Any router that accepts an OpenAI-compatible provider can sit in front of the gateway:
Bifrost, LiteLLM-style proxies, or your own. Set the provider's base URL to
`https://your-gateway/v1` and give it a client key. Each client key gets its own usage counters,
caps and private video list. Give the router its own key, separate from keys used directly.

## Things to know

- **Billing safety.** Token Plan checks video parameters only after the job is queued and
  billed, and it can't list or cancel jobs. The gateway checks durations, sizes and ratios for
  each model before submitting, and records every accepted task in its ledger. Deleting a video
  removes the gateway's copy. The upstream job can't be cancelled.
- **Result links expire in about 24 hours.** The gateway downloads speech and images right
  away. A background poller downloads each finished video as soon as it's ready. Edits and
  extensions need the original Token Plan link, so they work only within that 24-hour window.
- **Videos are private to the key that created them.**
- **The OpenAI Videos API (Sora) was retired by OpenAI** in 2026. Its wire format is still in
  the official SDKs, which is what the gateway implements.

## Development

```sh
make check        # everything CI runs: lint, types and unit tests for the UI, the UI build,
                  # cargo fmt, clippy and tests, and the browser tests
make e2e          # just the browser tests (CHROMIUM=/usr/bin/chromium uses a system Chromium;
                  # otherwise Playwright downloads its own)
```

Besides Rust and Node, the checks need ffmpeg, Python 3 and Chromium.
`cd web && TPG_UPSTREAM_API_KEY=sk-sp-... npm run e2e:live` runs one real request per playground
tab against Token Plan (**it spends credits**; `TPG_E2E_VIDEO=1` adds one 2-second video).

The tests are end-to-end. The Rust ones run the real gateway against a fake Token Plan and a
fake result host, using responses recorded from the live API (`tests/fixtures/`). The browser
tests (`web/e2e/`, Playwright) drive the admin UI against a debug build of the gateway and the
same fake, on a desktop and a phone screen in light and dark mode, and fail on any console
error, Content-Security-Policy violation or sideways scrolling.

**Working on the admin UI.** The UI is React + TypeScript in [`web/`](web/), built with Vite and
embedded into the binary (the Rust build stops with instructions if it isn't built). For a live
reloading loop, run a gateway on port 8790 and the Vite dev server beside it:

```sh
make ui                                               # once, so the Rust build has a UI to embed
TPG_ADMIN_SECURE_COOKIE=false TPG_UPSTREAM_API_KEY=sk-sp-... cargo run
make dev                                              # http://localhost:5173/admin/
```

The dev server forwards `/admin/api` and `/v1` (including the realtime WebSocket) to the gateway
(`TPG_DEV_GATEWAY` points it elsewhere; `make dev DEV_PORT=5199` if 5173 is taken).
`scripts/smoke.py` is an opt-in live check through the official OpenAI Python SDK. **It spends
Token Plan credits.** `--video` adds one 2-second video.

How the code fits together: [docs/architecture.md](docs/architecture.md). Notes for coding
agents and contributors: [AGENTS.md](AGENTS.md).

## License

[MIT](LICENSE). Not affiliated with Alibaba Cloud, QwenCloud or OpenAI.
