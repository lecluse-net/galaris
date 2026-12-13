#!/usr/bin/env bash

for transfer_database in local rust_peer; do
    table_transfer_connection=()
    if [[ "$transfer_database" == rust_peer ]]; then
        table_transfer_connection=(-d rust_peer)
    fi
    database "${table_transfer_connection[@]}" <<'SQL' >/dev/null
CREATE SCHEMA protocol_table_transfer_metadata;
SET search_path = protocol_table_transfer_metadata;
CREATE TABLE items (
    id bigint PRIMARY KEY,
    label text NOT NULL,
    status_id integer,
    source_id bigint,
    histo_createur_id bigint,
    histo_creation timestamptz,
    note text NOT NULL DEFAULT current_database(),
    computed text GENERATED ALWAYS AS (upper(label)) STORED
);
CREATE TABLE statuses (id integer PRIMARY KEY, code text);
INSERT INTO statuses VALUES (51, 'duplicate'), (52, 'duplicate');
SQL
done
database <<'SQL' >/dev/null
SET search_path = protocol_table_transfer_metadata;
CREATE SEQUENCE items_id_seq START WITH 31;
INSERT INTO items (id, label) VALUES (10, 'from-local');
INSERT INTO statuses VALUES (70, 'ready');
CREATE SEQUENCE built_in_id START WITH 90;
CREATE TABLE native_default (id bigint PRIMARY KEY DEFAULT nextval('built_in_id'), label text);
CREATE SEQUENCE native_default_id_seq START WITH 900;
SQL
database -d rust_peer <<'SQL' >/dev/null
SET search_path = protocol_table_transfer_metadata;
CREATE SEQUENCE items_id_seq START WITH 80;
INSERT INTO items (id, label) VALUES (20, 'from-peer'), (21, 'bad-source-row');
INSERT INTO statuses VALUES (71, 'ready');
CREATE FUNCTION try_write_to_source() RETURNS text LANGUAGE plpgsql VOLATILE AS $$
BEGIN
    UPDATE protocol_table_transfer_metadata.items SET label = 'unexpected' WHERE id = 20;
    RETURN 'unexpected';
END
$$;
SQL

table_transfer_metadata_admin() {
    local metadata=$1 transform=$2
    shift 2
    "${compose[@]}" exec -T -e "DBADMIN_PEER_DATABASE_URL=$peer_database_url" backend bash -ec '
        metadata=$1 transform=$2
        shift 2
        if [[ -n "$transform" ]]; then
            exec galaris-backend dbadmin table "$@" --metadata /dev/fd/3 --row-transform /dev/fd/4 \
                3< <(printf "%s" "$metadata") 4< <(printf "%s" "$transform")
        else
            exec galaris-backend dbadmin table "$@" --metadata /dev/fd/3 3< <(printf "%s" "$metadata")
        fi
    ' _ "$metadata" "$transform" "$@"
}

table_transfer_metadata=$(cat <<'JSON'
{
  "legacy_sequence":{},
  "audit":{"actor":6,"columns":{"updated_at":null,"updated_by":null}},
  "import":{"id":777},
  "transformers":{"status_id":"SELECT id FROM statuses WHERE code = input.value",
                  "id":"SELECT input.value::bigint + 100"}
}
JSON
)
table_transfer_transform=$(cat <<'JSON'
{
  "row_transform":"SELECT (input.row - ARRAY['id','source_id','histo_createur_id','histo_creation','note']) || jsonb_build_object('status_id', CASE input.row->>'label' WHEN 'bad-source-row' THEN 'duplicate' ELSE 'ready' END)"
}
JSON
)
table_transfer() {
    local transform=$1 operation=$2
    shift 2
    table_transfer_metadata_admin "$table_transfer_metadata" "$transform" \
        "$operation" protocol_table_transfer_metadata items "$@"
}

