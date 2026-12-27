#!/usr/bin/env bash
# Real Docker DNS, Compose scaling, DbAdmin, Axum and nginx reload. No project
# .env, installed data, fixed host ports or external messaging accounts.
set -euo pipefail
trap 'echo "Online deployment test failed at line $LINENO" >&2' ERR
export TMPDIR=${TMPDIR:-"$HOME/.codex/tmp/assistant"}
mkdir -p "$TMPDIR"
repo=$PWD
project="galaris-online-$UID-$$"
source bin/test-network.sh
test_networks=()
export APP_ENV=test RELEASE_DIR=''
base=(docker compose --env-file /dev/null -p "$project" -f compose.yaml)
standalone=("${base[@]}" -f compose.rust-only.yaml)
cleanup() {
    local rc=$?
    if [[ -n "${probe:-}" ]]; then kill "$probe" 2>/dev/null || true; fi
    if [[ -n "${transfer:-}" ]]; then wait "$transfer" || true; fi
    if (( rc != 0 )); then
        "${base[@]}" logs --timestamps --no-color --tail 40 postgres back 2>&1 |
            awk -f bin/redact-update-log.awk >&2 || true
    fi
    if declare -p online_stack >/dev/null 2>&1; then
        "${online_stack[@]}" down -v --remove-orphans || echo 'Fixture cleanup failed' >&2
    else
        "${base[@]}" down -v --remove-orphans || echo 'Fixture cleanup failed' >&2
    fi
    for network in "${test_networks[@]}"; do
        if ! docker network rm "$network"; then
            echo "Failed to clean up test network $network" >&2
            if ((rc == 0)); then rc=1; fi
        fi
    done
    docker image rm "$project-front:a" "$project-front:b" "$project-front:broken" || true
    for tag in "$project-backend" "$project-backend:next" "$project-backend:before" "$project-backend:after" "$project-front:dev" "$project-edge"; do
        if docker image inspect "$tag" >/dev/null 2>&1; then docker image rm "$tag" || true; fi
    done
    cd "$repo"
    rm -rf -- "$work"
    exit "$rc"
}
if [[ -z "${ONLINE_TEST_IMAGE:-}" ]]; then
    docker compose --env-file /dev/null -p "$project" -f back/tests/compose/base.yaml build backend
    ONLINE_TEST_IMAGE="$project-backend"
fi
export ONLINE_TEST_IMAGE
docker image inspect "$ONLINE_TEST_IMAGE" >/dev/null
work=$(mktemp -d "$TMPDIR/online.XXXXXXXX")
cp compose.online.yaml compose.postgres.yaml front/nginx.conf "$work/"
mkdir "$work/bin"
cp bin/redact-update-log.awk "$work/bin/"
source bin/update-journal.sh
source bin/online-update.sh
cd "$work"
update_journal="$work/deployment.log"
update_phase=preparation
export POSTGRES_PASSWORD=synthetic-only
printf 'POSTGRES_PASSWORD=%s\n' "$POSTGRES_PASSWORD" > .env
trap cleanup EXIT
cat > compose.yaml <<'YAML'
services:
  postgres:
    image: pgvector/pgvector:1.0.0-pg17@sha256:5b07d56d9dff59b4dcfa6bb385f1870c9c4a2f30389bab4444e8d361e0739061
    environment: &db
      POSTGRES_DB: rust_test
      POSTGRES_USER: rust_test
      POSTGRES_PASSWORD: ${POSTGRES_PASSWORD}
    networks: [galaris_net]
    healthcheck:
      test: ["CMD", "pg_isready", "-h", "127.0.0.1", "-U", "rust_test"]
      interval: 1s
      timeout: 3s
      retries: 20
  back:
    # Use the installed stack's startup and shutdown order with our disposable database.
    extends:
      file: compose.postgres.yaml
      service: back
    image: ${ONLINE_TEST_IMAGE}
    healthcheck:
      test: ["CMD", "curl", "--fail", "--silent", "--max-time", "4", "http://127.0.0.1:8000/api/health/ready"]
      interval: 5s
      timeout: 5s
      retries: 5
      start_period: 90s
    networks: [galaris_net, executor_net]
    environment:
      <<: *db
      APP_ENV: test
      DBADMIN_COMMAND_TIMEOUT_SECONDS: ${DBADMIN_COMMAND_TIMEOUT_SECONDS-0}
      DB_LOCK_TIMEOUT_MS: ${DB_LOCK_TIMEOUT_MS-10000}
      WEBRTC_TURN_MODE: disabled
      GALARIS_FILE_ROOT: /data/files
      ENCRYPTION_MASTER_KEY: "synthetic legacy master passphrase 01"
    volumes: [files:/data/files]
    tmpfs:
      - /data/runs:mode=0700,uid=65534,gid=65534
      - /run/galaris-claude/workspaces:mode=0700,uid=65534,gid=65534
  frontend:
    image: ${FRONT_IMAGE}
    container_name: ${COMPOSE_PROJECT_NAME}-front
    ports: ["127.0.0.1::8484"]
    networks: [galaris_net]
  browser-executor:
    image: nginx:stable-alpine@sha256:83cc137be6094da4a311e2882a048eb15d463ff06250f4c05dd611d27468bdce
    profiles: [unused]
    networks: [executor_net]
