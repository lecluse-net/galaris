#!/usr/bin/env bash
# Exercise source selection with real disposable repositories and no Docker daemon.
set -Eeuo pipefail
repo=$(cd "$(dirname "$0")/.." && pwd)
sandbox=$(mktemp -d)
seed=$sandbox/seed
site=$sandbox/site
trap 'rm -rf -- "$sandbox"' EXIT
trap 'echo "Standalone update test failed at line $LINENO" >&2; tail -n 25 "$sandbox/output.log" >&2' ERR
export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null GIT_TERMINAL_PROMPT=0
export GIT_AUTHOR_NAME='Standalone test' GIT_AUTHOR_EMAIL=standalone@example.invalid
export GIT_COMMITTER_NAME="$GIT_AUTHOR_NAME" GIT_COMMITTER_EMAIL="$GIT_AUTHOR_EMAIL"
export STANDALONE_TRACE="$sandbox/docker.log"
export TEST_ONLINE_DOCKER="$repo/bin/test-online-docker.sh"
mkdir -p "$sandbox/tools" "$seed/bin"
cat > "$sandbox/tools/docker" <<'DOCKER'
#!/usr/bin/env bash
set -euo pipefail
printf '%s\n' "$*" >> "$STANDALONE_TRACE"
source "$TEST_ONLINE_DOCKER"
case " $* " in
    *" ps --all --quiet back "*)
        if [[ "$failure" != absent && "${TEST_PREVIOUS_SERVER:-}" != yes && -z "${TEST_PYTHON_SERVER:-}" ]]; then echo rust-container; fi ;;
    *" cp "*":/opt/galaris-version "*|*" cp "*":/etc/passwd "*)
        tar -c -C "$TMPDIR" "${2##*/}" ;;
    *"compose "*" stop ") if [[ "$failure" == stop ]]; then echo 'Synthetic stop failure' >&2; exit 35; fi ;;
    *" ps --all --quiet backend "*)
        if [[ -n "${TEST_PYTHON_SERVER:-}" ]]; then printf '%064d\n' 8; fi ;;
    *" ps --all --quiet ide "*) if [[ ${TEST_OLD_IDE:-no} != yes ]]; then echo ide-container; fi ;;
    *" ps -aq "*service=code-executor*) if [[ ${TEST_OLD_IDE:-no} == yes ]]; then echo old-ide-container; fi ;;
    *" ps --all --quiet ssh-executor "*)
        if [[ "$failure" == ssh_inventory ]]; then echo 'Synthetic SSH inventory failure' >&2; exit 34; fi
        if [[ ${TEST_EXTERNAL_SSH:-no} != yes ]]; then echo ssh-container; fi ;;
    *" inspect "*VolumesFrom*) if [[ ${TEST_LEGACY_CODE:-no} == yes ]]; then echo true; else echo false; fi ;;
    *" ps -aq "*service=ssh-executor*) if [[ ${TEST_EXTERNAL_SSH:-no} != yes ]]; then echo ssh-container; fi ;;
    *" inspect "*config_files*)
        if [[ "$failure" == release ]]; then echo "$PWD/compose.yaml,$PWD/compose.release.yaml"
        elif [[ "$failure" == unrelated ]]; then echo "/other/compose.yaml"
        elif [[ "$failure" == symlink ]]; then echo "$PWD/../linked/docker-compose.yaml"
        else echo "$PWD/compose.yaml"; fi ;;
    *" inspect "*Config.User*)
        if [[ "$failure" == identity ]]; then echo 0:0; else echo 102:103; fi ;;
    *" config --format json "*) echo '{}' ;;
    *" volume-overlay "*) cat >/dev/null; echo 'services: {}' ;;
    *" init-data-volume --runs-only "*) if [[ "$failure" == runs ]]; then exit 33; fi ;;
    *" storage-compose"*|*" validate-standalone-compose "*)
        cat >/dev/null
        if [[ "$failure" == target && "$*" == *validate-standalone-compose* ]]; then exit 31; fi
        echo '{}' ;;
    *" dbadmin synchronize "*) if [[ "$failure" == schema ]]; then exit 32; fi ;;
    *" documentation revision "*) printf '%064d\n' 1 ;;
    *" build "*|*" up "*)
        [[ " $* " == *" -f compose.yaml "* ]] || exit 42 ;;
