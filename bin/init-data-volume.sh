#!/usr/bin/env bash
# The SSH executor and backend share /data. Docker can populate a new volume
# from either image, so its root ownership must not depend on creation order.
set -euo pipefail
echo 'Preparing application data directory permissions...'
docker compose "$@" run --rm --no-deps -T --user 0:0 --entrypoint sh backend \
    -ec '
        for root in /data/memory /data/files /data/chat /data/skills /data/thumbnails /data/service-catalog /data/plugins /data/plugins/catalog; do
            if [ -L "$root" ]; then
                echo "Refusing a symlinked storage root: $root" >&2
                exit 2
            fi
        done
        # Compose mounts the configured catalogue as a volume subpath. Check
        # each ancestor before creating it and never chown arbitrary parents.
        catalogue=${PLUGIN_CATALOG_DIRECTORY-/data/plugins/catalog}
        case "$catalogue" in
            /data/*) ;;
            *) echo "Plugin catalogue requires a directory under /data" >&2; exit 2 ;;
        esac
        case "$catalogue/" in
            *//*|*/./*|*/../*) echo "Invalid plugin catalogue path" >&2; exit 2 ;;
        esac
        parent=/data
        rest=${catalogue#/data/}
        while [ -n "$rest" ]; do
            parent=$parent/${rest%%/*}
            if [ -L "$parent" ]; then
                echo "Refusing a symlinked plugin catalogue path" >&2
                exit 2
            fi
            if [ ! -d "$parent" ]; then install -d -o app -g app "$parent"; fi
            case "$rest" in */*) rest=${rest#*/} ;; *) break ;; esac
        done
        mkdir -p /data/.galaris-volume /data/files /data/chat /data/memory /data/skills /data/thumbnails /data/service-catalog
        # Python creates this inode on first upload. Rust only reads and locks it.
        lock=/data/chat/.capacity.lock
        if [ -L "$lock" ]; then echo "Unsafe Chat lock" >&2; exit 2; fi
        if [ ! -e "$lock" ]; then
            (umask 077; set -C; : > "$lock")
            chown -h app:app "$lock"
        fi
        [ -f "$lock" ] || { echo "Invalid Chat lock" >&2; exit 2; }
        chown app:app /data /data/files /data/chat /data/memory /data/skills /data/thumbnails /data/service-catalog "$catalogue"'
# Keep the volume nonempty: otherwise Docker can copy the SSH image's /data
# ownership back over it when creating the next container.
