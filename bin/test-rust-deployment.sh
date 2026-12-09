#!/usr/bin/env bash
# Qualify the source-update recipe against exact local backend images and disposable data.
set -Eeuo pipefail
repo_dir=$(cd "$(dirname "$0")/.." && pwd)
usage() {
    echo 'Set RUST_DBADMIN_LEGACY_IMAGE to local Python 0.3.1 and RUST_DEPLOYMENT_TEST_{IMAGE,PYTHON_IMAGE,FRONT_IMAGE} to local candidate images.' >&2
    exit 2
}
[[ -n "${RUST_DBADMIN_LEGACY_IMAGE:-}" && -n "${RUST_DEPLOYMENT_TEST_IMAGE:-}" &&
   -n "${RUST_DEPLOYMENT_TEST_PYTHON_IMAGE:-}" && -n "${RUST_DEPLOYMENT_TEST_FRONT_IMAGE:-}" ]] || usage

# Do not inherit a deployment's configuration or Docker project selection.
if [[ "${1:-}" != --isolated ]]; then
    exec env -i HOME="$HOME" PATH="$PATH" TMPDIR="${TMPDIR:-/tmp}" \
        RUST_DBADMIN_LEGACY_IMAGE="$RUST_DBADMIN_LEGACY_IMAGE" \
        RUST_DEPLOYMENT_TEST_IMAGE="$RUST_DEPLOYMENT_TEST_IMAGE" \
        RUST_DEPLOYMENT_TEST_PYTHON_IMAGE="$RUST_DEPLOYMENT_TEST_PYTHON_IMAGE" \
        RUST_DEPLOYMENT_TEST_FRONT_IMAGE="$RUST_DEPLOYMENT_TEST_FRONT_IMAGE" bash "$0" --isolated
