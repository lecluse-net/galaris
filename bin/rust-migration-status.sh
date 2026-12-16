#!/usr/bin/env bash
# Read the current checkout without building or starting anything by default.
set -euo pipefail
cd "$(dirname "$0")/.."
export LC_ALL=C

usage() {
    printf 'Usage: %s [--verify {inference|dbadmin|work|memory|document|calendar|auth|console-admin}]...\n' "$0" >&2
    exit 2
}

gate_names=(inference dbadmin work memory document calendar auth console-admin)
declare -A outcomes=()
suites=()
while (($#)); do
    [[ $# -ge 2 && $1 == --verify ]] || usage
    case $2 in inference|dbadmin|work|memory|document|calendar|auth|console-admin) ;; *) usage ;; esac
    [[ ${outcomes[$2]:-} == "" ]] || usage
    outcomes[$2]=pending
    suites+=("$2")
    shift 2
done

inputs() {
    git ls-files --cached --others --exclude-standard -z -- \
        back-python back tooling/agent-inference-parity tooling/rust-migration galaris-exec code-executor ssh-executor \
        front/backendProxy.ts front/nginx.conf front/vite.config.ts front/Dockerfile \
        pilot-rust bin/test-rust-deployment.sh bin/test-back-rust.sh bin/test-agent-inference-parity.sh bin/rust-migration-status.sh \
        bin/start.sh bin/start-rust-only.sh bin/update-source.sh bin/test-update-rust-only.sh \
        bin/init-rust-only.sh bin/init-rust-runtime.sh bin/init-rust-guards.sh bin/test-init-rust-only.sh \
        bin/backup.sh bin/backup-standalone.sh bin/test-backup.sh bin/health.sh bin/maintenance.sh \
        bin/update-journal.sh bin/update-release.sh bin/test-update.sh \
        Makefile tooling/make/dev.mk compose.yaml compose.dev.yaml 'compose.rust*.yaml' project/plans/migration-progressive-rust.md |
        sort -zu |
        while IFS= read -r -d '' path; do
            [[ -f $path && ! -L $path ]] || continue
            printf '%s\0' "$path"
        done
}

fingerprint() {
    inputs | xargs -0 -r sha256sum -- | sha256sum | cut -d ' ' -f 1
}

revision=$(git rev-parse --short HEAD)
snapshot=$(fingerprint)
failed=0
for suite in "${suites[@]}"; do
    case $suite in
        inference) target=tests-inference-parity ;;
        *) target=tests-rust-$suite ;;
    esac
    # Do not let caller-selected binaries stand in for the candidate built by the suite.
    if env -u GALARIS_AGENT_PARITY_RUST_IMAGE -u GALARIS_AGENT_PARITY_PYTHON_IMAGE make "$target" >&2; then
        outcomes[$suite]=passed
    else
        outcomes[$suite]=failed
        failed=1
    fi
done

report=$(
    {
        printf 'snapshot|%s|%s\n' "$revision" "$snapshot"
        for suite in "${gate_names[@]}"; do
            printf 'suite|%s|%s\n' "$suite" "${outcomes[$suite]:-not-run}"
        done
        # Back-end activation lists are declarative and include provider bridges via expansion.
        awk '
            /^MODULES = \[/                 { list = "main"; next }
            /^LLM_PROVIDER_MODULES = \[/    { list = "providers"; next }
            list && /^]/                    { list = ""; next }
            list && /^[[:space:]]*"/ {
                split($0, part, "\"")
                if (list == "main") main[part[2]] = 1
                else providers[part[2]] = 1
                next
            }
            list == "main" && /^[[:space:]]*\*LLM_PROVIDER_MODULES,/ { expand = 1; next }
            list && !/^[[:space:]]*(#|$)/ { invalid = 1 }
            END {
                if (!length(main) || invalid || list || (expand && !length(providers))) exit 2
                for (module in main) print "active|" module
                if (expand) for (module in providers) print "active|" module
            }
        ' back-python/modules.py
        while IFS= read -r -d '' path; do
            case $path in
                back-python/*.py|back/*.rs|back/*.sql|back/tests/*.sh|back/tests/*.py)
                    [[ $path != *'|'* && $path != *$'\n'* ]] || exit 2
                    printf 'file|%s\n' "$path" ;;
            esac
        done < <(inputs)
        # Formal module receipts are maintained in the migration plan. They
        # are independent of the test gates run for this exact fingerprint.
        awk '
            /^### Modules reçus à 100 %$/ { section = 1; next }
            section && /^#/ { exit }
            section && /^- \*\*`[a-z_]+\.[a-z_0-9]+` — reçu à 100 %/ {
                split($0, part, "`")
                print "receipt|" part[2]
            }
        ' project/plans/migration-progressive-rust.md
        cat tooling/rust-migration/contracts.txt
    } | awk -f tooling/rust-migration/report.awk
)

if [[ $(git rev-parse --short HEAD) != "$revision" || $(fingerprint) != "$snapshot" ]]; then
    echo 'The checkout changed during the scan. Run the command again for a consistent result.' >&2
    exit 2
fi
printf '%s\n' "$report"
exit "$failed"
