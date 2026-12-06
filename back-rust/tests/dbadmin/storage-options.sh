# Run inside the DbAdmin PostgreSQL test harness with its database and dbadmin helpers.

database <<'SQL' >/dev/null
CREATE SCHEMA storage_fixture;
CREATE TABLE storage_fixture.records (id integer PRIMARY KEY, payload text)
    WITH (fillfactor = 70, autovacuum_enabled = false, vacuum_index_cleanup = AUTO,
          toast.autovacuum_enabled = 'off', toast.autovacuum_vacuum_scale_factor = 0.125);
CREATE TABLE storage_fixture.plain (id integer);
CREATE TABLE storage_fixture.partition_tree (id integer, payload text) PARTITION BY RANGE (id);
CREATE TABLE storage_fixture.partition_leaf PARTITION OF storage_fixture.partition_tree
    FOR VALUES FROM (0) TO (10) WITH (fillfactor = 81, toast.autovacuum_enabled = false);
INSERT INTO storage_fixture.records VALUES (1, repeat('text', 3000));
INSERT INTO storage_fixture.partition_tree VALUES (4, 'leaf');
CREATE MATERIALIZED VIEW storage_fixture.records_view
    WITH (fillfactor = 74, toast.autovacuum_enabled = false)
    AS SELECT id, payload FROM storage_fixture.records;
CREATE MATERIALIZED VIEW storage_fixture.cold_view
    WITH (autovacuum_enabled = true, toast.autovacuum_vacuum_scale_factor = 0.25)
    AS SELECT id, payload FROM storage_fixture.records WITH NO DATA;
SQL

storage_snapshot=$(dbadmin ddl export storage_fixture)
storage_archive=$(dbadmin backup save storage_fixture)
[[ "$storage_snapshot" == *'"storage_options": {}'* &&
   "$storage_snapshot" == *'"fillfactor": "81"'* &&
   "$storage_snapshot" == *'"vacuum_index_cleanup": "auto"'* &&
   "$storage_snapshot" == *'"toast.autovacuum_enabled": "off"'* &&
   "$storage_snapshot" == *'"toast.autovacuum_vacuum_scale_factor": "0.125"'* &&
   "$storage_snapshot" == *'"toast.autovacuum_vacuum_scale_factor": "0.25"'* ]]
[[ "$(dbadmin ddl apply - <<<"$storage_snapshot")" == *'"steps": []'* ]]
[[ "$(dbadmin ddl models)" != *'"storage_options"'* ]]

