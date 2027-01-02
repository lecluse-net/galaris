#!/usr/bin/env bash
# Cargo supplies the selected library executable, including on cache hits.
set -euo pipefail
binary=$1
shift
if [[ -n ${ARGS:-} ]]; then
    listing=$("$binary" --list "$@")
    if [[ "$listing" != *": test"* ]]; then
        printf 'No matching library test. Server scenarios use make tests-rust MODULE=%s ARGS=%s\n' "${MODULE:-}" "$ARGS" >&2
    fi
fi
ignored=$("$binary" --ignored --list "$@")
if grep -Eq '(^|::)postgres_[[:alnum:]_]+: test$' <<< "$ignored"; then
    cp "$binary" /module-output/rust-tests
fi
exec "$binary" "$@"
