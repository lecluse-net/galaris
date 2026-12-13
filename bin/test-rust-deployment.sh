#!/usr/bin/env bash
# Opt-in image qualification. The Python 0.3.1 image only prepares historical
# data and verifies its isolated restore. No Python service is ever started.
# This exercises the deployed binaries, not the source updater or Git selection.
set -Eeuo pipefail
if [[ -z "${RUST_DBADMIN_LEGACY_IMAGE:-}" || -z "${RUST_DEPLOYMENT_TEST_IMAGE:-}" ||
      -z "${RUST_DEPLOYMENT_TEST_FRONT_IMAGE:-}" ]]; then
    echo 'Supply local RUST_DBADMIN_LEGACY_IMAGE (0.3.1), RUST_DEPLOYMENT_TEST_IMAGE and RUST_DEPLOYMENT_TEST_FRONT_IMAGE. Also requires local pgvector/pgvector:pg17.' >&2
    exit 2
fi
# Do not inherit a deployment's configuration or Docker project selection.
if [[ $# == 0 ]]; then
    exec env -i HOME="$HOME" PATH="$PATH" TMPDIR="${TMPDIR:-/tmp}" \
        RUST_DBADMIN_LEGACY_IMAGE="$RUST_DBADMIN_LEGACY_IMAGE" \
        RUST_DEPLOYMENT_TEST_IMAGE="$RUST_DEPLOYMENT_TEST_IMAGE" \
        RUST_DEPLOYMENT_TEST_FRONT_IMAGE="$RUST_DEPLOYMENT_TEST_FRONT_IMAGE" bash "$0" --isolated
fi
[[ $# == 1 && "$1" == --isolated ]] || exit 2
repo_dir=$(cd "$(dirname "$0")/.." && pwd)
image_id() {
    docker image inspect --format '{{.Id}}' -- "$1"
}
legacy_image=$(image_id "$RUST_DBADMIN_LEGACY_IMAGE")
rust_image=$(image_id "$RUST_DEPLOYMENT_TEST_IMAGE")
front_image=$(image_id "$RUST_DEPLOYMENT_TEST_FRONT_IMAGE")
postgres_image=$(image_id pgvector/pgvector:pg17)
docker run --rm --pull never --network none --read-only --entrypoint sh "$legacy_image" \
    -ec 'test "$(cat /opt/galaris-version)" = 0.3.1 && test -f /app/core/dbadmin/__main__.py'
owner=$(docker run --rm --pull never --network none --read-only --entrypoint sh "$legacy_image" \
    -ec 'printf "%s:%s" "$(id -u app)" "$(id -g app)"')
[[ "$owner" =~ ^[1-9][0-9]*:[1-9][0-9]*$ ]]
packaged_revision=$(docker run --rm --pull never --network none --read-only "$rust_image" documentation revision)
[[ "$packaged_revision" =~ ^[0-9a-f]{64}$ ]]
docker run --rm --pull never --network none --read-only \
    --volume "$repo_dir/docs:/prepared/docs:ro" \
    --volume "$repo_dir/project/decisions:/prepared/project/decisions:ro" \
    --volume "$repo_dir/project/plans:/prepared/project/plans:ro" \
    "$rust_image" documentation check --root /prepared --expected-revision "$packaged_revision" >/dev/null

umask 077
case_dir=$(mktemp -d "$TMPDIR/galaris-rust-deployment.XXXXXXXXXXXX")
cd "$case_dir"
project="galaris-rust-deployment-${case_dir##*.}"
project=${project,,}
export COMPOSE_PROJECT_NAME="$project"
base=(docker compose --env-file .env -f compose.fixture.yaml)
compose=("${base[@]}" -f storage.json)
tags=()
created=false
cleanup() {
    local result=$? tag
    trap - EXIT
    if "$created"; then
        if (( result != 0 )); then
            "${compose[@]}" logs --no-color --tail 40 rust-backend frontend postgres 2>&1 |
                awk -f "$repo_dir/bin/redact-update-log.awk" >&2 || true
        fi
        "${compose[@]}" down --volumes || { (( result != 0 )) || result=1; }
    fi
    for tag in "${tags[@]}"; do
        docker image rm "$tag" >/dev/null || { (( result != 0 )) || result=1; }
    done
    cd "$repo_dir"
    rm -rf -- "$case_dir"
    exit "$result"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
trap 'echo "Rust deployment test failed at line $LINENO" >&2' ERR

# Compose uses private tags. Verify created containers against the immutable IDs.
for item in rust frontend postgres; do
    case "$item" in
        rust) id=$rust_image ;;
        frontend) id=$front_image ;;
        postgres) id=$postgres_image ;;
    esac
    tag="$project:$item"
    if docker image inspect "$tag" >/dev/null 2>&1; then exit 2; fi
    docker image tag "$id" "$tag"
    tags+=("$tag")
done
cat > .env <<EOF
APP_NAME=$project
POSTGRES_USER=rust_test
POSTGRES_DB=rust_test
POSTGRES_PASSWORD=synthetic-rust-test-pg-key
ENCRYPTION_MASTER_KEY=synthetic legacy master passphrase 01
EOF
printf 'synthetic-browser-credential-not-for-real-usage\n' > browser-token
chmod 644 browser-token
cat > compose.fixture.yaml <<'YAML'
services:
    postgres:
        image: ${APP_NAME}:postgres
        environment:
            POSTGRES_DB: ${POSTGRES_DB}
            POSTGRES_USER: ${POSTGRES_USER}
            POSTGRES_PASSWORD: ${POSTGRES_PASSWORD}
        healthcheck:
            test: ["CMD", "pg_isready", "-h", "127.0.0.1", "-U", "rust_test", "-d", "rust_test"]
            interval: 1s
            timeout: 2s
            retries: 45
    rust-backend:
        image: ${APP_NAME}:rust
        read_only: true
        volumes:
            - ./browser-token:/run/galaris-browser/token:ro
        environment:
            APP_ENV: test
            APP_HOST: http://localhost:8484
            APP_NAME: ${APP_NAME}
            WEBRTC_TURN_MODE: disabled
            POSTGRES_HOST: postgres
            POSTGRES_DB: ${POSTGRES_DB}
            POSTGRES_USER: ${POSTGRES_USER}
            POSTGRES_PASSWORD: ${POSTGRES_PASSWORD}
            ENCRYPTION_MASTER_KEY: ${ENCRYPTION_MASTER_KEY}
            DB_LOCK_TIMEOUT_MS: "1000"
        healthcheck:
            test: ["CMD", "curl", "--fail", "--silent", "http://127.0.0.1:8000/api/health/ready"]
            interval: 2s
            timeout: 4s
            retries: 60
    frontend:
        image: ${APP_NAME}:frontend
        environment:
            GALARIS_BACKEND_MODE: rust
            APP_NAME: ${APP_NAME}
        depends_on:
            rust-backend:
                condition: service_healthy
networks:
    default:
        name: ${APP_NAME}-net
        internal: true
volumes:
    rollback:
        name: ${APP_NAME}-rollback
    files:
        name: ${APP_NAME}-files
YAML
# The renderer consumes the historical mount declaration, without defining
# a legacy service in the running stack.
printf '%s\n' '{"services":{"backend":{"volumes":[{"type":"volume","source":"files","target":"/data"}]}}}' |
    docker run --rm -i --pull never --network none --read-only "$rust_image" \
        storage-compose-standalone "$owner" > storage.json
if docker network inspect "$project-net" >/dev/null 2>&1 ||
   docker volume inspect "$project-rollback" >/dev/null 2>&1 ||
   docker volume inspect "$project-files" >/dev/null 2>&1; then exit 2; fi
created=true
"${compose[@]}" up -d --no-build --pull never --wait --wait-timeout 60 postgres
test "$(docker inspect --format '{{.Image}}' "$("${compose[@]}" ps -q postgres)")" = "$postgres_image"
db() {
    "${compose[@]}" exec -T postgres psql -XAt -U rust_test -v ON_ERROR_STOP=1 "$@"
}
legacy_dbadmin() {
    docker run --rm --pull never --network "$project-net" --tmpfs /scratch:mode=1777 \
        --mount "type=volume,source=$project-${2:-files},target=/data" \
        -e TMPDIR=/scratch -e APP_ENV=test -e LOGURU_LEVEL=WARNING -e LOGFIRE_TOKEN= -e LOGFIRE_SEND_TO_LOGFIRE=false \
        -e POSTGRES_HOST=postgres -e "POSTGRES_DB=$1" -e POSTGRES_USER=rust_test \
        -e POSTGRES_PASSWORD=synthetic-rust-test-pg-key \
        -e GALARIS_FILE_ROOT=/data/files \
        -e 'ENCRYPTION_MASTER_KEY=synthetic legacy master passphrase 01' \
        --entrypoint python -w /app "$legacy_image" -m core.dbadmin synchronize --mode test
}
docker run --rm --pull never --network none --user 0:0 \
    --mount "type=volume,source=$project-files,target=/data" \
    --entrypoint sh "$legacy_image" -ec 'mkdir -p /data/files; chown app:app /data /data/files'
legacy_dbadmin rust_test >/dev/null
password_hash=$(docker run --rm --pull never --network none --entrypoint python "$legacy_image" \
    -c 'from pwdlib.hashers.bcrypt import BcryptHasher; print(BcryptHasher().hash("Synthetic!Migration78"))')
legacy_table=$(db -d rust_test -c "SELECT CASE
    WHEN to_regclass('public.tasks') IS NOT NULL AND to_regclass('public.work') IS NULL THEN 'tasks'
    WHEN to_regclass('public.work') IS NOT NULL AND to_regclass('public.tasks') IS NULL THEN 'work'
    ELSE 'invalid' END")
[[ "$legacy_table" == tasks || "$legacy_table" == work ]]
db -d rust_test -v work_table="$legacy_table" -v password_hash="$password_hash" <<'SQL' >/dev/null
INSERT INTO public.params(name,value) VALUES ('SYNTHETIC_DEPLOYMENT_MARKER', 'retained');
INSERT INTO public.:"work_table" (id, label, status, ai, cost)
VALUES ('00000000-0000-4000-8000-00000000daa1', 'Synthetic restored work', 'SUCCESS', true, 0);
INSERT INTO public.users (email, display_name, hashed_password, is_active, language)
VALUES ('migration@example.com', 'Synthetic operator', :'password_hash', true, 'en');
INSERT INTO public.assignments (user_id, role_id, is_default)
SELECT u.id, r.id, true FROM public.users u CROSS JOIN public.roles r
WHERE u.email = 'migration@example.com' AND r.code = 'admin';
INSERT INTO public.titles (label, gender) VALUES ('Synthetic Upgrade Agent', 'N');
INSERT INTO public.agents (code, first_name, last_name, user_id, title_id)
SELECT 'synthetic_upgrade_agent', 'Synthetic', 'Upgrade', u.id, t.id
FROM public.users u CROSS JOIN public.titles t
WHERE u.email = 'migration@example.com' AND t.label = 'Synthetic Upgrade Agent';
INSERT INTO public.connections (tool_id, agent_id, active)
SELECT s.id, a.id, false FROM public.tools s CROSS JOIN public.agents a
WHERE s.code = 'agent_admin' AND a.code = 'synthetic_upgrade_agent';
INSERT INTO public.connection_params (connection_id, param_name, param_value)
SELECT c.id, 'tools.management_scope', 'team' FROM public.connections c
JOIN public.tools s ON s.id = c.tool_id JOIN public.agents a ON a.id = c.agent_id
WHERE s.code = 'agent_admin' AND a.code = 'synthetic_upgrade_agent';
SQL
work_identity() {
    db -d "$1" -v work_table="$2" <<'SQL'
SELECT id, label, status::text FROM public.:"work_table"
WHERE id='00000000-0000-4000-8000-00000000daa1';
SQL
}
signing_key() {
    db -d "$1" -c "SELECT value FROM public.params WHERE name='AUTH_SECRET_KEY'"
}
operator_grant() {
    db -d "$1" -c "SELECT u.id, r.id, r.code FROM public.users u
        JOIN public.assignments a ON a.user_id=u.id JOIN public.roles r ON r.id=a.role_id
        WHERE u.email='migration@example.com' AND a.is_default AND a.deleted_at IS NULL"
}
identity=$(work_identity rust_test "$legacy_table")
key=$(signing_key rust_test)
grant=$(operator_grant rust_test)
[[ -n "$identity" && -n "$key" && "$grant" == *'|admin' ]]
legacy_service_identity=$(db -d rust_test -c "SELECT s.id,c.id,c.active,p.param_value
    FROM public.tools s JOIN public.connections c ON s.id=c.tool_id
    JOIN public.agents a ON a.id=c.agent_id JOIN public.connection_params p ON p.connection_id=c.id
    WHERE s.code='agent_admin' AND a.code='synthetic_upgrade_agent' AND p.param_name='tools.management_scope'")
[[ "$legacy_service_identity" == *'|f|team' ]]
current_service_identity() {
    db -d rust_test -c "SELECT s.id,c.id,c.active,p.param_value
        FROM public.services s JOIN public.connections c ON s.id=c.service_id
        JOIN public.agents a ON a.id=c.agent_id JOIN public.connection_params p ON p.connection_id=c.id
        WHERE s.code='agent' AND a.code='synthetic_upgrade_agent' AND p.param_name='services.management_scope'"
}
"${compose[@]}" exec -T postgres pg_dump -Fc -U rust_test rust_test > before.dump

# Snapshot the matching legacy file store as well as the database. A restore
# must never start the old image against a migrated database or changed data.
docker run --rm --pull never --network none --user 0:0 \
    --mount "type=volume,source=$project-files,target=/data,readonly" \
    --mount "type=volume,source=$project-rollback,target=/restore" \
    --entrypoint sh "$rust_image" -ec 'cp -a /data/. /restore/'
docker run --rm --pull never --network none --user 0:0 \
    --mount "type=volume,source=$project-files,target=/data" \
    -e GALARIS_VOLUME_OWNER="$owner" "$rust_image" dbadmin init-data-volume

native() {
    "${compose[@]}" run --rm --no-deps -T --pull never rust-backend "$@"
}
sync_catalogue() {
    native dbadmin synchronize --mode test "$@"
}
# The same PostgreSQL session lock must fence migration before any write.
(
    coproc HOLDER {
        { printf 'SELECT pg_advisory_lock(6749151842021806167);\n\\echo held\n'
          timeout 90s cat
        } | "${compose[@]}" exec -T postgres psql -XqAt -U rust_test -d rust_test -v ON_ERROR_STOP=1
    }
    holder_pid=$HOLDER_PID
    input=${HOLDER[1]}
    output=${HOLDER[0]}
    release_lock() {
        printf '\\q\n' >&"$input" 2>/dev/null || true
        exec {input}>&-
        wait "$holder_pid" || true
    }
    trap release_lock EXIT
    while IFS= read -r -t 10 line <&"$output"; do
        [[ "$line" == held ]] && break
    done
    [[ "${line:-}" == held ]]
    status=0
    sync_catalogue > lock.log 2>&1 || status=$?
    test "$status" = 1
    grep -q 'SQLSTATE 55P03' lock.log
    test -z "$("${compose[@]}" ps --all --quiet rust-backend frontend)"
    test "$(work_identity rust_test "$legacy_table")" = "$identity"
    test "$(signing_key rust_test)" = "$key"
)

check_migration() {
    test "$(work_identity rust_test work)" = "$identity"
    test "$(signing_key rust_test)" = "$key"
    test "$(operator_grant rust_test)" = "$grant"
    test "$(current_service_identity)" = "$legacy_service_identity"
    test "$(db -d rust_test -c "SELECT value FROM public.params WHERE name='SYNTHETIC_DEPLOYMENT_MARKER'")" = retained
}
start_runtime() {
    native dbadmin verify-internal-secrets
    "${compose[@]}" up -d --no-build --pull never --wait --wait-timeout 180 rust-backend frontend
    for service in rust-backend frontend; do
        case "$service" in
            rust-backend) expected_image=$rust_image ;;
            frontend) expected_image=$front_image ;;
        esac
        test "$(docker inspect --format '{{.Image}}' "$("${compose[@]}" ps -q "$service")")" = "$expected_image"
    done
    "${compose[@]}" exec -T frontend wget -q -O /dev/null http://127.0.0.1:8484/api/health/ready
}
refresh() {
    "${compose[@]}" exec -T rust-backend galaris-backend documentation refresh --expected-revision "$1"
}
index_state() {
    db -d rust_test -c "SELECT count(*), md5(string_agg(fingerprint, ',' ORDER BY fingerprint))
        FROM public.documentation_passages"
}
sync_catalogue > initial.json
grep -q '"verdict":"converged"' initial.json
check_migration
start_runtime
refresh "$packaged_revision" > refresh.json
grep -Fq "\"content_revision\":\"$packaged_revision\"" refresh.json
indexed_count=$(sed -n 's/.*"indexed_passages":[[:space:]]*\([0-9]*\).*/\1/p' refresh.json)
[[ "$indexed_count" =~ ^[1-9][0-9]*$ ]]
initial_index=$(index_state)
[[ "$initial_index" == "$indexed_count|"* ]]

# Only the intended subpaths are available to the non-root server. Standalone
# owns Chat cleanup, including the lock shared with historical installations.
rust_container=$("${compose[@]}" ps -q rust-backend)
test "$(docker inspect --format '{{.Config.User}}' "$rust_container")" = "$owner"
test "$(docker inspect --format '{{range .Mounts}}{{println .Destination}}{{end}}' "$rust_container" |
    grep -E '^/data(/|$)' | sort)" = $'/data/chat\n/data/files\n/data/memory\n/data/plugins/catalog\n/data/service-catalog\n/data/skills\n/data/thumbnails'
"${compose[@]}" exec -T rust-backend sh -ec '
    test -w /data/chat/.capacity.lock
    test -w /data/skills
    probe=$(mktemp /data/skills/.deployment-XXXXXX)
    printf "package" > "$probe"
    test "$(cat "$probe")" = package
    rm -- "$probe"
'
for binding in disk:files/.store-uuid memory-legacy:memory/.memory-store-uuid; do
    expected=$(db -d rust_test -c "SELECT id FROM public.file_stores WHERE code='${binding%%:*}'")
    [[ -n "$expected" ]]
    test "$("${compose[@]}" exec -T rust-backend cat "/data/${binding#*:}")" = "$expected"
done

# Use an independent curl client on the internal network, so the proxy can
# also be exercised while the application container is stopped.
client() {
    docker run --rm --pull never --network "$project-net" --read-only -i \
        --entrypoint curl "$rust_image" --max-time 15 -sS -H 'Host: localhost:8484' "$@"
}
api=http://frontend:8484/api
status_code() {
    client -o /dev/null -w '%{http_code}' "$@"
}
code=$(status_code "$api/dashboard")
[[ "$code" == 401 || "$code" == 403 ]]
login=$(client --fail -H 'Content-Type: application/json' --data-binary @- "$api/auth/login-json" <<'JSON'
{"email":"migration@example.com","password":"Synthetic!Migration78"}
JSON
)
token=$(sed -n 's/.*"access_token":"\([^"]*\)".*/\1/p' <<<"$login")
test -n "$token"
authenticated() {
    printf 'Authorization: Bearer %s\n' "$token" | client --fail -H @- "$@"
}
authenticated "$api/auth/me" | grep -F '"email":"migration@example.com"' >/dev/null
client --fail "$api/auth/registration-status" | grep -F '"initial_admin_required":false' >/dev/null
authenticated "$api/authorize/my-privileges" >/dev/null
authenticated "$api/dashboard" | grep -F '"totals"' >/dev/null
authenticated "$api/llm-providers/catalog" >/dev/null
for i in 1 2; do
    test "$(authenticated -o /dev/null -w '%{http_code}' -X PUT "$api/auth/me/help-dismissals/synthetic")" = 204
done
test "$(authenticated "$api/auth/me/help-dismissals")" = '["synthetic"]'

# There is one upstream for all API routes. Probe public, authenticated,
# mutating and inference calls, without relying on a historical route list.
"${compose[@]}" stop rust-backend
for request in GET:health/ready GET:dashboard POST:auth/login-json PUT:auth/me POST:llm/openai/responses; do
    code=$(status_code -X "${request%%:*}" "$api/${request#*:}")
    [[ "$code" == 502 || "$code" == 504 ]]
done
"${compose[@]}" stop frontend
reference_state() {
    db -d rust_test -c "SELECT md5(string_agg(code, ',' ORDER BY code)) FROM public.privileges;
        SELECT md5(string_agg(role_id::text || ':' || privilege_id::text, ',' ORDER BY role_id, privilege_id))
        FROM public.role_privileges;"
}
initial_reference=$(reference_state)
sync_catalogue > replay.json
grep -q '"schema_changed":false' replay.json
grep -q '"verdict":"converged"' replay.json
check_migration
test "$(reference_state)" = "$initial_reference"
start_runtime
refresh "$packaged_revision" >/dev/null
test "$(index_state)" = "$initial_index"
authenticated "$api/auth/me" | grep -F '"email":"migration@example.com"' >/dev/null

# An outdated expected revision must not replace the last verified index.
wrong_revision=$(printf '%064d' 0)
if refresh "$wrong_revision" > mismatch.log 2>&1; then
    echo 'Documentation refresh accepted an unexpected source revision.' >&2
    exit 1
fi
grep -q 'The running documentation differs from the prepared sources.' mismatch.log
test "$(index_state)" = "$initial_index"
"${compose[@]}" stop frontend rust-backend

# Exercise fresh application convergence separately. Do not mount the migrated
# store into this database: storage identities belong to their original DB.
db -d postgres -c 'CREATE DATABASE rust_fresh' >/dev/null
fresh() {
    "${base[@]}" run --rm --no-deps -T --pull never -e POSTGRES_DB=rust_fresh rust-backend dbadmin "$@"
}
fresh synchronize --mode test | grep '"verdict":"converged"' >/dev/null
fresh verify-internal-secrets
fresh_key=$(signing_key rust_fresh)
[[ -n "$fresh_key" && "$fresh_key" != "$key" ]]
fresh synchronize --mode test | grep '"schema_changed":false' >/dev/null
test "$(signing_key rust_fresh)" = "$fresh_key"

# Restore to an independent database and volume before invoking the older CLI.
db -d postgres -c 'CREATE DATABASE rust_rollback' >/dev/null
"${compose[@]}" exec -T postgres pg_restore --exit-on-error -U rust_test -d rust_rollback < before.dump
legacy_dbadmin rust_rollback rollback >/dev/null
test "$(work_identity rust_rollback "$legacy_table")" = "$identity"
test "$(signing_key rust_rollback)" = "$key"
test "$(operator_grant rust_rollback)" = "$grant"
printf 'PASS: Python 0.3.1 (%s) to Rust (%s) and frontend (%s). Verified lock, identities, proxy, %s indexed passages, replay, fresh catalogue and restore.\n' \
    "$legacy_image" "$rust_image" "$front_image" "$indexed_count"
