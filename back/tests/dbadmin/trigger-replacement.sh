# Replacing a PostgreSQL trigger preserves its identity and configured mode.
trigger_fdw_existing=$(database -c "SELECT EXISTS (SELECT FROM pg_extension WHERE extname = 'postgres_fdw')")
database <<'SQL' >/dev/null
CREATE SCHEMA protocol_trigger_replace;
CREATE SCHEMA protocol_trigger_children;
CREATE TABLE protocol_trigger_replace.items (id integer PRIMARY KEY, note text);
CREATE TABLE protocol_trigger_replace.partitioned (id integer, note text) PARTITION BY RANGE (id);
CREATE TABLE protocol_trigger_children.items PARTITION OF protocol_trigger_replace.partitioned
FOR VALUES FROM (0) TO (10);
CREATE FUNCTION protocol_trigger_replace.mark_note() RETURNS trigger LANGUAGE plpgsql
AS $$ BEGIN NEW.note := TG_ARGV[0]; RETURN NEW; END $$;
CREATE TRIGGER "mark ""note""" BEFORE INSERT ON protocol_trigger_replace.items
FOR EACH ROW EXECUTE FUNCTION protocol_trigger_replace.mark_note('old ordinary');
ALTER TABLE protocol_trigger_replace.items ENABLE ALWAYS TRIGGER "mark ""note""";
COMMENT ON TRIGGER "mark ""note""" ON protocol_trigger_replace.items IS 'operator comment';
CREATE TRIGGER partition_marker BEFORE INSERT ON protocol_trigger_replace.partitioned
FOR EACH ROW EXECUTE FUNCTION protocol_trigger_replace.mark_note('old partition');
ALTER TABLE ONLY protocol_trigger_children.items DISABLE TRIGGER partition_marker;
CREATE VIEW protocol_trigger_replace.item_view AS SELECT id, note FROM protocol_trigger_replace.items;
CREATE TRIGGER view_marker INSTEAD OF INSERT ON protocol_trigger_replace.item_view
FOR EACH ROW EXECUTE FUNCTION protocol_trigger_replace.mark_note('old view');
CREATE EXTENSION IF NOT EXISTS postgres_fdw;
CREATE SERVER trigger_replacement_unused FOREIGN DATA WRAPPER postgres_fdw OPTIONS (host 'missing.invalid');
CREATE FOREIGN TABLE protocol_trigger_replace.foreign_items (id integer, note text) SERVER trigger_replacement_unused;
CREATE TRIGGER foreign_marker BEFORE INSERT ON protocol_trigger_replace.foreign_items
FOR EACH ROW EXECUTE FUNCTION protocol_trigger_replace.mark_note('old foreign');
ALTER TABLE protocol_trigger_replace.foreign_items ENABLE REPLICA TRIGGER foreign_marker;
INSERT INTO protocol_trigger_replace.items VALUES (1, NULL);
SQL

trigger_original_sql="SELECT oid, tgenabled, obj_description(oid, 'pg_trigger')
    FROM pg_trigger WHERE tgrelid = 'protocol_trigger_replace.items'::regclass
      AND NOT tgisinternal"
