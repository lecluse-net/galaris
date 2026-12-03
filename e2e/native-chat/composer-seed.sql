-- Opt-in synthetic text profile. Set disabling policies on the isolated
-- instance because the first native Composer cohort requires a closed catalogue.
BEGIN;

SELECT id AS role_id FROM roles WHERE code = 'native-chat-browser-fixture' \gset
SELECT id AS agent_id FROM agents WHERE code = 'native-chat-browser-observer' \gset
SELECT connection_id, id AS source_room_id FROM messenger_rooms WHERE external_id = 'native-browser-fixture' \gset
SELECT id AS topic_privilege_id FROM privileges WHERE code = 'TOPIC_ACCESS' \gset
INSERT INTO role_privileges (role_id, privilege_id) VALUES (:'role_id', :'topic_privilege_id');

INSERT INTO params(name, value)
VALUES ('CONTACT_CAPTURE_ENABLED', 'false'), ('MEMORY_CAPTURE_ENABLED', 'false'), ('MEMORY_CONTEXT_ENABLED', 'false')
ON CONFLICT(name) DO UPDATE SET value = EXCLUDED.value;

INSERT INTO agent_skills(agent_id, skill_id, active)
SELECT :'agent_id', id, false FROM skills
ON CONFLICT(agent_id, skill_id) DO UPDATE SET active = false;

INSERT INTO connection_function_state (connection_id, function_name, enabled, state)
SELECT c.id, tools.name, false, 'disabled'
FROM connections c
JOIN services s ON s.id = c.service_id
CROSS JOIN LATERAL (
    SELECT jsonb_array_elements_text(COALESCE(:'builtin_tools'::jsonb -> s.code, '[]'::jsonb)) AS name
    UNION
    SELECT jsonb_array_elements_text(COALESCE(s.conversation_tools -> 'native', '[]'::jsonb))
) tools
WHERE c.agent_id = :'agent_id' AND c.active
ON CONFLICT(connection_id, capability_kind, function_name) DO UPDATE SET enabled = false, state = 'disabled';

UPDATE llm_profiles SET is_default_fallback = false WHERE is_default_fallback;
-- Fernet fixture for "synthetic-browser-composer-provider-key", sealed offline with
-- the disposable ENCRYPTION_MASTER_KEY from compose.yaml, not a real credential.
INSERT INTO llm_providers (name, catalog_code, provider_type, base_url, api_key, is_active)
VALUES ('Synthetic Composer provider', 'openai-api', 'openai_compatible', 'http://127.0.0.1:19090/v1',
    'gAAAAABrEMsrgeWaMsT_6vv2OCl-nw2rHQi0Kt9q1tLWlLmWKtCnlrSQ4KTMuMsHZOYiPfNglIVos1rU5h-RpMjlEL1Q_BL4Yhvj6giqvJg8DR8AufU0l-PKDq7FqiIKVyZzOJ0iKtQI', true)
ON CONFLICT(catalog_code) WHERE deleted_at IS NULL DO UPDATE
SET base_url = EXCLUDED.base_url, api_key = EXCLUDED.api_key, configuration = '{}'::jsonb, is_active = true
RETURNING id AS provider_id \gset

INSERT INTO llms (llm_provider_id, code, llm_name, label, cost_per_input_token, cost_per_output_token)
VALUES (:'provider_id', 'synthetic-browser-composer', 'gpt-4o-synthetic-browser-composer', 'Synthetic Composer', 0.000001, 0.000002)
RETURNING id AS model_id \gset

INSERT INTO llm_profiles (code, label, text_low_llm_id, created_at, updated_at)
VALUES ('synthetic-browser-composer', 'Synthetic Composer', :'model_id', now(), now())
RETURNING id AS profile_id \gset
UPDATE agents SET profile_id = :'profile_id' WHERE id = :'agent_id';

INSERT INTO topics(id, title, description)
VALUES (gen_random_uuid(), 'Synthetic Composer topic', 'Notes on a fictitious plant laboratory')
RETURNING id AS topic_id \gset
INSERT INTO messenger_rooms (id, connection_id, external_id, label, kind, conversation_type, topic_id, updated_at)
VALUES (:'room_id', :'connection_id', 'native-browser-composer-fixture', 'Synthetic Composer room',
        'direct', 'text', :'topic_id', now());
INSERT INTO messenger_room_users (room_id, user_id, role)
SELECT :'room_id', user_id, role FROM messenger_room_users WHERE room_id = :'source_room_id';
COMMIT;
