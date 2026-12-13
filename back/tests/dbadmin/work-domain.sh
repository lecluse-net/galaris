# Run inside the DbAdmin PostgreSQL test harness with its database and compose helpers.

database -c 'CREATE DATABASE rust_work_upgrade' >/dev/null
work_database() {
    database -d rust_work_upgrade "$@"
}
work_dbadmin() {
    "${compose[@]}" exec -T -e POSTGRES_DB=rust_work_upgrade backend galaris-backend dbadmin "$@"
}
work_dbadmin synchronize --mode test >/dev/null
work_seed_service=$(work_database -c "SELECT id FROM public.services WHERE code IN ('task','work')")
work_database <<'SQL' >/dev/null
INSERT INTO public.work (id,label,status,ai,cost,data)
VALUES ('00000000-0000-4000-8000-000000003401','Synthetic Work upgrade','SUCCESS',true,0,
        '{"source_task_id":"00000000-0000-4000-8000-000000003401",
          "uri":"galaris://task/00000000-0000-4000-8000-000000003401",
          "resolved_by_task_id":"00000000-0000-4000-8000-000000003411",
          "delivery_recovery":{"child_task_id":"00000000-0000-4000-8000-000000003412"},
          "tool_result":{"child_task_id":"synthetic external identifier"}}');
INSERT INTO public.work_attempts (id,work_id,attempt_number,phase,status,worker_id,lease_token)
VALUES ('00000000-0000-4000-8000-000000003402','00000000-0000-4000-8000-000000003401',1,'EXEC','SUCCESS',
        'synthetic','00000000-0000-4000-8000-000000003403');
-- Current runtimes already install Work. Turn that fixture back into Task in
-- place, keeping its identity and configured scope. Older test images may not
-- install either Service yet.
WITH legacy AS (
    UPDATE public.services SET code='task',label='Task',
        work_config='{"label":"Synthetic template","objective":"<p>Keep this template.</p>"}'
    WHERE code IN ('task','work') AND NOT can_disable RETURNING id
)
INSERT INTO public.services (code,label,description,connection_schema,can_disable,work_config)
SELECT 'task','Task','Synthetic Work Service','{}',false,
       '{"label":"Synthetic template","objective":"<p>Keep this template.</p>"}'
WHERE NOT EXISTS (SELECT FROM legacy)
  AND NOT EXISTS (SELECT FROM public.services WHERE code IN ('task','work'));
WITH owner AS (
    INSERT INTO public.users (email,hashed_password,is_active)
    VALUES ('service-work-naming@example.invalid','synthetic',true) RETURNING id
), title AS (
    INSERT INTO public.titles (label,gender) VALUES ('Service Work naming fixture','N') RETURNING id
), agent AS (
    INSERT INTO public.agents (code,first_name,last_name,user_id,title_id)
    SELECT 'service_work_naming_fixture','Synthetic','Migration',owner.id,title.id FROM owner,title
    RETURNING id
)
INSERT INTO public.service_work_mcp_receipts (id,work_id,agent_id,operation_uuid,tool_name,acknowledged)
SELECT '00000000-0000-4000-8000-000000003404','00000000-0000-4000-8000-000000003401',id,
       '00000000-0000-4000-8000-000000003405','synthetic_service_function',false FROM agent;
WITH account AS (
    INSERT INTO public.connections (service_id,agent_id,active)
    SELECT s.id,a.id,true FROM public.services s CROSS JOIN public.agents a
    WHERE s.code='task' AND a.code='service_work_naming_fixture' RETURNING id
)
INSERT INTO public.connection_params (connection_id,param_name,param_value)
SELECT id,'services.management_scope','team' FROM account;
INSERT INTO public.roles (code,display_name) VALUES ('work-upgrade-fixture','Synthetic Work role');
INSERT INTO public.role_privileges (role_id,privilege_id)
SELECT r.id,p.id FROM public.roles r CROSS JOIN public.privileges p
WHERE r.code='work-upgrade-fixture' AND p.code='WORK_ACCESS';
-- Reconstruct the legacy installation before introducing the competing
-- destination in the explicit conflict case below.
DELETE FROM public.params WHERE name IN ('WORK_AGENT_MAX_REQUESTS','ai.work-objective-system-prompt');
INSERT INTO public.params (name,value,default_digest) VALUES
    ('TASK_AGENT_MAX_REQUESTS','135',NULL),
    ('ai.task-objective-system-prompt','Synthetic administrator prompt',repeat('0',64)),
    ('vendor.task.window','Unrelated value',NULL),
    ('vendor.work.window','Existing unrelated value',NULL),
    ('VENDOR_TASK_LIMIT','42',NULL);
