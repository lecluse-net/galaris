#!/usr/bin/env bash
# Reuse the pinned compiler, native headers and locked dependencies of the
# backend builder. The check itself runs without network or host volumes.
set -euo pipefail
cd "$(dirname "$0")/.."
case "${1:-}" in
    check) exec docker build --target check --build-arg CARGO_BUILD_JOBS back ;;
    clippy) command=(clippy --locked --offline --workspace --all-targets -- -D clippy::correctness) ;;
    fmt) command=(fmt --all -- --check) ;;
    *) echo 'Usage: check-rust.sh check|clippy|fmt' >&2; exit 2 ;;
esac
# The minimal Rust toolchain does not ship Clippy or rustfmt.
image=$({
    cat back/Dockerfile
    printf '\nFROM builder AS checks\nRUN rustup component add clippy rustfmt\n'
} | docker build --quiet --target checks --file - back)
# The server and its test harness can exhaust memory when checked together.
docker run --rm --pull never --network none -e CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-1}" \
    "$image" cargo "${command[@]}"
