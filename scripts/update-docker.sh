#!/usr/bin/env bash
set -euo pipefail

root="${FIVEM_ORIGIN_HOME:-$(cd "$(dirname "$0")/.." && pwd)}"
cd "$root"

if [[ ! -f compose.yaml ]]; then
  echo "compose.yaml not found in $root" >&2
  exit 1
fi

before="$(docker compose images -q fivem-origin 2>/dev/null || true)"
docker compose pull
after="$(docker compose images -q fivem-origin 2>/dev/null || true)"

if [[ -n "$before" && "$before" == "$after" ]]; then
  echo "docker image already up to date"
  exit 0
fi

docker compose up -d --remove-orphans
echo "docker updated${before:+ from $before} to ${after:-unknown}"
