-- Run through psql -XAtq on a fresh Rust test schema. Only the final
-- SELECT writes to stdout, for the browser process on the isolated network.
\set ON_ERROR_STOP on
BEGIN;
DO $$
BEGIN
    IF current_database() <> 'rust_test' OR current_user <> 'rust_test' THEN
        RAISE EXCEPTION 'This fixture requires the disposable Rust test database';
    END IF;
END $$;
CREATE EXTENSION IF NOT EXISTS pgcrypto;
INSERT INTO params(name, value) VALUES ('DREAM_ENABLED', 'false')
ON CONFLICT(name) DO UPDATE SET value = excluded.value;

SELECT gen_random_uuid() AS login_password, gen_random_uuid() AS room \gset
INSERT INTO users(email, display_name, hashed_password, is_active, language)
VALUES ('survey-reader@example.invalid', 'Synthetic Reader',
        crypt(:'login_password', gen_salt('bf', 4)), true, 'en')
RETURNING id AS reader, email \gset
INSERT INTO roles(code) VALUES ('synthetic-survey') RETURNING id AS role_id \gset
INSERT INTO role_privileges(role_id, privilege_id)
SELECT :role_id, id FROM privileges
WHERE code IN ('CHAT_ACCESS', 'CHAT_SEND', 'PERMISSION_DECIDE',
               'PROJECT_ACCESS', 'PROJECT_EDIT', 'WORK_ACCESS');
INSERT INTO assignments(user_id, role_id, is_default) VALUES (:reader, :role_id, true);

-- Human conversation and dispatch use the low tier. Work preparation
-- and the selected standard execution must reach the other model.
INSERT INTO llm_providers(name, base_url)
VALUES ('Synthetic survey provider', 'http://agent-ui:9108/v1')
RETURNING id AS provider \gset
INSERT INTO llms(llm_provider_id, code, llm_name, label)
VALUES (:provider, 'synthetic-dispatch', 'synthetic-dispatch', 'Synthetic low')
RETURNING id AS low_model \gset
-- The standard tier also serves the embedded executor over Messages.
INSERT INTO llm_providers(name,catalog_code,base_url,api_key)
VALUES ('Synthetic execution','anthropic-api','http://agent-ui:9108/v1','synthetic-execution')
RETURNING id AS executor_provider \gset
INSERT INTO llms(llm_provider_id, code, llm_name, label)
VALUES (:executor_provider, 'synthetic-chat', 'claude-sonnet-4-6', 'Synthetic standard')
RETURNING id AS standard_model \gset
INSERT INTO llm_profiles(code, label, created_at, updated_at, text_low_llm_id, text_standard_llm_id)
VALUES ('synthetic-survey', 'Synthetic survey', now(), now(), :low_model, :standard_model)
RETURNING id AS profile \gset
INSERT INTO titles(label, gender) VALUES ('Synthetic', 'N') RETURNING id AS title \gset
INSERT INTO agents(user_id, title_id, code, first_name, last_name, agent_driver, profile_id)
VALUES (:reader, :title, 'synthetic-survey', 'Synthetic', 'Assistant', 'internal', :profile)
RETURNING id AS agent \gset

INSERT INTO services(code, label, description, connection_schema)
VALUES ('chat', 'Chat', '', '{}'), ('project', 'Project', '', '{}')
ON CONFLICT(code) DO NOTHING;
INSERT INTO connections(service_id, agent_id, active)
SELECT id, :agent, true FROM services WHERE code = 'project'
RETURNING id AS project_connection \gset
INSERT INTO connection_function_state(connection_id, function_name, enabled, state)
VALUES (:project_connection, 'project_create', true, 'ask');
INSERT INTO connections(service_id, agent_id, active)
SELECT id, :agent, true FROM services WHERE code = 'chat'
RETURNING id AS chat_connection, service_id AS chat_service \gset

INSERT INTO messenger_users(id, service_id, galaris_user_id, external_id, display_name, is_ai)
VALUES (gen_random_uuid(), :chat_service, :reader, 'user:' || :reader, 'Synthetic Reader', false)
RETURNING id AS human \gset
INSERT INTO messenger_users(id, service_id, agent_id, external_id, display_name, is_ai)
VALUES (gen_random_uuid(), :chat_service, :agent, 'agent:' || :agent, 'Synthetic Assistant', true)
RETURNING id AS assistant \gset
INSERT INTO messenger_rooms(id, connection_id, external_id, label, kind, conversation_type)
VALUES (:'room', :chat_connection, :'room', 'Synthetic survey chat', 'direct', 'text');
INSERT INTO messenger_room_users(room_id, user_id, role)
VALUES (:'room', :'human', 'owner'), (:'room', :'assistant', 'member');

-- A Project conversation exposes project_create. Grant the agent access
-- to this project only and let the normal sharing triggers project it.
INSERT INTO share_configs(id, resource_kind, created_by)
VALUES (gen_random_uuid(), 'project', :reader) RETURNING id AS project_share \gset
INSERT INTO projects(label, owner_user_id, created_by, share_id)
VALUES ('Synthetic coastal survey', :reader, :reader, :'project_share')
RETURNING id AS project \gset
INSERT INTO share_grants(id, share_id, agent_id, can_write)
VALUES (gen_random_uuid(), :'project_share', :agent, true);
INSERT INTO share_configs(id, resource_kind, created_by)
VALUES (gen_random_uuid(), 'project_task', :reader) RETURNING id AS task_share \gset
INSERT INTO project_tasks(title, owner_user_id, share_id, project_id, status_id, tracker_id, created_by)
SELECT 'Synthetic survey context', :reader, :'task_share', :project, s.id, t.id, :reader
FROM project_task_status s CROSS JOIN project_trackers t WHERE s.is_default AND t.is_default
RETURNING id AS task \gset
INSERT INTO chat_document_conversations(user_id, object_uri, room_id)
VALUES (:reader, 'galaris://task/' || :task, :'room');
COMMIT;

SELECT json_build_object('email', :'email', 'password', :'login_password',
                         'room', :'room', 'agent', :agent, 'project', :project, 'task', :task);
