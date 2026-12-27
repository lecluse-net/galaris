#!/usr/bin/env bash
# Exercise the real production installation with new, disposable Docker volumes.
set -euo pipefail
cd "$(dirname "$0")/.."
source_root=$PWD
source bin/validation-source.sh
mkdir -p artifacts/install
run_dir=$(mktemp -d "$source_root/artifacts/install/run.XXXXXX")
snapshot="$run_dir/source"
project="galaris-install-${run_dir##*.}"
project=${project,,}
port=${INSTALL_TEST_PORT:-18484}
validation_archive "$source_root" "$run_dir/source.tar"
git clone --quiet --shared --no-checkout "$source_root" "$snapshot"
tar -xf "$run_dir/source.tar" -C "$snapshot"
cd "$snapshot"
# Do not inherit the operator's deployment settings into the disposable stack.
unset APP_NAME APP_ENV INSTALL_PORT VERSION RELEASE_DIR GIT_UPDATE MAKEOVERRIDES COMPOSE_FILE COMPOSE_PROJECT_NAME
for setting in ${!POSTGRES_@} ${!WEBRTC_TURN_@}; do unset "$setting"; done
export MAKEFLAGS=
compose=(docker compose -p "$project" -f compose.yaml -f compose.postgres.yaml -f compose.turn.yaml -f compose.ssh.yaml --profile ssh -f compose.override.yaml)
cleanup() {
    local status=$?
    "${compose[@]}" logs --no-color back > "$run_dir/backend.log" 2>&1 || true
    "${compose[@]}" down --volumes --remove-orphans --rmi local > "$run_dir/cleanup.log" 2>&1 || true
    if (( status != 0 )); then
        printf 'FAIL: installation test (exit %s); inspect logs in %s\n' "$status" "$run_dir" | tee "$run_dir/summary.txt"
    fi
}
printf 'Installation test: %s\n' "$run_dir"
make install POSTGRES_MODE=embedded INSTALL_PORT="$port" > "$run_dir/install.log" 2>&1
sed -i "s/^APP_NAME=.*/APP_NAME=$project/" .env
# TURN uses host networking: reserve separate test ports from deployed instances.
printf '\nWEBRTC_TURN_PORT=13479\nWEBRTC_TURN_MIN_PORT=57000\nWEBRTC_TURN_MAX_PORT=57100\n' >> .env
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
if make start > "$run_dir/uninitialized.log" 2>&1; then
    echo 'Start initialized a new installation.' >&2
    exit 1
fi
grep -q 'make update' "$run_dir/uninitialized.log"
# Fresh-install preflight forbids pre-existing project networks. Give Compose
# its own small test subnets outside the Rust test pool (10.253.240–247).
slot=$(( ($$ % 32) * 4 ))
printf '\nnetworks:\n' >> compose.override.yaml
for network in galaris_net executor_net browser_egress; do
    printf '  %s:\n    ipam:\n      config:\n        - subnet: 10.253.%d.%d/28\n' \
        "$network" "$((248 + slot / 16))" "$((16 * (slot % 16)))" >> compose.override.yaml
    slot=$((slot + 1))
done
make update > "$run_dir/update.log" 2>&1
# Credentials survive in their volumes. No initializer should remain in the project.
initializers=$("${compose[@]}" ps --all --quiet browser-secrets code-secrets)
if [[ -n "$initializers" ]]; then
    echo "Credential initialization left containers in the runtime project." >&2
    exit 1
fi
installed_schema() {
    "${compose[@]}" exec -T postgres sh -ec 'psql -XAt -v ON_ERROR_STOP=1 -U "$POSTGRES_USER" -d "$POSTGRES_DB"' <<'SQL'
SELECT 'public.users'::regclass::oid WHERE to_regnamespace('galaris_migration') IS NULL
    AND to_regclass('public.dbadmin_runs') IS NULL AND to_regclass('public.dbadmin_actions') IS NULL;
SQL
}
major=$("${compose[@]}" exec -T postgres sh -ec 'psql -XAt -v ON_ERROR_STOP=1 -U "$POSTGRES_USER" -d "$POSTGRES_DB" -c "SHOW server_version_num"')
[[ $((major / 10000)) == 19 ]]
before=$(installed_schema)
[[ "$before" -gt 0 ]]
curl --fail --silent "http://localhost:$port/api/health/ready" > "$run_dir/ready.json"
curl --fail --silent "http://localhost:$port/" > "$run_dir/index.html"
"${compose[@]}" exec -T browser-executor node --input-type=module - "http://localhost:$port" \
    < bin/test-initial-admin.mjs > "$run_dir/initial-admin.log" 2>&1
"${compose[@]}" ps --all --quiet | sort > "$run_dir/before.ids"
make stop > "$run_dir/stop.log" 2>&1
make start > "$run_dir/restart.log" 2>&1
"${compose[@]}" ps --all --quiet | sort > "$run_dir/after.ids"
cmp "$run_dir/before.ids" "$run_dir/after.ids"
after=$(installed_schema)
[[ "$after" == "$before" ]]
curl --fail --silent "http://localhost:$port/api/health/ready" > "$run_dir/restarted-ready.json"
echo 'PASS: fresh installation, first administrator registration/login, HTTP readiness and stop/start preserving containers.' | tee "$run_dir/summary.txt"
