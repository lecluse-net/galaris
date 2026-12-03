#!/usr/bin/env bash
# Real source capture and concurrent reuse; replace only the local Docker daemon.
set -euo pipefail
repo=$(cd -- "$(dirname -- "$0")/.." && pwd -P)
scratch="${HOME:?}/.codex/tmp/assistant"
mkdir -p -- "$scratch"
work=$(mktemp -d "$scratch/galaris-backend-qualification-test.XXXXXX")
trap 'rm -rf -- "$work"' EXIT

root="$work/source"
mkdir -p "$root/back/core/schema" "$root/bin" "$root/docs" "$work/stubs" "$work/state"
git init --quiet "$root"
cp "$repo/bin/"{qualify-backend,backend-qualification-source}.sh "$root/bin/"
# Only Docker and the already separately tested version resolution are fixtures.
cat > "$root/bin/release-build-version.sh" <<'VERSION'
printf '%s\n' "${TEST_QUALIFICATION_RESOLVED_VERSION:-0.3.1}"
VERSION
cp "$repo/"compose.{test,backend-qualification}.yaml "$root/"
printf '/artifacts/\n' > "$root/.gitignore"
printf 'original\n' > "$root/back/retained.py"
printf 'deleted\n' > "$root/back/deleted.py"
printf 'deployment secret\n' > "$root/.env"
printf 'development secret\n' > "$root/back/.env.local"
printf 'named context\n' > "$root/docs/fixture.md"
printf 'nested artifact\n' > "$root/back/core/schema/catalog.txt"
git -C "$root" add .
printf 'modified\n' > "$root/back/retained.py"
printf 'new\n' > "$root/back/new test.py"
chmod 644 "$root/back/retained.py"
chmod 755 "$root/back/new test.py"
rm "$root/back/deleted.py"

