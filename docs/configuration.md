# Configuration

Two layers:

1. **`.env`** – Compose image tag, admin bind, secrets passed into the container
2. **`config.toml`** – mounted at `/etc/fivem-origin/config.toml` (overrides the image default)

Start from `.env.example` and `config.example.toml`.

## Environment

| Variable | Role |
| --- | --- |
| `FIVEM_ORIGIN_IMAGE` | GHCR image repo (`ghcr.io/<owner>/fivem-origin`) |
| `FIVEM_ORIGIN_TAG` | `nightly`, `0.3.0`, … |
| `FIVEM_ORIGIN_UPSTREAM` | Overrides `upstream` in config |
| `FIVEM_ORIGIN_ADMIN_TOKEN` | Admin bearer token (min 16 chars if admin is enabled) |
| `FIVEM_ORIGIN_ADMIN_BIND` | Host IP for admin publish (Compose port mapping) |
| `FIVEM_ORIGIN_ADMIN_PORT` | Host port for admin (default `8881`) |
| `FIVEM_ORIGIN_MEM_LIMIT` | Container RAM hard cap (default `1g`) |
| `FIVEM_ORIGIN_PIDS_LIMIT` | Max PIDs in the container (default `512`) |
| `CLOUDFLARE_API_TOKEN` | Zone Cache Purge permission |
| `CLOUDFLARE_ZONE_ID` | Zone id |
| `RUST_LOG` | e.g. `info` or `fivem_origin=debug` |

See [hardening.md](hardening.md) for rate limits, miss caps, and how `memory_mb` relates to `mem_limit`.

## config.toml (high level)

| Field | Default | Notes |
| --- | --- | --- |
| `listen` | `0.0.0.0:8880` | Public file/media listener inside the container |
| `admin_listen` | `0.0.0.0:9090` in image | Mapped to host `8881` |
| `upstream` | game FXServer base URL | No path suffix |
| `path_prefix` | `/files` | Must match what clients request |
| `upstream_strip_prefix` | `true` | FXServer paths omit `/files` |
| `cache_control` | `public, max-age=31536000` | Used when upstream sends none |
| `allow` | `[]` | Empty = any peer; else CIDR allowlist |
| `max_upstream_concurrency` | `16` (example) | Cap on simultaneous fills |
| `cache.enabled` | `true` | Disk cache |
| `cache.dir` | `/var/cache/fivem-origin` | Persist via Compose volume |
| `cache.max_size_mb` | `20480` | LRU eviction |
| `cloudflare.mode` | `none` | `prefix` / `urls` / `everything` when ready |
| `cloudflare.public_host` | bare hostname | e.g. `cdn.example.com` |
| `media.enabled` | `false` in image | Turn on for UI assets |
| `media.upstream` | static media HTTP root | e.g. `http://10.0.0.70:8882` |
| `guard.require_hash` | `false` in examples | Reject `/files` requests without a hash |
| `guard.known_hash_ttl_secs` | `120` | After a `/files` fill, other hashes for the same path reuse that body for this long instead of hitting FXServer |
| `guard.verify_hash` | ignored | Accepted for old configs. FXServer serves packed stream files whose SHA1 differs from `?hash=`, so the body cannot be checked against it |

## Compose files

| File | Use |
| --- | --- |
| `compose.yaml` | Pull published image (`pull_policy: always`) |
| `compose.build.yaml` | Build from the Dockerfile in this repo |

Same ports, volume, and env shape. Pick one.

## Secrets

- Generate a long `FIVEM_ORIGIN_ADMIN_TOKEN` and reuse it in FXServer
- Never commit `.env` or a filled `config.toml` with real tokens (both are gitignored when named that way)
- Cloudflare token only needs **Zone → Cache Purge → Purge**
