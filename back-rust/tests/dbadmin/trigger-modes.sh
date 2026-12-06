# Run inside the DbAdmin PostgreSQL test harness with its database and dbadmin helpers.

trigger_fdw_existing=$(database -c "SELECT EXISTS (SELECT FROM pg_extension WHERE extname = 'postgres_fdw')")
database <<'SQL' >/dev/null
CREATE SCHEMA trigger_fixture;
CREATE SCHEMA trigger_outside;
CREATE FUNCTION trigger_fixture.set_note() RETURNS trigger LANGUAGE plpgsql
AS $$ BEGIN NEW.note := 'triggered'; RETURN NEW; END $$;
CREATE TABLE trigger_fixture."Parent chain" (id integer PRIMARY KEY, note text)
    PARTITION BY RANGE (id);
CREATE TABLE trigger_fixture."Low slice" PARTITION OF trigger_fixture."Parent chain"
    FOR VALUES FROM (0) TO (10);
CREATE TABLE trigger_outside."High slice" PARTITION OF trigger_fixture."Parent chain"
    FOR VALUES FROM (10) TO (20);
CREATE TRIGGER "set ""note""" BEFORE INSERT ON trigger_fixture."Parent chain"
    FOR EACH ROW EXECUTE FUNCTION trigger_fixture.set_note();
CREATE TABLE trigger_fixture.source (
    id integer PRIMARY KEY,
    parent integer REFERENCES trigger_fixture."Parent chain" (id),
    note text
);
CREATE TRIGGER source_replica BEFORE INSERT ON trigger_fixture.source
    FOR EACH ROW EXECUTE FUNCTION trigger_fixture.set_note();
ALTER TABLE trigger_fixture.source ENABLE REPLICA TRIGGER source_replica;
CREATE VIEW trigger_fixture.z_view AS SELECT id, note FROM trigger_fixture.source;
CREATE TRIGGER view_note INSTEAD OF INSERT ON trigger_fixture.z_view
    FOR EACH ROW EXECUTE FUNCTION trigger_fixture.set_note();

CREATE EXTENSION IF NOT EXISTS postgres_fdw;
CREATE SERVER trigger_mode_unused FOREIGN DATA WRAPPER postgres_fdw OPTIONS (host 'unreachable.invalid');
CREATE FOREIGN TABLE trigger_fixture.foreign_table (id integer, note text) SERVER trigger_mode_unused;
CREATE TRIGGER foreign_note BEFORE INSERT ON trigger_fixture.foreign_table
    FOR EACH ROW EXECUTE FUNCTION trigger_fixture.set_note();
ALTER TABLE trigger_fixture.foreign_table ENABLE ALWAYS TRIGGER foreign_note;
SQL

trigger_states_sql="SELECT string_agg(format('%s=%s', c.relname, t.tgenabled), ',' ORDER BY c.relname COLLATE \"C\")
    FROM pg_trigger t JOIN pg_class c ON c.oid = t.tgrelid
    JOIN pg_namespace n ON n.oid = c.relnamespace
    WHERE n.nspname IN ('trigger_fixture', 'trigger_outside') AND NOT t.tgisinternal"
trigger_internal_sql="SELECT string_agg(format('%s=%s', t.oid, t.tgenabled), ',' ORDER BY t.oid)
    FROM pg_trigger t JOIN pg_class c ON c.oid = t.tgrelid
    JOIN pg_namespace n ON n.oid = c.relnamespace
    WHERE n.nspname IN ('trigger_fixture', 'trigger_outside') AND t.tgisinternal"
trigger_initial=$(database -c "$trigger_states_sql")
trigger_internal=$(database -c "$trigger_internal_sql")
[[ "$trigger_initial" == 'High slice=O,Low slice=O,Parent chain=O,foreign_table=A,source=R,z_view=O' &&
   "$trigger_internal" == *'=O'* ]]

if trigger_error=$(dbadmin triggers disable trigger_fixture 2>&1); then
    echo 'Bulk trigger operation unexpectedly changed an unsupported view trigger.' >&2
    exit 1
fi
if [[ "$trigger_error" != *'cannot change the mode of trigger'* ||
      "$trigger_error" != *'trigger_fixture'* ||
      "$trigger_error" != *'z_view'* ||
      "$trigger_error" != *'view_note'* ]]; then
    printf 'Unexpected trigger refusal: %s\n' "$trigger_error" >&2
    exit 1
fi
test "$(database -c "$trigger_states_sql")" = "$trigger_initial"
if trigger_error=$(dbadmin triggers disable trigger_fixture trigger_missing 2>&1); then
    echo 'Bulk trigger operation unexpectedly accepted a missing schema.' >&2
    exit 1