export TEST_QUALIFICATION_DOCKER="$work/state"
cat > "$work/stubs/docker" <<'STUB'
#!/usr/bin/env bash
set -euo pipefail
state=$TEST_QUALIFICATION_DOCKER
case "$1" in
  image)
    test "$2" = inspect
    if [[ "$4" == '{{json .Config.Entrypoint}}' ]]; then
      case "${TEST_QUALIFICATION_HTTP_ENTRYPOINT:-native}" in
        native) printf '%s\n' '["/usr/local/bin/galaris-runtime","serve-native-http"]' ;;
        legacy) printf '%s\n' '["uvicorn","main:app"]' ;;
      esac
    else
      cat "$state/${@: -1}"
    fi
    ;;
  build)
    test "${@: -1}" = -
    tree=$(mktemp -d "$state/context.XXXXXX")
    chmod 755 "$tree"
    tar --same-permissions -xf - -C "$tree"
    shift
    variant= tag= source= transport= revision= product_docs= project_docs= cargo_mode= cargo_graph= host_version=
    while [[ $# -gt 1 ]]; do
      case "$1" in
        --target) variant=$2 ;;
        --tag) tag=$2 ;;
        --label)
          case "$2" in
            org.galaris.qualification.source=*) source=${2#*=} ;;
            org.galaris.qualification.transport=*) transport=${2#*=} ;;
          esac ;;
        --build-context)
          if [[ "$2" == product_docs=* ]]; then
            product_docs=${2#*=}
            document=$product_docs/fixture.md
            test "$(cat "$document")" = 'named context'
            test "$(stat -c %Y "$document")" -ne 0
          elif [[ "$2" == project_docs=* ]]; then
            project_docs=${2#*=}
          fi ;;
        --build-arg)
          case "$2" in
            GALARIS_BUILD_REVISION=*) revision=${2#*=} ;;
            GALARIS_BUILD_VERSION=*) host_version=${2#*=} ;;
            GALARIS_QUALIFICATION_CARGO_MODE=*) cargo_mode=${2#*=} ;;
            GALARIS_QUALIFICATION_CARGO_GRAPH=*) cargo_graph=${2#*=} ;;
          esac ;;
      esac
      shift 2
    done
    test "$(cat "$tree/retained.py")" = "${TEST_QUALIFICATION_CONTENT:-modified}"
    test "$(cat "$tree/new test.py")" = new
    test "$(stat -c %a "$tree")" = 755
    test "$(stat -c %a "$tree/retained.py")" = 644
    test "$(stat -c %a "$tree/new test.py")" = 755
    test "$(stat -c %a "$tree/core/schema")" = 755
    test ! -e "$tree/deleted.py" && test ! -e "$tree/../.env" && test ! -e "$tree/.env.local"
    test "$transport" = tar-v1
    case "$variant" in
      native-runtime) test -z "$host_version" ;;
      *) test "$host_version" = "${TEST_QUALIFICATION_EXPECTED_HOST_VERSION-0.3.1}" ;;
    esac
    test "$cargo_mode" = "${TEST_QUALIFICATION_CARGO_MODE:-}"
    if [[ "${TEST_QUALIFICATION_CARGO_GRAPH:-}" == scoped ]]; then
      [[ "$cargo_graph" =~ ^[0-9a-f]{64}$ ]]
      printf '%s\n' "$cargo_graph" > "$state/$tag.cargo-graph"
    else
      test -z "$cargo_graph"
    fi
    if [[ "$variant" == native-http-stage ]]; then
      test "$revision" = "$source"
      test "$project_docs" = "${product_docs%/docs}/project"
      printf '%s\n' "$host_version" > "$state/$tag.host-version"
    fi
    printf '%s\n' "$tag" >> "$state/builds"
    sleep .1
    printf 'sha256:%064d %s %s %s\n' 0 "$source" "$variant" "$transport" > "$state/$tag"
    ;;
  run)
    test "$2" = --rm && test "$3" = --network && test "$4" = none
    if [[ "$5" == --entrypoint ]]; then
      test "$6" = /bin/sh && [[ "$7" =~ ^sha256:[0-9a-f]{64}$ ]]
      test "$8" = -ec && test "${10}" = check-native-http
      test -e "$state/galaris-qualification-native-http-stage:${11}"
      test "${12}" = "$(<"$state/galaris-qualification-native-http-stage:${11}.host-version")"
      printf '%s\n' "$7" >> "$state/http-checks"
      printf '%064d  /usr/local/bin/galaris-runtime\n' 0
    else
      [[ "$5" =~ ^sha256:[0-9a-f]{64}$ ]]
      printf '%s\n' "$5" >> "$state/runs"
    fi
    ;;
  compose)
    test "$2" = --env-file && test "$3" = /dev/null
    test "$BACKEND_QUALIFICATION_TREE" = "$5"
    test "$BACKEND_QUALIFICATION_IMAGE" = "$(printf 'sha256:%064d' 0)"
    if [[ -n ${TEST_QUALIFICATION_OVERLAY_ROOT:-} ]]; then
      test "$5" != "$TEST_QUALIFICATION_OVERLAY_ROOT"
      test "$(cat "$5/back/retained.py")" = 'overlaid file'
      test "$(cat "$5/back/tests/test_added.py")" = 'new overlay test'
      test "$(cat "$5/back/new test.py")" = new
      test ! -e "$5/.env"
      if [[ "${@: -1}" == db-test ]]; then
        # A later edit to the checkout must not change the test or its report.
        printf 'changed after capture\n' > "$TEST_QUALIFICATION_OVERLAY_ROOT/back/retained.py"
      fi
    else
      test "$(cat "$5/back/retained.py")" = modified
    fi
    for argument; do
      if [[ "$argument" == */compose.subnet.yaml ]]; then
        grep -qFx '    internal: true' "$argument"
        grep -qFx '        - subnet: "198.18.221.0/28"' "$argument"
        printf '%s\n' subnet >> "$state/compose"
      fi
    done
    printf '%s\n' "${@: -1}" >> "$state/compose"
    ;;
  *) exit 2 ;;
esac
STUB
chmod +x "$work/stubs/docker"
run() { PATH="$work/stubs:$PATH" bash "$root/bin/qualify-backend.sh" "$@"; }

