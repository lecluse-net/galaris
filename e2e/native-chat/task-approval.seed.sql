-- The browser account is the responsible owner, not a delegated Chat member.
-- Composer seeded a disposable room and a local provider sentinel.
BEGIN;
SELECT id AS human_id FROM users WHERE email = 'native-chat-browser@example.com' AND is_active \gset
SELECT id AS role_id FROM roles WHERE code = 'native-chat-browser-fixture' \gset
SELECT id AS agent_id FROM agents WHERE code = 'native-chat-browser-observer' \gset
SELECT id AS task_service FROM services WHERE code = 'task' \gset

UPDATE agents SET user_id = :'human_id', agent_driver = 'internal' WHERE id = :'agent_id';
INSERT INTO role_privileges (role_id, privilege_id)
SELECT :'role_id', id FROM privileges WHERE code IN ('PERMISSION_ACCESS', 'PERMISSION_DECIDE')
ON CONFLICT DO NOTHING;

UPDATE services SET conversation_tools = '{"native":["task_run"]}' WHERE id = :'task_service';
INSERT INTO connections (service_id, agent_id, active)
VALUES (:'task_service', :'agent_id', true) RETURNING id AS task_connection \gset
INSERT INTO connection_function_state (connection_id, function_name, enabled, state)
VALUES (:'task_connection', 'task_run', true, 'ask');
COMMIT;