esac
DOCKER
chmod +x "$sandbox/tools/docker"
export PATH="$sandbox/tools:$PATH"
git init -q --initial-branch=main "$seed"
cp "$repo/"{Makefile,compose.yaml} "$seed/"
cp "$repo/bin/"{update,upgrade-python,runtime,init-data-volume,update-journal,update-source}.sh "$repo/bin/redact-update-log.awk" "$seed/bin/"
printf '.env\n/artifacts/\ncompose.override.yaml\n' > "$seed/.gitignore"
cp "$repo/compose.ssh.yaml" "$seed/"
cp "$repo/bin/"{online-update,maintenance-json}.sh "$seed/bin/"
git -C "$seed" add .
git -C "$seed" commit -qm 'Standalone fixture'
git clone -q --single-branch "$seed" "$site"
printf 'APP_ENV=prod\nPOSTGRES_MODE=external\nWEBRTC_TURN_MODE=disabled\n' > "$site/.env"
printf '# Operator settings\n' > "$site/compose.override.yaml"
cp "$site/.env" "$sandbox/original.env"
cp "$site/compose.override.yaml" "$sandbox/original.override"
cat >> "$seed/Makefile" <<'MAKE'
.PHONY: selected-build
_update-backend: selected-build
selected-build:
	@echo refreshed > artifacts/selected-build
MAKE
git -C "$seed" commit -qam 'Use the selected revision for the build'
git -C "$seed" tag -a v1 -m 'Standalone fixture'
git -C "$seed" branch feature/native
git -C "$seed" branch v1 HEAD~1

run_update() {
    : > "$STANDALONE_TRACE"
    env -u APP_ENV -u VERSION -u RELEASE_DIR -u GIT_UPDATE -u MAKEOVERRIDES MAKEFLAGS= failure="${failure:-}" \
        make --no-print-directory -C "$site" "${target:-update}" "$@" > "$sandbox/output.log" 2>&1
}
refuse_selection() {
    local original
    original=$(git -C "$site" rev-parse HEAD)
    if run_update "$@"; then echo 'Unexpected source selection' >&2; exit 1; fi
    test "$original" = "$(git -C "$site" rev-parse HEAD)"
    if grep -Eq ' (build|run|stop|up|rm|start|exec) ' "$STANDALONE_TRACE"; then exit 1; fi
}
check_start() {
    grep -q 'compose.override.yaml .*build back frontend$' "$STANDALONE_TRACE"
    grep -q ' back dbadmin synchronize$' "$STANDALONE_TRACE"
    grep -q ' back init-data-volume --runs-only$' "$STANDALONE_TRACE"
    grep -q 'artifacts/online/compose.json up -d .*--wait ' "$STANDALONE_TRACE"
    grep -q 'back galaris-backend documentation refresh --expected-revision' "$STANDALONE_TRACE"
    if grep -Eq ' (run|build|exec) (.* )?backend( |$)' "$STANDALONE_TRACE"; then exit 1; fi
    cmp "$site/.env" "$sandbox/original.env"
    cmp "$site/compose.override.yaml" "$sandbox/original.override"
}
run_update VERSIONS
grep -qx 'v1' "$sandbox/output.log"
grep -qx 'feature/native' "$sandbox/output.log"
test ! -s "$STANDALONE_TRACE"
refuse_selection RELEASE_DIR=invalid VERSION=main
target=_update-backend refuse_selection RELEASE_DIR=invalid
for failure in release absent identity unrelated; do
    refuse_selection GIT_UPDATE=0
