#!/usr/bin/env bash
# Rehearse previous-source -> candidate DbAdmin with nonempty application data.
set -euo pipefail
cd "$(dirname "$0")/.."
upgrade_root=$(mktemp -d "${TMPDIR:-/tmp}/galaris-upgrade.XXXXXX")
compose=(docker compose -p "galaris-upgrade-$$" -f compose.test.yaml)
previous_image_tag=""
previous_dbadmin_tag=""
cleanup() {
  "${compose[@]}" down --remove-orphans --rmi local >/dev/null 2>&1 || true
  if [[ -n "$previous_image_tag" ]]; then docker image rm "$previous_image_tag" >/dev/null 2>&1 || true; fi
  if [[ -n "$previous_dbadmin_tag" ]]; then docker image rm "$previous_dbadmin_tag" >/dev/null 2>&1 || true; fi
  rm -rf "$upgrade_root"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
mkdir -p "$upgrade_root/previous" "$upgrade_root/data" "$upgrade_root/restore"
if [[ -n "${UPGRADE_EVIDENCE_DIR:-}" ]]; then
  : "${UPGRADE_PREVIOUS_IMAGE:?Immutable previous image required for qualification}"
  : "${UPGRADE_CANDIDATE_IMAGE:?Immutable candidate image required for qualification}"
  : "${UPGRADE_CANDIDATE_RUST_IMAGE:?Immutable Rust candidate image required for qualification}"
  UPGRADE_EVIDENCE_DIR=$(realpath "$UPGRADE_EVIDENCE_DIR")
fi
previous_compose=("${compose[@]}")
candidate_compose=("${compose[@]}")
if [[ -n "${UPGRADE_PREVIOUS_IMAGE:-}" ]]; then
  if [[ ! "$UPGRADE_PREVIOUS_IMAGE" =~ (@sha256:|^sha256:)[0-9a-f]{64}$ ]]; then
    echo "UPGRADE_PREVIOUS_IMAGE must identify immutable image content" >&2
    exit 2
  fi
  if ! docker image inspect "$UPGRADE_PREVIOUS_IMAGE" >/dev/null 2>&1; then
    docker pull "$UPGRADE_PREVIOUS_IMAGE"
  fi
  cat > "$upgrade_root/previous-image.yaml" <<EOF
services:
  backend:
    image: $UPGRADE_PREVIOUS_IMAGE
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
  # Older snapshots predate the explicit Python reference directory.
  previous_reference=back-python
  if [[ ! -f "$previous_source/$previous_reference/modules.py" ]]; then previous_reference=back; fi
  test -f "$previous_source/$previous_reference/modules.py"
  previous_mounts=(-v "$previous_source:/repo:ro")
  # Historical code must run with its own lockfile, Python and bundled sources.
  # Mounting it into the candidate image breaks whenever a dependency is removed.
  previous_image_tag="galaris-upgrade-previous:$$"
  previous_helper="$previous_source/galaris-exec"
  [[ -d "$previous_helper" ]] || previous_helper="$PWD/galaris-exec"
  previous_harness_context=""
  if [[ -d "$previous_source/harness_manager" ]]; then
    previous_harness_context="$previous_source/harness_manager"
  fi
  jq -n --arg source "$previous_source" --arg reference "$previous_reference" --arg image "$previous_image_tag" --arg helper "$previous_helper" --arg harness "$previous_harness_context" '{
    services: {backend: {image: $image, working_dir: ("/repo/" + $reference),
    environment: {PYTHONPATH: ("/repo/" + $reference + ":/repo")}, build: {
      context: ($source + "/" + $reference),
      additional_contexts: ({
        code_executor: ($source + "/code-executor"),
        galaris_exec_source: $helper,
        product_docs: ($source + "/docs"),
        project_docs: ($source + "/project")
      } + if $harness == "" then {} else {harness_manager: $harness} end)
    }}}
  }' > "$upgrade_root/previous-source.yaml"
  previous_compose+=(-f "$upgrade_root/previous-source.yaml")
  "${previous_compose[@]}" build backend
fi
if [[ -n "${UPGRADE_CANDIDATE_IMAGE:-}" ]]; then
  candidate_id=$(docker image inspect --format '{{.Id}}' "$UPGRADE_CANDIDATE_IMAGE")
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
  candidate_compose+=(-f "$upgrade_root/candidate-image.yaml")
fi
pin_rust_image() {
  local reference=$1
  if [[ -n "${UPGRADE_EVIDENCE_DIR:-}" &&
    ! "$reference" =~ (@sha256:|^sha256:)[0-9a-f]{64}$ ]]; then
    echo "Rust qualification images must identify immutable image content" >&2
    return 2
  fi
  if ! docker image inspect "$reference" >/dev/null 2>&1; then
    docker pull "$reference" >&2
  fi
  docker image inspect --format '{{.Id}}' "$reference"
}
previous_rust_id=
if [[ -n "${UPGRADE_PREVIOUS_RUST_IMAGE:-}" ]]; then
  previous_rust_id=$(pin_rust_image "$UPGRADE_PREVIOUS_RUST_IMAGE")
elif [[ -n "$previous_source" && -f "$previous_source/compose.test-dbadmin.yaml" &&
        ! -f "$previous_source/$previous_reference/core/dbadmin/__main__.py" ]]; then
  # Use native DbAdmin from the same historical revision as the fixture.
  previous_dbadmin_tag="galaris-upgrade-previous-$$-dbadmin"
  docker compose --env-file /dev/null -p "galaris-upgrade-previous-$$" \
    -f "$previous_source/compose.test-dbadmin.yaml" build dbadmin
  previous_rust_id=$(docker image inspect --format '{{.Id}}' "$previous_dbadmin_tag")
  [[ "$previous_rust_id" =~ ^sha256:[0-9a-f]{64}$ ]] || exit 2
