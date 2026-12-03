#!/usr/bin/env bash
# Build an immutable committed source once; export the exact images for promotion.
set -euo pipefail
cd "$(dirname "$0")/.."
release_ref=$(git rev-parse --verify --end-of-options "${RELEASE_REF:-HEAD}^{commit}")
release_output=$(realpath -m "${RELEASE_DIR:-artifacts/releases/$release_ref}")
if [[ -e "$release_output" ]]; then
  echo "Release destination already exists: $release_output" >&2
  exit 2
fi
# Source policy blocks unfixed application advisories before expensive image builds.
bash bin/security-check.sh source "$release_ref"
release_version=$(bash bin/release-build-version.sh "$release_ref")
scratch=${TMPDIR:-${HOME:?}/.codex/tmp/assistant}
mkdir -p -- "$scratch"
release_source=$(mktemp -d "$scratch/galaris-release.XXXXXX")
trap 'rm -rf "$release_source"' EXIT
git archive "$release_ref" | tar -x -C "$release_source"
mkdir -p "$release_output"
printf '%s\n' "$release_ref" > "$release_output/SOURCE_COMMIT"
printf 'services:\n' > "$release_output/compose.release.yaml"
images=()
# The same override also supplies the numeric version to archived templates
# which still use RELEASE_BUILD_REF for both build arguments.
RELEASE_BUILD_REF="$release_ref" RELEASE_BUILD_SOURCE="$release_source" RELEASE_BUILD_VERSION="$release_version" \
  docker compose -f "$release_source/compose.release-build.yaml" -f - build <<'YAML'
services:
  backend:
    build:
      args:
        GALARIS_BUILD_VERSION: ${RELEASE_BUILD_VERSION:?required}
  frontend:
    build:
      args:
        GALARIS_BUILD_VERSION: ${RELEASE_BUILD_VERSION:?required}
YAML
for component in back front browser-executor ssh-executor code-executor; do
  tag="galaris-release-$component:$release_ref"
  case "$component" in
    back) service=backend ;;
    front) service=frontend ;;
    ssh-executor) service=ssh-executor ;;
    code-executor) service=code-executor ;;
    *) service=browser-executor ;;
  esac
  images+=("$tag")
  printf '  %s:\n    image: %s\n    pull_policy: never\n' "$service" "$tag" >> "$release_output/compose.release.yaml"
  if [[ "$component" == browser-executor ]]; then
    printf '  browser-secrets:\n    image: %s\n    pull_policy: never\n' "$tag" >> "$release_output/compose.release.yaml"
  fi
  if [[ "$component" == code-executor ]]; then
    printf '  code-secrets:\n    image: %s\n    pull_policy: never\n' "$tag" >> "$release_output/compose.release.yaml"
  fi
  image_id=$(docker image inspect --format '{{.Id}}' "$tag")
  printf '%s %s\n' "$image_id" "$tag" >> "$release_output/IMAGE_IDS"
done
if [[ -n "${RELEASE_HARNESS_IMAGES_FILE:-}" ]]; then
  cp "$RELEASE_HARNESS_IMAGES_FILE" "$release_output/MANAGED_HARNESSES"
  while read -r expected_id image_tag; do
    test "$(docker image inspect --format '{{.Id}}' "$image_tag")" = "$expected_id"
    images+=("$image_tag")
    printf '%s %s\n' "$expected_id" "$image_tag" >> "$release_output/IMAGE_IDS"
  done < "$release_output/MANAGED_HARNESSES"
else
  printf '%s\n' '# Managed agent harnesses are external to this bundle. Their deployment requires its own tested image manifest.' > "$release_output/MANAGED_HARNESSES"
fi
# Never regenerate after freezing sources: reject stale maps or incomplete packaged docs.
backend_image=$(awk -v tag="galaris-release-back:$release_ref" '$2 == tag { print $1 }' "$release_output/IMAGE_IDS")
bash bin/release-backend-smoke.sh "$backend_image" "$release_ref" "$release_version"
bash "$release_source/bin/documentation.sh" check
docker save "${images[@]}" | gzip > "$release_output/images.tar.gz"
(
  cd "$release_output"
  sha256sum SOURCE_COMMIT IMAGE_IDS compose.release.yaml images.tar.gz MANAGED_HARNESSES > SHA256SUMS
)
echo "Release built from $release_ref in $release_output. Verify and test this bundle before promotion."