# Simultaneous requests must resolve to one build and two tests of its image ID.
run rust > "$work/first" & first=$!
run rust > "$work/second" & second=$!
wait "$first"
wait "$second"
snapshot=$(awk '/^Source SHA256:/ {print $3}' "$work/first")
test "$(awk '/^Source SHA256:/ {print $3}' "$work/second")" = "$snapshot"
test "$(wc -l < "$work/state/builds")" -eq 1
test "$(wc -l < "$work/state/runs")" -eq 2

# A worker cannot silently build its own image. The preparer builds the
# explicit snapshot once, without starting PostgreSQL or running tests.
if BACKEND_QUALIFICATION_REUSE_IMAGE=1 run pytest back-example.py > "$work/unpinned" 2>&1; then
  printf 'A reuse-only test was accepted without a source SHA.\n' >&2
  exit 1
fi
grep -qF 'requires a SNAPSHOT' "$work/unpinned"
if BACKEND_QUALIFICATION_REUSE_IMAGE=1 BACKEND_QUALIFICATION_SNAPSHOT="$snapshot" \
  run pytest back-example.py > "$work/not-prepared" 2>&1; then
  printf 'A reuse-only request built a missing image.\n' >&2
  exit 1
fi
grep -qF 'Reuse-only mode will not build it' "$work/not-prepared"
test "$(wc -l < "$work/state/builds")" -eq 1
if BACKEND_QUALIFICATION_CARGO_CACHE=invalid run rust > "$work/cargo-invalid" 2>&1; then
  printf 'An invalid Cargo cache setting was accepted.\n' >&2
  exit 1
fi
grep -qF 'CARGO_CACHE must be 0 or 1' "$work/cargo-invalid"
# An old Dockerfile still works with the stock route. Adding the opt-in must
# not pass an inert argument to a missing target or force an existing image to rebuild.
if BACKEND_QUALIFICATION_CARGO_CACHE=1 BACKEND_QUALIFICATION_SNAPSHOT="$snapshot" \
  run prepare > "$work/cargo-unsupported" 2>&1; then
  printf 'An unsupported frozen Dockerfile accepted the Cargo cache opt-in.\n' >&2
  exit 1
fi
grep -qF 'CARGO_CACHE=1 is not supported by this frozen Dockerfile' "$work/cargo-unsupported"
BACKEND_QUALIFICATION_CARGO_CACHE=1 BACKEND_QUALIFICATION_SNAPSHOT="$snapshot" \
  run prepare-native > "$work/cargo-legacy-reuse"
grep -qF 'Reused image:' "$work/cargo-legacy-reuse"
! grep -qF 'Cargo build cache:' "$work/cargo-legacy-reuse"
test "$(wc -l < "$work/state/builds")" -eq 1
BACKEND_QUALIFICATION_SNAPSHOT="$snapshot" run prepare > "$work/prepared"
test "$(wc -l < "$work/state/builds")" -eq 2
test ! -e "$work/state/compose"
grep -qF 'Image ID:' "$work/prepared"
BACKEND_QUALIFICATION_SNAPSHOT="$snapshot" run prepare-native > "$work/prepared-native"
grep -qFx 'Variant: native-runtime' "$work/prepared-native"
grep -qF 'Reused image:' "$work/prepared-native"
test "$(wc -l < "$work/state/builds")" -eq 2
test "$(wc -l < "$work/state/runs")" -eq 2
test ! -e "$work/state/compose"

# Request the old snapshot even after a same-size edit, including another variant.
printf 'MODIFIED\n' > "$root/back/retained.py"
BACKEND_QUALIFICATION_SNAPSHOT="$snapshot" run rust > "$work/reused"
BACKEND_QUALIFICATION_REUSE_IMAGE=1 BACKEND_QUALIFICATION_SNAPSHOT="$snapshot" BACKEND_QUALIFICATION_SUBNET=198.18.221.0/28 \
  run pytest back-example.py > "$work/pytest"
test "$(wc -l < "$work/state/builds")" -eq 2
test "$(wc -l < "$work/state/runs")" -eq 3
test "$(cat "$work/state/compose")" = $'subnet\ndb-test\nsubnet\nback-example.py\nsubnet\n--remove-orphans'
if BACKEND_QUALIFICATION_SUBNET='Invalid: 198.18.221.0/28' run pytest > "$work/bad-subnet" 2>&1; then
  printf 'An invalid qualification subnet was accepted.\n' >&2
  exit 1
