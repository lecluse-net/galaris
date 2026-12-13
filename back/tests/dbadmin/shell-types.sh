# Run inside the DbAdmin PostgreSQL test harness with its database and dbadmin helpers.

database <<'SQL' >/dev/null
CREATE SCHEMA shelltype_fixture;
CREATE ROLE "shelltype owner" NOLOGIN;
CREATE TYPE shelltype_fixture."Token ""draft""";
CREATE FUNCTION shelltype_fixture.token_out(shelltype_fixture."Token ""draft""")
RETURNS cstring LANGUAGE internal AS 'int4out';
ALTER TYPE shelltype_fixture."Token ""draft""" OWNER TO "shelltype owner";
COMMENT ON TYPE shelltype_fixture."Token ""draft""" IS 'keep the owner''s note';
CREATE TYPE shelltype_fixture.from_extension;
ALTER EXTENSION plpgsql ADD TYPE shelltype_fixture.from_extension;
SQL

shelltype_snapshot=$(dbadmin ddl export shelltype_fixture)
shelltype_archive=$(dbadmin backup save shelltype_fixture)
shelltype_filters='{"explicit":true,"shell-type":"Token \"draft\""}'
shelltype_filtered=$(dbadmin ddl export shelltype_fixture --filters - <<<"$shelltype_filters")
shelltype_filtered_archive=$(dbadmin backup save shelltype_fixture --filters - <<<"$shelltype_filters")
[[ "$shelltype_snapshot" == *'"kind": "shell-type"'* &&
   "$shelltype_snapshot" == *'"owner": "shelltype owner"'* &&
   "$shelltype_snapshot" == *'"kind": "function"'* &&
   "$shelltype_snapshot" != *'"name": "from_extension"'* &&
   "$shelltype_filtered" == *'"kind": "shell-type"'* &&
   "$shelltype_filtered" != *'"kind": "function"'* ]]
database <<'SQL' >/dev/null
ALTER EXTENSION plpgsql DROP TYPE shelltype_fixture.from_extension;
DROP TYPE shelltype_fixture.from_extension;
SQL

shelltype_oid=$(database -c "SELECT oid FROM pg_type WHERE typnamespace = 'shelltype_fixture'::regnamespace AND NOT typisdefined")
shelltype_routine_oid=$(database -c "SELECT oid FROM pg_proc WHERE pronamespace = 'shelltype_fixture'::regnamespace")
database -c 'COMMENT ON TYPE shelltype_fixture."Token ""draft""" IS NULL' >/dev/null
dbadmin ddl apply - <<<"$shelltype_snapshot" >/dev/null
test "$(dbadmin ddl export shelltype_fixture)" = "$shelltype_snapshot"
[[ "$(dbadmin ddl apply - <<<"$shelltype_snapshot")" == *'"steps": []'* ]]

