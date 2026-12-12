#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"

# A historical Python Task and a Rust Work belong to the same module. Mere
# presence and a failed gate must not inflate the verified numerator.
fixture() {
    cat <<EOF
snapshot|synthetic|synthetic
suite|work|$1
active|app.task
active|app.memory
active|app.example
receipt|app.example
receipt|core.websocket
proxy|~^(GET|PATCH):/api/(example|other)$ rust-backend:8000;
file|back/app/task/router.py
file|back/app/task/tests/test_router.py
file|back-rust/src/app/work/native_router.rs
file|back-rust/src/app/work/models.rs
file|back-rust/src/app/example/router.rs
file|back/core/websocket.py
file|back-rust/src/core/websocket.rs
contract|app.work|read|wired|work|back-rust/src/app/work/native_router.rs|Read works
contract|app.work|write|absent|-|-|Write works
contract|app.example|read|wired|-|back-rust/src/app/example/router.rs|Read the example
contract|core.websocket|transport|wired|-|back-rust/src/core/websocket.rs|Transport wired directly by server bootstrap
EOF
}

for gate in passed failed not-run; do
    result=$(fixture "$gate" | awk -f report.awk)
    [[ $result == *'**3 modules déclarés côté Python**, dont **1 reçus à 100 %** et **2 à qualifier**'* ]]
    [[ $result == *'`core.websocket` (hors liste), `app.example`'* ]]
    [[ $result == *'~^(GET|PATCH):/api/(example|other)$ rust-backend:8000;'* ]]
    verified=0
    [[ $gate != passed ]] || verified=1
    [[ $result == *'| `app.work` | oui | 2/1 | 66.7% | 1 | 0/1 | 0 | 1/2 (50.0%) | '"$verified"'/2 ('* ]]
    [[ $result == *'| `app.memory` | oui | 0/0 | — | 0 | 0/0 | 0 | N/D | N/D | — |'* ]]
    [[ $result == *'| `app.example` | oui | 1/0 | 100.0% | 0 | 0/0 | 0 | 1/1 (100.0%) | 0/1 (0.0%) | 100 % |'* ]]
    [[ $result == *'| `core.websocket` | — | 1/1 | 50.0% | 0 | 0/0 | 0 | 1/1 (100.0%) | 0/1 (0.0%) | 100 % |'* ]]
done

if { fixture passed; printf '%s\n' 'contract|app.work|other|wired|work|missing.rs|Unknown source'; } |
    awk -f report.awk >/dev/null 2>&1; then
    echo 'The report accepted evidence from a missing source.' >&2
    exit 1
fi

if { fixture passed; printf '%s\n' 'receipt|core.unknown'; } | awk -f report.awk >/dev/null 2>&1; then
    echo 'The report accepted a receipt for an unknown module.' >&2
    exit 1
fi

echo 'Rust migration report checks passed.'
