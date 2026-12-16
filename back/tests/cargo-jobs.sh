#!/usr/bin/env bash
# Exercise resource selection independently of the test host's Docker limits.
set -euo pipefail
cd "$(dirname "$0")/.."
source cargo-jobs.sh
group=$(mktemp -d)
trap 'rm -rf "$group"' EXIT
gib=1073741824

[[ $(build_jobs 24 "$((60 * gib))" "$group") == 24 ]]
[[ $(build_jobs 24 "$((3 * gib))" "$group") == 1 ]]
echo '250000 100000' > "$group/cpu.max"
echo max > "$group/memory.max"
echo 0 > "$group/memory.current"
[[ $(build_jobs 24 "$((60 * gib))" "$group") == 2 ]]
echo 'max 100000' > "$group/cpu.max"
echo "$((10 * gib))" > "$group/memory.max"
echo "$((3 * gib))" > "$group/memory.current"
[[ $(build_jobs 24 "$((60 * gib))" "$group") == 3 ]]
echo "$((2 * gib))" > "$group/memory.high"
[[ $(build_jobs 24 "$((60 * gib))" "$group") == 1 ]]
[[ $(CARGO_BUILD_JOBS=4 bash cargo-jobs.sh) == 4 ]]
if CARGO_BUILD_JOBS=0 bash cargo-jobs.sh; then exit 1; fi
