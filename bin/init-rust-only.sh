#!/usr/bin/env bash
# First source installation using only the standalone application image.
set -euo pipefail
cd "$(dirname "$0")/.."
source bin/update-journal.sh
source bin/init-rust-runtime.sh
source bin/init-rust-guards.sh
source bin/online-update.sh
update_journal_start
base=(docker compose "$@")
runtime=("${base[@]}" -f compose.rust-only.yaml)
update_stage initial-preflight
update_journal_command new-source-installation new_project
update_journal_command online-requirements online_require
update_stage pull
update_journal_command compose-pull "${runtime[@]}" pull --ignore-buildable
update_stage build
build=("${runtime[@]}" build)
if [[ "${APP_ENV:-prod}" != dev ]]; then build+=(--pull); fi
update_journal_command compose-build "${build[@]}"

# Derive both storage overlays without mounting the operator's data or letting
# Compose create a single volume until the complete model has been checked.
stage=$(mktemp -d artifacts/updates/initial.XXXXXX)
finish_initial() {
    local result=$1
    trap - EXIT
    rm -rf -- "$stage" || { echo 'Failed to remove initial configuration files.' >&2; [[ "$result" != 0 ]] || result=74; }
    update_journal_finish "$result"
}
trap 'finish_initial "$?"' EXIT
prepare_images() {
    source_image rust-backend >"$stage/rust"
}
update_stage initial-images
update_journal_command source-images prepare_images
rust=$(<"$stage/rust")
validator=(docker run --rm --pull never --network none --read-only -i --entrypoint /usr/local/bin/galaris-backend "$rust")
generate_mounts() {
    local identity
    identity=$(<"$stage/identity")
    if [[ ! "$identity" =~ ^[1-9][0-9]*:[1-9][0-9]*$ ]]; then
        echo 'A non-root data owner is required.' >&2
        return 2
    fi
    "${base[@]}" config --format json | "${validator[@]}" storage-compose "$identity" >"$stage/dbadmin.json" || return
    "${base[@]}" config --format json | "${validator[@]}" storage-compose-standalone "$identity" >"$stage/standalone.json" || return
    [[ -s "$stage/dbadmin.json" && -s "$stage/standalone.json" ]]
}
update_stage storage-mounts
update_journal_command fresh-layout fresh_layout
update_journal_command storage-compose generate_mounts
standalone=("${base[@]}" -f "$stage/standalone.json" -f compose.rust-only.yaml)
update_stage database-target
update_journal_command compose-database-target validate_target "$@" -f "$stage/dbadmin.json"
# Probe the database without mounting uninitialized storage subpaths.
cat >"$stage/empty.yaml" <<'YAML'
services:
  rust-backend:
    volumes: !override []
YAML
update_journal_command preflight-compose "${base[@]}" -f "$stage/empty.yaml" config --quiet
if [[ "$(<"$stage/database")" == external ]]; then
    update_journal_command external-database-preflight empty_database external
fi
update_stage initial-storage
update_journal_command dbadmin-fence mkdir -m 700 -- "$update_dbadmin_pending"
update_journal_command install-companion-mounts mv -T -- "$stage/dbadmin.json" "$update_storage_file"
update_journal_command install-standalone-mounts mv -T -- "$stage/standalone.json" "$standalone_storage_file"
standalone=("${base[@]}" -f "$standalone_storage_file" -f compose.rust-only.yaml)
if [[ "$(<"$stage/database")" == embedded ]]; then
    update_journal_command start-postgres "${base[@]}" up -d --no-deps --no-build --pull never --wait --wait-timeout 180 postgres
fi
update_stage initial-database
update_journal_command empty-database empty_database
update_stage data-volume
update_journal_command initialize-data-volume bash bin/init-data-volume.sh "$@" -f "$update_storage_file"
update_journal_command check-data-volume check_storage
online_install

# Run each credential initializer explicitly. Do not rely on the startup of
# either application service to provision a credential or verify a secret.
update_stage initial-credentials
for service in browser-secrets code-secrets; do
    update_journal_command "$service" "${base[@]}" run --rm --no-deps -T --pull never "$service"
done
set -- "$@" -f "$update_storage_file"
native=(docker compose "$@" run --rm --no-deps -T --pull never --entrypoint /usr/local/bin/galaris-backend rust-backend)
update_stage rust-schema
# The compatibility contract creates the Web Push identity in the same
# transaction as the application data. Verify it before admitting traffic.
update_journal_command rust-dbadmin-synchronize "${native[@]}" dbadmin synchronize --python-coexist
update_stage finalize-secrets
update_journal_command verify-internal-secrets bash bin/finalize-internal-secrets.sh "$@"
update_journal_command dbadmin-unfence rmdir -- "$update_dbadmin_pending"
start_standalone_runtime "$@"
