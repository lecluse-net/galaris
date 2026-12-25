#!/usr/bin/env bash
# Real Make recipes and maintenance scripts, with Docker replaced at the CLI.
set -Eeuo pipefail
repo=$(cd "$(dirname "$0")/.." && pwd)
sandbox=$(mktemp -d)
trap 'rm -rf -- "$sandbox"' EXIT
trap 'echo "Standalone installation test failed at line $LINENO" >&2; tail -n 25 "$sandbox/output.log" >&2' ERR
mkdir "$sandbox/tools"
export TRACE="$sandbox/docker.log" PATH="$sandbox/tools:$PATH"
export TEST_ONLINE_DOCKER="$repo/bin/test-online-docker.sh"
cat >"$sandbox/tools/docker" <<'DOCKER'
#!/usr/bin/env bash
set -euo pipefail
printf '%s\n' "${*//$'\n'/ }" >>"$TRACE"
source "$TEST_ONLINE_DOCKER"
case " $* " in
    *" container ls "*) if [[ "$failure" == installed ]]; then echo previous; fi ;;
    *" volume ls --format "*) if [[ "$failure" == volume ]]; then echo existing; fi ;;
    *" network ls --format "*) if [[ "$failure" == network ]]; then echo test-net; fi ;;
    *" image inspect "*)
        service=${!#}
        printf 'sha256:%064d test/%s\n' 1 "${service#test-}" ;;
    *" config --format json "*) echo '{}' ;;
    *" dbadmin fresh-layout "*)
        cat >/dev/null
        printf 'volumes existing\nnetworks test-net\ndatabase %s\nidentity 102:103\n' "$mode"
        if [[ "$failure" == bind ]]; then echo "bind $PWD/data"; fi ;;
    *"target=/probe,"*) exit 12 ;;
    *" dbadmin volume-overlay "*) cat >/dev/null; echo 'services: {}' ;;
    *" dbadmin init-data-volume "*) if [[ "$failure" == storage ]]; then exit 36; fi ;;
    *" storage-compose"*) cat >/dev/null; echo '{"services":{"back":{"user":"102:103"}}}' ;;
    *" validate-standalone-compose "*)
        cat >/dev/null
        if [[ "$failure" == target ]]; then exit 13; fi ;;
    *" dbadmin empty-database "*)
        if [[ "${!#}" == --compose ]]; then cat >/dev/null; fi
        if [[ "$failure" == database ]]; then exit 14; fi ;;
    *" dbadmin synchronize "*)
        if [[ "$failure" == schema ]]; then echo 'synthetic schema failure' >&2; exit 31; fi ;;
    *" browser-secrets "|*" code-secrets ")
        if [[ "$failure" == "${!#}" ]]; then exit 32; fi ;;
    *" dbadmin verify-internal-secrets "*)
        if [[ "$failure" == secrets ]]; then exit 33; fi ;;
    *" up "*)
        [[ " $* " == *" compose.rust-only.yaml "* || " $* " == *" --no-deps "*" postgres " ]] || exit 34 ;;
    *"frontend wget "*)
        if [[ "$failure" == proxy ]]; then exit 35; fi ;;
    *" documentation revision "*) printf '%064d\n' 1 ;;
esac
DOCKER
chmod +x "$sandbox/tools/docker"
prepare() {
    site=$(mktemp -d "$sandbox/fixture.XXXXXX")
    mkdir -p "$site/bin" "$site/data/search"
    cp "$repo/Makefile" "$site/"
    cp "$repo/bin/"{online-update,maintenance-json}.sh "$site/bin/"
    cp "$repo/bin/"{start-rust-only,init-rust-*,update-journal,init-data-volume,finalize-internal-secrets}.sh "$repo/bin/redact-update-log.awk" "$site/bin/"
    touch "$site/data/search/settings.yml" "$site/data/search/limiter.toml" "$site/compose.override.yaml"
    printf 'APP_NAME=test\nAPP_ENV=prod\nPOSTGRES_MODE=%s\nWEBRTC_TURN_MODE=disabled\n' "$mode" >"$site/.env"
}
run_init() {
    : > "$TRACE"
    env -u APP_ENV -u APP_NAME -u VERSION -u RELEASE_DIR -u MAKEOVERRIDES MAKEFLAGS= TEST_APPLICATION_STATE=missing failure="$1" mode="$mode" \
        make --no-print-directory -C "$site" update >"$sandbox/output.log" 2>&1
}
refuse() {
    if run_init "$1"; then echo "Unexpected initial deployment: $1" >&2; exit 1; fi
    if grep -Eq 'compose.rust-only.yaml up ' "$TRACE"; then exit 1; fi
}
mode=external
for failure in installed network volume bind target database; do
    prepare
    refuse "$failure"
    test ! -e "$site/artifacts/.dbadmin-pending"
    test ! -e "$site/artifacts/updates/compose.storage.standalone.json"
    if grep -Eq 'compose .* (run|up) ' "$TRACE"; then exit 1; fi
done
mode=embedded
for failure in database storage browser-secrets code-secrets schema secrets; do
    prepare
    refuse "$failure"
    test -d "$site/artifacts/.dbadmin-pending"
    grep -q 'status=failed' "$site"/artifacts/updates/*.log
    refuse none
    if grep -Eq " (build|pull|run|up|dbadmin) " "$TRACE"; then exit 1; fi
done
prepare
if run_init proxy; then echo 'Proxy failure ignored' >&2; exit 1; fi
grep -q ' logs --no-color ' "$TRACE"
for mode in embedded external; do
    prepare
    run_init none
    test ! -e "$site/artifacts/.dbadmin-pending"
    test -s "$site/artifacts/updates/compose.storage.standalone.json"
    if [[ "$mode" == embedded ]]; then
        grep -q ' up -d .* postgres$' "$TRACE"
    else
        if grep -q ' up -d .* postgres$' "$TRACE"; then exit 1; fi
        grep -q 'dbadmin empty-database --compose$' "$TRACE"
    fi
    grep -q -- '--profile provision -f compose.rust-only.yaml build --pull$' "$TRACE"
    test -s "$site/artifacts/online/compose.json"
    grep -q 'compose.online.yaml .*compose.rust-only.yaml up -d' "$TRACE"
    grep -q ' nginx -s reload ' "$TRACE"
    grep -q ' compose.rust-only.yaml pull --ignore-buildable$' "$TRACE"
    grep -q ' run --rm --no-deps .* browser-secrets$' "$TRACE"
    grep -q ' run --rm --no-deps .* code-secrets$' "$TRACE"
    grep -q ' --user 0:0 back dbadmin init-data-volume$' "$TRACE"
    if grep -E '(^compose .* (run|up|exec) .* backend( |$)|--entrypoint python|^image inspect .* test-backend$)' "$TRACE"; then exit 1; fi
    awk '
      / dbadmin synchronize$/ { schema=NR }
      / dbadmin verify-internal-secrets$/ { secrets=NR }
      /compose.rust-only.yaml up -d/ { start=NR }
      /frontend wget .*api\/health\/ready/ { ready=NR }
      /documentation refresh --expected-revision/ { docs=NR }
      END { exit !(schema && schema < secrets && secrets < start && start < ready && ready < docs) }
    ' "$TRACE"
    refuse none
    if grep -Eq " (build|pull|run|up|dbadmin) " "$TRACE"; then exit 1; fi
done
echo 'PASS: fresh standalone installation, empty databases, storage and credential checks, failure fencing and readiness'
