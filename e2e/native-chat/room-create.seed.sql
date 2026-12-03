-- Prepare one eligible Agent and no conversation. Only the browser may create
-- the private room, and no preference permits topic or document access here.
BEGIN;

SELECT id AS user_id FROM users WHERE email = 'native-chat-browser@example.com' AND is_active \gset
SELECT id AS service_id FROM services WHERE code = 'chat' \gset
INSERT INTO roles (code) VALUES ('native-chat-room-creator') RETURNING id AS role_id \gset
INSERT INTO role_privileges (role_id, privilege_id)
SELECT :'role_id', id FROM privileges WHERE code IN ('CHAT_ACCESS', 'CHAT_MANAGE', 'CHAT_SEND');
UPDATE assignments SET is_default = false WHERE user_id = :'user_id' AND is_default;
INSERT INTO assignments (user_id, role_id, is_default) VALUES (:'user_id', :'role_id', true);

INSERT INTO titles (label, gender) VALUES ('Synthetic private room fixture', 'X') RETURNING id AS title_id \gset
INSERT INTO agents (user_id, title_id, first_name, last_name, code)
VALUES (:'user_id', :'title_id', 'Synthetic', 'Room Keeper', 'synthetic-browser-room-keeper') RETURNING id AS agent_id \gset
INSERT INTO connections (service_id, agent_id, active) VALUES (:'service_id', :'agent_id', true);

COMMIT;