fi
grep -qF 'requires pytest and one IPv4 CIDR' "$work/bad-subnet"
grep -qF 'Reused image:' "$work/reused"
grep -qF 'Reused image:' "$work/pytest"
TEST_QUALIFICATION_CONTENT=MODIFIED run rust > "$work/changed"
test "$(awk '/^Source SHA256:/ {print $3}' "$work/changed")" != "$snapshot"
test "$(wc -l < "$work/state/builds")" -eq 3

# The reuse-only overlay tests captured bytes, not a live mount, while preserving
# missing-image and source-attestation gates. The proposed ordering is irrelevant.
mkdir -- "$root/back/tests"
printf 'overlaid file\n' > "$root/back/retained.py"
printf 'new overlay test\n' > "$root/back/tests/test_added.py"
printf 'must stay frozen\n' > "$root/back/new test.py"
TEST_QUALIFICATION_OVERLAY_ROOT="$root" BACKEND_QUALIFICATION_REUSE_IMAGE=1 BACKEND_QUALIFICATION_SNAPSHOT="$snapshot" \
  BACKEND_QUALIFICATION_PYTHON_OVERLAY='back/tests/test_added.py back/retained.py' \
  run pytest tests/test_added.py > "$work/overlaid"
overlay_report=$(sed -n 's/^Qualification report: //p' "$work/overlaid")
manifest=${overlay_report%/*}/host-python.sha256
test "$(awk '/^Source SHA256:/ {print $3}' "$overlay_report")" = "$snapshot"
test "$(awk '/^Host Python overlay files:/ {print $5}' "$overlay_report")" = 2
test "$(awk '/^Host Python overlay SHA256:/ {print $5}' "$overlay_report")" = "$(sha256sum -- "$manifest" | cut -d ' ' -f1)"
{
  printf '%s  back/retained.py\n' "$(printf 'overlaid file\n' | sha256sum | cut -d ' ' -f1)"
  printf '%s  back/tests/test_added.py\n' "$(printf 'new overlay test\n' | sha256sum | cut -d ' ' -f1)"
} | cmp -s -- "$manifest" -
test "$(cat "$root/back/retained.py")" = 'changed after capture'
test "$(wc -l < "$work/state/builds")" -eq 3
! grep -qF 'Host Python overlay:' "$work/pytest"
test "$(sha256sum -- "$root/artifacts/backend-qualification/sources/$snapshot.tar" | cut -d ' ' -f1)" = "$snapshot"

reject_overlay() {
  local overlay=$1 expected=$2 mode=${3:-pytest}
  if BACKEND_QUALIFICATION_REUSE_IMAGE=1 BACKEND_QUALIFICATION_SNAPSHOT="$snapshot" \
    BACKEND_QUALIFICATION_PYTHON_OVERLAY="$overlay" run "$mode" > "$work/overlay-invalid" 2>&1; then
    printf 'An invalid Python overlay was accepted: %s\n' "$overlay" >&2
    exit 1
  fi
  grep -qF "$expected" "$work/overlay-invalid"
}
before_compose=$(wc -l < "$work/state/compose")
reject_overlay 'back/retained.py' 'PYTHON_OVERLAY requires MODE=pytest' rust
if BACKEND_QUALIFICATION_SNAPSHOT="$snapshot" BACKEND_QUALIFICATION_PYTHON_OVERLAY='back/retained.py' \
  run pytest > "$work/overlay-build" 2>&1; then
  printf 'A Python overlay was accepted without reuse-only mode.\n' >&2
  exit 1
fi
grep -qF 'PYTHON_OVERLAY requires MODE=pytest, SNAPSHOT and REUSE_IMAGE=1' "$work/overlay-build"
for path in 'back/../escape.py' 'back/tests/./test_added.py' '/back/retained.py' 'docs/fixture.py' \
  'back/main.rs' 'back/.env' 'back/tests/*.py'; do
  reject_overlay "$path" 'Invalid PYTHON_OVERLAY path'
done
reject_overlay $'back/retained.py\nback/tests/test_added.py' 'must be a single line'
reject_overlay 'back/retained.py back/retained.py' 'Duplicate PYTHON_OVERLAY path'
reject_overlay 'back/missing.py' 'requires a regular Python file'
mkdir -- "$root/back/folder.py"
reject_overlay 'back/folder.py' 'requires a regular Python file'
ln -s -- ../.env "$root/back/escaped.py"
reject_overlay 'back/escaped.py' 'requires a regular Python file'
ln -s -- tests "$root/back/alias"
reject_overlay 'back/alias/test_added.py' 'contains a symbolic link'
printf 'back/ignored.py\n' >> "$root/.gitignore"
printf 'not reviewed\n' > "$root/back/ignored.py"
reject_overlay 'back/ignored.py' 'cannot include an ignored file'
printf 'binary\000bytes\n' > "$root/back/binary.py"
reject_overlay 'back/binary.py' 'source is not Python text'
test "$(wc -l < "$work/state/compose")" -eq "$before_compose"
test "$(wc -l < "$work/state/builds")" -eq 3

# A legacy image with the right source and variant must be rebuilt with the new transport.
tag="galaris-qualification-native-runtime:$snapshot"
rm -- "$root/back/escaped.py" "$root/back/alias"
printf 'MODIFIED\n' > "$root/back/retained.py"
printf 'sha256:%064d %s native-runtime legacy\n' 1 "$snapshot" > "$work/state/$tag"
BACKEND_QUALIFICATION_SNAPSHOT="$snapshot" run rust > "$work/legacy"
test "$(wc -l < "$work/state/builds")" -eq 4
! grep -qF 'Reused image:' "$work/legacy"

# The standalone server is a distinct variant. It uses the attested source's
# document contexts and revision, checks the immutable image ID twice, and
# rejects an unexpected entrypoint before attempting a runtime check.
BACKEND_QUALIFICATION_SNAPSHOT="$snapshot" run prepare-native-http > "$work/standalone"
grep -qFx 'Variant: native-http-stage' "$work/standalone"
grep -qF '/usr/local/bin/galaris-runtime' "$work/standalone"
BACKEND_QUALIFICATION_SNAPSHOT="$snapshot" run prepare-native-http > "$work/standalone-reuse"
grep -qF 'Reused image:' "$work/standalone-reuse"
test "$(wc -l < "$work/state/builds")" -eq 5
test "$(wc -l < "$work/state/http-checks")" -eq 2
if BACKEND_QUALIFICATION_SNAPSHOT="$snapshot" TEST_QUALIFICATION_HTTP_ENTRYPOINT=legacy \
  run prepare-native-http > "$work/standalone-wrong-entrypoint" 2>&1; then
  printf 'The standalone image kept the legacy entrypoint.\n' >&2
  exit 1
fi
grep -qF 'does not start the Rust HTTP server directly' "$work/standalone-wrong-entrypoint"
test "$(wc -l < "$work/state/http-checks")" -eq 2

# Mislabelled images and altered archives never reach the test process.
printf 'sha256:%064d wrong native-runtime\n' 0 > "$work/state/$tag"
if BACKEND_QUALIFICATION_SNAPSHOT="$snapshot" run rust > "$work/wrong" 2>&1; then
  printf 'A mismatched image was accepted.\n' >&2
  exit 1
fi
grep -qF 'different provenance' "$work/wrong"
archive="$root/artifacts/backend-qualification/sources/$snapshot.tar"
chmod u+w "$archive"
printf 'altered\n' >> "$archive"
if BACKEND_QUALIFICATION_SNAPSHOT="$snapshot" run rust > "$work/altered" 2>&1; then
  printf 'An altered source archive was accepted.\n' >&2
  exit 1
fi
grep -qF 'source archive does not match' "$work/altered"
test "$(wc -l < "$work/state/runs")" -eq 5

# Only a capable frozen Dockerfile receives the local cache build argument.
# A preparation using it still supplies the same attested image to a test
# without the flag. The other variant retains the stock path by default.
printf 'new\n' > "$root/back/new test.py"
cat > "$root/back/Dockerfile" <<'CACHE'
ARG GALARIS_QUALIFICATION_CARGO_MODE=stock
FROM scratch AS native-runtime-source
FROM native-runtime-source AS native-runtime-stock
FROM native-runtime-source AS native-runtime-local-cache-v1
FROM native-runtime-${GALARIS_QUALIFICATION_CARGO_MODE} AS native-runtime
CACHE
TEST_QUALIFICATION_CARGO_MODE=local-cache-v1 TEST_QUALIFICATION_CONTENT=MODIFIED BACKEND_QUALIFICATION_CARGO_CACHE=1 \
  run prepare-native > "$work/cargo-prepared"
cache_snapshot=$(awk '/^Source SHA256:/ {print $3}' "$work/cargo-prepared")
grep -qFx 'Cargo build cache: local opt-in' "$work/cargo-prepared"
BACKEND_QUALIFICATION_REUSE_IMAGE=1 BACKEND_QUALIFICATION_SNAPSHOT="$cache_snapshot" run rust > "$work/cargo-tested"
grep -qF 'Reused image:' "$work/cargo-tested"
TEST_QUALIFICATION_CONTENT=MODIFIED BACKEND_QUALIFICATION_SNAPSHOT="$cache_snapshot" run prepare > "$work/cargo-default"
! grep -qF 'Cargo build cache:' "$work/cargo-default"
test "$(wc -l < "$work/state/builds")" -eq 7
test "$(wc -l < "$work/state/runs")" -eq 6

# Scoped local cache: build arguments attest the exact graph in the
# extracted snapshot. Source-only edits and other image variants do not
# fork its graph. Stock and older local stages receive no graph argument.
sed -i '/^FROM native-runtime-source AS native-runtime-local-cache-v1$/a ARG GALARIS_QUALIFICATION_CARGO_GRAPH=unscoped' "$root/back/Dockerfile"
mkdir -p "$root/back/core/member/.cargo" "$root/back/.cargo"
printf 'workspace definition\n' > "$root/back/Cargo.toml"
printf 'locked dependencies 1\n' > "$root/back/Cargo.lock"
printf 'member definition 1\n' > "$root/back/core/member/Cargo.toml"
printf '[build]\ntarget-dir = "target"\n' > "$root/back/.cargo/config.toml"
printf '[net]\noffline = true\n' > "$root/back/core/member/.cargo/config"
printf 'fn main() {}\n' > "$root/back/native.rs"

scoped() {
  local variant=$1 receipt=$2 target scope_snapshot scope_graph
  TEST_QUALIFICATION_CARGO_MODE=local-cache-v1 TEST_QUALIFICATION_CARGO_GRAPH=scoped \
    TEST_QUALIFICATION_CONTENT=MODIFIED BACKEND_QUALIFICATION_CARGO_CACHE=1 \
    run "$variant" > "$work/$receipt"
  scope_snapshot=$(awk '/^Source SHA256:/ {print $3}' "$work/$receipt")
  target=$(awk '/^Variant:/ {print $2}' "$work/$receipt")
  scope_graph=$(awk '/^Cargo graph SHA256:/ {print $4}' "$work/$receipt")
  [[ "$scope_graph" =~ ^[0-9a-f]{64}$ ]]
  test "$scope_graph" = "$(<"$work/state/galaris-qualification-$target:$scope_snapshot.cargo-graph")"
  printf '%s\n' "$scope_graph"
}
initial_graph=$(scoped prepare-native scoped-initial)
initial_snapshot=$(awk '/^Source SHA256:/ {print $3}' "$work/scoped-initial")
printf 'fn main() { /* only source */ }\n' > "$root/back/native.rs"
test "$(scoped prepare-native scoped-code-edit)" = "$initial_graph"
test "$(awk '/^Source SHA256:/ {print $3}' "$work/scoped-code-edit")" != "$initial_snapshot"

