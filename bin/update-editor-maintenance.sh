#!/usr/bin/env bash
# Shared native candidate commands and editor maintenance for both update paths.

update_editor_candidate() {
    local expected_id=$1 reference image entrypoint variant metadata
    shift
    # Compose's service-filtered image list includes dependencies. Remove them
    # only in this read-only model query, never in the deployment model.
    reference=$(printf 'services:\n  backend:\n    depends_on: !reset []\n' |
        docker compose "$@" -f - config --images backend) || return
    if [[ -z "$reference" || "$reference" == *[[:space:]]* ]]; then
        echo 'Compose did not resolve exactly one backend image.' >&2
        return 2
    fi
    image=$(docker image inspect --format '{{.Id}}' -- "$reference") || return
    if [[ ! "$image" =~ ^sha256:[0-9a-f]{64}$ || ( -n "$expected_id" && "$image" != "$expected_id" ) ]]; then
        echo 'Compose backend image does not match the required candidate identity.' >&2
        return 2
    fi
    entrypoint=$(docker image inspect --format '{{json (index .Config "Entrypoint")}}' "$image") || return
    case "$entrypoint" in
        '["/usr/local/bin/galaris-runtime","serve-native-http"]') variant=native ;;
        '["/usr/local/bin/galaris-runtime","serve"]'|'["/app/entrypoint.sh"]') variant=historical ;;
        null)
            # The dev builder inherits Ubuntu's OCI defaults. Its runtime
            # entrypoint is supplied by compose.dev.yaml, not by the image.
            if [[ -n "$expected_id" || "${APP_ENV:-prod}" != dev || " $* " != *' -f compose.dev.yaml '* ]]; then
                echo 'Unrecognized backend entrypoint; no editor maintenance was selected.' >&2
                return 2
            fi
            metadata=$(docker image inspect --format '{{json .Config.Cmd}} {{.Config.WorkingDir}}' "$image") || return
            if [[ "$metadata" != '["/bin/bash"] /app' ]]; then
                echo 'Backend does not match the development builder image contract.' >&2
                return 2
            fi
            docker run --pull never --rm --network none --read-only --entrypoint /bin/sh "$image" -ec '
                test -x /usr/local/bin/galaris-runtime &&
                test -r /app/code_editor_update.py &&
                command -v python >/dev/null
            ' || { echo 'Development backend does not contain its editor maintenance runtime.' >&2; return 2; }
            variant=historical
            ;;
        *) echo 'Unrecognized backend entrypoint; no editor maintenance was selected.' >&2; return 2 ;;
    esac
    printf 'Backend editor maintenance runtime: %s (%s).\n' "$variant" "$image"
    printf '%s %s\n' "$variant" "$image" >&3
}

update_editor_select() {
    local selection
    # Keep diagnostics in the redacted journal and separate the control receipt
    # so a redacted literal cannot change the image or select the wrong variant.
    selection=$(update_journal_command editor-runtime-selection update_editor_candidate "$@" 3>&1 >&2) || return
    if [[ ! "$selection" =~ ^(native|historical)\ (sha256:[0-9a-f]{64})$ ]]; then
        echo 'Invalid backend editor maintenance selection receipt.' >&2
        return 2
    fi
    update_editor_variant=${BASH_REMATCH[1]}
    update_editor_image=${BASH_REMATCH[2]}
}

update_editor_prepare_database() {
    local services running
    services=$(docker compose "$@" config --services) || return
    if grep -Fxq postgres <<< "$services"; then
        running=$(docker compose "$@" ps -q postgres) || return
        if [[ -z "$running" ]]; then
            # A stopped/new embedded PostgreSQL may have an existing volume.
            # Start only PostgreSQL, never boot the application or its DbAdmin.
            docker compose "$@" up -d --wait --wait-timeout 60 --no-deps --no-build --no-recreate --pull never postgres
        fi
    fi
}

update_candidate_native_run() {
    local -n candidate_model=$1
    shift
    # Keep the effective Compose environment, networks, user and mounts,
    # including /data for DbAdmin recovery evidence. Override only the image.
    printf 'services:\n  backend:\n    image: %s\n' "$update_editor_image" |
        docker compose "${candidate_model[@]}" -f - run --rm --no-deps -T --interactive=false --pull never \
            --entrypoint /usr/local/bin/galaris-runtime backend "$@"
}

update_editor_preflight() {
    if [[ "$update_editor_variant" == native ]]; then
        local -a compose_model=("$@")
        update_stage editors-preflight
        echo 'Checking for external code editors before any backend or schema changes...'
        update_journal_command editor-preflight-postgres update_editor_prepare_database "$@" || return
        update_journal_command code-editor-preflight update_candidate_native_run compose_model \
            code-editor-preflight --allow-pristine-database
    fi
}

update_native_database() {
    if [[ "$update_editor_variant" == native ]]; then
        local -a compose_model=("$@")
        update_stage dbadmin
        echo 'Synchronizing the database with the inspected native backend...'
        # Do not let incumbent writers run during convergence. On failure the
        # stopped containers and diagnostic volume are retained for recovery.
        update_journal_command compose-database-quiesce docker compose "$@" stop backend frontend || return
        update_journal_command dbadmin-synchronize update_candidate_native_run compose_model dbadmin-synchronize
    fi
}

update_editor_maintain() {
    update_stage editors
    echo 'Checking configured external code editors...'
    if [[ "$update_editor_variant" == native ]]; then
        update_journal_command code-editor-preflight-strict docker compose "$@" exec -T backend \
            /usr/local/bin/galaris-runtime code-editor-preflight
    else
        update_journal_command code-editor-update docker compose "$@" exec -T backend python -m code_editor_update
    fi
}
