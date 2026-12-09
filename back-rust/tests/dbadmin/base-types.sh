# Run inside the DbAdmin PostgreSQL test harness with its database and dbadmin helpers.

database <<'SQL' >/dev/null
CREATE SCHEMA basetype_fixture;
CREATE ROLE basetype_reader;
CREATE TYPE basetype_fixture.token;
CREATE FUNCTION basetype_fixture.token_in(cstring) RETURNS basetype_fixture.token
LANGUAGE internal IMMUTABLE STRICT AS 'int4in';
CREATE FUNCTION basetype_fixture.token_out(basetype_fixture.token) RETURNS cstring
LANGUAGE internal IMMUTABLE STRICT AS 'int4out';
CREATE FUNCTION basetype_fixture.token_recv(internal) RETURNS basetype_fixture.token
LANGUAGE internal IMMUTABLE STRICT AS 'int4recv';
CREATE FUNCTION basetype_fixture.token_send(basetype_fixture.token) RETURNS bytea
LANGUAGE internal IMMUTABLE STRICT AS 'int4send';
CREATE FUNCTION basetype_fixture.token_in(text) RETURNS text
LANGUAGE sql IMMUTABLE STRICT AS 'SELECT $1';
CREATE TYPE basetype_fixture.token (
    INPUT = basetype_fixture.token_in, OUTPUT = basetype_fixture.token_out,
    RECEIVE = basetype_fixture.token_recv, SEND = basetype_fixture.token_send,
    INTERNALLENGTH = 4, PASSEDBYVALUE, ALIGNMENT = int4,
    CATEGORY = 'N', DEFAULT = '122', DELIMITER = ';'
);
COMMENT ON TYPE basetype_fixture.token IS 'native scalar type';
COMMENT ON TYPE basetype_fixture._token IS 'generated token array';
REVOKE USAGE ON TYPE basetype_fixture.token FROM PUBLIC;
GRANT USAGE ON TYPE basetype_fixture.token TO basetype_reader WITH GRANT OPTION;
CREATE DOMAIN basetype_fixture.token_domain AS basetype_fixture.token;
CREATE TYPE basetype_fixture.element_container;
CREATE FUNCTION basetype_fixture.container_in(cstring) RETURNS basetype_fixture.element_container
LANGUAGE internal IMMUTABLE STRICT AS 'namein';
CREATE FUNCTION basetype_fixture.container_out(basetype_fixture.element_container) RETURNS cstring
LANGUAGE internal IMMUTABLE STRICT AS 'nameout';
CREATE TYPE basetype_fixture.element_container (
    INPUT = basetype_fixture.container_in, OUTPUT = basetype_fixture.container_out,
    INTERNALLENGTH = 64, ALIGNMENT = int4,
    SUBSCRIPT = pg_catalog.raw_array_subscript_handler,
    ELEMENT = basetype_fixture.token_domain
);
CREATE TABLE basetype_fixture.items (id integer PRIMARY KEY, value basetype_fixture.token, tokens basetype_fixture.token[]);
INSERT INTO basetype_fixture.items VALUES (1, DEFAULT, '{2;7}'), (2, '42', '[0:1]={8;9}');
SQL

basetype_snapshot=$(dbadmin ddl export basetype_fixture)
basetype_archive=$(dbadmin backup save basetype_fixture)
[[ "$basetype_snapshot" == *'"kind": "base-type"'* &&
   "$basetype_snapshot" == *'"native scalar type"'* &&
   "$basetype_snapshot" == *'"generated token array"'* &&
   "$basetype_snapshot" == *'"basetype_reader"'* &&
   "$basetype_snapshot" == *'"delimiter": ";"'* ]]

basetype_filters='{"explicit":true,"base-type":"token","table":"items","table_dependencies":true}'
basetype_filtered=$(dbadmin ddl export basetype_fixture --filters - <<<"$basetype_filters")
[[ "$basetype_filtered" == *'"kind": "base-type"'* &&
   "$basetype_filtered" == *'"identity_arguments": "cstring"'* &&
   "$basetype_filtered" != *'"identity_arguments": "text"'* &&
   "$basetype_filtered" != *'"kind": "domain"'* ]]
