#!/usr/bin/env bash
# Called only by the production-like make update target; never rebuilds an artifact.
set -euo pipefail
cd "$(dirname "$0")/.."
source bin/update-journal.sh
source bin/init-rust-runtime.sh
update_journal_start
update_stage release-qualification
[[ -z "${VERSION:-}" ]] || { echo 'VERSION and RELEASE_DIR cannot be combined.' >&2; exit 2; }
release_directory=$(realpath "${1:?A tested release directory is required}")
shift
test -f "$release_directory/TESTED_IMAGE_IDS" || { echo "Release has no successful exact-image qualification" >&2; exit 2; }
cmp "$release_directory/IMAGE_IDS" "$release_directory/TESTED_IMAGE_IDS"
candidate_rust_id=$(awk '$2 ~ /^galaris-release-rust-back:/ {print $1}' "$release_directory/IMAGE_IDS")
if [[ ! "$candidate_rust_id" =~ ^sha256:[0-9a-f]{64}$ ]]; then
  echo 'Release must include exactly one qualified Rust server image by digest.' >&2
  exit 2
fi
update_journal_command release-load bash bin/load-release.sh "$release_directory"
release_compose=("$@" -f "$release_directory/compose.release.yaml")
source bin/online-update.sh
online_before_update "${release_compose[@]}"
update_stage release-qualification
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
if [[ -z "$installed_id" && -n "$installed_rust_id" ]]; then
  installed_container=$(docker compose "$@" ps --all --quiet rust-backend)
  if [[ ! -s artifacts/online/compose.json ]]; then
    installed_files=$(docker inspect --format '{{index .Config.Labels "com.docker.compose.project.config_files"}}' "$installed_container")
    if [[ ",$installed_files," == *'/compose.online.yaml,'* ]]; then
      echo 'Missing online configuration. Restore artifacts/online before updating.' >&2
      exit 2
    fi
  fi
  if [[ "$(docker inspect --format '{{index .Config.Labels "io.galaris.deployment"}}' "$installed_container")" != rust-only-v1 ]]; then
    echo 'Incomplete previous deployment. Restore the qualified backend pair or a standalone installation.' >&2
    exit 2
  fi
fi
# Check the effective Compose model before touching application containers.
# Pass it directly to the checker, never to the journal or console.
qualify_release_compose() {
  local resolved
  resolved=$(docker compose "${release_compose[@]}" config --format json) || return
  docker run --rm --interactive --pull never --network none --read-only --user "$(id -u):$(id -g)" \
    -v "$release_directory:/evidence:ro" "$candidate_rust_id" \
    release promote /evidence --installed "$installed_id" --installed-rust "$installed_rust_id" --compose-config \
    <<< "$resolved"
}
update_journal_command release-compose-qualification qualify_release_compose
expected_docs=$(docker run --rm --network none --pull never "$candidate_rust_id" documentation revision)
[[ "$expected_docs" =~ ^[0-9a-f]{64}$ ]] || { echo 'Invalid release documentation revision' >&2; exit 1; }
update_stage storage-mounts
release_storage() {
  local identity=1000:1000 legacy
  if [[ -n "$installed_id" ]]; then
    # A legacy release owned the data as a named user. Inspect its container
    # filesystem without executing the old application or assuming its GID.
    legacy=$(docker compose "$@" ps --all --quiet backend) || return
    [[ -n "$legacy" && "$legacy" != *$'\n'* ]] || return 2
    identity=$(docker cp "$legacy:/etc/passwd" - | tar -xO | awk -F: '$1=="app" {print $3 ":" $4}') || return
  elif [[ -n "$installed_rust_id" ]]; then
    identity=$(docker inspect --format '{{.Config.User}}' "$installed_container") || return
  fi
  if [[ ! "$identity" =~ ^[1-9][0-9]*:[1-9][0-9]*$ || "$identity" == 65534:* ]]; then
    echo 'Cannot determine the non-root UID:GID owning the installed release data.' >&2
    return 2
  fi
  update_storage_overlay_for_identity "$identity" "$@" || return
  update_render_storage_overlay "$standalone_storage_file" storage-compose-standalone "$identity" "$@"
}
update_journal_command storage-compose release_storage "${release_compose[@]}"
standalone=(docker compose "${release_compose[@]}" -f "$standalone_storage_file" -f compose.rust-only.yaml)
validator=(docker compose "${release_compose[@]}" run --rm --no-deps -T --pull never \
  --entrypoint /usr/local/bin/galaris-backend rust-backend)
release_compose+=(-f "$update_storage_file")
update_stage database-target
update_journal_command compose-database-target validate_target "${release_compose[@]}"
if [[ "$application_state" == running ]]; then
  online_compose
  update_stage online-handover
  update_journal_command deploy-online online_update
  standalone=("${online_stack[@]}")
else
  update_journal_command confirm-offline online_require_stopped "${release_compose[@]}"
  update_stage data-volume
  update_journal_command initialize-data-volume bash bin/init-data-volume.sh "${release_compose[@]}"
  update_journal_command check-data-volume check_storage
  online_install
  update_converge_application "${release_compose[@]}"
  update_stage readiness
  update_journal_watch_backend "${release_compose[@]}"
  update_journal_command rust-only-readiness "${standalone[@]}" up -d --no-build --pull never --wait --wait-timeout 300
  update_journal_command rust-only-proxy "${standalone[@]}" exec -T frontend \
    wget -q -O /dev/null http://127.0.0.1:8484/api/health/ready
  update_journal_collect_backend
  update_journal_command pin-edge online_finish_bootstrap
fi
update_stage image-identities
while read -r expected_id image_tag; do
  case "$image_tag" in
    galaris-release-rust-back:*) service=rust-backend ;;
    galaris-release-front:*) service=frontend ;;
    galaris-release-browser-executor:*) service=browser-executor ;;
    galaris-release-ssh-executor:*) service=ssh-executor ;;
    galaris-release-code-executor:*) service=code-executor ;;
    *) continue ;;
  esac
  container=$("${standalone[@]}" ps -q "$service")
  # Optional executor services may be disabled by the deployment's profiles.
  case "$service" in
    rust-backend|frontend)
      [[ -n "$container" ]] || { echo "Required release service did not start: $service" >&2; exit 1; } ;;
  esac
  if [[ -n "$container" ]]; then
    test "$(docker inspect --format '{{.Image}}' "$container")" = "$expected_id"
  fi
done < "$release_directory/IMAGE_IDS"
update_stage finalize-secrets
update_journal_command verify-internal-secrets bash bin/finalize-internal-secrets.sh "${release_compose[@]}"
update_stage documentation
echo 'Updating the shared documentation search index from the deployed release...'
update_journal_command documentation-refresh "${standalone[@]}" exec -T rust-backend \
  galaris-backend documentation refresh --expected-revision "$expected_docs"
echo 'Checking configured external code editors from the deployed release...'
update_stage editors
update_journal_command editor-update "${standalone[@]}" exec -T rust-backend \
  galaris-backend code-editor update
