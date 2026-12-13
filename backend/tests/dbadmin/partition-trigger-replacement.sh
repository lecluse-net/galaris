# Run inside the DbAdmin PostgreSQL test harness with its database and dbadmin helpers.

(
database <<'SQL' >/dev/null
CREATE SCHEMA protocol_partition_trigger;
CREATE SCHEMA protocol_partition_trigger_leaf;
CREATE TABLE protocol_partition_trigger.jobs (id integer, note text) PARTITION BY RANGE (id);
CREATE TABLE protocol_partition_trigger_leaf.current
    PARTITION OF protocol_partition_trigger.jobs FOR VALUES FROM (0) TO (20) PARTITION BY RANGE (id);
CREATE TABLE protocol_partition_trigger_leaf.low
    PARTITION OF protocol_partition_trigger_leaf.current FOR VALUES FROM (0) TO (10);
CREATE TABLE protocol_partition_trigger_leaf.high
    PARTITION OF protocol_partition_trigger_leaf.current FOR VALUES FROM (10) TO (20);
CREATE TABLE protocol_partition_trigger.other
    PARTITION OF protocol_partition_trigger.jobs FOR VALUES FROM (20) TO (30);
CREATE TABLE protocol_partition_trigger.audit (message text PRIMARY KEY);
INSERT INTO protocol_partition_trigger.audit VALUES ('sentinel');
CREATE TABLE protocol_partition_trigger.batches (message text NOT NULL);
CREATE FUNCTION protocol_partition_trigger.annotate() RETURNS trigger LANGUAGE plpgsql
AS $$ BEGIN NEW.note := TG_ARGV[0]; RETURN NEW; END $$;
CREATE FUNCTION protocol_partition_trigger.batch() RETURNS trigger LANGUAGE plpgsql
AS $$ BEGIN INSERT INTO protocol_partition_trigger.batches VALUES (TG_ARGV[0]); RETURN NULL; END $$;
CREATE TRIGGER mark BEFORE INSERT ON protocol_partition_trigger.jobs
FOR EACH ROW EXECUTE FUNCTION protocol_partition_trigger.annotate('old row');
CREATE TRIGGER batch AFTER INSERT ON protocol_partition_trigger.jobs
FOR EACH STATEMENT EXECUTE FUNCTION protocol_partition_trigger.batch('old batch');
CREATE TABLE protocol_partition_trigger_leaf.unrelated (id integer, note text);
CREATE TRIGGER mark BEFORE INSERT ON protocol_partition_trigger_leaf.unrelated
FOR EACH ROW EXECUTE FUNCTION protocol_partition_trigger.annotate('unrelated marker');
ALTER TABLE ONLY protocol_partition_trigger.jobs ENABLE ALWAYS TRIGGER mark;
ALTER TABLE ONLY protocol_partition_trigger.jobs ENABLE ALWAYS TRIGGER batch;
ALTER TABLE ONLY protocol_partition_trigger_leaf.current ENABLE REPLICA TRIGGER mark;
ALTER TABLE ONLY protocol_partition_trigger_leaf.low DISABLE TRIGGER mark;
ALTER TABLE ONLY protocol_partition_trigger_leaf.high ENABLE ALWAYS TRIGGER mark;
COMMENT ON TRIGGER mark ON protocol_partition_trigger.jobs IS 'Row root';
COMMENT ON TRIGGER mark ON protocol_partition_trigger_leaf.current IS 'Intermediate clone';
COMMENT ON TRIGGER mark ON protocol_partition_trigger_leaf.low IS 'Disabled clone';
COMMENT ON TRIGGER mark ON protocol_partition_trigger_leaf.high IS 'Always clone';
COMMENT ON TRIGGER batch ON protocol_partition_trigger.jobs IS 'Only on the root';
SQL

identity_sql="SELECT n.nspname, c.relname, t.tgname, t.oid, t.tgparentid, t.tgenabled,
    obj_description(t.oid, 'pg_trigger')
  FROM pg_trigger t JOIN pg_class c ON c.oid = t.tgrelid
  JOIN pg_namespace n ON n.oid = c.relnamespace
  WHERE n.nspname IN ('protocol_partition_trigger', 'protocol_partition_trigger_leaf')
    AND t.tgname IN ('mark','batch') ORDER BY 1, 2, 3"
identity=$(database -c "$identity_sql")
batch_scope='{"explicit":true,"trigger":{"identities":["\"protocol_partition_trigger\".\"jobs\".\"batch\""]}}'
batch_target=$(dbadmin ddl export protocol_partition_trigger --filters - <<<"$batch_scope")
batch_target=${batch_target/'old batch'/'new batch'}
[[ "$(dbadmin ddl diff - <<<"$batch_target")" == *'CREATE OR REPLACE TRIGGER'* ]]
dbadmin ddl apply - --prune <<<"$batch_target" >/dev/null
[[ "$(dbadmin ddl diff - <<<"$batch_target")" == *'"steps": []'* ]]
test "$(database -c "$identity_sql")" = "$identity"

root_only=$(dbadmin ddl export protocol_partition_trigger)
root_only=${root_only/'old row'/'out of scope'}
if error=$(dbadmin ddl apply - --prune <<<"$root_only" 2>&1); then
    echo 'Row trigger replacement modified partitions outside the DDL scope.' >&2
    exit 1
fi
[[ "$error" == *'protocol_partition_trigger_leaf'*'outside the DDL scope'* ]]
test "$(database -c "$identity_sql")" = "$identity"

excluded_scope='{"explicit":true,"table":["jobs","current","low","high","other"],
  "trigger":{"includes":"mark","excludes":"protocol_partition_trigger_leaf.low.mark"}}'