fi

if [[ -n "${UPGRADE_CANDIDATE_RUST_IMAGE:-}" ]]; then
  candidate_rust_id=$(pin_rust_image "$UPGRADE_CANDIDATE_RUST_IMAGE")
  cat > "$upgrade_root/candidate-rust.yaml" <<EOF
services:
  dbadmin:
    image: $candidate_rust_id
    build: !reset null
    pull_policy: never
EOF
  candidate_compose+=(-f "$upgrade_root/candidate-rust.yaml")
else
  "${candidate_compose[@]}" build dbadmin
fi

"${compose[@]}" up --detach --wait db-test
previous_seed=(bash -c 'python -m core.dbadmin synchronize --mode test && python /probe.py seed')
if [[ -n "$previous_rust_id" ]]; then
  cat > "$upgrade_root/previous-rust.yaml" <<EOF
services:
  dbadmin:
    image: $previous_rust_id
    build: !reset null
    pull_policy: never
EOF
  "${previous_compose[@]}" -f "$upgrade_root/previous-rust.yaml" run --rm --no-deps dbadmin
  previous_seed=(python /probe.py seed)
fi
"${previous_compose[@]}" run --rm --no-deps --user "$(id -u):$(id -g)" \
  "${previous_mounts[@]}" -v "$PWD/back-python/tests/restore_probe.py:/probe.py:ro" \
  -v "$upgrade_root/data:/data" -v "$upgrade_root/restore:/restore" backend "${previous_seed[@]}"
"${compose[@]}" exec -T db-test pg_dump -U testuser -d test_db --format=custom > "$upgrade_root/before-upgrade.dump"
tar -czf "$upgrade_root/before-upgrade-files.tar.gz" -C "$upgrade_root" data restore
started=$SECONDS
candidate_synchronize() (
  export ENCRYPTION_MASTER_KEY
  ENCRYPTION_MASTER_KEY=$(cat "$upgrade_root/restore/keys/ENCRYPTION_MASTER_KEY")
  "${candidate_compose[@]}" run --rm --no-deps -T --user "$(id -u):$(id -g)" \
    -e ENCRYPTION_MASTER_KEY -e GALARIS_FILE_ROOT=/data/files \
    -v "$upgrade_root/data:/data" dbadmin
)
candidate_verify() {
  "${candidate_compose[@]}" run --rm --no-deps --user "$(id -u):$(id -g)" \
    -v "$PWD/back-python/tests/restore_probe.py:/probe.py:ro" \
    -v "$upgrade_root/data:/data" -v "$upgrade_root/restore:/restore" backend \
    python /probe.py verify
}
candidate_synchronize
candidate_verify
replay=$(candidate_synchronize)
printf '%s\n' "$replay"
if [[ "$replay" != *'"verdict":"converged"'* || "$replay" != *'"schema_changed":false'* ]]; then
  echo 'The second candidate synchronization did not converge without a schema change.' >&2
  exit 1
fi
candidate_verify
echo "Candidate upgrade and API verification: $((SECONDS - started)) seconds"
# Rollback is a coordinated restore of the old schema and old binary, never an
# assumption that an old binary can safely read an arbitrary contracted schema.
"${compose[@]}" exec -T db-test createdb -U testuser test_rollback
"${compose[@]}" exec -T db-test pg_restore -U testuser -d test_rollback --exit-on-error --no-owner --no-acl < "$upgrade_root/before-upgrade.dump"
mkdir "$upgrade_root/rollback"
tar -xzf "$upgrade_root/before-upgrade-files.tar.gz" -C "$upgrade_root/rollback"
"${previous_compose[@]}" run --rm --no-deps --user "$(id -u):$(id -g)" -e POSTGRES_DB=test_rollback \
  "${previous_mounts[@]}" -v "$PWD/back-python/tests/restore_probe.py:/probe.py:ro" \
  -v "$upgrade_root/rollback/data:/data" -v "$upgrade_root/rollback/restore:/restore" backend \
  bash -c 'export ENCRYPTION_MASTER_KEY="$(cat /restore/keys/ENCRYPTION_MASTER_KEY)" AUTH_SECRET_KEY="$(cat /restore/keys/AUTH_SECRET_KEY)"; python /probe.py verify'
echo "Upgrade verified: populated previous schema, candidate convergence, document API and ACL, repeated synchronization, old-binary restore."
if [[ -n "${UPGRADE_EVIDENCE_DIR:-}" ]]; then
  previous_id=$(docker image inspect --format '{{.Id}}' "$UPGRADE_PREVIOUS_IMAGE")
  previous_rust_evidence=()
  if [[ -n "$previous_rust_id" ]]; then
    previous_rust_evidence=(--previous-rust "$previous_rust_id")
  fi
  tests_sha256=$(sha256sum back-python/tests/restore_probe.py bin/test-upgrade.sh backend/src/core/release.rs backend/src/core/release/*.rs \
    compose.test.yaml compose.test-dbadmin.yaml | sha256sum | cut -d ' ' -f1)
  [[ "$candidate_rust_id" =~ ^sha256:[0-9a-f]{64}$ ]] || exit 2
  docker run --rm --pull never --network none --read-only --user "$(id -u):$(id -g)" \
    -v "$UPGRADE_EVIDENCE_DIR:/evidence" "$candidate_rust_id" \
    release record-upgrade /evidence --previous "$previous_id" --candidate "$candidate_id" \
    --candidate-rust "$candidate_rust_id" "${previous_rust_evidence[@]}" \
    --tests-commit "$(git rev-parse HEAD)" --tests-sha256 "$tests_sha256"
fi
