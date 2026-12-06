#!/usr/bin/env bash

database <<'SQL' >/dev/null
CREATE SCHEMA "DbAdmin result shapes";
CREATE TABLE "DbAdmin result shapes"."selected items" (
    id bigint PRIMARY KEY,
    "code/key" text,
    "part ""name""" text,
    "typed key" jsonb,
    label text
);
INSERT INTO "DbAdmin result shapes"."selected items" VALUES
    (1, 'a_b', 'c', '1', 'first'),
    (2, 'a', 'b_c', '"1"', 'second'),
    (3, NULL, 'none', 'false', 'third'),
    (4, 'null', 'none', '"false"', 'fourth'),
    (9007199254740993, 'a', 'b_c', 'null', 'duplicate');
CREATE FUNCTION "DbAdmin result shapes".try_write() RETURNS text LANGUAGE plpgsql VOLATILE AS $$
BEGIN
    UPDATE "DbAdmin result shapes"."selected items" SET label = 'unexpected' WHERE id = 1;
    RETURN 'unexpected';
END
$$;
SQL

table_select_format() {
    dbadmin table select 'DbAdmin result shapes' 'selected items' "$@"
}

table_first_row='{"code/key":"a_b","id":1,"label":"first","part \"name\"":"c","typed key":1}'
table_second_row='{"code/key":"a","id":2,"label":"second","part \"name\"":"b_c","typed key":"1"}'
test "$(table_select_format - <<<'{"order_by":[{"column":"id"}],"limit":2}')" = "[$table_first_row,$table_second_row]"
test "$(table_select_format - --ndjson <<<'{"order_by":[{"column":"id"}],"limit":2}')" = "$table_first_row"$'\n'"$table_second_row"
test "$(table_select_format - --one <<<'{"where":{"id":1}}')" = "$table_first_row"
test "$(table_select_format - --one <<<'{"where":{"id":0}}')" = null
test "$(table_select_format - --one <<<'{"order_by":[{"column":"id"}],"limit":0}')" = null
test "$(table_select_format - --one <<<'{"order_by":[{"column":"id"}],"offset":1,"limit":5}')" = "$table_second_row"
test "$(table_select_format - --key id <<<'{"order_by":[{"column":"id"}],"offset":1,"limit":1}')" = "{\"2\":$table_second_row}"
test "$(table_select_format - --key id <<<'{"where":{"id":0}}')" = '{}'

table_keyed=$(table_select_format - --key 'code/key' 'part "name"' <<<'{"order_by":[{"column":"id"}],"limit":2}')
expected_table_keyed=$(cat <<JSON
{"[\"a\",\"b_c\"]":$table_second_row,"[\"a_b\",\"c\"]":$table_first_row}
JSON
)
test "$table_keyed" = "$expected_table_keyed"
table_keyed=$(table_select_format - --key 'typed key' <<<'{"order_by":[{"column":"id"}],"limit":2}')
expected_table_keyed=$(cat <<JSON
{"\"1\"":$table_second_row,"1":$table_first_row}
JSON
)
test "$table_keyed" = "$expected_table_keyed"
table_keyed=$(table_select_format - --key 'code/key' <<<'{"order_by":[{"column":"id"}],"offset":2,"limit":2}')
[[ "$table_keyed" == *'"\"null\"":{'* && "$table_keyed" == *'"null":{'* ]]
table_keyed=$(table_select_format - --key id <<<'{"order_by":[{"column":"id","descending":true}],"limit":1}')
[[ "$table_keyed" == '{"9007199254740993":{"code/key":"a","id":9007199254740993,'* ]]

if table_select_error=$(table_select_format --key 'code/key' 'part "name"' 2>&1); then
    echo 'DbAdmin unexpectedly accepted duplicate table result keys.' >&2
    exit 1
fi
[[ "$table_select_error" == *'duplicate result key'* && "$table_select_error" != *'"label"'* ]]
if table_select_error=$(table_select_format - --key absent 2>&1 <<<'{"where":{"id":0}}'); then
    echo 'DbAdmin unexpectedly accepted a missing table result key in an empty selection.' >&2
    exit 1
fi
[[ "$table_select_error" == *'Unknown PostgreSQL column absent'* ]]
if table_select_error=$(table_select_format --key id id 2>&1); then
    echo 'DbAdmin unexpectedly accepted the same column twice in a table result key.' >&2
    exit 1
fi
[[ "$table_select_error" == *'distinct columns'* ]]

table_select_read_only=$(cat <<'JSON'
{
  "custom_select":"SELECT id, \"code/key\", \"part \"\"name\"\"\", \"typed key\", try_write() AS label FROM \"selected items\""
}
JSON
)
for table_select_output in one key; do
    table_select_args=("--$table_select_output")
    if [[ "$table_select_output" == key ]]; then
        table_select_args+=(id)
    fi
    if table_select_error=$(table_select_format - "${table_select_args[@]}" 2>&1 <<<"$table_select_read_only"); then
        echo 'DbAdmin unexpectedly allowed table selection to write to its source.' >&2
        exit 1
    fi
    [[ "$table_select_error" == *'SQLSTATE 25006'* ]]
done
test "$(database -c 'SELECT label FROM "DbAdmin result shapes"."selected items" WHERE id = 1')" = first

echo 'PostgreSQL table select returned first rows and collision-safe typed lookups while preserving array and NDJSON output.'
