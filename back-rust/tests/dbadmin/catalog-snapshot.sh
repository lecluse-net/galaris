# Run inside the DbAdmin PostgreSQL test harness with its database and dbadmin helpers.

test_catalog_snapshot() {
    local before exported updated writer ready attempt
    database <<'SQL' >/dev/null
CREATE SCHEMA protocol_catalog_snapshot;
CREATE TABLE protocol_catalog_snapshot.items (id integer PRIMARY KEY);
SQL
    before=$(dbadmin ddl export protocol_catalog_snapshot)

    database <<'SQL' >/dev/null &
BEGIN;
LOCK TABLE pg_catalog.pg_attrdef IN ACCESS EXCLUSIVE MODE;
DO $wait$
BEGIN
    FOR attempt IN 1..160 LOOP
        IF EXISTS (
            SELECT FROM pg_locks
            WHERE relation = 'pg_catalog.pg_attrdef'::regclass
              AND mode = 'AccessShareLock' AND NOT granted
        ) THEN
            RETURN;
        END IF;
        PERFORM pg_sleep(0.05);
    END LOOP;
    RAISE EXCEPTION 'DbAdmin never reached the blocked catalogue query';
END
$wait$;
CREATE FUNCTION protocol_catalog_snapshot.late_marker() RETURNS text LANGUAGE sql
    AS 'SELECT ''new snapshot''::text';
COMMIT;
SQL
    writer=$!
    ready=f
    for attempt in {1..100}; do
        ready=$(database -c "SELECT EXISTS (SELECT FROM pg_locks WHERE relation = 'pg_catalog.pg_attrdef'::regclass
            AND mode = 'AccessExclusiveLock' AND granted)")
        [[ "$ready" != t ]] || break
        sleep 0.05
    done
    test "$ready" = t
    if ! exported=$(dbadmin ddl export protocol_catalog_snapshot); then
        wait "$writer" || true
        return 1
    fi
    wait "$writer"
    if [[ "$exported" != "$before" ]]; then
        echo 'DbAdmin export saw DDL committed after its catalogue read started.' >&2
        return 1
    fi
    updated=$(dbadmin ddl export protocol_catalog_snapshot)
    [[ "$updated" == *'"name": "late_marker"'* ]]
    database -c 'DROP SCHEMA protocol_catalog_snapshot CASCADE' >/dev/null
    echo 'PostgreSQL DDL export uses one consistent catalogue snapshot during concurrent schema changes.'
}

test_catalog_snapshot
unset -f test_catalog_snapshot
