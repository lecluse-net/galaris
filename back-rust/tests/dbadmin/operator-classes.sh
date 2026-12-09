# Run inside the DbAdmin PostgreSQL test harness with its database and dbadmin helpers.

database <<'SQL' >/dev/null
CREATE SCHEMA opclass_fixture;
CREATE FUNCTION opclass_fixture.reading_cmp(integer, integer) RETURNS integer
LANGUAGE sql IMMUTABLE STRICT AS 'SELECT pg_catalog.btint4cmp($1, $2)';
CREATE OPERATOR FAMILY opclass_fixture.reading_family USING btree;
CREATE OPERATOR CLASS opclass_fixture.reading_ops FOR TYPE integer USING btree FAMILY opclass_fixture.reading_family AS
    OPERATOR 1 pg_catalog.< (integer, integer),
    OPERATOR 2 pg_catalog.<= (integer, integer),
    OPERATOR 3 pg_catalog.= (integer, integer),
    OPERATOR 4 pg_catalog.>= (integer, integer),
    OPERATOR 5 pg_catalog.> (integer, integer),
    FUNCTION 1 pg_catalog.btint4cmp(integer, integer);
ALTER OPERATOR FAMILY opclass_fixture.reading_family USING btree ADD
    OPERATOR 1 pg_catalog.< (integer, bigint),
    FUNCTION 1 (integer, bigint) pg_catalog.btint48cmp(integer, bigint);
CREATE OPERATOR CLASS opclass_fixture.reading_ops FOR TYPE integer USING hash AS
    OPERATOR 1 pg_catalog.= (integer, integer), FUNCTION 1 pg_catalog.hashint4(integer);
CREATE OPERATOR FAMILY opclass_fixture.distance_family USING gist;
ALTER OPERATOR FAMILY opclass_fixture.distance_family USING gist ADD
    OPERATOR 15 pg_catalog.<-> (point, point) FOR ORDER BY pg_catalog.float_ops;
CREATE OPERATOR CLASS opclass_fixture.distance_ops FOR TYPE point USING gist FAMILY opclass_fixture.distance_family AS
    STORAGE box,
    FUNCTION 1 pg_catalog.gist_point_consistent(internal, point, smallint, oid, internal),
    FUNCTION 2 pg_catalog.gist_box_union(internal, internal),
    FUNCTION 3 pg_catalog.gist_point_compress(internal),
    FUNCTION 5 pg_catalog.gist_box_penalty(internal, internal, internal),
    FUNCTION 6 pg_catalog.gist_box_picksplit(internal, internal),
    FUNCTION 7 pg_catalog.gist_box_same(box, box, internal),
    FUNCTION 8 pg_catalog.gist_point_distance(internal, point, smallint, oid, internal),
    FUNCTION 9 pg_catalog.gist_point_fetch(internal),
    FUNCTION 11 pg_catalog.gist_point_sortsupport(internal);
ALTER OPERATOR FAMILY opclass_fixture.reading_family USING btree OWNER TO CURRENT_USER;
COMMENT ON OPERATOR FAMILY opclass_fixture.reading_family USING btree IS 'reading family comment';
COMMENT ON OPERATOR CLASS opclass_fixture.reading_ops USING btree IS 'reading btree class comment';
COMMENT ON OPERATOR CLASS opclass_fixture.reading_ops USING hash IS 'reading hash class comment';
CREATE TABLE opclass_fixture.readings (value integer);
CREATE INDEX readings_ops ON opclass_fixture.readings (value opclass_fixture.reading_ops);
INSERT INTO opclass_fixture.readings VALUES (3), (6), (9);
CREATE TABLE opclass_fixture.positions (id integer, position point);
CREATE INDEX nearest_position ON opclass_fixture.positions USING gist (position opclass_fixture.distance_ops);
INSERT INTO opclass_fixture.positions VALUES (1, '(5,0)'), (2, '(1,0)'), (3, '(3,0)');
SQL

opclass_snapshot=$(dbadmin ddl export opclass_fixture)
opclass_archive=$(dbadmin backup save opclass_fixture)
[[ "$opclass_snapshot" == *'"reading family comment"'* &&
   "$opclass_snapshot" == *'"reading btree class comment"'* &&
   "$opclass_snapshot" == *'"reading hash class comment"'* &&
   "$opclass_snapshot" == *'"order_by"'* && "$opclass_snapshot" == *'"float_ops"'* &&
   "$opclass_snapshot" == *'"storage"'* ]]

