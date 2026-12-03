#!/usr/bin/env bash
# Rehearse previous-source -> candidate DbAdmin with nonempty application data.
set -euo pipefail
cd "$(dirname "$0")/.."
scratch_base=${TMPDIR:-$HOME/.codex/tmp/assistant}
mkdir -p "$scratch_base"
upgrade_root=$(mktemp -d "$scratch_base/galaris-upgrade.XXXXXX")
project="galaris-upgrade-$$"
native_http=""
runtime=/usr/local/bin/galaris-runtime
compose=(docker compose -p "$project" --env-file "$upgrade_root/isolated.env" -f compose.test.yaml -f "$upgrade_root/isolated.yaml")
previous_image_tag=""
cleanup() {
  if [[ -n "$native_http" ]]; then docker rm -f "$native_http" >/dev/null 2>&1 || true; fi
  "${compose[@]}" down --remove-orphans --rmi local >/dev/null 2>&1 || true
  if [[ -n "$previous_image_tag" ]]; then docker image rm "$previous_image_tag" >/dev/null 2>&1 || true; fi
  rm -rf "$upgrade_root"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
mkdir -p "$upgrade_root/previous" "$upgrade_root/data" "$upgrade_root/restore"
: > "$upgrade_root/isolated.env"
cat > "$upgrade_root/isolated.yaml" <<'EOF'
services:
  backend:
    env_file: !reset []
    environment:
      APP_HOST: http://localhost
networks:
  default:
    internal: true
EOF
if [[ -n "${UPGRADE_SUBNET:-}" ]]; then
  [[ "$UPGRADE_SUBNET" =~ ^[0-9]{1,3}(\.[0-9]{1,3}){3}/[0-9]{1,2}$ ]] ||
    { echo 'UPGRADE_SUBNET must be a dedicated IPv4 CIDR for the isolated test network.' >&2; exit 2; }
  printf '    ipam:\n      config:\n        - subnet: %s\n' "$UPGRADE_SUBNET" >> "$upgrade_root/isolated.yaml"
fi
if [[ -n "${UPGRADE_EVIDENCE_DIR:-}" ]]; then
  : "${UPGRADE_PREVIOUS_IMAGE:?Immutable previous image required for qualification}"
  : "${UPGRADE_CANDIDATE_IMAGE:?Immutable candidate image required for qualification}"
  UPGRADE_EVIDENCE_DIR=$(realpath "$UPGRADE_EVIDENCE_DIR")
fi
previous_compose=("${compose[@]}")
candidate_compose=("${compose[@]}")
test_inputs=(back/tests/restore_probe.py bin/test-upgrade.sh compose.test.yaml back/scripts/release_qualification.py)
test_fingerprint() { sha256sum "${test_inputs[@]}" | sha256sum | cut -d ' ' -f1; }
tests_sha256=$(test_fingerprint)
echo "Upgrade test inputs: $tests_sha256"
previous_id=""
candidate_kind=hybrid
if [[ -n "${UPGRADE_PREVIOUS_IMAGE:-}" ]]; then
  if [[ ! "$UPGRADE_PREVIOUS_IMAGE" =~ (@sha256:|^sha256:)[0-9a-f]{64}$ ]]; then
    echo "UPGRADE_PREVIOUS_IMAGE must identify immutable image content" >&2
    exit 2
  fi
  if ! docker image inspect "$UPGRADE_PREVIOUS_IMAGE" >/dev/null 2>&1; then
    docker pull "$UPGRADE_PREVIOUS_IMAGE"
  fi
  previous_id=$(docker image inspect --format '{{.Id}}' "$UPGRADE_PREVIOUS_IMAGE")
  cat > "$upgrade_root/previous-image.yaml" <<EOF
services:
  backend:
    image: $previous_id
    build: !reset null
    volumes: !reset []
    working_dir: /app
    entrypoint: []
    environment:
      PYTHONPATH: /app
EOF
  previous_compose+=(-f "$upgrade_root/previous-image.yaml")
  previous_source=""
elif [[ -n "${UPGRADE_SOURCE:-}" ]]; then
  previous_source=$(realpath "$UPGRADE_SOURCE")
else
  previous_ref=$(git rev-parse --verify "${UPGRADE_FROM:?Set UPGRADE_PREVIOUS_IMAGE (release qualification) or UPGRADE_FROM (source regression only)}^{commit}")
  git archive "$previous_ref" | tar -x -C "$upgrade_root/previous"
  previous_source="$upgrade_root/previous"
fi
previous_mounts=()
if [[ -n "$previous_source" ]]; then
  test -f "$previous_source/back/modules.py"
  previous_mounts=(-v "$previous_source:/repo:ro")
  # Historical code must run with its own lockfile, Python and bundled sources.
  # Mounting it into the candidate image breaks whenever a dependency is removed.
  previous_image_tag="galaris-upgrade-previous:$$"
  jq -n --arg source "$previous_source" --arg image "$previous_image_tag" '{
    services: {backend: {image: $image, build: {
      context: ($source + "/back"),
      additional_contexts: {
        harness_manager: ($source + "/harness_manager"),
        code_executor: ($source + "/code-executor"),
        product_docs: ($source + "/docs"),
        project_docs: ($source + "/project")
      }
    }}}
  }' > "$upgrade_root/previous-source.yaml"
  previous_compose+=(-f "$upgrade_root/previous-source.yaml")
  "${previous_compose[@]}" build backend
  previous_id=$(docker image inspect --format '{{.Id}}' "$previous_image_tag")
