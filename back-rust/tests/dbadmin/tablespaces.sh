# Run inside the DbAdmin PostgreSQL test harness with its database and dbadmin helpers.
# PostgreSQL and the psql shell below share the disposable server container.

database <<'SQL' >/dev/null
\! install -d -m 0700 -o postgres -g postgres /var/lib/postgresql/dbadmin-fixture-space-one /var/lib/postgresql/dbadmin-fixture-space-two /var/lib/postgresql/dbadmin-fixture-space-target-one /var/lib/postgresql/dbadmin-fixture-space-target-two
CREATE ROLE tablespace_fixture_owner;
CREATE ROLE tablespace_fixture_alternate;
CREATE ROLE tablespace_fixture_delegate;
CREATE ROLE tablespace_fixture_reader;
CREATE TABLESPACE "Fixture clustered" OWNER tablespace_fixture_owner
    LOCATION '/var/lib/postgresql/dbadmin-fixture-space-one'
    WITH (seq_page_cost=1.5, maintenance_io_concurrency=17);
CREATE TABLESPACE "Fixture ""cold""" LOCATION '/var/lib/postgresql/dbadmin-fixture-space-two';
COMMENT ON TABLESPACE "Fixture clustered" IS 'Synthetic quoted ''placement''';
GRANT CREATE ON TABLESPACE "Fixture clustered" TO tablespace_fixture_delegate WITH GRANT OPTION;
SET ROLE tablespace_fixture_delegate;
GRANT CREATE ON TABLESPACE "Fixture clustered" TO tablespace_fixture_reader;
RESET ROLE;

CREATE SCHEMA space_fixture;
CREATE SCHEMA space_side;
CREATE TABLE space_fixture.records (
    id integer PRIMARY KEY USING INDEX TABLESPACE "Fixture clustered",
    label text,
    span int4range,
    CONSTRAINT record_label UNIQUE (label) USING INDEX TABLESPACE "Fixture ""cold""",
    CONSTRAINT no_overlap EXCLUDE USING gist (span WITH &&) USING INDEX TABLESPACE "Fixture clustered"
) TABLESPACE "Fixture ""cold""";
CREATE INDEX record_filter ON space_fixture.records (label) TABLESPACE "Fixture clustered"
    WHERE label <> 'TABLESPACE';
INSERT INTO space_fixture.records VALUES (1, 'sample', '[1,2)');

CREATE TABLE space_fixture.tree (
    id integer, label text,
    CONSTRAINT tree_key PRIMARY KEY (id) USING INDEX TABLESPACE "Fixture clustered"
) PARTITION BY RANGE (id) TABLESPACE "Fixture clustered";
CREATE TABLE space_fixture.middle PARTITION OF space_fixture.tree FOR VALUES FROM (0) TO (10)
    PARTITION BY RANGE (id);
ALTER TABLE ONLY space_fixture.middle SET TABLESPACE pg_default;
CREATE TABLE space_fixture.leaf PARTITION OF space_fixture.middle FOR VALUES FROM (0) TO (10) TABLESPACE pg_default;
CREATE TABLE space_side.extra PARTITION OF space_fixture.tree FOR VALUES FROM (10) TO (20)
    TABLESPACE "Fixture ""cold""";
CREATE INDEX tree_label ON space_fixture.tree (label) TABLESPACE "Fixture ""cold""";
ALTER INDEX space_fixture.leaf_pkey SET TABLESPACE "Fixture ""cold""";
ALTER INDEX space_fixture.leaf_label_idx SET TABLESPACE pg_default;
ALTER INDEX space_side.extra_pkey SET TABLESPACE "Fixture ""cold""";
INSERT INTO space_fixture.tree VALUES (4, 'local leaf'), (14, 'other schema');

CREATE MATERIALIZED VIEW space_fixture.records_view TABLESPACE "Fixture clustered"
    AS SELECT id, label FROM space_fixture.records;
