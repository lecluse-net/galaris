# Run against the disposable schema after the first real Rust synchronization.

test_default_privilege_lists() {
    local legacy_id canonical_id before rejected receipt_sequence

    test "$(database -c "
        SELECT string_agg(d.code, ',' ORDER BY d.code COLLATE \"C\")
        FROM public.privilege_list_defaults d JOIN public.privilege_lists l
          ON l.display_name=l.translation_key
          AND l.translation_key='authorize.privilegeLists.defaults.' || d.code
        WHERE d.initialized_at IS NOT NULL")" = 'administration,agentsTeams,discussion,documentsDatasets,filesDream,functionalSettings,goals,lab,mailCalendars,memoryTopics,plugins,processes,project,servicesSkills,usersAccess,workItemsExecution'
    test "$(database -c "
        SELECT string_agg(p.code || ':' || d.code, ',' ORDER BY p.code)
        FROM public.privileges p JOIN public.privilege_lists l ON l.id=p.privilege_list_id
        JOIN public.privilege_list_defaults d
          ON l.translation_key='authorize.privilegeLists.defaults.' || d.code
        WHERE p.code IN ('BROWSER_CONFIG_ACCESS','MAIL_ACCESS','PLUGIN_ACCESS','PROCESS_READ','TEAM_ACCESS')")" = 'BROWSER_CONFIG_ACCESS:functionalSettings,MAIL_ACCESS:mailCalendars,PLUGIN_ACCESS:plugins,PROCESS_READ:processes,TEAM_ACCESS:agentsTeams'

    legacy_id=$(database -c "SELECT id FROM public.privilege_lists
        WHERE display_name='authorize.privilegeLists.defaults.functionalSettings'")
    canonical_id=$(database -c "SELECT id FROM public.privilege_lists
        WHERE display_name='authorize.privilegeLists.defaults.mailCalendars'")
    database <<'SQL' >/dev/null
INSERT INTO public.privilege_lists(display_name)
VALUES ('Synthetic privilege category'), ('Mail & calendriers');
INSERT INTO public.privilege_list_defaults(code) VALUES ('syntheticUnrecognizedDefault');
UPDATE public.privilege_list_defaults SET initialized_at=NULL
WHERE code IN ('functionalSettings','mailCalendars','plugins');
DELETE FROM public.privilege_list_defaults WHERE code='goals';
DELETE FROM public.privilege_lists WHERE display_name IN
    ('authorize.privilegeLists.defaults.goals','authorize.privilegeLists.defaults.memoryTopics');
UPDATE public.privilege_lists SET display_name='Réglages par fonction', translation_key=NULL
WHERE display_name='authorize.privilegeLists.defaults.functionalSettings';
UPDATE public.privilege_lists SET display_name='Synthetic edited discussion', translation_key=NULL
WHERE display_name='authorize.privilegeLists.defaults.discussion';
UPDATE public.privileges SET privilege_list_id=(
    SELECT id FROM public.privilege_lists WHERE display_name='Synthetic privilege category'
) WHERE code IN ('LANGUAGE_CONFIG_ACCESS','PLUGIN_ACCESS','PLUGIN_EDIT','CHAT_ACCESS');
UPDATE public.privileges SET privilege_list_id=NULL
WHERE code IN ('CHAT_SEND','LANGUAGE_CONFIG_EDIT','MAIL_ACCESS');
INSERT INTO public.roles(code,display_name) VALUES ('rbac_category_fixture','Synthetic category grant');
INSERT INTO public.role_privileges(role_id,privilege_id)
SELECT r.id,p.id FROM public.roles r CROSS JOIN public.privileges p
WHERE r.code='rbac_category_fixture' AND p.code='PLUGIN_ACCESS';
CREATE SCHEMA rbac_category_fixture;
CREATE FUNCTION rbac_category_fixture.fail_goal_receipt() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'synthetic RBAC receipt failure' USING ERRCODE='RB001';
END;
$$;
CREATE TRIGGER rbac_category_fixture_receipt BEFORE UPDATE OF initialized_at ON public.privilege_list_defaults
FOR EACH ROW WHEN (NEW.code='goals' AND NEW.initialized_at IS NOT NULL)
EXECUTE FUNCTION rbac_category_fixture.fail_goal_receipt();
SQL

    privilege_list_snapshot() {
        database -c "
            SELECT md5(jsonb_build_array(
                (SELECT jsonb_agg(l ORDER BY l.id) FROM public.privilege_lists l),
                (SELECT jsonb_agg(d ORDER BY d.id) FROM public.privilege_list_defaults d),
                (SELECT jsonb_agg(p ORDER BY p.id) FROM public.privileges p)
            )::text)"
    }

    before=$(privilege_list_snapshot)
    if rejected=$(dbadmin synchronize --mode test 2>&1); then
        echo 'DbAdmin unexpectedly accepted a failed privilege category receipt.' >&2
        exit 1
    fi
    [[ "$rejected" == *'"verdict":"fatal"'* && "$rejected" == *'SQLSTATE RB001'* ]]
    test "$(privilege_list_snapshot)" = "$before"

    database -c 'DROP TRIGGER rbac_category_fixture_receipt ON public.privilege_list_defaults;
        DROP FUNCTION rbac_category_fixture.fail_goal_receipt();
        DROP SCHEMA rbac_category_fixture' >/dev/null
    [[ "$(dbadmin synchronize --mode test)" == *'"verdict":"converged"'* ]]
    test "$(database -c "SELECT id FROM public.privilege_lists
        WHERE display_name='authorize.privilegeLists.defaults.functionalSettings'
          AND translation_key=display_name")" = "$legacy_id"
    test "$(database -c "SELECT id FROM public.privilege_lists
        WHERE display_name='authorize.privilegeLists.defaults.mailCalendars'
          AND translation_key=display_name")" = "$canonical_id"
    test "$(database -c "SELECT count(*) FROM public.privilege_lists
        WHERE display_name='Mail & calendriers' AND translation_key IS NULL")" = 1
    test "$(database -c "
        SELECT count(*) FROM (VALUES
            ('CHAT_ACCESS','Synthetic privilege category'),
            ('CHAT_SEND',NULL),
            ('GOAL_ACCESS','authorize.privilegeLists.defaults.goals'),
            ('LANGUAGE_CONFIG_ACCESS','Synthetic privilege category'),
            ('LANGUAGE_CONFIG_EDIT','authorize.privilegeLists.defaults.functionalSettings'),
            ('MAIL_ACCESS','authorize.privilegeLists.defaults.mailCalendars'),
            ('PLUGIN_ACCESS','authorize.privilegeLists.defaults.plugins'),
            ('PLUGIN_EDIT','authorize.privilegeLists.defaults.plugins')
        ) expected(code,display_name) JOIN public.privileges p ON p.code=expected.code
        LEFT JOIN public.privilege_lists l ON l.id=p.privilege_list_id
        WHERE l.display_name IS NOT DISTINCT FROM expected.display_name")" = 8
    test "$(database -c "SELECT p.code FROM public.role_privileges rp
        JOIN public.roles r ON r.id=rp.role_id JOIN public.privileges p ON p.id=rp.privilege_id
        WHERE r.code='rbac_category_fixture'")" = PLUGIN_ACCESS
    test "$(database -c "SELECT count(*) FROM public.privilege_list_defaults WHERE initialized_at IS NOT NULL")" = 16
    test "$(database -c "SELECT initialized_at IS NULL FROM public.privilege_list_defaults
        WHERE code='syntheticUnrecognizedDefault'")" = t

    database <<'SQL' >/dev/null
UPDATE public.privileges SET privilege_list_id=(
    SELECT id FROM public.privilege_lists WHERE display_name='Synthetic privilege category'
) WHERE code='PLUGIN_ACCESS';
UPDATE public.privileges SET privilege_list_id=NULL WHERE code='PLUGIN_EDIT';
SQL
    before=$(privilege_list_snapshot)
    receipt_sequence=$(database -c 'SELECT last_value FROM public.privilege_list_defaults_id_seq')
    [[ "$(dbadmin synchronize --mode test)" == *'"verdict":"converged"'* ]]
    test "$(privilege_list_snapshot)" = "$before"
    test "$(database -c 'SELECT last_value FROM public.privilege_list_defaults_id_seq')" = "$receipt_sequence"
    test "$(database -c "SELECT count(*) FROM public.privilege_lists
        WHERE display_name='Synthetic edited discussion' AND translation_key IS NULL")" = 1
    test "$(database -c "SELECT count(*) FROM public.privilege_lists
        WHERE display_name='authorize.privilegeLists.defaults.memoryTopics'")" = 0

    database <<'SQL' >/dev/null
UPDATE public.privilege_lists
SET display_name='authorize.privilegeLists.defaults.discussion',
    translation_key='authorize.privilegeLists.defaults.discussion'
WHERE display_name='Synthetic edited discussion';
DELETE FROM public.privilege_lists WHERE display_name IN ('Synthetic privilege category','Mail & calendriers');
DELETE FROM public.privilege_list_defaults
WHERE code IN ('syntheticUnrecognizedDefault','discussion','functionalSettings','memoryTopics','plugins');
DELETE FROM public.roles WHERE code='rbac_category_fixture';
SQL
    [[ "$(dbadmin synchronize --mode test)" == *'"verdict":"converged"'* ]]
    echo 'Rust RBAC category initialization, transactional rollback, and replay passed.'
}

test_default_privilege_lists
unset -f test_default_privilege_lists privilege_list_snapshot
