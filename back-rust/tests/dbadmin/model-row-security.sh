# Run inside the DbAdmin PostgreSQL test harness with its database and dbadmin helpers.

(
work=$("${compose[@]}" exec -T backend mktemp -d /dataset-generated/model-row-security.XXXXXX)
trap '"${compose[@]}" exec -T backend rm -rf "$work"' EXIT
database -c 'CREATE DATABASE dbadmin_model_row_security_test' >/dev/null
model_rls_database() {
    database -d dbadmin_model_row_security_test "$@"
}
model_rls_dbadmin() {
    "${compose[@]}" exec -T -e POSTGRES_DB=dbadmin_model_row_security_test backend galaris-backend dbadmin "$@"
}
"${compose[@]}" exec -T backend sh -c 'cat > "$1"' _ "$work/params.json" <<<'{
  "schema":"public",
  "table":"params",
  "explicit":true,
  "table_dependencies":true
}'
model=$(model_rls_dbadmin ddl models)
target=$(model_rls_dbadmin ddl filter - "$work/params.json" <<<"$model")
[[ "$target" == *'"preserve": true'*'"exact_scope": true'* ]]
[[ "$target" != *'"users": {'* ]]
model_rls_dbadmin ddl apply - <<<"$target" >/dev/null
model_rls_database <<'SQL' >/dev/null
CREATE ROLE protocol_model_rls_reader NOLOGIN;
INSERT INTO public.params(name, value) VALUES ('protocol_model_rls_secret','synthetic');
CREATE POLICY protocol_model_rls_external ON public.params AS PERMISSIVE FOR SELECT
  TO protocol_model_rls_reader USING (name <> 'protocol_model_rls_secret');
GRANT USAGE ON SCHEMA public TO protocol_model_rls_reader;
GRANT SELECT ON public.params TO protocol_model_rls_reader;
ALTER TABLE public.params ENABLE ROW LEVEL SECURITY;
ALTER TABLE public.params FORCE ROW LEVEL SECURITY;
SQL
flags="SELECT relrowsecurity, relforcerowsecurity FROM pg_class WHERE oid = 'public.params'::regclass"
policy="SELECT oid FROM pg_policy WHERE polrelid = 'public.params'::regclass
  AND polname = 'protocol_model_rls_external'"
visible="SET ROLE protocol_model_rls_reader;
  SELECT count(*) FROM public.params WHERE name = 'protocol_model_rls_secret'"
old_policy=$(model_rls_database -c "$policy")
test "$(model_rls_database -c "$flags")" = 't|t'
test "$(model_rls_database -q -c "$visible")" = 0
[[ "$(model_rls_dbadmin ddl diff - <<<"$target")" == *'"steps": []'* ]]
[[ "$(model_rls_dbadmin ddl apply - --prune <<<"$target")" == *'"steps": []'* ]]
test "$(model_rls_database -c "$flags")" = 't|t'
test "$(model_rls_database -c "$policy")" = "$old_policy"
test "$(model_rls_database -q -c "$visible")" = 0

# Historical JSON snapshots omit the default disabled state. A snapshot
# with that omission remains an explicit request to disable both flags.
legacy=$(model_rls_database -v "doc=$target" <<'SQL'
SELECT :'doc'::jsonb #- ARRAY['schemas', 'public', 'tables', 'params', 'row_security'];
SQL
)
legacy_diff=$(model_rls_dbadmin ddl diff - <<<"$legacy")
[[ "$legacy_diff" == *'DISABLE ROW LEVEL SECURITY'* && "$legacy_diff" == *'NO FORCE ROW LEVEL SECURITY'* ]]
model_rls_dbadmin ddl apply - <<<"$legacy" >/dev/null
test "$(model_rls_database -c "$flags")" = 'f|f'
test "$(model_rls_database -c "$policy")" = "$old_policy"
test "$(model_rls_database -q -c "$visible")" = 1
[[ "$(model_rls_dbadmin ddl apply - <<<"$legacy")" == *'"steps": []'* ]]
model_rls_database <<'SQL' >/dev/null
DROP POLICY protocol_model_rls_external ON public.params;
DELETE FROM public.params WHERE name = 'protocol_model_rls_secret';
DROP OWNED BY protocol_model_rls_reader;
DROP ROLE protocol_model_rls_reader;
SQL
database -c 'DROP DATABASE dbadmin_model_row_security_test' >/dev/null
echo 'PostgreSQL model DDL preserves externally managed row security through filtering, diff and replay.'
)
