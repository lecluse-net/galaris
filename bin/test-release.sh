#!/usr/bin/env bash
# Qualify loaded immutable images, then bind the evidence to their identities.

release_image_id() {
  local directory=$1 component=$2 image
  image=$(awk -v prefix="galaris-release-$component:" 'index($2, prefix) == 1 {print $1}' "$directory/IMAGE_IDS") || return
  if [[ ! "$image" =~ ^sha256:[0-9a-f]{64}$ ]]; then
    printf 'Release must identify exactly one immutable %s image.\n' "$component" >&2
    return 2
  fi
  printf '%s\n' "$image"
}

release_evidence_runner() {
  local directory=$1 candidate=$2 entrypoint runner
  entrypoint=$(docker image inspect --format '{{json (index .Config "Entrypoint")}}' "$candidate") || return
  case "$entrypoint" in
    '["/usr/local/bin/galaris-runtime","serve-native-http"]')
      # The stdlib evidence tool runs outside the backend, in an image already
      # loaded and checked by the release inventory. Never lend its interpreter
      # to the candidate or use it as an application/harness substitute.
      runner=$(release_image_id "$directory" ssh-executor) || return
      if [[ "$runner" == "$candidate" ]]; then
        echo 'A native release needs a distinct bundled evidence runner.' >&2
        return 2
      fi
      printf '%s\n' "$runner"
      ;;
    '["/usr/local/bin/galaris-runtime","serve"]'|'["/app/entrypoint.sh"]')
      printf '%s\n' "$candidate"
      ;;
    *) echo 'Unrecognized backend entrypoint for release qualification.' >&2; return 2 ;;
  esac
}

release_evidence_command() {
  local operation=$1 directory=$2 runner=$3 evidence_mount
  shift 3
  case "$operation" in
    check-upgrade) evidence_mount="$directory:/evidence:ro" ;;
    qualify) evidence_mount="$directory:/evidence" ;;
    *) return 2 ;;
  esac
  docker run --rm --pull never --network none --read-only --user "$(id -u):$(id -g)" \
    --entrypoint python3 -v "$PWD/back/scripts/release_qualification.py:/qualification.py:ro" \
    -v "$evidence_mount" "$runner" /qualification.py "$operation" /evidence "$@"
}

[[ "${BASH_SOURCE[0]}" == "$0" ]] || return 0
set -euo pipefail
cd "$(dirname "$0")/.."
RELEASE_DIR=$(realpath "${RELEASE_DIR:?RELEASE_DIR is required}")
export RELEASE_DIR
bash bin/load-release.sh "$RELEASE_DIR"
candidate_id=$(release_image_id "$RELEASE_DIR" back)
evidence_runner=$(release_evidence_runner "$RELEASE_DIR" "$candidate_id")
release_evidence_command check-upgrade "$RELEASE_DIR" "$evidence_runner"
if [[ "$evidence_runner" != "$candidate_id" ]]; then
  printf 'Upgrade evidence checked offline by bundled image %s.\n' "$evidence_runner"
  echo 'The full browser gate also remains required. Its current Compose command starts Python tests.e2e_app and needs its /api/__test fixtures.'
fi
EMBEDDED_HARNESS_IMAGE="$candidate_id" EMBEDDED_HARNESS_REVISION="$(<"$RELEASE_DIR/SOURCE_COMMIT")" \
  EMBEDDED_HARNESS_MODE=full EMBEDDED_HARNESS_LOAD_ROOMS=5 CLAUDE_MAX_PROCESSES=4 \
  bash bin/test-embedded-harness-image.sh
bash bin/test-e2e.sh
while read -r image_id image_tag; do
  case "$image_tag" in
    galaris-release-code-executor:*)
      # The installed image owns the runtime. The deployment controller is
      # qualified from source by tests-code, outside that production image.
      docker run --rm --network none --entrypoint python3 \
        --security-opt seccomp=unconfined --security-opt apparmor=unconfined \
        --security-opt systempaths=unconfined --cap-add SYS_ADMIN --cap-add NET_ADMIN \
        -v "$PWD/code-executor/tests:/opt/galaris-code/tests:ro" -w /opt/galaris-code \
        "$image_id" -m unittest -v tests.test_runtime tests.test_profiles tests.test_git ;;
    galaris-release-browser-executor:*)
      docker run --rm --network none --init --entrypoint npm "$image_id" test ;;
    galaris-release-ssh-executor:*)
      docker run --rm --network none --user 0:0 --entrypoint python3 \
        -v "$PWD/ssh-executor/tests:/opt/galaris-executor/tests:ro" \
        "$image_id" -m unittest discover -s /opt/galaris-executor/tests -v ;;
  esac
  bash bin/security-check.sh image "$image_id"
done < "$RELEASE_DIR/IMAGE_IDS"
tests_sha256=$(sha256sum bin/test-release.sh bin/test-e2e.sh bin/security-check.sh bin/test-embedded-harness-image.sh \
  back/scripts/qualify_embedded_harness_image.py back/scripts/release_qualification.py e2e/fixtures/browser-token \
  | sha256sum | cut -d ' ' -f1)
release_evidence_command qualify "$RELEASE_DIR" "$evidence_runner" \
  --tests-commit "$(git rev-parse HEAD)" --tests-sha256 "$tests_sha256"
cp "$RELEASE_DIR/IMAGE_IDS" "$RELEASE_DIR/TESTED_IMAGE_IDS"
(
  cd "$RELEASE_DIR"
  sha256sum SOURCE_COMMIT IMAGE_IDS TESTED_IMAGE_IDS compose.release.yaml images.tar.gz MANAGED_HARNESSES UPGRADE_QUALIFICATION.json QUALIFICATION.json > SHA256SUMS
)
echo "The exact image identities passed browser workflows and security scans."
