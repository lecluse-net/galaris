#!/usr/bin/env bash
# Qualify loaded immutable images, then bind the evidence to their identities.
set -euo pipefail
cd "$(dirname "$0")/.."
export RELEASE_DIR=$(realpath "${RELEASE_DIR:?RELEASE_DIR is required}")
bash bin/load-release.sh "$RELEASE_DIR"
candidate_rust_id=$(awk '$2 ~ /^galaris-release-rust-back:/ {print $1}' "$RELEASE_DIR/IMAGE_IDS")
[[ "$candidate_rust_id" =~ ^sha256:[0-9a-f]{64}$ ]] || exit 2
qualification=(docker run --rm --pull never --network none --read-only --user "$(id -u):$(id -g)"
  --entrypoint /usr/local/bin/galaris-instance -v "$RELEASE_DIR:/evidence" "$candidate_rust_id" release)
"${qualification[@]}" check-upgrade /evidence
RESTORE_TEST_IMAGE="$candidate_rust_id" bash bin/test-restore.sh
browser_sources=(bin/test-back.sh bin/test-network.sh tooling/compose/agent.yaml back/tests/compose/agent.yaml
  back/tests/agent/*.mjs back/tests/agent/*.sql e2e/*.mjs e2e/specs/*.mjs
  front/core/util/sanitizeHtml.ts front/core/util/resourceUri.ts)
bash bin/test-e2e.sh
bash bin/test-release-standalone.sh
while read -r image_id image_tag; do
  case "$image_tag" in
    galaris-release-ide:*)
      # The installed image owns the runtime. The deployment controller is
      # qualified from source by tests-code, outside that production image.
      docker run --rm --network none --entrypoint python3 \
        --security-opt seccomp=unconfined --security-opt apparmor=unconfined \
        --security-opt systempaths=unconfined --security-opt no-new-privileges:true \
        --cap-drop ALL --cap-add CHOWN --cap-add DAC_OVERRIDE --cap-add FOWNER \
        --cap-add KILL --cap-add SETUID --cap-add SETGID --cap-add SETPCAP \
        -v "$PWD/back/bridge/vscode/tests/runtime:/opt/galaris-code/tests:ro" -w /opt/galaris-code \
        "$image_id" -m unittest -v tests.test_runtime tests.test_profiles tests.test_git ;;
    galaris-release-browser-executor:*)
      docker run --rm --network none --init --entrypoint node "$image_id" --test ;;
    galaris-release-ssh-executor:*)
      docker run --rm --network none --user 0:0 --entrypoint python3 \
        -v "$PWD/ssh-executor/tests:/opt/galaris-executor/tests:ro" \
        "$image_id" -m unittest discover -s /opt/galaris-executor/tests -v ;;
  esac
  bash bin/security-check.sh image "$image_id"
done < "$RELEASE_DIR/IMAGE_IDS"
tests_sha256=$(sha256sum bin/test-release.sh bin/test-e2e.sh bin/security-check.sh "${browser_sources[@]}" \
  e2e/Dockerfile e2e/package*.json e2e/page-errors.mjs bin/test-restore.sh bin/upgrade-postgres.sh bin/maintenance-json.sh back/tests/document-accounts.sh tooling/compose/restore.yaml back/tests/compose/base.yaml tooling/compose/dbadmin.yaml \
  bin/test-release-standalone.sh tooling/compose/e2e.yaml \
  tooling/instance/release/*.rs tooling/instance/release/tests/unit/*.rs e2e/fixtures/browser-token \
  | sha256sum | cut -d ' ' -f1)
"${qualification[@]}" qualify /evidence --standalone-tested --native-browser-tested --tests-commit "$(git rev-parse HEAD)" --tests-sha256 "$tests_sha256"
cp "$RELEASE_DIR/IMAGE_IDS" "$RELEASE_DIR/TESTED_IMAGE_IDS"
(
  cd "$RELEASE_DIR"
  sha256sum SOURCE_COMMIT IMAGE_IDS TESTED_IMAGE_IDS compose.release.yaml images.tar.gz UPGRADE_QUALIFICATION.json QUALIFICATION.json > SHA256SUMS
)
echo "The qualified images passed standalone Rust checks, browser workflows and security scans."
