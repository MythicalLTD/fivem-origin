# Install

## Requirements

- Docker Engine + Compose v2
- A **prod** host for the origin (public HTTPS via Cloudflare + reverse proxy)
- A **game** host running FXServer (private IP reachable from prod)
- Optional: private HTTP static root for `/media`

Typical layout: game `10.0.0.70`, origin `10.0.0.67`. Adjust to your network.

## Option A: pull the published image

```bash
mkdir -p /opt/fivem-origin && cd /opt/fivem-origin
# copy compose.yaml, .env.example, config.example.toml from the repo
cp .env.example .env
cp config.example.toml config.toml
```

In `.env`:

```bash
FIVEM_ORIGIN_IMAGE=ghcr.io/<owner>/fivem-origin
FIVEM_ORIGIN_TAG=nightly
FIVEM_ORIGIN_ADMIN_TOKEN=<at-least-16-chars>
FIVEM_ORIGIN_ADMIN_BIND=10.0.0.67
FIVEM_ORIGIN_ADMIN_PORT=8881
FIVEM_ORIGIN_UPSTREAM=http://10.0.0.70:30120
```

In `config.toml`, set `upstream` to the same game URL and fill Cloudflare fields when ready.

```bash
docker compose pull
docker compose up -d
```

## Option B: build from this repo

```bash
git clone https://github.com/<owner>/fivem-origin.git
cd fivem-origin
cp .env.example .env
cp config.example.toml config.toml
# edit .env + config.toml
docker compose -f compose.build.yaml up -d --build
```

## Ports

| Bind | Purpose |
| --- | --- |
| `127.0.0.1:8880` | HTTP for the reverse proxy (`/files`, `/media`) |
| `<prod>:8881` | Admin API (purge, stats). Keep private. |

Firewall: allow `8881` only from the game host / private network. Do not expose admin to the internet.

## Reverse proxy

Point the public CDN hostname at the origin:

- `https://cdn.example.com/files/*` → `http://127.0.0.1:8880`
- `https://cdn.example.com/media/*` → `http://127.0.0.1:8880` (if media is enabled)

Rules of thumb:

- disable response buffering
- no max body size on these routes
- forward `Range` and conditional headers
- do not require auth on `/files` or `/media` (URLs are public by design)

## FXServer

```cfg
set adhesive_cdnKey "<long random secret>"
fileserver_add ".*" "https://cdn.example.com/files"
set fivem_origin_admin_url "http://10.0.0.67:8881"
set fivem_origin_admin_token "<same as FIVEM_ORIGIN_ADMIN_TOKEN>"
```

Use `set`, not `setr` / `sets`, for the admin token. No trailing slash on the fileserver URL. Check with `fileserver_list` in the server console.

Optional convars (if your purge helper supports them): debounce, boot grace, ignore list.

## Checklist

1. `curl -s http://127.0.0.1:8880/healthz` → `ok`
2. Proxy serves `/files/...` with a real resource hash from a client join log
3. Second request through Cloudflare shows `cf-cache-status: HIT`
4. `ensure <resource>` triggers a purge (if wired) and the next download is a miss
5. Join no longer hammering FXServer for warm files

Next: [configuration](configuration.md), [Cloudflare](cloudflare.md), [media](media.md).
