# Run inside the DbAdmin PostgreSQL test harness with its database and dbadmin helpers.

database <<'SQL' >/dev/null
CREATE SCHEMA range_guard_type;
CREATE SCHEMA range_guard_routines;
CREATE SCHEMA range_guard_external;
CREATE EXTENSION fuzzystrmatch WITH SCHEMA range_guard_external;
CREATE TYPE range_guard_type.span;
CREATE FUNCTION range_guard_routines.canonical(range_guard_type.span)
RETURNS range_guard_type.span LANGUAGE internal IMMUTABLE STRICT AS 'int4range_canonical';
CREATE FUNCTION range_guard_routines.canonical(text) RETURNS text LANGUAGE sql IMMUTABLE AS 'SELECT $1';
CREATE TYPE range_guard_type.span AS RANGE (
    SUBTYPE = integer,
    CANONICAL = range_guard_routines.canonical,
    MULTIRANGE_TYPE_NAME = range_guard_external.spans
);
SQL

range_guard_original=$(database -c "
    SELECT t.oid, t.typarray, r.rngcanonical::oid, r.rngmultitypid, m.typarray, c.oid
    FROM pg_type t JOIN pg_range r ON r.rngtypid = t.oid
    JOIN pg_type m ON m.oid = r.rngmultitypid
    JOIN pg_cast c ON c.castsource = t.oid AND c.casttarget = m.oid
    WHERE t.oid = 'range_guard_type.span'::regtype
")
test -n "$range_guard_original"
range_guard_type_only='{"schemas":{},"remove_schemas":["range_guard_type"]}'
range_guard_implicit='{
  "schemas":{"range_guard_type":{"tables":{},"objects":{}},"range_guard_routines":{"tables":{},"objects":{}}},
  "filters":{"explicit":true,"range-type":"span"}
}'
range_guard_all='{"schemas":{},"remove_schemas":["range_guard_type","range_guard_routines"]}'
range_guard_explicit='{
  "schemas":{"range_guard_type":{"tables":{},"objects":{}},"range_guard_routines":{"tables":{},"objects":{}}},
  "filters":{"explicit":true,"range-type":"span","function":{
    "identities":["\"range_guard_routines\".\"canonical\"(range_guard_type.span)"]
  }}
}'
for range_guard_target in "$range_guard_type_only" "$range_guard_implicit"; do
    if range_guard_error=$(dbadmin ddl apply - --prune <<<"$range_guard_target" 2>&1); then
        echo 'DbAdmin unexpectedly removed a range without explicit scope for its canonical routine.' >&2
        exit 1
    fi
    [[ "$range_guard_error" == *'SQLSTATE 2BP01'* ]] || { printf '%s\n' "$range_guard_error" >&2; exit 1; }
done
if range_guard_error=$(dbadmin ddl apply - <<<"$range_guard_all" 2>&1); then
    echo 'DbAdmin unexpectedly removed a range cycle without prune authorization.' >&2
    exit 1
fi
[[ "$range_guard_error" == *'Removal needs explicit authorization'* ]]

database <<'SQL' >/dev/null
CREATE TABLE range_guard_external.kept (samples range_guard_external.spans[]);
INSERT INTO range_guard_external.kept VALUES (ARRAY['{[1,2]}'::range_guard_external.spans]);
SQL
if range_guard_error=$(dbadmin ddl apply - --prune <<<"$range_guard_all" 2>&1); then
    echo 'DbAdmin unexpectedly removed a multirange array column in an unselected schema.' >&2
    exit 1
fi
[[ "$range_guard_error" == *'SQLSTATE 2BP01'* ]]
test "$(database -c 'SELECT samples[1]::text FROM range_guard_external.kept')" = '{[1,3)}'
database -c 'DROP TABLE range_guard_external.kept' >/dev/null

# The callback is selected during inspection. A before hook changes the
# live dependencies, so the drop guard must catch the unselected owner.
range_guard_owner='{
  "schemas":{},
  "remove_schemas":["range_guard_type","range_guard_routines"],
  "migrations":[{
    "name":"attach-before-range-drop","schema":"range_guard_type",
    "when":{"change":"remove-object","object":{"kind":"range-type","name":"span"}},
    "before":["ALTER EXTENSION fuzzystrmatch ADD FUNCTION range_guard_routines.canonical(range_guard_type.span)"]
  }]
}'
if range_guard_error=$(dbadmin ddl apply - --prune <<<"$range_guard_owner" 2>&1); then
    echo 'DbAdmin unexpectedly cascaded to the canonical routine’s extension owner.' >&2
    exit 1
