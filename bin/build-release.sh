#!/usr/bin/env bash
# Build an immutable committed source once; export the exact images for promotion.
set -euo pipefail
cd "$(dirname "$0")/.."
release_ref=$(git rev-parse --verify "${RELEASE_REF:-HEAD}^{commit}")
release_output=$(realpath -m "${RELEASE_DIR:-artifacts/releases/$release_ref}")
if [[ -e "$release_output" ]]; then
  echo "Release destination already exists: $release_output" >&2
  exit 2
fi
# Source policy blocks unfixed application advisories before expensive image builds.
bash bin/security-check.sh source "$release_ref"
release_source=$(mktemp -d "${TMPDIR:-/tmp}/galaris-release.XXXXXX")
trap 'rm -rf "$release_source"' EXIT
git archive "$release_ref" | tar -x -C "$release_source"
mkdir -p "$release_output"
printf '%s\n' "$release_ref" > "$release_output/SOURCE_COMMIT"
printf 'services:\n' > "$release_output/compose.release.yaml"
pin_release_service() {
  printf '  %s:\n    build: !reset null\n    image: %s\n    pull_policy: never\n' "$1" "$2" >> "$release_output/compose.release.yaml"
}
images=()
RELEASE_BUILD_REF="$release_ref" RELEASE_BUILD_SOURCE="$release_source" \
  docker compose -f "$release_source/compose.release-build.yaml" build rust-backend frontend browser-executor ssh-executor code-executor
for component in rust-back front browser-executor ssh-executor code-executor; do
  tag="galaris-release-$component:$release_ref"
  case "$component" in
    rust-back) service=rust-backend ;;
    front) service=frontend ;;
    ssh-executor) service=ssh-executor ;;
    code-executor) service=code-executor ;;
    *) service=browser-executor ;;
  esac
  images+=("$tag")
  image_id=$(docker image inspect --format '{{.Id}}' "$tag")
  [[ "$image_id" =~ ^sha256:[0-9a-f]{64}$ ]] || exit 2
  if [[ "$component" == rust-back ]]; then candidate_rust_id=$image_id; fi
  # Production runs the tested content even if a local image tag changes.
  pin_release_service "$service" "$image_id"
  if [[ "$component" == browser-executor ]]; then
    pin_release_service browser-secrets "$image_id"
  fi
  if [[ "$component" == code-executor ]]; then
    pin_release_service code-secrets "$image_id"
  fi
  printf '%s %s\n' "$image_id" "$tag" >> "$release_output/IMAGE_IDS"
done
# The historical fixture server is used only on the qualification host. Bind
# its digest to the evidence, without adding it to the exported image set.
RELEASE_BUILD_REF="$release_ref" RELEASE_BUILD_SOURCE="$release_source" \
  docker compose -f "$release_source/compose.release-build.yaml" --profile python-reference build backend
reference_id=$(docker image inspect --format '{{.Id}}' "galaris-release-back:$release_ref")
[[ "$reference_id" =~ ^sha256:[0-9a-f]{64}$ ]] || exit 2
printf '%s\n' "$reference_id" > "$release_output/REFERENCE_IMAGE_ID"
docker run --rm --pull never --network none --entrypoint python \
  -e APP_ENV=test -e AUTH_SECRET_KEY=release-smoke-auth-secret-000000001 \
  -e BROWSER_EXECUTOR_TOKEN=release-smoke-browser-token-000001 \
  -e ENCRYPTION_MASTER_KEY=release-smoke-encryption-key-00001 \
  "$reference_id" -c 'import importlib.util; import shutil; import core.params.internal_secrets; assert importlib.util.find_spec("pytest") is None; assert importlib.util.find_spec("core.dbadmin.__main__") is None; assert shutil.which("atlas") is None'
# Never regenerate after freezing sources: reject stale maps or incomplete packaged docs.
docker run --rm --pull never --network none --read-only --cap-drop=ALL \
  --security-opt no-new-privileges:true --pids-limit 128 --memory 1g \
  --tmpfs /tmp:size=128m,mode=1777 --user "$(id -u):$(id -g)" \
  "$candidate_rust_id" documentation check
bash "$release_source/bin/documentation.sh" check
docker save "${images[@]}" | gzip > "$release_output/images.tar.gz"
(
  cd "$release_output"
  sha256sum SOURCE_COMMIT REFERENCE_IMAGE_ID IMAGE_IDS compose.release.yaml images.tar.gz > SHA256SUMS
)
echo "Release built from $release_ref in $release_output. Verify and test this bundle before promotion."
