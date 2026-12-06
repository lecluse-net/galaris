# Run inside the DbAdmin PostgreSQL test harness with its database and dbadmin helpers.

(
database <<'SQL' >/dev/null
CREATE SCHEMA protocol_trigger_archive;
CREATE SCHEMA protocol_trigger_archive_leaf;
CREATE TABLE protocol_trigger_archive.items(id integer, note text) PARTITION BY RANGE (id);
CREATE TABLE protocol_trigger_archive_leaf.branch
  PARTITION OF protocol_trigger_archive.items FOR VALUES FROM (0) TO (20) PARTITION BY RANGE (id);
CREATE TABLE protocol_trigger_archive_leaf.low
  PARTITION OF protocol_trigger_archive_leaf.branch FOR VALUES FROM (0) TO (10);
CREATE TABLE protocol_trigger_archive_leaf.high
  PARTITION OF protocol_trigger_archive_leaf.branch FOR VALUES FROM (10) TO (20);
CREATE TABLE protocol_trigger_archive_leaf.other
  PARTITION OF protocol_trigger_archive.items FOR VALUES FROM (20) TO (30);
CREATE TABLE protocol_trigger_archive.separate (id integer, note text) PARTITION BY RANGE (id);
CREATE TABLE protocol_trigger_archive.separate_leaf
  PARTITION OF protocol_trigger_archive.separate FOR VALUES FROM (0) TO (20);
CREATE FUNCTION protocol_trigger_archive.mark_note() RETURNS trigger LANGUAGE plpgsql
AS $$ BEGIN NEW.note := 'triggered'; RETURN NEW; END $$;
CREATE TRIGGER mark BEFORE INSERT ON protocol_trigger_archive.items
FOR EACH ROW EXECUTE FUNCTION protocol_trigger_archive.mark_note();
CREATE TRIGGER mark BEFORE INSERT ON protocol_trigger_archive.separate
FOR EACH ROW EXECUTE FUNCTION protocol_trigger_archive.mark_note();
CREATE CONSTRAINT TRIGGER guard AFTER INSERT ON protocol_trigger_archive.items
DEFERRABLE INITIALLY DEFERRED FOR EACH ROW WHEN (NEW.id < 0)
EXECUTE FUNCTION protocol_trigger_archive.mark_note('guard before');
ALTER TABLE ONLY protocol_trigger_archive.items ENABLE ALWAYS TRIGGER mark;
ALTER TABLE ONLY protocol_trigger_archive_leaf.branch ENABLE REPLICA TRIGGER mark;
ALTER TABLE ONLY protocol_trigger_archive_leaf.low DISABLE TRIGGER mark;
ALTER TABLE ONLY protocol_trigger_archive_leaf.high ENABLE ALWAYS TRIGGER mark;
ALTER TABLE ONLY protocol_trigger_archive_leaf.high DISABLE TRIGGER guard;
COMMENT ON TRIGGER mark ON protocol_trigger_archive_leaf.branch IS 'Intermediate clone';
COMMENT ON TRIGGER mark ON protocol_trigger_archive_leaf.low IS 'Disabled clone';
COMMENT ON TRIGGER guard ON protocol_trigger_archive_leaf.high IS 'Constraint clone';
INSERT INTO protocol_trigger_archive.items VALUES (4,'stored low'), (14,'stored high');
SQL
state_sql="SELECT n.nspname, c.relname, t.tgname, t.tgenabled, obj_description(t.oid, 'pg_trigger')
  FROM pg_trigger t JOIN pg_class c ON c.oid=t.tgrelid
  JOIN pg_namespace n ON n.oid=c.relnamespace
  WHERE n.nspname IN ('protocol_trigger_archive','protocol_trigger_archive_leaf')
    AND t.tgname IN ('mark','guard') ORDER BY 1,2,3"
state=$(database -c "$state_sql")
row_sql='SELECT id,note FROM protocol_trigger_archive.items ORDER BY id'
rows=$(database -c "$row_sql")
old_ddl=$(dbadmin ddl export protocol_trigger_archive protocol_trigger_archive_leaf)
old_backup=$(dbadmin backup save protocol_trigger_archive protocol_trigger_archive_leaf)
[[ "$old_ddl" == *'"partition_trigger_clones"'*'Disabled clone'* ]]
[[ "$old_backup" == *'"partition_trigger_clones"'*'Intermediate clone'* ]]

bad_backup=$(database -v "doc=$old_backup" <<'SQL'
WITH archive AS (SELECT :'doc'::jsonb AS document)
SELECT jsonb_set(document, '{ddl,partition_trigger_clones}', (
    SELECT jsonb_agg(CASE WHEN clone->'trigger'->>'table' = 'low'
                             AND clone->'trigger'->>'name' = 'mark'
                    THEN jsonb_set(clone, '{root,table}', '"separate"')
                    ELSE clone END ORDER BY ordinal)
    FROM jsonb_array_elements(document#>'{ddl,partition_trigger_clones}') WITH ORDINALITY AS e(clone, ordinal)
)) FROM archive;
SQL
)
drop_schemas='DROP SCHEMA protocol_trigger_archive, protocol_trigger_archive_leaf CASCADE'
database -c "$drop_schemas" >/dev/null 2>&1
if error=$(dbadmin backup restore - <<<"$bad_backup" 2>&1); then
    echo 'Backup restored a trigger clone with an unrelated root trigger.' >&2
    exit 1
fi
[[ "$error" == *'SQLSTATE P0001'* ]]
test "$(database -c "SELECT to_regnamespace('protocol_trigger_archive') IS NULL
  AND to_regnamespace('protocol_trigger_archive_leaf') IS NULL")" = t

dbadmin backup restore - <<<"$old_backup" >/dev/null
test "$(database -c "$state_sql")" = "$state"
test "$(database -c "$row_sql")" = "$rows"
[[ "$(dbadmin ddl apply - <<<"$old_ddl")" == *'"steps": []'* ]]
database -c "$drop_schemas" >/dev/null 2>&1
dbadmin ddl apply - <<<"$old_ddl" >/dev/null
test "$(database -c "$state_sql")" = "$state"
[[ "$(dbadmin ddl diff - <<<"$old_ddl")" == *'"steps": []'* ]]

# Recreating a constraint trigger also recreates its clones, even if the
# desired metadata itself did not change.
constraint_target=${old_ddl/'guard before'/'guard after'}
dbadmin ddl apply - --prune <<<"$constraint_target" >/dev/null
test "$(database -c "$state_sql")" = "$state"
[[ "$(dbadmin ddl apply - --prune <<<"$constraint_target")" == *'"steps": []'* ]]

clone_sql="SELECT t.oid,t.tgenabled,obj_description(t.oid,'pg_trigger')
  FROM pg_trigger t WHERE t.tgrelid = 'protocol_trigger_archive_leaf.low'::regclass
    AND t.tgname = 'mark'"
low_identity=$(database -c "$clone_sql")
database <<'SQL' >/dev/null
ALTER TABLE ONLY protocol_trigger_archive_leaf.low ENABLE ALWAYS TRIGGER mark;
COMMENT ON TRIGGER mark ON protocol_trigger_archive_leaf.low IS 'Outside the filter';
ALTER TABLE ONLY protocol_trigger_archive_leaf.other ENABLE REPLICA TRIGGER mark;
COMMENT ON TRIGGER mark ON protocol_trigger_archive_leaf.other IS 'Repair inside the filter';
ALTER TABLE ONLY protocol_trigger_archive_leaf.branch ENABLE ALWAYS TRIGGER mark;
SQL
scope='{"explicit":true,"table":["items","branch","low","high","other"],"trigger":{
  "includes":"mark","excludes":"protocol_trigger_archive_leaf.low.mark"}}'
