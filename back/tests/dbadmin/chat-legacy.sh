# Preserve historical Chat accounts and policies on an isolated PostgreSQL schema.

prepare_legacy_chat() {
    local services_table service_key rule_table approval_table
    services_table=$(database -d rust_legacy -c "SELECT CASE WHEN to_regclass('public.tools') IS NOT NULL THEN 'tools' ELSE 'services' END")
    legacy_chat_present=$(database -d rust_legacy -v services="$services_table" <<'SQL'
SELECT EXISTS(SELECT FROM public.:"services" WHERE code='conversation');
SQL
    )
    if [[ "$legacy_chat_present" != t ]]; then return 0; fi
    case "$services_table" in
        tools) service_key=tool_id; rule_table=tool_function_state; approval_table=tool_action_authorizations ;;
        services) service_key=service_id; rule_table=service_function_state; approval_table=service_action_authorizations ;;
    esac
    legacy_chat_identity=$(database -d rust_legacy -v services="$services_table" -c "SELECT id FROM public.$services_table WHERE code='chat'")
    database -d rust_legacy -v services="$services_table" -v owner="$service_key" -v rules="$rule_table" \
        -v approvals="$approval_table" <<'SQL' >/dev/null
INSERT INTO public.titles (label, gender) VALUES ('Synthetic Chat migration', 'N') RETURNING id AS title \gset
SELECT id AS fixture_manager FROM public.users WHERE email='legacy-dbadmin@example.invalid' \gset
INSERT INTO public.agents (code, first_name, last_name, title_id, deleted_at, user_id) VALUES
    ('fixture-chat-existing', 'Synthetic', 'Existing', :title, NULL, :fixture_manager),
    ('fixture-chat-archived', 'Synthetic', 'Archived', :title, now(), :fixture_manager),
    ('fixture-chat-unconnected', 'Synthetic', 'Unconnected', :title, NULL, :fixture_manager),
    ('fixture-chat-inactive-conversation', 'Synthetic', 'Inactive conversation', :title, NULL, :fixture_manager);
INSERT INTO public.:"services" (code,label,description,connection_schema,messenger_config)
    VALUES ('fixture-chat-matrix','Synthetic external Matrix','','{"params":{}}','{"service":"matrix"}');
INSERT INTO public.connections (:"owner", agent_id, active)
    SELECT s.id,a.id,a.code <> 'fixture-chat-inactive-conversation'
    FROM public.:"services" s CROSS JOIN public.agents a
    WHERE s.code='conversation' AND a.code LIKE 'fixture-chat-%';
INSERT INTO public.connections (:"owner", agent_id, active)
    SELECT s.id,a.id,false FROM public.:"services" s CROSS JOIN public.agents a
    WHERE (s.code IN ('chat','fixture-chat-matrix') AND a.code='fixture-chat-existing')
       OR (s.code='chat' AND a.code='fixture-chat-inactive-conversation');
SELECT c.id AS chat_account FROM public.connections c JOIN public.agents a ON a.id=c.agent_id
JOIN public.:"services" s ON s.id=c.:"owner" WHERE a.code='fixture-chat-existing' AND s.code='chat' \gset
SELECT c.id AS legacy_account, c.agent_id AS fixture_agent, s.id AS legacy_service
FROM public.connections c JOIN public.agents a ON a.id=c.agent_id
JOIN public.:"services" s ON s.id=c.:"owner" WHERE a.code='fixture-chat-existing' AND s.code='conversation' \gset
INSERT INTO public.connection_params (connection_id,param_name,param_value)
    SELECT c.id,'voice.auto_answer','true' FROM public.connections c
    WHERE c.:"owner"=:legacy_service AND c.agent_id IN (SELECT id FROM public.agents WHERE code LIKE 'fixture-chat-%');
INSERT INTO public.connection_function_state (connection_id,function_name,enabled,state)
    VALUES (:legacy_account,'voice_call_stop',false,'ask'),
           (:legacy_account,'conversation_choice_resolve',false,'ask');
INSERT INTO public.:"rules" (:"owner",function_name,enabled,state)
    VALUES (:legacy_service,'conversation_round_get',false,'disabled');
INSERT INTO public.messenger_rooms (id,connection_id,external_id,label,kind,conversation_type)
    VALUES ('00000000-0000-4000-8000-0000000034c1',:chat_account,'synthetic-legacy-chat-room','Synthetic retained Chat','direct','text');
INSERT INTO public.:"approvals" (id,operation_key,agent_id,approver_user_id,:"owner",connection_id,
    source,capability_kind,capability_name,runtime,context_key,fingerprint,configuration_fingerprint,
    policy_source,mode,status,policy_version,preview,expires_at,finished_at)
    SELECT '00000000-0000-4000-8000-0000000034c2','synthetic-chat-legacy-approval',:fixture_agent,u.id,:legacy_service,:legacy_account,
           'mcp','tool','conversation_choice_resolve','internal','synthetic','synthetic','synthetic',
           'tool','ask','completed',1,'Synthetic historic Chat approval','2034-01-02T03:04:05Z','2034-01-01T04:05:06Z'
    FROM public.users u WHERE u.email='legacy-dbadmin@example.invalid';
