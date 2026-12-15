#!/usr/bin/env bash
# Keep the operation parsed in memory even when checkout replaces this script.
set -euo pipefail

fail() {
    echo "❌ $*" >&2
    exit 1
}

require_update_target() {
    # This updater must not hand the installed database to a historical
    # checkout whose backend entrypoint can start the Python/Atlas updater.
    if ! git grep -Eq 'io\.galaris\.deployment: rust-only-v[0-9]+' "$1" -- compose.yaml; then
        fail 'This reference predates Rust-only database upgrades. Restore the matching offline backup before starting an older release separately.'
    fi
    # A revision supporting only the companion must never implicitly restore
    # coexistence on the recursive Make invocation after checkout.
    local file
    for file in Makefile compose.rust-only.yaml bin/start-rust-only.sh bin/init-rust-runtime.sh bin/update-journal.sh bin/redact-update-log.awk compose.online.yaml bin/online-update.sh; do
        [[ "$(git ls-tree "$1" -- "$file")" == 100* ]] || fail "Standalone update requires $file in the selected reference."
    done
    if ! git grep -Eq '^_update-backend:' "$1" -- Makefile ||
       ! git grep -Eq '^[[:space:]]+backend:[[:space:]]+!reset[[:space:]]+null' "$1" -- compose.rust-only.yaml ||
       ! git grep -Eq 'io\.galaris\.deployment: rust-only-v1' "$1" -- compose.rust-only.yaml; then
        fail 'The selected reference cannot update an installation without the Python API.'
    fi
}

source_git() {
    update_journal_command "git-$1" git "$@"
}

main() {
    local version=${VERSION:-} branch remote target local_ref changes fetch_specs spec refs
    local tracked=false
    if [[ "${1:-}" == --list ]]; then
        [[ -e .git ]] || fail 'VERSIONS requires a Git checkout in this installation.'
        git rev-parse --git-dir >/dev/null || fail 'Invalid .git metadata.'
        branch=$(git symbolic-ref --quiet --short HEAD) || branch=''
        remote=$(git config --get "branch.$branch.remote") || remote=origin
        [[ "$remote" != . ]] || remote=origin
        git remote get-url "$remote" >/dev/null || fail 'No usable Git remote configured.'
        # Query the server without fetching objects or changing local refs/files.
        # --refs suppresses peeled entries for annotated tags.
        refs=$(git ls-remote --refs "$remote" 'refs/tags/*' 'refs/heads/*') || \
            fail 'Cannot list versions from the Git remote.'
        printf 'Tags:\n'
        printf '%s\n' "$refs" | awk '$2 ~ /^refs\/tags\// && $2 !~ /^refs\/tags\/desktop-/ {print substr($2, 11)}' | LC_ALL=C sort -Vr
        printf '\nBranches:\n'
        printf '%s\n' "$refs" | awk '$2 ~ /^refs\/heads\// {print substr($2, 12)}' | LC_ALL=C sort
        printf '\nSelect a target with: make update VERSION=<tag-or-branch>\n'
        return
    fi
    [[ -n "$version" ]] || return 0
    [[ "${1:-}" == --rust-only ]] || fail 'Use make update VERSION=... for standalone source selection.'
    shift
    source bin/update-journal.sh
    update_journal_start
    update_stage rust-source-preflight
    if [[ ! -e .git ]]; then
        fail 'VERSION requires a Git checkout in this installation.'
    fi
    git rev-parse --git-dir >/dev/null || fail 'Invalid .git metadata.'
    changes=$(git status --porcelain --untracked-files=normal) || fail 'Cannot inspect the Git working tree.'
    [[ -z "$changes" ]] || \
        fail 'Local source changes found. Commit or set them aside before make update; nothing was overwritten.'

    branch=$(git symbolic-ref --quiet --short HEAD) || branch=''
    [[ "$version" != -* ]] && git check-ref-format "refs/tags/$version" || \
        fail 'VERSION must be an exact tag or branch name.'

    remote=$(git config --get "branch.$branch.remote") || remote=origin
    [[ "$remote" != . ]] || remote=origin
    git remote get-url "$remote" >/dev/null || fail 'No usable Git remote configured.'
    update_journal_command rust-installation bash bin/start-rust-only.sh --check-installation "$@"
    update_stage rust-source-selection
    # Explicit heads also support clones initially limited to a single branch.
    source_git fetch --prune --tags "$remote" "+refs/heads/*:refs/remotes/$remote/*"

    target="refs/tags/$version"
    if git show-ref --verify --quiet "$target"; then
        require_update_target "$target"
        source_git checkout --detach --no-overwrite-ignore "$target"
        return
    fi
    target="refs/remotes/$remote/$version"
    git show-ref --verify --quiet "$target" || fail "No tag or remote branch named '$version'."
    require_update_target "$target"
    local_ref="refs/heads/$version"
    if git show-ref --verify --quiet "$local_ref"; then
        git merge-base --is-ancestor "$local_ref" "$target" || \
            fail "Local branch '$version' has commits absent from its remote; refusing to reset it."
    fi
    # A --single-branch clone also needs a persistent fetch mapping so the new
    # upstream can be resolved on subsequent explicit version selections.
    fetch_specs=$(git config --get-all "remote.$remote.fetch") || fetch_specs=''
    while IFS= read -r spec; do
        case "${spec#+}" in
            "refs/heads/*:refs/remotes/$remote/*"|"refs/heads/$version:refs/remotes/$remote/$version") tracked=true ;;
        esac
    done <<< "$fetch_specs"
    if [[ "$tracked" == false ]]; then
        git remote set-branches --add "$remote" "$version"
    fi
    if git show-ref --verify --quiet "$local_ref"; then
        source_git checkout --no-overwrite-ignore "$version"
        source_git merge --ff-only --no-autostash --no-overwrite-ignore "$target"
        git branch --set-upstream-to="$remote/$version" "$version"
    else
        source_git checkout --no-overwrite-ignore -b "$version" --track "$target"
    fi
}

main "$@"
