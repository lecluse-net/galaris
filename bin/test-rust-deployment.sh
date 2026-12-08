#!/usr/bin/env bash
# Qualify the source-update recipe against exact local backend images and disposable data.
set -Eeuo pipefail
repo_dir=$(cd "$(dirname "$0")/.." && pwd)
usage() {
    echo 'Set RUST_DBADMIN_LEGACY_IMAGE and RUST_DEPLOYMENT_TEST_IMAGE to local Python and Rust runtime images.' >&2
    exit 2
}
[[ -n "${RUST_DBADMIN_LEGACY_IMAGE:-}" && -n "${RUST_DEPLOYMENT_TEST_IMAGE:-}" ]] || usage

# Do not inherit a deployment's configuration or Docker project selection.
if [[ "${1:-}" != --isolated ]]; then
    exec env -i HOME="$HOME" PATH="$PATH" TMPDIR="${TMPDIR:-$HOME/.codex/tmp/assistant}" \
        RUST_DBADMIN_LEGACY_IMAGE="$RUST_DBADMIN_LEGACY_IMAGE" \
        RUST_DEPLOYMENT_TEST_IMAGE="$RUST_DEPLOYMENT_TEST_IMAGE" bash "$0" --isolated
fi
[[ $# == 1 ]] || usage

legacy_image=$(docker image inspect --format '{{.Id}}' -- "$RUST_DBADMIN_LEGACY_IMAGE")
rust_image=$(docker image inspect --format '{{.Id}}' -- "$RUST_DEPLOYMENT_TEST_IMAGE")
docker image inspect pgvector/pgvector:pg17 >/dev/null
docker run --rm --pull never --network none --read-only --entrypoint python "$legacy_image" \
    -c 'from pathlib import Path; assert Path("/app/core/dbadmin/__main__.py").is_file()'
docker run --rm --pull never --network none --read-only --entrypoint sh "$rust_image" \
    -ec 'test -x /usr/local/bin/galaris-backend && ! command -v atlas'
packaged_revision=$(docker run --rm --pull never --network none --read-only \
    --entrypoint /usr/local/bin/galaris-backend "$rust_image" documentation revision)
[[ "$packaged_revision" =~ ^[0-9a-f]{64}$ ]]

mkdir -p "$TMPDIR"
case_dir=$(mktemp -d "$TMPDIR/galaris-rust-deployment.XXXXXX")
project="galaris-rust-deployment-${case_dir##*.}"
project=${project,,}
backend_base="$project:backend-base"
export COMPOSE_PROJECT_NAME="$project"
compose=(docker compose --env-file "$case_dir/.env" -f "$case_dir/compose.fixture.yaml")
cleanup() {
    local result=$?
    trap - EXIT
    if [[ -f "$case_dir/compose.fixture.yaml" ]]; then
        if (( result != 0 )); then
            tail -n 40 "$case_dir"/update.log 2>/dev/null || true
            "${compose[@]}" logs --no-color --tail 40 backend postgres >&2 || true
        fi
        "${compose[@]}" down --volumes --rmi local || { (( result != 0 )) || result=1; }
    fi
    if docker image inspect "$backend_base" >/dev/null 2>&1; then
        docker image rm "$backend_base" >/dev/null || { (( result != 0 )) || result=1; }
    fi
    rm -rf -- "$case_dir"
    exit "$result"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
trap 'echo "Rust deployment test failed at line $LINENO" >&2' ERR

mkdir -p "$case_dir/bin" "$case_dir/resources" "$case_dir/back/app" "$case_dir/project" "$case_dir/tooling"
cp "$repo_dir/Makefile" "$case_dir/"
cp "$repo_dir/bin/"{init-search-config,update-journal,update-runtime,update-secrets,refresh-documentation,documentation}.sh \
    "$repo_dir/bin/redact-update-log.awk" "$case_dir/bin/"
cp -R "$repo_dir/resources/search" "$case_dir/resources/"
cp -R "$repo_dir/back/app/documentation" "$case_dir/back/app/"
cp -R "$repo_dir/tooling/documentation" "$case_dir/tooling/"
cp -R "$repo_dir/docs" "$case_dir/"
cp -R "$repo_dir/project/"{decisions,plans} "$case_dir/project/"
cd "$case_dir"
if [[ "$(bash bin/documentation.sh revision)" != "$packaged_revision" ]]; then
    echo 'The selected Rust runtime image does not match the prepared documentation in this checkout.' >&2
    exit 2
fi
cat > .env <<EOF
APP_NAME=$project
APP_ENV=dev
BACK_MODE=rust
WEBRTC_TURN_MODE=disabled
POSTGRES_MODE=embedded
POSTGRES_USER=rust_test
POSTGRES_DB=rust_test
POSTGRES_PASSWORD=synthetic-rust-test-pg-key
ENCRYPTION_MASTER_KEY=synthetic legacy master passphrase 01
EOF
docker tag "$rust_image" "$backend_base"
cat > Dockerfile.fixture <<EOF
FROM $backend_base
EOF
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
            dockerfile: Dockerfile.fixture
        read_only: true
        tmpfs:
            - /run/galaris-claude/workspaces:size=256m,mode=0700,uid=65534,gid=65534
        volumes:
            - files:/data/files:ro
        depends_on:
            postgres:
                condition: service_healthy
        environment:
            APP_ENV: ${APP_ENV}
            POSTGRES_HOST: postgres
            POSTGRES_DB: ${POSTGRES_DB}
            POSTGRES_USER: ${POSTGRES_USER}
            POSTGRES_PASSWORD: ${POSTGRES_PASSWORD}
            ENCRYPTION_MASTER_KEY: ${ENCRYPTION_MASTER_KEY}
            DB_LOCK_TIMEOUT_MS: "1000"
        healthcheck:
            test: ["CMD", "curl", "--fail", "--silent", "http://127.0.0.1:8000/api/health/ready"]
            interval: 1s
            timeout: 2s
            retries: 20
    frontend:
        build:
            context: .
            dockerfile: Dockerfile.fixture
        entrypoint: ["/bin/sh", "-ec", "exec sleep infinity"]
        depends_on:
            backend:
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
!Dockerfile.fixture
!Dockerfile.postgres
IGNORE

"${compose[@]}" up -d --wait --wait-timeout 60 postgres
db() {
    "${compose[@]}" exec -T postgres psql -XAt -U rust_test -v ON_ERROR_STOP=1 "$@"
}
legacy_dbadmin() {
    docker run --rm --pull never --network "$project-net" --tmpfs /scratch:mode=1777 \
        --mount "type=volume,source=$project-files,target=/data/files" \
        -e TMPDIR=/scratch -e APP_ENV=test -e LOGURU_LEVEL=WARNING -e LOGFIRE_TOKEN= -e LOGFIRE_SEND_TO_LOGFIRE=false \
        -e POSTGRES_HOST=postgres -e "POSTGRES_DB=$1" -e POSTGRES_USER=rust_test \
        -e POSTGRES_PASSWORD=synthetic-rust-test-pg-key \
        -e GALARIS_FILE_ROOT=/data/files \
        -e 'ENCRYPTION_MASTER_KEY=synthetic legacy master passphrase 01' \
        --entrypoint python -w /app "$legacy_image" -m core.dbadmin synchronize --mode test
}
docker run --rm --pull never --network none --user 0:0 \
    --mount "type=volume,source=$project-files,target=/data/files" \
    --entrypoint sh "$legacy_image" -ec 'chown app:app /data/files'
legacy_dbadmin rust_test >/dev/null
legacy_table=$(db -d rust_test -c "SELECT CASE
    WHEN to_regclass('public.tasks') IS NOT NULL AND to_regclass('public.work') IS NULL THEN 'tasks'
    WHEN to_regclass('public.work') IS NOT NULL AND to_regclass('public.tasks') IS NULL THEN 'work'
    ELSE 'invalid' END")
[[ "$legacy_table" == tasks || "$legacy_table" == work ]]
db -d rust_test -v work_table="$legacy_table" <<'SQL' >/dev/null
INSERT INTO public.params(name,value) VALUES ('SYNTHETIC_DEPLOYMENT_MARKER', 'retained');
INSERT INTO public.:"work_table" (id, label, status, ai, cost)
VALUES ('00000000-0000-4000-8000-00000000daa1', 'Synthetic restored work', 'SUCCESS', true, 0);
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
identity=$(work_identity rust_test "$legacy_table")
key=$(signing_key rust_test)
[[ -n "$identity" && -n "$key" ]]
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
    test -z "$("${compose[@]}" ps --all --quiet backend frontend)"
    test "$(work_identity rust_test "$legacy_table")" = "$identity"
    test "$(signing_key rust_test)" = "$key"
)

update
journal=$(sed -n 's/^Update journal: //p' update.log)
grep -q '"verdict":"converged"' "$journal"
grep -q "content_revision\":\"$packaged_revision\"" "$journal"
indexed_count=$(sed -n 's/.*"indexed_passages":\([0-9]*\).*/\1/p' "$journal")
[[ "$indexed_count" =~ ^[1-9][0-9]*$ ]]
index_state() {
    db -d rust_test -c "SELECT count(*), md5(string_agg(fingerprint, ',' ORDER BY fingerprint))
        FROM public.documentation_passages"
}
initial_index=$(index_state)
[[ "$initial_index" == "$indexed_count|"* ]]
"${compose[@]}" exec -T backend curl --fail --silent http://127.0.0.1:8000/api/health/ready >/dev/null
test "$(work_identity rust_test work)" = "$identity"
test "$(signing_key rust_test)" = "$key"
test "$(db -d rust_test -c "SELECT value FROM public.params WHERE name='SYNTHETIC_DEPLOYMENT_MARKER'")" = retained
update
journal=$(sed -n 's/^Update journal: //p' update.log)
grep -q '"schema_changed":false' "$journal"
grep -q "content_revision\":\"$packaged_revision\"" "$journal"
test "$(work_identity rust_test work)" = "$identity"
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

# Qualify data recovery on a separate database. Starting an older image on the
# migrated schema is not the rollback path.
db -d postgres -c 'CREATE DATABASE rust_rollback' >/dev/null
"${compose[@]}" exec -T postgres pg_restore --exit-on-error -U rust_test -d rust_rollback < before.dump
legacy_dbadmin rust_rollback >/dev/null
test "$(work_identity rust_rollback "$legacy_table")" = "$identity"
test "$(signing_key rust_rollback)" = "$key"
printf 'PASS: make update (Rust %s) fenced readiness, migrated Python data (%s), verified the %s-passage index, rejected new docs on the old image, replayed and recovered the source database.\n' \
    "$rust_image" "$legacy_image" "$indexed_count"