fi
if [[ -n "${UPGRADE_CANDIDATE_IMAGE:-}" ]]; then
  candidate_id=$(docker image inspect --format '{{.Id}}' "$UPGRADE_CANDIDATE_IMAGE")
  entrypoint=$(docker image inspect --format '{{json (index .Config "Entrypoint")}}' "$candidate_id")
  case "$entrypoint" in
    '["/usr/local/bin/galaris-runtime","serve-native-http"]')
      candidate_kind=native
      docker run --rm --pull never --network none --read-only --entrypoint /bin/sh "$candidate_id" -ec '
        test ! -d /app/.venv
        for interpreter in python python3 python3.14; do
          if command -v "$interpreter" >/dev/null; then
            echo "Native upgrade candidate contains a Python interpreter." >&2
            exit 1
          fi
        done'
      ;;
    '["/usr/local/bin/galaris-runtime","serve"]'|'["/app/entrypoint.sh"]') ;;
    null)
      # The explicit builder image has no OCI entrypoint. This is the known
      # development test runner, not an absence/failure fallback from native.
      [[ $(docker image inspect --format '{{json .Config.Cmd}} {{.Config.WorkingDir}}' "$candidate_id") == '["/bin/bash"] /app' ]] ||
        { echo 'Candidate does not match the hybrid development builder contract.' >&2; exit 2; }
      docker run --rm --pull never --network none --read-only --entrypoint /bin/sh "$candidate_id" \
        -ec 'test -r /app/core/dbadmin/__init__.py && command -v python >/dev/null'
      ;;
    *) echo 'Unrecognized OCI entrypoint for upgrade qualification.' >&2; exit 2 ;;
  esac
  cat > "$upgrade_root/candidate-image.yaml" <<EOF
services:
  backend:
    image: $candidate_id
    build: !reset null
    volumes: !reset []
    working_dir: /app
    entrypoint: []
    environment:
      PYTHONPATH: /app
EOF
  if [[ "$candidate_kind" == native ]]; then
    printf '      APP_HOST: http://%s-native:8000\n' "$project" >> "$upgrade_root/candidate-image.yaml"
  fi
  candidate_compose+=(-f "$upgrade_root/candidate-image.yaml")