trigger_original_identity=$(database -c "$trigger_original_sql")
[[ "$trigger_original_identity" == *'|A|operator comment' ]]
trigger_original=$(dbadmin ddl export protocol_trigger_replace)
trigger_target=${trigger_original/'old ordinary'/'new ordinary'}
trigger_target=${trigger_target/'old view'/'new view'}
trigger_target=${trigger_target/'old foreign'/'new foreign'}
[[ "$trigger_target" != "$trigger_original" ]]
trigger_preview=$(dbadmin ddl diff - <<<"$trigger_target")
[[ "$trigger_preview" == *'CREATE OR REPLACE TRIGGER'*'ENABLE ALWAYS TRIGGER'* ]]
[[ "$trigger_preview" != *'DROP TRIGGER'* ]]
[[ "$(database -c "$trigger_original_sql")" == "$trigger_original_identity" ]]
dbadmin ddl apply - <<<"$trigger_target" >/dev/null
[[ "$(dbadmin ddl diff - <<<"$trigger_target")" == *'"steps": []'* ]]
[[ "$(database -c "$trigger_original_sql")" == "$trigger_original_identity" ]]
database -c "INSERT INTO protocol_trigger_replace.items VALUES (2, NULL)" >/dev/null
[[ "$(database -c 'SELECT id, note FROM protocol_trigger_replace.items ORDER BY id')" == $'1|old ordinary\n2|new ordinary' ]]
[[ "$(database -c 'INSERT INTO protocol_trigger_replace.item_view VALUES (3, NULL) RETURNING note')" == $'new view\nINSERT 0 1' ]]
[[ "$(database -c "SELECT tgenabled FROM pg_trigger
    WHERE tgrelid = 'protocol_trigger_replace.foreign_items'::regclass
      AND tgname = 'foreign_marker' AND pg_get_triggerdef(oid) LIKE '%new foreign%'")" == R ]]

trigger_bad=${trigger_target/'old partition'/'new partition'}
trigger_bad=${trigger_bad/'new ordinary'/'must roll back'}
if trigger_error=$(dbadmin ddl apply - --prune <<<"$trigger_bad" 2>&1); then
    echo 'Trigger replacement implicitly changed a partition trigger.' >&2
    exit 1
fi
[[ "$trigger_error" == *'on a partitioned table requires an explicit migration'* ]]
[[ "$(dbadmin ddl diff - <<<"$trigger_target")" == *'"steps": []'* ]]
[[ "$(database -c "$trigger_original_sql")" == "$trigger_original_identity" ]]
[[ "$(database -c "SELECT tgenabled FROM pg_trigger
    WHERE tgrelid = 'protocol_trigger_children.items'::regclass AND tgname = 'partition_marker'")" == D ]]

# A filtered snapshot owns the root trigger's mode, while the clone has its
# own mode and belongs to a different schema.
trigger_filter='{"explicit":true,"trigger":{"identities":["\"protocol_trigger_replace\".\"partitioned\".\"partition_marker\""]}}'
trigger_root=$(dbadmin ddl export protocol_trigger_replace --filters - <<<"$trigger_filter")
trigger_root=${trigger_root/'"trigger_mode": "O"'/'"trigger_mode": "A"'}
trigger_root_preview=$(dbadmin ddl diff - --prune <<<"$trigger_root")
[[ "$trigger_root_preview" == *'ENABLE ALWAYS TRIGGER'* ]]
trigger_root_sql="SELECT string_agg(n.nspname || '=' || t.tgenabled::text, ',' ORDER BY n.nspname)
    FROM pg_trigger t JOIN pg_class c ON c.oid = t.tgrelid
    JOIN pg_namespace n ON n.oid = c.relnamespace
    WHERE n.nspname IN ('protocol_trigger_replace','protocol_trigger_children')
      AND tgname = 'partition_marker'"
[[ "$(database -c "$trigger_root_sql")" == 'protocol_trigger_children=D,protocol_trigger_replace=O' ]]
dbadmin ddl apply - --prune <<<"$trigger_root" >/dev/null
if [[ "$(database -c "$trigger_root_sql")" != 'protocol_trigger_children=D,protocol_trigger_replace=A' ]]; then
    echo 'Changing the root trigger mode changed a clone outside the DDL scope.' >&2
    exit 1
fi
[[ "$(dbadmin ddl diff - --prune <<<"$trigger_root")" == *'"steps": []'* ]]
database -c 'DROP SCHEMA protocol_trigger_children, protocol_trigger_replace CASCADE; DROP SERVER trigger_replacement_unused' >/dev/null 2>&1
if [[ "$trigger_fdw_existing" == f ]]; then
    database -c 'DROP EXTENSION postgres_fdw' >/dev/null
fi
echo 'PostgreSQL trigger definition changes preserve identity, mode and comments and roll back outside the partition scope.'
