# Run inside the DbAdmin PostgreSQL test harness with the database and compose helpers.

database <<'SQL' >/dev/null
CREATE SCHEMA protocol_ddl_data_sources;
CREATE TABLE protocol_ddl_data_sources.records (id integer PRIMARY KEY, label text NOT NULL);
CREATE TABLE protocol_ddl_data_sources.audit (message text NOT NULL);
SQL
source_install_ddl=$(dbadmin ddl export protocol_ddl_data_sources)
database -c 'DROP SCHEMA protocol_ddl_data_sources CASCADE' >/dev/null 2>&1
"${compose[@]}" exec -T backend sh -ec 'cat > /dataset-generated/ddl-migration-manifest.json' <<'JSON'
{
  "sources": [
    {"kind":"query","tables":{"protocol_ddl_data_sources":{"records":
      "SELECT CASE WHEN $1::text = 'update' THEN '[{\"id\":1,\"label\":\"updated\",\"status\":\"ready\"},{\"id\":2,\"label\":\"added\",\"status\":\"ready\"}]'::jsonb ELSE NULL END"}}},
    {"kind":"file","path":"ddl-migration-rows.json"}
  ],
  "tables": [{"dataset":{"schema":"protocol_ddl_data_sources","table":"records"}}]
}
JSON
"${compose[@]}" exec -T backend sh -ec 'cat > /dataset-generated/ddl-migration-rows.json' <<'JSON'
{"protocol_ddl_data_sources":{"records":[{"id":1,"label":"old"}]}}
JSON
source_manifest=/dataset-generated/ddl-migration-manifest.json
source_records='SELECT id,label FROM protocol_ddl_data_sources.records ORDER BY id'
source_audit='SELECT message FROM protocol_ddl_data_sources.audit ORDER BY message'
source_install_preview=$(dbadmin ddl diff - --datasets install "$source_manifest" <<<"$source_install_ddl")
[[ "$source_install_preview" == *'"datasets": ['*'"protocol_ddl_data_sources.records"'* &&
   "$source_install_preview" != *'"dataset_reports"'* ]]
test "$(database -c "SELECT to_regnamespace('protocol_ddl_data_sources') IS NULL")" = t
source_installed=$(dbadmin ddl apply - --datasets install "$source_manifest" <<<"$source_install_ddl")
[[ "$source_installed" == *'"dataset_reports": ['*'"source": 2'*'"insert": 1'* ]]
test "$(database -c "$source_records")" = '1|old'

database <<'SQL' >/dev/null
ALTER TABLE protocol_ddl_data_sources.records ADD COLUMN status text NOT NULL DEFAULT 'ready';
ALTER TABLE protocol_ddl_data_sources.records ALTER COLUMN status DROP DEFAULT;
SQL
source_expanded=$(dbadmin ddl export protocol_ddl_data_sources)
database -c 'ALTER TABLE protocol_ddl_data_sources.records DROP COLUMN status' >/dev/null
source_update_ddl="${source_expanded%\}}, \"migrations\": [{
  \"name\": \"load-reference-records\", \"schema\": \"protocol_ddl_data_sources\",
  \"when\": {\"change\":\"add-column\",\"table\":\"records\",\"column\":\"status\"},
  \"snapshots\": [{\"table\":\"records\",\"name\":\"previous_records\"}],
  \"before\": [\"INSERT INTO audit SELECT 'before ' || label FROM records\"],
  \"after_dataset\": [\"INSERT INTO audit SELECT 'after ' || live.label || ' from ' || previous.label FROM records live JOIN pg_temp.previous_records previous USING (id) WHERE live.status = 'ready'\"]
}]}"
source_rehearsed=$(dbadmin migration rehearse load-reference-records - --datasets update "$source_manifest" <<<"$source_update_ddl")
[[ "$source_rehearsed" == *'"source": 1'*'"insert": 1'*'"update": 1'*'"rehearsed": true'* ]]
test "$(database -c "$source_records")" = '1|old'
test "$(database -c "$source_audit")" = ''
test "$(dbadmin ddl export protocol_ddl_data_sources)" = "$source_install_ddl"

source_failed_ddl="${source_update_ddl/WHERE live.status/WHERE (1 \/ 0) = 0 AND live.status}"
if source_error=$(dbadmin ddl apply - --datasets update "$source_manifest" <<<"$source_failed_ddl" 2>&1); then
    echo 'DbAdmin unexpectedly committed data from a manifest after a post-migration failure.' >&2
    exit 1
fi
[[ "$source_error" == *'SQLSTATE 22012'* ]]
test "$(database -c "$source_records")" = '1|old'
test "$(database -c "$source_audit")" = ''
test "$(dbadmin ddl export protocol_ddl_data_sources)" = "$source_install_ddl"

source_updated=$(dbadmin ddl apply - --datasets update "$source_manifest" <<<"$source_update_ddl")
[[ "$source_updated" == *'"source": 1'*'"insert": 1'*'"update": 1'* ]]
test "$(database -c "$source_records")" = $'1|updated\n2|added'
test "$(database -c "$source_audit")" = $'after updated from old\nbefore old'
test "$(database -c "SELECT attnotnull FROM pg_attribute
    WHERE attrelid='protocol_ddl_data_sources.records'::regclass AND attname='status'")" = t
source_repeated=$(dbadmin ddl apply - --datasets update "$source_manifest" <<<"$source_update_ddl")
[[ "$source_repeated" == *'"steps": []'*'"insert": 0'*'"update": 0'* ]]
test "$(database -c "$source_audit")" = $'after updated from old\nbefore old'
if source_error=$(dbadmin ddl apply - --datasets install "$source_manifest" <<<'{"schemas":{}}' 2>&1); then
    echo 'DbAdmin unexpectedly accepted a data source outside the DDL scope.' >&2
    exit 1
fi
[[ "$source_error" == *'requires a local table in the DDL scope'* ]]
source_overlap="${source_expanded%\}}, \"datasets\": [
  {\"schema\":\"protocol_ddl_data_sources\",\"table\":\"records\",\"key\":[\"id\"],\"rows\":[],\"removal\":\"delete\"}
]}"
if source_error=$(dbadmin ddl apply - --datasets update "$source_manifest" <<<"$source_overlap" 2>&1); then
    echo 'DbAdmin unexpectedly applied two dataset sources to the same table.' >&2
    exit 1
fi
[[ "$source_error" == *'configured in both the DDL and manifest'* ]]
test "$(database -c "$source_records")" = $'1|updated\n2|added'

database -c 'DROP SCHEMA protocol_ddl_data_sources CASCADE' >/dev/null 2>&1
"${compose[@]}" exec -T backend rm /dataset-generated/ddl-migration-manifest.json /dataset-generated/ddl-migration-rows.json
echo 'PostgreSQL DDL installation and upgrade use manifest sources inside the migration transaction.'
