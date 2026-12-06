# Run inside the DbAdmin PostgreSQL test harness with its database and dbadmin helpers.

database <<'SQL' >/dev/null
CREATE SCHEMA protocol_event_state;
CREATE TABLE protocol_event_state.audit(tag text, object_name text);
CREATE FUNCTION protocol_event_state.audit_changes() RETURNS event_trigger LANGUAGE plpgsql
AS $$
BEGIN
    INSERT INTO protocol_event_state.audit
       SELECT tg_tag, command.object_identity FROM pg_event_trigger_ddl_commands() command
       WHERE command.schema_name = 'protocol_event_replay';
END
$$;
CREATE FUNCTION protocol_event_state.quiet_login() RETURNS event_trigger LANGUAGE plpgsql
AS $$ BEGIN RETURN; END $$;
CREATE EVENT TRIGGER "Fixture login guard" ON login EXECUTE FUNCTION protocol_event_state.quiet_login();
CREATE ROLE protocol_event_owner SUPERUSER NOLOGIN;
SQL
event_target=$(cat <<'JSON'
{
  "schemas":{"protocol_event_replay":{"tables":{"staged":{"persistence":"p","columns":[
    {"name":"id","data_type":"integer","nullable":true,"default":null,"identity":"","generated":false,"collation":null,"comment":null}
  ],"comment":null}},"objects":{}}},
  "event_triggers":{"Fixture event, audit":{"event":"ddl_command_end",
    "function":{"schema":"protocol_event_state","name":"audit_changes"},"tags":["create table"],
    "mode":"always","owner":"protocol_event_owner","comment":"Synthetic DbAdmin event"}}
}
JSON
)
event_preview=$(dbadmin ddl diff - <<<"$event_target")
[[ "$event_preview" == *'CREATE TABLE'*'CREATE EVENT TRIGGER'*'ENABLE ALWAYS'* ]]
test "$(database -c "SELECT to_regnamespace('protocol_event_replay') IS NULL")" = t
dbadmin ddl apply - <<<"$event_target" >/dev/null
[[ "$(dbadmin ddl diff - <<<"$event_target")" == *'"steps": []'* ]]
test "$(database -c 'SELECT count(*) FROM protocol_event_state.audit')" = 0
test "$(database -c "SELECT evtevent, evtenabled, evtowner::regrole, array_to_string(evttags, ','), obj_description(oid, 'pg_event_trigger') FROM pg_event_trigger WHERE evtname = 'Fixture event, audit'")" = 'ddl_command_end|A|protocol_event_owner|CREATE TABLE|Synthetic DbAdmin event'

event_filter='{"explicit":true,"event-trigger":"Fixture event, audit"}'
event_snapshot=$(dbadmin ddl export --filters - <<<"$event_filter")
[[ "$event_snapshot" == *'"event_triggers"'*'"Fixture event, audit"'* && "$event_snapshot" != *'"Fixture login guard"'* ]]
[[ "$(dbadmin ddl diff - <<<"$event_snapshot")" == *'"steps": []'* ]]
event_oid=$(database -c "SELECT oid FROM pg_event_trigger WHERE evtname = 'Fixture event, audit'")
schema_snapshot=$(dbadmin ddl export protocol_event_replay)
[[ "$schema_snapshot" != *'"event_triggers"'* ]]
event_archive=$(dbadmin backup save protocol_event_replay)
[[ "$event_archive" != *'"event_triggers"'* ]]
database -c 'CREATE TABLE protocol_event_replay.visible(id integer)' >/dev/null
test "$(database -c 'SELECT tag, object_name FROM protocol_event_state.audit')" = 'CREATE TABLE|protocol_event_replay.visible'
database -c 'DROP SCHEMA protocol_event_replay CASCADE' >/dev/null 2>&1
dbadmin backup restore - <<<"$event_archive" >/dev/null
test "$(dbadmin ddl export --filters - <<<"$event_filter")" = "$event_snapshot"
test "$(database -c "SELECT oid FROM pg_event_trigger WHERE evtname = 'Fixture event, audit'")" = "$event_oid"
test "$(database -c 'SELECT object_name FROM protocol_event_state.audit ORDER BY object_name')" = $'protocol_event_replay.staged\nprotocol_event_replay.visible'

if event_failure=$(dbadmin ddl apply - <<<'{"schemas":{"protocol_event_rollback":{"tables":{},"objects":{}}},"event_triggers":{"Fixture invalid callback":{"event":"ddl_command_end","function":{"schema":"protocol_event_state","name":"missing_callback"}}}}' 2>&1); then
    echo 'DbAdmin unexpectedly accepted an invalid event-trigger callback.' >&2
    exit 1
fi
[[ "$event_failure" == *'SQLSTATE 42883'* ]]
test "$(database -c "SELECT to_regnamespace('protocol_event_rollback') IS NULL")" = t
test "$(dbadmin ddl export --filters - <<<"$event_filter")" = "$event_snapshot"

event_disabled=${event_snapshot/'"mode": "always"'/'"mode": "disabled"'}
test "$event_disabled" != "$event_snapshot"
dbadmin ddl apply - <<<"$event_disabled" >/dev/null
database -c 'CREATE TABLE protocol_event_replay.silent(id integer)' >/dev/null
test "$(database -c 'SELECT count(*) FROM protocol_event_state.audit')" = 2
dbadmin ddl apply - <<<"$event_snapshot" >/dev/null
test "$(database -c "SELECT oid FROM pg_event_trigger WHERE evtname = 'Fixture event, audit'")" = "$event_oid"

