# Run inside the DbAdmin PostgreSQL test harness with its database and dbadmin helpers.

database <<'SQL' >/dev/null
CREATE ROLE enum_partition_reader NOLOGIN;
CREATE SCHEMA protocol_partition_root;
CREATE SCHEMA protocol_partition_leaf;
CREATE SCHEMA protocol_partition_clients;
CREATE TABLE protocol_partition_clients.kinds (id integer, revision integer, PRIMARY KEY (id, revision));
INSERT INTO protocol_partition_clients.kinds VALUES (1, 1);
SET search_path = protocol_partition_root;
CREATE TYPE state AS ENUM ('retired', 'ready', 'dormant');
CREATE TABLE items (
    old_column integer,
    id integer GENERATED ALWAYS AS IDENTITY (INCREMENT BY 3 START WITH 10),
    status state NOT NULL DEFAULT 'retired',
    payload text NOT NULL,
    flags state[] DEFAULT '[4:5]={retired,ready}',
    kind integer NOT NULL DEFAULT 1,
    kind_revision integer DEFAULT 1,
    PRIMARY KEY (id, status),
    CONSTRAINT short_payload CHECK (length(payload) < 80),
    CONSTRAINT item_kind FOREIGN KEY (kind, kind_revision)
        REFERENCES protocol_partition_clients.kinds (id, revision) ON DELETE SET NULL (kind_revision)
) PARTITION BY LIST (status);
CREATE TABLE items_retired PARTITION OF items FOR VALUES IN ('retired') PARTITION BY HASH (id);
CREATE TABLE protocol_partition_leaf.old_zero PARTITION OF items_retired FOR VALUES WITH (MODULUS 2, REMAINDER 0);
CREATE TABLE protocol_partition_leaf.old_one PARTITION OF items_retired FOR VALUES WITH (MODULUS 2, REMAINDER 1);
CREATE TABLE protocol_partition_leaf.active PARTITION OF items FOR VALUES IN ('ready');
CREATE TABLE protocol_partition_leaf.other PARTITION OF items DEFAULT;
ALTER TABLE items DROP COLUMN old_column;
ALTER TABLE ONLY protocol_partition_leaf.active ALTER COLUMN flags SET DEFAULT '[7:8]={retired,NULL}';
CREATE INDEX items_payload ON items (payload);
ALTER TABLE items REPLICA IDENTITY FULL;
CREATE TABLE protocol_partition_leaf.audit (id integer);
CREATE FUNCTION protocol_partition_leaf.track_insert() RETURNS trigger LANGUAGE plpgsql
AS $$ BEGIN INSERT INTO protocol_partition_leaf.audit VALUES (NEW.id); RETURN NEW; END $$;
CREATE TRIGGER partition_insert AFTER INSERT ON items FOR EACH ROW
    EXECUTE FUNCTION protocol_partition_leaf.track_insert();
ALTER TABLE items ENABLE ROW LEVEL SECURITY;
CREATE POLICY visible_items ON items FOR SELECT TO enum_partition_reader USING (status = 'ready');
GRANT USAGE ON SCHEMA protocol_partition_root TO enum_partition_reader;
GRANT SELECT (id,status,payload) ON items TO enum_partition_reader;
COMMENT ON TABLE items IS 'Synthetic partition fixture';
COMMENT ON COLUMN items.payload IS 'A readable example';
INSERT INTO items(status,payload) VALUES ('retired','move one'), ('retired','move two'),
    ('ready','stay'), ('dormant','default');
ALTER TABLE ONLY protocol_partition_leaf.old_zero ENABLE REPLICA TRIGGER partition_insert;
ALTER TABLE ONLY protocol_partition_leaf.other DISABLE TRIGGER partition_insert;
COMMENT ON TRIGGER partition_insert ON protocol_partition_leaf.old_zero IS 'Replica leaf';
COMMENT ON TRIGGER partition_insert ON protocol_partition_leaf.other IS 'Disabled leaf';
CREATE TABLE protocol_partition_clients.references_items (id integer, status state);
INSERT INTO protocol_partition_clients.references_items VALUES (10,'retired'), (16,'ready'), (-1,'retired');
ALTER TABLE protocol_partition_clients.references_items ADD CONSTRAINT links_items
    FOREIGN KEY (id,status) REFERENCES items (id,status)
    MATCH FULL ON DELETE CASCADE ON UPDATE CASCADE DEFERRABLE INITIALLY DEFERRED NOT VALID;
