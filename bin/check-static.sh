#!/usr/bin/env bash
# Static gates run in disposable build images; no development stack is required.
set -euo pipefail
cd "$(dirname "$0")/.."
tag="galaris-static-${CI_JOB_ID:-local}-$$"
cleanup() { docker image rm "$tag-back" "$tag-front" "$tag-browser" >/dev/null 2>&1 || true; }
trap cleanup EXIT
if [[ "${FULL_FUNCTIONAL:-false}" == true ]]; then
  docker build \
    --build-context code_executor=./code-executor \
    --build-context galaris_exec_source=./galaris-exec \
    --build-context product_docs=./docs --build-context project_docs=./project \
    --target builder -t "$tag-back" back-python
  docker run --rm --network none -e APP_ENV=test -e AUTH_SECRET_KEY=ci-auth-secret-ci-auth-secret-0001 \
    -e BROWSER_EXECUTOR_TOKEN=ci-browser-token-ci-browser-00001 \
    -e ENCRYPTION_MASTER_KEY=ci-encryption-secret-ci-encryption-01 \
    -v "$PWD/plugins/sample:/app/plugins/sample:ro" "$tag-back" python -m pyright
  docker run --rm "$tag-back" ruff check app core bridge scripts main.py
  docker run --rm "$tag-back" python scripts/check_critical_coverage.py --check-inventory --config coverage-all-domains.json
  docker run --rm "$tag-back" python scripts/check_format.py --check
fi
docker build --target builder -t "$tag-back" backend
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
docker build -t "$tag-browser" browser-executor
docker run --rm "$tag-browser" npm test
docker run --rm "$tag-browser" npm audit --omit=dev --audit-level=high
make tests-focus-gates
make tests-validation-source
make tests-e2e-orchestration
make tests-update
