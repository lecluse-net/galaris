# Sourced by the PostgreSQL suite after defining database() and dbadmin().
test_ddl_clear() {
    local filters='{"explicit":true,"table":"%","table_dependencies":true,"view":"owned_view",
        "function":"owned_function","enum":"owned_enum"}'
    local failure plan had_trgm
    had_trgm=$(database -c "SELECT EXISTS (SELECT FROM pg_extension WHERE extname = 'pg_trgm')")
    database <<'SQL' >/dev/null
CREATE SCHEMA protocol_ddl_clear;
CREATE SCHEMA protocol_ddl_clear_external;
CREATE SCHEMA protocol_ddl_clear_empty;
CREATE TABLE protocol_ddl_clear.a_owned (id serial PRIMARY KEY, label text);
CREATE INDEX a_owned_label ON protocol_ddl_clear.a_owned(label);
INSERT INTO protocol_ddl_clear.a_owned (label) VALUES ('owned row');
CREATE TABLE protocol_ddl_clear.z_linked (id integer PRIMARY KEY, label text);
INSERT INTO protocol_ddl_clear.z_linked VALUES (9, 'referenced row');
CREATE TYPE protocol_ddl_clear.owned_enum AS ENUM ('ready');
CREATE FUNCTION protocol_ddl_clear.owned_function() RETURNS integer LANGUAGE sql RETURN 1;
CREATE VIEW protocol_ddl_clear.owned_view AS SELECT id FROM protocol_ddl_clear.a_owned;
CREATE VIEW protocol_ddl_clear_external.outside_view AS SELECT id FROM protocol_ddl_clear.z_linked;
CREATE MATERIALIZED VIEW protocol_ddl_clear_external.untouched_cache AS SELECT 8 AS id;
CREATE TABLE protocol_ddl_clear.extension_member (id integer);
INSERT INTO protocol_ddl_clear.extension_member VALUES (42);
CREATE EXTENSION IF NOT EXISTS pg_trgm WITH SCHEMA public;
ALTER EXTENSION pg_trgm ADD TABLE protocol_ddl_clear.extension_member;
CREATE TABLE public.protocol_ddl_clear_owned (id integer);
CREATE TABLE public.protocol_ddl_clear_protected (id integer);
INSERT INTO public.protocol_ddl_clear_protected VALUES (30);
SQL
    if failure=$(dbadmin ddl clear protocol_ddl_clear --filters - --apply 2>&1 <<<'{"table":"%"}'); then
        echo 'DDL clear accepted a filter without explicit scope.' >&2
        return 1
    fi
    [[ "$failure" == *'requires an explicit filter'* ]]
    if failure=$(dbadmin ddl clear protocol_ddl_clear_external --filters - --apply 2>&1 <<<'{"explicit":true,"materialized-view":"untouched_cache"}'); then
        echo 'DDL clear attempted to remove a relation without a supported lock.' >&2
        return 1
    fi
    [[ "$failure" == *'does not support the MaterializedView family'* ]]
    test "$(database -c 'SELECT id FROM protocol_ddl_clear_external.untouched_cache')" = 8
    if failure=$(dbadmin ddl clear protocol_ddl_clear --filters - --apply 2>&1 <<<'{"explicit":true,"table":"a_owned"}'); then
        echo 'DDL clear removed table attachments outside its scope.' >&2
        return 1
    fi
    [[ "$failure" == *'outside the selected scope'* ]]
    if failure=$(dbadmin ddl clear protocol_ddl_clear --filters - --apply 2>&1 <<<"$filters"); then
        echo 'DDL clear removed a relation used by an external view.' >&2
        return 1
    fi
    [[ "$failure" == *'SQLSTATE 2BP01'* ]]
    test "$(database -c 'SELECT label FROM protocol_ddl_clear.a_owned')" = 'owned row'
    test "$(database -c 'SELECT id FROM protocol_ddl_clear_external.outside_view')" = 9
    database -c 'DROP VIEW protocol_ddl_clear_external.outside_view' >/dev/null

    database -c 'CREATE PUBLICATION protocol_ddl_clear_publication FOR TABLE protocol_ddl_clear.z_linked' >/dev/null
    if failure=$(dbadmin ddl clear protocol_ddl_clear --filters - 2>&1 <<<"$filters"); then
        echo 'DDL clear ignored a publication outside its scope.' >&2
        return 1
    fi
    [[ "$failure" == *'publication protocol_ddl_clear_publication outside the selected scope'* ]]
    database -c 'DROP PUBLICATION protocol_ddl_clear_publication' >/dev/null

    database -c 'CREATE STATISTICS protocol_ddl_clear_external.external_stats ON id, label FROM protocol_ddl_clear.z_linked' >/dev/null
    if failure=$(dbadmin ddl clear protocol_ddl_clear --filters - 2>&1 <<<"$filters"); then
        echo 'DDL clear ignored extended statistics in another schema.' >&2
        return 1
    fi
    [[ "$failure" == *'external_stats'* && "$failure" == *'outside the selected scope'* ]]
    database -c 'DROP STATISTICS protocol_ddl_clear_external.external_stats' >/dev/null

    database -c 'CREATE TABLE protocol_ddl_clear_external.child () INHERITS (protocol_ddl_clear.z_linked)' >/dev/null
    if failure=$(dbadmin ddl clear protocol_ddl_clear --filters - 2>&1 <<<"$filters"); then
        echo 'DDL clear accepted a table with external inheritance.' >&2
        return 1
    fi
    [[ "$failure" == *'without inheritance or partitions'* ]]
    database -c 'DROP TABLE protocol_ddl_clear_external.child' >/dev/null

    database <<'SQL' >/dev/null
