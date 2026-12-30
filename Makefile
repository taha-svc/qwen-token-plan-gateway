# One entry point for people, both CIs and the Dockerfile: `make` builds everything, `make check`
# runs everything CI gates on. Needs Node (version in web/.nvmrc), Rust, ffmpeg (Rust tests),
# Python 3 (publish-gate tests) and Chromium for Playwright (e2e).

CARGO ?= $(shell command -v cargo 2>/dev/null || echo $(HOME)/.cargo/bin/cargo)
NPM ?= npm
# The installed packages' own lockfile copy, rewritten by every `npm ci`.
DEPS := web/node_modules/.package-lock.json

.PHONY: build ui rust check e2e dev image clean

build: ui rust

# A timestamp test (lockfile newer than node_modules), not a content hash; `make clean` is the
# escape hatch if node_modules is ever out of step.
$(DEPS): web/package-lock.json web/package.json
	cd web && $(NPM) ci --no-audit --no-fund
	touch $@

ui: $(DEPS)
	cd web && $(NPM) run build

rust:
	$(CARGO) build --release --locked

check: $(DEPS)
	cd web && $(NPM) run check
	$(MAKE) ui
	$(CARGO) fmt --all -- --check
	$(CARGO) clippy --all-targets --locked -- -D warnings
	$(CARGO) clippy --all-targets --locked --no-default-features -- -D warnings
	$(CARGO) test --locked
	$(CARGO) test --locked --no-default-features --lib
	PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover -s scripts/publish-gate
	$(MAKE) e2e

# Browser tests against a debug gateway and the fake Token Plan. With CHROMIUM unset, Playwright
# uses (and if needed downloads) its own Chromium; its system libraries are a one-time install
# (`npx playwright install-deps chromium`, needs root).
e2e: ui
	$(CARGO) build --locked --bin qwen-token-plan-gateway --example fake_token_plan
	cd web && { [ -n "$$CHROMIUM" ] || npx playwright install chromium; } && $(NPM) run e2e

# The Vite dev server, forwarding API calls to a gateway on TPG_DEV_GATEWAY (default
# http://127.0.0.1:8790). DEV_PORT picks another port if 5173 is taken.
DEV_PORT ?= 5173
dev: $(DEPS)
	cd web && $(NPM) run dev -- --port $(DEV_PORT)

image:
	docker build -t qwen-token-plan-gateway .

clean:
	rm -rf web/dist web/node_modules web/test-results web/playwright-report
	$(CARGO) clean
