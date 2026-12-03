#!/usr/bin/env bash
# Targeted qualification against content-addressed, reusable backend images.
set -euo pipefail

# Keep a run on one script revision even when the checkout is edited while
# PostgreSQL tests are running. bash -c retains these bytes in memory.
if [[ ${BASH_SOURCE[0]:-} == "$0" && -f "$0" ]]; then
  exec bash -c "$(<"$0")" "$0" "$@"
fi

main() {
  cd -- "$(dirname -- "$0")/.."
  local root=$PWD mode=${1:-} variant claude_mode without_sdk=0 snapshot=${BACKEND_QUALIFICATION_SNAPSHOT:-}
  local subnet=${BACKEND_QUALIFICATION_SUBNET:-} reuse=${BACKEND_QUALIFICATION_REUSE_IMAGE:-0}
  local python_overlay=${BACKEND_QUALIFICATION_PYTHON_OVERLAY:-}
  local cargo_cache=${BACKEND_QUALIFICATION_CARGO_CACHE:-0}
  local prepare=0
  local -a overlay_paths=()
  case "$mode" in
    rust) variant=native-runtime ;;
    pytest) variant=builder ;;
    prepare) variant=builder; prepare=1 ;;
    prepare-native) variant=native-runtime; prepare=1 ;;
    prepare-native-http) variant=native-http-stage; prepare=1 ;;
    claude) variant=prod-stage ;;
    *) fail "Usage: $0 {prepare|prepare-native|prepare-native-http|rust|pytest|claude} [arguments]. For pytest, pass --without-pydantic-ai before explicit test paths. Set BACKEND_QUALIFICATION_SNAPSHOT to reuse a frozen source SHA256. Use make qualify-backend CARGO_CACHE=1 to cache the local Cargo build when the image is missing." ;;
  esac
  [[ "$reuse" == 0 || "$reuse" == 1 ]] || fail 'REUSE_IMAGE must be 0 or 1.'
  [[ "$cargo_cache" == 0 || "$cargo_cache" == 1 ]] || fail 'CARGO_CACHE must be 0 or 1.'
  if [[ "$reuse" == 1 ]]; then
    [[ -n "$snapshot" && "$prepare" == 0 ]] || fail 'REUSE_IMAGE=1 requires a SNAPSHOT and a test mode.'
  fi
  if [[ -n "$python_overlay" ]]; then
    [[ "$mode" == pytest && "$reuse" == 1 && -n "$snapshot" ]] ||
      fail 'PYTHON_OVERLAY requires MODE=pytest, SNAPSHOT and REUSE_IMAGE=1.'
    [[ "$python_overlay" != *$'\n'* && "$python_overlay" != *$'\r'* ]] ||
      fail 'PYTHON_OVERLAY must be a single line of space-separated back/ Python paths.'
    IFS=' ' read -r -a overlay_paths <<< "$python_overlay"
    ((${#overlay_paths[@]})) || fail 'PYTHON_OVERLAY must name at least one back/ Python path.'
    validate_python_overlay_paths "${overlay_paths[@]}"
  fi
  if [[ -n "$subnet" ]] && [[ "$mode" != pytest || ! "$subnet" =~ ^[0-9]{1,3}(\.[0-9]{1,3}){3}/[0-9]{1,2}$ ]]; then
    fail 'QUALIFICATION_SUBNET requires pytest and one IPv4 CIDR.'
  fi
  shift
  if [[ "$prepare" == 1 && $# -ne 0 ]]; then
    fail 'Preparation modes accept no test arguments.'
  fi
  if [[ ${1:-} == --without-pydantic-ai ]]; then
    [[ "$mode" == pytest ]] || fail '--without-pydantic-ai requires pytest mode.'
    shift
    [[ $# -gt 0 ]] || fail 'Select the SDK-independent pytest tests to run.'
    without_sdk=1
  fi
  if [[ "$mode" == claude ]]; then
    claude_mode=${1:-task}
    case "$claude_mode" in smoke|task|full) ;; *) fail "Claude mode must be smoke, task, or full." ;; esac
    [[ $# -le 1 ]] || fail "Claude mode accepts only one argument."
  fi
  [[ -z "$snapshot" || "$snapshot" =~ ^[0-9a-f]{64}$ ]] || fail "Invalid source SHA256: $snapshot"

  source "$root/bin/backend-qualification-source.sh"
  umask 077
  local scratch="${HOME:?}/.codex/tmp/assistant" store="$root/artifacts/backend-qualification"
  mkdir -p -- "$scratch" || fail "The qualification scratch directory is not writable: $scratch"
  work=$(mktemp -d "$scratch/galaris-backend-qualification.XXXXXX") ||
    fail "The qualification scratch directory is not writable: $scratch"
  trap cleanup EXIT
  trap 'exit 130' INT
  trap 'exit 143' TERM
  mkdir -p -- "$store/sources" "$store/locks"

  if [[ -z "$snapshot" ]]; then
    capture "$root"
    snapshot=$(backend_qualification_digest "$work/source.tar")
  fi
  local archive="$store/sources/$snapshot.tar" archive_lock
  exec {archive_lock}>"$store/locks/$snapshot.source"
  flock "$archive_lock"
  if [[ ! -f "$archive" ]]; then
    [[ -f "$work/source.tar" ]] || fail "Unknown qualification snapshot: $snapshot"
    chmod 400 "$work/source.tar"
    mv -T -- "$work/source.tar" "$archive"
  fi
  [[ $(backend_qualification_digest "$archive") == "$snapshot" ]] ||
    fail "The cached source archive does not match $snapshot"
  local tree="$work/source"
  mkdir -m 755 -- "$tree"
  # Hide the capture with the private parent directory, not by stripping
  # fixture read bits. The production probe runs under a different UID.
  (umask 022; tar --same-permissions --no-same-owner -xf "$archive" -C "$tree")
  local host_version=
  if [[ -e "$tree/.galaris-qualification-host-version" ]]; then
    [[ -f "$tree/.galaris-qualification-host-version" && ! -L "$tree/.galaris-qualification-host-version" ]] ||
      fail 'The frozen host version is not a regular file.'
    host_version=$(<"$tree/.galaris-qualification-host-version")
    numeric_host_version "$host_version" || fail 'The frozen host version is invalid.'
  fi
  # Archive mtimes are deliberately zero for deterministic hashing. BuildKit's
  # local synchronizer must nevertheless see edits that keep the same size, in
  # particular in the named contexts still passed by directory.
  local source_mtime
  printf -v source_mtime '%d.%09d' \
    "$((946684800 + 16#${snapshot:0:8} % 1073741824))" \
    "$((16#${snapshot:8:8} % 1000000000))"
  find "$tree" -exec touch -m -d "@$source_mtime" -- {} +
  flock -u "$archive_lock"
  exec {archive_lock}>&-

  report="$store/runs/$snapshot/$mode-$(date -u +%Y%m%dT%H%M%SZ)-$$"
  mkdir -p -- "$report"
  printf 'Source SHA256: %s\nVariant: %s\nMode: %s\n' "$snapshot" "$variant" "$mode" | tee "$report/summary.txt"
  if [[ -n "$host_version" ]]; then
    printf 'Host build version: %s\n' "$host_version" | tee -a "$report/summary.txt"
  fi
  if [[ "$without_sdk" == 1 ]]; then
    printf 'Pytest environment: disposable virtualenv without Pydantic AI\n' | tee -a "$report/summary.txt"
  fi
  local tag="galaris-qualification-$variant:$snapshot" image_lock image
  exec {image_lock}>"$store/locks/$snapshot.$variant"
  flock "$image_lock"
  if image=$(image_for "$tag" "$snapshot" "$variant"); then
    printf 'Reused image: %s\n' "$image" | tee -a "$report/summary.txt"
  else
    [[ $? == 1 ]] || fail "The cached image for $snapshot ($variant) has different provenance."
    [[ "$reuse" == 0 ]] || fail "No prepared $variant image for $snapshot. Reuse-only mode will not build it."
    build_image "$tree" "$snapshot" "$variant" "$tag" "$cargo_cache" "$host_version"
    image=$(image_for "$tag" "$snapshot" "$variant") ||
      fail "The built image did not attest the requested snapshot and variant."
  fi
  flock -u "$image_lock"
  exec {image_lock}>&-
  printf 'Image ID: %s\n' "$image" | tee -a "$report/summary.txt"
  if ((${#overlay_paths[@]})); then
    apply_python_overlay "$(pwd -P)" "$tree" "${overlay_paths[@]}"
  fi

  case "$mode" in
    prepare|prepare-native) ;;
    prepare-native-http) check_native_http_image "$image" "$snapshot" "$host_version" ;;
    rust)
      docker run --rm --network none "$image" cargo test --workspace --locked --offline --release "$@" \
        2>&1 | tee "$report/test.log"
      ;;
    pytest)
      run_pytest "$tree" "$image" "$without_sdk" "$@"
      ;;
    claude)
      EMBEDDED_HARNESS_IMAGE="$image" EMBEDDED_HARNESS_REVISION="$snapshot" \
        EMBEDDED_HARNESS_REPORT_DIR="$report" EMBEDDED_HARNESS_MODE="$claude_mode" \
        bash "$tree/bin/test-embedded-harness-image.sh"
      ;;
  esac
}

fail() { printf '%s\n' "$*" >&2; exit 1; }

validate_python_overlay_paths() {
  local path pattern='^back/([A-Za-z0-9_][A-Za-z0-9_.-]*/)*[A-Za-z0-9_][A-Za-z0-9_.-]*\.py$'
  local -A seen=()
  for path; do
    [[ "$path" =~ $pattern ]] || fail "Invalid PYTHON_OVERLAY path: $path"
    [[ ! -v "seen[$path]" ]] || fail "Duplicate PYTHON_OVERLAY path: $path"
    seen[$path]=1
  done
}

# Enter relative to the already-open parent at every step. A concurrent
# substitution with a symlink must not move capture outside the requested path.
overlay_directory() {
  local base=$1 directory=$2 create=$3 expected=$1 component
  local -a components
  cd -P -- "$base"
  IFS=/ read -r -a components <<< "$directory"
  for component in "${components[@]}"; do
    [[ ! -L "$component" ]] || fail "PYTHON_OVERLAY contains a symbolic link: $directory"
    if [[ "$create" == 1 && ! -e "$component" ]]; then
      mkdir -m 755 -- "$component"
    fi
    [[ -d "$component" ]] || fail "Invalid PYTHON_OVERLAY directory: $directory"
    cd -P -- "./$component"
    expected+="/$component"
    [[ "$PWD" == "$expected" ]] || fail "PYTHON_OVERLAY directory changed during capture: $directory"
  done
}

apply_python_overlay() {
  local root=$1 tree=$2
  shift 2
  local -a paths
  mapfile -t paths < <(printf '%s\n' "$@" | LC_ALL=C sort)
  local path staged="$work/python-overlay.file" ignore_status
  for path in "${paths[@]}"; do
    (
      overlay_directory "$root" "${path%/*}" 0
      local leaf=${path##*/} before after
      [[ ! -L "$leaf" && -f "$leaf" ]] || fail "PYTHON_OVERLAY requires a regular Python file: $path"
      if git -C "$root" check-ignore --no-index -q -- "$path"; then
        fail "PYTHON_OVERLAY cannot include an ignored file: $path"
      else
        ignore_status=$?
        [[ "$ignore_status" == 1 ]] || fail "Could not check PYTHON_OVERLAY source: $path"
      fi
      before=$(stat -c '%d:%i:%s:%y:%z' -- "$leaf")
      cp --no-dereference -- "$leaf" "$staged"
      after=$(stat -c '%d:%i:%s:%y:%z' -- "$leaf")
      [[ "$before" == "$after" && ! -L "$staged" && -f "$staged" ]] ||
        fail "PYTHON_OVERLAY source changed during capture: $path"
    )
    if ! LC_ALL=C tr -d '\000' < "$staged" | cmp -s -- "$staged" -; then
      fail "PYTHON_OVERLAY source is not Python text: $path"
    fi
    chmod 'a=rX,u+w' -- "$staged"
    (
      overlay_directory "$tree" "${path%/*}" 1
      local leaf=${path##*/}
      [[ ! -L "$leaf" && ( ! -e "$leaf" || -f "$leaf" ) ]] ||
        fail "PYTHON_OVERLAY requires a regular snapshot destination: $path"
      mv -T -- "$staged" "$leaf"
    )
  done
  (cd -- "$tree" && sha256sum -- "${paths[@]}") > "$report/host-python.sha256"
  printf 'Host Python overlay: host-python.sha256\nHost Python overlay SHA256: %s\nHost Python overlay files: %s\n' \
    "$(backend_qualification_digest "$report/host-python.sha256")" "${#paths[@]}" | tee -a "$report/summary.txt"
}

numeric_host_version() {
  local component='(0|[1-9][0-9]{0,8})'
  local numeric_version="^$component\.$component\.$component$"
  [[ "$1" =~ $numeric_version ]]
}

capture_archive() {
  local root=$1 output=$2 metadata="$work/metadata" version
  version=$(cd -- "$root" && bash bin/release-build-version.sh) || return
  numeric_host_version "$version" || { printf 'Invalid qualification host version.\n' >&2; return 1; }
  mkdir -p -- "$metadata" || return
  printf '%s\n' "$version" > "$metadata/.galaris-qualification-host-version" || return
  backend_qualification_archive "$root" "$output" "$metadata"
}

capture() {
  local root=$1 attempt frozen current
  for attempt in 1 2 3; do
    if capture_archive "$root" "$work/source.tar" &&
        frozen=$(backend_qualification_digest "$work/source.tar") &&
        current=$(capture_archive "$root" - | backend_qualification_digest) &&
        [[ "$frozen" == "$current" ]]; then
      return
    fi
    printf 'Could not verify a stable source capture (attempt %s/3).\n' "$attempt" >&2
  done
  fail 'The sources did not stabilize. Retry or select an existing snapshot.'
}

image_for() {
  local details id source variant transport trailing
  if ! details=$(docker image inspect --format \
      '{{.Id}} {{index .Config.Labels "org.galaris.qualification.source"}} {{index .Config.Labels "org.galaris.qualification.variant"}} {{with index .Config.Labels "org.galaris.qualification.transport"}}{{.}}{{else}}legacy{{end}}' \
      "$1" 2>/dev/null); then
    return 1
  fi
  read -r id source variant transport trailing <<< "$details"
  if [[ ! "$id" =~ ^sha256:[0-9a-f]{64}$ || "$source" != "$2" || "$variant" != "$3" || -n "$trailing" ]]; then
    return 2
  fi
  # Older images did not have a byte-accurate backend context transfer.
  [[ "$transport" == tar-v1 ]] || return 1
  printf '%s\n' "$id"
}

# Only build inputs affecting the Cargo graph participate. The directory
# here is the extracted, verified snapshot, never the active checkout.
cargo_cache_graph() (
  cd -- "$1" || exit 1
  [[ -f Cargo.toml && -f Cargo.lock ]] || exit 1
  {
    printf 'galaris-cargo-graph-v1\0'
    find . -path ./target -prune -o -type f \( \
      -name Cargo.toml -o -name Cargo.lock -o \
      -path '*/.cargo/config' -o -path '*/.cargo/config.toml' -o \
      -name rust-toolchain -o -name rust-toolchain.toml \
    \) -print0 | LC_ALL=C sort -z | xargs -0 -r sha256sum --zero --
  } | sha256sum | cut -d ' ' -f1
)

build_image() {
  local tree=$1 snapshot=$2 variant=$3 tag=$4 cargo_cache=$5 host_version=$6
  local contexts=()
  if [[ "$variant" == native-http-stage ]]; then
    contexts=(
      --build-context "product_docs=$tree/docs"
      --build-context "project_docs=$tree/project"
      --build-arg "GALARIS_BUILD_REVISION=$snapshot"
    )
  elif [[ "$variant" != native-runtime ]]; then
    contexts=(
      --build-context "harness_manager=$tree/harness_manager"
      --build-context "code_executor=$tree/code-executor"
      --build-context "product_docs=$tree/docs"
      --build-context "project_docs=$tree/project"
      --build-arg "GALARIS_BUILD_REVISION=$snapshot"
    )
  fi
  if [[ -n "$host_version" && "$variant" != native-runtime ]]; then
    contexts+=(--build-arg "GALARIS_BUILD_VERSION=$host_version")
  fi
  if [[ "$cargo_cache" == 1 ]]; then
    grep -qxF 'ARG GALARIS_QUALIFICATION_CARGO_MODE=stock' "$tree/back/Dockerfile" 2>/dev/null &&
      grep -qxF 'FROM native-runtime-source AS native-runtime-local-cache-v1' "$tree/back/Dockerfile" ||
      fail 'CARGO_CACHE=1 is not supported by this frozen Dockerfile. Retry without CARGO_CACHE or select a newer snapshot.'
    contexts+=(--build-arg GALARIS_QUALIFICATION_CARGO_MODE=local-cache-v1)
    printf '%s\n' 'Cargo build cache: local opt-in' | tee -a "$report/summary.txt"
    if grep -qxF 'ARG GALARIS_QUALIFICATION_CARGO_GRAPH=unscoped' "$tree/back/Dockerfile"; then
      local graph
      graph=$(cargo_cache_graph "$tree/back") && [[ "$graph" =~ ^[0-9a-f]{64}$ ]] ||
        fail 'Could not fingerprint the frozen Cargo graph.'
      contexts+=(--build-arg "GALARIS_QUALIFICATION_CARGO_GRAPH=$graph")
      printf 'Cargo graph SHA256: %s\n' "$graph" | tee -a "$report/summary.txt"
    fi
  fi
  # Stream the backend context as an archive. The build request then carries
  # its bytes, rather than borrowing a previous local synchronization by stat.
  tar -C "$tree/back" -cf - . | docker build --target "$variant" --tag "$tag" \
    --label "org.galaris.qualification.source=$snapshot" \
    --label "org.galaris.qualification.variant=$variant" \
    --label "org.galaris.qualification.transport=tar-v1" \
    "${contexts[@]}" - 2>&1 | tee "$report/build.log"
}

check_native_http_image() {
  local image=$1 snapshot=$2 host_version=$3 entrypoint
  entrypoint=$(docker image inspect --format '{{json .Config.Entrypoint}}' "$image")
  [[ "$entrypoint" == '["/usr/local/bin/galaris-runtime","serve-native-http"]' ]] ||
    fail 'The standalone image does not start the Rust HTTP server directly.'
  docker run --rm --network none --entrypoint /bin/sh "$image" -ec '
    test "$(id -u)" = 1000
    test "$(cat /opt/galaris-revision)" = "$1"
    test -z "$2" || test "$(cat /opt/galaris-version)" = "$2"
    test -x /usr/local/bin/galaris-runtime
    test -x /bin/atlas
    test -d /opt/galaris-documentation/docs
    test ! -e /app/.venv
    for executable in python python3 python3.14; do
      if command -v "$executable" >/dev/null; then
        printf "Unexpected Python executable: %s\n" "$executable" >&2
        exit 1
      fi
    done
    packages=$(dpkg-query -W -f="\${binary:Package} \${db:Status-Status}\n")
    if printf "%s\n" "$packages" | grep -Eq "^(python3?([.0-9-]|[ :])|libpython[.0-9-]).* installed$"; then
      printf "An installed package provides part of the Python runtime.\n" >&2
      exit 1
    fi
    sha256sum /usr/local/bin/galaris-runtime
  ' check-native-http "$snapshot" "$host_version" 2>&1 | tee "$report/runtime.log"
}

run_pytest() {
  local tree=$1 image=$2 without_sdk=$3
  shift 3
  # Never read the worktree .env or mount its live sources. Reuse the normal
  # test database, safety checks, and fixture template from the frozen tree.
  mkdir -- "$tree/artifacts"
  export BACKEND_QUALIFICATION_IMAGE="$image"
  export BACKEND_QUALIFICATION_TREE="$tree"
  export BACKEND_QUALIFICATION_REPORT="$report"
  export BACKEND_QUALIFICATION_UID="$(id -u)" BACKEND_QUALIFICATION_GID="$(id -g)"
  compose=(docker compose --env-file /dev/null --project-directory "$tree" -p "galaris-backend-qualification-$$"
    -f "$tree/compose.test.yaml" -f "$tree/compose.backend-qualification.yaml")
  if [[ -n ${BACKEND_QUALIFICATION_SUBNET:-} ]]; then
    local network_overlay="$work/compose.subnet.yaml"
    cat > "$network_overlay" <<YAML
networks:
  default:
    internal: true
    ipam:
      config:
        - subnet: "${BACKEND_QUALIFICATION_SUBNET}"
YAML
    compose+=(-f "$network_overlay")
  fi
  if [[ "$without_sdk" == 1 ]]; then
    # The copied virtualenv contains shared libraries that require PROT_EXEC.
    # Leave ordinary scratch and bytecode mounts unchanged.
    local executable_overlay="$work/compose.sdk-free.yaml"
    cat > "$executable_overlay" <<'YAML'
services:
  backend:
    tmpfs:
      - /run/galaris-sdk-free:rw,exec,nosuid,nodev,mode=1777
YAML
    compose+=(-f "$executable_overlay")
  fi
  "${compose[@]}" up --detach --wait db-test 2>&1 | tee "$report/services.log"
  "${compose[@]}" run --rm --no-deps -T backend bash -euc '
    without_sdk=$1
    shift
    python=python
    if [[ "$without_sdk" == 1 ]]; then
      # The image virtualenv is root-owned. Only modify a private copy in the
      # one-shot container and use its interpreter for every process under test.
      original_venv=${UV_PROJECT_ENVIRONMENT:?}
      sandbox=$(mktemp -d /run/galaris-sdk-free/venv.XXXXXX)
      export VIRTUAL_ENV="$sandbox/venv"
      cp -a --no-preserve=ownership -- "$original_venv" "$VIRTUAL_ENV"
      export UV_PROJECT_ENVIRONMENT="$VIRTUAL_ENV" UV_CACHE_DIR="$sandbox/uv-cache"
      export PYTHONNOUSERSITE=1
      export PATH="$VIRTUAL_ENV/bin:${PATH#"$original_venv/bin:"}"
      python="$VIRTUAL_ENV/bin/python"
      uv pip uninstall --python "$python" pydantic-ai pydantic-ai-slim pydantic-evals
      "$python" - <<\PY
import os
import sys
from importlib.metadata import PackageNotFoundError, distribution
from importlib.util import find_spec
from pathlib import Path

if Path(sys.prefix).resolve() != Path(os.environ["VIRTUAL_ENV"]).resolve():
    raise SystemExit("The Python interpreter is outside the disposable virtualenv.")
for name in ("pydantic-ai", "pydantic-ai-slim", "pydantic-evals"):
    try:
        distribution(name)
    except PackageNotFoundError:
        continue
    raise SystemExit(f"Unexpected installed distribution: {name}")
if find_spec("pydantic_ai") is not None:
    raise SystemExit("Unexpected importable pydantic_ai module")
print("Confirmed: Pydantic AI is not installed or importable.")
from main import app
if not callable(app):
    raise SystemExit("The server application is not callable.")
print("Confirmed: the server application imports without Pydantic AI.")
PY
    fi
    if ! "$python" -m core.dbadmin synchronize --mode test >/repo/artifacts/dbadmin.log 2>&1; then
      cat /repo/artifacts/dbadmin.log >&2
      exit 1
    fi
    "$python" tests/prepare_database_template.py
    if [[ "$without_sdk" == 1 ]]; then
      exec "$python" -m pytest -o "cache_dir=$TMPDIR/pytest-cache" "$@"
    fi
    exec pytest -o "cache_dir=$TMPDIR/pytest-cache" "$@"
  ' bash "$without_sdk" "$@" 2>&1 | tee "$report/test.log"
}

cleanup() {
  local status=$?
  if ((${#compose[@]})); then
    if ! "${compose[@]}" down --remove-orphans >"$report/cleanup.log" 2>&1; then
      printf 'Could not clean the isolated services. See %s/cleanup.log\n' "$report" >&2
      ((status != 0)) || status=1
    fi
  fi
  rm -rf -- "$work"
  if [[ -n "$report" ]]; then
    printf 'Exit status: %s\n' "$status" >> "$report/summary.txt"
    printf 'Qualification report: %s/summary.txt\n' "$report"
  fi
  exit "$status"
}

work= report=
compose=()
main "$@"
