# Sourced by the PostgreSQL suite after defining database() and dbadmin().
test_ddl_filter() {
    local work source prior table_only broad projected from_directory table_projected empty preview result
    work=$("${compose[@]}" exec -T backend mktemp -d /dataset-generated/ddl-filter.XXXXXX)
    database <<'SQL' >/dev/null
CREATE SCHEMA protocol_ddl_filter;
CREATE ROLE protocol_ddl_filter_reader;
CREATE ROLE protocol_ddl_filter_other;
CREATE TABLE protocol_ddl_filter.selected (id integer PRIMARY KEY, label text);
CREATE TABLE protocol_ddl_filter.protected (id integer PRIMARY KEY, label text);
COMMENT ON TABLE protocol_ddl_filter.selected IS 'managed comment';
INSERT INTO protocol_ddl_filter.selected VALUES (1, 'managed row');
INSERT INTO protocol_ddl_filter.protected VALUES (2, 'protected row');
GRANT USAGE ON SCHEMA protocol_ddl_filter TO protocol_ddl_filter_reader;
GRANT SELECT ON protocol_ddl_filter.selected TO protocol_ddl_filter_reader;
GRANT SELECT ON protocol_ddl_filter.protected TO protocol_ddl_filter_other;
CREATE FUNCTION protocol_ddl_filter.describe(integer) RETURNS text
    LANGUAGE sql IMMUTABLE RETURN 'managed:' || $1::text;
CREATE FUNCTION protocol_ddl_filter.describe(text) RETURNS text
    LANGUAGE sql IMMUTABLE RETURN 'protected:' || $1;
CREATE FUNCTION protocol_ddl_filter.keep_trigger() RETURNS trigger
    LANGUAGE plpgsql AS $$ BEGIN RETURN NEW; END $$;
CREATE TRIGGER keep_trigger BEFORE INSERT ON protocol_ddl_filter.selected
    FOR EACH ROW EXECUTE FUNCTION protocol_ddl_filter.keep_trigger();
CREATE PUBLICATION protocol_ddl_filter_selected FOR TABLE protocol_ddl_filter.selected;
CREATE PUBLICATION protocol_ddl_filter_protected FOR TABLE protocol_ddl_filter.protected;
SQL
    source=$(dbadmin ddl export protocol_ddl_filter)
    table_only='{"explicit":true, "table":"selected", "table_dependencies":true,
        "publication":"protocol_ddl_filter_selected", "objects":{
            "function":{"identities":["\"protocol_ddl_filter\".\"describe\"(integer)"]},
            "trigger":{"require_match":true}
        }}'
    prior=${table_only%?}', "schema":"protocol_ddl_filter"}'
    broad='{"schema":"protocol_ddl_filter","table":"%"}'
    "${compose[@]}" exec -T backend sh -c 'cat > "$1"' _ "$work/broad.json" <<<"$broad"

    # Keep all physical fragments in the input, including those outside the
    # stored source filter. The offline result must use the source's effective scope.
    result=${source%?}', "filters":'${prior}'}'
    test "$(dbadmin ddl split - "$work/source" <<<"$result")" = '{"verdict":"written"}'
    projected=$(
        "${compose[@]}" exec -T -e POSTGRES_PORT=invalid backend galaris-backend dbadmin ddl filter - "$work/broad.json" <<<"$result"
    )
    from_directory=$(
        "${compose[@]}" exec -T -e POSTGRES_PORT=invalid backend galaris-backend dbadmin ddl filter "$work/source" - <<<"$broad"
    )
    test "$projected" = "$from_directory"
    [[ "$projected" == *'"exact_scope": true'* && "$projected" == *'protocol_ddl_filter_selected'* ]]
    [[ "$projected" != *'"protected"'* && "$projected" != *'protocol_ddl_filter_protected'* ]]
    [[ "$projected" != *'keep_trigger'* && "$projected" != *'protected:'* ]]
    test "$(dbadmin ddl filter - "$work/broad.json" <<<"$projected")" = "$projected"
    [[ "$(dbadmin ddl filters - <<<"$projected")" == *'"exact_scope": true'* ]]
    [[ "$(dbadmin ddl filters - <<<"$source")" != *'"exact_scope"'* ]]

    result=${source%?}', "database_filters":'${table_only}'}'
    table_projected=$(dbadmin ddl filter - "$work/broad.json" <<<"$result")
    [[ "$table_projected" != *'"database_filters"'* ]]
    "${compose[@]}" exec -T backend sh -c 'cat > "$1"' _ "$work/empty.json" <<<'{"explicit":true}'
    empty=$(dbadmin ddl filter - "$work/empty.json" <<<"$projected")

    database <<'SQL' >/dev/null
