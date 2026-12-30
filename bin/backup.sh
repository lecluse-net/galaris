#!/usr/bin/env bash
# File policy shared by offline callers. Each exclusion names an entry at
# the data root, leaving identically named entries deeper in the tree intact.
select_backup_data() {
    case ${GALARIS_BACKUP_INCLUDE_FILES:-0} in
        0) full=false; scope=(--exclude files) ;;
        1) full=true; scope=(--include-files 1) ;;
        *) echo 'INCLUDE_FILES must be 0 or 1.' >&2; return 2 ;;
    esac
}

confirm_restore() {
    local target answer
    [[ ${GALARIS_BACKUP_REPLACE:-0} != 1 ]] || return 0
    target='database and data except the files directory'
    if "$full"; then target='database and all data including the files directory'; fi
    printf 'Replace the current %s from %s? [y/N] ' "$target" "$1" >&2
    if [[ ! -t 0 ]] || ! read -r answer || [[ ! "$answer" =~ ^([Yy]|[Yy][Ee][Ss])$ ]]; then
        echo 'Restore cancelled. Use REPLACE=1 for unattended replacement.' >&2
        return 2
    fi
}

# Direct CLI for an already offline instance. The caller supplies its data
# and configuration paths and the same database environment as the server.
if [[ ${BASH_SOURCE[0]} == "$0" ]]; then
    set -euo pipefail
    operation=${1:?save or restore is required}
    archive=${2:?archive path is required}
    shift 2
    select_backup_data
    source "$(dirname "${BASH_SOURCE[0]}")/update-journal.sh"
    umask 077
    update_maintenance_lock "$operation"
    mkdir -p artifacts/restore-state
    set -- "$@" --state "$PWD/artifacts/restore-state"
    case "$operation" in
        save) ;;
        restore)
            if [[ -f artifacts/restore-state/pending ]]; then
                exec galaris-backend backup recover "$archive" "$@"
            fi
            galaris-backend backup verify "$archive" "$@" "${scope[@]}"
            confirm_restore "$archive" ;;
        *) echo 'Expected save or restore.' >&2; exit 2 ;;
    esac
    exec galaris-backend backup "$operation" "$archive" "$@" "${scope[@]}"
fi