CREATE INDEX view_id ON space_fixture.records_view (id) TABLESPACE "Fixture ""cold""";
SQL

space_snapshot=$(dbadmin ddl export space_fixture space_side)
space_archive=$(dbadmin backup save space_fixture space_side)
space_manifest=$(dbadmin tablespaces export 'Fixture clustered' 'Fixture "cold"')
[[ "$space_manifest" == *'tablespace_fixture_delegate'*'"create"'* &&
   "$space_manifest" == *'Synthetic quoted'* && "$space_manifest" != *'dbadmin-fixture-space-one'* ]]
[[ "$(dbadmin tablespaces diff - <<<"$space_manifest")" == *'"steps": []'* ]]
space_cluster_oid=$(database -c "SELECT oid FROM pg_tablespace WHERE spcname='Fixture clustered'")
database <<'SQL' >/dev/null
ALTER TABLESPACE "Fixture clustered" OWNER TO tablespace_fixture_alternate;
REVOKE CREATE ON TABLESPACE "Fixture clustered" FROM tablespace_fixture_delegate CASCADE;
ALTER TABLESPACE "Fixture clustered" RESET (maintenance_io_concurrency);
ALTER TABLESPACE "Fixture clustered" SET (seq_page_cost=3, effective_io_concurrency=20);
COMMENT ON TABLESPACE "Fixture clustered" IS NULL;
SQL
space_plan=$(dbadmin tablespaces apply - <<<"$space_manifest")
[[ "$space_plan" == *'RESET (effective_io_concurrency)'* &&
   "$space_plan" == *'OWNER TO'* && "$space_plan" == *'"applied": 1'* ]]
test "$(dbadmin tablespaces export 'Fixture clustered' 'Fixture "cold"')" = "$space_manifest"
test "$(database -c "SELECT oid FROM pg_tablespace WHERE spcname='Fixture clustered'")" = "$space_cluster_oid"
test "$(database -c "SELECT count(*) FROM pg_tablespace t CROSS JOIN LATERAL aclexplode(t.spcacl) a
    WHERE t.spcname='Fixture clustered' AND a.grantor='tablespace_fixture_delegate'::regrole
      AND a.grantee='tablespace_fixture_reader'::regrole AND privilege_type='CREATE'")" = 1
[[ "$space_snapshot" == *'"tablespace": "default"'* &&
   "$space_snapshot" == *'"name": "Fixture clustered"'* &&
   "$space_snapshot" == *'"name": "Fixture \"cold\""'* &&
   "$space_snapshot" == *'"partition_index_tablespaces"'* &&
   "$space_snapshot" == *'"root_index": "tree_key"'* ]]
[[ "$(dbadmin ddl apply - <<<"$space_snapshot")" == *'"steps": []'* ]]
[[ "$(dbadmin ddl models)" != *'"tablespace"'* ]]

space_legacy=$(database -v "snapshot=$space_snapshot" <<'SQL'
WITH doc AS (SELECT :'snapshot'::jsonb AS ddl)
SELECT jsonb_set(ddl, '{schemas}', (
    SELECT jsonb_object_agg(n, jsonb_set(jsonb_set(schema, '{tables}', (
        SELECT coalesce(jsonb_object_agg(k, t - 'tablespace' - 'partition_index_tablespaces'), '{}')
        FROM jsonb_each(schema->'tables') AS tables(k, t)
    )), '{objects}', (
        SELECT coalesce(jsonb_object_agg(k, o - 'tablespace'), '{}')
        FROM jsonb_each(schema->'objects') AS objects(k, o)
    )))
    FROM jsonb_each(ddl->'schemas') AS schemas(n, schema)
)) FROM doc;
SQL
)
space_relation_ids="SELECT string_agg(c.oid::text, ',' ORDER BY c.oid) FROM pg_class c
    JOIN pg_namespace n ON n.oid = c.relnamespace WHERE n.nspname IN ('space_fixture', 'space_side')"