shelltype_renamed=${shelltype_snapshot//draft/final}
shelltype_rename=$(printf '%s, "renames": [{"kind":"object","schema":"shelltype_fixture","object_kind":"shell-type","from":"Token \\"draft\\"","to":"Token \\"final\\""}]}' "${shelltype_renamed%\}}")
if shelltype_error=$(dbadmin ddl apply - --prune <<<"$shelltype_rename" 2>&1); then
    echo 'DbAdmin unexpectedly renamed an undefined PostgreSQL shell.' >&2
    exit 1
fi
[[ "$shelltype_error" == *'PostgreSQL cannot rename an undefined shell type'* ]]
test "$(dbadmin ddl export shelltype_fixture)" = "$shelltype_snapshot"

shelltype_relocated=${shelltype_snapshot//shelltype_fixture/shelltype_relocated}
shelltype_schema_rename=$(printf '%s, "renames": [{"kind":"schema","from":"shelltype_fixture","to":"shelltype_relocated"}]}' "${shelltype_relocated%\}}")
dbadmin ddl apply - <<<"$shelltype_schema_rename" >/dev/null
test "$(database -c "SELECT oid FROM pg_type WHERE typnamespace = 'shelltype_relocated'::regnamespace AND NOT typisdefined")" = "$shelltype_oid"
test "$(database -c "SELECT oid FROM pg_proc WHERE pronamespace = 'shelltype_relocated'::regnamespace")" = "$shelltype_routine_oid"
test "$(dbadmin ddl export shelltype_relocated)" = "$shelltype_relocated"
[[ "$(dbadmin ddl apply - <<<"$shelltype_schema_rename")" == *'"steps": []'* ]]
database -c 'ALTER SCHEMA shelltype_relocated RENAME TO shelltype_fixture' >/dev/null

database <<'SQL' >/dev/null
CREATE SCHEMA shelltype_consumer;
CREATE FUNCTION shelltype_consumer.token_out(shelltype_fixture."Token ""draft""")
RETURNS cstring LANGUAGE internal AS 'int4out';
SQL
shelltype_removal='{"schemas":{},"remove_schemas":["shelltype_fixture"]}'
if shelltype_error=$(dbadmin ddl apply - --prune <<<"$shelltype_removal" 2>&1); then
    echo 'DbAdmin removed a PostgreSQL shell referenced outside the selected schema.' >&2
    exit 1
fi
[[ "$shelltype_error" == *'SQLSTATE 2BP01'* ]]
test "$(dbadmin ddl export shelltype_fixture)" = "$shelltype_snapshot"
test "$(database -c "SELECT oid FROM pg_proc WHERE pronamespace = 'shelltype_fixture'::regnamespace")" = "$shelltype_routine_oid"

database -c 'DROP SCHEMA shelltype_consumer CASCADE' >/dev/null 2>&1
dbadmin ddl apply - --prune <<<"$shelltype_removal" >/dev/null
test "$(database -c "SELECT to_regnamespace('shelltype_fixture') IS NULL")" = t

dbadmin backup restore - <<<"$shelltype_filtered_archive" >/dev/null
test "$(dbadmin ddl export shelltype_fixture --filters - <<<"$shelltype_filters")" = "$shelltype_filtered"
test "$(database -c "SELECT count(*) FROM pg_proc WHERE pronamespace = 'shelltype_fixture'::regnamespace")" = 0
dbadmin ddl apply - --prune <<<"$shelltype_removal" >/dev/null

dbadmin backup restore - <<<"$shelltype_archive" >/dev/null
test "$(dbadmin ddl export shelltype_fixture)" = "$shelltype_snapshot"
test "$(database -c "SELECT typisdefined, obj_description(oid, 'pg_type') FROM pg_type
                      WHERE typnamespace = 'shelltype_fixture'::regnamespace")" = "f|keep the owner's note"
dbadmin ddl apply - --prune <<<"$shelltype_removal" >/dev/null
database -c 'DROP ROLE "shelltype owner"' >/dev/null

shelltype_promotion_setup() {
    database <<'SQL' >/dev/null
CREATE SCHEMA shelltype_promotion;
CREATE TYPE shelltype_promotion.token;
CREATE FUNCTION shelltype_promotion.token_in(cstring) RETURNS shelltype_promotion.token
LANGUAGE internal IMMUTABLE STRICT AS 'int4in';
CREATE FUNCTION shelltype_promotion.token_out(shelltype_promotion.token) RETURNS cstring
LANGUAGE internal IMMUTABLE STRICT AS 'int4out';
CREATE TYPE shelltype_promotion.enum_placeholder;
CREATE TYPE shelltype_promotion.domain_placeholder;
CREATE TYPE shelltype_promotion.composite_placeholder;
CREATE TYPE shelltype_promotion.range_placeholder;
CREATE TYPE shelltype_promotion.table_placeholder;
CREATE TYPE shelltype_promotion.view_placeholder;
CREATE TYPE shelltype_promotion.matview_placeholder;
CREATE TYPE shelltype_promotion.still_shell;
SQL
}

shelltype_promotion_setup
database -c 'ALTER SCHEMA shelltype_promotion RENAME TO shelltype_promotion_original' >/dev/null
shelltype_promotion_setup
database <<'SQL' >/dev/null
CREATE TYPE shelltype_promotion.token (
    INPUT = shelltype_promotion.token_in, OUTPUT = shelltype_promotion.token_out,
    INTERNALLENGTH = 4, PASSEDBYVALUE, ALIGNMENT = int4
);
CREATE TYPE shelltype_promotion.enum_placeholder AS ENUM ('ready');
CREATE DOMAIN shelltype_promotion.domain_placeholder AS integer;
CREATE TYPE shelltype_promotion.composite_placeholder AS (value integer);
CREATE TYPE shelltype_promotion.range_placeholder AS RANGE (SUBTYPE = integer);
CREATE TABLE shelltype_promotion.table_placeholder (value integer);
CREATE VIEW shelltype_promotion.view_placeholder AS SELECT 1 AS value;
CREATE MATERIALIZED VIEW shelltype_promotion.matview_placeholder AS SELECT 1 AS value;
CREATE SEQUENCE shelltype_promotion.still_shell;
SQL
shelltype_target=$(dbadmin ddl export shelltype_promotion)
database -c 'DROP SCHEMA shelltype_promotion CASCADE' >/dev/null 2>&1
database -c 'ALTER SCHEMA shelltype_promotion_original RENAME TO shelltype_promotion' >/dev/null
database <<'SQL' >/dev/null
COMMENT ON TYPE shelltype_promotion.token IS 'a note from the shell phase';
COMMENT ON TYPE shelltype_promotion.enum_placeholder IS 'a note from the shell phase';
SQL
shelltype_identities="
    SELECT typname, oid FROM pg_type
    WHERE typnamespace = 'shelltype_promotion'::regnamespace
      AND typname IN ('token', 'enum_placeholder', 'domain_placeholder', 'composite_placeholder',
                      'range_placeholder', 'table_placeholder', 'view_placeholder',
                      'matview_placeholder', 'still_shell')
    UNION ALL SELECT proname, oid FROM pg_proc
    WHERE pronamespace = 'shelltype_promotion'::regnamespace AND proname IN ('token_in', 'token_out')
    ORDER BY 1
"
shelltype_original_oids=$(database -c "$shelltype_identities")
shelltype_diff=$(dbadmin ddl diff - <<<"$shelltype_target")
[[ "$shelltype_diff" == *'"blockers": []'* && "$shelltype_diff" != *'DROP TYPE'* ]]
dbadmin ddl apply - <<<"$shelltype_target" >/dev/null
test "$(database -c "$shelltype_identities")" = "$shelltype_original_oids"
test "$(dbadmin ddl export shelltype_promotion)" = "$shelltype_target"
test "$(database -c "SELECT '19'::shelltype_promotion.token::text")" = 19
[[ "$(dbadmin ddl apply - <<<"$shelltype_target")" == *'"steps": []'* ]]
database -c 'DROP SCHEMA shelltype_promotion CASCADE' >/dev/null 2>&1
unset -f shelltype_promotion_setup

echo 'PostgreSQL shell export, filtering, restore, rename refusal, restricted drop and in-place type definition passed.'
