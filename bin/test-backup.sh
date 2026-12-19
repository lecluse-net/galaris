#!/usr/bin/env bash
# Exercise the public Make commands with real Docker/PostgreSQL and synthetic data.
set -euo pipefail
cd "$(dirname "$0")/.."
backup_test_root=$(mktemp -d "${TMPDIR:-/tmp}/galaris-backup-test.XXXXXX")
backup_test_project="galaris-backup-test-$$"
build=(docker compose -p "$backup_test_project" -f "$backup_test_root/build.yaml")
compose=(docker compose -p "$backup_test_project" -f "$backup_test_root/compose.yaml")
cleanup() {
    local result=$?
    "${compose[@]}" down --volumes --remove-orphans >/dev/null 2>&1 || true
    docker image rm "$backup_test_project-back" >/dev/null 2>&1 || true
    rm -rf "$backup_test_root"
    exit "$result"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
cat > "$backup_test_root/build.yaml" <<EOF
services:
  back:
    build:
      context: "$PWD/back"
      target: runtime
      args:
        SERVER_PROFILE: "${RUST_TEST_PROFILE:-release}"
      additional_contexts:
        galaris_exec_source: "$PWD/galaris-exec"
        code_executor: "$PWD/code-executor"
        skills_source: "$PWD/back/assets/system_skills"
        service_catalog_source: "$PWD/back/assets/service_catalog"
        product_docs: "$PWD/docs"
        bmad_docs: "$PWD/_bmad-output"
EOF
"${build[@]}" build back
mkdir -p "$backup_test_root/bin" "$backup_test_root/data/files" "$backup_test_root/data/skills"
cp Makefile "$backup_test_root/"
cp bin/backup*.sh bin/update-journal.sh bin/redact-update-log.awk "$backup_test_root/bin/"
cat > "$backup_test_root/.env" <<EOF
APP_ENV=prod
APP_NAME=$backup_test_project
POSTGRES_MODE=external
WEBRTC_TURN_MODE=disabled
POSTGRES_HOST=postgres
POSTGRES_PORT=5432
POSTGRES_USER=testuser
POSTGRES_PASSWORD=synthetic-backup-test-password
POSTGRES_DB=test_db
ENCRYPTION_MASTER_KEY=synthetic-backup-encryption-key-0001
EOF
cat > "$backup_test_root/compose.yaml" <<EOF
name: $backup_test_project
services:
  postgres:
    image: pgvector/pgvector:pg17
    environment:
      POSTGRES_USER: testuser
      POSTGRES_PASSWORD: synthetic-backup-test-password
      POSTGRES_DB: test_db
    tmpfs: [/var/lib/postgresql/data]
    healthcheck:
      test: [CMD-SHELL, "pg_isready -U testuser -d test_db"]
      interval: 1s
      timeout: 5s
      retries: 30
  backend:
    image: pgvector/pgvector:pg17
    entrypoint: [sleep, infinity]
    stop_grace_period: 1s
    env_file: [.env]
    volumes: [./data:/data]
    depends_on:
      postgres: {condition: service_healthy}
EOF
"${compose[@]}" up -d --no-build --wait postgres
mkdir -p "$backup_test_root/artifacts/updates"
if flock "$backup_test_root/artifacts/.maintenance.lock" \
    env -u APP_ENV -u FILE -u RELEASE_DIR make --no-print-directory -C "$backup_test_root" save; then
    echo 'A concurrent maintenance operation was accepted.' >&2; exit 1
fi
"${compose[@]}" exec -T postgres psql -U testuser -d test_db -v ON_ERROR_STOP=1 \
    -c "CREATE TABLE backup_probe(content text); INSERT INTO backup_probe VALUES ('original')"
printf 'original skill\n' > "$backup_test_root/data/skills/private"
printf 'rsync original\n' > "$backup_test_root/data/files/separate"
cp compose.rust-only.yaml "$backup_test_root/"
storage="$backup_test_root/artifacts/updates/compose.storage.standalone.json"
echo '{"services":{"back":{"user":"101:101"}}}' >"$storage"
cat >> "$backup_test_root/compose.yaml" <<EOF_CONFIG
  back:
    image: $backup_test_project-back
    entrypoint: [sleep, infinity]
    command: []
    init: true
    stop_grace_period: 1s
    env_file: [.env]
    networks: [galaris_net, executor_net]
    healthcheck:
      test: ["CMD", "true"]
      interval: 1s
      start_interval: 1s
    volumes:
EOF_CONFIG
for leaf in memory skills service-catalog plugins/catalog thumbnails chat files runs; do
    mkdir -p "$backup_test_root/data/$leaf"
    printf '      - ./data/%s:/data/%s\n' "$leaf" "$leaf" >> "$backup_test_root/compose.yaml"
done
run_root="$backup_test_root/data/runs/40000000-0000-4000-8000-000000000001"
mkdir -m 700 "$run_root"
chmod 700 "$backup_test_root/data/runs"
result_hash=$(printf '{"outcome":"completed"}\n' | sha256sum)
result="$run_root/40000000-0000-4000-8000-000000000002.${result_hash%% *}.result.json"
printf '{"outcome":"completed"}\n' > "$result"
printf '{"purpose":"archive probe"}\n' > "$run_root/input.json"
chmod 600 "$result" "$run_root/input.json"
cat >> "$backup_test_root/compose.yaml" <<EOF_CONFIG
  ssh-executor:
    image: pgvector/pgvector:pg17
    entrypoint: [sleep, infinity]
    stop_grace_period: 1s
    volumes: [./data:/data]
  frontend:
    image: pgvector/pgvector:pg17
    entrypoint: [sleep, infinity]
    stop_grace_period: 1s
networks:
  galaris_net:
    name: ${backup_test_project}_default
    external: true
  executor_net: {}
EOF_CONFIG
standalone=("${compose[@]}" -f "$storage" -f "$backup_test_root/compose.rust-only.yaml")
"${standalone[@]}" up -d --wait --no-build --no-recreate
rust=$("${standalone[@]}" ps -q back)
"${compose[@]}" exec -T postgres psql -U testuser -d test_db -v ON_ERROR_STOP=1 \
    -c "ALTER TABLE backup_probe ADD COLUMN result_hash text; UPDATE backup_probe SET result_hash='${result_hash%% *}'"
check_offline_api() {
    test -z "$("${compose[@]}" ps --all --quiet backend)"
    test "$("${standalone[@]}" ps -q back)" = "$rust"
}
run_maintenance() {
    env -u APP_ENV -u RELEASE_DIR make --no-print-directory -C "$backup_test_root" "$@"
}
check_offline_api
standalone_archive="$backup_test_root/artifacts/backups/standalone.tar.gz"
rust_id=$(docker inspect --format '{{.Image}}' "$rust")
other_id=$(docker inspect --format '{{.Image}}' "$("${compose[@]}" ps -q postgres)")
run_maintenance save FILE="$standalone_archive"
test "$(stat -c %a "$standalone_archive")" = 600
test "$(stat -c %u "$standalone_archive")" = "$(id -u)"
check_offline_api
printf 'invalid archive\n' > "$backup_test_root/invalid.tar.gz"
if run_maintenance restore FILE="$backup_test_root/invalid.tar.gz"; then
    echo 'Invalid archive was accepted.' >&2
    exit 1
fi
test -n "$("${standalone[@]}" ps --status running --quiet back)"
for setting in ENCRYPTION_MASTER_KEY POSTGRES_DB; do
    cp "$backup_test_root/.env" "$backup_test_root/.env.bak"
    sed -i "s/^$setting=.*/$setting=changed/" "$backup_test_root/.env"
    if run_maintenance restore FILE="$standalone_archive"; then
        echo "Standalone restore accepted changed $setting" >&2
        exit 1
    fi
    mv "$backup_test_root/.env.bak" "$backup_test_root/.env"
    check_offline_api
done
sed -i '0,/\.\/data:\/data/s//.\/other:\/data/' "$backup_test_root/compose.yaml"
if run_maintenance save FILE="$backup_test_root/drift.tar.gz"; then
    echo 'Standalone backup accepted a changed data root.' >&2
    exit 1
fi
sed -i 's|\./other:/data|./data:/data|' "$backup_test_root/compose.yaml"
check_offline_api
mv "$backup_test_root/data" "$backup_test_root/moved"
mkdir "$backup_test_root/data"
if run_maintenance save FILE="$backup_test_root/changed-inode.tar.gz"; then
    echo 'Standalone backup accepted a replaced root at the same path.' >&2
    exit 1
fi
rmdir "$backup_test_root/data"
mv "$backup_test_root/moved" "$backup_test_root/data"
check_offline_api
mv "$backup_test_root/data/runs" "$backup_test_root/moved-runs"
mkdir -m 700 "$backup_test_root/data/runs"
if run_maintenance save FILE="$backup_test_root/changed-runs.tar.gz"; then
    echo 'Standalone backup accepted a replaced run directory.' >&2
    exit 1
fi
rmdir "$backup_test_root/data/runs"
mv "$backup_test_root/moved-runs" "$backup_test_root/data/runs"
check_offline_api
# A failed dump must preserve its diagnostic and only resume the previous
# application services. In particular it cannot start the retired backend.
"${standalone[@]}" exec -T postgres psql -U testuser -d postgres -v ON_ERROR_STOP=1 \
    -c 'ALTER DATABASE test_db ALLOW_CONNECTIONS false'
if run_maintenance save FILE="$backup_test_root/offline.tar.gz"; then
    echo 'Standalone backup succeeded with PostgreSQL offline.' >&2
    exit 1
fi
test ! -e "$backup_test_root/offline.tar.gz"
check_offline_api
grep -q 'pg_dump failed' "$backup_test_root"/artifacts/updates/update-*.log
"${standalone[@]}" exec -T postgres psql -U testuser -d postgres -v ON_ERROR_STOP=1 \
    -c 'ALTER DATABASE test_db ALLOW_CONNECTIONS true'
printf 'modified\n' > "$backup_test_root/data/skills/private"
printf 'different\n' > "$result"
"${compose[@]}" exec -T postgres psql -U testuser -d test_db -v ON_ERROR_STOP=1 \
    -c "UPDATE backup_probe SET content='edited', result_hash=NULL; CREATE TABLE later_object(id integer)"
printf 'rsync later\n' > "$backup_test_root/data/files/separate"
run_maintenance restore FILE="$standalone_archive"
test "$(cat "$backup_test_root/data/files/separate")" = 'rsync later'
test "$(find "$backup_test_root/artifacts/backups" -name 'before-restore-*.tar.gz' | wc -l)" -eq 1
test "$("${compose[@]}" exec -T postgres psql -U testuser -d test_db -Atc "SELECT to_regclass('later_object') IS NULL")" = t
test -z "$("${compose[@]}" ps --all --quiet backend)"
test -z "$("${standalone[@]}" ps --status running --quiet back)"
test "$("${compose[@]}" exec -T postgres psql -U testuser -d test_db -Atc 'SELECT content FROM backup_probe')" = original
test "$(cat "$backup_test_root/data/skills/private")" = 'original skill'
restored_hash=$(sha256sum <"$result")
test "$("${compose[@]}" exec -T postgres psql -U testuser -d test_db -Atc 'SELECT result_hash FROM backup_probe')" = "${restored_hash%% *}"
test "$(stat -c %a "$result")" = 600
test "$(stat -c %a "$run_root")" = 700
echo 'PASS: standalone save, drift rejection and offline restore with matched database and private result'

# The default installer uses a named volume with per-root Docker subpaths.
"${standalone[@]}" rm -f back frontend ssh-executor
sed -i 's|\./data:/data|tenant:/data|g; /      - \.\/data\//d' "$backup_test_root/compose.yaml"
cat > "$storage" <<'EOF_CONFIG'
{"services":{"back":{"user":"101:101","volumes":[
EOF_CONFIG
separator=
for leaf in memory skills service-catalog plugins/catalog thumbnails chat files runs; do
    printf '%s{"type":"volume","source":"tenant","target":"/data/%s","volume":{"nocopy":true,"subpath":"%s"}}' \
        "$separator" "$leaf" "$leaf" >> "$storage"
    separator=,
done
echo ']}}}' >>"$storage"
echo 'volumes: {tenant: {}}' >> "$backup_test_root/compose.yaml"
sed -i '/^    volumes:$/d' "$backup_test_root/compose.yaml"
"${standalone[@]}" run --rm --no-deps -T --entrypoint sh ssh-executor -ec \
    'mkdir -p /data/memory /data/skills /data/service-catalog /data/plugins/catalog /data/thumbnails /data/chat /data/files; mkdir -m 700 /data/runs; echo witness > /data/skills/probe'
"${standalone[@]}" up -d --wait --no-build --no-recreate
rust=$("${standalone[@]}" ps -q back)
named_archive="$backup_test_root/artifacts/backups/named.tar.gz"
run_maintenance save FILE="$named_archive"
check_offline_api
"${standalone[@]}" exec -T ssh-executor sh -ec 'echo modified > /data/skills/probe'
run_maintenance save KEEP_STOPPED=1 FILE="$backup_test_root/artifacts/backups/named-stopped.tar.gz"
test -z "$("${standalone[@]}" ps --status running --quiet back)"
run_maintenance restore FILE="$named_archive"
test -z "$("${compose[@]}" ps --all --quiet backend)"
test "$("${standalone[@]}" run --rm --no-deps -T --entrypoint cat ssh-executor /data/skills/probe)" = witness
echo 'PASS: standalone named volume with subpaths and restored file'

# A promoted bundle has no per-project tools tag. Use immutable, qualified
# fixture IDs and preserve the release Compose file throughout recovery.
"${standalone[@]}" rm -f back frontend ssh-executor
release="$backup_test_root/release"
mkdir "$release"
cat >>"$backup_test_root/.env" <<'ENV'
APP_HOST=http://localhost:8484
WEBRTC_ICE_URLS=
WEBRTC_TURN_HOST=
WEBRTC_TURN_PORT=3479
WEBRTC_TURN_RELAY_IP_RESOLVED=
WEBRTC_TURN_SHARED_SECRET=
WEBRTC_TURN_TTL_SECONDS=3600
ENV
revision=$(printf '%040d' 1)
echo "$revision" > "$release/SOURCE_COMMIT"
echo 'services:' > "$release/compose.release.yaml"
for component in rust-back front ssh-executor; do
    digest=$other_id
    case "$component" in
        rust-back) service=back; digest=$rust_id ;;
        front) service=frontend ;;
        *) service=ssh-executor ;;
    esac
    echo "$digest galaris-release-$component:$revision" >> "$release/IMAGE_IDS"
    printf '  %s:\n    image: %s\n    pull_policy: never\n' "$service" "$digest" >> "$release/compose.release.yaml"
done
touch "$release/images.tar.gz"
qualification=(docker run --rm --pull never --network none --read-only --user "$(id -u):$(id -g)"
    --mount "type=bind,source=$release,target=/evidence" --entrypoint /usr/local/bin/galaris-backend "$rust_id" release)
"${qualification[@]}" record-upgrade /evidence --candidate-rust "$rust_id" --previous-rust "$rust_id" \
    --tests-commit "$revision" --tests-sha256 fixture
"${qualification[@]}" qualify /evidence --standalone-tested --native-browser-tested --tests-commit "$revision" --tests-sha256 fixture
cp "$release/IMAGE_IDS" "$release/TESTED_IMAGE_IDS"
(cd "$release" && sha256sum TESTED_IMAGE_IDS QUALIFICATION.json >>SHA256SUMS)
standalone=("${compose[@]}" -f "$release/compose.release.yaml" -f "$storage" -f "$backup_test_root/compose.rust-only.yaml")
"${standalone[@]}" up -d --wait --no-build --no-recreate
rust=$("${standalone[@]}" ps -q back)
release_archive="$backup_test_root/artifacts/backups/release.tar.gz"
run_maintenance save FILE="$release_archive"
check_offline_api
echo changed >>"$release/TESTED_IMAGE_IDS"
if run_maintenance restore FILE="$release_archive"; then
    echo 'Standalone release restore accepted a modified qualification.' >&2
    exit 1
fi
check_offline_api
cp "$release/IMAGE_IDS" "$release/TESTED_IMAGE_IDS"
"${standalone[@]}" exec -T ssh-executor sh -ec 'echo modified > /data/skills/probe'
run_maintenance restore FILE="$release_archive"
test -z "$("${compose[@]}" ps --all --quiet backend)"
test -z "$("${standalone[@]}" ps --status running --quiet back)"
test "$("${standalone[@]}" run --rm --no-deps -T --entrypoint cat ssh-executor /data/skills/probe)" = witness
echo 'PASS: qualified release backup, changed metadata rejected, offline restoration'