UPDATE public.privileges SET code='TASK_ACCESS' WHERE code='WORK_ACCESS';
ALTER TYPE public.workstatus RENAME TO taskstatus;
ALTER TABLE public.work RENAME TO tasks;
ALTER INDEX public.ix_work_agent_id RENAME TO ix_tasks_agent_id;
ALTER TABLE public.work_attempts RENAME COLUMN work_id TO task_id;
ALTER TABLE public.work_attempts RENAME TO task_attempts;
-- Historical usage references used task_id with tasks. PostgreSQL follows
-- the renamed parent by OID but does not rename the referencing column.
ALTER TABLE public.memory_usages RENAME COLUMN work_id TO task_id;
ALTER INDEX public.ix_memory_usages_work_id RENAME TO ix_memory_usages_task_id;
ALTER TABLE public.services RENAME COLUMN work_config TO task_config;
ALTER TABLE public.service_work_mcp_receipts RENAME COLUMN work_id TO task_id;
ALTER INDEX public.ix_service_work_mcp_receipts_agent_id RENAME TO ix_service_task_mcp_receipts_agent_id;
ALTER TABLE public.service_work_mcp_receipts RENAME TO service_task_mcp_receipts;
CREATE TABLE public.work (id integer PRIMARY KEY);
INSERT INTO public.work VALUES (41);
SQL
work_legacy_oids=$(work_database -c "SELECT 'public.tasks'::regclass::oid, 'public.task_attempts'::regclass::oid,
    'public.taskstatus'::regtype::oid, 'public.ix_tasks_agent_id'::regclass::oid,
    'public.service_task_mcp_receipts'::regclass::oid, 'public.ix_service_task_mcp_receipts_agent_id'::regclass::oid,
    'public.ix_memory_usages_task_id'::regclass::oid")
work_service=$(work_database -c "SELECT id FROM public.services WHERE code='task'")
[[ -n "$work_service" && ( -z "$work_seed_service" || "$work_service" = "$work_seed_service" ) ]]
test "$(work_database -c "SELECT count(*) FROM public.services WHERE code='work'")" = 0
work_account=$(work_database -c "SELECT c.id,p.id,p.param_value
    FROM public.connections c JOIN public.connection_params p ON p.connection_id=c.id
    WHERE c.service_id=$work_service AND p.param_name='services.management_scope'")
[[ "$work_account" == *'|team' ]]
work_grant=$(work_database -c "SELECT id FROM public.privileges WHERE code='TASK_ACCESS'")
if work_conflict=$(work_dbadmin synchronize --mode test 2>&1); then
    echo 'DbAdmin unexpectedly accepted conflicting Work tables.' >&2
    return 1
fi
[[ "$work_conflict" == *'"verdict":"fatal"'* && "$work_conflict" == *'SQLSTATE 42P07'* ]]
test "$(work_database -c 'SELECT id FROM public.work')" = 41
test "$(work_database -c "SELECT count(*) FROM public.tasks WHERE status='SUCCESS'")" = 1
test "$(work_database -c "SELECT NOT acknowledged FROM public.service_task_mcp_receipts
    WHERE id='00000000-0000-4000-8000-000000003404'")" = t
work_database -c 'DROP TABLE public.work' >/dev/null
work_preview=$(work_dbadmin synchronize --mode test --dry-run)
[[ "$work_preview" == *'"schema_projections":["app.work.rename_persisted_domain"]'* ]]
test "$(work_database -c "SELECT id FROM public.services WHERE code='task'")" = "$work_service"
test "$(work_database -c "SELECT to_regclass('public.work') IS NULL")" = t
test "$(work_database -c "SELECT to_regclass('public.service_work_mcp_receipts') IS NULL
    AND EXISTS (SELECT FROM public.service_task_mcp_receipts WHERE NOT acknowledged)")" = t
work_database -c "INSERT INTO public.services (code,label,description,connection_schema,can_disable)
    VALUES ('work','Conflicting Work','Synthetic collision','{}',false)" >/dev/null
if work_service_conflict=$(work_dbadmin synchronize --mode test 2>&1); then
    echo 'DbAdmin unexpectedly accepted conflicting Work Service identities.' >&2
    return 1
fi
[[ "$work_service_conflict" == *'"verdict":"fatal"'* && "$work_service_conflict" == *'SQLSTATE 23505'* ]]
test "$(work_database -c "SELECT to_regclass('public.work') IS NULL AND
    EXISTS (SELECT FROM public.services WHERE id=$work_service AND code='task') AND
    EXISTS (SELECT FROM public.services WHERE code='work' AND label='Conflicting Work')")" = t
work_database -c "DELETE FROM public.services WHERE code='work' AND label='Conflicting Work'" >/dev/null
work_database -c "INSERT INTO public.params(name,value) VALUES ('WORK_AGENT_MAX_REQUESTS','150')
    ON CONFLICT(name) DO UPDATE SET value=excluded.value" >/dev/null
if work_param_conflict=$(work_dbadmin synchronize --mode test 2>&1); then
    echo 'DbAdmin unexpectedly accepted conflicting Work settings.' >&2
    return 1
fi
[[ "$work_param_conflict" == *'"verdict":"fatal"'* && "$work_param_conflict" == *'SQLSTATE 23505'* ]]
test "$(work_database -c "SELECT to_regclass('public.work') IS NULL AND
    EXISTS (SELECT FROM public.params WHERE name='TASK_AGENT_MAX_REQUESTS' AND value='135') AND
    EXISTS (SELECT FROM public.params WHERE name='WORK_AGENT_MAX_REQUESTS' AND value='150')")" = t
work_database -c "DELETE FROM public.params WHERE name='WORK_AGENT_MAX_REQUESTS'" >/dev/null
work_upgraded=$(work_dbadmin synchronize --mode test)
[[ "$work_upgraded" == *'"verdict":"converged"'* && "$work_upgraded" == *'"key":"app.work.rename_persisted_domain","phase":"before_expand","status":"applied"'* ]]
test "$(work_database -c "SELECT 'public.work'::regclass::oid, 'public.work_attempts'::regclass::oid,
    'public.workstatus'::regtype::oid, 'public.ix_work_agent_id'::regclass::oid,
    'public.service_work_mcp_receipts'::regclass::oid, 'public.ix_service_work_mcp_receipts_agent_id'::regclass::oid,
    'public.ix_memory_usages_work_id'::regclass::oid")" = "$work_legacy_oids"
test "$(work_database -c "SELECT w.status,w.data->>'source_work_id',w.data->>'uri',a.attempt_number
    FROM public.work w JOIN public.work_attempts a ON a.work_id=w.id")" = \
    'SUCCESS|00000000-0000-4000-8000-000000003401|galaris://work/00000000-0000-4000-8000-000000003401|1'
test "$(work_database -c "SELECT id FROM public.services WHERE code='work'")" = "$work_service"
test "$(work_database -c "SELECT c.id,p.id,p.param_value
    FROM public.connections c JOIN public.connection_params p ON p.connection_id=c.id
    WHERE c.service_id=$work_service AND p.param_name='services.management_scope'")" = "$work_account"
test "$(work_database <<'SQL'
SELECT work_config='{"label":"Synthetic template","objective":"<p>Keep this template.</p>"}'::jsonb
    FROM public.services WHERE code='work';
SQL
)" = t
test "$(work_database -c "SELECT r.work_id,a.code,r.operation_uuid,r.tool_name,r.acknowledged
    FROM public.service_work_mcp_receipts r JOIN public.agents a ON r.agent_id=a.id
    WHERE r.id='00000000-0000-4000-8000-000000003404'")" = \
    '00000000-0000-4000-8000-000000003401|service_work_naming_fixture|00000000-0000-4000-8000-000000003405|synthetic_service_function|f'
test "$(work_database -c "SELECT p.id FROM public.role_privileges rp JOIN public.roles r ON r.id=rp.role_id
    JOIN public.privileges p ON p.id=rp.privilege_id WHERE r.code='work-upgrade-fixture' AND p.code='WORK_ACCESS'")" = "$work_grant"
test "$(work_database -c "SELECT value FROM public.params WHERE name='WORK_AGENT_MAX_REQUESTS'")" = 135
test "$(work_database -c "SELECT count(*) FROM public.params WHERE
    (name='vendor.task.window' AND value='Unrelated value') OR
    (name='vendor.work.window' AND value='Existing unrelated value') OR
    (name='VENDOR_TASK_LIMIT' AND value='42') OR
    (name='ai.work-objective-system-prompt' AND value='Synthetic administrator prompt' AND default_digest=repeat('0',64))")" = 4
test "$(work_database -c "SELECT data->>'resolved_by_work_id',
    data#>>'{delivery_recovery,child_work_id}',data#>>'{tool_result,child_task_id}'
    FROM public.work WHERE id='00000000-0000-4000-8000-000000003401'")" = \
    '00000000-0000-4000-8000-000000003411|00000000-0000-4000-8000-000000003412|synthetic external identifier'
work_second=$(work_dbadmin synchronize --mode test)
[[ "$work_second" == *'"verdict":"converged"'* && "$work_second" == *'"schema_changed":false'* ]]
work_database -c "DELETE FROM public.work WHERE id='00000000-0000-4000-8000-000000003401'" >/dev/null
test "$(work_database -c "SELECT count(*) FROM public.service_work_mcp_receipts
    WHERE id='00000000-0000-4000-8000-000000003404'")" = 0
database -c 'DROP DATABASE rust_work_upgrade' >/dev/null
echo 'PostgreSQL Work rename preserved row identity, attempts, grants, Service templates and receipts; refused collisions and converged idempotently.'