fi
[[ "$previous_id" =~ ^sha256:[0-9a-f]{64}$ ]]
echo "Previous image: $previous_id"
if [[ -n "${candidate_id:-}" ]]; then echo "Candidate image: $candidate_id ($candidate_kind)"; fi
"${compose[@]}" up --detach --wait db-test
"${previous_compose[@]}" run --rm --no-deps --user "$(id -u):$(id -g)" \
  "${previous_mounts[@]}" -v "$PWD/back/tests/restore_probe.py:/probe.py:ro" \
  -v "$upgrade_root/data:/data" -v "$upgrade_root/restore:/restore" backend \
  bash -c 'python -m core.dbadmin synchronize --mode test && python /probe.py seed'
"${compose[@]}" exec -T db-test pg_dump -U testuser -d test_db --format=custom > "$upgrade_root/before-upgrade.dump"
tar -czf "$upgrade_root/before-upgrade-files.tar.gz" -C "$upgrade_root" data restore
started=$SECONDS
candidate_status=0
native_command() (
  local ENCRYPTION_MASTER_KEY AUTH_SECRET_KEY
  ENCRYPTION_MASTER_KEY=$(<"$upgrade_root/restore/keys/ENCRYPTION_MASTER_KEY") || return
  AUTH_SECRET_KEY=$(<"$upgrade_root/restore/keys/AUTH_SECRET_KEY") || return
  [[ -n "$ENCRYPTION_MASTER_KEY" && -n "$AUTH_SECRET_KEY" ]] || return 1
  export ENCRYPTION_MASTER_KEY AUTH_SECRET_KEY
  "${candidate_compose[@]}" run --no-deps -T --pull never --user "$(id -u):$(id -g)" \
    -e ENCRYPTION_MASTER_KEY -e AUTH_SECRET_KEY -v "$upgrade_root/data:/data" \
    --entrypoint "$runtime" "$@"
)

native_dbadmin() {
  native_command --rm backend dbadmin-synchronize |
    tee "$upgrade_root/dbadmin-$1.json" || return
  jq -e '.verdict == "converged"' "$upgrade_root/dbadmin-$1.json" >/dev/null
}

native_api() {
  native_http="$project-native"
  native_command --detach --name "$native_http" backend serve-native-http --container-network || return
  if [[ $(docker inspect --format '{{.Image}}' "$native_http") != "$candidate_id" ]]; then
    echo 'Native HTTP verification did not start the inspected candidate.' >&2
    return 1
  fi
  local mounts
  mounts=$(docker inspect --format '{{range .Mounts}}{{println .Destination}}{{end}}' "$native_http") || return
  if ! grep -Fxq /data <<< "$mounts" || grep -Exq '/(probe\.py|restore|repo)' <<< "$mounts"; then
    echo 'Native HTTP verification did not preserve the candidate/data isolation.' >&2
    return 1
  fi
  local attempt
  for ((attempt=0; attempt<45; attempt++)); do
    if docker exec "$native_http" "$runtime" healthcheck >/dev/null 2>&1; then break; fi
    [[ $(docker inspect --format '{{.State.Running}}' "$native_http") == true ]] || return 1
    sleep 1
  done
  docker exec "$native_http" "$runtime" healthcheck || return
  [[ $(docker exec "$native_http" readlink /proc/1/exe) == "$runtime" ]] || return 1
  # Python acts only as a client. Run it in the previously inspected test image
  # on the internal network, with no probe script or previous code in native.
  "${previous_compose[@]}" run --rm --no-deps -T --pull never --user "$(id -u):$(id -g)" \
    -v "$PWD/back/tests/restore_probe.py:/probe.py:ro" -v "$upgrade_root/restore:/restore:ro" \
    --entrypoint python backend /probe.py verify-native "http://$native_http:8000"
}

