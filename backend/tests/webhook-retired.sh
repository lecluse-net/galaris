# Source with the assembled Rust backend's `request` helper in scope.
assert_legacy_webhook_retired() {
    local origin=$1 status
    origin=${origin%/}

    status=$(request -o /dev/null -w '%{http_code}' \
        -H 'Content-Type: application/json' --data '{}' "$origin/api/webhook/anything") || return 1
    if [[ $status != 404 ]]; then
        printf 'Retired webhook accepted an anonymous route (HTTP %s, expected 404).\n' "$status" >&2
        return 1
    fi

    status=$(request -o /dev/null -w '%{http_code}' \
        -H 'Authorization: Bearer obsolete-shared-token' \
        -H 'Content-Type: application/json' --data '{}' "$origin/api/webhook/anything") || return 1
    if [[ $status != 404 ]]; then
        printf 'Retired webhook responded to a shared token (HTTP %s, expected 404).\n' "$status" >&2
        return 1
    fi

    status=$(request -o /dev/null -w '%{http_code}' "$origin/api/webhook/health") || return 1
    if [[ $status != 404 ]]; then
        printf 'Retired webhook health route returned HTTP %s, expected 404.\n' "$status" >&2
        return 1
    fi

    printf 'Retired webhook returned 404 for anonymous POST, obsolete-token POST and health GET.\n'
}
