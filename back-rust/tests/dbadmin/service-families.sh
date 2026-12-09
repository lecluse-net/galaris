# This scenario expects an already provisioned synthetic coexistence schema
# and the database/dbadmin helpers for that schema. It does not provision it.
test_legacy_service_families() {
    local rejected migrated repeated
    database <<'SQL' >/dev/null
INSERT INTO public.users(email,hashed_password,is_active)
VALUES ('service-families@example.invalid','synthetic',true);
INSERT INTO public.titles(label,gender) VALUES ('Service family fixture','N');
INSERT INTO public.agents(code,first_name,last_name,user_id,title_id,deleted_at)
SELECT 'service-family-'||agent.label,'Synthetic','Family',u.id,t.id,agent.archived
FROM public.users u CROSS JOIN public.titles t CROSS JOIN (
    VALUES ('one',NULL::timestamptz),('two',NULL),('archived',now())
) AS agent(label,archived)
WHERE u.email='service-families@example.invalid' AND t.label='Service family fixture';
INSERT INTO public.services(code,label,description,connection_schema)
SELECT code,code,'Synthetic family','{}' FROM unnest(ARRAY['audio','image','search']) AS family(code);
INSERT INTO public.connections(service_id,agent_id,active,singleton_key)
SELECT s.id,a.id,fixture.active,0
FROM (VALUES ('one','audio',true),('one','image',false),('one','search',true),
             ('one','multimedia',false),('one','browser',false),
             ('two','audio',false),('two','image',true),('two','search',false),
             ('two','multimedia',true),('two','browser',true),('archived','audio',true)
) fixture(account,service,active)
JOIN public.services s ON s.code=fixture.service
JOIN public.agents a ON a.code='service-family-'||fixture.account;
INSERT INTO public.service_function_state(service_id,function_name,enabled,state)
SELECT id,'audio_transcribe',true,'enabled' FROM public.services WHERE code='audio';
INSERT INTO public.connection_function_state(connection_id,function_name,enabled,state)
SELECT c.id,'audio_transcribe',false,'ask'
FROM public.connections c JOIN public.agents a ON a.id=c.agent_id JOIN public.services s ON s.id=c.service_id
WHERE a.code='service-family-archived' AND s.code='audio';
INSERT INTO public.service_action_authorizations(id,operation_key,agent_id,approver_user_id,service_id,connection_id,
    source,capability_kind,capability_name,runtime,context_key,fingerprint,configuration_fingerprint,policy_source,
    mode,status,policy_version,encrypted_arguments,encrypted_receipt,preview)
SELECT gen_random_uuid(),'fixture-service-families-'||state.status,a.id,a.user_id,s.id,c.id,
    'mcp','tool','search_web','fixture','synthetic','request','configuration','service','ask',state.status,1,
    CASE WHEN state.status='pending' THEN 'synthetic sealed argument' END,
    CASE WHEN state.status='completed' THEN 'synthetic sealed receipt' END,'fixture'
FROM public.agents a JOIN public.connections c ON c.agent_id=a.id JOIN public.services s ON s.id=c.service_id
CROSS JOIN (VALUES ('pending'),('completed')) state(status)
WHERE a.code='service-family-one' AND s.code='search';
INSERT INTO public.connection_params (connection_id, param_name, param_value)
SELECT c.id, 'fixture.unmapped_parameter', 'Synthetic data to retain'
FROM public.connections c JOIN public.agents a ON a.id=c.agent_id JOIN public.services s ON s.id=c.service_id
WHERE a.code='service-family-one' AND s.code='search';
SQL

    if rejected=$(dbadmin synchronize --python-coexist --mode test 2>&1); then
        echo 'DbAdmin unexpectedly accepted an unmapped legacy Service connection parameter.' >&2
        return 1
    fi
    [[ "$rejected" == *'"verdict":"fatal"'* && "$rejected" == *'unmapped account parameter'* ]]
    test "$(database -c "SELECT count(*) FROM public.connection_params WHERE param_name='fixture.unmapped_parameter'")" = 1
    test "$(database -c "SELECT count(*) FROM public.services WHERE code IN ('audio','image','search')")" = 3
    test "$(database -c "SELECT status FROM public.service_action_authorizations WHERE operation_key='fixture-service-families-pending'")" = pending
    test "$(database -c "SELECT NOT c.active FROM public.connections c JOIN public.services s ON s.id=c.service_id
        JOIN public.agents a ON a.id=c.agent_id WHERE s.code='browser' AND a.code='service-family-one'")" = t
    database -c "DELETE FROM public.connection_params WHERE param_name='fixture.unmapped_parameter'" >/dev/null

    migrated=$(dbadmin synchronize --python-coexist --mode test)
    [[ "$migrated" == *'"verdict":"converged"'* ]]
    test "$(database -c "SELECT count(*) FROM public.services WHERE code IN ('audio','image','search')")" = 0
    test "$(database -c "SELECT count(*) FROM public.service_function_state p JOIN public.services s ON s.id=p.service_id
        WHERE s.code='multimedia' AND p.function_name='audio_transcribe'")" = 0
    test "$(database <<'SQL'
WITH expectation(agent,service,tool,active,expected_state) AS (
    VALUES ('one','multimedia','audio_transcribe',true,NULL::text),
           ('one','multimedia','audio_listen',true,'disabled'),('one','multimedia','image_read',true,'disabled'),
           ('two','multimedia','audio_transcribe',true,'disabled'),('two','multimedia','image_read',true,'ask'),
           ('archived','multimedia','audio_transcribe',false,'ask'),
           ('one','browser','search_web',true,NULL),('one','browser','browser_open',true,'disabled'),
           ('two','browser','search_web',true,'disabled'),('two','browser','browser_open',true,NULL)
)
SELECT bool_and(c.id IS NOT NULL AND c.active=e.active AND (p.state IS NOT DISTINCT FROM e.expected_state))
FROM expectation e JOIN public.agents a ON a.code='service-family-'||e.agent
JOIN public.services s ON s.code=e.service
LEFT JOIN public.connections c ON c.agent_id=a.id AND c.service_id=s.id AND c.singleton_key=0
LEFT JOIN public.connection_function_state p ON p.connection_id=c.id AND p.function_name=e.tool AND p.capability_kind='tool';
SQL
)" = t
    test "$(database <<'SQL'