CREATE INDEX external_added_later ON protocol_ddl_filter.selected(label);
COMMENT ON TABLE protocol_ddl_filter.selected IS 'drift';
REVOKE USAGE ON SCHEMA protocol_ddl_filter FROM protocol_ddl_filter_reader;
REVOKE SELECT ON protocol_ddl_filter.selected FROM protocol_ddl_filter_reader;
ALTER PUBLICATION protocol_ddl_filter_selected SET (publish = 'insert');
SQL
    # Legacy table dependencies still include new attachments. The frozen
    # selection protects these while reconciling its actual definitions.
    preview=$(dbadmin ddl diff - --prune <<<"$result")
    [[ "$preview" == *'DROP INDEX'* && "$preview" == *'external_added_later'* ]]
    [[ "$preview" != *'DROP TRIGGER'* ]]
    [[ "$(dbadmin ddl apply - --prune <<<"$empty")" == *'"steps": []'* ]]
    test "$(database -c "SELECT obj_description('protocol_ddl_filter.selected'::regclass, 'pg_class')")" = drift

    preview=$(dbadmin ddl diff - --prune <<<"$table_projected")
    [[ "$preview" == *'COMMENT ON TABLE'* && "$preview" != *'DROP INDEX'* && "$preview" != *'DROP TABLE'* ]]
    dbadmin ddl apply - --prune <<<"$table_projected" >/dev/null
    test "$(database -c "SELECT has_schema_privilege('protocol_ddl_filter_reader','protocol_ddl_filter','USAGE'),
        has_table_privilege('protocol_ddl_filter_reader','protocol_ddl_filter.selected','SELECT'),
        has_table_privilege('protocol_ddl_filter_other','protocol_ddl_filter.protected','SELECT')")" = 'f|t|t'

    dbadmin ddl apply - --prune <<<"$projected" >/dev/null
    [[ "$(dbadmin ddl diff - --prune <<<"$projected")" == *'"steps": []'* ]]
    test "$(database -c "SELECT has_schema_privilege('protocol_ddl_filter_reader','protocol_ddl_filter','USAGE')")" = t
    test "$(database -c "SELECT pubupdate FROM pg_publication WHERE pubname = 'protocol_ddl_filter_selected'")" = t
    test "$(database -c "SELECT tablename FROM pg_publication_tables WHERE pubname = 'protocol_ddl_filter_protected'")" = protected
    test "$(database -c "SELECT obj_description('protocol_ddl_filter.selected'::regclass, 'pg_class')")" = 'managed comment'
    test "$(database -c 'SELECT id, label FROM protocol_ddl_filter.protected')" = '2|protected row'
    test "$(database -c "SELECT protocol_ddl_filter.describe('x'::text)")" = 'protected:x'
    test "$(database -c "SELECT to_regclass('protocol_ddl_filter.external_added_later') IS NOT NULL")" = t
    test "$(database -c "SELECT tgenabled FROM pg_trigger WHERE tgrelid = 'protocol_ddl_filter.selected'::regclass
        AND tgname = 'keep_trigger'")" = O

    local entry actions=(
        '"repair_sequences":true'
        '"remove_schemas":["protocol_ddl_filter"]'
        '"remove_publications":["protocol_ddl_filter_protected"]'
        '"renames":[{"kind":"table","schema":"protocol_ddl_filter","from":"old","to":"selected"}]'
        '"migrations":[{"name":"change","schema":"protocol_ddl_filter","when":{"change":"add-table","table":"selected"},"before":["SELECT 1"]}]'
        '"datasets":[{"schema":"protocol_ddl_filter","table":"selected","key":["id"],"rows":[]}]'
    )
    for entry in "${actions[@]}"; do
        if result=$(dbadmin ddl filter - "$work/broad.json" 2>&1 <<<"{\"schemas\":{},$entry}"); then
            echo 'DbAdmin unexpectedly narrowed the scope of a manifest with actions.' >&2
            return 1
        fi
        [[ "$result" == *'Cannot filter a DDL manifest that declares'* ]]
    done
    "${compose[@]}" exec -T backend sh -c 'cat > "$1"' _ "$work/noop.json" <<<'{}'
    result=$(dbadmin ddl filter - "$work/noop.json" <<<'{"schemas":{},"repair_sequences":true}')
    [[ "$result" == *'"repair_sequences": true'* ]]

    database <<'SQL' >/dev/null 2>&1
DROP PUBLICATION protocol_ddl_filter_selected, protocol_ddl_filter_protected;
DROP SCHEMA protocol_ddl_filter CASCADE;
DROP ROLE protocol_ddl_filter_reader, protocol_ddl_filter_other;
SQL
    "${compose[@]}" exec -T backend rm -r -- "$work"
}

test_ddl_filter
unset -f test_ddl_filter