COMMENT ON CONSTRAINT links_items ON protocol_partition_clients.references_items IS 'External fixture reference';
DO $$
DECLARE inherited_name name;
BEGIN
    SELECT conname INTO STRICT inherited_name FROM pg_constraint
    WHERE contype = 'f' AND conparentid <> 0
      AND conrelid = 'protocol_partition_clients.references_items'::regclass
      AND confrelid = 'protocol_partition_leaf.active'::regclass;
    EXECUTE format('ALTER TABLE protocol_partition_clients.references_items RENAME CONSTRAINT %I TO active_items_key',
        inherited_name);
END $$;
COMMENT ON CONSTRAINT active_items_key ON protocol_partition_clients.references_items IS 'Cloned fixture reference';
SQL

partition_before=$(dbadmin ddl export protocol_partition_root protocol_partition_leaf)
partition_after=${partition_before//\"retired\"/\"queued\"}
partition_after=${partition_after//"IN ('retired')"/"IN ('queued')"}
partition_after=${partition_after//"'retired'::"/"'ready'::"}
partition_after=${partition_after//"{retired,ready}"/"{ready,ready}"}
partition_after=${partition_after//"{retired,NULL}"/"{ready,NULL}"}
partition_target="${partition_after%\}}, \"enum_mappings\":{\"protocol_partition_root\":{\"state\":{\"retired\":\"ready\"}}}}"
partition_oids=$(database -c "SELECT 'protocol_partition_root.items'::regclass::oid,
   'protocol_partition_root.state'::regtype::oid, 'protocol_partition_root.items_id_seq'::regclass::oid")
partition_fk_state_sql="SELECT conname, convalidated, condeferrable, condeferred,
    pg_get_constraintdef(oid, false), obj_description(oid, 'pg_constraint')
  FROM pg_constraint WHERE contype = 'f' AND
    conrelid IN ('protocol_partition_clients.references_items'::regclass,
                 'protocol_partition_root.items'::regclass)
  ORDER BY conname"
partition_fk_oid_sql="SELECT oid FROM pg_constraint WHERE contype = 'f' AND
    conrelid IN ('protocol_partition_clients.references_items'::regclass,
                 'protocol_partition_root.items'::regclass)
  ORDER BY oid"
partition_fk_state=$(database -c "$partition_fk_state_sql")
partition_fk_oid=$(database -c "$partition_fk_oid_sql")
partition_plan=$(dbadmin ddl diff - <<<"$partition_target")
[[ "$partition_plan" == *'OVERRIDING SYSTEM VALUE'* && "$partition_plan" == *'SET SCHEMA'* ]]
test "$(dbadmin ddl export protocol_partition_root protocol_partition_leaf)" = "$partition_before"

partition_veto="${partition_target%\}}, \"listeners\":[{\"name\":\"keep-leaf-identity\",
  \"selector\":{\"sender\":\"table\",\"schema\":\"protocol_partition_leaf\",\"object\":\"active\",\"action\":\"alter\"},
  \"effect\":\"no-exec\"}]}"
if dbadmin ddl apply - <<<"$partition_veto" >/dev/null 2>&1; then
    echo 'DbAdmin unexpectedly rebuilt a partition vetoed by a table listener.' >&2
    exit 1
fi
test "$(dbadmin ddl export protocol_partition_root protocol_partition_leaf)" = "$partition_before"

database -c 'CREATE VIEW protocol_partition_leaf.uses_items AS SELECT id FROM protocol_partition_root.items' >/dev/null
if partition_error=$(dbadmin ddl apply - <<<"$partition_target" 2>&1); then
    echo 'DbAdmin unexpectedly accepted an OID-bound view outside the rebuild scope.' >&2
    exit 1
fi
[[ "$partition_error" == *'a view or materialized view depends on the partition tree'* ]]
database -c 'DROP VIEW protocol_partition_leaf.uses_items' >/dev/null

database <<'SQL' >/dev/null
CREATE TABLE protocol_partition_clients.references_branch (id integer, status protocol_partition_root.state);
INSERT INTO protocol_partition_clients.references_branch VALUES (10, 'retired');
ALTER TABLE protocol_partition_clients.references_branch ADD CONSTRAINT branch_key
    FOREIGN KEY (id, status) REFERENCES protocol_partition_root.items_retired (id, status) NOT VALID;
SQL
if partition_error=$(dbadmin ddl apply - <<<"$partition_target" 2>&1); then
    echo 'DbAdmin unexpectedly accepted an unvalidated direct branch reference whose target would move.' >&2
    exit 1
fi
[[ "$partition_error" == *'NOT VALID foreign key'*'branch_key'*'rebuilt partition branch'* ]]
test "$(database -c 'SELECT id,status FROM protocol_partition_clients.references_branch')" = '10|retired'
database -c 'DROP TABLE protocol_partition_clients.references_branch' >/dev/null

database -c 'ALTER TABLE protocol_partition_clients.references_items DISABLE TRIGGER ALL' >/dev/null
if partition_error=$(dbadmin ddl apply - <<<"$partition_target" 2>&1); then
    echo 'DbAdmin unexpectedly accepted a foreign key with customized internal triggers.' >&2
    exit 1
fi
[[ "$partition_error" == *'links_items'*'unsupported metadata'* ]]
test "$(database -c "$partition_fk_oid_sql")" = "$partition_fk_oid"
database -c 'ALTER TABLE protocol_partition_clients.references_items ENABLE TRIGGER ALL' >/dev/null

database -c 'CREATE PUBLICATION enum_partition_fixture FOR TABLE protocol_partition_root.items' >/dev/null 2>&1
if partition_error=$(dbadmin ddl apply - <<<"$partition_target" 2>&1); then
    echo 'DbAdmin unexpectedly rebuilt a published partition tree.' >&2
    exit 1
fi
[[ "$partition_error" == *'the partition tree participates in logical replication'* ]]
database -c 'DROP PUBLICATION enum_partition_fixture' >/dev/null
test "$(dbadmin ddl export protocol_partition_root protocol_partition_leaf)" = "$partition_before"

partition_drift="${partition_target%\}}, \"migrations\":[{\"name\":\"rename-local-metadata\",
  \"schema\":\"protocol_partition_root\",\"when\":{\"change\":\"change-enum\",\"name\":\"state\"},
  \"before\":[\"COMMENT ON COLUMN protocol_partition_leaf.active.flags IS 'drift'\"]}]}"
if partition_error=$(dbadmin ddl apply - <<<"$partition_drift" 2>&1); then
    echo 'DbAdmin unexpectedly rebuilt a partition whose metadata changed after inspection.' >&2
    exit 1
fi
[[ "$partition_error" == *'DDL for protocol_partition_root.state failed'*'SQLSTATE P0001'* ]]
test "$(dbadmin ddl export protocol_partition_root protocol_partition_leaf)" = "$partition_before"

database -c "INSERT INTO protocol_partition_root.items(id,status,payload) OVERRIDING SYSTEM VALUE VALUES (10,'ready','conflict')" >/dev/null
if partition_error=$(dbadmin ddl apply - <<<"$partition_target" 2>&1); then
    echo 'DbAdmin unexpectedly accepted a duplicate key produced by the mapping.' >&2
    exit 1
fi
if [[ "$partition_error" != *'SQLSTATE 23505'* ]]; then
    printf 'Expected a uniqueness violation after mapping the ENUM labels. Got %s\n' "$partition_error" >&2
    exit 1
fi
test "$(database -c "SELECT 'protocol_partition_root.items'::regclass::oid,
   'protocol_partition_root.state'::regtype::oid, 'protocol_partition_root.items_id_seq'::regclass::oid")" = "$partition_oids"
test "$(database -c 'SELECT count(*) FROM protocol_partition_root.items')" = 5
test "$(database -c 'SELECT last_value FROM protocol_partition_root.items_id_seq')" = 19
test "$(database -c "$partition_fk_oid_sql")" = "$partition_fk_oid"
test "$(database -c "$partition_fk_state_sql")" = "$partition_fk_state"
test "$(dbadmin ddl export protocol_partition_root protocol_partition_leaf)" = "$partition_before"
database -c "DELETE FROM protocol_partition_root.items WHERE id=10 AND status='ready';
  DELETE FROM protocol_partition_leaf.audit WHERE id=10 AND ctid =
  (SELECT ctid FROM protocol_partition_leaf.audit WHERE id=10 ORDER BY ctid DESC LIMIT 1)" >/dev/null

partition_invalid_link="${partition_target%\}}, \"migrations\":[{\"name\":\"foreign-key-after-copy\",
  \"schema\":\"protocol_partition_root\",\"when\":{\"change\":\"change-enum\",\"name\":\"state\"},
  \"after\":[\"INSERT INTO protocol_partition_clients.references_items VALUES (999,'ready')\"]}]}"
if partition_error=$(dbadmin ddl apply - <<<"$partition_invalid_link" 2>&1); then
    echo 'DbAdmin unexpectedly committed a deferred invalid reference after rebuilding the tree.' >&2
    exit 1
fi
[[ "$partition_error" == *'SQLSTATE 23503'* ]]
test "$(database -c "$partition_fk_oid_sql")" = "$partition_fk_oid"
test "$(database -c "$partition_fk_state_sql")" = "$partition_fk_state"
test "$(database -c 'SELECT id,status FROM protocol_partition_clients.references_items ORDER BY id')" = \
    $'-1|retired\n10|retired\n16|ready'
test "$(dbadmin ddl export protocol_partition_root protocol_partition_leaf)" = "$partition_before"

dbadmin ddl apply - <<<"$partition_target" >/dev/null
test "$(dbadmin ddl export protocol_partition_root protocol_partition_leaf)" = "$partition_after"
[[ "$(dbadmin ddl apply - <<<"$partition_target")" == *'"steps": []'* ]]
test "$(database -c "SELECT count(*) FROM pg_namespace WHERE nspname ~ '^dbadmin_partition_[a-f0-9]{32}$'")" = 0
test "$(database -c 'SELECT id,status,tableoid::regclass,flags FROM protocol_partition_root.items ORDER BY id')" = \
    $'10|ready|protocol_partition_leaf.active|[4:5]={ready,ready}\n13|ready|protocol_partition_leaf.active|[4:5]={ready,ready}\n16|ready|protocol_partition_leaf.active|[4:5]={ready,ready}\n19|dormant|protocol_partition_leaf.other|[4:5]={ready,ready}'
test "$(database -c "SELECT count(*) FROM pg_partition_tree('protocol_partition_root.items_payload') WHERE isleaf")" = 4
test "$(database -c 'SELECT count(*) FROM protocol_partition_leaf.audit')" = 4
test "$(database -c "SELECT tgrelid::regclass, tgenabled, obj_description(oid, 'pg_trigger')
    FROM pg_trigger WHERE tgname = 'partition_insert' AND tgrelid IN
    ('protocol_partition_leaf.old_zero'::regclass, 'protocol_partition_leaf.other'::regclass)
    ORDER BY tgrelid::regclass::text")" = $'protocol_partition_leaf.old_zero|R|Replica leaf\nprotocol_partition_leaf.other|D|Disabled leaf'
test "$(database -c 'SET ROLE enum_partition_reader; SELECT count(status) FROM protocol_partition_root.items')" = $'SET\n3'
test "$(database -c "INSERT INTO protocol_partition_root.items(status,payload) VALUES ('queued','new')
    RETURNING id, tableoid::regclass")" = $'22|protocol_partition_leaf.old_one\nINSERT 0 1'
test "$(database -c "INSERT INTO protocol_partition_leaf.active(id,status,payload)
    OVERRIDING SYSTEM VALUE VALUES (30,'ready','local default') RETURNING flags")" = $'[7:8]={ready,NULL}\nINSERT 0 1'
test "$(database -c "$partition_fk_state_sql")" = "$partition_fk_state"
test "$(database -c "$partition_fk_oid_sql")" != "$partition_fk_oid"
test "$(database -c 'SELECT id,status FROM protocol_partition_clients.references_items ORDER BY id')" = \
    $'-1|ready\n10|ready\n16|ready'
if partition_error=$(database -c "INSERT INTO protocol_partition_clients.references_items VALUES (NULL,'ready')" 2>&1); then
    echo 'Rebuilt external foreign key no longer enforces MATCH FULL.' >&2
    exit 1
fi
[[ "$partition_error" == *'MATCH FULL'* ]]
if partition_error=$(database -c "INSERT INTO protocol_partition_root.items(id,status,payload,kind)
    OVERRIDING SYSTEM VALUE VALUES (999,'ready','unknown',999)" 2>&1); then
    echo 'Rebuilt partition tree no longer enforces the outgoing foreign key.' >&2
    exit 1
fi
[[ "$partition_error" == *'item_kind'* ]]
database -c "UPDATE protocol_partition_root.items SET id=DEFAULT WHERE id=10 AND status='ready';
  DELETE FROM protocol_partition_root.items WHERE id=16" >/dev/null
test "$(database -c 'SELECT id,status FROM protocol_partition_clients.references_items ORDER BY id')" = \
    $'-1|ready\n25|ready'
database -c 'DELETE FROM protocol_partition_clients.kinds WHERE id=1 AND revision=1' >/dev/null
test "$(database -c 'SELECT count(*) FROM protocol_partition_root.items WHERE kind=1 AND kind_revision IS NULL')" = 5
echo 'PostgreSQL partition ENUM reconstruction passed for a cross-schema LIST/HASH tree, routed rows, identity, indexes, ACL, triggers, foreign keys and rollback.'

database <<'SQL' >/dev/null
\! install -d -m 0700 -o postgres -g postgres /var/lib/postgresql/dbadmin-enum-fixture-space
CREATE TABLESPACE "Enum partition fixture" LOCATION '/var/lib/postgresql/dbadmin-enum-fixture-space';
CREATE SCHEMA protocol_partition_spaces;
CREATE TYPE protocol_partition_spaces.state AS ENUM ('archived', 'ready');
CREATE TABLE protocol_partition_spaces.items (
    id integer, status protocol_partition_spaces.state,
    CONSTRAINT items_key PRIMARY KEY (id, status) USING INDEX TABLESPACE "Enum partition fixture"
) PARTITION BY LIST (status) TABLESPACE "Enum partition fixture";
CREATE TABLE protocol_partition_spaces.old_items PARTITION OF protocol_partition_spaces.items
    FOR VALUES IN ('archived') TABLESPACE pg_default;
CREATE TABLE protocol_partition_spaces.current_items PARTITION OF protocol_partition_spaces.items
    FOR VALUES IN ('ready') TABLESPACE "Enum partition fixture";
ALTER INDEX protocol_partition_spaces.old_items_pkey SET TABLESPACE pg_default;
ALTER INDEX protocol_partition_spaces.current_items_pkey SET TABLESPACE pg_default;
ALTER TABLE ONLY protocol_partition_spaces.old_items SET (fillfactor = 77);
INSERT INTO protocol_partition_spaces.items VALUES (4, 'archived');
SQL

partition_spaces_before=$(dbadmin ddl export protocol_partition_spaces)
partition_spaces_after=${partition_spaces_before//\"archived\"/\"queued\"}
partition_spaces_after=${partition_spaces_after//"IN ('archived')"/"IN ('queued')"}
partition_spaces_target="${partition_spaces_after%\}}, \"enum_mappings\":{\"protocol_partition_spaces\":{\"state\":{\"archived\":\"ready\"}}}}"
partition_spaces_legacy=$(database -v "snapshot=$partition_spaces_target" <<'SQL'
WITH doc AS (SELECT :'snapshot'::jsonb AS ddl)
SELECT jsonb_set(jsonb_set(ddl, '{schemas,protocol_partition_spaces,tables}', (
    SELECT jsonb_object_agg(k, t - 'tablespace' - 'partition_index_tablespaces' - 'storage_options')
    FROM jsonb_each(ddl#>'{schemas,protocol_partition_spaces,tables}') AS tables(k, t)
)), '{schemas,protocol_partition_spaces,objects}', (
    SELECT jsonb_object_agg(k, o - 'tablespace')
    FROM jsonb_each(ddl#>'{schemas,protocol_partition_spaces,objects}') AS objects(k, o)
)) FROM doc;
SQL
)

dbadmin ddl apply - <<<"$partition_spaces_legacy" >/dev/null
test "$(dbadmin ddl export protocol_partition_spaces)" = "$partition_spaces_after"
test "$(database -c 'SELECT id,status,tableoid::regclass FROM protocol_partition_spaces.items')" = '4|ready|protocol_partition_spaces.current_items'
test "$(database -c "SELECT option_value FROM pg_class c CROSS JOIN LATERAL pg_options_to_table(c.reloptions)
    WHERE c.oid = 'protocol_partition_spaces.old_items'::regclass AND option_name = 'fillfactor'")" = 77
partition_spaces_sql="SELECT c.relname, coalesce(t.spcname, 'default') FROM pg_class c
    LEFT JOIN pg_tablespace t ON t.oid = c.reltablespace
    WHERE c.relnamespace = 'protocol_partition_spaces'::regnamespace
      AND c.relkind IN ('r', 'p', 'i', 'I') ORDER BY c.relname"
test "$(database -c "$partition_spaces_sql")" = \
    $'current_items|Enum partition fixture\ncurrent_items_pkey|default\nitems|Enum partition fixture\nitems_key|Enum partition fixture\nold_items|default\nold_items_pkey|default'
[[ "$(dbadmin ddl apply - <<<"$partition_spaces_target")" == *'"steps": []'* ]]
database -c 'DROP SCHEMA protocol_partition_spaces CASCADE' >/dev/null 2>&1
database <<'SQL' >/dev/null
DROP TABLESPACE "Enum partition fixture";
\! rmdir /var/lib/postgresql/dbadmin-enum-fixture-space
SQL
echo 'PostgreSQL partition ENUM reconstruction preserved table and index tablespaces from legacy DDL.'
