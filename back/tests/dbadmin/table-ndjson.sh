#!/usr/bin/env bash

database <<'SQL' >/dev/null
CREATE SCHEMA protocol_table_ndjson;
CREATE TABLE protocol_table_ndjson.entries (
    id integer PRIMARY KEY,
    label text,
    flags integer[],
    info jsonb
);
INSERT INTO protocol_table_ndjson.entries VALUES
    (1, E'first\nline', '[0:1]={1,NULL}', '{"z":{"b":2,"a":1},"a":null}'),
    (2, 'l''oiseau', '{2,3}', NULL),
    (3, 'outside', NULL, NULL);
CREATE TABLE protocol_table_ndjson.empty (LIKE protocol_table_ndjson.entries);
CREATE FUNCTION protocol_table_ndjson.read_or_fail(value integer) RETURNS text LANGUAGE plpgsql
VOLATILE AS $$
BEGIN
    IF value = 2 THEN
        RAISE division_by_zero;
    END IF;
    RETURN 'ready';
END
$$;
CREATE FUNCTION protocol_table_ndjson.write_row() RETURNS text LANGUAGE plpgsql VOLATILE AS $$
BEGIN
    UPDATE protocol_table_ndjson.entries SET label = 'unexpected' WHERE id = 1;
    RETURN 'unexpected';
END
$$;
CREATE FUNCTION protocol_table_ndjson.read_in_order(value integer) RETURNS text LANGUAGE plpgsql
VOLATILE AS $$
BEGIN
    IF value = 3 THEN
        PERFORM pg_advisory_xact_lock(1105662964);
    END IF;
    RETURN CASE WHEN value = 2 THEN repeat('x', 32768) ELSE 'ready' END;
END
$$;
SQL

ndjson_select() {
    dbadmin table select protocol_table_ndjson entries "$@"
}

ndjson_first='{"flags":"[0:1]={1,NULL}","id":1,"info":{"a":null,"z":{"a":1,"b":2}},"label":"first\nline"}'
ndjson_second='{"flags":[2,3],"id":2,"info":null,"label":"l'\''oiseau"}'
ndjson_options='{"where":{"id":2},"order_by":[{"column":"id"}],"limit":1}'
test "$(ndjson_select - --ndjson <<<"$ndjson_options")" = "$ndjson_second"
test "$(ndjson_select /dev/stdin --ndjson <<<"$ndjson_options")" = "$ndjson_second"
ndjson_options='{"condition":{"op":"compare","column":"id","operator":"lt","value":3},"order_by":[{"column":"id"}],"limit":2}'
test "$(ndjson_select - --ndjson <<<"$ndjson_options")" = "$ndjson_first"$'\n'"$ndjson_second"
test "$(ndjson_select - <<<"$ndjson_options")" = "[$ndjson_first,$ndjson_second]"
test "$(ndjson_select - --ndjson <<<'{"order_by":[{"column":"id"}],"limit":1,"offset":1}')" = "$ndjson_second"
test -z "$(dbadmin table select protocol_table_ndjson empty --ndjson)"

ndjson_custom=$(ndjson_select - --ndjson <<'JSON'
{
  "query_parameters":{"label":"l'oiseau"},
  "custom_select":"SELECT id::text, label, flags, info, 1 AS ignored FROM entries WHERE label = (SELECT data->>'label' FROM parameters)"
}
JSON
)
test "$ndjson_custom" = "$ndjson_second"

ndjson_failure=$({
    if ndjson_output=$(ndjson_select - --ndjson <<'JSON'
{"custom_select":"SELECT id, read_or_fail(id) AS label, NULL::int[] AS flags, NULL::jsonb AS info FROM generate_series(1, 2) AS id"}
JSON
    ); then
        echo 'DbAdmin unexpectedly returned success after a late PostgreSQL error.' >&2
        exit 1
    fi
    printf 'stdout=%s\n' "$ndjson_output"
} 2>&1)
[[ "$ndjson_failure" == *'SQLSTATE 22012'* ]]
test "${ndjson_failure##*$'\n'}" = 'stdout={"flags":null,"id":1,"info":null,"label":"ready"}'

if ndjson_error=$(ndjson_select - --ndjson 2>&1 <<'JSON'
{"custom_select":"SELECT id, write_row() AS label, flags, info FROM entries WHERE id = 1"}
JSON
); then
    echo 'DbAdmin unexpectedly allowed an NDJSON query to modify the source table.' >&2
    exit 1
fi
[[ "$ndjson_error" == *'SQLSTATE 25006'* && "$ndjson_error" != *'"label":'* ]]
test "$(database -c "SELECT label = E'first\\nline' FROM protocol_table_ndjson.entries WHERE id = 1")" = t

# Three rows reach the server executor in order. The middle row fills
# PostgreSQL's network buffer before the final row waits for the test lock.
coproc TABLE_NDJSON_GATE { database; }
ndjson_gate_input=${TABLE_NDJSON_GATE[1]}
ndjson_gate_output=${TABLE_NDJSON_GATE[0]}
ndjson_gate_pid=$TABLE_NDJSON_GATE_PID
printf '%s\n' "SELECT 'held' FROM pg_advisory_lock(1105662964);" >&"$ndjson_gate_input"
IFS= read -r -t 10 ndjson_gate_ready <&"$ndjson_gate_output"
test "$ndjson_gate_ready" = held
exec {ndjson_stream}< <(ndjson_select - --ndjson <<'JSON'
{"custom_select":"SELECT id, read_in_order(id) AS label, NULL::int[] AS flags, NULL::jsonb AS info FROM generate_series(1, 3) AS id"}
JSON
)
ndjson_stream_pid=$!
IFS= read -r -t 10 ndjson_stream_first <&"$ndjson_stream"
test "$ndjson_stream_first" = '{"flags":null,"id":1,"info":null,"label":"ready"}'
printf '%s\n' 'SELECT pg_advisory_unlock(1105662964);' '\q' >&"$ndjson_gate_input"
wait "$ndjson_gate_pid"
mapfile -t ndjson_stream_rest <&"$ndjson_stream"
wait "$ndjson_stream_pid"
exec {ndjson_stream}<&-
test "${#ndjson_stream_rest[@]}" = 2
[[ "${ndjson_stream_rest[0]}" == '{"flags":null,"id":2,"info":null,"label":"xxxx'* ]]
test "${ndjson_stream_rest[1]}" = '{"flags":null,"id":3,"info":null,"label":"ready"}'

echo 'PostgreSQL table NDJSON passed filters, types, read-only execution and partial output before completion and failure.'