done
failure=''
test ! -f "$site/.git/FETCH_HEAD"
mkdir "$site/artifacts/.dbadmin-pending"
refuse_selection VERSION=main
test ! -s "$STANDALONE_TRACE"
rmdir "$site/artifacts/.dbadmin-pending"
printf 'uncommitted\n' > "$site/preserve.txt"
refuse_selection VERSION=main
rm "$site/preserve.txt"
refuse_selection VERSION=missing
run_update VERSION=v1
test -f "$site/artifacts/selected-build"
test "$(git -C "$site" rev-parse HEAD)" = "$(git -C "$seed" rev-parse 'refs/tags/v1^{commit}')"
if git -C "$site" symbolic-ref -q HEAD; then exit 1; fi
check_start
target=_update-backend run_update VERSION=feature/native
test "$(git -C "$site" symbolic-ref --short HEAD)" = feature/native
check_start
ln -s "$site" "$sandbox/linked"
failure=symlink run_update GIT_UPDATE=0 VERSION=missing
check_start
target=_update-backend run_update
check_start
if grep -Eq ' (build ssh-executor|rm --force (ide|ssh-executor))$' "$STANDALONE_TRACE"; then exit 1; fi
TEST_OLD_IDE=yes run_update GIT_UPDATE=0
check_start
grep -q ' build ide$' "$STANDALONE_TRACE"
grep -q '^stop old-ide-container$' "$STANDALONE_TRACE"
grep -q '^rm old-ide-container$' "$STANDALONE_TRACE"
TEST_LEGACY_CODE=yes run_update GIT_UPDATE=0 SSH_EXECUTOR_ENABLED=false
check_start
if grep -q 'compose.ssh.yaml' "$STANDALONE_TRACE"; then exit 1; fi
grep -q ' rm --force ide$' "$STANDALONE_TRACE"
grep -q '^rm ssh-container$' "$STANDALONE_TRACE"
if grep -q ' build ssh-executor$' "$STANDALONE_TRACE"; then exit 1; fi
TEST_EXTERNAL_SSH=yes run_update GIT_UPDATE=0 SSH_EXECUTOR_ENABLED=false
if grep -q ' rm --force ide$' "$STANDALONE_TRACE"; then exit 1; fi
TEST_EXTERNAL_SSH=yes run_update GIT_UPDATE=0
check_start
grep -q ' build ssh-executor$' "$STANDALONE_TRACE"
if grep -q ' rm --force ide$' "$STANDALONE_TRACE"; then exit 1; fi
if grep -q '^rm ssh-container$' "$STANDALONE_TRACE"; then exit 1; fi
if failure=ssh_inventory run_update GIT_UPDATE=0; then echo 'SSH inventory failure ignored' >&2; exit 1; fi
grep -q 'stage=build .*exit_code=34 command=ssh-build' "$site"/artifacts/updates/*.log
if grep -Eq ' (stop|rm|up) ' "$STANDALONE_TRACE"; then exit 1; fi
printf '0.3.1\n' > "$sandbox/galaris-version"
printf 'app:x:102:103::/app:/bin/sh\n' > "$sandbox/passwd"
export TMPDIR="$sandbox"
TEST_PYTHON_SERVER=yes TEST_APPLICATION_STATE=running refuse_selection GIT_UPDATE=0 </dev/null
grep -q 'No services were stopped' "$sandbox/output.log"
grep -q 'make stop' "$sandbox/output.log"
git -C "$seed" commit --allow-empty -qm 'Select new sources before asking for downtime'
if TEST_PYTHON_SERVER=yes TEST_APPLICATION_STATE=running TEST_FRONTEND_STATE=running run_update VERSION=main <<< 'n'; then exit 1; fi
test "$(git -C "$site" rev-parse HEAD)" = "$(git -C "$seed" rev-parse HEAD)"
grep -q 'Run make update from this directory' "$sandbox/output.log"
if grep -Eq '^stop | (stop|build|up|rm|start|exec)( |$)' "$STANDALONE_TRACE"; then exit 1; fi
grep -q 'backend=running, frontend=running' "$sandbox/output.log"
grep -q 'make stop' "$sandbox/output.log"
if grep -q 'jq: error' "$sandbox/output.log"; then exit 1; fi
TEST_PYTHON_SERVER=yes TEST_FRONTEND_STATE=running refuse_selection GIT_UPDATE=0 <<< ''
grep -q 'frontend=running' "$sandbox/output.log"
grep -q 'make stop' "$sandbox/output.log"
TEST_PYTHON_SERVER=active-worker refuse_selection GIT_UPDATE=0 <<< 'no'
grep -q 'code-executor=running' "$sandbox/output.log"
grep -q 'make stop' "$sandbox/output.log"
for failure in stop success; do
    # This fixture ends at the missing Python storage layout after the build.
    if TEST_PYTHON_SERVER=active-worker TEST_APPLICATION_STATE=running TEST_FRONTEND_STATE=running run_update <<< 'oui'; then exit 1; fi
    grep -q '^stop 0*8 0*6$' "$STANDALONE_TRACE"
    grep -q '^compose .* stop$' "$STANDALONE_TRACE"
    if [[ "$failure" == stop ]]; then
        grep -q 'Synthetic stop failure' "$sandbox/output.log"
        if grep -q ' build$' "$STANDALONE_TRACE"; then exit 1; fi
    else
        awk '/ stop$/ { stopped=NR } / build$/ { built=NR } END { exit !(stopped && built > stopped) }' "$STANDALONE_TRACE"
        grep -q 'stage=python-installation' "$sandbox/output.log"
    fi
done
failure=''
for layout in missing-front duplicate mixed; do
    TEST_PYTHON_SERVER=$layout refuse_selection GIT_UPDATE=0
    grep -Eq 'Mixed server installations|Expected one stopped Python backend and frontend' "$sandbox/output.log"
done
mkdir -p "$site/artifacts/.dbadmin-pending/python-interrupted"
refuse_selection GIT_UPDATE=0
grep -q "Invalid Python transition checkpoint" "$sandbox/output.log"
rmdir "$site/artifacts/.dbadmin-pending/"{python-interrupted,}
TEST_PREVIOUS_SERVER=yes TEST_APPLICATION_STATE=running refuse_selection GIT_UPDATE=0
TEST_PREVIOUS_SERVER=yes run_update GIT_UPDATE=0
check_start
awk '/ back dbadmin synchronize$/ { sync_at=NR }
     /^rm 0+9$/ { removed=NR }
     / up -d / { started=NR }
     END { exit !(sync_at && removed > sync_at && started > removed) }' "$STANDALONE_TRACE"
if failure=target run_update GIT_UPDATE=0; then echo 'Mismatched target accepted' >&2; exit 1; fi
if grep -Eq ' (stop|rm|up) ' "$STANDALONE_TRACE"; then exit 1; fi
if failure=runs run_update GIT_UPDATE=0; then echo 'Run storage failure ignored' >&2; exit 1; fi
if grep -Eq ' (stop|rm|up) ' "$STANDALONE_TRACE"; then exit 1; fi
grep -q 'stage=data-volume .*exit_code=33 command=initialize-run-storage' "$site"/artifacts/updates/*.log
if TEST_PREVIOUS_SERVER=yes failure=schema run_update GIT_UPDATE=0; then echo 'Schema failure ignored' >&2; exit 1; fi
if grep -q '^rm ' "$STANDALONE_TRACE"; then exit 1; fi
test -d "$site/artifacts/.dbadmin-pending"
if grep -Eq ' (up|rm) ' "$STANDALONE_TRACE"; then exit 1; fi
grep -q 'stage=rust-schema .*exit_code=32' "$site"/artifacts/updates/*.log
echo 'PASS: standalone source selection, deployment protection, target rejection and interrupted convergence'
