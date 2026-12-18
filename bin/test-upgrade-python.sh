#!/usr/bin/env bash
# Real archived Python application -> current make update. Only invoked on
# an isolated git archive by test-upgrade.sh, never on a user's source path.
set -Eeuo pipefail
umask 077
repo=$PWD
source bin/test-network.sh
site=$1
version=$2
revision=$3
[[ "$site" == "$TMPDIR"/galaris-upgrade.?????? && -d "$site" && -O "$site" &&
   ! -L "$site" && ! -e "$site/.env" && ! -e "$site/.git" && -f "$site/back/tests/restore_probe.py" ]]
suffix=${site##*.}
project="galaris-python-$UID-$$-${suffix,,}"
export APP_NAME=$project COMPOSE_PROJECT_NAME=$project APP_ENV=test
export GALARIS_BUILD_VERSION=$version GALARIS_BUILD_REVISION=$revision
net=$project-net
db=$project-postgres
legacy=$project-backend
mode=embedded
table=tasks
if [[ "$version" == main ]]; then mode=external; table=work; fi
cd "$site"
log=$site/rehearsal.log
stage=preparation
note() { stage=$1; echo "Python $version ($mode) - $stage"; }
run() {
    local rc=0
    "$@" 2>&1 | awk -f "$repo/bin/redact-update-log.awk" > "$log" || rc=$?
    if ((rc)); then tail -n 40 "$log" >&2; return "$rc"; fi
}
# The short-lived project owns every resource below, including its volumes.
for resource in container volume network; do
    existing=$(docker "$resource" ls -q --filter "label=com.docker.compose.project=$project")
    [[ -z "$existing" ]]
done
[[ -z "$(docker network ls -q --filter "name=^$project[-_]")" ]]
[[ -z "$(docker volume ls -q --filter "name=^$project[-_]")" ]]
[[ -z "$(docker image ls -q --filter "reference=$project-*:*")" ]]
[[ -z "$(docker ps -aq --filter "name=^/$project-")" ]]
private_builder=
remove_builder() {
    [[ -n "$private_builder" ]] || return 0
    BUILDX_CONFIG="$site/buildx" docker buildx rm --force "$private_builder" || return
    private_builder=
}
cleanup() {
    local status=$? failed=0 tag list selector
    local -a options
    trap - EXIT ERR
    set +e
    remove_builder || failed=1
    if ((status)); then
        echo "Python $version rehearsal failed during $stage" >&2
        if [[ -d artifacts/updates ]]; then
            for journal in artifacts/updates/update-*.log; do
                [[ ! -f "$journal" ]] || tail -n 9 "$journal" >&2
            done
        fi
    fi
    for resource in container volume network; do
        options=()
        if [[ "$resource" == container ]]; then options=(-a); fi
        for selector in com.docker.compose.project io.galaris.rehearsal; do
            list=$(docker "$resource" ls -q "${options[@]}" --filter "label=$selector=$project") || failed=1
            [[ -n "$list" ]] || continue
            if [[ "$resource" == container ]]; then
                docker container rm -fv $list >/dev/null || failed=1
            else
                docker "$resource" rm $list >/dev/null || failed=1
            fi
        done
    done
    list=$(docker image ls --filter "reference=$project-*:*" --format '{{.Repository}}:{{.Tag}}') || failed=1
    while IFS= read -r tag; do
        [[ "$tag" == "$project-"*:* ]] || continue
        docker image rm --no-prune "$tag" >/dev/null || failed=1
    done <<< "$list"
    if ((failed)); then echo 'Failed to remove rehearsal resources.' >&2; ((status)) || status=1; fi
    exit "$status"
}
trap cleanup EXIT
trap 'echo "Rehearsal failure at ${BASH_SOURCE[0]}:$LINENO" >&2' ERR
trap 'exit 130' INT
trap 'exit 143' TERM
cat > .env <<EOF
APP_ENV=test
APP_NAME=$project
APP_HOST=http://localhost:8484
POSTGRES_HOST=$([[ $mode == embedded ]] && echo postgres || echo db-test)
POSTGRES_MODE=$mode
POSTGRES_PORT=5432
POSTGRES_USER=testuser
POSTGRES_PASSWORD=testpassword
POSTGRES_DB=test_db
DB_LOCK_TIMEOUT_MS=1200
WEBRTC_TURN_MODE=disabled
LOGFIRE_SEND_TO_LOGFIRE=false
GALARIS_FILE_ROOT=/data/files
ENCRYPTION_MASTER_KEY=synthetic-initial-key-for-the-isolated-rehearsal
EOF
# Exercise the original credential volumes and the Code -> SSH mount dependency.
# The rehearsal has no external search, editor sessions or browser navigation.
shared_override() {
    cat <<EOF
  frontend:
    restart: "no"
    ports: ["127.0.0.1::8484"]
    build:
      args:
        VITE_APP_NAME: galaris
    healthcheck:
      interval: 2s
      start_interval: 2s
  ssh-executor:
    restart: "no"
    volumes:
      - history:/data
    healthcheck:
      interval: 2s
      start_interval: 2s
  search: !reset null
  code-executor:
    restart: "no"
    cap_add: !reset []
    security_opt: !override ["no-new-privileges:true"]
  browser-executor:
    restart: "no"
    healthcheck:
      interval: 2s
      start_interval: 2s
EOF
    if [[ "$mode" == embedded ]]; then
        cat <<EOF
  postgres:
    restart: "no"
    networks:
      galaris_net:
        aliases: [db-test]
    healthcheck:
      interval: 1s
EOF
    fi
    cat <<EOF
volumes:
  history: {name: $project-data}
  attachments: {name: $project-files}
networks:
  galaris_net: !override {name: $net, external: true}
  executor_net: !override {name: $project-executor-net, external: true}
  browser_egress: !override {name: $project-egress, external: true}
EOF
}
data_mounts() {
    echo '      - history:/data'
    if [[ "$mode" == external ]]; then echo '      - attachments:/data/files'; fi
}
cat > compose.override.yaml <<EOF
services:
  backend:
    restart: "no"
    volumes:
$(data_mounts)
    environment:
      TMPDIR: $TMPDIR
      XDG_CACHE_HOME: $TMPDIR/cache
      PYTHONPYCACHEPREFIX: $TMPDIR/pycache
    tmpfs:
      - $TMPDIR:mode=1777,size=384m
    healthcheck:
      interval: 2s
      start_interval: 2s
      retries: 45
$(shared_override)
EOF
files=(-f compose.yaml)
if [[ "$mode" == embedded ]]; then files+=(-f compose.postgres.yaml); fi
files+=(-f compose.override.yaml)
previous=(docker compose "${files[@]}")
note 'building the archived server'
if [[ -z "${BUILDX_CONFIG:-}" ]]; then unset BUILDX_CONFIG; fi
if [[ -z "${BUILDX_BUILDER:-}" ]]; then unset BUILDX_BUILDER; fi
if run "${previous[@]}" build backend; then
    :
else
    status=$?
    # A missing Docker overlay can survive --no-cache. Only this diagnostic
    # warrants one retry. Preserve the original output and never prune shared
    # layers, replace the operator's builder, or patch the archived Dockerfile.
    if [[ -n "${BUILDX_BUILDER:-}" ]] ||
        ! grep -Eq 'invalid output path: stat /[^ ]*/overlay2/[^ ]+: no such file or directory' "$log"; then
        exit "$status"
    fi
    note 'retrying the archived build with a disposable builder after a missing Docker layer'
    export BUILDX_CONFIG="$site/buildx"
    docker buildx create --name "$project-history" --driver docker-container >/dev/null
    private_builder=$project-history
    run "${previous[@]}" build --builder "$private_builder" backend
    remove_builder
fi
unset BUILDX_BUILDER BUILDX_CONFIG
run "${previous[@]}" build frontend ssh-executor browser-executor browser-secrets code-executor code-secrets
unset GALARIS_BUILD_VERSION GALARIS_BUILD_REVISION
note 'preparing the current Rust server'
if [[ -n "${UPGRADE_CANDIDATE_RUST_IMAGE:-}" ]]; then
    docker image tag "$UPGRADE_CANDIDATE_RUST_IMAGE" "$project-candidate"
else
    run docker compose --env-file /dev/null -p "$project-candidate" -f "$repo/compose.rust-tests.yaml" build backend
    docker image tag "$project-candidate-backend" "$project-candidate"
fi
test "$(docker run --network none --read-only --rm --entrypoint cat "$legacy" /opt/galaris-version)" = "$version"
label="io.galaris.rehearsal=$project"
for network in "$net" "$project-executor-net" "$project-egress"; do
    create_test_network "$network" --internal --label "$label"
done
docker volume create --label "$label" "$project-probe" >/dev/null
if [[ "$mode" == embedded ]]; then
    run "${previous[@]}" up --no-deps -d --wait --wait-timeout 90 postgres
else
    docker run --label "$label" --name "$db" --network "$net" --network-alias db-test -d \
        --tmpfs /var/lib/postgresql/data:size=1536m -e POSTGRES_DB=test_db \
        -e POSTGRES_USER=testuser -e POSTGRES_PASSWORD=testpassword pgvector/pgvector:pg17 >/dev/null
    limit=$((SECONDS+60))
    until docker exec "$db" pg_isready -h 127.0.0.1 -U testuser -d test_db -q; do
        (( SECONDS < limit )); sleep 1
    done
fi
sql() { docker exec -i "$db" psql -X -qAt -U testuser -d test_db -v ON_ERROR_STOP=1 "$@"; }
run bash bin/init-data-volume.sh "${files[@]}"
mounted=(-v "$project-data:/data" -v "$project-probe:/restore")
if [[ "$mode" == external ]]; then mounted+=(-v "$project-files:/data/files"); fi
files_tool() {
    docker run --pull never --rm -i --network none --user 0:0 "${mounted[@]}" --entrypoint sh "$legacy" -ec "$1"
}
probe() {
    docker run --pull never -i --rm --network "$net" --tmpfs "$TMPDIR:mode=1777,size=384m" \
        --tmpfs /run/galaris-claude:mode=1777,size=256m "${mounted[@]}" \
        -e TMPDIR -e PYTHONPYCACHEPREFIX="$TMPDIR/pycache" -e XDG_CACHE_HOME="$TMPDIR/cache" \
        -e PYTHONPATH=/app -e HOME="$TMPDIR" --env-file .env -e POSTGRES_HOST=db-test -e POSTGRES_DB="$1" \
        --entrypoint bash -w /app "$legacy" -ec "$2"
}
files_tool 'chown app:app /restore'
note 'seeding documents, protected files, credentials, permissions and work'
run probe test_db 'python -m core.dbadmin synchronize --mode test'
run probe test_db 'python /app/tests/restore_probe.py seed'
key=$(files_tool 'cat /restore/keys/ENCRYPTION_MASTER_KEY')
[[ "$key" =~ ^[a-zA-Z0-9_-]{43}=$ ]]
sed -i '/^ENCRYPTION_MASTER_KEY=/d' .env
printf 'ENCRYPTION_MASTER_KEY=%s\n' "$key" >> .env
files_tool 'cat /restore/application.json' > ids.json
sql -v work_table="$table" <<'SQL'
INSERT INTO public.:"work_table" (id, label, status, ai, cost)
VALUES ('00000000-0000-4000-8000-00000000daa1', 'Synthetic restored work', 'SUCCESS', true, 0);
SQL
run "${previous[@]}" up --no-build --pull never -d --wait --wait-timeout 180 backend frontend ssh-executor browser-executor code-executor
old_id=$("${previous[@]}" ps -q backend)
[[ "$(docker inspect --format '{{.Image}}' "$old_id")" == "$(docker image inspect --format '{{.Id}}' "$legacy")" ]]

agent=$(jq -er .agent_id ids.json)
doc=$(jq -er .document_id ids.json)
dataset=$(jq -er .dataset_id ids.json)
attachment=$(jq -er .attachment_id ids.json)
archive=$(jq -er .summary_archive_identity ids.json)
[[ "$archive" =~ ^[0-9a-f-]{36}$ ]]
client() { docker exec -i "$api" curl -sS --max-time 12 -H 'Host: localhost:8484' "$@"; }
check_executors() {
    # Read and use the mounted credentials as the real application user.
    # No credential value is passed on the command line or sent to the host.
    docker exec "$api" sha256sum /run/galaris-{browser,code}/token > executor-digests
    if [[ -e original-digests ]]; then cmp original-digests executor-digests
    else cp executor-digests original-digests; fi
    docker exec "$api" sh -ec '
        printf "Authorization: Bearer %s\n" "$(cat /run/galaris-code/token)" |
            curl --max-time 12 -fsS -H @- http://code-executor:8766/health
    ' | jq -e '.ready==true' >/dev/null
    docker exec "$api" sh -ec '
        printf "X-Galaris-Browser-Token: %s\n" "$(cat /run/galaris-browser/token)" |
            curl --max-time 12 -fsS -H @- -H "Content-Type: application/json" \
                --data-binary "{\"owner\":{\"user_id\":1}}" http://browser-executor:3000/v1/close-owner
    ' | jq -e '.closed==0' >/dev/null
}
login() {
    printf '{"email":"restore-%s@example.com","password":"Restore-drill-password-42!"}' "$1" |
        client -f -H 'Content-Type: application/json' --data-binary @- "$endpoint/auth/login-json" |
        jq -er '.access_token | select(length>0)'
}
read_api() {
    local response code
    response=$(printf 'Authorization: Bearer %s\n' "$1" |
        client -H @- --write-out '%{http_code}' "$endpoint/$2") || return
    code=${response: -3}
    if [[ "$code" != "$3" && !( "$3" == deny && ( "$code" == 403 || "$code" == 404 ) ) ]]; then
        echo "Expected HTTP $3 for ${2%%/*}, received $code" >&2
        return 3
    fi
    printf '%s' "${response%???}"
}
check_api() {
    local outsider route
    local routes=("documents/$doc" "documents/$doc/summary?agent_id=$agent"
        "documents/$doc/content-revisions/1" "documents/$doc/attachments/$attachment?agent_id=$agent"
        "datasets/$dataset" "datasets/$dataset/revisions/1")
    if [[ -n "${owner:-}" ]]; then
        read_api "$owner" auth/me 200 | jq -e '.email=="restore-owner@example.com"' >/dev/null
    fi
    owner=$(login owner)
    outsider=$(login outsider)
    read_api "$owner" auth/me 200 | jq -e '.email=="restore-owner@example.com"' >/dev/null
    read_api "$outsider" auth/me 200 | jq -e '.email=="restore-outsider@example.com"' >/dev/null
    for route in "${routes[@]}"; do read_api "$outsider" "$route" deny >/dev/null; done
    # Compare the exact historical UTF-8 bytes, including whitespace, without
    # embedding copies of the previous release's sample data.
    {
        read_api "$owner" "${routes[0]}" 200 | jq -ec '.item | select(.revision==2) | .payload.text | select(length>0)'
        read_api "$owner" "${routes[1]}" 200 | jq -ec 'select(.keywords==["synthetic","restore"]) | .payload.text | select(length>0)'
        read_api "$owner" "${routes[2]}" 200 | jq -ec '.content // .text // .payload.text | select(length>0)'
        read_api "$owner" "${routes[3]}" 200 | jq -Rsec 'select(.=="restored application attachment")'
        read_api "$owner" "${routes[4]}" 200 | jq -ec '.content | select(length>0)'
        read_api "$owner" "${routes[5]}" 200 | jq -ec '.content | select(length>0)'
    } > "$site/readings.jsonl"
    test "$(wc -l < "$site/readings.jsonl")" = 6
    if [[ -e "$site/original.jsonl" ]]; then cmp "$site/original.jsonl" "$site/readings.jsonl"
    else cp "$site/readings.jsonl" "$site/original.jsonl"; fi
}
verify_database() {
    local table_name=$1
    sql -v work_table="$table_name" <<'SQL' > readings.sql.txt
SELECT id,label,status FROM public.:"work_table" WHERE id='00000000-0000-4000-8000-00000000daa1';
SELECT u.id,u.email,r.code FROM public.users u LEFT JOIN public.assignments a ON a.user_id=u.id AND a.is_default
LEFT JOIN public.roles r ON r.id=a.role_id WHERE email IN ('restore-owner@example.com','restore-outsider@example.com') ORDER BY u.id;
SELECT name,md5(value) FROM public.params WHERE name IN ('AUTH_SECRET_KEY','WEB_PUSH_VAPID_KEYS',
    'PROCESS_N8N_API_TOKEN','PROCESS_N8N_WEBHOOK_AUTH_TOKEN') AND value IS NOT NULL ORDER BY name;
SQL
    if [[ -n "$(sql -c "SELECT to_regclass('public.document_summary_revisions')")" ]]; then
        sql -c "SELECT md5(content) FROM public.document_summary_revisions WHERE id='$archive'" >> readings.sql.txt
    else
        sql -c "SELECT md5(snapshot->>'content') FROM galaris_migration.document_summary_history_sources
                WHERE identity='$archive' AND digest=encode(sha256(convert_to(snapshot::text,'UTF8')),'hex')" >> readings.sql.txt
    fi
    # The historical catalogue removes undeclared parameters on startup.
    # Require the four real encrypted preferences, both users, work and history.
    test "$(grep -Ec '^(AUTH_SECRET_KEY|WEB_PUSH_VAPID_KEYS|PROCESS_N8N_API_TOKEN|PROCESS_N8N_WEBHOOK_AUTH_TOKEN)\|[a-f0-9]{32}$' readings.sql.txt)" = 4
    test "$(grep -Ec 'restore-(owner|outsider)@example.com' readings.sql.txt)" = 2
    grep -Fq '00000000-0000-4000-8000-00000000daa1|Synthetic restored work|SUCCESS' readings.sql.txt
    grep -Eq '^[0-9a-f]{32}$' readings.sql.txt
    test "$(wc -l < readings.sql.txt)" = 8
    if [[ -e original.sql.txt ]]; then cmp original.sql.txt readings.sql.txt
    else cp readings.sql.txt original.sql.txt; fi
}
note 'checking the Python API and original identities'
api=$old_id
endpoint=http://frontend:8484/api
check_api
check_executors
verify_database "$table"

# Switch only the archived fixture to the working tree's control files. The
# installed containers, .env, database and data mounts survive intact.
if [[ "$mode" == embedded ]]; then run make stop; fi
mv bin old-bin
mv docs old-docs
mv project old-project
cp -R "$repo/bin" bin
cp "$repo"/{Makefile,compose.yaml,compose.postgres.yaml,compose.turn.yaml,compose.tools.yaml,compose.rust-only.yaml,compose.online.yaml} .
for source in front browser-executor ssh-executor code-executor; do mv "$source" "old-$source"; done
(cd "$repo" && git ls-files -co --exclude-standard -z -- docs project/decisions project/plans front browser-executor ssh-executor code-executor |
    tar -c --null -T -) | tar -x
chmod -R a+rX docs project/decisions project/plans
current=(docker compose -f compose.yaml -f compose.tools.yaml "${files[@]:2}")
cat > compose.override.yaml <<EOF
services:
  backend:
    volumes:
$(data_mounts)
  back:
    build: !override {context: ./candidate}
    restart: "no"
    healthcheck:
      interval: 2s
      start_interval: 2s
      retries: 20
$(shared_override)
EOF
# The server and nginx run their real entrypoints. Build the current sources
# once, independently of the synthetic site and its private .env.
mkdir candidate
printf 'FROM %s\n' "$project-candidate" > candidate/Dockerfile
cp .env original.env
refuse() {
    local expected=$1 status=0
    make update > "$site/refusal.log" 2>&1 || status=$?
    if (( !status )) || ! grep -Fq "$expected" "$site/refusal.log"; then
        tail -n 25 "$site/refusal.log" | awk -f "$repo/bin/redact-update-log.awk" >&2
        echo "Expected refusal: $expected" >&2
        return 1
    fi
    test "$("${current[@]}" ps --all -q backend)" = "$old_id"
}
if [[ "$mode" == external ]]; then
    note 'rejecting migration of a live site without disrupting its session'
    refuse 'make stop'
    read_api "$owner" auth/me 200 | jq -e '.email=="restore-owner@example.com"' >/dev/null
    run make stop
else
    docker start "$db" >/dev/null
    limit=$((SECONDS+60))
    until docker exec "$db" pg_isready -h 127.0.0.1 -U testuser -d test_db -q; do
        (( SECONDS < limit )); sleep 1
    done
fi
test "$(docker inspect --format '{{.State.Status}}' "$old_id")" = exited
run bash bin/start-rust-only.sh --check-installation "${current[@]:2}"
note 'backing up the stopped site and verifying a separate rollback'
docker exec "$db" pg_dump -Fc -U testuser -d test_db > before.db
files_tool 'tar -C / -czf - data restore' > before.tgz
sql -c 'CREATE DATABASE test_rollback'
docker exec -i "$db" pg_restore --exit-on-error --no-owner --no-acl -U testuser -d test_rollback < before.db
original_mounts=("${mounted[@]}")
for volume in rollback state; do docker volume create --label "$label" "$project-$volume" >/dev/null; done
mounted=(-v "$project-rollback:/data" -v "$project-state:/restore")
files_tool 'tar -C / -xzf - data restore' < before.tgz
run probe test_rollback 'export AUTH_SECRET_KEY="$(cat /restore/keys/AUTH_SECRET_KEY)"; python /app/tests/restore_probe.py verify'
mounted=("${original_mounts[@]}")

if [[ "$mode" == embedded ]]; then
    note 'rejecting a different key before starting the stopped database'
    docker stop "$db" >/dev/null
    sed -i 's/^ENCRYPTION_MASTER_KEY=.*/ENCRYPTION_MASTER_KEY=rejected-test-credential/' .env
    refuse 'Database target or encryption key mismatch'
    test "$(docker inspect --format '{{.State.Status}}' "$db")" = exited
    cp original.env .env
    note 'resuming an interruption with both the stopped Python server and its inert Rust replacement'
    # Delegate every operation to Docker except the exact removal at this
    # boundary. The retry must reconcile the two real containers by identity.
    mkdir interrupt
    cat > interrupt/docker <<'SH'
#!/usr/bin/env bash
if [[ "$#" == 2 && "$1" == rm && "$2" == "$PREVIOUS_SERVER" ]]; then
    echo 'Injected interruption before retirement' >&2
    exit 73
fi
exec "$DOCKER_CLI" "$@"
SH
    chmod 700 interrupt/docker
    DOCKER_CLI=$(command -v docker) PREVIOUS_SERVER="$old_id" PATH="$site/interrupt:$PATH" \
        refuse 'Injected interruption before retirement'
    [[ -d "artifacts/.dbadmin-pending/python-$old_id" ]]
    grep -Eq 'stage=backend-reset .*exit_code=73 command=remove-previous-server' artifacts/updates/update-*.log
    test "$(docker inspect --format '{{.State.Status}}' "$("${current[@]}" ps --all -q back)")" = created
    verify_database work
else
    note 'refusing an empty external database behind an unchanged connection'
    sql -d postgres <<'SQL'
ALTER DATABASE test_db RENAME TO preserved;
CREATE DATABASE test_db;
SQL
    refuse 'Cannot verify the existing Galaris database and signing identity'
    test "$(sql -c "SELECT count(*) FROM pg_tables WHERE schemaname='public'")" = 0
    test ! -e artifacts/.dbadmin-pending
    sql -d postgres <<'SQL'
ALTER DATABASE test_db RENAME TO untouched;
ALTER DATABASE preserved RENAME TO test_db;
SQL
    note 'retaining the stopped server and failure evidence on a real DbAdmin lock conflict'
    (
        coproc HOLDER { sql; }
        pid=$HOLDER_PID
        input=${HOLDER[1]}
        output=${HOLDER[0]}
        release_lock() {
            exec {input}>&-
            wait "$pid"
        }
        trap release_lock EXIT
        printf 'SELECT pg_advisory_lock(6749151842021806167);\n\\echo held\n' >&"$input"
        while IFS= read -r -t 15 line <&"$output"; do [[ "$line" == held ]] && break; done
        [[ "${line:-}" == held ]]
        refuse 'SQLSTATE 55P03'
        [[ -d artifacts/.dbadmin-pending ]]
        grep -Eq 'stage=rust-schema .*exit_code=[1-9][0-9]* command=rust-dbadmin-synchronize' artifacts/updates/update-*.log
        grep -Fq 'SQLSTATE 55P03' artifacts/updates/update-*.log
        verify_database "$table"
    )
fi
[[ "$(docker inspect --format '{{.State.Status}}' "$old_id")" == exited ]]
note 'running the direct offline source update'
run make update
check_rust() {
    test ! -e artifacts/.dbadmin-pending
    cmp original.env .env
    test -z "$("${current[@]}" ps --all -q backend)"
    api=$("${current[@]}" ps -q back)
    [[ "$(docker inspect --format '{{.State.Health.Status}}' "$api")" == healthy ]]
    [[ "$(docker inspect --format '{{.State.Health.Status}}' "$("${current[@]}" ps -q ssh-executor)")" == healthy ]]
    endpoint=http://edge:8484/api
    client -f "$endpoint/health/ready" | jq -e '.status=="ready" and .rollout=="active"' >/dev/null
    check_api
    check_executors
    verify_database work
    [[ -z "$(sql -c "SELECT to_regclass('public.tasks')")" ]]
    if grep -Fq -f <(printf '%s\n' "$key" rejected-test-credential Restore-drill-password-42!) artifacts/updates/update-*.log; then
        echo 'A rehearsal credential reached the update journal.' >&2
        return 1
    fi
}
check_rust
note 'replaying the update and checking the migrated application again'
run make stop
run make update
grep -Fq '"schema_changed":false' "$log"
check_rust
echo "PASS $version -> Rust: offline migration, replay, rollback, protected API, history, file, work and credentials."
