#!/usr/bin/env bash

database <<'SQL' >/dev/null
CREATE SCHEMA protocol_table_load;
CREATE DOMAIN protocol_table_load.required_text AS text NOT NULL;
CREATE TABLE protocol_table_load.original (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    label text,
    status protocol_table_load.required_text,
    notes text,
    flags integer[],
    info jsonb,
    computed text GENERATED ALWAYS AS ('source:' || label) STORED
);
INSERT INTO protocol_table_load.original(id, label, status, notes, flags, info)
    OVERRIDING SYSTEM VALUE VALUES
    (5, E'line\nbreak', 'active', NULL, '[0:1]={1,NULL}', '{"a":[1,{"b":true}]}'),
    (6, 'existing export', 'active', 'memo', '{2,3}', '{"z":3}');
CREATE TABLE protocol_table_load.target (
    id bigint GENERATED ALWAYS AS IDENTITY (START WITH 100) PRIMARY KEY,
    label text DEFAULT 'unnamed',
    status protocol_table_load.required_text DEFAULT 'pending',
    notes text DEFAULT 'default memo',
    flags integer[] DEFAULT '[4:5]={7,NULL}',
    info jsonb DEFAULT '{}',
    computed text GENERATED ALWAYS AS ('target:' || label) STORED
);
INSERT INTO protocol_table_load.target(id, label) OVERRIDING SYSTEM VALUE VALUES (1, 'kept');
SQL

table_load() {
    dbadmin table load protocol_table_load target "$@"
}

table_load_transfer=$(
    dbadmin table select protocol_table_load original - --ndjson <<<'{"order_by":[{"column":"id"}]}' |
        table_load -
)
test "$table_load_transfer" = '{"inserted":2}'
test "$(database -c "SELECT label = E'line\\nbreak', status, notes IS NULL, flags::text,
    info = '{\"a\":[1,{\"b\":true}]}'::jsonb, computed = 'target:' || label
    FROM protocol_table_load.target WHERE id = 5")" = 't|active|t|[0:1]={1,NULL}|t|t'
test "$(database -c 'SELECT label, computed FROM protocol_table_load.target WHERE id = 6')" = 'existing export|target:existing export'

table_load_sparse=$(
    printf '%s\r\n%s\n%s' '{"id":7,"label":"defaults"}' \
        '{"id":8,"label":"nullable","notes":null,"flags":null}' \
        '{"computed":"value from a different expression"}' | table_load /dev/stdin
)
test "$table_load_sparse" = '{"inserted":3}'
table_load_stored=$(database -c "SELECT id, label, status, coalesce(notes, 'NULL'),
    coalesce(flags::text, 'NULL'), computed
    FROM protocol_table_load.target WHERE id IN (1,7,8,100) ORDER BY id")
test "$table_load_stored" = $'1|kept|pending|default memo|[4:5]={7,NULL}|target:kept\n7|defaults|pending|default memo|[4:5]={7,NULL}|target:defaults\n8|nullable|pending|NULL|NULL|target:nullable\n100|unnamed|pending|default memo|[4:5]={7,NULL}|target:unnamed'
test "$(table_load - </dev/null)" = '{"inserted":0}'
if table_load_error=$(table_load - 2>&1 <<'NDJSON'
{"id":90,"label":"temporary"}
{"label":"SYNTHETIC_VALUE_TO_REDACT","notes": invalid}
NDJSON
); then
    echo 'DbAdmin unexpectedly accepted malformed input on the second line.' >&2
    exit 1
fi
[[ "$table_load_error" == *'line 2: expected one JSON object'* &&
   "$table_load_error" != *'SYNTHETIC_VALUE_TO_REDACT'* ]]
if table_load_error=$(table_load - 2>&1 <<'NDJSON'
{"id":90,"label":"temporary"}
{"SYNTHETIC_UNKNOWN_FIELD":true}
NDJSON
); then
    echo 'DbAdmin unexpectedly accepted an unknown input column.' >&2
    exit 1
fi
[[ "$table_load_error" == *'line 2: unknown PostgreSQL column'* &&
   "$table_load_error" != *'SYNTHETIC_UNKNOWN_FIELD'* ]]
if table_load_error=$(table_load - 2>&1 <<'NDJSON'
{"id":90,"label":"temporary"}
{"id":91,"status":null}
NDJSON
); then
    echo 'DbAdmin unexpectedly accepted a null for the NOT NULL domain.' >&2
    exit 1
fi
[[ "$table_load_error" == *'line 2:'* && "$table_load_error" == *'SQLSTATE 23502'* ]]
if table_load_error=$(table_load - 2>&1 <<'NDJSON'
{"id":90,"label":"temporary"}
{"id":1,"label":"must not update the existing row"}
NDJSON
); then
    echo 'DbAdmin load unexpectedly merged a row into an existing identity.' >&2
    exit 1
fi
[[ "$table_load_error" == *'line 2:'* && "$table_load_error" == *'SQLSTATE 23505'* ]]
test "$(database -c "SELECT string_agg(id::text, ',' ORDER BY id)
    FROM protocol_table_load.target")" = '1,5,6,7,8,100'
test "$(database -c 'SELECT label FROM protocol_table_load.target WHERE id = 1')" = kept

echo 'PostgreSQL table load passed typed streaming append, generated values, defaults, redacted errors and full rollback.'
