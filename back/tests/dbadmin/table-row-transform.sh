#!/usr/bin/env bash
# Requires database, dbadmin, table_peer_dbadmin, rust_peer and
# table_transform_dbadmin CONFIG TABLE_ARGS...
# The helper passes CONFIG as --row-transform /dev/fd/3 and preserves stdin.

for table_transform_database in rust_peer ''; do
    table_transform_db_args=()
    if [[ -n "$table_transform_database" ]]; then
        table_transform_db_args=(-d "$table_transform_database")
    fi
    database "${table_transform_db_args[@]}" <<'SQL' >/dev/null
CREATE SCHEMA protocol_table_transform;
CREATE TABLE protocol_table_transform.entries (
    id integer PRIMARY KEY,
    label text NOT NULL DEFAULT 'default label',
    note text DEFAULT 'default note',
    flags integer[],
    info jsonb,
    computed text GENERATED ALWAYS AS ('computed:' || label) STORED
);
CREATE TABLE protocol_table_transform.guards (tag text);
CREATE FUNCTION protocol_table_transform.transform_or_fail(payload jsonb) RETURNS jsonb
LANGUAGE plpgsql VOLATILE AS $$
BEGIN
    IF (payload->>'id')::integer >= 102 THEN
        RAISE division_by_zero;
    END IF;
    RETURN payload;
END
$$;
CREATE FUNCTION protocol_table_transform.transform_write(payload jsonb) RETURNS jsonb
LANGUAGE plpgsql VOLATILE AS $$
BEGIN
    UPDATE protocol_table_transform.guards SET tag = 'unexpected';
    RETURN payload;
END
$$;
SQL
done
database <<'SQL' >/dev/null
INSERT INTO protocol_table_transform.guards VALUES ('local');
CREATE SEQUENCE protocol_table_transform.observed;
CREATE FUNCTION protocol_table_transform.observe_insert() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.id = 101 THEN
        PERFORM nextval('protocol_table_transform.observed');
    END IF;
    RETURN NEW;
END
$$;
CREATE TRIGGER observe_insert BEFORE INSERT ON protocol_table_transform.entries
FOR EACH ROW EXECUTE FUNCTION protocol_table_transform.observe_insert();
SQL
database -d rust_peer <<'SQL' >/dev/null
INSERT INTO protocol_table_transform.guards VALUES ('peer');
INSERT INTO protocol_table_transform.entries(id, label, note, flags, info) VALUES
    (20, 'source', 'replace this', '[2:3]={7,NULL}', '{"price":1.234567890123456789}'),
    (21, 'skip', 'replace this', NULL, NULL),
    (101, 'first', NULL, NULL, NULL),
    (102, 'fail', NULL, NULL, NULL);
SQL

table_transform_load_config=$(cat <<'JSON'
{
  "row_transform":"SELECT CASE WHEN input.row ? 'sql_null' THEN NULL WHEN input.row ? 'json_null' THEN 'null'::jsonb ELSE (input.row - 'legacy_label' - 'note') || jsonb_build_object('label', trim(input.row->>'legacy_label')) END"
}
JSON
)
table_transform_load=$(table_transform_dbadmin "$table_transform_load_config" load protocol_table_transform entries - <<'NDJSON'
{"id":1,"legacy_label":" loaded ","note":"input note","flags":"[0:1]={1,NULL}","info":{"nested":{"n":1.234567890123456789}},"computed":"old expression"}
{"id":2,"sql_null":true}
{"id":3,"json_null":true}
NDJSON
)
test "$table_transform_load" = '{"inserted":1}'
test "$(database -c "SELECT id, label, note, flags::text, info->'nested'->>'n', computed
    FROM protocol_table_transform.entries")" = '1|loaded|default note|[0:1]={1,NULL}|1.234567890123456789|computed:loaded'

table_transform_copy_config=$(cat <<'JSON'
{
  "row_transform":"SELECT CASE WHEN input.row->>'label' = 'skip' THEN NULL ELSE transform_or_fail((input.row - 'note') || jsonb_build_object('label', (SELECT tag FROM guards) || ':' || (input.row->>'label'))) END"
}
JSON
)
table_transform_copy=$(table_transform_dbadmin "$table_transform_copy_config" copy-from protocol_table_transform entries - <<'JSON'
{"order_by":[{"column":"id"}],"limit":2}
JSON
)
test "$table_transform_copy" = '{"inserted":1}'
test "$(database -c "SELECT label, note, flags::text, info->>'price', computed
    FROM protocol_table_transform.entries WHERE id = 20")" = 'peer:source|default note|[2:3]={7,NULL}|1.234567890123456789|computed:peer:source'
test "$(database -d rust_peer -c 'SELECT label, note FROM protocol_table_transform.entries WHERE id = 20')" = 'source|replace this'
test "$(database -c 'SELECT count(*) FROM protocol_table_transform.entries WHERE id IN (2, 3, 21, 101, 102)')" = 0

table_transform_copy_out_config=$(cat <<'JSON'
{"row_transform":"SELECT input.row - 'label'"}
JSON
)
table_transform_copy_out=$(table_transform_dbadmin "$table_transform_copy_out_config" copy-to protocol_table_transform entries - <<'JSON'
{"where":{"id":1}}
JSON
)
test "$table_transform_copy_out" = '{"inserted":1}'
test "$(database -d rust_peer -c 'SELECT label, computed FROM protocol_table_transform.entries WHERE id = 1')" = 'default label|computed:default label'
test "$(table_peer_dbadmin copy-from protocol_table_transform entries --row-transform - \
    <<<'{"row_transform":"SELECT NULL::jsonb"}')" = '{"inserted":0}'

