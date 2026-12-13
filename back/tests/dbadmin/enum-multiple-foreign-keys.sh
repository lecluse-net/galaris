# Run inside the DbAdmin PostgreSQL test harness with its database and dbadmin helpers.

(
database <<'SQL' >/dev/null
CREATE SCHEMA enum_multifk_queue;
CREATE SCHEMA enum_multifk_client;
CREATE TYPE enum_multifk_queue.state AS ENUM ('ready','retired','closed');
CREATE TABLE enum_multifk_queue.jobs (id integer, state enum_multifk_queue.state,
  PRIMARY KEY (id, state)) PARTITION BY RANGE (id);
CREATE TABLE enum_multifk_queue.jobs_low PARTITION OF enum_multifk_queue.jobs FOR VALUES FROM (0) TO (50);
CREATE TABLE enum_multifk_queue.jobs_high PARTITION OF enum_multifk_queue.jobs FOR VALUES FROM (50) TO (100);
CREATE TABLE enum_multifk_client.refs (
  id integer, state enum_multifk_queue.state, alternate_id integer, alternate_state enum_multifk_queue.state
) PARTITION BY RANGE (id);
CREATE TABLE enum_multifk_client.refs_low PARTITION OF enum_multifk_client.refs FOR VALUES FROM (0) TO (50);
CREATE TABLE enum_multifk_client.refs_high PARTITION OF enum_multifk_client.refs FOR VALUES FROM (50) TO (100);
INSERT INTO enum_multifk_queue.jobs VALUES (1,'retired'), (2,'closed'), (51,'ready'), (71,'ready');
INSERT INTO enum_multifk_client.refs VALUES (1,'retired',71,'ready'), (51,'ready',1,'retired');
ALTER TABLE enum_multifk_client.refs ADD CONSTRAINT direct_job
  FOREIGN KEY (id,state) REFERENCES enum_multifk_queue.jobs (id,state)
  ON DELETE CASCADE DEFERRABLE INITIALLY DEFERRED;
ALTER TABLE enum_multifk_client.refs ADD CONSTRAINT alternate_job
  FOREIGN KEY (alternate_id,alternate_state) REFERENCES enum_multifk_queue.jobs (id,state)
  MATCH FULL ON DELETE SET NULL ON UPDATE CASCADE DEFERRABLE INITIALLY DEFERRED;
ALTER TABLE enum_multifk_client.refs ADD CONSTRAINT also_direct_job
  FOREIGN KEY (id,state) REFERENCES enum_multifk_queue.jobs (id,state)
  ON DELETE NO ACTION DEFERRABLE INITIALLY DEFERRED;
COMMENT ON CONSTRAINT direct_job ON enum_multifk_client.refs IS 'Direct job';
COMMENT ON CONSTRAINT alternate_job ON enum_multifk_client.refs IS 'Alternate job';
COMMENT ON CONSTRAINT also_direct_job ON enum_multifk_client.refs IS 'Second key on the direct columns';

DO $$
DECLARE
    low_name name;
    high_name name;
BEGIN
    SELECT c.conname INTO STRICT low_name FROM pg_constraint c
    JOIN pg_constraint p ON p.oid = c.conparentid WHERE p.conname = 'direct_job'
      AND c.conrelid = 'enum_multifk_client.refs'::regclass
      AND c.confrelid = 'enum_multifk_queue.jobs_low'::regclass;
    SELECT c.conname INTO STRICT high_name FROM pg_constraint c
    JOIN pg_constraint p ON p.oid = c.conparentid WHERE p.conname = 'direct_job'
      AND c.conrelid = 'enum_multifk_client.refs'::regclass
      AND c.confrelid = 'enum_multifk_queue.jobs_high'::regclass;
    EXECUTE format('ALTER TABLE enum_multifk_client.refs RENAME CONSTRAINT %I TO synthetic_swap', low_name);
    EXECUTE format('ALTER TABLE enum_multifk_client.refs RENAME CONSTRAINT %I TO %I', high_name, low_name);
    EXECUTE format('ALTER TABLE enum_multifk_client.refs RENAME CONSTRAINT synthetic_swap TO %I', high_name);
    EXECUTE format('COMMENT ON CONSTRAINT %I ON enum_multifk_client.refs IS %L', high_name, 'Direct low partition');
    EXECUTE format('COMMENT ON CONSTRAINT %I ON enum_multifk_client.refs IS %L', low_name, 'Direct high partition');
END
$$;
ALTER TABLE enum_multifk_client.refs_low RENAME CONSTRAINT alternate_job TO alternate_low;
COMMENT ON CONSTRAINT alternate_low ON enum_multifk_client.refs_low IS 'Alternate child';
CREATE TABLE enum_multifk_client.audit (phase text PRIMARY KEY);
SQL
desired=$(cat <<'JSON'
{
 "schemas":{"enum_multifk_queue":{"tables":{},"objects":{},"enums":{
   "state":{"values":["closed","ready"],"comment":null}
 }}},
 "filters":{"explicit":true,"enum":["state"]},
 "enum_mappings":{"enum_multifk_queue":{"state":{"retired":"closed"}}}
}
JSON
)
failing=$(cat <<'JSON'
{
 "schemas":{"enum_multifk_queue":{"tables":{},"objects":{},"enums":{
   "state":{"values":["closed","ready"],"comment":null}
 }}},
 "filters":{"explicit":true,"enum":["state"]},
 "enum_mappings":{"enum_multifk_queue":{"state":{"retired":"closed"}}},
 "migrations":[{
  "name":"unmatched-alternate-job",
  "schema":"enum_multifk_queue",
  "when":{"change":"change-enum","name":"state"},
  "before":["INSERT INTO enum_multifk_client.audit VALUES ('before')"],
  "after":["INSERT INTO enum_multifk_client.audit VALUES ('after')",
    "INSERT INTO enum_multifk_client.refs VALUES (2,'closed',999,'closed')"]
 }]
}
JSON
)
state_query="SELECT c.conrelid::regclass::text, c.confrelid::regclass::text, p.conname, c.conname,
    pg_get_constraintdef(c.oid, false), obj_description(c.oid, 'pg_constraint')
  FROM pg_constraint c LEFT JOIN pg_constraint p ON p.oid=c.conparentid
  WHERE c.contype='f' AND c.conrelid IN ('enum_multifk_client.refs'::regclass,
    'enum_multifk_client.refs_low'::regclass, 'enum_multifk_client.refs_high'::regclass)
  ORDER BY 1, 2, 4"
oids_query="SELECT c.oid FROM pg_constraint c WHERE c.contype='f'
  AND c.conrelid IN ('enum_multifk_client.refs'::regclass,
    'enum_multifk_client.refs_low'::regclass, 'enum_multifk_client.refs_high'::regclass)
  ORDER BY c.oid"
old_state=$(database -c "$state_query")
old_oids=$(database -c "$oids_query")
old_type=$(database -c "SELECT 'enum_multifk_queue.state'::regtype::oid")
if error=$(dbadmin ddl apply - <<<"$failing" 2>&1); then
    echo 'ENUM replacement accepted an invalid deferred alternate reference.' >&2
    exit 1
fi
[[ "$error" == *'SQLSTATE 23503'* ]]
test "$(database -c "$state_query")" = "$old_state"
test "$(database -c "$oids_query")" = "$old_oids"
test "$(database -c "SELECT 'enum_multifk_queue.state'::regtype::oid")" = "$old_type"
test "$(database -c 'SELECT state FROM enum_multifk_client.refs WHERE id=1')" = retired
test "$(database -c 'SELECT count(*) FROM enum_multifk_client.audit')" = 0

dbadmin ddl apply - <<<"$desired" >/dev/null
test "$(database -c "$state_query")" = "$old_state"
test "$(database -c "$oids_query")" != "$old_oids"
test "$(database -c "SELECT 'enum_multifk_queue.state'::regtype::oid")" != "$old_type"
test "$(database -c 'SELECT alternate_state FROM enum_multifk_client.refs WHERE id=51')" = closed
database -c "UPDATE enum_multifk_queue.jobs SET state='closed' WHERE id=71" >/dev/null
test "$(database -c 'SELECT alternate_state FROM enum_multifk_client.refs WHERE id=1')" = closed
database -c 'DELETE FROM enum_multifk_queue.jobs WHERE id=1' >/dev/null
test "$(database -c 'SELECT id,alternate_id,alternate_state FROM enum_multifk_client.refs')" = '51||'
[[ "$(dbadmin ddl apply - <<<"$desired")" == *'"steps": []'* ]]
echo 'PostgreSQL ENUM replacement preserves overlapping foreign keys, swapped clone names, distinct actions and rollback.'
)
