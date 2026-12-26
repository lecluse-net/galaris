# Run after the first Rust synchronization. Induce DDL drift through a real dataset.
dbadmin_final_default() {
    database -c "SELECT column_default FROM information_schema.columns
        WHERE table_schema='public' AND table_name='users' AND column_name='document_open_mode'"
}


dbadmin_final_default_before=$(dbadmin_final_default)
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

dbadmin_final_report=$(dbadmin synchronize --mode test)
[[ "$dbadmin_final_report" == *'"verdict":"converged"'* && "$dbadmin_final_report" == *'"schema_changed":true'* ]]
test "$(dbadmin_final_default)" = "$dbadmin_final_default_before"
test "$(database -c "SELECT count(*) FROM public.params WHERE name='AUTH_SECRET_KEY'")" = 1

database <<'SQL' >/dev/null
DROP TRIGGER dbadmin_final_drift ON public.params;
DELETE FROM public.params WHERE name='AUTH_SECRET_KEY';
INSERT INTO public.params SELECT * FROM protocol_dbadmin_final.saved_parameter;
DROP SCHEMA protocol_dbadmin_final CASCADE;
SQL
dbadmin_final_report=$(dbadmin synchronize --mode test)
[[ "$dbadmin_final_report" == *'"verdict":"converged"'* &&
   "$dbadmin_final_report" == *'"schema_changed":false'* ]]

# An upgrade removes legacy state atomically, even with no model delta.
no_dbadmin_state() {
    test "$(database -c "SELECT to_regnamespace('galaris_migration') IS NULL
        AND to_regclass('public.dbadmin_runs') IS NULL
        AND to_regclass('public.dbadmin_issues') IS NULL
        AND to_regclass('public.dbadmin_actions') IS NULL
        AND to_regclass('public.dbadmin_action_revisions') IS NULL")" = t
}
no_dbadmin_state
database <<'SQL' >/dev/null
CREATE TABLE public.dbadmin_runs(id uuid PRIMARY KEY);
CREATE TABLE public.dbadmin_issues(id serial PRIMARY KEY, run_id uuid REFERENCES public.dbadmin_runs);
CREATE TABLE public.dbadmin_actions(key text PRIMARY KEY);
CREATE TABLE public.dbadmin_action_revisions(id serial PRIMARY KEY, action_key text REFERENCES public.dbadmin_actions);
INSERT INTO public.dbadmin_actions VALUES ('unknown');
CREATE SCHEMA galaris_migration;
CREATE TABLE galaris_migration.video_output_settings(id serial PRIMARY KEY);
CREATE TABLE galaris_migration.other_archive(id integer REFERENCES galaris_migration.video_output_settings);
ALTER TABLE public.users ADD COLUMN local_label text DEFAULT 'kept';
CREATE INDEX local_label_idx ON public.users(local_label);
ALTER TABLE public.users ALTER COLUMN document_open_mode DROP DEFAULT;
SQL
report=$(dbadmin synchronize --mode test --dry-run)
[[ "$report" == *'"schema_changed":true'* ]]
test "$(database -c "SELECT key FROM public.dbadmin_actions")" = unknown
report=$(dbadmin synchronize --mode test)
[[ "$report" == *'"verdict":"converged"'* && "$report" == *'"schema_changed":true'* ]]
no_dbadmin_state
test "$(dbadmin_final_default)" = "$dbadmin_final_default_before"
test "$(database -c "SELECT to_regclass('public.local_label_idx') IS NOT NULL")" = t
dbadmin verify-online
database -c 'ALTER TABLE public.users DROP COLUMN local_label' >/dev/null
report=$(dbadmin synchronize --mode test)
[[ "$report" == *'"schema_changed":false'* ]]
no_dbadmin_state
echo 'PostgreSQL removed obsolete state, repaired dataset DDL and preserved local additions.'
