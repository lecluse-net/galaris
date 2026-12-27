#!/usr/bin/env bash
# Sourced only by offline source updates. Never start the old application or
# trust .env alone to identify its PostgreSQL database or file stores.
python_identity() {
    local installed=$1 version revision owner
    version=$(docker cp "$installed:/opt/galaris-version" - | tar -xO) || return
    # 0.3.1 recorded only the version. The branch name alone cannot identify
    # the last Python main, and a detached checkout can carry its short SHA.
    if [[ "$version" != 0.3.1 ]]; then
        revision=$(docker cp "$installed:/opt/galaris-revision" - | tar -xO) || return
        if [[ "$revision" != 9d41762d8cc78cb75245a167d01ed1d617f13703 ]]; then
            echo 'Expected Python 0.3.1 or the last Python main revision (9d41762d).' >&2
            return 2
        fi
    fi
    owner=$(docker cp "$installed:/etc/passwd" - | tar -xO |
        awk -F: '$1=="app" {count++; uid=$3; gid=$4}
            END {if (count!=1 || uid!~/^[1-9][0-9]*$/ || gid!~/^[1-9][0-9]*$/ || uid==65534) {
                     print "Invalid Python data owner" > "/dev/stderr"; exit 2
                 }
                 print uid ":" gid}') || return
    printf '%s\n' "$owner"
}

python_installation() {
    local services service id image resources kind name directory
    local -a ids=("$previous_server")
    services=$("${base[@]}" config --services) || return
    for service in frontend ssh-executor postgres; do
        if ! grep -Fxq "$service" <<< "$services"; then
            [[ "$service" != frontend ]] || return 2
            continue
        fi
        id=$("${base[@]}" ps --all --quiet "$service") || return
        if [[ ! "$id" =~ ^[0-9a-f]{64}$ ]]; then
            echo "Expected exactly one installed $service container." >&2
            return 2
        fi
        ids+=("$id")
    done
    image=$(online_image back) || return
    directory=$(pwd -P) || return
    # The stream contains secrets. Inspect it offline before even a Compose
    # one-off could create a replacement volume, bind directory or network.
    resources=$({
        printf '['
        "${base[@]}" --profile offline config --format json || return
        printf ','
        docker inspect "${ids[@]}" || return
        printf ']'
    } | docker run --rm -i --network none --read-only --pull never \
            --entrypoint /usr/local/bin/galaris-backend "$image" dbadmin python-layout "$directory" "${APP_NAME:-galaris}") || return
    while IFS=' ' read -r kind name; do
        case "$kind" in
            network) docker network inspect --format '{{.Name}}' "$name" >/dev/null || return ;;
            volume) docker volume inspect --format '{{.Name}}' "$name" >/dev/null || return ;;
            bind)
                if [[ ! -d "$name" || "$(realpath -e -- "$name")" != "$name" ]]; then
                    echo 'Missing or redirected Python storage directory.' >&2
                    return 2
                fi ;;
            *) echo 'Invalid Python storage inventory.' >&2; return 2 ;;
        esac
    done <<< "$resources"
}

python_database() {
    local services
    services=$("${base[@]}" config --services) || return
    if grep -Fxq postgres <<< "$services"; then
        "${base[@]}" up -d --no-deps --no-build --no-recreate --pull never --wait --wait-timeout 180 postgres || return
    fi
    "${base[@]}" run --rm --no-deps -T --pull never --entrypoint /usr/local/bin/galaris-backend \
        back dbadmin verify-python-database
}

# The old executors use a different control socket mount. Retain the verified
# PostgreSQL container and every named volume, even on a retry after replacement.
python_reset_consumers() {
    local services service
    local -a replace=(frontend)
    services=$("${base[@]}" config --services) || return
    for service in code-executor ssh-executor browser-secrets code-secrets; do
        if grep -Fxq "$service" <<< "$services"; then replace+=("$service"); fi
    done
    "${base[@]}" rm --force "${replace[@]}"
}

python_check_candidate() {
    local candidate state
    candidate=$("${base[@]}" ps --all --quiet back) || return
    if [[ ! "$candidate" =~ ^[0-9a-f]{64}$ || ( -n "${1:-}" && "$candidate" != "${1:-}" ) ]]; then
        echo 'Expected one identified Rust replacement for the Python server.' >&2
        return 2
    fi
    source_installation "$candidate" || return
    state=$(docker inspect --format '{{.State.Status}}|{{index .Config.Labels "io.galaris.deployment"}}|{{index .Config.Labels "com.docker.compose.oneoff"}}' "$candidate") || return
    if [[ "${state,,}" != 'created|v1|false' ]]; then
        echo 'Unexpected Rust candidate during Python migration.' >&2
        return 2
    fi
}

# Create the stopped Rust replacement before removing the Python server. If
# interrupted in between, only discard a never-started candidate created under
# this exact fence. An arbitrary mixed installation is always refused.
python_resume() {
    local marker=$1 previous current candidate
    previous=${marker##*/python-}
    if [[ ! "$previous" =~ ^[0-9a-f]{64}$ || ! -d "$marker" || -L "$marker" ]]; then
        echo 'Invalid Python transition checkpoint.' >&2
        return 2
    fi
    current=$("${base[@]}" ps --all --quiet backend) || return
    candidate=$("${base[@]}" ps --all --quiet back) || return
    if [[ -n "$current" && "$current" != "$previous" ]]; then
        echo 'The Python installation changed during migration.' >&2
        return 2
    fi
    if [[ -n "$candidate" ]]; then
        python_check_candidate "$candidate" || return
        if [[ -n "$current" ]]; then
            source_installation "$current" || return
            [[ "$(docker inspect --format '{{.State.Status}}' "$current")" == exited ]] || return 2
            docker rm "$candidate" || return
        else
            python_reset_consumers || return
        fi
    elif [[ -z "$current" ]]; then
        echo 'Both the previous and candidate servers are missing.' >&2
        return 2
    fi
    rmdir -- "$marker"
}

python_replace_server() {
    local checkpoint="$update_dbadmin_pending/python-$previous_server"
    update_journal_command verify-python-offline online_require_stopped "$@" || return
    update_journal_command python-checkpoint mkdir -m 700 -- "$checkpoint" || return
    update_journal_command create-rust-server "${online_stack[@]}" up --no-start --no-deps \
        --no-build --pull never back || return
    update_journal_command verify-rust-replacement python_check_candidate || return
    update_journal_command remove-previous-server docker rm "$previous_server" || return
    update_journal_command compose-reset python_reset_consumers || return
    update_journal_command python-checkpoint-complete rmdir -- "$checkpoint"
}
