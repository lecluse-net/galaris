database <<'SQL' >/dev/null
CREATE SCHEMA protocol_dataset_float;
CREATE DOMAIN protocol_dataset_float.float_value AS double precision;
CREATE DOMAIN protocol_dataset_float.float_measurement AS protocol_dataset_float.float_value;
CREATE TABLE protocol_dataset_float.measurements (
    code double precision PRIMARY KEY,
    id double precision NOT NULL DEFAULT 50,
    real_value real NOT NULL DEFAULT 0,
    measurement double precision,
    domain_value protocol_dataset_float.float_measurement NOT NULL DEFAULT 0,
    exact_decimal numeric(38,25) NOT NULL DEFAULT 0,
    exact_integer bigint NOT NULL DEFAULT 9007199254740992,
    exact_array double precision[] NOT NULL DEFAULT '{0}',
    exact_json jsonb NOT NULL DEFAULT '{"a":0}',
    updated_at timestamptz NOT NULL DEFAULT '2010-01-01 UTC',
    archived_at timestamptz
);
INSERT INTO protocol_dataset_float.measurements
    (code, real_value, measurement, domain_value)
VALUES (1, 0.0001, 0, 0),
       (2, 0, 0, 0),
       (3, 0, 0, 0),
       (4, 'Infinity', 'NaN', '-Infinity'),
       (5, 'Infinity', 'NaN', '-Infinity'),
       (6, 0, 0, 0),
       (7, 0, NULL, 0),
       (8, 0, 9, 0);
SQL

dataset_exact_float=$(cat <<'JSON'
{
  "schema":"protocol_dataset_float","table":"measurements","key":["code"],
  "history":{"updated_at":"updated_at","archived_at":"archived_at","timestamp":"2041-01-02T03:04:05Z"},
  "rows":[
    {"code":1,"id":80,"real_value":0.00010000001,"measurement":0.0000000001,"domain_value":-0.00000000005},
    {"code":1.00000000005,"measurement":0.00000000001},
    {"code":2,"real_value":0.00000000011,"measurement":-0.00000000011},
    {"code":3,"measurement":0.00000000005,"exact_decimal":0.00000000000000000001,"exact_integer":9007199254740993,
      "exact_array":[0.00000000001],"exact_json":{"a":0.00000000001}},
    {"code":4,"real_value":"Infinity","measurement":0,"domain_value":"Infinity"},
    {"code":5,"real_value":"Infinity","measurement":"NaN","domain_value":"-Infinity"},
    {"code":6,"measurement":-0.0},
    {"code":7,"measurement":0}
  ]
}
JSON
)
test "$(dbadmin dataset diff - <<<"$dataset_exact_float")" = '{"insert":1,"update":5,"delete":0,"archive":0,"restore":0}'
dataset_tolerant_float="{\"bddadmin_float_tolerance\":true,${dataset_exact_float#\{}"
dataset_tolerant_plan='{"insert":1,"update":4,"delete":0,"archive":0,"restore":0}'
test "$(dbadmin dataset diff - <<<"$dataset_tolerant_float")" = "$dataset_tolerant_plan"
test "$(database -c "SELECT count(*) = 8 AND bool_and(updated_at = '2010-01-01 UTC') FROM protocol_dataset_float.measurements")" = t
test "$(dbadmin dataset apply - <<<"$dataset_tolerant_float")" = "$dataset_tolerant_plan"

test "$(database <<'SQL'
SELECT count(*) = 9
    AND count(*) FILTER (WHERE code = 1 AND id = 50 AND real_value = 0.0001::real
        AND measurement = 0 AND domain_value = 0 AND updated_at = '2010-01-01 UTC') = 1
    AND count(*) FILTER (WHERE code = 1.00000000005::double precision AND measurement = 0.00000000001::double precision
        AND updated_at = '2041-01-02 03:04:05 UTC') = 1
    AND count(*) FILTER (WHERE code = 2 AND real_value = 0.00000000011::real
        AND measurement = -0.00000000011::double precision AND updated_at = '2041-01-02 03:04:05 UTC') = 1
    AND count(*) FILTER (WHERE code = 3 AND measurement = 0 AND exact_decimal = 0.00000000000000000001
        AND exact_integer = 9007199254740993 AND exact_array = ARRAY[0.00000000001]::double precision[]
        AND exact_json = '{"a":0.00000000001}'::jsonb AND updated_at = '2041-01-02 03:04:05 UTC') = 1
    AND count(*) FILTER (WHERE code = 4 AND real_value = 'Infinity' AND measurement = 0
        AND domain_value = 'Infinity' AND updated_at = '2041-01-02 03:04:05 UTC') = 1
    AND count(*) FILTER (WHERE code = 5 AND real_value = 'Infinity' AND measurement = 'NaN'
        AND domain_value = '-Infinity' AND updated_at = '2010-01-01 UTC') = 1
    AND count(*) FILTER (WHERE code = 6 AND measurement = 0 AND updated_at = '2010-01-01 UTC') = 1
    AND count(*) FILTER (WHERE code = 7 AND measurement = 0 AND updated_at = '2041-01-02 03:04:05 UTC') = 1
FROM protocol_dataset_float.measurements;
SQL
)" = t
dataset_tolerant_replay="${dataset_tolerant_float/2041-01-02/2042-01-02}"
dataset_unchanged='{"insert":0,"update":0,"delete":0,"archive":0,"restore":0}'
test "$(dbadmin dataset apply - <<<"$dataset_tolerant_replay")" = "$dataset_unchanged"
test "$(database -c "SELECT NOT EXISTS (SELECT FROM protocol_dataset_float.measurements WHERE updated_at >= '2042-01-01 UTC')")" = t

dataset_float_projection=$(cat <<'JSON'
{
  "schema":"protocol_dataset_float","table":"measurements","key":["code"],
  "custom_select":"SELECT code, 1.00000000002::numeric AS measurement FROM measurements WHERE code = 8",
  "compare_columns":["measurement"],
  "rows":[{"code":8,"measurement":1.00000000006}]
}
JSON
)
test "$(dbadmin dataset diff - <<<"$dataset_float_projection")" = '{"insert":0,"update":1,"delete":0,"archive":0,"restore":0}'
dataset_tolerant_projection="{\"bddadmin_float_tolerance\":true,${dataset_float_projection#\{}"
test "$(dbadmin dataset apply - <<<"$dataset_tolerant_projection")" = "$dataset_unchanged"
test "$(database -c 'SELECT measurement FROM protocol_dataset_float.measurements WHERE code = 8')" = 9
database -c 'DROP SCHEMA protocol_dataset_float CASCADE' >/dev/null
echo 'PostgreSQL BddAdmin dataset tolerance passed exact defaults, float domains, numeric keys, projected comparisons and timestamp-stable replay.'