printf 'locked dependencies 2\n' > "$root/back/Cargo.lock"
lock_graph=$(scoped prepare-native scoped-lock)
test "$lock_graph" != "$initial_graph"
printf 'member definition 2\n' > "$root/back/core/member/Cargo.toml"
manifest_graph=$(scoped prepare-native scoped-manifest)
test "$manifest_graph" != "$lock_graph"
printf '[net]\noffline = false\n' > "$root/back/core/member/.cargo/config"
config_graph=$(scoped prepare-native scoped-config)
test "$config_graph" != "$manifest_graph"
printf '[toolchain]\nchannel = "1.97.1"\n' > "$root/back/rust-toolchain.toml"
toolchain_graph=$(scoped prepare-native scoped-toolchain)
test "$toolchain_graph" != "$config_graph"
toolchain_snapshot=$(awk '/^Source SHA256:/ {print $3}' "$work/scoped-toolchain")
TEST_QUALIFICATION_CONTENT=MODIFIED BACKEND_QUALIFICATION_SNAPSHOT="$toolchain_snapshot" run prepare > "$work/scoped-stock"
! grep -qE 'Cargo build cache:|Cargo graph SHA256:' "$work/scoped-stock"
test "$(BACKEND_QUALIFICATION_SNAPSHOT="$initial_snapshot" scoped prepare scoped-frozen)" = "$initial_graph"

