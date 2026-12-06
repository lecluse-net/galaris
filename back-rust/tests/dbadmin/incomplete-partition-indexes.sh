# Run inside the DbAdmin PostgreSQL test harness with its database and dbadmin helpers.

database <<'SQL' >/dev/null
CREATE SCHEMA incomplete_index_fixture;
CREATE TABLE incomplete_index_fixture.root (id integer NOT NULL, payload text NOT NULL)
    PARTITION BY RANGE (id);
CREATE TABLE incomplete_index_fixture.middle PARTITION OF incomplete_index_fixture.root
    FOR VALUES FROM (0) TO (20) PARTITION BY RANGE (id);
CREATE TABLE incomplete_index_fixture.active PARTITION OF incomplete_index_fixture.middle
    FOR VALUES FROM (0) TO (10);
CREATE TABLE incomplete_index_fixture.future PARTITION OF incomplete_index_fixture.middle
    FOR VALUES FROM (10) TO (20);
CREATE TABLE incomplete_index_fixture.unrelated (id integer PRIMARY KEY);
CREATE UNIQUE INDEX root_unique ON ONLY incomplete_index_fixture.root(id);
CREATE UNIQUE INDEX middle_unique ON ONLY incomplete_index_fixture.middle(id);
CREATE UNIQUE INDEX active_unique ON incomplete_index_fixture.active(id) WITH (fillfactor=75);
ALTER INDEX incomplete_index_fixture.root_unique ATTACH PARTITION incomplete_index_fixture.middle_unique;
ALTER INDEX incomplete_index_fixture.middle_unique ATTACH PARTITION incomplete_index_fixture.active_unique;
INSERT INTO incomplete_index_fixture.root VALUES (1, 'record'), (11, 'left'), (11, 'right');
INSERT INTO incomplete_index_fixture.unrelated VALUES (88);
SQL

incomplete_snapshot=$(dbadmin ddl export incomplete_index_fixture)
incomplete_archive=$(dbadmin backup save incomplete_index_fixture)
incomplete_filter='{"explicit":true,"table":["root","middle","active","future"],"table_dependencies":true}'
incomplete_filtered_archive=$(dbadmin backup save incomplete_index_fixture --filters - <<<"$incomplete_filter")
[[ "$incomplete_filtered_archive" != *'"unrelated"'* && "$incomplete_filtered_archive" == *'"active_unique"'* ]]
incomplete_branch_filter='{"explicit":true,"table":["root","middle","future"],"table_dependencies":true}'
incomplete_branch_archive=$(dbadmin backup save incomplete_index_fixture --filters - <<<"$incomplete_branch_filter")

