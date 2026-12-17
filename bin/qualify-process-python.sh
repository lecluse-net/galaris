#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
: "${PROCESS_PYTHON_RUNNER_URL:?Set the dedicated test VM HTTPS origin}"
: "${PROCESS_PYTHON_RUNNER_TOKEN:?Set the dedicated test VM credential}"
image="galaris-process-qualification-$$"
docker build --target qualification --tag "$image" process-runner
trap 'docker image rm --no-prune "$image" >/dev/null' EXIT
report=$(docker run --rm --read-only --cap-drop=ALL --security-opt=no-new-privileges \
    -e PROCESS_PYTHON_RUNNER_URL -e PROCESS_PYTHON_RUNNER_TOKEN "$image")
mkdir -p artifacts/process-python-qualification
printf '%s\n' "$report" | tee "artifacts/process-python-qualification/endurance-$(date -u +%Y%m%dT%H%M%S%NZ).json"
