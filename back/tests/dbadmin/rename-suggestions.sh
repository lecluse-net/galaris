# Run inside the DbAdmin PostgreSQL test harness with its database and dbadmin helpers.

database <<'SQL' >/dev/null
CREATE SCHEMA "Rename suggestion";
CREATE ROLE rename_suggestion_reader NOLOGIN;
CREATE TABLE "Rename suggestion"."before table" (
    id integer CONSTRAINT stable_identity PRIMARY KEY,
    label text NOT NULL
);
INSERT INTO "Rename suggestion"."before table" VALUES (1, 'kept original rows');
GRANT SELECT ON "Rename suggestion"."before table" TO rename_suggestion_reader;

CREATE TABLE "Rename suggestion"."stable table" (id integer NOT NULL, label text NOT NULL);
INSERT INTO "Rename suggestion"."stable table" VALUES (2, 'kept stable rows');
CREATE TABLE "Rename suggestion".ambiguous_first (enabled boolean);
CREATE TABLE "Rename suggestion".ambiguous_second (enabled boolean);
CREATE TABLE "Rename suggestion".two_sources_first (value real);
CREATE TABLE "Rename suggestion".two_sources_second (value real);
CREATE TABLE "Rename suggestion".one_source (value numeric);
CREATE TABLE "Rename suggestion".default_before (id integer DEFAULT 1);
CREATE TABLE "Rename suggestion".inheritance_before (id bigint);
CREATE TABLE "Rename suggestion".child () INHERITS ("Rename suggestion".inheritance_before);
SQL

rename_suggestion_source=$(dbadmin ddl export 'Rename suggestion')
rename_suggestion_oid=$(database -c "SELECT '\"Rename suggestion\".\"before table\"'::regclass::oid")
rename_suggestion_stable_oid=$(database -c "SELECT '\"Rename suggestion\".\"stable table\"'::regclass::oid")
rename_suggestion_key_oid=$(database -c "SELECT '\"Rename suggestion\".stable_identity'::regclass::oid")

database <<'SQL' >/dev/null
ALTER TABLE "Rename suggestion"."before table" RENAME TO "after table";
ALTER TABLE "Rename suggestion"."stable table" ADD COLUMN marker uuid;
ALTER TABLE "Rename suggestion".ambiguous_first RENAME TO ambiguous_new_first;
ALTER TABLE "Rename suggestion".ambiguous_second RENAME TO ambiguous_new_second;
ALTER TABLE "Rename suggestion".two_sources_first RENAME TO one_target;
DROP TABLE "Rename suggestion".two_sources_second;
ALTER TABLE "Rename suggestion".one_source RENAME TO two_targets_first;
CREATE TABLE "Rename suggestion".two_targets_second (value numeric);
ALTER TABLE "Rename suggestion".default_before RENAME TO default_after;
ALTER TABLE "Rename suggestion".inheritance_before RENAME TO inheritance_after;
SQL
rename_suggestion_candidates=$(dbadmin ddl export 'Rename suggestion')

rename_suggestion_expected=$(cat <<'JSON'
[
  {
    "kind": "table",
    "schema": "Rename suggestion",
    "from": "before table",
    "to": "after table"
  }
]
JSON
)
rename_suggestions=$(dbadmin ddl suggest-renames - \
    <<<"{\"source\":$rename_suggestion_source,\"target\":$rename_suggestion_candidates}")
test "$rename_suggestions" = "$rename_suggestion_expected"

rename_suggestion_filtered=${rename_suggestion_candidates%\}}', "filters":{"explicit":true,"table":"%"}}'
test "$(dbadmin ddl suggest-renames - \
    <<<"{\"source\":$rename_suggestion_source,\"target\":$rename_suggestion_filtered}")" = '[]'

database <<'SQL' >/dev/null
ALTER TABLE "Rename suggestion"."stable table" DROP COLUMN marker;
ALTER TABLE "Rename suggestion".ambiguous_new_first RENAME TO ambiguous_first;
ALTER TABLE "Rename suggestion".ambiguous_new_second RENAME TO ambiguous_second;
ALTER TABLE "Rename suggestion".one_target RENAME TO two_sources_first;
CREATE TABLE "Rename suggestion".two_sources_second (value real);
ALTER TABLE "Rename suggestion".two_targets_first RENAME TO one_source;
DROP TABLE "Rename suggestion".two_targets_second;
ALTER TABLE "Rename suggestion".default_after RENAME TO default_before;
ALTER TABLE "Rename suggestion".inheritance_after RENAME TO inheritance_before;
SQL
rename_suggestion_target=$(dbadmin ddl export 'Rename suggestion')
database -c 'ALTER TABLE "Rename suggestion"."after table" RENAME TO "before table"' >/dev/null
test "$(dbadmin ddl export 'Rename suggestion')" = "$rename_suggestion_source"

rename_suggestion_apply="${rename_suggestion_target%\}}, \"renames\":$rename_suggestions}"
rename_suggestion_preview=$(dbadmin ddl diff - <<<"$rename_suggestion_apply")
[[ "$rename_suggestion_preview" == *'RENAME TO'* && "$rename_suggestion_preview" != *'DROP TABLE'* ]]
dbadmin ddl apply - <<<"$rename_suggestion_apply" >/dev/null
test "$(database -c "SELECT '\"Rename suggestion\".\"after table\"'::regclass::oid")" = "$rename_suggestion_oid"
test "$(database -c "SELECT '\"Rename suggestion\".\"stable table\"'::regclass::oid")" = "$rename_suggestion_stable_oid"
test "$(database -c "SELECT '\"Rename suggestion\".stable_identity'::regclass::oid")" = "$rename_suggestion_key_oid"
test "$(database -c 'SELECT id,label FROM "Rename suggestion"."after table"')" = '1|kept original rows'
test "$(database -c 'SELECT id,label FROM "Rename suggestion"."stable table"')" = '2|kept stable rows'
test "$(database -c "SELECT has_table_privilege('rename_suggestion_reader', '\"Rename suggestion\".\"after table\"', 'SELECT')")" = t
[[ "$(dbadmin ddl apply - <<<"$rename_suggestion_apply")" == *'"steps": []'* ]]
test "$(dbadmin ddl suggest-renames - \
    <<<"{\"source\":$rename_suggestion_target,\"target\":$rename_suggestion_target}")" = '[]'

database <<'SQL' >/dev/null
CREATE VIEW "Rename suggestion".dependent AS SELECT label FROM "Rename suggestion"."after table";
SQL
rename_suggestion_with_view=$(dbadmin ddl export 'Rename suggestion')
database -c 'ALTER TABLE "Rename suggestion"."after table" RENAME TO "again"' >/dev/null
rename_suggestion_new_view=$(dbadmin ddl export 'Rename suggestion')
test "$(dbadmin ddl suggest-renames - \
    <<<"{\"source\":$rename_suggestion_with_view,\"target\":$rename_suggestion_new_view}")" = '[]'

database -c 'DROP SCHEMA "Rename suggestion" CASCADE' >/dev/null 2>&1
database -c 'DROP ROLE rename_suggestion_reader' >/dev/null
echo 'PostgreSQL offline rename suggestions rejected ambiguous and unsupported matches and preserved table identities and data.'
