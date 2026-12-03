#!/usr/bin/env bash
# The SSH executor and backend share /data. Docker can populate a new volume
# from either image, so its root ownership must not depend on creation order.
set -euo pipefail
echo 'Preparing application data directory permissions...'
owner=$(docker compose "$@" run --rm --no-deps -T --entrypoint sh backend \
    -ec 'uid=$(id -u); gid=$(id -g); printf "%s:%s\n" "$uid" "$gid"' backend-effective-owner)
if [[ ! "$owner" =~ ^[0-9]{1,10}:[0-9]{1,10}$ ]]; then
    echo 'Could not identify the numeric owner of the backend data directory.' >&2
    exit 1
fi
# Preserve the effective Compose user, including developer UID overrides and
# minimal images that contain no named application account.
docker compose "$@" run --rm --no-deps -T --user 0:0 --entrypoint sh backend \
    -ec 'mkdir -p /data/.galaris-volume /data/files; chown -- "$1" /data /data/files' data-volume "$owner"
# Keep the volume nonempty: otherwise Docker can copy the SSH image's /data
# ownership back over it when creating the next container.
