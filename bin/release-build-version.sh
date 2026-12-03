#!/usr/bin/env bash
# Resolve a conservative plugin host version for one frozen Git revision.
set -euo pipefail
revision=$(git rev-parse --verify --end-of-options "${1:-HEAD}^{commit}")
component='(0|[1-9][0-9]{0,8})'
numeric_version="^$component\.$component\.$component$"

select_version() {
    local tag
    while IFS= read -r tag; do
        case "$tag" in
            0.1|0.2) tag="$tag.0" ;; # Historical published aliases.
        esac
        if [[ "$tag" =~ $numeric_version ]]; then
            printf '%s\n' "$tag"
            return 0
        fi
    done <<< "$1"
    return 1
}

# Prefer the version actually attached to the revision. For branch builds,
# do not claim a version newer than the greatest release in their history.
exact=$(git tag --points-at "$revision" --sort=-version:refname)
if select_version "$exact"; then exit 0; fi
reachable=$(git tag --merged "$revision" --sort=-version:refname)
select_version "$reachable" || printf '0.0.0\n'
