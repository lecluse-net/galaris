# Sourced by the PostgreSQL suite after defining database() and dbadmin().
test_ddl_script() {
    local initial target comparison script current failure
    database <<'SQL' >/dev/null
CREATE SCHEMA protocol_ddl_script;
CREATE TABLE protocol_ddl_script."records/with.dots" (
    id integer PRIMARY KEY,
    label text NOT NULL DEFAULT 'literal:label'
);
COMMENT ON TABLE protocol_ddl_script."records/with.dots" IS 'A quote: '' and ; and --';
CREATE FUNCTION protocol_ddl_script.describe(text) RETURNS text
    LANGUAGE sql IMMUTABLE AS $body$ SELECT $1 || ':suffix' $body$;
CREATE VIEW protocol_ddl_script.preview AS
    SELECT id, protocol_ddl_script.describe(label) AS description
    FROM protocol_ddl_script."records/with.dots";
SQL
    target=$(dbadmin ddl export protocol_ddl_script)
    database -c 'DROP SCHEMA protocol_ddl_script CASCADE' >/dev/null 2>&1
    comparison='{"source":{"schemas":{}},"target":'${target}'}'
    script=$("${compose[@]}" exec -T -e POSTGRES_PORT=invalid backend galaris-backend dbadmin ddl compare - --sql <<<"$comparison")
    [[ "$script" == *'BEGIN;'* && "$script" == *'COMMIT;'* && "$script" != *'SET DEFINE OFF'* ]]
    database <<<"$script" >/dev/null
    test "$(database -q -c 'INSERT INTO protocol_ddl_script."records/with.dots" (id) VALUES (7) RETURNING label')" = 'literal:label'
    test "$(database -c 'SELECT description FROM protocol_ddl_script.preview')" = 'literal:label:suffix'
    current=$(dbadmin ddl export protocol_ddl_script)
    comparison='{"source":'${current}',"target":'${target}'}'
    test "$(dbadmin ddl compare - --sql <<<"$comparison")" = '-- No DDL statements.'

    initial=$current
    database -c 'ALTER TABLE protocol_ddl_script."records/with.dots" ADD COLUMN detail text' >/dev/null
    target=$(dbadmin ddl export protocol_ddl_script)
    database -c 'ALTER TABLE protocol_ddl_script."records/with.dots" DROP COLUMN detail' >/dev/null
    comparison='{"source":'${initial}',"target":'${target}'}'
    script=$(dbadmin ddl compare - --sql <<<"$comparison")
    [[ "$script" == *'LOCK TABLE ONLY'* && "$script" == *'ADD COLUMN'* ]]
    database <<'SQL' >/dev/null
CREATE SCHEMA protocol_ddl_script_external;
CREATE TABLE protocol_ddl_script_external.child () INHERITS (protocol_ddl_script."records/with.dots");
SQL
    if failure=$(database <<<"$script" 2>&1); then
        echo 'A fixed-order DDL script altered an external inherited table.' >&2
        return 1
    fi
    [[ "$failure" == *'DDL script cannot alter'* ]]
    test "$(dbadmin ddl export protocol_ddl_script)" = "$initial"
    database -c 'DROP SCHEMA protocol_ddl_script_external CASCADE' >/dev/null 2>&1
    database <<<"$script" >/dev/null
    current=$(dbadmin ddl export protocol_ddl_script)
    comparison='{"source":'${current}',"target":'${target}'}'
    test "$(dbadmin ddl compare - --sql <<<"$comparison")" = '-- No DDL statements.'

    database <<'SQL' >/dev/null
CREATE SCHEMA protocol_ddl_script_order;
CREATE VIEW protocol_ddl_script_order.z_base AS SELECT 1 AS id;
CREATE VIEW protocol_ddl_script_order.a_dependent AS SELECT id FROM protocol_ddl_script_order.z_base;
SQL
    target=$(dbadmin ddl export protocol_ddl_script_order)
    database -c 'DROP SCHEMA protocol_ddl_script_order CASCADE' >/dev/null 2>&1
    comparison='{"source":{"schemas":{}},"target":'${target}'}'
    script=$(dbadmin ddl compare - --sql <<<"$comparison")
    if failure=$(database <<<"$script" 2>&1); then
        echo 'A script with an unresolved forward dependency unexpectedly succeeded.' >&2
        return 1
    fi
    [[ "$failure" == *'z_base'* && "$failure" == *'does not exist'* ]]
    test "$(database -c "SELECT to_regnamespace('protocol_ddl_script_order') IS NULL")" = t
    dbadmin ddl apply - <<<"$target" >/dev/null
    test "$(database -c 'SELECT id FROM protocol_ddl_script_order.a_dependent')" = 1

    if failure=$(dbadmin ddl compare - --sql 2>&1 <<<'{"source":{"schemas":{}},"target":{"schemas":{},"repair_sequences":true}}'); then
        echo 'A script omitted its required sequence repair.' >&2
        return 1
    fi
    [[ "$failure" == *'sequence repair'* && "$failure" != *'BEGIN;'* ]]
    if failure=$(dbadmin ddl compare - --sql 2>&1 <<<'{"source":{"schemas":{}},"target":{"schemas":{
        "protocol_ddl_script":{"tables":{},"objects":{
            "View \"\".\"unsafe\"()":{"kind":"view","name":"unsafe","definition":"SELECT 1 /* ( */; SELECT 2 /* ) */"}
        }}}}}'); then
        echo 'A script exported a multiple-statement DDL fragment.' >&2
        return 1
    fi
    [[ "$failure" == *'single safe statement'* && "$failure" != *'BEGIN;'* ]]
    database -c 'DROP SCHEMA protocol_ddl_script, protocol_ddl_script_order CASCADE' >/dev/null 2>&1
}

test_ddl_script
unset -f test_ddl_script
