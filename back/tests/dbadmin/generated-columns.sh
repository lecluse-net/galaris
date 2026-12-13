# Run inside the DbAdmin PostgreSQL test harness with its database and dbadmin helpers.

database <<'SQL' >/dev/null
CREATE SCHEMA generated_fixture;
CREATE SCHEMA generated_target;
CREATE SCHEMA generated_outside;
CREATE TABLE generated_fixture.measurements (
    id integer PRIMARY KEY, source integer NOT NULL,
    calc integer GENERATED ALWAYS AS (source * 2) STORED NOT NULL
);
CREATE TABLE generated_fixture.constant_values (
    id integer PRIMARY KEY, calc integer GENERATED ALWAYS AS (12) STORED
);
CREATE INDEX measurements_calc_idx ON generated_fixture.measurements(calc) WITH (fillfactor=75);
COMMENT ON INDEX generated_fixture.measurements_calc_idx IS 'generated index marker';
CREATE VIEW generated_outside.observed AS SELECT id, calc FROM generated_fixture.measurements;
INSERT INTO generated_fixture.measurements(id, source) VALUES (1, 3), (2, 6);
INSERT INTO generated_fixture.constant_values(id) VALUES (1);
ANALYZE generated_fixture.measurements;

CREATE FUNCTION generated_target.weight(integer) RETURNS integer LANGUAGE sql IMMUTABLE STRICT AS 'SELECT $1 * 3';
CREATE TABLE generated_target.measurements (
    id integer PRIMARY KEY, source integer NOT NULL,
    calc integer GENERATED ALWAYS AS (generated_target.weight(source) + adjustment) STORED NOT NULL,
    adjustment integer DEFAULT 4 NOT NULL
);
CREATE INDEX measurements_calc_idx ON generated_target.measurements(calc) WITH (fillfactor=75);
COMMENT ON INDEX generated_target.measurements_calc_idx IS 'generated index marker';
CREATE TABLE generated_target.constant_values (
    id integer PRIMARY KEY, calc integer GENERATED ALWAYS AS (12) STORED
);
SQL

