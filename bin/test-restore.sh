#!/usr/bin/env bash
# Restore into a different database and storage tree. Never load the installation.
set -Eeuo pipefail
cd "$(dirname "$0")/.."
umask 077
root=$(mktemp -d -t "galaris-restore.XXXXXX")
project="galaris-restore-$$"
export GALARIS_RUST_TEST_NETWORK="$project"
built_image=false
compose=(docker compose --env-file /dev/null -p "$project" --project-directory "$PWD" -f tooling/compose/restore.yaml)
export RESTORE_TEST_USER="$(id -u):$(id -g)"
export RESTORE_TEST_DATA="$root/source/data" RESTORE_TEST_DATABASE=rust_test
export RESTORE_TEST_KEY="synthetic restore master key $$"
cleanup() {
  local status=$?
  trap - EXIT
  if ! "${compose[@]}" down --volumes --remove-orphans; then
    echo "Cleanup failed for $project" >&2
    if ((status == 0)); then status=1; fi
  fi
  if "$built_image"; then
    docker image rm "$project-backend" >/dev/null 2>&1 || true
  fi
  rm -rf "$root"
  exit "$status"
}
trap cleanup EXIT
trap 'echo "Restore rehearsal failed at line $LINENO" >&2' ERR
trap 'exit 130' INT
trap 'exit 143' TERM
mkdir -p "$root"/{backup,restored,source/{receipts,keys,data/{files,runs,skills,memory,chat,ssh-executor,harness-manager}}}
printf '%s' "$RESTORE_TEST_KEY" > "$root/source/keys/ENCRYPTION_MASTER_KEY"
for directory in skills memory ssh-executor/homes/agent harness-manager/agent/data/{workspace,.galaris} chat/attachments; do
  mkdir -p "$RESTORE_TEST_DATA/$directory"
  printf 'Synthetic %s data\n' "$directory" > "$RESTORE_TEST_DATA/$directory/marker"
done
if [[ -n "${RESTORE_TEST_IMAGE:-}" ]]; then
  RESTORE_TEST_IMAGE=$(docker image inspect --format '{{.Id}}' "$RESTORE_TEST_IMAGE")
  export RESTORE_TEST_IMAGE
  echo "Testing local Rust image $RESTORE_TEST_IMAGE"
else
  "${compose[@]}" build backend
  built_image=true
