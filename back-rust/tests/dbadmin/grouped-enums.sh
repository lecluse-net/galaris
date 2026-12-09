# Run inside the DbAdmin PostgreSQL test harness with its database and dbadmin helpers.

(
database <<'SQL' >/dev/null
CREATE SCHEMA enum_group_left;
CREATE SCHEMA enum_group_right;
CREATE SCHEMA enum_group_api;
CREATE ROLE enum_group_reader NOLOGIN;
GRANT USAGE ON SCHEMA enum_group_api TO enum_group_reader;
CREATE TYPE enum_group_left.state AS ENUM ('ready','retired','closed');
CREATE TYPE enum_group_right.state AS ENUM ('enabled','expired','disabled');
CREATE TYPE enum_group_left.a_native AS ENUM ('queued','active');
CREATE TABLE enum_group_left.jobs (id integer PRIMARY KEY,
  a enum_group_left.state NOT NULL DEFAULT 'retired',
  b enum_group_right.state[] NOT NULL DEFAULT '[0:1]={expired,enabled}',
  CONSTRAINT filled CHECK (cardinality(b) > 0));
INSERT INTO enum_group_left.jobs (id,a) VALUES (1,'retired'), (3,'closed');
CREATE VIEW enum_group_api.typed AS SELECT id,a,b FROM enum_group_left.jobs;
ALTER VIEW enum_group_api.typed ALTER COLUMN a SET DEFAULT 'retired';
ALTER VIEW enum_group_api.typed ALTER COLUMN b SET DEFAULT '[0:1]={expired,enabled}';
CREATE MATERIALIZED VIEW enum_group_api.cache WITH (fillfactor=75) AS
  SELECT id,a,b,'queued'::enum_group_left.a_native::text AS mode FROM enum_group_api.typed;
CREATE UNIQUE INDEX cache_id ON enum_group_api.cache(id);
COMMENT ON MATERIALIZED VIEW enum_group_api.cache IS 'Synthetic ENUM cache';
COMMENT ON INDEX enum_group_api.cache_id IS 'Synthetic ENUM cache index';
GRANT SELECT ON enum_group_api.cache TO enum_group_reader;
CREATE VIEW enum_group_api.labels AS
  SELECT id,a::text,b::text,mode FROM enum_group_api.cache;
CREATE MATERIALIZED VIEW enum_group_api.dormant AS SELECT id,a,b FROM enum_group_api.typed WITH NO DATA;
CREATE INDEX dormant_id ON enum_group_api.dormant(id);
CREATE TABLE enum_group_api.audit (phase text PRIMARY KEY, label text NOT NULL);
SQL
desired=$(cat <<'JSON'
{
 "schemas":{
  "enum_group_left":{"tables":{},"objects":{},"enums":{
    "state":{"values":["closed","ready"],"comment":null},
    "a_native":{"values":["pending","active"],"comment":null}
  }},
  "enum_group_right":{"tables":{},"objects":{},"enums":{
    "state":{"values":["disabled","enabled"],"comment":null}
  }}
 },
 "filters":{"explicit":true,"enum":["state","a_native"]},
 "enum_mappings":{
    "enum_group_left":{"state":{"retired":"closed"},"a_native":{"queued":"pending"}},
    "enum_group_right":{"state":{"expired":"disabled"}}
 },
 "migrations":[
   {"name":"left-hook","schema":"enum_group_left","when":{"change":"change-enum","name":"state"},
    "before":["INSERT INTO enum_group_api.audit SELECT 'left-before',a::text FROM enum_group_left.jobs WHERE id=1"],
    "after":["INSERT INTO enum_group_api.audit SELECT 'left-after',a::text FROM enum_group_api.cache WHERE id=1"]},
   {"name":"right-hook","schema":"enum_group_right","when":{"change":"change-enum","name":"state"},
    "before":["INSERT INTO enum_group_api.audit SELECT 'right-before',b[0]::text FROM enum_group_left.jobs WHERE id=1"],
    "after":["INSERT INTO enum_group_api.audit SELECT 'right-after',b[0]::text FROM enum_group_api.cache WHERE id=1"]}
 ]
}
JSON
)
oid_query="SELECT 'enum_group_left.state'::regtype::oid, 'enum_group_right.state'::regtype::oid,
   'enum_group_api.typed'::regclass::oid, 'enum_group_api.cache'::regclass::oid, 'enum_group_api.labels'::regclass::oid"
old_oids=$(database -c "$oid_query")
plan=$(dbadmin ddl diff - <<<"$desired")
[[ "$plan" == *'"related_events"'*'"enum_group_right"'* ]]
test "$(database -c 'SELECT count(*) FROM enum_group_api.audit')" = 0
blocked="${desired%\}}, \"listeners\":[{\"name\":\"block-right-enum\",\"selector\":{\"sender\":\"enum\",\"schema\":\"enum_group_right\",\"object\":\"state\",\"action\":\"alter\"},\"effect\":\"no-exec\"}]}"
if error=$(dbadmin ddl apply - <<<"$blocked" 2>&1); then
    echo 'Grouped ENUM replacement ignored a secondary listener veto.' >&2
    exit 1
fi
[[ "$error" == *'block-right-enum'*'enum_group_right.state'* ]]
test "$(database -c "$oid_query")" = "$old_oids"
test "$(database -c 'SELECT count(*) FROM enum_group_api.audit')" = 0

database <<'SQL' >/dev/null
CREATE MATERIALIZED VIEW enum_group_api.conflict AS SELECT a FROM enum_group_left.jobs;
CREATE UNIQUE INDEX conflict_a ON enum_group_api.conflict(a);
SQL
if error=$(dbadmin ddl apply - <<<"$desired" 2>&1); then
    echo 'Grouped ENUM replacement accepted a materialized UNIQUE violation.' >&2
    exit 1
fi
[[ "$error" == *'SQLSTATE 23505'* ]]
test "$(database -c "$oid_query")" = "$old_oids"
test "$(database -c 'SELECT mode FROM enum_group_api.cache WHERE id=1')" = queued
test "$(database -c 'SELECT count(*) FROM enum_group_api.audit')" = 0
database -c 'DROP MATERIALIZED VIEW enum_group_api.conflict' >/dev/null

dbadmin ddl apply - <<<"$desired" >/dev/null
test "$(database -c 'SELECT * FROM enum_group_api.labels WHERE id=1')" = '1|closed|[0:1]={disabled,enabled}|pending'
test "$(database -c "$oid_query" | cut -d'|' -f5)" = "$(cut -d'|' -f5 <<<"$old_oids")"
test "$(database -c "$oid_query" | cut -d'|' -f1-4)" != "$(cut -d'|' -f1-4 <<<"$old_oids")"
test "$(database -c 'SELECT * FROM enum_group_api.audit ORDER BY phase')" = $'left-after|closed\nleft-before|retired\nright-after|disabled\nright-before|expired'
test "$(database -q -c 'INSERT INTO enum_group_api.typed(id) VALUES (2) RETURNING a,b')" = 'closed|[0:1]={disabled,enabled}'
test "$(database -c "SELECT NOT relispopulated, to_regclass('enum_group_api.dormant_id') IS NOT NULL
     FROM pg_class WHERE oid = 'enum_group_api.dormant'::regclass")" = 't|t'
test "$(database -c "SELECT reloptions, obj_description(oid, 'pg_class'),
     obj_description('enum_group_api.cache_id'::regclass, 'pg_class'),
     has_table_privilege('enum_group_reader', oid, 'SELECT')
     FROM pg_class WHERE oid = 'enum_group_api.cache'::regclass")" = \
    '{fillfactor=75}|Synthetic ENUM cache|Synthetic ENUM cache index|t'
[[ "$(dbadmin ddl apply - <<<"$desired")" == *'"steps": []'* ]]
test "$(database -c 'SELECT count(*) FROM enum_group_api.audit')" = 4
echo 'PostgreSQL grouped ENUMs preserve defaults, listeners, migrations, materialized values and metadata, and rollback.'
)