storage_view_key=$(database -v "snapshot=$storage_snapshot" <<'SQL'
SELECT key FROM jsonb_each(:'snapshot'::jsonb #> '{schemas,storage_fixture,objects}')
WHERE value->>'name' = 'records_view';
SQL
)
storage_legacy=$(database -v "snapshot=$storage_snapshot" -v "view_key=$storage_view_key" <<'SQL'
SELECT (:'snapshot'::jsonb #- '{schemas,storage_fixture,tables,records,storage_options}')
       #- ARRAY['schemas','storage_fixture','objects',:'view_key','storage_options'];
SQL
)
storage_reset=$(database -v "snapshot=$storage_snapshot" -v "view_key=$storage_view_key" <<'SQL'
SELECT jsonb_set(
    jsonb_set(:'snapshot'::jsonb, '{schemas,storage_fixture,tables,records,storage_options}', '{}'),
    ARRAY['schemas','storage_fixture','objects',:'view_key','storage_options'], '{}');
SQL
)

database <<'SQL' >/dev/null
ALTER TABLE ONLY storage_fixture.records SET (fillfactor = '075', toast.autovacuum_enabled = true);
ALTER MATERIALIZED VIEW storage_fixture.records_view SET (fillfactor = 80, toast.autovacuum_enabled = true);
SQL
storage_drift=$(dbadmin ddl export storage_fixture)
[[ "$storage_drift" == *'"fillfactor": "075"'* ]]
[[ "$(dbadmin ddl apply - <<<"$storage_legacy")" == *'"steps": []'* ]]
test "$(dbadmin ddl export storage_fixture)" = "$storage_drift"

storage_oid=$(database -c "SELECT 'storage_fixture.records'::regclass::oid || ':' || 'storage_fixture.records_view'::regclass::oid")
storage_reset_plan=$(dbadmin ddl apply - <<<"$storage_reset")
[[ "$storage_reset_plan" == *'ALTER TABLE ONLY '* && "$storage_reset_plan" == *'ALTER MATERIALIZED VIEW '* &&
   "$storage_reset_plan" == *' RESET ('* &&
   "$storage_reset_plan" != *'DROP TABLE'* && "$storage_reset_plan" != *'DROP MATERIALIZED VIEW'* ]]
test "$(database -c "SELECT count(*) FROM pg_class c LEFT JOIN pg_class toast ON toast.oid = c.reltoastrelid
    WHERE c.oid IN ('storage_fixture.records'::regclass, 'storage_fixture.records_view'::regclass)
      AND c.reloptions IS NULL AND toast.reloptions IS NULL")" = 2
test "$(database -c "SELECT 'storage_fixture.records'::regclass::oid || ':' || 'storage_fixture.records_view'::regclass::oid")" = "$storage_oid"
[[ "$(dbadmin ddl apply - <<<"$storage_reset")" == *'"steps": []'* ]]
dbadmin ddl apply - <<<"$storage_snapshot" >/dev/null
test "$(dbadmin ddl export storage_fixture)" = "$storage_snapshot"
test "$(database -c 'SELECT id, length(payload) FROM storage_fixture.records_view')" = '1|12000'

storage_mixed=$(database -v "snapshot=$storage_snapshot" -v "view_key=$storage_view_key" <<'SQL'
SELECT jsonb_set(
    jsonb_set(:'snapshot'::jsonb, '{schemas,storage_fixture,tables,records,storage_options,fillfactor}', '"85"'),
    ARRAY['schemas','storage_fixture','objects',:'view_key','storage_options','fillfactor'],
    to_jsonb($attack$74'); DROP TABLE storage_fixture.records CASCADE; --$attack$::text));
SQL
)
if storage_error=$(dbadmin ddl apply - <<<"$storage_mixed" 2>&1); then
    echo 'Invalid materialized view storage option unexpectedly applied.' >&2
    exit 1
fi
[[ "$storage_error" == *'SQLSTATE 22023'* ]]
test "$(dbadmin ddl export storage_fixture)" = "$storage_snapshot"

storage_missing_toast=$(database -v "snapshot=$storage_snapshot" <<'SQL'
SELECT jsonb_set(:'snapshot'::jsonb,
    '{schemas,storage_fixture,tables,plain,storage_options}', '{"toast.autovacuum_enabled":"off"}');
SQL
)
if storage_error=$(dbadmin ddl apply - <<<"$storage_missing_toast" 2>&1); then
    echo 'A storage option PostgreSQL would ignore unexpectedly converged.' >&2
    exit 1
fi
[[ "$storage_error" == *'did not converge'* ]]
test "$(dbadmin ddl export storage_fixture)" = "$storage_snapshot"

storage_no_toast_replacement=$(database -v "snapshot=$storage_legacy" -v "view_key=$storage_view_key" <<'SQL'
SELECT jsonb_set(:'snapshot'::jsonb,
    ARRAY['schemas','storage_fixture','objects',:'view_key','definition'], '"SELECT id FROM records"');
SQL
)
if storage_error=$(dbadmin ddl apply - --prune <<<"$storage_no_toast_replacement" 2>&1); then
    echo 'A materialized view replacement unexpectedly discarded its TOAST options.' >&2
    exit 1
fi
[[ "$storage_error" == *'SQLSTATE 22023'* ]]
test "$(dbadmin ddl export storage_fixture)" = "$storage_snapshot"

storage_new_query=$(database -q <<'SQL'
SET search_path = storage_fixture;
CREATE VIEW query_for_replacement AS SELECT id, payload FROM records WHERE id > 0;
SELECT pg_get_viewdef('query_for_replacement'::regclass);
DROP VIEW query_for_replacement;
SQL
)
storage_replacement=$(database -v "snapshot=$storage_legacy" -v "view_key=$storage_view_key" -v "query=$storage_new_query" <<'SQL'
SELECT jsonb_set(:'snapshot'::jsonb,
    ARRAY['schemas','storage_fixture','objects',:'view_key','definition'], to_jsonb(:'query'::text));
SQL
)
dbadmin ddl apply - --prune <<<"$storage_replacement" >/dev/null
test "$(database -c "SELECT c.reloptions::text || '|' || toast.reloptions::text FROM pg_class c
    JOIN pg_class toast ON toast.oid = c.reltoastrelid WHERE c.oid = 'storage_fixture.records_view'::regclass")" = \
    '{fillfactor=74}|{autovacuum_enabled=false}'
[[ "$(dbadmin ddl apply - <<<"$storage_replacement")" == *'"steps": []'* ]]

database -c 'DROP SCHEMA storage_fixture CASCADE' >/dev/null 2>&1
dbadmin backup restore - <<<"$storage_archive" >/dev/null
test "$(dbadmin ddl export storage_fixture)" = "$storage_snapshot"
test "$(database -c 'SELECT id, length(payload) FROM storage_fixture.records_view')" = '1|12000'
test "$(database -c 'SELECT id, payload FROM storage_fixture.partition_tree')" = '4|leaf'
test "$(database -c "SELECT relispopulated FROM pg_class WHERE oid = 'storage_fixture.cold_view'::regclass")" = f
database -c 'DROP SCHEMA storage_fixture CASCADE' >/dev/null 2>&1
echo 'PostgreSQL table, partition, materialized view and TOAST storage options, rollback and backup passed.'
