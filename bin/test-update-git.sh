#!/usr/bin/env bash
# Real disposable Git repositories; only the Docker process is replaced.
set -Eeuo pipefail
repo_dir=$(cd "$(dirname "$0")/.." && pwd)
case_dir=$(mktemp -d)
trap 'rm -rf "$case_dir"' EXIT
trap 'echo "Git update test failed at line $LINENO" >&2; tail -n 15 "$case_dir/output.log" >&2' ERR
export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null
export GIT_AUTHOR_NAME='Update test' GIT_AUTHOR_EMAIL=update@example.invalid
export GIT_COMMITTER_NAME="$GIT_AUTHOR_NAME" GIT_COMMITTER_EMAIL="$GIT_AUTHOR_EMAIL"
export GIT_TERMINAL_PROMPT=0
export GIT_UPDATE_TEST_LOG="$case_dir/docker.log"
export GIT_UPDATE_TEST_MARKER="$case_dir/refreshed"
export TEST_ONLINE_DOCKER="$repo_dir/bin/test-online-docker.sh"
mkdir -p "$case_dir/tools" "$case_dir/seed/bin"
cat > "$case_dir/tools/docker" <<'SH'
#!/usr/bin/env bash
printf '%s\n' "$*" >> "$GIT_UPDATE_TEST_LOG"
source "$TEST_ONLINE_DOCKER"
if [[ " $* " == *" --output /output "* ]]; then
    for arg in "$@"; do
        if [[ "$arg" == type=bind,src=*,dst=/output ]]; then output=${arg#type=bind,src=}; output=${output%,dst=/output}; fi
    done
    if [[ "$*" == *project_context.py* ]]; then name=project-map; else name=navigation; fi
    for locale in fr en; do
        mkdir -p "$output/docs/$locale/architecture/generated"
        for extension in json md; do printf 'synthetic output\n' > "$output/docs/$locale/architecture/generated/$name.$extension"; done
    done
fi
case " $* " in
    *" documentation revision "*|*" corpus revision "*) printf '%064d\n' 1 ;;
    *" ps --all --quiet back "*) echo rust-container ;;
    *" ps --all --quiet frontend "*) echo container-frontend ;;
    *" ps --all --quiet backend "*) ;;
    *" inspect "*project.working_dir*) echo "$PWD|False|rust-only-v1" ;;
    *" inspect "*State.Status*) echo 'running|0|false|healthy|False|rust-only-v1' ;;
    *" inspect "*.Mounts*) printf '/data/%s\n' chat files memory skills service-catalog runs thumbnails plugins/catalog ;;
    *" inspect "*io.galaris.deployment*) echo rust-only-v1 ;;
    *" inspect "*config_files*) echo "$PWD/compose.yaml,$PWD/compose.rust-only.yaml" ;;
    *" inspect "*Config.User*) echo 102:103 ;;
    *" config --format json "*) echo '{}' ;;
    *" dbadmin volume-overlay "*) cat >/dev/null; echo 'services: {}' ;;
    *" storage-compose-standalone "*|*" validate-standalone-compose "*) cat >/dev/null; echo '{}' ;;
    *validate_backend_environment*) cat >/dev/null ;;
    *"id -u app"*) echo '102:103' ;;
    *" back storage-compose 102:103 "*) cat >/dev/null; echo '{"services":{"back":{"user":"102:103"}}}' ;;
    *" config --services "*) printf '%s\n' back frontend ;;
    *" ps -q "*) echo "container-${@: -1}" ;;
    *" inspect --format "*) echo sha256:synthetic ;;
esac
SH
chmod +x "$case_dir/tools/docker"
export PATH="$case_dir/tools:$PATH"
git init --quiet --bare --initial-branch=main "$case_dir/origin.git"
git init --quiet --initial-branch=main "$case_dir/seed"
cp "$repo_dir/"{Makefile,compose.yaml,compose.tools.yaml,compose.rust-only.yaml} "$case_dir/seed/"
cp "$repo_dir/bin/"{update-source,update-journal,start,start-rust-only,init-rust-runtime,init-data-volume,refresh-documentation,documentation}.sh "$case_dir/seed/bin/"
cp "$repo_dir/bin/redact-update-log.awk" "$case_dir/seed/bin/"
cp "$repo_dir/bin/"{online-update,maintenance-json}.sh "$case_dir/seed/bin/"
cp "$repo_dir/compose.online.yaml" "$case_dir/seed/"
cp -R "$repo_dir/tooling" "$case_dir/seed/tooling"
for script in update-secrets init-search-config finalize-internal-secrets update-release; do
    printf '#!/usr/bin/env bash\nexit 0\n' > "$case_dir/seed/bin/$script.sh"