event_replace='{"schemas":{},"event_triggers":{"Fixture event, audit":{"event":"ddl_command_end","function":{"schema":"protocol_event_state","name":"audit_changes"},"tags":["ALTER TABLE"],"mode":"replica","comment":"Replacement trigger"}}}'
if event_failure=$(dbadmin ddl apply - <<<"$event_replace" 2>&1); then
    echo 'DbAdmin unexpectedly replaced an event trigger without --prune.' >&2
    exit 1
fi
[[ "$event_failure" == *'requires --prune'* ]]
dbadmin ddl apply - --prune <<<"$event_replace" >/dev/null
test "$(database -c "SELECT evtenabled, evtowner::regrole, array_to_string(evttags, ',') FROM pg_event_trigger WHERE evtname = 'Fixture event, audit'")" = 'R|protocol_event_owner|ALTER TABLE'
database -c 'ALTER TABLE protocol_event_replay.staged ADD COLUMN ordinary integer' >/dev/null
test "$(database -c 'SELECT count(*) FROM protocol_event_state.audit')" = 2
database -c 'SET session_replication_role = replica; ALTER TABLE protocol_event_replay.staged ADD COLUMN replica_only integer' >/dev/null
test "$(database -c "SELECT count(*) FROM protocol_event_state.audit WHERE tag = 'ALTER TABLE'")" = 1

event_remove='{"schemas":{},"filters":{"explicit":true,"event-trigger":"Fixture event, audit"},"remove_event_triggers":["Fixture event, audit"]}'
if dbadmin ddl apply - <<<"$event_remove" >/dev/null 2>&1; then
    echo 'DbAdmin unexpectedly removed an event trigger without --prune.' >&2
    exit 1
fi
dbadmin ddl apply - --prune <<<"$event_remove" >/dev/null
test "$(database -c "SELECT count(*) FROM pg_event_trigger WHERE evtname = 'Fixture event, audit'")" = 0
test "$(database -c "SELECT count(*) FROM pg_event_trigger WHERE evtname = 'Fixture login guard'")" = 1

database <<'SQL' >/dev/null
CREATE SCHEMA protocol_event_rename;
CREATE TABLE protocol_event_rename.predecessor (id integer);
CREATE SEQUENCE protocol_event_state.simulation_calls;
CREATE FUNCTION protocol_event_state.count_ddl_calls() RETURNS event_trigger
LANGUAGE plpgsql AS $$
BEGIN
    PERFORM nextval('protocol_event_state.simulation_calls');
END;
$$;
CREATE EVENT TRIGGER protocol_event_simulation ON ddl_command_start
WHEN TAG IN ('ALTER TABLE','CREATE EXTENSION','CREATE SCHEMA','CREATE TABLE')
EXECUTE FUNCTION protocol_event_state.count_ddl_calls();
SQL

event_rename=$(cat <<'JSON'
{
  "schemas": {"protocol_event_rename": {"tables": {"successor": {"persistence":"p","columns": [
    {"name":"id","data_type":"integer","nullable":true,"default":null,"identity":"","generated":false,"collation":null,"comment":null}
  ],"comment":null}},"objects":{}}},
  "renames": [{"kind":"table","schema":"protocol_event_rename","from":"predecessor","to":"successor"}]
}
JSON
)
event_rename_veto="${event_rename%\}}, \"listeners\": [
  {\"name\":\"block-rename\",\"selector\":{\"action\":\"rename\",\"sender\":\"table\"},\"effect\":\"no-exec\"}
]}"
if event_failure=$(dbadmin ddl apply - <<<"$event_rename_veto" 2>&1); then
    echo 'DbAdmin unexpectedly accepted a listener veto on a rename.' >&2
    exit 1
fi
if [[ "$event_failure" != *'block-rename'* ]]; then
    printf 'Unexpected rename veto failure.\n%s\n' "$event_failure" >&2
    exit 1
fi
test "$(database -c 'SELECT NOT is_called FROM protocol_event_state.simulation_calls')" = t

dbadmin ddl models >/dev/null
test "$(database -c 'SELECT NOT is_called FROM protocol_event_state.simulation_calls')" = t
[[ "$(dbadmin ddl diff - <<<"$event_rename")" == *'RENAME TO'* ]]
test "$(database -c "SELECT NOT is_called AND to_regclass('protocol_event_rename.predecessor') IS NOT NULL
    AND to_regclass('protocol_event_rename.successor') IS NULL FROM protocol_event_state.simulation_calls")" = t

[[ "$(dbadmin ddl apply - <<<"$event_rename")" == *'RENAME TO'* ]]
test "$(database -c "SELECT is_called AND last_value=1 AND to_regclass('protocol_event_rename.predecessor') IS NULL
    AND to_regclass('protocol_event_rename.successor') IS NOT NULL FROM protocol_event_state.simulation_calls")" = t
[[ "$(dbadmin ddl apply - <<<"$event_rename")" == *'"steps": []'* ]]
test "$(database -c 'SELECT last_value FROM protocol_event_state.simulation_calls')" = 1

database <<'SQL' >/dev/null
DROP EVENT TRIGGER protocol_event_simulation;
DROP EVENT TRIGGER "Fixture login guard";
DROP SCHEMA protocol_event_rename CASCADE;
DROP SCHEMA protocol_event_replay CASCADE;
DROP SCHEMA protocol_event_state CASCADE;
DROP ROLE protocol_event_owner;
SQL
echo 'PostgreSQL event trigger modes, guarded rollback, model export and single firing on rename passed.'
