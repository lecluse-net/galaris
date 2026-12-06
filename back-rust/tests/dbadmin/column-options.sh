# Run inside the DbAdmin PostgreSQL test harness with its database and dbadmin helpers.

(
column_fdw_existing=$(database -c "SELECT EXISTS (SELECT FROM pg_extension WHERE extname = 'postgres_fdw')")
database <<'SQL' >/dev/null
CREATE SCHEMA column_option_fixture;
CREATE EXTENSION IF NOT EXISTS postgres_fdw;
CREATE SERVER column_option_server FOREIGN DATA WRAPPER postgres_fdw OPTIONS (dbname 'synthetic');
CREATE TABLE column_option_fixture.records (id integer PRIMARY KEY, payload text NOT NULL);
CREATE TABLE column_option_fixture.z_root (id integer NOT NULL, payload text) PARTITION BY RANGE (id);
CREATE TABLE column_option_fixture.a_default PARTITION OF column_option_fixture.z_root FOR VALUES FROM (0) TO (10);
CREATE TABLE column_option_fixture.b_tuned PARTITION OF column_option_fixture.z_root FOR VALUES FROM (10) TO (20);
CREATE FOREIGN TABLE column_option_fixture.remote (id integer, payload text) SERVER column_option_server;
ALTER TABLE ONLY column_option_fixture.records ALTER COLUMN payload SET STORAGE EXTERNAL;
ALTER TABLE ONLY column_option_fixture.records ALTER COLUMN payload SET COMPRESSION pglz;
ALTER TABLE ONLY column_option_fixture.records ALTER COLUMN payload SET STATISTICS 123;
ALTER TABLE ONLY column_option_fixture.records ALTER COLUMN payload SET (n_distinct=-0.25, n_distinct_inherited=8);
ALTER TABLE ONLY column_option_fixture.z_root ALTER COLUMN payload SET STORAGE EXTERNAL;
ALTER TABLE ONLY column_option_fixture.z_root ALTER COLUMN payload SET COMPRESSION pglz;
ALTER TABLE ONLY column_option_fixture.z_root ALTER COLUMN payload SET STATISTICS 222;
ALTER TABLE ONLY column_option_fixture.b_tuned ALTER COLUMN payload SET STORAGE MAIN;
ALTER TABLE ONLY column_option_fixture.b_tuned ALTER COLUMN payload SET COMPRESSION lz4;
ALTER TABLE ONLY column_option_fixture.b_tuned ALTER COLUMN payload SET STATISTICS 0;
ALTER FOREIGN TABLE ONLY column_option_fixture.remote ALTER COLUMN payload SET STORAGE EXTERNAL;
ALTER FOREIGN TABLE ONLY column_option_fixture.remote ALTER COLUMN payload SET STATISTICS 42;
ALTER FOREIGN TABLE ONLY column_option_fixture.remote ALTER COLUMN payload SET (n_distinct=4);
INSERT INTO column_option_fixture.records VALUES (1, repeat('fixture-', 1000));
INSERT INTO column_option_fixture.z_root VALUES (1, 'default row'), (11, 'tuned row');
SQL

column_snapshot=$(dbadmin ddl export column_option_fixture)
column_archive=$(dbadmin backup save column_option_fixture)
[[ "$column_snapshot" == *'"statistics_target": 123'* && "$column_snapshot" == *'"storage": "external"'* ]]
[[ "$column_snapshot" != *'pg_attver'* ]]

catalogue_state="SELECT c.relname, a.attstorage, a.attcompression, a.attstattarget,
    (SELECT option_value FROM pg_options_to_table(a.attoptions) WHERE option_name = 'n_distinct'),
    (SELECT option_value FROM pg_options_to_table(a.attoptions) WHERE option_name = 'n_distinct_inherited')
  FROM pg_class c JOIN pg_attribute a ON c.oid = a.attrelid
  JOIN pg_namespace n ON n.oid = c.relnamespace
  WHERE n.nspname = 'column_option_fixture' AND a.attname = 'payload' ORDER BY c.relname"
expected_state=$'a_default|x||||\nb_tuned|m|l|0||\nrecords|e|p|123|-0.25|8\nremote|e||42|4|\nz_root|e|p|222||'
test "$(database -c "$catalogue_state")" = "$expected_state"

with_column_options() {
    database -v "doc=$column_snapshot" -v "relation=$1" -v "options=$2" <<'SQL'
SELECT jsonb_set(:'doc'::jsonb, ARRAY['schemas','column_option_fixture','tables',:'relation',
                  'columns',(ordinality - 1)::text,'options'], :'options'::jsonb)
FROM jsonb_array_elements(:'doc'::jsonb #> ARRAY['schemas','column_option_fixture','tables',:'relation','columns'])
     WITH ORDINALITY AS c(definition, ordinality)
WHERE definition->>'name' = 'payload';
SQL
}

column_reset=$(with_column_options records '{"storage":"default","compression":"default","statistics_target":-1,
    "planner_options":{"n_distinct":null}}')
reset_preview=$(dbadmin ddl diff - <<<"$column_reset")
[[ "$reset_preview" == *'SET STORAGE DEFAULT'* && "$reset_preview" == *'SET STATISTICS DEFAULT'* ]]
test "$(database -c "$catalogue_state")" = "$expected_state"
dbadmin ddl apply - <<<"$column_reset" >/dev/null
test "$(database -c "$catalogue_state" | sed -n '/^records/p')" = 'records|x||||8'
test "$(database -c 'SELECT length(payload) FROM column_option_fixture.records')" = 8000
[[ "$(dbadmin ddl apply - <<<"$column_reset")" == *'"steps": []'* ]]

column_invalid=$(with_column_options records '{"storage":"main","planner_options":{"n_distinct":"-2"}}')
if column_error=$(dbadmin ddl apply - <<<"$column_invalid" 2>&1); then
    echo 'DbAdmin unexpectedly accepted an invalid planner option.' >&2
    exit 1
fi
[[ "$column_error" == *'SQLSTATE 22023'* && "$column_error" == *'payload'* ]]
test "$(database -c "$catalogue_state" | sed -n '/^records/p')" = 'records|x||||8'
dbadmin ddl apply - <<<"$column_snapshot" >/dev/null
test "$(database -c "$catalogue_state")" = "$expected_state"

column_filtered=$(with_column_options z_root '{"storage":"plain"}')
column_filtered="${column_filtered%\}}, \"filters\":{\"explicit\":true,\"table\":\"z_root\"}}"
dbadmin ddl apply - <<<"$column_filtered" >/dev/null
test "$(database -c "$catalogue_state")" = "${expected_state/z_root|e|/z_root|p|}"
dbadmin ddl apply - <<<"$column_snapshot" >/dev/null

column_type_change=$(database -v "doc=$column_snapshot" <<'SQL'
SELECT (jsonb_set(:'doc'::jsonb, '{schemas,column_option_fixture,tables,records,columns,1,data_type}',
                  '"character varying(12000)"') #- '{schemas,column_option_fixture,tables,records,columns,1,options}');
SQL
)
dbadmin ddl apply - --prune <<<"$column_type_change" >/dev/null
test "$(database -c "$catalogue_state")" = "$expected_state"
test "$(database -c 'SELECT length(payload) FROM column_option_fixture.records')" = 8000
[[ "$(dbadmin ddl apply - --prune <<<"$column_type_change")" == *'"steps": []'* ]]

database -c 'DROP SCHEMA column_option_fixture CASCADE' >/dev/null 2>&1
dbadmin ddl apply - <<<"$column_snapshot" >/dev/null
test "$(dbadmin ddl export column_option_fixture)" = "$column_snapshot"
test "$(database -c "$catalogue_state")" = "$expected_state"

database -c 'DROP SCHEMA column_option_fixture CASCADE' >/dev/null 2>&1
dbadmin backup restore - <<<"$column_archive" >/dev/null
test "$(dbadmin ddl export column_option_fixture)" = "$column_snapshot"
test "$(database -c "$catalogue_state")" = "$expected_state"
test "$(database -c 'SELECT length(payload) FROM column_option_fixture.records')" = 8000
test "$(database -c 'SELECT payload FROM column_option_fixture.z_root ORDER BY id')" = $'default row\ntuned row'

database <<'SQL' >/dev/null
CREATE SCHEMA column_options_enum_type;
CREATE SCHEMA column_options_enum_rows;
CREATE TYPE column_options_enum_type.phase AS ENUM ('ready', 'retired', 'closed');
CREATE TABLE column_options_enum_rows.items (
    id integer, phases column_options_enum_type.phase[]
) PARTITION BY RANGE (id);
CREATE TABLE column_options_enum_rows.active PARTITION OF column_options_enum_rows.items FOR VALUES FROM (0) TO (10);
CREATE TABLE column_options_enum_rows.future PARTITION OF column_options_enum_rows.items FOR VALUES FROM (10) TO (20);
ALTER TABLE ONLY column_options_enum_rows.items ALTER COLUMN phases SET STORAGE EXTERNAL;
ALTER TABLE ONLY column_options_enum_rows.items ALTER COLUMN phases SET COMPRESSION pglz;
ALTER TABLE ONLY column_options_enum_rows.active ALTER COLUMN phases SET STORAGE MAIN;
ALTER TABLE ONLY column_options_enum_rows.active ALTER COLUMN phases SET COMPRESSION lz4;
ALTER TABLE ONLY column_options_enum_rows.active ALTER COLUMN phases SET STATISTICS 17;
ALTER TABLE ONLY column_options_enum_rows.active ALTER COLUMN phases SET (n_distinct=3);
INSERT INTO column_options_enum_rows.items VALUES
    (1, ARRAY['retired']::column_options_enum_type.phase[]),
    (11, ARRAY['closed']::column_options_enum_type.phase[]);
SQL
enum_catalogue_state="SELECT c.relname, a.attstorage, a.attcompression, a.attstattarget,
    (SELECT option_value FROM pg_options_to_table(a.attoptions) WHERE option_name = 'n_distinct')
  FROM pg_class c JOIN pg_attribute a ON c.oid = a.attrelid
  JOIN pg_namespace n ON n.oid = c.relnamespace
  WHERE n.nspname = 'column_options_enum_rows' AND a.attname = 'phases' ORDER BY c.relname"
enum_expected_state=$'active|m|l|17|3\nfuture|x|||\nitems|e|p||'
test "$(database -c "$enum_catalogue_state")" = "$enum_expected_state"
enum_snapshot=$(dbadmin ddl export column_options_enum_type column_options_enum_rows)
enum_change=$(database -v "doc=$enum_snapshot" <<'SQL'
SELECT jsonb_set(:'doc'::jsonb, '{schemas,column_options_enum_type,enums,phase,values}', '["closed","ready"]')
    || '{"enum_mappings":{"column_options_enum_type":{"phase":{"retired":"ready"}}}}'::jsonb;
SQL
)
dbadmin ddl apply - <<<"$enum_change" >/dev/null
test "$(database -c "$enum_catalogue_state")" = "$enum_expected_state"
test "$(database -c 'SELECT phases FROM column_options_enum_rows.items ORDER BY id')" = $'{ready}\n{closed}'
[[ "$(dbadmin ddl apply - <<<"$enum_change")" == *'"steps": []'* ]]

enum_type_only=$(dbadmin ddl export column_options_enum_type)
enum_reorder=$(database -v "doc=$enum_type_only" <<'SQL'
SELECT jsonb_set(:'doc'::jsonb, '{schemas,column_options_enum_type,enums,phase,values}', '["ready","closed"]')
    || '{"enum_mappings":{"column_options_enum_type":{"phase":{}}}}'::jsonb;
SQL
)
dbadmin ddl apply - <<<"$enum_reorder" >/dev/null
test "$(database -c "$enum_catalogue_state")" = "$enum_expected_state"
test "$(database -c 'SELECT phases FROM column_options_enum_rows.items ORDER BY id')" = $'{ready}\n{closed}'
database -c 'DROP SCHEMA column_options_enum_rows, column_options_enum_type, column_option_fixture CASCADE;
    DROP SERVER column_option_server' >/dev/null 2>&1
if [[ "$column_fdw_existing" == f ]]; then
    database -c 'DROP EXTENSION postgres_fdw' >/dev/null
fi
echo 'PostgreSQL column storage, compression and statistics round trip, filtering, type changes, reset and rollback passed.'
)
