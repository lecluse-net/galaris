# Sourced by the Rust PostgreSQL suite after defining database() and dbadmin().
test_ddl_directory() {
    local work_directory snapshot split_path broken_fragment current comparison
    work_directory=$("${compose[@]}" exec -T backend mktemp -d /dataset-generated/ddl-directory.XXXXXX)
    split_path="$work_directory/export"
    database <<'SQL' >/dev/null
CREATE ROLE ddl_fixture_reader;
CREATE SCHEMA "DbAdmin / directory";
CREATE TYPE "DbAdmin / directory".priority AS ENUM ('high', 'low');
CREATE TABLE "DbAdmin / directory"."list/with./dots" (
    z text, a integer PRIMARY KEY, m "DbAdmin / directory".priority DEFAULT 'low'
);
CREATE TABLE "DbAdmin / directory"."list-with--dots" (a integer);
CREATE FUNCTION "DbAdmin / directory"."describe/item"(integer) RETURNS text
    LANGUAGE sql IMMUTABLE AS 'SELECT $1::text';
CREATE FUNCTION "DbAdmin / directory"."describe/item"(text) RETURNS text
    LANGUAGE sql IMMUTABLE AS 'SELECT upper($1)';
COMMENT ON FUNCTION "DbAdmin / directory"."describe/item"(text) IS 'Catalogue fixture';
GRANT SELECT ON "DbAdmin / directory"."list/with./dots" TO ddl_fixture_reader;
SQL
    snapshot=$(dbadmin ddl export 'DbAdmin / directory')
    test "$(dbadmin ddl split - "$split_path" <<<"$snapshot")" = '{"verdict":"written"}'
    test "$(dbadmin ddl assemble "$split_path")" = "$snapshot"
    test "$(dbadmin ddl positions "$split_path")" = "$(dbadmin ddl positions - <<<"$snapshot")"
    test "$(dbadmin ddl filters "$split_path")" = "$(dbadmin ddl filters - <<<"$snapshot")"
    if dbadmin ddl split - "$split_path" <<<'{"schemas":{}}'; then
        echo 'DbAdmin overwrote a populated DDL directory.' >&2
        return 1
    fi
    test "$(dbadmin ddl assemble "$split_path")" = "$snapshot"
    test "$(dbadmin ddl split - "$split_path" --update <<<'{"schemas":{}}')" = '{"verdict":"updated"}'
    test "$(dbadmin ddl assemble "$split_path")" = $'{\n  "schemas": {}\n}'
    test "$(dbadmin ddl split - "$split_path" --update <<<"$snapshot")" = '{"verdict":"updated"}'
    test "$(dbadmin ddl assemble "$split_path")" = "$snapshot"

    database -c 'DROP SCHEMA "DbAdmin / directory" CASCADE' >/dev/null 2>&1
    comparison=$(dbadmin ddl diff "$split_path")
    [[ "$comparison" == *'CREATE SCHEMA'* ]]
    test "$(dbadmin ddl diff - <<<"$snapshot")" = "$comparison"
    test "$(dbadmin ddl apply "$split_path")" = "$comparison"
    test "$(dbadmin ddl export 'DbAdmin / directory')" = "$snapshot"
    [[ "$(dbadmin ddl apply "$split_path")" == *'"steps": []'* ]]
    test "$(database -c "SELECT \"DbAdmin / directory\".\"describe/item\"(9) || \"DbAdmin / directory\".\"describe/item\"('x'::text)")" = 9X
    test "$(database -c "SELECT has_table_privilege('ddl_fixture_reader', '\"DbAdmin / directory\".\"list/with./dots\"', 'SELECT')")" = t

    broken_fragment=$("${compose[@]}" exec -T backend find "$split_path/schemas" -type f -path '*/tables/*.json' -print -quit)
    test -n "$broken_fragment"
    "${compose[@]}" exec -T backend mv "$broken_fragment" "$work_directory/missing-fragment.json"
    if current=$(dbadmin ddl split - "$split_path" --update <<<"$snapshot" 2>&1); then
        echo 'DbAdmin replaced an incomplete DDL directory.' >&2
        return 1
    fi
    [[ "$current" == *'Could not inspect DDL path'* ]]
    if current=$(dbadmin ddl apply "$split_path" --prune 2>&1); then
        echo 'DbAdmin applied a DDL directory with a missing fragment.' >&2
        return 1
    fi
    [[ "$current" == *'Could not inspect DDL path'* ]]
    "${compose[@]}" exec -T backend ln -s "$work_directory/missing-fragment.json" "$broken_fragment"
    if current=$(dbadmin ddl assemble "$split_path" 2>&1); then
        echo 'DbAdmin loaded a symbolic link as a DDL fragment.' >&2
        return 1
    fi
    [[ "$current" == *'Expected a regular DDL file'* ]]
    test "$(dbadmin ddl export 'DbAdmin / directory')" = "$snapshot"
    database -c 'DROP SCHEMA "DbAdmin / directory" CASCADE' >/dev/null 2>&1
    database -c 'DROP ROLE ddl_fixture_reader' >/dev/null
    "${compose[@]}" exec -T backend rm -r -- "$work_directory"
}

test_ddl_directory
unset -f test_ddl_directory
