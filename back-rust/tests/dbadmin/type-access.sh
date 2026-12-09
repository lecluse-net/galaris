# Run inside the DbAdmin PostgreSQL test harness with its database and dbadmin helpers.

database <<'SQL' >/dev/null
CREATE ROLE type_meta_owner NOLOGIN;
CREATE ROLE type_meta_delegate NOLOGIN;
CREATE ROLE type_meta_reader NOLOGIN;
CREATE SCHEMA type_meta_main AUTHORIZATION type_meta_owner;
CREATE SCHEMA "type meta ranges" AUTHORIZATION type_meta_owner;
GRANT USAGE ON SCHEMA type_meta_main, "type meta ranges" TO type_meta_delegate, type_meta_reader;
CREATE DOMAIN type_meta_main.positive AS integer CONSTRAINT positive_value CHECK (VALUE > 0);
CREATE TYPE type_meta_main.sample AS (amount type_meta_main.positive, spare text);
CREATE TYPE type_meta_main.measurement AS RANGE
    (SUBTYPE = numeric, MULTIRANGE_TYPE_NAME = "type meta ranges"."sample set");
CREATE TABLE type_meta_main.audit (phase text PRIMARY KEY, inherited_usage boolean);
ALTER DOMAIN type_meta_main.positive OWNER TO type_meta_owner;
ALTER TYPE type_meta_main.sample OWNER TO type_meta_owner;
ALTER TYPE type_meta_main.measurement OWNER TO type_meta_owner;
COMMENT ON DOMAIN type_meta_main.positive IS 'domain';
COMMENT ON CONSTRAINT positive_value ON DOMAIN type_meta_main.positive IS 'domain check';
COMMENT ON TYPE type_meta_main.sample IS 'composite';
COMMENT ON COLUMN type_meta_main.sample.amount IS 'attribute';
COMMENT ON TYPE type_meta_main.measurement IS 'range';
COMMENT ON TYPE type_meta_main._measurement IS 'range array';
COMMENT ON TYPE "type meta ranges"."sample set" IS 'multirange';
COMMENT ON TYPE "type meta ranges"."_sample set" IS 'multirange array';
REVOKE USAGE ON DOMAIN type_meta_main.positive FROM PUBLIC;
REVOKE USAGE ON TYPE type_meta_main.sample, type_meta_main.measurement FROM PUBLIC;
GRANT USAGE ON DOMAIN type_meta_main.positive TO type_meta_delegate WITH GRANT OPTION;
GRANT USAGE ON TYPE type_meta_main.sample, type_meta_main.measurement TO type_meta_delegate WITH GRANT OPTION;
SET ROLE type_meta_delegate;
GRANT USAGE ON DOMAIN type_meta_main.positive TO type_meta_reader;
GRANT USAGE ON TYPE type_meta_main.sample, type_meta_main.measurement TO type_meta_reader;
RESET ROLE;
SQL
typed_metadata=$(dbadmin ddl export type_meta_main 'type meta ranges')
typed_backup=$(dbadmin backup save type_meta_main 'type meta ranges')
[[ "$typed_metadata" == *'"multirange_array_comment": "multirange array"'* &&
   "$typed_metadata" == *'"positive_value": "domain check"'* &&
   "$typed_metadata" == *'"amount": "attribute"'* &&
   "$typed_metadata" == *'"grantor": "type_meta_delegate"'* ]]
database <<'SQL' >/dev/null
ALTER TYPE type_meta_main.measurement OWNER TO rust_test;
REVOKE USAGE ON TYPE type_meta_main.measurement FROM type_meta_delegate CASCADE;
COMMENT ON COLUMN type_meta_main.sample.spare IS 'drift';
COMMENT ON TYPE type_meta_main._positive IS 'drift';
COMMENT ON TYPE "type meta ranges"."sample set" IS 'drift';
SQL
typed_hooks='[{"name":"measure-type-access","schema":"type_meta_main",
  "when":{"change":"change-type-access","object":{"kind":"range-type","name":"measurement"}},
  "before":["INSERT INTO audit VALUES ($q$before$q$, has_type_privilege($q$type_meta_reader$q$, $q$\"type meta ranges\".\"sample set\"$q$, $q$USAGE$q$))"],
  "after":["INSERT INTO audit VALUES ($q$after$q$, has_type_privilege($q$type_meta_reader$q$, $q$\"type meta ranges\".\"sample set\"$q$, $q$USAGE$q$))"]}]'
typed_target="${typed_metadata%\}}, \"migrations\": $typed_hooks}"
dbadmin ddl apply - <<<"$typed_target" >/dev/null
test "$(database -c 'SELECT phase, inherited_usage FROM type_meta_main.audit ORDER BY phase DESC')" = $'before|f\nafter|t'
test "$(dbadmin ddl export type_meta_main 'type meta ranges')" = "$typed_metadata"
[[ "$(dbadmin ddl apply - <<<"$typed_target")" == *'"steps": []'* ]]
database -c 'DROP SCHEMA type_meta_main, "type meta ranges" CASCADE' >/dev/null 2>&1
dbadmin backup restore - <<<"$typed_backup" >/dev/null
test "$(dbadmin ddl export type_meta_main 'type meta ranges')" = "$typed_metadata"
echo 'PostgreSQL domain, composite, range and generated multirange metadata, grants, and backup replay passed.'
