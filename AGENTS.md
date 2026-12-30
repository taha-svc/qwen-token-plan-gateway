# AGENTS.md

Instructions for coding agents (and humans) working on qwen-token-plan-gateway. Read
[README.md](README.md) for what it does and [docs/architecture.md](docs/architecture.md) for how.
Planned work is in [plan.md](plan.md).

## Commands

```sh
make                       # the admin UI (web/dist), then the release binary
make check                 # everything CI gates on: Biome, tsc, Vitest, the UI build, cargo fmt,
                           # clippy (with and without default features), cargo test, the
                           # publish-gate tests, and the browser tests (make e2e)
make e2e                   # browser tests only; CHROMIUM=/usr/bin/chromium to use a system one
make dev                   # Vite dev server on :5173/admin/, proxying to a gateway on :8790
cargo run -- gen-key       # new client key + digest
cd web && npm run lint     # Biome, fixing what it can
```

Needs Node (the version in `web/.nvmrc`), Rust, ffmpeg (Rust tests), Python 3 (publish-gate
tests) and Chromium (browser tests). The Rust build needs `web/dist/`, so run `make ui` once
before plain `cargo` commands. Both CIs and the Dockerfile run `make check` / `make ui` +
`make rust`, nothing else. Everything in `make check` must pass before a commit. Never commit
with failing or skipped tests.

## Where things go

| Change | Place |
|---|---|
| Parse an OpenAI request / shape a response | `src/routes/<api>.rs` |
| Map fields between OpenAI and Token Plan | `src/translate/<api>.rs`, pure functions, no I/O |
| A new Token Plan path, header or error shape | `src/upstream.rs` only |
| Model → route family, aliases, per-model limits | `src/models.rs`, `src/config.rs` (`default_model_aliases`, `default_voices`) |
| Video task polling or caching | `src/videos.rs` |
| Persistent state | `src/db.rs` (SQLite, schema created at startup with `IF NOT EXISTS`) |
| ffmpeg work | `src/media.rs` |
| A new secret source | `src/secrets/` (built-in) or a new Cargo feature + module, like `vault` |
| Realtime events, audio formats, session limits | `src/realtime/` (`translate.rs` and `audio.rs` are pure; `bridge.rs` is the socket loop) |
| Admin API, sessions, the playground route, serving the UI | `src/admin/` |
| An admin page | `web/src/pages/<Page>.tsx`, registered in `web/src/App.tsx`'s route table, with `web/e2e/<page>.spec.ts` |
| A playground tab | `web/src/playground/` (`chat/` and `voice/` have their own folders), with a spec |
| A shared UI piece | `web/src/components/` (shadcn originals in `components/ui/`, added with `npx shadcn add`) |
| The fake Token Plan's answers | `tests/common/` (`scripted_chat.rs` for chat replies); the browser tests run it via `examples/fake_token_plan.rs` |

Handlers return `Result<Response, ApiError>`. Every client-visible error is OpenAI-shaped and
names the offending `param` where there is one.

## Rules

- **Never spend credits by accident.** Tests never call the real API; they use the fake in
  `tests/common/`. Only `scripts/smoke.py` and the browser suite in `web/e2e/live/`
  (`npm run e2e:live`) are live, and only when run by hand; video only with `TPG_E2E_VIDEO=1`.
- **Probe Token Plan with an invalid model name, never with invalid parameters on a valid
  model.** Async routes (video) queue and bill a job before validating parameters, and the job
  can't be cancelled. A bad model returns a free 404.
- **Validate before billing.** Any parameter that could make an async job fail must be checked
  locally (see `models::video_spec`) before the submit, and the ledger row must be written
  before the handler returns.
- **Refuse rather than approximate.** If Token Plan can't honour a parameter that changes the
  result, return `ApiError::unsupported`. Quality-only knobs may be ignored but must be listed
  via `with_ignored` (the `x-gateway-ignored-params` header).
- **Only download allowlisted result links** (`Upstream::fetch_result*`). Never fetch a URL a
  client supplied; forward it to Token Plan instead.
- **No secrets in code, fixtures, logs or commits.** Record new fixtures by hand, then scrub
  signed URLs (`OSSAccessKeyId`, `Signature`) and account ids before committing. Never log keys.
  Client keys live only as SHA-256 digests in memory.
- **Tests are e2e first.** For a new route or behaviour, add a test in `tests/e2e.rs` that sends
  the request the way the OpenAI SDK does (multipart where the SDK uses it) and asserts what the
  fake upstream received. Extend the fake with the response shape recorded from the live API.
  Add unit tests in `translate/` only for tricky mapping logic. Cover the failure modes too.
- When a live probe teaches you something about Token Plan, record it under "Upstream facts"
  in `docs/architecture.md` and save the response as a fixture.
- **UI dependencies** are npm packages pinned to exact versions in `web/package.json`; the
  build fails on a licence that isn't MIT, Apache-2.0, BSD, ISC or 0BSD
  (`web/scripts/licenses.mjs`). Nothing loads from a CDN, and nothing minified is committed.
- **Admin UI:** never `dangerouslySetInnerHTML`; model output goes through `Markdown`
  (`react-markdown` without `rehype-raw`, so HTML in it shows as text). No inline scripts or
  `style` attributes: the CSP is `script-src 'self'; style-src 'self'`. Set a frequently
  changing value on the element from a ref (as the voice meter does) rather than through
  `style`. Don't use components that inject a `<style>` element (Radix Select and Dialog do;
  use the native `<select>` in `SelectField` and the `<dialog>` in `ConfirmAction`). The browser
  suite fails on any CSP violation, console error or horizontal overflow, in all four projects.
  Every state-changing admin route sits behind `require_session` (cookie + CSRF); add an e2e test
  in `tests/admin_e2e.rs`, and a Playwright spec for anything a person does in the UI.
- **Playground calls go through the OpenAI SDK** (`web/src/lib/openai.ts`), never `fetch` to
  `/v1` directly, with `maxRetries: 0`: video and image calls are billed and must not repeat.
- **Publishing.** The public mirror is pushed only by the Forgejo `publish` job, after
  `scripts/publish-gate/publish_gate.py` scans the new commits for secrets and private strings
  and a CodeRabbit CLI review finds nothing major or critical (a fallback model decides when
  CodeRabbit can't give a verdict). Don't push to the mirror by hand. Test fixtures
  with secret-shaped strings need a `publish-gate: allow` marker on the line.
- Keep `docs/architecture.md` current when the shape of the system changes. Diagrams in
  markdown are Mermaid; check them with `scripts/check-diagrams.py`, which renders each one as
  GitHub does (labels starting with `/` need quotes, and `;` ends a sequence message).