fi
[[ $# == 1 ]] || usage

legacy_image=$(docker image inspect --format '{{.Id}}' -- "$RUST_DBADMIN_LEGACY_IMAGE")
rust_image=$(docker image inspect --format '{{.Id}}' -- "$RUST_DEPLOYMENT_TEST_IMAGE")
python_image=$(docker image inspect --format '{{.Id}}' -- "$RUST_DEPLOYMENT_TEST_PYTHON_IMAGE")
front_image=$(docker image inspect --format '{{.Id}}' -- "$RUST_DEPLOYMENT_TEST_FRONT_IMAGE")
docker image inspect pgvector/pgvector:pg17 >/dev/null
docker run --rm --pull never --network none --read-only --entrypoint sh "$legacy_image" \
    -ec 'test "$(cat /opt/galaris-version)" = 0.3.1 && test -f /app/core/dbadmin/__main__.py'
docker run --rm --pull never --network none --read-only --entrypoint sh "$rust_image" \
    -ec 'test -x /usr/local/bin/galaris-backend && ! command -v atlas'
docker run --rm --pull never --network none --read-only --entrypoint sh "$python_image" \
    -ec '! command -v atlas && test ! -f /app/core/dbadmin/__main__.py'
packaged_revision=$(docker run --rm --pull never --network none --read-only \
    --entrypoint python "$python_image" -m app.documentation revision)
[[ "$packaged_revision" =~ ^[0-9a-f]{64}$ ]]

mkdir -p "$TMPDIR"
case_dir=$(mktemp -d "$TMPDIR/galaris-rust-deployment.XXXXXX")
project="galaris-rust-deployment-${case_dir##*.}"
project=${project,,}
fixture_tags=("$project:python" "$project:rust" "$project:frontend")
export COMPOSE_PROJECT_NAME="$project"
compose=(docker compose --env-file "$case_dir/.env" -f "$case_dir/compose.fixture.yaml")
cleanup() {
    local result=$?
    trap - EXIT
    if [[ -f "$case_dir/compose.fixture.yaml" ]]; then
        if (( result != 0 )); then
            tail -n 40 "$case_dir"/update.log 2>/dev/null || true
            "${compose[@]}" logs --no-color --tail 40 backend rust-backend frontend postgres >&2 || true
        fi
        "${compose[@]}" down --volumes --rmi local || { (( result != 0 )) || result=1; }
    fi
    for tag in "${fixture_tags[@]}"; do
        if docker image inspect "$tag" >/dev/null 2>&1; then
            docker image rm "$tag" >/dev/null || { (( result != 0 )) || result=1; }
        fi
    done
    rm -rf -- "$case_dir"
    exit "$result"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
trap 'echo "Rust deployment test failed at line $LINENO" >&2' ERR

mkdir -p "$case_dir/bin" "$case_dir/resources" "$case_dir/back/app" "$case_dir/project" "$case_dir/tooling"
cp "$repo_dir/Makefile" "$case_dir/"
cp "$repo_dir/bin/"{init-data-volume,init-search-config,update-journal,update-runtime,update-secrets,finalize-internal-secrets,refresh-documentation,documentation}.sh \
    "$repo_dir/bin/redact-update-log.awk" "$case_dir/bin/"
cp -R "$repo_dir/resources/search" "$case_dir/resources/"
cp -R "$repo_dir/back/app/documentation" "$case_dir/back/app/"
cp -R "$repo_dir/tooling/documentation" "$case_dir/tooling/"
cp -R "$repo_dir/docs" "$case_dir/"
cp -R "$repo_dir/project/"{decisions,plans} "$case_dir/project/"
cd "$case_dir"
if [[ "$(bash bin/documentation.sh revision)" != "$packaged_revision" ]]; then
    echo 'The selected Python runtime image does not match the prepared documentation in this checkout.' >&2
    exit 2
fi
cat > .env <<EOF
APP_NAME=$project
APP_ENV=dev
WEBRTC_TURN_MODE=disabled
POSTGRES_MODE=embedded
POSTGRES_USER=rust_test
POSTGRES_DB=rust_test
POSTGRES_PASSWORD=synthetic-rust-test-pg-key
ENCRYPTION_MASTER_KEY=synthetic legacy master passphrase 01
EOF
docker tag "$python_image" "${fixture_tags[0]}"
docker tag "$rust_image" "${fixture_tags[1]}"
docker tag "$front_image" "${fixture_tags[2]}"
printf 'FROM %s\n' "${fixture_tags[0]}" > Dockerfile.python
printf 'FROM %s\n' "${fixture_tags[1]}" > Dockerfile.rust
printf 'FROM %s\n' "${fixture_tags[2]}" > Dockerfile.frontend
printf 'synthetic-browser-credential-not-for-real-usage\n' > browser-token
chmod 644 browser-token
cat > Dockerfile.postgres <<'DOCKERFILE'
FROM pgvector/pgvector:pg17
DOCKERFILE
cat > compose.fixture.yaml <<'YAML'
services:
    postgres:
        build:
            context: .
            dockerfile: Dockerfile.postgres
        environment:
            POSTGRES_DB: ${POSTGRES_DB}
            POSTGRES_USER: ${POSTGRES_USER}
            POSTGRES_PASSWORD: ${POSTGRES_PASSWORD}
        healthcheck:
            test: ["CMD", "pg_isready", "-h", "127.0.0.1", "-U", "rust_test", "-d", "rust_test"]
            interval: 1s
            timeout: 2s
            retries: 20
    backend:
        build:
            context: .
            dockerfile: Dockerfile.python
        volumes:
            - files:/data
            - ./browser-token:/run/galaris-browser/token:ro
        environment:
            <<: &database
                POSTGRES_HOST: postgres
                POSTGRES_DB: ${POSTGRES_DB}
                POSTGRES_USER: ${POSTGRES_USER}
                POSTGRES_PASSWORD: ${POSTGRES_PASSWORD}
                ENCRYPTION_MASTER_KEY: ${ENCRYPTION_MASTER_KEY}
            APP_ENV: test
            APP_NAME: ${APP_NAME}
            LOGFIRE_SEND_TO_LOGFIRE: "false"
        depends_on:
            postgres:
                condition: service_healthy
        networks:
            default:
                aliases: [python-back, '${APP_NAME}-back']
        healthcheck:
            test: ["CMD", "python", "scripts/healthcheck.py"]
            interval: 2s
            timeout: 6s
            retries: 45
    rust-backend:
        build:
            context: .
            dockerfile: Dockerfile.rust
        command: [serve-pilot]
        read_only: true
        depends_on:
            postgres:
                condition: service_healthy
        environment:
            <<: *database
            APP_ENV: ${APP_ENV}
            DB_LOCK_TIMEOUT_MS: "1000"
        healthcheck:
            test: ["CMD", "curl", "--fail", "--silent", "http://127.0.0.1:8000/api/health/ready"]
            interval: 1s
            timeout: 2s
            retries: 20
    frontend:
        build:
            context: .
            dockerfile: Dockerfile.frontend
        environment:
            APP_NAME: ${APP_NAME}
        depends_on:
            backend:
                condition: service_healthy
            rust-backend:
                condition: service_healthy
networks:
    default:
        name: ${APP_NAME}-net
        internal: true
volumes:
    files:
        name: ${APP_NAME}-files
YAML
cat > .dockerignore <<'IGNORE'
*
!Dockerfile.python
!Dockerfile.rust
!Dockerfile.frontend
!Dockerfile.postgres
IGNORE

"${compose[@]}" up -d --wait --wait-timeout 60 postgres
db() {
    "${compose[@]}" exec -T postgres psql -XAt -U rust_test -v ON_ERROR_STOP=1 "$@"
}
legacy_dbadmin() {
    docker run --rm --pull never --network "$project-net" --tmpfs /scratch:mode=1777 \
        --mount "type=volume,source=$project-files,target=/data" \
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

update() {
    make --no-print-directory update COMPOSE_FILES="-f compose.fixture.yaml" > update.log 2>&1
}
# The PostgreSQL session stays open at an input read, holding the same advisory
# lock that stops a competing DbAdmin. Its lifetime is bounded even on failure.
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
    if update; then
        echo 'Update succeeded while the DbAdmin lock was held.' >&2
        exit 1
    fi
    journal=$(sed -n 's/^Update journal: //p' update.log)
    grep -q 'stage=rust-schema status=failed exit_code=1$' "$journal"
    grep -q 'SQLSTATE 55P03' "$journal"
    test -z "$("${compose[@]}" ps --all --quiet backend rust-backend frontend)"
    test "$(work_identity rust_test "$legacy_table")" = "$identity"
    test "$(signing_key rust_test)" = "$key"
)

update
journal=$(sed -n 's/^Update journal: //p' update.log)
grep -q '"verdict":"converged"' "$journal"
grep -Eq "content_revision\":[[:space:]]*\"$packaged_revision\"" "$journal"
indexed_count=$(sed -n 's/.*"indexed_passages":[[:space:]]*\([0-9]*\).*/\1/p' "$journal")
[[ "$indexed_count" =~ ^[1-9][0-9]*$ ]]
index_state() {
    db -d rust_test -c "SELECT count(*), md5(string_agg(fingerprint, ',' ORDER BY fingerprint))
        FROM public.documentation_passages"
}
initial_index=$(index_state)
[[ "$initial_index" == "$indexed_count|"* ]]
for service in backend rust-backend frontend; do
    case "$service" in
        backend) expected_image=$python_image ;;
        rust-backend) expected_image=$rust_image ;;
        frontend) expected_image=$front_image ;;
    esac
    test "$(docker inspect --format '{{.Image}}' "$("${compose[@]}" ps -q "$service")")" = "$expected_image"
