database <<'SQL' >/dev/null
CREATE SCHEMA protocol_bddadmin_projection;
CREATE TYPE protocol_bddadmin_projection.padded AS ENUM ('  value  ');
CREATE TABLE protocol_bddadmin_projection.items (
    code text PRIMARY KEY,
    external_code text NOT NULL,
    tenant text,
    label varchar(60) NOT NULL,
    note text,
    ignored text DEFAULT 'target default',
    payload jsonb,
    json_text jsonb,
    native_enum protocol_bddadmin_projection.padded,
    bounded smallint[],
    precise_time timestamptz,
    histo_creation timestamptz DEFAULT '2025-01-01 UTC',
    histo_createur_id bigint,
    histo_modification timestamptz,
    histo_modificateur_id bigint,
    histo_destruction timestamptz,
    histo_destructeur_id bigint
);
INSERT INTO protocol_bddadmin_projection.items
    (code,external_code,tenant,label,ignored,payload,json_text,native_enum,bounded,precise_time,
     histo_createur_id,histo_destruction)
VALUES
    ('  active A  ','  handle A  ',NULL,chr(11) || E'\t first \r\n','omit me',
     '{"nested":{"none":null,"list":[null,"  item  "]}}','"  JSON padded  "',
     '  value  ','[0:2]={2,3,5}','2025-02-03 04:05:06.123456+05:30',21,NULL),
    ('active B','  handle B  ',NULL,E'\t   \n','omit me',
     NULL,NULL,NULL,NULL,NULL,21,NULL),
    ('archived','handle archive',NULL,'Past','omit me',
     NULL,NULL,NULL,NULL,NULL,21,'2025-03-01 UTC'),
    ('outside','handle outside','other tenant','Outside','omit me',
     NULL,NULL,NULL,NULL,NULL,21,NULL);
CREATE TABLE protocol_bddadmin_projection.partial_history (
    code text PRIMARY KEY,
    label text,
    histo_destruction timestamptz
);
INSERT INTO protocol_bddadmin_projection.partial_history
VALUES ('partial','  still active  ','2025-03-01 UTC');
SQL

projection_default=$(dbadmin dataset export protocol_bddadmin_projection items code)
[[ "$projection_default" == *'"archived"'* &&
   "$projection_default" == *'"histo_creation"'* &&
   "$projection_default" == *'"note": null'* &&
   "$projection_default" == *'\t first \r\n'* ]]

projection_options='{"bddadmin_projection":true,"id_column":"external_code","filter":{"tenant":null},"omit_columns":["ignored"]}'
projection_export=$(dbadmin dataset export protocol_bddadmin_projection items code --options - <<<"$projection_options")
[[ "$projection_export" == *'"code": "  active A  "'* &&
   "$projection_export" == *'"external_code": "  handle A  "'* &&
   "$projection_export" == *'"label": "first"'* &&
   "$projection_export" == *'"label": ""'* &&
   "$projection_export" != *'"note"'* &&
   "$projection_export" != *'"ignored"'* &&
   "$projection_export" != *'"histo_'* &&
   "$projection_export" != *'"archived"'* &&
   "$projection_export" != *'"outside"'* ]]

projection_make="{\"tables\":[
  {\"schema\":\"protocol_bddadmin_projection\",\"table\":\"items\",\"options\":$projection_options},
  {\"schema\":\"protocol_bddadmin_projection\",\"table\":\"partial_history\",\"options\":{\"bddadmin_projection\":true}}
]}"
projection_source=$(dbadmin dataset make - <<<"$projection_make")
test "$(database --set=made="$projection_source" --set=exported="$projection_export" <<'SQL'
WITH datasets AS (
    SELECT :'made'::jsonb -> 'protocol_bddadmin_projection' AS made, :'exported'::jsonb AS exported
)
SELECT made -> 'items' = exported -> 'rows'
    AND jsonb_array_length(made -> 'items') = 2
    AND made #>> '{partial_history,0,code}' = 'partial'
    AND made #>> '{partial_history,0,label}' = 'still active'
    AND made #>> '{partial_history,0,histo_destruction}' IS NOT NULL
FROM datasets;
SQL
)" = t

database <<'SQL' >/dev/null
TRUNCATE protocol_bddadmin_projection.items;
INSERT INTO protocol_bddadmin_projection.items
    (code,external_code,label,note,ignored,histo_createur_id)
VALUES ('  active A  ','  handle A  ','Old label','Keep note','Keep ignored',99);
SQL

