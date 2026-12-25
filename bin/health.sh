#!/usr/bin/env bash
# Probe the published service from inside its container, including the proxy to Rust.
set -euo pipefail
source bin/maintenance-json.sh
ingress=$1
shift
if ! report=$(docker compose "$@" exec -T "$ingress" \
    wget -T 5 -t 1 -qO- http://127.0.0.1:8484/api/health/ready); then
    echo "Galaris is unavailable through $ingress. Check make log." >&2
    exit 1
fi

# Noncritical worker failures still return HTTP 200. Report the affected checks.
printf '%s\n' "$report" | maintenance_json -ser --arg ingress "$ingress" '
    if length != 1 or (.[0].checks.database.status | type) != "string"
    then error("Invalid readiness response") else .[0] end |
    [.checks | to_entries[] | select(.value.status != "ok") | .key] as $failed |
    "Galaris \(.status) via \($ingress) · PostgreSQL \(.checks.database.status) · \(.checks | length) checks"
        + (if .rollout then " · rollout \(.rollout)" else "" end) as $summary |
    if .status == "ready" and ($failed | length) == 0 then $summary
    else ($summary + (if ($failed | length) > 0 then "\nFailed checks: \($failed | join(", "))" else "" end)
        + "\n") | halt_error(1) end'
