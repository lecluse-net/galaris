INSERT INTO public.services (code, label, description, connection_schema, can_disable)
VALUES ('voice', 'Synthetic legacy voice', 'Synthetic transfer fixture', '{"params":{}}', true),
       ('conversation', 'Synthetic Conversation', 'Synthetic transfer destination', '{"params":{}}', false);

-- Historical SQLAlchemy stores an absent work configuration as JSONB null.
UPDATE public.services SET work_config = 'null'::jsonb WHERE code = 'voice';

WITH owner AS (
    INSERT INTO public.users (email, hashed_password, is_active)
        VALUES ('voice-transfer@example.invalid', 'synthetic', true) RETURNING id
), title AS (
    INSERT INTO public.titles (label, gender) VALUES ('Synthetic Voice', 'X') RETURNING id
)
INSERT INTO public.agents (code, user_id, title_id, first_name, last_name, deleted_at)
SELECT name, owner.id, title.id, 'Synthetic', 'Voice', CASE WHEN name = 'synthetic-voice-archived' THEN now() END
FROM owner CROSS JOIN title CROSS JOIN unnest(ARRAY['synthetic-voice-active', 'synthetic-voice-off',
                                                  'synthetic-voice-archived', 'synthetic-voice-orphan',
                                                  'synthetic-voice-newtarget']) AS fixture(name);

INSERT INTO public.connections (service_id, agent_id, active, singleton_key)
SELECT s.id, a.id, a.code <> 'synthetic-voice-off' OR s.code = 'conversation', 0
FROM public.services s CROSS JOIN public.agents a
WHERE (s.code = 'voice' AND a.code IN ('synthetic-voice-active', 'synthetic-voice-off', 'synthetic-voice-archived', 'synthetic-voice-newtarget'))
   OR (s.code = 'conversation' AND a.code IN ('synthetic-voice-active', 'synthetic-voice-off'));

INSERT INTO public.service_function_state (service_id, function_name, enabled, state)
SELECT id, 'voice_call_list', false, 'disabled' FROM public.services WHERE code = 'voice';
INSERT INTO public.connection_function_state (connection_id, function_name, enabled, state)
SELECT c.id, 'voice_call_stop', false, 'ask' FROM public.connections c JOIN public.services s ON s.id = c.service_id
JOIN public.agents a ON a.id = c.agent_id WHERE s.code = 'voice' AND a.code = 'synthetic-voice-active';

INSERT INTO public.service_action_authorizations
    (id, operation_key, agent_id, approver_user_id, service_id, connection_id, source, capability_kind, capability_name,
     runtime, context_key, fingerprint, configuration_fingerprint, policy_source, mode, status, policy_version, preview, encrypted_receipt, expires_at)
SELECT gen_random_uuid(), 'synthetic-voice-history', a.id, a.user_id, s.id, c.id, 'mcp', 'tool', 'voice_call_stop',
       'internal', 'principal:synthetic', 'synthetic', 'synthetic', 'tool', 'ask', 'completed', 1,
       'Synthetic Voice history', 'synthetic-sealed-receipt', now()+interval '1 minute'
    FROM public.agents a JOIN public.connections c ON c.agent_id = a.id
    JOIN public.services s ON s.id = c.service_id WHERE a.code = 'synthetic-voice-active' AND s.code = 'voice';

-- DB identifier and encrypted ledger content must survive the rebinding.
CREATE TEMP TABLE voice_fixture_before ON COMMIT DROP AS
SELECT (SELECT id FROM public.services WHERE code='voice') AS origin,
       (SELECT f.id FROM public.service_function_state f JOIN public.services s ON s.id = f.service_id
          WHERE s.code='voice' AND f.function_name='voice_call_list') AS global_rule,
       (SELECT f.id FROM public.connection_function_state f JOIN public.connections c ON c.id=f.connection_id
          JOIN public.services s ON s.id=c.service_id WHERE s.code='voice' AND f.function_name='voice_call_stop') AS local_rule,
       (SELECT to_jsonb(a) - 'service_id' - 'connection_id' FROM public.service_action_authorizations a
          WHERE a.operation_key='synthetic-voice-history') AS ledger;