projection_import="{\"sources\":[{\"kind\":\"inline\",\"tables\":$projection_source}],
  \"tables\":[{\"dataset\":{\"schema\":\"protocol_bddadmin_projection\",\"table\":\"items\",
    \"key\":[\"code\"],\"id_column\":\"external_code\",\"filter\":{\"tenant\":null}}}]}"
projection_run=$(dbadmin dataset run update - <<<"$projection_import")
[[ "$projection_run" == *'"insert":1,"update":1'* ]]
test "$(database <<'SQL'
SELECT count(*) = 2
    AND count(*) FILTER (WHERE code = '  active A  ' AND external_code = '  handle A  '
        AND tenant IS NULL AND label = 'first' AND note = 'Keep note'
        AND ignored = 'Keep ignored' AND histo_createur_id = 99
        AND payload = '{"nested":{"none":null,"list":[null,"  item  "]}}'::jsonb
        AND json_text = '"  JSON padded  "'::jsonb AND native_enum = '  value  '
        AND bounded = '[0:2]={2,3,5}'::smallint[]
        AND precise_time = '2025-02-03 04:05:06.123456+05:30'::timestamptz) = 1
    AND count(*) FILTER (WHERE code = 'active B' AND external_code = '  handle B  '
        AND tenant IS NULL AND label = '' AND ignored = 'target default'
        AND histo_createur_id IS NULL) = 1
FROM protocol_bddadmin_projection.items;
SQL
)" = t
projection_replay=$(dbadmin dataset run update - <<<"$projection_import")
[[ "$projection_replay" == *'"insert":0,"update":0,"delete":0,"archive":0,"restore":0'* ]]

database <<'SQL' >/dev/null
CREATE DOMAIN protocol_bddadmin_projection.required_text AS text NOT NULL;
CREATE TABLE protocol_bddadmin_projection.transformed (
    code text PRIMARY KEY,
    external_code text NOT NULL DEFAULT 'external code',
    required_label text NOT NULL,
    required_rank integer NOT NULL DEFAULT 4,
    required_decimal numeric(7,2) NOT NULL DEFAULT 1.00,
    required_enabled boolean NOT NULL DEFAULT false,
    required_domain protocol_bddadmin_projection.required_text DEFAULT 'domain default',
    note text DEFAULT 'target note',
    payload jsonb NOT NULL DEFAULT '{"ok":true}',
    ignored text NOT NULL DEFAULT 'target ignored',
    generated int GENERATED ALWAYS AS (required_rank + 1) STORED
);
INSERT INTO protocol_bddadmin_projection.transformed
    (code, required_label, required_rank, required_enabled, required_domain, note)
VALUES
    ('reject-null','to-null',4,false,'ok','set-null'),
    ('reject-empty','to-empty',4,false,'ok','set-null'),
    ('reject-text-zero','to-zero',4,false,'ok','set-null'),
    ('reject-number-zero','valid',13,false,'ok','set-null'),
    ('reject-false','valid',4,true,'ok','set-null'),
    ('reject-domain-null','valid',4,false,'fail-domain','set-null'),
    ('keep-spaces','to-spaces',4,false,'ok','set-null'),
    ('keep-empty-input','',0,false,'ok','set-zero'),
    ('keep-zero-input','0',0,false,'ok',NULL);
UPDATE protocol_bddadmin_projection.transformed SET payload = '"0"'::jsonb WHERE code = 'keep-zero-input';
SQL

projection_transforms=$(cat <<'JSON'
{
  "id_column": "external_code",
  "omit_columns": ["ignored"],
  "transformers": {
    "required_label": "SELECT CASE $1::text WHEN 'to-null' THEN NULL WHEN 'to-empty' THEN '' WHEN 'to-zero' THEN '0' WHEN 'to-spaces' THEN '   ' ELSE upper($1::text) END",
    "required_rank": "SELECT CASE $1::integer WHEN 13 THEN 0 ELSE ($1::integer + 1) END",
    "required_decimal": "SELECT $1::numeric * 0",
    "required_enabled": "SELECT NOT $1::boolean",
    "required_domain": "SELECT CASE WHEN $1::text = 'fail-domain' THEN NULL ELSE $1::text END",
    "note": "SELECT CASE WHEN $1::text = 'set-null' THEN NULL ELSE '0' END",
    "payload": "SELECT CASE WHEN $1::jsonb = '{\"ok\":true}'::jsonb THEN '[]'::jsonb WHEN $1::jsonb = '\"0\"'::jsonb THEN jsonb_build_array($1::jsonb) END",
    "ignored": "SELECT ($1::text || ' must not be evaluated')::int",
    "generated": "SELECT ($1::text || ' must not be evaluated')::int"
  },
  "row_transform": "SELECT CASE WHEN input.row ->> 'code' LIKE 'reject-%' THEN input.row || '{\"required_label\":\"rescued\"}'::jsonb ELSE input.row END"
}
JSON
)
projection_original_transforms=$(dbadmin dataset export protocol_bddadmin_projection transformed code --options - <<<"$projection_transforms")
test "$(database --set=exported="$projection_original_transforms" <<'SQL'
WITH dataset AS (SELECT :'exported'::jsonb -> 'rows' AS rows)
SELECT jsonb_array_length(rows) = 9 AND EXISTS (
    SELECT FROM jsonb_array_elements(rows) AS r
    WHERE r @> '{"code":"keep-empty-input","required_rank":1,"required_enabled":true}'
)
FROM dataset;
SQL
)" = t

