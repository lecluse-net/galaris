# Run after the first Rust synchronization. Induce DDL drift through a real dataset.
dbadmin_final_default() {
    database -c "SELECT column_default FROM information_schema.columns
        WHERE table_schema='public' AND table_name='users' AND column_name='document_open_mode'"
}
dbadmin_final_actions() {
    database -c "SELECT md5(COALESCE(string_agg(to_jsonb(a)::text, '|' ORDER BY key), ''))
        FROM public.dbadmin_actions a"
}

dbadmin_final_default_before=$(dbadmin_final_default)
dbadmin_final_actions_before=$(dbadmin_final_actions)
test -n "$dbadmin_final_default_before"
database <<'SQL' >/dev/null
CREATE SCHEMA protocol_dbadmin_final;
CREATE TABLE protocol_dbadmin_final.saved_parameter AS
SELECT * FROM public.params WHERE name='AUTH_SECRET_KEY';
CREATE FUNCTION protocol_dbadmin_final.drift() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    ALTER TABLE public.users ALTER COLUMN document_open_mode DROP DEFAULT;
    RETURN NEW;
END;
$$;
CREATE TRIGGER dbadmin_final_drift AFTER INSERT ON public.params
FOR EACH ROW WHEN (NEW.name='AUTH_SECRET_KEY') EXECUTE FUNCTION protocol_dbadmin_final.drift();
DELETE FROM public.params WHERE name='AUTH_SECRET_KEY';
SQL
test "$(database -c 'SELECT count(*) FROM protocol_dbadmin_final.saved_parameter')" = 1

dbadmin_final_status=0
dbadmin_final_report=$(dbadmin synchronize --mode test 2>&1) || dbadmin_final_status=$?
if [[ "$dbadmin_final_status" != 1 || "$dbadmin_final_report" != *'"verdict":"fatal"'* ||
      "$dbadmin_final_report" != *'PostgreSQL schema did not converge'* ||
      "$dbadmin_final_report" != *'public.users.document_open_mode'* ]]; then
    printf 'DbAdmin did not reject final schema drift (status %s): %s\n' \
        "$dbadmin_final_status" "$dbadmin_final_report" >&2
    exit 1
fi
test "$(dbadmin_final_default)" = "$dbadmin_final_default_before"
test "$(dbadmin_final_actions)" = "$dbadmin_final_actions_before"
test "$(database -c "SELECT count(*) FROM public.params WHERE name='AUTH_SECRET_KEY'")" = 0
test "$(database -c "SELECT EXISTS (SELECT FROM public.dbadmin_issues i JOIN public.dbadmin_runs r ON r.id=i.run_id
    WHERE i.fatal AND i.message LIKE '%public.users.document_open_mode%'
    AND r.id=(SELECT id FROM public.dbadmin_runs ORDER BY started_at DESC LIMIT 1))")" = t

database <<'SQL' >/dev/null
DROP TRIGGER dbadmin_final_drift ON public.params;
INSERT INTO public.params SELECT * FROM protocol_dbadmin_final.saved_parameter;
DROP SCHEMA protocol_dbadmin_final CASCADE;
SQL
dbadmin_final_report=$(dbadmin synchronize --mode test)
[[ "$dbadmin_final_report" == *'"verdict":"converged"'* &&
   "$dbadmin_final_report" == *'"schema_changed":false'* ]]

database -c 'CREATE DATABASE dbadmin_empty_journal' >/dev/null
database -d dbadmin_empty_journal -c 'CREATE TABLE public.dbadmin_runs (
    id uuid, mode text, verdict text, started_at timestamptz, finished_at timestamptz, summary jsonb)' >/dev/null
dbadmin_final_status=0
dbadmin_final_report=$("${compose[@]}" exec -T -e POSTGRES_DB=dbadmin_empty_journal \
    backend galaris-backend dbadmin status --latest 2>&1) || dbadmin_final_status=$?
test "$dbadmin_final_status" = 1
[[ "$dbadmin_final_report" == *'No DbAdmin run has been persisted yet'* ]]
test "$(database -d dbadmin_empty_journal -c 'SELECT count(*) FROM public.dbadmin_runs')" = 0
database -c 'DROP DATABASE dbadmin_empty_journal' >/dev/null
echo 'PostgreSQL final catalogue verification rejected drift, rolled back dataset and actions, and reported an empty status journal.'
