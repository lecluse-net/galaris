# Run inside the DbAdmin PostgreSQL test harness with its database and dbadmin helpers.

database <<'SQL' >/dev/null
CREATE SCHEMA am_fixture;
CREATE SCHEMA am_extension;
CREATE EXTENSION unaccent WITH SCHEMA am_extension;
CREATE ACCESS METHOD am_extension_owned TYPE TABLE HANDLER pg_catalog.heap_tableam_handler;
ALTER EXTENSION unaccent ADD ACCESS METHOD am_extension_owned;
COMMENT ON ACCESS METHOD am_extension_owned IS 'extension member';

CREATE FUNCTION am_fixture."Handler ""heap"""(internal) RETURNS table_am_handler
    AS 'heap_tableam_handler' LANGUAGE internal STRICT;
CREATE ACCESS METHOD "Fixture Heap" TYPE TABLE HANDLER am_fixture."Handler ""heap""";
CREATE ACCESS METHOD "Fixture Hash" TYPE INDEX HANDLER pg_catalog.hashhandler;
CREATE ACCESS METHOD am_detached TYPE TABLE HANDLER pg_catalog.heap_tableam_handler;
COMMENT ON ACCESS METHOD "Fixture Heap" IS 'table method fixture';
COMMENT ON ACCESS METHOD "Fixture Hash" IS 'index method fixture';
CREATE OPERATOR CLASS am_fixture.hash_ops DEFAULT FOR TYPE integer USING "Fixture Hash" AS
    OPERATOR 1 = (integer, integer), FUNCTION 1 pg_catalog.hashint4(integer);

CREATE TABLE am_fixture.values_table (id integer PRIMARY KEY) USING "Fixture Heap";
CREATE INDEX fixture_hash_idx ON am_fixture.values_table USING "Fixture Hash" (id);
CREATE TABLE am_fixture.buckets (id integer) PARTITION BY RANGE (id) USING "Fixture Heap";
CREATE TABLE am_fixture.buckets_low PARTITION OF am_fixture.buckets
    FOR VALUES FROM (0) TO (10) PARTITION BY RANGE (id);
ALTER TABLE ONLY am_fixture.buckets_low SET ACCESS METHOD DEFAULT;
CREATE TABLE am_fixture.buckets_first PARTITION OF am_fixture.buckets_low
    FOR VALUES FROM (0) TO (10) USING heap;
INSERT INTO am_fixture.values_table VALUES (42);
INSERT INTO am_fixture.buckets VALUES (4);
CREATE MATERIALIZED VIEW am_fixture.fixture_view USING "Fixture Heap"
    AS SELECT id FROM am_fixture.values_table;
SQL

am_snapshot=$(dbadmin ddl export am_fixture)
am_archive=$(dbadmin backup save am_fixture)
[[ "$am_snapshot" == *'"access_methods"'* &&
   "$am_snapshot" == *'"table method fixture"'* &&
   "$am_snapshot" == *'"index method fixture"'* &&
   "$am_snapshot" == *'"Handler \"heap\""'* &&
   "$am_snapshot" == *'"access_method": "default"'* &&
   "$am_snapshot" != *'"am_detached"'* &&
   "$am_snapshot" != *'"am_extension_owned"'* ]]
[[ "$am_archive" == *'"table method fixture"'* &&
   "$am_archive" == *'"index method fixture"'* &&
   "$am_archive" != *'"am_detached"'* ]]

am_filter='{"explicit":true,"access-method":{"identities":["\"Fixture Hash\"","\"am_detached\"","\"heap\"","\"am_extension_owned\""]}}'
am_filtered=$(dbadmin ddl export am_fixture --filters - <<<"$am_filter")
[[ "$am_filtered" == *'"Fixture Hash"'* &&
   "$am_filtered" == *'"am_detached"'* &&
   "$am_filtered" != *'"Fixture Heap"'* &&
   "$am_filtered" != *'"heap":'* &&
   "$am_filtered" != *'"am_extension_owned"'* ]]

