database <<'SQL' >/dev/null
CREATE SCHEMA protocol_dataset_history;
CREATE TABLE protocol_dataset_history.records (
    code text PRIMARY KEY, label text NOT NULL,
    created_at timestamptz, created_by integer,
    updated_at timestamptz, updated_by integer,
    archived_at timestamptz, archived_by integer
);
INSERT INTO protocol_dataset_history.records
VALUES ('changed', 'old', '2010-01-01Z', 11, '2010-02-01Z', 12, NULL, NULL),
       ('retired', 'missing', NULL, NULL, NULL, NULL, NULL, NULL);
SQL
history_import='{
  "schema":"protocol_dataset_history","table":"records","key":["code"],"removal":"archive",
  "history":{"created_at":"created_at","created_by":"created_by","updated_at":"updated_at",
    "updated_by":"updated_by","archived_at":"archived_at","archived_by":"archived_by",
    "actor":31,"timestamp":"2041-01-02T03:04:05+02:00"},
  "rows":[
    {"code":"changed","label":"new","created_at":"2020-06-07T08:09:10Z","created_by":21,"updated_by":22},
    {"code":"imported","label":"past","created_at":"2020-06-07T08:09:10Z","created_by":21,
      "updated_at":null,"archived_at":"2021-08-09T10:11:12Z","archived_by":23},
    {"code":"fresh","label":"default"}
  ]
}'
expected_history='{"insert":2,"update":1,"delete":0,"archive":1,"restore":0}'
test "$(dbadmin dataset diff - <<<"$history_import")" = "$expected_history"
test "$(database -c 'SELECT count(*) FROM protocol_dataset_history.records')" = 2
test "$(database -c "SELECT label FROM protocol_dataset_history.records WHERE code = 'changed'")" = old
test "$(dbadmin dataset apply - <<<"$history_import")" = "$expected_history"
test "$(database -c "SELECT code, label,
    to_char(created_at AT TIME ZONE 'UTC','YYYY-MM-DD HH24:MI:SS'), created_by,
    to_char(updated_at AT TIME ZONE 'UTC','YYYY-MM-DD HH24:MI:SS'), updated_by,
    to_char(archived_at AT TIME ZONE 'UTC','YYYY-MM-DD HH24:MI:SS'), archived_by
  FROM protocol_dataset_history.records ORDER BY code COLLATE \"C\"")" = \
  $'changed|new|2010-01-01 00:00:00|11|2041-01-02 01:04:05|31||\nfresh|default|2041-01-02 01:04:05|31|2041-01-02 01:04:05|31||\nimported|past|2020-06-07 08:09:10|21||31|2021-08-09 10:11:12|23\nretired|missing|||||2041-01-02 01:04:05|31'
test "$(dbadmin dataset apply - <<<"$history_import")" = '{"insert":0,"update":0,"delete":0,"archive":0,"restore":0}'

invalid_history="${history_import/2041-01-02T03:04:05+02:00/invalid-timestamp}"
if dbadmin dataset apply - <<<"$invalid_history"; then
    echo 'DbAdmin unexpectedly accepted an invalid dataset history timestamp.' >&2
    exit 1
fi
test "$(database -c 'SELECT count(*) FROM protocol_dataset_history.records')" = 4
echo 'PostgreSQL dataset merge preserved imported history and stamped new changes once.'
