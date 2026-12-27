#!/usr/bin/env bash
source bin/maintenance-json.sh
# Sourced under the existing host maintenance lock. The edge selects a
# concrete container. Vite keeps the public port for development hot reload.
online=artifacts/online
control=$online/control
edge=$online/edge
pending=$online/pending
online_overlay=$online/compose.json

online_fail() { echo "Online update: $*" >&2; return 2; }

online_write() {
    [[ ! -L "$1" && ! -L "$1.new" ]] || { online_fail 'Unsafe state file.'; return; }
    printf '%s\n' "$2" >"$1.new" && chmod 644 "$1.new" && mv -fT "$1.new" "$1"
}

online_model() {
    # Never persist or print resolved configuration (it includes secrets).
    local image=$1
    [[ "$image" =~ ^sha256:[0-9a-f]{64}$ ]] || return 2
    "${standalone[@]}" config --format json | maintenance_json -Sce --arg image "$image" --arg env "${APP_ENV-prod}" '
        .services.frontend as $front |
        ($front.ports // []) as $ports |
        .networks as $networks |
        # A development reverse proxy can reach the single Vite container
        # by name on an external Docker network without a published port.
        ($env=="dev" and ($ports|length)==0 and
            any(($front.networks // {} | keys)[]; $networks[.].external == true)) as $private |
        if (($private or ($ports|length)>0) and all($ports[]; .target == 8484 and .protocol == "tcp")
            and ((.services["back"].ports // [])|length) == 0
            and .services["back"].hostname == null
            and .services["back"].environment.HOSTNAME == null
            and .services["back"].environment.GALARIS_ROLLOUT == null
            and .services["back"].container_name == null)
        then {services: {edge: {image:$image,pull_policy:"never"}}} |
            if $private then .services.frontend=(
                ($front | {container_name} | with_entries(select(.value != null))) +
                {environment:{GALARIS_ROLLOUT:"1"}})
            elif $env=="dev" then .services.frontend={ports:$ports, environment:{GALARIS_ROLLOUT:"1"}}
            else .services.edge.ports=$ports end
        else error("Expected only the frontend to publish port 8484 and an automatically named Rust container") end'
}

# Hash the non-application configuration. Only the digest is stored on disk.
online_settings() {
    local installed_api=${1:-} recorded=${2:-} config settings legacy
    # The long-lived Vite container keeps the dependencies installed at build time.
    local dependencies=''
    if [[ "${APP_ENV-prod}" == dev && ( -f front/package.json || -f front/package-lock.json ) ]]; then
        dependencies=$(sha256sum front/package.json front/package-lock.json) || return
    fi
    # The DbAdmin synchronization timeout does not affect a running server.
    config=$("${standalone[@]}" config --format json |
        maintenance_json -Sce --arg dependencies "$dependencies" '
            del(.services.frontend.image, .services["back"].image,
                .services["back"].environment.DBADMIN_COMMAND_TIMEOUT_SECONDS) |
            walk(if type == "object" then del(.build) else . end) |
            if $dependencies != "" then .viteDependencies=$dependencies else . end') || return
    settings=$(printf '%s\n' "$config" | sha256sum | cut -d ' ' -f1) || return
    if [[ -n "$installed_api" && "$settings" != "$recorded" ]]; then
        # Reconstruct the old digest with only the installed timeout restored.
        # Use the same Compose snapshot for both comparisons.
        legacy=$({
            printf '%s\n' "$config"
            docker inspect --format '{{json .Config.Env}}' "$installed_api"
        } | maintenance_json -Ssce '
            (.[1][] | select(startswith("DBADMIN_COMMAND_TIMEOUT_SECONDS="))) as $entry |
            .[0] | .services["back"].environment.DBADMIN_COMMAND_TIMEOUT_SECONDS =
                ($entry | ltrimstr("DBADMIN_COMMAND_TIMEOUT_SECONDS="))' |
            sha256sum | cut -d ' ' -f1) || return
        [[ "$legacy" == "$recorded" ]] ||
            { online_fail 'Runtime configuration changed. Schedule make stop followed by make update.'; return; }
    fi
    printf '%s\n' "$settings"
}

online_compose() {
    # Keep the canonical runtime overlay last for backup provenance validation.
    online_stack=("${standalone[@]:0:${#standalone[@]}-2}" -f compose.online.yaml -f "$online_overlay" -f compose.rust-only.yaml)
}

online_image() {
    local ref
    ref=$("${standalone[@]}" config --format json | maintenance_json -er --arg name "$1" '.services[$name].image // (.name+"-"+$name)') || return
    docker image inspect --format '{{.Id}}' "$ref"
}

online_container() {
    local id
    id=$("${online_stack[@]}" ps -q "$1") || return
    [[ "$id" =~ ^[0-9a-f]{64}$ ]] || { online_fail "Expected one running $1"; return; }
    printf '%s\n' "$id"
}

online_role() {
    docker exec "$1" curl -fsS --max-time 4 http://127.0.0.1:8000/api/health/ready |
        maintenance_json -er 'select(.status=="ready") | .rollout // empty'
}

online_wait() {
    local id=$1 role=$2 limit=$3 start=$SECONDS actual
    until actual=$(online_role "$id") && [[ "$actual" == "$role" ]]; do
        if (( SECONDS - start >= limit )); then
            echo "Timed out waiting for $role (last state: ${actual:-unavailable})." >&2
            docker logs --tail 60 "$id" || echo 'Cannot collect candidate logs.' >&2
            return 1
        fi
        sleep 1
    done
}

online_proxy() {
    local ingress=$gateway
    if [[ "${APP_ENV-prod}" == dev ]]; then ingress=$(online_container frontend) || return; fi
    docker exec "$ingress" wget -T 4 -t 1 -qO- http://127.0.0.1:8484/api/health/ready |
        maintenance_json -e --arg role "$1" '.status=="ready" and .rollout==$role' >/dev/null
}

online_configuration() {
    local backend=$1 root=$2 previous=$3
    [[ "$backend" =~ ^[a-zA-Z0-9_.-]+$ && "$root" =~ ^[a-zA-Z0-9_-]+$ && "$previous" =~ ^[a-zA-Z0-9_-]+$ ]] || return 2
    # Reuse the production frontend proxy, CSP, upload and stream policies.
    # A previous lazy-loaded asset remains available while tabs update.
    printf 'worker_processes auto;\npid /var/run/nginx.pid;\nevents {}\nhttp {\ninclude /etc/nginx/mime.types;\n'
    sed -e "s/set \\\$api_backend back:8000;/set \\\$api_backend $backend:8000;/" \
        -e "s|root /usr/share/nginx/html;|root /run/galaris-edge/$root;|" \
        -e "/^    location \\/ {$/i\\    location ^~ /assets/ { root /run/galaris-edge; try_files /$root\\\$uri /$previous\\\$uri =404; }" \
        "$edge/$root.proxy" || return
    printf 'server { listen 127.0.0.1:8485; return 200 "%s"; }\n' "$backend"
    printf 'server { listen 8000; resolver 127.0.0.11 valid=1s ipv6=off; location / { return 404; }\n'
    printf 'location = /api/browser/network/authorize { set $api %s:8000; proxy_set_header Host backend; proxy_pass http://$api; proxy_next_upstream off; } }\n}\n' "$backend"
}

online_assets() {
    local id=$1 root=${1:0:12}
    [[ "$id" =~ ^[0-9a-f]{64}$ ]] || return 2
    if [[ ! -d "$edge/$root" ]]; then
        [[ ! -e "$edge/$root.incoming" ]] || { online_fail 'Incomplete asset copy.'; return; }
        docker cp "$id:/usr/share/nginx/html" "$edge/$root.incoming" || return
        [[ -s "$edge/$root.incoming/index.html" && -z "$(find "$edge/$root.incoming" -type l -print -quit)" ]] || return 2
        chmod -R a+rX "$edge/$root.incoming" || return
        mv -T "$edge/$root.incoming" "$edge/$root" || return
    fi
    docker exec "$id" cat /etc/nginx/conf.d/default.conf > "$edge/$root.proxy" || return
    grep -Fq 'set $api_backend back:8000;' "$edge/$root.proxy" &&
        grep -Fq 'root /usr/share/nginx/html;' "$edge/$root.proxy" ||
        online_fail 'The candidate proxy does not support a pinned upstream and asset directory.'
}

online_route() {
    local api=$1 front=$2 previous=$3 expected=$4 name attempt
    name=$(docker inspect --format '{{.Name}}' "$api") || return
    if [[ "${APP_ENV-prod}" == dev ]]; then
        online_initial_configuration "${name#/}" > "$edge/proposed" || return
    else
        online_assets "$front" || return
        online_configuration "${name#/}" "${front:0:12}" "${previous:0:12}" > "$edge/proposed" || return
    fi
    chmod 644 "$edge/proposed" || return
    docker exec "$gateway" nginx -t -c /run/galaris-edge/proposed || return
    mv -fT "$edge/proposed" "$edge/nginx.conf" || return
    docker exec "$gateway" nginx -s reload -c /run/galaris-edge/nginx.conf || return
    for attempt in {1..20}; do
        if [[ $(docker exec "$gateway" wget -T 4 -t 1 -qO- http://127.0.0.1:8485/) == "${name#/}" ]] &&
            online_proxy "$expected" && docker exec "$gateway" wget -T 4 -t 1 -qO /dev/null http://127.0.0.1:8484/; then return 0; fi
        sleep 0.25
    done
    online_fail 'The edge did not confirm the intended generation.'
}

online_initial_configuration() {
    online_configuration "$1" initial initial | sed 's|/run/galaris-edge/initial|/usr/share/nginx/html|g'
}

online_bootstrap() {
    local image model settings
    if [[ "${APP_ENV-prod}" == dev ]]; then
        docker build --quiet --target edge-stage -t "${APP_NAME:-galaris}-edge" front || return
        image=$(docker image inspect --format '{{.Id}}' "${APP_NAME:-galaris}-edge") || return
    else
        image=$(online_image frontend) || return
    fi
    model=$(online_model "$image") || return
    settings=$(online_settings) || return
    mkdir -p "$edge" "$control" || return
    chmod 755 "$edge" "$control" || return
    online_write "$online_overlay" "$model" || return
    online_write "$online/settings" "$settings" || return
    online_write "$control/owner" bootstrap || return
    online_write "$control/drain" none || return
    # Initial routing is used only while exactly one instance exists.
    docker run --rm --pull never --network none --entrypoint cat "$image" /etc/nginx/conf.d/default.conf >"$edge/initial.proxy" || return
    online_initial_configuration back > "$edge/nginx.conf" || return
    chmod 644 "$edge/nginx.conf" || return
    online_compose
    "${online_stack[@]}" config --quiet
}

online_finish_bootstrap() {
    local gateway old_api old_front
    gateway=$(online_container edge) || return
    old_api=$(online_container back) || return
    old_front=$(online_container frontend) || return
    online_write "$control/owner" "${old_api:0:12}" || return
    online_wait "$old_api" active 60 || return
    online_route "$old_api" "$old_front" "$old_front" active
}

online_require() {
    if [[ -L "$online" || -L "$edge" || -L "$control" || -L "$pending" || -L "$online_overlay" ]]; then
        online_fail 'Refusing a symlinked rollout directory or record.'
        return
    fi
}

# Inspect actual project containers, including services missing from the target
# Compose files. An incomplete live deployment must never imply an outage.
online_running() {
    local -a inventory=(docker compose "$@")
    if [[ -s "$online_overlay" ]]; then inventory+=(-f compose.online.yaml -f "$online_overlay"); fi
    "${inventory[@]}" ps --all --no-trunc --format json |
        maintenance_json -ser '[.[] | if type == "array" then .[] else . end] as $inventory |
            [$inventory[] |
            select(.Service == "frontend" or .Service == "back" or .Service == "rust-backend" or
                   .Service == "backend" or .Service == "edge")] |
            if ($inventory | length) == 0 then "new"
            elif any(.Service=="backend") then
                [$inventory[] | select(.Service=="backend" or .Service=="frontend" or
                    .Service=="ssh-executor" or .Service=="code-executor" or .Service=="browser-executor")
                    | select(.State!="exited") | "\(.Service)=\(.State // "unknown")"] as $blocking |
                if any(.Service=="back" or .Service=="rust-backend" or .Service=="edge") then
                    error("Mixed server installations")
                elif ($blocking | length) > 0 then
                    ("Python to Rust migration requires downtime. Services not stopped: \($blocking | join(", ")).\n" +
                     "Verify your database, data files and keys are backed up. Finish active work.\n" +
                     "Run make stop, keep the stopped containers, then run make update.\n") | halt_error(2)
                elif length==2 and (map(.Service) | sort)==["backend","frontend"] then
                    map(select(.Service=="backend"))[0].ID |
                    if test("^[a-f0-9]{64}$") then "python " + . else error("Invalid Python container identity") end
                else error("Expected one stopped Python backend and frontend") end
            elif any(.Service=="rust-backend") then
                if any(.Service=="back" or .Service=="backend") then error("Mixed server installations")
                elif all(.State == "exited" or .State == "created") then
                    map(select(.Service=="rust-backend")) |
                    if length==1 and (.[0].ID | test("^[a-f0-9]{64}$")) then "stopped " + .[0].ID
                    else error("Expected one stopped previous server") end
                else error("Stop the previous deployment before renaming rust-backend to back") end
            elif (any(.Service=="back")|not) then error("Missing installed Rust container")
            elif all(.State == "exited" or .State == "created") then "stopped"
            else "running" end'
}

online_require_stopped() {
    local state expected=stopped
    state=$(online_running "$@") || return
    if [[ "${python_upgrade:-false}" == true ]]; then expected=python; fi
    [[ "$state" == "$expected${previous_server:+ $previous_server}" ]] ||
        online_fail 'Application traffic resumed or the installation changed. Refusing offline convergence.'
}

online_before_update() {
    # Base Compose commands deliberately omit the gateway until validation.
    export COMPOSE_REMOVE_ORPHANS=0
    update_stage online-preflight
    update_journal_command online-requirements online_require || return
    application_state=$(update_journal_command application-state online_running "$@") || {
        local status=$?
        echo "$application_state" >&2
        return "$status"
    }
    application_state=${application_state##*$'\n'}
    previous_server=
    python_upgrade=false
    if [[ "$application_state" == new && -z "${VERSION:-}${RELEASE_DIR:-}" && ! -e "$online" && ! -L "$online" ]]; then
        return 0
    fi
    if [[ "$application_state" =~ ^(stopped|python)\ ([a-f0-9]{64})$ ]]; then
        previous_server=${BASH_REMATCH[2]}
        if [[ "${BASH_REMATCH[1]}" == python ]]; then python_upgrade=true; fi
        application_state=stopped
        if [[ -e "$pending" || -n "${RELEASE_DIR:-}" ]]; then
            online_fail 'The previous server requires an offline source update without a pending handover.'
            return
        fi
    fi
    [[ "$application_state" == stopped || "$application_state" == running ]] || {
        online_fail 'Cannot determine the application state. No containers will be stopped.'
        return
    }
    # Only the managed Compose service may trigger a physical cluster upgrade.
    embedded_postgres_upgrade=false
    if [[ " $* " == *" -f compose.postgres.yaml "* ]]; then
        local target
        target=$(docker compose "$@" config --format json | maintenance_json -r '.services.postgres.image // empty') || return
        if [[ "$target" == pgvector/pgvector:pg19@sha256:982950097fbc56a7e66f3e2a064d767c7421bd58cf879d9ea1e4be403e2bb837 ]]; then
            update_journal_command postgres-preflight bash bin/upgrade-postgres.sh "$application_state" "$@" || return
            embedded_postgres_upgrade=true
        fi
    fi
    if [[ "$application_state" == stopped && ! -e "$pending" ]]; then return 0; fi
    if [[ ! -s "$online_overlay" || -d "$update_dbadmin_pending" ]]; then
        online_fail 'An offline installation step is required. Schedule make stop followed by make update.'
        return
    fi
    if [[ -e "$pending" ]]; then
        application_state=running
        local -a standalone=(docker compose "$@" -f "$standalone_storage_file" -f compose.rust-only.yaml)
        online_compose
        update_journal_command resume-handover online_resume || return
    fi
}

online_install() {
    update_stage online-install
    update_journal_command prepare-edge online_bootstrap || return
    online_compose
    standalone=("${online_stack[@]}")
}

online_compatible() {
    local service id
    if [[ -n "${RELEASE_DIR:-}" ]]; then
        for service in browser-executor ssh-executor code-executor; do
            id=$("${online_stack[@]}" ps -q "$service") || return
            [[ -z "$id" ]] && continue
            [[ $(docker inspect --format '{{.Image}}' "$id") == "$(online_image "$service")" ]] ||
                { online_fail "Release changes $service. Schedule make stop followed by make update."; return; }
        done
    fi
    "${online_stack[@]}" run --rm --no-deps -T --pull never back dbadmin verify-online
}

online_extra() {
    local ids
    ids=$("${online_stack[@]}" ps --all -q "$1") || return
    grep -Fxq "$2" <<< "$ids" || { online_fail "Missing original $1"; return; }
    local remaining=${ids//"$2"/}
    remaining=${remaining//$'\n'/}
    [[ -z "$remaining" || "$remaining" =~ ^[0-9a-f]{64}$ ]] ||
        { online_fail "Unexpected number of $1 containers"; return; }
    printf '%s' "$remaining"
}

online_wait_frontend() {
    local id=$1 limit=$2 start=$SECONDS diagnostic state
    # Docker starts both containers concurrently. API readiness says nothing
    # about when nginx starts accepting connections in its own container.
    until diagnostic=$(docker exec "$id" wget -T 5 -t 1 -qO /dev/null http://127.0.0.1:8484/ 2>&1); do
        state=$(docker inspect --format '{{.State.Status}}' "$id") || return
        if [[ "$state" != running && "$state" != restarting ]] || (( SECONDS - start >= limit )); then
            printf 'Frontend readiness failed on port 8484 (state=%s): %s\n' "$state" "$diagnostic" >&2
            docker logs --tail 60 "$id" || echo 'Cannot collect frontend logs.' >&2
            return 1
        fi
        if (( SECONDS == start )); then echo 'Waiting for frontend to listen on port 8484...'; fi
        sleep 1
    done
}

online_warm() {
    # Compare real mounts and environment before the candidate can write.
    local -a candidates=(--scale back=2 back)
    if [[ "${APP_ENV-prod}" != dev ]]; then candidates=(--scale back=2 --scale frontend=2 back frontend); fi
    "${online_stack[@]}" up --no-start --no-deps --no-build --pull never --no-recreate "${candidates[@]}" || return
    new_api=$(online_extra back "$old_api") || return
    new_front=$old_front
    if [[ "${APP_ENV-prod}" != dev ]]; then new_front=$(online_extra frontend "$old_front") || return; fi
    [[ -n "$new_api" && -n "$new_front" ]] || { online_fail 'Missing candidate containers'; return; }
    [[ $(docker inspect --format '{{.Image}}' "$new_api") == "$api_image" &&
       $(docker inspect --format '{{.Image}}' "$new_front") == "$front_image" ]] ||
        { online_fail 'Unexpected candidate image'; return; }
    docker inspect "$old_api" "$new_api" | maintenance_json -e '
        map({env:(.Config.Env | map(select(startswith("DBADMIN_COMMAND_TIMEOUT_SECONDS=") | not)) | sort),
             user:.Config.User, groups:.HostConfig.GroupAdd,
             mounts:([.Mounts[]|{Source,Destination,RW}]|sort_by(.Destination)),
             subpaths:([.HostConfig.Mounts[]?|{Target,VolumeOptions}]|sort_by(.Target)),
             hosts:.HostConfig.ExtraHosts, networks:(.NetworkSettings.Networks|keys)}) |
        length==2 and .[0]==.[1]' >/dev/null ||
        { online_fail 'Runtime configuration or storage changed. Schedule make stop followed by make update.'; return; }
    if [[ "$new_front" == "$old_front" ]]; then docker start "$new_api" || return
    else docker start "$new_api" "$new_front" || return; fi
    online_wait "$new_api" standby 90 || return
    online_wait_frontend "$new_front" 90 || return
    if [[ "$new_front" != "$old_front" ]]; then online_assets "$new_front" || return; fi
    local name
    name=$(docker inspect --format '{{.Name}}' "$new_api") || return
    docker exec "$gateway" wget -T 5 -t 1 -qO- --header 'Host: 127.0.0.1:8484' "http://${name#/}:8000/api/health/ready" |
        maintenance_json -e '.rollout=="standby" and .status=="ready"' >/dev/null
}

online_prune() {
    local path prefix
    for path in "$edge"/*; do
        prefix=${path##*/}
        prefix=${prefix%%.*}
        [[ "$prefix" =~ ^[0-9a-f]{12}$ && "$prefix" != "$1" && "$prefix" != "$2" ]] || continue
        case "$path" in
            "$edge/$prefix"|"$edge/$prefix.proxy"|"$edge/$prefix.incoming") rm -rf -- "$path" || return ;;
        esac
    done
}

online_discard() {
    local api front
    api=$(online_extra back "$old_api") || return
    front=$(online_extra frontend "$old_front") || return
    if [[ -n "$api" ]]; then docker rm -f "$api" || return; fi
    if [[ -n "$front" ]]; then
        if grep -q '^prepare ' "$pending"; then
            # A refused warm-up never exposed this asset tree.
            local prefix=${front:0:12}
            rm -rf -- "$edge/$prefix" "$edge/$prefix.proxy" "$edge/$prefix.incoming" || return
        fi
        docker rm -f "$front" || return
    fi
    rm -f -- "$pending"
}

# The owner may still be acknowledging the drain or finishing jobs and
# calls. Check that the candidate still serves traffic throughout the wait.
online_drain() {
    local id=$1 state previous= result
    while :; do
        state=$(online_role "$id") || {
            result=$?
            echo 'Online update: could not read the previous server drain state.' >&2
            docker logs --tail 60 "$id" || echo 'Cannot collect previous server logs.' >&2
            return "$result"
        }
        if [[ "$state" == drained ]]; then return 0; fi
        if [[ "$state" != "$previous" ]]; then
            echo "Online update: waiting for the previous server to drain (state=$state)."
            previous=$state
        fi
        online_proxy standby || return
        sleep 1 || return
    done
}

online_idle() {
    local role=$1 busy waiting=false
    # A retired nginx worker may still be buffering a request for the old
    # server. Report that separately from a failed Docker command.
    while :; do
        busy=$(docker exec "$gateway" sh -ec '
            for p in /proc/[0-9]*/cmdline; do
                if [ -r "$p" ] && grep -q "[n]ginx: worker process is shutting down" "$p"; then
                    echo busy
                    break
                fi
            done') || return
        [[ -n "$busy" ]] || return 0
        if [[ "$waiting" == false ]]; then
            echo 'Online update: waiting for existing connections on the previous route to finish.'
            waiting=true
        fi
        online_proxy "$role" || return
        sleep 1 || return
    done
}

online_rollback() {
    online_write "$pending" "rollback $old_api $old_front $new_api $new_front" || return
    online_write "$control/drain" none || return
    online_wait "$old_api" active 30 || return
    online_route "$old_api" "$old_front" "$new_front" active || return
    online_idle active || return
    online_prune "${old_front:0:12}" "${new_front:0:12}" || return
    online_discard
}

online_restore_route() {
    local result=$1
    echo 'Edge validation failed. Restoring the previous route.' >&2
    online_rollback || echo 'Rollback incomplete. Keep both containers and retry make update.' >&2
    return "$result"
}

online_handover() {
    local running
    running=$(docker inspect --format '{{.State.Running}}' "$old_api") || return
    if [[ "$running" == true ]]; then
        online_proxy standby || { online_restore_route "$?"; return; }
        online_write "$control/drain" "${old_api:0:12}" || return
        online_drain "$old_api" && online_idle standby || {
            local result=$?
            online_write "$control/drain" none || echo 'Cannot release the drain request.' >&2
            online_proxy standby || { online_restore_route "$result"; return; }
            return "$result"
        }
        online_proxy standby || { online_restore_route "$?"; return; }
        # A stopped owner must never restart while its successor is active.
        docker stop --timeout -1 "$old_api" || return
    fi
    online_write "$pending" "activate $old_api $old_front $new_api $new_front" || return
    online_activate
}

online_activate() {
    online_write "$control/owner" "${new_api:0:12}" || return
    online_wait "$new_api" active 90 || return
    online_proxy active || { online_fail 'Active server not confirmed through the edge'; return; }
    online_write "$control/drain" none || return
    local id service ids
    for service in back frontend; do
        if [[ "$service" == frontend && "$old_front" == "$new_front" ]]; then continue; fi
        if [[ "$service" == frontend ]]; then id=$old_front; else id=$old_api; fi
        ids=$("${online_stack[@]}" ps --all -q "$service") || return
        if grep -Fxq "$id" <<< "$ids"; then docker rm -f "$id" || return; fi
    done
    online_prune "${new_front:0:12}" "${old_front:0:12}" || return
    rm -f -- "$pending"
}

online_switch() {
    if online_route "$new_api" "$new_front" "$old_front" standby; then
        online_write "$pending" "drain $old_api $old_front $new_api $new_front" || return
        online_handover
    else
        online_restore_route "$?"
    fi
}

online_resume() {
    local phase old_api old_front new_api new_front gateway id ids
    read -r phase old_api old_front new_api new_front <"$pending" || return
    gateway=$(online_container edge) || return
    ids=$("${online_stack[@]}" ps --all -q back frontend) || return
    for id in "$old_api" "$old_front" "$new_api" "$new_front"; do
        [[ "$phase" == prepare && -z "$id" ]] && continue
        [[ "$id" =~ ^[0-9a-f]{64}$ ]] || return 2
        [[ "$phase" == activate && ( "$id" == "$old_api" || "$id" == "$old_front" ) ]] && continue
        grep -Fxq "$id" <<< "$ids" || { online_fail 'Handover belongs to another installation.'; return; }
    done
    case "$phase" in
        prepare) online_discard ;;
        route) online_switch ;;
        rollback) online_rollback ;;
        drain) online_handover ;;
        activate) online_activate ;;
        *) online_fail 'Invalid handover record.' ;;
    esac
}

online_update() {
    local gateway old_api old_front new_api new_front api_image front_image model settings recorded result extra
    gateway=$(online_container edge) || return
    old_api=$(online_container back) || return
    old_front=$(online_container frontend) || return
    api_image=$(online_image back) || return
    front_image=$(online_image frontend) || return
    model=$(online_model "$(docker inspect --format '{{.Image}}' "$gateway")") || return
    [[ "$model" == "$(<"$online_overlay")" && "$(<"$control/owner")" == "${old_api:0:12}" ]] ||
        { online_fail 'Configuration or active owner changed. Schedule make stop followed by make update.'; return; }
    recorded=$(<"$online/settings") || return
    settings=$(online_settings "$old_api" "$recorded") || return
    online_proxy active && online_wait "$old_api" active 5 || { online_fail 'Installed API is not ready.'; return; }
    online_compatible || return
    if [[ $(docker inspect --format '{{.Image}}' "$old_api") == "$api_image" &&
          $(docker inspect --format '{{.Image}}' "$old_front") == "$front_image" ]]; then
        echo 'The requested images are already active.'
        return 0
    fi
    extra=$(online_extra frontend "$old_front") || return
    [[ -z "$extra" ]] || { online_fail 'Unexpected frontend container.'; return; }
    extra=$(online_extra back "$old_api") || return
    [[ -z "$extra" ]] || { online_fail 'Unexpected Rust container.'; return; }
    online_write "$pending" "prepare $old_api $old_front" || return
    if online_warm; then
        # Upgrade the digest before routing so an interrupted handover can resume
        # even after the container carrying the previous timeout has been removed.
        if [[ "$settings" != "$recorded" ]]; then
            online_write "$online/settings" "$settings" || return
        fi
        online_write "$pending" "route $old_api $old_front $new_api $new_front" || return
        online_switch
    else
        result=$?
        online_discard || echo 'Candidate cleanup incomplete. Retry make update.' >&2
        return "$result"
    fi
}
