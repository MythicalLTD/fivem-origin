# fivem-origin

Caching HTTP origin for [FiveM](https://fivem.net) / FXServer. Put it behind Cloudflare so clients download resources (and optional UI media) from the edge. The game host only sees cache misses.

**License:** [MIT](LICENSE)

## What it does

| Path | Upstream | Cache key bust |
| --- | --- | --- |
| `/files/resources/<res>/<file>?hash=<sha1>` | FXServer | content SHA1 |
| `/media/<path>?v=<n>` | static files on the game host | version query |

```
Client
  -> https://cdn.example.com/files/...  or  /media/...
  -> Cloudflare
  -> reverse proxy (PROD)
  -> fivem-origin :8880
        /files -> GAME:30120
        /media -> GAME:8882

Game host -> PROD:8881/purge   (private admin API)
```

Game traffic on UDP/TCP `30120` stays direct to FXServer.

## Install (2 minutes)

**1. Machine:** a host that can reach FXServer on the private network. Docker + Compose required.

**2. Files:**

```bash
mkdir -p /opt/fivem-origin && cd /opt/fivem-origin
curl -fsSLO https://raw.githubusercontent.com/OWNER/fivem-origin/main/compose.yaml
curl -fsSLO https://raw.githubusercontent.com/OWNER/fivem-origin/main/.env.example
curl -fsSLO https://raw.githubusercontent.com/OWNER/fivem-origin/main/config.example.toml
cp .env.example .env
cp config.example.toml config.toml
```

Or clone the repo and use the files in place.

**3. Edit** `.env` and `config.toml`:

- `FIVEM_ORIGIN_IMAGE=ghcr.io/<owner>/fivem-origin`
- `FIVEM_ORIGIN_TAG=nightly` (or a release like `0.3.0`)
- `FIVEM_ORIGIN_ADMIN_TOKEN=` at least 16 random characters
- `upstream` / `FIVEM_ORIGIN_UPSTREAM` = `http://<game-host>:30120`
- `cloudflare.public_host` = your CDN hostname when purge is enabled

**4. Run:**

```bash
docker compose up -d
docker compose logs -f
```

**5. Reverse proxy** `https://cdn.example.com/files/*` (and `/media/*` if used) to `127.0.0.1:8880`. No body buffering, no size limit, pass `Range`.

**6. FXServer** (`server.cfg`):

```cfg
set adhesive_cdnKey "<long random secret>"
fileserver_add ".*" "https://cdn.example.com/files"
set fivem_origin_admin_url "http://<origin-host>:8881"
set fivem_origin_admin_token "<same as FIVEM_ORIGIN_ADMIN_TOKEN>"
```

Build from source instead of pulling GHCR:

```bash
docker compose -f compose.build.yaml up -d --build
```

## Docs

| Guide | Contents |
| --- | --- |
| [Install](docs/install.md) | Ports, proxy, FXServer, checklist |
| [Configuration](docs/configuration.md) | `.env`, `config.toml`, defaults |
| [Media](docs/media.md) | Optional `/media` static UI assets |
| [Cloudflare](docs/cloudflare.md) | Cache rules + purge API |
| [Operations](docs/operations.md) | Purge, stats, verify, troubleshooting |
| [Hardening](docs/hardening.md) | RAM caps, rate limits, anti-abuse |
| [Updates](docs/updates.md) | Auto-update Docker + binary |
| [Development](docs/development.md) | CI, releases, local Rust |

## Images and binaries

| Channel | When | Artifacts |
| --- | --- | --- |
| `nightly` | daily cron (03:00 UTC) or manual dispatch | GHCR `:nightly` + Release `nightly` binary |
| `vX.Y.Z` | git tag | GHCR version tags + Release assets |

Not published on every commit. CI still runs tests on each PR/push.

```bash
./scripts/update-docker.sh          # pull + restart if image changed
FIVEM_ORIGIN_REPO=owner/fivem-origin ./scripts/update-binary.sh
```

See [updates.md](docs/updates.md) for systemd timers.

## Quick verify

```bash
curl -sI "https://cdn.example.com/files/resources/<res>/<file>?hash=<sha1>"
curl -s  "http://127.0.0.1:8880/healthz"
```

Expect `200`, then `cf-cache-status: HIT` on a second request through Cloudflare.
