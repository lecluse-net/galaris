#!/usr/bin/env bash
# Generate from the current declarations, independently of any running stack.
set -euo pipefail
cd "$(dirname "$0")/.."
compose=(docker compose "$@")
"${compose[@]}" build back

targets=(privileges-ts parameters-ts)
files=(front/core/authorize/definitions.ts front/core/params/generatedAccess.ts)
for manifest in back/bridge/*/parameters.json; do
    [[ -f "$manifest" ]] || continue
    directory=${manifest%/*}
    provider=${directory##*/}
    targets+=("parameters-ts:$provider")
    files+=("front/bridge/$provider/generatedAccess.ts")
done

# Stage every output before replacing any existing accessor. Keep staged files
# beside their destinations so the final rename is atomic for each reader.
staged=()
cleanup() {
    if (( ${#staged[@]} )); then rm -f -- "${staged[@]}"; fi
}
trap cleanup EXIT
for index in "${!files[@]}"; do
    file=${files[index]}
    mkdir -p -- "${file%/*}"
    staged[index]=$(mktemp "$file.XXXXXX")
    "${compose[@]}" run --rm --no-deps -T --pull never back \
        generate-accessors "${targets[index]}" > "${staged[index]}"
    if [[ ! -s "${staged[index]}" ]]; then
        echo "No accessor generated for $file" >&2
        exit 1
    fi
    if [[ -f "$file" ]]; then
        chmod --reference="$file" "${staged[index]}"
    else
        chmod 0644 "${staged[index]}"
    fi
done
for index in "${!files[@]}"; do
    if ! cmp -s -- "${staged[index]}" "${files[index]}"; then
        mv -fT -- "${staged[index]}" "${files[index]}"
    fi
done
