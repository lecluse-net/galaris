#!/usr/bin/env bash
# Compare prepared repository docs with the live container, then synchronize retrieval.
set -euo pipefail
cd "$(dirname "$0")/.."
expected=$(bash bin/documentation.sh revision)
if [[ ! "$expected" =~ ^[0-9a-f]{64}$ ]]; then
  echo 'Could not determine the prepared documentation revision.' >&2
  exit 1
fi

# The base Compose model contains both services even after a standalone
# switch. Only the installed deployment label identifies the live owner.
compose=(docker compose "$@")
refuse() { echo "Cannot refresh documentation: $1" >&2; exit 2; }
deployment() {
  local container
  container=$("${compose[@]}" ps -q "$1") || return
  [[ -n "$container" && "$container" != *$'\n'* ]] || refuse "expected one running $1 container."
  docker inspect --format '{{index .Config.Labels "io.galaris.deployment"}}' "$container"
}
services=$("${compose[@]}" config --services)
grep -Fxq rust-backend <<< "$services" || refuse 'no Rust server.'
[[ "$(deployment rust-backend)" == rust-only-v1 ]] || refuse 'a standalone Rust installation is required.'
if grep -Fxq backend <<< "$services"; then
  legacy=$("${compose[@]}" ps --all --quiet backend)
  [[ -z "$legacy" ]] || refuse 'unexpected legacy container.'
fi
exec "${compose[@]}" exec -T rust-backend galaris-backend documentation refresh --expected-revision "$expected"
