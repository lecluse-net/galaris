#!/usr/bin/env bash
# Qualify the packaged Rust catalogue coordinator without an interpreter.
set -euo pipefail

cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
image="galaris-dbadmin-native-qualification:$$"
db="galaris-dbadmin-native-probe-$$"
password="synthetic-dbadmin-qualification-only"
db_id=""

cleanup() {
  if [[ -n "$db_id" ]]; then docker rm --force "$db_id" >/dev/null 2>&1 || true; fi
  docker image rm "$image" >/dev/null 2>&1 || true
}
trap cleanup EXIT
docker build --progress plain --tag "$image" --target native-dbadmin-qualification back
db_id=$(docker create --name "$db" --network none \
  --tmpfs /var/lib/postgresql/data \
  -e POSTGRES_USER=testuser -e POSTGRES_PASSWORD="$password" -e POSTGRES_DB=dbadmin_contraction_probe \
  pgvector/pgvector:pg17 -c jit=off)
docker start "$db_id" >/dev/null

ready=false
for ((attempt=0; attempt<30; attempt++)); do
  if docker exec "$db" pg_isready -h 127.0.0.1 -U testuser -d dbadmin_contraction_probe >/dev/null; then
    ready=true
    break
  fi
  sleep 1
done
if [[ "$ready" != true ]]; then
  docker logs --tail 50 "$db" >&2
  exit 1
fi
docker exec "$db" createdb -U testuser dbadmin_native_sync_probe
docker exec "$db" createdb -U testuser dbadmin_semantic_probe
docker exec "$db" createdb -U testuser dbadmin_editorial_probe
docker exec "$db" createdb -U testuser dbadmin_agent_editorial_probe
docker exec "$db" createdb -U testuser dbadmin_task_editorial_probe
docker exec "$db" createdb -U testuser dbadmin_skill_learning_probe
docker exec "$db" createdb -U testuser dbadmin_contact_replay_probe
docker exec "$db" createdb -U testuser dbadmin_shared_contact_probe
docker exec "$db" createdb -U testuser dbadmin_process_source_probe
docker exec "$db" createdb -U testuser dbadmin_process_analysis_probe
docker exec "$db" createdb -U testuser dbadmin_packaged_operator_probe

# The shared network namespace has loopback for the disposable databases,
# no external network, and no bind mounts from any deployed instance.
docker run --rm --network "container:$db" --tmpfs /scratch:rw,exec,nosuid,nodev -e TMPDIR=/scratch \
  -e GALARIS_DBADMIN_PROBE_PASSWORD="$password" \
  "$image" bash -ec '
    for program in python python3 python3.14; do
      if command -v "$program"; then
        exit 1
      fi
    done
    runtime=./target/release/galaris-runtime
    inventory=$("$runtime" dbadmin-release-obligations)
    printf "%s\n" "$inventory"
    if [[ "$inventory" != *\"all_compiled\":true* ]]; then
      echo "The packaged release must have a complete Rust DbAdmin catalogue" >&2
      exit 1
    fi
    export POSTGRES_HOST=127.0.0.1 POSTGRES_PORT=5432 POSTGRES_DB=dbadmin_packaged_operator_probe POSTGRES_USER=testuser
    export POSTGRES_PASSWORD="$GALARIS_DBADMIN_PROBE_PASSWORD"
    export ENCRYPTION_MASTER_KEY=synthetic-dbadmin-probe-not-a-deployment-key APP_ENV=dev
    installed=$("$runtime" dbadmin-synchronize --mode development)
    [[ "$installed" == *\"mode\":\"native_installation\"* && "$installed" == *\"verdict\":\"converged\"* ]]
    replayed=$(APP_ENV=prod "$runtime" serve /bin/true)
    [[ "$replayed" == *\"mode\":\"native_current\"* && "$replayed" == *\"schema_changed\":false* ]]
    cargo test -p galaris-dbadmin --lib --locked --offline --release
    cargo test -p galaris-dbadmin --lib --locked --offline --release real_atlas_ -- --ignored --test-threads=1
    cargo test -p galaris-llm --lib --locked --offline --release embedding_identity::
    cargo test -p galaris-memory --lib --locked --offline --release real_atlas_ -- --ignored --test-threads=1
    cargo test -p galaris-memory --lib --locked --offline --release contact_email::
    cargo test -p galaris-memory --lib --locked --offline --release contact_display::
    cargo test -p galaris-messenger --lib --locked --offline --release real_atlas_contact_replay_ -- --ignored --test-threads=1
    cargo test -p galaris-agent --lib --locked --offline --release real_atlas_agent_editorial_ -- --ignored --test-threads=1
    cargo test -p galaris-task --lib --locked --offline --release real_atlas_task_editorial_ -- --ignored --test-threads=1
    cargo test -p galaris-skill --lib --locked --offline --release
    GALARIS_DBADMIN_SKILLS_ROOT=/scratch/skill-learning-probe cargo test -p galaris-skill --lib --locked --offline --release real_atlas_skill_learning_ -- --ignored --test-threads=1
    cargo test -p galaris-process --lib --locked --offline --release real_atlas_process_ -- --ignored --test-threads=1
  '
