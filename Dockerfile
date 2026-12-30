# syntax=docker/dockerfile:1.7
#
# Build on Debian, run on distroless (glibc + CA certs, no shell, nonroot) with static
# ffmpeg for AAC/FLAC output, image conversion, long-audio splitting and thumbnails.

ARG RUST_VERSION=1
FROM rust:${RUST_VERSION}-bookworm AS build
WORKDIR /src

# Dependency layer: build against stub sources so a code change only recompiles this crate.
COPY Cargo.toml Cargo.lock ./
RUN mkdir -p src && echo 'fn main() {}' > src/main.rs && touch src/lib.rs \
 && cargo build --release --locked && rm -rf src

COPY src ./src
RUN touch src/main.rs src/lib.rs && cargo build --release --locked --bin qwen-token-plan-gateway \
 && mkdir -p /out/data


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
