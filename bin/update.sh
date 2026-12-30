#!/usr/bin/env bash
# Initialize or update the installation using the same Compose project.
set -euo pipefail
cd "$(dirname "$0")/.."
source bin/update-journal.sh
source bin/runtime.sh

base=(docker compose "$@")
previous_server=

source_installation() {
    local installed=$1 files first
    files=$(docker inspect --format '{{index .Config.Labels "com.docker.compose.project.config_files"}}' "$installed") || return
    # Compose project names can collide across checkouts. Compare the
    # installed base directory by identity, including symlinked installations.
    first=${files%%,*}
    if [[ ",$files," == *'/artifacts/online/compose.json,'* && ! -s artifacts/online/compose.json ]]; then
        echo 'Missing online configuration. Restore artifacts/online before updating.' >&2
        return 2
    fi
    if [[ ",$files," == *'/compose.release.yaml,'* || ",$files," == *'/compose.release-standalone.yaml,'* ||
          "$first" != /*/* ||
          ! "${first%/*}" -ef "$(pwd -P)" ]]; then
        echo 'A verified local source installation is required. Qualified releases cannot be switched to local source images.' >&2
        return 2
    fi
}

installed_identity() {
    local installed identity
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
    if [[ "${python_upgrade:-false}" == true ]]; then
        if [[ "$extra" != "$installed" ]]; then
            echo 'The installed Python server changed.' >&2
            return 2
        fi
        python_identity "$installed"
        return
    fi
    identity=$(docker inspect --format '{{.Config.User}}' "$installed") || return
    if [[ -n "$extra" ]]; then
        echo 'Both back and backend containers are present in this project.' >&2
        return 2
    fi
    if [[ ! "$identity" =~ ^[1-9][0-9]*:[1-9][0-9]*$ ]]; then
        echo 'Missing installed Rust UID:GID. Check the original storage configuration before retrying.' >&2
        return 2
    fi
    printf '%s\n' "$identity"
}
preflight() {
    "${base[@]}" config --quiet || return
    installed_identity >/dev/null
}
update_journal_start
source bin/online-update.sh
update_check_fence
for checkpoint in "$update_dbadmin_pending"/python-*; do
    [[ -e "$checkpoint" || -L "$checkpoint" ]] || continue
    source bin/upgrade-python.sh
    update_journal_command resume-python-transition python_resume "$checkpoint"
done
online_before_update "$@"
if [[ "$application_state" == new ]]; then
    source bin/initialize.sh
    exit 0
fi
if [[ "$python_upgrade" == true ]]; then
    source bin/upgrade-python.sh
fi
update_journal_command preflight preflight
update_stage build
# A site installed with external SSH only may have no local SSH image.
prepare_ssh_executor() {
    local installed
    installed=$("${base[@]}" ps --all --quiet ssh-executor) || return
    if [[ -z "$installed" ]]; then
        "${base[@]}" build ssh-executor
    fi
}
if [[ "$python_upgrade" == true ]]; then
    # The old executors use a different control socket mount.
    update_journal_command build "${base[@]}" build
    update_stage python-installation
    update_journal_command confirm-python-offline online_require_stopped "$@"
    update_journal_command verify-python-installation python_installation
    update_journal_command verify-python-database python_database
else
    update_journal_command build "${base[@]}" build back frontend
fi
# A live update reuses the installed volumes. Only a stopped installation
# needs storage preparation and database synchronization.
if [[ "$application_state" == running ]]; then
    deploy_online "$@"
    update_stage documentation
    update_journal_command documentation-refresh refresh_documentation
    exit 0
fi
if [[ "$python_upgrade" != true ]]; then
    update_journal_command browser-build "${base[@]}" build browser-executor
    update_journal_command ide-build "${base[@]}" build ide
    if [[ ${SSH_EXECUTOR_ENABLED:-true} != false ]]; then
        update_journal_command ssh-build prepare_ssh_executor
    fi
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
standalone=(docker compose "$@" -f "$standalone_storage_file")
set -- "$@" -f "$update_storage_file"
validator=("${base[@]}" run --rm --no-deps -T --pull never --entrypoint /usr/local/bin/galaris-instance back)
update_stage database-target
update_journal_command compose-database-target validate_target "$@"
update_journal_command confirm-offline online_require_stopped "${base[@]:2}"
update_stage data-volume
update_journal_command verify-installed-storage installed_identity
if [[ "$python_upgrade" == true ]]; then
    update_journal_command initialize-python-storage bash bin/init-data-volume.sh --from-python "$@"
else
    update_journal_command initialize-run-storage bash bin/init-data-volume.sh --runs-only "$@"
fi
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
