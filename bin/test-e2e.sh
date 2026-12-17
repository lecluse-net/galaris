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
unset GALARIS_RELEASE_RUST_IMAGE GALARIS_RELEASE_FRONTEND_IMAGE
if [[ -n "${RELEASE_DIR:-}" ]]; then
  directory=$(realpath "$RELEASE_DIR")
  (cd "$directory" && sha256sum --check SHA256SUMS)
  while read -r digest tag; do
    test "$(docker image inspect --format '{{.Id}}' "$tag")" = "$digest"
    case "$tag" in
      galaris-release-rust-back:*) export GALARIS_RELEASE_RUST_IMAGE="$digest" ;;
      galaris-release-front:*) export GALARIS_RELEASE_FRONTEND_IMAGE="$digest" ;;
    esac
  done < "$directory/IMAGE_IDS"
  : "${GALARIS_RELEASE_RUST_IMAGE:?Missing Rust image}" "${GALARIS_RELEASE_FRONTEND_IMAGE:?Missing frontend image}"
fi
browser=
arguments=()
repeats=1
has_specs=false
while (( $# )); do
  case "$1" in
    --project) shift; browser=${1:?Missing project} ;;
    --project=*) browser=${1#*=} ;;
    --repeat-each=*) repeats=${1#*=} ;;
    *.spec.mjs) has_specs=true; arguments+=("$1") ;;
    *) arguments+=("$1") ;;
  esac
  shift
done
browser=${browser:-chromium}
[[ "$browser" =~ ^(chromium|firefox|webkit)$ && "$repeats" =~ ^[1-9][0-9]*$ ]] || exit 2
# The release suite uses the verified Chat history. Explicit selections run
# additional consumer journeys with independent accounts in the same stack.
if ! "$has_specs"; then
  arguments+=(localization.spec.mjs proxy.spec.mjs pwa.spec.mjs sanitizer.spec.mjs)
fi
export AGENT_BROWSER=$browser
for ((repeat=1; repeat<=repeats; repeat++)); do
  export GALARIS_E2E_ARTIFACT_DIR="$PWD/artifacts/e2e/galaris-e2e-$$-$browser-$repeat"
  mkdir -p "$GALARIS_E2E_ARTIFACT_DIR"
  runner=(bash bin/test-back-rust.sh --agent-browser --playwright "--project=$browser" "${arguments[@]}")
  # Keep the coordinator's child alive through teardown, even during cancellation.
  if ((repeat == repeats)); then exec "${runner[@]}"; fi
  trap 'exit 143' TERM
  trap 'exit 130' INT
  "${runner[@]}"
done