volumes:
  files:
networks:
  galaris_net:
    external: true
    name: ${COMPOSE_PROJECT_NAME}_galaris_net
  executor_net:
    external: true
    name: ${COMPOSE_PROJECT_NAME}_executor_net
YAML
for network in "${project}_galaris_net" "${project}_executor_net"; do
    create_test_network "$network" --internal
    test_networks+=("$network")
done
printf 'services: {}\n' > compose.rust-only.yaml
cat > Dockerfile <<'DOCKER'
FROM nginx:stable-alpine@sha256:83cc137be6094da4a311e2882a048eb15d463ff06250f4c05dd611d27468bdce
COPY nginx.conf /etc/nginx/conf.d/default.conf
ARG GENERATION
RUN cd /usr/share/nginx/html && mkdir -p assets && echo "$GENERATION" >index.html && \
    echo "$GENERATION" >"assets/$GENERATION.js" && touch /var/run/nginx.pid && \
    chown nginx /var/run/nginx.pid /var/cache/nginx
USER nginx
EXPOSE 8484
ENV FIXTURE_GENERATION=$GENERATION
# The standby API can be ready before nginx starts listening.
CMD ["sh", "-ec", "if [ \"$FIXTURE_GENERATION\" = b ]; then sleep 5; fi; exec nginx -g 'daemon off;'"]
DOCKER
for version in a b broken; do
    if [[ "$version" == broken ]]; then sed -i 's/set $api_backend back:8000;/set $api_backend invalid:8000;/' nginx.conf; fi
    docker build --network none -q -t "$project-front:$version" --build-arg GENERATION="$version" .
