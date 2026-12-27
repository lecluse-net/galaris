# The installed Rust digest must also be the qualified release candidate.
verify_backup_release() {
    local directory=${release%/*} name checksum digest revision
    [[ "$directory" == "$(realpath -e -- "$directory")" ]] || return 2
    for name in SOURCE_COMMIT IMAGE_IDS TESTED_IMAGE_IDS compose.release.yaml QUALIFICATION.json UPGRADE_QUALIFICATION.json; do
        [[ -f "$directory/$name" && ! -L "$directory/$name" ]] || return 2
        checksum=$(awk -v file="$name" '$2 == file { print $1 }' "$directory/SHA256SUMS") || return
        digest=$(sha256sum < "$directory/$name") || return
        [[ "$checksum" == "${digest%% *}" ]] || return 2
    done
    cmp -s "$directory/IMAGE_IDS" "$directory/TESTED_IMAGE_IDS" || return 2
    revision=$(<"$directory/SOURCE_COMMIT")
    [[ "$revision" =~ ^[0-9a-f]{40}$ ]] || return 2
    [[ "$(awk -v tag="galaris-release-rust-back:$revision" '$2 == tag { print $1 }' "$directory/IMAGE_IDS")" == "$image" ]] || return 2
    [[ "$(docker image inspect --format '{{index .Config.Labels "com.docker.compose.service"}}' "$image")" == back ]] || return 2
    docker compose "$@" --profile offline config --format json |
        docker run --rm --pull never --network none --read-only -i --user "$(id -u):$(id -g)" \
            --mount "type=bind,source=$directory,target=/evidence,readonly" \
            --entrypoint /usr/local/bin/galaris-backend "$image" \
            release promote /evidence --compose-config
}

# Use the exact installed binary with no application entrypoint or dependencies.
standalone_backup() {
    local rust witness project validation network root installed_root pinned_root running provenance
    local -a details run_binding=()
    rust=$(docker compose "$@" ps --all --quiet back)
    local executor=ssh-executor
    if [[ ${SSH_EXECUTOR_ENABLED:-true} == false ]]; then executor=code-executor; fi
    witness=$(docker compose "$@" ps --all --quiet "$executor")
    if [[ ! "$rust" =~ ^[0-9a-f]{64}$ || ! "$witness" =~ ^[0-9a-f]{64}$ ]]; then
        echo "Standalone backup requires one installed Rust server and its $executor sharing /data." >&2
        exit 2
    fi
    project=$(docker inspect --format '{{index .Config.Labels "com.docker.compose.project"}}' "$rust")
    [[ "$project" =~ ^[a-z0-9][a-z0-9_-]*$ ]] || exit 2
    image=$(docker inspect --format '{{.Image}}' "$rust")
    [[ "$image" =~ ^sha256:[0-9a-f]{64}$ ]] || exit 2
    local files file release=''
    files=$(docker inspect --format '{{index .Config.Labels "com.docker.compose.project.config_files"}}' "$rust")
    IFS=, read -ra details <<< "$files"
    for file in "${details[@]}"; do
        [[ "$file" == */compose.release.yaml ]] || continue
        [[ -z "$release" ]] || { echo 'Ambiguous installed release.' >&2; exit 2; }
        release=$file
    done
    if [[ -n "$release" ]]; then
        set -- "$@" -f "$release"
        verify_backup_release "$@" || {
            echo 'Cannot verify the installed release. Retain the qualified bundle and its Rust image.' >&2
            exit 2
        }
    else
        provenance=$(docker image inspect --format '{{index .Config.Labels "com.docker.compose.project"}}/{{index .Config.Labels "com.docker.compose.service"}}' "$image")
        [[ "$provenance" == "$project/back" ]] || {
            echo 'Cannot verify the project and service of the installed Rust backup image.' >&2
            exit 2
        }
    fi
    [[ ! -e artifacts/online/pending ]] || { echo 'Resume make update before backup.' >&2; exit 2; }
    compose=(docker compose "$@" -f "$standalone_storage_file")
    if [[ -d artifacts/online ]]; then compose+=(--profile online -f tooling/compose/ports.yaml -f artifacts/online/compose.json); fi

    # Stream resolved settings directly to an isolated validator. Never journal
    # credentials or store the rendered Compose configuration on the host.
    validation=$({
        printf '['
        docker compose "$@" --profile offline config --format json || exit
        printf ','
        "${compose[@]}" config --format json || exit
        printf ','
        docker inspect "$rust" "$witness" || exit
        printf ']'
    } | docker run --rm --pull never --network none --read-only -i --entrypoint /usr/local/bin/galaris-backend "$image" \
        backup-validate-installation "$PWD" "$project")
    mapfile -t details <<< "$validation"
    [[ ${#details[@]} == 4 ]] || exit 2
    network=${details[0]}
    root=${details[1]}
    data_source=${details[2]}
    network=$(docker network inspect --format '{{.Id}}' "$network")
    [[ "$network" =~ ^[0-9a-f]{64}$ && ( "${details[3]}" == - || "${details[3]}" == "$network" ) ]] || {
        echo 'The database network no longer matches the installed Rust server.' >&2
        exit 2
    }
    if [[ "$root" == type=bind,* ]]; then
        [[ "$(realpath -e -- "$data_source")" == "$data_source" ]] || {
            echo 'Refusing a missing or redirected data root.' >&2
            exit 2
        }
    else
        local volume=${root#type=volume,source=}
        docker volume inspect --format '{{.Name}}' "${volume%%,*}" >/dev/null
    fi
    # Detect a bind replaced in place while the installed services still
    # hold the old directory. Pin this identity through the offline operation.
    pinned_root=$(docker run --rm --pull never --network none --read-only --mount "$root,readonly" \
        --entrypoint stat "$image" -Lc '%d:%i' /data)
    running=$(docker inspect --format '{{.State.Running}}' "$witness")
    if [[ "$running" == true ]]; then
        installed_root=$(docker exec "$witness" stat -Lc '%d:%i' /data)
        [[ "$installed_root" == "$pinned_root" ]] || {
            echo 'Installed /data was replaced at the same path.' >&2
            exit 2
        }
    elif [[ "$running" != false ]]; then
        echo 'Cannot determine the state of the installed storage witness.' >&2
        exit 2
    fi
    if (( ${#scope[@]} )); then
        local split pinned_files
        split=$(docker inspect --format '{{range .Mounts}}{{println .Destination}}{{end}}' "$witness")
        if grep -Eq '^/data/files(/|$)' <<< "$split"; then
            echo 'INCLUDE_FILES requires /data/files inside the shared data root.' >&2
            exit 2
        fi
        split=$(docker inspect --format '{{range .Mounts}}{{println .Destination}}{{end}}' "$rust")
        if grep -q '^/data/files/' <<< "$split"; then
            echo 'Nested file mounts cannot be archived.' >&2
            exit 2
        fi
        pinned_files=$(docker run --rm --pull never --network none --read-only --user 0:0 --mount "$root,readonly" \
            --entrypoint stat "$image" -c '%d:%i' /data/files)
        running=$(docker inspect --format '{{.State.Running}}' "$rust")
        if [[ "$running" == true ]]; then
            [[ $(docker exec "$rust" stat -c '%d:%i' /data/files) == "$pinned_files" ]] || {
                echo 'Installed file storage differs from the shared data root.' >&2
                exit 2
            }
        fi
    fi
    # Docker pins the run subdirectory independently of the parent. Detect
    # replacement at the same path before asking a live writer to stop.
    # Older standalone images had no private run mount.
    local run_mount pinned_runs installed_runs
    run_mount=$(docker inspect --format '{{range .Mounts}}{{if eq .Destination "/data/runs"}}mounted{{end}}{{end}}' "$rust")
    if [[ "$run_mount" == mounted && "$recover" == false ]]; then
        pinned_runs=$(docker run --rm --pull never --network none --read-only --user 0:0 --mount "$root,readonly" \
            --entrypoint stat "$image" -c '%d:%i' /data/runs)
        running=$(docker inspect --format '{{.State.Running}}' "$rust")
        if [[ "$running" == true ]]; then
            installed_runs=$(docker exec "$rust" stat -c '%d:%i' /data/runs)
            [[ "$installed_runs" == "$pinned_runs" ]] || {
                echo 'Installed run storage was replaced at the same path.' >&2
                exit 2
            }
        elif [[ "$running" != false ]]; then
            echo 'Cannot determine the state of the installed Rust server.' >&2
            exit 2
        fi
        run_binding=(-e "GALARIS_BACKUP_RUNS=$pinned_runs")
    fi
    docker inspect --format '{{json .Config.Env}}' "$rust" >"$environment_file"
    # Run only the archive command. Do not inherit application mounts,
    # entrypoints or Compose dependencies. Restore verifies the installed key.
    helper=(docker run --rm --pull never --network "$network" --add-host host.docker.internal:host-gateway
        --user 0:0 --mount "$root" -e "GALARIS_BACKUP_IMAGE=$image" -e "GALARIS_BACKUP_ROOT=$pinned_root" "${run_binding[@]}"
        -e "GALARIS_BACKUP_UID=$(id -u)" -e "GALARIS_BACKUP_GID=$(id -g)"
        --mount "type=bind,source=$PWD/.env,target=/installation.env,readonly"
        --mount "type=bind,source=$environment_file,target=/installed-environment.json,readonly"
        --mount "type=bind,source=$archive_directory,target=/backup"
        --mount "type=bind,source=$PWD/artifacts/restore-state,target=/restore-state"
        --entrypoint /usr/local/bin/galaris-backend "$image" backup)
    resume_options=(--no-deps)
}
