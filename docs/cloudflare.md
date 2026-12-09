# Cloudflare

Only the CDN hostname should be public. Admin (`:8881`) stays on the private network.

## DNS / proxy

- DNS for `cdn.example.com` → your prod reverse proxy (proxied / orange cloud)
- Reverse proxy terminates TLS and forwards `/files` and `/media` to `127.0.0.1:8880`

## Cache rules

Create **two** rules (or one expression covering both prefixes). Same settings:

**Match**

- hostname equals `cdn.example.com`
- and URI path starts with `/files/` **or** `/media/`

**Then**

- eligible for cache
- edge TTL: use origin `Cache-Control`
- browser TTL: respect origin
- **include query string in the cache key**

Without the query string in the key, `/files?...hash=` and `/media?...v=` will collide across versions.

## Purge API

In `config.toml`:

```toml
[cloudflare]
mode = "prefix"
public_host = "cdn.example.com"
```

In `.env`:

```bash
CLOUDFLARE_API_TOKEN=...
CLOUDFLARE_ZONE_ID=...
```

| `mode` | Behavior |
| --- | --- |
| `none` | disk purge only |
| `prefix` | purge by URL prefix (works on free plans; rate limited) |
| `urls` | purge exact URLs still remembered in the disk cache |
| `everything` | whole zone (broad; avoid unless intentional) |

Token permission: **Zone → Cache Purge → Purge** only.

## Headers to expect

- `cf-cache-status: MISS` then `HIT` on repeat through the CDN
- `x-origin-cache: HIT|MISS|BYPASS` from this origin (visible when CF does not strip it on the edge path you test)
- errors use `Cache-Control: no-store`
