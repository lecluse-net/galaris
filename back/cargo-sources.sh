#!/usr/bin/env bash
# Run only under BuildKit's exclusive target cache lock. An archive can
# replace sources with older files, which Cargo's mtime check cannot see.
set -euo pipefail
touch main.rs
stamps="${CARGO_TARGET_DIR:-target}/galaris-sources"
mkdir -p "$stamps"
for manifest in {app,core,bridge}/*/Cargo.toml; do
    [[ -f "$manifest" ]] || continue
    module=${manifest%/*}
    inputs=("$module")
    if [[ $module == core/release ]]; then
        inputs+=(core/storage/compose/environment.rs)
    fi
    digest=$(find "${inputs[@]}" -type f -print0 | LC_ALL=C sort -z | xargs -0 sha256sum | sha256sum)
    stamp="$stamps/${module//\//-}"
    if [[ ! -f $stamp || $(<"$stamp") != "$digest" ]]; then
        printf '%s\n' "$digest" > "$stamp"
    fi
    # Reuse the same mtime on retries, even after an interrupted build.
    touch -r "$stamp" "$module/mod.rs"
done