fi
candidate=${RESTORE_TEST_IMAGE:-$project-backend}
previous=$candidate
if [[ $# -gt 0 ]]; then
  [[ $# == 2 && "$1" == --upgrade ]] || exit 2
  previous=$(docker image inspect --format '{{.Id}}' "$2")
  echo "Seeding with Rust image $previous"
fi
export RESTORE_TEST_IMAGE="$previous"
"${compose[@]}" up -d --wait postgres
synchronize() {
  "${compose[@]}" run --rm --no-deps -T backend dbadmin synchronize --mode test
}
start_api() {
  local container
  "${compose[@]}" up -d --no-deps --no-build --wait --wait-timeout 75 backend || {
    "${compose[@]}" logs --tail 25 backend >&2
    return 1
  }
  container=$("${compose[@]}" ps -q backend)
  test "$(docker inspect --format '{{.Image}}' "$container")" = "$(docker image inspect --format '{{.Id}}' "$RESTORE_TEST_IMAGE")"
}
synchronize
start_api
source back/tests/document-accounts.sh
collection="$document_origin/documents"
owner_id=$(document_sql -c "SELECT id FROM users WHERE email='document-owner@example.com'")
store=$(document_sql -q -c "INSERT INTO file_stores(id,code) VALUES(gen_random_uuid(),'disk') ON CONFLICT(code) DO NOTHING; SELECT id FROM file_stores WHERE code='disk'")
printf '%s\n' "$store" > "$RESTORE_TEST_DATA/files/.store-uuid"
editor=(-H 'X-Editorial-Profile-Version: 1' "${document_json[@]}")
owner() { document_http --fail-with-body "${document_owner[@]}" "$@"; }
create_document() {
  local response
  # Parsing an HTTP error as a successful response would mask curl's exit code.
  response=$(owner "${document_json[@]}" -d "{\"owner_kind\":\"user\",\"owner_id\":$owner_id,\"title\":\"$1\",\"document_format\":\"$2\"}" "$collection") || return "$?"
  jq -er '.id' <<< "$response"
}
write_document() {
  local body
  body=$(jq -nc --arg type "$2" --arg content "$3" --argjson version "${4:-1}" \
    '{expected_revision:$version,expected_lock_version:$version,media_type:$type,payload:{text:$content}}') || return "$?"
  owner "${editor[@]}" -X PATCH -d "$body" "$collection/$1" >/dev/null
}
text_id=$(create_document 'Synthetic restoration' text)
data_id=$(create_document 'Synthetic structured data' data)
write_document "$text_id" text/html '<p>Earlier text</p>'
# The worker can sleep for five minutes. Advance the synthetic deadline
# while stopped so startup discovers the due revision without polling.
"${compose[@]}" stop backend
document_sql -c "UPDATE document_automation_jobs SET available_at=clock_timestamp()
  WHERE kind='document_revision' AND idempotency_key='document_revision:$text_id'" >/dev/null
start_api
deadline=$((SECONDS + 30))
until [[ "$(document_sql -c "SELECT 1 FROM document_revisions WHERE document_id='$text_id' AND revision=2 AND document_content_version")" == 1 ]]; do
  if ((SECONDS >= deadline)); then
    echo 'Document revision was not sealed before backup.' >&2
    exit 1
  fi
  sleep 1
done
write_document "$text_id" text/html '<p>Restored text</p>' 2
write_document "$data_id" application/json '[42]'
owner "${editor[@]}" -X PUT -d '{"payload":{"text":"<p>Restored summary</p>"},"keywords":["restore"]}' "$collection/$text_id/summary" >/dev/null
attachment=$(printf 'Synthetic attachment' | owner -F 'file=@-;filename=proof.txt;type=text/plain' "$collection/$text_id/attachments" | jq -er '.id')
writer_failed() {
  printf 'Restore writer %s sequence %s %s failed at line %s (exit %s)\n' "$worker" "$index" "$1" "${BASH_LINENO[0]}" "$2" >&2
  exit "$2"
}
write_batch() {
  local worker=$1 index id content
  for index in {1..10}; do
    content="<p>Worker $worker, sequence $index</p>"
    id=$(create_document "Synthetic $worker/$index" text) || writer_failed POST "$?"
    write_document "$id" text/html "$content" || writer_failed PATCH "$?"
    printf '%s' "$content" > "$root/source/receipts/$id" || writer_failed receipt "$?"
  done
}
report_writer_failure() {
  # Keep only the backend's database error classification. Raw logs can
  # contain request data, authorization headers and connection strings.
  if ! "${compose[@]}" logs --no-color --tail 500 backend 2>&1 | awk '
    /API database operation failed/ {
      count++
      if (match($0, /SQLSTATE [A-Z0-9]+\)/) && RLENGTH == 15)
        print "Restore API database failure: " substr($0, RSTART, RLENGTH-1)
      else
        print "Restore API database failure without SQLSTATE"
    }
    END { if (!count) print "No API database failure found in recent backend logs" }
  ' >&2; then
    echo "Could not read restore backend diagnostics" >&2
  fi
}
write_batch 1 & first=$!
write_batch 2 & second=$!
# Both writers must finish their filesystem receipts before the dump.
failed=0
for writer in "$first" "$second"; do
  wait "$writer" || {
    status=$?
    if ((failed == 0)); then failed=$status; fi
  }
done
if ((failed)); then
  report_writer_failure
  exit "$failed"
fi
"${compose[@]}" rm -sf backend
pg() { "${compose[@]}" exec -T postgres "$@"; }
pg pg_dump -U rust_test -d rust_test --format=custom > "$root/backup/database.dump"
(cd "$root/source" && find . -type f -exec sha256sum {} +) > "$root/backup/contents"
tar -czf "$root/backup/files-and-keys.tar.gz" -C "$root/source" .
(
  cd "$root/backup"
  sha256sum database.dump files-and-keys.tar.gz > SHA256SUMS
  sha256sum --check SHA256SUMS
)
check_private() {
  local status
  status=$(document_status "${document_reader[@]}" "$1")
  [[ "$status" == 403 || "$status" == 404 ]]
}
verify_api() {
  local tree=$1 path receipt
  local receipts=("$tree/receipts/"*)
  # Signed tokens minted before the dump and a fresh login must both work.
  owner "$collection/$text_id" | jq -e '.item.payload.text=="<p>Restored text</p>"' >/dev/null
  document_http --fail "${document_json[@]}" -d "$document_owner_json" "$document_origin/auth/login-json" |
    jq -e '.access_token | length > 0' >/dev/null
  test "$(owner "$collection/$text_id/attachments/$attachment")" = 'Synthetic attachment'
  test "$(owner "$collection/$text_id/source?revision=2")" = '<p>Earlier text</p>'
  owner "$collection/$text_id/summary" |
    jq -e '.payload.text=="<p>Restored summary</p>" and .keywords==["restore"]' >/dev/null
  test "$(owner "$collection/$data_id/source")" = '[42]'
  test "$(owner "$collection/$data_id/source?revision=1")" = '[]'
  for path in "$text_id" "$text_id/source?revision=2" "$text_id/summary" "$text_id/attachments/$attachment" "$data_id" "$data_id/source?revision=1"; do
    check_private "$collection/$path"
  done
  test "${#receipts[@]}" = 20
  for receipt in "${receipts[@]}"; do
    owner "$collection/${receipt##*/}/source" | cmp "$receipt" -
  done
}

if [[ ${1:-} == --upgrade ]]; then
  RESTORE_TEST_IMAGE=$candidate
  synchronize
  start_api
  verify_api "$root/source"
  "${compose[@]}" rm -sf backend
  synchronize | jq -e '.verdict=="converged" and .schema_changed==false' >/dev/null
  start_api
  verify_api "$root/source"
  "${compose[@]}" rm -sf backend
  echo 'PASS: candidate API after upgrade and repeated synchronization'
  RESTORE_TEST_IMAGE=$previous
fi

pg createdb -U rust_test rust_restored
pg pg_restore -U rust_test -d rust_restored --exit-on-error --no-owner --no-acl < "$root/backup/database.dump"
tar -xzf "$root/backup/files-and-keys.tar.gz" -C "$root/restored"
export RESTORE_TEST_DATA="$root/restored/data" RESTORE_TEST_DATABASE=rust_restored
RESTORE_TEST_KEY=$(<"$root/restored/keys/ENCRYPTION_MASTER_KEY")
test "$(stat -c %a "$root/restored/keys/ENCRYPTION_MASTER_KEY")" = 600
(cd "$root/restored" && sha256sum --quiet --check "$root/backup/contents")
# Remove the original database so the checks cannot accidentally read it.
pg dropdb -U rust_test rust_test
if RESTORE_TEST_KEY="different synthetic restore passphrase" synchronize > "$root/rejected" 2>&1; then
  echo 'A different master key unexpectedly unlocked the restored database.' >&2
  exit 1
fi
grep -Fq 'cannot be authenticated with the configured master key' "$root/rejected" || {
  cat "$root/rejected" >&2
  exit 1
}
synchronize
start_api
verify_api "$root/restored"
echo 'PASS: native Rust restore, keys, permissions, document history, attachments and 20 concurrent writes'

# Exercise the current image across server generations. Upgrade rehearsals
# above end on the previous image, which has its own backup contract.
if [[ $# == 0 ]]; then
  "${compose[@]}" rm -sf backend
  archive_operation() {
    "${compose[@]}" run --rm --no-deps -T --user 0:0 -v "$root/backup:/backup" backend \
      backup "$1" /backup/migration.tar.gz --configuration /backup/configuration.env --include-files 1
  }
  touch "$root/backup/configuration.env"
  archive_operation save

  # Reuse the populated cluster to exercise the offline embedded upgrade
  # independently of the logical archive used for external servers.
  cat > "$root/embedded.yaml" <<'YAML'
services:
  postgres:
    image: pgvector/pgvector:pg19@sha256:982950097fbc56a7e66f3e2a064d767c7421bd58cf879d9ea1e4be403e2bb837
    volumes: !override
      - postgres_data:/var/lib/postgresql
YAML
  upgrade_embedded() {
    local source=$1
    compose+=(-f "$root/embedded.yaml")
    if bash bin/upgrade-postgres.sh running "${compose[@]:2}"; then
      echo 'A live major upgrade was accepted.' >&2
      exit 1
    fi
    "${compose[@]}" stop postgres
    if [[ $source == 17 ]]; then
      # Interrupt only the activation after pg_upgrade has published its copy.
      mkdir "$root/interrupt"
      cat > "$root/interrupt/docker" <<'SH'
#!/usr/bin/env bash
if [[ $1 == compose && " $* " == *" up -d "* && ${!#} == postgres ]]; then
  exit 73
fi
exec "$DOCKER_CLI" "$@"
SH
      chmod 700 "$root/interrupt/docker"
      local status=0
      DOCKER_CLI=$(command -v docker) PATH="$root/interrupt:$PATH" \
        bash bin/upgrade-postgres.sh migrate "${compose[@]:2}" || status=$?
      [[ $status == 73 ]]
    fi
    bash bin/upgrade-postgres.sh migrate "${compose[@]:2}"
    bash bin/upgrade-postgres.sh migrate "${compose[@]:2}"
    synchronize
    "${compose[@]}" run --rm --no-deps -T backend dbadmin verify-online
    start_api
    verify_api "$root/restored"
    echo "PASS: physical PostgreSQL $source to 19, DbAdmin and migrated API"
  }
  original_compose=("${compose[@]}")
  upgrade_embedded 17
  "${compose[@]}" down --volumes
  for major in 18 19; do
    case "$major" in
      18) pg_image=pgvector/pgvector:1.0.0-pg18@sha256:63e9cea029fb69c2afb405eadc3e39e40d0619028d7745d203c04fd3352d3f2d ;;
      19) pg_image=pgvector/pgvector:pg19@sha256:982950097fbc56a7e66f3e2a064d767c7421bd58cf879d9ea1e4be403e2bb837 ;;
    esac
    cat > "$root/target.yaml" <<YAML
services:
  postgres:
    image: $pg_image
    volumes: !override
      - postgres_data:/var/lib/postgresql
YAML
    compose=("${original_compose[@]}" -f "$root/target.yaml")
    export RESTORE_TEST_DATA="$root/migrated-$major/data" RESTORE_TEST_DATABASE=rust_test
    mkdir -p "$RESTORE_TEST_DATA"/{files,runs}
    "${compose[@]}" up -d --wait postgres
    version=$(document_sql -c 'SHOW server_version_num')
    [[ $((version / 10000)) == "$major" ]]
    synchronize
    archive_operation restore
    synchronize
    synchronize | jq -e '.verdict=="converged" and .schema_changed==false' >/dev/null
    "${compose[@]}" run --rm --no-deps -T backend dbadmin verify-online
    start_api
    verify_api "$root/restored"
    echo "PASS: PostgreSQL 17 to $major, repeated DbAdmin convergence, online check and restored API"
    if [[ $major == 18 ]]; then
      "${compose[@]}" rm -sf backend
      upgrade_embedded 18
    fi
    "${compose[@]}" down --volumes
  done
fi
