# Plan: web admin UI and realtime voice

Status: Part A **largely built** (see Phases); Part B **built** (B0–B5; see its Phases);
Part C **shelved** (2026-12-28): `/v1/responses` stays a passthrough with no gateway search cap. These are the two deferred pieces from the first release. Both build
on the existing layout (`routes/` edge, `translate/` pure mapping, `upstream.rs` as the only
Token Plan client) and on the same rules: e2e tests against fakes first, validate before
billing, secrets never on disk. See `docs/architecture.md` for the current system.

Recommended order: **admin UI first.** Realtime adds per-key concurrency limits and
minute-based usage that are much easier to manage once keys, caps and usage have a UI.

---

## Part A: web admin UI

### Goals

1. Manage client API keys without restarts or editing env files: create (shown once), label,
   revoke, set per-key caps and allowed endpoints.
2. See usage: per key, per kind (images, videos, speech characters, transcription seconds,
   decision tokens), per day, with the daily caps next to it.
3. Operate the video ledger across all keys: status, upstream task id (the only record of a
   billed job), download, delete, and spot tasks stuck in progress.
4. Check health: upstream key source and last refresh, the upstream model catalog, ffmpeg
   present, data-dir size.
5. Edit runtime settings without a redeploy: model aliases, voice map, default caps.

Non-goals: multi-tenant billing, per-user accounts, editing secrets (the upstream key stays in
its configured source).

### Design

```mermaid
flowchart LR
  A[Admin browser] -->|session cookie + CSRF| UI["static UI, embedded in the binary"]
  A -->|JSON| API["/admin/api/*"]
  API --> DB[(SQLite: keys, settings, usage, videos)]
  C[API clients] -->|Bearer key| V1["/v1/*"]
  V1 -->|digest lookup| KS[KeySet: configured + DB keys]
  DB --> KS
```

