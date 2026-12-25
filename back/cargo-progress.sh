#!/usr/bin/env bash
# BuildKit has no interactive Cargo progress bar. Keep long, quiet steps visible.
set -euo pipefail

case "$1" in
    fetch) stage="Downloading Rust dependencies"; completed="Rust dependencies downloaded" ;;
    build) stage="Compiling the Rust server"; completed="Rust server compiled" ;;
    *) exit 2 ;;
esac

echo "[Galaris] $stage. This can take several minutes."
SECONDS=0
cargo "$@" 2>&1 | (
    # A timeout can split a diagnostic. Reassemble it before printing the line.
    prefix=''
    while true; do
        if IFS= read -r -t 30 line; then
            printf '%s\n' "$prefix$line"
            prefix=''
        elif (( $? > 128 )); then
            prefix+=$line
            printf '[Galaris] %s (%dm %02ds elapsed).\n' "$stage" "$((SECONDS / 60))" "$((SECONDS % 60))"
        else
            printf '%s' "$prefix$line"
            break
        fi
    done
)
printf '[Galaris] %s in %dm %02ds.\n' "$completed" "$((SECONDS / 60))" "$((SECONDS % 60))"