am_original_oid=$(database -c "SELECT 'am_fixture.values_table'::regclass::oid")
database <<'SQL' >/dev/null
ALTER TABLE am_fixture.values_table SET ACCESS METHOD heap;
ALTER TABLE ONLY am_fixture.buckets SET ACCESS METHOD DEFAULT;
ALTER TABLE ONLY am_fixture.buckets_low SET ACCESS METHOD heap;
ALTER MATERIALIZED VIEW am_fixture.fixture_view SET ACCESS METHOD heap;
COMMENT ON ACCESS METHOD "Fixture Heap" IS 'changed';
SQL
dbadmin ddl apply - <<<"$am_snapshot" >/dev/null
test "$(dbadmin ddl export am_fixture)" = "$am_snapshot"
test "$(database -c "SELECT 'am_fixture.values_table'::regclass::oid")" = "$am_original_oid"
test "$(database -c 'SELECT id FROM am_fixture.fixture_view')" = 42
[[ "$(dbadmin ddl apply - <<<"$am_snapshot")" == *'"steps": []'* ]]

am_replace='{"schemas":{},"access_methods":{"Fixture Heap":{"kind":"table","handler":{"schema":"pg_catalog","name":"heap_tableam_handler"}}}}'
if am_error=$(dbadmin ddl apply - <<<"$am_replace" 2>&1); then
    echo 'Access method replacement unexpectedly succeeded without prune.' >&2
    exit 1
fi
[[ "$am_error" == *'requires --prune'* ]]
if am_error=$(dbadmin ddl apply - --prune <<<"$am_replace" 2>&1); then
    echo 'An in-use access method was unexpectedly replaced.' >&2
    exit 1
fi
[[ "$am_error" == *'SQLSTATE 2BP01'* ]]
test "$(dbadmin ddl export am_fixture)" = "$am_snapshot"

am_bad='{"schemas":{},"access_methods":{"am_detached":{"kind":"table","handler":{"schema":"pg_catalog","name":"missing_am_handler"}}}}'
if am_error=$(dbadmin ddl apply - --prune <<<"$am_bad" 2>&1); then
    echo 'Replacement with a missing handler unexpectedly succeeded.' >&2
    exit 1
fi
[[ "$am_error" == *'SQLSTATE 42883'* ]]
test "$(database -c "SELECT amhandler = 'pg_catalog.heap_tableam_handler'::regproc FROM pg_am WHERE amname = 'am_detached'")" = t

am_index_drop='{"schemas":{},"remove_access_methods":["Fixture Hash"]}'
if am_error=$(dbadmin ddl apply - <<<"$am_index_drop" 2>&1); then
    echo 'Access method removal unexpectedly succeeded without prune.' >&2
    exit 1
fi
[[ "$am_error" == *'Removal needs explicit authorization'* ]]
if am_error=$(dbadmin ddl apply - --prune <<<"$am_index_drop" 2>&1); then
    echo 'Access method used by an index was unexpectedly removed.' >&2
    exit 1
fi
[[ "$am_error" == *'SQLSTATE 2BP01'* ]]

database -c 'DROP SCHEMA am_fixture CASCADE' >/dev/null 2>&1
dbadmin ddl apply - --prune <<<"$am_index_drop" >/dev/null
[[ "$(dbadmin ddl apply - --prune <<<"$am_index_drop")" == *'"steps": []'* ]]
test "$(database -c "SELECT count(*) FROM pg_am WHERE amname IN ('Fixture Heap', 'Fixture Hash')")" = 0

