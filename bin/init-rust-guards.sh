# The first deployment cannot infer ownership from existing containers.
# Reject even stopped and partial deployments before building or changing data.
new_project() {
    local resource ids
    for resource in "$update_dbadmin_pending" "$update_storage_file" "$standalone_storage_file"; do
        if [[ -e "$resource" || -L "$resource" ]]; then
            echo 'Previous deployment state exists. Check the update journal before proceeding.' >&2
            return 2
        fi
    done
    [[ -f .env && ! -L .env && -f data/search/settings.yml && -f data/search/limiter.toml ]] || {
        echo 'Run make install and configure this source directory first.' >&2
        return 2
    }
    "${base[@]}" config --quiet || return
    "${base[@]}" -f compose.rust-only.yaml config --quiet || return
    for resource in container volume network; do
        local -a list=(docker "$resource" ls -q)
        if [[ "$resource" == container ]]; then list+=(--all); fi
        ids=$("${list[@]}" --filter "label=com.docker.compose.project=$APP_NAME") || return
        if [[ -n "$ids" ]]; then
            echo "Existing project $resource detected. Initialization requires a new installation." >&2
            return 2
        fi
    done
}

# Compose-generated images must belong to this project. Never pull a helper
# or start its default command during validation.
source_image() {
    local service=$1 metadata
    metadata=$(docker image inspect --format '{{.Id}} {{index .Config.Labels "com.docker.compose.project"}}/{{index .Config.Labels "com.docker.compose.service"}}' "$APP_NAME-$service") || return
    if [[ "${metadata#* }" != "$APP_NAME/$service" || ! "${metadata%% *}" =~ ^sha256:[0-9a-f]{64}$ ]]; then
        echo "Cannot verify the source image for $service." >&2
        return 2
    fi
    printf '%s\n' "${metadata%% *}"
}

# Only distinct, new local Docker resources or existing empty bind directories
# can be initialized. The configuration stream carries secrets. Never log it.
fresh_layout() {
    local resources kind name existing resolved
    resources=$("${base[@]}" config --format json | "${validator[@]}" dbadmin fresh-layout "$APP_NAME") || return
    local volumes networks
    volumes=$(docker volume ls --format '{{.Name}}') || return
    networks=$(docker network ls --format '{{.Name}}') || return
    while IFS=' ' read -r kind name; do
        case "$kind" in
            database) printf '%s\n' "$name" >"$stage/database" || return; continue ;;
            identity) printf "%s\n" "$name" >"$stage/identity" || return; continue ;;
            volumes) existing=$volumes ;;
            networks) existing=$networks ;;
            bind)
                resolved=$(realpath -e -- "$name") || return
                [[ "$resolved" == "$name" && -d "$name" ]] || { echo 'Unsafe bind directory.' >&2; return 2; }
                docker run --rm --network none --pull never --read-only --mount "type=bind,source=$name,target=/probe,readonly" \
                    --user 0:0 --entrypoint /usr/local/bin/galaris-backend "$rust" dbadmin empty-directory || return
                continue ;;
            *) echo 'Unrecognized installation metadata.' >&2; return 2 ;;
        esac
        if [[ $'\n'"$existing"$'\n' == *$'\n'"$name"$'\n'* ]]; then
            echo "A configured Docker resource already exists ($kind)." >&2
            return 2
        fi
    done <<< "$resources"
    [[ -s "$stage/database" && -s "$stage/identity" ]]
}

# Do not create or alter any database objects before this read-only check.
empty_database() {
    if [[ "${1:-}" == external ]]; then
        # Probe before creating project networks, volumes or the update fence.
        "${base[@]}" config --format json |
            docker run --rm --pull never --read-only -i --add-host host.docker.internal:host-gateway \
                --entrypoint /usr/local/bin/galaris-backend "$rust" dbadmin empty-database --compose
    else
        "${base[@]}" -f "$stage/empty.yaml" run --rm --no-deps -T --pull never \
            --entrypoint /usr/local/bin/galaris-backend rust-backend dbadmin empty-database
    fi
}
