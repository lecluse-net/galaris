# Run inside the DbAdmin PostgreSQL test harness with its database and dbadmin helpers.

(
database <<'SQL' >/dev/null
CREATE SCHEMA enum_fk_queue;
CREATE SCHEMA enum_fk_client;
CREATE TYPE enum_fk_queue.state AS ENUM ('ready','retired','closed');
CREATE TABLE enum_fk_queue.jobs (id integer, state enum_fk_queue.state,
  PRIMARY KEY (id, state)) PARTITION BY RANGE (id);
CREATE TABLE enum_fk_queue.current_jobs PARTITION OF enum_fk_queue.jobs FOR VALUES FROM (0) TO (100);
CREATE TABLE enum_fk_queue.future_jobs PARTITION OF enum_fk_queue.jobs FOR VALUES FROM (100) TO (200);
CREATE TABLE enum_fk_client.references_jobs (id integer, state enum_fk_queue.state);
INSERT INTO enum_fk_queue.jobs VALUES (1,'retired'), (101,'ready');
INSERT INTO enum_fk_client.references_jobs VALUES (1,'retired'), (101,'ready'), (-1,'retired');
ALTER TABLE enum_fk_client.references_jobs ADD CONSTRAINT target_job
  FOREIGN KEY (id,state) REFERENCES enum_fk_queue.jobs (id,state)
  MATCH FULL ON DELETE CASCADE ON UPDATE NO ACTION DEFERRABLE INITIALLY DEFERRED NOT VALID;
COMMENT ON CONSTRAINT target_job ON enum_fk_client.references_jobs IS 'Externally scoped key';
DO $$
DECLARE inherited_name name;
BEGIN
    SELECT conname INTO STRICT inherited_name FROM pg_constraint
    WHERE contype = 'f' AND conparentid <> 0 AND conrelid = 'enum_fk_client.references_jobs'::regclass
      AND confrelid = 'enum_fk_queue.current_jobs'::regclass;
    EXECUTE format('ALTER TABLE enum_fk_client.references_jobs RENAME CONSTRAINT %I TO current_job_key', inherited_name);
END
$$;
COMMENT ON CONSTRAINT current_job_key ON enum_fk_client.references_jobs IS 'Reference to current jobs';
CREATE TABLE enum_fk_client.audit (phase text PRIMARY KEY);
SQL
desired=$(cat <<'JSON'
{
 "schemas":{"enum_fk_queue":{"tables":{},"objects":{},"enums":{
   "state":{"values":["closed","ready"],"comment":null}
 }}},
 "filters":{"explicit":true,"enum":["state"]},
 "enum_mappings":{"enum_fk_queue":{"state":{"retired":"closed"}}}
}
JSON
)
failing=$(cat <<'JSON'
{
 "schemas":{"enum_fk_queue":{"tables":{},"objects":{},"enums":{
   "state":{"values":["closed","ready"],"comment":null}
 }}},
 "filters":{"explicit":true,"enum":["state"]},
 "enum_mappings":{"enum_fk_queue":{"state":{"retired":"closed"}}},
 "migrations":[{
  "name":"unmatched-reference",
  "schema":"enum_fk_queue",
  "when":{"change":"change-enum","name":"state"},
  "before":["INSERT INTO enum_fk_client.audit VALUES ('before')"],
  "after":["INSERT INTO enum_fk_client.audit VALUES ('after')",
    "INSERT INTO enum_fk_client.references_jobs VALUES (999,'closed')"]
 }]
}
JSON
)
table_oids="SELECT 'enum_fk_queue.jobs'::regclass::oid,
   'enum_fk_queue.current_jobs'::regclass::oid, 'enum_fk_queue.future_jobs'::regclass::oid,
   'enum_fk_client.references_jobs'::regclass::oid"
fk_state="SELECT conname, convalidated, condeferrable, condeferred,
   pg_get_constraintdef(oid, false), obj_description(oid, 'pg_constraint')
 FROM pg_constraint WHERE contype='f' AND conrelid='enum_fk_client.references_jobs'::regclass
 ORDER BY conname"
fk_oids="SELECT oid FROM pg_constraint WHERE contype='f' AND
 conrelid='enum_fk_client.references_jobs'::regclass ORDER BY oid"
old_tables=$(database -c "$table_oids")
old_keys=$(database -c "$fk_state")
old_key_oids=$(database -c "$fk_oids")
old_type=$(database -c "SELECT 'enum_fk_queue.state'::regtype::oid")
database -c 'ALTER TABLE enum_fk_client.references_jobs DISABLE TRIGGER ALL' >/dev/null
if error=$(dbadmin ddl apply - <<<"$desired" 2>&1); then
    echo 'ENUM replacement silently enabled customized reference triggers.' >&2
    exit 1
fi
[[ "$error" == *'target_job'*'unsupported metadata'* ]]
test "$(database -c "$fk_oids")" = "$old_key_oids"
test "$(database -c "SELECT 'enum_fk_queue.state'::regtype::oid")" = "$old_type"
database -c 'ALTER TABLE enum_fk_client.references_jobs ENABLE TRIGGER ALL' >/dev/null

if error=$(dbadmin ddl apply - <<<"$failing" 2>&1); then
    echo 'ENUM replacement accepted an invalid deferred reference.' >&2
    exit 1
fi
[[ "$error" == *'SQLSTATE 23503'* ]]
test "$(database -c "$table_oids")" = "$old_tables"
test "$(database -c "$fk_oids")" = "$old_key_oids"
test "$(database -c "$fk_state")" = "$old_keys"
test "$(database -c "SELECT 'enum_fk_queue.state'::regtype::oid")" = "$old_type"
test "$(database -c 'SELECT state FROM enum_fk_client.references_jobs WHERE id=1')" = retired
test "$(database -c 'SELECT count(*) FROM enum_fk_client.audit')" = 0

dbadmin ddl apply - <<<"$desired" >/dev/null
test "$(database -c "$table_oids")" = "$old_tables"
test "$(database -c "$fk_oids")" != "$old_key_oids"
test "$(database -c "$fk_state")" = "$old_keys"
test "$(database -c "SELECT 'enum_fk_queue.state'::regtype::oid")" != "$old_type"
test "$(database -c 'SELECT state FROM enum_fk_client.references_jobs WHERE id=-1')" = closed
test "$(database -c 'SELECT state FROM enum_fk_queue.current_jobs WHERE id=1')" = closed
if error=$(database -c "INSERT INTO enum_fk_client.references_jobs VALUES (NULL, 'closed')" 2>&1); then
    echo 'Recreated foreign key no longer enforces MATCH FULL.' >&2
    exit 1
fi
[[ "$error" == *'MATCH FULL'* ]]
database -c 'DELETE FROM enum_fk_queue.jobs WHERE id=1' >/dev/null
test "$(database -c 'SELECT id FROM enum_fk_client.references_jobs ORDER BY id')" = $'-1\n101'
[[ "$(dbadmin ddl apply - <<<"$desired")" == *'"steps": []'* ]]

pruned=$(cat <<'JSON'
{
 "schemas":{
  "enum_fk_queue":{"tables":{},"objects":{},"enums":{
   "state":{"values":["ready","closed"],"comment":null}
  }},
  "enum_fk_client":{"tables":{},"objects":{}}
 },
 "filters":{"explicit":true,"enum":["state"],"ref-constraint":["target_job"]},
 "enum_mappings":{"enum_fk_queue":{"state":{"closed":"closed"}}}
}
JSON
)
if error=$(dbadmin ddl apply - <<<"$pruned" 2>&1); then
    echo 'ENUM replacement removed a declared foreign key without explicit authorization.' >&2
    exit 1
fi
[[ "$error" == *'Removal needs explicit authorization'*'target_job'* ]]
dbadmin ddl apply - --prune <<<"$pruned" >/dev/null
test "$(database -c "$fk_state")" = ""
test "$(database -c 'SELECT enum_range(NULL::enum_fk_queue.state)')" = '{ready,closed}'
test "$(database -c 'SELECT id FROM enum_fk_client.references_jobs ORDER BY id')" = $'-1\n101'
[[ "$(dbadmin ddl apply - --prune <<<"$pruned")" == *'"steps": []'* ]]
echo 'PostgreSQL ENUM replacement preserves canonical foreign keys, clone metadata, referential actions and rollback.'
)
