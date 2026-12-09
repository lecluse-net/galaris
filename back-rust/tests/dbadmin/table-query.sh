# Run inside the DbAdmin PostgreSQL test harness with its database and dbadmin helpers.

database <<'SQL' >/dev/null
CREATE SCHEMA protocol_table_query;
CREATE DOMAIN protocol_table_query.required_text AS text NOT NULL;
CREATE TABLE protocol_table_query.entries (
    id bigint PRIMARY KEY, label text, flags integer[],
    persistent protocol_table_query.required_text DEFAULT 'held'
);
INSERT INTO protocol_table_query.entries (id, label, flags)
VALUES (1, 'l''oiseau', '[0:1]={1,2}'), (2, 'other', '{4,5}'), (3, NULL, NULL);
CREATE FUNCTION protocol_table_query.change_row() RETURNS text LANGUAGE plpgsql
AS $$ BEGIN UPDATE protocol_table_query.entries SET label='modified' WHERE id=1; RETURN 'modified'; END $$;
SQL
query_table() {
    local operation=$1
    shift
    dbadmin table "$operation" protocol_table_query entries "$@"
}
selection=$(query_table select - <<'JSON'
{"custom_select":"SELECT id::text, label, flags, persistent, 1 AS ignored FROM entries WHERE label = (SELECT data->>'exact' FROM parameters)",
 "query_parameters":{"exact":"l'oiseau"},"where":{"id":1},
 "condition":{"op":"in","column":"flags","values":["[0:1]={1,2}",null]}}
JSON
)
expected_selection=$(cat <<'JSON'
[{"flags":"[0:1]={1,2}","id":1,"label":"l'oiseau","persistent":"held"}]
JSON
)
test "$selection" = "$expected_selection"
[[ "$(query_table insert - <<<'{"id":4,"label":"start"}')" == *'"persistent":"held"'* ]]
changed=$(query_table update - <<<'{"condition":{"op":"compare","column":"id","operator":"eq","value":4},"values":{"label":"done"}}')
[[ "$changed" == *'"label":"done"'* && "$changed" == *'"persistent":"held"'* ]]
[[ "$(query_table delete - <<<'{"where":{"id":4}}')" == *'"label":"done"'* ]]
if table_query_error=$(query_table select - <<<'{"custom_select":"SELECT id, label, flags FROM entries"}' 2>&1); then
    echo 'DbAdmin unexpectedly accepted a custom query without the full table shape.' >&2
    exit 1
fi
[[ "$table_query_error" == *'return column persistent exactly once'* ]]
if table_query_error=$(query_table select - <<<'{"custom_select":"SELECT id, change_row() AS label, flags, persistent FROM entries"}' 2>&1); then
    echo 'DbAdmin unexpectedly allowed a custom table query to change data.' >&2
    exit 1
fi
[[ "$table_query_error" == *'SQLSTATE 25006'* ]]
test "$(database -c 'SELECT label FROM protocol_table_query.entries WHERE id=1')" = "l'oiseau"

database <<'SQL' >/dev/null
CREATE TABLE protocol_table_query.codes (id bigint, code text);
INSERT INTO protocol_table_query.codes VALUES (1, 'l''oiseau'), (2, 'other');
SQL
selection=$(query_table select - <<'JSON'
{"where":{"id":"l'oiseau"},
 "filter_transformers":{"id":"SELECT id FROM codes WHERE code = input.value"},
 "condition":{"op":"compare","column":"id","operator":"gt","value":0}}
JSON
)
test "$selection" = "$expected_selection"
changed=$(query_table update - <<'JSON'
{"where":{"id":"other"},"values":{"label":"translated"},
 "filter_transformers":{"id":"SELECT id FROM codes WHERE code = input.value"}}
JSON
)
[[ "$changed" == *'"id":2,"label":"translated"'* ]]
if table_query_error=$(query_table delete - 2>&1 <<'JSON'
{"where":{},"filter_transformers":{"id":"SELECT 1"}}
JSON
); then
    echo 'DbAdmin unexpectedly accepted a transformer with no corresponding filter value.' >&2
    exit 1
fi
[[ "$table_query_error" == *'requires a where value'* ]]
test "$(query_table delete - <<'JSON'
{"where":{"label":"unknown"},
 "filter_transformers":{"label":"SELECT code FROM codes WHERE code = input.value"}}
JSON
)" = '[]'
test "$(query_table update - <<'JSON'
{"where":{"persistent":"unknown"},"values":{"label":"must not persist"},
 "filter_transformers":{"persistent":"SELECT code FROM codes WHERE code = input.value"}}
JSON
)" = '[]'
changed=$(query_table delete - <<'JSON'
{"where":{"id":null},
 "filter_transformers":{"id":"SELECT id FROM codes WHERE code = coalesce(input.value, 'other')"}}
JSON
)
[[ "$changed" == *'"id":2,"label":"translated"'* ]]
if table_query_error=$(query_table update - 2>&1 <<'JSON'
{"where":{"id":"ambiguous"},"values":{"label":"must not persist"},
 "filter_transformers":{"id":"SELECT id FROM codes"}}
JSON
); then
    echo 'DbAdmin unexpectedly accepted multiple rows from a table filter transformer.' >&2
    exit 1
fi
[[ "$table_query_error" == *'SQLSTATE 21000'* ]]
if table_query_error=$(query_table select - 2>&1 <<'JSON'
{"where":{"id":"other"},
 "filter_transformers":{"id":"SELECT change_row()"}}
JSON
); then
    echo 'DbAdmin unexpectedly allowed a select filter transformer to change data.' >&2
    exit 1
fi
[[ "$table_query_error" == *'SQLSTATE 25006'* ]]
test "$(database -c 'SELECT id, label FROM protocol_table_query.entries ORDER BY id')" = "1|l'oiseau"$'\n3|'
database <<'SQL' >/dev/null
CREATE TYPE protocol_table_query.lookup_key AS (code text, part integer);
ALTER TABLE protocol_table_query.entries ADD COLUMN lookup protocol_table_query.lookup_key;
UPDATE protocol_table_query.entries SET lookup = ROW('first',NULL)::protocol_table_query.lookup_key WHERE id=1;
SQL
selection=$(query_table select - <<'JSON'
{"where":{"lookup":"first"},
 "filter_transformers":{"lookup":"SELECT ROW(input.value, NULL)::lookup_key"}}
JSON
)
[[ "$selection" == *'"id":1'* && "$selection" == *'"lookup":{"code":"first","part":null}'* && "$selection" != *'"id":3'* ]]
echo 'PostgreSQL table selection and filtering passed typed parameters, transformed keys, defaults, and read-only execution.'
