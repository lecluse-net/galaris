#!/usr/bin/env bash

set -euo pipefail
cd "$(dirname "$0")/.."

qualify_providers() {
    local image reference
    image=$(docker build --quiet tooling/rust-provider-probe)
    reference=$(
        PYTEST_ADDOPTS= make --no-print-directory tests TEST_ARGS_BACK= \
            ARGS='tests/rust_provider_reference.py -q -s' |
            awk '/^GALARIS_RUST_REFERENCE=/ {
                sub(/^GALARIS_RUST_REFERENCE=/, ""); print; next
            } { print > "/dev/stderr" }'
    )
    printf '%s\n' "$reference" | docker run --rm --network none --interactive "$image" galaris-rust-provider-probe
}

qualify_checkpoints() {
    local qualification snapshot reference image
    qualification=$(
        make --no-print-directory qualify-backend MODE=pytest SNAPSHOT="${SNAPSHOT:-}" \
            ARGS='tests/rust_checkpoint_reference.py::test_emit_rust_checkpoint_reference -q -s' |
            awk '/^(Source SHA256: |GALARIS_RUST_REFERENCE=)/ { print; next } { print > "/dev/stderr" }'
    )
    snapshot=$(awk '/^Source SHA256: / { print $3 }' <<< "$qualification")
    reference=$(awk 'sub(/^GALARIS_RUST_REFERENCE=/, "") { print }' <<< "$qualification")
    if [[ ! "$snapshot" =~ ^[0-9a-f]{64}$ || -z "$reference" ]]; then
        printf '%s\n' 'Missing frozen source identity or checkpoint reference cases.' >&2
        return 1
    fi

    image=$(
        make --no-print-directory qualify-backend MODE=rust SNAPSHOT="$snapshot" \
            ARGS='-p galaris-checkpoint --lib' |
            awk '/^Image ID: / { print $3; next } { print > "/dev/stderr" }'
    )
    if [[ ! "$image" =~ ^sha256:[0-9a-f]{64}$ ]]; then
        printf '%s\n' 'Missing qualified Rust image identity.' >&2
        return 1
    fi
    printf '%s\n' "$reference" | docker run --rm --network none --interactive "$image" \
        cargo run --quiet --locked --offline --release -p galaris-checkpoint --bin checkpoint
}

case ${1:-} in
    providers) qualify_providers ;;
    checkpoints) qualify_checkpoints ;;
    *)
        printf '%s\n' 'Usage: qualify-rust-migration.sh {providers|checkpoints}' >&2
        exit 2
        ;;
esac
