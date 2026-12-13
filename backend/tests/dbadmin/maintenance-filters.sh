# Run inside the DbAdmin PostgreSQL test harness with its database and dbadmin helpers.
(
database <<'SQL' >/dev/null
CREATE SCHEMA "DbAdmin maintenance";
CREATE SCHEMA maintenance_upstream;
CREATE TABLE maintenance_upstream."Sequence table" (id serial PRIMARY KEY);
CREATE TABLE maintenance_upstream.other_table (id serial PRIMARY KEY);
INSERT INTO maintenance_upstream."Sequence table" VALUES (41);
INSERT INTO maintenance_upstream.other_table VALUES (81);
CREATE MATERIALIZED VIEW maintenance_upstream.z_source AS
    SELECT count(*) AS total FROM maintenance_upstream."Sequence table";
CREATE VIEW "DbAdmin maintenance".relay AS SELECT total FROM maintenance_upstream.z_source;
CREATE MATERIALIZED VIEW "DbAdmin maintenance"."a.report" AS
    SELECT total FROM "DbAdmin maintenance".relay;
CREATE MATERIALIZED VIEW "DbAdmin maintenance".untouched AS
    SELECT count(*) AS total FROM maintenance_upstream."Sequence table";
INSERT INTO maintenance_upstream."Sequence table" VALUES (42);
SQL

if dbadmin repair-sequences maintenance_upstream --filters; then
    echo 'DbAdmin unexpectedly accepted a missing maintenance filter filename.' >&2
    exit 1
fi
test "$(database -c 'SELECT last_value, is_called FROM maintenance_upstream."Sequence table_id_seq"')" = '1|f'
test "$(database -c 'SELECT last_value, is_called FROM maintenance_upstream.other_table_id_seq')" = '1|f'

table_selection='{"explicit":true,"table":{"identities":["\"maintenance_upstream\".\"Sequence table\""]}}'
test "$(dbadmin repair-sequences maintenance_upstream --filters - <<<"$table_selection")" = \
    '["\"maintenance_upstream\".\"Sequence table_id_seq\""]'
test "$(database -c 'SELECT last_value, is_called FROM maintenance_upstream."Sequence table_id_seq"')" = '43|f'
test "$(database -c 'SELECT last_value, is_called FROM maintenance_upstream.other_table_id_seq')" = '1|f'
test "$(dbadmin repair-sequences maintenance_upstream --filters - <<<"$table_selection")" = '[]'
test "$(dbadmin repair-sequences maintenance_upstream --filters - <<'JSON'
{"explicit":true,"sequence":{"includes":"maintenance_upstream.%","excludes":"maintenance_upstream.Sequence%"}}
JSON
)" = '["\"maintenance_upstream\".\"other_table_id_seq\""]'
test "$(database -c 'SELECT last_value, is_called FROM maintenance_upstream.other_table_id_seq')" = '82|f'

downstream_only='{"explicit":true,"materialized-view":{"identities":["\"DbAdmin maintenance\".\"a.report\""]}}'
downstream_ddl=$(dbadmin ddl export 'DbAdmin maintenance' maintenance_upstream --filters - <<<"$downstream_only")
downstream_filter=$(dbadmin ddl filters - <<<"$downstream_ddl")
test "$(dbadmin refresh-views 'DbAdmin maintenance' maintenance_upstream --filters - <<<"$downstream_filter")" = \
    '["\"DbAdmin maintenance\".\"a.report\""]'
test "$(database -c 'SELECT total FROM "DbAdmin maintenance"."a.report"')" = 1
test "$(database -c 'SELECT total FROM maintenance_upstream.z_source')" = 1

chain='{"explicit":true,"materialized-view":{"includes":["DbAdmin maintenance.%","maintenance\\_upstream.z\\_source"],"excludes":"untouched"}}'
test "$(dbadmin refresh-views 'DbAdmin maintenance' maintenance_upstream --filters - <<<"$chain")" = \
    '["\"maintenance_upstream\".\"z_source\"","\"DbAdmin maintenance\".\"a.report\""]'
test "$(database -c 'SELECT total FROM "DbAdmin maintenance"."a.report"')" = 2
test "$(database -c 'SELECT total FROM "DbAdmin maintenance".untouched')" = 1
test "$(dbadmin refresh-views 'DbAdmin maintenance' --filters - <<<'{"explicit":true}')" = '[]'

database <<'SQL' >/dev/null
CREATE MATERIALIZED VIEW "DbAdmin maintenance".zz_error AS
    SELECT 1 / (3 - total) AS value FROM "DbAdmin maintenance".relay;
INSERT INTO maintenance_upstream."Sequence table" VALUES (44);
SQL
if refresh_error=$(dbadmin refresh-views 'DbAdmin maintenance' maintenance_upstream --filters - <<'JSON' 2>&1
{"explicit":true,"materialized-view":{"includes":"%","excludes":"untouched"}}
JSON
); then
    echo 'DbAdmin unexpectedly committed a refresh with a failing selected view.' >&2
    exit 1
fi
[[ "$refresh_error" == *'SQLSTATE 22012'* ]]
test "$(database -c 'SELECT total FROM maintenance_upstream.z_source')" = 2
test "$(database -c 'SELECT total FROM "DbAdmin maintenance"."a.report"')" = 2
test "$(database -c 'SELECT value FROM "DbAdmin maintenance".zz_error')" = 1

echo 'PostgreSQL maintenance filters limited sequence repair and refreshed selected views in dependency order with rollback.'
)