done
export FRONT_IMAGE="$project-front:a"
# Validate the Compose model before starting any services. A proxy on a
# shared network needs the original Vite name and no host port.
(
    export APP_ENV=dev
    image=$(docker image inspect --format '{{.Id}}' "$FRONT_IMAGE")
    # This model check needs a Compose-private network, regardless of how
    # the disposable networks were allocated on the host.
    cat > unpublished.yaml <<'YAML'
services:
  frontend:
    ports: !reset []
networks:
  galaris_net: !override {internal: true}
YAML
    standalone+=(-f unpublished.yaml)
    if online_model "$image"; then echo 'Missing frontend ingress accepted.' >&2; exit 1; fi
    cat > proxy.yaml <<'YAML'
services:
  frontend:
    networks: [proxy]
networks:
  proxy:
    external: true
YAML
    standalone+=(-f proxy.yaml)
    if APP_ENV=prod online_model "$image"; then echo 'Unpublished production gateway accepted.' >&2; exit 1; fi
    online_model "$image" > routing.json
    "${standalone[@]}" -f compose.online.yaml -f routing.json config --format json |
        jq -e --arg name "$project-front" '
            .services.frontend.container_name == $name and
            .services.frontend.environment.GALARIS_ROLLOUT == "1" and
            (.services.frontend.networks | has("proxy")) and
            all(.services.frontend, .services.edge, .services.back; (.ports | length) == 0)' >/dev/null
    printf 'services:\n  back:\n    ports: ["127.0.0.1::8000"]\n' > exposed.yaml
    standalone+=(-f exposed.yaml)
    if online_model "$image"; then echo 'Exposed Rust server accepted.' >&2; exit 1; fi
)
# Use an earlier Rust server when available. The candidate must work without
# any source fingerprint, including when the installed image still carries one.
printf "FROM %s\nLABEL fixture=installed\n" "${ONLINE_TEST_PREVIOUS_IMAGE:-$ONLINE_TEST_IMAGE}" |
    docker build --network none -q -t "$project-backend:before" -
printf "FROM %s\nLABEL fixture=candidate\n" "$ONLINE_TEST_IMAGE" |
    docker build --network none -q -t "$project-backend:after" -
export ONLINE_TEST_IMAGE="$project-backend:before"
export DBADMIN_COMMAND_TIMEOUT_SECONDS=600 DB_LOCK_TIMEOUT_MS=10000
"${base[@]}" up -d --wait --pull never postgres
"${base[@]}" run --rm --no-deps -T --pull never --user 0:0 --entrypoint chown back 65534:65534 /data/files
"${base[@]}" run --rm --no-deps -T --pull never back dbadmin synchronize --mode test >/dev/null
online_bootstrap
# Existing installations recorded the synchronization timeout in the Compose digest.
"${standalone[@]}" config --format json |
    jq -Sce 'del(.services.frontend.image, .services.back.image) |
        walk(if type == "object" then del(.build) else . end)' |
    sha256sum | cut -d ' ' -f1 > "$online/settings"
