#!/usr/bin/env bash
set -euo pipefail

profile=${1:?expected local or release}
case "$profile" in
    local) export CARGO_TARGET_DIR=/build/local-cache; touch main.rs ;;
    release) export CARGO_TARGET_DIR=/build/target ;;
    *) exit 2 ;;
esac
jobs=$(bash cargo-jobs.sh)
args=(--profile "$profile" --locked --offline --jobs "$jobs")
flags=()
if [[ "${RUST_TEST_COVERAGE:-0}" == 1 ]]; then
    # Instrument the application crate only. The normal server provides the
    # line map, excluding test-only code even in mixed source files.
    flags=(-C instrument-coverage)
    cargo rustc "${args[@]}" --bin galaris-backend -- "${flags[@]}"
    cp "$CARGO_TARGET_DIR/$profile/galaris-backend" /build/coverage-server
fi
executable=$(cargo rustc "${args[@]}" --tests --message-format=json-render-diagnostics -- "${flags[@]}" |
    jq -r 'select(.reason == "compiler-artifact" and .target.name == "galaris-backend" and .profile.test) | .executable')
if [[ ! -x "$executable" || -d "$executable" ]]; then
    echo "Expected exactly one executable Rust backend test binary from Cargo." >&2
    exit 1
fi
if [[ "$profile" == local ]]; then
    cp "$executable" /build/rust-tests
else
    ln "$executable" /build/rust-tests
fi
if [[ -r /sys/fs/cgroup/memory.peak ]]; then
    echo "Test build memory peak (bytes): $(cat /sys/fs/cgroup/memory.peak)"
fi
