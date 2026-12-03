#!/usr/bin/env bash
# Real read-only agent calls on synthetic sources; no application lifespan or messages.
set -euo pipefail
cd "$(dirname "$0")/.."
umask 077
campaign="artifacts/document-rag-qualification/$(date -u +%Y%m%dT%H%M%SZ)-$$"
mkdir -p "$campaign"
status=0
docker compose exec -T backend bash -euc '
    umask 077
    scratch="${HOME:?}/.codex/tmp/assistant"
    mkdir -p -- "$scratch"
    report=$(mktemp "$scratch/galaris-document-rag.XXXXXX")
    trap '\''rm -f -- "$report"'\'' EXIT
    status=0
    TMPDIR="$scratch" python -m scripts.qualify_document_rag "$report" "$@" >&2 || status=$?
    cat -- "$report"
    exit "$status"
' bash "$@" > "$campaign/report.json" 2> "$campaign/run.log" || status=$?
if [[ ! -s "$campaign/report.json" ]]; then
    echo "Qualification report unavailable; inspect $campaign/run.log" >&2
    if [[ $status == 0 ]]; then status=1; fi
    exit "$status"
fi
echo "Document RAG qualification: $campaign/report.json"
exit "$status"
