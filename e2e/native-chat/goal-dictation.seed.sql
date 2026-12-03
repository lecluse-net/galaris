-- Exact OpenRouter transcription model in the browser user's own profile.
BEGIN;
SELECT id AS human_id FROM users WHERE email = 'native-chat-browser@example.com' AND is_active \gset
SELECT id AS agent_id FROM agents WHERE code = 'native-chat-browser-observer' \gset
UPDATE agents SET user_id = :'human_id' WHERE id = :'agent_id';

INSERT INTO role_privileges (role_id, privilege_id)
SELECT r.id, p.id
FROM roles r CROSS JOIN privileges p
WHERE r.code = 'native-chat-browser-fixture' AND p.code IN ('GOAL_ACCESS', 'GOAL_EDIT');

-- A deliberately synthetic Fernet credential sealed with the isolated Compose key.
INSERT INTO llm_providers (name, catalog_code, provider_type, base_url, api_key, is_active)
VALUES ('Synthetic Goal microphone OpenRouter', 'openrouter', 'openai_compatible', 'http://127.0.0.1:19091/api/v1',
    'gAAAAABrEN-8Dq9R-Vd7yXwyQnwwteJKDyL2BdN-5bdB8KYVbngzBIiba7YP-iwzOeTN73S4DRGpUhmye1aPtdrX1HErC7-wxDZIgsWeBVwim5nwzMejvUaUfx10ocBVsa9rhE_CQeDi', true)
ON CONFLICT(catalog_code) WHERE deleted_at IS NULL DO UPDATE
SET base_url = EXCLUDED.base_url, api_key = EXCLUDED.api_key, configuration = '{}'::jsonb, is_active = true
RETURNING id AS provider_id \gset

INSERT INTO llms (llm_provider_id, code, llm_name, label, primary_capability, service_capabilities)
VALUES (:'provider_id', 'synthetic-goal-microphone', 'openai/whisper-large-v3', 'Synthetic Goal microphone',
    'transcription', '["transcription"]'::jsonb)
ON CONFLICT(llm_provider_id, llm_name) WHERE deleted_at IS NULL DO UPDATE
SET primary_capability = EXCLUDED.primary_capability, service_capabilities = EXCLUDED.service_capabilities
RETURNING id AS model_id \gset

INSERT INTO llm_profiles (code, label, transcription_llm_id, created_at, updated_at)
VALUES ('synthetic-goal-microphone', 'Synthetic Goal microphone', :'model_id', now(), now())
RETURNING id AS profile_id \gset
INSERT INTO user_llm_preferences (user_id, profile_id) VALUES (:'human_id', :'profile_id')
ON CONFLICT(user_id) DO UPDATE SET profile_id = EXCLUDED.profile_id;
INSERT INTO llm_user_budgets (user_id) VALUES (:'human_id') ON CONFLICT(user_id) DO NOTHING;
COMMIT;