done
test "$(work_identity rust_test work)" = "$identity"
test "$(signing_key rust_test)" = "$key"
test "$(operator_grant rust_test)" = "$grant"
test "$(current_service_identity)" = "$legacy_service_identity"
test "$(db -d rust_test -c "SELECT value FROM public.params WHERE name='SYNTHETIC_DEPLOYMENT_MARKER'")" = retained
"${compose[@]}" exec -T backend python - <<'PY'
from json import dumps, load
from urllib.error import HTTPError
from urllib.request import Request, urlopen

base = "http://frontend:8484/api"


def request(path, data=None, token=None):
    headers = {"Host": "localhost:8484", "Accept": "application/json"}
    if data is not None:
        headers["Content-Type"] = "application/json"
    if token:
        headers["Authorization"] = f"Bearer {token}"
    with urlopen(Request(base + path, dumps(data).encode() if data else None, headers), timeout=12) as result:
        return load(result)


assert request("/health/ready")["checks"]["python_backend"]["ok"]
try:
    request("/dashboard")
except HTTPError as exc:
    assert exc.code in (401, 403), exc.code
else:
    raise AssertionError("Rust dashboard accepted an unauthenticated request")
email = "migration@example.com"
token = request("/auth/login-json", {"email": email, "password": "Synthetic!Migration78"})["access_token"]
assert request("/auth/me", token=token)["email"] == email
assert request("/llm-providers/catalog", token=token)
assert request("/dashboard", token=token)["totals"]
PY

