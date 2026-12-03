#!/usr/bin/env bash
# Cross-verify a Python-published v1 backup without a network or existing data.
set -Eeuo pipefail
umask 077
root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../../../.." && pwd -P)"
: "${BACKUP_PYTHON_IMAGE:?Set the exact already built historical backend image digest}"
[[ $BACKUP_PYTHON_IMAGE =~ ^sha256:[a-f0-9]{64}$ ]]
export TMPDIR="$HOME/.codex/tmp/assistant"
scratch=$(mktemp -d "$TMPDIR/galaris-backup-verify.XXXXXX")
postgres=sha256:8bce63b3aa8181e9c040468016e7df9c82fb9400c40df9e731752bed2965d8ef
database=galaris_backup_verify_fixture
password=synthetic-backup-fixture-password-0123456789
key=synthetic-target-backup-key-0123456789
auth=synthetic-target-backup-auth-0123456789
db=""
finish() {
    local result=$?
    if [[ -n "$db" ]]; then docker rm -f "$db" >/dev/null || [[ $result != 0 ]] || result=1; fi
    rm -rf -- "$scratch" || [[ $result != 0 ]] || result=1
    exit "$result"
}
trap finish EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
db=$(docker create --pull never --network none --tmpfs /var/lib/postgresql/data:rw,nosuid,nodev \
    -e POSTGRES_DB="$database" -e POSTGRES_PASSWORD="$password" -e POSTGRES_USER=backup_probe "$postgres")
docker start "$db" >/dev/null
for _ in {1..30}; do
    if docker exec "$db" pg_isready -h 127.0.0.1 -U backup_probe -d "$database" >/dev/null; then
        ready=1
        break
    fi
    sleep 1
done
[[ ${ready:-0} == 1 ]]
declare -a helper=(docker run --rm --pull never --network "container:$db" --tmpfs /scratch:rw,exec,nosuid,nodev
    --user "$(id -u):$(id -g)" -e TMPDIR=/scratch -e PYTHONPATH=/app -e POSTGRES_HOST=127.0.0.1
    -e "BACKUP_PAX_EDGE=${BACKUP_PAX_EDGE:-0}"
    -e POSTGRES_DB="$database" -e POSTGRES_USER=backup_probe -e POSTGRES_PASSWORD="$password"
    -e ENCRYPTION_MASTER_KEY="$key" -e AUTH_SECRET_KEY="$auth" -e GALARIS_BACKUP_IMAGE="$BACKUP_PYTHON_IMAGE"
    --mount "type=bind,src=$scratch,dst=/fixture,bind-propagation=rprivate"
    --mount "type=bind,src=$root/back/core/backup/tests/reference_archive.py,dst=/reference_archive.py,readonly")
"${helper[@]}" --entrypoint python "$BACKUP_PYTHON_IMAGE" /reference_archive.py publish
"${helper[@]}" --entrypoint python "$BACKUP_PYTHON_IMAGE" /reference_archive.py verify
if [[ -z ${BACKUP_RUST_VERIFY:-} ]]; then
    echo 'Historical Python oracle only. Set BACKUP_RUST_VERIFY to the exact compiled Rust example for differential verification.'
    exit 0
fi
verify=$(realpath -- "$BACKUP_RUST_VERIFY")
[[ -f "$verify" && -x "$verify" ]]
sha256sum "$verify"
# Emulate installation credentials and an installed old key distinct from the
# key supplied to the current restore preflight. Values are synthetic only.
printf '["POSTGRES_HOST=127.0.0.1","POSTGRES_USER=backup_probe","POSTGRES_PASSWORD=%s","ENCRYPTION_MASTER_KEY=synthetic-installed-not-target","AUTH_SECRET_KEY=synthetic-installed-auth"]\n' \
    "$password" >"$scratch/installed-environment.json"
verify_case() {
    local archive=$1 candidate_key=$2
    "${helper[@]}" -e POSTGRES_HOST=unused.invalid -e ENCRYPTION_MASTER_KEY="$candidate_key" \
        -e PATH=/usr/lib/postgresql/17/bin \
        --mount "type=bind,src=$verify,dst=/verify,readonly" \
        --mount "type=bind,src=$scratch/installed-environment.json,dst=/installed-environment.json,readonly" \
        --entrypoint /verify "$BACKUP_PYTHON_IMAGE" "/fixture/$archive"
}
original_archive=$(sha256sum "$scratch/published.tar.gz")
verify_case published.tar.gz "$key"
check_refusal() {
    local archive=$1 needle=$2 candidate_key=${3:-$key}
    if verify_case "$archive" "$candidate_key" >"$scratch/diagnostic.log" 2>&1; then
        echo "Rust verifier accepted invalid $archive" >&2
        exit 1
    fi
    if rg -Fq "$key" "$scratch/diagnostic.log" || rg -Fq "$auth" "$scratch/diagnostic.log" \
        || rg -Fq "$password" "$scratch/diagnostic.log"; then
        echo 'A verification diagnostic exposed a key.' >&2
        exit 1
    fi
    rg -F "$needle" "$scratch/diagnostic.log"
}
check_refusal published.tar.gz 'Encryption key differs' 'synthetic-wrong-backup-key'
check_refusal wrong-checksum.tar.gz 'Checksum mismatch: configuration.env'
check_refusal wrong-major.tar.gz 'same PostgreSQL major version'
check_refusal bad-dump.tar.gz 'pg_restore failed'
check_refusal forbidden-file-branch.tar.gz 'Unsafe data archive member'
[[ $(sha256sum "$scratch/published.tar.gz") == "$original_archive" ]]
"${helper[@]}" --entrypoint python "$BACKUP_PYTHON_IMAGE" /reference_archive.py verify
[[ -z $(find "$scratch" -maxdepth 1 -name '.galaris-verify-*' -print) ]]
[[ $(docker exec "$db" psql -U backup_probe -d "$database" -Atc 'SELECT content FROM public.verifier_marker') == 'unchanged fixture' ]]
[[ $(cat "$scratch/live-data/files/separate") == 'outside the backup' ]]
echo 'Rust verified the Python archive, refused five negative cases, left PostgreSQL and data untouched, and removed private staging.'
