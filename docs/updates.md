# Auto-update

Nightly images and binaries publish on **every push to `main`**, plus daily cron (03:00 UTC) and manual `workflow_dispatch`. Stable releases publish on `v*` tags.

## Docker (Compose)

From the directory that has `compose.yaml` and `.env`:

```bash
./scripts/update-docker.sh
```

Pulls `FIVEM_ORIGIN_IMAGE:FIVEM_ORIGIN_TAG`. Restarts only when the image id changed.

Daily timer:

```bash
install -m 0755 scripts/update-docker.sh /opt/fivem-origin/scripts/update-docker.sh
cp systemd/fivem-origin-update-docker.* /etc/systemd/system/
systemctl daemon-reload
systemctl enable --now fivem-origin-update-docker.timer
```

Use `FIVEM_ORIGIN_TAG=nightly` for rolling builds, or pin `0.3.0` / `latest` for releases only.

Optional: set `FIVEM_ORIGIN_HOME=/opt/fivem-origin` if the script is not next to `compose.yaml`.

## Binary

Requires a public (or token-auth) GitHub Release asset `fivem-origin-linux-amd64` (+ `.sha256`).

```bash
export FIVEM_ORIGIN_REPO=owner/fivem-origin
export FIVEM_ORIGIN_CHANNEL=latest    # or nightly / v0.3.0
export FIVEM_ORIGIN_BIN_DIR=/usr/local/bin
# export FIVEM_ORIGIN_SERVICE=fivem-media.service   # restart after update
# export GITHUB_TOKEN=...                          # if the repo/package is private

./scripts/update-binary.sh
```

Skips install when the sha256 already matches. With `FIVEM_ORIGIN_SERVICE` set, runs `systemctl restart` after a real update.

Daily timer:

```bash
install -m 0755 scripts/update-binary.sh /usr/local/lib/fivem-origin/update-binary.sh
cp systemd/fivem-origin-update-binary.* /etc/systemd/system/
# edit Environment= in the service (repo, channel, service name)
systemctl daemon-reload
systemctl enable --now fivem-origin-update-binary.timer
```

Or put overrides in `/etc/fivem-origin/update.env`:

```bash
FIVEM_ORIGIN_REPO=owner/fivem-origin
FIVEM_ORIGIN_CHANNEL=nightly
FIVEM_ORIGIN_SERVICE=fivem-media.service
```

## Channels

| Channel | Docker tag | GitHub Release |
| --- | --- | --- |
| Nightly | `:nightly` | pre-release tag `nightly` (rolling) |
| Stable | `:latest` / `:X.Y.Z` | tag `vX.Y.Z` |

CI on every PR/push still runs tests only. It does not publish nightly.
