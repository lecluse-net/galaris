#!/usr/bin/env bash
# Exercise the public Make commands with real Docker/PostgreSQL and synthetic data.
set -euo pipefail
cd "$(dirname "$0")/.."
backup_test_root=$(mktemp -d "${TMPDIR:-/tmp}/galaris-backup-test.XXXXXX")
backup_test_project="galaris-backup-test-$$"
build=(docker compose -p "$backup_test_project" -f "$PWD/compose.test.yaml" -f "$backup_test_root/build.yaml")
compose=(docker compose -p "$backup_test_project" -f "$backup_test_root/compose.yaml")
cleanup() {
    local result=$?
    "${compose[@]}" down --volumes --remove-orphans >/dev/null 2>&1 || true
    docker image rm "$backup_test_project-backend" "$backup_test_project-rust-backend" "$backup_test_project-code-executor" >/dev/null 2>&1 || true
    rm -rf "$backup_test_root"
    exit "$result"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
cat > "$backup_test_root/build.yaml" <<EOF
services:
  backend:
    build:
      context: "$PWD/back"
      target: base
  code-executor:
    build:
      context: "$PWD/code-executor"
      target: runtime
  rust-backend:
    build:
      context: "$PWD/backend"
      target: runtime
      additional_contexts:
        galaris_exec_source: "$PWD/galaris-exec"
        code_executor: "$PWD/code-executor"
        skills_source: "$PWD/backend/assets/system_skills"
        service_catalog_source: "$PWD/backend/assets/service_catalog"
        product_docs: "$PWD/docs"
        project_docs: "$PWD/project"
EOF
"${build[@]}" build backend rust-backend code-executor
mkdir -p "$backup_test_root/bin" "$backup_test_root/back/core" "$backup_test_root/data/files" "$backup_test_root/data/skills"
cp Makefile "$backup_test_root/"
cp bin/backup*.sh bin/update-journal.sh bin/redact-update-log.awk "$backup_test_root/bin/"
cp back/core/backup.py "$backup_test_root/back/core/"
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
    image: $backup_test_project-backend
    entrypoint: [sleep, infinity]
    stop_grace_period: 1s
    env_file: [.env]
    volumes: [./data:/data]
    depends_on:
      postgres: {condition: service_healthy}
EOF
"${compose[@]}" up -d --no-build --wait
mkdir -p "$backup_test_root/artifacts"
if flock "$backup_test_root/artifacts/.maintenance.lock" \
    env -u APP_ENV -u FILE -u RELEASE_DIR make --no-print-directory -C "$backup_test_root" save; then
    echo 'A concurrent maintenance operation was accepted.' >&2; exit 1
fi
test -n "$("${compose[@]}" ps --status running --quiet backend)"
"${compose[@]}" exec -T postgres psql -U testuser -d test_db -v ON_ERROR_STOP=1 \
    -c "CREATE TABLE backup_probe(content text); INSERT INTO backup_probe VALUES ('original')"
printf 'original skill\n' > "$backup_test_root/data/skills/private"
printf 'rsync original\n' > "$backup_test_root/data/files/separate"
env -u APP_ENV -u FILE -u RELEASE_DIR make --no-print-directory -C "$backup_test_root" save
mapfile -t archives < <(find "$backup_test_root/artifacts/backups" -name 'galaris-*.tar.gz')
test "${#archives[@]}" -eq 1
archive=${archives[0]}
test "$(stat -c %a "$archive")" = 600
test "$(stat -c %u "$archive")" = "$(id -u)"
test -n "$("${compose[@]}" ps --status running --quiet backend)"
env -u APP_ENV -u RELEASE_DIR make --no-print-directory -C "$backup_test_root" save \
    KEEP_STOPPED=1 FILE="$backup_test_root/artifacts/backups/rsync-coordinated.tar.gz"
test -z "$("${compose[@]}" ps --status running --quiet backend)"
"${compose[@]}" start backend
"${compose[@]}" exec -T postgres psql -U testuser -d test_db -v ON_ERROR_STOP=1 \
    -c "UPDATE backup_probe SET content='later'; CREATE TABLE later_object(id integer)"
printf 'later skill\n' > "$backup_test_root/data/skills/private"
printf 'rsync later\n' > "$backup_test_root/data/files/separate"
printf 'invalid archive\n' > "$backup_test_root/invalid.tar.gz"
if env -u APP_ENV -u RELEASE_DIR make --no-print-directory -C "$backup_test_root" restore FILE="$backup_test_root/invalid.tar.gz"; then
    echo 'Invalid archive was accepted.' >&2; exit 1
fi
test -n "$("${compose[@]}" ps --status running --quiet backend)"
env -u APP_ENV -u FILE -u RELEASE_DIR make --no-print-directory -C "$backup_test_root" restore "$archive"
test -z "$("${compose[@]}" ps --status running --quiet backend)"
test "$("${compose[@]}" exec -T postgres psql -U testuser -d test_db -Atc 'SELECT content FROM backup_probe')" = original
test "$("${compose[@]}" exec -T postgres psql -U testuser -d test_db -Atc "SELECT to_regclass('later_object') IS NULL")" = t
test "$(cat "$backup_test_root/data/skills/private")" = 'original skill'
test "$(cat "$backup_test_root/data/files/separate")" = 'rsync later'
test "$(find "$backup_test_root/artifacts/backups" -name 'before-restore-*.tar.gz' | wc -l)" -eq 1
echo 'PASS: real make save/restore, failed preflight without downtime, DB/data replacement, recovery archive and rsync exclusion'

# Mirror the installed standalone labels and mounts using inert service
# processes. The API container must stay absent even during save recovery.
"${compose[@]}" rm -f backend
cp compose.rust-only.yaml "$backup_test_root/"
storage="$backup_test_root/artifacts/updates/compose.storage.standalone.json"
echo '{"services":{"rust-backend":{"user":"101:101"}}}' >"$storage"
cat >> "$backup_test_root/compose.yaml" <<EOF_CONFIG
  rust-backend:
    image: $backup_test_project-rust-backend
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
for leaf in memory skills service-catalog plugins/catalog thumbnails chat files; do
    mkdir -p "$backup_test_root/data/$leaf"
    printf '      - ./data/%s:/data/%s\n' "$leaf" "$leaf" >> "$backup_test_root/compose.yaml"
done
cat >> "$backup_test_root/compose.yaml" <<EOF_CONFIG
  ssh-executor:
    image: $backup_test_project-backend
    entrypoint: [sleep, infinity]
    stop_grace_period: 1s
    volumes: [./data:/data]
  frontend:
    image: $backup_test_project-backend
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
rust=$("${standalone[@]}" ps -q rust-backend)
check_offline_api() {
    test -z "$("${compose[@]}" ps --all --quiet backend)"
    test "$("${standalone[@]}" ps -q rust-backend)" = "$rust"
}
run_maintenance() {
    env -u APP_ENV -u RELEASE_DIR make --no-print-directory -C "$backup_test_root" "$@"
}
check_offline_api
standalone_archive="$backup_test_root/artifacts/backups/standalone.tar.gz"
tools_id=$(docker image inspect --format '{{.Id}}' "$backup_test_project-backend")
rust_id=$(docker inspect --format '{{.Image}}' "$rust")
other_id=$(docker inspect --format '{{.Image}}' "$("${compose[@]}" ps -q postgres)")
# The installed Rust digest must suffice even when the offline Python tag
# belongs to an unrelated service.
docker image tag "$other_id" "$backup_test_project-backend"
run_maintenance save FILE="$standalone_archive"
docker image tag "$tools_id" "$backup_test_project-backend"
check_offline_api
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
"${compose[@]}" exec -T postgres psql -U testuser -d test_db -v ON_ERROR_STOP=1 \
    -c "UPDATE backup_probe SET content='edited'"
run_maintenance restore FILE="$standalone_archive"
test -z "$("${compose[@]}" ps --all --quiet backend)"
test -z "$("${standalone[@]}" ps --status running --quiet rust-backend)"
test "$("${compose[@]}" exec -T postgres psql -U testuser -d test_db -Atc 'SELECT content FROM backup_probe')" = original
test "$(cat "$backup_test_root/data/skills/private")" = 'original skill'
echo 'PASS: standalone save, resume without Python API, drift rejection and offline restore'

# The default installer uses a named volume with per-root Docker subpaths.
"${standalone[@]}" rm -f rust-backend frontend ssh-executor
sed -i 's|\./data:/data|tenant:/data|g; /      - \.\/data\//d' "$backup_test_root/compose.yaml"
cat > "$storage" <<'EOF_CONFIG'
{"services":{"rust-backend":{"user":"101:101","volumes":[
EOF_CONFIG
separator=
for leaf in memory skills service-catalog plugins/catalog thumbnails chat files; do
    printf '%s{"type":"volume","source":"tenant","target":"/data/%s","volume":{"nocopy":true,"subpath":"%s"}}' \
        "$separator" "$leaf" "$leaf" >> "$storage"
    separator=,
done
echo ']}}}' >>"$storage"
echo 'volumes: {tenant: {}}' >> "$backup_test_root/compose.yaml"
sed -i '/^    volumes:$/d' "$backup_test_root/compose.yaml"
"${standalone[@]}" run --rm --no-deps -T --entrypoint sh ssh-executor -ec \
    'mkdir -p /data/memory /data/skills /data/service-catalog /data/plugins/catalog /data/thumbnails /data/chat /data/files; echo witness > /data/skills/probe'
"${standalone[@]}" up -d --wait --no-build --no-recreate
rust=$("${standalone[@]}" ps -q rust-backend)
named_archive="$backup_test_root/artifacts/backups/named.tar.gz"
run_maintenance save FILE="$named_archive"
check_offline_api
"${standalone[@]}" exec -T ssh-executor sh -ec 'echo modified > /data/skills/probe'
run_maintenance save KEEP_STOPPED=1 FILE="$backup_test_root/artifacts/backups/named-stopped.tar.gz"
test -z "$("${standalone[@]}" ps --status running --quiet rust-backend)"
run_maintenance restore FILE="$named_archive"
test -z "$("${compose[@]}" ps --all --quiet backend)"
test "$("${standalone[@]}" run --rm --no-deps -T --entrypoint cat ssh-executor /data/skills/probe)" = witness
echo 'PASS: standalone named volume with subpaths and restored file'

# A promoted bundle has no per-project tools tag. Use immutable, qualified
# fixture IDs and preserve the release Compose file throughout recovery.
"${standalone[@]}" rm -f rust-backend frontend ssh-executor
release="$backup_test_root/release"
mkdir "$release" "$backup_test_root/back/scripts"
cp back/scripts/release_qualification.py "$backup_test_root/back/scripts/"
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
echo "$tools_id" > "$release/REFERENCE_IMAGE_ID"
executor_id=$(docker image inspect --format '{{.Id}}' "$backup_test_project-code-executor")
echo 'services:' > "$release/compose.release.yaml"
for component in code-executor rust-back front ssh-executor; do
    digest=$tools_id
    case "$component" in
        code-executor) service=code-executor; digest=$executor_id ;;
        rust-back) service=rust-backend; digest=$rust_id ;;
        front) service=frontend ;;
        *) service=ssh-executor ;;
    esac
    echo "$digest galaris-release-$component:$revision" >> "$release/IMAGE_IDS"
    printf '  %s:\n    image: %s\n    pull_policy: never\n' "$service" "$digest" >> "$release/compose.release.yaml"
    if [[ "$component" == code-executor ]]; then
        printf '    entrypoint: [sleep, infinity]\n    stop_grace_period: 1s\n' >> "$release/compose.release.yaml"
    fi
done
touch "$release/images.tar.gz"
qualification=(docker run --rm --pull never --network none --user "$(id -u):$(id -g)" --entrypoint python3
    -v "$release:/evidence" -v "$PWD/back/scripts/release_qualification.py:/qualification.py:ro" "$tools_id" /qualification.py)
"${qualification[@]}" record-upgrade /evidence --previous "$tools_id" --candidate "$tools_id" --candidate-rust "$rust_id" --previous-rust "$rust_id" \
    --tests-commit "$revision" --tests-sha256 fixture
"${qualification[@]}" qualify /evidence --standalone-tested --tests-commit "$revision" --tests-sha256 fixture
cp "$release/IMAGE_IDS" "$release/TESTED_IMAGE_IDS"
(cd "$release" && sha256sum TESTED_IMAGE_IDS QUALIFICATION.json >>SHA256SUMS)
standalone=("${compose[@]}" -f "$release/compose.release.yaml" -f "$storage" -f "$backup_test_root/compose.rust-only.yaml")
"${standalone[@]}" up -d --wait --no-build --no-recreate
rust=$("${standalone[@]}" ps -q rust-backend)
docker image tag "$other_id" "$backup_test_project-backend"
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
test -z "$("${standalone[@]}" ps --status running --quiet rust-backend)"
test "$("${standalone[@]}" run --rm --no-deps -T --entrypoint cat ssh-executor /data/skills/probe)" = witness
docker image tag "$tools_id" "$backup_test_project-backend"
echo 'PASS: qualified release backup, stale source tag ignored, changed metadata rejected, offline restoration'