done
printf '.env\ncompose.override.yaml\n/artifacts/\n' > "$case_dir/seed/.gitignore"
for locale in fr en; do
    mkdir -p "$case_dir/seed/docs/$locale/architecture/generated"
    for name in project-map navigation; do
        for extension in json md; do printf 'synthetic output\n' > "$case_dir/seed/docs/$locale/architecture/generated/$name.$extension"; done
    done
done
printf 'initial\n' > "$case_dir/seed/version.txt"
git -C "$case_dir/seed" add .
git -C "$case_dir/seed" commit --quiet -m 'Initial test fixture'
git -C "$case_dir/seed" tag -a desktop-0.4.0 -m 'Desktop test release'
git -C "$case_dir/seed" remote add origin "$case_dir/origin.git"
git -C "$case_dir/seed" push --quiet -u origin main
git -C "$case_dir/seed" push --quiet origin refs/tags/desktop-0.4.0
git clone --quiet "$case_dir/origin.git" "$case_dir/install"
install_dir="$case_dir/install"
printf 'APP_ENV=dev\nPOSTGRES_MODE=external\nWEBRTC_TURN_MODE=disabled\n' > "$install_dir/.env"
printf '# custom ports\n' > "$install_dir/compose.override.yaml"
cp "$install_dir/.env" "$case_dir/env.before"
cp "$install_dir/compose.override.yaml" "$case_dir/override.before"

run_target() {
    : > "$GIT_UPDATE_TEST_LOG"
    env -u APP_ENV -u VERSION -u RELEASE_DIR -u GIT_UPDATE -u MAKEOVERRIDES MAKEFLAGS= \
        make --no-print-directory -C "$install_dir" "$@" > "$case_dir/output.log" 2>&1
}
run_update() {
    run_target update "$@"
}
check_standalone_build() {
    grep -q 'compose.rust-only.yaml build back frontend$' "$GIT_UPDATE_TEST_LOG"
    grep -q 'compose.rust-only.yaml up -d .*--wait ' "$GIT_UPDATE_TEST_LOG"
    if grep -Eq ' (build|run|exec) (.* )?backend( |$)' "$GIT_UPDATE_TEST_LOG"; then exit 1; fi
}
expect_failure() {
    local before
    before=$(git -C "$install_dir" rev-parse HEAD)
    if run_update "$@"; then
        echo 'Unexpected successful update' >&2
        exit 1
    fi
    test "$before" = "$(git -C "$install_dir" rev-parse HEAD)"
    # Installed-project verification may only read Compose and container metadata.
    if grep -Ev '^(compose .* (config --quiet|ps --all --quiet (back|backend))|inspect --format .* rust-container)$' "$GIT_UPDATE_TEST_LOG"; then
        echo 'Unexpected deployment command on failed source selection' >&2
        exit 1
    fi
}

# Only an explicit version advances HEAD and reloads the fetched Makefile.
printf 'updated\n' > "$case_dir/seed/version.txt"
cat >> "$case_dir/seed/Makefile" <<'MAKE'

.PHONY: fetched-version
_update-backend: fetched-version
fetched-version:
	@echo refreshed > "$$GIT_UPDATE_TEST_MARKER"
MAKE
git -C "$case_dir/seed" add .
git -C "$case_dir/seed" commit --quiet -m 'Updated test fixture'
git -C "$case_dir/seed" tag -a v1 -m 'Annotated test release'
git -C "$case_dir/seed" tag v2
git -C "$case_dir/seed" tag v10
git -C "$case_dir/seed" branch v1 HEAD~1
git -C "$case_dir/seed" branch feature/demo
git -C "$case_dir/seed" branch dev
git -C "$case_dir/seed" push --quiet origin main refs/heads/v1 feature/demo dev --tags

# Listing queries remote refs, even before installation and with local edits.
# It must not fetch, checkout, deploy, or change the worktree/index.
before=$(git -C "$install_dir" rev-parse HEAD)
git -C "$install_dir" show-ref > "$case_dir/refs.before"
printf 'local edit\n' >> "$install_dir/version.txt"
git -C "$install_dir" add version.txt
printf 'untracked\n' > "$install_dir/untracked.txt"
git -C "$install_dir" status --porcelain > "$case_dir/status.before"
mv "$install_dir/.env" "$case_dir/env.saved"
run_update VERSIONS
cat > "$case_dir/versions.expected" <<'OUTPUT'
Tags:
v10
v2
v1

Branches:
dev
feature/demo
main
v1

