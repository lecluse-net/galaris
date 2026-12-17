#!/usr/bin/env bash
# Prepare the data roots before Docker tries to mount their runtime subpaths.
set -euo pipefail
echo 'Preparing application data directory permissions...'
owner=(--user 0:0)
options=()
if [[ "${1:-}" == --runs-only ]]; then
    # During source upgrades, only create the private run directory, as the
    # existing application user. Never repair unrelated or absent stores here.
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
docker compose "$@" config --format json |
    docker compose "$@" -f "$stage/empty.yaml" "${run[@]}" back dbadmin volume-overlay >"$stage/data.yaml"
test -s "$stage/data.yaml"
docker compose "$@" -f "$stage/data.yaml" "${run[@]}" "${owner[@]}" back dbadmin init-data-volume "${options[@]}"