space_oids=$(database -c "$space_relation_ids")
database <<'SQL' >/dev/null
ALTER TABLE ONLY space_fixture.records SET TABLESPACE pg_default;
ALTER INDEX space_fixture.records_pkey SET TABLESPACE pg_default;
ALTER INDEX space_fixture.leaf_pkey SET TABLESPACE pg_default;
ALTER INDEX space_side.extra_label_idx SET TABLESPACE pg_default;
ALTER MATERIALIZED VIEW space_fixture.records_view SET TABLESPACE pg_default;
SQL
space_drift=$(dbadmin ddl export space_fixture space_side)
[[ "$(dbadmin ddl apply - <<<"$space_legacy")" == *'"steps": []'* ]]
test "$(dbadmin ddl export space_fixture space_side)" = "$space_drift"
space_plan=$(dbadmin ddl apply - <<<"$space_snapshot")
[[ "$space_plan" == *'SET TABLESPACE'* && "$space_plan" != *'DROP INDEX'* &&
   "$space_plan" != *'DROP TABLE'* && "$space_plan" != *'DROP CONSTRAINT'* ]]
test "$(database -c "$space_relation_ids")" = "$space_oids"
test "$(dbadmin ddl export space_fixture space_side)" = "$space_snapshot"
test "$(database -c "SELECT s.spcname FROM pg_class c JOIN pg_tablespace s ON s.oid = c.reltablespace
    WHERE c.oid = 'space_fixture.leaf_pkey'::regclass")" = 'Fixture "cold"'

space_table_only=$(dbadmin ddl export space_fixture)
space_reset_tree=$(database -v "snapshot=$space_table_only" <<'SQL'
SELECT jsonb_set(:'snapshot'::jsonb, '{schemas,space_fixture,tables,tree,tablespace}', '"default"');
SQL
)
dbadmin ddl apply - <<<"$space_reset_tree" >/dev/null
test "$(database -c "SELECT reltablespace FROM pg_class WHERE oid = 'space_fixture.tree'::regclass")" = 0
test "$(database -c "SELECT s.spcname FROM pg_class c JOIN pg_tablespace s ON s.oid = c.reltablespace
    WHERE c.oid = 'space_side.extra'::regclass")" = 'Fixture "cold"'
dbadmin ddl apply - <<<"$space_snapshot" >/dev/null

