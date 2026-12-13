#!/usr/bin/env bash
# Qualify loaded immutable images, then bind the evidence to their identities.
set -euo pipefail
cd "$(dirname "$0")/.."
export RELEASE_DIR=$(realpath "${RELEASE_DIR:?RELEASE_DIR is required}")
bash bin/load-release.sh "$RELEASE_DIR"
candidate_id=$(<"$RELEASE_DIR/REFERENCE_IMAGE_ID")
test "$(docker image inspect --format '{{.Id}}' "$candidate_id")" = "$candidate_id"
admin_id=$(awk '$2 ~ /^galaris-release-code-executor:/ {print $1}' "$RELEASE_DIR/IMAGE_IDS")
candidate_rust_id=$(awk '$2 ~ /^galaris-release-rust-back:/ {print $1}' "$RELEASE_DIR/IMAGE_IDS")
qualification=(docker run --rm --pull never --network none --read-only --user "$(id -u):$(id -g)" --entrypoint python3
  -v "$PWD/back/scripts/release_qualification.py:/qualification.py:ro"
  -v "$RELEASE_DIR:/evidence" "$admin_id" /qualification.py)
"${qualification[@]}" check-upgrade /evidence
EMBEDDED_HARNESS_IMAGE="$candidate_id" EMBEDDED_HARNESS_RUST_IMAGE="$candidate_rust_id" \
  EMBEDDED_HARNESS_REVISION="$(<"$RELEASE_DIR/SOURCE_COMMIT")" \
  EMBEDDED_HARNESS_MODE=full EMBEDDED_HARNESS_LOAD_ROOMS=5 CLAUDE_MAX_PROCESSES=4 \
  bash bin/test-embedded-harness-image.sh
bash bin/test-e2e.sh
bash bin/test-release-standalone.sh
bash bin/security-check.sh image "$candidate_id"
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
  bin/test-release-standalone.sh compose.e2e.yaml compose.e2e-reference.yaml compose.release-e2e.yaml compose.release-reference.yaml compose.release-standalone.yaml \
  back/scripts/qualify_embedded_harness_image.py back/scripts/release_qualification.py e2e/fixtures/browser-token \
  | sha256sum | cut -d ' ' -f1)
"${qualification[@]}" qualify /evidence --standalone-tested --tests-commit "$(git rev-parse HEAD)" --tests-sha256 "$tests_sha256"
cp "$RELEASE_DIR/IMAGE_IDS" "$RELEASE_DIR/TESTED_IMAGE_IDS"
(
  cd "$RELEASE_DIR"
  sha256sum SOURCE_COMMIT REFERENCE_IMAGE_ID IMAGE_IDS TESTED_IMAGE_IDS compose.release.yaml images.tar.gz UPGRADE_QUALIFICATION.json QUALIFICATION.json > SHA256SUMS
)
echo "The qualified images passed standalone Rust checks, reference browser workflows and security scans."
