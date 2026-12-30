# Deploying with Docker Compose

```mermaid
flowchart LR
    C[clients] -->|HTTPS| R[reverse proxy, e.g. Caddy]
    R -->|loopback port| App[qwen-token-plan-gateway container]
    App --> Data[(instance dir ./data: SQLite + videos)]
    App -.->|optional| S[secret file, command or Vault/OpenBao]
```

| What | Detail |
|---|---|
| State | `gateway.sqlite3` (video ledger, usage) and `media/` (cached videos, thumbnails) in `./data`, owned by `TPG_UID` |
| Container | read-only root filesystem, `/tmp` tmpfs for ffmpeg, all capabilities dropped, no-new-privileges, 1 GB memory limit |
| Network | `TPG_PUBLISH` (default `127.0.0.1:8790`) |

## First deploy

```sh
mkdir -p ~/qwen-token-plan-gateway/data && chmod 700 ~/qwen-token-plan-gateway/data
cd ~/qwen-token-plan-gateway
cp /path/to/checkout/deploy/compose.yaml compose.yaml
cat > .env <<ENV
TPG_UID=$(id -u)
TPG_GID=$(id -g)
TPG_PUBLISH=127.0.0.1:8790
ENV
docker compose pull    # ghcr.io/taha-svc/qwen-token-plan-gateway (set TPG_IMAGE for your own build)
```

Then pick where secrets come from:

- **Env file** (simplest). Write the secrets with mode 0600:
  `(umask 077; printf 'TPG_UPSTREAM_API_KEY=%s\n' "$PLAN_KEY" > .env.secrets)`.
- **Docker secrets / files.** Mount a file and set `TPG_UPSTREAM_API_KEY_FILE=/run/secrets/…`
  (and `TPG_API_KEYS_FILE` for client keys). Files are re-read every 5 minutes.
- **Vault / OpenBao.** Over HTTPS: set `TPG_VAULT_ADDR`, `TPG_VAULT_TOKEN_FILE` and
  `TPG_UPSTREAM_API_KEY_VAULT=kv/data/<path>#<field>`. Through an agent's unix socket (no token
  on disk): add `compose.vault-agent.yaml` and set `VAULT_SOCKET_DIR`.
- A **command** (`TPG_UPSTREAM_API_KEY_COMMAND`) needs the tool inside the image, so it suits a
  binary install more than this distroless image.

`docker compose up -d`, then `curl -s http://127.0.0.1:8790/health`.

Admin UI: open `https://<host>/admin`. Unless `TPG_ADMIN_PASSWORD[_HASH]` is set (in
`.env.secrets`), it asks you to create the admin account with a setup token:

```sh
docker logs qwen-token-plan-gateway 2>&1 | grep setup_token          # the one logged at startup
docker exec qwen-token-plan-gateway qwen-token-plan-gateway setup-token    # or a fresh one (1 hour)
```

Lost the password: `docker exec qwen-token-plan-gateway qwen-token-plan-gateway reset-admin`.

## Reverse proxy

Turn response buffering off so streamed speech and chat tokens aren't held back, and allow
large uploads (transcription files, image edits). For Caddy:

```caddyfile
token-plan.example.com {
	request_body {
		max_size 64MB
	}
	reverse_proxy 127.0.0.1:8790 {
		flush_interval -1
	}
}
```

## Upgrade and backup

```sh
docker compose pull && docker compose up -d       # or rebuild the image
sqlite3 data/gateway.sqlite3 ".backup data/gateway.backup.sqlite3"
```

The ledger is the only record of submitted video tasks; back it up before upgrades.
