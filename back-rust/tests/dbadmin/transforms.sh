#!/usr/bin/env bash

database <<'SQL' >/dev/null
CREATE SCHEMA protocol_xform;
CREATE SCHEMA "Transform code";
-- SQL functions record the dependency without invoking conversion hooks.
CREATE FUNCTION "Transform code".from_number(input internal) RETURNS internal
    LANGUAGE internal IMMUTABLE STRICT AS 'array_subscript_handler';
CREATE FUNCTION "Transform code".to_number(input internal) RETURNS integer
    LANGUAGE internal IMMUTABLE STRICT AS 'int4recv';
CREATE FUNCTION "Transform code".to_number(input integer) RETURNS integer
    LANGUAGE sql IMMUTABLE STRICT AS 'SELECT input';
CREATE TRANSFORM FOR integer LANGUAGE sql (
    FROM SQL WITH FUNCTION "Transform code".from_number(internal),
    TO SQL WITH FUNCTION "Transform code".to_number(internal)
);
COMMENT ON TRANSFORM FOR integer LANGUAGE sql IS 'Synthetic transform''s comment';
CREATE FUNCTION protocol_xform.read_number(i integer) RETURNS integer
    LANGUAGE sql TRANSFORM FOR TYPE integer IMMUTABLE AS 'SELECT i + 1';
SQL

transform_snapshot=$(dbadmin ddl export protocol_xform 'Transform code')
[[ "$transform_snapshot" == *'"transforms": {'* &&
   "$transform_snapshot" == *'"data_type": {'* &&
   "$transform_snapshot" == *'"from_sql": {'* &&
   "$transform_snapshot" == *'"to_sql": {'* &&
   "$transform_snapshot" == *"Synthetic transform's comment"* ]]
[[ "$(dbadmin ddl apply - <<<"$transform_snapshot")" == *'"steps": []'* ]]
transform_filtered=$(dbadmin ddl export protocol_xform 'Transform code' --filters - <<<'{"explicit":true,"transform":"%int4% LANGUAGE %sql%"}')
[[ "$transform_filtered" == *'"transforms": {'* && "$transform_filtered" != *'"name": "read_number"'* ]]
[[ "$(dbadmin ddl filters - <<<"$transform_filtered")" == *'"transform"'* ]]
[[ "$(dbadmin ddl export protocol_xform)" != *'"transforms": {'* ]]

transform_oid=$(database -c "SELECT oid FROM pg_transform WHERE trftype = 'integer'::regtype AND trflang = (SELECT oid FROM pg_language WHERE lanname = 'sql')")
database -c 'CREATE OR REPLACE TRANSFORM FOR integer LANGUAGE sql (TO SQL WITH FUNCTION "Transform code".to_number(internal))' >/dev/null
database -c 'COMMENT ON TRANSFORM FOR integer LANGUAGE sql IS NULL' >/dev/null
transform_changed=$(dbadmin ddl export protocol_xform 'Transform code')
[[ "$transform_changed" != *'"from_sql": {'* ]]
transform_diff=$(dbadmin ddl diff - <<<"$transform_snapshot")
[[ "$transform_diff" == *'CREATE OR REPLACE TRANSFORM'* && "$transform_diff" == *'COMMENT ON TRANSFORM'* ]]
dbadmin ddl apply - <<<"$transform_snapshot" >/dev/null
test "$(dbadmin ddl export protocol_xform 'Transform code')" = "$transform_snapshot"
test "$(database -c "SELECT oid FROM pg_transform WHERE trftype = 'integer'::regtype AND trflang = (SELECT oid FROM pg_language WHERE lanname = 'sql')")" = "$transform_oid"

transform_remove='{"schemas":{},"remove_transforms":[{"data_type":{"schema":"pg_catalog","name":"int4"},"language":"sql"}]}'
if transform_error=$(dbadmin ddl apply - --prune <<<"$transform_remove" 2>&1); then
    echo 'DbAdmin unexpectedly removed a transform required by a retained function.' >&2
    exit 1
fi
[[ "$transform_error" == *'SQLSTATE 2BP01'* ]]
test "$(database -c 'SELECT protocol_xform.read_number(4)')" = 5

if transform_error=$(dbadmin backup save protocol_xform 2>&1); then
    echo 'DbAdmin unexpectedly backed up a routine without its required transform.' >&2
    exit 1
fi
[[ "$transform_error" == *'requires TRANSFORM FOR'* && "$transform_error" == *'outside the backup scope'* ]]

transform_archive=$(dbadmin backup save protocol_xform 'Transform code')
database -c 'DROP SCHEMA protocol_xform, "Transform code" CASCADE' >/dev/null
dbadmin backup restore - <<<"$transform_archive" >/dev/null
test "$(dbadmin ddl export protocol_xform 'Transform code')" = "$transform_snapshot"
[[ "$(dbadmin ddl apply - <<<"$transform_snapshot")" == *'"steps": []'* ]]
test "$(database -c 'SELECT protocol_xform.read_number(4)')" = 5
database -c 'DROP FUNCTION protocol_xform.read_number(integer)' >/dev/null
dbadmin ddl apply - --prune <<<"$transform_remove" >/dev/null
[[ "$(dbadmin ddl diff - --prune <<<"$transform_remove")" == *'"steps": []'* ]]
echo 'PostgreSQL transforms, overloads, filtered export, replacement, dependencies and backup passed.'
