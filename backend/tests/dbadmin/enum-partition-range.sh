# Run inside the DbAdmin PostgreSQL test harness with its database and dbadmin helpers.

(
database <<'SQL' >/dev/null
CREATE SCHEMA protocol_range_enum;
CREATE SCHEMA protocol_range_shards;
CREATE ACCESS METHOD "RANGE heap" TYPE TABLE HANDLER pg_catalog.heap_tableam_handler;
CREATE TYPE protocol_range_enum.phase AS ENUM ('open', 'review', 'closed', 'archived');
CREATE TABLE protocol_range_enum.items (
    id integer GENERATED ALWAYS AS IDENTITY,
    phase protocol_range_enum.phase NOT NULL DEFAULT 'open',
    batch integer NOT NULL,
    payload text NOT NULL CHECK (payload <> ''),
    score integer GENERATED ALWAYS AS (batch * 10) STORED,
    PRIMARY KEY (phase, batch, id)
) PARTITION BY RANGE (phase, batch) USING "RANGE heap";
CREATE TABLE protocol_range_shards.first_batch PARTITION OF protocol_range_enum.items
    (score WITH OPTIONS GENERATED ALWAYS AS (batch * 100) STORED)
    FOR VALUES FROM (MINVALUE, MINVALUE) TO ('review', 5) USING heap;
CREATE TABLE protocol_range_shards.middle_batch PARTITION OF protocol_range_enum.items
    FOR VALUES FROM ('review', 5) TO ('archived', 5);
CREATE TABLE protocol_range_shards.last_batch PARTITION OF protocol_range_enum.items
    FOR VALUES FROM ('archived', 7) TO (MAXVALUE, MAXVALUE);
CREATE TABLE protocol_range_shards.unassigned PARTITION OF protocol_range_enum.items DEFAULT;
ALTER TABLE ONLY protocol_range_enum.items ALTER COLUMN payload SET STORAGE EXTERNAL;
ALTER TABLE ONLY protocol_range_enum.items ALTER COLUMN payload SET (n_distinct_inherited = 8);
ALTER TABLE ONLY protocol_range_shards.first_batch ALTER COLUMN payload SET COMPRESSION pglz;
ALTER TABLE ONLY protocol_range_shards.first_batch ALTER COLUMN payload SET STATISTICS 120;
ALTER TABLE ONLY protocol_range_shards.first_batch SET (fillfactor = 78, toast.autovacuum_enabled = false);
ALTER TABLE ONLY protocol_range_shards.middle_batch ALTER COLUMN payload SET STORAGE MAIN;
ALTER TABLE ONLY protocol_range_shards.middle_batch ALTER COLUMN payload SET COMPRESSION lz4;
ALTER TABLE ONLY protocol_range_shards.middle_batch ALTER COLUMN payload SET STATISTICS 0;
ALTER TABLE ONLY protocol_range_shards.middle_batch ALTER COLUMN payload SET (n_distinct = -0.25);
CREATE INDEX range_payload ON protocol_range_enum.items (phase, payload);
CREATE UNIQUE INDEX partial_payload ON ONLY protocol_range_enum.items (phase, batch, payload);
CREATE UNIQUE INDEX first_payload ON protocol_range_shards.first_batch (phase, batch, payload);
ALTER INDEX protocol_range_enum.partial_payload ATTACH PARTITION protocol_range_shards.first_payload;
INSERT INTO protocol_range_enum.items(phase,batch,payload) VALUES
    ('open',1,'open first'), ('open',7,'open moves'), ('review',5,'review stays'),
    ('closed',8,'closed moves'), ('archived',6,'default gap'), ('archived',7,'upper bound');
SQL

range_before=$(dbadmin ddl export protocol_range_enum protocol_range_shards)
old_labels=$'"values": [\n            "open",\n            "review",\n            "closed",\n            "archived"\n          ]'
new_labels=$'"values": [\n            "closed",\n            "open",\n            "review",\n            "archived"\n          ]'
range_after=${range_before/"$old_labels"/"$new_labels"}
[[ "$range_after" != "$range_before" ]]
range_after=${range_after//"('review', 5)"/"('open', 5)"}
[[ "$range_after" == *"FROM ('open', 5)"* && "$range_after" == *"TO ('open', 5)"* ]]
range_target="${range_after%\}}, \"enum_mappings\":{\"protocol_range_enum\":{\"phase\":{}}}}"
range_oids_sql="SELECT array_agg(relid::oid ORDER BY relid::oid),
    'protocol_range_enum.phase'::regtype::oid,
    'protocol_range_enum.items_id_seq'::regclass::oid
    FROM pg_partition_tree('protocol_range_enum.items')"
range_rows_sql="SELECT id, phase, batch, payload, tableoid::regclass::text
    FROM protocol_range_enum.items ORDER BY id"
range_oids=$(database -c "$range_oids_sql")
range_rows=$(database -c "$range_rows_sql")
[[ "$range_rows" == *"open moves|protocol_range_shards.first_batch"* &&
   "$range_rows" == *"closed moves|protocol_range_shards.middle_batch"* ]]

range_incomplete="${range_target%\}}, \"filters\":{\"table\":{\"excludes\":[\"protocol_range_shards.first_batch\"]}}}"
if range_error=$(dbadmin ddl apply - <<<"$range_incomplete" 2>&1); then
    echo 'DbAdmin unexpectedly rebuilt a RANGE tree with an omitted partition.' >&2
    exit 1
fi
[[ "$range_error" == *'declare every table and bound of the partition tree'* ]]

first_bound="\"bound\": \"FOR VALUES FROM (MINVALUE, MINVALUE) TO ('open', 5)\""
range_missing_bound=${range_target/"$first_bound"/'"bound": null'}
test "$range_missing_bound" != "$range_target"
if range_error=$(dbadmin ddl apply - <<<"$range_missing_bound" 2>&1); then
    echo 'DbAdmin unexpectedly rebuilt a RANGE partition without its target bound.' >&2
    exit 1
fi
[[ "$range_error" == *'existing tree with explicit bounds'* ]]

range_preview=$(dbadmin ddl diff - <<<"$range_target")
[[ "$range_preview" == *'PARTITION BY RANGE'*'OVERRIDING SYSTEM VALUE'* ]]
test "$(dbadmin ddl export protocol_range_enum protocol_range_shards)" = "$range_before"

range_bad_options=$(database -v "doc=$range_target" <<'SQL'
SELECT jsonb_set(:'doc'::jsonb,
  '{schemas,protocol_range_shards,tables,middle_batch,columns,3,options,planner_options,n_distinct}',
  '"-2"');
SQL
)
if range_error=$(dbadmin ddl apply - <<<"$range_bad_options" 2>&1); then
    echo 'DbAdmin unexpectedly accepted an invalid planner option during the rebuild.' >&2
    exit 1
fi
[[ "$range_error" == *'SQLSTATE 22023'* ]]
test "$(database -c "$range_oids_sql")" = "$range_oids"
test "$(database -c "$range_rows_sql")" = "$range_rows"
test "$(dbadmin ddl export protocol_range_enum protocol_range_shards)" = "$range_before"

range_bad_generation=$(database -v "doc=$range_target" <<'SQL'
SELECT jsonb_set(:'doc'::jsonb,
  '{schemas,protocol_range_shards,tables,first_batch,columns,4,default}',
  '"100 / (batch - 8)"');
SQL
)
if range_error=$(dbadmin ddl apply - <<<"$range_bad_generation" 2>&1); then
    echo 'DbAdmin unexpectedly accepted a generation expression that fails on a routed row.' >&2
    exit 1
fi
[[ "$range_error" == *'SQLSTATE 22012'* ]]
test "$(database -c "$range_oids_sql")" = "$range_oids"
test "$(database -c "$range_rows_sql")" = "$range_rows"
test "$(dbadmin ddl export protocol_range_enum protocol_range_shards)" = "$range_before"

range_reversed=${range_target/"TO ('archived', 5)"/"TO ('closed', 5)"}
range_overlap=${range_target/"TO ('open', 5)"/"TO ('open', 6)"}
for bad_bounds in "$range_reversed" "$range_overlap"; do
    test "$bad_bounds" != "$range_target"
    if range_error=$(dbadmin ddl apply - <<<"$bad_bounds" 2>&1); then
        echo 'DbAdmin unexpectedly committed invalid RANGE bounds.' >&2
        exit 1
    fi
    [[ "$range_error" == *'SQLSTATE 42P17'* ]]
    test "$(database -c "$range_oids_sql")" = "$range_oids"
    test "$(database -c "$range_rows_sql")" = "$range_rows"
    test "$(database -c 'SELECT last_value FROM protocol_range_enum.items_id_seq')" = 6
    test "$(dbadmin ddl export protocol_range_enum protocol_range_shards)" = "$range_before"
done

dbadmin ddl apply - <<<"$range_target" >/dev/null
[[ "$(dbadmin ddl apply - <<<"$range_target")" == *'"steps": []'* ]]
test "$(dbadmin ddl export protocol_range_enum protocol_range_shards)" = "$range_after"
test "$(database -c "$range_oids_sql")" != "$range_oids"
test "$(database -c 'SELECT enum_range(NULL::protocol_range_enum.phase)')" = '{closed,open,review,archived}'
test "$(database -c "$range_rows_sql")" = \
    $'1|open|1|open first|protocol_range_shards.first_batch\n2|open|7|open moves|protocol_range_shards.middle_batch\n3|review|5|review stays|protocol_range_shards.middle_batch\n4|closed|8|closed moves|protocol_range_shards.first_batch\n5|archived|6|default gap|protocol_range_shards.unassigned\n6|archived|7|upper bound|protocol_range_shards.last_batch'
test "$(database -c 'SELECT score FROM protocol_range_enum.items ORDER BY id')" = $'100\n70\n50\n800\n60\n70'
test "$(database -c "SELECT count(*) FROM pg_partition_tree('protocol_range_enum.range_payload') WHERE isleaf")" = 4
test "$(database -c "SELECT count(*) FILTER (WHERE NOT i.indisvalid),
    bool_or(t.isleaf AND t.relid = 'protocol_range_shards.first_payload'::regclass AND i.indisvalid)
    FROM pg_partition_tree('protocol_range_enum.partial_payload') t JOIN pg_index i ON i.indexrelid = t.relid")" = '1|t'
test "$(database -c "INSERT INTO protocol_range_enum.items(phase,batch,payload) VALUES ('open',5,'new boundary')
    RETURNING id, tableoid::regclass::text")" = $'7|protocol_range_shards.middle_batch\nINSERT 0 1'
test "$(database -c "SELECT count(*) FROM pg_namespace WHERE nspname ~ '^dbadmin_partition_[a-f0-9]{32}$'")" = 0

database -c 'CREATE TABLE protocol_range_enum.expression_key (
    phase protocol_range_enum.phase, batch integer
) PARTITION BY RANGE (phase, (batch + 1))' >/dev/null
range_expression=$(dbadmin ddl export protocol_range_enum protocol_range_shards)
range_expression_target=${range_expression/"$new_labels"/"$old_labels"}
test "$range_expression_target" != "$range_expression"
range_expression_target="${range_expression_target%\}}, \"enum_mappings\":{\"protocol_range_enum\":{\"phase\":{}}}}"
if range_error=$(dbadmin ddl apply - <<<"$range_expression_target" 2>&1); then
    echo 'DbAdmin unexpectedly rebuilt a RANGE tree containing an expression key.' >&2
    exit 1
fi
[[ "$range_error" == *'expression_key'*'requires direct LIST, HASH or RANGE keys'* ]]
test "$(dbadmin ddl export protocol_range_enum protocol_range_shards)" = "$range_expression"
database -c 'DROP TABLE protocol_range_enum.expression_key' >/dev/null

if range_error=$(database -v VERBOSITY=verbose -c "INSERT INTO protocol_range_enum.items(phase,batch,payload)
    VALUES ('closed',8,'closed moves')" 2>&1); then
    echo 'The rebuilt protected partition accepted a duplicate.' >&2
    exit 1
fi
[[ "$range_error" == *'23505'* && "$range_error" == *'first_payload'* ]]
database -c "INSERT INTO protocol_range_enum.items(phase,batch,payload) VALUES ('open',7,'open moves')" >/dev/null
test "$(database -c "SELECT count(*) FROM protocol_range_enum.items WHERE phase = 'open' AND batch = 7 AND payload = 'open moves'")" = 2

# The original bounds put both rows back in the uniquely indexed leaf.
database -c "UPDATE protocol_range_enum.items SET payload = 'another open row' WHERE id = 9" >/dev/null
range_reset=$(database -v "doc=$range_before" <<'SQL'
SELECT jsonb_set(
    :'doc'::jsonb
    #- '{schemas,protocol_range_enum,tables,items,access_method}'
    #- '{schemas,protocol_range_shards,tables,first_batch,access_method}'
    #- '{schemas,protocol_range_shards,tables,first_batch,columns,3,options}'
    #- '{schemas,protocol_range_shards,tables,first_batch,storage_options}',
    '{schemas,protocol_range_shards,tables,middle_batch,columns,3,options}',
    '{"storage":"default","compression":"default","statistics_target":-1,
      "planner_options":{"n_distinct":null}}'
) || '{"enum_mappings":{"protocol_range_enum":{"phase":{}}}}'::jsonb;
SQL
)
dbadmin ddl apply - <<<"$range_reset" >/dev/null
[[ "$(dbadmin ddl apply - <<<"$range_reset")" == *'"steps": []'* ]]
test "$(database -c 'SELECT enum_range(NULL::protocol_range_enum.phase)')" = '{open,review,closed,archived}'
test "$(database -c "
    SELECT c.relname, a.attstorage, a.attcompression, a.attstattarget,
        (SELECT option_value FROM pg_options_to_table(a.attoptions) WHERE option_name = 'n_distinct'),
        (SELECT option_value FROM pg_options_to_table(a.attoptions) WHERE option_name = 'n_distinct_inherited'),
        (SELECT option_value FROM pg_options_to_table(c.reloptions) WHERE option_name = 'fillfactor'),
        (SELECT option_value FROM pg_options_to_table(toast.reloptions) WHERE option_name = 'autovacuum_enabled')
    FROM pg_class c JOIN pg_attribute a ON c.oid = a.attrelid
    LEFT JOIN pg_class toast ON toast.oid = c.reltoastrelid
    WHERE c.oid IN (SELECT relid FROM pg_partition_tree('protocol_range_enum.items'))
      AND a.attname = 'payload' ORDER BY c.relname")" = \
    $'first_batch|x|p|120|||78|false\nitems|e||||8||\nlast_batch|x||||||\nmiddle_batch|x||||||\nunassigned|x||||||'
test "$(database -c 'SELECT last_value FROM protocol_range_enum.items_id_seq')" = 9
test "$(database -c "SELECT c.relname, am.amname FROM pg_class c JOIN pg_am am ON am.oid = c.relam
    WHERE c.oid IN (SELECT relid FROM pg_partition_tree('protocol_range_enum.items'))
    ORDER BY c.relname")" = $'first_batch|heap\nitems|RANGE heap\nlast_batch|RANGE heap\nmiddle_batch|RANGE heap\nunassigned|RANGE heap'
test "$(database -c "SELECT count(*) FROM pg_namespace WHERE nspname ~ '^dbadmin_partition_[a-f0-9]{32}$'")" = 0

database -c 'DROP SCHEMA protocol_range_shards, protocol_range_enum CASCADE; DROP ACCESS METHOD "RANGE heap"' >/dev/null 2>&1
echo 'PostgreSQL composite RANGE keys rebuilt with reordered ENUM labels, exact routing, generation expressions, storage options and rollback.'
)
