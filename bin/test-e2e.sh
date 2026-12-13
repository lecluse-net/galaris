#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
# Keep mutable provider settings, PWA volumes and database rows separate across
# browsers. Tests remain sequential inside each browser's own Compose project.
single_project=false
for argument in "$@"; do
  case "$argument" in
    --project|--project=*|--list|--help|--version) single_project=true ;;
  esac
done
if ! "$single_project"; then
  group_dir="$PWD/artifacts/e2e/galaris-e2e-group-$$"
  mkdir -p "$group_dir"
  children=()
  cleanup_group() {
    for child in "${children[@]}"; do
      kill -TERM -- "-$child" 2>/dev/null || true
    done
    for child in "${children[@]}"; do wait "$child" 2>/dev/null || true; done
  }
  trap cleanup_group EXIT
  trap 'exit 130' INT
  trap 'exit 143' TERM
  browsers=(chromium firefox webkit)
  for browser in "${browsers[@]}"; do
    printf 'Running %s in an isolated stack (log: %s/%s.log)\n' "$browser" "$group_dir" "$browser"
    setsid bash bin/test-e2e.sh "--project=$browser" "$@" > "$group_dir/$browser.log" 2>&1 &
    children+=("$!")
  done
  failed=0
  for index in "${!children[@]}"; do
    if wait "${children[$index]}"; then
      printf 'PASS %s\n' "${browsers[$index]}"
    else
      printf 'FAIL %s (see %s/%s.log)\n' "${browsers[$index]}" "$group_dir" "${browsers[$index]}"
      failed=1
    fi
    unset 'children[index]'
  done
  children=()
  exit "$failed"
fi
# A unique project also permits concurrent CI jobs without stopping each other.
project="galaris-e2e-${GITHUB_RUN_ID:-local}-$$"
export GALARIS_E2E_ARTIFACT_DIR="$(pwd)/artifacts/e2e/$project"
compose=(docker compose -p "$project" --profile python-reference -f compose.e2e.yaml -f compose.e2e-reference.yaml)
release_mode=false
if [[ -n "${RELEASE_DIR:-}" ]]; then
  release_directory=$(realpath "$RELEASE_DIR")
  (cd "$release_directory" && sha256sum --check SHA256SUMS)
  unset GALARIS_RELEASE_BACKEND_IMAGE GALARIS_RELEASE_RUST_IMAGE GALARIS_RELEASE_FRONTEND_IMAGE
  while read -r expected_id image_tag; do
    test "$(docker image inspect --format '{{.Id}}' "$image_tag")" = "$expected_id"
    case "$image_tag" in
      galaris-release-rust-back:*) export GALARIS_RELEASE_RUST_IMAGE="$expected_id" ;;
      galaris-release-front:*) export GALARIS_RELEASE_FRONTEND_IMAGE="$expected_id" ;;
    esac
  done < "$release_directory/IMAGE_IDS"
  GALARIS_RELEASE_BACKEND_IMAGE=$(<"$release_directory/REFERENCE_IMAGE_ID")
  test "$(docker image inspect --format '{{.Id}}' "$GALARIS_RELEASE_BACKEND_IMAGE")" = "$GALARIS_RELEASE_BACKEND_IMAGE"
  export GALARIS_RELEASE_BACKEND_IMAGE
  : "${GALARIS_RELEASE_RUST_IMAGE:?Release is missing the Rust image}"
  : "${GALARIS_RELEASE_FRONTEND_IMAGE:?Release is missing the frontend image}"
  compose+=(-f compose.release-e2e.yaml -f compose.release-reference.yaml)
  release_mode=true
fi
mkdir -p "$GALARIS_E2E_ARTIFACT_DIR"
cleanup() {
  "${compose[@]}" logs --no-color backend frontend > "$GALARIS_E2E_ARTIFACT_DIR/services.log" 2>&1 || true
  "${compose[@]}" down --volumes --remove-orphans --rmi local >/dev/null 2>&1 || true
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
if "$release_mode"; then
  "${compose[@]}" build runner browser-executor
else
  "${compose[@]}" --profile dbadmin build backend rust-backend frontend runner browser-executor
fi
"${compose[@]}" up -d --no-build --wait db-e2e
# DbAdmin and the reference fixtures share a disposable store.
# Release and development images assign different IDs to app.
GALARIS_E2E_STORAGE_USER=$("${compose[@]}" run --rm --no-deps -T --pull never \
  --user 0:0 --entrypoint sh backend -ec '
    install -d -o app -g app -m 0700 /data /data/files /data/chat /data/skills /data/thumbnails /data/service-catalog /data/plugins /data/plugins/catalog
    install -o app -g app -m 0600 /dev/null /data/chat/.capacity.lock
    printf "%s:%s" "$(id -u app)" "$(id -g app)"')
[[ "$GALARIS_E2E_STORAGE_USER" =~ ^[1-9][0-9]*:[1-9][0-9]*$ ]] || exit 1
export GALARIS_E2E_STORAGE_USER
"${compose[@]}" run --rm --no-deps -T --interactive=false --pull never \
  rust-backend dbadmin synchronize --python-coexist --mode test
if "$release_mode"; then
  "${compose[@]}" up -d --no-build --pull never --wait frontend
  for service in backend frontend; do
    container=$("${compose[@]}" ps -q "$service")
    case "$service" in
      backend) expected="$GALARIS_RELEASE_BACKEND_IMAGE" ;;
      frontend) expected="$GALARIS_RELEASE_FRONTEND_IMAGE" ;;
    esac
    test "$(docker inspect --format '{{.Image}}' "$container")" = "$expected"
  done
  # Historical browser fixtures must never share traffic with the native server.
  readiness=$("${compose[@]}" exec -T frontend wget -q -O - http://127.0.0.1:8484/api/__test/ready)
  [[ "$readiness" == *'"ready":true'* ]]
else
  "${compose[@]}" up -d --no-build --wait frontend
fi
# The exact running backend must contain readable, searchable FR/EN documentation.
"${compose[@]}" exec -T backend python -m app.documentation refresh
# WebKit uses its GTK port; Xvfb supplies a display inside the isolated runner.
"${compose[@]}" run --rm --no-deps runner xvfb-run -a npm test -- "$@"
