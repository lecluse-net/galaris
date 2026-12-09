# Run inside the DbAdmin PostgreSQL test harness with its database and dbadmin helpers.

(
database <<'SQL' >/dev/null
CREATE SCHEMA view_metadata_fixture;
CREATE ROLE view_metadata_owner NOLOGIN;
CREATE ROLE view_metadata_reader NOLOGIN;
CREATE ROLE view_metadata_writer NOLOGIN;
GRANT USAGE ON SCHEMA view_metadata_fixture TO view_metadata_owner, view_metadata_reader, view_metadata_writer;
CREATE TABLE view_metadata_fixture.items (id integer PRIMARY KEY, label text NOT NULL);
INSERT INTO view_metadata_fixture.items VALUES (1,'sample one'), (2,'sample two');
GRANT SELECT, INSERT ON view_metadata_fixture.items TO view_metadata_owner, view_metadata_writer;
CREATE VIEW view_metadata_fixture.published WITH (security_barrier=true, security_invoker=true, check_option=local)
    AS SELECT id,label FROM view_metadata_fixture.items WHERE id > 0;
CREATE VIEW view_metadata_fixture.downstream AS SELECT id,label FROM view_metadata_fixture.published;
CREATE VIEW view_metadata_fixture.totals AS SELECT count(*) AS total FROM view_metadata_fixture.items;
ALTER VIEW view_metadata_fixture.published OWNER TO view_metadata_owner;
GRANT SELECT (label) ON view_metadata_fixture.published TO view_metadata_reader;
GRANT SELECT, INSERT ON view_metadata_fixture.published TO view_metadata_writer;
COMMENT ON VIEW view_metadata_fixture.published IS 'Operator note: ''label''';
COMMENT ON COLUMN view_metadata_fixture.published.label IS 'Visible label';
SQL

view_oids_sql="SELECT 'view_metadata_fixture.published'::regclass::oid,
    'view_metadata_fixture.downstream'::regclass::oid"
view_oids=$(database -c "$view_oids_sql")
catalogue_state="SELECT (SELECT string_agg(option_name || '=' || option_value, ',' ORDER BY option_name)
      FROM pg_options_to_table(c.reloptions)), obj_description(c.oid, 'pg_class'),
      col_description(c.oid, 1), col_description(c.oid, 2)
  FROM pg_class c WHERE c.oid = 'view_metadata_fixture.published'::regclass"
view_acl="SELECT pg_get_userbyid(c.relowner),
    has_column_privilege('view_metadata_reader', c.oid, 'label', 'SELECT'),
    has_column_privilege('view_metadata_reader', c.oid, 'id', 'SELECT'),
    has_table_privilege('view_metadata_writer', c.oid, 'INSERT')
    FROM pg_class c WHERE c.oid = 'view_metadata_fixture.published'::regclass"
initial_metadata="check_option=local,security_barrier=true,security_invoker=true|Operator note: 'label'||Visible label"
test "$(database -c "$catalogue_state")" = "$initial_metadata"
test "$(database -c "$view_acl")" = 'view_metadata_owner|t|f|t'

database -c 'CREATE OR REPLACE VIEW view_metadata_fixture.published WITH (security_barrier=true, security_invoker=true, check_option=local)
    AS SELECT id,label FROM view_metadata_fixture.items WHERE id >= 2' >/dev/null
view_target=$(dbadmin ddl export view_metadata_fixture)
[[ "$view_target" == *'"security_invoker": true'* && "$view_target" == *'Operator note'* && "$view_target" == *'Visible label'* ]]
database -c 'CREATE OR REPLACE VIEW view_metadata_fixture.published WITH (security_barrier=true, security_invoker=true, check_option=local)
    AS SELECT id,label FROM view_metadata_fixture.items WHERE id > 0' >/dev/null