opclass_filter='{"explicit":true,"operator-class":{"identities":["\"opclass_fixture\".\"reading_ops\" USING \"btree\""]}}'
opclass_scoped=$(dbadmin ddl export opclass_fixture --filters - <<<"$opclass_filter")
[[ "$opclass_scoped" == *'"reading family comment"'* &&
   "$opclass_scoped" == *'"reading btree class comment"'* &&
   "$opclass_scoped" != *'"reading hash class comment"'* && "$opclass_scoped" != *'"distance_family"'* ]]

opclass_table_filter='{"explicit":true,"table":"readings","table_dependencies":true}'
opclass_table_archive=$(dbadmin backup save opclass_fixture --filters - <<<"$opclass_table_filter")
[[ "$opclass_table_archive" == *'"reading family comment"'* &&
   "$opclass_table_archive" == *'"reading btree class comment"'* &&
   "$opclass_table_archive" != *'"reading hash class comment"'* &&
   "$opclass_table_archive" != *'"distance_family"'* ]]

opclass_index_before=$(database -c "SELECT 'opclass_fixture.readings_ops'::regclass::oid")
database <<'SQL' >/dev/null
ALTER OPERATOR FAMILY opclass_fixture.reading_family USING btree DROP OPERATOR 1 (integer, bigint);
ALTER OPERATOR FAMILY opclass_fixture.reading_family USING btree ADD OPERATOR 2 pg_catalog.<= (integer, bigint);
COMMENT ON OPERATOR CLASS opclass_fixture.reading_ops USING btree IS 'drift';
SQL
if opclass_error=$(dbadmin ddl apply - <<<"$opclass_snapshot" 2>&1); then
    echo 'Excess operator family member was removed without prune.' >&2
    exit 1
fi
[[ "$opclass_error" == *'Removal needs explicit authorization'* ]]
dbadmin ddl apply - --prune <<<"$opclass_snapshot" >/dev/null
test "$(database -c "SELECT 'opclass_fixture.readings_ops'::regclass::oid")" = "$opclass_index_before"
test "$(dbadmin ddl export opclass_fixture)" = "$opclass_snapshot"
[[ "$(dbadmin ddl apply - <<<"$opclass_snapshot")" == *'"steps": []'* ]]

database <<'SQL' >/dev/null
DROP INDEX opclass_fixture.readings_ops;
DROP OPERATOR CLASS opclass_fixture.reading_ops USING btree;
CREATE OPERATOR CLASS opclass_fixture.reading_ops FOR TYPE integer USING btree FAMILY opclass_fixture.reading_family AS
    OPERATOR 1 pg_catalog.< (integer, integer),
    OPERATOR 2 pg_catalog.<= (integer, integer),
    OPERATOR 3 pg_catalog.= (integer, integer),
    OPERATOR 4 pg_catalog.>= (integer, integer),
    OPERATOR 5 pg_catalog.> (integer, integer),
    FUNCTION 1 opclass_fixture.reading_cmp(integer, integer);
CREATE INDEX readings_ops ON opclass_fixture.readings (value opclass_fixture.reading_ops);
SQL
opclass_index_before=$(database -c "SELECT 'opclass_fixture.readings_ops'::regclass::oid")
opclass_migration=$(cat <<'JSON'
"migrations":[{
  "name":"rebuild_reading_opclass",
  "schema":"opclass_fixture",
  "when":{"change":"all","conditions":[
    {"change":"exists","snapshot":"before","subject":{"kind":"operator-class","name":"reading_ops","method":"btree"}},
    {"change":"exists","snapshot":"after","subject":{"kind":"operator-family","name":"reading_family","method":"btree"}},
    {"change":"change-operator-class","name":"reading_ops","method":"btree"}
  ]},
  "before":["SELECT set_config('galaris.test_opclass_hook', 'before', true)"],
  "after":["DO $hook$ BEGIN IF current_setting('galaris.test_opclass_hook', true) IS DISTINCT FROM 'before' THEN RAISE EXCEPTION 'Missing before hook'; END IF; END $hook$"]
}]
JSON
)
opclass_migration_target="${opclass_snapshot%\}},$opclass_migration}"
opclass_change=$(dbadmin ddl apply - --prune <<<"$opclass_migration_target")
[[ "$opclass_change" == *'"rebuild_reading_opclass"'* ]]
test "$(database -c "SELECT 'opclass_fixture.readings_ops'::regclass::oid <> $opclass_index_before")" = t
test "$(dbadmin ddl export opclass_fixture)" = "$opclass_snapshot"

