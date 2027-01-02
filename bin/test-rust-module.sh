#!/usr/bin/env bash
# Keep workspace unit checks offline. For a selected crate, reuse its exact
# libtest executable when the selection also contains PostgreSQL cases.
{
set -euo pipefail
cd "$(dirname "$0")/.."
packages=(--workspace --exclude galaris-backend)
mount=()
if [[ -n ${MODULE:-} ]]; then
    if [[ ! "$MODULE" =~ ^(core|app|bridge|plugins)/[[:alnum:]_]+$ || ! -d "back/$MODULE/tests" ]]; then
        printf 'Unknown Rust module: %s\n' "$MODULE" >&2
        exit 1
    fi
    if [[ ! -f "back/$MODULE/Cargo.toml" || ${1:-} == --server ]]; then
        printf 'Running server tests for %s (filter: %s).\n' "$MODULE" "${ARGS:-all}"
        exec bash bin/test-back.sh --module-server "${MODULE/\//::}::" "${ARGS:-}"
    fi
    packages=(--manifest-path "$MODULE/Cargo.toml" --config 'target."cfg(all())".runner=["bash","/build/tests/module-runner.sh"]')
    scratch=$(mktemp -d)
    mkdir "$scratch/build"
    trap 'rm -f "$scratch/rust-tests" "$scratch/build/galaris-backend"; rmdir "$scratch/build" "$scratch"' EXIT
    mount=(-v "$scratch:/module-output")
fi
target=rust-dependencies
if [[ -z ${MODULE:-} || $MODULE == app/process ]]; then target=quick-tools; fi
image=$(docker build --quiet --target "$target" back)
status=0
docker run --rm --network none \
    "${mount[@]}" \
    -v "$PWD/back:/build:ro" -v galaris-rust-module-tests:/target \
    -e CARGO_TARGET_DIR=/target -e CARGO_BUILD_JOBS -e TMPDIR=/target/scratch \
    -e MODULE -e ARGS "$image" bash -euc '
        mkdir -p "$TMPDIR"
        CARGO_BUILD_JOBS=$(bash cargo-jobs.sh)
        export CARGO_BUILD_JOBS
        status=0
        cargo test --profile local --lib --locked --offline "$@" -- "${ARGS:-}" || status=$?
        if [[ -f /module-output/rust-tests ]]; then
            # Reuse module dependencies without taking the aggregate test build lock.
            cargo build --profile local --locked --offline --bin galaris-backend
            cp "$CARGO_TARGET_DIR/local/galaris-backend" /module-output/build/galaris-backend
        fi
        exit "$status"
    ' module-tests "${packages[@]}" || status=$?
if [[ -n ${MODULE:-} && -x "$scratch/build/galaris-backend" ]]; then
    MODULE_TEST_DIR="$scratch" bash bin/test-back.sh --module-postgres "${ARGS:-}"
fi
exit "$status"
}