excluded=$(dbadmin ddl export protocol_partition_trigger protocol_partition_trigger_leaf --filters - <<<"$excluded_scope")
excluded=${excluded/'old row'/'excluded trigger'}
if error=$(dbadmin ddl apply - --prune <<<"$excluded" 2>&1); then
    echo 'Row trigger replacement modified a clone excluded by its trigger filter.' >&2
    exit 1
fi
[[ "$error" == *'protocol_partition_trigger_leaf'*'low'*'outside the DDL trigger scope'* ]]
test "$(database -c "$identity_sql")" = "$identity"

scope='{"explicit":true,"table":["jobs","current","low","high","other"],"trigger":"mark"}'
target=$(dbadmin ddl export protocol_partition_trigger protocol_partition_trigger_leaf --filters - <<<"$scope")
target=${target/'old row'/'new row'}
row_to_statement=${target/"FOR EACH ROW EXECUTE"/"/* FOR ROW */ FOR EACH STATEMENT EXECUTE"}
statement_to_row=${batch_target/"FOR EACH STATEMENT EXECUTE"/"FOR EACH ROW EXECUTE"}
if error=$(dbadmin ddl apply - <<<"$row_to_statement" 2>&1); then
    echo 'Row-to-statement trigger replacement accepted an unauthorized drop.' >&2
    exit 1
fi
[[ "$error" == *'requires explicit removal authorization (--prune)'* ]]
if error=$(dbadmin ddl apply - --prune <<<"$statement_to_row" 2>&1); then
    echo 'Statement-to-row trigger replacement modified partitions outside the DDL scope.' >&2
    exit 1
fi
[[ "$error" == *'complete partition tree in the DDL scope'* ]]
test "$(database -c "$identity_sql")" = "$identity"

wrong_relation=${target/"ON protocol_partition_trigger.jobs "/"ON protocol_partition_trigger_leaf.unrelated "}
wrong_name=${target/"CREATE TRIGGER mark "/"CREATE TRIGGER undeclared "}
for mismatched in "$wrong_relation" "$wrong_name"; do
    test "$mismatched" != "$target"
    if error=$(dbadmin ddl apply - --prune <<<"$mismatched" 2>&1); then
        echo 'Trigger replacement ignored the difference between the DDL identity and SQL target.' >&2
        exit 1
    fi
    [[ "$error" == *'SQL definition does not match the declared trigger'* ]]
done
test "$(database -c "$identity_sql")" = "$identity"
test "$(database -c "SELECT pg_get_triggerdef(oid) LIKE '%unrelated marker%' FROM pg_trigger
  WHERE tgrelid = 'protocol_partition_trigger_leaf.unrelated'::regclass AND tgname = 'mark'")" = t

failed=$(database -v "doc=$target" <<'SQL'
SELECT :'doc'::jsonb || ($json$
{
  "migrations":[{
    "name":"partition-trigger-after-failure",
    "schema":"protocol_partition_trigger",
    "when":{"change":"change-object","object":{"kind":"trigger","name":"mark","parent":"jobs"}},
    "before":["INSERT INTO protocol_partition_trigger.audit VALUES ('before')"],
    "after":["INSERT INTO protocol_partition_trigger.audit VALUES ('sentinel')"]
  }]
}
$json$)::jsonb;
SQL
)
if error=$(dbadmin ddl apply - <<<"$failed" 2>&1); then
    echo 'Partition trigger replacement committed a failing after migration.' >&2
    exit 1
fi
[[ "$error" == *'SQLSTATE 23505'* ]]
test "$(database -c "$identity_sql")" = "$identity"
test "$(database -c 'SELECT message FROM protocol_partition_trigger.audit')" = sentinel
test "$(database -c "SELECT count(*) FROM pg_trigger WHERE tgname='mark'
  AND tgrelid IN (SELECT relid FROM pg_partition_tree('protocol_partition_trigger.jobs'))
  AND pg_get_triggerdef(oid) LIKE '%old row%'")" = 5

dbadmin ddl apply - <<<"$target" >/dev/null
[[ "$(dbadmin ddl apply - <<<"$target")" == *'"steps": []'* ]]
test "$(database -c "$identity_sql")" = "$identity"
test "$(database -c "SELECT count(*) FROM pg_trigger WHERE tgname='mark'
  AND tgrelid IN (SELECT relid FROM pg_partition_tree('protocol_partition_trigger.jobs'))
  AND pg_get_triggerdef(oid) LIKE '%new row%'")" = 5
database <<'SQL' >/dev/null
INSERT INTO protocol_partition_trigger.jobs VALUES (3,'low'), (14,'high'), (22,'other');
SET session_replication_role = replica;
INSERT INTO protocol_partition_trigger.jobs VALUES (16,'replica high'), (23,'replica other');
SQL
test "$(database -c 'SELECT id,note FROM protocol_partition_trigger.jobs ORDER BY id')" = \
    $'3|low\n14|new row\n16|new row\n22|new row\n23|replica other'
test "$(database -c 'SELECT message,count(*) FROM protocol_partition_trigger.batches GROUP BY message')" = 'new batch|2'
database -c 'DROP SCHEMA protocol_partition_trigger_leaf, protocol_partition_trigger CASCADE' >/dev/null 2>&1
echo 'PostgreSQL partition trigger replacement preserves clone identities, modes, comments and atomic rollback.'
)
