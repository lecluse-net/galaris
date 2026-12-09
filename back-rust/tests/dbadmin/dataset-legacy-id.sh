#!/usr/bin/env bash

database <<'SQL' >/dev/null
CREATE SCHEMA protocol_dataset_legacy_id;
SET search_path = protocol_dataset_legacy_id;
CREATE TABLE records (
    id bigint PRIMARY KEY,
    code text NOT NULL UNIQUE,
    label text NOT NULL CHECK (label <> 'invalid')
);
CREATE SEQUENCE records_id_seq START WITH 31;
INSERT INTO records VALUES (7, 'matched', 'before');

CREATE DOMAIN required_identifier AS integer NOT NULL;
CREATE TABLE "Legacy entries" ("Record number" required_identifier PRIMARY KEY, code text NOT NULL UNIQUE);
CREATE SEQUENCE "Legacy entries_id_seq" AS integer START WITH 70 OWNED BY "Legacy entries"."Record number";
INSERT INTO "Legacy entries" VALUES (5, 'existing');

CREATE SEQUENCE actual_counter START WITH 80;
CREATE TABLE native_default (id bigint PRIMARY KEY DEFAULT nextval('actual_counter'), code text NOT NULL UNIQUE);
CREATE SEQUENCE native_default_id_seq START WITH 900;

CREATE TABLE shared (id bigint PRIMARY KEY, code text NOT NULL UNIQUE);
CREATE SEQUENCE shared_id_seq START WITH 50 OWNED BY shared.id;
CREATE TABLE other_consumer (id bigint DEFAULT nextval('shared_id_seq'));
SQL

dataset_legacy_merge=$(cat <<'JSON'
{
  "schema":"protocol_dataset_legacy_id","table":"records","key":["code"],
  "legacy_sequence":{},"return_insert_data":true,
  "rows":[
    {"id":91,"code":"matched","label":"after"},
    {"id":12,"code":"explicit","label":"added"},
    {"code":"omitted","label":"added"},
    {"id":null,"code":"null","label":"added"}
  ]
}
JSON
)
test "$(dbadmin dataset diff - <<<"$dataset_legacy_merge")" = '{"insert":3,"update":1,"delete":0,"archive":0,"restore":0}'
test "$(database -c 'SELECT last_value, is_called FROM protocol_dataset_legacy_id.records_id_seq')" = '31|f'
test "$(dbadmin dataset apply - <<<"$dataset_legacy_merge")" = \
    '{"insert":3,"update":1,"delete":0,"archive":0,"restore":0,"insert_data":[{"code":"explicit","id":12},{"code":"omitted","id":31},{"code":"null","id":32}]}'
test "$(dbadmin dataset apply - <<<"$dataset_legacy_merge")" = \
    '{"insert":0,"update":0,"delete":0,"archive":0,"restore":0,"insert_data":[]}'
test "$(database -c 'SELECT last_value, is_called FROM protocol_dataset_legacy_id.records_id_seq')" = '32|t'
dataset_legacy_rows=$'7|matched|after\n12|explicit|added\n31|omitted|added\n32|null|added'
test "$(database -c 'SELECT id, code, label FROM protocol_dataset_legacy_id.records ORDER BY id')" = "$dataset_legacy_rows"

dataset_legacy_rollback=$(cat <<'JSON'
{
  "schema":"protocol_dataset_legacy_id","table":"records","key":["code"],"legacy_sequence":{},
  "rows":[
    {"code":"matched","label":"rolled back"},
    {"code":"first-write","label":"valid"},
    {"id":null,"code":"second-write","label":"invalid"}
  ]
}
JSON
)
if dataset_legacy_failure=$(dbadmin dataset apply - <<<"$dataset_legacy_rollback" 2>&1); then
    echo 'DbAdmin unexpectedly accepted a dataset row that violated a PostgreSQL constraint.' >&2
    exit 1
fi
[[ "$dataset_legacy_failure" == *'SQLSTATE 23514'* ]]
test "$(database -c 'SELECT id, code, label FROM protocol_dataset_legacy_id.records ORDER BY id')" = "$dataset_legacy_rows"
test "$(database -c 'SELECT last_value FROM protocol_dataset_legacy_id.records_id_seq')" = 34

dataset_legacy_manifest=$(cat <<'JSON'
{
  "sources":[{"kind":"inline","tables":{"protocol_dataset_legacy_id":{"Legacy entries":[
    {"Record number":95,"code":"existing"},
    {"Record number":null,"code":"generated"}
  ]}}}],
  "tables":[{"dataset":{
    "schema":"protocol_dataset_legacy_id","table":"Legacy entries","key":["code"],
    "legacy_sequence":{"column":"Record number"},"return_insert_data":true
  }}]
}
JSON
)
dataset_legacy_result=$(dbadmin dataset run update - <<<"$dataset_legacy_manifest")
[[ "$dataset_legacy_result" == *'"insert_data":[{"Record number":70,"code":"generated"}]'* ]]
test "$(database -c 'SELECT "Record number", code FROM protocol_dataset_legacy_id."Legacy entries" ORDER BY 1')" = \
    $'5|existing\n70|generated'

dbadmin dataset apply - >/dev/null <<<'{"schema":"protocol_dataset_legacy_id","table":"native_default","key":["code"],"legacy_sequence":{},"rows":[{"code":"native"}]}'
test "$(database -c 'SELECT id FROM protocol_dataset_legacy_id.native_default')" = 80
test "$(database -c 'SELECT last_value, is_called FROM protocol_dataset_legacy_id.native_default_id_seq')" = '900|f'
if dataset_legacy_failure=$(dbadmin dataset apply - 2>&1 <<<'{"schema":"protocol_dataset_legacy_id","table":"shared","key":["code"],"legacy_sequence":{},"rows":[{"code":"blocked"}]}'); then
    echo 'DbAdmin unexpectedly allocated a value from a shared sequence during MERGE.' >&2
    exit 1
fi
[[ "$dataset_legacy_failure" == *'No dedicated legacy sequence'* ]]
test "$(database -c 'SELECT last_value, is_called FROM protocol_dataset_legacy_id.shared_id_seq')" = '50|f'
test "$(database -c 'SELECT count(*) FROM protocol_dataset_legacy_id.shared')" = 0

echo 'PostgreSQL dataset merge allocated legacy identifiers only for new rows and rolled back failed dataset writes.'
