#!/usr/bin/env bash
# Initialize or update an installed source stack without changing its storage identity.
set -euo pipefail
cd "$(dirname "$0")/.."
source bin/update-journal.sh
source bin/init-rust-runtime.sh
check_only=false
if [[ "${1:-}" == --check-installation ]]; then
    check_only=true
    shift
fi

base=(docker compose "$@")
standalone=("${base[@]}" -f compose.rust-only.yaml)
previous_server=

source_installation() {
    local installed=$1 files first
    files=$(docker inspect --format '{{index .Config.Labels "com.docker.compose.project.config_files"}}' "$installed") || return
    # Compose project names can collide across checkouts. Compare the
    # installed base directory by identity, including symlinked installations.
    first=${files%%,*}
    if [[ ",$files," == *'/compose.online.yaml,'* && ! -s artifacts/online/compose.json ]]; then
        echo 'Missing online configuration. Restore artifacts/online before updating.' >&2
        return 2
    fi
    if [[ ",$files," == *'/compose.release.yaml,'* || ",$files," == *'/compose.release-standalone.yaml,'* ||
          "$first" != /*/compose.yaml ||
          ! "${first%/*}" -ef "$(pwd -P)" ]]; then
        echo 'A verified local source installation is required. Qualified releases cannot be switched to local source images.' >&2
        return 2
    fi
}

installed_identity() {
    local installed identity deployment
    installed=$("${base[@]}" ps --all --quiet back) || return
    if [[ -n "$previous_server" ]]; then
        [[ -z "$installed" ]] || return 2
        installed=$previous_server
    fi
    if [[ -z "$installed" || "$installed" == *$'\n'* ]]; then
        echo 'Exactly one installed Rust server is required.' >&2
        return 2
    fi
    source_installation "$installed" || return
    local extra
    extra=$("${base[@]}" ps --all --quiet backend) || return
    identity=$(docker inspect --format '{{.Config.User}}' "$installed") || return
    deployment=$(docker inspect --format '{{index .Config.Labels "io.galaris.deployment"}}' "$installed") || return
    if [[ "$deployment" != rust-only-v1 || -n "$extra" ]]; then
        echo 'A standalone installation is required. Complete the migration with the previous version first.' >&2
        return 2
    fi
    if [[ ! "$identity" =~ ^[1-9][0-9]*:[1-9][0-9]*$ ]]; then
        echo 'Missing installed Rust UID:GID. Check the original storage configuration before retrying.' >&2
        return 2
    fi
    printf '%s\n' "$identity"
}
preflight() {
    update_check_fence || return
    # Retry the current checkout under the existing fence before switching revisions.
    if [[ "$check_only" == true && -d "$update_dbadmin_pending" ]]; then
        echo 'Run make update with the current sources to finish the interrupted update before selecting another version.' >&2
        return 2
    fi
    "${standalone[@]}" config --quiet || return
    installed_identity >/dev/null
}
# Source selection already holds the maintenance lock. Check the installed
# project before changing HEAD, then check it again under the new revision.
if [[ "$check_only" == true ]]; then
    [[ ! -e artifacts/online/pending ]] || { echo 'Resume make update before changing versions.' >&2; exit 2; }
    preflight
    exit 0
fi
update_journal_start
source bin/online-update.sh
update_check_fence
online_before_update "$@"
if [[ "$application_state" == new ]]; then
    source bin/init-rust-only.sh
    exit 0
fi
update_journal_command rust-only-preflight preflight
update_stage build
if [[ "$application_state" == running && "${APP_ENV-prod}" == dev ]]; then
    update_journal_command rust-only-build "${standalone[@]}" build back
else
    update_journal_command rust-only-build "${standalone[@]}" build back frontend
fi
if [[ "$application_state" == stopped ]]; then
    update_journal_command browser-build "${standalone[@]}" build browser-executor
fi

# Derive storage from the installed application identity.
installed_storage() {
    local identity
    identity=$(installed_identity) || return
    update_storage_overlay_for_identity "$identity" "$@" || return
    update_render_storage_overlay "$standalone_storage_file" storage-compose-standalone "$identity" "$@"
}
update_stage storage-mounts
update_journal_command storage-compose installed_storage "$@"
standalone=(docker compose "$@" -f "$standalone_storage_file" -f compose.rust-only.yaml)
set -- "$@" -f "$update_storage_file"
validator=("${base[@]}" run --rm --no-deps -T --pull never --entrypoint /usr/local/bin/galaris-backend back)
update_stage database-target
update_journal_command compose-database-target validate_target "$@"
if [[ "$application_state" == running ]]; then
    online_compose
    update_stage online-handover
    update_journal_command deploy-online online_update
    standalone=("${online_stack[@]}")
    update_stage documentation
    update_journal_command documentation-refresh refresh_documentation
    exit 0
fi
update_journal_command confirm-offline online_require_stopped "${base[@]:2}"
update_stage data-volume
update_journal_command verify-installed-storage installed_identity
update_journal_command initialize-run-storage bash bin/init-data-volume.sh --runs-only "$@"
update_journal_command check-data-volume check_storage

# The common fence stops all application traffic, synchronizes with native
# DbAdmin and removes the stopped application containers without deleting volumes.
# A failed convergence keeps the fence, logs and stopped containers for recovery.
for service in ${GALARIS_UNUSED_SERVICES:-}; do
    containers=$(docker ps -aq --filter "label=com.docker.compose.project=${APP_NAME:-galaris}" --filter "label=com.docker.compose.service=$service")
    if [[ -n "$containers" ]]; then
        # Docker emits one identifier per line; split only that controlled output.
        docker stop $containers
        docker rm $containers
    fi
done
online_install
update_converge_application "$@"
start_standalone_runtime "$@"
