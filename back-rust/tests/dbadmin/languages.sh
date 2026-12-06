# Run inside the DbAdmin PostgreSQL test harness with its database and dbadmin helpers.

database <<'SQL' >/dev/null
CREATE SCHEMA "Fixture language";
CREATE ROLE protocol_language_owner NOLOGIN;
CREATE ROLE protocol_language_delegate NOLOGIN;
CREATE ROLE protocol_language_consumer NOLOGIN;
CREATE FUNCTION "Fixture language".handler() RETURNS language_handler
    AS '$libdir/plpgsql', 'plpgsql_call_handler' LANGUAGE c;
CREATE FUNCTION "Fixture language".inline(internal) RETURNS void
    AS '$libdir/plpgsql', 'plpgsql_inline_handler' LANGUAGE c;
CREATE FUNCTION "Fixture language".validator(oid) RETURNS void
    AS '$libdir/plpgsql', 'plpgsql_validator' LANGUAGE c;
CREATE TRUSTED LANGUAGE "Fixture PL"
    HANDLER "Fixture language".handler
    INLINE "Fixture language".inline VALIDATOR "Fixture language".validator;
CREATE LANGUAGE protocol_language_detached HANDLER pg_catalog.plpgsql_call_handler;
ALTER LANGUAGE "Fixture PL" OWNER TO protocol_language_owner;
COMMENT ON LANGUAGE "Fixture PL" IS 'A synthetic language with delegated USAGE';
SET ROLE protocol_language_owner;
REVOKE USAGE ON LANGUAGE "Fixture PL" FROM PUBLIC;
GRANT USAGE ON LANGUAGE "Fixture PL" TO protocol_language_delegate WITH GRANT OPTION;
RESET ROLE;
SET ROLE protocol_language_delegate;
GRANT USAGE ON LANGUAGE "Fixture PL" TO protocol_language_consumer;
RESET ROLE;
CREATE FUNCTION "Fixture language".handler(value integer) RETURNS integer
    LANGUAGE "Fixture PL" IMMUTABLE AS $$ BEGIN RETURN value + 1; END $$;
CREATE TABLE "Fixture language".entries(
    value integer,
    result integer GENERATED ALWAYS AS ("Fixture language".handler(value)) STORED
);
INSERT INTO "Fixture language".entries(value) VALUES (41);
SQL

language_filter='{"explicit":true,"language":"Fixture PL"}'
language_snapshot=$(dbadmin ddl export --filters - <<<"$language_filter")
[[ "$language_snapshot" == *'"languages"'*'"Fixture PL"'*'"trusted": true'* ]]
[[ "$language_snapshot" == *'"grantor": "protocol_language_delegate"'* ]]
[[ "$language_snapshot" != *'"protocol_language_detached"'* ]]
[[ "$(dbadmin ddl diff - <<<"$language_snapshot")" == *'"steps": []'* ]]
language_all=$(dbadmin ddl export)
[[ "$language_all" == *'"protocol_language_detached"'* ]]
[[ "$language_all" != *'"plpgsql": {'* && "$language_all" != *'"internal": {'* ]]
language_scoped=$(dbadmin ddl export 'Fixture language')
[[ "$language_scoped" == *'"routine_language": "Fixture PL"'*'"languages"'* ]]
[[ "$language_scoped" != *'"protocol_language_detached"'* ]]
language_oid=$(database -c "SELECT oid FROM pg_language WHERE lanname = 'Fixture PL'")
language_grants=$(database -c "SELECT lanacl::text FROM pg_language WHERE lanname = 'Fixture PL'")
test "$(database -c "SELECT has_language_privilege('protocol_language_consumer', 'Fixture PL', 'USAGE')")" = t

# Replacement leaves live routine identities and grants intact. PostgreSQL keeps
# the effective role chain in the catalog even while the language is untrusted.
untrusted_snapshot=${language_snapshot/'"trusted": true'/'"trusted": false'}
test "$untrusted_snapshot" != "$language_snapshot"
[[ "$(dbadmin ddl diff - <<<"$untrusted_snapshot")" == *'CREATE OR REPLACE LANGUAGE'* ]]
dbadmin ddl apply - <<<"$untrusted_snapshot" >/dev/null
test "$(database -c "SELECT oid || '|' || lanpltrusted FROM pg_language WHERE lanname = 'Fixture PL'")" = "$language_oid|false"
test "$(database -c "SELECT lanacl::text FROM pg_language WHERE lanname = 'Fixture PL'")" = "$language_grants"
test "$(database -c 'SELECT "Fixture language".handler(8)')" = 9
[[ "$(dbadmin ddl diff - <<<"$untrusted_snapshot")" == *'"steps": []'* ]]
language_bad_handler=${untrusted_snapshot/'"name": "handler"'/'"name": "missing_handler"'}
test "$language_bad_handler" != "$untrusted_snapshot"
if language_failure=$(dbadmin ddl apply - <<<"$language_bad_handler" 2>&1); then
    echo 'DbAdmin unexpectedly accepted a missing language handler.' >&2
    exit 1
