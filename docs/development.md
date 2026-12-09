# Development

## Local Rust

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

`RUSTFLAGS=-Dwarnings` is set in CI.

## Local Docker

```bash
cp .env.example .env
cp config.example.toml config.toml
docker compose -f compose.build.yaml build
docker compose -f compose.build.yaml up -d
```

## CI workflows

| Workflow | Trigger | Job |
| --- | --- | --- |
| `ci` | PR + push to `main` | fmt, clippy, test (Rust cache) |
| `nightly` | cron `03:00 UTC` + manual only | GHCR `:nightly` + rolling Release binary |
| `release` | tag `v*` | GHCR version tags + Release binary |

Nightly does **not** run on every commit. Image/binary publishes use GHA + registry `buildcache`.

Dependabot updates Cargo, Actions, and Docker base images weekly/monthly (see `.github/dependabot.yml`).

## Release

1. Bump `version` in `Cargo.toml`
2. Commit
3. Tag and push:

```bash
git tag v0.3.0
git push origin v0.3.0
```

The tag **must** match `Cargo.toml`. The release workflow publishes:

- `ghcr.io/<owner>/fivem-origin:0.3.0`
- `:0.3`
- `:latest`

Then set the package visibility to public if needed.

## Layout

| Path | Role |
| --- | --- |
| `src/` | proxy, fill, cache, purge, admin, `serve-media` |
| `tests/` | integration tests |
| `Dockerfile` | multi-stage release image |
| `compose.yaml` | pull published image |
| `compose.build.yaml` | build from source |
| `config.docker.toml` | default inside the image |
| `config.example.toml` | host mount template |
| `systemd/` | media unit + update timers |
| `scripts/` | `update-docker.sh`, `update-binary.sh` |

## Binary subcommands

```bash
fivem-origin                     # run with FIVEM_ORIGIN_CONFIG / arg path
fivem-origin healthcheck [url]   # default http://127.0.0.1:8880/healthz
fivem-origin serve-media --root DIR --listen ADDR
```