- **Always on, account set up on first visit** (changed 2026-12-26 from "off unless
  configured"). `TPG_ADMIN_PASSWORD[_HASH]` makes that the only login; otherwise the first visit
  creates the account, guarded by a one-time setup token from the logs or `setup-token`.
- **Separate auth from API keys.** An API key never opens the UI and a session never calls
  `/v1/*`. Session cookie `HttpOnly`, `Secure`, `SameSite=Strict`, 12 h; a per-session CSRF
  token on every state-changing request; 15-minute lockout after 5 wrong passwords; strict CSP
  (same-origin scripts only, no framing). Optional later: OIDC login.
- **No front-end build step.** Plain HTML + one small vanilla-JS module + CSS, embedded with
  `include_str!`, served at `/admin`. Keeps the binary self-contained and the supply chain at
  zero npm packages.
- **Keys move into SQLite.** New table `keys(id, label, sha256, created_at, last_used_at,
  revoked_at, caps_json, endpoints_json)`. Keys from the configuration still work and show as
  read-only "external" keys. `KeySet` merges both sources; a create or revoke swaps the set
  atomically, so it takes effect on the next request.
- **Per-key policy.** `caps_json` overrides the global `[limits]` per key; `endpoints_json`
  restricts a key to some routes (for example a router's key without video). Checked in the auth
  middleware, so a disallowed route never reaches a handler.
- **Settings table** `settings(key, value_json, updated_at)` overlays `model_aliases`,
  `voices` and default caps from the config file. The file stays the bootstrap; the UI wins after.
  Every change is logged with the old and new value.
- **Usage views** read the existing `usage` table; add a daily rollup index. An optional
  request log (`requests(at, key, route, status, ms, upstream_request_id)`, kept 7 days) makes
  errors visible without reading container logs.

### Admin API

| Method + path | Purpose |
|---|---|
| `POST /admin/api/login`, `POST /admin/api/logout` | session |
| `GET /admin/api/overview` | upstream key source + last refresh, catalog size, ffmpeg check, data size, in-flight videos |
| `GET/POST /admin/api/keys`, `PATCH/DELETE /admin/api/keys/{id}` | list, create (returns the key once), label/caps/endpoints, revoke |
| `GET /admin/api/usage?key=&from=&to=` | per-day totals by kind |
| `GET /admin/api/videos?key=&status=`, `DELETE /admin/api/videos/{id}` | ledger across keys |
| `GET/PUT /admin/api/settings` | aliases, voices, default caps |
| `GET /admin/api/requests?status=` | recent request log |

### Pages

Overview · Keys · Usage (chart per kind, per key) · Videos · Models & mapping (live catalog
plus aliases and which endpoint serves each) · Settings · Playground (try speech, an image or a
decision from the browser; every call states that it costs credits and asks to confirm).

### Tests

- E2E over HTTP: login, wrong password lockout, CSRF rejection, cookie flags, CSP header.
- Key lifecycle: a key created in the UI authenticates immediately; a revoked key gets 401 on
  the next request; an endpoint-restricted key gets 403 on other routes; per-key caps override
  global ones.
- Settings: an alias added in the UI resolves on the next request; restart keeps it.
- A browser check (headless) that every page renders against a seeded database.

### Phases

| Phase | Scope | Status |
|---|---|---|
| A1 | Admin auth (password hash, sessions, CSRF, lockout), first-run setup, overview, static shell | done |
| A2 | DB-backed keys, merged `KeySet` | done |
| A2b | Per-key caps and endpoint allowlists | not started |
| A3 | Usage and video pages (incl. download) | done |
| A3b | Request log | not started |
| A4 | Settings overlay (aliases, voices, caps) | not started |
| A5 | Playground and Models page | done |
| A5b | Screenshots in the README | not started |

### Open questions

1. Password only, or OIDC as well from the start?
2. Keep the request log on by default, or opt-in?
3. Should revoking a key also delete its videos, or keep them for an admin to download?

---

## Part B: realtime voice (`/v1/realtime`)

### Goal

An OpenAI Realtime-compatible WebSocket endpoint backed by `qwen-audio-3.0-realtime-plus`, so
voice agents built for OpenAI's Realtime API (SDKs, the Agents SDK, LiveKit/Pipecat-style
pipelines) work by changing the base URL. WebRTC and SIP are out of scope for this phase.

### Upstream (confirmed in B0, `tests/fixtures/realtime_b0.jsonl`)

- `wss://token-plan.maas.qwencloudapi.com/api-ws/v1/realtime?model=qwen-audio-3.0-realtime-plus`,
  `Authorization: Bearer <plan key>`.
- Events follow OpenAI's **beta** Realtime names: `session.update` with flat
  `input_audio_format` / `output_audio_format` / `voice` / `turn_detection`,
  `input_audio_buffer.append`, `response.audio.delta`, `response.audio_transcript.delta|done`,
  `conversation.item.input_audio_transcription.completed`, `error`.
- Audio: PCM16 mono, 16 kHz in, 24 kHz out; server VAD.

### Design

```mermaid
sequenceDiagram
  participant C as Client (OpenAI Realtime GA or beta)
  participant G as Gateway bridge
  participant U as Token Plan realtime
  C->>G: WS /v1/realtime?model=gpt-realtime (Bearer key or subprotocol key)
  G->>U: WS api-ws/v1/realtime?model=qwen-audio-3.0-realtime-plus (plan key)
  U-->>G: session.created
  G-->>C: session.created (GA shape)
  C->>G: session.update {audio.input.format pcm 24k, audio.output.voice}
  G->>U: session.update {input_audio_format pcm, voice mapped, turn_detection}
  loop speaking
    C->>G: input_audio_buffer.append (24 kHz)
    G->>U: input_audio_buffer.append (resampled to 16 kHz)
  end
  U-->>G: response.audio.delta (24 kHz)
  G-->>C: response.output_audio.delta
  U-->>G: response.done (usage)
  G-->>C: response.done
  G->>G: record audio seconds for the key
```

- **One task pair per session**: client→upstream and upstream→client pumps with bounded
  channels, so a slow client applies backpressure instead of growing memory. Ping/pong both
  sides; close codes mapped; an upstream close sends an `error` event then closes the client.
- **Event translation in `translate/realtime.rs`**, pure and table-driven:
  - client GA → upstream beta: `session.update` (nested `audio.input/output`,
    `output_modalities`, `session.type`) flattened; `conversation.item.create`,
    `response.create`, `response.cancel`, `input_audio_buffer.commit|clear` passed through.
  - upstream beta → client GA: `response.audio.*` → `response.output_audio.*`,
    `response.audio_transcript.*` → `response.output_audio_transcript.*`, `response.text.*` →
    `response.output_text.*`, `conversation.item.created` → `conversation.item.added` (+ `done`).
  - The client's dialect is detected from `OpenAI-Beta: realtime=v1` / the first
    `session.update`; beta clients get upstream events with only voice and model rewritten.
  - Unknown events are passed through unchanged and logged once per type.
- **Resampling** 24 kHz ↔ 16 kHz with a streaming polyphase resampler per session (`rubato`,
  MIT), keeping state across chunks so there are no clicks at chunk boundaries. If B0 shows
  upstream accepts 24 kHz input, this goes away.
- **Auth**: `Authorization: Bearer`, or the browser form
  `Sec-WebSocket-Protocol: realtime, openai-insecure-api-key.<key>`. Plus
  `POST /v1/realtime/client_secrets`: short-lived (60 s to start, 1 session) secrets minted
  by the gateway (HMAC-signed, bound to the creating key's label), so browsers never hold a
  real key.
- **Voices**: the TTS voice map is reused (OpenAI voice → Qwen realtime voice; B0 lists which
  voices the realtime model accepts).
- **Tools**: if upstream supports function calling in sessions (B0), `tools` and
  `response.function_call_arguments.*` are mapped; if not, a `session.update` with tools gets an
  `error` event with `code: unsupported_parameter`, never a silent drop.
- **Limits and usage**: per-key concurrent sessions (default 2) and max session length (default
  30 min); usage recorded as input and output audio seconds from `response.done` usage, under
  `realtime_seconds`; shown in the admin UI.

### Tests

- Fake upstream realtime server in `tests/common` that replays a session recorded in B0
  (created → updated → audio deltas → transcript → done), plus failure scripts (auth error,
  mid-session close, malformed event).
- E2E with a `tokio-tungstenite` client: GA client end to end, beta client passthrough,
  resampled audio length matches (N ms in → N ms upstream), backpressure (slow reader does not
  grow memory beyond the channel bound), concurrency cap, session timeout, subprotocol auth,
  client secret single use and expiry.
- Unit: event mapping table both ways; resampler continuity across chunk boundaries.
- Live smoke (opt-in, costs credits): stream a TTS-generated WAV as the user's speech (no
  microphone), check a transcript event and audio come back, record seconds used.

### Phases

| Phase | Scope |
|---|---|
| Phase | Scope | Status |
|---|---|---|
| B0 | Probe: one short live session driven by a TTS WAV; events, voices, input rates, tool support, error shapes recorded in `tests/fixtures/realtime_b0.jsonl` | done |
| B1 | WS bridge with beta passthrough, auth, model/voice rewrite, usage, limits | done |
| B2 | GA ⇄ beta event translation | done |
| B3 | Streaming resampling (own polyphase filter, not `rubato`), plus G.711 both ways | done |
| B4 | Client secrets for browsers (`/v1/realtime/client_secrets`, beta `/v1/realtime/sessions`) | done |
| B5 | Tools; admin UI integration (live sessions on the overview, playground voice tab) | done |

### Answers from B0

1. Voices: `qwen-audio-3.0-realtime-plus` accepts its own list (`longanqian`, `longanlufeng`,
   `echo`, `daniel`, `sherry`, … — an unknown voice's error lists them all), not the TTS ones.
   OpenAI names map to `longanqian` / `longanlufeng` (`[realtime_voices]`).
2. Input is 16 kHz PCM only; 24 kHz input is resampled. Output is 24 kHz, like OpenAI's.
3. Function calling works, with Chat-style nested tools; OpenAI's flat tools are converted.
4. WebRTC: still out of scope; WebSocket covers server-side agents and, with client secrets,
   browsers.

---

## Part C: Responses API passthrough with Token Plan's native web search

### Goal

Agents built on OpenAI's Responses API (Codex, the Agents SDK, `client.responses.create`) should
work against Token Plan's text models through the gateway, **including web search**, by
changing only the base URL. Token Plan runs web search and page reading as built-in,
server-side tools inside one Responses call, billed per tool invocation.

### Probe results (C0, done 2026-12-28)

Against the live plan with `deepseek-v4.1-flash-1017`:

- `/compatible-mode/v1/responses` already answers in OpenAI's shape. `tools: [{"type":
  "web_search"}]` yields `web_search_call` output items with `action.type = "search"`,
  `action.query` and `action.sources[].url`, then a `message`.
- Streaming uses OpenAI's event names: `response.output_item.added|done`,
  `response.web_search_call.in_progress|searching|completed`, `response.output_text.delta`,
  `response.completed`. Frames are `data:{...}` with no space, plus `id:`/`event:` and a
  `:HTTP_STATUS/200` comment line.
- Usage reports searches as `usage.x_tools.web_search.count`.
- `max_tool_calls: 1` still ran **two** searches once: the cap is loose upstream, so a gateway
  cap has to count `web_search_call` items, not trust the parameter.
- A multi-turn `input` of `{role, content}` messages works (the playground sends the whole
  conversation each turn).

So C2 (event translation) is mostly unnecessary; the remaining work is the owned route, the
OpenAI tool-name variants, the enforced cap and usage. The playground already exercises the
passthrough (C4 is done for that).

### Second probe (2026-12-28) and decision

Probed before building C1: stored responses work upstream (`GET`/`DELETE /responses/{id}`,
`/input_items`, `previous_response_id`, `background: true`, `/conversations`); there is no
`GET /responses` list. Unknown tool types and `web_search_preview` are accepted silently; the
extractor alone with thinking off is a 400 (`Normal mode does not support web_extractor`); an
unknown model is a 404 non-streaming but a `response.failed` event inside a 200 stream.
Function and custom tools work. With all of that already OpenAI-shaped, the remaining value
was the enforced search cap, and that was **dropped by decision**: the passthrough stays as is.
Revisit only if uncapped searches become a real cost problem.

### What exists today

- Any `/v1/*` path the gateway doesn't translate, `/v1/responses` included, is forwarded
  byte-for-byte to `compatible-mode/v1/*` with the upstream key (`routes/passthrough.rs`),
  streaming preserved.
- Clients already call that endpoint with `tools: [{"type": "web_search"}]` and
  `[{"type": "web_search"}, {"type": "web_extractor"}]`. Measured (2026-12-08):
  `deepseek-v4.1-flash-1017` with thinking off and
  `tool_choice: "required"` searches reliably in 3–9 s; without `required` models answer from
  training data; the extractor is refused with thinking off and needs `web_search` enabled in
  the same request; uncapped, one question ran 10 searches and ~110k tokens.

### Design

1. **Own the route.** Add `POST /v1/responses` (and `GET/DELETE /v1/responses/{id}` plus
   `/input_items` if upstream supports them; probe first) as a real route instead of the
   fallback, so the request can be checked and translated while the body still streams through.
2. **Map OpenAI's web search tools.**
   - `{"type": "web_search"}`, `web_search_preview` and the dated variants become Token Plan's
     `{"type": "web_search"}`. OpenAI options (`search_context_size`, `user_location`,
     `filters.allowed_domains`) have no upstream equivalent: listed in
     `x-gateway-ignored-params`, except `allowed_domains`, which is refused rather than
     silently widened (or applied by filtering results, if the probe shows the sources are
     returned).
   - A page-reading request (OpenAI has no separate tool; Codex sends `web_fetch`-style function
     tools) is not invented: only explicit `{"type": "web_extractor"}` from the client enables
     the extractor, and the gateway then adds `web_search` and `enable_thinking: true`, which
     Token Plan requires.
   - Output items: Token Plan's `web_search_call` / `web_extractor_call` items are renamed and
     reshaped to OpenAI's `web_search_call` (`action.type = search | open_page`, `action.query`,
     `action.sources`) in both the final response and the streaming events
     (`response.web_search_call.in_progress|searching|completed`).
3. **Cost guard.** A request with web search and no `max_tool_calls` gets a default cap
   (config, default 5), because an uncapped search loop is the expensive failure mode. Per-key
   daily caps on search calls reuse the usage table (`kind = web_search_calls`), counted from
   the tool-call items in the response.
4. **Models.** Search only works on some models; the Models page and a 400 with a clear message
   name which. Start with an allowlist from probing (`deepseek-v4.1-flash*`, `qwen3.7-plus`),
   configurable.
5. **Statefulness.** If upstream doesn't store responses, `previous_response_id` gets a 400
   explaining to resend the full input, never a silent context loss.
6. **Streaming.** Translate SSE events incrementally (reuse `sse::SseParser`); unknown event
   types pass through untouched.
7. **Playground + Models page.** A "Responses" tab with a web-search toggle that shows the
   searches and sources; the Models page lists which models can search.

### Tests

- Fake upstream `/compatible-mode/v1/responses` replaying probe recordings: plain text, a
  search (non-streaming and streaming), search + extractor, an upstream 400 for the extractor
  with thinking off.
- E2E with the OpenAI Python SDK shape: tool mapping, ignored-params header, the default
  `max_tool_calls`, output item and event renaming, usage counted per search call, caps
  enforced before the call, `previous_response_id` refused when unsupported.
- Live smoke (opt-in): one capped search with `deepseek-v4.1-flash-1017`.

### Phases

| Phase | Scope |
|---|---|
| C0 | Probe: plain call, search, streaming events (done 2026-12-28); still to probe: search + extractor, error shapes, `GET /responses/{id}` / `previous_response_id` |
| C1 | Owned `/v1/responses` route, passthrough with validation, tool mapping and the default cap |
| C2 | Output and streaming-event translation to OpenAI's `web_search_call` shape |
| C3 | Usage + per-key caps for search calls; Models page search column |
| C4 | Playground on the Responses API with a web search toggle (done 2026-12-28, via the passthrough) |

### Open questions

1. Should `allowed_domains` filter returned sources, or be refused outright?
2. Default `max_tool_calls` when web search is on: 5?
3. Expose the extractor only as an explicit `web_extractor` tool, or also map Codex's page-fetch
   function tool to it?