"${online_stack[@]}" up -d --pull never
online_finish_bootstrap
unset DBADMIN_COMMAND_TIMEOUT_SECONDS
# Exercise the same inventory check on a host with only Docker in PATH.
mkdir "$work/docker-only"
ln -s "$(command -v docker)" "$work/docker-only/docker"
[[ "$(PATH="$work/docker-only" online_running "${base[@]:2}")" == running ]]
online_before_update "${base[@]:2}"
[[ "$application_state" == running ]]
gateway=$(online_container edge)
initial=$(online_container back)
fetch() {
    docker exec "$gateway" wget -T 3 -t 1 -qO- "http://127.0.0.1:8484/$1"
}
[[ $(fetch '') == a ]]
fetch api/openapi.json | jq -e '.openapi and (.paths | length > 0)' >/dev/null
client() {
    docker run --rm --pull never --network "${project}_galaris_net" --read-only -i \
        --entrypoint curl "$ONLINE_TEST_IMAGE" -fsS --max-time 10 -H 'Host: localhost:8484' "$@"
}
account='{"email":"operator@example.com","password":"Synthetic!Online42","display_name":"Synthetic operator"}'
api=http://edge:8484/api
client -H 'Content-Type: application/json' -d "$account" "$api/auth/register" >/dev/null
token=$(client -H 'Content-Type: application/json' -d "$account" "$api/auth/login-json" | jq -er .access_token)
authenticated() {
    printf 'Authorization: Bearer %s\n' "$token" | client -H @- "$@"
}
authenticated -X PUT "$api/auth/me/help-dismissals/before" >/dev/null
export ONLINE_TEST_IMAGE="$project-backend:after"
if DB_LOCK_TIMEOUT_MS=20000 online_update; then echo 'Changed runtime lock timeout accepted.' >&2; exit 1; fi
[[ ! -e "$pending" && $(online_container back) == "$initial" ]]
export FRONT_IMAGE="$project-front:broken"
if online_update; then echo 'Invalid proxy accepted.' >&2; exit 1; fi
[[ ! -e "$pending" && $(online_container back) == "$initial" && $(fetch '') == a ]]
online_proxy active
export FRONT_IMAGE="$project-front:b"
sql() {
    "${base[@]}" exec -T postgres psql --no-psqlrc -v ON_ERROR_STOP=1 -U rust_test -d rust_test -c "$1"
}
sql 'ALTER TABLE users ALTER COLUMN created_at DROP DEFAULT'
if online_update; then echo 'Schema drift accepted.' >&2; exit 1; fi
[[ $(online_container back) == "$initial" ]]
sql 'ALTER TABLE users ALTER COLUMN created_at SET DEFAULT now()'
before=$(sql "SELECT 'public.users'::regclass::oid, to_regclass('public.dbadmin_runs')")
# A failure after a write on the candidate must not replay that request.
pause_after_routing() {
    if (online_handover() { exit 71; }; online_update); then
        echo 'Expected the injected controller interruption.' >&2
        return 1
    else
        [[ $? == 71 ]] || return 1
    fi
    read -r phase owner _ candidate _ < "$pending"
    [[ "$phase" == drain && $(online_role "$owner") == active && $(online_role "$candidate") == standby ]]
}
pause_after_routing
# The candidate must expose the same revision through Docker and its packaged files.
revision=$(docker inspect --format '{{index .Config.Labels "org.opencontainers.image.revision"}}' "$candidate")
[[ -n "$revision" && $(docker exec "$candidate" cat /opt/galaris-revision) == "$revision" ]]
docker exec "$candidate" test -s /opt/galaris-version
authenticated -X PUT "$api/auth/me/help-dismissals/rollback" >/dev/null
docker stop --timeout 15 "$candidate"
if online_resume; then echo 'Dead candidate was accepted.' >&2; exit 1; fi
[[ ! -e "$pending" && $(online_container back) == "$initial" && $(fetch '') == a ]]
online_proxy active
authenticated "$api/auth/me/help-dismissals" | jq -e 'sort==["before","rollback"]' >/dev/null
docker exec "$gateway" sh -ec '
    while :; do
        wget -T 3 -t 1 -qO /dev/null http://127.0.0.1:8484/api/health/ready
        wget -T 3 -t 1 -qO /dev/null http://127.0.0.1:8484/
        echo ok
        sleep 0.05
    done' >samples &
