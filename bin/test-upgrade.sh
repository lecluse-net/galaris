#!/usr/bin/env bash
# Rehearse previous-source -> candidate DbAdmin with nonempty application data.
set -euo pipefail
cd "$(dirname "$0")/.."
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

if [[ -n "${UPGRADE_PREVIOUS_RUST_IMAGE:-}" ]]; then
  if [[ -z "${UPGRADE_EVIDENCE_DIR:-}" ]]; then
    RESTORE_TEST_IMAGE=${UPGRADE_CANDIDATE_RUST_IMAGE:-} bash bin/test-restore.sh --upgrade "$UPGRADE_PREVIOUS_RUST_IMAGE"
    exit
  fi
  evidence=$(realpath "$UPGRADE_EVIDENCE_DIR")
  : "${UPGRADE_CANDIDATE_RUST_IMAGE:?Immutable Rust candidate image required for qualification}"
  previous_id=$(pin_rust_image "$UPGRADE_PREVIOUS_RUST_IMAGE")
  candidate_id=$(pin_rust_image "$UPGRADE_CANDIDATE_RUST_IMAGE")
  [[ "$previous_id" =~ ^sha256:[0-9a-f]{64}$ && "$candidate_id" =~ ^sha256:[0-9a-f]{64}$ ]] || exit 2
  test "$(awk '$2 ~ /^galaris-release-rust-back:/ {print $1}' "$evidence/IMAGE_IDS")" = "$candidate_id"
  RESTORE_TEST_IMAGE="$candidate_id" bash bin/test-restore.sh --upgrade "$previous_id"
  tests_sha256=$(sha256sum bin/test-upgrade.sh bin/test-restore.sh back/tests/document-accounts.sh \
    tooling/compose/restore.yaml back/tests/compose/base.yaml tooling/compose/dbadmin.yaml tooling/instance/release/*.rs tooling/instance/release/tests/unit/*.rs \
    | sha256sum | cut -d ' ' -f1)
  docker run --rm --pull never --network none --read-only --user "$(id -u):$(id -g)" \
    --entrypoint /usr/local/bin/galaris-instance -v "$evidence:/evidence" "$candidate_id" release record-upgrade /evidence \
    --previous-rust "$previous_id" --candidate-rust "$candidate_id" \
    --tests-commit "$(git rev-parse HEAD)" --tests-sha256 "$tests_sha256"
  exit
fi

if [[ -n "${UPGRADE_EVIDENCE_DIR:-}" ]]; then
  echo 'Release qualification requires UPGRADE_PREVIOUS_RUST_IMAGE.' >&2
  exit 2
fi
project=
export TMPDIR=${TMPDIR:-"$HOME/.codex/tmp/assistant"}
mkdir -p "$TMPDIR"
upgrade_root=$(mktemp -d "$TMPDIR/galaris-upgrade.XXXXXX")
cleanup() {
  local result=$?
  if [[ -n "$project" ]] && docker image inspect "$project-dbadmin" >/dev/null 2>&1; then
    docker image rm --no-prune "$project-dbadmin" || { if ((result == 0)); then result=1; fi; }
  fi
  rm -rf "$upgrade_root"
  exit "$result"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
if [[ -n "${UPGRADE_SOURCE:-}" ]]; then
  previous_source=$(realpath "$UPGRADE_SOURCE")
else
  ref=${UPGRADE_FROM:?Set UPGRADE_FROM or UPGRADE_PREVIOUS_RUST_IMAGE}
  if [[ "$ref" == main ]] && ! git show-ref --verify --quiet refs/heads/main; then
    ref=refs/remotes/origin/main
  fi
  previous_ref=$(git rev-parse --verify --end-of-options "$ref^{commit}")
  git archive "$previous_ref" | tar -x -C "$upgrade_root"
  previous_source=$upgrade_root
fi
dbadmin="$previous_source/tooling/compose/dbadmin.yaml"
if [[ ! -f "$dbadmin" ]]; then dbadmin="$previous_source/compose.test-dbadmin.yaml"; fi
if [[ ! -f "$previous_source/back/Cargo.toml" || ! -f "$dbadmin" ]]; then
  echo 'The previous source must provide a standalone Rust server and its DbAdmin build.' >&2
  exit 2
fi
suffix=${upgrade_root##*.}
project="galaris-upgrade-previous-$$-${suffix,,}"
docker compose --env-file /dev/null -p "$project" --project-directory "$previous_source" -f "$dbadmin" build dbadmin
previous_id=$(docker image inspect --format '{{.Id}}' "$project-dbadmin")
[[ "$previous_id" =~ ^sha256:[0-9a-f]{64}$ ]] || exit 2
RESTORE_TEST_IMAGE=${UPGRADE_CANDIDATE_RUST_IMAGE:-} bash bin/test-restore.sh --upgrade "$previous_id"
