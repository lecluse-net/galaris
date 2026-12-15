#!/usr/bin/env bash
# Switch an installed source stack to the standalone Rust server. Keep the
# existing database contract and preserve the original storage.
set -euo pipefail
cd "$(dirname "$0")/.."
source bin/update-journal.sh
source bin/init-rust-runtime.sh
check_only=false
if [[ "${1:-}" == --check-installation ]]; then
    check_only=true
    shift
fi

base=(docker compose "$@")
standalone=("${base[@]}" -f compose.rust-only.yaml)
legacy_validator=$(cat <<'PY'
import json, pwd, re, sys

def require(ok, reason):
    if not ok:
        sys.exit("Legacy migration refused: " + reason)

def normalized(path):
    return all(p not in ("", ".", "..") for p in path.split("/"))

def main():
    action, image = sys.argv[1:]
    config, (rust, old) = json.load(sys.stdin)
    for container, service in ((rust, "rust-backend"), (old, "backend")):
        labels = container["Config"]["Labels"]
        require(labels["com.docker.compose.project"] == config["name"]
                and labels["com.docker.compose.service"] == service
                and labels["com.docker.compose.oneoff"].lower() == "false"
                and labels["io.galaris.deployment"] == "coexistence-v1"
                and "/compose.rust-only.yaml" not in labels["com.docker.compose.project.config_files"],
                "unexpected installed service or deployment")
    require(old["Image"] == image, "backend image changed")
    app = pwd.getpwnam("app")
    identity = f"{app.pw_uid}:{app.pw_gid}"
    require(app.pw_uid not in (0,65534) and app.pw_gid > 0, "missing application identity")
    services = config["services"]
    reference = services["backend"]
    for container in (old, rust):
        env = dict(pair.split("=", 1) for pair in container["Config"]["Env"])
        for key in ("POSTGRES_HOST","POSTGRES_PORT","POSTGRES_USER","POSTGRES_DB","POSTGRES_PASSWORD","ENCRYPTION_MASTER_KEY"):
            require(env.get(key) and env[key] == reference["environment"][key]
                    == services["rust-backend"]["environment"][key], "mismatch in " + key)
    require(reference["environment"].get("PLUGIN_CATALOG_DIRECTORY","/data/plugins/catalog")
            == "/data/plugins/catalog", "custom catalogue directory")
    def data(target):
        return (target == "/data" or target.startswith("/data/")) and target != "/data/ssh-executor/run"
    require(not any(data(m["Destination"]) for m in rust["Mounts"]), "companion already has data mounts")
    actual = [m for m in old["Mounts"] if data(m["Destination"])]
    expected = [m for m in reference["volumes"] if data(m["target"])]
    targets = sorted(m["target"] for m in expected)
    require(targets in (["/data"], ["/data","/data/files"])
            and targets == sorted(m["Destination"] for m in actual), "different installed data roots")
    def resolve(m):
        kind, source = m["type"], m["source"]
        require(not m.get("read_only"), "read-only target")
        if kind == "volume":
            name = config["volumes"][source]["name"]
            sub = (m.get("volume") or {}).get("subpath") or ""
            require(re.fullmatch(r"[a-zA-Z0-9][a-zA-Z0-9_.-]*",name)
                    and (not sub or normalized(sub)), "invalid volume name or subpath")
            return kind, name, sub
        require(kind == "bind" and source.startswith("/") and normalized(source[1:]), "invalid bind")
        return kind, source, ""
    roots = {}
    print(identity)
    for target in targets:
        kind, source, sub = roots[target] = resolve(next(m for m in expected if m["target"] == target))
        mount = next(m for m in actual if m["Destination"] == target)
        require(mount["RW"] and mount["Type"] == kind
                and mount["Name" if kind == "volume" else "Source"] == source,
                "changed storage at " + target)
        require(not any(c in source+sub for c in ',\n\r"'), "unsupported storage path")
        spec = f"type={kind},source={source},target={target}"
        if kind == "volume":
            host = [m for m in old["HostConfig"].get("Mounts") or [] if m["Target"] == target]
            options = (host[0].get("VolumeOptions") or {}) if host else {}
            require((options.get("Subpath") or "") == sub, "changed volume subpath")
            spec += ",volume-nocopy" + (",volume-subpath="+sub if sub else "")
        print(spec)
    if action == "prepare":
        runtime = services["rust-backend"]
        require(runtime["user"] == identity, "application identity changed")
        for suffix in ("files","memory","skills","service-catalog","plugins/catalog","thumbnails","chat"):
            target = "/data/"+suffix
            kind, source, sub = roots["/data"]
            if kind == "bind":
                source += "/"+suffix
            else:
                sub = sub+"/"+suffix if sub else suffix
            proposed = [m for m in runtime["volumes"] if m["target"] == target]
            require(len(proposed) == 1, "missing generated " + target)
            # DbAdmin intentionally mounts Chat read-only until activation.
            m = dict(proposed[0])
            if suffix == "chat":
                m.pop("read_only", None)
            require(resolve(m) == roots.get(target,(kind,source,sub)), "different generated " + target)
try:
    main()
except Exception:
    sys.exit("Legacy migration refused: incomplete or incompatible installation metadata")
PY
)

