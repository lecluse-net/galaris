#!/usr/bin/env bash
# Called under the update lock. Only the standard embedded service is eligible.
set -Eeuo pipefail
source bin/maintenance-json.sh
action=$1
shift
compose=(docker compose "$@")
fail() { echo "$*" >&2; exit 2; }
trap 'echo "Embedded PostgreSQL upgrade failed at ${BASH_SOURCE[0]}:$LINENO" >&2' ERR

# Do not send rendered credentials or docker inspect output to the journal.
[[ $action == stopped || $action == running || $action == migrate ]] || fail 'Invalid PostgreSQL upgrade phase.'
id=$("${compose[@]}" ps --all --quiet postgres)
[[ $id =~ ^[0-9a-f]{64}$ ]] || fail 'Expected one installed PostgreSQL container.'
metadata=$({
    "${compose[@]}" config --format json || exit
    docker inspect "$id" || exit
} | maintenance_json -ser '
    .[0] as $config | .[1][0] as $pg | $config.services.postgres as $target |
    ($pg.Config.Env | map(split("=") | {(.[0]): (.[1:] | join("="))}) | add) as $env |
    $config.volumes.postgres_data.name as $volume |
    if $target.image != "pgvector/pgvector:pg19@sha256:982950097fbc56a7e66f3e2a064d767c7421bd58cf879d9ea1e4be403e2bb837" or
       $pg.Config.Labels["com.docker.compose.project"] != $config.name or
       $pg.Config.Labels["com.docker.compose.service"] != "postgres" or
       $pg.Config.Labels["com.docker.compose.oneoff"] != "False" or
       ($target.volumes | length) != 1 or $target.volumes[0].source != "postgres_data" or
       $target.volumes[0].target != "/var/lib/postgresql" or
       $target.volumes[0].type != "volume" or $target.volumes[0].volume.subpath != null or
       ($pg.Mounts | length) != 1 or $pg.Mounts[0].Type != "volume" or
       $pg.Mounts[0].Name != $volume or $pg.Mounts[0].RW != true or
       $pg.Mounts[0].Destination != (if $env.PG_MAJOR == "17" then "/var/lib/postgresql/data" else "/var/lib/postgresql" end) or
       $env.PGDATA != (if $env.PG_MAJOR == "17" then "/var/lib/postgresql/data" else "/var/lib/postgresql/"+$env.PG_MAJOR+"/docker" end) or
       ($pg.Config.Image != ("pgvector/pgvector:pg"+$env.PG_MAJOR) and
        $pg.Config.Image != ({
          "17": "pgvector/pgvector:1.0.0-pg17@sha256:5b07d56d9dff59b4dcfa6bb385f1870c9c4a2f30389bab4444e8d361e0739061",
          "18": "pgvector/pgvector:1.0.0-pg18@sha256:63e9cea029fb69c2afb405eadc3e39e40d0619028d7745d203c04fd3352d3f2d",
          "19": $target.image
        }[$env.PG_MAJOR])) or
       any(["POSTGRES_DB","POSTGRES_USER","POSTGRES_PASSWORD"][]; . as $key | $env[$key] != $target.environment[$key])
    then error("Installed PostgreSQL identity, storage or settings differ from Compose") end |
    [$env.PG_MAJOR,$pg.State.Status,$pg.Image,$volume,$env.POSTGRES_USER,$pg.Config.Labels["com.docker.compose.project.working_dir"]]
    | if all(.[]; type=="string" and length>0 and (test("[[:cntrl:]]")|not)) then .[] else error("Invalid PostgreSQL metadata") end
')
mapfile -t fields <<< "$metadata"
major=${fields[0]} state=${fields[1]} image=${fields[2]} volume=${fields[3]} role=${fields[4]}
[[ ${fields[5]} -ef "$PWD" && $volume =~ ^[a-zA-Z0-9_.-]+$ ]] || fail 'Unexpected PostgreSQL project or volume.'
[[ $major != 19 ]] || exit 0
[[ $major == 17 || $major == 18 ]] || fail "Unsupported embedded PostgreSQL source: $major"
if [[ $action == running || $state != exited ]]; then
    fail "PostgreSQL $major to 19 requires an offline upgrade. Back up the installation, then run make stop and make update."
fi
[[ $action == migrate ]] || exit 0

# Run pg_upgrade without networking. Use the actual installed image for the old
# server binaries and extensions, even when their original tag has moved.
upgrade_cluster() {
    set -Eeuo pipefail
    local major=$1 role=$2 root=/var/lib/postgresql
    local old=$root bin=/usr/lib/postgresql/$major/bin control stage checksum
    if [[ $major == 18 ]]; then old=$root/18/docker; fi
    trap 'echo "PostgreSQL copy failed at upgrade_cluster:$LINENO" >&2' ERR
    [[ -d $old && ! -L $old && ! -L $root/18 && $(<"$old/PG_VERSION") == "$major" ]]
    [[ ! -e $old/postmaster.pid ]] || { echo 'Old PostgreSQL cluster is busy.' >&2; exit 1; }
    control=$(LC_ALL=C "$bin/pg_controldata" "$old")
    grep -Eq '^Database cluster state: +shut down$' <<< "$control"
    local fingerprint
    fingerprint=$(sha256sum "$old/global/pg_control" | cut -d ' ' -f1)
    if [[ -e $root/19 || -L $root/19 ]]; then
        # A retry can land between the atomic rename and Compose recreation.
        [[ ! -L $root/19 && -f $root/19/.galaris-source &&
            $(<"$root/19/.galaris-source") == "$fingerprint" &&
            $(<"$root/19/docker/PG_VERSION") == 19 ]] ||
            { echo 'Refusing to overwrite an existing PostgreSQL 19 directory.' >&2; exit 1; }
        echo 'Resuming the completed PostgreSQL copy.'
        return
    fi
    case "$(awk '/^Data page checksum version:/{print $NF}' <<< "$control")" in
        0) checksum=--no-data-checksums ;;
        1) checksum=--data-checksums ;;
        *) echo 'Unrecognized PostgreSQL checksum setting.' >&2; exit 1 ;;
    esac
    # Keep enough room for at least the database files before starting a copy.
    local needed available
    needed=$(du -sk "$old/base" | cut -f1)
    available=$(df -Pk "$root" | awk 'END {print $4}')
    if (( available < needed )); then
        echo "Insufficient space on PostgreSQL volume ($available KiB free, at least $needed KiB required)." >&2
        exit 1
    fi
    cd /work
    stage=$(mktemp -d "$root/.galaris-upgrade.XXXXXXXX")
    trap 'result=$?; if [[ -d $stage ]]; then rm -rf -- "$stage" || echo "Failed to clean PostgreSQL staging directory $stage" >&2; fi; exit "$result"' EXIT
    initdb -D "$stage/docker" -U "$role" "$checksum" --auth-local=trust --auth-host=scram-sha-256
    pg_upgrade --copy -b "$bin" -d "$old" -D "$stage/docker" -U "$role" || {
        local status=$? log
        # The staging directory is disposable. Forward server errors, never
        # dump role definitions, SQL statements or entire upgrade logs.
        for log in "$stage"/docker/pg_upgrade_output.d/*/log/*.log; do
            [[ -f $log ]] || continue
            awk '/(FATAL|PANIC|ERROR|error):/ {print FILENAME ": " $0}' "$log" ||
                echo "Could not read pg_upgrade diagnostics from $log" >&2
        done
        echo "pg_upgrade failed at upgrade_cluster:$LINENO (exit $status)." >&2
        exit "$status"
    }
    cp "$old/pg_hba.conf" "$old/pg_ident.conf" "$stage/docker/"
    sha256sum "$old/global/pg_control" | cut -d ' ' -f1 > "$stage/.galaris-source"
    sync -f "$stage"
    mv -T "$stage" "$root/19"
    sync -f "$root"
    trap - EXIT
}

docker volume inspect "$volume" --format '{{.Name}}'
users=$(docker ps --filter "volume=$volume" --quiet)
[[ -z $users ]] || fail 'PostgreSQL volume is still in use.'
"${compose[@]}" pull --policy missing postgres
target=$(docker image inspect --format '{{.Id}}' pgvector/pgvector:pg19@sha256:982950097fbc56a7e66f3e2a064d767c7421bd58cf879d9ea1e4be403e2bb837)
echo "Copying PostgreSQL $major to 19. The old cluster will be retained."
docker run --rm --pull never --network none --entrypoint tar "$image" \
    -C / -cf - "usr/lib/postgresql/$major" "usr/share/postgresql/$major" |
    docker run --rm --pull never --network none -i --entrypoint bash \
        --mount "type=volume,source=$volume,target=/var/lib/postgresql,volume-nocopy" \
        "$target" -ec '
            tar -C / -xf -
            install -d -o postgres -m 700 /work
            exec gosu postgres bash -c "$1" -- "$2" "$3"
        ' -- "$(declare -f upgrade_cluster); upgrade_cluster \"\$@\"" "$major" "$role"
"${compose[@]}" up -d --no-deps --no-build --pull never --wait --wait-timeout 180 postgres
"${compose[@]}" exec -T postgres sh -ec '
    version=$(psql -XAt -v ON_ERROR_STOP=1 -U "$POSTGRES_USER" -d postgres -c "SHOW server_version_num")
    test "$((version / 10000))" = 19
'