if [[ "$candidate_kind" == native ]]; then
  native_dbadmin first || candidate_status=$?
  if [[ "$candidate_status" == 0 ]]; then
    native_api || candidate_status=$?
    if [[ "$candidate_status" != 0 ]]; then
      echo "Native HTTP verification failed (exit $candidate_status)." >&2
      docker logs "$native_http" >&2 || true
    fi
    # Do not converge a second time with the candidate API still running.
    stop_status=0
    docker rm -f "$native_http" >/dev/null || stop_status=$?
    if [[ "$stop_status" == 0 ]]; then
      native_http=""
      replay_status=0
      native_dbadmin replay || replay_status=$?
      if [[ "$candidate_status" == 0 ]]; then candidate_status=$replay_status; fi
    elif [[ "$candidate_status" == 0 ]]; then
      candidate_status=$stop_status
    fi
  fi
else
  "${candidate_compose[@]}" run --rm --no-deps --user "$(id -u):$(id -g)" \
    -v "$PWD/back/tests/restore_probe.py:/probe.py:ro" \
    -v "$upgrade_root/data:/data" -v "$upgrade_root/restore:/restore" backend \
    bash -c 'export ENCRYPTION_MASTER_KEY="$(cat /restore/keys/ENCRYPTION_MASTER_KEY)" AUTH_SECRET_KEY="$(cat /restore/keys/AUTH_SECRET_KEY)"; python -m core.dbadmin synchronize --mode test && python /probe.py verify && python -m core.dbadmin synchronize --mode test'
fi
echo "Candidate upgrade and API rehearsal: $((SECONDS - started)) seconds (exit $candidate_status)"
# Rollback is a coordinated restore of the old schema and old binary, never an
# assumption that an old binary can safely read an arbitrary contracted schema.
"${compose[@]}" exec -T db-test createdb -U testuser test_rollback
"${compose[@]}" exec -T db-test pg_restore -U testuser -d test_rollback --exit-on-error --no-owner --no-acl < "$upgrade_root/before-upgrade.dump"
mkdir "$upgrade_root/rollback"
tar -xzf "$upgrade_root/before-upgrade-files.tar.gz" -C "$upgrade_root/rollback"
"${previous_compose[@]}" run --rm --no-deps --user "$(id -u):$(id -g)" -e POSTGRES_DB=test_rollback \
  "${previous_mounts[@]}" -v "$PWD/back/tests/restore_probe.py:/probe.py:ro" \
  -v "$upgrade_root/rollback/data:/data" -v "$upgrade_root/rollback/restore:/restore" backend \
  bash -c 'export ENCRYPTION_MASTER_KEY="$(cat /restore/keys/ENCRYPTION_MASTER_KEY)" AUTH_SECRET_KEY="$(cat /restore/keys/AUTH_SECRET_KEY)"; python /probe.py verify'
echo 'Old-binary rollback verified from the original database and files.'
if [[ "$candidate_status" != 0 ]]; then
  echo 'Candidate did not pass the full upgrade rehearsal. No qualification receipt was written.' >&2
  exit "$candidate_status"
fi
echo "Upgrade verified: populated previous schema, candidate convergence, document API and ACL, repeated synchronization, old-binary restore."
if [[ -n "${UPGRADE_EVIDENCE_DIR:-}" ]]; then
  [[ $(test_fingerprint) == "$tests_sha256" ]] ||
    { echo 'Upgrade test inputs changed during the rehearsal.' >&2; exit 1; }
  docker run --rm --pull never --network none --user "$(id -u):$(id -g)" --entrypoint python3 \
    -v "$PWD/back/scripts/release_qualification.py:/qualification.py:ro" \
    -v "$UPGRADE_EVIDENCE_DIR:/evidence" "$previous_id" \
    /qualification.py record-upgrade /evidence --previous "$previous_id" --candidate "$candidate_id" \
    --tests-commit "$(git rev-parse HEAD)" --tests-sha256 "$tests_sha256"
fi
