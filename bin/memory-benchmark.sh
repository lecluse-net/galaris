#!/usr/bin/env bash
# No application imports, environment files, database, network or writable sources.
set -euo pipefail
benchmark_root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
benchmark_output="$benchmark_root/artifacts/memory-benchmark"
mkdir -p -- "$benchmark_output"
if [ "$#" -eq 0 ]; then
    set -- generate
fi
docker run --rm --pull never --network none --read-only --cap-drop ALL \
    --security-opt no-new-privileges \
    --user "$(id -u):$(id -g)" \
    --tmpfs /tmp:rw,noexec,nosuid,size=16m \
    --mount "type=bind,src=$benchmark_root/tooling/memory_benchmark,dst=/tool/memory_benchmark,readonly" \
    --mount "type=bind,src=$benchmark_output,dst=/output" \
    --env PYTHONDONTWRITEBYTECODE=1 --workdir /tool \
    python:3.15-slim-trixie@sha256:614f36057c9e5cc2d5e0f537d9e6986170e27bc010d05aefe969ab3e11da9f5f python -m memory_benchmark "$@"
