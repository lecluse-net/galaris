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
            <<: &shared-backend
                APP_ENV: test
                APP_HOST: http://localhost:8484
                WEBRTC_TURN_MODE: ${WEBRTC_TURN_MODE}
                WEBRTC_ICE_URLS: ""
                WEBRTC_TURN_HOST: auto
                WEBRTC_TURN_PORT: "3479"
                WEBRTC_TURN_RELAY_IP_RESOLVED: ""
                WEBRTC_TURN_SHARED_SECRET: ""
                WEBRTC_TURN_TTL_SECONDS: "3600"
                POSTGRES_HOST: postgres
                POSTGRES_PORT: "5432"
                POSTGRES_DB: ${POSTGRES_DB}
                POSTGRES_USER: ${POSTGRES_USER}
                POSTGRES_PASSWORD: ${POSTGRES_PASSWORD}
                ENCRYPTION_MASTER_KEY: ${ENCRYPTION_MASTER_KEY}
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
            <<: *shared-backend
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
# A missing volume subpath would expose the whole backend data tree or put
# the markers in the wrong directory. Read them through the other service.
rust_container=$("${compose[@]}" ps -q rust-backend)
test "$(docker inspect --format '{{range .Mounts}}{{println .Destination}}{{end}}' "$rust_container" |
    sed '/^$/d' | sort)" = $'/data/chat\n/data/files\n/data/memory\n/data/plugins/catalog\n/data/service-catalog\n/data/skills\n/data/thumbnails'
test "$(docker inspect --format '{{range .Mounts}}{{if eq .Destination "/data/chat"}}{{.RW}}{{end}}{{end}}' "$rust_container")" = false
# Python appends to this lock. Rust must be able to take an exclusive flock
# on the same inode from its read-only legacy Chat mount.
chat_lock=/data/chat/.capacity.lock
test "$("${compose[@]}" exec -T backend stat -c '%d:%i' "$chat_lock")" = \
    "$("${compose[@]}" exec -T rust-backend stat -c '%d:%i' "$chat_lock")"
