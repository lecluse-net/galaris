# Run inside the DbAdmin PostgreSQL test harness with its database and dbadmin helpers.

database <<'SQL' >/dev/null
CREATE ROLE operator_fixture_owner NOLOGIN;
CREATE SCHEMA protocol_ops AUTHORIZATION operator_fixture_owner;
CREATE SCHEMA "Operator side";
CREATE DOMAIN "Operator side"."Scalar" AS integer;
CREATE FUNCTION protocol_ops.synthetic_eq(int, int) RETURNS boolean
    IMMUTABLE STRICT LANGUAGE sql AS $$ SELECT $1 = $2 $$;
CREATE FUNCTION protocol_ops.synthetic_ne(int, int) RETURNS boolean
    IMMUTABLE STRICT LANGUAGE sql AS $$ SELECT $1 <> $2 $$;
CREATE FUNCTION protocol_ops.synthetic_scale(int) RETURNS integer
    IMMUTABLE STRICT LANGUAGE sql AS $$ SELECT $1 * 2 $$;
CREATE FUNCTION protocol_ops.synthetic_less(int, "Operator side"."Scalar") RETURNS boolean
    IMMUTABLE STRICT LANGUAGE sql AS $$ SELECT $1 < $2 $$;
CREATE FUNCTION "Operator side".synthetic_more("Operator side"."Scalar", int) RETURNS boolean
    IMMUTABLE STRICT LANGUAGE sql AS $$ SELECT $1 > $2 $$;
CREATE OPERATOR protocol_ops.=== (
    LEFTARG = int, RIGHTARG = int, FUNCTION = protocol_ops.synthetic_eq,
    RESTRICT = pg_catalog.eqsel, JOIN = pg_catalog.eqjoinsel, HASHES, MERGES
);
CREATE OPERATOR "Operator side".!== (
    LEFTARG = int, RIGHTARG = int, FUNCTION = protocol_ops.synthetic_ne
);
ALTER OPERATOR protocol_ops.=== (int, int)
    SET (COMMUTATOR = OPERATOR(protocol_ops.===), NEGATOR = OPERATOR("Operator side".!==));
