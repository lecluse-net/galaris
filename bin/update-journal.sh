#!/usr/bin/env bash
# Persist startup evidence on the host, independently of the backend and database.

update_dbadmin_pending=artifacts/.dbadmin-pending
update_storage_file=artifacts/updates/compose.storage.json
standalone_storage_file=artifacts/updates/compose.storage.standalone.json

# mawk buffers pipe input even when the redactor flushes each output line.
update_awk_options=()
if [[ $(LC_ALL=C awk -W version </dev/null 2>/dev/null) == "mawk "* ]]; then
    update_awk_options=(-W interactive)
fi

update_storage_overlay_for_identity() {
    update_render_storage_overlay "$update_storage_file" storage-compose "$@"
}

update_render_storage_overlay() (
    set -o pipefail
    local destination=$1 command=$2 identity=$3 draft
    shift 3
    if [[ ! "$identity" =~ ^[1-9][0-9]*:[1-9][0-9]*$ ]]; then
        echo 'Unable to determine the non-root backend application identity.' >&2
        return 2
    fi
    draft=$(mktemp "$destination.XXXXXX") || return
    trap 'rm -f -- "$draft"' EXIT
    docker compose "$@" --profile offline config --format json |
        docker compose "$@" run --rm --no-deps -T --pull never \
            --entrypoint /usr/local/bin/galaris-instance back "$command" "$identity" >"$draft" || return
    if [[ ! -s "$draft" ]]; then
        echo 'Missing generated Rust storage configuration.' >&2
        return 2
    fi
    docker compose "$@" -f "$draft" config --quiet || return
    mv -fT -- "$draft" "$destination"
)

update_maintenance_lock() {
    if [[ -L artifacts || -L artifacts/.maintenance.lock ]]; then
        echo 'Refusing a symlinked maintenance lock.' >&2
        return 2
    fi
    mkdir -p artifacts
    exec {update_lock_fd}>>artifacts/.maintenance.lock
    if ! flock -n "$update_lock_fd"; then
        echo 'Another deployment, backup or restoration is running.' >&2
        return 2
    fi
    if [[ -L artifacts/restore-state ]] ||
       { [[ -d artifacts/restore-state ]] && ! flock -n artifacts/restore-state true; }; then
        echo 'Restore state is unsafe or still locked by a running helper.' >&2
        return 2
    fi
    if [[ ${1:-} != restore && -e artifacts/restore-state/pending ]]; then
        echo 'Incomplete restoration. Run make restore with the original FILE before starting or updating.' >&2
        return 2
    fi
}

update_journal_start() {
    local previous_umask
    previous_umask=$(umask)
    umask 077
    if [[ -L artifacts || -L artifacts/updates ]]; then
        echo 'Refusing a symlinked update journal directory.' >&2
        return 1
    fi
    mkdir -p artifacts/updates
    chmod 700 artifacts/updates
    # Backup, restore and deployment must not race the same database/data tree.
    update_maintenance_lock "${1:-}"
    update_journal=$(mktemp "artifacts/updates/update-$(date -u +%Y%m%dT%H%M%SZ).XXXXXX.log")
    local -a previous_journals
    mapfile -t previous_journals < <(find artifacts/updates -maxdepth 1 -type f -name 'update-*.log' ! -name "${update_journal##*/}" -printf '%f\n' | sort -r | tail -n +100)
    local old_journal
    for old_journal in "${previous_journals[@]}"; do
        rm -- "artifacts/updates/$old_journal"
    done
    umask "$previous_umask"
    update_started_at=$(date -u +%FT%TZ)
    update_backend_pending=false
    update_phase=preparation
    trap 'update_journal_finish "$?"' EXIT
    update_journal_event started
    echo "Update journal: $update_journal"
}

update_journal_event() {
    printf '%s stage=%s status=%s exit_code=%s%s\n' "$(date -u +%FT%TZ)" "$update_phase" "$1" "${2:-0}" "${3:+ command=$3}" >> "$update_journal"
}

update_journal_command() {
    # The identity is a fixed label, never an argument dump containing credentials.
    local identity=$1 result
    local -a statuses
    shift
    if ! update_journal_event command-started 0 "$identity"; then
        echo 'Unable to append update command evidence to its journal.' >&2
        return 74
    fi
    if "$@" 2>&1 | LC_ALL=C awk "${update_awk_options[@]}" -f bin/redact-update-log.awk | tee -a "$update_journal"; then
        statuses=("${PIPESTATUS[@]}")
    else
        statuses=("${PIPESTATUS[@]}")
    fi
    result=${statuses[0]}
    if [[ "${statuses[1]}" -ne 0 || "${statuses[2]}" -ne 0 ]]; then
        echo "Unable to redact or persist update diagnostics: command=$identity filter_exit=${statuses[1]} journal_exit=${statuses[2]}" >&2
        [[ "$result" -ne 0 ]] || result=74
    fi
    if ! update_journal_event command-completed "$result" "$identity"; then
        echo 'Unable to append update command result to its journal.' >&2
        [[ "$result" -ne 0 ]] || result=74
    fi
    return "$result"
}

update_journal_watch_backend() {
    update_backend_compose=(docker compose "$@")
    update_backend_pending=true
}

update_check_fence() {
    if [[ -L "$update_dbadmin_pending" || ( -e "$update_dbadmin_pending" && ! -d "$update_dbadmin_pending" ) ]]; then
        echo 'Invalid DbAdmin pending marker.' >&2
        return 2
    fi
}