"${compose[@]}" exec -T rust-backend sh -ec 'exec 9<"$1"; flock -x -w 5 9' _ "$chat_lock"
# Both runtimes must resolve the same writable package directory under
# their configured non-root identities, including pre-existing volumes.
skill_probe=$("${compose[@]}" exec -T rust-backend sh -ec 'mktemp /data/skills/.deployment-XXXXXX')
"${compose[@]}" exec -T backend sh -ec 'printf "package" > "$1"' _ "$skill_probe"
"${compose[@]}" exec -T rust-backend sh -ec 'test "$(cat "$1")" = package && rm -- "$1"' _ "$skill_probe"
for binding in disk:files/.store-uuid memory-legacy:memory/.memory-store-uuid; do
    expected=$(db -d rust_test -c "SELECT id FROM public.file_stores WHERE code='${binding%%:*}'")
    [[ -n "$expected" ]]
    test "$("${compose[@]}" exec -T backend cat "/data/${binding#*:}")" = "$expected"
done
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
assert not request("/auth/registration-status")["initial_admin_required"]
assert request("/authorize/my-privileges", token=token)
help_path = "/auth/me/help-dismissals"
for _ in range(2):
    with urlopen(Request(base + help_path + "/synthetic", method="PUT", headers={
        "Host": "localhost:8484", "Authorization": "Bearer " + token,
    }), timeout=12) as result:
        assert result.status == 204
assert request(help_path, token=token).count("synthetic") == 1
assert request("/llm-providers/catalog", token=token)
assert request("/dashboard", token=token)["totals"]
PY

# The Python quota endpoint must remain reachable. Migrated requests must fail
# when Rust is unavailable, even when Python still implements the same URL.
"${compose[@]}" stop rust-backend
"${compose[@]}" exec -T backend python - <<'PY'
from urllib.error import HTTPError
from urllib.request import Request, urlopen

base = "http://frontend:8484/api"
headers = {"Host": "localhost:8484"}
protocols = [
    f"/{scope}/{path}" for scope in ("profile", "llm")
    for path in ("openai/chat/completions", "openai/responses", "openai/responses/compact", "anthropic/v1/messages")
]
for path in protocols:
    for header in ("X-Galaris-Run-Context", "X-Galaris-Deep-Context"):
        try:
            urlopen(Request(base + path, data=b"{}",
                            headers={**headers, header: "invalid", "Content-Type": "application/json"}), timeout=10)
        except HTTPError as exc:
            assert exc.code in (401, 403), (path, header, exc.code)
        else:
            raise AssertionError("Python accepted an unauthenticated managed request")
for method, path in (
    *(("POST", path) for path in protocols),
    ("POST", "/profile/decisions"),
    ("GET", "/dashboard"),
    ("POST", "/auth/login"),
    ("POST", "/auth/login-json"),
    ("GET", "/auth/mfa/status"),
    ("POST", "/auth/mfa/setup"),
    ("POST", "/auth/mfa/confirm"),
    ("POST", "/auth/mfa/disable"),
    ("POST", "/auth/mfa/recovery-codes"),
    ("GET", "/auth/registration-status"),
    ("GET", "/auth/users?limit=500"),
    ("GET", "/auth/users/1"),
    ("POST", "/auth/register"),
    ("POST", "/auth/users"),
    ("POST", "/auth/users/1/invitation"),
    ("POST", "/auth/invitations/accept"),
    ("POST", "/auth/platform-smtp/test"),
    ("PUT", "/auth/users/1"),
    ("DELETE", "/auth/users/1"),
    ("PUT", "/auth/me"),
    ("DELETE", "/auth/me"),
    ("GET", "/auth/me?fresh=1"),
    ("GET", "/auth/me/tokens"),
    ("POST", "/auth/me/tokens"),
    ("PUT", "/auth/me/tokens/1"),
    ("DELETE", "/auth/me/tokens/1"),
    ("GET", "/authorize/my-privileges"),
    ("GET", "/authorize/privileges"),
    ("GET", "/authorize/privilege-lists"),
    ("GET", "/authorize/roles"),
    ("GET", "/authorize/roles/1"),
    ("GET", "/authorize/role-options"),
    ("GET", "/authorize/users/1/assignments"),
    ("GET", "/authorize/assignments"),
    ("POST", "/authorize/assignments"),
    ("PUT", "/authorize/assignments/1/default"),
    ("DELETE", "/authorize/assignments/1"),
    ("POST", "/authorize/privileges"),
    ("DELETE", "/authorize/privileges/1"),
    ("POST", "/authorize/roles"),
    ("PUT", "/authorize/roles/1"),
    ("DELETE", "/authorize/roles/1"),
    ("POST", "/authorize/roles/1/privileges"),
    ("DELETE", "/authorize/roles/1/privileges"),
    ("POST", "/authorize/privilege-lists"),
    ("PUT", "/authorize/privilege-lists/1"),
    ("DELETE", "/authorize/privilege-lists/1"),
    ("POST", "/authorize/privilege-lists/1/privileges"),
    ("DELETE", "/authorize/privilege-lists/1/privileges"),
    ("GET", "/authorize/assignment-user-options?q=a"),
    ("GET", "/harnesses/providers"),
    ("GET", "/harnesses/catalog"),
    ("POST", "/harnesses/catalog"),
    ("POST", "/harnesses/catalog/probe"),
    ("PUT", "/harnesses/catalog/00000000-0000-4000-8000-000000000001"),
    ("GET", "/harnesses/catalog/00000000-0000-4000-8000-000000000001"),
    ("GET", "/harnesses/agents/7"),
    ("PUT", "/harnesses/agents/7"),
    ("DELETE", "/harnesses/agents/7"),
    ("DELETE", "/harnesses/catalog/00000000-0000-4000-8000-000000000001"),
    ("GET", "/harnesses/execution-configurations"),
    ("PUT", "/harnesses/execution-configurations/internal"),
    ("GET", "/harnesses/pipeline-options"),
    ("GET", "/harnesses/agents/7/work-blockers"),
    ("GET", "/llm-budget/me"),
    ("GET", "/llm-budget/managed"),
    ("PUT", "/llm-providers/catalog/openai-codex/concurrency"),
    ("GET", "/llm-providers?active_only=true"),
    ("GET", "/llm-providers/catalog"),
    ("GET", "/profile/models"),
    ("GET", "/profile/openai/models"),
    ("GET", "/llm/openai/models"),
    ("GET", "/llm-providers/1"),
    ("POST", "/llm-providers"),
    ("PUT", "/llm-providers/1"),
    ("DELETE", "/llm-providers/1"),
    ("PUT", "/llm-providers/catalog/openai-api"),
    ("GET", "/llm-providers/catalog/byteplus/resources?capability=video_generation"),
    ("POST", "/llm-providers/fetch-pricing"),
    ("GET", "/llm/anthropic/v1/models"),
    ("GET", "/profile/anthropic/v1/models"),
    ("POST", "/llm/anthropic/v1/messages/count_tokens"),
    ("POST", "/profile/anthropic/v1/messages/count_tokens"),
    ("POST", "/llm-providers/test"),
    ("POST", "/llm-providers/1/models/pull"),
    ("POST", "/llm-providers/1/models/delete"),
    ("GET", "/llm-providers/1/models"),
    ("GET", "/llm-providers/1/resources?capability=chat"),
    ("GET", "/llm-providers/1/transcription-models"),
    ("GET", "/llm-providers/1/quota"),
    ("DELETE", "/llm-providers/1/oauth"),
    ("POST", "/llm-providers/1/oauth/device"),
    ("POST", "/llm-providers/1/oauth/device/poll"),
    ("POST", "/llm-profiles/1/use"),
    ("DELETE", "/llm-profiles/1"),
    ("GET", "/llm/openai/inferences/00000000-0000-0000-0000-000000000001"),
    ("POST", "/llm/openai/inferences?prepared=true"),
    ("POST", "/llm/openai/inferences/00000000-0000-4000-8000-000000000001/commands"),
    ("GET", "/llm/openai/inferences/00000000-0000-0000-0000-000000000001/events?after_sequence=1"),
    ("GET", "/llm-providers/llms?provider_id=1"),
    ("GET", "/llm-providers/llms/1"),
    ("POST", "/llm-providers/llms"),
    ("PUT", "/llm-providers/llms/1"),
    ("DELETE", "/llm-providers/llms/1"),
    ("GET", "/llm-profiles"),
    ("GET", "/llm-profiles/1"),
    ("POST", "/llm-profiles"),
    ("PUT", "/llm-profiles/1"),
    ("PUT", "/llm-profiles/default-fallback"),
    ("GET", "/llm/me/chatgpt"),
    ("PUT", "/llm/me/chatgpt"),
    ("GET", "/llm/me/preferences"),
    ("PUT", "/llm/me/preferences"),
    ("GET", "/llm/users/1/preferences"),
    ("PUT", "/llm/users/1/preferences"),
    ("GET", "/llm/me/options"),
    ("POST", "/llm/me/transcription"),
    ("POST", "/llm/me/speech"),
    ("POST", "/profile/openai/embeddings"),
    ("GET", "/llm/me/native-voices"),
    ("GET", "/llm-calls"),
    ("GET", "/llm-calls/running"),
    ("GET", "/llm/openai/runs/00000000-0000-4000-8000-000000000001/usage"),
    ("GET", "/agents"),
    ("POST", "/agents"),
    ("PUT", "/agents/1"),
    ("DELETE", "/agents/1"),
    ("GET", "/agents/selection"),
    ("GET", "/agents/drivers"),
    ("GET", "/agent/openai/models"),
    ("GET", "/janus/openai/models"),
    ("GET", "/agents/teams/agents"),
    ("PUT", "/agents/teams/1/members/1"),
    ("GET", "/agents/avatar-generation"),
    ("GET", "/agents/1"),
    ("GET", "/agents/1/avatar"),
    ("POST", "/agents/1/avatar"),
    ("POST", "/agents/1/avatar/generate"),
    ("DELETE", "/agents/1/avatar"),
    ("GET", "/agents/managers"),
    ("GET", "/agents/titles"),
    ("POST", "/agents/titles"),
    ("GET", "/agents/titles/1"),
    ("PUT", "/agents/titles/1"),
    ("DELETE", "/agents/titles/1"),
    ("GET", "/agents/groups"),
    ("POST", "/agents/groups"),
    ("GET", "/agents/groups/1"),
    ("PUT", "/agents/groups/1"),
    ("DELETE", "/agents/groups/1"),
    ("GET", "/agents/1/mcp-tokens"),
    ("POST", "/agents/1/mcp-tokens"),
    ("PUT", "/agents/1/mcp-tokens/1"),
    ("DELETE", "/agents/1/mcp-tokens/1"),
    ("GET", "/evaluation/config"),
    ("GET", "/evaluation/dispatcher/runs/compare"),
    ("POST", "/evaluation/process-campaigns/00000000-0000-4000-8000-000000000001/cancel"),
    ("GET", "/processes/catalogue"),
    ("POST", "/processes/definitions/sync"),
    ("GET", "/processes/internal/runs/00000000-0000-4000-8000-000000000001/metrics"),
    ("PUT", "/processes/internal/definitions/example/sharing"),
    ("GET", "/datasets"),
    ("PUT", "/datasets/00000000-0000-4000-8000-000000000001/sharing-level"),
    ("PATCH", "/documents/00000000-0000-4000-8000-000000000001/owner"),
    ("GET", "/memory/agenda"),
    ("POST", "/memory/graph/state"),
    ("GET", "/chat/inbox"),
    ("PUT", "/chat/rooms/00000000-0000-4000-8000-000000000001/draft"),
    ("GET", "/chat/rooms?include_external=true&page_size=500"),
    ("POST", "/chat/rooms"),
    ("PATCH", "/chat/rooms/00000000-0000-4000-8000-000000000001/archive"),
    ("POST", "/memory/link-reconciliation"),
    ("DELETE", "/chat/push/subscriptions"),
    ("GET", "/params"),
    ("GET", "/evaluation/mechanisms"),
    ("GET", "/evaluation/planner/runs/00000000-0000-4000-8000-000000000001/judge-repeatability"),
    ("GET", "/evaluation/planner/runs/00000000-0000-4000-8000-000000000001/human-review"),
    ("POST", "/evaluation/planner/runs/00000000-0000-4000-8000-000000000001/human-review"),
    ("POST", "/evaluation/planner/runs/00000000-0000-4000-8000-000000000001/cancel"),
    ("POST", "/evaluation/dispatcher/runs/00000000-0000-4000-8000-000000000001/cancel"),
    ("GET", "/evaluation/executor-prompts/defaults"),
    ("POST", "/evaluation/planner/datasets"),
    ("PATCH", "/evaluation/planner/datasets/00000000-0000-4000-8000-000000000001"),
    ("GET", "/evaluation/planner/datasets/00000000-0000-4000-8000-000000000001/cases"),
    ("POST", "/evaluation/planner/datasets/00000000-0000-4000-8000-000000000001/cases"),
    ("DELETE", "/evaluation/planner/cases/00000000-0000-4000-8000-000000000001"),
    ("POST", "/evaluation/planner/cases/00000000-0000-4000-8000-000000000001/duplicate"),
    ("GET", "/evaluation/planner/datasets/00000000-0000-4000-8000-000000000001/runs"),
    ("POST", "/evaluation/planner/datasets/00000000-0000-4000-8000-000000000001/runs"),
    ("POST", "/evaluation/planner/datasets/00000000-0000-4000-8000-000000000001/preview"),
    ("POST", "/evaluation/planner/runs/00000000-0000-4000-8000-000000000001/rejudge"),
    ("POST", "/evaluation/planner/runs/00000000-0000-4000-8000-000000000001/resume"),
    ("GET", "/evaluation/planner/runs/00000000-0000-4000-8000-000000000001"),
    ("DELETE", "/evaluation/planner/runs/00000000-0000-4000-8000-000000000001"),
    ("POST", "/evaluation/dispatcher/datasets"),
    ("PATCH", "/evaluation/dispatcher/datasets/00000000-0000-4000-8000-000000000001"),
    ("GET", "/evaluation/dispatcher/datasets/00000000-0000-4000-8000-000000000001/cases"),
    ("POST", "/evaluation/dispatcher/datasets/00000000-0000-4000-8000-000000000001/cases"),
    ("DELETE", "/evaluation/dispatcher/cases/00000000-0000-4000-8000-000000000001"),
    ("POST", "/evaluation/dispatcher/cases/00000000-0000-4000-8000-000000000001/duplicate"),
    ("GET", "/evaluation/dispatcher/datasets/00000000-0000-4000-8000-000000000001/runs"),
    ("GET", "/evaluation/dispatcher/runs/00000000-0000-4000-8000-000000000001"),
    ("DELETE", "/evaluation/dispatcher/runs/00000000-0000-4000-8000-000000000001"),
    ("PATCH", "/evaluation/topic-classification/datasets/00000000-0000-4000-8000-000000000001/configuration"),
    ("PATCH", "/evaluation/planner/datasets/00000000-0000-4000-8000-000000000001/configuration"),
    ("PATCH", "/evaluation/memory_extraction/datasets/00000000-0000-4000-8000-000000000001/configuration"),
    ("GET", "/chat/emojis/frequent"),
    ("GET", "/chat/rooms/00000000-0000-4000-8000-000000000001/calls/status"),
    ("POST", "/chat/emojis/usage"),
    ("GET", "/chat/identities"),
    ("GET", "/chat/viewer-agents"),
    ("GET", "/chat/agents/7/avatar"),
    ("GET", "/chat/agents/7/profile"),
    ("GET", "/evaluation/planner/prompt-default"),
    ("GET", "/evaluation/memory_extraction/prompt-default"),
    ("GET", "/evaluation/dispatcher/datasets"),
    ("GET", "/evaluation/topic_classification/datasets"),
    ("DELETE", "/evaluation/dispatcher/datasets/00000000-0000-4000-8000-000000000001"),
    ("DELETE", "/evaluation/planner/datasets/00000000-0000-4000-8000-000000000001"),
    ("GET", "/evaluation/candidates"),
    ("GET", "/evaluation/work"),
    ("POST", "/evaluation/work"),
    ("DELETE", "/evaluation/work/00000000-0000-4000-8000-000000000001"),
    ("GET", "/evaluation/work/00000000-0000-4000-8000-000000000001/diagnoses"),
    ("GET", "/llm-calls/history"),
    ("GET", "/llm-calls/retention/preview"),
    ("GET", "/llm-calls/00000000-0000-4000-8000-000000000001"),
    ("DELETE", "/llm-calls/00000000-0000-4000-8000-000000000001"),
    ("DELETE", "/llm-calls/cleanup"),
    ("POST", "/llm-calls/00000000-0000-4000-8000-000000000001/stop"),
    ("PUT", "/llm-budget/policies/1"),
    ("POST", "/llm-budget/requests"),
    ("POST", "/llm-budget/grants/1"),
    ("POST", "/llm-budget/requests/00000000-0000-4000-8000-000000000001/review"),
    ("GET", "/teams"),
    ("POST", "/teams"),
    ("GET", "/teams/humans"),
    ("GET", "/teams/human-selection"),
    ("PUT", "/teams/1"),
    ("DELETE", "/teams/1"),
    ("PUT", "/teams/1/manager"),
    ("PUT", "/teams/1/position"),
    ("GET", "/teams/1/humans"),
    ("PUT", "/teams/1/humans/1"),
    ("GET", "/documents/folder-collections"),
    ("GET", "/documents/folder-collections/00000000-0000-4000-8000-000000000001"),
    ("GET", "/documents/00000000-0000-4000-8000-000000000001/dataset-attachments"),
    ("PUT", "/documents/00000000-0000-4000-8000-000000000001/dataset-attachments"),
    ("DELETE", "/documents/00000000-0000-4000-8000-000000000001/dataset-attachments/00000000-0000-4000-8000-000000000002"),
    ("GET", "/documents/00000000-0000-4000-8000-000000000001/process-attachments"),
    ("PUT", "/documents/00000000-0000-4000-8000-000000000001/process-attachments"),
    ("GET", "/documents/00000000-0000-4000-8000-000000000001/content-revisions/1/diff"),
    ("PUT", "/documents/00000000-0000-4000-8000-000000000001/grants/1"),
    ("DELETE", "/documents/00000000-0000-4000-8000-000000000001/grants/1"),
    ("PATCH", "/documents/00000000-0000-4000-8000-000000000001/attachments/00000000-0000-4000-8000-000000000002"),
    ("GET", "/documents/keywords"),
    ("GET", "/documents/folders"),
    ("GET", "/documents/owner-options"),
    ("GET", "/documents/tags"),
    ("GET", "/documents/tag-icons"),
    ("GET", "/documents/library/agents"),
    ("GET", "/documents/tags/00000000-0000-4000-8000-000000000001/sharing"),
    ("GET", "/documents/00000000-0000-4000-8000-000000000001"),
    ("GET", "/documents/00000000-0000-4000-8000-000000000001/sharing"),
    ("GET", "/documents/00000000-0000-4000-8000-000000000001/source"),
    ("GET", "/documents/00000000-0000-4000-8000-000000000001/attachments"),
    ("GET", "/documents/00000000-0000-4000-8000-000000000001/summary"),
    ("GET", "/documents/00000000-0000-4000-8000-000000000001/content-revisions"),
    ("GET", "/documents/00000000-0000-4000-8000-000000000001/content-revisions/1"),
    ("GET", "/documents/00000000-0000-4000-8000-000000000001/attachments/00000000-0000-4000-8000-000000000001/info"),
    ("POST", "/documents/00000000-0000-4000-8000-000000000001/export-bundle"),
    ("POST", "/documents/library"),
    ("POST", "/documents/tags"),
    ("PUT", "/documents/tags/00000000-0000-4000-8000-000000000001"),
    ("DELETE", "/documents/tags/00000000-0000-4000-8000-000000000001"),
    ("PUT", "/documents/00000000-0000-4000-8000-000000000001/tags/00000000-0000-4000-8000-000000000001"),
    ("DELETE", "/documents/00000000-0000-4000-8000-000000000001/tags/00000000-0000-4000-8000-000000000001"),
    ("PUT", "/documents/00000000-0000-4000-8000-000000000001/tags"),
    ("PUT", "/documents/00000000-0000-4000-8000-000000000001/parent"),
    ("PUT", "/documents/order"),
    ("PUT", "/documents/order/sort"),
    ("POST", "/documents/order/batch"),
    ("POST", "/documents/library/keywords"),
    ("POST", "/documents/icons/resolve"),
    ("POST", "/documents/tag-icons"),
    ("PUT", "/documents/00000000-0000-4000-8000-000000000001/icon"),
    ("GET", "/documents/00000000-0000-4000-8000-000000000001/app-permissions"),
    ("PUT", "/documents/00000000-0000-4000-8000-000000000001/app-permissions/document-html/entries"),
    ("POST", "/documents/00000000-0000-4000-8000-000000000001/apps/document-html/datasets/entries"),
    ("GET", "/topics"),
    ("POST", "/topics"),
    ("POST", "/topics/00000000-0000-4000-8000-000000000001/split"),
    ("POST", "/topics/00000000-0000-4000-8000-000000000001/merge"),
    ("DELETE", "/topics/00000000-0000-4000-8000-000000000001"),
    ("PUT", "/topics/00000000-0000-4000-8000-000000000001"),
    ("GET", "/topics/keywords"),
    ("GET", "/topics/refs"),
    ("GET", "/topics/conversation"),
    ("GET", "/topics/document-library"),
    ("GET", "/topics/00000000-0000-4000-8000-000000000001"),
    ("GET", "/topics/00000000-0000-4000-8000-000000000001/content"),
    ("GET", "/topics/00000000-0000-4000-8000-000000000001/memories"),
    ("PUT", "/topics/resources/document/00000000-0000-4000-8000-000000000001"),
    ("PUT", "/topics/resources/dataset/00000000-0000-4000-8000-000000000001"),
    ("PUT", "/topics/documents/00000000-0000-4000-8000-000000000001/classification"),
    ("POST", "/topics/documents/classification-batch"),
    ("POST", "/auth/refresh"),
    ("POST", "/auth/logout"),
    ("POST", "/auth/keep-alive"),
    ("POST", "/authorize/switch-role"),
    ("GET", "/auth/avatars/00000000-0000-4000-8000-000000000001"),
    ("POST", "/auth/me/avatar"),
    ("DELETE", "/auth/me/avatar"),
    ("GET", "/auth/me/help-dismissals"),
    ("PUT", "/auth/me/help-dismissals/synthetic"),
    ("GET", "/contacts"),
    ("POST", "/contacts"),
    ("PATCH", "/contacts/00000000-0000-4000-8000-000000000001"),
    ("DELETE", "/contacts/00000000-0000-4000-8000-000000000001"),
    ("POST", "/contacts/00000000-0000-4000-8000-000000000001/merge"),
):
    try:
        urlopen(Request(base + path, headers=headers, method=method), timeout=10)
    except HTTPError as exc:
        assert exc.code in (502, 504), (path, exc.code)
    else:
        raise AssertionError(f"{path} did not fail when Rust was offline")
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