test "$(database -v "doc=$incomplete_snapshot" <<'SQL'
SELECT (SELECT count(*) FROM jsonb_each(:'doc'::jsonb #> '{schemas,incomplete_index_fixture,objects}') o
        WHERE o.value->>'kind' = 'index'),
       (:'doc'::jsonb #>> '{schemas,incomplete_index_fixture,incomplete_partition_indexes,root_unique,valid}'),
       (:'doc'::jsonb #>> '{schemas,incomplete_index_fixture,incomplete_partition_indexes,middle_unique,parent,name}'),
       (:'doc'::jsonb #>> '{schemas,incomplete_index_fixture,incomplete_partition_indexes,active_unique,parent,name}');
SQL
)" = '3|false|root_unique|middle_unique'

assert_incomplete_unique_index() {
    local error
    if error=$(database -v VERBOSITY=verbose -c "INSERT INTO incomplete_index_fixture.root VALUES (1, 'duplicate')" 2>&1); then
        echo 'A duplicate was accepted in the protected partition.' >&2
        exit 1
    fi
    [[ "$error" == *'23505'* && "$error" == *'active_unique'* ]]
    test "$(database <<'SQL'
SELECT (SELECT indisvalid FROM pg_index WHERE indexrelid = 'incomplete_index_fixture.root_unique'::regclass),
       parent_index.indisvalid, child_index.indisvalid, child_index.indisunique,
       child.reloptions, NOT EXISTS (
           SELECT FROM pg_index WHERE indrelid = 'incomplete_index_fixture.future'::regclass
       )
FROM pg_inherits link
JOIN pg_class parent ON parent.oid = link.inhparent
JOIN pg_class child ON child.oid = link.inhrelid
JOIN pg_index parent_index ON parent_index.indexrelid = parent.oid
JOIN pg_index child_index ON child_index.indexrelid = child.oid
WHERE parent.oid = 'incomplete_index_fixture.middle_unique'::regclass
  AND child.oid = 'incomplete_index_fixture.active_unique'::regclass
  AND pg_partition_root(child.oid::regclass) = 'incomplete_index_fixture.root_unique'::regclass;
SQL
    )" = 'f|f|t|t|{fillfactor=75}|t'
    test "$(database -c "SELECT count(*) FROM incomplete_index_fixture.root WHERE id = 11")" = 2
}
assert_incomplete_unique_index

incomplete_remove='{"schemas":{"incomplete_index_fixture":{"tables":{},"objects":{}}},"filters":{"explicit":true,"index":"root_unique"}}'
if incomplete_error=$(dbadmin ddl apply - --prune <<<"$incomplete_remove" 2>&1); then
    echo 'Dropping a filtered parent removed a leaf index outside the DDL scope.' >&2
    exit 1
fi
[[ "$incomplete_error" == *'Changing existing incomplete partition index'* && "$incomplete_error" == *'explicit migration'* ]]
test "$(dbadmin ddl export incomplete_index_fixture)" = "$incomplete_snapshot"
assert_incomplete_unique_index

incomplete_invalid=${incomplete_snapshot//incomplete_index_fixture/incomplete_index_rejected}
incomplete_invalid=$(database -v "target=$incomplete_invalid" <<'SQL'
SELECT jsonb_set(:'target'::jsonb, ARRAY['schemas','incomplete_index_rejected','objects',o.key,'definition'],
    to_jsonb('CREATE UNIQUE INDEX active_unique ON incomplete_index_rejected.active(id, payload)'::text))
FROM jsonb_each(:'target'::jsonb #> '{schemas,incomplete_index_rejected,objects}') o
WHERE o.value->>'name' = 'active_unique';
SQL
)
if incomplete_error=$(dbadmin ddl apply - <<<"$incomplete_invalid" 2>&1); then
    echo 'PostgreSQL accepted an incompatible index attachment.' >&2
    exit 1
fi
[[ "$incomplete_error" == *'DDL for incomplete_index_rejected.active_unique failed'* && "$incomplete_error" == *'SQLSTATE 42P17'* ]]
test "$(database -c "SELECT to_regnamespace('incomplete_index_rejected') IS NULL")" = t

database -c 'DROP SCHEMA incomplete_index_fixture CASCADE' >/dev/null 2>&1
dbadmin ddl apply - <<<"$incomplete_snapshot" >/dev/null
test "$(dbadmin ddl export incomplete_index_fixture)" = "$incomplete_snapshot"
database -c "INSERT INTO incomplete_index_fixture.root VALUES (1, 'record'), (11, 'left'), (11, 'right')" >/dev/null
assert_incomplete_unique_index
[[ "$(dbadmin ddl apply - <<<"$incomplete_snapshot")" == *'"steps": []'* ]]

database -c 'DROP SCHEMA incomplete_index_fixture CASCADE' >/dev/null 2>&1
dbadmin backup restore - <<<"$incomplete_archive" >/dev/null
test "$(dbadmin ddl export incomplete_index_fixture)" = "$incomplete_snapshot"
test "$(database -c 'SELECT id FROM incomplete_index_fixture.unrelated')" = 88
assert_incomplete_unique_index

database -c 'DROP SCHEMA incomplete_index_fixture CASCADE' >/dev/null 2>&1
dbadmin backup restore - <<<"$incomplete_filtered_archive" >/dev/null
test "$(database -c "SELECT to_regclass('incomplete_index_fixture.unrelated') IS NULL")" = t
assert_incomplete_unique_index

database -c 'DROP SCHEMA incomplete_index_fixture CASCADE' >/dev/null 2>&1
dbadmin backup restore - <<<"$incomplete_branch_archive" >/dev/null
test "$(database <<'SQL'
SELECT to_regclass('incomplete_index_fixture.active') IS NULL,
       to_regclass('incomplete_index_fixture.active_unique') IS NULL,
       (SELECT indisvalid FROM pg_index WHERE indexrelid = 'incomplete_index_fixture.root_unique'::regclass),
       (SELECT indisvalid FROM pg_index WHERE indexrelid = 'incomplete_index_fixture.middle_unique'::regclass),
       (SELECT count(*) FROM incomplete_index_fixture.future WHERE id = 11);
SQL
)" = 't|t|f|f|2'

database <<'SQL' >/dev/null
CREATE SCHEMA incomplete_constraint_fixture;
CREATE TABLE incomplete_constraint_fixture.root (id integer NOT NULL) PARTITION BY RANGE (id);
CREATE TABLE incomplete_constraint_fixture.active PARTITION OF incomplete_constraint_fixture.root
    FOR VALUES FROM (0) TO (10);
CREATE TABLE incomplete_constraint_fixture.future PARTITION OF incomplete_constraint_fixture.root
    FOR VALUES FROM (10) TO (20);
CREATE UNIQUE INDEX root_unique ON ONLY incomplete_constraint_fixture.root(id);
ALTER TABLE incomplete_constraint_fixture.active ADD CONSTRAINT active_unique UNIQUE(id);
ALTER INDEX incomplete_constraint_fixture.root_unique ATTACH PARTITION incomplete_constraint_fixture.active_unique;
INSERT INTO incomplete_constraint_fixture.root VALUES (1), (12), (12);
SQL
incomplete_constraint_snapshot=$(dbadmin ddl export incomplete_constraint_fixture)
incomplete_constraint_archive=$(dbadmin backup save incomplete_constraint_fixture)
[[ "$incomplete_constraint_snapshot" == *'"backing_constraint": "unique-constraint"'* ]]
database -c 'DROP SCHEMA incomplete_constraint_fixture CASCADE' >/dev/null 2>&1
dbadmin backup restore - <<<"$incomplete_constraint_archive" >/dev/null
test "$(dbadmin ddl export incomplete_constraint_fixture)" = "$incomplete_constraint_snapshot"
test "$(database <<'SQL'
SELECT count(*) FROM pg_constraint c JOIN pg_inherits link ON link.inhrelid = c.conindid
WHERE c.conrelid = 'incomplete_constraint_fixture.active'::regclass AND c.conname = 'active_unique'
  AND link.inhparent = 'incomplete_constraint_fixture.root_unique'::regclass;
SQL
)" = 1
test "$(database -c 'SELECT count(*) FROM incomplete_constraint_fixture.root WHERE id = 12')" = 2
if incomplete_error=$(database -v VERBOSITY=verbose -c 'INSERT INTO incomplete_constraint_fixture.root VALUES (1)' 2>&1); then
    echo 'A duplicate was accepted after restoring a constraint-backed leaf index.' >&2
    exit 1
fi
[[ "$incomplete_error" == *'23505'* && "$incomplete_error" == *'active_unique'* ]]
echo 'PostgreSQL incomplete partitioned index retained its attachment, selective uniqueness and rollback guarantees.'
