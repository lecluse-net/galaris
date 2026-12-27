#!/usr/bin/env bash
# Prepare the data roots before Docker tries to mount their runtime subpaths.
set -euo pipefail
echo 'Preparing application data directory permissions...'
owner=(--user 0:0)
options=()
if [[ "${1:-}" == --runs-only || "${1:-}" == --from-python ]]; then
    # Existing sites prepare new directories as their installed data owner.
    # A Python source must already have the original volume marker and files.
    owner=()
    options=("$1")
    shift
fi
stage=$(mktemp -d)
cleanup_volume_overlay() {
    local result=$?
    trap - EXIT
    if ! rm -rf -- "$stage"; then
        echo 'Failed to remove the storage initialization overlay.' >&2
        [[ "$result" != 0 ]] || result=74
    fi
    exit "$result"
}
trap cleanup_volume_overlay EXIT
# The renderer must not need any of the directories it is about to prepare.
printf 'services:\n  back:\n    volumes: !override []\n' >"$stage/empty.yaml"
run=(run --rm --no-deps -T --pull never --entrypoint /usr/local/bin/galaris-backend)
docker compose "$@" --profile offline config --format json |
    docker compose "$@" -f "$stage/empty.yaml" "${run[@]}" back dbadmin volume-overlay >"$stage/data.yaml"
test -s "$stage/data.yaml"
docker compose "$@" -f "$stage/data.yaml" "${run[@]}" "${owner[@]}" back dbadmin init-data-volume "${options[@]}"
