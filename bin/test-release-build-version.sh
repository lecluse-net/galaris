#!/usr/bin/env bash
# Exercise version selection against a disposable Git history without building images.
set -euo pipefail
source_dir=$(cd "$(dirname "$0")/.." && pwd)
work=$(mktemp -d "${TMPDIR:-$HOME/.codex/tmp/assistant}/galaris-release-version-test.XXXXXX")
trap 'rm -rf -- "$work"' EXIT
export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null
cd "$work"
git init --quiet --initial-branch=main
git config user.name 'Release version fixture'
git config user.email 'release-version@example.invalid'
commit() { git commit --quiet --allow-empty -m "$1"; }
resolve() { bash "$source_dir/bin/release-build-version.sh" "$@"; }

commit unversioned
test "$(resolve)" = '0.0.0'
git tag 0.1
test "$(resolve)" = '0.1.0'
commit 'stable release'
stable=$(git rev-parse HEAD)
git tag --annotate --message 'Synthetic release' 0.3.1
test "$(resolve 0.3.1)" = '0.3.1'
commit 'new changes on branch'
git tag '0.4.0-rc.1'
git tag '07.2.0'
test "$(resolve)" = '0.3.1'
git tag '2099.0.0' HEAD~2
git checkout --quiet --detach "$stable"
test "$(resolve)" = '0.3.1' # Exact version wins over a higher historical tag.
git checkout --quiet main
git checkout --quiet -b independent HEAD~
commit 'independent releases'
git tag '9999.0.0'
git checkout --quiet main
test "$(resolve)" = '2099.0.0' # Only valid reachable tags may affect a branch build.
if resolve --nonexistent > /dev/null 2>&1; then exit 1; fi
echo 'PASS: exact stable tags, historical aliases and reachable build versions remain distinct from revisions'
