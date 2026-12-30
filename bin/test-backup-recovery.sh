#!/usr/bin/env bash
# Executed only in the disposable backup-test container, with an isolated data tree.
set -euo pipefail
[[ -f /.dockerenv && ${PGHOST:-} == postgres && ${PGUSER:-} == testuser && -d /limited ]] || exit 2
mkdir -p /restore-state /data/files /data/skills /probe/bin
touch /installation.env
export POSTGRES_DB=recovery_probe
backend=/usr/local/bin/galaris-backend
sql() { psql -XAtq -v ON_ERROR_STOP=1 -d "$1" -c "$2"; }
sql postgres 'CREATE DATABASE recovery_probe'
sql recovery_probe "CREATE TABLE probe(value text); INSERT INTO probe VALUES ('saved')"
echo saved >/data/skills/value
# Exercise the same policy with just a local executable, instance paths and
# PostgreSQL settings. No deployment client or service discovery is needed.
(
    cd /probe
    mkdir -p instance/files
    echo original >instance/value
    echo separate >instance/files/document
    touch instance.env
    args=(local.tar.gz --data "$PWD/instance" --configuration "$PWD/instance.env")
    bash /scripts/backup.sh save "${args[@]}"
    echo edited >instance/value
    echo newer >instance/files/document
    GALARIS_BACKUP_REPLACE=1 bash /scripts/backup.sh restore "${args[@]}"
    test "$(cat instance/value)" = original
    test "$(cat instance/files/document)" = newer
    test ! -e artifacts/restore-state/pending
)
"$backend" backup save /probe/archive.tar.gz
sql postgres "CREATE ROLE backup_reader LOGIN PASSWORD 'synthetic-recovery'"
if POSTGRES_USER=backup_reader POSTGRES_PASSWORD=synthetic-recovery "$backend" backup verify /probe/archive.tar.gz 2>/probe/denial; then
    echo 'Restore verification accepted insufficient permissions' >&2
    exit 1
fi
grep -q 'CREATEDB' /probe/denial
# Force an ENOSPC while writing a backup. No partial result may be published.
head -c 4194304 /dev/urandom >/data/skills/large
if "$backend" backup save /limited/incomplete.tar.gz 2>/probe/full; then exit 1; fi
grep -q 'No space left' /probe/full
test ! -e /limited/incomplete.tar.gz
rm /data/skills/large
# A full archive larger than the scratch filesystem must verify and restore
# without writing a second copy of the inner tar next to the archive.
head -c 9437184 /dev/zero >/data/files/large
"$backend" backup save /limited/full.tar.gz --include-files 1
"$backend" backup verify /limited/full.tar.gz --include-files 1
mkdir -p /limited/data/files
if "$backend" backup verify /limited/full.tar.gz --include-files 1 --data /limited/data 2>/probe/space; then exit 1; fi
grep -q 'Insufficient restore space' /probe/space
echo changed >/data/files/large
"$backend" backup restore /limited/full.tar.gz --include-files 1
test "$(stat -c %s /data/files/large)" = 9437184
# Kill the Rust parent at the real psql boundary, on either side of COMMIT.
command -v psql >/probe/real
cat >/probe/bin/psql <<'SH'
#!/bin/sh
set -eu
REAL_PSQL=$(cat /probe/real)
case "$(cat /probe/point):$*" in
    before:*"BEGIN; ALTER DATABASE "*|after:*"BEGIN; ALTER DATABASE "*|cleanup:*"DROP DATABASE IF EXISTS "*)
        if [ "$(cat /probe/point)" != before ]; then "$REAL_PSQL" "$@"; fi
        kill -KILL "$PPID"
        exit 1 ;;
esac
exec "$REAL_PSQL" "$@"
SH
chmod 700 /probe/bin/psql
for point in before after cleanup; do
    sql recovery_probe "UPDATE probe SET value='current'"
    echo current >/data/skills/value
    status=0
    echo "$point" >/probe/point
    PATH="/probe/bin:$PATH" "$backend" backup restore /probe/archive.tar.gz || status=$?
    test "$status" = 137
    test -s /restore-state/pending
    test "$(cat /data/skills/value)" = saved
    if "$backend" backup recover /limited/full.tar.gz; then exit 1; fi
    test -s /restore-state/pending
    status=0
    "$backend" backup recover /probe/archive.tar.gz || status=$?
    if [[ $point == before ]]; then
        test "$status" != 0
        expected=current
    else
        test "$status" = 0
        expected=saved
    fi
    test ! -e /restore-state/pending
    test -z "$(find /probe /data -name '.galaris-restore-*' -print -quit)"
    test "$(sql recovery_probe 'SELECT value FROM probe')" = "$expected"
    test "$(cat /data/skills/value)" = "$expected"
    test "$(sql postgres "SELECT count(*) FROM pg_database WHERE datname ~ '^galaris_(restore|previous)_'")" = 0
done
sql postgres 'DROP DATABASE recovery_probe'
sql postgres 'DROP ROLE backup_reader'
echo 'PASS: restore permissions, disk exhaustion and SIGKILL before and after COMMIT and during cleanup'
