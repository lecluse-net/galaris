# Run inside the DbAdmin PostgreSQL test harness with its database and dbadmin helpers.

(
database <<'SQL' >/dev/null
CREATE SCHEMA protocol_materialized_rebuild;
CREATE SCHEMA protocol_materialized_dependent;
CREATE ROLE protocol_materialized_owner NOLOGIN;
CREATE ROLE protocol_materialized_reader NOLOGIN;
GRANT USAGE, CREATE ON SCHEMA protocol_materialized_rebuild TO protocol_materialized_owner;
GRANT USAGE ON SCHEMA protocol_materialized_rebuild TO protocol_materialized_reader;
CREATE TABLE protocol_materialized_rebuild.entries (id integer PRIMARY KEY);
INSERT INTO protocol_materialized_rebuild.entries VALUES (1), (2), (3);
GRANT SELECT ON protocol_materialized_rebuild.entries TO protocol_materialized_owner;
SET ROLE protocol_materialized_owner;
CREATE MATERIALIZED VIEW protocol_materialized_rebuild.report AS
    SELECT id, current_user::text AS principal FROM protocol_materialized_rebuild.entries WHERE id > 0;
CREATE UNIQUE INDEX report_id ON protocol_materialized_rebuild.report (id) WITH (fillfactor=78);
CREATE INDEX report_principal ON protocol_materialized_rebuild.report (principal);
COMMENT ON MATERIALIZED VIEW protocol_materialized_rebuild.report IS 'owner''s report';
COMMENT ON COLUMN protocol_materialized_rebuild.report.principal IS 'evaluation role';
COMMENT ON INDEX protocol_materialized_rebuild.report_id IS 'lookup index';
GRANT SELECT (id) ON protocol_materialized_rebuild.report TO protocol_materialized_reader;
RESET ROLE;
SQL

snapshot=$(dbadmin ddl export protocol_materialized_rebuild)
target=$(database -v "doc=$snapshot" <<'SQL'
WITH doc AS (SELECT :'doc'::jsonb AS data), view AS (
    SELECT key FROM doc, jsonb_each(data #> '{schemas,protocol_materialized_rebuild,objects}')
    WHERE value->>'kind' = 'materialized-view' AND value->>'name' = 'report'
)
SELECT jsonb_set(data, ARRAY['schemas','protocol_materialized_rebuild','objects',key,'definition'],
    to_jsonb(replace(data #>> ARRAY['schemas','protocol_materialized_rebuild','objects',key,'definition'], 'id > 0', 'id > 1')))
    #- '{schemas,protocol_materialized_rebuild,relation_access,report}'
FROM doc, view;
SQL
)
[[ "$target" == *'id > 1'* ]]
ids_sql="SELECT 'protocol_materialized_rebuild.report'::regclass::oid,
   'protocol_materialized_rebuild.report_id'::regclass::oid,
   'protocol_materialized_rebuild.report_principal'::regclass::oid"
rows_sql="SELECT id, principal FROM protocol_materialized_rebuild.report ORDER BY id"
ids=$(database -c "$ids_sql")
rows=$(database -c "$rows_sql")

if failure=$(dbadmin ddl apply - <<<"$target" 2>&1); then
    echo 'DbAdmin unexpectedly replaced a materialized view without removal authority.' >&2
    exit 1
fi
[[ "$failure" == *'Removal needs explicit authorization'* ]]
filtered="${target%?}, \"filters\":{\"explicit\":true,\"materialized-view\":\"report\"}}"
if failure=$(dbadmin ddl apply - --prune <<<"$filtered" 2>&1); then
    echo 'DbAdmin unexpectedly removed indexes outside the materialized view scope.' >&2
    exit 1
fi
if [[ "$failure" != *'protocol_materialized_rebuild.report'*'SQLSTATE 2BP01'* ]]; then
    printf 'Unexpected materialized-view index scope response:\n%s\n' "$failure" >&2
    exit 1
fi
test "$(database -c "$ids_sql")" = "$ids"
test "$(database -c "$rows_sql")" = "$rows"

database -c 'CREATE VIEW protocol_materialized_dependent.external_report AS SELECT * FROM protocol_materialized_rebuild.report' >/dev/null
if failure=$(dbadmin ddl apply - --prune <<<"$target" 2>&1); then
    echo 'DbAdmin unexpectedly replaced a materialized view with an external dependent.' >&2
    exit 1
fi
[[ "$failure" == *'SQLSTATE 2BP01'* ]]
test "$(database -c "$ids_sql")" = "$ids"
database -c 'DROP VIEW protocol_materialized_dependent.external_report' >/dev/null

bad=$(database -v "doc=$target" <<'SQL'
WITH doc AS (SELECT :'doc'::jsonb AS data), view AS (
    SELECT key FROM doc, jsonb_each(data #> '{schemas,protocol_materialized_rebuild,objects}')
    WHERE value->>'kind' = 'materialized-view'
)
SELECT jsonb_set(data, ARRAY['schemas','protocol_materialized_rebuild','objects',key,'definition'],
    to_jsonb('SELECT id / (id - 2) AS id, current_user::text AS principal FROM protocol_materialized_rebuild.entries'::text))
FROM doc, view;
SQL
)
if failure=$(dbadmin ddl apply - --prune <<<"$bad" 2>&1); then
    echo 'DbAdmin unexpectedly committed a failing materialized view replacement.' >&2
    exit 1
fi
[[ "$failure" == *'SQLSTATE 22012'* ]]
test "$(database -c "$ids_sql")" = "$ids"
test "$(database -c "$rows_sql")" = "$rows"
test "$(dbadmin ddl export protocol_materialized_rebuild)" = "$snapshot"

preview=$(dbadmin ddl diff - --prune <<<"$target")
[[ "$preview" == *'DROP MATERIALIZED VIEW'*'CREATE MATERIALIZED VIEW'*'REFRESH MATERIALIZED VIEW'*'CREATE UNIQUE INDEX'* ]]
test "$(database -c "$ids_sql")" = "$ids"
dbadmin ddl apply - --prune <<<"$target" >/dev/null
[[ "$(dbadmin ddl diff - --prune <<<"$target")" == *'"steps": []'* ]]
test "$(database -c "$ids_sql")" != "$ids"
test "$(database -c "$rows_sql")" = $'2|protocol_materialized_owner\n3|protocol_materialized_owner'
test "$(database -c "SELECT pg_get_userbyid(relowner), obj_description(oid, 'pg_class'), col_description(oid, 2)
    FROM pg_class WHERE oid = 'protocol_materialized_rebuild.report'::regclass")" = \
    "protocol_materialized_owner|owner's report|evaluation role"
test "$(database -c "SELECT c.reloptions, obj_description(c.oid, 'pg_class'), i.indisunique
    FROM pg_class c JOIN pg_index i ON i.indexrelid = c.oid
    WHERE c.oid = 'protocol_materialized_rebuild.report_id'::regclass")" = '{fillfactor=78}|lookup index|t'
test "$(database -c "SET ROLE protocol_materialized_reader; SELECT id FROM protocol_materialized_rebuild.report ORDER BY id")" = $'SET\n2\n3'
test "$(database -c "SELECT count(*) FROM pg_class WHERE relname ~ '^dbadmin_matview_[a-f0-9]{32}$'")" = 0

database -c 'DROP SCHEMA protocol_materialized_rebuild, protocol_materialized_dependent CASCADE;
    DROP ROLE protocol_materialized_owner, protocol_materialized_reader' >/dev/null 2>&1
echo 'PostgreSQL materialized view replacement preserved declared indexes, security context, comments and atomic rollback.'
)
