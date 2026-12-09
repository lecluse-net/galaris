# Run inside the DbAdmin PostgreSQL test harness with its database and dbadmin helpers.

database <<'SQL' >/dev/null
CREATE SCHEMA cast_fixture;
CREATE SCHEMA cast_other;
CREATE EXTENSION citext WITH SCHEMA cast_fixture;
CREATE TYPE cast_fixture.signal AS ENUM ('configured', 'pending');
CREATE TYPE cast_other.flag AS ENUM ('configured', 'pending');
CREATE TYPE cast_fixture.measurement AS RANGE (SUBTYPE = numeric);
CREATE CAST (cast_fixture.measurement AS pg_catalog.int8) WITH INOUT;
COMMENT ON CAST (cast_fixture.measurement AS pg_catalog.int8) IS 'explicit range cast';
CREATE FUNCTION cast_fixture.describe(cast_fixture.signal) RETURNS text LANGUAGE sql IMMUTABLE
AS $q$ SELECT CASE WHEN $1 = 'configured'::cast_fixture.signal THEN 'from-config' ELSE 'from-pending' END $q$;
CREATE FUNCTION cast_other.accepts(cast_other.flag) RETURNS text LANGUAGE sql IMMUTABLE
AS $q$ SELECT 'flag:' || $1::text $q$;
CREATE CAST (cast_fixture.signal AS pg_catalog.text)
    WITH FUNCTION cast_fixture.describe(cast_fixture.signal) AS ASSIGNMENT;
CREATE CAST (cast_fixture.signal AS cast_other.flag) WITH INOUT AS IMPLICIT;
CREATE CAST (cast_fixture.citext AS pg_catalog.json) WITHOUT FUNCTION;
COMMENT ON CAST (cast_fixture.signal AS pg_catalog.text) IS 'assignment cast';
COMMENT ON CAST (cast_fixture.signal AS cast_other.flag) IS 'cross-schema cast';
COMMENT ON CAST (cast_fixture.citext AS pg_catalog.json) IS 'binary cast';
CREATE TABLE cast_fixture.labels (saved text DEFAULT (('configured'::cast_fixture.signal)::text));
CREATE TABLE cast_fixture.row_source (amount integer);
CREATE FUNCTION cast_fixture.make_json(cast_fixture.row_source) RETURNS json
LANGUAGE sql IMMUTABLE AS $q$ SELECT json_build_object('amount', ($1).amount) $q$;
CREATE CAST (cast_fixture.row_source AS pg_catalog.json) WITH FUNCTION cast_fixture.make_json(cast_fixture.row_source);
CREATE TABLE cast_fixture.row_defaults (saved json DEFAULT ((ROW(9)::cast_fixture.row_source)::json));
SQL
cast_snapshot=$(dbadmin ddl export cast_fixture cast_other)
cast_archive=$(dbadmin backup save cast_fixture cast_other)
[[ "$cast_snapshot" == *'"assignment cast"'* && "$cast_snapshot" == *'"cross-schema cast"'* &&
   "$cast_snapshot" == *'"binary cast"'* && "$cast_snapshot" == *'"kind": "in-out"'* &&
   "$cast_snapshot" == *'"explicit range cast"'* &&
   "$cast_snapshot" != *'\"cast_fixture\".\"measurement\" AS \"cast_fixture\".\"measurement_multirange\"'* &&
   "$cast_snapshot" != *'\"cast_fixture\".\"citext\" AS \"pg_catalog\".\"text\"'* &&
   "$cast_snapshot" != *'\"pg_catalog\".\"int4\" AS \"pg_catalog\".\"int8\"'* ]]
cast_scoped=$(dbadmin ddl export cast_fixture)
[[ "$cast_scoped" == *'"assignment cast"'* && "$cast_scoped" == *'"binary cast"'* &&
   "$cast_scoped" != *'"cross-schema cast"'* ]]
cast_filter='{"explicit":true,"cast":{"identities":["\"cast_fixture\".\"signal\" AS \"cast_other\".\"flag\""]}}'
cast_selected=$(dbadmin ddl export cast_fixture cast_other --filters - <<<"$cast_filter")
[[ "$cast_selected" == *'"cross-schema cast"'* && "$cast_selected" != *'"assignment cast"'* &&
   "$cast_selected" != *'"binary cast"'* ]]

bad_cast='{
  "schemas":{},
  "casts":{"\"cast_fixture\".\"signal\" AS \"pg_catalog\".\"text\"":{
    "identity":{"source":{"schema":"cast_fixture","name":"signal"},"target":{"schema":"pg_catalog","name":"text"}},
    "method":{"kind":"function","schema":"cast_fixture","name":"missing_conversion","arguments":[{"schema":"cast_fixture","name":"signal"}]},
    "context":"explicit"
  }}
}'
if cast_error=$(dbadmin ddl apply - --prune <<<"$bad_cast" 2>&1); then
    echo 'Invalid cast replacement succeeded.' >&2
    exit 1