rm "$root/back/Cargo.lock"
if TEST_QUALIFICATION_CONTENT=MODIFIED BACKEND_QUALIFICATION_CARGO_CACHE=1 run prepare-native > "$work/scoped-incomplete" 2>&1; then
  printf 'A scoped cache build without a frozen Cargo.lock was accepted.\n' >&2
  exit 1
fi
grep -qF 'Could not fingerprint the frozen Cargo graph' "$work/scoped-incomplete"
test "$(wc -l < "$work/state/builds")" -eq 15

# Host compatibility is an input to packaging, even when no source byte changed.
# Reusing an archive must ignore a later version selection in the checkout.
TEST_QUALIFICATION_CONTENT=MODIFIED run prepare-native-http > "$work/version-previous"
previous_version_snapshot=$(awk '/^Source SHA256:/ {print $3}' "$work/version-previous")
TEST_QUALIFICATION_RESOLVED_VERSION=0.3.2 TEST_QUALIFICATION_EXPECTED_HOST_VERSION=0.3.2 \
  TEST_QUALIFICATION_CONTENT=MODIFIED run prepare-native-http > "$work/version-new"
new_version_snapshot=$(awk '/^Source SHA256:/ {print $3}' "$work/version-new")
test "$previous_version_snapshot" != "$new_version_snapshot"
grep -qFx 'Host build version: 0.3.2' "$work/version-new"
version_archive="$root/artifacts/backend-qualification/sources/$new_version_snapshot.tar"
test "$(tar -xOf "$version_archive" .galaris-qualification-host-version)" = '0.3.2'
TEST_QUALIFICATION_RESOLVED_VERSION=0.3.3 BACKEND_QUALIFICATION_SNAPSHOT="$new_version_snapshot" \
  run prepare-native-http > "$work/version-reused"
