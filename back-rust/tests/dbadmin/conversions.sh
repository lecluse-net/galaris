# Run inside the DbAdmin PostgreSQL test harness with its database and dbadmin helpers.

database <<'SQL' >/dev/null
CREATE ROLE conversion_owner NOLOGIN;
CREATE SCHEMA "Codec fixtures" AUTHORIZATION conversion_owner;
CREATE SCHEMA "Codec routines";
CREATE FUNCTION "Codec routines"."fixture.convert"(integer, integer, cstring, internal, integer, boolean)
RETURNS integer LANGUAGE C STRICT AS '$libdir/utf8_and_iso8859_1', 'iso8859_1_to_utf8';
CREATE DEFAULT CONVERSION "Codec fixtures"."latin.utf" FOR 'LATIN1' TO 'UTF8'
    FROM "Codec routines"."fixture.convert";
CREATE CONVERSION "Codec fixtures".nondefault_latin FOR 'LATIN1' TO 'UTF8'
    FROM pg_catalog.iso8859_1_to_utf8;
ALTER CONVERSION "Codec fixtures"."latin.utf" OWNER TO conversion_owner;
COMMENT ON CONVERSION "Codec fixtures"."latin.utf" IS 'Synthetic default conversion';
CREATE TABLE "Codec fixtures".samples (id integer PRIMARY KEY, source bytea);
INSERT INTO "Codec fixtures".samples VALUES (1, decode('e9','hex'));
SQL

conversion_baseline=$(dbadmin ddl export 'Codec fixtures' 'Codec routines')
conversion_filter='{"explicit":true,"conversion":"latin.utf"}'
conversion_selected=$(dbadmin ddl export 'Codec fixtures' 'Codec routines' --filters - <<<"$conversion_filter")
[[ "$conversion_baseline" == *'"name": "nondefault_latin"'* && "$conversion_baseline" == *'"name": "fixture.convert"'* ]]
[[ "$conversion_selected" == *'"kind": "conversion"'* && "$conversion_selected" == *"DEFAULT FOR 'LATIN1' TO 'UTF8'"* ]]
[[ "$conversion_selected" == *'\"Codec routines\".\"fixture.convert\"'* && "$conversion_selected" != *'"name": "nondefault_latin"'* ]]
[[ "$conversion_selected" != *'"name": "fixture.convert"'* && "$conversion_selected" != *'"name": "samples"'* ]]
[[ "$(dbadmin ddl diff - <<<"$conversion_baseline")" == *'"steps": []'* ]]
conversion_oid_query="SELECT oid FROM pg_conversion WHERE connamespace = '\"Codec fixtures\"'::regnamespace AND conname = 'latin.utf'"
conversion_oid=$(database -c "$conversion_oid_query")

database <<'SQL' >/dev/null
ALTER CONVERSION "Codec fixtures"."latin.utf" OWNER TO current_user;
COMMENT ON CONVERSION "Codec fixtures"."latin.utf" IS NULL;
SQL
conversion_without_metadata=$(dbadmin ddl export 'Codec fixtures' --filters - <<<"$conversion_filter")
conversion_metadata_plan=$(dbadmin ddl diff - <<<"$conversion_selected")
[[ "$conversion_metadata_plan" == *'ALTER CONVERSION'*'OWNER TO'* && "$conversion_metadata_plan" == *'COMMENT ON CONVERSION'* ]]
dbadmin ddl apply - <<<"$conversion_selected" >/dev/null
test "$(dbadmin ddl export 'Codec fixtures' 'Codec routines')" = "$conversion_baseline"
[[ "$(dbadmin ddl diff - <<<"$conversion_without_metadata")" == *'COMMENT ON CONVERSION'*'IS NULL'* ]]
dbadmin ddl apply - <<<"$conversion_without_metadata" >/dev/null
test "$(dbadmin ddl export 'Codec fixtures' --filters - <<<"$conversion_filter")" = "$conversion_without_metadata"
dbadmin ddl apply - <<<"$conversion_selected" >/dev/null
test "$(database -c "$conversion_oid_query")" = "$conversion_oid"

conversion_bad_routine="${conversion_selected/fixture.convert/missing.convert}"
[[ "$conversion_bad_routine" != "$conversion_selected" ]]
if conversion_error=$(dbadmin ddl apply - --prune <<<"$conversion_bad_routine" 2>&1); then
    echo 'DbAdmin unexpectedly accepted a conversion with a missing routine.' >&2
    exit 1
fi
[[ "$conversion_error" == *'SQLSTATE 42883'* ]]
test "$(database -c "$conversion_oid_query")" = "$conversion_oid"
test "$(dbadmin ddl export 'Codec fixtures' 'Codec routines')" = "$conversion_baseline"

