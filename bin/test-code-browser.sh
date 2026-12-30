#!/usr/bin/env bash
# Actual IDE on synthetic disposable targets; freeze inputs first.
set -euo pipefail
cd "$(dirname "$0")/.."
source bin/validation-source.sh
project="galaris-code-browser-$$"
work=$(mktemp -d "${TMPDIR:-/tmp}/$project.XXXXXX")
export CODE_TEST_SOURCE_DIR="$work/source"
export CODE_TEST_ARTIFACT_DIR="$PWD/artifacts/code-runtime/$project"
mkdir -p "$CODE_TEST_SOURCE_DIR" "$CODE_TEST_ARTIFACT_DIR"
chmod 755 "$work" "$CODE_TEST_SOURCE_DIR"
validation_archive "$PWD" "$work/source.tar"
tar -C "$CODE_TEST_SOURCE_DIR" -xf "$work/source.tar"
# Reproduce the private modes used by the real SFTP deployment bundle.
chmod 700 "$CODE_TEST_SOURCE_DIR/back/bridge/vscode/runtime/extension"
chmod 600 "$CODE_TEST_SOURCE_DIR/back/bridge/vscode/runtime/extension/"*
compose=(docker compose -p "$project" -f "$CODE_TEST_SOURCE_DIR/tooling/compose/code.yaml")
cleanup() {
  "${compose[@]}" logs --no-color fixture > "$CODE_TEST_ARTIFACT_DIR/fixture.log" 2>&1 || true
  "${compose[@]}" down --volumes --remove-orphans --rmi local >/dev/null 2>&1 || true
  rm -rf "$work"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
"${compose[@]}" up -d --build --wait fixture
"${compose[@]}" run --rm --build --no-deps runner
