# Run after the first Rust synchronization in the PostgreSQL test harness.

module_action_key=core.authorize.split_domain_privileges
module_action_checksum=explicit-capability-projection
module_action_attempts=$(database -c "SELECT attempts FROM public.dbadmin_actions WHERE key='$module_action_key'")

database <<'SQL' >/dev/null
ALTER TABLE public.roles DROP COLUMN domain_privileges_initialized_at;
INSERT INTO public.roles(code,display_name) VALUES
    ('module_action_legacy','Synthetic legacy role'),
    ('module_action_empty','Synthetic unrelated role');
INSERT INTO public.role_privileges(role_id,privilege_id)
SELECT r.id,p.id FROM public.roles r CROSS JOIN public.privileges p
WHERE r.code='module_action_legacy' AND p.code='MEMORY_ACCESS';
SQL

module_action_preview=$(dbadmin synchronize --mode test --dry-run)
[[ "$module_action_preview" == *'"schema_changed":true'* && "$module_action_preview" != *'"actions":'* ]]
test "$(database -c "SELECT count(*) FROM information_schema.columns
    WHERE table_schema='public' AND table_name='roles' AND column_name='domain_privileges_initialized_at'")" = 0

module_action_run=$(dbadmin synchronize --mode test)
[[ "$module_action_run" == *'"verdict":"converged"'* &&
   "$module_action_run" == *"\"key\":\"$module_action_key\",\"phase\":\"after_dataset\",\"status\":\"applied\""* ]]
module_action_grants() {
    local role=${1:-module_action_legacy}
    database -c "SELECT string_agg(p.code,',' ORDER BY p.code)
        FROM public.roles r JOIN public.role_privileges rp ON rp.role_id=r.id
        JOIN public.privileges p ON p.id=rp.privilege_id
        WHERE r.code='$role'"
}
test "$(module_action_grants)" = CONTACT_ACCESS,FILE_ACCESS,FILE_INDEX_ACCESS,MEMORY_ACCESS
test "$(database -c "SELECT count(*) FROM public.roles r JOIN public.role_privileges rp ON rp.role_id=r.id
    WHERE r.code='module_action_empty'")" = 0
test "$(database -c "SELECT concat_ws('|',phase,checksum,status,attempts) FROM public.dbadmin_actions
    WHERE key='$module_action_key'")" = "after_dataset|$module_action_checksum|applied|$((module_action_attempts + 1))"

database <<'SQL' >/dev/null
DELETE FROM public.role_privileges rp USING public.roles r, public.privileges p
WHERE rp.role_id=r.id AND rp.privilege_id=p.id AND r.code='module_action_legacy' AND p.code='FILE_ACCESS';
SQL
module_action_run=$(dbadmin synchronize --mode test)
[[ "$module_action_run" == *'"verdict":"converged"'* && "$module_action_run" != *'"actions":'* ]]
test "$(module_action_grants)" = CONTACT_ACCESS,FILE_INDEX_ACCESS,MEMORY_ACCESS

database <<'SQL' >/dev/null
UPDATE public.roles SET domain_privileges_initialized_at=NULL WHERE code='module_action_legacy';
UPDATE public.dbadmin_actions SET status='failed' WHERE key='core.authorize.split_domain_privileges';
CREATE FUNCTION public.module_action_fixture_failure() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'synthetic module action failure' USING ERRCODE = 'GX001';
END;
$$;
CREATE TRIGGER module_action_fixture_failure BEFORE UPDATE OF domain_privileges_initialized_at ON public.roles
FOR EACH ROW WHEN (OLD.code='module_action_legacy' AND NEW.domain_privileges_initialized_at IS NOT NULL)
EXECUTE FUNCTION public.module_action_fixture_failure();
SQL
if module_action_failed=$(dbadmin synchronize --mode test 2>&1); then
    echo 'DbAdmin unexpectedly accepted a failed module action.' >&2
    exit 1
fi
[[ "$module_action_failed" == *'"verdict":"fatal"'* &&
   "$module_action_failed" == *'SQLSTATE GX001'* ]]