fi
[[ "$language_failure" == *'SQLSTATE 42883'* ]]
test "$(dbadmin ddl export --filters - <<<"$language_filter")" = "$untrusted_snapshot"

language_archive=$(dbadmin backup save 'Fixture language')
[[ "$language_archive" == *'"Fixture PL"'*'"trusted":false'* ]]
[[ "$language_archive" != *'"protocol_language_detached"'* ]]
language_backup_filter='{"explicit":true,"schema":"Fixture language","table":"%","function":"%"}'
language_filtered_archive=$(dbadmin backup save 'Fixture language' --filters - <<<"$language_backup_filter")
[[ "$language_filtered_archive" == *'"Fixture PL"'*'"trusted":false'* ]]
database -c 'DROP SCHEMA "Fixture language" CASCADE' >/dev/null 2>&1
test "$(database -c "SELECT count(*) FROM pg_language WHERE lanname = 'Fixture PL'")" = 0
dbadmin backup restore - <<<"$language_filtered_archive" >/dev/null
test "$(dbadmin ddl export --filters - <<<"$language_filter")" = "$untrusted_snapshot"
test "$(database -c 'SELECT result FROM "Fixture language".entries')" = 42
test "$(database -c 'SELECT "Fixture language".handler(62)')" = 63
test "$(database -c "SELECT count(*) FROM pg_language WHERE lanname = 'protocol_language_detached'")" = 1
dbadmin ddl apply - <<<"$language_snapshot" >/dev/null
test "$(dbadmin ddl export --filters - <<<"$language_filter")" = "$language_snapshot"
database <<'SQL' >/dev/null
DO LANGUAGE "Fixture PL" $$ BEGIN ASSERT (SELECT result FROM "Fixture language".entries) = 42; END $$;
CREATE SCHEMA "Only use language";
CREATE FUNCTION "Only use language".additional() RETURNS int
    LANGUAGE "Fixture PL" AS $$ BEGIN RETURN 44; END $$;
SQL
language_external=$(dbadmin backup save 'Only use language')
[[ "$language_external" == *'"routine_language":"Fixture PL"'* ]]
[[ "$language_external" != *'"languages"'* ]]

language_removal='{"schemas":{"protocol_language_rollback":{"tables":{},"objects":{}}},"remove_languages":["Fixture PL"]}'
if language_failure=$(dbadmin ddl apply - --prune <<<"$language_removal" 2>&1); then
    echo 'DbAdmin unexpectedly dropped a language still used by routines.' >&2
    exit 1
fi
[[ "$language_failure" == *'SQLSTATE 2BP01'* ]]
test "$(database -c "SELECT to_regnamespace('protocol_language_rollback') IS NULL")" = t
test "$(database -c 'SELECT "Only use language".additional()')" = 44

language_oid=$(database -c "SELECT oid FROM pg_language WHERE lanname = 'Fixture PL'")
language_renamed=${language_snapshot//Fixture PL/Renamed PL}
language_renamed=${language_renamed/#\{/$'{\n  "renames": [{"kind":"language","from":"Fixture PL","to":"Renamed PL"}],'}
[[ "$(dbadmin ddl diff - <<<"$language_renamed")" == *'ALTER LANGUAGE'*'RENAME TO'* ]]
test "$(database -c "SELECT oid FROM pg_language WHERE lanname = 'Fixture PL'")" = "$language_oid"
dbadmin ddl apply - <<<"$language_renamed" >/dev/null
[[ "$(dbadmin ddl apply - <<<"$language_renamed")" == *'"steps": []'* ]]
test "$(database -c "SELECT oid FROM pg_language WHERE lanname = 'Renamed PL'")" = "$language_oid"
test "$(database -c 'SELECT "Only use language".additional()')" = 44

database <<'SQL' >/dev/null
DROP SCHEMA "Only use language" CASCADE;
DROP TABLE "Fixture language".entries;
DROP FUNCTION "Fixture language".handler(integer);
SQL
language_removal='{"schemas":{},"filters":{"explicit":true,"language":"Renamed PL"},"remove_languages":["Renamed PL"]}'
if dbadmin ddl apply - <<<"$language_removal" >/dev/null 2>&1; then
    echo 'DbAdmin unexpectedly removed a language without --prune.' >&2
    exit 1
fi
dbadmin ddl apply - --prune <<<"$language_removal" >/dev/null
[[ "$(dbadmin ddl apply - --prune <<<"$language_removal")" == *'"steps": []'* ]]
test "$(database -c "SELECT count(*) FROM pg_language WHERE lanname = 'Renamed PL'")" = 0
database <<'SQL' >/dev/null
DROP LANGUAGE protocol_language_detached;
DROP SCHEMA "Fixture language" CASCADE;
DROP ROLE protocol_language_consumer, protocol_language_delegate, protocol_language_owner;
SQL
echo 'PostgreSQL language DDL, delegated usage, trusted replacement, backup closure, rename and guarded drop passed.'