generated_goal=$(dbadmin ddl export generated_target)
generated_goal=${generated_goal//generated_target/generated_fixture}
generated_baseline=$(dbadmin ddl export generated_fixture)
generated_invalid=$(database -v "target=$generated_goal" <<'SQL'
SELECT jsonb_set(:'target'::jsonb, '{schemas,generated_fixture,tables,measurements,columns,2,default}', 'null');
SQL
)
generated_invalid=${generated_invalid//generated_fixture/generated_invalid}
if generated_error=$(dbadmin ddl apply - <<<"$generated_invalid" 2>&1); then
    echo 'DbAdmin created an ordinary column from generated metadata without an expression.' >&2
    exit 1
fi
[[ "$generated_error" == *'Invalid generated column definition'* ]]
test "$(database -c "SELECT to_regnamespace('generated_invalid') IS NULL")" = t
generated_plan=$(dbadmin ddl diff - <<<"$generated_goal")
[[ "$generated_plan" == *'SET EXPRESSION AS'* && "$generated_plan" != *'DROP COLUMN'* ]]
test "$(dbadmin ddl export generated_fixture)" = "$generated_baseline"
generated_heap_before=$(database -c "SELECT pg_relation_filenode('generated_fixture.measurements')")
generated_index_before=$(database -c "SELECT 'generated_fixture.measurements_calc_idx'::regclass::oid")
dbadmin ddl apply - <<<"$generated_goal" >/dev/null
test "$(dbadmin ddl export generated_fixture)" = "$generated_goal"
test "$(database -c "SELECT pg_relation_filenode('generated_fixture.measurements') <> $generated_heap_before")" = t
test "$(database -c "SELECT 'generated_fixture.measurements_calc_idx'::regclass::oid <> $generated_index_before")" = t
test "$(database -c "SELECT calc FROM generated_outside.observed ORDER BY id")" = $'13\n22'
test "$(database -c "SELECT obj_description('generated_fixture.measurements_calc_idx'::regclass, 'pg_class')")" = 'generated index marker'
[[ "$(dbadmin ddl apply - <<<"$generated_goal")" == *'"steps": []'* ]]

database <<'SQL' >/dev/null
ALTER TABLE ONLY generated_target.measurements ALTER COLUMN calc SET EXPRESSION AS (source / (source - 3));
ALTER TABLE generated_target.measurements ADD COLUMN rollback_marker integer DEFAULT 7;
SQL
generated_bad=$(dbadmin ddl export generated_target)
generated_bad=${generated_bad//generated_target/generated_fixture}
generated_heap_before=$(database -c "SELECT pg_relation_filenode('generated_fixture.measurements')")
generated_index_before=$(database -c "SELECT 'generated_fixture.measurements_calc_idx'::regclass::oid")
if generated_error=$(dbadmin ddl apply - <<<"$generated_bad" 2>&1); then
    echo 'Invalid generation expression was applied to existing rows.' >&2
    exit 1
fi
[[ "$generated_error" == *'SQLSTATE 22012'* ]]
test "$(dbadmin ddl export generated_fixture)" = "$generated_goal"
test "$(database -c "SELECT pg_relation_filenode('generated_fixture.measurements') = $generated_heap_before,
    'generated_fixture.measurements_calc_idx'::regclass::oid = $generated_index_before")" = 't|t'
test "$(database -c "SELECT calc FROM generated_outside.observed ORDER BY id")" = $'13\n22'

database <<'SQL' >/dev/null
ALTER TABLE generated_target.measurements DROP COLUMN rollback_marker;
ALTER TABLE generated_target.measurements ALTER COLUMN calc DROP EXPRESSION;
ALTER TABLE generated_target.measurements ALTER COLUMN calc SET DEFAULT 55;
ALTER TABLE generated_target.constant_values ALTER COLUMN calc DROP EXPRESSION;
ALTER TABLE generated_target.constant_values ALTER COLUMN calc SET DEFAULT 12;
SQL
generated_plain=$(dbadmin ddl export generated_target)
generated_plain=${generated_plain//generated_target/generated_fixture}
dbadmin ddl apply - <<<"$generated_plain" >/dev/null
test "$(dbadmin ddl export generated_fixture)" = "$generated_plain"
test "$(database -c "SELECT pg_relation_filenode('generated_fixture.measurements') = $generated_heap_before,
    'generated_fixture.measurements_calc_idx'::regclass::oid = $generated_index_before")" = 't|t'
database <<'SQL' >/dev/null
UPDATE generated_fixture.measurements SET source=8 WHERE id=1;
INSERT INTO generated_fixture.measurements(id, source) VALUES (3, 10);
INSERT INTO generated_fixture.constant_values(id) VALUES (2);
SQL
test "$(database -c "SELECT calc FROM generated_outside.observed ORDER BY id")" = $'13\n22\n55'
test "$(database -c "SELECT calc FROM generated_fixture.constant_values ORDER BY id")" = $'12\n12'
[[ "$(dbadmin ddl apply - <<<"$generated_plain")" == *'"steps": []'* ]]
if generated_error=$(dbadmin ddl apply - --prune <<<"$generated_goal" 2>&1); then
    echo 'DbAdmin converted an ordinary populated column to generated.' >&2
    exit 1
fi
[[ "$generated_error" == *'requires an explicit migration'* ]]
test "$(dbadmin ddl export generated_fixture)" = "$generated_plain"

database <<'SQL' >/dev/null
CREATE SCHEMA generated_widen;
CREATE SCHEMA generated_widen_target;
CREATE TABLE generated_widen.calc (source integer, result integer GENERATED ALWAYS AS (source) STORED);
CREATE INDEX calc_result_idx ON generated_widen.calc(result);
INSERT INTO generated_widen.calc(source) VALUES(3);
CREATE TABLE generated_widen_target.calc (source integer, result bigint GENERATED ALWAYS AS (source::bigint * 1000000000) STORED);
CREATE INDEX calc_result_idx ON generated_widen_target.calc(result);
SQL
generated_widen=$(dbadmin ddl export generated_widen_target)
generated_widen=${generated_widen//generated_widen_target/generated_widen}
if generated_error=$(dbadmin ddl apply - <<<"$generated_widen" 2>&1); then
    echo 'Generated column data type changed without prune.' >&2
    exit 1
fi
[[ "$generated_error" == *'Column definition needs a migration action'* ]]
dbadmin ddl apply - --prune <<<"$generated_widen" >/dev/null
test "$(database -c 'SELECT pg_typeof(result), result FROM generated_widen.calc')" = 'bigint|3000000000'
test "$(dbadmin ddl export generated_widen)" = "$generated_widen"

database <<'SQL' >/dev/null
CREATE SCHEMA generated_tree;
CREATE SCHEMA generated_tree_target;
CREATE TABLE generated_tree.root (id integer, source integer, calc integer GENERATED ALWAYS AS (source * 2) STORED)
    PARTITION BY RANGE (id);
CREATE TABLE generated_tree.middle PARTITION OF generated_tree.root FOR VALUES FROM (0) TO (20) PARTITION BY RANGE (id);
CREATE TABLE generated_tree.leaf PARTITION OF generated_tree.middle FOR VALUES FROM (0) TO (10);
CREATE TABLE generated_tree.far PARTITION OF generated_tree.root FOR VALUES FROM (20) TO (40);
INSERT INTO generated_tree.root(id, source) VALUES (1, 2), (21, 3);
CREATE TABLE generated_tree_target.root (id integer, source integer, calc integer GENERATED ALWAYS AS (source * 4) STORED)
    PARTITION BY RANGE (id);
CREATE TABLE generated_tree_target.middle PARTITION OF generated_tree_target.root FOR VALUES FROM (0) TO (20) PARTITION BY RANGE (id);
CREATE TABLE generated_tree_target.leaf PARTITION OF generated_tree_target.middle FOR VALUES FROM (0) TO (10);
CREATE TABLE generated_tree_target.far PARTITION OF generated_tree_target.root FOR VALUES FROM (20) TO (40);
ALTER TABLE ONLY generated_tree_target.middle ALTER COLUMN calc SET EXPRESSION AS (source * 5);
ALTER TABLE ONLY generated_tree_target.leaf ALTER COLUMN calc SET EXPRESSION AS (source * 6);
ALTER TABLE ONLY generated_tree_target.far ALTER COLUMN calc SET EXPRESSION AS (source * 7);
SQL
generated_tree_goal=$(dbadmin ddl export generated_tree_target)
generated_tree_goal=${generated_tree_goal//generated_tree_target/generated_tree}
dbadmin ddl apply - <<<"$generated_tree_goal" >/dev/null
test "$(dbadmin ddl export generated_tree)" = "$generated_tree_goal"
test "$(database -c 'SELECT calc FROM generated_tree.root ORDER BY id')" = $'12\n21'

generated_tree_archive=$(dbadmin backup save generated_tree)
database -c 'DROP SCHEMA generated_tree CASCADE' >/dev/null 2>&1
dbadmin backup restore - <<<"$generated_tree_archive" >/dev/null
test "$(dbadmin ddl export generated_tree)" = "$generated_tree_goal"
test "$(database -c 'SELECT calc FROM generated_tree.root ORDER BY id')" = $'12\n21'
[[ "$(dbadmin ddl apply - <<<"$generated_tree_goal")" == *'"steps": []'* ]]

database <<'SQL' >/dev/null
ALTER TABLE generated_tree_target.root ALTER COLUMN calc DROP EXPRESSION;
ALTER TABLE ONLY generated_tree_target.root ALTER COLUMN calc SET DEFAULT 130;
ALTER TABLE ONLY generated_tree_target.leaf ALTER COLUMN calc SET DEFAULT 131;
SQL
generated_tree_plain=$(dbadmin ddl export generated_tree_target)
generated_tree_plain=${generated_tree_plain//generated_tree_target/generated_tree}
generated_partial=$(dbadmin ddl export generated_tree_target --filters - <<<'{"explicit":true,"table":"root"}')
generated_partial=${generated_partial//generated_tree_target/generated_tree}
if generated_error=$(dbadmin ddl apply - <<<"$generated_partial" 2>&1); then
    echo 'Generated expression was dropped outside the selected tree.' >&2
    exit 1
fi
[[ "$generated_error" == *'outside the DDL scope'* ]]
test "$(dbadmin ddl export generated_tree)" = "$generated_tree_goal"

generated_preserve_leaf=$(database -v "target=$generated_tree_plain" <<'SQL'
SELECT jsonb_set(
    jsonb_set(:'target'::jsonb, '{schemas,generated_tree,tables,far,columns,2,generated}', 'true'),
    '{schemas,generated_tree,tables,far,columns,2,default}', to_jsonb('(source * 7)'::text)
);
SQL
)
if generated_error=$(dbadmin ddl apply - <<<"$generated_preserve_leaf" 2>&1); then
    echo 'Generated expression was dropped from a selected leaf which should retain it.' >&2
    exit 1
fi
[[ "$generated_error" == *'outside the DDL scope'* && "$generated_error" == *'far'* ]]
test "$(dbadmin ddl export generated_tree)" = "$generated_tree_goal"

generated_with_attach=$(database -v "target=$generated_tree_plain" <<'SQL'
SELECT :'target'::jsonb || jsonb_build_object('migrations', jsonb_build_array(jsonb_build_object(
    'name', 'late_attachment', 'schema', 'generated_tree',
    'when', jsonb_build_object('change', 'change-column', 'table', 'root', 'column', 'calc'),
    'before', jsonb_build_array('CREATE TABLE generated_outside.late PARTITION OF generated_tree.root FOR VALUES FROM (40) TO (60)')
)));
SQL
)
if generated_error=$(dbadmin ddl apply - <<<"$generated_with_attach" 2>&1); then
    echo 'Generated expression was dropped from a partition attached during the migration.' >&2
    exit 1
fi
[[ "$generated_error" == *'outside the DDL scope'* && "$generated_error" == *'late'* ]]
test "$(database -c "SELECT to_regclass('generated_outside.late') IS NULL")" = t
test "$(dbadmin ddl export generated_tree)" = "$generated_tree_goal"

dbadmin ddl apply - <<<"$generated_tree_plain" >/dev/null
test "$(dbadmin ddl export generated_tree)" = "$generated_tree_plain"
database <<'SQL' >/dev/null
INSERT INTO generated_tree.root(id, source) VALUES (2, 4);
INSERT INTO generated_tree.leaf(id, source) VALUES (3, 5);
SQL
test "$(database -c 'SELECT calc FROM generated_tree.root ORDER BY id')" = $'12\n130\n131\n21'
[[ "$(dbadmin ddl apply - <<<"$generated_tree_plain")" == *'"steps": []'* ]]

database <<'SQL' >/dev/null
CREATE SCHEMA generated_multiple;
CREATE SCHEMA generated_multiple_target;
CREATE TABLE generated_multiple.left_parent (source integer, calc integer GENERATED ALWAYS AS (source * 2) STORED);
CREATE TABLE generated_multiple.right_parent (source integer, calc integer GENERATED ALWAYS AS (source * 2) STORED);
CREATE TABLE generated_multiple.child () INHERITS (generated_multiple.left_parent, generated_multiple.right_parent);
INSERT INTO generated_multiple.child(source) VALUES (3);
CREATE TABLE generated_multiple_target.left_parent (source integer, calc integer GENERATED ALWAYS AS (source * 2) STORED);
CREATE TABLE generated_multiple_target.right_parent (source integer, calc integer GENERATED ALWAYS AS (source * 2) STORED);
CREATE TABLE generated_multiple_target.child () INHERITS (generated_multiple_target.left_parent, generated_multiple_target.right_parent);
ALTER TABLE generated_multiple_target.left_parent ALTER COLUMN calc DROP EXPRESSION;
SQL
generated_multiple_before=$(dbadmin ddl export generated_multiple)
generated_multiple_one=$(dbadmin ddl export generated_multiple_target)
generated_multiple_one=${generated_multiple_one//generated_multiple_target/generated_multiple}
if generated_error=$(dbadmin ddl apply - <<<"$generated_multiple_one" 2>&1); then
    echo 'Generation was dropped when another parent still required it.' >&2
    exit 1
fi
[[ "$generated_error" == *'Generated parent'* && "$generated_error" == *'right_parent'* ]]
test "$(dbadmin ddl export generated_multiple)" = "$generated_multiple_before"

database -c 'ALTER TABLE generated_multiple_target.right_parent ALTER COLUMN calc DROP EXPRESSION IF EXISTS' >/dev/null
generated_multiple_plain=$(dbadmin ddl export generated_multiple_target)
generated_multiple_plain=${generated_multiple_plain//generated_multiple_target/generated_multiple}
dbadmin ddl apply - <<<"$generated_multiple_plain" >/dev/null
test "$(dbadmin ddl export generated_multiple)" = "$generated_multiple_plain"
test "$(database -c 'SELECT calc FROM generated_multiple.child')" = 6
[[ "$(dbadmin ddl apply - <<<"$generated_multiple_plain")" == *'"steps": []'* ]]
echo 'PostgreSQL generated column replacement, preserved values, dependencies, partition scope and rollback passed.'