test "$(module_action_grants)" = CONTACT_ACCESS,FILE_INDEX_ACCESS,MEMORY_ACCESS
test "$(database -c "SELECT count(*) FROM public.dbadmin_issues
    WHERE phase='after_dataset' AND object_name='$module_action_key' AND fatal
      AND message LIKE '%SQLSTATE GX001%'")" = 1
test "$(database -c "SELECT tgenabled FROM pg_trigger
    WHERE tgrelid='public.roles'::regclass AND tgname='module_action_fixture_failure'")" = O
database -c 'DROP TRIGGER module_action_fixture_failure ON public.roles;
    DROP FUNCTION public.module_action_fixture_failure()' >/dev/null
module_action_run=$(dbadmin synchronize --mode test)
[[ "$module_action_run" == *'"verdict":"converged"'* && "$module_action_run" == *'"schema_changed":false'* &&
   "$module_action_run" == *'"actions":'* ]]
test "$(module_action_grants)" = CONTACT_ACCESS,FILE_ACCESS,FILE_INDEX_ACCESS,MEMORY_ACCESS

database -c "UPDATE public.dbadmin_actions SET status='failed', checksum='incompatible-test'
    WHERE key='$module_action_key'" >/dev/null
if module_action_rejected=$(dbadmin synchronize --mode test 2>&1); then
    echo 'DbAdmin unexpectedly accepted an incompatible unfinished action.' >&2
    exit 1
fi
[[ "$module_action_rejected" == *'"verdict":"fatal"'* && "$module_action_rejected" == *'incompatible checksum'* ]]
test "$(database -c "SELECT status || '|' || checksum FROM public.dbadmin_actions
    WHERE key='$module_action_key'")" = 'failed|incompatible-test'
test "$(module_action_grants)" = CONTACT_ACCESS,FILE_ACCESS,FILE_INDEX_ACCESS,MEMORY_ACCESS

database -c "UPDATE public.dbadmin_actions SET status='applied', checksum='$module_action_checksum'
    WHERE key='$module_action_key';
    DELETE FROM public.roles WHERE code IN ('module_action_legacy','module_action_empty')" >/dev/null
echo 'PostgreSQL model-action dry-run, privilege projection, rollback, pending recovery and checksum guard passed.'

database <<'SQL' >/dev/null
ALTER TABLE public.roles DROP COLUMN domain_privileges_initialized_at, DROP COLUMN functional_isolation_initialized_at;
INSERT INTO public.roles(code,display_name) VALUES ('module_action_direct','Synthetic direct upgrade');
INSERT INTO public.role_privileges(role_id,privilege_id)
SELECT r.id,p.id FROM public.roles r CROSS JOIN public.privileges p
WHERE r.code='module_action_direct' AND p.code IN ('PARAMS_EDIT','TASK_ACCESS');
SQL
module_functional_run=$(dbadmin synchronize --mode test)
[[ "$module_functional_run" == *'"verdict":"converged"'* &&
   "$module_functional_run" == *'"key":"core.authorize.functional_isolation","phase":"after_dataset","status":"applied"'* &&
   "$module_functional_run" == *'"key":"core.authorize.split_domain_privileges"'* ]]
test "$(database -c "SELECT domain_privileges_initialized_at IS NOT NULL AND functional_isolation_initialized_at IS NOT NULL
    FROM public.roles WHERE code='module_action_direct'")" = t
test "$(module_action_grants module_action_direct)" = 'AUDIO_CONFIG_EDIT,BROWSER_CONFIG_EDIT,CONVERSATION_ACCESS,DASHBOARD_ACCESS,DREAM_ACCESS,DREAM_CONFIG_ACCESS,DREAM_EDIT,GOAL_CONFIG_EDIT,HARNESS_CONFIG_EDIT,INSTRUCTION_CONFIG_EDIT,JANUS_CONFIG_EDIT,LANGUAGE_CONFIG_EDIT,LLM_CALL_ACCESS,LLM_PROFILE_EDIT,LOG_CONFIG_EDIT,MEMORY_CONFIG_EDIT,MESSAGING_CONFIG_EDIT,PARAMS_EDIT,PROCESS_CONFIG_EDIT,SEARCH_CONFIG_EDIT,TASK_ACCESS,TASK_CONFIG_EDIT,VOICE_CONFIG_EDIT,VOICE_HISTORY_ACCESS'

