#!/usr/bin/env bash
# Offline boundary test for selection and failure propagation. No Docker daemon.
set -euo pipefail
cd "$(dirname "$0")/.."
work=$(mktemp -d "${TMPDIR:-$HOME/.codex/tmp/assistant}/galaris-release-smoke-test.XXXXXX")
trap 'rm -rf -- "$work"' EXIT

export SMOKE_IMAGE=sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef
export SMOKE_REVISION=0123456789abcdef0123456789abcdef01234567
export SMOKE_VERSION=1.2.3
export SMOKE_CALLS="$work/calls"
cat > "$work/docker" <<'DOCKER'
#!/usr/bin/env bash
set -euo pipefail
if [[ "$1 $2" == 'image inspect' ]]; then
    test "$3" = --format
    test "$4" = '{{json (index .Config "Entrypoint")}}'
    test "$5" = "$SMOKE_IMAGE"
    echo inspect >> "$SMOKE_CALLS"
    case "$SMOKE_CASE" in
        inspect-error) exit 85 ;;
        unknown) echo '["/usr/bin/python3","-m","unexpected"]' ;;
        empty) echo null ;;
        hybrid*) echo '["/usr/local/bin/galaris-runtime","serve"]' ;;
        historical*) echo '["/app/entrypoint.sh"]' ;;
        native*) echo '["/usr/local/bin/galaris-runtime","serve-native-http"]' ;;
        *) exit 88 ;;
    esac
    exit 0
fi

test "$1 $2 $3 $4 $5 $6" = 'run --pull never --rm --network none'
[[ "$7" == --read-only || "$7" == --entrypoint ]]
serialized=" $* "
while [[ "$1" != --entrypoint ]]; do shift; done
entrypoint=$2
shift 2
if [[ "$entrypoint" == /bin/sh ]]; then
    test "$1" = "$SMOKE_IMAGE"
    test "$2" = -ec
    test "$5" = "$SMOKE_REVISION"
    test "$6" = "$SMOKE_VERSION"
    [[ "$3" == *'/opt/galaris-version'* ]]
    [[ "$serialized" == *' --cap-drop=ALL '* ]]
    case "$4" in
        release-native-smoke)
            [[ "$3" == *'7f454c46'* && "$3" == *'dpkg-query'* ]]
            echo native-contract >> "$SMOKE_CALLS"
            [[ "$SMOKE_CASE" != native-invalid ]] || exit 17
            ;;
        release-metadata)
            echo metadata >> "$SMOKE_CALLS"
            [[ "$SMOKE_CASE" != hybrid-version-invalid ]] || exit 18
            ;;
        *) exit 88 ;;
    esac
elif [[ "$entrypoint" == /usr/local/bin/galaris-runtime ]]; then
    test "$1 $2 $3" = "$SMOKE_IMAGE documentation check"
    [[ "$serialized" == *' --read-only '* ]]
    echo rust-docs >> "$SMOKE_CALLS"
    [[ "$SMOKE_CASE" != native-doc-invalid ]] || exit 22
elif [[ "$entrypoint" == python && "$1" == -e ]]; then
    [[ "$serialized" == *" $SMOKE_IMAGE -c import importlib.util; import main; assert importlib.util.find_spec("* ]]
    echo python-import >> "$SMOKE_CALLS"
    [[ "$SMOKE_CASE" != hybrid-import-invalid ]] || exit 19
elif [[ "$entrypoint" == python ]]; then
    test "$1 $2 $3 $4" = "$SMOKE_IMAGE -m app.documentation check"
    [[ "$serialized" == *' --read-only '* ]]
    echo python-docs >> "$SMOKE_CALLS"
    [[ "$SMOKE_CASE" != historical-doc-invalid ]] || exit 20
else
    exit 88
fi
DOCKER
chmod +x "$work/docker"
export PATH="$work:$PATH"

exercise() {
    local case=$1 expected_status=$2 expected_calls=$3 status=0
    : > "$SMOKE_CALLS"
    SMOKE_CASE="$case" bash bin/release-backend-smoke.sh "$SMOKE_IMAGE" "$SMOKE_REVISION" "$SMOKE_VERSION" > "$work/output" 2>&1 || status=$?
    if [[ "$status" != "$expected_status" || "$(cat "$SMOKE_CALLS")" != "$expected_calls" ]]; then
        printf 'FAIL: smoke case %s expected exit %s, got %s\n' "$case" "$expected_status" "$status" >&2
        cat "$SMOKE_CALLS" "$work/output" >&2
        exit 1
    fi
}

exercise native 0 $'inspect\nnative-contract\nrust-docs'
exercise hybrid 0 $'inspect\nmetadata\npython-import\npython-docs'
exercise historical 0 $'inspect\nmetadata\npython-import\npython-docs'
exercise native-invalid 17 $'inspect\nnative-contract'
exercise native-doc-invalid 22 $'inspect\nnative-contract\nrust-docs'
exercise hybrid-version-invalid 18 $'inspect\nmetadata'
exercise hybrid-import-invalid 19 $'inspect\nmetadata\npython-import'
exercise historical-doc-invalid 20 $'inspect\nmetadata\npython-import\npython-docs'
exercise inspect-error 85 inspect
exercise unknown 1 inspect
exercise empty 1 inspect
echo 'PASS: offline smoke contracts for native, hybrid and historical backend images; errors do not select a fallback'
