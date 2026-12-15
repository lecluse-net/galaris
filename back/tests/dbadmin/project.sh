# The project catalogue belongs to its administrators after installation.
test_project_catalogue() {
    local snapshot
    test "$(database -c "
        SELECT count(*) FROM public.privileges p
        JOIN public.privilege_lists l ON l.id=p.privilege_list_id
        JOIN public.role_privileges rp ON rp.privilege_id=p.id
        JOIN public.roles r ON r.id=rp.role_id
        WHERE l.translation_key='authorize.privilegeLists.defaults.project'
          AND r.code='admin' AND p.code IN (
              'PROJECT_ACCESS','PROJECT_ADMIN','PROJECT_COMMENT','PROJECT_CONFIG_EDIT','PROJECT_EDIT'
          )")" = 5
    test "$(database -c "
        SELECT string_agg(code, ',' ORDER BY position)
        FROM public.project_task_status")" = 'NEW,IN_PROGRESS,DONE,CLOSED'
    test "$(database -c "SELECT code FROM public.project_task_status WHERE is_default")" = NEW
    test "$(database -c "SELECT code FROM public.project_trackers WHERE is_default")" = task
    database <<'SQL' >/dev/null
UPDATE public.project_task_status SET label='Synthetic label' WHERE code='NEW';
UPDATE public.project_trackers SET is_default=false WHERE code='task';
UPDATE public.project_trackers SET is_default=true, label='Synthetic default' WHERE code='bug';
UPDATE public.project_trackers SET archived_at=now() WHERE code='support';
SQL
    snapshot="SELECT jsonb_build_array(
        (SELECT jsonb_agg(s ORDER BY id) FROM public.project_task_status s),
        (SELECT jsonb_agg(t ORDER BY id) FROM public.project_trackers t),
        (SELECT last_value FROM public.project_task_status_id_seq),
        (SELECT last_value FROM public.project_trackers_id_seq)
    )"
    local before
    before=$(database -c "$snapshot")
    [[ "$(dbadmin synchronize --mode test)" == *'"verdict":"converged"'*'"schema_changed":false'* ]]
    test "$(database -c "$snapshot")" = "$before"
    database <<'SQL' >/dev/null
UPDATE public.project_task_status SET label='task_status.new' WHERE code='NEW';
UPDATE public.project_trackers SET is_default=false, label='task_tracker.bug' WHERE code='bug';
UPDATE public.project_trackers SET is_default=true WHERE code='task';
UPDATE public.project_trackers SET archived_at=NULL WHERE code='support';
SQL
}

test_project_catalogue
database < back/tests/dbadmin/file-access.sql > /dev/null
