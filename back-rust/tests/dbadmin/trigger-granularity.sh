# Run inside the DbAdmin PostgreSQL test harness with its database and dbadmin helpers.

(
database <<'SQL' >/dev/null
CREATE SCHEMA protocol_trigger_level;
CREATE SCHEMA protocol_trigger_level_leaf;
CREATE TABLE protocol_trigger_level.forward (id integer, note text) PARTITION BY RANGE (id);
CREATE TABLE protocol_trigger_level_leaf.forward_branch PARTITION OF protocol_trigger_level.forward
  FOR VALUES FROM (0) TO (20) PARTITION BY RANGE (id);
CREATE TABLE protocol_trigger_level_leaf.forward_low PARTITION OF protocol_trigger_level_leaf.forward_branch
  FOR VALUES FROM (0) TO (10);
CREATE TABLE protocol_trigger_level_leaf.forward_high PARTITION OF protocol_trigger_level_leaf.forward_branch
  FOR VALUES FROM (10) TO (20);
CREATE TABLE protocol_trigger_level.reverse (id integer, note text) PARTITION BY RANGE (id);
CREATE TABLE protocol_trigger_level_leaf.reverse_low PARTITION OF protocol_trigger_level.reverse FOR VALUES FROM (0) TO (10);
CREATE TABLE protocol_trigger_level_leaf.reverse_high PARTITION OF protocol_trigger_level.reverse FOR VALUES FROM (10) TO (20);
CREATE TABLE protocol_trigger_level.ordinary (id integer, note text);
CREATE TABLE protocol_trigger_level.audit (label text PRIMARY KEY, detail text);
CREATE TABLE protocol_trigger_level.statements (label text);
CREATE FUNCTION protocol_trigger_level.mark() RETURNS trigger LANGUAGE plpgsql
AS $$ BEGIN
    IF TG_LEVEL = 'ROW' THEN NEW.note := TG_ARGV[0]; RETURN NEW; END IF;
    INSERT INTO protocol_trigger_level.statements VALUES (TG_ARGV[0]);
    RETURN NULL;
END $$;
CREATE TRIGGER forward_mark BEFORE INSERT ON protocol_trigger_level.forward
FOR EACH STATEMENT EXECUTE FUNCTION protocol_trigger_level.mark('old forward statement');
CREATE TRIGGER forward_mark BEFORE INSERT ON protocol_trigger_level_leaf.forward_low
FOR EACH ROW EXECUTE FUNCTION protocol_trigger_level.mark('independent forward leaf');
CREATE TRIGGER reverse_mark BEFORE INSERT ON protocol_trigger_level.reverse
FOR EACH ROW EXECUTE FUNCTION protocol_trigger_level.mark('old reverse row');
CREATE TRIGGER ordinary_mark BEFORE INSERT ON protocol_trigger_level.ordinary
FOR EACH ROW EXECUTE FUNCTION protocol_trigger_level.mark('ordinary row');
ALTER TABLE ONLY protocol_trigger_level.forward ENABLE REPLICA TRIGGER forward_mark;
ALTER TABLE ONLY protocol_trigger_level.reverse ENABLE ALWAYS TRIGGER reverse_mark;
ALTER TABLE ONLY protocol_trigger_level_leaf.forward_low DISABLE TRIGGER forward_mark;
ALTER TABLE ONLY protocol_trigger_level_leaf.reverse_high DISABLE TRIGGER reverse_mark;
COMMENT ON TRIGGER forward_mark ON protocol_trigger_level.forward IS 'Forward root note';
COMMENT ON TRIGGER forward_mark ON protocol_trigger_level_leaf.forward_low IS 'Independent leaf note';
COMMENT ON TRIGGER reverse_mark ON protocol_trigger_level.reverse IS 'Reverse root note';
COMMENT ON TRIGGER reverse_mark ON protocol_trigger_level_leaf.reverse_high IS 'Disabled leaf note';
COMMENT ON TRIGGER ordinary_mark ON protocol_trigger_level.ordinary IS 'Ordinary operator note';
INSERT INTO protocol_trigger_level.reverse VALUES (2,'old payload'), (12,'old preserved payload');
SQL

forward_filter='{"explicit":true,"table":["forward","forward_branch","forward_low","forward_high"],"trigger":"forward_mark"}'
forward_sql="SELECT oid,tgenabled,obj_description(oid, 'pg_trigger') FROM pg_trigger
  WHERE tgrelid = 'protocol_trigger_level.forward'::regclass AND tgname = 'forward_mark'"
forward_identity=$(database -c "$forward_sql")
local_sql="SELECT oid,tgparentid,tgenabled,obj_description(oid, 'pg_trigger'),pg_get_triggerdef(oid)
  FROM pg_trigger WHERE tgrelid = 'protocol_trigger_level_leaf.forward_low'::regclass AND tgname = 'forward_mark'"
local_identity=$(database -c "$local_sql")
forward=$(dbadmin ddl export protocol_trigger_level protocol_trigger_level_leaf --filters - <<<"$forward_filter")
forward=${forward/"FOR EACH STATEMENT EXECUTE"/"FOR EACH ROW EXECUTE"}
forward=${forward/'old forward statement'/'new forward row'}
if error=$(dbadmin ddl apply - --prune <<<"$forward" 2>&1); then
    echo 'Statement-to-row trigger replacement adopted an independent local trigger.' >&2
    exit 1
fi
if [[ "$error" != *'forward_low'*'already exists'* ]]; then
    printf 'Unexpected independent trigger conflict response:\n%s\n' "$error" >&2
    exit 1
fi
test "$(database -c "$forward_sql")" = "$forward_identity"
test "$(database -c "$local_sql")" = "$local_identity"
database -c 'DROP TRIGGER forward_mark ON protocol_trigger_level_leaf.forward_low' >/dev/null

forward=$(dbadmin ddl export protocol_trigger_level protocol_trigger_level_leaf --filters - <<<"$forward_filter")
forward=${forward/"FOR EACH STATEMENT EXECUTE"/"FOR EACH ROW EXECUTE"}
forward=${forward/'old forward statement'/'new forward row'}
forward=$(database -v "doc=$forward" <<'SQL'
SELECT :'doc'::jsonb || ($json$
{"migrations":[{"name":"forward-order","schema":"protocol_trigger_level",
  "when":{"change":"change-object","object":{"kind":"trigger","name":"forward_mark","parent":"forward"}},
  "before":["INSERT INTO protocol_trigger_level.audit SELECT 'forward before',(tgtype & 1)::text FROM pg_trigger WHERE tgrelid = 'protocol_trigger_level.forward'::regclass AND tgname = 'forward_mark'"],
  "after":["INSERT INTO protocol_trigger_level.audit SELECT 'forward after',count(*)::text FROM pg_trigger WHERE tgname = 'forward_mark' AND tgparentid <> 0 AND tgenabled = 'R'"]
}]}
$json$)::jsonb;
SQL
)
forward_blocked=$(database -v "doc=$forward" <<'SQL'
SELECT :'doc'::jsonb || ($json$
{"listeners":[{"name":"veto-leaf-create","selector":{"sender":"trigger","action":"create",
  "schema":"protocol_trigger_level_leaf","parent":"forward_high","object":"forward_mark"},"effect":"no-exec"}]}
$json$)::jsonb;
SQL
)
if error=$(dbadmin ddl apply - <<<"$forward_blocked" 2>&1); then
    echo 'Statement-to-row trigger replacement ignored a leaf creation listener.' >&2
    exit 1
fi
[[ "$error" == *'veto-leaf-create'* ]]
test "$(database -c "$forward_sql")" = "$forward_identity"
test "$(database -c 'SELECT count(*) FROM protocol_trigger_level.audit')" = 0
dbadmin ddl apply - <<<"$forward" >/dev/null
test "$(database -c "$forward_sql")" = "$forward_identity"
test "$(database -c 'SELECT label,detail FROM protocol_trigger_level.audit ORDER BY label')" = \
    $'forward after|3\nforward before|0'
[[ "$(dbadmin ddl apply - <<<"$forward")" == *'"steps": []'* ]]
database <<'SQL' >/dev/null
INSERT INTO protocol_trigger_level.forward VALUES (4,'origin');
SET session_replication_role=replica;
INSERT INTO protocol_trigger_level.forward VALUES (14,'replica');
SQL
test "$(database -c 'SELECT id,note FROM protocol_trigger_level.forward ORDER BY id')" = \
    $'4|origin\n14|new forward row'

reverse_filter='{"explicit":true,"table":["reverse","reverse_low","reverse_high"],"trigger":"reverse_mark"}'
reverse=$(dbadmin ddl export protocol_trigger_level protocol_trigger_level_leaf --filters - <<<"$reverse_filter")
reverse=${reverse/"FOR EACH ROW EXECUTE"/"/* FOR ROW */ FOR EACH STATEMENT EXECUTE"}
reverse=${reverse/'old reverse row'/'new reverse statement'}
reverse=$(database -v "doc=$reverse" <<'SQL'
SELECT jsonb_set(:'doc'::jsonb - 'partition_trigger_clones',
  ARRAY['schemas','protocol_trigger_level','objects','Trigger "reverse"."reverse_mark"()'],
  (:'doc'::jsonb #> ARRAY['schemas','protocol_trigger_level','objects','Trigger "reverse"."reverse_mark"()']) - 'comment');
SQL
)
reverse_sql="SELECT t.oid,t.tgparentid,t.tgenabled,obj_description(t.oid,'pg_trigger'),pg_get_triggerdef(t.oid)
  FROM pg_trigger t WHERE t.tgname = 'reverse_mark' ORDER BY t.tgrelid"
reverse_identity=$(database -c "$reverse_sql")
reverse_root_oid=$(database -c "SELECT oid FROM pg_trigger WHERE tgrelid='protocol_trigger_level.reverse'::regclass
  AND tgname='reverse_mark'")
reverse_tables_sql="SELECT oid FROM pg_class WHERE oid IN (
  SELECT relid FROM pg_partition_tree('protocol_trigger_level.reverse')) ORDER BY oid"
reverse_tables=$(database -c "$reverse_tables_sql")
reverse_rows_sql='SELECT id,note FROM protocol_trigger_level.reverse ORDER BY id'
reverse_rows=$(database -c "$reverse_rows_sql")
if error=$(dbadmin ddl apply - <<<"$reverse" 2>&1); then
    echo 'Row-to-statement trigger replacement accepted an unauthorized destructive change.' >&2
    exit 1
fi
[[ "$error" == *'requires explicit removal authorization (--prune)'* ]]
reverse_excluded=$(database -v "doc=$reverse" <<'SQL'
SELECT jsonb_set(:'doc'::jsonb, '{filters,objects,trigger}',
  '{"includes":["reverse_mark"],"excludes":["protocol_trigger_level_leaf.reverse_high.reverse_mark"]}');
SQL
)
if error=$(dbadmin ddl apply - --prune <<<"$reverse_excluded" 2>&1); then
    echo 'Row-to-statement trigger replacement dropped an excluded clone.' >&2
    exit 1
fi
[[ "$error" == *'reverse_high'*'outside the DDL trigger scope'* ]]
test "$(database -c "$reverse_sql")" = "$reverse_identity"

reverse=$(database -v "doc=$reverse" <<'SQL'
SELECT :'doc'::jsonb || ($json$
{"migrations":[{"name":"reverse-order","schema":"protocol_trigger_level",
  "when":{"change":"change-object","object":{"kind":"trigger","name":"reverse_mark","parent":"reverse"}},
  "before":["INSERT INTO protocol_trigger_level.audit SELECT 'reverse before',count(*)::text FROM pg_trigger WHERE tgname = 'reverse_mark' AND tgparentid <> 0"],
  "after":["INSERT INTO protocol_trigger_level.audit SELECT 'reverse after',count(*)::text FROM pg_trigger WHERE tgname = 'reverse_mark' AND tgparentid <> 0"]
}]}
$json$)::jsonb;
SQL
)
reverse_failed=$(database -v "doc=$reverse" <<'SQL'
SELECT jsonb_set(:'doc'::jsonb, '{migrations,0,after,1}',
    '"INSERT INTO protocol_trigger_level.audit VALUES (''forward before'',''duplicate'')"');
SQL
)
if error=$(dbadmin ddl apply - --prune <<<"$reverse_failed" 2>&1); then
    echo 'Row-to-statement trigger replacement committed a failing post-migration.' >&2
    exit 1
fi
[[ "$error" == *'SQLSTATE 23505'* ]]
test "$(database -c "$reverse_sql")" = "$reverse_identity"
test "$(database -c "$reverse_rows_sql")" = "$reverse_rows"
test "$(database -c 'SELECT count(*) FROM protocol_trigger_level.audit')" = 2
dbadmin ddl apply - --prune <<<"$reverse" >/dev/null
test "$(database -c "$reverse_tables_sql")" = "$reverse_tables"
test "$(database -c "$reverse_rows_sql")" = "$reverse_rows"
test "$(database -c "SELECT count(*) FROM pg_trigger WHERE tgname='reverse_mark' AND tgparentid<>0")" = 0
test "$(database -c "SELECT oid <> $reverse_root_oid::oid,tgenabled,obj_description(oid,'pg_trigger') FROM pg_trigger
  WHERE tgrelid='protocol_trigger_level.reverse'::regclass AND tgname='reverse_mark'")" = 't|A|Reverse root note'
test "$(database -c "SELECT label, detail FROM protocol_trigger_level.audit WHERE label LIKE 'reverse%' ORDER BY label")" = \
    $'reverse after|0\nreverse before|2'
database -c "INSERT INTO protocol_trigger_level.reverse VALUES (6,'origin untouched')" >/dev/null
test "$(database -c 'SELECT note FROM protocol_trigger_level.reverse WHERE id=6')" = 'origin untouched'
test "$(database -c 'SELECT label,count(*) FROM protocol_trigger_level.statements GROUP BY label')" = 'new reverse statement|1'
[[ "$(dbadmin ddl apply - --prune <<<"$reverse")" == *'"steps": []'* ]]

ordinary_sql="SELECT oid,obj_description(oid,'pg_trigger') FROM pg_trigger
  WHERE tgrelid='protocol_trigger_level.ordinary'::regclass AND tgname='ordinary_mark'"
ordinary_oid=$(database -c "$ordinary_sql" | cut -d'|' -f1)
ddl=$(dbadmin ddl export protocol_trigger_level protocol_trigger_level_leaf)
[[ "$ddl" == *'"comment": "Ordinary operator note"'* ]]
legacy_ddl=$(database -v "doc=$ddl" <<'SQL'
SELECT :'doc'::jsonb #- ARRAY['schemas','protocol_trigger_level','objects','Trigger "ordinary"."ordinary_mark"()','comment'];
SQL
)
[[ "$(dbadmin ddl apply - <<<"$legacy_ddl")" == *'"steps": []'* ]]
test "$(database -c "$ordinary_sql")" = "$ordinary_oid|Ordinary operator note"
ddl=${ddl/'Ordinary operator note'/'Updated ordinary note'}
[[ "$(dbadmin ddl diff - <<<"$ddl")" == *'COMMENT ON TRIGGER'* ]]
dbadmin ddl apply - <<<"$ddl" >/dev/null
test "$(database -c "$ordinary_sql")" = "$ordinary_oid|Updated ordinary note"
archive=$(dbadmin backup save protocol_trigger_level protocol_trigger_level_leaf)
[[ "$archive" == *'Updated ordinary note'* && "$archive" == *'Reverse root note'* ]]
expected_rows=$(database -c "$reverse_rows_sql")
database -c 'DROP SCHEMA protocol_trigger_level_leaf, protocol_trigger_level CASCADE' >/dev/null 2>&1
dbadmin backup restore - <<<"$archive" >/dev/null
[[ "$(database -c "$ordinary_sql")" == *'|Updated ordinary note' ]]
test "$(database -c "$reverse_rows_sql")" = "$expected_rows"
[[ "$(dbadmin ddl apply - <<<"$ddl")" == *'"steps": []'* ]]
database -c 'DROP SCHEMA protocol_trigger_level_leaf, protocol_trigger_level CASCADE' >/dev/null 2>&1
echo 'PostgreSQL trigger granularity transitions preserve scoped identities, modes, comments, data and event order.'
)