legacy_directories=$(cat <<'PY'
import os, pwd, stat, sys
app = pwd.getpwnam("app")
owner = app.pw_uid, app.pw_gid
prepare = sys.argv[1] == "prepare"
flags = os.O_DIRECTORY | os.O_NOFOLLOW | os.O_RDONLY

def require(ok, path):
    if not ok:
        sys.exit("Missing, redirected or inaccessible legacy storage: " + path)

def permissions(metadata):
    shift = 6 if metadata.st_uid == owner[0] else 3 if metadata.st_gid == owner[1] else 0
    return (metadata.st_mode >> shift) & 7

def check(fd, path, existing=False):
    metadata = os.fstat(fd)
    current = metadata.st_uid, metadata.st_gid
    require(not existing or current == owner, path)
    if permissions(metadata) == 7:
        return
    require(not existing and current == (0,0) and metadata.st_mode & 0o700 == 0o700
            and not os.listdir(fd), path)
    if prepare:
        os.fchown(fd, *owner)

root = os.open("/data", flags)
check(root, "/data", True)
files = os.open("files", flags, dir_fd=root)
check(files, "/data/files", True)
# Older development images ran as root and created this private marker
# with mode 0600. Keep its exact bytes. DbAdmin verifies the UUID against
# the installed database and refuses to replace a missing identity.
try:
    marker = os.open(".store-uuid", os.O_NOFOLLOW | os.O_RDONLY | os.O_NONBLOCK, dir_fd=files)
except FileNotFoundError:
    pass
else:
    meta = os.fstat(marker)
    require(stat.S_ISREG(meta.st_mode) and meta.st_nlink == 1, "/data/files/.store-uuid")
    if not permissions(meta) & 4:
        require((meta.st_uid, meta.st_gid, stat.S_IMODE(meta.st_mode)) == (0, 0, 0o600),
                "/data/files/.store-uuid")
        if prepare:
            os.fchown(marker, *owner)
for path in ("memory","skills","service-catalog","plugins/catalog","thumbnails","chat"):
    parent = root
    for name in path.split("/"):
        try:
            fd = os.open(name, flags, dir_fd=parent)
        except FileNotFoundError:
            if not prepare:
                break
            os.mkdir(name, 0o750, dir_fd=parent)
            fd = os.open(name, flags, dir_fd=parent)
            os.fchown(fd, *owner)
        if name == "plugins":
            require(permissions(os.fstat(fd)) & 1, "/data/plugins")
        parent = fd
    else:
        check(fd, "/data/"+path)
        if path == "chat":
            try:
                lock = os.stat(".capacity.lock", dir_fd=fd, follow_symlinks=False)
                require(stat.S_ISREG(lock.st_mode) and permissions(lock) & 4, "/data/chat/.capacity.lock")
            except FileNotFoundError:
                if prepare:
                    lock = os.open(".capacity.lock", os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600, dir_fd=fd)
                    os.fchown(lock, *owner)
PY
)

