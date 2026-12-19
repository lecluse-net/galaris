#!/usr/bin/env bash
# Offline maintenance against the installed backend and its real data mount.
set -euo pipefail
cd "$(dirname "$0")/.."
operation=${1:?save or restore is required}
shift
[[ "$operation" == save || "$operation" == restore ]] || exit 2
scope=()
case ${GALARIS_BACKUP_INCLUDE_FILES:-0} in
    0) ;;
    1) scope=(--include-files 1) ;;
    *) echo 'INCLUDE_FILES must be 0 or 1.' >&2; exit 2 ;;
esac
source bin/update-journal.sh
update_journal_start "$operation"
mkdir -p -m 700 artifacts/restore-state
recover=false
if [[ -f artifacts/restore-state/pending ]]; then
    recover=true
    scope=()
fi
update_stage backup-preflight
umask 077
[[ ! -L artifacts/backups ]] || { echo 'Refusing a symlinked backup directory.' >&2; exit 2; }
mkdir -p artifacts/backups
archive=${GALARIS_BACKUP_ARCHIVE:-}
if [[ "$operation" == save ]]; then
    archive=${archive:-artifacts/backups/galaris-$(date -u +%Y%m%dT%H%M%SZ)-$$.tar.gz}
    [[ ! -e "$archive" && ! -L "$archive" ]] || { echo 'Backup already exists.' >&2; exit 2; }
    mkdir -p -- "$(dirname "$archive")"
else
    [[ -n "$archive" && -f "$archive" && ! -L "$archive" ]] || { echo 'Use make restore FILE=<archive> or make restore <archive>.' >&2; exit 2; }
fi
archive=$(realpath -m -- "$archive")
archive_directory=$(dirname "$archive")
archive_name=$(basename "$archive")
resume_options=()
environment_file=$(mktemp "${TMPDIR:-/tmp}/galaris-backup-env.XXXXXX.json")
trap 'result=$?; rm -f -- "$environment_file" || true; update_journal_finish "$result"' EXIT
backend=$(docker compose "$@" ps --all --quiet backend)
if [[ -n "$backend" ]]; then
    echo 'Backup requires a standalone installation. Use the installed version for other layouts.' >&2
    exit 2
fi
source bin/backup-standalone.sh
standalone_backup "$@"
data_source=$(realpath -m -- "$data_source")
[[ "$data_source" != *$'\n'* ]] || { echo "Unsupported newline in data mount path." >&2; exit 2; }
case "$archive/" in "$data_source/"*) echo "Store backups outside the data directory." >&2; exit 2 ;; esac
configured=$("${compose[@]}" config --services)
configured_lines=$'\n'"$configured"$'\n'
running=$("${compose[@]}" ps --status running --services)
services=()
while IFS= read -r service; do
    if [[ -n "$service" && "$service" != postgres && "$configured_lines" == *$'\n'"$service"$'\n'* ]]; then
        services+=("$service")
    fi
done <<< "$running"
stopped=false
finish() {
    local result=$1 resume_result=0 failed_phase=$update_phase
    trap - EXIT
    # A restoration deliberately remains offline for version/rsync coordination.
    # A failed restore also remains offline so no writer races recovery.
    if [[ "$operation" == save && "$stopped" == true && ${#services[@]} -gt 0 && "${GALARIS_BACKUP_KEEP_STOPPED:-}" != 1 ]]; then
        if [[ "$result" -ne 0 ]]; then
            update_journal_event failed "$result" || echo 'Unable to persist the original backup failure.' >&2
        fi
        update_stage backup-resume || { [[ "$result" -ne 0 ]] || result=74; }
        update_journal_command backup-resume "${compose[@]}" up -d --no-build --no-recreate \
            --pull never --wait --wait-timeout 300 "${resume_options[@]}" "${services[@]}" || resume_result=$?
        if [[ "$resume_result" -ne 0 ]]; then
            echo "Backup service recovery failed: exit_code=$resume_result" >&2
            [[ "$result" -ne 0 ]] || result=$resume_result
        fi
        if [[ "$1" -ne 0 ]]; then update_phase=$failed_phase; fi
    fi
    rm -f -- "$environment_file" || { [[ "$result" -ne 0 ]] || result=74; }
    update_journal_finish "$result"
}
trap 'finish "$?"' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
if "$recover"; then
    (( ${#services[@]} == 0 )) || { echo 'Stop application services before recovery.' >&2; exit 2; }
    update_stage restore-recovery
    update_journal_command backup-recover "${helper[@]}" recover "/backup/$archive_name"
    echo 'Recovery finished. Services remain stopped. No new import was attempted.'
    exit 0
fi
if [[ "$operation" == restore ]]; then
    # Validate checksums, paths and encryption key before downtime.
    update_journal_command backup-verify "${helper[@]}" verify "/backup/$archive_name" "${scope[@]}"
    if [[ ${GALARIS_BACKUP_REPLACE:-0} != 1 ]]; then
        target='database and /data except /data/files'
        if (( ${#scope[@]} )); then target='database and all /data including /data/files'; fi
        printf 'Replace the current %s from %s? [y/N] ' "$target" "$archive_name" >&2
        if [[ ! -t 0 ]] || ! read -r answer || [[ ! "$answer" =~ ^([Yy]|[Yy][Ee][Ss])$ ]]; then
            echo 'Restore cancelled. Use REPLACE=1 for unattended replacement.' >&2
            exit 2
        fi
    fi
fi
update_stage backup-quiescence
if (( ${#services[@]} )); then
    stopped=true
    update_journal_command backup-stop "${compose[@]}" stop "${services[@]}"
fi
update_stage "backup-$operation"
update_journal_command "backup-$operation" "${helper[@]}" "$operation" "/backup/$archive_name" "${scope[@]}"
if [[ "$operation" == save ]]; then
    echo "Backup archive: $archive"
    if [[ "${GALARIS_BACKUP_KEEP_STOPPED:-}" == 1 ]]; then
        echo 'Application services remain stopped.'
    fi
else
    if (( ${#scope[@]} )); then
        echo 'Database and data including /data/files restored. Services remain stopped.'
    else
        echo 'Database and data restored. /data/files was left intact.'
        echo 'Services remain stopped: coordinate the separate rsync copy and the application version before starting.'
    fi
fi
