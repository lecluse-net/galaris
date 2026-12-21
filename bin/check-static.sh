#!/usr/bin/env bash
# Static gates run in disposable build images; no development stack is required.
set -euo pipefail
cd "$(dirname "$0")/.."
tag="galaris-static-${CI_JOB_ID:-local}-$$"
cleanup() { docker image rm "$tag-back" "$tag-front" "$tag-browser" >/dev/null 2>&1 || true; }
trap cleanup EXIT
docker build --target builder -t "$tag-back" back
docker run --rm --network none "$tag-back" cargo check --locked --offline
bash bin/test-documentation.sh
bash bin/documentation.sh check
# A real container run, so it belongs to the static gate rather than the mocked contract test.
bash bin/test-documentation-confinement.sh
docker build --target build-stage -t "$tag-front" front
for script in check:build-budgets test test:tooling lint i18n-check; do
  docker run --rm "$tag-front" npm run "$script"
done
docker run --rm "$tag-front" npm audit --omit=dev --audit-level=high
docker build --target dependencies -t "$tag-browser" browser-executor
docker run --rm "$tag-browser" npm audit --omit=dev --audit-level=high
docker build -t "$tag-browser" browser-executor
docker run --rm "$tag-browser" node --test
make tests-process-sandbox
make tests-focus-gates
make tests-validation-source
make tests-e2e-orchestration
make tests-update
