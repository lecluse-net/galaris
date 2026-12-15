# Common checks and activation for fresh and existing source installations.
# The caller holds the deployment lock and supplies the selected Compose arrays.
validate_target() {
    # Never persist the rendered configuration or print its credentials.
    {
        printf '['
        docker compose "$@" config --format json || return
        printf ','
        "${standalone[@]}" config --format json || return
        printf ']'
    } |
        "${validator[@]}" validate-standalone-compose
}
# Use the actual mounted subpaths under the runtime UID. Standalone never
# takes ownership of files or creates a replacement for a missing store.
check_storage() {
    local status
    "${standalone[@]}" run --rm --no-deps -T --pull never --entrypoint sh rust-backend -ec '
        for root in /data/memory /data/files /data/skills /data/service-catalog /data/plugins/catalog /data/thumbnails /data/chat /tmp /run/galaris-claude/workspaces; do
            if [ -L "$root" ] || [ ! -d "$root" ] || [ ! -r "$root" ] || [ ! -x "$root" ] || [ ! -w "$root" ]; then
                echo "Inaccessible Rust runtime directory: $root" >&2
                exit 2
            fi
        done
    ' || {
        status=$?
        echo 'Check the original mounts and permissions. Restore missing data from backup or use make update to prepare existing storage before retrying.' >&2
        return "$status"
    }
}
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
start_standalone_runtime() {
    update_stage readiness
    # Collect logs using the base service names even on a failed Compose start.
    update_journal_watch_backend "$@"
    update_journal_command rust-only-readiness "${standalone[@]}" up -d \
        --no-build --no-recreate --pull never --wait --wait-timeout 300
    update_journal_command rust-only-proxy "${standalone[@]}" exec -T frontend \
        wget -q -O /dev/null http://127.0.0.1:8484/api/health/ready
    update_journal_collect_backend
    update_journal_command pin-edge online_finish_bootstrap
    update_stage documentation
    update_journal_command documentation-refresh refresh_documentation
}
