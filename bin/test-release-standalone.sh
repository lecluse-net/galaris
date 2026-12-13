#!/usr/bin/env bash
# Verify the standalone API separately from the browser fixture server.
# No host ports, host application sources or shared data volumes.
set -euo pipefail
cd "$(dirname "$0")/.."
: "${RELEASE_DIR:?Missing release directory}"
unset GALARIS_RELEASE_RUST_IMAGE GALARIS_RELEASE_FRONTEND_IMAGE
while read -r digest tag; do
    case "$tag" in
        galaris-release-rust-back:*) export GALARIS_RELEASE_RUST_IMAGE="$digest" ;;
        galaris-release-front:*) export GALARIS_RELEASE_FRONTEND_IMAGE="$digest" ;;
    esac
done < "$RELEASE_DIR/IMAGE_IDS"
: "${GALARIS_RELEASE_RUST_IMAGE:?Missing Rust server}" "${GALARIS_RELEASE_FRONTEND_IMAGE:?Missing frontend}"
export GALARIS_E2E_STORAGE_USER=1000:1000
compose=(docker compose -p "galaris-release-standalone-$$" -f compose.e2e.yaml \
    -f compose.release-e2e.yaml -f compose.release-standalone.yaml)
services=$("${compose[@]}" config --services)
if grep -Fxq backend <<< "$services"; then
    echo 'Standalone qualification must exclude the Python API.' >&2
    exit 2
fi
cleanup() {
    local rc=$?
    trap - EXIT
    "${compose[@]}" down --volumes --remove-orphans || { if [[ "$rc" == 0 ]]; then rc=1; fi; }
    exit "$rc"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
"${compose[@]}" up -d --no-build --wait db-e2e
native=("${compose[@]}" run --rm --no-deps -T --pull never)
"${native[@]}" --user 0:0 --entrypoint sh rust-backend -ec '
    install -d -o "${1%:*}" -g "${1#*:}" -m 0700 /data /data/files /data/chat /data/skills /data/memory /data/thumbnails /data/service-catalog /data/plugins /data/plugins/catalog
' sh "$GALARIS_E2E_STORAGE_USER"
"${native[@]}" rust-backend dbadmin synchronize --python-coexist --mode test
"${compose[@]}" up -d --no-build --pull never --wait --wait-timeout 300 frontend
for service in rust-backend frontend; do
    expected=$GALARIS_RELEASE_RUST_IMAGE
    if [[ "$service" == frontend ]]; then expected=$GALARIS_RELEASE_FRONTEND_IMAGE; fi
    container=$("${compose[@]}" ps -q "$service")
    test "$(docker inspect --format '{{.Image}}' "$container")" = "$expected"
done
ready=$("${compose[@]}" exec -T frontend wget -q -O - http://127.0.0.1:8484/api/health/ready)
[[ "$ready" == *'"database"'* && "$ready" != *'"python_backend"'* ]] || exit 1
revision=$(docker run --rm --pull never --network none "$GALARIS_RELEASE_RUST_IMAGE" documentation revision)
[[ "$revision" =~ ^[0-9a-f]{64}$ ]] || exit 1
"${compose[@]}" exec -T rust-backend galaris-backend documentation refresh --expected-revision "$revision"