source_installation() {
    local installed=$1 files first
    files=$(docker inspect --format '{{index .Config.Labels "com.docker.compose.project.config_files"}}' "$installed") || return
    # Compose project names can collide across checkouts. Compare the
    # installed base directory by identity, including symlinked installations.
    first=${files%%,*}
    if [[ ",$files," == *'/compose.online.yaml,'* && ! -s artifacts/online/compose.json ]]; then
        echo 'Missing online configuration. Restore artifacts/online before updating.' >&2
        return 2
    fi
    if [[ ",$files," == *'/compose.release.yaml,'* || ",$files," == *'/compose.release-standalone.yaml,'* ||
          "$first" != /*/compose.yaml ||
          ! "${first%/*}" -ef "$(pwd -P)" ]]; then
        echo 'A verified local source installation is required. Qualified releases cannot be switched to local source images.' >&2
        return 2
    fi
}

# The first companion ran as nobody and had no application data. Only the
# installed Python image knows the corresponding app UID:GID. Never run its
# entrypoint, attach it to the application network or log either environment.
legacy_identity() {
    local installed=$1 action=$2 backend tools layout spec location
    local -a details mounts=() model=("${base[@]}")
    backend=$("${base[@]}" ps --all --quiet backend) || return
    if [[ -z "$backend" || "$backend" == *$'\n'* ]]; then
        echo 'Exactly one installed Python backend is required for legacy storage migration.' >&2
        return 2
    fi
    source_installation "$backend" || return
    tools=$(docker inspect --format '{{.Image}}' "$backend") || return
    [[ "$tools" =~ ^sha256:[0-9a-f]{64}$ ]] || return 2
    if [[ "$action" == prepare ]]; then model+=(-f "$update_storage_file"); fi
    layout=$({
        printf '['
        "${model[@]}" config --format json || exit
        printf ','
        docker inspect "$installed" "$backend" || exit
        printf ']'
    } | docker run --rm --pull never --network none --read-only -i --entrypoint python "$tools" \
            -I -B -S -c "$legacy_validator" "$action" "$tools") || return
    mapfile -t details <<< "$layout"
    [[ ${#details[@]} -ge 2 && ${#details[@]} -le 3 && "${details[0]}" =~ ^[1-9][0-9]*:[1-9][0-9]*$ ]] || return 2
    for spec in "${details[@]:1}"; do
        location=${spec#*,source=}
        location=${location%%,*}
        case "$spec" in
            type=volume,*)
                docker volume inspect --format '{{.Name}}' "$location" >/dev/null || return ;;
            type=bind,*)
                if [[ ! -d "$location" || "$(realpath -e -- "$location")" != "$location" ]]; then
                    echo 'Missing or redirected legacy bind directory.' >&2
                    return 2
                fi ;;
            *) return 2 ;;
        esac
        if [[ "$action" != prepare ]]; then spec+=,readonly; fi
        mounts+=(--mount "$spec")
    done
    docker run --rm --pull never --network none --read-only --user 0:0 \
        --cap-drop ALL --cap-add DAC_OVERRIDE --cap-add CHOWN --security-opt no-new-privileges \
        "${mounts[@]}" --entrypoint python "$tools" -I -B -S -c "$legacy_directories" "$action" || return
    printf '%s\n' "${details[0]}"
}

installed_identity() {
    local installed identity deployment
    installed=$("${base[@]}" ps --all --quiet rust-backend) || return
    if [[ -z "$installed" || "$installed" == *$'\n'* ]]; then
        echo 'Exactly one installed Rust companion is required.' >&2
        return 2
    fi
    source_installation "$installed" || return
    identity=$(docker inspect --format '{{.Config.User}}' "$installed") || return
    if [[ "$identity" == 65534:65534 || "$identity" == 65534 ]]; then
        deployment=$(docker inspect --format '{{index .Config.Labels "io.galaris.deployment"}}' "$installed") || return
        if [[ "$deployment" == coexistence-v1 ]]; then
            legacy_identity "$installed" "${1:-check}"
            return
        fi
        [[ "$deployment" == rust-only-v1 ]] || return 2
    fi
    if [[ ! "$identity" =~ ^[1-9][0-9]*:[1-9][0-9]*$ ]]; then
        echo 'Missing installed Rust UID:GID. Check the original storage configuration before retrying.' >&2
        return 2
    fi
    printf '%s\n' "$identity"
}
preflight() {
    update_check_fence || return
    # Retry the current checkout under the existing fence before switching revisions.
    if [[ "$check_only" == true && -d "$update_dbadmin_pending" ]]; then
        echo 'Run make start to finish the interrupted update before selecting another version.' >&2
        return 2
    fi
    "${standalone[@]}" config --quiet || return
    installed_identity >/dev/null
}
# Source selection already holds the maintenance lock. Check the installed
# project before changing HEAD, then check it again under the new revision.
if [[ "$check_only" == true ]]; then
    [[ ! -e artifacts/online/pending ]] || { echo 'Resume make update before changing versions.' >&2; exit 2; }
    preflight
    exit 0
fi
update_journal_start
source bin/online-update.sh
online_before_update "$@"
update_journal_command rust-only-preflight preflight
update_stage build
if [[ "$application_state" == running && "${APP_ENV-prod}" == dev ]]; then
    update_journal_command rust-only-build "${standalone[@]}" build rust-backend
else
    update_journal_command rust-only-build "${standalone[@]}" build rust-backend frontend
fi
if [[ "$application_state" == stopped ]]; then
    update_journal_command browser-build "${standalone[@]}" build browser-executor
fi

# Derive the target mounts before preparing any missing legacy directories.
installed_storage() {
    local identity
    identity=$(installed_identity) || return
    update_storage_overlay_for_identity "$identity" "$@" || return
    update_render_storage_overlay "$standalone_storage_file" storage-compose-standalone "$identity" "$@"
}
update_stage storage-mounts
update_journal_command storage-compose installed_storage "$@"
standalone=(docker compose "$@" -f "$standalone_storage_file" -f compose.rust-only.yaml)
set -- "$@" -f "$update_storage_file"
validator=("${base[@]}" run --rm --no-deps -T --pull never --entrypoint /usr/local/bin/galaris-backend rust-backend)
update_stage database-target
update_journal_command compose-database-target validate_target "$@"
if [[ "$application_state" == running ]]; then
    online_compose
    update_stage online-handover
    update_journal_command deploy-online online_update
    standalone=("${online_stack[@]}")
    update_stage documentation
    update_journal_command documentation-refresh refresh_documentation
    exit 0
fi
update_journal_command confirm-offline online_require_stopped "${base[@]:2}"
update_stage data-volume
prepare_legacy_storage() {
    installed_identity prepare >/dev/null
}
update_journal_command verify-installed-storage prepare_legacy_storage
update_journal_command check-data-volume check_storage

# The common fence stops all application traffic, synchronizes with native
# DbAdmin and removes the three stopped app containers without deleting volumes.
# A failed convergence keeps the fence, logs and stopped containers for recovery.
for service in ${GALARIS_UNUSED_SERVICES:-}; do
    containers=$(docker ps -aq --filter "label=com.docker.compose.project=${APP_NAME:-galaris}" --filter "label=com.docker.compose.service=$service")
    if [[ -n "$containers" ]]; then
        # Docker emits one identifier per line; split only that controlled output.
        docker stop $containers
        docker rm $containers
    fi
done
online_install
update_converge_application "$@"
start_standalone_runtime "$@"
