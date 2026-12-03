#!/usr/bin/env bash
# Qualify the exact locally built backend without starting its service.
set -euo pipefail

if [[ ( $# != 2 && $# != 3 ) || ! "$1" =~ ^sha256:[0-9a-f]{64}$ || ! "$2" =~ ^([0-9a-f]{40}|[0-9a-f]{64})$ ]]; then
    echo 'Usage: release-backend-smoke.sh sha256:<image ID> <source revision> [<host version>]' >&2
    exit 2
fi

image=$1
revision=$2
version=${3:-}
runtime=/usr/local/bin/galaris-runtime
entrypoint=$(docker image inspect --format '{{json (index .Config "Entrypoint")}}' "$image")
offline=(--pull never --rm --network none)
locked=( "${offline[@]}" --read-only --cap-drop=ALL --security-opt no-new-privileges:true --pids-limit 128 --memory 1g )
docs=( "${locked[@]}" --tmpfs /run/galaris-smoke:size=128m,mode=1777 -e TMPDIR=/run/galaris-smoke --user "$(id -u):$(id -g)" )

legacy_import() {
    # The production import catches accidental dependence on dev-only packages.
    local env=(
        -e APP_ENV=test -e AUTH_SECRET_KEY=release-smoke-auth-secret-000000001
        -e BROWSER_EXECUTOR_TOKEN=release-smoke-browser-token-000001
        -e ENCRYPTION_MASTER_KEY=release-smoke-encryption-key-00001
    )
    docker run "${offline[@]}" --entrypoint python "${env[@]}" "$image" -c \
        'import importlib.util; import main; assert importlib.util.find_spec("pytest") is None'
}

check_metadata() {
    docker run "${locked[@]}" --entrypoint /bin/sh "$image" -ec '
        test "$(cat /opt/galaris-revision)" = "$1" || { echo "Wrong source revision." >&2; exit 1; }
        test "$(cat /opt/galaris-version)" = "$2" || { echo "Wrong host version." >&2; exit 1; }
    ' release-metadata "$revision" "$version"
}

case "$entrypoint" in
    '["/usr/local/bin/galaris-runtime","serve-native-http"]')
        docker run "${locked[@]}" --entrypoint /bin/sh "$image" -ec '
            fail() { printf "%s\n" "$1" >&2; exit 1; }
            runtime=/usr/local/bin/galaris-runtime
            test "$(id -u)" = 1000 || fail "Standalone backend does not run as its packaged application user."
            test "$(cat /opt/galaris-revision)" = "$1" || fail "Standalone backend has the wrong source revision."
            test -z "$2" || test "$(cat /opt/galaris-version)" = "$2" || fail "Standalone backend has the wrong host version."
            test -f "$runtime" && test -x "$runtime" || fail "Standalone backend does not contain its executable."
            elf=$(od -An -N4 -tx1 "$runtime")
            test "$(printf "%s" "$elf" | tr -d "[:space:]")" = 7f454c46 ||
                fail "Standalone backend executable is not ELF."
            test -x /bin/atlas || fail "Standalone backend does not contain its DbAdmin executable."
            test ! -e /app/.venv || fail "Standalone backend contains a Python environment."
            for name in python python2 python3 pypy pypy3; do
                if command -v "$name" >/dev/null; then fail "Standalone backend exposes a Python interpreter."; fi
            done
            for executable in /usr/local/bin/python[0-9]* /usr/bin/python[0-9]*; do
                test ! -x "$executable" || fail "Standalone backend exposes a versioned Python interpreter."
            done
            packages=$(dpkg-query -W -f "\${binary:Package} \${db:Status-Status}\n")
            if printf "%s\n" "$packages" | grep -Eq "^(python[0-9]*([.0-9-]|[ :])|libpython[.0-9]|pypy[0-9]*([.0-9-]|[ :])).* installed$"; then
                fail "Standalone backend contains a Python runtime package."
            fi
        ' release-native-smoke "$revision" "$version"
        docker run "${docs[@]}" --entrypoint "$runtime" "$image" documentation check
        ;;
    '["/usr/local/bin/galaris-runtime","serve"]'|'["/app/entrypoint.sh"]')
        # Both packaging generations expose the historical Python checker.
        # A Rust supervisor alone does not guarantee a Rust documentation CLI.
        if [[ -n "$version" ]]; then check_metadata; fi
        legacy_import
        docker run "${docs[@]}" --entrypoint python "$image" -m app.documentation check
        ;;
    *)
        echo 'Release backend has an unrecognized entrypoint; no smoke test was selected.' >&2
        exit 1
        ;;
esac