SQL
    legacy_chat_account=$(legacy_chat_source_account "$services_table" "$service_key" chat)
    legacy_external_account=$(legacy_chat_source_account "$services_table" "$service_key" fixture-chat-matrix)
    test -n "$legacy_chat_account"
    test -n "$legacy_external_account"
}

legacy_chat_source_account() {
    database -d rust_legacy -v services="$1" -v owner="$2" -v code="$3" <<'SQL'
SELECT c.id FROM public.connections c JOIN public.agents a ON a.id=c.agent_id
JOIN public.:"services" s ON s.id=c.:"owner" WHERE a.code='fixture-chat-existing' AND s.code=:'code';
SQL
}

assert_chat_migrated() {
    if [[ "$legacy_chat_present" != t ]]; then return 0; fi
    test "$(database -d rust_legacy -v chat="$legacy_chat_identity" -v account="$legacy_chat_account" -v external="$legacy_external_account" <<'SQL'
SELECT NOT EXISTS(SELECT FROM public.services WHERE code IN ('conversation','voice'))
    AND EXISTS(SELECT FROM public.services WHERE code='chat' AND id=:chat AND NOT can_disable)
    AND EXISTS(SELECT FROM public.connections WHERE id=:account AND active AND service_id=:chat)
    AND EXISTS(SELECT FROM public.connections c JOIN public.services s ON s.id=c.service_id
               WHERE c.id=:'external'::integer AND s.code='fixture-chat-matrix'
                 AND s.messenger_config->>'service'='matrix' AND NOT c.active)
    AND EXISTS(SELECT FROM public.messenger_rooms WHERE id='00000000-0000-4000-8000-0000000034c1' AND connection_id=:account)
    AND EXISTS(SELECT FROM public.service_action_authorizations WHERE id='00000000-0000-4000-8000-0000000034c2'
        AND status='completed' AND service_id=:chat AND connection_id=:account AND capability_name='conversation_choice_resolve'
        AND finished_at='2034-01-01T04:05:06Z')
    AND EXISTS(SELECT FROM public.connection_params WHERE connection_id=:account AND param_name='chat.channel_enabled' AND param_value='false')
    AND EXISTS(SELECT FROM public.connection_params WHERE connection_id=:account AND param_name='voice.auto_answer' AND param_value='true')
    AND EXISTS(SELECT FROM public.connection_function_state WHERE connection_id=:account AND function_name='voice_call_stop' AND state='ask')
    AND EXISTS(SELECT FROM public.connection_function_state WHERE connection_id=:account AND function_name='chat_choice_resolve' AND state='ask')
    AND EXISTS(SELECT FROM public.service_function_state WHERE service_id=:chat AND function_name='chat_round_get' AND state='disabled')
    AND EXISTS(SELECT FROM public.connections c JOIN public.agents a ON a.id=c.agent_id
        JOIN public.connection_params p ON p.connection_id=c.id AND p.param_name='voice.auto_answer' AND p.param_value='true'
        WHERE c.service_id=:chat AND a.code='fixture-chat-archived' AND NOT c.active)
    AND EXISTS(SELECT FROM public.connections c JOIN public.agents a ON a.id=c.agent_id
        JOIN public.connection_params p ON p.connection_id=c.id AND p.param_name='chat.channel_enabled' AND p.param_value='false'
        WHERE c.service_id=:chat AND a.code='fixture-chat-unconnected' AND c.active)
    AND EXISTS(SELECT FROM public.connections c JOIN public.agents a ON a.id=c.agent_id
        JOIN public.connection_params p ON p.connection_id=c.id AND p.param_name='voice.auto_answer' AND p.param_value='false'
        JOIN public.connection_function_state f ON f.connection_id=c.id AND f.function_name='voice_call_stop' AND f.state='disabled'
        WHERE c.service_id=:chat AND a.code='fixture-chat-inactive-conversation' AND c.active);
SQL
    )" = t
}

chat_migrated_state() {
    if [[ "$legacy_chat_present" != t ]]; then return 0; fi
    database -d rust_legacy <<'SQL'
WITH accounts AS (
    SELECT c.* FROM public.connections c JOIN public.agents a ON c.agent_id=a.id
    JOIN public.services s ON s.id=c.service_id WHERE a.code LIKE 'fixture-chat-%' AND s.code IN ('chat', 'fixture-chat-matrix')
)
SELECT jsonb_build_array(
    (SELECT jsonb_agg(a ORDER BY a.id) FROM accounts a),
    (SELECT jsonb_agg(p ORDER BY p.id) FROM public.connection_params p JOIN accounts a ON p.connection_id=a.id),
    (SELECT jsonb_agg(f ORDER BY f.id) FROM public.connection_function_state f JOIN accounts a ON f.connection_id=a.id),
    (SELECT jsonb_agg(f ORDER BY f.id) FROM public.service_function_state f JOIN public.services s ON f.service_id=s.id WHERE s.code='chat'),
    (SELECT to_jsonb(r) FROM public.service_action_authorizations r WHERE id='00000000-0000-4000-8000-0000000034c2')
);
SQL
}