opclass_remove_family='{"schemas":{"opclass_fixture":{"tables":{},"objects":{}}},"filters":{"explicit":true,"operator-family":{"identities":["\"opclass_fixture\".\"reading_family\" USING \"btree\""]}}}'
if opclass_error=$(dbadmin ddl apply - --prune <<<"$opclass_remove_family" 2>&1); then
    echo 'Family removal implicitly removed an out-of-scope operator class.' >&2
    exit 1
fi
[[ "$opclass_error" == *'SQLSTATE 2BP01'* ]]
test "$(dbadmin ddl export opclass_fixture)" = "$opclass_snapshot"

database -c 'DROP SCHEMA opclass_fixture CASCADE' >/dev/null 2>&1
dbadmin backup restore - <<<"$opclass_archive" >/dev/null
test "$(dbadmin ddl export opclass_fixture)" = "$opclass_snapshot"
test "$(database <<'SQL'
SET enable_seqscan = off;
SELECT id FROM opclass_fixture.positions ORDER BY position <-> point '(0,0)' LIMIT 1;
SQL
)" = $'SET\n2'
opclass_nearest_plan=$(database <<'SQL'
SET enable_seqscan = off;
EXPLAIN (COSTS OFF) SELECT id FROM opclass_fixture.positions ORDER BY position <-> point '(0,0)' LIMIT 1;
SQL
)
[[ "$opclass_nearest_plan" == *'Index Scan using nearest_position'* ]]
test "$(database <<'SQL'
SELECT d.refclassid::regclass, d.deptype, count(*)
FROM pg_amop a JOIN pg_opfamily f ON f.oid = a.amopfamily
JOIN pg_depend d ON d.classid = 'pg_amop'::regclass AND d.objid = a.oid
JOIN pg_namespace n ON n.oid = f.opfnamespace
WHERE n.nspname = 'opclass_fixture' AND f.opfname = 'reading_family'
  AND d.refclassid IN ('pg_opclass'::regclass, 'pg_opfamily'::regclass)
GROUP BY 1, 2 ORDER BY 2;
SQL
)" = $'pg_opfamily|a|1\npg_opclass|i|5'
test "$(database <<'SQL'
SELECT d.refclassid::regclass, d.deptype, count(*)
FROM pg_amproc a JOIN pg_opfamily f ON f.oid = a.amprocfamily
JOIN pg_depend d ON d.classid = 'pg_amproc'::regclass AND d.objid = a.oid
JOIN pg_namespace n ON n.oid = f.opfnamespace
WHERE n.nspname = 'opclass_fixture' AND f.opfname = 'reading_family'
  AND d.refclassid IN ('pg_opclass'::regclass, 'pg_opfamily'::regclass)
GROUP BY 1, 2 ORDER BY 2;
SQL
)" = $'pg_opfamily|a|1\npg_opclass|i|1'

database -c 'DROP SCHEMA opclass_fixture CASCADE' >/dev/null 2>&1
dbadmin backup restore - <<<"$opclass_table_archive" >/dev/null
test "$(database <<'SQL'
SELECT i.indisvalid, n.nspname, c.opcname, am.amname
FROM pg_index i JOIN pg_opclass c ON c.oid = i.indclass[0]
JOIN pg_namespace n ON n.oid = c.opcnamespace JOIN pg_am am ON am.oid = c.opcmethod
WHERE i.indexrelid = 'opclass_fixture.readings_ops'::regclass;
SQL
)" = 't|opclass_fixture|reading_ops|btree'
test "$(database -c 'SELECT sum(value) FROM opclass_fixture.readings WHERE value >= 6')" = 15
echo 'PostgreSQL operator class and family metadata, attached and free members, filtered backups and index restore passed.'