space_view_key=$(database -v "snapshot=$space_snapshot" <<'SQL'
SELECT key FROM jsonb_each(:'snapshot'::jsonb #> '{schemas,space_fixture,objects}')
WHERE value->>'name' = 'records_view';
SQL
)
space_missing=$(database -v "snapshot=$space_snapshot" -v "view_key=$space_view_key" <<'SQL'
SELECT jsonb_set(
    jsonb_set(:'snapshot'::jsonb, '{schemas,space_fixture,tables,records,tablespace}', '"default"'),
    ARRAY['schemas','space_fixture','objects',:'view_key','tablespace'], '{"name":"Missing tablespace fixture"}');
SQL
)
if space_error=$(dbadmin ddl apply - <<<"$space_missing" 2>&1); then
    echo 'DbAdmin unexpectedly accepted a missing tablespace.' >&2
    exit 1
fi
[[ "$space_error" == *'SQLSTATE 42704'* ]]
test "$(dbadmin ddl export space_fixture space_side)" = "$space_snapshot"

database -c 'DROP SCHEMA space_side, space_fixture CASCADE' >/dev/null 2>&1
space_removals='{"tablespaces":{},"remove_tablespaces":["Fixture clustered","Fixture \"cold\""]}'
if space_error=$(dbadmin tablespaces apply - <<<"$space_removals" 2>&1); then
    echo 'DbAdmin unexpectedly accepted tablespace removal without --prune.' >&2
    exit 1
fi
[[ "$space_error" == *'removal requires --prune'* ]]
if space_error=$(dbadmin tablespaces apply - --prune <<<'{"tablespaces":{},"remove_tablespaces":["pg_default"]}' 2>&1); then
    echo 'DbAdmin unexpectedly accepted a system tablespace removal.' >&2
    exit 1
fi
[[ "$space_error" == *'system PostgreSQL tablespace'* ]]
database <<'SQL' >/dev/null
CREATE DATABASE tablespace_fixture_peer;
\connect tablespace_fixture_peer
CREATE TABLE public.occupied_fixture(id integer) TABLESPACE "Fixture clustered";
INSERT INTO public.occupied_fixture VALUES (12);
SQL
if space_error=$(dbadmin tablespaces apply - --prune <<<"$space_removals" 2>&1); then
    echo 'DbAdmin unexpectedly accepted removal of a tablespace in use in another database.' >&2
    exit 1
fi
[[ "$space_error" == *'is in use'* && "$space_error" == *'"applied": 0'* ]]
test "$(database -d tablespace_fixture_peer -c 'SELECT id FROM public.occupied_fixture')" = 12
test "$(dbadmin tablespaces export 'Fixture clustered' 'Fixture "cold"')" = "$space_manifest"
database -c 'DROP DATABASE tablespace_fixture_peer' >/dev/null
dbadmin tablespaces apply - --prune <<<"$space_removals" >/dev/null
[[ "$(dbadmin tablespaces apply - --prune <<<"$space_removals")" == *'"steps": []'* ]]
if space_error=$(dbadmin tablespaces apply - <<<"$space_manifest" 2>&1); then
    echo 'DbAdmin unexpectedly provisioned a tablespace without an explicit destination.' >&2
    exit 1
fi
[[ "$space_error" == *'Missing explicit target location'* && "$space_error" == *'"applied": 0'* ]]
space_install=$(database -v "manifest=$space_manifest" <<'SQL'
SELECT :'manifest'::jsonb || jsonb_build_object('locations', jsonb_build_object(
    'Fixture clustered','/var/lib/postgresql/dbadmin-fixture-space-target-one',
    'Fixture "cold"','/var/lib/postgresql/dbadmin-fixture-space-target-two'));
SQL
)
space_missing_path=$(database -v "manifest=$space_install" <<'SQL'
SELECT jsonb_set(:'manifest'::jsonb, ARRAY['locations','Fixture clustered'],
    to_jsonb('/var/lib/postgresql/dbadmin-fixture-space-target-absent'::text));
SQL
)
if space_error=$(dbadmin tablespaces apply - <<<"$space_missing_path" 2>&1); then
    echo 'DbAdmin unexpectedly accepted an absent destination path.' >&2
    exit 1
fi
[[ "$space_error" == *'must exist, be empty, and be unused'* && "$space_error" == *'"applied": 0'* ]]
test "$(database -c "SELECT count(*) FROM pg_tablespace WHERE spcname IN ('Fixture clustered','Fixture \"cold\"')")" = 0
[[ "$(dbadmin tablespaces diff - <<<"$space_install")" == *'CREATE TABLESPACE'*'"applied": 0'* ]]
test "$(database -c "SELECT count(*) FROM pg_tablespace WHERE spcname IN ('Fixture clustered','Fixture \"cold\"')")" = 0
dbadmin tablespaces apply - <<<"$space_install" >/dev/null
[[ "$(dbadmin tablespaces apply - <<<"$space_install")" == *'"steps": []'* ]]
test "$(dbadmin tablespaces export 'Fixture clustered' 'Fixture "cold"')" = "$space_manifest"
test "$(database -c "SELECT pg_tablespace_location(oid) FROM pg_tablespace WHERE spcname='Fixture clustered'")" = \
    '/var/lib/postgresql/dbadmin-fixture-space-target-one'
if space_error=$(dbadmin tablespaces diff - <<<"$space_missing_path" 2>&1); then
    echo 'DbAdmin unexpectedly accepted relocation of an existing tablespace.' >&2
    exit 1
fi
[[ "$space_error" == *'cannot move it in place'* ]]
dbadmin backup restore - <<<"$space_archive" >/dev/null
test "$(dbadmin ddl export space_fixture space_side)" = "$space_snapshot"
test "$(database -c 'SELECT id, label FROM space_fixture.tree ORDER BY id')" = $'4|local leaf\n14|other schema'
test "$(database -c 'SELECT id, label FROM space_fixture.records_view')" = '1|sample'
[[ "$(dbadmin ddl apply - <<<"$space_snapshot")" == *'"steps": []'* ]]

database -c 'DROP SCHEMA space_side, space_fixture CASCADE' >/dev/null 2>&1
database <<'SQL' >/dev/null
\! install -d -m 0700 -o postgres -g postgres /var/lib/postgresql/dbadmin-fixture-space-resume-a
\! install -d -m 0755 -o root -g root /var/lib/postgresql/dbadmin-fixture-space-resume-b
SQL
space_resume=$(database <<'SQL'
WITH owner_access AS (
    SELECT jsonb_build_object('access', jsonb_build_object('owner', current_user, 'comment', NULL,
        'grants', jsonb_build_array(jsonb_build_object('grantor',current_user,'grantee',current_user,
            'grantable',false,'privilege','create')))) AS definition
)
SELECT jsonb_build_object('tablespaces', jsonb_build_object('Fixture resume a', definition, 'Fixture resume b', definition),
    'locations', jsonb_build_object('Fixture resume a', '/var/lib/postgresql/dbadmin-fixture-space-resume-a',
        'Fixture resume b', '/var/lib/postgresql/dbadmin-fixture-space-resume-b'))
FROM owner_access;
SQL
)
if space_error=$(dbadmin tablespaces apply - <<<"$space_resume" 2>&1); then
    echo 'DbAdmin unexpectedly installed in a directory PostgreSQL cannot modify.' >&2
    exit 1
fi
[[ "$space_error" == *'Fixture resume b'* && "$space_error" == *'"applied": 1'* ]]
space_first_oid=$(database -c "SELECT oid FROM pg_tablespace WHERE spcname='Fixture resume a'")
test -n "$space_first_oid"
test "$(database -c "SELECT count(*) FROM pg_tablespace WHERE spcname='Fixture resume b'")" = 0
database <<'SQL' >/dev/null
\! chown postgres:postgres /var/lib/postgresql/dbadmin-fixture-space-resume-b
\! chmod 0700 /var/lib/postgresql/dbadmin-fixture-space-resume-b
SQL
[[ "$(dbadmin tablespaces apply - <<<"$space_resume")" == *'"applied": 1'* ]]
test "$(database -c "SELECT oid FROM pg_tablespace WHERE spcname='Fixture resume a'")" = "$space_first_oid"
dbadmin tablespaces apply - --prune <<<'{"tablespaces":{},"remove_tablespaces":["Fixture resume a","Fixture resume b"]}' >/dev/null
# PostgreSQL can retain dropped relation files until the next checkpoint. Let
# it unlink them before the guarded cleanup checks for files in other databases.
database -c 'CHECKPOINT' >/dev/null
dbadmin tablespaces apply - --prune <<<"$space_removals" >/dev/null
database <<'SQL' >/dev/null
DROP ROLE tablespace_fixture_reader, tablespace_fixture_delegate, tablespace_fixture_alternate, tablespace_fixture_owner;
\! rmdir /var/lib/postgresql/dbadmin-fixture-space-one /var/lib/postgresql/dbadmin-fixture-space-two /var/lib/postgresql/dbadmin-fixture-space-target-one /var/lib/postgresql/dbadmin-fixture-space-target-two /var/lib/postgresql/dbadmin-fixture-space-resume-a /var/lib/postgresql/dbadmin-fixture-space-resume-b
SQL
echo 'PostgreSQL tablespace placement, catalogue lifecycle, cross-database protection, backup and resumable provision passed.'