fi
[[ "$cast_error" == *'SQLSTATE 42883'* ]]
test "$(dbadmin ddl export cast_fixture cast_other)" = "$cast_snapshot"

database <<'SQL' >/dev/null
DROP CAST (cast_fixture.signal AS cast_other.flag);
CREATE CAST (cast_fixture.signal AS cast_other.flag) WITH INOUT;
COMMENT ON CAST (cast_fixture.citext AS pg_catalog.json) IS 'drift';
SQL
if cast_error=$(dbadmin ddl apply - <<<"$cast_snapshot" 2>&1); then
    echo 'Cast replacement succeeded without prune.' >&2
    exit 1
fi
[[ "$cast_error" == *'requires --prune'* ]]
dbadmin ddl apply - --prune <<<"$cast_snapshot" >/dev/null
test "$(dbadmin ddl export cast_fixture cast_other)" = "$cast_snapshot"
[[ "$(dbadmin ddl apply - <<<"$cast_snapshot")" == *'"steps": []'* ]]
test "$(database -c "SELECT cast_other.accepts('configured'::cast_fixture.signal)")" = 'flag:configured'

remove_cast='{"schemas":{},"remove_casts":[{"source":{"schema":"cast_fixture","name":"citext"},"target":{"schema":"pg_catalog","name":"json"}}]}'
if cast_error=$(dbadmin ddl apply - <<<"$remove_cast" 2>&1); then
    echo 'Cast removal succeeded without prune.' >&2
    exit 1
fi
[[ "$cast_error" == *'Removal needs explicit authorization'* ]]
dbadmin ddl apply - --prune <<<"$remove_cast" >/dev/null
test "$(database -c "SELECT count(*) FROM pg_cast WHERE castsource = 'cast_fixture.citext'::regtype AND casttarget = 'pg_catalog.json'::regtype")" = 0

database -c 'DROP SCHEMA cast_fixture, cast_other CASCADE' >/dev/null 2>&1
dbadmin backup restore - <<<"$cast_archive" >/dev/null
test "$(dbadmin ddl export cast_fixture cast_other)" = "$cast_snapshot"
database -c 'INSERT INTO cast_fixture.labels DEFAULT VALUES' >/dev/null
test "$(database -c 'SELECT saved FROM cast_fixture.labels')" = 'from-config'
test "$(database -c "SELECT '42'::cast_fixture.citext::json")" = 42
database -c 'INSERT INTO cast_fixture.row_defaults DEFAULT VALUES' >/dev/null
test "$(database -c "SELECT saved->>'amount' FROM cast_fixture.row_defaults")" = 9

database <<'SQL' >/dev/null
CREATE SCHEMA cast_late;
CREATE TYPE cast_late.signal AS ENUM ('configured');
CREATE TABLE cast_late.mapping (label text);
CREATE FUNCTION cast_late.describe(cast_late.signal) RETURNS text LANGUAGE sql
RETURN (SELECT label FROM cast_late.mapping LIMIT 1);
CREATE CAST (cast_late.signal AS pg_catalog.text) WITH FUNCTION cast_late.describe(cast_late.signal);
CREATE TABLE cast_late.labels (saved text DEFAULT (('configured'::cast_late.signal)::text));
SQL
cast_late_snapshot=$(dbadmin ddl export cast_late)
database -c 'DROP SCHEMA cast_late CASCADE' >/dev/null 2>&1
if cast_error=$(dbadmin ddl apply - <<<"$cast_late_snapshot" 2>&1); then
    echo 'DbAdmin unexpectedly accepted a cast that was unavailable when table defaults were parsed.' >&2
    exit 1
fi
[[ "$cast_error" == *'SQLSTATE 42883'* ]]
test "$(database -c "SELECT to_regnamespace('cast_late') IS NULL")" = t
database <<'SQL' >/dev/null
CREATE SCHEMA cast_late;
CREATE TABLE cast_late.mapping (label text);
INSERT INTO cast_late.mapping VALUES ('from-mapping');
SQL
dbadmin ddl apply - <<<"$cast_late_snapshot" >/dev/null
database -c 'INSERT INTO cast_late.labels DEFAULT VALUES' >/dev/null
test "$(database -c 'SELECT saved FROM cast_late.labels')" = 'from-mapping'
echo 'PostgreSQL function, binary and INOUT casts, scope, rollback and backup replay passed.'
