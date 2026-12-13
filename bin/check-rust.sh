#!/usr/bin/env bash
# Reuse the pinned compiler, native headers and locked dependencies of the
# backend builder. The check itself runs without network or host volumes.
set -euo pipefail
cd "$(dirname "$0")/.."
case "${1:-}" in
    check) command=(check --locked --offline --all-targets) ;;
    clippy) command=(clippy --locked --offline --all-targets -- -D clippy::correctness) ;;
    fmt) command=(fmt --all -- --check) ;;
    *) echo 'Usage: check-rust.sh check|clippy|fmt' >&2; exit 2 ;;
esac
if [[ "$1" == check ]]; then
    image=$(docker build --quiet --target builder back)
else
    # The minimal Rust toolchain does not ship Clippy or rustfmt.
    image=$({
        cat back/Dockerfile
        printf '\nFROM builder AS checks\nRUN rustup component add clippy rustfmt\n'
    } | docker build --quiet --target checks --file - back)
fi
# The server and its test harness can exhaust memory when checked together.
docker run --rm --pull never --network none -e CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-1}" \
    "$image" cargo "${command[@]}"
