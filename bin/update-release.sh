#!/usr/bin/env bash
# Called only by the production-like make update target; never rebuilds an artifact.
set -euo pipefail
cd "$(dirname "$0")/.."
source bin/update-journal.sh
source bin/update-editor-maintenance.sh
update_journal_start
update_stage release-qualification
[[ -z "${VERSION:-}" ]] || { echo 'VERSION and RELEASE_DIR cannot be combined.' >&2; exit 2; }
release_directory=$(realpath "${1:?A tested release directory is required}")
shift
test -f "$release_directory/TESTED_IMAGE_IDS" || { echo "Release has no successful exact-image qualification" >&2; exit 2; }
cmp "$release_directory/IMAGE_IDS" "$release_directory/TESTED_IMAGE_IDS"
bash bin/load-release.sh "$release_directory"
candidate_id=$(awk '$2 ~ /^galaris-release-back:/ {print $1}' "$release_directory/IMAGE_IDS")
if [[ ! "$candidate_id" =~ ^sha256:[0-9a-f]{64}$ ]]; then
  echo 'Qualified release does not provide exactly one backend image identity.' >&2
  exit 2
fi
update_editor_select "$candidate_id" "$@" -f "$release_directory/compose.release.yaml"
installed_container=$(docker compose "$@" ps -q backend)
installed_id=""
if [[ -n "$installed_container" ]]; then
  installed_id=$(docker inspect --format '{{.Image}}' "$installed_container")
fi
historical_runtime() {
  local status=$1 diagnostic=$2 marker
  [[ "$update_editor_variant" == historical ]] || return 1
  if [[ "$status" == 1 && "$diagnostic" == 'unknown runtime command' ]]; then
    return 0
  fi
  [[ "$status" == 127 ]] || return 1
  marker=$(docker run --rm --network none --read-only --entrypoint /bin/sh "$candidate_id" -ec '
    test ! -e /usr/local/bin/galaris-runtime
    printf "%s\n" galaris-runtime-absent
  ') || return 1
  [[ "$marker" == galaris-runtime-absent ]]
}
if evidence=$(docker run --rm --network none --read-only --entrypoint /usr/local/bin/galaris-runtime \
  -v "$release_directory:/evidence:ro" "$candidate_id" \
  release-evidence promote /evidence --installed "$installed_id" 2>&1); then
  [[ -z "$evidence" ]] || printf '%s\n' "$evidence"
else
  status=$?
  if ! historical_runtime "$status" "$evidence"; then
    [[ -z "$evidence" ]] || printf '%s\n' "$evidence" >&2
    exit "$status"
  fi
  # Older qualified images still use the same release evidence contract.
  docker run --rm --network none --read-only --entrypoint python3 \
    -v "$PWD/back/scripts/release_qualification.py:/qualification.py:ro" \
    -v "$release_directory:/evidence:ro" "$candidate_id" \
    /qualification.py promote /evidence --installed "$installed_id"
fi
documentation=(/usr/local/bin/galaris-runtime documentation)
if expected_docs=$(docker run --rm --network none --read-only \
  --entrypoint /usr/local/bin/galaris-runtime "$candidate_id" documentation revision 2>&1); then
  :
else
  status=$?
  if ! historical_runtime "$status" "$expected_docs"; then
    [[ -z "$expected_docs" ]] || printf '%s\n' "$expected_docs" >&2
    exit "$status"
  fi
  documentation=(python -m app.documentation)
  expected_docs=$(docker run --rm --network none --read-only --entrypoint python \
    -e ENCRYPTION_MASTER_KEY=documentation-offline-check-key-0001 "$candidate_id" -m app.documentation revision)
fi
[[ "$expected_docs" =~ ^[0-9a-f]{64}$ ]] || { echo 'Invalid release documentation revision' >&2; exit 1; }
update_editor_preflight "$@" -f "$release_directory/compose.release.yaml"
update_stage data-volume
bash bin/init-data-volume.sh "$@" -f "$release_directory/compose.release.yaml"
update_native_database "$@" -f "$release_directory/compose.release.yaml"
update_stage backend-reset
docker compose "$@" -f "$release_directory/compose.release.yaml" rm --stop --force backend frontend
update_stage readiness
update_journal_watch_backend "$@" -f "$release_directory/compose.release.yaml"
update_journal_command compose-readiness docker compose "$@" -f "$release_directory/compose.release.yaml" up -d --no-build --pull never --wait --wait-timeout 300
update_journal_collect_backend
update_stage image-identities
while read -r expected_id image_tag; do
  case "$image_tag" in
    galaris-release-back:*) service=backend ;;
    galaris-release-front:*) service=frontend ;;
    galaris-release-browser-executor:*) service=browser-executor ;;
    galaris-release-ssh-executor:*) service=ssh-executor ;;
    galaris-release-code-executor:*) service=code-executor ;;
    *) continue ;;
  esac
  container=$(docker compose "$@" -f "$release_directory/compose.release.yaml" ps -q "$service")
  # Optional executor services may be disabled by the deployment's profiles.
  if [[ -n "$container" ]]; then
    test "$(docker inspect --format '{{.Image}}' "$container")" = "$expected_id"
  fi
done < "$release_directory/IMAGE_IDS"
update_stage finalize-secrets
secrets_compat=()
if [[ "$update_editor_variant" == historical ]]; then
  secrets_compat=(--allow-historical-release)
fi
bash bin/finalize-internal-secrets.sh "${secrets_compat[@]}" "$@" -f "$release_directory/compose.release.yaml"
update_stage documentation
echo 'Updating the shared documentation search index from the deployed release...'
docker compose "$@" -f "$release_directory/compose.release.yaml" exec -T backend \
  "${documentation[@]}" refresh --expected-revision "$expected_docs"
update_editor_maintain "$@" -f "$release_directory/compose.release.yaml"