Select a target with: make update VERSION=<tag-or-branch>
OUTPUT
cmp "$case_dir/versions.expected" "$case_dir/output.log"
test "$before" = "$(git -C "$install_dir" rev-parse HEAD)"
git -C "$install_dir" show-ref > "$case_dir/refs.after"
git -C "$install_dir" status --porcelain > "$case_dir/status.after"
cmp "$case_dir/refs.before" "$case_dir/refs.after"
cmp "$case_dir/status.before" "$case_dir/status.after"
test "$(cat "$install_dir/version.txt")" = $'initial\nlocal edit'
test "$(cat "$install_dir/untracked.txt")" = untracked
test ! -f "$install_dir/.git/FETCH_HEAD"
test ! -f "$GIT_UPDATE_TEST_MARKER"
test ! -s "$GIT_UPDATE_TEST_LOG"
test "$(git -C "$install_dir" describe --tags --exact-match)" = desktop-0.4.0
make --no-print-directory -C "$install_dir" --eval='print-build-version: ; @echo $(GALARIS_BUILD_VERSION)' print-build-version > "$case_dir/build-version"
test "$(cat "$case_dir/build-version")" = main
expect_failure VERSIONS VERSION=v1
expect_failure VERSIONS RELEASE_DIR=/unused-release
# The current branch's configured remote takes precedence over origin.
git -C "$install_dir" remote rename origin upstream
run_update VERSIONS
cmp "$case_dir/versions.expected" "$case_dir/output.log"
git -C "$install_dir" remote rename upstream origin
git -C "$install_dir" restore --staged --worktree version.txt
rm "$install_dir/untracked.txt"
mv "$case_dir/env.saved" "$install_dir/.env"

if (cd "$install_dir" && VERSION=main bash bin/update-source.sh) > "$case_dir/output.log" 2>&1; then exit 1; fi
test ! -s "$GIT_UPDATE_TEST_LOG"

run_update
check_standalone_build
test "$(cat "$install_dir/version.txt")" = initial
test ! -f "$GIT_UPDATE_TEST_MARKER"
test ! -f "$install_dir/.git/FETCH_HEAD"
run_update VERSION=main
test "$(cat "$install_dir/version.txt")" = updated
test -f "$GIT_UPDATE_TEST_MARKER"
check_standalone_build
cmp "$case_dir/env.before" "$install_dir/.env"
cmp "$case_dir/override.before" "$install_dir/compose.override.yaml"

# Exact tag wins over a branch of the same name; plain updates keep detached HEAD.
run_update VERSION=v1
test "$(git -C "$install_dir" rev-parse HEAD)" = "$(git -C "$case_dir/seed" rev-parse 'refs/tags/v1^{commit}')"
if git -C "$install_dir" symbolic-ref --quiet HEAD; then exit 1; fi
run_update
if git -C "$install_dir" symbolic-ref --quiet HEAD; then exit 1; fi
run_update VERSION=feature/demo
test "$(git -C "$install_dir" branch --show-current)" = feature/demo
test "$(git -C "$install_dir" rev-parse --abbrev-ref '@{upstream}')" = origin/feature/demo
run_update VERSION=main
expect_failure VERSION=missing
grep -q 'No tag or remote branch' "$case_dir/output.log"
git -C "$case_dir/seed" checkout --quiet -b legacy-source main
printf 'services:\n  backend:\n    command: old-fixture\n' > "$case_dir/seed/compose.yaml"
git -C "$case_dir/seed" commit --quiet -am 'Historical source without Rust DbAdmin'
git -C "$case_dir/seed" push --quiet origin legacy-source
git -C "$case_dir/seed" checkout --quiet main
expect_failure VERSION=legacy-source
grep -q 'predates Rust-only database upgrades' "$case_dir/output.log"
expect_failure VERSION='main~1'
expect_failure VERSION=--help
expect_failure 'VERSION=missing;touch injected'
test ! -e "$install_dir/injected"
expect_failure VERSION=v1 RELEASE_DIR=/unused-release

# Git selection is independent of application mode. Exercise conventional and
# arbitrary branch names, tags and a subsequent plain update on detached HEAD.
for app_mode in prod pp test demo custom DEV ''; do
    for selected_ref in dev main feature/demo v1; do
        run_update APP_ENV="$app_mode" VERSION="$selected_ref"
        if [[ "$selected_ref" == v1 ]]; then
            expected=$(git -C "$case_dir/seed" rev-parse 'refs/tags/v1^{commit}')
            if git -C "$install_dir" symbolic-ref --quiet HEAD; then exit 1; fi
        else
            expected=$(git -C "$case_dir/seed" rev-parse "refs/heads/$selected_ref")
            test "$(git -C "$install_dir" branch --show-current)" = "$selected_ref"
        fi
        test "$(git -C "$install_dir" rev-parse HEAD)" = "$expected"
        run_update APP_ENV="$app_mode"
        test "$(git -C "$install_dir" rev-parse HEAD)" = "$expected"
        check_standalone_build
        if grep -q 'compose.dev.yaml' "$GIT_UPDATE_TEST_LOG"; then exit 1; fi
        cmp "$case_dir/env.before" "$install_dir/.env"
        cmp "$case_dir/override.before" "$install_dir/compose.override.yaml"
    done