basetype_filtered_archive=$(dbadmin backup save basetype_fixture --filters - <<<"$basetype_filters")

basetype_bad_filters='{"explicit":true,"base-type":"token","function":{"excludes":["token\\_out"]}}'
basetype_incomplete=$(dbadmin ddl export basetype_fixture --filters - <<<"$basetype_bad_filters")
basetype_bad=${basetype_incomplete//basetype_fixture/basetype_bad}
if basetype_error=$(dbadmin ddl apply - <<<"$basetype_bad" 2>&1); then
    echo 'DbAdmin completed a base type with a missing output routine.' >&2
    exit 1
fi
[[ "$basetype_error" == *'basetype_bad.token'* && "$basetype_error" == *'SQLSTATE 42883'* ]]
test "$(database -c "SELECT to_regnamespace('basetype_bad') IS NULL")" = t

basetype_oid=$(database -c "SELECT 'basetype_fixture.token'::regtype::oid")
database <<'SQL' >/dev/null
ALTER TYPE basetype_fixture.token SET (RECEIVE = NONE, SEND = NONE);
COMMENT ON TYPE basetype_fixture.token IS 'drift';
REVOKE USAGE ON TYPE basetype_fixture.token FROM basetype_reader;
SQL
dbadmin ddl apply - <<<"$basetype_snapshot" >/dev/null
test "$(database -c "SELECT 'basetype_fixture.token'::regtype::oid")" = "$basetype_oid"
test "$(dbadmin ddl export basetype_fixture)" = "$basetype_snapshot"
[[ "$(dbadmin ddl apply - <<<"$basetype_snapshot")" == *'"steps": []'* ]]

database -c 'DROP SCHEMA basetype_fixture CASCADE' >/dev/null 2>&1
dbadmin ddl apply - <<<"$basetype_snapshot" >/dev/null
test "$(dbadmin ddl export basetype_fixture)" = "$basetype_snapshot"
database -c 'DROP SCHEMA basetype_fixture CASCADE' >/dev/null 2>&1
dbadmin backup restore - <<<"$basetype_archive" >/dev/null
test "$(dbadmin ddl export basetype_fixture)" = "$basetype_snapshot"
test "$(database -c 'SELECT id, value::text, tokens::text FROM basetype_fixture.items ORDER BY id')" = $'1|122|{2;7}\n2|42|[0:1]={8;9}'
test "$(database -c "SELECT typelem::regtype FROM pg_type WHERE oid = 'basetype_fixture.element_container'::regtype")" = 'basetype_fixture.token_domain'

database -c 'DROP SCHEMA basetype_fixture CASCADE' >/dev/null 2>&1
dbadmin backup restore - <<<"$basetype_filtered_archive" >/dev/null
test "$(database -c 'SELECT id, value::text, tokens::text FROM basetype_fixture.items ORDER BY id')" = $'1|122|{2;7}\n2|42|[0:1]={8;9}'
test "$(database -c "SELECT to_regprocedure('basetype_fixture.token_in(text)') IS NULL")" = t
database <<'SQL' >/dev/null
CREATE SCHEMA basetype_consumer;
CREATE TABLE basetype_consumer.keep (value basetype_fixture.token);
INSERT INTO basetype_consumer.keep VALUES ('73');
SQL
basetype_remove='{"schemas":{},"remove_schemas":["basetype_fixture"]}'
if basetype_error=$(dbadmin ddl apply - --prune <<<"$basetype_remove" 2>&1); then
    echo 'Base type removal modified a dependent table outside the selected schema.' >&2
    exit 1
fi
[[ "$basetype_error" == *'SQLSTATE 2BP01'* ]]
test "$(database -c 'SELECT value::text FROM basetype_consumer.keep')" = 73
test "$(database -c 'SELECT count(*) FROM basetype_fixture.items')" = 2
database -c 'DROP SCHEMA basetype_consumer CASCADE' >/dev/null 2>&1
dbadmin ddl apply - --prune <<<"$basetype_remove" >/dev/null
test "$(database -c "SELECT to_regnamespace('basetype_fixture') IS NULL")" = t
database -c 'DROP ROLE basetype_reader' >/dev/null
echo 'PostgreSQL custom base type shell, callbacks, type metadata, filtered restore and transactional rollback passed.'