grep -qFx 'Host build version: 0.3.2' "$work/version-reused"
grep -qF 'Reused image:' "$work/version-reused"

# Previously archived source had no version metadata. Opening it does not
# silently give it the running checkout's version.
cp -- "$version_archive" "$work/legacy-source.tar"
chmod u+w "$work/legacy-source.tar"
tar --delete -f "$work/legacy-source.tar" .galaris-qualification-host-version
legacy_source=$(sha256sum "$work/legacy-source.tar" | cut -d ' ' -f1)
mv -- "$work/legacy-source.tar" "$root/artifacts/backend-qualification/sources/$legacy_source.tar"
TEST_QUALIFICATION_EXPECTED_HOST_VERSION= TEST_QUALIFICATION_CONTENT=MODIFIED \
  BACKEND_QUALIFICATION_SNAPSHOT="$legacy_source" run prepare-native-http > "$work/version-legacy"
! grep -qF 'Host build version:' "$work/version-legacy"

printf '9.9.9\n' > "$root/.galaris-qualification-host-version"
if run prepare-native-http > "$work/version-shadowed" 2>&1; then
  printf 'The checkout replaced reserved frozen version metadata.\n' >&2
  exit 1
fi
grep -qF 'Cannot freeze a reserved qualification path' "$work/version-shadowed"
printf 'PASS: byte-accurate frozen contexts, host version provenance, Python overlays, graph-scoped opt-in Cargo cache, reuse, concurrency, and secret exclusion\n'