probe=$!
# nginx buffers this authenticated request on the original connection.
# Keep the body open across the switch and more than five minutes of
# controller time. Only the controller clock advances, not the HTTP client.
slow_write() {
    {
        printf 'first chunk'
        for attempt in {1..300}; do
            if [[ -f release-upload ]]; then
                printf 'last chunk'
                return 0
            fi
            sleep 0.1
        done
        return 1
    } | client --max-time 40 --upload-file - -H "Authorization: Bearer $token" \
        -H 'Expect:' -o /dev/null -w '%{http_code}' "$api/auth/me/help-dismissals/stream"
}
slow_write >stream-result &
transfer=$!
(
    polls=0
    sleep() {
        if [[ ${FUNCNAME[1]} == online_idle ]]; then
            SECONDS=$((SECONDS + 301))
            (( ++polls ))
            if (( polls == 2 )); then
                grep -q '^drain ' "$pending" || return
                [[ $(online_role "$initial") == drained && $(fetch '') == b ]] || return
                touch release-upload
            fi
        fi
        command sleep "$@"
    }
    online_update
    (( polls >= 2 ))
)
wait "$transfer"
unset transfer
[[ $(<stream-result) == 204 ]]
[[ $(online_container back) != "$initial" && ! -e "$pending" ]]
[[ $(docker exec "$(online_container back)" printenv DBADMIN_COMMAND_TIMEOUT_SECONDS) == 0 ]]
[[ $(fetch '') == b && $(fetch assets/a.js) == a && $(fetch assets/b.js) == b ]]
online_proxy active
authenticated "$api/auth/me/help-dismissals" | jq -e 'sort==["before","rollback","stream"]' >/dev/null
export FRONT_IMAGE="$project-front:a"
# Interrupt the controller after a real route switch, before worker handoff.
pause_after_routing
[[ $(fetch '') == a ]]
authenticated -X PUT "$api/auth/me/help-dismissals/during" >/dev/null
online_resume
[[ ! -e "$pending" && $(online_container back) == "$candidate" ]]
[[ $(fetch '') == a && $(online_container edge) == "$gateway" ]]
online_proxy active
authenticated "$api/auth/me/help-dismissals" | jq -e 'sort==["before","during","rollback","stream"]' >/dev/null
[[ $(sql "SELECT 'public.users'::regclass::oid, to_regclass('public.dbadmin_runs')") == "$before" ]]
kill -0 "$probe"
kill "$probe"
wait "$probe" || true
unset probe
standalone=("${online_stack[@]}")
"${standalone[@]}" stop
online_before_update "${base[@]:2}"
[[ "$application_state" == stopped ]]
"${standalone[@]}" up -d --no-recreate --no-build --pull never --wait --wait-timeout 90
online_wait "$candidate" active 30
online_proxy active
count=$(wc -l <samples)
(( count >= 10 ))
printf 'Two handovers, %s successful HTTP probe pairs, zero failures.\n' "$count"

# In development the published Vite process must keep serving its original
# port while the proxy switches the backend. Run Vite with the actual proxy.
"${online_stack[@]}" rm -s -f edge back frontend
export APP_ENV=dev APP_NAME=$project FRONT_IMAGE="$project-front:dev"
standalone=("${base[@]}" -f compose.rust-only.yaml)
mkdir front
cp "$repo/front/"{Dockerfile,package.json,package-lock.json,backendProxy.ts,nginx.conf} front/
echo 'dev fixture' > front/index.html
echo "import { backendProxy } from './backendProxy'; export default {server: {proxy: backendProxy}}" > front/vite.config.ts
cat front/Dockerfile - <<'DOCKER' | docker build -q -t "$FRONT_IMAGE" --target fixture -f - front
FROM dev-stage AS fixture
COPY index.html backendProxy.ts vite.config.ts ./
DOCKER
online_bootstrap
"${online_stack[@]}" config --format json | jq -e '
    .services.frontend.ports[0].host_ip == "127.0.0.1" and
    .services.frontend.ports[0].target == 8484 and
    (.services.edge.ports | length) == 0' >/dev/null
"${online_stack[@]}" up -d --pull never
online_finish_bootstrap
gateway=$(online_container edge)
initial=$(online_container back)
vite=$(online_container frontend)
docker exec "$vite" sh -ec 'test "$(id -un)" = node && test -w /app/node_modules'
binding=$("${online_stack[@]}" port frontend 8484)
printf 'FROM %s\nLABEL fixture=next\n' "$ONLINE_TEST_IMAGE" |
    docker build --network none -q -t "$project-backend:next" -
export ONLINE_TEST_IMAGE="$project-backend:next"
online_before_update "${base[@]:2}"
[[ "$application_state" == running ]]
echo ' ' >> front/package-lock.json
if online_update; then echo 'Outdated Vite dependencies accepted.' >&2; exit 1; fi
[[ $(online_container back) == "$initial" && $(online_container frontend) == "$vite" ]]
online_proxy active
cp "$repo/front/package-lock.json" front/
online_update
online_proxy active
[[ $(online_container back) != "$initial" && $(online_container frontend) == "$vite" ]]
[[ $(online_container edge) == "$gateway" && $("${online_stack[@]}" port frontend 8484) == "$binding" ]]
echo 'Development handover preserved Vite and its published port.'