done
run_update VERSION=main

# An ignored operator file must never be replaced by a versioned incoming file.
git -C "$case_dir/seed" checkout --quiet -b config-clash feature/demo
printf 'incoming configuration\n' > "$case_dir/seed/.env"
git -C "$case_dir/seed" add --force .env
git -C "$case_dir/seed" commit --quiet -m 'Conflicting test configuration'
git -C "$case_dir/seed" push --quiet origin config-clash
git -C "$case_dir/seed" checkout --quiet main
expect_failure VERSION=config-clash
cmp "$case_dir/env.before" "$install_dir/.env"
git -C "$install_dir" checkout --quiet -b config-clash feature/demo
git -C "$install_dir" branch --set-upstream-to=origin/config-clash >/dev/null
expect_failure VERSION=config-clash
cmp "$case_dir/env.before" "$install_dir/.env"
git -C "$install_dir" checkout --quiet main

# Dirty, staged and untracked source files must survive an unsuccessful update.
printf 'local edit\n' >> "$install_dir/version.txt"
expect_failure VERSION=v1
grep -q 'local edit' "$install_dir/version.txt"
# Local updates and ordinary starts never fetch or switch sources.
run_update
check_standalone_build
env -u APP_ENV -u VERSION -u RELEASE_DIR -u GIT_UPDATE -u MAKEOVERRIDES MAKEFLAGS= \
    make --no-print-directory -C "$install_dir" start > "$case_dir/output.log" 2>&1
grep -q 'local edit' "$install_dir/version.txt"
git -C "$install_dir" add version.txt
run_update
expect_failure VERSION=v1
git -C "$install_dir" restore --staged --worktree version.txt
touch "$install_dir/untracked.txt"
run_update
expect_failure VERSION=v1
test -f "$install_dir/untracked.txt"
rm "$install_dir/untracked.txt"
git -C "$install_dir" branch --unset-upstream
run_update
run_update VERSION=main
test "$(git -C "$install_dir" rev-parse --abbrev-ref '@{upstream}')" = origin/main

# Failed resolution/fetch and divergent branches must not change containers.
git -C "$install_dir" remote set-url origin "$case_dir/absent.git"
expect_failure VERSIONS
grep -q 'Cannot list versions' "$case_dir/output.log"
run_update
expect_failure VERSION=v1
git -C "$install_dir" remote set-url origin "$case_dir/origin.git"
printf 'local commit\n' > "$install_dir/local.txt"
git -C "$install_dir" add local.txt
git -C "$install_dir" commit --quiet -m 'Local test change'
printf 'remote commit\n' > "$case_dir/seed/remote.txt"
git -C "$case_dir/seed" add remote.txt
git -C "$case_dir/seed" commit --quiet -m 'Remote test change'
git -C "$case_dir/seed" push --quiet origin main
run_update
expect_failure VERSION=main
run_update VERSION=feature/demo
expect_failure VERSION=main

# A single-branch clone can select and subsequently follow another branch.
git clone --quiet --single-branch --branch main "$case_dir/origin.git" "$case_dir/single-branch"
install_dir="$case_dir/single-branch"
cp "$case_dir/env.before" "$install_dir/.env"
run_update VERSIONS
grep -qx 'feature/demo' "$case_dir/output.log"
run_update VERSION=feature/demo
test "$(git -C "$install_dir" rev-parse --abbrev-ref '@{upstream}')" = origin/feature/demo
run_update

# A Git worktree uses a .git file; the same reference resolution must work there.
git -C "$case_dir/seed" worktree add --quiet --detach "$case_dir/worktree" refs/tags/v1
test -f "$case_dir/worktree/.git"
install_dir="$case_dir/worktree"
cp "$case_dir/env.before" "$install_dir/.env"
run_update VERSION=v1
check_standalone_build

# Without local .git metadata, ordinary updates keep their previous behavior.
install_dir="$case_dir/archive"
mkdir -p "$install_dir"
git -C "$case_dir/seed" archive HEAD | tar -x -C "$install_dir"
cp "$case_dir/env.before" "$install_dir/.env"
run_update
check_standalone_build
if run_update VERSION=v1; then exit 1; fi
grep -q 'VERSION requires a Git checkout' "$case_dir/output.log"
test ! -s "$GIT_UPDATE_TEST_LOG"
if run_update VERSIONS; then exit 1; fi
grep -q 'VERSIONS requires a Git checkout' "$case_dir/output.log"
test ! -s "$GIT_UPDATE_TEST_LOG"
mkdir "$install_dir/.git"
run_update
if run_update VERSION=v1; then exit 1; fi
grep -q 'Invalid .git metadata' "$case_dir/output.log"
test ! -s "$GIT_UPDATE_TEST_LOG"
echo 'PASS: Git update, tag/branch selection, worktrees, local changes and failure isolation'
