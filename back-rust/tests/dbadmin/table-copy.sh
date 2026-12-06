#!/usr/bin/env bash
# Requires database, a rust_peer database without the fixture schema, and
# table_peer_dbadmin with DBADMIN_PEER_DATABASE_URL set to rust_peer.

database <<'SQL' >/dev/null
CREATE SCHEMA protocol_table_copy;
CREATE TABLE protocol_table_copy.entries (
    id integer PRIMARY KEY,
    label text,
    flags integer[],
    info jsonb,
    computed text GENERATED ALWAYS AS ('local:' || label) STORED
);
INSERT INTO protocol_table_copy.entries(id, label, flags, info) VALUES
    (10, 'from local', '[3:4]={4,NULL}', '{"nested":{"keep":true}}'),
    (30, 'stay local', '{3}', NULL);
SQL

database -d rust_peer <<'SQL' >/dev/null
CREATE SCHEMA protocol_table_copy;
CREATE TABLE protocol_table_copy.entries (
    id integer PRIMARY KEY,
    label text,
    flags integer[],
    info jsonb,
    computed text GENERATED ALWAYS AS ('peer:' || label) STORED
);
INSERT INTO protocol_table_copy.entries(id, label, flags, info) VALUES
    (20, 'l''oiseau', '[0:1]={1,NULL}', '{"nested":{"price":1.234567890123456789}}'),
    (40, 'from peer', '{2,3}', NULL);
CREATE FUNCTION protocol_table_copy.read_or_fail(value integer) RETURNS text LANGUAGE plpgsql
VOLATILE AS $$
BEGIN
    IF value = 102 THEN
        RAISE division_by_zero;
    END IF;
    RETURN 'streamed';
END
$$;
CREATE FUNCTION protocol_table_copy.try_write() RETURNS text LANGUAGE plpgsql VOLATILE AS $$
BEGIN
    UPDATE protocol_table_copy.entries SET label = 'unexpected' WHERE id = 20;
    RETURN 'unexpected';
END
$$;
SQL

copy_table() {
    local direction=$1
    shift
    table_peer_dbadmin "$direction" protocol_table_copy entries "$@"
}

table_copy_in=$(copy_table copy-from /dev/stdin <<'JSON'
{
  "query_parameters":{"label":"l'oiseau"},
  "custom_select":"SELECT id, label, flags, info, computed FROM entries WHERE label = (SELECT data->>'label' FROM parameters)",
  "order_by":[{"column":"id"}],
  "limit":1
}
JSON
)
test "$table_copy_in" = '{"inserted":1}'
test "$(database -c "SELECT label, flags::text, info->'nested'->>'price', computed
    FROM protocol_table_copy.entries WHERE id = 20")" = "l'oiseau|[0:1]={1,NULL}|1.234567890123456789|local:l'oiseau"

table_copy_out=$(copy_table copy-to - <<<'{"where":{"id":10}}')
test "$table_copy_out" = '{"inserted":1}'
test "$(database -d rust_peer -c "SELECT label, flags::text, info->'nested'->>'keep', computed
    FROM protocol_table_copy.entries WHERE id = 10")" = 'from local|[3:4]={4,NULL}|true|peer:from local'

database -c "ALTER TABLE protocol_table_copy.entries ADD COLUMN provenance text NOT NULL DEFAULT 'local default'" >/dev/null
test "$(copy_table copy-from - <<<'{"where":{"id":40}}')" = '{"inserted":1}'
test "$(database -c 'SELECT provenance, info IS NULL FROM protocol_table_copy.entries WHERE id = 40')" = 'local default|t'

if table_copy_failure=$(copy_table copy-from - 2>&1 <<<'{"where":{"id":20}}'); then
    echo 'DbAdmin unexpectedly merged into an existing destination row.' >&2
    exit 1
fi
[[ "$table_copy_failure" == *'row 1:'* && "$table_copy_failure" == *'SQLSTATE 23505'* ]]

if table_copy_failure=$(copy_table copy-from - 2>&1 <<'JSON'
{"custom_select":"SELECT id, try_write() AS label, flags, info, computed FROM entries WHERE id = 20"}
JSON
); then
    echo 'DbAdmin unexpectedly allowed table copy to write to its source.' >&2
    exit 1
fi
[[ "$table_copy_failure" == *'SQLSTATE 25006'* ]]
test "$(database -d rust_peer -c 'SELECT label FROM protocol_table_copy.entries WHERE id = 20')" = "l'oiseau"

database <<'SQL' >/dev/null
CREATE SEQUENCE protocol_table_copy.observed;
CREATE FUNCTION protocol_table_copy.observe_first_insert() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.id = 101 THEN
        PERFORM nextval('protocol_table_copy.observed');
    END IF;
    RETURN NEW;
END
$$;
CREATE TRIGGER observe_first_insert BEFORE INSERT ON protocol_table_copy.entries
FOR EACH ROW EXECUTE FUNCTION protocol_table_copy.observe_first_insert();
SQL
if table_copy_failure=$(copy_table copy-from - 2>&1 <<'JSON'
{"custom_select":"SELECT id, read_or_fail(id) AS label, NULL::int[] AS flags, NULL::jsonb AS info, NULL::text AS computed FROM generate_series(101, 102) AS id"}
JSON
); then
    echo 'DbAdmin unexpectedly committed a prefix after the source failed.' >&2
    exit 1
fi
[[ "$table_copy_failure" == *'SQLSTATE 22012'* && "$table_copy_failure" != *'"inserted"'* ]]
# PostgreSQL sequence increments survive a transaction rollback. The marker
# proves that the first INSERT ran before the source failed.
test "$(database -c 'SELECT is_called, last_value FROM protocol_table_copy.observed')" = 't|1'
test "$(database -c "SELECT string_agg(id::text, ',' ORDER BY id)
    FROM protocol_table_copy.entries")" = '10,20,30,40'
test "$(database -d rust_peer -c "SELECT string_agg(id::text, ',' ORDER BY id)
    FROM protocol_table_copy.entries")" = '10,20,40'

echo 'PostgreSQL table copy passed both directions, streamed appends, typed data, read-only source and destination rollback.'
