#!/usr/bin/env bash

database <<'SQL' >/dev/null
CREATE SCHEMA protocol_table_legacy_id;
SET search_path = protocol_table_legacy_id;
CREATE TABLE records (id bigint PRIMARY KEY, label text);
CREATE SEQUENCE records_id_seq START WITH 31;
CREATE TABLE "Legacy entries" ("Record number" integer PRIMARY KEY, label text);
CREATE SEQUENCE "Legacy entries_id_seq" AS integer START WITH 70 OWNED BY "Legacy entries"."Record number";
CREATE TABLE owned_elsewhere (id bigint PRIMARY KEY, label text);
CREATE TABLE other_owner (id bigint);
CREATE SEQUENCE owned_elsewhere_id_seq START WITH 88 OWNED BY other_owner.id;
CREATE TABLE shared (id bigint PRIMARY KEY, label text);
CREATE SEQUENCE shared_id_seq START WITH 77 OWNED BY shared.id;
CREATE TABLE outside_consumer (id bigint DEFAULT nextval('shared_id_seq'));
CREATE SEQUENCE native_counter START WITH 80;
CREATE TABLE native_default (id bigint PRIMARY KEY DEFAULT nextval('native_counter'), label text);
CREATE SEQUENCE native_default_id_seq START WITH 900;
CREATE TABLE native_identity (id bigint GENERATED ALWAYS AS IDENTITY (START WITH 100) PRIMARY KEY, label text);
CREATE DOMAIN domain_default_identifier AS bigint DEFAULT 123;
CREATE TABLE native_domain (id domain_default_identifier PRIMARY KEY, label text);
CREATE SEQUENCE native_domain_id_seq START WITH 950 OWNED BY native_domain.id;
SQL

table_legacy_insert() {
    "${compose[@]}" exec -T backend bash -ec '
        exec galaris-backend dbadmin table insert protocol_table_legacy_id "$1" - --metadata /dev/fd/3 3< <(printf "%s" "$2")
    ' _ "$1" "$2"
}

legacy_sequence_config='{"legacy_sequence":{}}'
test "$(table_legacy_insert records "$legacy_sequence_config" <<<'{"id":7,"label":"explicit"}')" = '[{"id":7,"label":"explicit"}]'
test "$(database -c 'SELECT last_value, is_called FROM protocol_table_legacy_id.records_id_seq')" = '31|f'
test "$(table_legacy_insert records "$legacy_sequence_config" <<<'{"label":"omitted"}')" = '[{"id":31,"label":"omitted"}]'
legacy_sequence_transform='{"legacy_sequence":{},"transformers":{"id":"SELECT input.value::bigint + 100"}}'
test "$(table_legacy_insert records "$legacy_sequence_transform" <<<'{"id":null,"label":"transformed"}')" = '[{"id":132,"label":"transformed"}]'
test "$(database -c 'SELECT last_value, is_called FROM protocol_table_legacy_id.records_id_seq')" = '32|t'
test "$(database -c "SELECT pg_get_serial_sequence('protocol_table_legacy_id.records','id') IS NULL")" = t

test "$(table_legacy_insert 'Legacy entries' '{"legacy_sequence":{"column":"Record number"}}' <<<'{"Record number":null,"label":"quoted"}')" = '[{"Record number":70,"label":"quoted"}]'
test "$(table_legacy_insert native_default "$legacy_sequence_transform" <<<'{"label":"native default"}')" = '[{"id":80,"label":"native default"}]'
test "$(database -c 'SELECT last_value, is_called FROM protocol_table_legacy_id.native_default_id_seq')" = '900|f'
test "$(table_legacy_insert native_identity "$legacy_sequence_config" <<<'{"label":"native identity"}')" = '[{"id":100,"label":"native identity"}]'
if table_legacy_failure=$(table_legacy_insert native_identity "$legacy_sequence_config" <<<'{"id":null,"label":"explicit null"}' 2>&1); then
    echo 'DbAdmin unexpectedly changed how a PostgreSQL identity handles NULL.' >&2
    exit 1
fi
[[ "$table_legacy_failure" == *'SQLSTATE 23502'* ]]
test "$(database -c 'SELECT last_value FROM protocol_table_legacy_id.native_identity_id_seq')" = 100
test "$(table_legacy_insert native_domain "$legacy_sequence_config" <<<'{"label":"domain default"}')" = '[{"id":123,"label":"domain default"}]'
test "$(database -c 'SELECT last_value, is_called FROM protocol_table_legacy_id.native_domain_id_seq')" = '950|f'

for table_legacy_unsafe in owned_elsewhere shared; do
    if table_legacy_failure=$(table_legacy_insert "$table_legacy_unsafe" "$legacy_sequence_config" <<<'{"label":"blocked"}' 2>&1); then
        echo 'DbAdmin unexpectedly reserved a value from a non-dedicated sequence.' >&2
        exit 1
    fi
    [[ "$table_legacy_failure" == *'No dedicated legacy sequence'* ]]
done
test "$(database -c 'SELECT last_value, is_called FROM protocol_table_legacy_id.owned_elsewhere_id_seq')" = '88|f'
test "$(database -c 'SELECT last_value, is_called FROM protocol_table_legacy_id.shared_id_seq')" = '77|f'
test "$(database -c 'SELECT count(*) FROM protocol_table_legacy_id.shared')" = 0

echo 'PostgreSQL table insert passed dedicated legacy identifier allocation, transforms, native defaults and shared sequence protection.'
