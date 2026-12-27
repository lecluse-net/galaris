#!/usr/bin/env bash
# Occasional operations on installed services. Never create or restart a container.
set -euo pipefail
cd "$(dirname "$0")/.."

usage() {
    echo 'Usage: bash bin/maintenance.sh <command> [options]
  rebuild-source-memory       Refresh Agent and Goal projections
  rebuild-memory-index        Queue semantic index rebuilds
  rebuild-memory-links        Reconcile derived memory links
  rebuild-messenger-contacts  Replay contact memories from Messenger
  status-executor             Check the SSH executor
  backup-executor             Archive SSH homes, keys and registry in backups/'
}

command=${1:-}
case "$command" in
    ''|-h|--help) usage; exit 0 ;;
    rebuild-source-memory|rebuild-memory-index|rebuild-memory-links) ;;
    rebuild-messenger-contacts|status-executor|backup-executor) [[ $# == 1 ]] || { usage >&2; exit 2; } ;;
    *) usage >&2; exit 2 ;;
esac
shift
[[ -f .env ]] || { echo 'No installation configured. Run make install first.' >&2; exit 2; }
compose=(docker compose -f compose.yaml)
if [[ "$command" == *-executor ]]; then compose+=(-f compose.ssh.yaml --profile ssh); fi
case "$command" in
    rebuild-messenger-contacts)
        "${compose[@]}" exec -T back galaris-backend "$command" ;;
    rebuild-*)
        "${compose[@]}" exec -T back galaris-backend memory "$command" "$@" ;;
    status-executor)
        "${compose[@]}" ps ssh-executor
        "${compose[@]}" exec -T ssh-executor python3 /opt/galaris-executor/executord.py healthcheck ;;
    backup-executor)
        umask 077
        mkdir -p backups
        archive="backups/executor-$(date +%Y%m%d-%H%M%S)-$$.tar.gz"
        set -C
        exec 3>"$archive.partial"
        trap 'rm -f -- "$archive.partial"' EXIT
        "${compose[@]}" exec -T ssh-executor tar -czf - /data/ssh-executor >&3
        exec 3>&-
        test -s "$archive.partial"
        mv -T -- "$archive.partial" "$archive"
        echo "Executor backup written to $archive" ;;
esac
