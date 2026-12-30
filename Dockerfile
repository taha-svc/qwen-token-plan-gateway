# syntax=docker/dockerfile:1.7
#
# Build on Debian, run on distroless (glibc + CA certs, no shell, nonroot) with static
# ffmpeg for AAC/FLAC output, image conversion, long-audio splitting and thumbnails.

ARG RUST_VERSION=1
# Major version from web/.nvmrc; both CIs pass it, so this default only applies to a plain
# `docker build .`. (-bookworm, not -slim: the slim image has no make.)
ARG NODE_VERSION=22

# The admin UI, built from web/ with the locked dependencies.
FROM node:${NODE_VERSION}-bookworm AS web
WORKDIR /src
COPY web/package.json web/package-lock.json web/
RUN cd web && npm ci --no-audit --no-fund
COPY Makefile ./
COPY web ./web
RUN make ui

FROM rust:${RUST_VERSION}-bookworm AS build
WORKDIR /src

# Dependency layer: build against stub sources (and a stub UI for build.rs) so a code or UI
# change only recompiles this crate.
COPY Cargo.toml Cargo.lock build.rs ./
RUN mkdir -p src web/dist && echo 'fn main() {}' > src/main.rs && touch src/lib.rs \
 && echo '<!doctype html>' > web/dist/index.html && touch web/dist/icon-192.png \
 && cargo build --release --locked && rm -rf src web/dist

COPY Makefile ./
COPY --from=web /src/web/dist ./web/dist
COPY src ./src
# why: COPY keeps the web stage's file times, which predate the stub build above, so without the
# touch Cargo would think web/dist is unchanged and keep the stub UI embedded.
RUN touch src/main.rs src/lib.rs && find web/dist -type f -exec touch {} + \
 && make rust && mkdir -p /out/data

FROM mwader/static-ffmpeg:7.1 AS ffmpeg

FROM gcr.io/distroless/cc-debian12:nonroot
ARG APP_UID=65532
COPY --from=ffmpeg /ffmpeg /usr/local/bin/
COPY --from=build /src/target/release/qwen-token-plan-gateway /usr/local/bin/qwen-token-plan-gateway
# Owned by the runtime user, so a fresh named volume mounted here is writable. (COPY --from
# doesn't keep the build stage's ownership, so it is set here.)
COPY --from=build --chown=${APP_UID}:${APP_UID} /out/data /data

# Mutable state (SQLite ledger, cached videos) lives in /data. Secrets come from env vars, files
# (TPG_*_FILE) or the Vault/OpenBao add-on (TPG_*_VAULT); see README.md.
ENV TPG_LISTEN=0.0.0.0:8790 \
    TPG_DATA_DIR=/data \
    TPG_FFMPEG=/usr/local/bin/ffmpeg \
    RUST_LOG=info
VOLUME ["/data"]
EXPOSE 8790
USER ${APP_UID}:${APP_UID}

HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
  CMD ["/usr/local/bin/qwen-token-plan-gateway", "healthcheck"]

ENTRYPOINT ["/usr/local/bin/qwen-token-plan-gateway"]
CMD ["/config/config.toml"]