# During offline convergence, retire the former IDE container without
# deleting its profiles, credentials or shared data volumes.
update_executor_mounts() {
    local previous ide inherited
    previous=$(docker ps -aq --filter "label=com.docker.compose.project=${APP_NAME:-galaris}" \
        --filter "label=com.docker.compose.service=code-executor" \
        --filter "label=com.docker.compose.oneoff=False") || return
    if [[ -n "$previous" ]]; then
        docker stop $previous || return
        docker rm $previous || return
    fi
    # Some earlier installations inherited their data mount from SSH.
    ide=$(docker compose "$@" ps --all --quiet ide) || return
    [[ -n "$ide" ]] || return 0
    inherited=$(docker inspect --format '{{if .HostConfig.VolumesFrom}}true{{else}}false{{end}}' "$ide") || return
    if [[ "$inherited" == true ]]; then docker compose "$@" rm --force ide || return; fi
}

update_converge_application() {
    local -a dependency_args=()
    update_stage backend-stop
    # Persist the fence before stopping anything. A failed or interrupted update
    # leaves the old containers stopped so restore can inspect their metadata.
    update_check_fence || return
    if [[ ! -d "$update_dbadmin_pending" ]]; then
        update_journal_command dbadmin-fence mkdir -m 700 -- "$update_dbadmin_pending" || return
    fi
    # Refuse any application traffic before touching PostgreSQL.
    update_journal_command verify-offline online_require_stopped "$@" || return
    update_journal_command compose-stop docker compose "$@" stop frontend back || return
    if [[ ${embedded_postgres_upgrade:-false} == true ]]; then
        update_stage embedded-postgres
        if [[ ${python_upgrade:-false} == true ]]; then
            # The historical database probe starts the original container.
            update_journal_command stop-probed-postgres docker compose "$@" stop postgres || return
        fi
        update_journal_command upgrade-postgres bash bin/upgrade-postgres.sh migrate "$@" || return
        if [[ ${python_upgrade:-false} == true ]]; then
            update_journal_command resume-probed-postgres docker compose "$@" up -d --no-deps \
                --no-build --no-recreate --pull never --wait --wait-timeout 180 postgres || return
        fi
    fi
    update_stage rust-schema
    echo 'Synchronizing the PostgreSQL schema and reference data with Rust DbAdmin...'
    if [[ "${python_upgrade:-false}" == true ]]; then
        # The verified database is already running. Do not recreate it or
        # start newly built dependencies during historical convergence.
        dependency_args=(--no-deps)
    fi
    update_journal_command rust-dbadmin-synchronize docker compose "$@" run "${dependency_args[@]}" \
        --rm -T --interactive=false --pull never --entrypoint /usr/local/bin/galaris-backend \
        back dbadmin synchronize || return
    if [[ "${python_upgrade:-false}" == true ]]; then
        update_journal_command verify-internal-secrets docker compose "$@" run --no-deps --rm -T \
            --pull never --entrypoint /usr/local/bin/galaris-backend back dbadmin verify-internal-secrets || return
    fi
    update_stage backend-reset
    update_journal_command executor-mounts update_executor_mounts "$@" || return
    if [[ "${python_upgrade:-false}" == true ]]; then
        python_replace_server "$@" || return
    elif [[ -n "${previous_server:-}" ]]; then
        update_journal_command remove-previous-server docker rm "$previous_server" || return
    fi
    update_journal_command edge-reset "${online_stack[@]}" rm --stop --force edge browser-executor || return
    if [[ "${python_upgrade:-false}" != true ]]; then
        update_journal_command compose-reset docker compose "$@" rm --force frontend back || return
    fi
    update_journal_command dbadmin-unfence rmdir -- "$update_dbadmin_pending"
}

update_journal_collect_backend() {
    local result
    update_backend_pending=false
    # No tail limit: the first DbAdmin error may precede hundreds of later lines.
    # Include successful/staged startups too, since nonfatal issues matter as well.
    if update_journal_command backend-startup-logs "${update_backend_compose[@]}" \
        logs --no-color --timestamps --since "$update_started_at" back; then
        return 0
    else
        result=$?
    fi
    echo "Unable to collect complete backend startup logs: exit_code=$result; journal=$update_journal" >&2
    update_journal_event diagnostics-incomplete "$result" backend-startup-logs || \
        echo 'Unable to persist the diagnostic collection failure.' >&2
    return "$result"
}

update_stage() {
    update_journal_event completed
    update_phase=$1
    update_journal_event started
}

update_journal_finish() {
    local result=$1
    trap - EXIT
    if [[ "$update_backend_pending" == true ]]; then
        local collection_result=0
        update_journal_collect_backend || collection_result=$?
        if [[ "$collection_result" -ne 0 ]]; then
            [[ "$result" -ne 0 ]] || result=$collection_result
        fi
    fi
    if [[ "$result" -eq 0 ]]; then
        if ! update_journal_event completed; then
            echo 'Unable to append the update result to its journal.' >&2
            result=74
        fi
    else
        update_journal_event failed "$result" || echo 'Unable to append the update failure to its journal.' >&2
        echo "Update failed: stage=$update_phase exit_code=$result; journal=$update_journal" >&2
    fi
    exit "$result"
}
