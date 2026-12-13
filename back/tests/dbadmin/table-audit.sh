database <<'SQL' >/dev/null
CREATE SCHEMA protocol_table_audit;
CREATE TABLE protocol_table_audit.items (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    name text,
    histo_creation timestamptz DEFAULT '2000-01-01 UTC',
    histo_createur_id bigint DEFAULT 7,
    histo_modification timestamptz DEFAULT '2001-01-01 UTC',
    histo_modificateur_id bigint DEFAULT 8,
    source_id bigint DEFAULT 9,
    source_code text DEFAULT 'native'
);
CREATE TABLE protocol_table_audit.modern (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    creation timestamptz NOT NULL DEFAULT '1999-01-01 UTC',
    author uuid,
    imported_from int DEFAULT 33
);
SQL

table_audit_metadata() {
    "${compose[@]}" exec -T backend bash -ec '
        exec galaris-backend dbadmin table "$1" protocol_table_audit "$2" - --metadata /dev/fd/3 3< <(printf "%s" "$3")
    ' _ "$1" "$2" "$3"
}

dbadmin table insert protocol_table_audit items - <<<'{"name":"defaults"}' >/dev/null
test "$(database -c "SELECT extract(year FROM histo_creation),histo_createur_id,
    extract(year FROM histo_modification),histo_modificateur_id,source_id,source_code
    FROM protocol_table_audit.items WHERE name='defaults'")" = '2000|7|2001|8|9|native'

table_audit_metadata insert items '{"audit":{"actor":17},"import":{"id":42}}' <<'JSON' >/dev/null
{"name":"mixed","histo_creation":"1990-01-01T00:00:00+00:00","histo_createur_id":null,"source_id":null}
JSON
test "$(database -c "SELECT extract(year FROM histo_creation),histo_createur_id IS NULL,
    histo_modification > '2001-01-01 UTC',histo_modificateur_id,source_id,source_code
    FROM protocol_table_audit.items WHERE name='mixed'")" = '1990|t|t|17|42|native'

table_audit_metadata insert items '{"audit":{"actor":19},"import":{"id":43}}' <<'JSON' >/dev/null
{"name":"both-stamps","source_id":51}
JSON
test "$(database -c "SELECT histo_creation=histo_modification,histo_createur_id,histo_modificateur_id,source_id
    FROM protocol_table_audit.items WHERE name='both-stamps'")" = 't|19|19|51'

table_audit_metadata update items '{"audit":{"actor":23},"import":{"id":99}}' <<'JSON' >/dev/null
{"where":{"name":"mixed"},"values":{"histo_modification":"1995-01-01T12:00:00+00:00","histo_modificateur_id":null,"name":"updated"}}
JSON
test "$(database -c "SELECT extract(year FROM histo_creation),histo_createur_id IS NULL,
    extract(year FROM histo_modification),histo_modificateur_id IS NULL,source_id
    FROM protocol_table_audit.items WHERE name='updated'")" = '1990|t|1995|t|42'

table_audit_metadata update items '{"audit":{"actor":24},"import":{"id":77}}' <<'JSON' >/dev/null
{"where":{"name":"updated"},"values":{}}
JSON
test "$(database -c "SELECT extract(year FROM histo_creation),histo_createur_id IS NULL,
    histo_modification > '2001-01-01 UTC',histo_modificateur_id,source_id
    FROM protocol_table_audit.items WHERE name='updated'")" = '1990|t|t|24|42'

table_audit_custom='{
  "audit":{"actor":"09258f49-87f2-4cca-9e22-68c609e5af67","columns":{
    "created_at":null,"created_by":"author","updated_at":null,"updated_by":null
  }},
  "import":{"id":0,"column":"imported_from"}
}'
table_audit_metadata insert modern "$table_audit_custom" <<<'{}' >/dev/null
table_audit_modern=$(database -c 'SELECT extract(year FROM creation),author,imported_from FROM protocol_table_audit.modern')
test "$table_audit_modern" = '1999|09258f49-87f2-4cca-9e22-68c609e5af67|33'