dbadmin backup restore - <<<"$am_archive" >/dev/null
test "$(dbadmin ddl export am_fixture)" = "$am_snapshot"
test "$(database -c 'SELECT id FROM am_fixture.fixture_view')" = 42
test "$(database -c 'SELECT id FROM am_fixture.buckets')" = 4
am_index_metadata=$(database -c "SELECT a.amname, i.indisvalid FROM pg_index i
    JOIN pg_class c ON c.oid = i.indexrelid JOIN pg_am a ON a.oid = c.relam
    WHERE c.oid = 'am_fixture.fixture_hash_idx'::regclass")
test "$am_index_metadata" = 'Fixture Hash|t'

database <<'SQL' >/dev/null
CREATE SCHEMA am_conflict;
CREATE TABLE am_conflict.values_table (id integer) USING am_detached;
INSERT INTO am_conflict.values_table VALUES (8);
SQL
am_conflict_archive=$(dbadmin backup save am_conflict)
database <<'SQL' >/dev/null
DROP SCHEMA am_conflict CASCADE;
COMMENT ON ACCESS METHOD am_detached IS 'outside the backup';
SQL
if am_error=$(dbadmin backup restore - <<<"$am_conflict_archive" 2>&1); then
    echo 'Restore unexpectedly altered a shared method outside the backup.' >&2
    exit 1
fi
[[ "$am_error" == *'differs from the backup'* ]]
test "$(database -c "SELECT to_regnamespace('am_conflict') IS NULL AND
    obj_description(oid, 'pg_am') = 'outside the backup' FROM pg_am WHERE amname = 'am_detached'")" = t
database -c 'COMMENT ON ACCESS METHOD am_detached IS NULL' >/dev/null
am_shared_oid=$(database -c "SELECT oid FROM pg_am WHERE amname = 'am_detached'")
dbadmin backup restore - <<<"$am_conflict_archive" >/dev/null
test "$(database -c "SELECT oid FROM pg_am WHERE amname = 'am_detached'")" = "$am_shared_oid"
test "$(database -c 'SELECT id FROM am_conflict.values_table')" = 8
database -c 'DROP SCHEMA am_conflict CASCADE' >/dev/null 2>&1

am_successful_replacement='{"schemas":{},"access_methods":{"am_detached":{"kind":"index","handler":{"schema":"pg_catalog","name":"hashhandler"},"comment":"replaced method"}}}'
dbadmin ddl apply - --prune <<<"$am_successful_replacement" >/dev/null
test "$(database -c "SELECT amtype, obj_description(oid, 'pg_am') FROM pg_am WHERE amname = 'am_detached'")" = 'i|replaced method'
[[ "$(dbadmin ddl apply - <<<"$am_successful_replacement")" == *'"steps": []'* ]]

database <<'SQL' >/dev/null
CREATE SCHEMA am_prune;
CREATE ACCESS METHOD am_prune_table TYPE TABLE HANDLER pg_catalog.heap_tableam_handler;
CREATE TABLE am_prune.disposable (id integer) USING am_prune_table;
SQL
am_remove_relation=$(cat <<'JSON'
{
  "schemas": {"am_prune": {"tables": {}, "objects": {}}},
  "remove_access_methods": ["am_prune_table"],
  "listeners": [{
    "name": "record-method-removal", "effect": "record",
    "selector": {"sender": "access-method", "schema": "pg_catalog", "object": "am_prune_table", "action": "drop"}
  }],
  "migrations": [{
    "name": "verify-method-phases", "schema": "am_prune",
    "when": {"change": "all", "conditions": [
      {"change": "exists", "snapshot": "before", "subject": {"kind": "access-method", "name": "am_prune_table"}},
      {"change": "not", "condition":
        {"change": "exists", "snapshot": "after", "subject": {"kind": "access-method", "name": "am_prune_table"}}}
    ]},
    "before": ["DO $$ BEGIN IF to_regclass('am_prune.disposable') IS NULL OR NOT EXISTS (SELECT FROM pg_am WHERE amname = 'am_prune_table') THEN RAISE EXCEPTION 'expected method and relation before migration'; END IF; END $$"],
    "after": ["DO $$ BEGIN IF to_regclass('am_prune.disposable') IS NOT NULL OR EXISTS (SELECT FROM pg_am WHERE amname = 'am_prune_table') THEN RAISE EXCEPTION 'expected method and relation removed after migration'; END IF; END $$"]
  }]
}
JSON
)
am_prune_plan=$(dbadmin ddl apply - --prune <<<"$am_remove_relation")
[[ "$am_prune_plan" == *'"record-method-removal"'* && "$am_prune_plan" == *'"verify-method-phases"'* ]]
test "$(database -c "SELECT to_regclass('am_prune.disposable') IS NULL AND NOT EXISTS
    (SELECT FROM pg_am WHERE amname = 'am_prune_table')")" = t
[[ "$(dbadmin ddl apply - --prune <<<"$am_remove_relation")" == *'"steps": []'* ]]

database -c 'DROP SCHEMA am_prune, am_fixture, am_extension CASCADE; DROP ACCESS METHOD "Fixture Hash"; DROP ACCESS METHOD am_detached' >/dev/null 2>&1
echo 'PostgreSQL table and index access methods, scope, guarded replacement and backup replay passed.'