CREATE OPERATOR protocol_ops.=== (RIGHTARG = int, FUNCTION = protocol_ops.synthetic_scale);
CREATE OPERATOR protocol_ops.<# (
    LEFTARG = int, RIGHTARG = "Operator side"."Scalar", FUNCTION = protocol_ops.synthetic_less
);
CREATE OPERATOR "Operator side".#> (
    LEFTARG = "Operator side"."Scalar", RIGHTARG = int, FUNCTION = "Operator side".synthetic_more
);
ALTER OPERATOR protocol_ops.<# (int, "Operator side"."Scalar")
    SET (COMMUTATOR = OPERATOR("Operator side".#>));
CREATE OPERATOR protocol_ops.@# (
    LEFTARG = int, RIGHTARG = int, FUNCTION = protocol_ops.synthetic_eq
);
ALTER OPERATOR protocol_ops.=== (int, int) OWNER TO operator_fixture_owner;
COMMENT ON OPERATOR protocol_ops.=== (int, int) IS 'Synthetic comparison';
CREATE TABLE protocol_ops.samples (
    id integer PRIMARY KEY,
    scaled integer GENERATED ALWAYS AS (OPERATOR(protocol_ops.===) id) STORED
);
CREATE INDEX fixture_operator_expressions ON protocol_ops.samples ((id OPERATOR(protocol_ops.@#) 3));
INSERT INTO protocol_ops.samples VALUES (3), (9);
SQL

operator_snapshot=$(dbadmin ddl export protocol_ops 'Operator side')
[[ "$operator_snapshot" == *'"operators": {'* &&
   "$operator_snapshot" == *'"negator": {'* &&
   "$operator_snapshot" == *'"commutator": {'* &&
   "$operator_snapshot" == *'"hashes": true'* &&
   "$operator_snapshot" == *'"merges": true'* &&
   "$operator_snapshot" == *'"restriction": {'* &&
   "$operator_snapshot" == *'"join": {'* ]]
[[ "$(dbadmin ddl apply - <<<"$operator_snapshot")" == *'"steps": []'* ]]
operator_filter='{"explicit":true,"operator":{"includes":"protocol_ops.==="}}'
operator_slice=$(dbadmin ddl export protocol_ops 'Operator side' --filters - <<<"$operator_filter")
[[ "$operator_slice" == *'===(NONE,'* && "$operator_slice" == *'\"int4\"'*
   && "$operator_slice" != *'"name": "#>"'* && "$operator_slice" != *'"name": "samples"'* ]]
operator_filters=$(dbadmin ddl filters - <<<"$operator_slice")
[[ "$operator_filters" == *'===(NONE,'* && "$operator_filters" == *'===(\"pg_catalog\".'* ]]

operator_oid=$(database -c "SELECT 'protocol_ops.===(integer,integer)'::regoperator::oid")
database -c 'ALTER OPERATOR protocol_ops.=== (int, int) SET (JOIN = NONE, RESTRICT = NONE)' >/dev/null
database -c "COMMENT ON OPERATOR protocol_ops.=== (int, int) IS 'Modified comparison'" >/dev/null
operator_changed=$(dbadmin ddl export protocol_ops 'Operator side')
operator_diff=$(dbadmin ddl diff - <<<"$operator_snapshot")
[[ "$operator_diff" == *'SET (RESTRICT = '* && "$operator_diff" == *'COMMENT ON OPERATOR'* &&
   "$operator_diff" != *'DROP OPERATOR'* ]]
operator_hooks=$(cat <<'JSON'
[{"name": "check-estimator-update", "schema": "protocol_ops",
  "when": {"change": "change-operator", "identity": "===(\"pg_catalog\".\"int4\", \"pg_catalog\".\"int4\")"},
  "before": ["DO $guard$ BEGIN IF (SELECT oprrest <> 0 FROM pg_operator WHERE oid = 'protocol_ops.===(integer,integer)'::regoperator) THEN RAISE EXCEPTION 'Expected no restriction estimator yet'; END IF; END $guard$"],
  "after": ["DO $guard$ BEGIN IF (SELECT oprrest = 0 FROM pg_operator WHERE oid = 'protocol_ops.===(integer,integer)'::regoperator) THEN RAISE EXCEPTION 'Expected a restriction estimator'; END IF; END $guard$"]
}]
JSON
)
operator_with_hooks="${operator_snapshot%\}}, \"migrations\": $operator_hooks}"
[[ "$(dbadmin ddl apply - <<<"$operator_with_hooks")" == *'check-estimator-update'* ]]
[[ "$(dbadmin ddl apply - <<<"$operator_with_hooks")" == *'"steps": []'* ]]
test "$(dbadmin ddl export protocol_ops 'Operator side')" = "$operator_snapshot"
test "$(database -c "SELECT 'protocol_ops.===(integer,integer)'::regoperator::oid")" = "$operator_oid"
dbadmin ddl apply - <<<"$operator_changed" >/dev/null
test "$(dbadmin ddl export protocol_ops 'Operator side')" = "$operator_changed"

operator_drop_side='{"schemas":{"protocol_ops":{"tables":{},"objects":{}}},"filters":{"explicit":true,"operator":"protocol_ops.==="}}'
if operator_failure=$(dbadmin ddl apply - --prune <<<"$operator_drop_side" 2>&1); then
    echo 'DbAdmin unexpectedly removed an operator with a reciprocal link outside the DDL scope.' >&2
    exit 1
fi
[[ "$operator_failure" == *'has a reciprocal link outside the DDL scope'* ]]
operator_drop_index='{"schemas":{"protocol_ops":{"tables":{},"objects":{}}},"filters":{"explicit":true,"operator":"protocol_ops.@#"}}'
if operator_failure=$(dbadmin ddl apply - --prune <<<"$operator_drop_index" 2>&1); then
    echo 'DbAdmin unexpectedly removed an operator used by an index.' >&2
    exit 1
fi
[[ "$operator_failure" == *'SQLSTATE 2BP01'* ]]
test "$(dbadmin ddl export protocol_ops 'Operator side')" = "$operator_changed"

operator_pair_filter='{"explicit":true,"operator":["protocol_ops.<#","Operator side.#>"]}'
operator_pair=$(dbadmin ddl export protocol_ops 'Operator side' --filters - <<<"$operator_pair_filter")
operator_pair_drop="{\"schemas\":{\"protocol_ops\":{\"tables\":{},\"objects\":{}},\"Operator side\":{\"tables\":{},\"objects\":{}}},\"filters\":$operator_pair_filter}"
dbadmin ddl apply - --prune <<<"$operator_pair_drop" >/dev/null
test "$(database -c 'SELECT to_regoperator($q$protocol_ops.<#(integer,"Operator side"."Scalar")$q$) IS NULL,
    to_regoperator($q$"Operator side".#>("Operator side"."Scalar",integer)$q$) IS NULL')" = 't|t'
dbadmin ddl apply - <<<"$operator_pair" >/dev/null
test "$(dbadmin ddl export protocol_ops 'Operator side')" = "$operator_changed"

operator_archive=$(dbadmin backup save protocol_ops 'Operator side')
database -c 'DROP SCHEMA protocol_ops, "Operator side" CASCADE' >/dev/null 2>&1
if operator_failure=$(dbadmin ddl apply - <<<"$operator_slice" 2>&1); then
    echo 'DbAdmin unexpectedly created operators with an omitted reciprocal partner.' >&2
    exit 1
fi
[[ "$operator_failure" == *'requires reciprocal NEGATOR'* ]]
test "$(database -c "SELECT to_regnamespace('protocol_ops') IS NULL")" = t
operator_preview=$(dbadmin ddl diff - <<<"$operator_changed")
[[ "$operator_preview" == *'CREATE OPERATOR'* && "$operator_preview" == *'SET (COMMUTATOR'* &&
   "$operator_preview" == *'SET (NEGATOR'* ]]
dbadmin backup restore - <<<"$operator_archive" >/dev/null
test "$(dbadmin ddl export protocol_ops 'Operator side')" = "$operator_changed"
[[ "$(dbadmin ddl apply - <<<"$operator_changed")" == *'"steps": []'* ]]
test "$(database -c 'SELECT id, scaled FROM protocol_ops.samples ORDER BY id')" = $'3|6\n9|18'
test "$(database -c 'SELECT 2 OPERATOR(protocol_ops.<#) 3::"Operator side"."Scalar",
    3::"Operator side"."Scalar" OPERATOR("Operator side".#>) 2,
    1 OPERATOR("Operator side".!==) 2,
    2 OPERATOR(protocol_ops.===) 2')" = 't|t|t|t'
test "$(database -c "SELECT indisvalid FROM pg_index WHERE indexrelid = 'protocol_ops.fixture_operator_expressions'::regclass")" = t
test "$(database -c "SELECT count(*) FROM pg_operator WHERE oprnamespace IN
    ('protocol_ops'::regnamespace, '\"Operator side\"'::regnamespace) AND oprcode = 0")" = 0

operator_oid=$(database -c "SELECT 'protocol_ops.@#(integer,integer)'::regoperator::oid")
database -c 'ALTER OPERATOR protocol_ops.@# (int, int) SET SCHEMA "Operator side"' >/dev/null
operator_moved=$(dbadmin ddl export protocol_ops 'Operator side')
database -c 'ALTER OPERATOR "Operator side".@# (int, int) SET SCHEMA protocol_ops' >/dev/null
operator_move='{"kind":"operator-schema","from":"protocol_ops","to":"Operator side",
    "identity":"@#(\"pg_catalog\".\"int4\", \"pg_catalog\".\"int4\")"}'
operator_move_target="${operator_moved%\}}, \"renames\": [$operator_move]}"
[[ "$(dbadmin ddl diff - <<<"$operator_move_target")" == *'SET SCHEMA'* ]]
dbadmin ddl apply - <<<"$operator_move_target" >/dev/null
test "$(dbadmin ddl export protocol_ops 'Operator side')" = "$operator_moved"
test "$(database -c 'SELECT $q$"Operator side".@#(integer,integer)$q$::regoperator::oid')" = "$operator_oid"
test "$(database -c "SELECT indisvalid FROM pg_index WHERE indexrelid = 'protocol_ops.fixture_operator_expressions'::regclass")" = t
[[ "$(dbadmin ddl apply - <<<"$operator_move_target")" == *'"steps": []'* ]]

echo 'PostgreSQL operators, overloads, paired links, metadata, filtered scope, rollback and backup passed.'
