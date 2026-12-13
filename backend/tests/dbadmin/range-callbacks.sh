# Run inside the DbAdmin PostgreSQL test harness with its database and dbadmin helpers.

database <<'SQL' >/dev/null
CREATE SCHEMA range_callback_fixture;
CREATE SCHEMA "z range callback support";
CREATE ROLE range_constructor_reader NOLOGIN;
CREATE TYPE range_callback_fixture.span;
CREATE FUNCTION "z range callback support"."canonical, ""discrete"""(range_callback_fixture.span)
RETURNS range_callback_fixture.span LANGUAGE internal IMMUTABLE STRICT AS 'int4range_canonical';
CREATE FUNCTION "z range callback support"."difference, discrete"(integer, integer)
RETURNS double precision LANGUAGE sql IMMUTABLE STRICT
AS 'SELECT $1::double precision - $2::double precision';
CREATE FUNCTION "z range callback support"."difference, discrete"(text, text)
RETURNS double precision LANGUAGE sql IMMUTABLE STRICT AS 'SELECT 0::double precision';
CREATE TYPE range_callback_fixture.span AS RANGE (
    SUBTYPE = integer,
    CANONICAL = "z range callback support"."canonical, ""discrete""",
    SUBTYPE_DIFF = "z range callback support"."difference, discrete"
);
COMMENT ON FUNCTION "z range callback support"."canonical, ""discrete"""(range_callback_fixture.span)
IS 'discrete canonicalization';
COMMENT ON FUNCTION range_callback_fixture.span_multirange() IS 'empty multirange constructor';
REVOKE EXECUTE ON FUNCTION range_callback_fixture.span_multirange() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION range_callback_fixture.span_multirange() TO range_constructor_reader;
CREATE TABLE range_callback_fixture.items (id integer PRIMARY KEY, bounds range_callback_fixture.span);
CREATE INDEX ON range_callback_fixture.items USING gist (bounds);
INSERT INTO range_callback_fixture.items VALUES (1, '[1,2]'), (2, '(4,6]'), (3, 'empty');
SQL

range_callbacks_snapshot=$(dbadmin ddl export range_callback_fixture 'z range callback support')
range_callbacks_archive=$(dbadmin backup save range_callback_fixture 'z range callback support')
range_callbacks_filters='{"explicit":true,"range-type":"span","table":"items","table_dependencies":true}'
range_callbacks_selected=$(dbadmin ddl export range_callback_fixture 'z range callback support' --filters - <<<"$range_callbacks_filters")
range_callbacks_filtered_archive=$(dbadmin backup save range_callback_fixture 'z range callback support' --filters - <<<"$range_callbacks_filters")
[[ "$range_callbacks_snapshot" == *'CANONICAL = '* && "$range_callbacks_snapshot" == *'SUBTYPE_DIFF = '* ]]
[[ "$range_callbacks_selected" == *'"identity_arguments": "integer, integer"'* &&
   "$range_callbacks_selected" != *'"identity_arguments": "text, text"'* &&
   "$range_callbacks_selected" == *'"empty multirange constructor"'* ]]
database -c 'DROP SCHEMA range_callback_fixture, "z range callback support" CASCADE' >/dev/null 2>&1

dbadmin backup restore - <<<"$range_callbacks_archive" >/dev/null
diff -u <(printf '%s\n' "$range_callbacks_snapshot") \
    <(dbadmin ddl export range_callback_fixture 'z range callback support')
test "$(database -c 'SELECT id, bounds::text FROM range_callback_fixture.items ORDER BY id')" = $'1|[1,3)\n2|[5,7)\n3|empty'
test "$(database -c "SELECT '[2,5]'::range_callback_fixture.span::text")" = '[2,6)'
test "$(database -c "
    SELECT r.rngcanonical::oid = '\"z range callback support\".\"canonical, \"\"discrete\"\"\"(range_callback_fixture.span)'::regprocedure
       AND r.rngsubdiff::oid = '\"z range callback support\".\"difference, discrete\"(integer,integer)'::regprocedure
    FROM pg_range r WHERE r.rngtypid = 'range_callback_fixture.span'::regtype
")" = t
[[ "$(dbadmin ddl apply - <<<"$range_callbacks_snapshot")" == *'"steps": []'* ]]
range_callbacks_remove_support='{"schemas":{},"remove_schemas":["z range callback support"]}'
if range_callbacks_error=$(dbadmin ddl apply - --prune <<<"$range_callbacks_remove_support" 2>&1); then
    echo 'DbAdmin removed a callback still used by a range outside the selected schema.' >&2
    exit 1
fi
[[ "$range_callbacks_error" == *'SQLSTATE 2BP01'* ]]
test "$(dbadmin ddl export range_callback_fixture 'z range callback support')" = "$range_callbacks_snapshot"

# Updating an existing callback keeps normal function ordering. The new SQL
# body refers to a table created by the same plan.
database <<'SQL' >/dev/null
CREATE TABLE "z range callback support".adjustments (amount double precision);
CREATE OR REPLACE FUNCTION "z range callback support"."difference, discrete"(integer, integer)
RETURNS double precision LANGUAGE sql IMMUTABLE STRICT
BEGIN ATOMIC
    SELECT $1::double precision - $2::double precision + coalesce(
        (SELECT max(amount) FROM "z range callback support".adjustments), 0
    );
END;
SQL
range_callbacks_changed=$(dbadmin ddl export range_callback_fixture 'z range callback support')
database <<'SQL' >/dev/null
CREATE OR REPLACE FUNCTION "z range callback support"."difference, discrete"(integer, integer)
RETURNS double precision LANGUAGE sql IMMUTABLE STRICT
AS 'SELECT $1::double precision - $2::double precision';
DROP TABLE "z range callback support".adjustments;
SQL
dbadmin ddl apply - <<<"$range_callbacks_changed" >/dev/null
test "$(dbadmin ddl export range_callback_fixture 'z range callback support')" = "$range_callbacks_changed"
database -c 'DROP SCHEMA range_callback_fixture, "z range callback support" CASCADE' >/dev/null 2>&1

dbadmin backup restore - <<<"$range_callbacks_filtered_archive" >/dev/null
test "$(dbadmin ddl export range_callback_fixture 'z range callback support' --filters - <<<"$range_callbacks_filters")" = "$range_callbacks_selected"
test "$(database -c "SELECT '[2,5]'::range_callback_fixture.span::text")" = '[2,6)'
test "$(database -c "SELECT has_function_privilege('range_constructor_reader', 'range_callback_fixture.span_multirange()', 'EXECUTE')")" = t
test "$(database -c "SELECT to_regprocedure('\"z range callback support\".\"difference, discrete\"(text,text)') IS NULL")" = t
database -c 'DROP SCHEMA range_callback_fixture, "z range callback support" CASCADE' >/dev/null 2>&1
database -c 'DROP ROLE range_constructor_reader' >/dev/null

echo 'PostgreSQL range canonical and subtype difference callbacks passed.'
