#!/usr/bin/env bash
# Compare prepared repository docs with the live container, then synchronize retrieval.
set -euo pipefail
cd "$(dirname "$0")/.."
expected=$(bash bin/documentation.sh revision)
if [[ ! "$expected" =~ ^[0-9a-f]{64}$ ]]; then
  echo 'Could not determine the prepared documentation revision.' >&2
  exit 1
fi

compose=(docker compose "$@")
refuse() { echo "Cannot refresh documentation: $1" >&2; exit 2; }
services=$("${compose[@]}" config --services)
grep -Fxq back <<< "$services" || refuse 'no Rust server.'
container=$("${compose[@]}" ps -q back)
[[ -n "$container" && "$container" != *$'\n'* ]] || refuse 'expected one running back container.'
if grep -Fxq backend <<< "$services"; then
  legacy=$("${compose[@]}" ps --all --quiet backend)
  [[ -z "$legacy" ]] || refuse 'unexpected legacy container.'
fi
exec "${compose[@]}" exec -T back galaris-backend documentation refresh --expected-revision "$expected"