CREATE SEQUENCE protocol_ddl_clear_external.activity;
CREATE FUNCTION protocol_ddl_clear_external.observe() RETURNS event_trigger
    LANGUAGE plpgsql AS $$ BEGIN PERFORM nextval('protocol_ddl_clear_external.activity'); END $$;
CREATE EVENT TRIGGER protocol_ddl_clear_observe ON ddl_command_start
    WHEN TAG IN ('DROP TABLE') EXECUTE FUNCTION protocol_ddl_clear_external.observe();
SQL
    plan=$(dbadmin ddl clear protocol_ddl_clear --filters - <<<"$filters")
    [[ "$plan" == *'DROP TABLE'* && "$plan" == *'owned_view'* && "$plan" == *'owned_enum'* ]]
    [[ "$plan" != *'extension_member'* && "$plan" != *' CASCADE'* ]]
    test "$(database -c 'SELECT NOT is_called FROM protocol_ddl_clear_external.activity')" = t
    test "$(database -c 'SELECT label FROM protocol_ddl_clear.a_owned')" = 'owned row'
    test "$(dbadmin ddl clear protocol_ddl_clear --filters - --apply <<<"$filters")" = "$plan"
    test "$(database -c "SELECT to_regclass('protocol_ddl_clear.a_owned') IS NULL,
        to_regclass('protocol_ddl_clear.owned_view') IS NULL,
        to_regtype('protocol_ddl_clear.owned_enum') IS NULL,
        to_regprocedure('protocol_ddl_clear.owned_function()') IS NULL")" = 't|t|t|t'
    test "$(database -c 'SELECT id FROM protocol_ddl_clear.extension_member')" = 42
    test "$(database -c 'SELECT is_called FROM protocol_ddl_clear_external.activity')" = t
    [[ "$(dbadmin ddl clear protocol_ddl_clear --filters - --apply <<<"$filters")" == *'"steps": []'* ]]
    database -c 'DROP EVENT TRIGGER protocol_ddl_clear_observe' >/dev/null

    if failure=$(dbadmin ddl clear protocol_ddl_clear --filters - --drop-schemas --apply 2>&1 <<<"$filters"); then
        echo 'DDL clear removed a namespace containing an extension member.' >&2
        return 1
    fi
    [[ "$failure" == *'SQLSTATE 2BP01'* ]]
    test "$(database -c 'SELECT id FROM protocol_ddl_clear.extension_member')" = 42
    [[ "$(dbadmin ddl clear protocol_ddl_clear_empty --filters - --drop-schemas <<<"$filters")" == *'DROP SCHEMA'* ]]
    test "$(database -c "SELECT to_regnamespace('protocol_ddl_clear_empty') IS NOT NULL")" = t
    dbadmin ddl clear protocol_ddl_clear_empty --filters - --drop-schemas --apply <<<"$filters" >/dev/null
    test "$(database -c "SELECT to_regnamespace('protocol_ddl_clear_empty') IS NULL")" = t

    if failure=$(dbadmin ddl clear public --filters - --drop-schemas --apply 2>&1 <<<'{"explicit":true,"table":"protocol_ddl_clear_owned"}'); then
        echo 'DDL clear accepted removing public.' >&2
        return 1
    fi
    [[ "$failure" == *'preserves the public schema'* ]]
    dbadmin ddl clear public --filters - --apply <<<'{"explicit":true,"table":"protocol_ddl_clear_owned"}' >/dev/null
    test "$(database -c "SELECT to_regnamespace('public') IS NOT NULL, to_regclass('public.protocol_ddl_clear_owned') IS NULL")" = 't|t'
    test "$(database -c 'SELECT id FROM public.protocol_ddl_clear_protected')" = 30

    database <<'SQL' >/dev/null 2>&1
ALTER EXTENSION pg_trgm DROP TABLE protocol_ddl_clear.extension_member;
DROP SCHEMA protocol_ddl_clear, protocol_ddl_clear_external CASCADE;
DROP TABLE public.protocol_ddl_clear_protected;
SQL
    if [[ "$had_trgm" == f ]]; then
        database -c 'DROP EXTENSION pg_trgm' >/dev/null
    fi
}

test_ddl_clear
unset -f test_ddl_clear
