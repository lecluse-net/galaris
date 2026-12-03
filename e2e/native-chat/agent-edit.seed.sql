BEGIN;
SELECT id AS user_id FROM users WHERE email = 'native-chat-browser@example.com' AND is_active \gset
INSERT INTO roles (code) VALUES ('native-browser-agent-editor') RETURNING id AS role_id \gset
INSERT INTO role_privileges (role_id, privilege_id)
SELECT :'role_id', id FROM privileges WHERE code IN ('AGENT_ACCESS', 'AGENT_EDIT', 'LLM_ACCESS');
UPDATE assignments SET is_default=false WHERE user_id=:'user_id' AND is_default;
INSERT INTO assignments (user_id, role_id, is_default) VALUES (:'user_id', :'role_id', true);
INSERT INTO titles (label, gender) VALUES ('Synthetic editor title', 'F') RETURNING id AS title_id \gset
INSERT INTO agents (user_id, title_id, first_name, last_name, code)
VALUES (:'user_id', :'title_id', 'Synthetic', 'Harness Keeper', 'synthetic-browser-harness-keeper');
INSERT INTO harnesses (id,name,provider_code,driver_code,enabled)
VALUES ('6816122d-cbc4-4f4b-97fd-4ccef456b12a','Synthetic external option','openai_messages','openai_messages',true);
COMMIT;
