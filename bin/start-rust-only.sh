#!/usr/bin/env bash
# Switch an installed source stack to the standalone Rust server. Keep the
# shared database contract so a normal make start can restore coexistence.
set -euo pipefail
cd "$(dirname "$0")/.."
source bin/update-journal.sh
update_journal_start

base=(docker compose "$@")
standalone=("${base[@]}" -f compose.rust-only.yaml)
preflight() {
    if [[ -e "$update_dbadmin_pending" || -L "$update_dbadmin_pending" ]]; then
        echo 'A database update did not finish. Retry make update with the intended images, or restore a verified pre-update backup.' >&2
        return 2
    fi
    "${standalone[@]}" config --quiet || return
    local installed files
    installed=$("${base[@]}" ps --all --quiet rust-backend) || return
    if [[ -z "$installed" ]]; then
        echo 'No installed Rust companion. Prepare the installation with make start first.' >&2
        return 2
    fi
    files=$(docker inspect --format '{{index .Config.Labels "com.docker.compose.project.config_files"}}' "$installed") || return
    if [[ ",$files," == *'/compose.release.yaml,'* ]]; then
        echo 'A qualified release cannot be switched to local source images. Use a separate source installation.' >&2
        return 2
    fi
}
update_journal_command rust-only-preflight preflight
update_stage build
update_journal_command rust-only-build "${standalone[@]}" build rust-backend frontend

# Preparation uses the installed backend image with its entrypoint replaced.
# No API or scheduler is started by these disposable containers. Derive the
# operator's real mount paths before removing backend from the Compose model.
update_stage storage-mounts
update_journal_command storage-compose update_storage_overlay "$@"
set -- "$@" -f "$update_storage_file"
standalone=(docker compose "$@" -f compose.rust-only.yaml)
validate_target() {
    # Never persist the rendered configuration or print its credentials.
    {
        printf '['
        docker compose "$@" config --format json || return
        printf ','
        "${standalone[@]}" config --format json || return
        printf ']'
    } |
        "${base[@]}" run --rm --no-deps -T --pull never --entrypoint python backend -c '
import json, sys
from scripts.release_qualification import validate_backend_environment

installed, config = json.load(sys.stdin)
validate_backend_environment(installed)
services = config["services"]
if "backend" in services or services["rust-backend"].get("command") != []:
    raise ValueError("Expected the standalone Rust server and no Python API")
for service in ("rust-backend", "frontend"):
    if services[service]["labels"]["io.galaris.deployment"] != "rust-only-v1":
        raise ValueError("Standalone deployment label missing")
services["backend"] = installed["services"]["backend"]
validate_backend_environment(config)
env = services["rust-backend"]["environment"]
if env["APP_ENV"] != "dev" and len(env["ENCRYPTION_MASTER_KEY"].strip()) < 32:
    raise ValueError("ENCRYPTION_MASTER_KEY must contain at least 32 characters")
'
}
update_stage database-target
update_journal_command compose-database-target validate_target "$@"
update_stage data-volume
update_journal_command initialize-data-volume bash bin/init-data-volume.sh "$@"

# The common fence stops all application traffic, synchronizes with native
# DbAdmin and removes the three stopped app containers without deleting volumes.
# A failed convergence keeps the fence, logs and stopped containers for recovery.
update_converge_coexistence "$@"
update_stage readiness
# Collect logs using the base service names even on a failed Compose start.
update_journal_watch_backend "$@"
update_journal_command rust-only-readiness "${standalone[@]}" up -d \
    --no-build --no-recreate --pull never --wait --wait-timeout 300
update_journal_command rust-only-proxy "${standalone[@]}" exec -T frontend \
    wget -q -O /dev/null http://127.0.0.1:8484/api/health/ready
update_journal_collect_backend

refresh_documentation() {
    local expected
    expected=$("${standalone[@]}" run --rm --no-deps -T --pull never \
        --volume "$PWD/docs:/prepared/docs:ro" \
        --volume "$PWD/project/decisions:/prepared/project/decisions:ro" \
        --volume "$PWD/project/plans:/prepared/project/plans:ro" \
        rust-backend documentation revision --root /prepared) || return
    if [[ ! "$expected" =~ ^[0-9a-f]{64}$ ]]; then
        echo 'Could not determine the prepared documentation revision.' >&2
        return 1
    fi
    "${standalone[@]}" exec -T rust-backend galaris-backend documentation refresh --expected-revision "$expected"
}
update_stage documentation
update_journal_command documentation-refresh refresh_documentation
