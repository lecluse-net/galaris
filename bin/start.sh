#!/usr/bin/env bash
# Start only installed containers. Database initialization and recovery belong to make update.
set -euo pipefail
source bin/update-journal.sh
update_maintenance_lock
update_check_fence
compose=(docker compose "$@")
[[ ! -e artifacts/online/pending ]] || { echo 'Resume the interrupted handover with make update.' >&2; exit 2; }
[[ ! -d "$update_dbadmin_pending" ]] || { echo "Database update incomplete. Resume with make update." >&2; exit 2; }

refuse_start() {
    echo "$1. Check the deployment and update journal before starting." >&2
    exit 2
}

# Query the base model for retired containers as well. A failed query must
# never be treated as evidence that the project is new.
"${compose[@]}" config --services >/dev/null || exit 1
declare -A labels=()
for service in back frontend backend; do
    container=$("${compose[@]}" ps --all --quiet "$service") || exit 1
    [[ -n "$container" ]] || continue
    [[ "$container" != *$'\n'* ]] || refuse_start "Multiple installed containers for $service"
    metadata=$(docker inspect --format '{{index .Config.Labels "com.docker.compose.project.working_dir"}}|{{index .Config.Labels "com.docker.compose.oneoff"}}|{{index .Config.Labels "io.galaris.deployment"}}' "$container") || exit 1
    IFS='|' read -r origin oneoff label <<< "$metadata"
    [[ "$origin" -ef "$(pwd -P)" && "${oneoff,,}" == false ]] || refuse_start "Unverified installation for $service"
    labels[$service]=$label
done
if (( ${#labels[@]} == 0 )); then
    refuse_start "No installed application containers. Run make update to initialize a new site"
fi
if [[ "${labels[back]:-}" != rust-only-v1 || "${labels[frontend]:-}" != rust-only-v1 ||
      -n "${labels[backend]+present}" ]]; then
    refuse_start 'Incomplete, mixed or unsupported application deployment'
fi
[[ -s "$standalone_storage_file" && ! -L "$standalone_storage_file" ]] || refuse_start 'Missing standalone storage configuration'
compose+=(-f "$standalone_storage_file")
proxy=frontend
if [[ -d artifacts/online ]]; then
    compose+=(-f compose.online.yaml -f artifacts/online/compose.json)
    if [[ "${APP_ENV-prod}" != dev ]]; then proxy=edge; fi
fi
compose+=(-f compose.rust-only.yaml)
services=$("${compose[@]}" config --services) || exit 1
if grep -Fxq backend <<< "$services" || ! grep -Fxq back <<< "$services" || ! grep -Fxq frontend <<< "$services"; then
    refuse_start 'Invalid standalone service configuration'
fi
while IFS= read -r service; do
    containers=$("${compose[@]}" ps --all --quiet "$service") || exit 1
    found=false
    while IFS= read -r container; do
        [[ -n "$container" ]] || continue
        # Inspect specific labels and state without reading the container environment.
        state=$(docker inspect --format '{{.State.Status}}|{{.State.ExitCode}}|{{.State.OOMKilled}}|{{if .State.Health}}{{.State.Health.Status}}{{end}}|{{index .Config.Labels "com.docker.compose.oneoff"}}|{{index .Config.Labels "io.galaris.deployment"}}' "$container") || exit 1
        IFS='|' read -r status exit_code oom health oneoff deployment <<< "$state"
        [[ "${oneoff,,}" != true ]] || continue
        found=true
        case "$service" in
            backend|back|frontend)
                [[ "$deployment" == rust-only-v1 ]] || refuse_start "$service does not match the installed deployment"
                ;;
        esac
        if [[ "$service" == back ]]; then
            storage=$(docker inspect --format '{{range .Mounts}}{{if .RW}}{{println .Destination}}{{else}}{{println "ro:" .Destination}}{{end}}{{end}}' "$container") || exit 1
            if ! grep -Fxq /data/chat <<< "$storage" || ! grep -Fxq /data/files <<< "$storage" || ! grep -Fxq /data/memory <<< "$storage" ||
                ! grep -Fxq /data/skills <<< "$storage" || ! grep -Fxq /data/service-catalog <<< "$storage" ||
                ! grep -Fxq /data/runs <<< "$storage" ||
                ! grep -Fxq /data/thumbnails <<< "$storage" || ! grep -Fxq /data/plugins/catalog <<< "$storage"; then
                refuse_start "The Rust backend is missing its required storage mounts"
            fi
        fi
        [[ "$oom" != true ]] || refuse_start "$service was killed by an out-of-memory condition"
        case "$status" in
            running)
                [[ "$health" != unhealthy ]] || refuse_start "$service is unhealthy"
                ;;
            exited)
                # Docker stop can leave a signal exit code. Old health results
                # do not describe a stopped container. Initializers exit with 0.
                case "$exit_code" in
                    0|137|143) ;;
                    *) refuse_start "$service exited with an error" ;;
                esac
                ;;
            *) refuse_start "$service is not reusable ($status)" ;;
        esac
    done <<< "$containers"
    [[ "$found" == true ]] || refuse_start "$service has no existing container"
done <<< "$services"

echo '🐳 Starting existing containers without building...'
# Older Compose versions lack `start --wait`. These flags preserve existing
# containers and images while retaining dependency ordering and readiness checks.
if ! "${compose[@]}" up -d --no-build --no-recreate --pull never --wait --wait-timeout 300; then
    # Do not attempt a build if the daemon became unavailable during startup.
    docker info >/dev/null || exit 1
    refuse_start 'Existing containers did not become ready'
fi
if [[ -d artifacts/online && "${APP_ENV-prod}" == dev ]]; then
    source bin/online-update.sh
    online_require
    online_stack=("${compose[@]}")
    gateway=$(online_container edge)
    api=$(online_container back)
    if [[ $(online_role "$api") == standby ]]; then
        # A recreated development container can still answer HTTP while every
        # worker waits for the former container ID. Never take over a live rollout.
        owner=$(<"$control/owner")
        [[ "$owner" =~ ^[0-9a-f]{12}$ && "$owner" != "${api:0:12}" &&
           $(<"$control/drain") == none && ! -e "$pending" ]] ||
            refuse_start 'Cannot establish exclusive worker ownership'
        previous=$(docker ps -aq --no-trunc --filter "id=$owner")
        mounted=$(docker ps -aq --no-trunc --filter "volume=$(pwd -P)/$control")
        [[ -z "$previous" && "$mounted" == "$api" && $(docker exec "$api" printenv APP_ENV) == dev ]] ||
            refuse_start 'Ambiguous development worker ownership'
        online_finish_bootstrap
    fi
    online_proxy active || refuse_start 'The development API has no active worker through the frontend'
fi
"${compose[@]}" exec -T "$proxy" wget -q -O /dev/null http://127.0.0.1:8484/api/health/ready ||
    refuse_start 'The standalone API did not answer through the frontend'
