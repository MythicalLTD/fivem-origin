# Hardening (RAM, abuse, DDoS)

Cloudflare should take the public hit. This origin still needs hard caps so a cache stampede or direct origin flood cannot OOM the host or melt FXServer.

## Defense layers

| Layer | What it stops |
| --- | --- |
| Cloudflare | volumetric / L7 noise before it reaches you |
| Reverse proxy only on `127.0.0.1:8880` | random internet cannot talk to the origin port directly |
| `allow` CIDR (optional) | only CF / proxy peers |
| Per-IP rate limit | request floods |
| Per-IP **miss** limit | stampede that would open many upstream fills |
| `max_upstream_concurrency` + queue | FXServer overload |
| Negative cache | repeated 404 hammering |
| Disk + memory cache caps | unbounded RAM/disk growth |
| Compose `mem_limit` | process cannot eat the whole machine |

## Container RAM (Compose)

Both `compose.yaml` and `compose.build.yaml` set:

```yaml
mem_limit: ${FIVEM_ORIGIN_MEM_LIMIT:-1g}
memswap_limit: ${FIVEM_ORIGIN_MEM_LIMIT:-1g}
pids_limit: ${FIVEM_ORIGIN_PIDS_LIMIT:-512}
```

Tune in `.env`:

```bash
FIVEM_ORIGIN_MEM_LIMIT=1g
FIVEM_ORIGIN_PIDS_LIMIT=512
```

Pick a limit below free host RAM. When hit, Docker OOMs **this** container, not the box. After a warm cache, 512M–2G is typical; raise if you serve huge map packs and keep a large `cache.memory_mb`.

## In-process memory / disk

In `config.toml`:

```toml
[cache]
enabled = true
max_size_mb = 20480      # disk LRU
max_object_mb = 4096     # single object cap (also avoids huge RAM buffers)
memory_mb = 256          # hot RAM tier (0 disables)
memory_object_kb = 2048  # only small objects enter RAM tier
```

Rules of thumb:

- `memory_mb` should stay well under the Compose `mem_limit` (leave room for buffers, HTTP bodies, and the runtime)
- keep `memory_object_kb` small so big `.rpf` files stay on disk / stream, not in RAM
- disk `max_size_mb` is independent; it does not protect RAM by itself

## Request / miss guards

```toml
[guard]
client_ip_header = "cf-connecting-ip"
trusted_proxies = ["127.0.0.0/8", "10.0.0.0/8", "..."]
rate_limit_per_sec = 100.0
rate_limit_burst = 400.0
miss_limit_per_sec = 20.0
miss_limit_burst = 200.0
negative_ttl_secs = 30
negative_max_entries = 100000
max_upstream_queue = 256
```

And at the top level:

```toml
max_upstream_concurrency = 16
queue_timeout_secs = 30
```

Notes:

- Trust only your proxy CIDRs and read the real client from `cf-connecting-ip` (or your proxy header). Wrong trust = one shared IP bucket or easy bypass.
- Tighten `miss_limit_*` first if FXServer load spikes; cache hits stay cheap.
- Over queue → `503` + `Retry-After` (fail fast, do not pile RAM).

## Optional peer allowlist

If the reverse proxy is the only client of `:8880`:

```toml
allow = ["127.0.0.1/32", "10.0.0.0/8"]
```

Empty `allow` means any peer that can reach the port. Prefer binding `8880` to localhost and allowlisting nothing public.

## Admin API

Bind admin to a private IP only (`FIVEM_ORIGIN_ADMIN_BIND`). Never publish `8881` on `0.0.0.0` without a firewall. Token min length is enforced when admin listen is on.

## What this does **not** replace

- Cloudflare (or equivalent) in front for real DDoS
- Network firewall / security groups
- Keeping FXServer off the public internet for file downloads (use `fileserver_add` → CDN)

Direct-to-origin floods are still possible if someone learns the origin IP. Hide it (orange-cloud DNS, no A record to the origin host, firewall 8880 to proxy only).