database <<'SQL' >/dev/null
ALTER TABLE public.roles DROP COLUMN functional_isolation_initialized_at;
INSERT INTO public.roles(code,display_name,domain_privileges_initialized_at)
VALUES ('module_action_between','Synthetic previously upgraded role',clock_timestamp());
INSERT INTO public.role_privileges(role_id,privilege_id)
SELECT r.id,p.id FROM public.roles r CROSS JOIN public.privileges p
WHERE r.code='module_action_between' AND p.code IN ('PARAMS_ACCESS','PARAMS_EDIT');
SQL
module_functional_run=$(dbadmin synchronize --mode test)
[[ "$module_functional_run" == *'"verdict":"converged"'* &&
   "$module_functional_run" == *'"key":"core.authorize.functional_isolation","phase":"after_dataset","status":"applied"'* &&
   "$module_functional_run" != *'"key":"core.authorize.split_domain_privileges"'* ]]
test "$(database -c "SELECT checksum FROM public.dbadmin_actions WHERE key='core.authorize.functional_isolation'")" = functional-read-write-domains
module_functional_expected='AUDIO_CONFIG_ACCESS,AUDIO_CONFIG_EDIT,BROWSER_CONFIG_ACCESS,BROWSER_CONFIG_EDIT,DREAM_CONFIG_ACCESS,GOAL_CONFIG_ACCESS,GOAL_CONFIG_EDIT,INSTRUCTION_CONFIG_ACCESS,INSTRUCTION_CONFIG_EDIT,JANUS_CONFIG_ACCESS,JANUS_CONFIG_EDIT,LANGUAGE_CONFIG_ACCESS,LANGUAGE_CONFIG_EDIT,LOG_CONFIG_ACCESS,LOG_CONFIG_EDIT,MEMORY_CONFIG_ACCESS,MEMORY_CONFIG_EDIT,MESSAGING_CONFIG_ACCESS,MESSAGING_CONFIG_EDIT,PARAMS_ACCESS,PARAMS_EDIT,PROCESS_CONFIG_ACCESS,PROCESS_CONFIG_EDIT,SEARCH_CONFIG_ACCESS,SEARCH_CONFIG_EDIT,TASK_CONFIG_ACCESS,TASK_CONFIG_EDIT,VOICE_CONFIG_ACCESS,VOICE_CONFIG_EDIT'
test "$(module_action_grants module_action_between)" = "$module_functional_expected"

database <<'SQL' >/dev/null
DELETE FROM public.role_privileges rp USING public.roles r, public.privileges p
WHERE rp.role_id=r.id AND rp.privilege_id=p.id AND r.code='module_action_between' AND p.code='LANGUAGE_CONFIG_EDIT';
INSERT INTO public.roles(code,display_name,domain_privileges_initialized_at,functional_isolation_initialized_at)
VALUES ('module_action_explicit','Synthetic explicit new role',clock_timestamp(),clock_timestamp());
INSERT INTO public.role_privileges(role_id,privilege_id)
SELECT r.id,p.id FROM public.roles r CROSS JOIN public.privileges p
WHERE r.code='module_action_explicit' AND p.code='PARAMS_EDIT';
SQL
module_functional_run=$(dbadmin synchronize --mode test)
[[ "$module_functional_run" == *'"verdict":"converged"'* && "$module_functional_run" != *'"actions":'* ]]
test "$(module_action_grants module_action_between)" = "${module_functional_expected/LANGUAGE_CONFIG_EDIT,/}"
test "$(module_action_grants module_action_explicit)" = PARAMS_EDIT
database -c "DELETE FROM public.roles WHERE code IN ('module_action_direct','module_action_between','module_action_explicit')" >/dev/null
echo 'PostgreSQL direct and staged upgrades across both authorization splits preserve revoked and explicit privileges.'