projection_legacy_transforms="{\"bddadmin_projection\":true,${projection_transforms#\{}"
projection_transformed_make="{\"tables\":[{\"schema\":\"protocol_bddadmin_projection\",
  \"table\":\"transformed\",\"options\":$projection_legacy_transforms}]}"
projection_transformed_source=$(dbadmin dataset make - <<<"$projection_transformed_make")
test "$(database --set=made="$projection_transformed_source" <<'SQL'
WITH dataset AS (
    SELECT :'made'::jsonb #> '{protocol_bddadmin_projection,transformed}' AS rows
)
SELECT jsonb_array_length(rows) = 3
    AND rows @> '[{"code":"keep-spaces","required_label":"","required_rank":5,"required_enabled":false,"payload":[]},
                  {"code":"keep-empty-input","required_label":"","required_rank":0,"note":"0"},
                  {"code":"keep-zero-input","required_label":"0","required_rank":0,"payload":["0"]}]'
    AND NOT EXISTS (SELECT FROM jsonb_array_elements(rows) AS r WHERE r ?| ARRAY['ignored','generated'])
    AND NOT EXISTS (
        SELECT FROM jsonb_array_elements(rows) AS r WHERE r ->> 'code' = 'keep-spaces' AND r ? 'note'
    )
FROM dataset;
SQL
)" = t

for identity_column in code external_code; do
    identity_options="{\"bddadmin_projection\":true,\"id_column\":\"external_code\",
        \"transformers\":{\"$identity_column\":\"SELECT NULLIF(\$1::text,\$1::text)\"}}"
    if identity_error=$(dbadmin dataset export protocol_bddadmin_projection transformed code \
            --options - 2>&1 <<<"$identity_options"); then
        echo 'DbAdmin unexpectedly accepted a scalar transformer on a projected identity.' >&2
        exit 1
    fi
    [[ "$identity_error" == *"comparison column $identity_column"* ]]
done

database -c 'TRUNCATE protocol_bddadmin_projection.transformed' >/dev/null
projection_transformed_import="{\"sources\":[{\"kind\":\"inline\",\"tables\":$projection_transformed_source}],
  \"tables\":[{\"dataset\":{\"schema\":\"protocol_bddadmin_projection\",\"table\":\"transformed\",
    \"id_column\":\"external_code\"}}]}"
[[ "$(dbadmin dataset run update - <<<"$projection_transformed_import")" == *'"insert":3,"update":0'* ]]
[[ "$(dbadmin dataset run update - <<<"$projection_transformed_import")" == *'"insert":0,"update":0'* ]]
test "$(database <<'SQL'
SELECT count(*) = 3 AND bool_and(NOT required_enabled AND required_domain = 'ok'
    AND required_decimal = 0.00 AND ignored = 'target ignored' AND generated = required_rank + 1)
    AND count(*) FILTER (WHERE code = 'keep-spaces' AND note = 'target note'
        AND required_rank = 5 AND required_label = '' AND payload = '[]'::jsonb) = 1
    AND count(*) FILTER (WHERE code = 'keep-empty-input' AND note = '0'
        AND required_rank = 0 AND required_label = '' AND payload = '[]'::jsonb) = 1
    AND count(*) FILTER (WHERE code = 'keep-zero-input' AND note = 'target note'
        AND required_rank = 0 AND required_label = '0' AND payload = '["0"]'::jsonb) = 1
FROM protocol_bddadmin_projection.transformed;
SQL
)" = t
database -c 'DROP SCHEMA protocol_bddadmin_projection CASCADE' >/dev/null
echo 'PostgreSQL BddAdmin dataset projection passed filtered and default export, transformer rejection, make, merge and idempotent replay.'
