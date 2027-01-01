# Architecture

qwen-token-plan-gateway is one Rust binary (axum + reqwest) that speaks the **OpenAI wire format**
to clients and Token Plan's **DashScope-native** protocol upstream. Token Plan offers an
OpenAI-compatible surface only for text (`/compatible-mode/v1/chat/completions`, `/responses`,
`/models`); everything else (speech, transcription, images, video, the decision model) needs
the native routes. This gateway does that translation.

```mermaid
flowchart LR
  C[OpenAI SDK / any OpenAI client] -->|Bearer client key| G[qwen-token-plan-gateway]
  B[LLM router, e.g. Bifrost] -->|Bearer client key| G
  G -->|passthrough + SSE| T[compatible-mode/v1: chat, responses, models]
  G -->|/v1/audio/speech| TTS[audio/tts/SpeechSynthesizer]
  G -->|/v1/audio/transcriptions| ASR[aigc/multimodal-generation]
  G -->|/v1/images/*| IMG[aigc/multimodal-generation]
  G -->|/v1/videos*| VID[aigc/video-generation + tasks]
  G -->|/v1/decisions| DEC[compatible-mode/v1/systemone]
  G -->|"/v1/realtime (WebSocket, both ways)"| RT[api-ws/v1/realtime]
  G --- DB[(SQLite: video ledger, usage)]
  G --- M[(media cache: videos, thumbnails)]
  G -->|signed result links| OSS[Alibaba OSS]
  G -.->|upstream key, refreshed| K[value, file, command or Vault/OpenBao]
```

## Code layout