table_transfer_load_transform=$(cat <<'JSON'
{"row_transform":"SELECT input.row || jsonb_build_object('status_id', 'ready')"}
JSON
)
test "$(table_transfer "$table_transfer_load_transform" load - <<'NDJSON'
{"label":"loaded"}
{"id":11,"label":"explicit","source_id":8,"histo_createur_id":9,"histo_creation":null}
NDJSON
)" = '{"inserted":2}'
test "$(database -c 'SELECT id, label, status_id, source_id, histo_createur_id, histo_creation IS NULL,
        note = current_database(), computed FROM protocol_table_transfer_metadata.items WHERE id > 100 ORDER BY id')" = \
    $'111|explicit|70|8|9|t|t|EXPLICIT\n131|loaded|70|777|6|f|t|LOADED'

test "$(table_transfer "$table_transfer_transform" copy-from - <<<'{"where":{"id":20}}')" = '{"inserted":1}'
test "$(database -c 'SELECT id, status_id, source_id, histo_createur_id, histo_creation IS NOT NULL,
        note = current_database() FROM protocol_table_transfer_metadata.items WHERE label = $q$from-peer$q$')" = \
    '132|70|777|6|t|t'
test "$(table_transfer "$table_transfer_transform" copy-to - <<<'{"where":{"id":10}}')" = '{"inserted":1}'
test "$(database -d rust_peer -c 'SELECT id, status_id, source_id, histo_createur_id, histo_creation IS NOT NULL,
        note = current_database() FROM protocol_table_transfer_metadata.items WHERE label = $q$from-local$q$')" = \
    '180|71|777|6|t|t'

if transfer_failure=$(table_transfer '' load - 2>&1 <<'NDJSON'
{"label":"rollback-first","status_id":"ready"}
{"id":null,"label":"rollback-second","status_id":"duplicate"}
NDJSON
); then
    echo 'DbAdmin unexpectedly accepted a multi-row write transformer in a table load.' >&2
    exit 1
fi
[[ "$transfer_failure" == *'line 2:'* && "$transfer_failure" == *'SQLSTATE 21000'* && "$transfer_failure" != *'rollback-second'* ]]
test "$(database -c 'SELECT count(*) FROM protocol_table_transfer_metadata.items')" = 4
test "$(database -c 'SELECT last_value FROM protocol_table_transfer_metadata.items_id_seq')" = 34

if transfer_failure=$(table_transfer "$table_transfer_transform" copy-from - 2>&1 <<<'{"condition":{"op":"in","column":"id","values":[20,21]},"order_by":[{"column":"id"}]}'); then
    echo 'DbAdmin unexpectedly accepted a multi-row write transformer in a table copy.' >&2
    exit 1
fi
[[ "$transfer_failure" == *'row 2:'* && "$transfer_failure" == *'SQLSTATE 21000'* ]]
test "$(database -c 'SELECT count(*) FROM protocol_table_transfer_metadata.items')" = 4
test "$(database -c 'SELECT last_value FROM protocol_table_transfer_metadata.items_id_seq')" = 36

if transfer_failure=$(table_transfer '{"row_transform":"SELECT to_jsonb(try_write_to_source())"}' copy-from - 2>&1 <<<'{"where":{"id":20}}'); then
    echo 'DbAdmin unexpectedly allowed table copy with metadata to write to its source.' >&2
    exit 1
fi
[[ "$transfer_failure" == *'SQLSTATE 25006'* ]]
test "$(database -d rust_peer -c 'SELECT label FROM protocol_table_transfer_metadata.items WHERE id = 20')" = from-peer

test "$(table_transfer_metadata_admin '{"legacy_sequence":{}}' '' load protocol_table_transfer_metadata native_default - <<<'{"label":"native"}')" = '{"inserted":1}'
test "$(database -c 'SELECT id FROM protocol_table_transfer_metadata.native_default')" = 90
test "$(database -c 'SELECT last_value, is_called FROM protocol_table_transfer_metadata.native_default_id_seq')" = '900|f'
if transfer_failure=$(dbadmin table load protocol_table_transfer_metadata items - --metadata - 2>&1 <<<'{}'); then
    echo 'DbAdmin unexpectedly accepted two standard inputs for a table load.' >&2
    exit 1
fi
[[ "$transfer_failure" == *'Only one table input can read standard input'* ]]

echo 'PostgreSQL table load and both copy directions applied destination write metadata and rolled back failed transfers.'