# The old Python dashboard route still exists, but loss of Rust must never
# silently send that request there. Python-only authentication remains routed.
"${compose[@]}" stop rust-backend
"${compose[@]}" exec -T backend python - <<'PY'
from urllib.error import HTTPError
from urllib.request import Request, urlopen

base = "http://frontend:8484/api"
def get(path):
    return urlopen(Request(base + path, headers={"Host": "localhost:8484"}), timeout=10)


with get("/auth/registration-status") as response:
    assert response.status == 200
try:
    get("/dashboard")
except HTTPError as exc:
    assert exc.code in (502, 504), exc.code
else:
    raise AssertionError("Dashboard did not fail when Rust was offline")
PY

reference_state() {
    db -d rust_test -c "SELECT md5(string_agg(code, ',' ORDER BY code)) FROM public.privileges;
        SELECT md5(string_agg(role_id::text || ':' || privilege_id::text, ',' ORDER BY role_id, privilege_id))
        FROM public.role_privileges;"
}
initial_reference=$(reference_state)
update
journal=$(sed -n 's/^Update journal: //p' update.log)
grep -q '"schema_changed":false' "$journal"
grep -Eq "content_revision\":[[:space:]]*\"$packaged_revision\"" "$journal"
test "$(work_identity rust_test work)" = "$identity"
test "$(operator_grant rust_test)" = "$grant"
test "$(current_service_identity)" = "$legacy_service_identity"
test "$(reference_state)" = "$initial_reference"
test "$(index_state)" = "$initial_index"

# A source edit after the image build must fail before replacing the
# last verified index, even though the server itself is already ready.
printf '\nSynthetic changed documentation source.\n' >> docs/en/user/navigation.md
if update; then
    echo 'Update succeeded with a mismatched documentation revision.' >&2
    exit 1
fi
journal=$(sed -n 's/^Update journal: //p' update.log)
grep -q 'stage=documentation status=failed exit_code=1$' "$journal"
grep -q 'The running documentation differs from the prepared sources.' "$journal"
! grep -q 'Update complete' update.log
test "$(index_state)" = "$initial_index"

# A never-installed catalogue also supports the real Python provider capacity
# reader. Model compatibility must not rely on an old table being left behind.
db -d postgres -c 'CREATE DATABASE rust_fresh' >/dev/null
"${compose[@]}" run --rm --no-deps -T --pull never -e POSTGRES_DB=rust_fresh \
    rust-backend dbadmin synchronize --python-coexist --mode test | grep '"verdict":"converged"'
"${compose[@]}" run --rm --no-deps -T --pull never -e POSTGRES_DB=rust_fresh \
    --entrypoint python backend - <<'PY'
import asyncio

import main  # Load the Python runtime's ORM models before executing the reader.
from app.llm.provider_capacity import chatgpt_limit
from core.database import get_db_session


async def check():
    async with get_db_session():
        assert await chatgpt_limit() >= 0


asyncio.run(check())
PY

# Qualify data recovery on a separate database. Starting an older image on the
# migrated schema is not the rollback path.
db -d postgres -c 'CREATE DATABASE rust_rollback' >/dev/null
"${compose[@]}" exec -T postgres pg_restore --exit-on-error -U rust_test -d rust_rollback < before.dump
legacy_dbadmin rust_rollback >/dev/null
test "$(work_identity rust_rollback "$legacy_table")" = "$identity"
test "$(signing_key rust_rollback)" = "$key"
test "$(operator_grant rust_rollback)" = "$grant"
printf 'PASS: Python 0.3.1 (%s) to Python (%s), Rust (%s) and frontend (%s). Verified lock, shared auth and HTTP, %s indexed passages, replay, fresh catalogue and restore.\n' \
    "$legacy_image" "$python_image" "$rust_image" "$front_image" "$indexed_count"