conversion_drop_routine='{"schemas":{"Codec routines":{"tables":{},"objects":{}}},"filters":{"explicit":true,"function":"fixture.convert"}}'
if conversion_error=$(dbadmin ddl apply - --prune <<<"$conversion_drop_routine" 2>&1); then
    echo 'DbAdmin unexpectedly dropped the routine of an existing conversion.' >&2
    exit 1
fi
[[ "$conversion_error" == *'SQLSTATE 2BP01'* ]]
test "$(dbadmin ddl export 'Codec fixtures' 'Codec routines')" = "$conversion_baseline"

conversion_nondefault="${conversion_selected/DEFAULT FOR/FOR}"
conversion_unmanaged_owner="${conversion_nondefault/\"owner\": \"conversion_owner\",/}"
[[ "$conversion_unmanaged_owner" != "$conversion_nondefault" ]]
if conversion_error=$(dbadmin ddl apply - <<<"$conversion_nondefault" 2>&1); then
    echo 'DbAdmin unexpectedly replaced a conversion without prune.' >&2
    exit 1
fi
[[ "$conversion_error" == *'Removal needs explicit authorization'* ]]
conversion_replacement_plan=$(dbadmin ddl diff - --prune <<<"$conversion_nondefault")
[[ "$conversion_replacement_plan" == *'DROP CONVERSION'*'RESTRICT'* && "$conversion_replacement_plan" == *'CREATE CONVERSION'* ]]
dbadmin ddl apply - --prune <<<"$conversion_unmanaged_owner" >/dev/null
test "$(dbadmin ddl export 'Codec fixtures' 'Codec routines' --filters - <<<"$conversion_filter")" = "$conversion_nondefault"
[[ "$(dbadmin ddl apply - <<<"$conversion_nondefault")" == *'"steps": []'* ]]
dbadmin ddl apply - --prune <<<"$conversion_selected" >/dev/null
test "$(dbadmin ddl export 'Codec fixtures' 'Codec routines')" = "$conversion_baseline"

conversion_archive=$(dbadmin backup save 'Codec fixtures' 'Codec routines')
database -c 'DROP SCHEMA "Codec fixtures", "Codec routines" CASCADE' >/dev/null 2>&1
conversion_restore_plan=$(dbadmin ddl diff - <<<"$conversion_baseline")
[[ "$conversion_restore_plan" == *'CREATE DEFAULT CONVERSION'* && "$conversion_restore_plan" == *'CREATE CONVERSION'* ]]
dbadmin backup restore - <<<"$conversion_archive" >/dev/null
test "$(dbadmin ddl export 'Codec fixtures' 'Codec routines')" = "$conversion_baseline"
[[ "$(dbadmin ddl apply - <<<"$conversion_baseline")" == *'"steps": []'* ]]
test "$(database -qAt <<'SQL'
SET search_path = "Codec fixtures", pg_catalog;
SELECT encode(convert(source,'LATIN1','UTF8'),'hex') FROM samples WHERE id = 1;
SQL
)" = c3a9

conversion_oid=$(database -c "$conversion_oid_query")
database -c 'ALTER CONVERSION "Codec fixtures"."latin.utf" RENAME TO "converted.latin"' >/dev/null
conversion_renamed=$(dbadmin ddl export 'Codec fixtures' 'Codec routines')
database -c 'ALTER CONVERSION "Codec fixtures"."converted.latin" RENAME TO "latin.utf"' >/dev/null
conversion_rename="${conversion_renamed%\}}, \"renames\": [
    {\"kind\":\"object\",\"schema\":\"Codec fixtures\",\"object_kind\":\"conversion\",
     \"from\":\"latin.utf\",\"to\":\"converted.latin\"}
]}"
[[ "$(dbadmin ddl diff - <<<"$conversion_rename")" == *'ALTER CONVERSION'*'RENAME TO'* ]]
dbadmin ddl apply - <<<"$conversion_rename" >/dev/null
test "$(dbadmin ddl export 'Codec fixtures' 'Codec routines')" = "$conversion_renamed"
test "$(database -c "${conversion_oid_query/latin.utf/converted.latin}")" = "$conversion_oid"
[[ "$(dbadmin ddl apply - <<<"$conversion_rename")" == *'"steps": []'* ]]

conversion_drop='{"schemas":{"Codec fixtures":{"tables":{},"objects":{}}},"filters":{"explicit":true,"conversion":"converted.latin"}}'
dbadmin ddl apply - --prune <<<"$conversion_drop" >/dev/null
test "$(database -c "${conversion_oid_query/latin.utf/converted.latin}")" = ''
test "$(database -c "${conversion_oid_query/latin.utf/nondefault_latin}")" != ''
echo 'PostgreSQL conversions, qualified routines, default replacement, metadata, rollback, scoped removal and backup replay passed.'