| Path | Responsibility |
|---|---|
| `src/routes/` | HTTP edge: parse OpenAI requests (JSON or multipart), shape responses, record usage |
| `src/translate/` | Pure OpenAI ⇄ Token Plan mapping, no I/O; the tricky logic is unit-tested here |
| `src/upstream.rs` | The only module that knows Token Plan hosts, paths and headers; error-shape normalisation; result downloads restricted to an allowlist |
| `src/models.rs` | Which Qwen model serves which route, aliases, per-model limits checked before billing |
| `src/videos.rs` | Task polling, result caching, OpenAI `video` objects |
| `src/db.rs` | SQLite: video ledger and usage events |
| `src/media.rs` | ffmpeg: AAC/FLAC output, image conversion, long-audio splitting, thumbnails |
| `src/secrets/` | Upstream and client keys from a value, file or command, or the Vault/OpenBao add-on (`vault.rs`, Cargo feature `vault`); refreshed in the background |
| `src/auth.rs` | Client keys as SHA-256 digests, constant-time comparison; two sources (configuration and UI-created) swapped independently |
| `src/realtime/` | `/v1/realtime`: connection auth and limits (`mod.rs`), the socket loop (`bridge.rs`), GA/beta ⇄ Token Plan events (`translate.rs`, pure), resampling and G.711 (`audio.rs`), open sessions and client secrets (`registry.rs`) |
| `src/admin/` | Admin UI backend: account, sessions, CSRF, lockout (`auth.rs`), its SQLite tables (`store.rs`), the JSON API, the playground route, and serving the embedded UI |
| `web/` | The admin UI: React + TypeScript, built by Vite into `web/dist/` (see [Admin UI](#admin-ui)) |
| `build.rs` | Embeds `web/dist/` into the binary; fails with instructions if the UI isn't built |

## Admin UI

```mermaid
flowchart LR
  subgraph build["make ui (web/)"]
    SRC[React + TypeScript] --> VITE[Vite] --> DIST["web/dist: index.html + hashed assets/"]
  end
  DIST -->|"build.rs embeds"| BIN[gateway binary]
  B[Browser] -->|"/admin: embedded files"| BIN
  B -->|"cookie + x-csrf-token"| API["/admin/api/*"]
  B -->|"OpenAI SDK, same session"| PG["/admin/api/playground/*"]
  PG -->|"in-process, as admin-playground"| V1["/v1 handlers"]
  B -->|"ek_ secret as subprotocol"| RT["/v1/realtime"]
  API --> DB[(SQLite: admin_account, admin_sessions, admin_setup_tokens, api_keys)]
  API -->|create / revoke| KM[KeySet.managed]
  E[config / env / file / command / Vault keys] -->|refreshed| KX[KeySet.external]
  C[API clients] -->|Bearer| V1
  KM -->|checked by| V1
  KX -->|checked by| V1
```

- **Built, then embedded.** `web/` is a Vite + React 19 + TypeScript (strict) app with Tailwind
  and shadcn/ui components (copied into `web/src/components/ui/`, so they're ours to edit).
  `make ui` builds it into `web/dist/`; `build.rs` walks that folder (std only, it never runs
  npm) and generates a table of `(url, content type, bytes, immutable)` for `src/admin/mod.rs`
  to serve. Vite's content-hashed `assets/*` are cached `immutable`; everything else, and every
  API answer, is `no-store`. A missing `web/dist/` is a build error that says how to build it,
  so a binary never ships without its UI. One `Makefile` builds it for people, both CIs and the
  Dockerfile (a Node stage runs `make ui`, the Rust stage `make rust`).
- **The stack, and what isn't in it.** TypeScript (strict, the native `tsc` 7), React 19, Vite,
  Tailwind 4, shadcn/ui on Radix, `lucide-react` icons, the `openai` SDK, `react-markdown` +
  `remark-gfm`, Biome (lint and format, with `noDangerouslySetInnerHtml`), Vitest for the few
  pure functions worth it (the `<think>` splitter, transcript and event folding) and Playwright.
  The chat view is our own, built from those components (Deep Chat's shadow DOM and inline
  styles fought the CSP). Left out on purpose: a router, a data-fetching library, form and
  state libraries, toasts and web fonts; each is a few lines here or not needed.
- **No router or state library.** Hash routes (`lib/router.ts`, `#/<page>?<params>`) need no
  server fallback and keep the old links working; each page is a lazy chunk. The session
  context holds the CSRF token (in memory only; the cookie is `HttpOnly`) and a
  `not_signed_in` answer from any call returns to sign-in. Pages own their data (`useApi`).
- **The CSP didn't loosen.** `script-src 'self'; style-src 'self'`, no inline code, no CDN,
  `connect-src 'self'`. Vite's module-preload polyfill is off and nothing is inlined as a
  `data:` URL. Radix components that inject a `<style>` element (Select and Dialog lock
  scrolling that way) aren't used: selects are native `<select>` and confirmations a native
  `<dialog>`. The browser suite fails on any CSP violation, so a component that breaks this is
  caught.
- **The playground uses the official OpenAI JS SDK** (`lib/openai.ts`) with
  `baseURL: /admin/api/playground`, a placeholder key, `maxRetries: 0` (billed calls are never
  retried silently) and a `fetch` that adds the session's CSRF token. That route forwards only
  `content-type`, `accept` and `content-length`, so the SDK's `Authorization` and
  `x-stainless-*` headers never reach `/v1` (pinned by `admin_e2e`). The SDK loads only with the
  playground's chunk.
- **Playground route.** `/admin/api/playground/*` runs an allowlisted set of `/v1` requests
  through the same router in-process (`tower::ServiceExt::oneshot`), without the client-key
  layer, as the `admin-playground` label. It sits behind the session + CSRF check, so a session
  still never reaches `/v1` directly, and the allowlist keeps it off listing, deleting and
  passthrough routes.
- **Voice tab** (`playground/voice/`). A browser can't set headers on a WebSocket, so the tab
  mints a one-use client secret through the playground (billed to `admin-playground`) and opens
  the SDK's realtime socket to `/v1/realtime` with it, exactly as a customer's web app would.
  The SDK only allows `ws:` when the base URL says `ws:`, so plain-http gateways get it spelled
  out. The microphone is captured by an AudioWorklet (built as its own hashed file, so the CSP
  holds) at the device's rate, which the gateway resamples; audio captured while the socket
  opens is held and sent once it is open. Unmounting (leaving the playground, signing out)
  closes the socket and frees the microphone.
- **Model output is text.** Chat answers render as markdown through `react-markdown` without
  `rehype-raw`, so HTML in them is shown, never rendered; nothing uses `dangerouslySetInnerHTML`.
- **Models page.** `admin/catalog.rs` holds what each API does and its examples, and groups the
  live catalog by `models::Family` (including `Realtime`, so the realtime model isn't shown as
  chat) with the per-model limits from `video_spec` / `image_min_pixels`.
- **Browser tests** (`web/e2e/`, Playwright) run the real debug gateway against the fake Token
  Plan (`examples/fake_token_plan.rs`, the Rust tests' fake as a program) in four projects:
  1280 and 390 px wide, light and dark. Every test fails on a console error, a CSP violation or
  horizontal overflow (measured against the viewport, since an emulated phone widens its layout
  to fit overflowing content). Chromium's fake microphone drives recording and voice.
- **Licences.** `web/scripts/licenses.mjs` runs with every build: it writes the runtime
  packages' licences to `dist/licenses.txt` (served at `/admin/licenses.txt`) and fails the
  build on anything but MIT, Apache-2.0, BSD, ISC or 0BSD. Versions are pinned exactly.

- **Account source.** `TPG_ADMIN_PASSWORD[_HASH]` wins and disables setup; otherwise the account
  lives in `admin_account`. First-run setup needs a setup token (SHA-256 stored, 1 hour), logged
  at startup and issued by `setup-token`, and consumed in the same transaction that creates the
  account, so a race can't create two.
- **Two key sources.** The secret refresher replaces only the external digests and the admin
  API only the managed ones, so neither can drop the other's keys. Labels stay
  `key-<sha256[..8]>` for every source, so usage and video ownership don't depend on where a key
  came from.

## Request flow (speech, as an example)

```mermaid
sequenceDiagram
  participant C as Client
  participant G as Gateway
  participant U as Token Plan
  participant O as OSS
  C->>G: POST /v1/audio/speech {model: tts-1, voice: alloy, response_format}
  Note over G: auth, alias tts-1 → qwen-audio-3.0-tts-plus, voice alloy → longanlingxin
  alt mp3 or pcm
    G->>U: SpeechSynthesizer + X-DashScope-SSE: enable
    U-->>G: SSE chunks (base64 audio)
    G-->>C: raw audio bytes as they arrive
  else wav, opus, aac, flac
    G->>U: SpeechSynthesizer (JSON)
    U-->>G: {output.audio.url}
    G->>O: GET signed URL (allowlisted host, no redirects)
    G->>G: ffmpeg wav → aac/flac if asked
    G-->>C: audio bytes
  end
```

The first upstream SSE event is read before the response starts, so an upstream refusal (bad
voice, bad text) becomes a proper HTTP error instead of a truncated 200 stream.

## Realtime voice

```mermaid
sequenceDiagram
  participant C as Client (OpenAI Realtime, GA or beta)
  participant G as Gateway
  participant U as Token Plan realtime
  C->>G: GET /v1/realtime?model=gpt-realtime (Bearer, or subprotocol key / ek_ secret)
  Note over G: key or one-use secret, model alias, per-key session limit, daily minutes left
  G->>U: WS api-ws/v1/realtime?model=qwen-audio-3.0-realtime-plus (plan key)
  U-->>G: session.created
  G-->>C: 101 Switching Protocols, then session.created in the client's dialect
  C->>G: session.update {audio.output.voice: alloy, tools: [flat]}
  G->>U: session.update {voice: longanqian, tools: [{function}]}
  loop speaking
    C->>G: input_audio_buffer.append (24 kHz PCM or G.711)
    G->>U: input_audio_buffer.append (16 kHz PCM)
  end
  U-->>G: response.audio.delta (24 kHz)
  G-->>C: response.output_audio.delta (as is, or G.711)
  U-->>G: response.done {usage}
  G-->>C: response.done (tokens and session seconds recorded)
```

- **Fail before the upgrade.** The handler connects upstream and reads `session.created`
  before upgrading, so a bad key, an unknown model, a limit or Token Plan refusing comes back
  as an ordinary HTTP error with an OpenAI body. (Token Plan reports an unknown model as a bare
  `{code, message}` frame after its own handshake, recorded in B0.)
- **One loop, both directions** (`bridge.rs`): each send is awaited before the next read, so
  a slow client slows reading from Token Plan through TCP instead of growing a queue.
- **Translation is pure** (`translate.rs`): a `Translator` holds one session's formats,
  voice and ASR progress and maps each event, so the whole table is unit-tested. Token Plan is
  close to OpenAI's beta API; GA adds nested `session.audio`, `output_*` event names and
  `conversation.item.added/done`. Unknown events pass through both ways.
- **Resampling** (`audio.rs`) is a small streaming polyphase windowed-sinc filter (any rational
  ratio, state kept across chunks, flushed at a commit or the end of a reply) rather than a
  dependency. Token Plan's output is 24 kHz like OpenAI's, so PCM output passes through
  untouched; only G.711 output is converted.
- **WebSocket only.** OpenAI's WebRTC entry points (`/v1/realtime/calls`, `POST /v1/realtime`)
  answer `unsupported_transport` before any key check (a WebRTC browser presents an `ek_`
  secret, and a 401 would mislead). Token Plan has no WebRTC, so supporting it would mean
  terminating ICE/DTLS/SRTP and Opus in the gateway and publishing UDP ports past the reverse
  proxy: a lot of surface for clients that can use the WebSocket.
- **Client secrets** live in memory (SHA-256 of the secret, one use, 10 s–2 h). A restart
  invalidates them, which is fine for something meant to be used within seconds.
- **Facts from the B0 probe** (`tests/fixtures/realtime_b0.jsonl`, which the fake upstream in
  `tests/common` replays): input is 16 kHz PCM only; tools are Chat-style `{function: {...}}`;
  unknown session fields are accepted silently, so GA's nested shape must be flattened;
  `qwen-audio-3.0-realtime-flash` isn't in the plan; usage is in tokens.

## Decisions that shape the code

- **Validate before billing.** Token Plan validates *async* (video) parameters only after the
  job is queued and billed, and an accepted task can be neither listed nor cancelled. Every
  video parameter is checked locally against `models::video_spec` first, and the ledger row
  is written before the create call returns.
- **Return bytes, not links.** Result URLs are signed OSS links that expire in about 24 hours
  (TTS links are plain `http`). Speech and images are downloaded and returned inline
  (`b64_json` is the image default, as for `gpt-image-1`). Finished videos are downloaded by a
  background poller so they survive the expiry even if no client polls.
- **Downloads are allowlisted** (`result_hosts`, default `aliyuncs.com`) and never follow
  redirects: the gateway only fetches links Token Plan handed it, never client-supplied URLs.
  Client URLs (image inputs, first frames) are forwarded to Token Plan untouched.
- **Refuse what can't be honoured.** Parameters with no Token Plan equivalent that change the
  result (`mask`, transparent backgrounds, TTS speed outside 0.5–2.0, question-level images
  for decisions, uploaded source videos) return 400 `unsupported_parameter`. Parameters that
  only tune quality (`quality`, `style`, `temperature`, …) are accepted and listed in an
  `x-gateway-ignored-params` response header.
- **Videos are private to the key that made them.** Every ledger query is scoped by the key's
  label, so one gateway can serve several clients.
- **Errors are OpenAI-shaped.** Token Plan has two error shapes (`{code, message, request_id}`
  and, on compatible-mode routes, OpenAI's `{error: {...}}`); both map to
  `{"error": {message, type, param, code}}`. A 401/403 on the gateway's own upstream key is a
  502 to the client, since it is not the client's fault.
- **Secrets are never written by the gateway.** The upstream key comes from a value, a file, a
  command or the Vault/OpenBao add-on (`secrets/`), and every source but a plain value is re-read
  every 5 minutes. Exactly one form per secret, so there's no hidden precedence. Client keys are
  held as digests only.
- Any native route with an unknown model → `404 {"code":"InvalidParameter","message":"Model not exist."}`, at no cost. **Probe with an invalid model, never with invalid parameters on a valid one.**
- Decision `score` criteria must be an array of level descriptions; `choice` criteria is an object. Question-level images are silently ignored upstream.
- TTS voices that work on `qwen-audio-3.0-tts-plus`: `longanlingxin`, `longanlufeng`, `longanhuan_v3.6`; the `loong*` English voices fail with `Engine error [411]`. The default format is wav. SSE chunks of mp3 concatenate into a valid file.
- ASR returns `output.text` plus a `sentence` with word timings in ms; one request holds ≤ 5 minutes.
- Image usage fields are `output_width/output_height/output_image_count`.
- Unknown or expired task ids return `200 {task_status: "UNKNOWN"}`, never 404.
- wan3.0-video: 2–30 s; HappyWan: 2–45 s or `-1`; HappyHorse text-to-video: 3–15 s.

## Testing

E2E tests (`tests/e2e.rs`) run the real gateway against a fake Token Plan and fake OSS host
(`tests/common/mod.rs`) that answer with the recorded shapes, sending requests the way the
OpenAI SDKs do (multipart for transcriptions, edits and videos). Unit tests cover the pure
translators. `scripts/smoke.py` is the opt-in live check through the official OpenAI SDK.
