# Operations

## Health

```bash
curl -s http://127.0.0.1:8880/healthz
curl -s -H "Authorization: Bearer $TOKEN" http://10.0.0.67:8881/healthz
```

Compose: `docker compose ps` and `docker compose logs -f`.

## Stats

```bash
curl -s -H "Authorization: Bearer $TOKEN" http://10.0.0.67:8881/stats | jq .
```

Shows cache objects/bytes, traffic counters, inflight fills, guard stats.

## Purge

All calls except public `/healthz` on the file listener need:

```
Authorization: Bearer <FIVEM_ORIGIN_ADMIN_TOKEN>
```

| Body | Effect |
| --- | --- |
| `{"resources":["my-resource"]}` | drop `/files` objects for that resource + CF prefix |
| `{"prefixes":["media/clothshots/"]}` | drop UI media under that prefix + CF |
| `{"all":true}` | purge `/files` and `/media` |

```bash
curl -sS -X POST "http://10.0.0.67:8881/purge" \
  -H "Authorization: Bearer $TOKEN" \
  -H "Content-Type: application/json" \
  -d '{"resources":["my-resource"]}'
```

`502` with `cloudflare_error` means local purge succeeded but Cloudflare refused (token, rate limit, or mode).

If your game scripts call purge on `ensure` / resource start, debounce bursts so free-plan prefix limits are not hit.

## Verify downloads

1. Connect a client with a clean cache; watch F8 / join for file URLs.
2. `curl -sI` the same HTTPS URL twice through Cloudflare: `MISS` then `HIT`.
3. `ensure <resource>` → purge log → next fetch should miss at the edge/origin.
4. Confirm FXServer CPU/network is quiet once the cache is warm.

## Verify media

```bash
curl -sI "https://cdn.example.com/media/brand/logo.png?v=1"
curl -sI "https://cdn.example.com/media/brand/logo.png?v=1"
curl -s  "https://cdn.example.com/media/version.json"
```

Expect CORS on media responses, long TTL on assets, `no-store` on `version.json`.

## Troubleshooting

| Symptom | Likely cause |
| --- | --- |
| `403` from origin | peer not in `allow` CIDR list |
| `404` on `/files` with hash | wrong hash, file missing on FXServer, or strip-prefix mismatch |
| always `BYPASS` / no disk HIT | `cache.enabled = false`, `no-store` from upstream, or HEAD/conditional path |
| CF never `HIT` | cache rule missing, query string excluded, or `Cache-Control: no-store` |
| purge `401` | bad/missing bearer token |
| purge `502` cloudflare | token/zone/mode; check API errors in the JSON body |
| media CORS errors in NUI | `cors_allow_origin` empty or proxy stripping ACAO |
| admin unreachable from game | firewall / wrong `FIVEM_ORIGIN_ADMIN_BIND` |

Increase `log_request_headers = true` temporarily to see which headers clients send, then extend `forward_header_prefixes` if FXServer needs more than `x-citizenfx` / `x-cfx`.