table_transform_select_config=$(cat <<'JSON'
{
  "row_transform":"SELECT CASE WHEN input.row->>'label' = 'peer:source' THEN 'null'::jsonb ELSE (input.row - 'computed') || jsonb_build_object('label', upper(input.row->>'label')) END"
}
JSON
)
table_transform_select=$(table_transform_dbadmin "$table_transform_select_config" select protocol_table_transform entries - --ndjson <<'JSON'
{"condition":{"op":"compare","column":"id","operator":"lt","value":30},"order_by":[{"column":"id","descending":true}],"limit":2}
JSON
)
test "$table_transform_select" = '{"flags":"[0:1]={1,NULL}","id":1,"info":{"nested":{"n":1.234567890123456789}},"label":"LOADED","note":"default note"}'
test -z "$(dbadmin table select protocol_table_transform entries --ndjson --row-transform - <<<'{"row_transform":"SELECT NULL::jsonb"}')"
if table_transform_error=$(dbadmin table select protocol_table_transform entries - --ndjson --row-transform - 2>&1 </dev/null); then
    echo 'DbAdmin unexpectedly accepted two NDJSON selection inputs on stdin.' >&2
    exit 1
fi
[[ "$table_transform_error" == *'Only one table input can read standard input'* ]]

if table_transform_error=$(dbadmin table load protocol_table_transform entries - --row-transform - 2>&1 </dev/null); then
    echo 'DbAdmin unexpectedly accepted two inputs on stdin.' >&2
    exit 1
fi
[[ "$table_transform_error" == *'Only one table input can read standard input'* ]]
if table_transform_error=$(table_peer_dbadmin copy-from protocol_table_transform entries - --row-transform - 2>&1 </dev/null); then
    echo 'DbAdmin unexpectedly accepted two copy inputs on stdin.' >&2
    exit 1
fi
[[ "$table_transform_error" == *'Only one table input can read standard input'* ]]

table_transform_write='{"row_transform":"SELECT transform_write(input.row)"}'
if table_transform_error=$(table_transform_dbadmin "$table_transform_write" load protocol_table_transform entries - 2>&1 <<'NDJSON'
{"id":90,"label":"readonly"}
NDJSON
); then
    echo 'DbAdmin unexpectedly let a load transformation write to the database.' >&2
    exit 1
fi
[[ "$table_transform_error" == *'line 1:'* && "$table_transform_error" == *'SQLSTATE 25006'* ]]
if table_transform_error=$(table_transform_dbadmin "$table_transform_write" copy-from protocol_table_transform entries - 2>&1 <<'JSON'
{"where":{"id":21}}
JSON
); then
    echo 'DbAdmin unexpectedly let a copy transformation write to its source.' >&2
    exit 1
fi
[[ "$table_transform_error" == *'SQLSTATE 25006'* ]]
if table_transform_error=$(table_transform_dbadmin "$table_transform_write" select protocol_table_transform entries - --ndjson 2>&1 <<'JSON'
{"where":{"id":1}}
JSON
); then
    echo 'DbAdmin unexpectedly let an NDJSON transformation write to its source.' >&2
    exit 1
fi
[[ "$table_transform_error" == *'SQLSTATE 25006'* && "$table_transform_error" != *'"label":'* ]]
test "$(database -c 'SELECT tag FROM protocol_table_transform.guards')" = local
test "$(database -d rust_peer -c 'SELECT tag FROM protocol_table_transform.guards')" = peer

table_transform_fail='{"row_transform":"SELECT transform_or_fail(input.row)"}'
if table_transform_error=$(table_transform_dbadmin "$table_transform_fail" load protocol_table_transform entries - 2>&1 <<'NDJSON'
{"id":101,"label":"valid"}
{"id":102,"label":"fails"}
NDJSON
); then
    echo 'DbAdmin unexpectedly committed a load after a later transform failed.' >&2
    exit 1
fi
[[ "$table_transform_error" == *'line 2:'* && "$table_transform_error" == *'SQLSTATE 22012'* ]]
test "$(database -c 'SELECT is_called, last_value FROM protocol_table_transform.observed')" = 't|1'

if table_transform_error=$(table_transform_dbadmin "$table_transform_fail" copy-from protocol_table_transform entries - 2>&1 <<'JSON'
{"custom_select":"SELECT id, 'calculated'::text AS label, NULL::text AS note, NULL::int[] AS flags, NULL::jsonb AS info, NULL::text AS computed FROM generate_series(101,102) AS id"}
JSON
); then
    echo 'DbAdmin unexpectedly committed a copy after a later transform failed.' >&2
    exit 1
fi
[[ "$table_transform_error" == *'SQLSTATE 22012'* && "$table_transform_error" != *'"inserted"'* ]]
# The sequence advanced before each failure. The first INSERT happened in
# both transactions and its row was later rolled back.
test "$(database -c 'SELECT is_called, last_value FROM protocol_table_transform.observed')" = 't|2'
test "$(database -c "SELECT string_agg(id::text, ',' ORDER BY id) FROM protocol_table_transform.entries")" = '1,20'

echo 'PostgreSQL table row transformations passed NDJSON selection, typed loading, copy, read-only execution, omitted rows and late rollback.'