table_audit_duplicate='{"audit":{"actor":17,"columns":{"created_at":"histo_modification"}}}'
if table_audit_failure=$(table_audit_metadata insert items "$table_audit_duplicate" <<<'{"name":"no-write"}' 2>&1); then
    echo 'DbAdmin unexpectedly accepted duplicate audit column attribution.' >&2
    exit 1
fi
[[ "$table_audit_failure" == *'assigns PostgreSQL column histo_modification more than once'* ]]
test "$(database -c "SELECT count(*) FROM protocol_table_audit.items WHERE name='no-write'")" = 0
echo 'PostgreSQL table audit and import attribution passed defaults, explicit values and nulls, shared time, update-only stamps, UUID actors and rollback.'

database <<'SQL' >/dev/null
CREATE TABLE protocol_table_audit.identities (reference integer PRIMARY KEY, code text NOT NULL);
INSERT INTO protocol_table_audit.identities VALUES (11, 'legacy key'), (42, 'quoted '' key');
CREATE TABLE protocol_table_audit.transformed (
    id integer PRIMARY KEY,
    reference integer NOT NULL REFERENCES protocol_table_audit.identities,
    "Public name" text NOT NULL DEFAULT 'default name',
    flags integer[],
    source_id integer DEFAULT 9,
    CHECK (id <> 2 OR "Public name" <> 'rejected')
);
CREATE TABLE protocol_table_audit.write_events (id integer);
CREATE FUNCTION protocol_table_audit.record_write(value text, item_id integer)
RETURNS text LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO protocol_table_audit.write_events VALUES (item_id);
    RETURN value;
END
$$;
SQL

table_audit_lookup=$(cat <<'JSON'
{
  "import": {"id": 42},
  "transformers": {
    "reference": "SELECT reference FROM identities WHERE code = input.value",
    "Public name": "SELECT coalesce(input.value, 'unnamed')",
    "flags": "SELECT input.value::integer[]",
    "source_id": "SELECT input.value::integer + 100"
  }
}
JSON
)
table_audit_metadata insert transformed "$table_audit_lookup" <<'JSON' >/dev/null
{"id":1,"reference":"legacy key","flags":"[3:5]={1,NULL,7}"}
JSON
table_audit_metadata insert transformed "$table_audit_lookup" <<'JSON' >/dev/null
{"id":2,"reference":"quoted ' key","Public name":null}
JSON
table_audit_metadata update transformed "$table_audit_lookup" <<'JSON' >/dev/null
{"where":{"id":1},"values":{"reference":"quoted ' key"}}
JSON
test "$(database -c 'SELECT id,reference,"Public name",flags,source_id FROM protocol_table_audit.transformed ORDER BY id')" = \
    $'1|42|default name|[3:5]={1,NULL,7}|142\n2|42|unnamed||142'

table_audit_write='{"transformers":{"Public name":"SELECT record_write(input.value, target.id)"}}'
test "$(table_audit_metadata update transformed "$table_audit_write" <<<'{"where":{"id":99},"values":{"Public name":"ignored"}}')" = '[]'
test "$(database -c 'SELECT count(*) FROM protocol_table_audit.write_events')" = 0

if table_audit_failure=$(table_audit_metadata update transformed "$table_audit_write" <<<'{"where":{},"values":{"Public name":"rejected"}}' 2>&1); then
    echo 'DbAdmin unexpectedly committed a transformed update that violated a constraint.' >&2
    exit 1
fi
[[ "$table_audit_failure" == *'SQLSTATE 23514'* ]]
test "$(database -c 'SELECT count(*) FROM protocol_table_audit.write_events')" = 0
test "$(database -c "SELECT string_agg(\"Public name\", ',' ORDER BY id) FROM protocol_table_audit.transformed")" = 'default name,unnamed'

if table_audit_failure=$(table_audit_metadata insert transformed '{"transformers":{"reference":"SELECT reference FROM identities"}}' <<<'{"id":3,"reference":"legacy key"}' 2>&1); then
    echo 'DbAdmin unexpectedly accepted a transformer with multiple results.' >&2
    exit 1
fi
[[ "$table_audit_failure" == *'SQLSTATE 21000'* ]]
test "$(database -c 'SELECT count(*) FROM protocol_table_audit.transformed')" = 2
echo 'PostgreSQL direct writes passed typed transformations, omitted and null inputs, and transactional rollback.'
