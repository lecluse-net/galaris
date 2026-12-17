# Run after the first Rust synchronization. All older names and rows are synthetic.

test_service_naming_upgrade() {
    local action=app.services.rename_domain
    local checksum=service-identities-parameters-policies-v1
    local policy_action=app.services.retire_conversation_flag
    local identity_before identity_after rejected upgraded repeated receipt rls_ddl connection_id preview journal

    preview=$(dbadmin synchronize --mode test --dry-run)
    [[ "$preview" == *'"verdict":"converged"'* ]]

    database <<'SQL' >/dev/null
CREATE ROLE service_naming_acl_fixture NOLOGIN;
-- Keep the identity sequence available to the historical authentication fixture.
INSERT INTO public.users(id,email,hashed_password,is_active)
VALUES (910000002,'service-naming@example.invalid','synthetic',true);
INSERT INTO public.titles(label,gender) VALUES ('Service naming fixture','N');
INSERT INTO public.agents(code,first_name,last_name,user_id,title_id)
SELECT 'service_naming_fixture','Synthetic','Migration',u.id,t.id FROM public.users u CROSS JOIN public.titles t
WHERE u.email='service-naming@example.invalid' AND t.label='Service naming fixture';
INSERT INTO public.services(code,label,description,connection_schema,global_params)
VALUES ('tool_admin','Synthetic legacy service','Synthetic fixture',
    '{"params":{},"legacy":[{"tools.management_scope":"team","note":"tools.fileindexing"}]}',
    '{"tools.file_indexing_mode":{"value":"excluded"},"secret":"synthetic encrypted bytes"}');
INSERT INTO public.services(code,label,description,connection_schema)
VALUES ('fixture-conversation-disabled','Synthetic disabled conversation','Synthetic fixture','{}');
INSERT INTO public.connections(service_id,agent_id,active)
SELECT s.id,a.id,false FROM public.services s CROSS JOIN public.agents a
WHERE s.code='tool_admin' AND a.code='service_naming_fixture';
INSERT INTO public.connection_params(connection_id,param_name,param_value)
SELECT c.id, fixture.name,fixture.value
FROM public.connections c JOIN public.agents a ON c.agent_id=a.id
CROSS JOIN (VALUES ('tools.management_scope','team'),('token','synthetic ciphertext')) fixture(name,value)
WHERE a.code='service_naming_fixture';
INSERT INTO public.service_function_state(service_id,function_name,enabled,state)
SELECT id,'tools_list',false,'disabled' FROM public.services WHERE code='tool_admin';
INSERT INTO public.connection_function_state(connection_id,function_name,enabled,state)
SELECT c.id, f.name,false,'ask' FROM public.connections c JOIN public.agents a ON c.agent_id=a.id
CROSS JOIN (VALUES ('agent_tool_list'),('tool_admin_update'),('tool_adminx_untouched')) f(name)
WHERE a.code='service_naming_fixture';
INSERT INTO public.service_action_authorizations(id,operation_key,agent_id,approver_user_id,service_id,source,
    capability_kind,capability_name,runtime,context_key,fingerprint,configuration_fingerprint,policy_source,
    mode,status,policy_version,encrypted_receipt,preview)
SELECT gen_random_uuid(),'service-naming-' || state.status,a.id,a.user_id,s.id,'mcp','tool','tool_admin_update',
    'fixture','synthetic','request-fingerprint','config-fingerprint','service','ask',state.status,1,
    'synthetic encrypted receipt','fixture'
FROM public.agents a CROSS JOIN public.services s CROSS JOIN (VALUES ('pending'),('approved'),('completed')) state(status)
WHERE a.code='service_naming_fixture' AND s.code='tool_admin';
INSERT INTO public.roles(code,display_name) VALUES ('service_naming_fixture','Synthetic authorization fixture');
INSERT INTO public.role_privileges(role_id,privilege_id)
SELECT r.id,p.id FROM public.roles r CROSS JOIN public.privileges p
WHERE r.code='service_naming_fixture' AND p.code='SERVICE_ACCESS';
UPDATE public.privileges SET code='TOOL_ACCESS' WHERE code='SERVICE_ACCESS';
UPDATE public.privilege_list_defaults SET code='toolsSkills' WHERE code='servicesSkills';
UPDATE public.privilege_lists
SET display_name='authorize.privilegeLists.defaults.toolsSkills',
    translation_key='authorize.privilegeLists.defaults.toolsSkills'
WHERE display_name='authorize.privilegeLists.defaults.servicesSkills';

GRANT SELECT ON public.connections TO service_naming_acl_fixture;
GRANT SELECT(code) ON public.services TO service_naming_acl_fixture;
ALTER TABLE public.connections ENABLE ROW LEVEL SECURITY;
ALTER TABLE public.connections FORCE ROW LEVEL SECURITY;
CREATE POLICY service_naming_fixture ON public.connections FOR SELECT TO service_naming_acl_fixture
USING (service_id IS NOT NULL AND NOT active);
SQL

    # Optional catalogue inserts can consume sequence numbers on conflict.
    # Preserve the sequence object and check that it always covers existing IDs.
    service_naming_identity() {
        database -c "SELECT concat_ws('|','public.' || service.relname, service.oid, seq.oid, ix.oid, fk.oid,
            f.oid, a.oid, policy.oid, p.id, category.id, receipt.id, receipt.initialized_at,
            seq_value.last_value >= (SELECT max(id) FROM public.services))
        FROM pg_class service, pg_class seq, pg_class ix, pg_constraint fk, pg_class f, pg_class a, pg_policy policy,
            public.privileges p, public.privilege_lists category, public.privilege_list_defaults receipt, pg_sequences seq_value
        WHERE service.oid='public.services'::regclass AND seq.oid='public.services_id_seq'::regclass
            AND ix.oid='public.ix_connections_service_id'::regclass
            AND fk.conrelid='public.connections'::regclass AND fk.conname='connections_service_id_fkey'
            AND f.oid='public.service_function_state'::regclass AND a.oid='public.service_action_authorizations'::regclass
            AND policy.polrelid='public.connections'::regclass AND policy.polname='service_naming_fixture'
            AND p.code IN ('TOOL_ACCESS','SERVICE_ACCESS') AND p.privilege_list_id=category.id
            AND receipt.code IN ('toolsSkills','servicesSkills')
            AND category.display_name='authorize.privilegeLists.defaults.' || receipt.code
            AND seq_value.schemaname='public' AND seq_value.sequencename=seq.relname"
    }
    identity_before=$(service_naming_identity)
    test -n "$identity_before"
    connection_id=$(database -c "SELECT c.id FROM public.connections c JOIN public.agents a ON c.agent_id=a.id
        WHERE a.code='service_naming_fixture'")

    database <<'SQL' >/dev/null
ALTER TABLE public.connections RENAME COLUMN service_id TO tool_id;
ALTER TABLE public.connections RENAME CONSTRAINT connections_service_id_fkey TO connections_tool_id_fkey;
ALTER TABLE public.connections RENAME CONSTRAINT uq_connection_agent_service TO uq_connection_agent_tool;
ALTER INDEX public.ix_connections_service_id RENAME TO ix_connections_tool_id;
ALTER TABLE public.service_function_state RENAME COLUMN service_id TO tool_id;
ALTER TABLE public.service_function_state RENAME CONSTRAINT uq_service_function TO uq_tool_function;
ALTER TABLE public.service_function_state RENAME CONSTRAINT ck_service_capability_kind TO ck_tool_capability_kind;
ALTER TABLE public.service_function_state RENAME CONSTRAINT ck_service_function_state TO ck_tool_function_state;
ALTER INDEX public.ix_service_function_state_service_id RENAME TO ix_tool_function_state_tool_id;
ALTER TABLE public.service_action_authorizations RENAME COLUMN service_id TO tool_id;
ALTER TABLE public.service_action_authorizations RENAME TO tool_action_authorizations;
ALTER TABLE public.service_function_state RENAME TO tool_function_state;
ALTER TABLE public.services DROP COLUMN conversation_tools;
ALTER TABLE public.services RENAME TO tools;
ALTER TABLE public.tools ADD COLUMN conversation_enabled boolean NOT NULL DEFAULT false;
UPDATE public.tools SET conversation_enabled=true WHERE code='tool_admin';
ALTER INDEX public.ix_services_code RENAME TO ix_tools_code;
ALTER SEQUENCE public.services_id_seq RENAME TO tools_id_seq;
CREATE TABLE public.services (id integer PRIMARY KEY);
SQL

    if rejected=$(dbadmin synchronize --mode test --dry-run 2>&1); then
        echo 'DbAdmin preview unexpectedly accepted conflicting Service table names.' >&2
        return 1
    fi
    [[ "$rejected" == *'"verdict":"fatal"'* && "$rejected" == *'both public.tools and public.services exist'* ]]

    if rejected=$(dbadmin synchronize --mode test 2>&1); then
        echo 'DbAdmin unexpectedly accepted conflicting Service table names.' >&2
        return 1
    fi
    [[ "$rejected" == *'"verdict":"fatal"'* && "$rejected" == *'both public.tools and public.services exist'* ]]
    test "$(database -c "SELECT count(*) FROM public.tools WHERE code='tool_admin'")" = 1
    database <<'SQL' >/dev/null
DROP TABLE public.services;
UPDATE public.tools SET global_params=global_params || '{"services.file_indexing_mode":"conflict"}'::jsonb WHERE code='tool_admin';
SQL
    if rejected=$(dbadmin synchronize --mode test 2>&1); then
        echo 'DbAdmin unexpectedly accepted conflicting Service configuration keys.' >&2
        return 1
    fi
    [[ "$rejected" == *'"verdict":"fatal"'* && "$rejected" == *'Service configuration parameter naming collision'* ]]
    test "$(database -c "SELECT to_regclass('public.tools') IS NOT NULL AND to_regclass('public.services') IS NULL
        AND to_regclass('public.ix_connections_tool_id') IS NOT NULL
        AND EXISTS(SELECT FROM public.tools WHERE code='tool_admin' AND global_params ? 'tools.file_indexing_mode')")" = t

    journal=$(database -c 'SELECT count(*) FROM public.dbadmin_runs')
    preview=$(dbadmin synchronize --mode test --dry-run)
    [[ "$preview" == *'"verdict":"converged"'* && "$preview" == *'"schema_changed":true'* &&
        "$preview" == *"\"schema_projections\":[\"$action\"]"* && "$preview" != *'"actions":'* ]]
    test "$(database -c 'SELECT count(*) FROM public.dbadmin_runs')" = "$journal"
    test "$(database -c "SELECT to_regclass('public.tools') IS NOT NULL AND to_regclass('public.services') IS NULL
        AND EXISTS(SELECT FROM pg_constraint WHERE conrelid='public.connections'::regclass
            AND conname='connections_tool_id_fkey' AND confrelid='public.tools'::regclass)
        AND EXISTS(SELECT FROM public.tools WHERE code='tool_admin' AND conversation_enabled
            AND global_params ?& ARRAY['tools.file_indexing_mode','services.file_indexing_mode'])
        AND EXISTS(SELECT FROM public.tool_action_authorizations WHERE status='pending')
        AND EXISTS(SELECT FROM public.privileges WHERE code='TOOL_ACCESS')")" = t

    database <<'SQL' >/dev/null
CREATE SEQUENCE public.service_naming_ddl_calls;
CREATE ROLE service_naming_preview_probe LOGIN PASSWORD 'synthetic-only preview credential';
CREATE FUNCTION public.service_naming_ddl_guard() RETURNS event_trigger LANGUAGE plpgsql
AS $$ BEGIN PERFORM nextval('public.service_naming_ddl_calls'); END $$;
CREATE EVENT TRIGGER service_naming_ddl_guard ON ddl_command_start
WHEN TAG IN ('ALTER TABLE','CREATE SCHEMA') EXECUTE FUNCTION public.service_naming_ddl_guard();
SQL
    preview=$(dbadmin synchronize --mode test --dry-run)
    [[ "$preview" == *'"verdict":"converged"'* && "$preview" == *"\"schema_projections\":[\"$action\"]"* ]]
    if rejected=$("${compose[@]}" exec -T -e POSTGRES_USER=service_naming_preview_probe \
        -e 'POSTGRES_PASSWORD=synthetic-only preview credential' backend galaris-backend \
        dbadmin synchronize --mode test --dry-run 2>&1); then
        echo 'DbAdmin preview unexpectedly accepted an active DDL event trigger without SET permission.' >&2
        return 1
    fi
    [[ "$rejected" == *'"verdict":"fatal"'* && "$rejected" == *'event trigger service_naming_ddl_guard is enabled'* &&
        "$rejected" == *'requires SET on event_triggers'* ]]
    test "$(database -c 'SELECT NOT is_called FROM public.service_naming_ddl_calls')" = t
    test "$(database -c "SELECT current_setting('event_triggers')")" = on
    test "$(database -c 'SELECT count(*) FROM public.dbadmin_runs')" = "$journal"
    database -c 'CREATE SCHEMA service_naming_ddl_control; DROP SCHEMA service_naming_ddl_control' >/dev/null
    test "$(database -c 'SELECT is_called FROM public.service_naming_ddl_calls')" = t
    database -c 'DROP EVENT TRIGGER service_naming_ddl_guard;
        DROP FUNCTION public.service_naming_ddl_guard(); DROP SEQUENCE public.service_naming_ddl_calls;
        DROP ROLE service_naming_preview_probe' >/dev/null
    database -c "UPDATE public.tools SET global_params=global_params-'services.file_indexing_mode' WHERE code='tool_admin'" >/dev/null

    # A fresh installation already has the destination. A historical upgrade
    # must refuse competing identities before trying the single-owner case.
    if rejected=$(dbadmin synchronize --mode test 2>&1); then
        echo 'DbAdmin unexpectedly merged two distinct Service identities.' >&2
        return 1
    fi
    [[ "$rejected" == *'"verdict":"fatal"'* && "$rejected" == *'conflicting service identity'* ]]
    test "$(database -c "SELECT count(*) FROM public.tools WHERE code IN ('tool_admin','service')")" = 2
    database -c "UPDATE public.tools SET code='fixture-parked-service' WHERE code='service'" >/dev/null

    upgraded=$(dbadmin synchronize --mode test)
    [[ "$upgraded" == *'"verdict":"converged"'* &&
        "$upgraded" == *'"schema_changed":true'* &&
        "$upgraded" == *"\"key\":\"$action\",\"phase\":\"before_expand\",\"status\":\"applied\""* &&
        "$upgraded" == *"\"key\":\"$policy_action\",\"phase\":\"after_expand\",\"status\":\"already_satisfied\""* ]]
    identity_after=$(service_naming_identity)
    test "$identity_after" = "$identity_before"
    test "$(database <<'SQL'
SELECT label='Services'
    AND connection_schema->'legacy'='[{"services.management_scope":"team","note":"tools.fileindexing"}]'::jsonb
    AND connection_schema#>>'{params,services.management_scope,default}'='usage'
    AND global_params='{"services.file_indexing_mode":{"value":"excluded"},"secret":"synthetic encrypted bytes"}'::jsonb
FROM public.services WHERE code='service';
SQL
)" = t
    test "$(database -c "SELECT string_agg(p.param_name || '=' || p.param_value,',' ORDER BY p.param_name)
        FROM public.connection_params p JOIN public.connections c ON c.id=p.connection_id
        JOIN public.agents a ON a.id=c.agent_id WHERE a.code='service_naming_fixture'")" = 'services.management_scope=team,token=synthetic ciphertext'
    test "$(database -c "SELECT function_name || ':' || state FROM public.service_function_state
        WHERE service_id=(SELECT id FROM public.services WHERE code='service')")" = services_list:disabled
    test "$(database -c "SELECT string_agg(f.function_name,',' ORDER BY f.function_name)
        FROM public.connection_function_state f JOIN public.connections c ON c.id=f.connection_id
        JOIN public.agents a ON a.id=c.agent_id WHERE a.code='service_naming_fixture'")" = agent_service_list,service_update,tool_adminx_untouched
    test "$(database -c "SELECT string_agg(status,',' ORDER BY status) FROM public.service_action_authorizations
        WHERE operation_key LIKE 'service-naming-%' AND encrypted_receipt='synthetic encrypted receipt'
          AND capability_name='tool_admin_update' AND fingerprint='request-fingerprint'")" = completed,invalidated,invalidated
    test "$(database -c "SELECT p.code FROM public.role_privileges rp JOIN public.roles r ON r.id=rp.role_id
        JOIN public.privileges p ON p.id=rp.privilege_id WHERE r.code='service_naming_fixture'")" = SERVICE_ACCESS
    test "$(database -c "SELECT count(*) FROM public.privilege_lists
        WHERE translation_key='authorize.privilegeLists.defaults.servicesSkills' AND display_name=translation_key")" = 1
    test "$(database -c "SELECT count(*) FROM public.privilege_list_defaults WHERE code='servicesSkills'")" = 1
    test "$(database -c "SELECT relrowsecurity AND relforcerowsecurity
        AND has_table_privilege('service_naming_acl_fixture','public.connections','SELECT')
        AND has_column_privilege('service_naming_acl_fixture','public.services','code','SELECT')
        FROM pg_class WHERE oid='public.connections'::regclass")" = t
    test "$(database -q -c "SET ROLE service_naming_acl_fixture;
        SELECT count(*) FROM public.connections WHERE id=$connection_id")" = 1

    test "$(database -c "SELECT count(*) FROM public.services WHERE code IN ('service','fixture-conversation-disabled')
        AND conversation_tools='{}'::jsonb")" = 2
    test "$(database -c "SELECT count(*) FROM pg_attribute WHERE attrelid='public.services'::regclass
        AND attname='conversation_enabled' AND NOT attisdropped")" = 0

    rls_ddl=$(dbadmin ddl export public)
    [[ "$(dbadmin ddl diff - <<<"${rls_ddl/\"forced\": true/\"forced\": false}")" == *'NO FORCE ROW LEVEL SECURITY'* ]]
    receipt=$(database -c "SELECT concat_ws('|',phase,checksum,status,attempts,finished_at IS NOT NULL)
        FROM public.dbadmin_actions WHERE key='$action'")
    test "$receipt" = "before_expand|$checksum|applied|1|t"
    repeated=$(dbadmin synchronize --mode test)
    [[ "$repeated" == *'"verdict":"converged"'* && "$repeated" == *'"schema_changed":false'* && "$repeated" != *"$action"* ]]
    test "$(service_naming_identity)" = "$identity_before"
    test "$(database -c "SELECT concat_ws('|',phase,checksum,status,attempts,finished_at IS NOT NULL)
        FROM public.dbadmin_actions WHERE key='$action'")" = "$receipt"

    database -c 'ALTER TABLE public.services ADD COLUMN conversation_enabled boolean NOT NULL DEFAULT true' >/dev/null
    if rejected=$(dbadmin synchronize --mode test 2>&1); then
        echo 'DbAdmin unexpectedly accepted an unknown definition of the old conversation flag.' >&2
        return 1
    fi
    [[ "$rejected" == *'"verdict":"fatal"'* && "$rejected" == *'Unrecognized definition'* ]]
    test "$(database -c "SELECT conversation_enabled FROM public.services WHERE code='service'")" = t

    database <<'SQL' >/dev/null
ALTER TABLE public.services ALTER COLUMN conversation_enabled SET DEFAULT false;
UPDATE public.services SET conversation_enabled=false WHERE code='service';
UPDATE public.services SET conversation_tools='{"native":["already_configured",42]}'::jsonb
WHERE code='service';
SQL
    if rejected=$(dbadmin synchronize --mode test 2>&1); then
        echo 'DbAdmin unexpectedly accepted malformed explicit conversation permissions.' >&2
        return 1
    fi
    [[ "$rejected" == *'"verdict":"fatal"'* &&
        "$rejected" == *'Invalid explicit conversation tool policy'* ]]
    test "$(database -c "SELECT conversation_tools#>>'{native,1}'='42' AND NOT conversation_enabled
        FROM public.services WHERE code='service'")" = t

    database <<'SQL' >/dev/null
UPDATE public.services SET conversation_tools='{"native":["already_configured"],"external":["another_tool"]}'::jsonb
WHERE code='service';
CREATE SCHEMA protocol_service_naming;
CREATE VIEW protocol_service_naming.legacy_policy AS SELECT code,conversation_enabled FROM public.services;
SQL
    if rejected=$(dbadmin synchronize --mode test 2>&1); then
        echo 'DbAdmin unexpectedly accepted a dependent view on the old conversation flag.' >&2
        return 1
    fi
    [[ "$rejected" == *'"verdict":"fatal"'* && "$rejected" == *'2BP01'* ]]
    test "$(database -c "SELECT NOT conversation_enabled FROM protocol_service_naming.legacy_policy
        WHERE code='service'")" = t
    database <<'SQL' >/dev/null
DROP VIEW protocol_service_naming.legacy_policy;
DROP SCHEMA protocol_service_naming;
CREATE STATISTICS public.service_naming_legacy_stats (dependencies) ON id,conversation_enabled FROM public.services;
SQL
    if rejected=$(dbadmin synchronize --mode test 2>&1); then
        echo 'DbAdmin unexpectedly accepted automatic removal of unmanaged statistics.' >&2
        return 1
    fi
    [[ "$rejected" == *'"verdict":"fatal"'* && "$rejected" == *'an undeclared PostgreSQL object'* &&
        "$rejected" == *'service_naming_legacy_stats'* ]]
    test "$(database -c "SELECT EXISTS(SELECT FROM pg_statistic_ext WHERE stxname='service_naming_legacy_stats')
        AND EXISTS(SELECT FROM pg_attribute WHERE attrelid='public.services'::regclass
            AND attname='conversation_enabled' AND NOT attisdropped)")" = t
    database -c 'DROP STATISTICS public.service_naming_legacy_stats' >/dev/null

    upgraded=$(dbadmin synchronize --mode test --dry-run)
    [[ "$upgraded" == *'"schema_changed":true'* && "$upgraded" != *'"verdict":"fatal"'* ]]
    test "$(database -c "SELECT NOT conversation_enabled FROM public.services WHERE code='service'")" = t

    upgraded=$(dbadmin synchronize --mode test)
    [[ "$upgraded" == *'"verdict":"converged"'* &&
        "$upgraded" == *"\"key\":\"$policy_action\",\"phase\":\"after_expand\",\"status\":\"already_satisfied\""* ]]
    test "$(database <<'SQL'
SELECT conversation_tools='{"native":["already_configured"],"external":["another_tool"]}'::jsonb
    AND NOT EXISTS (SELECT FROM pg_attribute WHERE attrelid='public.services'::regclass
        AND attname='conversation_enabled' AND NOT attisdropped)
FROM public.services WHERE code='service';
SQL
)" = t
    test "$(service_naming_identity)" = "$identity_before"

    database <<'SQL' >/dev/null
DROP POLICY service_naming_fixture ON public.connections;
ALTER TABLE public.connections NO FORCE ROW LEVEL SECURITY;
ALTER TABLE public.connections DISABLE ROW LEVEL SECURITY;
REVOKE SELECT ON public.connections FROM service_naming_acl_fixture;
REVOKE SELECT(code) ON public.services FROM service_naming_acl_fixture;
DROP ROLE service_naming_acl_fixture;
DELETE FROM public.service_action_authorizations WHERE operation_key LIKE 'service-naming-%';
DELETE FROM public.connections WHERE agent_id=(SELECT id FROM public.agents WHERE code='service_naming_fixture');
DELETE FROM public.services WHERE code IN ('service','fixture-conversation-disabled');
UPDATE public.services SET code='service' WHERE code='fixture-parked-service';
DELETE FROM public.agents WHERE code='service_naming_fixture';
DELETE FROM public.users WHERE email='service-naming@example.invalid';
DELETE FROM public.titles WHERE label='Service naming fixture';
DELETE FROM public.roles WHERE code='service_naming_fixture';
SQL
    echo 'PostgreSQL Service upgrade preserves identities, permissions and explicit conversation allowlists.'
}

test_service_naming_upgrade
unset -f test_service_naming_upgrade service_naming_identity
