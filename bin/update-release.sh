#!/usr/bin/env bash
# Called only by the production-like make update target; never rebuilds an artifact.
set -euo pipefail
cd "$(dirname "$0")/.."
source bin/update-journal.sh
update_journal_start
update_stage release-qualification
[[ -z "${VERSION:-}" ]] || { echo 'VERSION and RELEASE_DIR cannot be combined.' >&2; exit 2; }
release_directory=$(realpath "${1:?A tested release directory is required}")
shift
test -f "$release_directory/TESTED_IMAGE_IDS" || { echo "Release has no successful exact-image qualification" >&2; exit 2; }
cmp "$release_directory/IMAGE_IDS" "$release_directory/TESTED_IMAGE_IDS"
candidate_rust_id=$(awk '$2 ~ /^galaris-release-rust-back:/ {print $1}' "$release_directory/IMAGE_IDS")
if [[ "$candidate_rust_id" != sha256:* || "$candidate_rust_id" == *$'\n'* ]]; then
  echo 'Release must include exactly one qualified Rust companion image.' >&2
  exit 2
fi
bash bin/load-release.sh "$release_directory"
candidate_id=$(awk '$2 ~ /^galaris-release-back:/ {print $1}' "$release_directory/IMAGE_IDS")
release_compose=("$@" -f "$release_directory/compose.release.yaml")
installed_image() {
  local service=$1 container
  shift
  container=$(docker compose "$@" ps --all --quiet "$service") || return
  if [[ -n "$container" ]]; then
    docker inspect --format '{{.Image}}' "$container"
  fi
}
installed_id=$(installed_image backend "$@")
installed_rust_id=$(installed_image rust-backend "$@")
# Check the effective Compose model before touching application containers.
# Pass it directly to the checker, never to the journal or console.
qualify_release_compose() {
  local resolved
  resolved=$(docker compose "${release_compose[@]}" config --format json) || return
  docker run --rm --interactive --network none --entrypoint python3 \
    -v "$PWD/back/scripts/release_qualification.py:/qualification.py:ro" \
    -v "$release_directory:/evidence:ro" "$candidate_id" \
    /qualification.py promote /evidence --installed "$installed_id" --installed-rust "$installed_rust_id" --compose-config \
    <<< "$resolved"
}
update_journal_command release-compose-qualification qualify_release_compose
expected_docs=$(docker run --rm --network none --entrypoint python \
  -e ENCRYPTION_MASTER_KEY=documentation-offline-check-key-0001 "$candidate_id" \
  -m app.documentation revision)
[[ "$expected_docs" =~ ^[0-9a-f]{64}$ ]] || { echo 'Invalid release documentation revision' >&2; exit 1; }
update_stage storage-mounts
update_journal_command storage-compose update_storage_overlay "${release_compose[@]}"
release_compose+=(-f "$update_storage_file")
update_stage data-volume
update_journal_command initialize-data-volume bash bin/init-data-volume.sh "${release_compose[@]}"
update_converge_coexistence "${release_compose[@]}"
update_wait_coexistence "${release_compose[@]}"
update_stage image-identities
while read -r expected_id image_tag; do
  case "$image_tag" in
    galaris-release-back:*) service=backend ;;
    galaris-release-rust-back:*) service=rust-backend ;;
    galaris-release-front:*) service=frontend ;;
    galaris-release-browser-executor:*) service=browser-executor ;;
    galaris-release-ssh-executor:*) service=ssh-executor ;;
    galaris-release-code-executor:*) service=code-executor ;;
    *) continue ;;
  esac
  container=$(docker compose "${release_compose[@]}" ps -q "$service")
  # Optional executor services may be disabled by the deployment's profiles.
  case "$service" in
    backend|rust-backend|frontend)
      [[ -n "$container" ]] || { echo "Required release service did not start: $service" >&2; exit 1; } ;;
  esac
  if [[ -n "$container" ]]; then
    test "$(docker inspect --format '{{.Image}}' "$container")" = "$expected_id"
  fi
done < "$release_directory/IMAGE_IDS"
update_stage finalize-secrets
bash bin/finalize-internal-secrets.sh "${release_compose[@]}"
update_stage documentation
echo 'Updating the shared documentation search index from the deployed release...'
docker compose "${release_compose[@]}" exec -T backend \
  python -m app.documentation refresh --expected-revision "$expected_docs"
echo 'Checking configured external code editors from the deployed release...'
update_stage editors
docker compose "${release_compose[@]}" exec -T backend python -m code_editor_update