target=$(dbadmin ddl export protocol_trigger_archive protocol_trigger_archive_leaf --filters - <<<"$scope")
[[ "$target" != *'Outside the filter'* ]]
target=$(database -v "doc=$target" <<'SQL'
WITH snapshot AS (SELECT :'doc'::jsonb AS document)
SELECT jsonb_set(document, '{partition_trigger_clones}', (
    SELECT jsonb_agg(CASE WHEN clone->'trigger'->>'table' = 'other'
                    THEN clone || '{"mode":"O","comment":null}'::jsonb
                    WHEN clone->'trigger'->>'table' = 'branch'
                    THEN clone || '{"mode":"R"}'::jsonb
                    ELSE clone END ORDER BY ordinal)
    FROM jsonb_array_elements(document->'partition_trigger_clones') WITH ORDINALITY AS e(clone, ordinal)
)) FROM snapshot;
SQL
)
exact_scope=$(dbadmin ddl filters - <<<"$target")
target=$(database -v "doc=$target" -v "scope=$exact_scope" <<'SQL'
SELECT jsonb_set(:'doc'::jsonb, '{filters}', :'scope'::jsonb || '{"exact_scope":true}');
SQL
)
vetoed=$(database -v "doc=$target" <<'SQL'
SELECT :'doc'::jsonb || ($json$
{"listeners":[{"name":"veto-clone","selector":{"sender":"trigger","action":"alter",
  "schema":"protocol_trigger_archive_leaf","parent":"other","object":"mark"},"effect":"no-exec"}]}
$json$)::jsonb;
SQL
)
if error=$(dbadmin ddl apply - --prune <<<"$vetoed" 2>&1); then
    echo 'Clone metadata update ignored a listener on the second selected clone.' >&2
    exit 1
