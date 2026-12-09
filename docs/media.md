# UI media (`/media`)

Optional. Serves static UI assets (images, sounds, JSON indexes) over HTTPS with the same Cloudflare + origin disk cache as `/files`. Keeps large media out of a FiveM `files {}` resource.

## Flow

```
NUI / browser
  -> https://cdn.example.com/media/brand/logo.png?v=3
  -> Cloudflare
  -> fivem-origin /media
  -> http://GAME:8882/brand/logo.png   (miss only)
```

Cache key includes `?v=`. Bump the version when files change so clients fetch new bytes without waiting on stale edge objects.

## Game host static root

Pick a directory (not an FXServer resource), for example `/var/lib/fivem-media`.

```bash
fivem-origin serve-media --root /var/lib/fivem-media --listen 10.0.0.70:8882
```

Or install `systemd/fivem-media.service` and adjust paths. Allow TCP `8882` only from the origin host / private network.

`version.json` in that root should be served with `Cache-Control: no-store` (the built-in `serve-media` does this). Everything else gets a long TTL.

## Origin config

```toml
[media]
enabled = true
path_prefix = "/media"
upstream = "http://10.0.0.70:8882"
upstream_strip_prefix = true
cache_control = "public, max-age=31536000"
cors_allow_origin = "*"
```

CORS is required if NUI `fetch`es JSON from `/media`. `<img>` / `<audio>` do not need it, but enabling `*` is the simple path.

## Client / NUI

Point asset URLs at the public base and append the version:

```
https://cdn.example.com/media/<path>?v=<version>
```

Wire a replicated convar (or equivalent) for the version so a bump reaches clients without a full restart when you choose.

## Purge after updates

```bash
curl -sS -X POST "http://10.0.0.67:8881/purge" \
  -H "Authorization: Bearer $FIVEM_ORIGIN_ADMIN_TOKEN" \
  -H "Content-Type: application/json" \
  -d '{"prefixes":["media/clothshots/"]}'
```

New `?v=` already avoids serving stale content to clients. Purge frees disk/edge of old keys.

## Proxy + Cloudflare

Same reverse proxy target as `/files` (`127.0.0.1:8880`). Add a Cloudflare cache rule for path `/media/*` with **query string in the cache key**. See [cloudflare.md](cloudflare.md).
