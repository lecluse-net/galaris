#!/usr/bin/env bash
# Run libtest directly, without building the application or initializing PostgreSQL.
set -euo pipefail
cd "$(dirname "$0")/.."
packages=(--workspace --exclude galaris-backend)
if [[ ${MODULE:-} == core/dbadmin ]]; then
    packages=(-p dbadmin)
elif [[ -n ${MODULE:-} ]]; then
    name=${MODULE//\//-}
    packages=(-p "galaris-${name//_/-}")
fi
image=$(docker build --quiet --target rust-dependencies back)
docker run --rm --network none \
    -v "$PWD/back:/build:ro" -v galaris-rust-module-tests:/target \
    -e CARGO_TARGET_DIR=/target -e CARGO_BUILD_JOBS -e TMPDIR=/target/scratch \
    -e ARGS "$image" bash -euc '
        mkdir -p "$TMPDIR"
        CARGO_BUILD_JOBS=$(bash cargo-jobs.sh)
        export CARGO_BUILD_JOBS
        exec cargo test --profile local --lib --locked --offline "$@" -- "${ARGS:-}"
    ' module-tests "${packages[@]}"
