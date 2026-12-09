#!/usr/bin/env bash
set -euo pipefail

channel="${FIVEM_ORIGIN_CHANNEL:-latest}"
repo="${FIVEM_ORIGIN_REPO:?set FIVEM_ORIGIN_REPO=owner/name}"
install_dir="${FIVEM_ORIGIN_BIN_DIR:-/usr/local/bin}"
name="${FIVEM_ORIGIN_BIN_NAME:-fivem-origin}"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

api="https://api.github.com/repos/${repo}/releases"
case "$channel" in
  nightly)
    url="$api/tags/nightly"
    ;;
  latest)
    url="$api/latest"
    ;;
  *)
    url="$api/tags/${channel}"
    ;;
esac

auth=()
if [[ -n "${GITHUB_TOKEN:-${GH_TOKEN:-}}" ]]; then
  auth=(-H "Authorization: Bearer ${GITHUB_TOKEN:-${GH_TOKEN}}")
fi

json="$(curl -fsSL "${auth[@]}" -H "Accept: application/vnd.github+json" "$url")"
asset_url="$(printf '%s' "$json" | sed -n 's/.*"browser_download_url":[[:space:]]*"\([^"]*fivem-origin-linux-amd64\)".*/\1/p' | head -1)"
sum_url="$(printf '%s' "$json" | sed -n 's/.*"browser_download_url":[[:space:]]*"\([^"]*fivem-origin-linux-amd64\.sha256\)".*/\1/p' | head -1)"
tag="$(printf '%s' "$json" | sed -n 's/.*"tag_name":[[:space:]]*"\([^"]*\)".*/\1/p' | head -1)"

if [[ -z "$asset_url" ]]; then
  echo "no fivem-origin-linux-amd64 asset on $channel ($tag)" >&2
  exit 1
fi

curl -fsSL "${auth[@]}" -o "$tmp/fivem-origin-linux-amd64" "$asset_url"
if [[ -n "$sum_url" ]]; then
  curl -fsSL "${auth[@]}" -o "$tmp/fivem-origin-linux-amd64.sha256" "$sum_url"
  (cd "$tmp" && sha256sum -c fivem-origin-linux-amd64.sha256)
fi

new_sum="$(sha256sum "$tmp/fivem-origin-linux-amd64" | awk '{print $1}')"
dest="${install_dir}/${name}"
if [[ -x "$dest" ]]; then
  old_sum="$(sha256sum "$dest" | awk '{print $1}')"
  if [[ "$old_sum" == "$new_sum" ]]; then
    echo "binary already up to date ($tag)"
    exit 0
  fi
fi

install -m 0755 "$tmp/fivem-origin-linux-amd64" "$dest"
echo "binary updated to $tag -> $dest"

if [[ -n "${FIVEM_ORIGIN_SERVICE:-}" ]]; then
  systemctl restart "$FIVEM_ORIGIN_SERVICE"
  echo "restarted $FIVEM_ORIGIN_SERVICE"
fi
