#!/usr/bin/env bash
# Parse maintenance streams without requiring a host package. Compose and
# inspect output can contain secrets, so keep stdin and stdout out of logs.
maintenance_json() {
    if command -v jq >/dev/null; then
        jq "$@"
        return
    fi
    docker run --rm -i --network none --read-only --log-driver none \
        --cap-drop ALL --security-opt no-new-privileges --user 65534:65534 \
        ghcr.io/jqlang/jq:1.8.2@sha256:b9c68867e5766576263a222e91db3de422d802069c7af70440e667a95344e486 "$@"
}