fi
[[ "$range_guard_error" == *'SQLSTATE 2BP01'* ]]
test "$(database -c "
    SELECT t.oid, t.typarray, r.rngcanonical::oid, r.rngmultitypid, m.typarray, c.oid
    FROM pg_type t JOIN pg_range r ON r.rngtypid = t.oid
    JOIN pg_type m ON m.oid = r.rngmultitypid
    JOIN pg_cast c ON c.castsource = t.oid AND c.casttarget = m.oid
    WHERE t.oid = 'range_guard_type.span'::regtype
")" = "$range_guard_original"
test "$(database -c "
    SELECT EXISTS (SELECT FROM pg_extension WHERE extname = 'fuzzystrmatch')
       AND NOT EXISTS (
           SELECT FROM pg_depend
           WHERE classid = 'pg_proc'::regclass
             AND objid = 'range_guard_routines.canonical(range_guard_type.span)'::regprocedure
             AND deptype = 'e'
       )
")" = t

database <<'SQL' >/dev/null
CREATE SEQUENCE range_guard_external.ddl_probes;
CREATE FUNCTION range_guard_external.observe_drop() RETURNS event_trigger LANGUAGE plpgsql AS $$
BEGIN
    PERFORM nextval('range_guard_external.ddl_probes');
END;
$$;
CREATE EVENT TRIGGER range_guard_observe_type ON ddl_command_start
WHEN TAG IN ('DROP TYPE') EXECUTE FUNCTION range_guard_external.observe_drop();
SQL
if range_guard_error=$(dbadmin ddl apply - --prune <<<"$range_guard_explicit" 2>&1); then
    echo 'DbAdmin unexpectedly entered a guarded drop with a matching start trigger.' >&2
    exit 1
fi
[[ "$range_guard_error" == *'SQLSTATE 55000'* ]]
test "$(database -c 'SELECT last_value, is_called FROM range_guard_external.ddl_probes')" = '1|f'

range_guard_events_off=$(printf '%s, "migrations": [{
  "name":"remove-with-triggers-off","schema":"range_guard_type",
  "when":{"change":"remove-object","object":{"kind":"range-type","name":"span"}},
  "before":["SELECT set_config($g$event_triggers$g$, $g$off$g$, true)"],
  "after":["DO $g$ BEGIN RAISE EXCEPTION USING ERRCODE = $code$P0001$code$; END $g$"]
}]}' "${range_guard_explicit%\}}")
if range_guard_error=$(dbadmin ddl apply - --prune <<<"$range_guard_events_off" 2>&1); then
    echo 'DbAdmin unexpectedly committed a guarded drop with a failing after hook.' >&2
    exit 1
fi
[[ "$range_guard_error" == *'SQLSTATE P0001'* ]] || { printf '%s\n' "$range_guard_error" >&2; exit 1; }
test "$(database -c 'SELECT last_value, is_called FROM range_guard_external.ddl_probes')" = '1|f'

database <<'SQL' >/dev/null
ALTER EVENT TRIGGER range_guard_observe_type ENABLE REPLICA;
CREATE EVENT TRIGGER range_guard_observe_table ON ddl_command_start
WHEN TAG IN ('DROP TABLE') EXECUTE FUNCTION range_guard_external.observe_drop();
SQL

dbadmin ddl apply - --prune <<<"$range_guard_explicit" >/dev/null
test "$(database -c 'SELECT last_value, is_called FROM range_guard_external.ddl_probes')" = '1|f'
test "$(database -c "
    SELECT to_regtype('range_guard_type.span') IS NULL
       AND to_regtype('range_guard_type.span[]') IS NULL
       AND to_regtype('range_guard_external.spans') IS NULL
       AND to_regtype('range_guard_external.spans[]') IS NULL
       AND NOT EXISTS (SELECT FROM pg_cast WHERE oid = ${range_guard_original##*|})
       AND NOT EXISTS (
           SELECT FROM pg_proc WHERE pronamespace = 'range_guard_type'::regnamespace
       )
       AND (SELECT count(*) FROM pg_proc WHERE pronamespace = 'range_guard_routines'::regnamespace) = 1
       AND range_guard_routines.canonical('unrelated'::text) = 'unrelated'
       AND range_guard_external.levenshtein('port', 'port') = 0
")" = t
[[ "$(dbadmin ddl apply - --prune <<<"$range_guard_explicit")" == *'"steps": []'* ]]
database <<'SQL' >/dev/null
DROP EVENT TRIGGER range_guard_observe_type;
DROP EVENT TRIGGER range_guard_observe_table;
DROP FUNCTION range_guard_external.observe_drop();
DROP SEQUENCE range_guard_external.ddl_probes;
DROP EXTENSION fuzzystrmatch;
DROP FUNCTION range_guard_routines.canonical(text);
DROP SCHEMA range_guard_type, range_guard_routines, range_guard_external;
SQL

echo 'PostgreSQL range cycle removal honors explicit scope and preserves dependents and extension owners.'