legacy_target=$(database -v "doc=$view_target" <<'SQL'
SELECT :'doc'::jsonb #- ARRAY['schemas','view_metadata_fixture','objects',o.key,'view_metadata']
FROM jsonb_each(:'doc'::jsonb #> '{schemas,view_metadata_fixture,objects}') o
WHERE o.value->>'name' = 'published';
SQL
)
dbadmin ddl apply - <<<"$legacy_target" >/dev/null
test "$(database -c "$view_oids_sql")" = "$view_oids"
test "$(database -c "$catalogue_state")" = "$initial_metadata"
test "$(database -c "$view_acl")" = 'view_metadata_owner|t|f|t'
test "$(database -c 'SELECT id FROM view_metadata_fixture.downstream ORDER BY id')" = 2
if view_error=$(database -v VERBOSITY=verbose -c 'SET ROLE view_metadata_reader; SELECT label FROM view_metadata_fixture.published' 2>&1); then
    echo 'The security-invoker view unexpectedly allowed a read without base-table privileges.' >&2
    exit 1
fi
[[ "$view_error" == *'42501'* ]]
if view_error=$(database -v VERBOSITY=verbose -c "SET ROLE view_metadata_writer;
    INSERT INTO view_metadata_fixture.published VALUES (-1, 'excluded')" 2>&1); then
    echo 'The view unexpectedly allowed a row excluded by its CHECK option.' >&2
    exit 1
fi
[[ "$view_error" == *'44000'* ]]

with_view_metadata() {
    database -v "doc=$1" -v "view_name=$2" -v "metadata=$3" <<'SQL'
SELECT jsonb_set(:'doc'::jsonb, ARRAY['schemas','view_metadata_fixture','objects',o.key,'view_metadata'], :'metadata'::jsonb)
FROM jsonb_each(:'doc'::jsonb #> '{schemas,view_metadata_fixture,objects}') o
WHERE o.value->>'name' = :'view_name';
SQL
}
patched_view=$(with_view_metadata "$view_target" published '{"security_barrier":false,"check_option":"cascaded",
    "comment":"Updated note","column_comments":{"id":"Visible identifier","label":null}}')
view_preview=$(dbadmin ddl diff - <<<"$patched_view")
[[ "$view_preview" == *'ALTER VIEW'* && "$view_preview" == *'security_barrier = false'* ]]
[[ "$view_preview" != *'CREATE OR REPLACE VIEW'* ]]
test "$(database -c "$catalogue_state")" = "$initial_metadata"
dbadmin ddl apply - <<<"$patched_view" >/dev/null
test "$(database -c "$catalogue_state")" = 'check_option=cascaded,security_barrier=false,security_invoker=true|Updated note|Visible identifier|'
test "$(database -c "$view_oids_sql")" = "$view_oids"
[[ "$(dbadmin ddl apply - <<<"$patched_view")" == *'"steps": []'* ]]

reset_view=$(with_view_metadata "$view_target" published '{"security_barrier":null,"check_option":null,"comment":null}')
dbadmin ddl apply - <<<"$reset_view" >/dev/null
test "$(database -c "$catalogue_state")" = 'security_invoker=true||Visible identifier|'
[[ "$(dbadmin ddl apply - <<<"$reset_view")" == *'"steps": []'* ]]

invalid_view=$(with_view_metadata "$patched_view" totals '{"check_option":"local"}')
if view_error=$(dbadmin ddl apply - <<<"$invalid_view" 2>&1); then
    echo 'DbAdmin unexpectedly accepted a CHECK option on an aggregate view.' >&2
    exit 1
fi
[[ "$view_error" == *'SQLSTATE 0A000'* && "$view_error" == *'totals'* ]]
test "$(database -c "$view_oids_sql")" = "$view_oids"
test "$(database -c "$catalogue_state")" = 'security_invoker=true||Visible identifier|'
test "$(database -c "$view_acl")" = 'view_metadata_owner|t|f|t'

dbadmin ddl apply - <<<"$patched_view" >/dev/null
database <<'SQL' >/dev/null
ALTER VIEW view_metadata_fixture.published SET (check_option='CASCADED', security_invoker='ON');
ALTER VIEW view_metadata_fixture.totals SET (security_invoker='Off');
SQL
view_snapshot=$(dbadmin ddl export view_metadata_fixture)
view_archive=$(dbadmin backup save view_metadata_fixture)
database -c 'DROP SCHEMA view_metadata_fixture CASCADE' >/dev/null 2>&1
dbadmin backup restore - <<<"$view_archive" >/dev/null
test "$(dbadmin ddl export view_metadata_fixture)" = "$view_snapshot"
test "$(database -c "$view_acl")" = 'view_metadata_owner|t|f|t'
test "$(database -c "SELECT reloptions FROM pg_class WHERE oid = 'view_metadata_fixture.totals'::regclass")" = '{security_invoker=false}'
test "$(database -c 'SELECT label FROM view_metadata_fixture.downstream')" = 'sample two'
test "$(database -c 'SELECT count(*) FROM view_metadata_fixture.items')" = 2
database -c 'DROP SCHEMA view_metadata_fixture CASCADE;
    DROP ROLE view_metadata_owner, view_metadata_reader, view_metadata_writer' >/dev/null 2>&1
echo 'PostgreSQL view metadata retained access checks, identity, comments and grants; reset, rollback and backup passed.'
)