fi
[[ "$trigger_error" == *'trigger_missing'* && "$trigger_error" == *'does not exist'* ]]
if trigger_error=$(dbadmin triggers disable trigger_fixture pg_catalog 2>&1); then
    echo 'Bulk trigger operation unexpectedly accepted a system schema.' >&2
    exit 1
fi
[[ "$trigger_error" == *'Specify one or more user schemas'* ]]

trigger_root_filter='{
  "explicit":true,
  "table":{"identities":["\"trigger_fixture\".\"Parent chain\""]},
  "trigger":{"identities":["\"trigger_fixture\".\"Parent chain\".\"set \"\"note\"\"\""]}
}'
trigger_root_plan=$(dbadmin triggers disable trigger_fixture trigger_outside --dry-run --filters - <<<"$trigger_root_filter")
[[ "$trigger_root_plan" == *'"table":"Parent chain"'* &&
   "$trigger_root_plan" == *'"previous":"enabled","mode":"disabled"'* &&
   "$trigger_root_plan" != *'"Low slice"'* &&
   "$trigger_root_plan" != *'"High slice"'* ]]
test "$(database -c "$trigger_states_sql")" = "$trigger_initial"
test "$(dbadmin triggers disable trigger_fixture trigger_outside --filters - <<<"$trigger_root_filter")" = "$trigger_root_plan"
test "$(dbadmin triggers disable trigger_fixture trigger_outside --filters - <<<"$trigger_root_filter")" = '[]'
test "$(database -c "$trigger_states_sql")" = 'High slice=O,Low slice=O,Parent chain=D,foreign_table=A,source=R,z_view=O'

trigger_local_filter='{
  "schema":{"includes":"trigger_fixture"},
  "table":{"excludes":"z_view"},
  "trigger":{"excludes":"source_replica"}
}'
trigger_local_plan=$(dbadmin triggers disable trigger_fixture trigger_outside --filters - <<<"$trigger_local_filter")
[[ "$trigger_local_plan" == *'"table":"Low slice"'* &&
   "$trigger_local_plan" == *'"table":"foreign_table","name":"foreign_note","previous":"always","mode":"disabled"'* &&
   "$trigger_local_plan" != *'"High slice"'* &&
   "$trigger_local_plan" != *'"name":"source_replica"'* ]]
test "$(database -c "$trigger_states_sql")" = 'High slice=O,Low slice=D,Parent chain=D,foreign_table=D,source=R,z_view=O'

trigger_source_filter='{"explicit":true,"trigger":{"identities":["\"trigger_fixture\".\"source\".\"source_replica\""]}}'
trigger_source_plan=$(dbadmin triggers disable trigger_fixture --filters - <<<"$trigger_source_filter")
[[ "$trigger_source_plan" == *'"name":"source_replica","previous":"replica","mode":"disabled"'* ]]

database <<'SQL' >/dev/null
INSERT INTO trigger_fixture."Parent chain" (id, note) VALUES (4, 'local'), (14, 'remote');
SQL
test "$(database -c 'SELECT id, note FROM trigger_fixture."Parent chain" ORDER BY id')" = $'4|local\n14|triggered'
if trigger_error=$(database -c 'INSERT INTO trigger_fixture.source VALUES (8, 999, NULL)' 2>&1); then
    echo 'The trigger operation unexpectedly stopped enforcement of a foreign key.' >&2
    exit 1
fi
[[ "$trigger_error" == *'violates foreign key constraint'* ]]
test "$(database -c "$trigger_internal_sql")" = "$trigger_internal"

trigger_restore_filter='{"explicit":true,"table":["Parent chain","Low slice","foreign_table","source"],"table_dependencies":true}'
database -c 'ALTER TABLE ONLY trigger_fixture.source ENABLE REPLICA TRIGGER source_replica' >/dev/null
trigger_restore_plan=$(dbadmin triggers enable trigger_fixture --filters - <<<"$trigger_restore_filter")
[[ "$trigger_restore_plan" == *'"name":"source_replica","previous":"replica","mode":"enabled"'* ]]
test "$(dbadmin triggers enable trigger_fixture --filters - <<<"$trigger_restore_filter")" = '[]'
test "$(database -c "$trigger_states_sql")" = 'High slice=O,Low slice=O,Parent chain=O,foreign_table=O,source=O,z_view=O'
test "$(database -c "$trigger_internal_sql")" = "$trigger_internal"

database -c 'DROP SCHEMA trigger_fixture, trigger_outside CASCADE; DROP SERVER trigger_mode_unused' >/dev/null 2>&1
if [[ "$trigger_fdw_existing" == f ]]; then
    database -c 'DROP EXTENSION postgres_fdw' >/dev/null
fi
echo 'PostgreSQL bulk trigger modes, dry run, partition scopes, foreign tables and rollback passed.'