SELECT count(*)=2 AND bool_and(s.code='browser' AND c.service_id=s.id AND c.agent_id=auth.agent_id
    AND auth.capability_name='search_web' AND CASE auth.operation_key
        WHEN 'fixture-service-families-completed' THEN auth.status='completed'
            AND auth.encrypted_receipt IS NOT DISTINCT FROM 'synthetic sealed receipt'
        WHEN 'fixture-service-families-pending' THEN auth.status='invalidated'
            AND auth.encrypted_arguments IS NULL AND auth.finished_at IS NOT NULL
        ELSE false END)
FROM public.service_action_authorizations auth JOIN public.services s ON s.id=auth.service_id
JOIN public.connections c ON c.id=auth.connection_id
WHERE auth.operation_key LIKE 'fixture-service-families-%';
SQL
)" = t
    repeated=$(dbadmin synchronize --python-coexist --mode test)
    [[ "$repeated" == *'"verdict":"converged"'* && "$repeated" == *'"schema_changed":false'* ]]
    test "$(database -c "SELECT count(*) FROM public.service_action_authorizations WHERE operation_key LIKE 'fixture-service-families-%'")" = 2
    database <<'SQL' >/dev/null
DELETE FROM public.service_action_authorizations WHERE operation_key LIKE 'fixture-service-families-%';
DELETE FROM public.connections WHERE agent_id IN (SELECT id FROM public.agents WHERE code LIKE 'service-family-%');
DELETE FROM public.agents WHERE code LIKE 'service-family-%';
DELETE FROM public.users WHERE email='service-families@example.invalid';
DELETE FROM public.titles WHERE label='Service family fixture';
SQL
}

test_legacy_service_families
unset -f test_legacy_service_families