fi
[[ "$error" == *'veto-clone'* ]]
test "$(database -c "SELECT tgenabled FROM pg_trigger
  WHERE tgrelid = 'protocol_trigger_archive_leaf.branch'::regclass AND tgname = 'mark'")" = A
dbadmin ddl apply - --prune <<<"$target" >/dev/null
[[ "$(dbadmin ddl apply - --prune <<<"$target")" == *'"steps": []'* ]]
[[ "$(database -c "$clone_sql")" == *'|A|Outside the filter' ]]
test "$(database -c "SELECT tgenabled,obj_description(oid,'pg_trigger') FROM pg_trigger
  WHERE tgrelid = 'protocol_trigger_archive_leaf.other'::regclass AND tgname = 'mark'")" = 'O|'
test "$(database -c "SELECT tgenabled FROM pg_trigger
  WHERE tgrelid = 'protocol_trigger_archive_leaf.branch'::regclass AND tgname = 'mark'")" = R

legacy_ddl=$(database -v "doc=$constraint_target" <<'SQL'
SELECT :'doc'::jsonb - 'partition_trigger_clones';
SQL
)
[[ "$(dbadmin ddl apply - <<<"$legacy_ddl")" == *'"steps": []'* ]]
[[ "$(database -c "$clone_sql")" == *'|A|Outside the filter' ]]
dbadmin ddl apply - <<<"$constraint_target" >/dev/null
test "$(database -c "$clone_sql")" = "$low_identity"

legacy_archive=$(database -v "doc=$old_backup" <<'SQL'
SELECT :'doc'::jsonb #- ARRAY['ddl','partition_trigger_clones'];
SQL
)
database -c "$drop_schemas" >/dev/null 2>&1
dbadmin backup restore - <<<"$legacy_archive" >/dev/null
test "$(database -c "$row_sql")" = "$rows"
[[ "$(database -c "$clone_sql")" == *'|A|' ]]
database -c "$drop_schemas" >/dev/null 2>&1
echo 'PostgreSQL trigger clone DDL and archives preserve individual modes and comments with scoped replay and rollback.'
)
