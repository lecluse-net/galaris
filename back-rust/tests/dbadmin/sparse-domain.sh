#!/usr/bin/env bash

database <<'SQL' >/dev/null
CREATE SCHEMA protocol_sparse_dataset;
SET search_path = protocol_sparse_dataset;
CREATE COLLATION key_ci (provider = icu, locale = 'und-u-ks-level2', deterministic = false);
CREATE DOMAIN required_text AS text NOT NULL;
CREATE DOMAIN required_flags AS integer[] NOT NULL;
CREATE TABLE entries (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    code text COLLATE key_ci NOT NULL,
    key_flags required_flags,
    scope integer,
    status required_text DEFAULT 'pending',
    notes text DEFAULT 'memo',
    fallback required_flags DEFAULT '[4:5]={3,NULL}'
);
INSERT INTO entries(code, key_flags, scope, status, notes) VALUES
    ('Origin', '[0:1]={1,2}', NULL, 'old', 'old note'),
    ('preserved', '{1,2}', 1, 'other scope', 'untouched');
SQL

sparse_domain_dataset=$(cat <<'JSON'
{
  "schema":"protocol_sparse_dataset",
  "table":"entries",
  "key":["code","key_flags"],
  "filter":{"scope":null},
  "return_insert_data":true,
  "removal":"delete",
  "rows":[
    {"code":"origin","key_flags":"[0:1]={1,2}","scope":null,"notes":null},
    {"code":"fresh","key_flags":"[3:4]={4,5}","scope":null}
  ]
}
JSON
)
sparse_domain_preview=$(dbadmin dataset diff - <<<"$sparse_domain_dataset")
[[ "$sparse_domain_preview" == *'"insert":1,"update":1,"delete":0'* ]]
sparse_domain_applied=$(dbadmin dataset apply - <<<"$sparse_domain_dataset")
[[ "$sparse_domain_applied" == *'"insert":1,"update":1,"delete":0'* &&
   "$sparse_domain_applied" == *'"insert_data":[{"code":"fresh","id":3,"key_flags":"[3:4]={4,5}"}]'* ]]
sparse_domain_stored=$(database -c "SELECT id, code, key_flags::text, status, coalesce(notes, 'NULL'), fallback::text
    FROM protocol_sparse_dataset.entries ORDER BY id" </dev/null)
test "$sparse_domain_stored" = $'1|Origin|[0:1]={1,2}|old|NULL|[4:5]={3,NULL}\n2|preserved|{1,2}|other scope|untouched|[4:5]={3,NULL}\n3|fresh|[3:4]={4,5}|pending|memo|[4:5]={3,NULL}'
[[ "$(dbadmin dataset diff - <<<"$sparse_domain_dataset")" == *'"insert":0,"update":0,"delete":0'* ]]

sparse_domain_export=$(dbadmin dataset export protocol_sparse_dataset entries code key_flags --options - \
    <<<'{"filter":{"scope":null},"omit_columns":["status"]}')
[[ "$sparse_domain_export" == *'[0:1]={1,2}'* && "$sparse_domain_export" == *'[4:5]={3,NULL}'* &&
   "$sparse_domain_export" == *'"notes": null'* && "$sparse_domain_export" != *'"preserved"'* &&
   "$sparse_domain_export" != *'"status"'* ]]
[[ "$(dbadmin dataset export protocol_sparse_dataset entries code key_flags --options - \
    <<<'{"filter":{"status":null}}')" == *'"rows": []'* ]]

if sparse_domain_error=$(dbadmin dataset diff - 2>&1 <<'JSON'
{"schema":"protocol_sparse_dataset","table":"entries","key":["code","key_flags"],
 "rows":[{"code":"Case","key_flags":"[0:1]={1,2}"},{"code":"case","key_flags":"[0:1]={1,2}"}]}
JSON
); then
    echo 'DbAdmin unexpectedly accepted duplicate keys under a nondeterministic collation.' >&2
    exit 1
fi
[[ "$sparse_domain_error" == *'Duplicate source key in dataset'* ]]

if sparse_domain_error=$(dbadmin dataset apply - 2>&1 <<'JSON'
{"schema":"protocol_sparse_dataset","table":"entries","key":["code","key_flags"],
 "rows":[{"code":"Origin","key_flags":"[0:1]={1,2}","notes":"should stay null"},
         {"code":"fresh","key_flags":"[3:4]={4,5}","status":null}]}
JSON
); then
    echo 'DbAdmin unexpectedly accepted an explicit null for a NOT NULL domain.' >&2
    exit 1
fi
[[ "$sparse_domain_error" == *'SQLSTATE 23502'* ]]
test "$(database -c 'SELECT status, notes IS NULL FROM protocol_sparse_dataset.entries WHERE id = 1' </dev/null)" = 'old|t'

sparse_domain_removed=$(dbadmin dataset apply - <<'JSON'
{"schema":"protocol_sparse_dataset","table":"entries","key":["code","key_flags"],"filter":{"scope":null},"removal":"delete",
 "rows":[{"code":"origin","key_flags":"[0:1]={1,2}","scope":null}]}
JSON
)
[[ "$sparse_domain_removed" == *'"insert":0,"update":0,"delete":1'* ]]
test "$(database -c "SELECT string_agg(code, ',' ORDER BY id) FROM protocol_sparse_dataset.entries" </dev/null)" = 'Origin,preserved'
echo 'PostgreSQL sparse dataset merge and export passed for domain defaults, explicit nulls, collation, array bounds and rollback.'

sparse_domain_archive=$(dbadmin backup save protocol_sparse_dataset --transforms - <<'JSON'
{"protocol_sparse_dataset":{"entries":"SELECT input.row - 'status' - 'fallback'"}}
JSON
)
sparse_domain_invalid_archive=$(dbadmin backup save protocol_sparse_dataset --transforms - <<'JSON'
{"protocol_sparse_dataset":{"entries":"SELECT input.row || jsonb_build_object('status', NULL::text)"}}
JSON
)
database -c 'DROP SCHEMA protocol_sparse_dataset CASCADE' </dev/null >/dev/null
if sparse_domain_error=$(dbadmin backup restore - <<<"$sparse_domain_invalid_archive" 2>&1); then
    echo 'DbAdmin unexpectedly restored an explicit null for a NOT NULL domain.' >&2
    exit 1
fi
[[ "$sparse_domain_error" == *'SQLSTATE 23502'* ]]
test "$(database -c "SELECT to_regnamespace('protocol_sparse_dataset') IS NULL" </dev/null)" = 't'
[[ "$(dbadmin backup restore - <<<"$sparse_domain_archive")" == *'"verdict":"restored"'* ]]
sparse_domain_restored=$(database -c "SELECT id, code, key_flags::text, status, coalesce(notes, 'NULL'), fallback::text
    FROM protocol_sparse_dataset.entries ORDER BY id" </dev/null)
test "$sparse_domain_restored" = $'1|Origin|[0:1]={1,2}|pending|NULL|[4:5]={3,NULL}\n2|preserved|{1,2}|pending|untouched|[4:5]={3,NULL}'
echo 'PostgreSQL sparse backup restore passed for domain defaults, explicit nulls, array bounds and rollback.'
